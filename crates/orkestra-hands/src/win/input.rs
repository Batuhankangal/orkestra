//! Giriş gönderme (SendInput). Fare ve klavye olayı enjekte eder; bu yüzden gerçek giriş sınamaları `#[ignore]`'dur.
//!
//! - Fare: `MOUSEEVENTF_ABSOLUTE | VIRTUALDESK`, koordinat 0-65535 aralığına sanal masaüstü sınırından çevrilir.
//! - Tekerlek: `WHEEL`/`HWHEEL`, adım * 120. Arka uç sözleşmesi: `dy > 0` aşağı, `dx > 0` sağa
//!   (Windows'ta dikey tekerlek yukarı pozitiftir; bu yüzden işaret çevrilir).
//! - Klavye: tarama kodu (`KEYEVENTF_SCANCODE`, gerekirse `EXTENDEDKEY`) ya da Unicode (`KEYEVENTF_UNICODE`).
//! - Gönderilen her olayın `dwExtraInfo` alanında `INJECT_SIGNATURE` vardır; `monitor.rs` bu imzayı kendi girişi
//!   sayıp yok sayar. UAC ve güvenli masaüstünü aşan hiçbir kod yoktur: yönetici penceresine giriş ulaşmaz.

use crate::backend::*;
use crate::protocol::{HResult, HandsError};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Eller'in gönderdiği her girişin `dwExtraInfo` imzası ("ORKH").
pub const INJECT_SIGNATURE: usize = 0x4F52_4B48;

/// Süreç başına bir kez: her ekran için DPI bilinçli (fiziksel piksel). Zaten ayarlıysa sessizce geçer.
pub fn init_dpi() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// Fiziksel pikseli 0-65535 mutlak aralığa çevirir. Windows mutlak değeri `piksel = n * boyut / 65536`
/// (aşağı yuvarlama) ile pikselin içine koyar; piksel MERKEZİ seçilir ki yuvarlama hatası pikseli kaydırmasın:
/// `n = ((2*off + 1) * 65536) / (2*boyut)`.
pub fn normalize(px: i32, origin: i32, size: i32) -> i32 {
    let size = size.max(1) as i64;
    let off = (px as i64 - origin as i64).clamp(0, size - 1);
    (((2 * off + 1) * 65536) / (2 * size)).clamp(0, 65535) as i32
}

/// Tersi: mutlak değerin Windows'ta düştüğü piksel (sınama için).
#[cfg(test)]
pub fn denormalize(n: i32, size: i32) -> i32 {
    ((n as i64 * size as i64) / 65536) as i32
}

fn virtual_rect() -> (i32, i32, i32, i32) {
    unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)) }
}

fn send(inputs: &[INPUT]) -> HResult<()> {
    let n = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if n as usize != inputs.len() {
        let code = unsafe { GetLastError() }.0;
        return Err(HandsError::new(
            "input_failed",
            format!("Giriş gönderilemedi (SendInput {n}/{} olay, hata kodu {code}). Hedef pencere yönetici yetkisinde ya da güvenli masaüstü açık olabilir.", inputs.len()),
        ));
    }
    Ok(())
}

fn mouse_input(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: INJECT_SIGNATURE } },
    }
}

fn cursor() -> Option<(i32, i32)> {
    let mut p = windows::Win32::Foundation::POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok().map(|_| (p.x, p.y))
}

pub fn mouse_move(x: i32, y: i32) -> HResult<()> {
    let (vx, vy, vw, vh) = virtual_rect();
    if vw <= 0 || vh <= 0 {
        return Err(HandsError::new("input_failed", "Sanal masaüstü boyutu okunamadı."));
    }
    if x < vx || y < vy || x >= vx + vw || y >= vy + vh {
        return Err(HandsError::new("out_of_desktop", format!("({x}, {y}) noktası masaüstünün dışında; masaüstü x={vx}, y={vy}, {vw}x{vh} pikseldir.")));
    }
    let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    let (mut nx, mut ny) = (normalize(x, vx, vw), normalize(y, vy, vh));
    send(&[mouse_input(nx, ny, 0, flags)])?;
    // Sistemin yuvarlaması farklıysa imleç bir piksel kayabilir: gerçek konumu okuyup en çok iki kez düzelt.
    for _ in 0..2 {
        match cursor() {
            Some((cx, cy)) if (cx, cy) != (x, y) => {
                let step = |d: i32, size: i32| -> i32 {
                    if d == 0 {
                        0
                    } else {
                        let v = (d as i64 * 65536 / size as i64) as i32;
                        if v == 0 { d.signum() } else { v }
                    }
                };
                nx = (nx + step(x - cx, vw)).clamp(0, 65535);
                ny = (ny + step(y - cy, vh)).clamp(0, 65535);
                send(&[mouse_input(nx, ny, 0, flags)])?;
            }
            _ => break,
        }
    }
    Ok(())
}

pub fn mouse_button(b: Button, down: bool) -> HResult<()> {
    let flags = match (b, down) {
        (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (Button::Left, false) => MOUSEEVENTF_LEFTUP,
        (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
        (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    };
    send(&[mouse_input(0, 0, 0, flags)])
}

/// Tekerlek: `dy > 0` aşağı, `dx > 0` sağa; birim tekerlek adımıdır (adım * 120).
pub fn mouse_wheel(dx: i32, dy: i32) -> HResult<()> {
    let mut v = Vec::new();
    if dy != 0 {
        v.push(mouse_input(0, 0, dy.saturating_neg().saturating_mul(120), MOUSEEVENTF_WHEEL));
    }
    if dx != 0 {
        v.push(mouse_input(0, 0, dx.saturating_mul(120), MOUSEEVENTF_HWHEEL));
    }
    if v.is_empty() {
        return Ok(());
    }
    send(&v)
}

fn key_input(k: KeyCode, down: bool) -> INPUT {
    let (scan, mut flags) = match k {
        KeyCode::Scan { scan, extended } => (scan, if extended { KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY } else { KEYEVENTF_SCANCODE }),
        KeyCode::Unicode(u) => (u, KEYEVENTF_UNICODE),
    };
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: INJECT_SIGNATURE } },
    }
}

pub fn key_event(k: KeyCode, down: bool) -> HResult<()> {
    send(&[key_input(k, down)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows'un düşürdüğü piksel her piksel için istenen pikselle aynı olmalı (tüm boyutlar ve başlangıçlar).
    #[test]
    fn normalize_hits_every_pixel() {
        for (origin, size) in [(0, 1920), (0, 2560), (0, 3840), (-1280, 3200), (-1920, 5760), (-3840, 7680), (0, 1), (0, 7), (-100, 4097)] {
            for px in origin..origin + size {
                let n = normalize(px, origin, size);
                assert!((0..=65535).contains(&n), "aralık dışı: px={px} origin={origin} size={size} n={n}");
                assert_eq!(denormalize(n, size) + origin, px, "yanlış piksel: px={px} origin={origin} size={size} n={n}");
            }
        }
    }

    #[test]
    fn normalize_edges_and_clamp() {
        // Elle: 1920 geniş, px=0 → (1*65536)/3840 = 17; px=1919 → (3839*65536)/3840 = 65518.
        assert_eq!(normalize(0, 0, 1920), 17);
        assert_eq!(normalize(1919, 0, 1920), 65518);
        assert_eq!(normalize(-5, 0, 1920), 17, "sınır dışı en yakın piksele çekilir");
        assert_eq!(normalize(5000, 0, 1920), 65518);
    }

    #[test]
    fn key_input_flags_and_signature() {
        let i = key_input(KeyCode::Scan { scan: 0x4B, extended: true }, false);
        unsafe {
            assert_eq!(i.Anonymous.ki.wScan, 0x4B);
            assert_eq!(i.Anonymous.ki.dwFlags, KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);
            assert_eq!(i.Anonymous.ki.dwExtraInfo, INJECT_SIGNATURE);
        }
        let u = key_input(KeyCode::Unicode(0x00E7), true);
        unsafe {
            assert_eq!(u.Anonymous.ki.wScan, 0x00E7);
            assert_eq!(u.Anonymous.ki.dwFlags, KEYEVENTF_UNICODE);
            assert_eq!(u.Anonymous.ki.wVk, VIRTUAL_KEY(0));
        }
    }

    #[test]
    fn wheel_sign_convention() {
        // dy > 0 aşağı: Windows'ta aşağı negatiftir. İşareti denetle (olay göndermeden).
        let down = mouse_input(0, 0, 2i32.saturating_neg() * 120, MOUSEEVENTF_WHEEL);
        unsafe {
            assert_eq!(down.Anonymous.mi.mouseData as i32, -240);
            assert_eq!(down.Anonymous.mi.dwExtraInfo, INJECT_SIGNATURE);
        }
    }

    // --- Gerçek giriş sınamaları: yalnız kendi açtığı pencereye gider; Han koşar --------------------

    pub(crate) mod testwin {
        use std::sync::mpsc;
        use std::sync::{Mutex, OnceLock};
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::w;

        /// Pencere iletilerinin kaydı (sınama penceresi doldurur).
        pub static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
        /// Gerçek giriş sınamaları aynı anda koşmasın.
        pub fn lock() -> std::sync::MutexGuard<'static, ()> {
            static L: OnceLock<Mutex<()>> = OnceLock::new();
            L.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner())
        }

        unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            let (x, y) = ((lp.0 & 0xFFFF) as i16, ((lp.0 >> 16) & 0xFFFF) as i16);
            let entry = match msg {
                WM_LBUTTONDOWN => Some(format!("ldown {x},{y}")),
                WM_LBUTTONUP => Some(format!("lup {x},{y}")),
                WM_RBUTTONDOWN => Some(format!("rdown {x},{y}")),
                WM_MOUSEWHEEL => Some(format!("wheel {}", ((wp.0 >> 16) & 0xFFFF) as i16)),
                WM_MOUSEHWHEEL => Some(format!("hwheel {}", ((wp.0 >> 16) & 0xFFFF) as i16)),
                WM_CHAR => Some(format!("char {:04x}", wp.0 & 0xFFFF)),
                WM_KEYDOWN | WM_SYSKEYDOWN => Some(format!("keydown {:02x}", wp.0 & 0xFF)),
                _ => None,
            };
            if let Some(e) = entry {
                LOG.lock().unwrap_or_else(|e| e.into_inner()).push(e);
            }
            if msg == WM_DESTROY {
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }

        /// Kendi sınama penceresi: ekranın (300,300) noktasında, 400x300, üstte, çerçevesiz.
        pub struct TestWindow {
            pub hwnd: isize,
            pub rect: (i32, i32, i32, i32),
            thread: Option<std::thread::JoinHandle<()>>,
        }

        impl TestWindow {
            pub fn open() -> TestWindow {
                LOG.lock().unwrap_or_else(|e| e.into_inner()).clear();
                let (tx, rx) = mpsc::channel::<isize>();
                let thread = std::thread::spawn(move || unsafe {
                    let hi = GetModuleHandleW(None).unwrap_or_default();
                    let class = w!("OrkestraHandsSinama");
                    let wc = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(wndproc), hInstance: hi.into(), lpszClassName: class, ..Default::default() };
                    RegisterClassExW(&wc);
                    let hwnd = CreateWindowExW(WS_EX_TOPMOST, class, w!("Orkestra eller sınaması"), WS_POPUP | WS_VISIBLE, 300, 300, 400, 300, None, None, Some(hi.into()), None).expect("pencere açılamadı");
                    let _ = SetForegroundWindow(hwnd);
                    tx.send(hwnd.0 as isize).ok();
                    let mut m = MSG::default();
                    while GetMessageW(&mut m, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&m);
                        DispatchMessageW(&m);
                    }
                });
                let hwnd = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("pencere açılmadı");
                std::thread::sleep(std::time::Duration::from_millis(300));
                TestWindow { hwnd, rect: (300, 300, 400, 300), thread: Some(thread) }
            }
            pub fn center(&self) -> (i32, i32) {
                (self.rect.0 + self.rect.2 / 2, self.rect.1 + self.rect.3 / 2)
            }
            pub fn log(&self) -> Vec<String> {
                LOG.lock().unwrap_or_else(|e| e.into_inner()).clone()
            }
            pub fn clear(&self) {
                LOG.lock().unwrap_or_else(|e| e.into_inner()).clear();
            }
        }

        impl Drop for TestWindow {
            fn drop(&mut self) {
                unsafe {
                    let _ = PostMessageW(Some(HWND(self.hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                if let Some(t) = self.thread.take() {
                    let _ = t.join();
                }
            }
        }
    }

    fn settle() {
        std::thread::sleep(std::time::Duration::from_millis(150));
    }

    #[test]
    #[ignore = "gerçek masaüstü: Han koşar"]
    fn real_move_and_click_land_on_own_window() {
        init_dpi();
        let _g = testwin::lock();
        let w = testwin::TestWindow::open();
        let (cx, cy) = w.center();
        mouse_move(cx, cy).unwrap();
        settle();
        assert_eq!(cursor(), Some((cx, cy)), "imleç tam hedef pikselde olmalı");
        mouse_button(Button::Left, true).unwrap();
        mouse_button(Button::Left, false).unwrap();
        settle();
        // İstemci koordinatı = ekran - pencere sol üstü (çerçevesiz pencere).
        let want_down = format!("ldown {},{}", cx - w.rect.0, cy - w.rect.1);
        let log = w.log();
        assert!(log.contains(&want_down), "beklenen {want_down}, gelen {log:?}");
        assert!(log.iter().any(|l| l.starts_with("lup ")), "{log:?}");
        // Köşe pikselleri de tam gitmeli.
        for (x, y) in [(w.rect.0, w.rect.1), (w.rect.0 + w.rect.2 - 1, w.rect.1 + w.rect.3 - 1)] {
            mouse_move(x, y).unwrap();
            settle();
            assert_eq!(cursor(), Some((x, y)));
        }
    }

    #[test]
    #[ignore = "gerçek masaüstü: Han koşar"]
    fn real_unicode_typing_reaches_own_window() {
        init_dpi();
        let _g = testwin::lock();
        let w = testwin::TestWindow::open();
        let (cx, cy) = w.center();
        mouse_move(cx, cy).unwrap();
        mouse_button(Button::Left, true).unwrap();
        mouse_button(Button::Left, false).unwrap();
        settle();
        w.clear();
        for ch in "çğıİöşü😀".chars() {
            let mut b = [0u16; 2];
            for u in ch.encode_utf16(&mut b) {
                key_event(KeyCode::Unicode(*u), true).unwrap();
                key_event(KeyCode::Unicode(*u), false).unwrap();
            }
        }
        settle();
        let want: Vec<String> = ["00e7", "011f", "0131", "0130", "00f6", "015f", "00fc", "d83d", "de00"].iter().map(|c| format!("char {c}")).collect();
        let got: Vec<String> = w.log().into_iter().filter(|l| l.starts_with("char ")).collect();
        assert_eq!(got, want);
    }

    #[test]
    #[ignore = "gerçek masaüstü: Han koşar"]
    fn real_scan_key_and_wheel_reach_own_window() {
        init_dpi();
        let _g = testwin::lock();
        let w = testwin::TestWindow::open();
        let (cx, cy) = w.center();
        mouse_move(cx, cy).unwrap();
        mouse_button(Button::Left, true).unwrap();
        mouse_button(Button::Left, false).unwrap();
        settle();
        w.clear();
        key_event(KeyCode::Scan { scan: 0x1E, extended: false }, true).unwrap(); // a tuşunun konumu
        key_event(KeyCode::Scan { scan: 0x1E, extended: false }, false).unwrap();
        mouse_wheel(0, 2).unwrap();
        mouse_wheel(3, 0).unwrap();
        settle();
        let log = w.log();
        assert!(log.contains(&"keydown 41".to_string()), "{log:?}");
        assert!(log.contains(&"wheel -240".to_string()), "dy=2 aşağı = -240: {log:?}");
        assert!(log.contains(&"hwheel 360".to_string()), "dx=3 sağa = +360: {log:?}");
    }
}
