//! Windows uygulaması: pencere, uygulama, süreç, pano, bildirim, kayıt defteri (ajan C).
//!
//! Koordinatlar fiziksel sanal masaüstü pikselidir (program DPI bilinçli çalışır; bkz. `win::init_process`).
//!
//! `elevated` alanı: pencerenin süreç belirteci `TokenElevation` ile okunur. Belirteç açılamazsa
//! (erişim reddi) ve Orkestra'nın kendisi yönetici DEĞİLSE süreç bizden yüksek yetkide sayılır ve
//! `elevated = true` yazılır; Orkestra yönetici ise açılamayan süreç `false` sayılır (kesin bilinmez).
//!
//! Ekran sırası (`screen:N`): `EnumDisplayMonitors` ile sayılır, birincil ekran 0, kalanlar sol üst
//! köşenin (x, y) sırasıyla 1, 2, ... (ekran envanteri `win/screen.rs` aynı kuralı kullanır).

use crate::backend::*;
use crate::protocol::{HResult, HandsError};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Security::*;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, PWSTR};

const CF_UNICODETEXT: u32 = 13;

// ---------------------------------------------------------------------------------------------
// Ortak yardımcılar
// ---------------------------------------------------------------------------------------------

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// `windows::core::Error` içindeki Win32 hata numarası (HRESULT Win32 ailesindeyse).
fn win32_of(e: &windows::core::Error) -> u32 {
    let c = e.code().0 as u32;
    if c >> 16 == 0x8007 { c & 0xFFFF } else { c }
}

fn map_win32(what: &str, code: u32) -> HandsError {
    match code {
        2 | 3 => HandsError::not_found(format!("{what}: bulunamadı (Windows hata {code}).")),
        5 => HandsError::new("access_denied", format!("{what}: erişim reddedildi. Bu iş daha yüksek yetki (yönetici) gerektiriyor olabilir.")),
        87 => HandsError::not_found(format!("{what}: böyle bir kayıt ya da süreç yok (Windows hata 87).")),
        _ => HandsError::new("os_error", format!("{what}: Windows hatası {code}.")),
    }
}

fn map_err(what: &str, e: &windows::core::Error) -> HandsError {
    map_win32(what, win32_of(e))
}

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn hwnd_from(v: isize) -> HWND {
    HWND(v as *mut c_void)
}

fn hwnd_id(h: HWND) -> String {
    format!("w:{:x}", h.0 as usize)
}

fn parse_id(id: &str) -> HResult<HWND> {
    let hex = id.trim().strip_prefix("w:").ok_or_else(|| HandsError::bad_params(format!("Pencere kimliği `w:` ile başlamalı: {id}")))?;
    let v = usize::from_str_radix(hex, 16).map_err(|_| HandsError::bad_params(format!("Pencere kimliği çözülemedi: {id}")))?;
    let h = HWND(v as *mut c_void);
    if !unsafe { IsWindow(Some(h)) }.as_bool() {
        return Err(HandsError::not_found(format!("{id} kimlikli pencere artık yok.")));
    }
    Ok(h)
}

fn file_name_of(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

// ---------------------------------------------------------------------------------------------
// Süreç bilgisi: yol, ad, yetki
// ---------------------------------------------------------------------------------------------

fn image_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = Owned(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut buf = vec![0u16; 4096];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn token_elevated(token: HANDLE) -> Option<bool> {
    unsafe {
        let mut te = TOKEN_ELEVATION::default();
        let mut ret = 0u32;
        GetTokenInformation(token, TokenElevation, Some(&mut te as *mut _ as *mut c_void), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut ret).ok()?;
        Some(te.TokenIsElevated != 0)
    }
}

/// Orkestra'nın kendisi yönetici yetkisinde mi (bir kez ölçülür).
fn self_elevated() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| unsafe {
        let mut t = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t).is_err() {
            return false;
        }
        let t = Owned(t);
        token_elevated(t.0).unwrap_or(false)
    })
}

/// Sürecin yükseltilmiş (yönetici) olup olmadığı; açılamazsa bkz. dosya başı açıklaması.
fn pid_elevated(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return pid != 0 && self_elevated();
    }
    unsafe {
        let denied_means_higher = !self_elevated();
        let h = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => Owned(h),
            Err(e) => return win32_of(&e) == 5 && denied_means_higher,
        };
        let mut t = HANDLE::default();
        if let Err(e) = OpenProcessToken(h.0, TOKEN_QUERY, &mut t) {
            return win32_of(&e) == 5 && denied_means_higher;
        }
        let t = Owned(t);
        token_elevated(t.0).unwrap_or(false)
    }
}

fn snapshot_names() -> HashMap<u32, String> {
    let mut m = HashMap::new();
    for p in process_entries() {
        m.insert(p.0, p.2);
    }
    m
}

/// (pid, ana pid, ad, iş parçacığı sayısı)
fn process_entries() -> Vec<(u32, u32, String, u32)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let snap = Owned(snap);
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap.0, &mut e).is_err() {
            return out;
        }
        loop {
            out.push((e.th32ProcessID, e.th32ParentProcessID, from_wide(&e.szExeFile), e.cntThreads));
            if Process32NextW(snap.0, &mut e).is_err() {
                break;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Ekranlar (yalnız `screen:N` sırası için)
// ---------------------------------------------------------------------------------------------

unsafe extern "system" fn mon_cb(h: HMONITOR, _dc: HDC, _r: *mut RECT, lp: LPARAM) -> BOOL {
    unsafe {
        let v = &mut *(lp.0 as *mut Vec<(isize, i32, i32, bool)>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(h, &mut mi).as_bool() {
            v.push((h.0 as isize, mi.rcMonitor.left, mi.rcMonitor.top, mi.dwFlags & MONITORINFOF_PRIMARY != 0));
        }
    }
    BOOL::from(true)
}

/// Ekran tanıtıcıları, `screen:N` sırasıyla.
fn monitor_order() -> Vec<isize> {
    let mut v: Vec<(isize, i32, i32, bool)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(mon_cb), LPARAM(&mut v as *mut _ as isize));
    }
    // Birincil önce, sonra (x, y) sırası.
    v.sort_by_key(|m| (!m.3, m.1, m.2));
    v.into_iter().map(|m| m.0).collect()
}

// ---------------------------------------------------------------------------------------------
// Pencere bilgisi
// ---------------------------------------------------------------------------------------------

struct Ctx {
    mons: Vec<isize>,
    elev: HashMap<u32, bool>,
    proc: HashMap<u32, (String, Option<String>)>,
    names: Option<HashMap<u32, String>>,
    fg: HWND,
}

impl Ctx {
    fn new() -> Ctx {
        Ctx { mons: monitor_order(), elev: HashMap::new(), proc: HashMap::new(), names: None, fg: unsafe { GetForegroundWindow() } }
    }
    fn process_of(&mut self, pid: u32) -> (String, Option<String>) {
        if let Some(v) = self.proc.get(&pid) {
            return v.clone();
        }
        let path = image_path(pid);
        let name = match &path {
            Some(p) => file_name_of(p),
            None => self.names.get_or_insert_with(snapshot_names).get(&pid).cloned().unwrap_or_default(),
        };
        self.proc.insert(pid, (name.clone(), path.clone()));
        (name, path)
    }
    fn elevated(&mut self, pid: u32) -> bool {
        *self.elev.entry(pid).or_insert_with(|| pid_elevated(pid))
    }
}

fn is_cloaked(h: HWND) -> bool {
    let mut c = 0u32;
    unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut c as *mut _ as *mut c_void, 4).is_ok() && c != 0 }
}

fn window_text(h: HWND) -> String {
    unsafe {
        let mut buf = vec![0u16; 1024];
        let n = GetWindowTextW(h, &mut buf);
        if n <= 0 { String::new() } else { String::from_utf16_lossy(&buf[..(n as usize).min(1024)]) }
    }
}

fn class_name(h: HWND) -> String {
    unsafe {
        let mut buf = vec![0u16; 256];
        let n = GetClassNameW(h, &mut buf);
        if n <= 0 { String::new() } else { String::from_utf16_lossy(&buf[..n as usize]) }
    }
}

fn build_info(h: HWND, ctx: &mut Ctx) -> WindowInfo {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let have_wp = GetWindowPlacement(h, &mut wp).is_ok();
        let minimized = IsIconic(h).as_bool() || (have_wp && wp.showCmd == SW_SHOWMINIMIZED.0 as u32);
        let maximized = have_wp && wp.showCmd == SW_SHOWMAXIMIZED.0 as u32;
        let mut r = RECT::default();
        let rect = if minimized && have_wp {
            let n = wp.rcNormalPosition;
            Rect::new(n.left, n.top, n.right - n.left, n.bottom - n.top)
        } else if GetWindowRect(h, &mut r).is_ok() {
            Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
        } else {
            Rect::default()
        };
        let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let screen = ctx.mons.iter().position(|m| *m == mon.0 as isize).map(|i| format!("screen:{i}"));
        let (process, _path) = ctx.process_of(pid);
        WindowInfo {
            id: hwnd_id(h),
            title: window_text(h),
            class: class_name(h),
            pid,
            process,
            rect,
            visible: IsWindowVisible(h).as_bool() && !is_cloaked(h),
            minimized,
            maximized,
            foreground: h == ctx.fg,
            elevated: ctx.elevated(pid),
            screen,
        }
    }
}

unsafe extern "system" fn enum_cb(h: HWND, lp: LPARAM) -> BOOL {
    unsafe {
        let v = &mut *(lp.0 as *mut Vec<isize>);
        v.push(h.0 as isize);
    }
    BOOL::from(true)
}

fn enum_top_windows() -> Vec<HWND> {
    let mut v: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut v as *mut _ as isize));
    }
    v.into_iter().map(hwnd_from).collect()
}

/// Başlığı olan ve boyutu sıfır olmayan üst pencereler (z sırasıyla: en üstteki önce).
pub fn windows() -> HResult<Vec<WindowInfo>> {
    let mut ctx = Ctx::new();
    let mut out = Vec::new();
    for h in enum_top_windows() {
        if window_text(h).is_empty() {
            continue;
        }
        let info = build_info(h, &mut ctx);
        if info.rect.w <= 0 || info.rect.h <= 0 {
            continue;
        }
        out.push(info);
    }
    Ok(out)
}

pub fn foreground_window() -> HResult<Option<WindowInfo>> {
    let h = unsafe { GetForegroundWindow() };
    if h.0.is_null() {
        return Ok(None);
    }
    let mut ctx = Ctx::new();
    Ok(Some(build_info(h, &mut ctx)))
}

pub fn window_at(x: i32, y: i32) -> HResult<Option<WindowInfo>> {
    unsafe {
        let h = WindowFromPoint(POINT { x, y });
        if h.0.is_null() {
            return Ok(None);
        }
        let root = GetAncestor(h, GA_ROOT);
        let root = if root.0.is_null() { h } else { root };
        let mut ctx = Ctx::new();
        Ok(Some(build_info(root, &mut ctx)))
    }
}

fn info_now(h: HWND) -> WindowInfo {
    let mut ctx = Ctx::new();
    build_info(h, &mut ctx)
}

fn settle() {
    std::thread::sleep(Duration::from_millis(60));
}

fn focus(h: HWND) -> HResult<()> {
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        for attempt in 0..3 {
            let _ = SetForegroundWindow(h);
            settle();
            if GetForegroundWindow() == h {
                return Ok(());
            }
            if attempt >= 1 {
                // Ön plan kilidi: ön plandaki iş parçacığının girişine geçici bağlanıp yeniden dene.
                let fg = GetForegroundWindow();
                let fg_tid = GetWindowThreadProcessId(fg, None);
                let cur_tid = GetCurrentThreadId();
                if fg_tid != 0 && fg_tid != cur_tid {
                    let _ = AttachThreadInput(cur_tid, fg_tid, true);
                    let _ = BringWindowToTop(h);
                    let _ = SetForegroundWindow(h);
                    let _ = AttachThreadInput(cur_tid, fg_tid, false);
                    settle();
                    if GetForegroundWindow() == h {
                        return Ok(());
                    }
                }
            }
        }
    }
    Err(HandsError::new("focus_failed", "Windows pencereyi öne almaya izin vermedi (başka bir uygulama ön planı kilitlemiş olabilir)."))
}

pub fn window_op(id: &str, op: &WindowOp) -> HResult<WindowInfo> {
    let h = parse_id(id)?;
    let before = info_now(h);
    // Yönetici yetkisindeki pencereye düşük yetkiyle taşıma, boyutlandırma ve kapatma gitmez (UIPI).
    if before.elevated && !self_elevated() && !matches!(op, WindowOp::Focus) {
        return Err(HandsError::new(
            "access_denied",
            format!("\"{}\" penceresi yönetici yetkisiyle çalışan bir uygulamaya ait; Orkestra'nın yetkisi bu işe yetmez.", before.title),
        ));
    }
    unsafe {
        match op {
            WindowOp::Focus => focus(h)?,
            WindowOp::Move { x, y } => {
                if IsIconic(h).as_bool() || IsZoomed(h).as_bool() {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
                SetWindowPos(h, None, *x, *y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE).map_err(|e| map_err("Pencere taşınamadı", &e))?;
            }
            WindowOp::Resize { w, h: hh } => {
                if IsIconic(h).as_bool() || IsZoomed(h).as_bool() {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
                SetWindowPos(h, None, 0, 0, *w, *hh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE).map_err(|e| map_err("Pencere boyutlandırılamadı", &e))?;
            }
            WindowOp::Minimize => {
                let _ = ShowWindow(h, SW_MINIMIZE);
            }
            WindowOp::Maximize => {
                let _ = ShowWindow(h, SW_MAXIMIZE);
            }
            WindowOp::Restore => {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            WindowOp::Close => {
                PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)).map_err(|e| map_err("Kapatma isteği gönderilemedi", &e))?;
                // Pencere kapanış sorusu gösterip açık kalabilir; istek öncesi durum döner.
                return Ok(before);
            }
        }
    }
    settle();
    if !unsafe { IsWindow(Some(h)) }.as_bool() {
        return Ok(before);
    }
    Ok(info_now(h))
}

// ---------------------------------------------------------------------------------------------
// Uygulama
// ---------------------------------------------------------------------------------------------

pub fn apps() -> HResult<Vec<AppInfo>> {
    let ws = windows()?;
    let mut out: Vec<AppInfo> = Vec::new();
    for w in ws.iter().filter(|w| w.visible) {
        match out.iter_mut().find(|a| a.pid == w.pid) {
            Some(a) => a.windows.push(w.id.clone()),
            None => out.push(AppInfo { name: w.process.clone(), pid: w.pid, path: image_path(w.pid), windows: vec![w.id.clone()] }),
        }
    }
    Ok(out)
}

/// Komut satırı için tek bağımsız değişkeni (CommandLineToArgvW kuralıyla) tırnaklar.
fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for c in a.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                out.push(c);
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

pub fn launch(spec: &LaunchSpec) -> HResult<AppInfo> {
    let before: HashSet<String> = windows().map(|v| v.into_iter().map(|w| w.id).collect()).unwrap_or_default();
    let file = wide(&spec.target);
    let params = wide(&spec.args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" "));
    let cwd = spec.cwd.as_deref().map(wide);
    let mut pid = 0u32;
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let mut sei: SHELLEXECUTEINFOW = std::mem::zeroed();
        sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
        sei.lpFile = PCWSTR(file.as_ptr());
        if !spec.args.is_empty() {
            sei.lpParameters = PCWSTR(params.as_ptr());
        }
        if let Some(c) = &cwd {
            sei.lpDirectory = PCWSTR(c.as_ptr());
        }
        sei.nShow = SW_SHOWNORMAL.0;
        let r = ShellExecuteExW(&mut sei);
        if let Err(e) = r {
            if com {
                CoUninitialize();
            }
            let code = win32_of(&e);
            return Err(match code {
                2 | 3 => HandsError::not_found(format!("\"{}\" bulunamadı: dosya ya da program yok.", spec.target)),
                5 => HandsError::new("access_denied", format!("\"{}\" başlatılamadı: erişim reddedildi.", spec.target)),
                1223 => HandsError::new("cancelled", format!("\"{}\" başlatılamadı: Windows izin penceresi kabul edilmedi.", spec.target)),
                740 => HandsError::new("access_denied", format!("\"{}\" yönetici yetkisi istiyor; Orkestra bu izni kendisi veremez.", spec.target)),
                _ => HandsError::new("launch_failed", format!("\"{}\" başlatılamadı (Windows hatası {code}).", spec.target)),
            });
        }
        if !sei.hProcess.is_invalid() {
            let proc = Owned(sei.hProcess);
            pid = GetProcessId(proc.0);
        }
        if com {
            CoUninitialize();
        }
    }
    // Pencere görünene dek bekle: önce başlatılan sürecin penceresi; süreç başka bir sürece devrettiyse
    // (ya da numara alınamadıysa) kısa bir süre sonra öncesinde olmayan yeni görünür pencere.
    let mut windows_found: Vec<String> = Vec::new();
    let mut win_pid = pid;
    if spec.wait_window_ms > 0 {
        let start = Instant::now();
        let limit = Duration::from_millis(spec.wait_window_ms);
        let grace = Duration::from_millis(spec.wait_window_ms.min(1500));
        loop {
            let ws = windows().unwrap_or_default();
            let mine: Vec<&WindowInfo> = ws.iter().filter(|w| pid != 0 && w.pid == pid && w.visible).collect();
            if !mine.is_empty() {
                windows_found = mine.iter().map(|w| w.id.clone()).collect();
                break;
            }
            if start.elapsed() >= grace {
                if let Some(w) = ws.iter().find(|w| w.visible && !before.contains(&w.id)) {
                    windows_found = vec![w.id.clone()];
                    if pid == 0 {
                        win_pid = w.pid;
                    }
                    break;
                }
            }
            if start.elapsed() >= limit {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let path = image_path(win_pid);
    let name = path.as_deref().map(file_name_of).unwrap_or_else(|| file_name_of(&spec.target));
    Ok(AppInfo { name, pid: win_pid, path, windows: windows_found })
}

// ---------------------------------------------------------------------------------------------
// Süreç
// ---------------------------------------------------------------------------------------------

pub fn processes() -> HResult<Vec<ProcessInfo>> {
    let mut out = Vec::new();
    for (pid, parent, name, threads) in process_entries() {
        let path = image_path(pid);
        let mem = unsafe {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(h) => {
                    let h = Owned(h);
                    let mut c = PROCESS_MEMORY_COUNTERS { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
                    if GetProcessMemoryInfo(h.0, &mut c, c.cb).is_ok() { Some(c.WorkingSetSize as u64) } else { None }
                }
                Err(_) => None,
            }
        };
        out.push(ProcessInfo { pid, parent, name, path, threads, memory_bytes: mem });
    }
    if out.is_empty() {
        return Err(HandsError::new("os_error", "Süreç listesi okunamadı."));
    }
    Ok(out)
}

pub fn kill_process(pid: u32) -> HResult<()> {
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, false, pid).map_err(|e| match win32_of(&e) {
            5 => HandsError::new("access_denied", format!("{pid} numaralı süreç sonlandırılamadı: erişim reddedildi (süreç yönetici yetkisinde ya da Windows tarafından korunuyor).")),
            87 => HandsError::not_found(format!("{pid} numaralı süreç yok.")),
            c => map_win32(&format!("{pid} numaralı süreç açılamadı"), c),
        })?;
        let h = Owned(h);
        TerminateProcess(h.0, 1).map_err(|e| match win32_of(&e) {
            5 => HandsError::new("access_denied", format!("{pid} numaralı süreç sonlandırılamadı: erişim reddedildi.")),
            c => map_win32(&format!("{pid} numaralı süreç sonlandırılamadı"), c),
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Pano
// ---------------------------------------------------------------------------------------------

/// Pano başka süreçte kilitliyse 3 deneme yapar.
fn open_clipboard(owner: Option<HWND>) -> HResult<()> {
    let mut last = None;
    for i in 0..3 {
        match unsafe { OpenClipboard(owner) } {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
        if i < 2 {
            std::thread::sleep(Duration::from_millis(40));
        }
    }
    let code = last.map(|e| win32_of(&e)).unwrap_or(0);
    Err(HandsError::new("clipboard_busy", format!("Pano başka bir uygulamada kilitli; 3 denemede açılamadı (Windows hatası {code}).")))
}

struct ClipGuard;
impl Drop for ClipGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

pub fn clipboard_get() -> HResult<Option<String>> {
    open_clipboard(None)?;
    let _g = ClipGuard;
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            return Ok(None);
        }
        let h = GetClipboardData(CF_UNICODETEXT).map_err(|e| map_err("Pano okunamadı", &e))?;
        let g = HGLOBAL(h.0);
        let p = GlobalLock(g) as *const u16;
        if p.is_null() {
            return Err(HandsError::new("os_error", "Pano belleği kilitlenemedi."));
        }
        let max = GlobalSize(g) / 2;
        let mut n = 0usize;
        while n < max && *p.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        let _ = GlobalUnlock(g);
        Ok(Some(s))
    }
}

pub fn clipboard_set(text: &str) -> HResult<()> {
    // Sahipsiz (NULL) pano sahipliği SetClipboardData'yı düşürebilir; gizli iletişim penceresi sahip olur.
    let owner = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), windows::core::w!("STATIC"), windows::core::w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None).ok() };
    let r = (|| -> HResult<()> {
        open_clipboard(owner)?;
        let _g = ClipGuard;
        let data: Vec<u16> = wide(text);
        unsafe {
            EmptyClipboard().map_err(|e| map_err("Pano boşaltılamadı", &e))?;
            let g = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2).map_err(|e| map_err("Bellek ayrılamadı", &e))?;
            let p = GlobalLock(g) as *mut u16;
            if p.is_null() {
                let _ = GlobalFree(Some(g));
                return Err(HandsError::new("os_error", "Pano belleği kilitlenemedi."));
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            let _ = GlobalUnlock(g);
            if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(g.0))) {
                let _ = GlobalFree(Some(g));
                return Err(map_err("Pano yazılamadı", &e));
            }
        }
        Ok(())
    })();
    if let Some(w) = owner {
        unsafe {
            let _ = DestroyWindow(w);
        }
    }
    r
}

// ---------------------------------------------------------------------------------------------
// Bildirim
// ---------------------------------------------------------------------------------------------

fn fill_wide<const N: usize>(dst: &mut [u16; N], s: &str) {
    let mut i = 0;
    for c in s.encode_utf16() {
        if i >= N - 1 {
            break;
        }
        dst[i] = c;
        i += 1;
    }
    dst[i] = 0;
}

/// Balon bildirimi gösterir. Gizli bir pencere ve simge kendi iş parçacığında kurulur; bildirimin
/// ekranda kalması için simge birkaç saniye sonra kaldırılır (hemen kaldırılırsa bildirim kaybolur).
pub fn notify(title: &str, body: &str) -> HResult<()> {
    let (title, body) = (title.to_string(), body.to_string());
    let (tx, rx) = std::sync::mpsc::channel::<HResult<()>>();
    std::thread::spawn(move || unsafe {
        let hwnd = match CreateWindowExW(WINDOW_EX_STYLE(0), windows::core::w!("STATIC"), windows::core::w!("OrkestraHandsBildirim"), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None) {
            Ok(h) => h,
            Err(e) => {
                let _ = tx.send(Err(map_err("Bildirim penceresi açılamadı", &e)));
                return;
            }
        };
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_ICON | NIF_TIP | NIF_INFO;
        nid.hIcon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
        fill_wide(&mut nid.szTip, "Orkestra");
        fill_wide(&mut nid.szInfoTitle, &title);
        fill_wide(&mut nid.szInfo, &body);
        nid.dwInfoFlags = NIIF_INFO;
        let added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        if !added {
            let _ = DestroyWindow(hwnd);
            let _ = tx.send(Err(HandsError::new("os_error", "Bildirim simgesi eklenemedi (görev çubuğu hazır değil olabilir).")));
            return;
        }
        let _ = tx.send(Ok(()));
        std::thread::sleep(Duration::from_secs(8));
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        let _ = DestroyWindow(hwnd);
    });
    rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| Err(HandsError::new("os_error", "Bildirim zamanında gösterilemedi.")))
}

// ---------------------------------------------------------------------------------------------
// Kayıt defteri
// ---------------------------------------------------------------------------------------------

fn split_key(key: &str) -> HResult<(HKEY, String)> {
    let k = key.trim().replace('/', "\\");
    let (root, rest) = k.split_once('\\').unwrap_or((k.as_str(), ""));
    let hk = match root.to_ascii_uppercase().as_str() {
        "HKCU" | "HKEY_CURRENT_USER" => HKEY_CURRENT_USER,
        "HKLM" | "HKEY_LOCAL_MACHINE" => HKEY_LOCAL_MACHINE,
        "HKCR" | "HKEY_CLASSES_ROOT" => HKEY_CLASSES_ROOT,
        "HKU" | "HKEY_USERS" => HKEY_USERS,
        _ => return Err(HandsError::bad_params(format!("Anahtarın kökü çözülemedi: \"{root}\"."))),
    };
    Ok((hk, rest.trim_matches('\\').to_string()))
}

fn reg_err(what: &str, e: WIN32_ERROR) -> HandsError {
    match e.0 {
        2 | 3 => HandsError::not_found(format!("{what}: anahtar ya da değer yok.")),
        5 => HandsError::new("access_denied", format!("{what}: erişim reddedildi. HKLM ve sistem anahtarlarına yazmak için Orkestra'nın yönetici yetkisi gerekir; Orkestra izin penceresini kendisi onaylamaz.")),
        c => HandsError::new("os_error", format!("{what}: Windows hatası {c}.")),
    }
}

struct RegKey(HKEY);
impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open_key(root: HKEY, sub: &str, access: REG_SAM_FLAGS, what: &str) -> HResult<RegKey> {
    let s = wide(sub);
    let mut h = HKEY::default();
    let e = unsafe { RegOpenKeyExW(root, PCWSTR(s.as_ptr()), None, access, &mut h) };
    if e != ERROR_SUCCESS {
        return Err(reg_err(what, e));
    }
    Ok(RegKey(h))
}

fn hex_of(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn registry_get(key: &str, name: &str) -> HResult<Value> {
    let (root, sub) = split_key(key)?;
    let what = format!("{key} {}", if name.is_empty() { "(varsayılan)" } else { name });
    let k = open_key(root, &sub, KEY_READ, &what)?;
    let n = wide(name);
    let mut buf = vec![0u8; 512];
    let mut ty = REG_VALUE_TYPE(0);
    let mut size;
    let mut tries = 0;
    loop {
        size = buf.len() as u32;
        let e = unsafe { RegQueryValueExW(k.0, PCWSTR(n.as_ptr()), None, Some(&mut ty), Some(buf.as_mut_ptr()), Some(&mut size)) };
        if e == ERROR_SUCCESS {
            break;
        }
        if e == ERROR_MORE_DATA && tries < 5 {
            buf.resize((size as usize).max(buf.len() * 2), 0);
            tries += 1;
            continue;
        }
        return Err(reg_err(&what, e));
    }
    let data = &buf[..size as usize];
    let u16s = |d: &[u8]| -> Vec<u16> { d.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect() };
    let (kind, value) = if ty == REG_SZ || ty == REG_EXPAND_SZ {
        let w = u16s(data);
        (if ty == REG_SZ { "string" } else { "expand_string" }, json!(from_wide(&w)))
    } else if ty == REG_DWORD && data.len() >= 4 {
        ("dword", json!(u32::from_le_bytes([data[0], data[1], data[2], data[3]])))
    } else if ty == REG_QWORD && data.len() >= 8 {
        let mut b = [0u8; 8];
        b.copy_from_slice(&data[..8]);
        ("qword", json!(u64::from_le_bytes(b)))
    } else if ty == REG_MULTI_SZ {
        let w = u16s(data);
        let mut list: Vec<String> = w.split(|c| *c == 0).map(String::from_utf16_lossy).collect();
        while list.last().map(|s| s.is_empty()).unwrap_or(false) {
            list.pop();
        }
        ("multi_string", json!(list))
    } else {
        // REG_BINARY ve tanınmayan türler onaltılı yazı olarak verilir.
        ("binary", json!(hex_of(data)))
    };
    Ok(json!({ "kind": kind, "value": value, "reg_type": ty.0 }))
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()).collect()
}

pub fn registry_set(key: &str, name: &str, kind: &str, value: &Value) -> HResult<()> {
    let (root, sub) = split_key(key)?;
    if sub.is_empty() {
        return Err(HandsError::bad_params("Kökün kendisine değer yazılmaz; alt anahtar ver."));
    }
    let bad = |m: &str| HandsError::bad_params(format!("`value` {kind} türüne uymuyor: {m}"));
    let (ty, bytes): (REG_VALUE_TYPE, Vec<u8>) = match kind {
        "string" | "expand_string" => {
            let s = value.as_str().ok_or_else(|| bad("yazı bekleniyor"))?;
            let b = wide(s).iter().flat_map(|c| c.to_le_bytes()).collect();
            (if kind == "string" { REG_SZ } else { REG_EXPAND_SZ }, b)
        }
        "dword" => {
            let n = value.as_u64().filter(|n| *n <= u32::MAX as u64).ok_or_else(|| bad("0 ile 4294967295 arası sayı bekleniyor"))?;
            (REG_DWORD, (n as u32).to_le_bytes().to_vec())
        }
        "qword" => {
            let n = value.as_u64().or_else(|| value.as_str().and_then(|s| s.parse().ok())).ok_or_else(|| bad("sayı bekleniyor"))?;
            (REG_QWORD, n.to_le_bytes().to_vec())
        }
        "binary" => {
            let h = value.as_str().ok_or_else(|| bad("onaltılı yazı bekleniyor"))?;
            if h.len() % 2 != 0 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(bad("onaltılı yazı çift sayıda rakam içermeli"));
            }
            (REG_BINARY, unhex(h))
        }
        "multi_string" => {
            let a = value.as_array().ok_or_else(|| bad("yazı listesi bekleniyor"))?;
            let mut w: Vec<u16> = Vec::new();
            for v in a {
                let s = v.as_str().ok_or_else(|| bad("listede yalnız yazı olur"))?;
                w.extend(s.encode_utf16());
                w.push(0);
            }
            w.push(0);
            if a.is_empty() {
                w.push(0);
            }
            (REG_MULTI_SZ, w.iter().flat_map(|c| c.to_le_bytes()).collect())
        }
        _ => return Err(HandsError::bad_params(format!("Bilinmeyen değer türü: {kind}"))),
    };
    let what = format!("{key} {name}");
    let s = wide(&sub);
    let mut h = HKEY::default();
    let e = unsafe { RegCreateKeyExW(root, PCWSTR(s.as_ptr()), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut h, None) };
    if e != ERROR_SUCCESS {
        return Err(reg_err(&what, e));
    }
    let k = RegKey(h);
    let n = wide(name);
    let e = unsafe { RegSetValueExW(k.0, PCWSTR(n.as_ptr()), None, ty, Some(&bytes)) };
    if e != ERROR_SUCCESS {
        return Err(reg_err(&what, e));
    }
    Ok(())
}

pub fn registry_delete(key: &str, name: Option<&str>) -> HResult<()> {
    let (root, sub) = split_key(key)?;
    if sub.is_empty() {
        return Err(HandsError::bad_params("Kökün kendisi silinmez; alt anahtar ver."));
    }
    match name {
        Some(n) => {
            let k = open_key(root, &sub, KEY_SET_VALUE, &format!("{key} {n}"))?;
            let nw = wide(n);
            let e = unsafe { RegDeleteValueW(k.0, PCWSTR(nw.as_ptr())) };
            if e != ERROR_SUCCESS {
                return Err(reg_err(&format!("{key} {n}"), e));
            }
            Ok(())
        }
        None => {
            let s = wide(&sub);
            let e = unsafe { RegDeleteTreeW(root, PCWSTR(s.as_ptr())) };
            if e != ERROR_SUCCESS {
                return Err(reg_err(key, e));
            }
            // Alt anahtar adı verilen çağrı anahtarın kendisini de siler; silmediyse son adım kaldırır.
            let e = unsafe { RegDeleteKeyW(root, PCWSTR(s.as_ptr())) };
            if e != ERROR_SUCCESS && e.0 != 2 {
                return Err(reg_err(key, e));
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Sınamalar
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // --- Gerçek masaüstü, SALT OKUR ---

    #[test]
    fn gercek_pencere_listesi() {
        let ws = windows().unwrap();
        assert!(!ws.is_empty(), "pencere listesi boş: sıfır = başarısız");
        let visible: Vec<_> = ws.iter().filter(|w| w.visible).collect();
        assert!(!visible.is_empty(), "görünür pencere yok");
        for w in &ws {
            assert!(w.rect.w > 0 && w.rect.h > 0, "{} ({}) boyutsuz: {:?}", w.id, w.title, w.rect);
            assert!(w.id.starts_with("w:"));
            assert!(!w.title.is_empty());
        }
        // Ekran sırası biçimi.
        assert!(visible.iter().any(|w| w.screen.as_deref().map(|s| s.starts_with("screen:")).unwrap_or(false)), "hiçbir pencerede ekran yok");
    }

    #[test]
    fn gercek_surec_listesi_kendi_pidimizi_icerir() {
        let ps = processes().unwrap();
        assert!(ps.len() > 10, "süreç sayısı {}", ps.len());
        let me = ps.iter().find(|p| p.pid == std::process::id()).expect("kendi pid'imiz listede yok");
        assert!(!me.name.is_empty());
        assert!(me.path.is_some(), "kendi yolumuz okunabilmeli");
        assert!(me.memory_bytes.unwrap_or(0) > 0, "kendi bellek ölçümümüz sıfır");
    }

    #[test]
    fn gercek_kayit_defteri_okuma() {
        let v = registry_get("HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", "ProductName").unwrap();
        assert_eq!(v["kind"], "string");
        let s = v["value"].as_str().unwrap_or("");
        assert!(!s.is_empty(), "ProductName boş");
        assert!(s.contains("Windows"), "ProductName beklenmedik: {s}");
        // Olmayan değer not_found.
        assert_eq!(registry_get("HKCU\\Software\\OrkestraHandsOlmayanAnahtar", "x").unwrap_err().code, "not_found");
        // Sayı türü: CurrentMajorVersionNumber (Windows 10+) dword.
        let v = registry_get("HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", "CurrentMajorVersionNumber").unwrap();
        assert_eq!(v["kind"], "dword");
        assert!(v["value"].as_u64().unwrap() >= 10);
    }

    #[test]
    fn gercek_pano_okuma_hata_vermez() {
        // Yalnız okuma; içerik ne olursa olsun (metin ya da yok) hata dönmemeli.
        clipboard_get().unwrap();
    }

    #[test]
    fn gercek_window_at_on_pencere_merkezi() {
        let fg = foreground_window().unwrap().expect("ön planda pencere yok");
        assert!(fg.rect.w > 0 && fg.rect.h > 0);
        let (cx, cy) = fg.rect.center();
        let got = window_at(cx, cy).unwrap().expect("merkezde pencere yok");
        if got.id != fg.id {
            // Başka bir pencere öndeyse z sırasında ön plan penceresinden önce gelmeli.
            let ws = windows().unwrap();
            let i_fg = ws.iter().position(|w| w.id == fg.id);
            let i_got = ws.iter().position(|w| w.id == got.id);
            if let (Some(a), Some(b)) = (i_fg, i_got) {
                assert!(b <= a, "merkezdeki pencere {} ön plan penceresinin ({}) altında", got.id, fg.id);
            }
        }
    }

    #[test]
    fn ekran_sirasi_birincil_sifir() {
        let m = monitor_order();
        assert!(!m.is_empty(), "ekran sayısı sıfır");
        // Birincil ekran 0: (0,0) noktasını kapsayan ekran.
        let h = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        assert_eq!(m[0], h.0 as isize);
    }

    #[test]
    fn arguman_tirnaklama() {
        assert_eq!(quote_arg("abc"), "abc");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_arg("C:\\x y\\"), "\"C:\\x y\\\\\"");
    }

    // --- Gerçek YAZMA: Han koşar ---

    #[test]
    #[ignore = "gerçek masaüstü: Han koşar"]
    fn yazma_kayit_defteri_kendi_anahtari() {
        let key = "HKCU\\Software\\OrkestraHandsSinama";
        let _ = registry_delete(key, None);
        registry_set(key, "Ad", "string", &json!("değer ğüşiöç")).unwrap();
        registry_set(key, "Sayi", "dword", &json!(4000000000u64)).unwrap();
        registry_set(key, "Buyuk", "qword", &json!("18446744073709551615")).unwrap();
        registry_set(key, "Ikili", "binary", &json!("0aff10")).unwrap();
        registry_set(key, "Liste", "multi_string", &json!(["bir", "iki"])).unwrap();
        registry_set(key, "Genis", "expand_string", &json!("%TEMP%\\x")).unwrap();
        assert_eq!(registry_get(key, "Ad").unwrap()["value"], "değer ğüşiöç");
        assert_eq!(registry_get(key, "Sayi").unwrap()["value"], 4000000000u64);
        assert_eq!(registry_get(key, "Buyuk").unwrap()["value"], u64::MAX);
        assert_eq!(registry_get(key, "Ikili").unwrap()["value"], "0aff10");
        assert_eq!(registry_get(key, "Liste").unwrap()["value"], json!(["bir", "iki"]));
        assert_eq!(registry_get(key, "Genis").unwrap()["kind"], "expand_string");
        registry_delete(key, Some("Ad")).unwrap();
        assert_eq!(registry_get(key, "Ad").unwrap_err().code, "not_found");
        assert_eq!(registry_get(key, "Sayi").unwrap()["value"], 4000000000u64);
        registry_delete(key, None).unwrap();
        assert_eq!(registry_get(key, "Sayi").unwrap_err().code, "not_found");
        // HKLM'ye yazma: yönetici değilsek access_denied.
        if !self_elevated() {
            let e = registry_set("HKLM\\SOFTWARE\\OrkestraHandsSinama", "x", "string", &json!("y")).unwrap_err();
            assert_eq!(e.code, "access_denied");
        }
    }

    #[test]
    #[ignore = "gerçek masaüstü: Han koşar"]
    fn yazma_pano_gidis_donus() {
        let old = clipboard_get().unwrap();
        let t = format!("orkestra-sinama-{} İğüşöç 😀", std::process::id());
        clipboard_set(&t).unwrap();
        assert_eq!(clipboard_get().unwrap().as_deref(), Some(t.as_str()));
        if let Some(o) = old {
            clipboard_set(&o).unwrap();
        }
    }

    #[test]
    #[ignore = "gerçek masaüstü: Han koşar"]
    fn yazma_bildirim() {
        notify("Orkestra sınaması", "Eller bildirim sınaması").unwrap();
    }

    #[test]
    #[ignore = "gerçek masaüstü: Han koşar"]
    fn yazma_kendi_gizli_penceresinde_window_op() {
        unsafe {
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), windows::core::w!("STATIC"), windows::core::w!("OrkestraHandsSinamaPenceresi"), WS_OVERLAPPED, 50, 60, 300, 200, None, None, None, None).unwrap();
            let id = hwnd_id(h);
            let r = window_op(&id, &WindowOp::Move { x: 120, y: 140 }).unwrap();
            assert_eq!((r.rect.x, r.rect.y), (120, 140));
            let r = window_op(&id, &WindowOp::Resize { w: 410, h: 230 }).unwrap();
            assert_eq!((r.rect.w, r.rect.h), (410, 230));
            assert_eq!(r.pid, std::process::id());
            window_op(&id, &WindowOp::Close).unwrap();
            let mut msg = MSG::default();
            for _ in 0..50 {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = DispatchMessageW(&msg);
                }
                if !IsWindow(Some(h)).as_bool() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(!IsWindow(Some(h)).as_bool(), "pencere kapanmadı");
        }
    }
}
