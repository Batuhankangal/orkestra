//! Komut yönlendirici ve oturum durumu. İşleyiciler `handlers/` altındadır; her biri
//! `handle(&Engine, cmd, params, settings) -> Option<HResult<Value>>` verir (komut onun değilse None).

use crate::backend::*;
use crate::protocol::{Event, HResult, HandsError, Request, Settings};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Modele verilmiş bir görüntü: tıklama koordinatlarının çevirisi bu kayda dayanır.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageMeta {
    pub id: String,
    pub path: String,
    /// Yakalanan alanın sanal masaüstündeki fiziksel sol üstü, genişliği, yüksekliği.
    pub origin: (i32, i32),
    pub phys_w: u32,
    pub phys_h: u32,
    /// Modele verilen (küçültülmüş) görüntünün boyutu.
    pub img_w: u32,
    pub img_h: u32,
    /// `desktop`, `screen:0`, `w:1001`, `region`.
    pub target: String,
    /// Dosya biçimi: `image/png` ya da `image/jpeg`.
    pub mime: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct StatusInfo {
    pub state: String,
    pub last_cmd: Option<String>,
    pub last_error: Option<String>,
    pub actions: u64,
    pub took_over_reason: Option<String>,
}

pub struct Session {
    pub images: Mutex<Vec<ImageMeta>>,
    pub image_counter: AtomicU64,
    /// Hedef anahtarı → son görüntünün özeti (`unchanged` denetimi).
    pub last_hash: Mutex<HashMap<String, u64>>,
    /// Pencere kimliği → son öğe ağacı (numaradan anahtara çeviri ve fark için).
    pub trees: Mutex<HashMap<String, Tree>>,
    /// Kullanıcı kontrolü aldı: yazan komutlar `user_has_control` döner (`pc.status {resume:true}` temizler).
    pub user_has_control: AtomicBool,
    /// `pc.release` ya da kullanıcı müdahalesi: sürmekte olan toplu iş ve bekleme durur.
    pub cancel: AtomicBool,
    pub status: Mutex<StatusInfo>,
    pub started: Instant,
    /// Basılı tutulan fare düğmeleri ve tuşlar (`pc.mouse_down`, `pc.hold_key`); `pc.release` bırakır.
    pub held_buttons: Mutex<Vec<Button>>,
    pub held_keys: Mutex<Vec<KeyCode>>,
}

impl Session {
    pub fn new() -> Self {
        Session {
            images: Mutex::new(vec![]),
            image_counter: AtomicU64::new(0),
            last_hash: Mutex::new(HashMap::new()),
            trees: Mutex::new(HashMap::new()),
            user_has_control: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            status: Mutex::new(StatusInfo { state: "idle".into(), ..Default::default() }),
            started: Instant::now(),
            held_buttons: Mutex::new(vec![]),
            held_keys: Mutex::new(vec![]),
        }
    }
    pub fn stop_requested(&self) -> bool {
        self.cancel.load(Ordering::SeqCst) || self.user_has_control.load(Ordering::SeqCst)
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

pub type Emit = Arc<dyn Fn(Event) + Send + Sync>;

pub struct Engine {
    pub backend: Arc<dyn Backend>,
    pub session: Arc<Session>,
    pub emit: Emit,
    monitor: AtomicBool,
}

/// Okuyan komutlar: kullanıcı kontrolü aldıysa bile çalışır, göstergeyi yakmaz.
pub const READ_COMMANDS: &[&str] = &[
    "pc.screens", "pc.screenshot", "pc.zoom", "pc.cursor", "pc.tree", "pc.windows", "pc.apps", "pc.process.list",
    "pc.clipboard.get", "pc.registry.get", "pc.status", "pc.release", "pc.bench", "pc.wait", "pc.wait_for",
];

pub fn is_read(cmd: &str) -> bool {
    READ_COMMANDS.contains(&cmd)
}

impl Engine {
    pub fn new(backend: Arc<dyn Backend>, emit: Emit) -> Arc<Engine> {
        Arc::new(Engine { backend, session: Arc::new(Session::new()), emit, monitor: AtomicBool::new(false) })
    }

    pub fn event(&self, name: &str, data: Value) {
        (self.emit)(Event { event: name.into(), data });
    }

    /// Kullanıcı izlemesini bir kez başlatır (ilk istekte; ayarlar o anki ayarlardır).
    fn ensure_monitor(self: &Arc<Self>, s: &Settings) {
        if self.monitor.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::downgrade(self);
        let sink: UserSink = Arc::new(move |ev: UserEvent| {
            let Some(e) = me.upgrade() else { return };
            let why = match ev {
                UserEvent::MouseMoved { distance } => format!("fare {distance} piksel oynatıldı"),
                UserEvent::StopKey => "durdurma tuşuna basıldı".to_string(),
            };
            e.take_over(&why);
        });
        if let Err(err) = self.backend.start_user_monitor(sink, &s.stop_key, s.user_move_px) {
            self.event("hands.monitor_failed", json!({ "code": err.code, "message": err.message }));
        }
    }

    /// Kullanıcı kontrolü aldı (karar 11): sıradaki eylemler iptal olur, durum "kullanıcıda".
    pub fn take_over(&self, why: &str) {
        let first = !self.session.user_has_control.swap(true, Ordering::SeqCst);
        self.session.cancel.store(true, Ordering::SeqCst);
        {
            let mut st = self.session.status.lock().unwrap_or_else(|e| e.into_inner());
            st.state = "user".into();
            st.took_over_reason = Some(why.to_string());
        }
        if first {
            let _ = self.backend.indicator(false, "");
            self.event("hands.user_took_over", json!({ "reason": why }));
        }
    }

    /// Çekirdekten gelen isteği yürütür.
    pub fn handle(self: &Arc<Self>, req: &Request) -> HResult<Value> {
        self.ensure_monitor(&req.settings);
        // Yeni üst düzey istek: önceki `pc.release` iptali bitmiştir (kullanıcı kontrolü ayrıca tutulur).
        if !self.session.user_has_control.load(Ordering::SeqCst) && req.cmd != "pc.release" && req.cmd != "pc.status" {
            self.session.cancel.store(false, Ordering::SeqCst);
        }
        self.run(&req.cmd, &req.params, &req.settings)
    }

    /// Tek komut (toplu iş de bunu çağırır).
    pub fn run(&self, cmd: &str, params: &Value, s: &Settings) -> HResult<Value> {
        let write = !is_read(cmd);
        if write && self.session.user_has_control.load(Ordering::SeqCst) {
            return Err(HandsError::new("user_has_control", "Kullanıcı kontrolü aldı; eller durdu. Devam etmek için pc.status komutunu resume=true ile çağır."));
        }
        if write && cmd != "pc.batch" {
            self.set_state("working", cmd);
            if s.indicator {
                let _ = self.backend.indicator(true, "Orkestra bilgisayarı kullanıyor");
            }
        }
        let out = self.dispatch(cmd, params, s);
        {
            let mut st = self.session.status.lock().unwrap_or_else(|e| e.into_inner());
            st.last_cmd = Some(cmd.to_string());
            if write {
                st.actions += 1;
            }
            match &out {
                Ok(_) => st.last_error = None,
                Err(e) => st.last_error = Some(format!("{}: {}", e.code, e.message)),
            }
            if st.state == "working" && cmd != "pc.batch" {
                st.state = "idle".into();
            }
        }
        out
    }

    fn set_state(&self, state: &str, cmd: &str) {
        let mut st = self.session.status.lock().unwrap_or_else(|e| e.into_inner());
        if st.state != "user" {
            st.state = state.into();
        }
        st.last_cmd = Some(cmd.to_string());
    }

    pub fn dispatch(&self, cmd: &str, params: &Value, s: &Settings) -> HResult<Value> {
        if !cmd.starts_with("pc.") {
            return Err(HandsError::not_found(format!("{cmd} adlı komut yok.")));
        }
        if !cfg!(windows) && self.backend.name() != "mock" {
            return Err(HandsError::unsupported(cmd));
        }
        if let Some(r) = crate::handlers::meta::handle(self, cmd, params, s) {
            return r;
        }
        if let Some(r) = crate::handlers::screen::handle(self, cmd, params, s) {
            return r;
        }
        if let Some(r) = crate::handlers::input::handle(self, cmd, params, s) {
            return r;
        }
        if let Some(r) = crate::handlers::element::handle(self, cmd, params, s) {
            return r;
        }
        if let Some(r) = crate::handlers::system::handle(self, cmd, params, s) {
            return r;
        }
        Err(HandsError::not_found(format!("{cmd} adlı komut yok.")))
    }
}
