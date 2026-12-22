//! Ekran göstergesi (ajan C): birincil ekranın sağ altında küçük, üstte duran, tıklamayı geçiren,
//! yarı saydam kutu. Kendi iş parçacığında kendi mesaj döngüsüyle çalışır.
//! `set(true, metin)` gösterir ya da metni günceller; `set(false, _)` kapatır.

use crate::protocol::{HResult, HandsError};
use std::sync::Mutex;
use std::sync::mpsc;
use std::thread::JoinHandle;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

struct Running {
    hwnd: isize,
    thread: JoinHandle<()>,
}

static STATE: Mutex<Option<Running>> = Mutex::new(None);
static TEXT: Mutex<String> = Mutex::new(String::new());

fn hwnd_from(v: isize) -> HWND {
    HWND(v as *mut std::ffi::c_void)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let brush = CreateSolidBrush(COLORREF(0x0030_2A22)); // koyu arka plan (BGR)
                FillRect(dc, &rc, brush);
                let _ = DeleteObject(brush.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00FF_FFFF));
                let font = GetStockObject(DEFAULT_GUI_FONT);
                let old = SelectObject(dc, font);
                let mut text: Vec<u16> = TEXT.lock().map(|t| t.encode_utf16().collect()).unwrap_or_default();
                let pad = 10;
                let mut inner = RECT { left: rc.left + pad, top: rc.top, right: rc.right - pad, bottom: rc.bottom };
                DrawTextW(dc, &mut text, &mut inner, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                SelectObject(dc, old);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            // Tıklamayı arkadaki pencereye geçir.
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn run_window(tx: mpsc::Sender<Result<isize, String>>) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("OrkestraHandsGosterge");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: class, hCursor: HCURSOR::default(), ..Default::default() };
        // Sınıf daha önce kaydedildiyse (kapatıp yeniden açma) kayıt 0 döner; pencere yine kurulur.
        RegisterClassW(&wc);
        // Birincil ekranın çalışma alanı: sağ alt köşe.
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let scale = (GetDpiForSystem().max(96) as f64) / 96.0;
        let (ww, hh) = ((340.0 * scale) as i32, (34.0 * scale) as i32);
        let margin = (16.0 * scale) as i32;
        let x = mi.rcWork.right - ww - margin;
        let y = mi.rcWork.bottom - hh - margin;
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED;
        let hwnd = match CreateWindowExW(ex, class, w!("Orkestra göstergesi"), WS_POPUP, x, y, ww, hh, None, None, Some(hinst.into()), None) {
            Ok(h) => h,
            Err(e) => {
                let _ = tx.send(Err(format!("Gösterge penceresi açılamadı: {e}")));
                return;
            }
        };
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 215, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = tx.send(Ok(hwnd.0 as isize));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Göstergeyi açar/günceller (`on = true`) ya da kapatır (`on = false`).
pub fn set(on: bool, text: &str) -> HResult<()> {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if on {
        if let Ok(mut t) = TEXT.lock() {
            *t = text.to_string();
        }
        if let Some(r) = st.as_ref() {
            if !r.thread.is_finished() {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd_from(r.hwnd)), None, true);
                }
                return Ok(());
            }
        }
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || run_window(tx));
        match rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(Ok(h)) => {
                *st = Some(Running { hwnd: h, thread });
                Ok(())
            }
            Ok(Err(m)) => Err(HandsError::new("os_error", m)),
            Err(_) => Err(HandsError::new("os_error", "Gösterge penceresi zamanında açılamadı.")),
        }
    } else {
        if let Some(r) = st.take() {
            unsafe {
                let _ = PostMessageW(Some(hwnd_from(r.hwnd)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            let _ = r.thread.join();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "gerçek masaüstü: Han koşar (ekranda gösterge açar)"]
    fn gosterge_ac_guncelle_kapat() {
        set(true, "Orkestra bilgisayarı kullanıyor").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        set(true, "Metin güncellendi").unwrap();
        assert!(STATE.lock().unwrap().is_some());
        std::thread::sleep(std::time::Duration::from_millis(600));
        set(false, "").unwrap();
        assert!(STATE.lock().unwrap().is_none());
        // Kapatıp yeniden açma.
        set(true, "ikinci").unwrap();
        set(false, "").unwrap();
    }
}
