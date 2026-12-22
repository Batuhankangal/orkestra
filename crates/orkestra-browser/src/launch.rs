//! Tarayıcıyı bulma, açma ve kapatma.
//!
//! İki profil kipi (ayar `browser.profile`):
//! - `orkestra`: kendi profil klasörüyle yeni bir tarayıcı süreci açılır (`--remote-debugging-port=0`);
//!   port `<profil>/DevToolsActivePort` dosyasından okunur. Bu kipte açılan tarayıcıyı bu program kapatır.
//! - `kullanici`: kullanıcının zaten çalışan tarayıcısına bağlanır. Bu program o tarayıcıyı ASLA kapatmaz,
//!   yalnız bağlantıyı bırakır. Bağlanılamazsa `user_browser_unreachable` döner; `orkestra` kipine DÜŞÜLMEZ.
//!
//! Süreç artığı kalmaması üç katmanla sağlanır: (1) program açılışta kendini bir iş nesnesine koyar
//! (`init_job_object`, KILL_ON_JOB_CLOSE); tarayıcı ve alt süreçleri iş nesnesini miras alır, program
//! çökse bile hepsi ölür; (2) normal kapanışta CDP `Browser.close`; (3) süre dolarsa `taskkill /T /F`.
//!
//! Sınama için ortam değişkenleri:
//! - `ORKESTRA_BROWSER_ARGS`: boşlukla ayrık ek tarayıcı bayrakları (örn. `--headless=new --no-sandbox`).
//! - `ORKESTRA_BROWSER_PROFILE`: profil klasörü (ayardaki yerine geçer).
//! - `ORKESTRA_BROWSER_USER_DATA_DIR`: `kullanici` kipinde varsayılan profil klasörleri yerine bu klasöre bakılır.
//! - `ORKESTRA_BROWSER_USER_PORT`: `kullanici` kipinde 9222 yerine bu port yoklanır (`0` = port yoklaması yok).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::protocol::{BResult, BrowserError, Settings};

#[derive(Clone, Debug)]
pub struct Found {
    pub path: PathBuf,
    /// `brave` | `chrome` | `edge` | `ozel`.
    pub name: String,
}

pub const INSTALL_HINT: &str = "Brave (https://brave.com/download/) ya da Chrome (https://www.google.com/chrome/) kur, sonra komutu yeniden çalıştır.";

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// (ad, exe adı, göreli yol) üçlüsü; kök dizinler `ProgramFiles`, `ProgramFiles(x86)`, `LOCALAPPDATA`.
const KNOWN: &[(&str, &str, &str)] = &[
    ("brave", "brave.exe", "BraveSoftware\\Brave-Browser\\Application\\brave.exe"),
    ("chrome", "chrome.exe", "Google\\Chrome\\Application\\chrome.exe"),
    ("edge", "msedge.exe", "Microsoft\\Edge\\Application\\msedge.exe"),
];

fn registry_app_path(exe: &str) -> Option<PathBuf> {
    for hive in ["HKLM", "HKCU"] {
        let key = format!("{hive}\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe}");
        let Ok(out) = Command::new("reg").args(["query", &key, "/ve"]).stdin(Stdio::null()).stderr(Stdio::null()).output() else { continue };
        if !out.status.success() {
            continue;
        }
        // Çıktı yerelleştirilmiş ve OEM kod sayfasındadır: `REG_SZ` içeren satırdan sonrasını al.
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        for line in text.lines() {
            if let Some(i) = line.find("REG_SZ") {
                let p = line[i + 6..].trim();
                if !p.is_empty() && Path::new(p).is_file() {
                    return Some(PathBuf::from(p));
                }
            }
        }
    }
    None
}

fn find_named(name: &str) -> Option<PathBuf> {
    let (_, exe, rel) = KNOWN.iter().find(|k| k.0 == name)?;
    let roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().filter_map(|v| env_dir(v)).collect();
    for r in roots {
        let p = r.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    registry_app_path(exe)
}

/// `program` ayarına göre tarayıcıyı bulur: `auto` (Brave, Chrome, Edge sırasıyla), ad ya da tam yol.
pub fn find_browser(program: &str) -> BResult<Found> {
    let p = program.trim();
    let lower = p.to_ascii_lowercase();
    if lower.is_empty() || lower == "auto" {
        for (name, _, _) in KNOWN {
            if let Some(path) = find_named(name) {
                return Ok(Found { path, name: (*name).into() });
            }
        }
        return Err(BrowserError::new("browser_not_found", format!("Brave, Chrome ya da Edge bulunamadı. {INSTALL_HINT}")));
    }
    if KNOWN.iter().any(|k| k.0 == lower) {
        return match find_named(&lower) {
            Some(path) => Ok(Found { path, name: lower }),
            None => Err(BrowserError::new("browser_not_found", format!("{lower} bulunamadı. {INSTALL_HINT}"))),
        };
    }
    let path = PathBuf::from(p);
    if path.is_file() {
        let name = path.file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let name = if name.contains("brave") {
            "brave"
        } else if name.contains("chrome") {
            "chrome"
        } else if name.contains("msedge") {
            "edge"
        } else {
            "ozel"
        };
        return Ok(Found { path, name: name.into() });
    }
    Err(BrowserError::new("browser_not_found", format!("Ayarlanan tarayıcı dosyası yok: {p}. {INSTALL_HINT}")))
}

/// `orkestra` kipinin profil klasörü.
pub fn orkestra_profile_dir(s: &Settings) -> PathBuf {
    if let Some(p) = env_dir("ORKESTRA_BROWSER_PROFILE") {
        return p;
    }
    if !s.profile_dir.trim().is_empty() {
        return PathBuf::from(&s.profile_dir);
    }
    home_dir(s).join("browser-profile")
}

pub fn home_dir(s: &Settings) -> PathBuf {
    if !s.orkestra_home.trim().is_empty() {
        return PathBuf::from(&s.orkestra_home);
    }
    if let Some(h) = env_dir("ORKESTRA_HOME") {
        return h;
    }
    env_dir("APPDATA").map(|a| a.join("Orkestra")).unwrap_or_else(|| std::env::temp_dir().join("Orkestra"))
}

/// Etkin indirme klasörü.
pub fn download_dir(s: &Settings) -> PathBuf {
    if !s.download_dir.trim().is_empty() {
        PathBuf::from(&s.download_dir)
    } else {
        home_dir(s).join("downloads")
    }
}

/// Açılmış (orkestra kipi) tarayıcı süreci.
pub struct Launched {
    pub child: Child,
    pub pid: u32,
    pub profile_dir: PathBuf,
}

/// `orkestra` kipinde tarayıcıyı açar; döner: (süreç, WebSocket adresi, bulunan tarayıcı).
pub fn launch_orkestra(s: &Settings) -> BResult<(Launched, String, Found)> {
    let found = find_browser(&s.program)?;
    let profile = orkestra_profile_dir(s);
    // Tarayıcı göreli `--user-data-dir` yolunu kendi klasörüne göre çözer; yol burada mutlak yapılır.
    let profile = std::path::absolute(&profile).unwrap_or(profile);
    std::fs::create_dir_all(&profile).map_err(|e| BrowserError::new("launch_failed", format!("Profil klasörü açılamadı ({}): {e}", profile.display())))?;
    let port_file = profile.join("DevToolsActivePort");
    let _ = std::fs::remove_file(&port_file); // eski dosya yeni portu gölgelemesin
    let extra: Vec<String> = std::env::var("ORKESTRA_BROWSER_ARGS").unwrap_or_default().split_whitespace().map(|x| x.to_string()).collect();
    let mut args: Vec<String> = vec![
        format!("--user-data-dir={}", profile.display()),
        "--remote-debugging-port=0".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
    ];
    if s.headless && !extra.iter().any(|a| a.starts_with("--headless")) {
        args.push("--headless=new".into());
    }
    args.extend(extra);
    args.push("about:blank".into());
    let mut child = Command::new(&found.path)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| BrowserError::new("launch_failed", format!("Tarayıcı başlatılamadı ({}): {e}", found.path.display())))?;
    let pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(url) = read_port_file(&port_file) {
            return Ok((Launched { child, pid, profile_dir: profile }, url, found));
        }
        if let Ok(Some(st)) = child.try_wait() {
            return Err(BrowserError::new(
                "launch_failed",
                format!("Tarayıcı hemen kapandı (çıkış kodu {st}). Aynı profil klasörünü başka bir tarayıcı kullanıyor olabilir: {}", profile.display()),
            ));
        }
        if Instant::now() >= deadline {
            kill_tree(pid);
            let _ = child.wait();
            return Err(BrowserError::new("launch_failed", "Tarayıcı 30 saniyede hata ayıklama portunu açmadı."));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// `DevToolsActivePort` dosyası: 1. satır port, 2. satır `/devtools/browser/<kimlik>`. İki satır da
/// yazılmadan dosya "hazır" sayılmaz.
fn read_port_file(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut it = text.lines();
    let port: u16 = it.next()?.trim().parse().ok()?;
    let p = it.next()?.trim();
    if !p.starts_with("/devtools/") {
        return None;
    }
    Some(format!("ws://127.0.0.1:{port}{p}"))
}

fn port_open(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
}

/// `kullanici` kipi: kullanıcının çalışan tarayıcısının WebSocket adresini bulur. Önce varsayılan profil
/// klasörlerindeki `DevToolsActivePort`, sonra 9222 portu. Yoksa `user_browser_unreachable`.
///
/// DOĞRULANAMADI: Chrome 136'dan sonra varsayılan profilde `--remote-debugging-port` bayrağı artık
/// reddedilebiliyor; yerine tarayıcı içindeki `chrome://inspect/#remote-debugging` izni var ve
/// bu izinde tarayıcının bağlantı başına onay sorup sormadığı, `/json/version` adresinin açık olup
/// olmadığı bu ortamda denenmedi. Bu yüzden önce `DevToolsActivePort` dosyasındaki yol kullanılır,
/// HTTP yalnız 9222 yedeğinde kullanılır.
pub fn connect_user(s: &Settings) -> BResult<(String, Found)> {
    let found = find_browser(&s.program).ok();
    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    if let Some(d) = env_dir("ORKESTRA_BROWSER_USER_DATA_DIR") {
        dirs.push(("ozel".into(), d));
    } else if let Some(local) = env_dir("LOCALAPPDATA") {
        let all = [("brave", "BraveSoftware\\Brave-Browser\\User Data"), ("chrome", "Google\\Chrome\\User Data"), ("edge", "Microsoft\\Edge\\User Data")];
        let want = found.as_ref().map(|f| f.name.clone());
        let lower = s.program.trim().to_ascii_lowercase();
        for (n, rel) in all {
            // `auto` ya da ad verilmediyse üçüne de bak; ad verildiyse yalnız o tarayıcıya.
            if lower.is_empty() || lower == "auto" || want.as_deref() == Some(n) {
                dirs.push((n.into(), local.join(rel)));
            }
        }
    }
    for (name, dir) in &dirs {
        if let Some(url) = read_port_file(&dir.join("DevToolsActivePort")) {
            let port: u16 = url.split(':').nth(2).and_then(|x| x.split('/').next()).and_then(|x| x.parse().ok()).unwrap_or(0);
            if port != 0 && port_open(port) {
                let f = found.clone().filter(|f| &f.name == name).unwrap_or(Found { path: PathBuf::new(), name: name.clone() });
                return Ok((url, f));
            }
        }
    }
    let port: u16 = std::env::var("ORKESTRA_BROWSER_USER_PORT").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(9222);
    if port != 0 && port_open(port) {
        if let Some(url) = http_ws_url(port) {
            let f = found.unwrap_or(Found { path: PathBuf::new(), name: "ozel".into() });
            return Ok((url, f));
        }
    }
    let scheme = match found.as_ref().map(|f| f.name.as_str()) {
        Some("brave") => "brave",
        Some("edge") => "edge",
        _ => "chrome",
    };
    Err(BrowserError::new(
        "user_browser_unreachable",
        format!(
            "Kendi tarayıcına bağlanılamadı. Tek adım: tarayıcında {scheme}://inspect/#remote-debugging adresini aç ve uzaktan hata ayıklama kutusunu işaretle; sonra komutu yeniden çalıştır. (Tarayıcıyı --remote-debugging-port=9222 ile açmak da olur; varsayılan profilde bu bayrak reddedilebilir. Kutunun tam adı sürüme göre değişir: doğrulanamadı.)"
        ),
    ))
}

fn http_ws_url(port: u16) -> Option<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(3))).build().into();
    let mut resp = agent.get(&format!("http://127.0.0.1:{port}/json/version")).call().ok()?;
    let v: serde_json::Value = resp.body_mut().read_json().ok()?;
    v.get("webSocketDebuggerUrl").and_then(|x| x.as_str()).map(|s| s.to_string())
}

/// Tarayıcı süreç ağacını sonlandırır (yalnız bu program açtığı sürecin kimliğiyle).
pub fn kill_tree(pid: u32) {
    let mut c = Command::new("taskkill");
    c.args(["/T", "/F", "/PID", &pid.to_string()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let _ = c.status();
}

/// Kapanışı bekler; süre dolarsa süreç ağacını sonlandırır.
pub fn wait_exit_or_kill(l: &mut Launched, grace: Duration) {
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = l.child.try_wait() {
            // Ana süreç kapandı; alt süreçler (varsa) iş nesnesiyle ya da ağaç sonlandırmasıyla gider.
            kill_tree(l.pid);
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    kill_tree(l.pid);
    let _ = l.child.wait();
}

/// Programı ve sonradan açacağı bütün süreçleri bir iş nesnesine koyar (KILL_ON_JOB_CLOSE): program
/// çökerse işletim sistemi tarayıcı süreç ağacını da kapatır. Başarısızlık kapanış yollarını bozmaz.
#[cfg(windows)]
pub fn init_job_object() -> bool {
    use windows::Win32::System::JobObjects::*;
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let Ok(job) = CreateJobObjectW(None, windows::core::PCWSTR::null()) else { return false };
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const std::ffi::c_void, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32).is_err() {
            return false;
        }
        // Tutamak bilerek kapatılmaz: program ölünce işletim sistemi kapatır ve iş nesnesi süreçleri öldürür.
        AssignProcessToJobObject(job, GetCurrentProcess()).is_ok()
    }
}

#[cfg(not(windows))]
pub fn init_job_object() -> bool {
    false
}
