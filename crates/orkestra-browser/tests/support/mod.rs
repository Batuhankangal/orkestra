//! Sınama düzeneği: yerel HTTP sunucusu + `orkestra-browser` programını alt süreç olarak süren `Client`.
//! Diğer sınama dosyaları `mod support;` ile yeniden kullanır. API kararlıdır:
//!
//! ```ignore
//! let Some(mut c) = Client::start() else { return };   // oyun açıksa None döner (tarayıcılı sınama koşmaz)
//! c.ok("browser.open", json!({}));                     // sonuç Value; hata olursa panik
//! let e = c.err("browser.click", json!({"ref":"e99"}));// hata bekleyen çağrı: ApiError{code,message}
//! let (v, ms) = c.timed("browser.snapshot", json!({}));// süre ölçümü
//! let url = c.url("/form");                            // yerel sunucudaki sayfa adresi
//! ```
//! Tarayıcılı sınamalar tek tek koşar (genel kilit): paralel tarayıcı zaman aşımı üretir.
//! `Drop`: stdin kapanır, program çıkar, profil klasörü silinir; profil adını taşıyan artık süreç öldürülür.
#![allow(dead_code)]

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub mod pages_actions;
pub mod pages_state;

static GLOBAL: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

/// Oyun çalışıyorsa tarayıcılı sınama koşmaz.
pub fn game_running() -> bool {
    let out = Command::new("tasklist").output().map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase()).unwrap_or_default();
    out.contains("league of legends.exe") || out.contains("leagueclient.exe")
}

/// Komut satırında `marker` geçen süreçlerin sayısı (profil klasörü adıyla artık süreç sayımı).
pub fn procs_with(marker: &str) -> usize {
    let script = format!("(Get-CimInstance Win32_Process | Where-Object {{ $_.CommandLine -like '*{marker}*' -and $_.Name -ne 'powershell.exe' }} | Measure-Object).Count");
    let out = Command::new("powershell").args(["-NoProfile", "-Command", &script]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    out.parse().unwrap_or(0)
}

pub fn kill_procs_with(marker: &str) {
    let script = format!("Get-CimInstance Win32_Process | Where-Object {{ $_.CommandLine -like '*{marker}*' -and $_.Name -ne 'powershell.exe' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}");
    let _ = Command::new("powershell").args(["-NoProfile", "-Command", &script]).output();
}

pub fn pid_alive(pid: u32) -> bool {
    let out = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    out.split_whitespace().any(|w| w == pid.to_string())
}

// ---------------------------------------------------------------- HTTP sunucusu

fn page(path: &str) -> Option<(&'static str, String)> {
    let html = |title: &str, body: &str| {
        (
            "text/html; charset=utf-8",
            format!("<!doctype html><html lang=\"tr\"><head><meta charset=\"utf-8\"><title>{title}</title></head><body>{body}</body></html>"),
        )
    };
    Some(match path {
        "/form" => html(
            "Form Sayfası",
            "<h1>Kayıt Formu</h1><label for=ad>Ad</label><input id=ad name=ad type=text value=\"\"><label><input type=checkbox id=onay checked> Onaylıyorum</label>\
             <select id=sehir aria-label=\"Şehir\"><option>Ankara</option><option>İzmir</option></select><button id=gonder>Gönder</button><button disabled>Pasif Düğme</button><a href=\"/b\">İkinci sayfa</a>",
        ),
        "/inner" => html("İç", "<button id=ic>İç Düğme</button><p>İç paragraf</p>"),
        "/frame" => html("Çerçeve Sayfası", "<h1>Dış başlık</h1><button id=dis>Dış Düğme</button><iframe id=cf src=\"/inner\" width=300 height=120></iframe>"),
        "/shadow" => html(
            "Gölge Sayfası",
            "<my-card></my-card><script>class C extends HTMLElement{constructor(){super();const r=this.attachShadow({mode:'open'});r.innerHTML='<button id=gb>Gölge Düğme</button><input aria-label=\"Gölge Alan\">';}}customElements.define('my-card',C);</script>",
        ),
        "/tr" => html("Türkçe: çğıöşü", "<h1>Çiğdem Şükrü İığ ÖÜ</h1><button>Şükrü'nün Düğmesi</button><p>ğüşiöçı ĞÜŞİÖÇ</p>"),
        "/a" => html("Sayfa A", "<h1>A</h1><a href=\"/b\">B'ye git</a>"),
        "/b" => html("Sayfa B", "<h1>B</h1><a href=\"/a\">A'ya git</a>"),
        "/hash" => html("Hash", "<h1 id=h>Hash</h1><a href=\"#alt\">Alt</a><div style=\"height:2000px\"></div><h2 id=alt>Alt başlık</h2>"),
        "/long" => html("Uzun Sayfa", "<h1>Uzun</h1><div style=\"height:3000px;background:linear-gradient(#fff,#06c)\"></div><button id=son>Sondaki Düğme</button>"),
        "/dyn" => html(
            "Dinamik",
            "<h1>Dinamik</h1><button id=ilk>İlk Düğme</button><p id=durum>bekliyor</p><script>setTimeout(function(){var b=document.createElement('button');b.textContent='Sonradan Gelen';document.body.appendChild(b);document.getElementById('durum').textContent='hazır';},2500);</script>",
        ),
        "/print" => html("Yazdır", "<h1>PDF Sınaması</h1><p>Merhaba dünya, çğıöşü.</p>"),
        _ => return pages_actions::page(path),
    })
}

pub struct Server {
    pub port: u16,
    stop: Arc<AtomicBool>,
}

impl Server {
    pub fn start() -> Server {
        let l = TcpListener::bind("127.0.0.1:0").expect("sunucu portu açılamadı");
        let port = l.local_addr().unwrap().port();
        l.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        std::thread::spawn(move || {
            while !s2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((s, _)) => {
                        std::thread::spawn(move || serve(s));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Server { port, stop }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn serve(mut s: TcpStream) {
    let _ = s.set_nonblocking(false);
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut first = String::new();
    if r.read_line(&mut first).is_err() {
        return;
    }
    // Başlıkları oku; yalnız tarayıcının kimlik metni tutulur.
    let mut agent = String::new();
    loop {
        let mut l = String::new();
        if r.read_line(&mut l).is_err() || l.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("user-agent") {
                agent = v.trim().to_string();
            }
        }
    }
    let path = first.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
    if let Some(raw) = pages_state::raw(&path) {
        let _ = s.write_all(&raw);
        let _ = s.flush();
        return;
    }
    // Arama sitesi gibi: penceresiz tarayıcının kimlik metnine "insan mısın" sayfası, öbürlerine sonuç verir.
    let search = (path == "/arama").then(|| {
        let body = if agent.contains("Headless") || agent.is_empty() { "<title>Denetim</title><p>Bot denetimi</p>" } else { "<title>Sonuçlar</title><a class=result__a href=\"https://example.org/1\">Birinci sonuç</a>" };
        ("text/html; charset=utf-8", format!("<!doctype html><meta charset=\"utf-8\">{body}"))
    });
    let (status, ctype, body) = match search.or_else(|| page(&path)) {
        Some((c, b)) => ("200 OK", c, b),
        None => ("404 Not Found", "text/plain; charset=utf-8", "yok".to_string()),
    };
    let resp = format!("HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    let _ = s.write_all(resp.as_bytes());
    let _ = s.flush();
}

// ---------------------------------------------------------------- Client

pub struct Opts {
    /// `ORKESTRA_BROWSER_ARGS` (boşsa `--headless=new --no-sandbox`).
    pub args: Option<String>,
    /// `settings` alanlarını üzerine yaz.
    pub settings: Value,
    /// Ek ortam değişkenleri.
    pub env: Vec<(String, String)>,
    /// `ORKESTRA_BROWSER_PROFILE` verilmesin (kullanici kipi sınamaları).
    pub no_profile_env: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { args: None, settings: json!({}), env: vec![], no_profile_env: false }
    }
}

pub struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    next: u64,
    pub root: PathBuf,
    pub profile: PathBuf,
    /// Profil klasörünün adı: komut satırında artık süreç aramak için işaret.
    pub marker: String,
    pub settings: Value,
    pub events: Vec<Value>,
    pub server: Server,
    pub pid: u32,
    _guard: MutexGuard<'static, ()>,
}

impl Client {
    /// Oyun çalışıyorsa `None` (sınama atlanır).
    pub fn start() -> Option<Client> {
        Self::start_with(Opts::default())
    }

    pub fn start_with(o: Opts) -> Option<Client> {
        let guard = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        if game_running() {
            eprintln!("League of Legends çalışıyor: tarayıcılı sınama atlandı.");
            return None;
        }
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let marker = format!("okb-{}-{}", std::process::id(), n);
        let root = std::env::temp_dir().join(&marker);
        let profile = root.join("profil");
        std::fs::create_dir_all(&profile).unwrap();
        let mut settings = json!({
            "image_dir": root.join("img").display().to_string(),
            "download_dir": root.join("dl").display().to_string(),
            "orkestra_home": root.display().to_string(),
            "image_long_edge": 1568, "image_keep_s": 3600,
        });
        if let Some(m) = o.settings.as_object() {
            for (k, v) in m {
                settings[k] = v.clone();
            }
        }
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_orkestra-browser"));
        cmd.env("ORKESTRA_BROWSER_ARGS", o.args.unwrap_or_else(|| "--headless=new --no-sandbox".into()));
        if !o.no_profile_env {
            cmd.env("ORKESTRA_BROWSER_PROFILE", &profile);
        }
        for (k, v) in &o.env {
            cmd.env(k, v);
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::from(std::fs::File::create(root.join("stderr.log")).unwrap())).spawn().expect("orkestra-browser başlamadı");
        let stdin = child.stdin.take();
        let mut out = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut buf = String::new();
            let mut chunk = [0u8; 8192];
            let mut bytes: Vec<u8> = Vec::new();
            loop {
                match out.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(k) => {
                        bytes.extend_from_slice(&chunk[..k]);
                        while let Some(i) = bytes.iter().position(|b| *b == b'\n') {
                            let line: Vec<u8> = bytes.drain(..=i).collect();
                            buf.clear();
                            buf.push_str(&String::from_utf8_lossy(&line));
                            if let Ok(v) = serde_json::from_str::<Value>(buf.trim()) {
                                if tx.send(v).is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        });
        let pid = child.id();
        let server = Server::start();
        let c = Client { child, stdin, rx, next: 1, root, profile, marker, settings, events: vec![], server, pid, _guard: guard };
        let ready = c.rx.recv_timeout(Duration::from_secs(10)).expect("browser.ready gelmedi");
        assert_eq!(ready["event"], "browser.ready", "ilk satır browser.ready olmalı: {ready}");
        Some(c)
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.server.port)
    }

    pub fn set_setting(&mut self, key: &str, v: Value) {
        self.settings[key] = v;
    }

    /// Ham çağrı: `Ok(result)` ya da `Err(ApiError)`.
    pub fn call(&mut self, cmd: &str, params: Value) -> Result<Value, ApiError> {
        let id = self.next;
        self.next += 1;
        let line = json!({ "id": id, "cmd": cmd, "params": params, "settings": self.settings }).to_string();
        let stdin = self.stdin.as_mut().expect("stdin kapalı");
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let v = self.rx.recv_timeout(left).unwrap_or_else(|_| panic!("{cmd}: 120 sn içinde cevap yok"));
            if v.get("event").is_some() {
                self.events.push(v);
                continue;
            }
            if v["id"] != json!(id) {
                continue;
            }
            return if v["ok"].as_bool() == Some(true) {
                Ok(v["result"].clone())
            } else {
                Err(ApiError { code: v["error"]["code"].as_str().unwrap_or("").into(), message: v["error"]["message"].as_str().unwrap_or("").into() })
            };
        }
    }

    pub fn ok(&mut self, cmd: &str, params: Value) -> Value {
        self.call(cmd, params.clone()).unwrap_or_else(|e| panic!("{cmd} {params} hata verdi: {} / {}", e.code, e.message))
    }

    pub fn err(&mut self, cmd: &str, params: Value) -> ApiError {
        match self.call(cmd, params.clone()) {
            Ok(v) => panic!("{cmd} {params} hata vermeliydi, sonuç: {v}"),
            Err(e) => e,
        }
    }

    pub fn timed(&mut self, cmd: &str, params: Value) -> (Value, u128) {
        let t = Instant::now();
        let v = self.ok(cmd, params);
        (v, t.elapsed().as_millis())
    }

    /// Programı çökmüş gibi sonlandırır (temizlik kodu çalışmaz).
    pub fn crash_program(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// stdin'i kapatır ve programın çıkmasını bekler; döner: çıktı mı.
    pub fn close_stdin_and_wait(&mut self, secs: u64) -> bool {
        self.stdin = None;
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    /// `snapshot` sonucundaki öğelerden role ve ada uyanın ref'i.
    pub fn find_ref(snap: &Value, role: &str, name: &str) -> Option<String> {
        snap["elements"].as_array()?.iter().find(|e| e["role"] == role && e["name"].as_str().is_some_and(|n| n.contains(name))).and_then(|e| e["ref"].as_str().map(|s| s.to_string()))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stdin = None;
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut exited = false;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !exited {
            let _ = self.child.kill();
        }
        kill_procs_with(&self.marker);
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}
