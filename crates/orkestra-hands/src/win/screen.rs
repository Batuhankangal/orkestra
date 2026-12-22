//! Ekran envanteri ve yakalama. Yalnız okur; ekrana ya da pencereye hiçbir şey göndermez.
//!
//! Yakalama sırası: önce DXGI Desktop Duplication (ekran başına; dönük ekran dik verilir), olmazsa ya da
//! görüntü bütünüyle siyahsa GDI BitBlt (`GetDC(0)` + `CAPTUREBLT`). Tek pencere için `PrintWindow`
//! (`PW_RENDERFULLCONTENT`), olmazsa pencere dikdörtgeninin masaüstünden alınması.
//! Koordinatlar fiziksel sanal masaüstü pikselidir (süreç `input::init_dpi` ile DPI bilinçlidir).
//! Ekran sırası: birincil ekran `screen:0`, kalanlar (x, y) sırasıyla 1, 2, ...

use crate::backend::*;
use crate::protocol::{HResult, HandsError};
use std::ffi::c_void;
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, PCWSTR};

thread_local! {
    /// Bu iş parçacığındaki `DuplicateOutput` çağrı sayısı (sınama: kopyalama oturumu her yakalamada yeniden açılmamalı).
    static DUPLICATE_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub fn duplicate_calls() -> u64 {
    DUPLICATE_CALLS.with(|c| c.get())
}

fn fail(code: &str, msg: impl Into<String>) -> HandsError {
    HandsError::new(code, msg)
}

// --- Saf yardımcılar (sınanır) ---------------------------------------------------------------------

/// Ekranları sıralar ve kimlik verir: birincil ekran `screen:0`, kalanlar (x, y) sırasıyla.
pub fn order_screens(mut v: Vec<ScreenInfo>) -> Vec<ScreenInfo> {
    v.sort_by_key(|s| (!s.primary, s.rect.x, s.rect.y));
    for (i, s) in v.iter_mut().enumerate() {
        s.id = format!("screen:{i}");
    }
    v
}

/// DXGI dönüklüğünü geri alır: `rot` desktop görüntüsünün dokudaki saat yönündeki dönüklüğüdür (0, 90, 180, 270);
/// çıktı dik görüntüdür. Boyutlar: kaynak (w, h) → 90/270'te (h, w).
pub fn unrotate(src: &[u8], w: usize, h: usize, rot: u32) -> (usize, usize, Vec<u8>) {
    let px = |x: usize, y: usize| &src[(y * w + x) * 4..(y * w + x) * 4 + 4];
    match rot {
        90 => {
            // Doku saat yönünde 90° dönük: dik görüntü = dokuyu saat yönünün tersine 90° döndür.
            let (nw, nh) = (h, w);
            let mut out = vec![0u8; nw * nh * 4];
            for y in 0..nh {
                for x in 0..nw {
                    out[(y * nw + x) * 4..(y * nw + x) * 4 + 4].copy_from_slice(px(w - 1 - y, x));
                }
            }
            (nw, nh, out)
        }
        270 => {
            let (nw, nh) = (h, w);
            let mut out = vec![0u8; nw * nh * 4];
            for y in 0..nh {
                for x in 0..nw {
                    out[(y * nw + x) * 4..(y * nw + x) * 4 + 4].copy_from_slice(px(y, h - 1 - x));
                }
            }
            (nw, nh, out)
        }
        180 => {
            let mut out = vec![0u8; w * h * 4];
            for y in 0..h {
                for x in 0..w {
                    out[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(px(w - 1 - x, h - 1 - y));
                }
            }
            (w, h, out)
        }
        _ => (w, h, src.to_vec()),
    }
}

fn all_zero(rgba: &[u8]) -> bool {
    // Alfa kanalı 255'e çekildiği için yalnız R, G, B bakılır.
    rgba.chunks_exact(4).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0)
}

fn bgra_to_rgba(buf: &mut [u8]) {
    for p in buf.chunks_exact_mut(4) {
        p.swap(0, 2);
        p[3] = 255;
    }
}

// --- Envanter ------------------------------------------------------------------------------------------

unsafe extern "system" fn enum_proc(h: HMONITOR, _dc: HDC, _r: *mut RECT, data: LPARAM) -> windows::core::BOOL {
    let v = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
    v.push(h);
    true.into()
}

fn utf16_trim(buf: &[u16]) -> String {
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

pub fn screens() -> HResult<Vec<ScreenInfo>> {
    let mut mons: Vec<HMONITOR> = Vec::new();
    let ok = unsafe { EnumDisplayMonitors(None, None, Some(enum_proc), LPARAM(&mut mons as *mut Vec<HMONITOR> as isize)) };
    if !ok.as_bool() || mons.is_empty() {
        return Err(fail("screens_failed", "Ekran listesi okunamadı (EnumDisplayMonitors boş döndü)."));
    }
    let mut out = Vec::new();
    for h in mons {
        let mut mi: MONITORINFOEXW = unsafe { std::mem::zeroed() };
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !unsafe { GetMonitorInfoW(h, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool() {
            continue;
        }
        let r = mi.monitorInfo.rcMonitor;
        let device = utf16_trim(&mi.szDevice);
        let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        let mut rotation = 0u32;
        if unsafe { EnumDisplaySettingsW(PCWSTR(mi.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool() {
            rotation = match unsafe { dm.Anonymous1.Anonymous2.dmDisplayOrientation } {
                DMDO_90 => 90,
                DMDO_180 => 180,
                DMDO_270 => 270,
                _ => 0,
            };
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let scale = match unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) } {
            Ok(()) if dx > 0 => dx as f64 / 96.0,
            _ => 1.0,
        };
        out.push(ScreenInfo {
            id: String::new(),
            name: device.trim_start_matches('\\').trim_start_matches('.').trim_start_matches('\\').to_string(),
            rect: Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top),
            scale,
            rotation,
            primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    if out.is_empty() {
        return Err(fail("screens_failed", "Ekran bilgisi okunamadı (GetMonitorInfo başarısız)."));
    }
    Ok(order_screens(out))
}

pub fn cursor_pos() -> HResult<(i32, i32)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.map_err(|e| fail("cursor_failed", format!("İmleç konumu okunamadı: {e}")))?;
    Ok((p.x, p.y))
}

// --- Yakalama ------------------------------------------------------------------------------------------

/// GDI ile sanal masaüstündeki bir dikdörtgeni alır (RGBA, alfa 255).
fn gdi_capture(r: &Rect) -> HResult<Vec<u8>> {
    if r.w <= 0 || r.h <= 0 {
        return Err(HandsError::bad_params("Yakalanacak alanın boyutu sıfır."));
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err(fail("capture_failed", "Ekran bağlamı (GetDC) alınamadı."));
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, r.w, r.h);
        let old = SelectObject(mem, bmp.into());
        let blt = BitBlt(mem, 0, 0, r.w, r.h, Some(screen), r.x, r.y, ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0));
        let mut buf = vec![0u8; r.w as usize * r.h as usize * 4];
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = r.w;
        bmi.bmiHeader.biHeight = -r.h; // yukarıdan aşağı
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;
        let lines = GetDIBits(mem, bmp, 0, r.h as u32, Some(buf.as_mut_ptr() as *mut c_void), &mut bmi, DIB_RGB_COLORS);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if let Err(e) = blt {
            return Err(fail("capture_failed", format!("Ekran kopyalanamadı (BitBlt): {e}")));
        }
        if lines == 0 {
            return Err(fail("capture_failed", "Ekran pikselleri okunamadı (GetDIBits)."));
        }
        bgra_to_rgba(&mut buf);
        Ok(buf)
    }
}

/// Bir ekranın açık masaüstü kopyalama oturumu (kusur 4). Aygıt, `DuplicateOutput` ve ara doku her yakalamada yeniden
/// açılırsa yakalama adımının çoğu bu açılışa gider; oturum yakalayan iş parçacığında açık tutulur. Kopyalama oturumu
/// yalnız masaüstü değişince yeni kare verir: değişiklik yoksa son kare günceldir ve o verilir.
struct DupSession {
    rect: (i32, i32, i32, i32),
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    rot: u32,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    /// Son karenin dik RGBA görüntüsü.
    last: Option<Vec<u8>>,
}

/// DXGI bu ekranda görüntü vermediyse (siyah kare, açılamama) bu süre boyunca yeniden denenmez: doğrudan GDI.
/// Bazı makinelerde yeni kopyalama oturumunun kareleri hep siyahtır; her yakalamada denemek yakalama adımının
/// çoğunu yiyordu (kusur 4, 20.12.2026 ölçümü: yakalamanın kendisini GDI veriyordu).
const DXGI_RETRY: std::time::Duration = std::time::Duration::from_secs(300);

thread_local! {
    static DUPS: std::cell::RefCell<Vec<DupSession>> = const { std::cell::RefCell::new(Vec::new()) };
    static DXGI_FAILED: std::cell::RefCell<Vec<((i32, i32, i32, i32), std::time::Instant)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// DXGI Desktop Duplication ile bir ekranı (dik) alır. Hata: ayrıntı metni.
fn dxgi_capture(sc: &Rect) -> Result<Vec<u8>, String> {
    let key = (sc.x, sc.y, sc.w, sc.h);
    let failed_recently = DXGI_FAILED.with(|f| {
        let mut f = f.borrow_mut();
        f.retain(|(_, at)| at.elapsed() < DXGI_RETRY);
        f.iter().any(|(k, _)| *k == key)
    });
    if failed_recently {
        return Err("DXGI bu ekranda yakın zamanda görüntü vermedi; GDI kullanılır.".into());
    }
    let r = dxgi_capture_now(sc, key);
    if r.is_err() {
        DXGI_FAILED.with(|f| f.borrow_mut().push((key, std::time::Instant::now())));
    }
    r
}

fn dxgi_capture_now(sc: &Rect, key: (i32, i32, i32, i32)) -> Result<Vec<u8>, String> {
    DUPS.with(|cell| {
        let mut list = cell.borrow_mut();
        if let Some(i) = list.iter().position(|d| d.rect == key) {
            match unsafe { dxgi_grab(&mut list[i], sc) } {
                Ok(b) => return Ok(b),
                // Erişim kaybı (ekran kipi değişti, güvenli masaüstü) ya da başka hata: oturum bir kez yeniden açılır.
                Err(_) => {
                    list.remove(i);
                }
            }
        }
        let mut d = unsafe { dxgi_open(sc)? };
        let r = unsafe { dxgi_grab(&mut d, sc) };
        if r.is_ok() {
            list.push(d);
        }
        r
    })
}

unsafe fn dxgi_open(sc: &Rect) -> Result<DupSession, String> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| format!("DXGI fabrikası açılamadı: {e}"))?;
        let mut ai = 0;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            ai += 1;
            let mut oi = 0;
            while let Ok(output) = adapter.EnumOutputs(oi) {
                oi += 1;
                let desc = output.GetDesc().map_err(|e| format!("Çıkış tanımı okunamadı: {e}"))?;
                let dc = desc.DesktopCoordinates;
                if (dc.left, dc.top, dc.right - dc.left, dc.bottom - dc.top) != (sc.x, sc.y, sc.w, sc.h) {
                    continue;
                }
                return dxgi_session(&adapter, &output, sc);
            }
        }
        Err("Bu ekrana karşılık gelen DXGI çıkışı bulunamadı.".into())
    }
}

unsafe fn dxgi_session(adapter: &IDXGIAdapter1, output: &IDXGIOutput, sc: &Rect) -> Result<DupSession, String> {
    unsafe {
        let base: IDXGIAdapter = adapter.cast().map_err(|e| format!("Bağdaştırıcı dönüştürülemedi: {e}"))?;
        let mut device: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        D3D11CreateDevice(&base, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))
            .map_err(|e| format!("D3D11 aygıtı açılamadı: {e}"))?;
        let device = device.ok_or("D3D11 aygıtı boş döndü")?;
        let ctx = ctx.ok_or("D3D11 bağlamı boş döndü")?;
        let out1: IDXGIOutput1 = output.cast().map_err(|e| format!("IDXGIOutput1 yok: {e}"))?;
        DUPLICATE_CALLS.with(|c| c.set(c.get() + 1));
        let dup = out1.DuplicateOutput(&device).map_err(|e| format!("Masaüstü kopyalama açılamadı: {e}"))?;
        let ddesc = dup.GetDesc();
        let rot = match ddesc.Rotation {
            DXGI_MODE_ROTATION_ROTATE90 => 90,
            DXGI_MODE_ROTATION_ROTATE180 => 180,
            DXGI_MODE_ROTATION_ROTATE270 => 270,
            _ => 0,
        };
        Ok(DupSession { rect: (sc.x, sc.y, sc.w, sc.h), device, ctx, dup, rot, staging: None, last: None })
    }
}

unsafe fn dxgi_grab(d: &mut DupSession, sc: &Rect) -> Result<Vec<u8>, String> {
    unsafe {
        let mut last_err = String::from("kare alınamadı");
        for attempt in 0..3 {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            // Son kare varsa beklenmez: yeni kare yoksa masaüstü son kareden beri değişmemiştir. Siyah kareden sonraki
            // deneme kısa bekler (durgun ekranda yeni kare gelmez).
            let wait = if d.last.is_some() { 0 } else if attempt == 0 { 500 } else { 100 };
            if let Err(e) = d.dup.AcquireNextFrame(wait, &mut info, &mut res) {
                if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    if let Some(l) = &d.last {
                        return Ok(l.clone());
                    }
                    last_err = format!("AcquireNextFrame: {e}");
                    continue;
                }
                return Err(format!("AcquireNextFrame: {e}"));
            }
            // Yalnız imleç değişti (masaüstü görüntüsü aynı): son kare geçerlidir.
            if info.LastPresentTime == 0 {
                if let Some(l) = &d.last {
                    let _ = d.dup.ReleaseFrame();
                    return Ok(l.clone());
                }
            }
            let frame = (|| -> Result<(Vec<u8>, usize, usize), String> {
                let res = res.ok_or("kare kaynağı boş")?;
                let tex: ID3D11Texture2D = res.cast().map_err(|e| format!("Doku dönüştürülemedi: {e}"))?;
                let mut td = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut td);
                let staging = match &d.staging {
                    Some((s, w, h)) if (*w, *h) == (td.Width, td.Height) => s.clone(),
                    _ => {
                        td.Usage = D3D11_USAGE_STAGING;
                        td.BindFlags = 0;
                        td.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                        td.MiscFlags = 0;
                        let mut staging: Option<ID3D11Texture2D> = None;
                        d.device.CreateTexture2D(&td, None, Some(&mut staging)).map_err(|e| format!("Ara doku açılamadı: {e}"))?;
                        let s = staging.ok_or("ara doku boş")?;
                        d.staging = Some((s.clone(), td.Width, td.Height));
                        s
                    }
                };
                d.ctx.CopyResource(&staging, &tex);
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                d.ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map)).map_err(|e| format!("Doku okunamadı: {e}"))?;
                let (w, h) = (td.Width as usize, td.Height as usize);
                let mut buf = vec![0u8; w * h * 4];
                for y in 0..h {
                    let src = std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), w * 4);
                    buf[y * w * 4..(y + 1) * w * 4].copy_from_slice(src);
                }
                d.ctx.Unmap(&staging, 0);
                Ok((buf, w, h))
            })();
            let _ = d.dup.ReleaseFrame();
            let (mut buf, w, h) = frame?;
            bgra_to_rgba(&mut buf);
            let (uw, uh, upright) = if d.rot == 0 { (w, h, buf) } else { unrotate(&buf, w, h, d.rot) };
            if (uw as i32, uh as i32) != (sc.w, sc.h) {
                return Err(format!("DXGI görüntü boyutu ({uw}x{uh}) ekran boyutuyla ({}x{}) uyuşmuyor.", sc.w, sc.h));
            }
            if all_zero(&upright) {
                last_err = "DXGI karesi boş (siyah) geldi".into();
                continue;
            }
            d.last = Some(upright.clone());
            return Ok(upright);
        }
        Err(last_err)
    }
}

/// Bir ekranı alır: DXGI, olmazsa GDI.
fn grab_screen(sc: &ScreenInfo) -> HResult<Vec<u8>> {
    match dxgi_capture(&sc.rect) {
        Ok(b) => Ok(b),
        Err(_why) => gdi_capture(&sc.rect),
    }
}

/// Sanal masaüstündeki dikdörtgeni, kestiği ekranlardan birleştirerek alır. Ekran dışında kalan piksel siyahtır.
fn grab_rect(r: &Rect, screens: &[ScreenInfo]) -> HResult<Vec<u8>> {
    let mut canvas = vec![0u8; r.w as usize * r.h as usize * 4];
    for p in canvas.chunks_exact_mut(4) {
        p[3] = 255;
    }
    let mut any = false;
    for sc in screens {
        let (l, t) = (sc.rect.x.max(r.x), sc.rect.y.max(r.y));
        let (rt, b) = (sc.rect.right().min(r.right()), sc.rect.bottom().min(r.bottom()));
        if rt <= l || b <= t {
            continue;
        }
        any = true;
        let full = grab_screen(sc)?;
        let sw = sc.rect.w as usize;
        for y in t..b {
            let src = ((y - sc.rect.y) as usize * sw + (l - sc.rect.x) as usize) * 4;
            let dst = ((y - r.y) as usize * r.w as usize + (l - r.x) as usize) * 4;
            let n = (rt - l) as usize * 4;
            canvas[dst..dst + n].copy_from_slice(&full[src..src + n]);
        }
    }
    if !any {
        return Err(HandsError::new("out_of_desktop", "İstenen bölge hiçbir ekranın içinde değil."));
    }
    Ok(canvas)
}

fn parse_hwnd(id: &str) -> HResult<HWND> {
    let hex = id.strip_prefix("w:").unwrap_or(id).trim_start_matches("0x");
    let v = usize::from_str_radix(hex, 16).map_err(|_| HandsError::bad_params(format!("`{id}` geçerli bir pencere kimliği değil (w:<onaltılı>).")))?;
    Ok(HWND(v as *mut c_void))
}

fn capture_window(id: &str, screens: &[ScreenInfo]) -> HResult<RawImage> {
    let hwnd = parse_hwnd(id)?;
    let mut wr = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut wr) }.map_err(|_| HandsError::not_found(format!("{id} adlı pencere yok ya da kapanmış.")))?;
    if unsafe { IsIconic(hwnd) }.as_bool() {
        return Err(fail("window_minimized", format!("{id} penceresi simge durumunda; önce pc.window ile geri yükle.")));
    }
    let rect = Rect::new(wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top);
    if rect.w <= 0 || rect.h <= 0 {
        return Err(fail("capture_failed", format!("{id} penceresinin boyutu sıfır.")));
    }
    // 1) PrintWindow: pencerenin önünde başka pencere olsa bile kendi içeriğini verir.
    let printed = unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, rect.w, rect.h);
        let old = SelectObject(mem, bmp.into());
        let ok = PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(2)).as_bool(); // PW_RENDERFULLCONTENT
        let mut buf = vec![0u8; rect.w as usize * rect.h as usize * 4];
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = rect.w;
        bmi.bmiHeader.biHeight = -rect.h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;
        let lines = GetDIBits(mem, bmp, 0, rect.h as u32, Some(buf.as_mut_ptr() as *mut c_void), &mut bmi, DIB_RGB_COLORS);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if ok && lines != 0 {
            bgra_to_rgba(&mut buf);
            if all_zero(&buf) { None } else { Some(buf) }
        } else {
            None
        }
    };
    if let Some(rgba) = printed {
        return Ok(RawImage { width: rect.w as u32, height: rect.h as u32, rgba, origin: (rect.x, rect.y) });
    }
    // 2) Yedek: pencere dikdörtgenini masaüstünden al (başka pencere üstteyse onu da içerir).
    let rgba = grab_rect(&rect, screens)?;
    Ok(RawImage { width: rect.w as u32, height: rect.h as u32, rgba, origin: (rect.x, rect.y) })
}

pub fn capture(t: &CaptureTarget) -> HResult<RawImage> {
    let screens = screens()?;
    let rect = match t {
        CaptureTarget::Desktop => {
            let l = screens.iter().map(|s| s.rect.x).min().unwrap_or(0);
            let tp = screens.iter().map(|s| s.rect.y).min().unwrap_or(0);
            let r = screens.iter().map(|s| s.rect.right()).max().unwrap_or(0);
            let b = screens.iter().map(|s| s.rect.bottom()).max().unwrap_or(0);
            Rect::new(l, tp, r - l, b - tp)
        }
        CaptureTarget::Screen(id) => screens.iter().find(|s| &s.id == id).map(|s| s.rect).ok_or_else(|| HandsError::not_found(format!("{id} adlı ekran yok. Ekranları pc.screens ile gör.")))?,
        CaptureTarget::Window(id) => return capture_window(id, &screens),
        CaptureTarget::Region(r) => {
            if r.w <= 0 || r.h <= 0 {
                return Err(HandsError::bad_params("Yakalanacak alanın boyutu sıfır."));
            }
            *r
        }
    };
    let rgba = grab_rect(&rect, &screens)?;
    Ok(RawImage { width: rect.w as u32, height: rect.h as u32, rgba, origin: (rect.x, rect.y) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sc(x: i32, y: i32, w: i32, h: i32, primary: bool) -> ScreenInfo {
        ScreenInfo { id: String::new(), name: String::new(), rect: Rect::new(x, y, w, h), scale: 1.0, rotation: 0, primary }
    }

    #[test]
    fn order_rule_primary_first_then_xy() {
        // Beklenen: birincil (0,0) → screen:0; kalanlar x sonra y: (-1280,0) → 1, (1920,0) → 2, (1920,1080) → 3.
        let v = order_screens(vec![sc(1920, 1080, 800, 600, false), sc(1920, 0, 1280, 1024, false), sc(0, 0, 1920, 1080, true), sc(-1280, 0, 1280, 1024, false)]);
        let got: Vec<(String, i32, i32)> = v.iter().map(|s| (s.id.clone(), s.rect.x, s.rect.y)).collect();
        assert_eq!(got, vec![("screen:0".into(), 0, 0), ("screen:1".into(), -1280, 0), ("screen:2".into(), 1920, 0), ("screen:3".into(), 1920, 1080)]);
    }

    #[test]
    fn unrotate_roundtrip_and_orientation() {
        // 3x2 doku; piksel kimliği = y*3+x. 90 ve 270 dönüşleri birbirinin tersi olmalı.
        let (w, h) = (3usize, 2usize);
        let src: Vec<u8> = (0..w * h).flat_map(|i| [i as u8, 0, 0, 255]).collect();
        let (w1, h1, a) = unrotate(&src, w, h, 90);
        assert_eq!((w1, h1), (2, 3));
        let (w2, h2, b) = unrotate(&a, w1, h1, 270);
        assert_eq!((w2, h2), (3, 2));
        assert_eq!(b, src, "90 sonra 270 özdeşlik vermeli");
        // 90: dik(0,0) = doku(w-1-0, 0) = kimlik 2; dik(1,0) = doku(w-1-0, 1) = kimlik 5; dik(0,1) = doku(1,0) = 1.
        assert_eq!(a[0], 2);
        assert_eq!(a[4], 5);
        assert_eq!(a[2 * 4], 1);
        let (_, _, r180) = unrotate(&src, w, h, 180);
        assert_eq!(r180[0], 5);
        assert_eq!(r180[(w * h - 1) * 4], 0);
        let (_, _, same) = unrotate(&src, w, h, 0);
        assert_eq!(same, src);
    }

    fn dpi() {
        super::super::input::init_dpi();
    }

    /// Gerçek masaüstü, salt okur: envanter ve bütün masaüstü yakalama boyutu tutar.
    #[test]
    fn real_inventory_and_desktop_capture() {
        dpi();
        let list = screens().expect("ekran envanteri");
        assert!(!list.is_empty(), "en az bir ekran olmalı");
        assert_eq!(list[0].id, "screen:0");
        assert!(list[0].primary, "screen:0 birincil olmalı");
        assert_eq!(list.iter().filter(|s| s.primary).count(), 1);
        for s in &list {
            assert!(s.rect.w > 0 && s.rect.h > 0 && s.scale >= 1.0, "{s:?}");
        }
        let l = list.iter().map(|s| s.rect.x).min().unwrap();
        let t = list.iter().map(|s| s.rect.y).min().unwrap();
        let r = list.iter().map(|s| s.rect.right()).max().unwrap();
        let b = list.iter().map(|s| s.rect.bottom()).max().unwrap();
        // Sanal masaüstü sınırı GetSystemMetrics ile de tutmalı.
        unsafe {
            assert_eq!(GetSystemMetrics(SM_XVIRTUALSCREEN), l);
            assert_eq!(GetSystemMetrics(SM_YVIRTUALSCREEN), t);
            assert_eq!(GetSystemMetrics(SM_CXVIRTUALSCREEN), r - l);
            assert_eq!(GetSystemMetrics(SM_CYVIRTUALSCREEN), b - t);
        }
        let img = capture(&CaptureTarget::Desktop).expect("masaüstü yakalama");
        assert_eq!((img.width as i32, img.height as i32), (r - l, b - t), "yakalama boyutu envanterle tutmalı");
        assert_eq!(img.origin, (l, t));
        assert_eq!(img.rgba.len(), img.width as usize * img.height as usize * 4);
        assert!(!all_zero(&img.rgba), "piksellerin hepsi sıfır olmamalı");
    }

    #[test]
    fn real_screen_and_region_capture() {
        dpi();
        let list = screens().unwrap();
        let s0 = capture(&CaptureTarget::Screen("screen:0".into())).expect("birincil ekran");
        assert_eq!((s0.width as i32, s0.height as i32), (list[0].rect.w, list[0].rect.h));
        assert!(!all_zero(&s0.rgba));
        let r = list[0].rect;
        let reg = capture(&CaptureTarget::Region(Rect::new(r.x + 10, r.y + 10, 64, 48))).expect("bölge");
        assert_eq!((reg.width, reg.height, reg.origin), (64, 48, (r.x + 10, r.y + 10)));
        // Bölge, ekran görüntüsünün aynı yerinden alınmış olmalı (içerik kıpırdamıyorsa birebir; en az sıfır olmamalı).
        assert!(!all_zero(&reg.rgba));
        assert_eq!(capture(&CaptureTarget::Screen("screen:99".into())).unwrap_err().code, "not_found");
        assert_eq!(capture(&CaptureTarget::Region(Rect::new(0, 0, 0, 5))).unwrap_err().code, "bad_params");
    }

    /// Bilgi amaçlı: DXGI yolu bu bilgisayarda çalıştı mı (başarısızlık sınamayı bozmaz; yedek GDI devreye girer).
    #[test]
    fn real_dxgi_path_probe() {
        dpi();
        let list = screens().unwrap();
        let t = std::time::Instant::now();
        let r = dxgi_capture(&list[0].rect);
        eprintln!("DXGI birincil ekran: {} ({} ms)", match &r { Ok(b) => format!("tamam, {} bayt", b.len()), Err(e) => format!("başarısız: {e}") }, t.elapsed().as_millis());
        let t = std::time::Instant::now();
        let g = gdi_capture(&list[0].rect);
        eprintln!("GDI birincil ekran: {} ({} ms)", match &g { Ok(b) => format!("tamam, {} bayt", b.len()), Err(e) => format!("başarısız: {e}") }, t.elapsed().as_millis());
        assert!(g.is_ok(), "yedek yol (GDI) çalışmalı");
    }

    #[test]
    fn real_cursor_is_inside_desktop() {
        dpi();
        let (x, y) = cursor_pos().unwrap();
        let list = screens().unwrap();
        assert!(list.iter().any(|s| s.rect.contains(x, y)), "imleç ({x},{y}) hiçbir ekranda değil");
    }

    #[test]
    fn bad_window_id_is_error() {
        assert_eq!(parse_hwnd("w:zz").unwrap_err().code, "bad_params");
    }
}
