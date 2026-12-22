//! Komut dağıtımı ve tarayıcı oturum durumu.
//!
//! Genel API (diğer komut grupları bunu kullanır):
//! - `Engine::handle(&Request)`: tek giriş noktası; `browser.*` komutlarını dağıtır.
//! - `PageCtx` (`Engine::page`): seçili sekmenin CDP oturumu. `call(method, params)` (30 sn zaman aşımı),
//!   `call_t`, `mark()`/`wait_event` ile olay bekleme, `nav_gen()` gezinme sayacı.
//! - `target::resolve_target(&PageCtx, &params)`: ref | selector | x,y çözümleme (bkz. `target.rs`).
//! - `Buffers`: konsol, ağ ve indirme halka tamponları (`Conn::bufs`).
//! - Kilit kuralı: `Tabs` kilidi hiçbir CDP çağrısı sırasında tutulmaz.
//!
//! Hata kodları: `bad_params`, `not_found`, `stale_ref`, `browser_not_found`, `not_open`, `timeout`, `cdp_error`,
//! `user_browser_unreachable`, `launch_failed`, `unsupported`.

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::cdp::{Cdp, CdpEvent, Subscriber};
use crate::launch::{self, Launched};
use crate::protocol::{BResult, BrowserError, Request, Settings};

pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_NAV_TIMEOUT_MS: u64 = 30_000;

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------- tamponlar

/// Sabit kapasiteli halka; `total` bugüne kadar eklenen sayıdır.
pub struct Ring<T> {
    pub items: VecDeque<T>,
    pub cap: usize,
    pub total: u64,
}

impl<T> Ring<T> {
    pub fn new(cap: usize) -> Self {
        Ring { items: VecDeque::new(), cap, total: 0 }
    }
    pub fn push(&mut self, v: T) {
        self.total += 1;
        self.items.push_back(v);
        while self.items.len() > self.cap {
            self.items.pop_front();
        }
    }
}

/// Konsol, ağ ve indirme tamponları. Çerez ve depolama değeri hiçbirine yazılmaz.
pub struct Buffers {
    pub console: Mutex<Ring<Value>>,
    pub network: Mutex<Ring<Value>>,
    pub downloads: Mutex<Vec<Value>>,
    /// Yönlendirme, engelleme, kayıt ve indirme durumu (`monitor.rs`).
    pub mon: crate::monitor::MonState,
}

impl Buffers {
    fn new() -> Self {
        Buffers { console: Mutex::new(Ring::new(1000)), network: Mutex::new(Ring::new(1000)), downloads: Mutex::new(Vec::new()), mon: Default::default() }
    }
}

// ---------------------------------------------------------------- sekme durumu

/// Bir ref'in gösterdiği öğe.
#[derive(Clone, Debug)]
pub struct RefEntry {
    pub backend: i64,
    pub frame: Option<String>,
}

/// Son `browser.snapshot` sonucu: ref tablosu ve fark için imzalar.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub version: u64,
    pub nav_gen: u64,
    /// Görüntü `interactive_only` ile alındı mı (fark yalnız aynı süzgeçle alınan görüntülerle yapılır).
    pub interactive_only: bool,
    pub refs: HashMap<String, RefEntry>,
    /// backendNodeId -> (ref, imza, metin satırı)
    pub items: HashMap<i64, (String, String, String)>,
}

#[derive(Debug, Default)]
pub struct PageState {
    pub session: String,
    /// Ana çerçeve her gezindiğinde artar (okuyucu iş parçacığı artırır).
    pub nav_gen: u64,
    pub snap: Option<Snapshot>,
    /// backendNodeId -> ref numarası. Aynı sayfa içinde aynı öğe aynı ref'i alır; numara asla yeniden kullanılmaz.
    pub ids: HashMap<i64, u64>,
    pub ids_gen: u64,
    pub next_ref: u64,
    pub next_version: u64,
    /// İletişim kutusu ve odak durumu (`actions.rs`).
    pub act: crate::actions::ActState,
}

#[derive(Default)]
pub struct Tabs {
    pub order: Vec<String>,
    pub selected: Option<String>,
    pub pages: HashMap<String, PageState>,
    pub by_session: HashMap<String, String>,
}

/// Açık tarayıcı bağlantısı.
pub struct Conn {
    pub cdp: Cdp,
    /// `orkestra` | `kullanici`.
    pub mode: String,
    pub browser_name: String,
    pub program: String,
    pub version: String,
    pub launched: Mutex<Option<Launched>>,
    pub tabs: Arc<Mutex<Tabs>>,
    pub bufs: Arc<Buffers>,
    pub pid: Option<u32>,
    /// Penceresiz açılan kendi tarayıcımızda sekmelere verilen kimlik metni (bkz. [`windowed_user_agent`]).
    pub user_agent: Option<String>,
}

/// Penceresiz tarayıcı kimlik metninde `HeadlessChrome` yazar; arama siteleri bu metne sonuç yerine "insan mısın"
/// sayfası verir (21.12.2026 ölçüldü, kanit/medya-2-2026-12-21.md). Aynı tarayıcının pencereli kimliği döner;
/// metin zaten öyleyse None.
pub fn windowed_user_agent(ua: &str) -> Option<String> {
    ua.contains("HeadlessChrome/").then(|| ua.replace("HeadlessChrome/", "Chrome/"))
}

#[derive(Clone, Debug)]
pub struct TabInfo {
    pub id: String,
    pub title: String,
    pub url: String,
}

/// Seçili sekmenin CDP oturumu.
#[derive(Clone)]
pub struct PageCtx {
    pub cdp: Cdp,
    pub tab: String,
    pub session: String,
    pub tabs: Arc<Mutex<Tabs>>,
    pub bufs: Arc<Buffers>,
}

impl PageCtx {
    pub fn call(&self, method: &str, params: Value) -> BResult<Value> {
        self.call_t(method, params, CALL_TIMEOUT)
    }
    pub fn call_t(&self, method: &str, params: Value, timeout: Duration) -> BResult<Value> {
        self.cdp.call(Some(&self.session), method, params, timeout).map_err(|e| e.into_browser(method))
    }
    /// Olay beklemenin sıra numarası; eylemden ÖNCE alınır.
    pub fn mark(&self) -> u64 {
        self.cdp.mark()
    }
    /// Bu sayfanın oturumuna ait olay bekler.
    pub fn wait_event<F: FnMut(&CdpEvent) -> bool>(&self, since: u64, timeout: Duration, pred: F) -> BResult<CdpEvent> {
        self.cdp.wait_event(Some(&self.session), since, timeout, pred).map_err(|e| e.into_browser("olay bekleme"))
    }
    pub fn nav_gen(&self) -> u64 {
        lk(&self.tabs).pages.get(&self.tab).map(|p| p.nav_gen).unwrap_or(0)
    }
    /// Sayfa durumunda kısa bir işlem yapar (kilit işlem boyunca tutulur: içinde CDP çağrısı yapma).
    pub fn with_state<R>(&self, f: impl FnOnce(&mut PageState) -> R) -> Option<R> {
        lk(&self.tabs).pages.get_mut(&self.tab).map(f)
    }
}

fn make_subscriber(tabs: Arc<Mutex<Tabs>>, _bufs: Arc<Buffers>) -> Subscriber {
    Arc::new(move |ev: &CdpEvent| {
        let p = &ev.params;
        let tab_of = |t: &Tabs| ev.session.as_ref().and_then(|s| t.by_session.get(s).cloned());
        match ev.method.as_str() {
            "Page.javascriptDialogOpening" | "Page.javascriptDialogClosed" => crate::actions::on_event(&tabs, ev),
            "Page.frameNavigated" => {
                if p["frame"].get("parentId").is_none() {
                    let mut t = lk(&tabs);
                    if let Some(tab) = tab_of(&t) {
                        if let Some(ps) = t.pages.get_mut(&tab) {
                            ps.nav_gen += 1;
                        }
                    }
                }
            }
            "Target.detachedFromTarget" => {
                if let Some(sid) = p["sessionId"].as_str() {
                    let mut t = lk(&tabs);
                    if let Some(tab) = t.by_session.remove(sid) {
                        t.pages.remove(&tab);
                    }
                }
            }
            "Target.targetDestroyed" => {
                if let Some(id) = p["targetId"].as_str() {
                    let mut t = lk(&tabs);
                    if let Some(ps) = t.pages.remove(id) {
                        t.by_session.remove(&ps.session);
                    }
                }
            }
            _ => {}
        }
    })
}

impl Conn {
    /// Tarayıcıdaki sayfa sekmelerini okur ve sıra/seçim durumunu eşitler.
    pub fn sync_tabs(&self) -> BResult<Vec<TabInfo>> {
        let r = self.cdp.call(None, "Target.getTargets", json!({}), CALL_TIMEOUT).map_err(|e| e.into_browser("Target.getTargets"))?;
        let all: Vec<TabInfo> = r["targetInfos"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|t| t["type"] == "page")
                    .map(|t| TabInfo {
                        id: t["targetId"].as_str().unwrap_or("").to_string(),
                        title: t["title"].as_str().unwrap_or("").to_string(),
                        url: t["url"].as_str().unwrap_or("").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut t = lk(&self.tabs);
        t.order.retain(|id| all.iter().any(|x| &x.id == id));
        for i in &all {
            if !t.order.contains(&i.id) {
                t.order.push(i.id.clone());
            }
        }
        let alive: Vec<String> = t.order.clone();
        let gone: Vec<String> = t.pages.keys().filter(|k| !alive.contains(k)).cloned().collect();
        for g in gone {
            if let Some(ps) = t.pages.remove(&g) {
                t.by_session.remove(&ps.session);
            }
        }
        if t.selected.as_ref().map(|s| !t.order.contains(s)).unwrap_or(true) {
            t.selected = t.order.first().cloned();
        }
        let mut out = Vec::new();
        for id in &t.order {
            if let Some(i) = all.iter().find(|x| &x.id == id) {
                out.push(i.clone());
            }
        }
        Ok(out)
    }

    /// Sekmeye CDP oturumu bağlar (yoksa) ve sayfa alanlarını açar.
    pub fn page_for(&self, tab: &str) -> BResult<PageCtx> {
        if let Some(s) = lk(&self.tabs).pages.get(tab).map(|p| p.session.clone()) {
            return Ok(self.ctx(tab, s));
        }
        let r = self
            .cdp
            .call(None, "Target.attachToTarget", json!({ "targetId": tab, "flatten": true }), CALL_TIMEOUT)
            .map_err(|e| e.into_browser("Target.attachToTarget"))?;
        let session = r["sessionId"].as_str().ok_or_else(|| BrowserError::new("cdp_error", "Target.attachToTarget: oturum kimliği yok."))?.to_string();
        {
            let mut t = lk(&self.tabs);
            t.by_session.insert(session.clone(), tab.to_string());
            t.pages.insert(tab.to_string(), PageState { session: session.clone(), ..Default::default() });
        }
        if let Some(ua) = &self.user_agent {
            self.cdp
                .call(Some(&session), "Emulation.setUserAgentOverride", json!({ "userAgent": ua }), CALL_TIMEOUT)
                .map_err(|e| e.into_browser("Emulation.setUserAgentOverride"))?;
        }
        // Alanları art arda gönder, sonra topla.
        let methods = ["Page.enable", "Runtime.enable", "Network.enable", "Log.enable"];
        let mut pend = Vec::new();
        for m in methods {
            pend.push((m, self.cdp.send(Some(&session), m, json!({})).map_err(|e| e.into_browser(m))?));
        }
        for (m, p) in pend {
            p.wait(CALL_TIMEOUT).map_err(|e| e.into_browser(m))?;
        }
        // Engelleme listesi ve yönlendirme desenleri yeni oturuma da uygulanır.
        crate::monitor::on_attach(self, &session);
        Ok(self.ctx(tab, session))
    }

    fn ctx(&self, tab: &str, session: String) -> PageCtx {
        PageCtx { cdp: self.cdp.clone(), tab: tab.to_string(), session, tabs: self.tabs.clone(), bufs: self.bufs.clone() }
    }

    /// Seçili sekme. Sayfada iletişim kutusu açıksa `dialog_open` verir (sayfa kilitli olduğundan çağrılar takılırdı).
    pub fn selected_page(&self) -> BResult<PageCtx> {
        let page = self.selected_page_any()?;
        crate::actions::guard_dialog(&page)?;
        Ok(page)
    }

    /// `selected_page` ile aynı, ama açık iletişim kutusunu denetlemez (`browser.dialog` ve ham komutlar için).
    pub fn selected_page_any(&self) -> BResult<PageCtx> {
        self.sync_tabs()?;
        let tab = lk(&self.tabs).selected.clone().ok_or_else(|| BrowserError::not_found("Açık sekme yok. browser.tab.new ile yeni sekme aç."))?;
        self.page_for(&tab)
    }

    /// Seçili sekmenin adresi (oturum bağlamadan, `Target.getTargetInfo` ile).
    pub fn selected_url(&self) -> String {
        let Some(tab) = lk(&self.tabs).selected.clone() else { return String::new() };
        self.cdp
            .call(None, "Target.getTargetInfo", json!({ "targetId": tab }), Duration::from_secs(5))
            .ok()
            .and_then(|r| r["targetInfo"]["url"].as_str().map(|s| s.to_string()))
            .unwrap_or_default()
    }
}

// ---------------------------------------------------------------- motor

pub struct Engine {
    conn: Mutex<Option<Arc<Conn>>>,
    shots: AtomicU64,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

fn str_param<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
}

fn wait_param(p: &Value) -> BResult<String> {
    match p.get("wait").and_then(|v| v.as_str()) {
        None => Ok("load".into()),
        Some(w @ ("load" | "domcontent" | "none")) => Ok(w.into()),
        Some(w) => Err(BrowserError::bad_params(format!("wait değeri load, domcontent ya da none olmalı; verilen: {w}"))),
    }
}

fn timeout_param(p: &Value) -> Duration {
    Duration::from_millis(p.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(DEFAULT_NAV_TIMEOUT_MS))
}

impl Engine {
    pub fn new() -> Self {
        Engine { conn: Mutex::new(None), shots: AtomicU64::new(0) }
    }

    /// Bağlantıyı verir; koptuysa düşürür ve temizler.
    fn live(&self) -> Option<Arc<Conn>> {
        let c = lk(&self.conn).clone()?;
        if c.cdp.is_closed() {
            lk(&self.conn).take();
            self.reap(&c);
            return None;
        }
        Some(c)
    }

    fn need(&self) -> BResult<Arc<Conn>> {
        self.live().ok_or_else(BrowserError::not_open)
    }

    fn reap(&self, c: &Conn) {
        crate::monitor::detach(&c.bufs);
        if let Some(mut l) = lk(&c.launched).take() {
            launch::wait_exit_or_kill(&mut l, Duration::from_millis(200));
        }
    }

    /// Satır protokolünün tek giriş noktası.
    pub fn handle(&self, req: &Request) -> BResult<Value> {
        let s = &req.settings;
        let p = &req.params;
        match req.cmd.as_str() {
            "browser.status" => Ok(self.status(s)),
            "browser._page_url" => Ok(json!({ "url": self.live().map(|c| c.selected_url()).unwrap_or_default() })),
            "browser.open" => self.open(s, p),
            "browser.close" => Ok(self.close()),
            "browser.tabs" => self.tabs_cmd(),
            "browser.tab.new" => self.tab_new(p),
            "browser.tab.select" => self.tab_select(p),
            "browser.tab.close" => self.tab_close(p),
            "browser.navigate" => self.navigate(p),
            "browser.back" => self.history(p, -1),
            "browser.forward" => self.history(p, 1),
            "browser.reload" => self.reload(p),
            "browser.snapshot" => crate::snapshot::take(&self.need()?.selected_page()?, p),
            "browser.screenshot" => crate::capture::screenshot(&self.need()?.selected_page()?, s, p, self.shots.fetch_add(1, Ordering::SeqCst) + 1),
            "browser.pdf" => crate::capture::pdf(&self.need()?.selected_page()?, s, p),
            // Sınama ve eylem komutları için iç komut: hedefi çözer, tıklamadan koordinatı verir.
            "browser._resolve" => {
                let t = crate::target::resolve_target(&self.need()?.selected_page()?, p)?;
                Ok(t.to_json())
            }
            // İç komut: halka tampondaki son olayların adları (hata ayıklama).
            "browser._events" => {
                let c = self.need()?;
                let n = c.cdp.mark();
                let ev = c.cdp.events_since(n.saturating_sub(p.get("last").and_then(|v| v.as_u64()).unwrap_or(40)));
                Ok(json!({ "events": ev.iter().map(|e| format!("{} {}", e.seq, e.method)).collect::<Vec<_>>() }))
            }
            // İç komut (sınama ve hata ayıklama): seçili sekmede ifade çalıştırır; `browser.eval` bundan ayrıdır.
            "browser._eval" => {
                let expr = str_param(p, "expression").ok_or_else(|| BrowserError::bad_params("expression gerekli."))?;
                let r = self.need()?.selected_page()?.call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true, "awaitPromise": true }))?;
                if let Some(d) = r.get("exceptionDetails") {
                    return Err(BrowserError::new("cdp_error", format!("İfade hata verdi: {}", d["exception"]["description"].as_str().unwrap_or("bilinmiyor"))));
                }
                Ok(json!({ "value": r["result"]["value"] }))
            }
            "browser.cookies.get" | "browser.cookies.set" | "browser.cookies.delete" | "browser.storage.get" | "browser.storage.set" | "browser.downloads" | "browser.download.wait" => {
                {
                    let c = self.need()?;
                    crate::state::handle(&c, s, req.cmd.as_str(), p)
                }
            }
            "browser.console" | "browser.network" | "browser.network.body" | "browser.network.block" | "browser.network.route" | "browser.record.start" | "browser.record.stop" | "browser.cdp" => {
                {
                    let c = self.need()?;
                    crate::monitor::handle(&c, s, req.cmd.as_str(), p)
                }
            }
            cmd if crate::actions::handles(cmd) => {
                let c = self.need()?;
                crate::actions::run(self, &c, req)
            }
            other => Err(BrowserError::not_found(format!("Bilinmeyen komut: {other}"))),
        }
    }

    /// Tarayıcıyı kapatır (orkestra kipi) ya da bağlantıyı bırakır (kullanici kipi).
    pub fn shutdown(&self) {
        self.close();
    }

    // -------- durum, açma, kapatma

    fn status(&self, s: &Settings) -> Value {
        match self.live() {
            Some(c) => {
                let tabs = c.sync_tabs().unwrap_or_default();
                let sel = lk(&c.tabs).selected.clone();
                let idx = sel.as_ref().and_then(|id| tabs.iter().position(|t| &t.id == id));
                json!({
                    "open": true, "mode": c.mode, "browser": c.browser_name, "version": c.version, "program": c.program, "pid": c.pid,
                    "tabs": tabs.len(),
                    "selected": idx.map(|i| json!({ "index": i, "id": tabs[i].id, "url": tabs[i].url, "title": tabs[i].title })),
                })
            }
            None => {
                let found = launch::find_browser(&s.program);
                json!({
                    "open": false, "mode": s.profile,
                    "available": found.is_ok(),
                    "browser": found.as_ref().ok().map(|f| f.name.clone()),
                    "program": found.as_ref().ok().map(|f| f.path.display().to_string()),
                    "message": found.err().map(|e| e.message),
                })
            }
        }
    }

    fn open(&self, s: &Settings, p: &Value) -> BResult<Value> {
        let was_open = self.live().is_some();
        let conn = match self.live() {
            Some(c) => c,
            None => {
                let c = Arc::new(self.connect(&open_settings(s, p))?);
                *lk(&self.conn) = Some(c.clone());
                c
            }
        };
        let tabs = conn.sync_tabs()?;
        if tabs.is_empty() {
            self.new_tab_in(&conn, "about:blank", "none", CALL_TIMEOUT)?;
        }
        if let Some(url) = str_param(p, "url") {
            let page = conn.selected_page()?;
            nav_to(&page, url, &wait_param(p)?, timeout_param(p))?;
        }
        let mut st = self.status(s);
        st["launched"] = json!(!was_open);
        Ok(st)
    }

    fn connect(&self, s: &Settings) -> BResult<Conn> {
        let user = s.profile.trim().eq_ignore_ascii_case("kullanici");
        let (launched, ws, found) = if user {
            let (ws, f) = launch::connect_user(s)?;
            (None, ws, f)
        } else {
            let (l, ws, f) = launch::launch_orkestra(s)?;
            (Some(l), ws, f)
        };
        let cdp = match Cdp::connect(&ws) {
            Ok(c) => c,
            Err(e) => {
                if let Some(mut l) = launched {
                    launch::wait_exit_or_kill(&mut l, Duration::from_millis(100));
                }
                return Err(e);
            }
        };
        let tabs = Arc::new(Mutex::new(Tabs::default()));
        let bufs = Arc::new(Buffers::new());
        cdp.subscribe(make_subscriber(tabs.clone(), bufs.clone()));
        let about = cdp.call(None, "Browser.getVersion", json!({}), CALL_TIMEOUT).ok().unwrap_or_default();
        let version = about["product"].as_str().unwrap_or_default().to_string();
        // Kullanıcının tarayıcısında hiçbir şey değiştirilmez.
        let user_agent = if user { None } else { about["userAgent"].as_str().and_then(windowed_user_agent) };
        // İndirme: `orkestra` kipinde bir kez ayarlanır; `kullanici` kipinde dokunulmaz (state.rs).
        crate::state::init_downloads(&cdp, &bufs, s, user);
        crate::monitor::attach(&cdp, tabs.clone(), bufs.clone());
        let pid = launched.as_ref().map(|l| l.pid);
        Ok(Conn {
            cdp,
            mode: if user { "kullanici".into() } else { "orkestra".into() },
            browser_name: found.name.clone(),
            program: found.path.display().to_string(),
            version,
            launched: Mutex::new(launched),
            tabs,
            bufs,
            pid,
            user_agent,
        })
    }

    fn close(&self) -> Value {
        let c = lk(&self.conn).take();
        let Some(c) = c else { return json!({ "closed": false, "was_open": false }) };
        let mode = c.mode.clone();
        crate::monitor::detach(&c.bufs);
        if c.mode == "orkestra" {
            if !c.cdp.is_closed() {
                let _ = c.cdp.call(None, "Browser.close", json!({}), Duration::from_secs(3));
            }
            c.cdp.close();
            if let Some(mut l) = lk(&c.launched).take() {
                launch::wait_exit_or_kill(&mut l, Duration::from_secs(5));
            }
        } else {
            // Kullanıcının tarayıcısı kapatılmaz: yalnız bağlantı bırakılır.
            c.cdp.close();
        }
        json!({ "closed": true, "was_open": true, "mode": mode, "browser_closed": mode == "orkestra" })
    }

    // -------- sekmeler

    fn tabs_cmd(&self) -> BResult<Value> {
        let c = self.need()?;
        let tabs = c.sync_tabs()?;
        let sel = lk(&c.tabs).selected.clone();
        let list: Vec<Value> = tabs
            .iter()
            .enumerate()
            .map(|(i, t)| json!({ "index": i, "id": t.id, "title": t.title, "url": t.url, "selected": Some(&t.id) == sel.as_ref() }))
            .collect();
        let idx = tabs.iter().position(|t| Some(&t.id) == sel.as_ref());
        Ok(json!({ "tabs": list, "count": tabs.len(), "selected": idx }))
    }

    fn new_tab_in(&self, c: &Conn, url: &str, wait: &str, timeout: Duration) -> BResult<()> {
        let r = c.cdp.call(None, "Target.createTarget", json!({ "url": "about:blank" }), CALL_TIMEOUT).map_err(|e| e.into_browser("Target.createTarget"))?;
        let id = r["targetId"].as_str().ok_or_else(|| BrowserError::new("cdp_error", "Target.createTarget: sekme kimliği yok."))?.to_string();
        c.sync_tabs()?;
        lk(&c.tabs).selected = Some(id.clone());
        let page = c.page_for(&id)?;
        let _ = c.cdp.call(None, "Target.activateTarget", json!({ "targetId": id }), Duration::from_secs(5));
        if url != "about:blank" {
            nav_to(&page, url, wait, timeout)?;
        }
        Ok(())
    }

    fn tab_new(&self, p: &Value) -> BResult<Value> {
        let c = self.need()?;
        let url = str_param(p, "url").unwrap_or("about:blank");
        self.new_tab_in(&c, url, &wait_param(p)?, timeout_param(p))?;
        self.tabs_cmd()
    }

    /// `index` (0'dan) ya da `id` ile sekme kimliğini bulur.
    fn find_tab(&self, c: &Conn, p: &Value) -> BResult<String> {
        let tabs = c.sync_tabs()?;
        if let Some(id) = str_param(p, "id") {
            return tabs.iter().find(|t| t.id == id).map(|t| t.id.clone()).ok_or_else(|| BrowserError::not_found(format!("{id} kimlikli sekme yok.")));
        }
        if let Some(i) = p.get("index").and_then(|v| v.as_u64()) {
            return tabs.get(i as usize).map(|t| t.id.clone()).ok_or_else(|| BrowserError::not_found(format!("{i} sıralı sekme yok; {} sekme açık.", tabs.len())));
        }
        lk(&c.tabs).selected.clone().ok_or_else(|| BrowserError::not_found("Açık sekme yok."))
    }

    fn tab_select(&self, p: &Value) -> BResult<Value> {
        let c = self.need()?;
        if str_param(p, "id").is_none() && p.get("index").is_none() {
            return Err(BrowserError::bad_params("index (0'dan başlayan sıra) ya da id ver."));
        }
        let id = self.find_tab(&c, p)?;
        lk(&c.tabs).selected = Some(id.clone());
        let _ = c.cdp.call(None, "Target.activateTarget", json!({ "targetId": id }), Duration::from_secs(5));
        self.tabs_cmd()
    }

    fn tab_close(&self, p: &Value) -> BResult<Value> {
        let c = self.need()?;
        let id = self.find_tab(&c, p)?;
        let mark = c.cdp.mark();
        c.cdp.call(None, "Target.closeTarget", json!({ "targetId": id }), CALL_TIMEOUT).map_err(|e| e.into_browser("Target.closeTarget"))?;
        // Sekme gerçekten kapanana kadar bekle (olayla).
        let _ = c.cdp.wait_event(None, mark, Duration::from_secs(5), |e| e.method == "Target.targetDestroyed" && e.params["targetId"] == id.as_str());
        {
            let mut t = lk(&c.tabs);
            t.order.retain(|x| x != &id);
            if let Some(ps) = t.pages.remove(&id) {
                t.by_session.remove(&ps.session);
            }
            if t.selected.as_deref() == Some(id.as_str()) {
                t.selected = t.order.last().cloned();
            }
        }
        self.tabs_cmd()
    }

    // -------- gezinme

    fn navigate(&self, p: &Value) -> BResult<Value> {
        let url = str_param(p, "url").ok_or_else(|| BrowserError::bad_params("url gerekli."))?;
        let page = self.need()?.selected_page()?;
        nav_to(&page, url, &wait_param(p)?, timeout_param(p))
    }

    fn reload(&self, p: &Value) -> BResult<Value> {
        let page = self.need()?.selected_page()?;
        let wait = wait_param(p)?;
        let mark = page.mark();
        page.call("Page.reload", json!({ "ignoreCache": p.get("hard").and_then(|v| v.as_bool()).unwrap_or(false) }))?;
        wait_nav(&page, mark, &wait, timeout_param(p), false, false)?;
        Ok(page_info(&page, "reload"))
    }

    fn history(&self, p: &Value, dir: i64) -> BResult<Value> {
        let page = self.need()?.selected_page()?;
        let wait = wait_param(p)?;
        let h = page.call("Page.getNavigationHistory", json!({}))?;
        let cur = h["currentIndex"].as_i64().unwrap_or(0);
        let entries = h["entries"].as_array().cloned().unwrap_or_default();
        let to = cur + dir;
        if to < 0 || to as usize >= entries.len() {
            let w = if dir < 0 { "Geçmişte önceki sayfa yok." } else { "Geçmişte sonraki sayfa yok." };
            return Err(BrowserError::not_found(w));
        }
        let entry = &entries[to as usize];
        let same_doc = strip_fragment(entry["url"].as_str().unwrap_or("")) == strip_fragment(entries[cur as usize]["url"].as_str().unwrap_or(""));
        let mark = page.mark();
        page.call("Page.navigateToHistoryEntry", json!({ "entryId": entry["id"] }))?;
        wait_nav(&page, mark, &wait, timeout_param(p), same_doc, true)?;
        Ok(page_info(&page, if dir < 0 { "back" } else { "forward" }))
    }
}

fn strip_fragment(u: &str) -> &str {
    u.split('#').next().unwrap_or(u)
}

fn page_info(page: &PageCtx, action: &str) -> Value {
    let v = page.call("Runtime.evaluate", json!({ "expression": "JSON.stringify({url: location.href, title: document.title})", "returnByValue": true })).ok();
    let parsed: Value = v.and_then(|r| r["result"]["value"].as_str().and_then(|s| serde_json::from_str(s).ok())).unwrap_or(Value::Null);
    json!({ "action": action, "url": parsed["url"], "title": parsed["title"] })
}

/// Adrese gider ve `wait` kipine göre bekler.
pub fn nav_to(page: &PageCtx, url: &str, wait: &str, timeout: Duration) -> BResult<Value> {
    let mark = page.mark();
    let r = page.call_t("Page.navigate", json!({ "url": url }), timeout)?;
    if let Some(err) = r["errorText"].as_str().filter(|e| !e.is_empty()) {
        return Err(BrowserError::new("cdp_error", format!("Gezinme başarısız ({url}): {err}")));
    }
    // `loaderId` yoksa gezinme aynı belge içindedir (örn. #parça): yükleme olayı gelmez.
    let same_doc = r.get("loaderId").map(|l| l.is_null()).unwrap_or(true);
    wait_nav(page, mark, wait, timeout, same_doc, false)?;
    Ok(page_info(page, "navigate"))
}

/// Gezinme bitişini CDP olayıyla bekler (yoklama yok).
/// `load`: `Page.loadEventFired` ya da `Page.navigatedWithinDocument`. Geçmiş gezinmesinde (geri/ileri)
/// tarayıcı sayfayı önbellekten (bfcache) geri getirebilir; bu durumda yükleme olayı gelmez, yalnız
/// ana çerçevenin `Page.frameNavigated` ve `Page.frameStoppedLoading` olayları gelir (sırası değişir):
/// ikisi de görülünce bitmiş sayılır. `domcontent`: `Page.domContentEventFired` (ya da yukarıdakiler).
fn wait_nav(page: &PageCtx, mark: u64, wait: &str, timeout: Duration, same_doc: bool, history: bool) -> BResult<()> {
    if wait == "none" {
        return Ok(());
    }
    let want_dom = wait == "domcontent";
    let mut main_frame: Option<String> = None;
    let (mut navigated, mut stopped) = (false, false);
    let r = page.wait_event(mark, timeout, |e| match e.method.as_str() {
        "Page.loadEventFired" => !same_doc,
        "Page.domContentEventFired" => want_dom && !same_doc,
        "Page.navigatedWithinDocument" => true,
        "Page.frameNavigated" => {
            if e.params["frame"].get("parentId").is_none() {
                main_frame = e.params["frame"]["id"].as_str().map(|s| s.to_string());
                navigated = true;
            }
            history && navigated && stopped
        }
        "Page.frameStoppedLoading" => {
            if history && !same_doc {
                // Ana çerçeve kimliği henüz bilinmiyorsa (olay sırası ters) sonradan eşleşir; yalnız ana çerçeve sayılır.
                if main_frame.is_none() || e.params["frameId"].as_str() == main_frame.as_deref() {
                    stopped = true;
                }
            }
            history && navigated && stopped
        }
        _ => false,
    });
    match r {
        Ok(_) => Ok(()),
        Err(e) if e.code == "timeout" => Err(BrowserError::new("timeout", "Sayfa süresi içinde yüklenmedi; sayfa hâlâ yükleniyor olabilir. Gerekirse wait: \"none\" ya da daha uzun timeout_ms kullan.")),
        Err(e) => Err(e),
    }
}

/// `browser.open` ayarları: çağrının `headless` değeri `browser.headless` ayarının önündedir (defterdeki parametre).
fn open_settings(s: &Settings, p: &Value) -> Settings {
    let mut out = s.clone();
    if let Some(h) = p.get("headless").and_then(Value::as_bool) {
        out.headless = h;
    }
    out
}

#[cfg(test)]
mod open_tests {
    use super::*;

    /// Beklenen (kusur 2): `headless: true` ayar false iken penceresiz açar; `headless: false` ayar true iken pencereli; parametre yoksa ayar kalır.
    #[test]
    fn the_headless_param_overrides_the_setting() {
        let off = Settings { headless: false, ..Settings::default() };
        let on = Settings { headless: true, ..Settings::default() };
        let got = [open_settings(&off, &json!({ "headless": true })).headless, open_settings(&on, &json!({ "headless": false })).headless, open_settings(&on, &json!({})).headless, open_settings(&off, &json!({})).headless];
        assert_eq!(got, [true, false, true, false]);
    }
}
