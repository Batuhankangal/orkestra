//! Çalışan süreçlerin listesi (güncelleme öncesi kapanış doğrulaması, MIMARI §16.3).

use std::path::{Path, PathBuf};

/// Süreç kimliği ve çalışır dosyasının tam yolu. Yolu okunamayan süreç listede yoktur.
#[cfg(windows)]
pub fn list() -> Vec<(u32, PathBuf)> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    let mut out = Vec::new();
    // SAFETY: the snapshot handle is checked and closed; the entry is a plain C struct with its size set.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snap, &mut entry) != 0;
        while more {
            let pid = entry.th32ProcessID;
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !h.is_null() {
                let mut buf = [0u16; 1024];
                let mut len = buf.len() as u32;
                if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0 {
                    out.push((pid, PathBuf::from(std::ffi::OsString::from_wide(&buf[..len as usize]))));
                }
                CloseHandle(h);
            }
            more = Process32NextW(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
    }
    out
}

#[cfg(not(windows))]
pub fn list() -> Vec<(u32, PathBuf)> {
    Vec::new()
}

#[cfg(windows)]
pub fn kill(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    // SAFETY: the handle is checked and closed.
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}

#[cfg(not(windows))]
pub fn kill(_pid: u32) {}

/// Yol karşılaştırması için tek biçim: küçük harf, `/`, `\\?\` öneki yok, sonda `/` yok.
pub fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/").to_lowercase();
    s.trim_start_matches("//?/").trim_end_matches('/').to_string()
}

/// `exe`, `dir` klasörünün (ya da alt klasörünün) içinde mi?
pub fn is_under(exe: &Path, dir: &Path) -> bool {
    let d = norm(dir);
    !d.is_empty() && norm(exe).starts_with(&format!("{d}/"))
}
