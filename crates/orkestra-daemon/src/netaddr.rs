//! Small Windows system calls of adım 4: this computer's network addresses (candidates for the
//! remote listener) and the user's sign-in record (start at sign-in).
//!
//! Sources (read 19.12.2026):
//! - GetAdaptersAddresses: learn.microsoft.com/en-us/windows/win32/api/iphlpapi/nf-iphlpapi-getadaptersaddresses
//!   (ERROR_BUFFER_OVERFLOW gives the needed size in SizePointer; a 15 KB first buffer is advised),
//!   IP_ADAPTER_ADDRESSES_LH (Next, FirstUnicastAddress, FriendlyName, OperStatus: IfOperStatusUp = 1,
//!   IfType: IF_TYPE_SOFTWARE_LOOPBACK = 24), IP_ADAPTER_UNICAST_ADDRESS_LH (Next, Address).
//! - Run key: learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys
//!   (HKCU\Software\Microsoft\Windows\CurrentVersion\Run "makes the program run every time the
//!   user logs on"; the command line is at most 260 characters).
//! - RegSetKeyValueW (creates a missing subkey; cbData includes the terminating null for REG_SZ),
//!   RegGetValueW (RRF_RT_REG_SZ; ERROR_FILE_NOT_FOUND when the value is missing; size query with
//!   pvData NULL), RegDeleteKeyValueW, RegDeleteTreeW: learn.microsoft.com/en-us/windows/win32/api/winreg/.

use std::net::IpAddr;

/// The Run key of the user's sign-in record.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "Orkestra";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Up, non-loopback unicast addresses with the adapter's name. IPv6 link-local addresses are
/// left out (they need a zone to bind).
#[cfg(windows)]
pub fn local_addresses() -> Vec<(IpAddr, String)> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH,
    };
    const ERROR_BUFFER_OVERFLOW: u32 = 111;
    let mut size: u32 = 15 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    let mut rc = ERROR_BUFFER_OVERFLOW;
    for _ in 0..3 {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: the buffer is `size` bytes long and 8-byte aligned; the API writes at most that.
        rc = unsafe {
            GetAdaptersAddresses(0, GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER, std::ptr::null(), buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH, &mut size)
        };
        if rc != ERROR_BUFFER_OVERFLOW {
            break;
        }
    }
    if rc != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    // SAFETY: a linked list written by GetAdaptersAddresses inside `buf`, which lives until the end.
    unsafe {
        while !a.is_null() {
            let ad = &*a;
            if ad.OperStatus == 1 && ad.IfType != IF_TYPE_SOFTWARE_LOOPBACK {
                let name = pwstr(ad.FriendlyName);
                let mut u = ad.FirstUnicastAddress;
                while !u.is_null() {
                    let ua = &*u;
                    if let Some(ip) = sockaddr_ip(ua.Address.lpSockaddr as *const u8, ua.Address.iSockaddrLength) {
                        let link_local6 = matches!(ip, IpAddr::V6(v) if (v.segments()[0] & 0xffc0) == 0xfe80);
                        if !ip.is_loopback() && !ip.is_unspecified() && !link_local6 {
                            out.push((ip, name.clone()));
                        }
                    }
                    u = ua.Next;
                }
            }
            a = ad.Next;
        }
    }
    // IPv4 first (the usual home network address), then IPv6.
    out.sort_by_key(|(ip, _)| ip.is_ipv6());
    out
}

#[cfg(not(windows))]
pub fn local_addresses() -> Vec<(IpAddr, String)> {
    Vec::new()
}

#[cfg(windows)]
unsafe fn pwstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    // SAFETY: a null-terminated UTF-16 string written by the system.
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

/// The IP of a SOCKADDR (AF_INET = 2: address at byte 4; AF_INET6 = 23: address at byte 8).
#[cfg(windows)]
unsafe fn sockaddr_ip(p: *const u8, len: i32) -> Option<IpAddr> {
    if p.is_null() || len < 8 {
        return None;
    }
    // SAFETY: `p` points to `len` bytes of a SOCKADDR written by the system.
    let b = unsafe { std::slice::from_raw_parts(p, len as usize) };
    match u16::from_le_bytes([b[0], b[1]]) {
        2 if b.len() >= 8 => Some(IpAddr::from([b[4], b[5], b[6], b[7]])),
        23 if b.len() >= 24 => {
            let mut a = [0u8; 16];
            a.copy_from_slice(&b[8..24]);
            Some(IpAddr::from(a))
        }
        _ => None,
    }
}

/// Reads a REG_SZ value under HKEY_CURRENT_USER\`subkey`. None when the key or value is missing.
#[cfg(windows)]
pub fn reg_read(subkey: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
    reg_read_in(HKEY_CURRENT_USER, subkey, value)
}

/// The folders of the user's and the machine's stored `Path` values (REG_EXPAND_SZ comes back
/// expanded). An installer changes these; a running process keeps its old PATH.
#[cfg(windows)]
pub fn registry_path_dirs() -> Vec<std::path::PathBuf> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let user = reg_read_in(HKEY_CURRENT_USER, "Environment", "Path");
    let machine = reg_read_in(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment", "Path");
    [user, machine].into_iter().flatten().flat_map(|v| std::env::split_paths(&v).collect::<Vec<_>>()).filter(|p| !p.as_os_str().is_empty()).collect()
}

#[cfg(windows)]
fn reg_read_in(hive: windows_sys::Win32::System::Registry::HKEY, subkey: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};
    let (k, v) = (wide(subkey), wide(value));
    let mut size: u32 = 0;
    // SAFETY: size query (pvData NULL) on valid null-terminated strings.
    let rc = unsafe { RegGetValueW(hive, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) };
    if rc != 0 || size == 0 {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    // SAFETY: `buf` holds `size` bytes.
    let rc = unsafe { RegGetValueW(hive, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as *mut _, &mut size) };
    if rc != 0 {
        return None;
    }
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// Writes a REG_SZ value (the subkey is created when missing).
#[cfg(windows)]
pub fn reg_write(subkey: &str, value: &str, data: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
    let (k, v, d) = (wide(subkey), wide(value), wide(data));
    // SAFETY: valid null-terminated strings; cbData counts the terminating null.
    let rc = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), REG_SZ, d.as_ptr() as *const _, (d.len() * 2) as u32) };
    if rc == 0 { Ok(()) } else { Err(format!("RegSetKeyValueW failed with code {rc}")) }
}

/// Removes a value; a missing value is not an error.
#[cfg(windows)]
pub fn reg_delete(subkey: &str, value: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyValueW};
    if reg_read(subkey, value).is_none() {
        return Ok(());
    }
    let (k, v) = (wide(subkey), wide(value));
    // SAFETY: valid null-terminated strings.
    let rc = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr()) };
    if rc == 0 { Ok(()) } else { Err(format!("RegDeleteKeyValueW failed with code {rc}")) }
}

/// Removes a whole key under HKEY_CURRENT_USER (tests clean their own key with it).
#[cfg(windows)]
pub fn reg_delete_tree(subkey: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};
    let k = wide(subkey);
    // SAFETY: a valid null-terminated string.
    let rc = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr()) };
    if rc == 0 || rc == 2 { Ok(()) } else { Err(format!("RegDeleteTreeW failed with code {rc}")) }
}

#[cfg(not(windows))]
pub fn registry_path_dirs() -> Vec<std::path::PathBuf> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn reg_read(_: &str, _: &str) -> Option<String> {
    None
}
#[cfg(not(windows))]
pub fn reg_write(_: &str, _: &str, _: &str) -> Result<(), String> {
    Err("start at sign-in is written only on Windows".into())
}
#[cfg(not(windows))]
pub fn reg_delete(_: &str, _: &str) -> Result<(), String> {
    Ok(())
}
#[cfg(not(windows))]
pub fn reg_delete_tree(_: &str) -> Result<(), String> {
    Ok(())
}
