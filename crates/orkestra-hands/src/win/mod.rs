//! Windows arka ucu (MIMARI §16.1). Windows dışında `WindowsBackend` her çağrıda "bu işletim sisteminde
//! yok" hatası döner (derleme kırılmaz). Her alt modül ayrı bir parçanın dosyasıdır:
//! `screen` (ekran yakalama), `input` (SendInput), `monitor` (kullanıcı girişi izleme),
//! `uia` (UI Automation), `system` (pencere, süreç, pano, bildirim, kayıt defteri), `indicator` (gösterge).

use crate::backend::*;
use crate::protocol::HResult;
use serde_json::Value;

#[cfg(windows)]
mod indicator;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod monitor;
#[cfg(windows)]
mod screen;
#[cfg(windows)]
mod system;
#[cfg(windows)]
mod uia;

/// Program açılışında bir kez: işlem başına her ekran için DPI bilinçli (fiziksel piksel).
#[cfg(windows)]
pub fn init_process() {
    input::init_dpi();
}

/// Sınama: bu iş parçacığında masaüstü kopyalama oturumunun (DXGI `DuplicateOutput`) kaç kez açıldığı.
#[cfg(windows)]
pub fn duplicate_calls() -> u64 {
    screen::duplicate_calls()
}

#[derive(Default)]
pub struct WindowsBackend;

impl WindowsBackend {
    pub fn new() -> Self {
        WindowsBackend
    }
}

#[cfg(not(windows))]
macro_rules! nope {
    ($what:expr) => {
        Err(HandsError::unsupported($what))
    };
}

#[cfg(windows)]
impl Backend for WindowsBackend {
    fn name(&self) -> &'static str {
        "windows"
    }
    fn screens(&self) -> HResult<Vec<ScreenInfo>> {
        screen::screens()
    }
    fn capture(&self, target: &CaptureTarget) -> HResult<RawImage> {
        screen::capture(target)
    }
    fn cursor_pos(&self) -> HResult<(i32, i32)> {
        screen::cursor_pos()
    }
    fn mouse_move(&self, x: i32, y: i32) -> HResult<()> {
        input::mouse_move(x, y)
    }
    fn mouse_button(&self, button: Button, down: bool) -> HResult<()> {
        input::mouse_button(button, down)
    }
    fn mouse_wheel(&self, dx: i32, dy: i32) -> HResult<()> {
        input::mouse_wheel(dx, dy)
    }
    fn key_event(&self, key: KeyCode, down: bool) -> HResult<()> {
        input::key_event(key, down)
    }
    fn window_at(&self, x: i32, y: i32) -> HResult<Option<WindowInfo>> {
        system::window_at(x, y)
    }
    fn foreground_window(&self) -> HResult<Option<WindowInfo>> {
        system::foreground_window()
    }
    fn windows(&self) -> HResult<Vec<WindowInfo>> {
        system::windows()
    }
    fn window_op(&self, id: &str, op: &WindowOp) -> HResult<WindowInfo> {
        system::window_op(id, op)
    }
    fn apps(&self) -> HResult<Vec<AppInfo>> {
        system::apps()
    }
    fn launch(&self, spec: &LaunchSpec) -> HResult<AppInfo> {
        system::launch(spec)
    }
    fn tree(&self, window: &str, opts: &TreeOpts) -> HResult<Tree> {
        uia::tree(window, opts)
    }
    fn element_action(&self, window: &str, key: &str, action: &ElementAction) -> HResult<Delivery> {
        uia::element_action(window, key, action)
    }
    fn processes(&self) -> HResult<Vec<ProcessInfo>> {
        system::processes()
    }
    fn kill_process(&self, pid: u32) -> HResult<()> {
        system::kill_process(pid)
    }
    fn clipboard_get(&self) -> HResult<Option<String>> {
        system::clipboard_get()
    }
    fn clipboard_set(&self, text: &str) -> HResult<()> {
        system::clipboard_set(text)
    }
    fn notify(&self, title: &str, body: &str) -> HResult<()> {
        system::notify(title, body)
    }
    fn registry_get(&self, key: &str, name: &str) -> HResult<Value> {
        system::registry_get(key, name)
    }
    fn registry_set(&self, key: &str, name: &str, kind: &str, value: &Value) -> HResult<()> {
        system::registry_set(key, name, kind, value)
    }
    fn registry_delete(&self, key: &str, name: Option<&str>) -> HResult<()> {
        system::registry_delete(key, name)
    }
    fn start_user_monitor(&self, sink: UserSink, stop_key: &str, move_px: u32) -> HResult<()> {
        monitor::start(sink, stop_key, move_px)
    }
    fn note_own_cursor(&self, x: i32, y: i32) {
        monitor::note_own_cursor(x, y)
    }
    fn indicator(&self, on: bool, text: &str) -> HResult<()> {
        indicator::set(on, text)
    }
}

#[cfg(not(windows))]
impl Backend for WindowsBackend {
    fn name(&self) -> &'static str {
        "none"
    }
    fn screens(&self) -> HResult<Vec<ScreenInfo>> {
        nope!("pc.screens")
    }
    fn capture(&self, _t: &CaptureTarget) -> HResult<RawImage> {
        nope!("pc.screenshot")
    }
    fn cursor_pos(&self) -> HResult<(i32, i32)> {
        nope!("pc.cursor")
    }
    fn mouse_move(&self, _x: i32, _y: i32) -> HResult<()> {
        nope!("pc.move")
    }
    fn mouse_button(&self, _b: Button, _d: bool) -> HResult<()> {
        nope!("pc.click")
    }
    fn mouse_wheel(&self, _dx: i32, _dy: i32) -> HResult<()> {
        nope!("pc.scroll")
    }
    fn key_event(&self, _k: KeyCode, _d: bool) -> HResult<()> {
        nope!("pc.key")
    }
    fn window_at(&self, _x: i32, _y: i32) -> HResult<Option<WindowInfo>> {
        nope!("pc.windows")
    }
    fn foreground_window(&self) -> HResult<Option<WindowInfo>> {
        nope!("pc.windows")
    }
    fn windows(&self) -> HResult<Vec<WindowInfo>> {
        nope!("pc.windows")
    }
    fn window_op(&self, _id: &str, _op: &WindowOp) -> HResult<WindowInfo> {
        nope!("pc.window")
    }
    fn apps(&self) -> HResult<Vec<AppInfo>> {
        nope!("pc.apps")
    }
    fn launch(&self, _s: &LaunchSpec) -> HResult<AppInfo> {
        nope!("pc.app.launch")
    }
    fn tree(&self, _w: &str, _o: &TreeOpts) -> HResult<Tree> {
        nope!("pc.tree")
    }
    fn element_action(&self, _w: &str, _k: &str, _a: &ElementAction) -> HResult<Delivery> {
        nope!("pc.element")
    }
    fn processes(&self) -> HResult<Vec<ProcessInfo>> {
        nope!("pc.process.list")
    }
    fn kill_process(&self, _p: u32) -> HResult<()> {
        nope!("pc.process.kill")
    }
    fn clipboard_get(&self) -> HResult<Option<String>> {
        nope!("pc.clipboard.get")
    }
    fn clipboard_set(&self, _t: &str) -> HResult<()> {
        nope!("pc.clipboard.set")
    }
    fn notify(&self, _t: &str, _b: &str) -> HResult<()> {
        nope!("pc.notify")
    }
    fn registry_get(&self, _k: &str, _n: &str) -> HResult<Value> {
        nope!("pc.registry.get")
    }
    fn registry_set(&self, _k: &str, _n: &str, _kind: &str, _v: &Value) -> HResult<()> {
        nope!("pc.registry.set")
    }
    fn registry_delete(&self, _k: &str, _n: Option<&str>) -> HResult<()> {
        nope!("pc.registry.delete")
    }
    fn start_user_monitor(&self, _s: UserSink, _k: &str, _m: u32) -> HResult<()> {
        Ok(())
    }
    fn note_own_cursor(&self, _x: i32, _y: i32) {}
    fn indicator(&self, _on: bool, _t: &str) -> HResult<()> {
        Ok(())
    }
}
