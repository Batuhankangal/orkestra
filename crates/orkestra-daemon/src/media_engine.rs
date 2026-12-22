//! Görsel motor sürücüsü (adım 6, MIMARI §16.2; AC-039): `image.edit` ve `image.generate`.
//!
//! - Motor `sd-server` (stable-diffusion.cpp) ayrı süreçtir: `<veri>/engines/sd-server/<sürüm>/<paket>/`
//!   altındadır, yalnız 127.0.0.1'e ve boş bir porta bağlanır. Süreç iş gelince başlar, iş bitince
//!   (başarı, hata, iptal) KAPANIR; boşta süreç kalmaz. İş sırasında çökerse bir kez yeniden başlatılır,
//!   ikinci çöküşte iş hata verir ve son 4 KB hata çıktısını taşır.
//! - Bayraklar sürümler arasında değişir: ilk çalıştırmada `sd-server --help` okunur (program yolu
//!   başına bir kez); `--listen-ip`, `--listen-port` ya da `--diffusion-model` yoksa açık hata
//!   `engine_flags_unknown`. Sunucu açılınca `GET /sdcpp/v1/capabilities` okunur ve işe yazılır.
//! - Sürücü yolu `POST /sdcpp/v1/img_gen` (JSON, görseller base64 veri adresi) + `GET /sdcpp/v1/jobs/{id}`
//!   yoklaması (ilerleme `progress.completed/total`, birim `steps`) + `POST /sdcpp/v1/jobs/{id}/cancel`.
//!   `img_gen` 404 verirse düzenleme `POST /v1/images/edits` (multipart, eşzamanlı) ile yapılır.
//! - Kart paylaşma: iş başlamadan yerel dil modeli motoru durdurulur (`media::stop_llama_for_image`),
//!   görsel işler sırayla koşar (tek kilit), eşzamanlı çalışma yok.
//! - Sığma: [`fit`]. Sessiz kip: `media::quiet_refusal` (komutta ve motor başlamadan hemen önce).
//! - Özgün dosya değişmez: sonuç yolu `media::resolve_output` ile çözülür, yeni dosya `create_new` ile
//!   yazılır, girdinin (ve maske ile başvuru görsellerinin) sha256'sı işten önce ve sonra karşılaştırılır.
//! - Çekirdek ağa çıkmaz: motorla konuşan HTTP burada, düz TCP ile ve yalnız 127.0.0.1'e yazılıdır.

#[path = "media_png.rs"]
pub mod png_rgba;

use crate::commands::Daemon;
use crate::media::{self, CatalogModel, outpath};
use base64::Engine as _;
use orkestra_core::{CmdError, Core, Ctx, now_ms};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Maske rengi anlamı: true = beyaz (255) yeniden üretilir, siyah (0) korunur.
/// DOĞRULANAMADI: resmî belgede yazılı değil; tek kaynak ikincil (DeepWiki özeti, gorsel-not §4).
/// Gerçek motorla ölçülecek. false olursa maske motora gitmeden önce ters çevrilir.
pub const MASK_WHITE_REGENERATES: bool = true;

/// Katalog dosya görevi → `sd-server` bayrağı (gorsel-not §1.1, §2.1–2.4).
const ROLE_FLAGS: &[(&str, &str)] = &[("body", "--diffusion-model"), ("vae", "--vae"), ("text_encoder", "--llm"), ("vision_encoder", "--llm_vision"), ("clip_l", "--clip_l"), ("t5xxl", "--t5xxl")];
/// `--offload-to-cpu` ile işlemci belleğinde tutulabilen kodlayıcılar.
const OFFLOADABLE: &[&str] = &["text_encoder", "vision_encoder", "clip_l", "t5xxl"];
/// Bu bayraklar olmadan motor başlatılmaz.
const REQUIRED_FLAGS: &[&str] = &["--listen-ip", "--listen-port", "--diffusion-model"];
const TAIL_BYTES: usize = 4096;
const READY_LIMIT: Duration = Duration::from_secs(600);
const HTTP_BODY_LIMIT: u64 = 512 * 1024 * 1024;
const GB: f64 = 1_073_741_824.0;

fn t(core: &Core, tr: &str, en: &str) -> String {
    if core.lang() == orkestra_core::Lang::En { en.to_string() } else { tr.to_string() }
}

fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Sürücü arayüzü: motor ailesi değişirse (başka arka uç) bu yöntemler yeniden yazılır.
pub trait ImageEngineDriver: Send + Sync {
    /// Program adı (`sd-server.exe`).
    fn program(&self) -> &'static str;
}

/// `sd-server` sürücüsü.
pub struct SdServer;
impl ImageEngineDriver for SdServer {
    fn program(&self) -> &'static str {
        if cfg!(windows) { "sd-server.exe" } else { "sd-server" }
    }
}

// ---------------------------------------------------------------------------------------------
// Durum
// ---------------------------------------------------------------------------------------------

struct SdProc {
    pid: u32,
    port: u16,
    job: Mutex<Option<orkestra_pty::Job>>,
    dead: tokio::sync::watch::Receiver<bool>,
    tail: Arc<Mutex<VecDeque<u8>>>,
}

impl SdProc {
    fn is_dead(&self) -> bool {
        *self.dead.borrow()
    }
    fn tail_text(&self) -> String {
        let q = self.tail.lock().unwrap_or_else(|e| e.into_inner());
        let v: Vec<u8> = q.iter().copied().collect();
        String::from_utf8_lossy(&v).trim().to_string()
    }
}

#[derive(Default)]
struct Inner {
    proc: Option<Arc<SdProc>>,
    help: HashMap<PathBuf, BTreeSet<String>>,
}

/// Görsel motorun çekirdek tarafı (`MediaHub.engine`). `test_*` alanları yalnız sınamada doludur.
#[derive(Default)]
pub struct EngineState {
    inner: Mutex<Inner>,
    /// Görsel işler sırayla koşar.
    run_lock: tokio::sync::Mutex<()>,
    /// Sınama: iş yoklama aralığı (ms; varsayılan 500).
    pub test_poll_ms: Mutex<Option<u64>>,
    /// Kaç kez motor süreci başlatıldı (yeniden başlatma dahil).
    pub starts: std::sync::atomic::AtomicU64,
    /// Kart paylaşma sırası (son 64 olay): `llama_stopped` (dil modeli motoru durdu) ve `engine_started`.
    pub order: Mutex<VecDeque<String>>,
}

impl EngineState {
    /// Sıra kaydına bir olay ekler.
    pub fn mark(&self, what: &str) {
        let mut q = self.order.lock().unwrap_or_else(|e| e.into_inner());
        q.push_back(what.to_string());
        while q.len() > 64 {
            q.pop_front();
        }
    }
}

impl EngineState {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Çalışan görsel motorun (pid, port); yoksa None.
pub fn running(d: &Daemon) -> Option<(u32, u16)> {
    d.media.engine.inner().proc.as_ref().filter(|p| !p.is_dead()).map(|p| (p.pid, p.port))
}

// ---------------------------------------------------------------------------------------------
// HTTP (yalnız 127.0.0.1, düz TCP)
// ---------------------------------------------------------------------------------------------

fn dechunk(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < body.len() {
        let Some(nl) = body[at..].windows(2).position(|w| w == b"\r\n") else { break };
        let size_s = String::from_utf8_lossy(&body[at..at + nl]).to_string();
        let size = usize::from_str_radix(size_s.split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        at += nl + 2;
        if size == 0 || at + size > body.len() {
            break;
        }
        out.extend_from_slice(&body[at..at + size]);
        at += size + 2;
    }
    out
}

/// Bir istek gönderir ve (durum kodu, gövde) döndürür. Bağlantı kurulamazsa Err.
async fn http(port: u16, method: &str, path: &str, ctype: Option<&str>, body: &[u8], limit: Duration) -> Result<(u16, Vec<u8>), String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let fut = async move {
        let mut st = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.map_err(|e| format!("connect: {e}"))?;
        let mut head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
        if let Some(c) = ctype {
            head.push_str(&format!("Content-Type: {c}\r\n"));
        }
        head.push_str("\r\n");
        st.write_all(head.as_bytes()).await.map_err(|e| format!("write: {e}"))?;
        st.write_all(body).await.map_err(|e| format!("write: {e}"))?;
        let mut buf = Vec::new();
        st.take(HTTP_BODY_LIMIT).read_to_end(&mut buf).await.map_err(|e| format!("read: {e}"))?;
        let split = buf.windows(4).position(|w| w == b"\r\n\r\n").ok_or("no header end")?;
        let head = String::from_utf8_lossy(&buf[..split]).to_string();
        let code: u16 = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("no status")?;
        let raw = &buf[split + 4..];
        let lower = head.to_ascii_lowercase();
        let body = if lower.contains("transfer-encoding: chunked") { dechunk(raw) } else { raw.to_vec() };
        Ok::<_, String>((code, body))
    };
    tokio::time::timeout(limit, fut).await.map_err(|_| "timeout".to_string())?
}

async fn http_json(port: u16, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Value), String> {
    let b = body.map(|v| v.to_string().into_bytes()).unwrap_or_default();
    let (code, raw) = http(port, method, path, body.map(|_| "application/json"), &b, Duration::from_secs(60)).await?;
    Ok((code, serde_json::from_slice(&raw).unwrap_or(Value::Null)))
}

fn multipart(fields: &[(&str, Option<&str>, &[u8])]) -> (String, Vec<u8>) {
    let boundary = format!("orkestra{}", uuid::Uuid::new_v4().simple());
    let mut out = Vec::new();
    for (name, file, data) in fields {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        match file {
            Some(f) => out.extend_from_slice(format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{f}\"\r\nContent-Type: image/png\r\n\r\n").as_bytes()),
            None => out.extend_from_slice(format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes()),
        }
        out.extend_from_slice(data);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), out)
}

// ---------------------------------------------------------------------------------------------
// Motor programı ve bayraklar
// ---------------------------------------------------------------------------------------------

fn find_program(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let mut subs: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    subs.sort();
    subs.into_iter().find_map(|s| find_program(&s, name, depth - 1))
}

/// Kurulu motor: (sürüm, paket, program, çalışma zamanı klasörü). Önce `current.json` (en son
/// `image.engine.update`), sonra katalog sürümü, sonra en yeni sürüm.
pub(crate) fn engine_exe(core: &Core) -> Option<(String, String, PathBuf, Option<PathBuf>)> {
    let root = media::engine_root(core);
    let name = SdServer.program();
    if let Some(cur) = std::fs::read(root.join("current.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        if let (Some(v), Some(pkg)) = (cur["version"].as_str(), cur["package"].as_str()) {
            let dir = root.join(v).join(pkg);
            if let Some(exe) = find_program(&dir, name, 2) {
                let rt = root.join(v).join(format!("{pkg}.runtime"));
                return Some((v.to_string(), pkg.to_string(), exe, rt.is_dir().then_some(rt)));
            }
        }
    }
    let want = crate::yerel::engines(core).ok().and_then(|c| c.named(media::IMAGE_ENGINE).map(|e| e.version.clone()));
    let mut versions: Vec<PathBuf> = std::fs::read_dir(&root).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))).collect();
    versions.sort();
    versions.reverse();
    if let Some(w) = want {
        if let Some(i) = versions.iter().position(|v| v.file_name().is_some_and(|n| n.to_string_lossy() == w)) {
            let v = versions.remove(i);
            versions.insert(0, v);
        }
    }
    for v in versions {
        let mut pkgs: Vec<PathBuf> = std::fs::read_dir(&v).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir() && !p.to_string_lossy().ends_with(".runtime")).collect();
        pkgs.sort();
        for p in pkgs {
            if let Some(exe) = find_program(&p, name, 2) {
                let pkg = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let rt = p.with_file_name(format!("{pkg}.runtime"));
                return Some((v.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), pkg, exe, rt.is_dir().then_some(rt)));
            }
        }
    }
    None
}

/// `--help` çıktısındaki bayraklar (`--ad`).
pub fn parse_flags(help: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let b = help.as_bytes();
    let mut i = 0;
    while i + 2 < b.len() {
        if b[i] == b'-' && b[i + 1] == b'-' && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'-')) && b[i + 2].is_ascii_alphanumeric() {
            let mut j = i + 2;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'-' || b[j] == b'_') {
                j += 1;
            }
            out.insert(String::from_utf8_lossy(&b[i..j]).to_string());
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// `sd-server --help` (15 sn sınır; çıkış kodu önemsiz, stdout ve stderr birlikte okunur).
/// Çalışma zamanı klasörü (`<paket>.runtime`) PATH'e eklenir: yoksa program eksik kitaplıkla hiç açılmaz.
fn read_help(exe: &Path, runtime: Option<&Path>) -> Result<String, String> {
    let mut cmd = Command::new(exe);
    add_runtime(&mut cmd, runtime);
    cmd.arg("--help").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
    let (mut so, mut se) = (child.stdout.take(), child.stderr.take());
    let a = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = so.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let b = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = se.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("--help did not finish in 15 s".into());
            }
        }
    };
    let text = format!("{}\n{}", a.join().unwrap_or_default(), b.join().unwrap_or_default());
    if !status.success() && text.trim().is_empty() {
        return Err(format!("the program did not start ({status}); a library may be missing or the install is not finished"));
    }
    Ok(text)
}

fn add_runtime(cmd: &mut Command, runtime: Option<&Path>) {
    let Some(rt) = runtime else { return };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut parts = vec![rt.to_path_buf()];
    parts.extend(std::env::split_paths(&path));
    if let Ok(joined) = std::env::join_paths(parts) {
        cmd.env("PATH", joined);
    }
}

async fn flags_of(core: &Core, d: &Daemon, exe: &Path, runtime: Option<&Path>) -> Result<BTreeSet<String>, CmdError> {
    if let Some(f) = d.media.engine.inner().help.get(exe).cloned() {
        return Ok(f);
    }
    let (e2, rt) = (exe.to_path_buf(), runtime.map(Path::to_path_buf));
    let text = tokio::task::spawn_blocking(move || read_help(&e2, rt.as_deref())).await.map_err(|e| CmdError::internal(e.to_string()))?;
    let flags = text.as_deref().map(parse_flags).unwrap_or_default();
    let missing: Vec<&str> = REQUIRED_FLAGS.iter().copied().filter(|f| !flags.contains(*f)).collect();
    if !missing.is_empty() {
        let why = match &text {
            Err(e) => e.clone(),
            Ok(_) => format!("missing: {}", missing.join(", ")),
        };
        return Err(CmdError::new(
            "engine_flags_unknown",
            t(
                core,
                &format!("Görsel motorunun bayrakları okunamadı ({}; `sd-server --help`): {why}. Bu sürüm Orkestra'nın beklediği bayrakları vermiyor; motor başlatılmadı.", exe.display()),
                &format!("The image engine's flags could not be read ({}; `sd-server --help`): {why}. This version does not give the flags Orkestra expects; the engine was not started.", exe.display()),
            ),
        ));
    }
    d.media.engine.inner().help.insert(exe.to_path_buf(), flags.clone());
    Ok(flags)
}

// ---------------------------------------------------------------------------------------------
// Sığma
// ---------------------------------------------------------------------------------------------

fn file_bytes(core: &Core, m: &CatalogModel) -> Vec<(String, PathBuf, u64)> {
    let dir = media::model_dir(core, &m.id);
    m.files
        .iter()
        .filter_map(|f| {
            let p = dir.join(f.local_name()?);
            let b = std::fs::metadata(&p).map(|x| x.len()).unwrap_or(f.bytes);
            Some((f.role.clone(), p, b))
        })
        .collect()
}

/// (toplam, kodlayıcılar çıkınca kalan) bayt; katalog baytı (dosya diskte değilse) ya da diskteki bayt.
fn model_sizes(core: &Core, m: &CatalogModel) -> (u64, u64) {
    let all = file_bytes(core, m);
    let total: u64 = all.iter().map(|x| x.2).sum();
    let card: u64 = all.iter().filter(|x| !OFFLOADABLE.contains(&x.0.as_str())).map(|x| x.2).sum();
    (total, card)
}

/// Sığma bütçesi (bayt) ve kaynağı: okunabilen boş kart belleği; `media.max_vram_gb` > 0 ise o da sınırdır, küçüğü geçer.
fn budget(core: &Core, d: &Daemon) -> Option<(u64, String)> {
    let gpu = crate::yerel::gpu_probe(d);
    let free = gpu.get("free_mb").and_then(Value::as_u64).map(|mb| mb * 1024 * 1024);
    let cap = core.setting("media.max_vram_gb", None).as_u64().filter(|g| *g > 0).map(|g| g * 1024 * 1024 * 1024);
    match (free, cap) {
        (Some(f), Some(c)) if c < f => Some((c, "media.max_vram_gb".into())),
        (Some(f), _) => Some((f, "free_vram".into())),
        (None, Some(c)) => Some((c, "media.max_vram_gb".into())),
        (None, None) => None,
    }
}

/// Modelin karta yerleşimi: hepsi kartta, kodlayıcı işlemcide, ya da gövde de parça parça karta alınır.
#[derive(Clone, Copy, PartialEq)]
enum Fit {
    Full,
    EncoderInRam,
    Split,
}

/// Sığma kararı. Toplam sığarsa `Full`; kodlayıcısız kalan sığarsa `EncoderInRam`; gövdenin en az yarısına yer
/// varsa ve motor `--max-vram` veriyorsa (`can_split`) `Split` (ölçüm 21.12.2026: 12,2 GB gövde, 12,1 GB boş kart);
/// o da olmazsa `does_not_fit` ve katalogdaki aynı türden sığan en büyük model önerilir.
fn fit(core: &Core, m: &CatalogModel, cat: &[CatalogModel], budget: u64, can_split: bool) -> Result<Fit, CmdError> {
    let (total, card) = model_sizes(core, m);
    if total <= budget {
        return Ok(Fit::Full);
    }
    if card <= budget {
        return Ok(Fit::EncoderInRam);
    }
    if can_split && card / 2 <= budget {
        return Ok(Fit::Split);
    }
    let mut smaller: Vec<(u64, &CatalogModel)> = cat.iter().filter(|o| o.id != m.id && o.kind == m.kind).map(|o| (model_sizes(core, o).1, o)).filter(|(c, _)| *c > 0 && *c <= budget).collect();
    smaller.sort_by(|a, b| b.0.cmp(&a.0));
    let gb = |b: u64| format!("{:.1}", b as f64 / GB);
    let tip = match smaller.first() {
        Some((c, o)) => {
            let inst = if media::installed(core, o) { "" } else { " (önce image.models.pull)" };
            t(core, &format!("en yakın küçük model: {} ({} GB kartta){inst}", o.id, gb(*c)), &format!("the nearest smaller model: {} ({} GB on the card){}", o.id, gb(*c), if inst.is_empty() { "" } else { " (image.models.pull first)" }))
        }
        None => t(core, "katalogda sığan model yok", "no catalog model fits"),
    };
    Err(CmdError::new(
        "does_not_fit",
        t(
            core,
            &format!("{} kart belleğine sığmıyor: kodlayıcı işlemcide tutulsa bile {} GB gerekir, sınır {} GB. Öneri: {tip}.", m.id, gb(card), gb(budget)),
            &format!("{} does not fit the graphics memory: even with the encoder in RAM it needs {} GB, the limit is {} GB. Suggestion: {tip}.", m.id, gb(card), gb(budget)),
        ),
    ))
}

// ---------------------------------------------------------------------------------------------
// Süreç
// ---------------------------------------------------------------------------------------------

fn free_port() -> Result<u16, String> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    Ok(l.local_addr().map_err(|e| e.to_string())?.port())
}

struct Launch {
    exe: PathBuf,
    runtime: Option<PathBuf>,
    /// Port dışındaki bayraklar.
    args: Vec<String>,
}

fn spawn(d: &Daemon, l: &Launch) -> Result<Arc<SdProc>, String> {
    let port = free_port()?;
    let mut args: Vec<String> = vec!["--listen-ip".into(), "127.0.0.1".into(), "--listen-port".into(), port.to_string()];
    args.extend(l.args.iter().cloned());
    let mut cmd = Command::new(&l.exe);
    cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    add_runtime(&mut cmd, l.runtime.as_deref());
    for (k, v) in d.media.test_env.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        cmd.env(k, v);
    }
    if let Some(dir) = l.exe.parent() {
        cmd.current_dir(dir);
    }
    no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("could not start {}: {e}", l.exe.display()))?;
    d.media.engine.starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    d.media.engine.mark("engine_started");
    let pid = child.id();
    let job = orkestra_pty::Job::for_process(pid);
    let tail: Arc<Mutex<VecDeque<u8>>> = Arc::new(Mutex::new(VecDeque::with_capacity(TAIL_BYTES)));
    let errs = child.stderr.take().map(|mut err| {
        let t2 = tail.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while let Ok(n) = err.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut q = t2.lock().unwrap_or_else(|e| e.into_inner());
                q.extend(&buf[..n]);
                while q.len() > TAIL_BYTES {
                    q.pop_front();
                }
            }
        })
    });
    let (tx, rx) = tokio::sync::watch::channel(false);
    std::thread::spawn(move || {
        let _ = child.wait();
        if let Some(e) = errs {
            let _ = e.join();
        }
        let _ = tx.send(true);
    });
    let p = Arc::new(SdProc { pid, port, job: Mutex::new(job), dead: rx, tail });
    d.media.engine.inner().proc = Some(p.clone());
    Ok(p)
}

async fn kill(p: &SdProc) {
    let job = p.job.lock().unwrap_or_else(|e| e.into_inner()).take();
    match job {
        Some(j) => {
            let _ = j.terminate(Duration::from_secs(3));
        }
        None => {
            #[cfg(windows)]
            let _ = Command::new("taskkill").args(["/F", "/T", "/PID", &p.pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            #[cfg(not(windows))]
            let _ = Command::new("kill").args(["-9", &p.pid.to_string()]).status();
        }
    }
    let mut rx = p.dead.clone();
    let _ = tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|x| *x)).await;
}

/// Motor hazır olana dek bekler: `GET /v1/models` ya da capabilities 200.
async fn wait_ready(p: &SdProc) -> Result<(), String> {
    let deadline = Instant::now() + READY_LIMIT;
    loop {
        if p.is_dead() {
            return Err("exited".into());
        }
        if let Ok((200, _)) = http(p.port, "GET", "/v1/models", None, &[], Duration::from_secs(2)).await {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("load_timeout".into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Bağlantı koptuysa: süreç 3 sn içinde ölürse true (çöküş), yaşıyorsa false (geçici hata).
async fn died(p: &SdProc) -> bool {
    let mut rx = p.dead.clone();
    tokio::time::timeout(Duration::from_secs(3), rx.wait_for(|x| *x)).await.is_ok()
}

/// Görsel motoru durdurur; bir motor çalışıyorduysa true.
pub async fn stop(d: &Daemon) -> bool {
    let p = d.media.engine.inner().proc.take();
    match p {
        Some(p) if !p.is_dead() => {
            kill(&p).await;
            true
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Komut
// ---------------------------------------------------------------------------------------------

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty())
}

/// Görsel alanı: türü baştaki baytlardan bilinen görsel veri adresi; tür bilinmiyorsa düz base64 (api.md: iki biçim de geçer).
fn data_url(bytes: &[u8]) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    };
    match mime {
        Some(m) => format!("data:{m};base64,{b64}"),
        None => b64,
    }
}

/// En yakın komşu ile ölçekler (gorsel-not §4: maske `nearest_exact` ile boyutlanır; ara değer üretmez).
/// Oran farklıysa maske gerilir.
fn scale_nearest(w: u32, h: u32, px: &[u8], nw: u32, nh: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(nw as usize * nh as usize * 4);
    for y in 0..nh {
        let sy = (y as u64 * h as u64 / nh as u64) as usize;
        for x in 0..nw {
            let sx = (x as u64 * w as u64 / nw as u64) as usize;
            let i = (sy * w as usize + sx) * 4;
            out.extend_from_slice(&px[i..i + 4]);
        }
    }
    out
}

/// Motora giden boyun sınırları: alan en çok 1024x1024, kenar en az 64 ve 16'nın katı.
const ENGINE_MAX_AREA: u32 = 1024 * 1024;
const ENGINE_MIN_EDGE: u32 = 64;

/// Düzenlemede motora gidecek `width`, `height`: oran korunur, büyük resim küçültülür. Çok uzun resimde
/// 64 tabanı ve alan sınırı orandan önce gelir (sonuç zaten girdinin boyuna geri ölçeklenir).
pub fn engine_size(w: u32, h: u32) -> (u32, u32) {
    let (w, h) = (w.max(1) as f64, h.max(1) as f64);
    let mut scale = (ENGINE_MAX_AREA as f64 / (w * h)).sqrt().min(1.0);
    if w.min(h) * scale < ENGINE_MIN_EDGE as f64 {
        scale = ENGINE_MIN_EDGE as f64 / w.min(h);
    }
    let snap = |v: f64| ((v * scale / 16.0).round() as u32 * 16).max(ENGINE_MIN_EDGE);
    let (mut a, mut b) = (snap(w), snap(h));
    // Yuvarlama alanı aşırabilir: uzun kenar iner.
    if a as u64 * b as u64 > ENGINE_MAX_AREA as u64 {
        if a >= b {
            a = ENGINE_MAX_AREA / b / 16 * 16;
        } else {
            b = ENGINE_MAX_AREA / a / 16 * 16;
        }
    }
    (a, b)
}

/// Düzenlenen özgün resim (RGBA8, EXIF dönüklüğü uygulanmış).
struct Source {
    w: u32,
    h: u32,
    px: Vec<u8>,
    /// EXIF dönüklüğü uygulandıysa motora dosyanın baytları yerine bu PNG gider (motor EXIF okumaz).
    turned: Option<Vec<u8>>,
}

/// PNG ya da JPEG okunamazsa None: boyut bilinmez, düzenleme ölçeklemesiz ve birleştirmesiz sürer.
fn read_source(bytes: &[u8]) -> Option<Source> {
    use image::ImageDecoder as _;
    let mut dec = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_decoder().ok()?;
    let turn = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(dec).ok()?;
    img.apply_orientation(turn);
    let img = img.into_rgba8();
    let (w, h) = img.dimensions();
    let px = img.into_raw();
    let turned = if turn == image::metadata::Orientation::NoTransforms { None } else { Some(png_rgba::encode(w, h, &px).ok()?) };
    Some(Source { w, h, px, turned })
}

/// Motor sonucunun dosyaya yazılmadan önceki son işi (yalnız `image.edit`, özgün resim okunabildiyse).
struct Finish {
    src: Source,
    /// Piksel başına motor ağırlığı: 0 özgün piksel, 255 motorun pikseli.
    mask: Option<Vec<u8>>,
    jpeg: bool,
}

/// Motorun baytlarını girdinin boyuna getirir, maske varsa özgünle birleştirir, sonucun uzantısına göre kodlar.
/// Maske dışı birebirlik yalnız PNG sonuçta kurulur; JPEG kayıplıdır.
fn finish(f: &Finish, bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    let (w, h) = (f.src.w, f.src.h);
    let made = image::load_from_memory(&bytes).map_err(|e| format!("engine image: {e}"))?.into_rgba8();
    let same_size = made.dimensions() == (w, h);
    if same_size && f.mask.is_none() && !f.jpeg && bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        return Ok(bytes);
    }
    let made = if same_size { made } else { image::imageops::resize(&made, w, h, image::imageops::FilterType::CatmullRom) };
    let mut px = made.into_raw();
    if let Some(mask) = &f.mask {
        for ((new, old), &m) in px.chunks_exact_mut(4).zip(f.src.px.chunks_exact(4)).zip(mask) {
            for c in 0..4 {
                new[c] = ((old[c] as u32 * (255 - m as u32) + new[c] as u32 * m as u32 + 127) / 255) as u8;
            }
        }
    }
    if !f.jpeg {
        return png_rgba::encode(w, h, &px);
    }
    let rgb: Vec<u8> = px.chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95).encode(&rgb, w, h, image::ExtendedColorType::Rgb8).map_err(|e| format!("jpeg: {e}"))?;
    Ok(out)
}

/// Birleştirme ağırlığı (piksel başına motorun payı). Kullanıcının maskesindeki anlamdadır: `read_mask` ters
/// çevirdiyse geri çevrilir.
fn mask_weights(mask: &[u8]) -> Result<Vec<u8>, CmdError> {
    let (_, _, px) = png_rgba::decode(mask).map_err(CmdError::internal)?;
    Ok(px.chunks_exact(4).map(|c| if MASK_WHITE_REGENERATES { c[0] } else { 255 - c[0] }).collect())
}

/// Maske: yol ya da `data:image/png;base64,...`. PNG olmalı. Girdinin boyu okunabiliyorsa (PNG, JPEG) ve maskenin
/// boyu farklıysa maske girdinin boyuna en yakın komşu ile ölçeklenir (arayüzün fırçası görsel boyunu
/// bilmeyebilir). Girdinin boyu okunamazsa maske olduğu gibi gider. [`MASK_WHITE_REGENERATES`] false ise ters çevrilir.
/// Dönen: motora gidecek PNG baytları.
fn read_mask(core: &Core, raw: &str, size: Option<(u32, u32)>) -> Result<Vec<u8>, CmdError> {
    let bytes = if let Some(rest) = raw.strip_prefix("data:") {
        let b = rest.split_once("base64,").map(|(_, b)| b).ok_or_else(|| CmdError::bad_params("mask: only base64 data addresses"))?;
        base64::engine::general_purpose::STANDARD.decode(b.trim()).map_err(|e| CmdError::bad_params(format!("mask: {e}")))?
    } else {
        std::fs::read(raw).map_err(|e| CmdError::not_found(format!("mask {raw}: {e}")))?
    };
    let (w, h, mut px) = png_rgba::decode(&bytes).map_err(|e| CmdError::bad_params(t(core, &format!("Maske PNG olmalı: {e}"), &format!("The mask must be a PNG: {e}"))))?;
    let (mut w, mut h, mut changed) = (w, h, false);
    if let Some((iw, ih)) = size {
        if (w, h) != (iw, ih) {
            if w == 0 || h == 0 {
                return Err(CmdError::new("mask_size", t(core, "Maske boş.", "The mask is empty.")));
            }
            px = scale_nearest(w, h, &px, iw, ih);
            (w, h, changed) = (iw, ih, true);
        }
    }
    if !MASK_WHITE_REGENERATES {
        for c in px.chunks_exact_mut(4) {
            for x in &mut c[..3] {
                *x = 255 - *x;
            }
        }
        changed = true;
    }
    if !changed {
        return Ok(bytes);
    }
    png_rgba::encode(w, h, &px).map_err(CmdError::internal)
}

/// Önizleme (`inline`): `data_url` yazısının tavanı 2 MB; uzun kenar 16..=1600, varsayılan 512.
/// `orkestra-media/src/inline.rs` ile aynı kural; orada `image` kitaplığı küçültür, burada `png` + alan ortalaması.
pub const INLINE_MAX_DATA_URL: usize = 2 * 1024 * 1024;
const INLINE_DEFAULT_EDGE: u64 = 512;
const INLINE_EDGES: std::ops::RangeInclusive<u64> = 16..=1600;

/// `inline` ve `inline_max_edge`: inline true değilse None (şema da denetler; bu ikinci denetimdir).
fn inline_opts(p: &Value) -> Result<Option<u32>, CmdError> {
    let on = match p.get("inline") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(CmdError::bad_params("inline must be true or false")),
    };
    let edge = match p.get("inline_max_edge") {
        None | Some(Value::Null) => INLINE_DEFAULT_EDGE,
        Some(v) => v.as_u64().filter(|n| INLINE_EDGES.contains(n)).ok_or_else(|| CmdError::bad_params(format!("inline_max_edge must be an integer from 16 to 1600 ({v})")))?,
    };
    Ok(on.then_some(edge as u32))
}

/// Küçültülmüş boy: uzun kenar `max_edge`'i geçiyorsa oran korunur, yuvarlanır, en az 1; büyütülmez.
pub fn inline_fit(w: u32, h: u32, max_edge: u32) -> (u32, u32) {
    let long = w.max(h);
    if long <= max_edge || long == 0 {
        return (w.max(1), h.max(1));
    }
    let s = max_edge as f64 / long as f64;
    (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1))
}

/// Alan ortalamasıyla küçültme (RGBA8).
fn shrink_area(w: u32, h: u32, px: &[u8], nw: u32, nh: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(nw as usize * nh as usize * 4);
    for ty in 0..nh as u64 {
        let y0 = ty * h as u64 / nh as u64;
        let y1 = ((ty + 1) * h as u64 / nh as u64).max(y0 + 1).min(h as u64);
        for tx in 0..nw as u64 {
            let x0 = tx * w as u64 / nw as u64;
            let x1 = ((tx + 1) * w as u64 / nw as u64).max(x0 + 1).min(w as u64);
            let mut sum = [0u64; 4];
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = ((y * w as u64 + x) * 4) as usize;
                    for c in 0..4 {
                        sum[c] += px[i + c] as u64;
                    }
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            out.extend(sum.iter().map(|v| ((v + n / 2) / n) as u8));
        }
    }
    out
}

/// Sonuç dosyasının önizlemesi: `{data_url}` ya da `{inline_skipped}` ("not_png", "too_big", "unreadable").
pub fn inline_preview(path: &Path, max_edge: u32, cap: usize) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    let skip = |m: &mut serde_json::Map<String, Value>, why: &str| {
        m.insert("inline_skipped".into(), json!(why));
    };
    let Ok(bytes) = std::fs::read(path) else {
        skip(&mut m, "unreadable");
        return m;
    };
    if !bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        skip(&mut m, "not_png");
        return m;
    }
    let Ok((w, h, px)) = png_rgba::decode(&bytes) else {
        skip(&mut m, "not_png");
        return m;
    };
    let (nw, nh) = inline_fit(w, h, max_edge);
    let png = if (nw, nh) == (w, h) { Ok(bytes) } else { png_rgba::encode(nw, nh, &shrink_area(w, h, &px, nw, nh)) };
    let Ok(png) = png else {
        skip(&mut m, "unreadable");
        return m;
    };
    let len = "data:image/png;base64,".len() + png.len().div_ceil(3) * 4;
    if len > cap {
        skip(&mut m, "too_big");
        return m;
    }
    m.insert("data_url".into(), json!(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png))));
    m
}

struct Plan {
    job: String,
    /// `inline: true` ise önizlemenin uzun kenarı.
    inline: Option<u32>,
    launch: Launch,
    body: Value,
    /// Yedek yol (`/v1/images/edits`): (görsel, maske).
    edits: Option<(Vec<u8>, Option<Vec<u8>>, String)>,
    output: PathBuf,
    finish: Option<Arc<Finish>>,
    protect: Vec<PathBuf>,
    before: Vec<Option<String>>,
}

fn set_detail(d: &Daemon, job: &str, kv: Value) {
    d.media.job_update(job, |j| {
        if let Some(o) = kv.as_object() {
            for (k, v) in o {
                j.detail.insert(k.clone(), v.clone());
            }
        }
    });
}

/// `image.edit` ve `image.generate`.
pub async fn handle(ctx: &Ctx, d: &Arc<Daemon>, cmd: &str, p: Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    media::quiet_refusal(core)?;
    let edit = cmd == "image.edit";
    let prompt = s(&p, "prompt").ok_or_else(|| CmdError::bad_params("prompt is required"))?.to_string();
    let inline = inline_opts(&p)?;
    // Model.
    let id = s(&p, "model").map(str::to_string).or_else(|| core.setting("media.active_image_model", None).as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string)).ok_or_else(|| {
        CmdError::new("no_model", t(core, "Görsel modeli seçili değil: image.models.list ile bakın, image.models.use ile seçin ya da model verin.", "No image model is chosen: see image.models.list, choose with image.models.use or pass model."))
    })?;
    let cat = media::catalog(core)?.model;
    let m = media::find_model(core, &id)?;
    let kinds: &[&str] = if edit { &["edit"] } else { &["generate", "edit"] };
    if !kinds.contains(&m.kind.as_str()) {
        return Err(CmdError::bad_params(t(core, &format!("{id} bu iş için uygun değil (tür {}).", m.kind), &format!("{id} does not fit this job (kind {}).", m.kind))));
    }
    if !media::installed(core, &m) {
        return Err(CmdError::new("model_not_installed", t(core, &format!("{id} kurulu değil; önce image.models.pull."), &format!("{id} is not installed; image.models.pull first."))));
    }
    // Girdi, sonuç yolu, maske, başvurular.
    let (p, output) = if edit {
        let input = s(&p, "input").ok_or_else(|| CmdError::bad_params("input is required"))?;
        if !Path::new(input).is_file() {
            return Err(CmdError::not_found(format!("input {input}")));
        }
        let (p2, _) = media::resolve_output(core, cmd, &p)?;
        let o = PathBuf::from(s(&p2, "output").unwrap_or_default());
        (p2, o)
    } else {
        let o = match s(&p, "output") {
            Some(o) => PathBuf::from(o),
            None => {
                let dir = core.home.join("media-output");
                std::fs::create_dir_all(&dir).map_err(|e| CmdError::internal(format!("{}: {e}", dir.display())))?;
                outpath::next_path(&dir.join("gorsel"), "{ad}", "png")
            }
        };
        (p, o)
    };
    if output.exists() {
        return Err(CmdError::new("output_exists", t(core, &format!("Sonuç yolu zaten var: {}. Var olan dosyanın üstüne yazılmaz.", output.display()), &format!("The output path already exists: {}. An existing file is never written over.", output.display()))));
    }
    let input_bytes = if edit { Some(std::fs::read(s(&p, "input").unwrap_or_default()).map_err(|e| CmdError::internal(e.to_string()))?) } else { None };
    // Büyük resmin çözülmesi ana iş parçacığını tutmaz.
    let (input_bytes, source) = match input_bytes {
        Some(b) => tokio::task::spawn_blocking(move || {
            let source = read_source(&b);
            (Some(b), source)
        })
        .await
        .map_err(|e| CmdError::internal(e.to_string()))?,
        None => (None, None),
    };
    let size = source.as_ref().map(|s| (s.w, s.h));
    // Maske: motora giden PNG ve birleştirme ağırlıkları (girdi okunabildiyse).
    let (mask, weights) = match s(&p, "mask") {
        Some(m) if edit => {
            let (core, m) = (core.clone(), m.to_string());
            tokio::task::spawn_blocking(move || {
                let mask = read_mask(&core, &m, size)?;
                let weights = match size {
                    Some(_) => Some(mask_weights(&mask)?),
                    None => None,
                };
                Ok::<_, CmdError>((Some(mask), weights))
            })
            .await
            .map_err(|e| CmdError::internal(e.to_string()))??
        }
        Some(_) => return Err(CmdError::bad_params("mask is only for image.edit")),
        None => (None, None),
    };
    let refs: Vec<PathBuf> = p.get("ref_images").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect();
    let mut ref_bytes = Vec::new();
    for r in &refs {
        ref_bytes.push(std::fs::read(r).map_err(|e| CmdError::not_found(format!("ref_images {}: {e}", r.display())))?);
    }
    // Motor ve bayraklar.
    let (version, package, exe, runtime) = engine_exe(core).ok_or_else(|| CmdError::new("engine_missing", t(core, "Görsel motoru (sd-server) kurulu değil: image.engine.update ile kurun.", "The image engine (sd-server) is not installed: install it with image.engine.update.")))?;
    let flags = flags_of(core, d, &exe, runtime.as_deref()).await?;
    let mut args: Vec<String> = Vec::new();
    for (role, path, _) in file_bytes(core, &m) {
        let Some((_, flag)) = ROLE_FLAGS.iter().find(|(r, _)| *r == role) else { continue };
        if !flags.contains(*flag) {
            return Err(CmdError::new("engine_flags_unknown", t(core, &format!("Bu motor sürümü {flag} bayrağını vermiyor ({role} dosyası için); motor başlatılmadı."), &format!("This engine version has no {flag} flag (for the {role} file); the engine was not started."))));
        }
        args.push(flag.to_string());
        args.push(path.display().to_string());
    }
    if let Some(flag) = m.args.iter().find(|a| a.starts_with("--") && !flags.contains(a.as_str())) {
        return Err(CmdError::new("engine_flags_unknown", t(core, &format!("Bu motor sürümü {id} modelinin istediği {flag} bayrağını vermiyor; motor başlatılmadı."), &format!("This engine version has no {flag} flag that model {id} needs; the engine was not started."))));
    }
    args.extend(m.args.iter().cloned());
    // Kart paylaşma ve sığma: ayar sınırı varsa dil modeli durmadan önce de denetlenir; sonra dil modeli
    // motoru durur ve boş kart belleği okunur.
    let can_split = flags.contains("--max-vram") && flags.contains("--offload-to-cpu");
    let cap = core.setting("media.max_vram_gb", None).as_u64().filter(|g| *g > 0);
    if let Some(cap) = cap {
        fit(core, &m, &cat, cap * 1024 * 1024 * 1024, can_split)?;
    }
    media::stop_llama_for_image(d).await;
    let (fit_v, placed) = match budget(core, d) {
        Some((b, src)) => {
            let f = fit(core, &m, &cat, b, can_split)?;
            (json!({"budget_bytes": b, "source": src, "model_bytes": model_sizes(core, &m).0, "split": f == Fit::Split}), f)
        }
        None => (json!("unchecked"), Fit::Full),
    };
    let offload = placed != Fit::Full;
    if offload {
        if !flags.contains("--offload-to-cpu") {
            return Err(CmdError::new("engine_flags_unknown", t(core, "Kodlayıcı karta sığmıyor ama bu motor sürümü --offload-to-cpu vermiyor; motor başlatılmadı.", "The encoder does not fit the card but this engine version has no --offload-to-cpu; the engine was not started.")));
        }
        args.push("--offload-to-cpu".into());
    }
    // Kart sınırı: ayar varsa o; bölünen modelde 1 GB pay kalır (negatif değer: boş karttan ayrılan pay).
    if can_split && (cap.is_some() || placed == Fit::Split) {
        args.extend(["--max-vram".into(), cap.map_or("-1".to_string(), |c| c.to_string())]);
    }
    // Ağırlık dosyadan eşlenir: sistem belleği dolmaz.
    if placed == Fit::Split && flags.contains("--mmap") {
        args.push("--mmap".into());
    }
    // İstek gövdesi (api.md: img_gen).
    let steps = p.get("steps").and_then(Value::as_u64).or((m.steps > 0).then_some(m.steps as u64));
    let jpeg = output.extension().is_some_and(|e| matches!(e.to_string_lossy().to_ascii_lowercase().as_str(), "jpg" | "jpeg"));
    // Özgün resim okunabildiyse motordan PNG istenir; JPEG son adımda bir kez kodlanır.
    let mut body = json!({ "prompt": prompt, "batch_count": 1, "output_format": if jpeg && source.is_none() { "jpeg" } else { "png" } });
    if let Some(n) = steps {
        body["sample_params"] = json!({ "sample_steps": n });
    }
    if let Some(seed) = p.get("seed").and_then(Value::as_u64) {
        body["seed"] = json!(seed);
    }
    if let Some((w, h)) = size {
        let (w, h) = engine_size(w, h);
        body["width"] = json!(w);
        body["height"] = json!(h);
    }
    for k in ["width", "height"] {
        if let Some(v) = p.get(k).and_then(Value::as_u64) {
            body[k] = json!(v);
        }
    }
    // Motora giden görsel: EXIF ile döndürülmüşse döndürülmüş PNG, değilse dosyanın kendisi.
    let sent = source.as_ref().and_then(|s| s.turned.clone()).or(input_bytes);
    if let Some(img) = &sent {
        let mut r = vec![json!(data_url(img))];
        r.extend(ref_bytes.iter().map(|b| json!(data_url(b))));
        body["ref_images"] = json!(r);
        if let Some(mk) = &mask {
            body["init_image"] = json!(data_url(img));
            body["mask_image"] = json!(data_url(mk));
            // Motorun varsayılanı 0,75'tir ve maskeli yerde rengi değiştirmez (ölçüldü 22.12.2026).
            body["strength"] = json!(1.0);
        }
    }
    let mut protect: Vec<PathBuf> = refs.clone();
    if edit {
        protect.insert(0, PathBuf::from(s(&p, "input").unwrap_or_default()));
    }
    if let Some(mp) = s(&p, "mask").filter(|m| !m.starts_with("data:")) {
        protect.push(PathBuf::from(mp));
    }
    let before: Vec<Option<String>> = protect.iter().map(|x| outpath::sha256_file(x).ok()).collect();
    let job = d.media.job_open("image", if edit { s(&p, "input").unwrap_or_default() } else { &prompt });
    set_detail(d, &job, json!({
        "command": cmd, "model": id, "output": output.display().to_string(), "step": 0, "steps": steps, "percent": 0,
        "fit": fit_v, "offload_to_cpu": offload, "engine": format!("{version}/{package}"), "mask": mask.is_some(),
    }));
    if jpeg && weights.is_some() {
        // JPEG kayıplıdır: maske dışı pikseller özgünle birebir aynı kalamaz.
        set_detail(d, &job, json!({"mask_exact": false}));
    }
    let answer = json!({ "job_id": job, "output": output.display().to_string(), "model": id, "state": "running", "offload_to_cpu": offload, "fit": fit_v });
    let plan = Plan {
        job: job.clone(),
        inline,
        launch: Launch { exe, runtime, args },
        body,
        edits: sent.map(|i| (i, mask, prompt)),
        finish: source.map(|src| Arc::new(Finish { src, mask: weights, jpeg })),
        output,
        protect,
        before,
    };
    let (core2, d2) = (core.clone(), d.clone());
    tokio::spawn(async move {
        let started = Instant::now();
        let res = run(&core2, &d2, &plan).await;
        // Özgün dosya koruması: iş nasıl biterse bitsin.
        let after: Vec<Option<String>> = plan.protect.iter().map(|x| outpath::sha256_file(x).ok()).collect();
        let changed: Vec<String> = plan.protect.iter().zip(plan.before.iter().zip(after.iter())).filter(|(_, (a, b))| a.is_some() && a != b).map(|(p, _)| p.display().to_string()).collect();
        let res = if changed.is_empty() { res } else { Err(format!("input_changed: {}", changed.join(", "))) };
        // Önizleme iş "done" olmadan kurulur: arayüz bitiş olayında sorduğunda hazırdır. Yol yazma anında
        // değişmiş olabilir (`output_moved_from`): işin son `output`'u okunur.
        let preview = match (&res, plan.inline) {
            (Ok(_), Some(edge)) => {
                let out = d2.media.job_view(&plan.job).and_then(|v| v["output"].as_str().map(PathBuf::from)).unwrap_or_else(|| plan.output.clone());
                tokio::task::spawn_blocking(move || inline_preview(&out, edge, INLINE_MAX_DATA_URL)).await.ok()
            }
            _ => None,
        };
        let mut ev = Value::Null;
        d2.media.job_update(&plan.job, |j| {
            if let Some(m) = preview {
                j.inline = m;
            }
            j.detail.insert("seconds".into(), json!((started.elapsed().as_millis() as f64 / 1000.0 * 10.0).round() / 10.0));
            j.detail.insert("ended_ms".into(), json!(now_ms()));
            match &res {
                Ok(sha) => {
                    j.state = "done".into();
                    j.detail.insert("sha256".into(), json!(sha));
                    j.detail.insert("percent".into(), json!(100));
                }
                Err(_) if j.state == "cancelled" => {}
                Err(e) if e == "cancelled" => j.state = "cancelled".into(),
                Err(e) => {
                    j.state = "error".into();
                    j.error = Some(e.clone());
                }
            }
            ev = j.view();
        });
        core2.emit("media.job.done", ev);
    });
    Ok(answer)
}

fn poll_ms(d: &Daemon) -> u64 {
    d.media.engine.test_poll_ms.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or(500)
}

fn progress(core: &Core, d: &Daemon, job: &str, step: u64, total: u64) {
    let percent = if total > 0 { (step * 100 / total).min(100) } else { 0 };
    set_detail(d, job, json!({"step": step, "steps": total, "percent": percent}));
    let ev = json!({"job_id": job, "kind": "image", "step": step, "steps": total, "percent": percent});
    core.emit("image.job.progress", ev.clone());
    core.emit("media.job.progress", ev);
}

/// Bir görsel işin tamamı: sıra kilidi, motor, istek, yoklama, sonuç dosyası. Ok(sonucun sha256'sı).
/// Motor sıra kilidinin içinde kapanır: sıradaki iş kendi motorunu açmadan önce bu işin motoru gitmiştir.
async fn run(core: &Arc<Core>, d: &Arc<Daemon>, plan: &Plan) -> Result<String, String> {
    let _turn = d.media.engine.run_lock.lock().await;
    let r = run_locked(core, d, plan).await;
    stop(d).await;
    let mut bytes = r?;
    if let Some(f) = plan.finish.clone() {
        bytes = tokio::task::spawn_blocking(move || finish(&f, bytes)).await.map_err(|e| e.to_string())??;
        if d.media.job_cancelled(&plan.job) {
            return Err("cancelled".into());
        }
    }
    write_output(d, &plan.job, &plan.output, &bytes)
}

/// Motorla konuşur. Ok(motorun verdiği görsel baytları).
async fn run_locked(core: &Arc<Core>, d: &Arc<Daemon>, plan: &Plan) -> Result<Vec<u8>, String> {
    if d.media.job_cancelled(&plan.job) {
        return Err("cancelled".into());
    }
    media::quiet_refusal(core).map_err(|e| format!("{}: {}", e.code, e.message))?;
    // Kart paylaşma: dil modeli motoru görsel motordan ÖNCE durur (komut cevabından bu yana açılmış olabilir).
    media::stop_llama_for_image(d).await;
    let mut restarts = 0u32;
    'engine: loop {
        let p = spawn(d, &plan.launch)?;
        set_detail(d, &plan.job, json!({"engine_pid": p.pid, "engine_port": p.port, "restarts": restarts}));
        if let Err(e) = wait_ready(&p).await {
            if d.media.job_cancelled(&plan.job) {
                return Err("cancelled".into());
            }
            if p.is_dead() && restarts == 0 {
                restarts += 1;
                continue 'engine;
            }
            kill(&p).await;
            return Err(format!("engine_not_ready: {e}\nstderr_tail: {}", p.tail_text()));
        }
        if let Ok((200, caps)) = http_json(p.port, "GET", "/sdcpp/v1/capabilities", None).await {
            set_detail(d, &plan.job, json!({"capabilities": {"model": caps["model"], "limits": caps["limits"], "output_formats": caps["output_formats"]}}));
        }
        let sub = http_json(p.port, "POST", "/sdcpp/v1/img_gen", Some(&plan.body)).await;
        let engine_job = match sub {
            Ok((202 | 200, v)) if v["id"].is_string() => v["id"].as_str().unwrap_or("").to_string(),
            Ok((404, _)) => return edits_fallback(d, plan, &p).await,
            Ok((code, v)) => return Err(format!("engine answered {code}: {v}")),
            Err(e) => {
                if died(&p).await && restarts == 0 && !d.media.job_cancelled(&plan.job) {
                    restarts += 1;
                    continue 'engine;
                }
                return Err(format!("engine_crashed: {e}\nstderr_tail: {}", p.tail_text()));
            }
        };
        set_detail(d, &plan.job, json!({"engine_job": engine_job}));
        let mut last = (u64::MAX, 0u64);
        let mut cancel_sent: Option<Instant> = None;
        loop {
            if d.media.job_cancelled(&plan.job) && cancel_sent.is_none() {
                let _ = http_json(p.port, "POST", &format!("/sdcpp/v1/jobs/{engine_job}/cancel"), None).await;
                cancel_sent = Some(Instant::now());
            }
            if cancel_sent.is_some_and(|t| t.elapsed() > Duration::from_secs(10)) {
                return Err("cancelled".into());
            }
            match http_json(p.port, "GET", &format!("/sdcpp/v1/jobs/{engine_job}"), None).await {
                Ok((200, v)) => {
                    let pr = &v["progress"];
                    if pr["unit"].as_str().is_none_or(|u| u == "steps") {
                        let (c, tot) = (pr["completed"].as_u64().unwrap_or(0), pr["total"].as_u64().unwrap_or(0));
                        if (c, tot) != last && tot > 0 {
                            last = (c, tot);
                            progress(core, d, &plan.job, c, tot);
                        }
                    }
                    match v["status"].as_str().unwrap_or("") {
                        "completed" => {
                            let b = v.pointer("/result/images/0/b64_json").and_then(Value::as_str).ok_or("engine gave no image")?;
                            return base64::engine::general_purpose::STANDARD.decode(b).map_err(|e| format!("engine image: {e}"));
                        }
                        "failed" => return Err(format!("engine_failed: {}", v["error"])),
                        "cancelled" => return Err("cancelled".into()),
                        _ => {}
                    }
                }
                Ok((code, v)) => return Err(format!("engine answered {code}: {v}")),
                Err(e) => {
                    if d.media.job_cancelled(&plan.job) {
                        return Err("cancelled".into());
                    }
                    if died(&p).await {
                        if restarts == 0 {
                            restarts += 1;
                            continue 'engine;
                        }
                        return Err(format!("engine_crashed: {e}\nstderr_tail: {}", p.tail_text()));
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(poll_ms(d))).await;
        }
    }
}

/// `img_gen` yoksa (404) düzenleme `/v1/images/edits` ile (eşzamanlı; ilerleme ve iptal yok).
async fn edits_fallback(d: &Daemon, plan: &Plan, p: &SdProc) -> Result<Vec<u8>, String> {
    let Some((img, mask, prompt)) = &plan.edits else { return Err("the engine has no /sdcpp/v1/img_gen and image.generate has no fallback".into()) };
    set_detail(d, &plan.job, json!({"route": "/v1/images/edits"}));
    // Güç bu uçta yalnız istemin içindeki ek alanla, boy `size` alanıyla gider (api.md).
    let prompt = match plan.body.get("strength") {
        Some(s) => format!("{prompt}<sd_cpp_extra_args>{}</sd_cpp_extra_args>", json!({ "strength": s })),
        None => prompt.clone(),
    };
    let size = plan.body["width"].as_u64().zip(plan.body["height"].as_u64()).map(|(w, h)| format!("{w}x{h}"));
    let mut fields: Vec<(&str, Option<&str>, &[u8])> = vec![("prompt", None, prompt.as_bytes()), ("image[]", Some("girdi.png"), img.as_slice()), ("output_format", None, b"png")];
    if let Some(mk) = mask {
        fields.push(("mask", Some("maske.png"), mk.as_slice()));
    }
    if let Some(s) = &size {
        fields.push(("size", None, s.as_bytes()));
    }
    let (ctype, body) = multipart(&fields);
    let (code, raw) = http(p.port, "POST", "/v1/images/edits", Some(&ctype), &body, READY_LIMIT).await?;
    let v: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    if code != 200 {
        return Err(format!("engine answered {code}: {v}"));
    }
    let b = v.pointer("/data/0/b64_json").and_then(Value::as_str).ok_or("engine gave no image")?;
    base64::engine::general_purpose::STANDARD.decode(b).map_err(|e| format!("engine image: {e}"))
}

/// Sonuç dosyası yalnız YENİ dosya olarak yazılır (var olan dosyanın üstüne asla). Komut anında çözülen ad bu
/// arada başka işçe alındıysa (aynı girdiye art arda iki düzenleme) yanına yeni ad seçilir ve işin `output` alanı
/// güncellenir. Dönen: sonucun sha256'sı.
fn write_output(d: &Daemon, job: &str, out: &Path, bytes: &[u8]) -> Result<String, String> {
    use std::io::Write;
    if let Some(dir) = out.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut at = out.to_path_buf();
    let mut f = loop {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&at) {
            Ok(f) => break f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let next = outpath::next_path(out, "{ad}", "");
                if next == at {
                    return Err(format!("output {}: {e}", at.display()));
                }
                at = next;
            }
            Err(e) => return Err(format!("output {}: {e}", at.display())),
        }
    };
    f.write_all(bytes).map_err(|e| format!("output {}: {e}", at.display()))?;
    drop(f);
    if at != out {
        set_detail(d, job, json!({"output": at.display().to_string(), "output_moved_from": out.display().to_string()}));
    }
    outpath::sha256_file(&at).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_flags_are_read_with_underscores_and_not_from_inside_words() {
        let f = parse_flags("usage: sd-server [options]\n  --listen-ip <ip>  --llm_vision <p>\n  -m, --model-args a=b\nnot--this");
        assert!(f.contains("--listen-ip") && f.contains("--llm_vision") && f.contains("--model-args"), "{f:?}");
        assert!(!f.contains("--this"), "{f:?}");
    }

    #[test]
    fn dechunk_joins_the_chunks() {
        assert_eq!(dechunk(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n"), b"abcde");
    }

    /// Beklenen (koşudan önce): 16'nın katı ve sınır içi boy aynı kalır; büyük resim alana küçülür; çok küçük
    /// resim kısa kenarı 64 olacak kadar büyür; çok uzun resimde kısa kenar 96'ya yuvarlanır; yuvarlama alanı
    /// aşırırsa uzun kenar iner.
    #[test]
    fn engine_size_keeps_the_ratio_inside_the_limits() {
        for (input, want) in [((1024, 640), (1024, 640)), ((4000, 3000), (1184, 880)), ((8, 6), (80, 64)), ((10000, 100), (10000, 96)), ((1400, 1000), (1200, 864)), ((100, 70), (96, 64)), ((100_000, 1), (16384, 64))] {
            let got = engine_size(input.0, input.1);
            assert_eq!(got, want, "{input:?}");
            assert!(got.0 % 16 == 0 && got.1 % 16 == 0 && got.0 >= 64 && got.1 >= 64 && got.0 * got.1 <= 1024 * 1024, "{got:?}");
        }
    }

    #[test]
    fn png_round_trip() {
        let px: Vec<u8> = (0..4 * 3 * 2).map(|i| i as u8).collect();
        let png = png_rgba::encode(3, 2, &px).unwrap();
        assert_eq!(png_rgba::decode(&png).unwrap(), (3, 2, px));
    }
}
