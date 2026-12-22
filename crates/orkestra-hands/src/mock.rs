//! Sahte arka uç (MIMARI §16.1, karar 15): aynı arayüzün kayıt tutan uygulaması. Gerçek masaüstüne
//! hiçbir şey göndermez. Çekirdek sınamaları ve birim sınamaları bunu kullanır.
//!
//! - Her çağrı `log()` listesine tek satır olarak yazılır (`mouse_move 10 20`, `key_down scan:30` ...);
//!   `ORKESTRA_HANDS_LOG` ortam değişkeni bir dosya yolu verirse aynı satırlar dosyaya da eklenir.
//! - `ORKESTRA_HANDS_FIXTURE` bir JSON dosyası verirse `Fixture` ondan okunur; yoksa varsayılan düzen:
//!   iki ekran (birincil 1920x1080 ölçek 1.0; solunda negatif koordinatlı 1280x1024 ölçek 1.25), iki pencere.
//! - Ekran içeriği `frame` sayısından türer; her fare düğmesi ve tuş olayı `frame`i artırır (ekran "değişti").

use crate::backend::*;
use crate::protocol::{HResult, HandsError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Fixture {
    pub screens: Vec<ScreenInfo>,
    pub windows: Vec<WindowInfo>,
    /// Pencere kimliği → öğe ağacı.
    pub trees: BTreeMap<String, Vec<ElementNode>>,
    /// Bu anahtarlı öğelerde arka plan kalıbı yoktur (`no_pattern`).
    pub no_pattern_keys: Vec<String>,
    pub processes: Vec<ProcessInfo>,
}

impl Default for Fixture {
    fn default() -> Self {
        let screens = vec![
            ScreenInfo { id: "screen:0".into(), name: "Sahte 1".into(), rect: Rect::new(0, 0, 1920, 1080), scale: 1.0, rotation: 0, primary: true },
            ScreenInfo { id: "screen:1".into(), name: "Sahte 2".into(), rect: Rect::new(-1280, 0, 1280, 1024), scale: 1.25, rotation: 0, primary: false },
        ];
        let win = |id: &str, title: &str, process: &str, pid: u32, rect: Rect, fg: bool, elevated: bool| WindowInfo {
            id: id.into(),
            title: title.into(),
            class: "SahteSinif".into(),
            pid,
            process: process.into(),
            rect,
            visible: true,
            minimized: false,
            maximized: false,
            foreground: fg,
            elevated,
            screen: Some("screen:0".into()),
        };
        let windows = vec![
            win("w:1001", "Sınama Penceresi", "sinama.exe", 4001, Rect::new(100, 100, 800, 600), true, false),
            win("w:1002", "Yönetici Penceresi", "yonetici.exe", 4002, Rect::new(1000, 100, 600, 400), false, true),
        ];
        let node = |index: u32, parent: Option<u32>, depth: u32, name: &str, role: &str, value: Option<&str>, states: &[&str], actions: &[&str], rect: Rect| ElementNode {
            index,
            key: format!("k{index}"),
            parent,
            depth,
            name: name.into(),
            role: role.into(),
            automation_id: format!("id{index}"),
            class: String::new(),
            value: value.map(str::to_string),
            states: states.iter().map(|s| s.to_string()).collect(),
            actions: actions.iter().map(|s| s.to_string()).collect(),
            rect,
        };
        let nodes = vec![
            node(0, None, 0, "Sınama Penceresi", "Window", None, &["enabled"], &["focus"], Rect::new(100, 100, 800, 600)),
            node(1, Some(0), 1, "Tamam", "Button", None, &["enabled"], &["invoke", "focus"], Rect::new(700, 600, 80, 30)),
            node(2, Some(0), 1, "Ad", "Edit", Some(""), &["enabled"], &["set_value", "focus"], Rect::new(200, 200, 300, 28)),
            node(3, Some(0), 1, "Kabul ediyorum", "CheckBox", None, &["enabled", "unchecked"], &["toggle", "focus"], Rect::new(200, 250, 200, 24)),
            node(4, Some(0), 1, "Ayrıntılar", "TreeItem", None, &["enabled", "collapsed"], &["expand", "select"], Rect::new(200, 300, 200, 24)),
        ];
        let mut trees = BTreeMap::new();
        trees.insert("w:1001".to_string(), nodes);
        Fixture { screens, windows, trees, no_pattern_keys: vec![], processes: vec![] }
    }
}

struct State {
    fixture: Fixture,
    log: Vec<String>,
    cursor: (i32, i32),
    frame: u64,
    clipboard: Option<String>,
    registry: BTreeMap<String, Value>,
    notifications: Vec<(String, String)>,
    killed: Vec<u32>,
    indicator: Option<String>,
    sink: Option<UserSink>,
}

pub struct MockBackend {
    st: Mutex<State>,
    log_file: Option<String>,
}

impl MockBackend {
    pub fn new() -> Self {
        let fixture = std::env::var("ORKESTRA_HANDS_FIXTURE")
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Fixture>(&t).ok())
            .unwrap_or_default();
        Self::with_fixture(fixture)
    }

    pub fn with_fixture(fixture: Fixture) -> Self {
        let cursor = (fixture.screens.first().map(|s| s.rect.x + 10).unwrap_or(0), 10);
        MockBackend {
            st: Mutex::new(State { fixture, log: vec![], cursor, frame: 0, clipboard: None, registry: BTreeMap::new(), notifications: vec![], killed: vec![], indicator: None, sink: None }),
            log_file: std::env::var("ORKESTRA_HANDS_LOG").ok().filter(|s| !s.is_empty()),
        }
    }

    fn s(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn record(&self, line: String) {
        if let Some(f) = &self.log_file {
            use std::io::Write;
            if let Ok(mut h) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
                let _ = writeln!(h, "{line}");
            }
        }
        self.s().log.push(line);
    }

    /// Kayıt satırları (sınama için).
    pub fn log(&self) -> Vec<String> {
        self.s().log.clone()
    }
    pub fn clear_log(&self) {
        self.s().log.clear();
    }
    pub fn frame(&self) -> u64 {
        self.s().frame
    }
    /// Ekran içeriğini değiştirir (bir pencere kendiliğinden güncellendi gibi).
    pub fn bump_frame(&self) {
        self.s().frame += 1;
    }
    pub fn killed(&self) -> Vec<u32> {
        self.s().killed.clone()
    }
    pub fn notifications(&self) -> Vec<(String, String)> {
        self.s().notifications.clone()
    }
    pub fn indicator_text(&self) -> Option<String> {
        self.s().indicator.clone()
    }
    /// Sınama: kullanıcı girişi olayı gönderir (sahte izleyici).
    pub fn emit_user(&self, ev: UserEvent) {
        let sink = self.s().sink.clone();
        if let Some(f) = sink {
            f(ev);
        }
    }

    fn screen_of(&self, id: &str) -> HResult<ScreenInfo> {
        self.s().fixture.screens.iter().find(|s| s.id == id).cloned().ok_or_else(|| HandsError::not_found(format!("{id} adlı ekran yok.")))
    }
}

impl Default for MockBackend {
    fn default() -> Self {
        Self::new()
    }
}

fn paint(width: u32, height: u32, frame: u64, seed: i64) -> Vec<u8> {
    let mut v = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let r = ((x as u64 * 255) / width.max(1) as u64) as u8;
            let g = ((y as u64 * 255) / height.max(1) as u64) as u8;
            let b = ((frame * 37 + seed.unsigned_abs()) % 256) as u8;
            v.extend_from_slice(&[r, g, b, 255]);
        }
    }
    v
}

impl Backend for MockBackend {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn screens(&self) -> HResult<Vec<ScreenInfo>> {
        self.record("screens".into());
        Ok(self.s().fixture.screens.clone())
    }

    fn capture(&self, target: &CaptureTarget) -> HResult<RawImage> {
        self.record(format!("capture {target:?}"));
        let frame = self.s().frame;
        let rect = match target {
            CaptureTarget::Desktop => {
                let sc = self.s().fixture.screens.clone();
                let l = sc.iter().map(|s| s.rect.x).min().unwrap_or(0);
                let t = sc.iter().map(|s| s.rect.y).min().unwrap_or(0);
                let r = sc.iter().map(|s| s.rect.right()).max().unwrap_or(0);
                let b = sc.iter().map(|s| s.rect.bottom()).max().unwrap_or(0);
                Rect::new(l, t, r - l, b - t)
            }
            CaptureTarget::Screen(id) => self.screen_of(id)?.rect,
            CaptureTarget::Window(id) => self
                .s()
                .fixture
                .windows
                .iter()
                .find(|w| &w.id == id)
                .map(|w| w.rect)
                .ok_or_else(|| HandsError::not_found(format!("{id} adlı pencere yok.")))?,
            CaptureTarget::Region(r) => *r,
        };
        if rect.w <= 0 || rect.h <= 0 {
            return Err(HandsError::bad_params("Yakalanacak alanın boyutu sıfır."));
        }
        Ok(RawImage { width: rect.w as u32, height: rect.h as u32, rgba: paint(rect.w as u32, rect.h as u32, frame, rect.x as i64 + rect.y as i64), origin: (rect.x, rect.y) })
    }

    fn cursor_pos(&self) -> HResult<(i32, i32)> {
        Ok(self.s().cursor)
    }

    fn mouse_move(&self, x: i32, y: i32) -> HResult<()> {
        self.record(format!("mouse_move {x} {y}"));
        self.s().cursor = (x, y);
        Ok(())
    }

    fn mouse_button(&self, button: Button, down: bool) -> HResult<()> {
        self.record(format!("mouse_{} {:?}", if down { "down" } else { "up" }, button).to_lowercase());
        self.s().frame += 1;
        Ok(())
    }

    fn mouse_wheel(&self, dx: i32, dy: i32) -> HResult<()> {
        self.record(format!("mouse_wheel {dx} {dy}"));
        self.s().frame += 1;
        Ok(())
    }

    fn key_event(&self, key: KeyCode, down: bool) -> HResult<()> {
        let k = match key {
            KeyCode::Scan { scan, extended } => format!("scan:{scan}{}", if extended { "e" } else { "" }),
            KeyCode::Unicode(u) => format!("u:{u:04x}"),
        };
        self.record(format!("key_{} {k}", if down { "down" } else { "up" }));
        self.s().frame += 1;
        Ok(())
    }

    fn window_at(&self, x: i32, y: i32) -> HResult<Option<WindowInfo>> {
        Ok(self.s().fixture.windows.iter().find(|w| w.visible && w.rect.contains(x, y)).cloned())
    }

    fn foreground_window(&self) -> HResult<Option<WindowInfo>> {
        Ok(self.s().fixture.windows.iter().find(|w| w.foreground).cloned())
    }

    fn windows(&self) -> HResult<Vec<WindowInfo>> {
        self.record("windows".into());
        Ok(self.s().fixture.windows.clone())
    }

    fn window_op(&self, id: &str, op: &WindowOp) -> HResult<WindowInfo> {
        self.record(format!("window_op {id} {op:?}"));
        let mut st = self.s();
        let n = st.fixture.windows.len();
        let idx = st.fixture.windows.iter().position(|w| w.id == id).ok_or_else(|| HandsError::not_found(format!("{id} adlı pencere yok.")))?;
        match op {
            WindowOp::Focus => {
                for w in st.fixture.windows.iter_mut() {
                    w.foreground = false;
                }
                st.fixture.windows[idx].foreground = true;
            }
            WindowOp::Move { x, y } => {
                st.fixture.windows[idx].rect.x = *x;
                st.fixture.windows[idx].rect.y = *y;
            }
            WindowOp::Resize { w, h } => {
                st.fixture.windows[idx].rect.w = *w;
                st.fixture.windows[idx].rect.h = *h;
            }
            WindowOp::Minimize => st.fixture.windows[idx].minimized = true,
            WindowOp::Maximize => st.fixture.windows[idx].maximized = true,
            WindowOp::Restore => {
                st.fixture.windows[idx].minimized = false;
                st.fixture.windows[idx].maximized = false;
            }
            WindowOp::Close => {
                let w = st.fixture.windows.remove(idx);
                let _ = n;
                return Ok(w);
            }
        }
        Ok(st.fixture.windows[idx].clone())
    }

    fn apps(&self) -> HResult<Vec<AppInfo>> {
        self.record("apps".into());
        let st = self.s();
        let mut out: Vec<AppInfo> = Vec::new();
        for w in &st.fixture.windows {
            match out.iter_mut().find(|a| a.pid == w.pid) {
                Some(a) => a.windows.push(w.id.clone()),
                None => out.push(AppInfo { name: w.process.clone(), pid: w.pid, path: None, windows: vec![w.id.clone()] }),
            }
        }
        Ok(out)
    }

    fn launch(&self, spec: &LaunchSpec) -> HResult<AppInfo> {
        self.record(format!("launch {} {:?}", spec.target, spec.args));
        Ok(AppInfo { name: spec.target.clone(), pid: 9000, path: Some(spec.target.clone()), windows: vec![] })
    }

    fn tree(&self, window: &str, opts: &TreeOpts) -> HResult<Tree> {
        self.record(format!("tree {window}"));
        let st = self.s();
        let all = st.fixture.trees.get(window).cloned().ok_or_else(|| HandsError::not_found(format!("{window} penceresinin öğe ağacı yok.")))?;
        let mut nodes: Vec<ElementNode> = all
            .into_iter()
            .filter(|n| opts.depth == 0 || n.depth < opts.depth)
            .filter(|n| match &opts.query {
                Some(q) if !q.is_empty() => {
                    let q = q.to_lowercase();
                    n.name.to_lowercase().contains(&q) || n.role.to_lowercase().contains(&q) || n.value.as_deref().unwrap_or("").to_lowercase().contains(&q)
                }
                _ => true,
            })
            .collect();
        let mut truncated = false;
        if opts.max_elements > 0 && nodes.len() > opts.max_elements as usize {
            nodes.truncate(opts.max_elements as usize);
            truncated = true;
        }
        Ok(Tree { window: window.to_string(), nodes, truncated })
    }

    fn element_action(&self, window: &str, key: &str, action: &ElementAction) -> HResult<Delivery> {
        self.record(format!("element {window} {key} {action:?}"));
        let mut st = self.s();
        if st.fixture.no_pattern_keys.iter().any(|k| k == key) {
            return Err(HandsError::new("no_pattern", "Öğede arka plan kalıbı yok."));
        }
        let nodes = st.fixture.trees.get_mut(window).ok_or_else(|| HandsError::not_found(format!("{window} penceresinin öğe ağacı yok.")))?;
        let node = nodes.iter_mut().find(|n| n.key == key).ok_or_else(|| HandsError::not_found(format!("{key} anahtarlı öğe yok.")))?;
        let set = |states: &mut Vec<String>, remove: &[&str], add: &str| {
            states.retain(|s| !remove.contains(&s.as_str()));
            states.push(add.to_string());
        };
        match action {
            ElementAction::SetValue(v) => node.value = Some(v.clone()),
            ElementAction::Toggle(t) => {
                let now = node.states.iter().any(|s| s == "checked");
                let to = t.unwrap_or(!now);
                set(&mut node.states, &["checked", "unchecked"], if to { "checked" } else { "unchecked" });
            }
            ElementAction::Expand(e) => set(&mut node.states, &["expanded", "collapsed"], if *e { "expanded" } else { "collapsed" }),
            ElementAction::Select => set(&mut node.states, &["selected"], "selected"),
            ElementAction::Invoke | ElementAction::Scroll { .. } | ElementAction::Focus => {}
        }
        st.frame += 1;
        Ok(Delivery::Background)
    }

    fn processes(&self) -> HResult<Vec<ProcessInfo>> {
        self.record("processes".into());
        let st = self.s();
        if !st.fixture.processes.is_empty() {
            return Ok(st.fixture.processes.clone());
        }
        Ok(vec![ProcessInfo { pid: 4001, parent: 1, name: "sinama.exe".into(), path: None, threads: 4, memory_bytes: Some(1 << 20) }])
    }

    fn kill_process(&self, pid: u32) -> HResult<()> {
        self.record(format!("kill {pid}"));
        self.s().killed.push(pid);
        Ok(())
    }

    fn clipboard_get(&self) -> HResult<Option<String>> {
        Ok(self.s().clipboard.clone())
    }

    fn clipboard_set(&self, text: &str) -> HResult<()> {
        self.record(format!("clipboard_set {text}"));
        self.s().clipboard = Some(text.to_string());
        Ok(())
    }

    fn notify(&self, title: &str, body: &str) -> HResult<()> {
        self.record(format!("notify {title} | {body}"));
        self.s().notifications.push((title.into(), body.into()));
        Ok(())
    }

    fn registry_get(&self, key: &str, name: &str) -> HResult<Value> {
        self.record(format!("registry_get {key} {name}"));
        self.s().registry.get(&format!("{key}\\{name}")).cloned().ok_or_else(|| HandsError::not_found("Kayıt defteri değeri yok."))
    }

    fn registry_set(&self, key: &str, name: &str, kind: &str, value: &Value) -> HResult<()> {
        self.record(format!("registry_set {key} {name} {kind} {value}"));
        self.s().registry.insert(format!("{key}\\{name}"), json!({"kind": kind, "value": value}));
        Ok(())
    }

    fn registry_delete(&self, key: &str, name: Option<&str>) -> HResult<()> {
        self.record(format!("registry_delete {key} {}", name.unwrap_or("<anahtar>")));
        let mut st = self.s();
        match name {
            Some(n) => {
                st.registry.remove(&format!("{key}\\{n}"));
            }
            None => st.registry.retain(|k, _| !k.starts_with(&format!("{key}\\"))),
        }
        Ok(())
    }

    fn start_user_monitor(&self, sink: UserSink, stop_key: &str, move_px: u32) -> HResult<()> {
        self.record(format!("start_user_monitor {stop_key} {move_px}"));
        self.s().sink = Some(sink);
        Ok(())
    }

    fn note_own_cursor(&self, x: i32, y: i32) {
        self.record(format!("note_own_cursor {x} {y}"));
    }

    fn indicator(&self, on: bool, text: &str) -> HResult<()> {
        self.record(format!("indicator {on} {text}"));
        self.s().indicator = if on { Some(text.to_string()) } else { None };
        Ok(())
    }
}
