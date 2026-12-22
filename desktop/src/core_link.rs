//! Çekirdeği (`orkestrad`) bulur ya da başlatır.
//!
//! Sözleşme: `docs/PROTOKOL.md` §1 (veri klasörü, `daemon.json`, `token`) ve §2 (`POST /v1/invoke`).
//! HTTP çağrısı std `TcpStream` ile elle yazılmış tek bir HTTP/1.1 isteğidir; ek paket yoktur.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Çalışan çekirdeğin adresi.
pub struct CoreAddr {
    pub port: u16,
    pub token: String,
}

/// Çekirdeğe ulaşılamama nedeni. Kullanıcıya giden metin `texts.json` içindedir;
/// burada yalnız metnin anahtarı ve `{detail}` yerine konan ayrıntı vardır.
#[derive(Debug)]
pub enum CoreError {
    NoDataDir,
    DaemonMissing(PathBuf),
    SpawnFailed(String),
    DaemonExited(String),
    Timeout,
}

impl CoreError {
    pub fn text_key(&self) -> &'static str {
        match self {
            CoreError::NoDataDir => "error_no_data_dir",
            CoreError::DaemonMissing(_) => "error_daemon_missing",
            CoreError::SpawnFailed(_) => "error_spawn_failed",
            CoreError::DaemonExited(_) => "error_daemon_exited",
            CoreError::Timeout => "error_timeout",
        }
    }

    pub fn detail(&self) -> String {
        match self {
            CoreError::DaemonMissing(p) => p.display().to_string(),
            CoreError::SpawnFailed(s) | CoreError::DaemonExited(s) => s.clone(),
            CoreError::NoDataDir | CoreError::Timeout => String::new(),
        }
    }
}

const START_WAIT: Duration = Duration::from_secs(5);
const POLL_EVERY: Duration = Duration::from_millis(50);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
const IO_TIMEOUT: Duration = Duration::from_millis(1500);
/// İkinci çekirdek kilidi alamayınca bu kodla çıkar (PROTOKOL §1); o durumda öbür çekirdek beklenir.
const EXIT_LOCKED: i32 = 3;

/// Veri klasörü: `ORKESTRA_HOME`, yoksa `%APPDATA%/Orkestra`.
pub fn data_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("ORKESTRA_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home));
    }
    std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(|a| PathBuf::from(a).join("Orkestra"))
}

/// Çalışan çekirdeği kullanır; yoksa başlatır ve en çok 5 saniye bekler.
pub fn find_or_start() -> Result<CoreAddr, CoreError> {
    let dir = data_dir().ok_or(CoreError::NoDataDir)?;
    if let Some(addr) = live_addr(&dir) {
        return Ok(addr);
    }
    let mut child = start_core()?;
    let deadline = Instant::now() + START_WAIT;
    loop {
        if let Some(addr) = live_addr(&dir) {
            return Ok(addr);
        }
        // Çekirdek erken kapandıysa beklemeyi uzatma; kilit kodu (3) başka bir çekirdeğin
        // açılmakta olduğunu gösterir, o durumda süre dolana kadar beklenir.
        if let Ok(Some(status)) = child.try_wait() {
            if status.code() != Some(EXIT_LOCKED) {
                let code = status.code().map_or_else(|| "?".to_string(), |c| c.to_string());
                return Err(CoreError::DaemonExited(code));
            }
        }
        if Instant::now() >= deadline {
            return Err(CoreError::Timeout);
        }
        thread::sleep(POLL_EVERY);
    }
}

/// `daemon.json` ve `token` okunabiliyorsa ve `app.info` başarı dönüyorsa adresi verir.
fn live_addr(dir: &Path) -> Option<CoreAddr> {
    let addr = read_addr(dir)?;
    match invoke_app_info(&addr) {
        Ok(true) => Some(addr),
        _ => None,
    }
}

fn read_addr(dir: &Path) -> Option<CoreAddr> {
    let info: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("daemon.json")).ok()?).ok()?;
    let port = u16::try_from(info.get("port")?.as_u64()?).ok()?;
    if port == 0 {
        return None;
    }
    let token = fs::read_to_string(dir.join("token")).ok()?.trim().to_string();
    // Belirteç başlığa yazılır; yalnız onaltılık karakter kabul edilir (başlık enjeksiyonu olmaz).
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(CoreAddr { port, token })
}

fn daemon_exe() -> Result<PathBuf, CoreError> {
    if let Some(p) = std::env::var_os("ORKESTRA_DAEMON_EXE").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let me = std::env::current_exe().map_err(|e| CoreError::SpawnFailed(e.to_string()))?;
    let dir = me.parent().map(Path::to_path_buf).unwrap_or_default();
    Ok(dir.join(if cfg!(windows) { "orkestrad.exe" } else { "orkestrad" }))
}

fn start_core() -> Result<Child, CoreError> {
    let exe = daemon_exe()?;
    if !exe.is_file() {
        return Err(CoreError::DaemonMissing(exe));
    }
    let mut cmd = Command::new(&exe);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(parent) = exe.parent() {
        cmd.current_dir(parent);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Pencere kapanınca da yaşasın: konsolsuz, ayrık, ayrı süreç grubu.
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    cmd.spawn().map_err(|e| CoreError::SpawnFailed(e.to_string()))
}

/// `app.info` komutunu çağırır; `{"ok": true, ...}` dönerse `true`.
fn invoke_app_info(addr: &CoreAddr) -> std::io::Result<bool> {
    let sock = SocketAddr::from(([127, 0, 0, 1], addr.port));
    let mut stream = TcpStream::connect_timeout(&sock, CONNECT_TIMEOUT)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.write_all(build_request(addr).as_bytes())?;
    let mut raw = Vec::new();
    stream.take(1 << 20).read_to_end(&mut raw)?;
    Ok(response_ok(&raw))
}

fn build_request(addr: &CoreAddr) -> String {
    let body = r#"{"id":"app.info","params":{},"actor":"user:desktop"}"#;
    format!(
        "POST /v1/invoke HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}",
        port = addr.port,
        token = addr.token,
        len = body.len(),
    )
}

/// HTTP cevabı 200 ve gövde `{"ok": true}` ise `true`. Parçalı (chunked) gövde de çözülür.
fn response_ok(raw: &[u8]) -> bool {
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let mut lines = head.split("\r\n");
    let status_ok = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .is_some_and(|code| code == "200");
    if !status_ok {
        return false;
    }
    let chunked = lines.any(|l| {
        l.split_once(':')
            .is_some_and(|(k, v)| k.trim() == "transfer-encoding" && v.contains("chunked"))
    });
    let body = &raw[split + 4..];
    let body = if chunked {
        match dechunk(body) {
            Some(b) => b,
            None => return false,
        }
    } else {
        body.to_vec()
    };
    serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("ok").and_then(serde_json::Value::as_bool))
        == Some(true)
}

fn dechunk(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = data.windows(2).position(|w| w == b"\r\n")?;
        let size_text = std::str::from_utf8(&data[..line_end]).ok()?;
        let size_text = size_text.split(';').next()?.trim();
        let size = usize::from_str_radix(size_text, 16).ok()?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        if data.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_ok_body_is_accepted() {
        let raw = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 23\r\n\r\n{\"ok\":true,\"result\":{}}";
        assert!(response_ok(raw));
    }

    #[test]
    fn error_body_and_401_are_rejected() {
        let err = b"HTTP/1.1 200 OK\r\n\r\n{\"ok\":false,\"error\":{\"code\":\"internal\",\"message\":\"x\"}}";
        assert!(!response_ok(err));
        let unauth = b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n";
        assert!(!response_ok(unauth));
        assert!(!response_ok(b"garbage"));
    }

    #[test]
    fn chunked_body_is_decoded() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"ok\"\r\n6\r\n:true}\r\n0\r\n\r\n";
        assert!(response_ok(raw));
        let broken = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n{\"ok\":true}\r\n0\r\n\r\n";
        assert!(!response_ok(broken));
    }

    #[test]
    fn request_carries_token_and_length() {
        let req = build_request(&CoreAddr { port: 47317, token: "ab12".into() });
        assert!(req.starts_with("POST /v1/invoke HTTP/1.1\r\n"));
        assert!(req.contains("Authorization: Bearer ab12\r\n"));
        assert!(req.contains("Content-Length: 52\r\n"));
        assert!(req.ends_with(r#"{"id":"app.info","params":{},"actor":"user:desktop"}"#));
    }

    #[test]
    fn read_addr_rejects_bad_token_and_reads_good_one() {
        let dir = std::env::temp_dir().join(format!("orkestra-desktop-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("daemon.json"), r#"{"pid":1,"port":47317,"version":"0.1.0","started_at":"x"}"#).unwrap();
        fs::write(dir.join("token"), "zz\r\nX-Evil: 1").unwrap();
        assert!(read_addr(&dir).is_none());
        fs::write(dir.join("token"), "0123abcdef").unwrap();
        let a = read_addr(&dir).unwrap();
        assert_eq!((a.port, a.token.as_str()), (47317, "0123abcdef"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
