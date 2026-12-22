//! Kullanıcı girişi izleme (karar 11): düşük düzey fare ve klavye kancaları.
//!
//! - Kancalar KENDİ iş parçacığında, kendi mesaj döngüsüyle çalışır (UI Automation iş parçacığıyla aynı değil).
//! - Enjekte olaylar yok sayılır: `LLMHF_INJECTED`/`LLKHF_INJECTED` bayrağı ya da `dwExtraInfo == INJECT_SIGNATURE`.
//! - Fare: `note_own_cursor` ile verilen son konumdan `move_px` pikselden fazla uzaklaşan GERÇEK hareket
//!   `UserEvent::MouseMoved{distance}` olur.
//! - Klavye: durdurma tuşu bileşimi (`keys::parse_combo`) tam basılınca `UserEvent::StopKey`. Sol/sağ değiştirici
//!   tuşlar aynı sayılır. Ctrl basılıyken Pause tuşu Windows'ta Break (`VK_CANCEL`) gelir; ikisi de Pause sayılır.
//! - 500 ms içinde en çok bir olay gider. Kanca yordamı hızlı döner: olay ayrı bir iş parçacığında `sink`'e verilir
//!   (kanca zaman aşımına uğramasın diye).
//! - Kancalar olayı yutmaz; her zaman `CallNextHookEx` çağrılır.

use super::input::INJECT_SIGNATURE;
use crate::backend::*;
use crate::keys;
use crate::protocol::{HResult, HandsError};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CANCEL, VK_NUMLOCK, VK_PAUSE};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Art arda olay yağdırmayı keser: bu süre içinde tek olay.
pub const DEBOUNCE: Duration = Duration::from_millis(500);

// --- Saf mantık (sınanır) --------------------------------------------------------------------------

/// Durdurma tuşu izleyicisi: basılı tuş kümesini tutar, bileşim TAM basıldığı anda bir kez `true` verir.
pub struct StopTracker {
    combo: Vec<KeyCode>,
    pressed: Vec<KeyCode>,
}

impl StopTracker {
    pub fn new(combo: &[KeyCode]) -> Self {
        let mut c: Vec<KeyCode> = combo.iter().map(|k| keys::canon(*k)).collect();
        c.dedup();
        StopTracker { combo: c, pressed: vec![] }
    }

    /// Tuş olayı: `true` = bu basış bileşimi tamamladı. Tuş tekrarı (basılıyken yeniden gelen basış) saymaz.
    pub fn on_key(&mut self, key: KeyCode, down: bool) -> bool {
        let k = keys::canon(key);
        if !down {
            self.pressed.retain(|x| *x != k);
            return false;
        }
        if self.pressed.contains(&k) {
            return false;
        }
        self.pressed.push(k);
        !self.combo.is_empty() && self.combo.contains(&k) && self.combo.iter().all(|c| self.pressed.contains(c))
    }
}

/// Fare, çıpadan `move_px` pikselden fazla uzaklaştıysa uzaklık (tam piksel).
pub fn move_distance(anchor: (i32, i32), pt: (i32, i32), move_px: u32) -> Option<u32> {
    let (dx, dy) = ((pt.0 - anchor.0) as f64, (pt.1 - anchor.1) as f64);
    let d = (dx * dx + dy * dy).sqrt();
    if d > move_px as f64 { Some(d.round() as u32) } else { None }
}

/// Art arda olayı keser.
pub struct Debounce {
    last: Option<Instant>,
}

impl Debounce {
    pub fn new() -> Self {
        Debounce { last: None }
    }
    pub fn allow(&mut self, now: Instant) -> bool {
        match self.last {
            Some(t) if now.duration_since(t) < DEBOUNCE => false,
            _ => {
                self.last = Some(now);
                true
            }
        }
    }
}

impl Default for Debounce {
    fn default() -> Self {
        Self::new()
    }
}

/// Kanca verisinden tuş kimliği. Pause ve NumLock aynı tarama koduna (0x45) sahiptir; sanal tuş kodu ayırır.
pub fn key_from_hook(vk: u32, scan: u32, extended: bool) -> KeyCode {
    if vk == VK_PAUSE.0 as u32 || vk == VK_CANCEL.0 as u32 {
        return keys::PAUSE;
    }
    if vk == VK_NUMLOCK.0 as u32 {
        return KeyCode::Scan { scan: 0x45, extended: true };
    }
    KeyCode::Scan { scan: scan as u16, extended }
}

// --- Küresel durum ----------------------------------------------------------------------------------

struct State {
    tracker: StopTracker,
    move_px: u32,
    tx: Sender<UserEvent>,
    debounce: Debounce,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static ANCHOR: Mutex<Option<(i32, i32)>> = Mutex::new(None);
static STARTED: OnceLock<()> = OnceLock::new();
static TX: OnceLock<Sender<UserEvent>> = OnceLock::new();

fn emit(state: &mut State, ev: UserEvent) {
    if state.debounce.allow(Instant::now()) {
        let _ = state.tx.send(ev);
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp.0 as u32 == WM_MOUSEMOVE && lp.0 != 0 {
        let ms = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        let injected = ms.flags & LLMHF_INJECTED != 0 || ms.dwExtraInfo == INJECT_SIGNATURE;
        if !injected {
            let anchor = *ANCHOR.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(a) = anchor {
                if let Some(st) = STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    if let Some(d) = move_distance(a, (ms.pt.x, ms.pt.y), st.move_px) {
                        let before = st.debounce.last;
                        emit(st, UserEvent::MouseMoved { distance: d });
                        if st.debounce.last != before {
                            // Olay gitti: aynı hareket için yeniden ölçme (sonraki eylem yeni çıpa koyar).
                            *ANCHOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        }
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

unsafe extern "system" fn keyboard_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && lp.0 != 0 {
        let msg = wp.0 as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if down || up {
            let ks = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
            let injected = ks.flags.0 & LLKHF_INJECTED.0 != 0 || ks.dwExtraInfo == INJECT_SIGNATURE;
            if !injected {
                let key = key_from_hook(ks.vkCode, ks.scanCode, ks.flags.0 & LLKHF_EXTENDED.0 != 0);
                if let Some(st) = STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    if st.tracker.on_key(key, down) {
                        emit(st, UserEvent::StopKey);
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// İzlemeyi başlatır (süreçte bir kez). İkinci çağrı ayarları günceller ama kanca eklemez.
pub fn start(sink: UserSink, stop_key: &str, move_px: u32) -> HResult<()> {
    // Durdurma tuşu: boş = kapalı. Tarama kodlu olmalı (kancadan gelen tuşlar tarama kodludur).
    let combo = if stop_key.trim().is_empty() {
        vec![]
    } else {
        let c = keys::parse_combo(stop_key)?;
        if c.iter().any(|k| matches!(k, KeyCode::Unicode(_))) {
            return Err(HandsError::new("bad_key", "Durdurma tuşu tarama kodlu tuşlardan oluşmalı (ör. ctrl+alt+pause); ASCII olmayan karakter olmaz."));
        }
        c
    };
    DISPATCH_SINK.lock().unwrap_or_else(|e| e.into_inner()).replace(sink);
    // Olay dağıtıcı: kanca yordamı beklemesin. Kanal süreçte bir kez kurulur; sonraki çağrılar aynı kanalı kullanır.
    let tx = match TX.get() {
        Some(t) => t.clone(),
        None => {
            let (tx, rx) = channel::<UserEvent>();
            std::thread::Builder::new()
                .name("hands-monitor-sink".into())
                .spawn(move || {
                    while let Ok(ev) = rx.recv() {
                        let sink = DISPATCH_SINK.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        if let Some(s) = sink {
                            s(ev);
                        }
                    }
                })
                .map_err(|e| HandsError::new("monitor_failed", format!("İzleme iş parçacığı açılamadı: {e}")))?;
            let _ = TX.set(tx.clone());
            tx
        }
    };
    {
        let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let debounce = g.take().map(|s| s.debounce).unwrap_or_default();
        *g = Some(State { tracker: StopTracker::new(&combo), move_px, tx, debounce });
    }
    if STARTED.get().is_some() {
        return Ok(()); // kancalar zaten kurulu; yeni ayarlar yukarıda yazıldı
    }
    // Kanca iş parçacığı: kancaları kurar, mesaj döngüsünü döndürür.
    let (ready_tx, ready_rx) = channel::<Result<(), String>>();
    std::thread::Builder::new()
        .name("hands-monitor-hooks".into())
        .spawn(move || unsafe {
            let hmod = GetModuleHandleW(None).ok().map(|h| h.into());
            let mh = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), hmod, 0);
            let kh = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), hmod, 0);
            match (&mh, &kh) {
                (Ok(_), Ok(_)) => {
                    let _ = ready_tx.send(Ok(()));
                }
                (a, b) => {
                    let why = format!("fare kancası: {}; klavye kancası: {}", a.as_ref().err().map(|e| e.to_string()).unwrap_or("tamam".into()), b.as_ref().err().map(|e| e.to_string()).unwrap_or("tamam".into()));
                    let _ = ready_tx.send(Err(why));
                    if let Ok(h) = mh {
                        let _ = UnhookWindowsHookEx(h);
                    }
                    if let Ok(h) = kh {
                        let _ = UnhookWindowsHookEx(h);
                    }
                    return;
                }
            }
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        })
        .map_err(|e| HandsError::new("monitor_failed", format!("Kanca iş parçacığı açılamadı: {e}")))?;
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => {
            let _ = STARTED.set(());
            Ok(())
        }
        Ok(Err(why)) => Err(HandsError::new("monitor_failed", format!("Kullanıcı girişi kancaları kurulamadı ({why}).")))
        ,
        Err(_) => Err(HandsError::new("monitor_failed", "Kullanıcı girişi kancaları 5 saniyede kurulamadı.")),
    }
}

static DISPATCH_SINK: Mutex<Option<UserSink>> = Mutex::new(None);

/// Eller kendi fare eylemini bitirdi: kullanıcı hareketi ölçümünün çıpası.
pub fn note_own_cursor(x: i32, y: i32) {
    *ANCHOR.lock().unwrap_or_else(|e| e.into_inner()) = Some((x, y));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(scan: u16, extended: bool) -> KeyCode {
        KeyCode::Scan { scan, extended }
    }

    #[test]
    fn stop_combo_fires_once_when_complete() {
        let combo = keys::parse_combo("ctrl+alt+pause").unwrap();
        let mut t = StopTracker::new(&combo);
        assert!(!t.on_key(k(0x1D, false), true), "yalnız ctrl: tetiklenmez");
        assert!(!t.on_key(k(0x38, false), true), "ctrl+alt: tetiklenmez");
        assert!(t.on_key(keys::PAUSE, true), "üçü de basılı: tetiklenir");
        assert!(!t.on_key(keys::PAUSE, true), "tuş tekrarı yeniden tetiklemez");
        assert!(!t.on_key(keys::PAUSE, false));
        assert!(t.on_key(keys::PAUSE, true), "bırakıp yeniden basınca tekrar tetiklenir");
    }

    #[test]
    fn stop_combo_order_independent_and_left_right_equal() {
        let combo = keys::parse_combo("ctrl+alt+pause").unwrap();
        let mut t = StopTracker::new(&combo);
        assert!(!t.on_key(keys::PAUSE, true));
        assert!(!t.on_key(k(0x38, true), true), "sağ alt = alt");
        assert!(t.on_key(k(0x1D, true), true), "sağ ctrl = ctrl; sıra önemsiz");
    }

    #[test]
    fn stop_combo_released_key_does_not_fire() {
        let combo = keys::parse_combo("ctrl+shift+f12").unwrap();
        let mut t = StopTracker::new(&combo);
        t.on_key(k(0x1D, false), true);
        t.on_key(k(0x2A, false), true);
        t.on_key(k(0x1D, false), false); // ctrl bırakıldı
        assert!(!t.on_key(k(0x58, false), true), "ctrl bırakılmışken f12 tetiklemez");
        // Başka tuş bileşimi tamamlamaz.
        let mut t2 = StopTracker::new(&combo);
        assert!(!t2.on_key(k(0x1E, false), true));
        assert!(!t2.on_key(k(0x1D, false), true));
    }

    #[test]
    fn empty_combo_never_fires() {
        let mut t = StopTracker::new(&[]);
        assert!(!t.on_key(keys::PAUSE, true));
    }

    #[test]
    fn ctrl_pause_arrives_as_break_and_still_matches() {
        // Ctrl basılıyken Pause tuşu VK_CANCEL (Break) olarak gelir.
        assert_eq!(key_from_hook(VK_CANCEL.0 as u32, 0x46, true), keys::PAUSE);
        assert_eq!(key_from_hook(VK_PAUSE.0 as u32, 0x45, false), keys::PAUSE);
        assert_eq!(key_from_hook(VK_NUMLOCK.0 as u32, 0x45, false), k(0x45, true));
        assert_eq!(key_from_hook(0x41, 0x1E, false), k(0x1E, false));
    }

    #[test]
    fn move_distance_threshold() {
        // 3-4-5 üçgeni: uzaklık 5.
        assert_eq!(move_distance((100, 100), (103, 104), 4), Some(5));
        assert_eq!(move_distance((100, 100), (103, 104), 5), None, "eşitlik: eşik aşılmadı");
        assert_eq!(move_distance((0, 0), (40, 0), 40), None);
        assert_eq!(move_distance((0, 0), (41, 0), 40), Some(41));
        assert_eq!(move_distance((-500, 0), (-400, 0), 40), Some(100), "negatif koordinat");
    }

    #[test]
    fn debounce_one_event_per_500ms() {
        let mut d = Debounce::new();
        let t0 = Instant::now();
        assert!(d.allow(t0));
        assert!(!d.allow(t0 + Duration::from_millis(100)));
        assert!(!d.allow(t0 + Duration::from_millis(499)));
        assert!(d.allow(t0 + Duration::from_millis(500)));
        assert!(!d.allow(t0 + Duration::from_millis(600)));
    }

    #[test]
    fn bad_stop_key_is_error() {
        let sink: UserSink = std::sync::Arc::new(|_| {});
        assert_eq!(start(sink.clone(), "ctrl+bilinmeyen", 40).unwrap_err().code, "bad_key");
        assert_eq!(start(sink, "ctrl+ç", 40).unwrap_err().code, "bad_key");
    }

    /// Kanca kurar (salt gözlem) ve KENDİ enjekte girişini göndererek hiçbir olay gelmediğini doğrular.
    #[test]
    #[ignore = "gerçek masaüstü: Han koşar"]
    fn real_hooks_ignore_own_injected_input() {
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        super::super::input::init_dpi();
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let sink: UserSink = Arc::new(move |_ev| {
            n2.fetch_add(1, Ordering::SeqCst);
        });
        start(sink, "ctrl+alt+pause", 10).expect("kancalar kurulmalı");
        let (x, y) = super::super::screen::cursor_pos().unwrap();
        note_own_cursor(x, y);
        // Kendi imzalı hareket: 300 piksel uzağa; olay gelmemeli.
        super::super::input::mouse_move(x + 300, y).unwrap();
        // Kendi imzalı tuşlar: bileşim yazılsa bile durdurma olayı gelmemeli.
        for kc in keys::parse_combo("ctrl+alt+pause").unwrap() {
            super::super::input::key_event(kc, true).unwrap();
        }
        for kc in keys::parse_combo("ctrl+alt+pause").unwrap().into_iter().rev() {
            super::super::input::key_event(kc, false).unwrap();
        }
        std::thread::sleep(Duration::from_millis(800));
        super::super::input::mouse_move(x, y).unwrap();
        assert_eq!(n.load(Ordering::SeqCst), 0, "kendi girişimiz olay üretmemeli");
    }
}
