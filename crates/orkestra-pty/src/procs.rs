//! Process facts the core needs from Windows, read only when asked (no polling):
//! the process on the other end of a local TCP connection, whether named programs run,
//! the memory of a set of processes and the priority of one process.
//!
//! Sources (Microsoft documentation, read 19.12.2026):
//! * `GetExtendedTcpTable` with `TCP_TABLE_OWNER_PID_CONNECTIONS` returns one
//!   `MIB_TCPROW_OWNER_PID` per connection with `dwOwningPid`; ports are in network byte order.
//! * `CreateToolhelp32Snapshot` + `Process32FirstW/NextW` list running programs by file name.
//! * `K32GetProcessMemoryInfo` gives the working set of a process.

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP_STATE_ESTAB, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{
        GetPriorityClass, GetProcessAffinityMask, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    const LOOPBACK: u32 = u32::from_ne_bytes([127, 0, 0, 1]);

    /// Process id of the client of a TCP connection to 127.0.0.1:`server_port` that comes
    /// from 127.0.0.1:`client_port`. The client's own row is used (local port = client port,
    /// remote port = server port); the server's mirror row would name the core itself.
    pub fn peer_pid(client_port: u16, server_port: u16) -> Option<u32> {
        let mut size: u32 = 0;
        // SAFETY: the first call only reports the needed size; the second gets a buffer of
        // that size (u32-aligned); rows are read within dwNumEntries.
        unsafe {
            for _ in 0..4 {
                let mut buf = vec![0u32; (size as usize).div_ceil(4).max(1)];
                let rc = GetExtendedTcpTable(
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                    &mut size,
                    0,
                    AF_INET as u32,
                    TCP_TABLE_OWNER_PID_CONNECTIONS,
                    0,
                );
                if rc == 122 {
                    // ERROR_INSUFFICIENT_BUFFER: `size` now holds the needed size.
                    continue;
                }
                if rc != 0 {
                    return None;
                }
                let n = buf[0] as usize;
                let rows = buf.as_ptr().add(1) as *const MIB_TCPROW_OWNER_PID;
                for i in 0..n {
                    let r = &*rows.add(i);
                    let local = u16::from_be(r.dwLocalPort as u16);
                    let remote = u16::from_be(r.dwRemotePort as u16);
                    if r.dwState == MIB_TCP_STATE_ESTAB as u32
                        && r.dwLocalAddr == LOOPBACK
                        && local == client_port
                        && remote == server_port
                    {
                        return Some(r.dwOwningPid);
                    }
                }
                return None;
            }
            None
        }
    }

    /// Which of `names` (program file names such as `LeagueClient.exe`, compared without
    /// case) run now.
    pub fn running(names: &[String]) -> Vec<String> {
        if names.is_empty() {
            return Vec::new();
        }
        let wanted: Vec<String> = names.iter().map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).collect();
        let mut found = Vec::new();
        // SAFETY: snapshot handle checked and closed; the entry struct has its size set.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                return found;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snap, &mut e);
            while ok != 0 {
                let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                let name = String::from_utf16_lossy(&e.szExeFile[..len]);
                let low = name.to_lowercase();
                if wanted.contains(&low) && !found.iter().any(|f: &String| f.to_lowercase() == low) {
                    found.push(name);
                }
                ok = Process32NextW(snap, &mut e);
            }
            CloseHandle(snap);
        }
        found
    }

    /// Sum of the working sets of `pids` in bytes (processes that cannot be opened count 0).
    pub fn working_set(pids: &[u32]) -> u64 {
        let mut total = 0u64;
        for &pid in pids {
            // SAFETY: handle checked and closed; the counters struct has its size passed.
            unsafe {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if h.is_null() {
                    continue;
                }
                let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
                c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                if K32GetProcessMemoryInfo(h, &mut c, c.cb) != 0 {
                    total += c.WorkingSetSize as u64;
                }
                CloseHandle(h);
            }
        }
        total
    }

    /// (priority class, processor affinity mask) of process `pid`, read from Windows.
    pub fn priority(pid: u32) -> Option<(u32, usize)> {
        // SAFETY: handle checked and closed; out pointers valid.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let class = GetPriorityClass(h);
            let (mut mask, mut sys) = (0usize, 0usize);
            let ok = GetProcessAffinityMask(h, &mut mask, &mut sys);
            CloseHandle(h);
            if class == 0 || ok == 0 { None } else { Some((class, mask)) }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn peer_pid(_client_port: u16, _server_port: u16) -> Option<u32> {
        None
    }
    pub fn running(_names: &[String]) -> Vec<String> {
        Vec::new()
    }
    pub fn working_set(_pids: &[u32]) -> u64 {
        0
    }
    pub fn priority(_pid: u32) -> Option<(u32, usize)> {
        None
    }
}

pub use imp::{peer_pid, priority, running, working_set};

/// Windows value of the idle priority class (`IDLE_PRIORITY_CLASS`).
pub const IDLE_PRIORITY_CLASS: u32 = 0x40;
