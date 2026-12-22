//! Görsel ve PDF kolu (adım 6, MIMARI §16.2; AC-039/AC-040): `media` özelliğinin çekirdek tarafı.
//!
//! - `pdf.*`, `image.text.find` ve `image.text.replace` satır satır JSON ile ayrı `orkestra-media`
//!   sürecine gider (kalıp `browser.rs`/`eller.rs`). Süreç ilk istekte başlar, `media.idle_seconds`
//!   boşta kalınca kendisi kapanır; çekirdek kapanışında ve özellik kapatılınca durdurulur.
//! - `image.models.*`, `image.engine.*` ve `image.job.*` çekirdekte koşar: katalog okuma, `models_dir`
//!   altına indirme (`orkestra-fetch get`: `.part`, Range ile sürdürme, bayt ve özet denetimi), disk yeri
//!   denetimi, onaylı silme, etkin model ayarı ve iş tablosu.
//! - `image.edit` ve `image.generate` işleyicisi `media_engine.rs`'dedir (görsel motor sürücüsü).
//! - Özgün dosya değişmez: yazan komutta sonuç yolu çekirdekte de çözülür (girdinin yanına yeni ad,
//!   [`outpath::next_path`]); girdi yolu ile aynıysa reddedilir; girdinin sha256'sı komuttan önce ve
//!   sonra karşılaştırılır, değiştiyse komut `input_changed` hatası verir.
//! - Kısıtlı klasör: çekirdek `format = "path"` alanlarını (girdi, verilmiş çıktı, dizi öğeleri) denetler; kendiliğinden
//!   çözülen sonuç yolu girdinin klasöründedir, ikinci kart açılmaz.
//! - Sessiz kip: listedeki program çalışırken görsel ve PDF işi reddedilir (`quiet_mode`).

#[path = "../../orkestra-media/src/outpath.rs"]
#[allow(dead_code)]
pub mod outpath;

use crate::commands::Daemon;
use orkestra_core::{CmdError, Core, CoreBuilder, Ctx, now_ms};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

const TAIL_BYTES: usize = 4096;
const READY_LIMIT: Duration = Duration::from_secs(15);
/// PDF ve OCR işi uzun sürebilir.
const REQUEST_LIMIT: Duration = Duration::from_secs(600);
/// Görsel motor (`sd-server`) katalog adı.
pub const IMAGE_ENGINE: &str = "sd-server";
/// Süreç programı.
pub const MEDIA_PROGRAM: &str = "orkestra-media";

type Pending = HashMap<u64, tokio::sync::oneshot::Sender<Result<Value, CmdError>>>;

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

// ---------------------------------------------------------------------------------------------
// Katalog
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
pub struct Catalog {
    #[serde(default)]
    pub hf_base: String,
    #[serde(default)]
    pub model: Vec<CatalogModel>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    #[serde(default)]
    pub title: String,
    pub kind: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub license_warning: bool,
    #[serde(default)]
    pub steps: u32,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub unverified: Vec<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub files: Vec<CatalogFile>,
    /// Bu modelin motora eklenen bayrakları (bayrak, değer, ...); motor bayrağı vermiyorsa iş başlamaz.
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CatalogFile {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub quant: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub url: String,
}

impl CatalogFile {
    /// Diskteki dosya adı (depo yolunun son parçası); ad bilinmiyorsa None.
    pub fn local_name(&self) -> Option<String> {
        let n = self.name.rsplit(['/', '\\']).next().unwrap_or("").trim();
        (!n.is_empty() && n != "." && n != "..").then(|| n.to_string())
    }
}

/// Katalog: veri klasöründe `media/image-models.toml` varsa o (sınamalar adresleri 127.0.0.1'e
/// böyle çevirir), yoksa çekirdeğe gömülü olan.
pub fn catalog(core: &Core) -> Result<Catalog, CmdError> {
    let own = core.home.join("media").join("image-models.toml");
    let text = std::fs::read_to_string(&own).unwrap_or_else(|_| orkestra_core::registry::IMAGE_MODELS.to_string());
    toml::from_str(&text).map_err(|e| CmdError::internal(format!("image model catalog: {e}")))
}

/// Model klasörü: `media.models_dir`, boşsa `<veri>/media-models`.
pub fn models_dir(core: &Core) -> PathBuf {
    match core.setting("media.models_dir", None).as_str().map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => PathBuf::from(v),
        None => core.home.join("media-models"),
    }
}

pub(crate) fn model_dir(core: &Core, id: &str) -> PathBuf {
    models_dir(core).join(id)
}

/// `pdfium-win-x64.tgz` -> `pdfium-win-x64` (açılan klasörün adı); arşiv değilse None.
fn archive_stem(name: &str) -> Option<String> {
    let l = name.to_lowercase();
    if l.ends_with(".tgz") {
        Some(name[..name.len() - 4].to_string())
    } else if l.ends_with(".tar.gz") {
        Some(name[..name.len() - 7].to_string())
    } else {
        None
    }
}

/// Bir dosyanın durumu: (kurulu mu, diskteki bayt).
fn file_state(core: &Core, m: &CatalogModel, f: &CatalogFile) -> (bool, u64) {
    let Some(n) = f.local_name() else { return (false, 0) };
    let p = model_dir(core, &m.id).join(&n);
    // Archive (`.tgz`): the downloader unpacks it and deletes the archive; "installed" = the unpacked folder exists.
    if let Some(stem) = archive_stem(&n) {
        let d = model_dir(core, &m.id).join(stem);
        return (d.is_dir(), 0);
    }
    match std::fs::metadata(&p) {
        Ok(md) if md.is_file() => (f.bytes == 0 || md.len() == f.bytes, md.len()),
        _ => (false, 0),
    }
}

pub(crate) fn installed(core: &Core, m: &CatalogModel) -> bool {
    !m.files.is_empty() && m.files.iter().all(|f| file_state(core, m, f).0)
}

fn safe_id(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '\\', ':']) && !id.contains("..")
}

// ---------------------------------------------------------------------------------------------
// Durum
// ---------------------------------------------------------------------------------------------

struct MProc {
    pid: u32,
    stdin: Mutex<Option<ChildStdin>>,
    pending: Mutex<Pending>,
    next_id: AtomicU64,
    tail: Mutex<VecDeque<u8>>,
    stopping: AtomicBool,
    dead_tx: tokio::sync::watch::Sender<bool>,
    ready_tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    job: Mutex<Option<orkestra_pty::Job>>,
}

impl MProc {
    fn dead(&self) -> bool {
        *self.dead_tx.borrow()
    }
    fn tail_text(&self) -> String {
        let q = self.tail.lock().unwrap_or_else(|e| e.into_inner());
        let v: Vec<u8> = q.iter().copied().collect();
        String::from_utf8_lossy(&v).trim().to_string()
    }
}

/// İş tablosundaki bir satır (indirme, motor güncellemesi, görsel iş).
pub struct MJob {
    pub id: String,
    pub kind: String,
    pub target: String,
    pub state: String,
    pub bytes: u64,
    pub total: u64,
    pub error: Option<String>,
    pub files: Vec<Value>,
    pub started_ms: u64,
    /// Görsel işin ek alanları (step, steps, percent, output, sha256, seconds, model ...); görünüme eklenir.
    pub detail: serde_json::Map<String, Value>,
    /// `inline: true` ile başlatılan görsel işin önizlemesi (`data_url` ya da `inline_skipped`). Görünüme
    /// (olay, iş listesi) girmez; yalnız `image.job.status {job_id}` cevabına eklenir (2 MB her olayda taşınmasın).
    pub inline: serde_json::Map<String, Value>,
    child: Arc<Mutex<Option<Child>>>,
}

impl MJob {
    pub fn view(&self) -> Value {
        let mut v = json!({
            "job_id": self.id, "kind": self.kind, "target": self.target, "state": self.state,
            "bytes": self.bytes, "total": self.total, "error": self.error, "files": self.files,
            "started_ms": self.started_ms,
        });
        if let Some(o) = v.as_object_mut() {
            for (k, x) in &self.detail {
                o.insert(k.clone(), x.clone());
            }
        }
        v
    }
}

#[derive(Default)]
struct MState {
    proc: Option<Arc<MProc>>,
    jobs: HashMap<String, MJob>,
}

/// `orkestra-media` sürecinin ve görsel iş tablosunun çekirdek tarafı. `test_*` alanları yalnız sınamada doludur.
#[derive(Default)]
pub struct MediaHub {
    st: Mutex<MState>,
    start_lock: tokio::sync::Mutex<()>,
    /// Sınama: `orkestra-media` yerine koşan program ve bayrakları.
    pub test_command: Mutex<Option<(PathBuf, Vec<String>)>>,
    /// Sınama: sürece eklenen ortam değişkenleri.
    pub test_env: Mutex<Vec<(String, String)>>,
    /// Sınama: diskteki boş yer yerine bu bayt sayısı.
    pub test_free_bytes: Mutex<Option<u64>>,
    /// Sınama: `stop_llama_for_image` kaç kez çağrıldı.
    pub llama_stops: AtomicU64,
    /// Görsel motor (`sd-server`) süreci ve bayrak önbelleği (`media_engine.rs`).
    pub engine: crate::media_engine::EngineState,
}

impl MediaHub {
    fn st(&self) -> std::sync::MutexGuard<'_, MState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Çalışan `orkestra-media` sürecinin kimliği (yoksa None).
    pub fn pid(&self) -> Option<u32> {
        self.st().proc.as_ref().filter(|p| !p.dead()).map(|p| p.pid)
    }
    /// Yeni iş satırı açar ve kimliğini verir (`media_engine.rs` görsel işi için de kullanır).
    pub fn job_open(&self, kind: &str, target: &str) -> String {
        let id = crate::yerel::new_id("m");
        self.st().jobs.insert(
            id.clone(),
            MJob { id: id.clone(), kind: kind.into(), target: target.into(), state: "running".into(), bytes: 0, total: 0, error: None, files: Vec::new(), started_ms: now_ms(), detail: serde_json::Map::new(), inline: serde_json::Map::new(), child: Arc::new(Mutex::new(None)) },
        );
        id
    }
    /// İş satırını günceller (yoksa bir şey yapmaz).
    pub fn job_update(&self, id: &str, f: impl FnOnce(&mut MJob)) {
        if let Some(j) = self.st().jobs.get_mut(id) {
            f(j);
        }
    }
    /// İş satırının görünümü.
    pub fn job_view(&self, id: &str) -> Option<Value> {
        self.st().jobs.get(id).map(MJob::view)
    }
    /// İş iptal edildi mi (görsel motor sürücüsü yoklama döngüsünde okur).
    pub fn job_cancelled(&self, id: &str) -> bool {
        self.st().jobs.get(id).is_some_and(|j| j.state == "cancelled")
    }
}

/// Görsel iş ekran kartını dil modeli motoruyla paylaşır: çalışan `llama-server` durdurulur
/// (MIMARI §16.2 "kart paylaşımı"). Bir motor çalışıyorduysa true.
pub async fn stop_llama_for_image(d: &Daemon) -> bool {
    d.media.llama_stops.fetch_add(1, Ordering::SeqCst);
    let ran = crate::yerel::stop_engine(d).await;
    d.media.engine.mark("llama_stopped");
    ran
}

/// Sessiz kip açık ve listedeki program çalışıyorsa görsel ve PDF işi reddedilir.
pub fn quiet_refusal(core: &Core) -> Result<(), CmdError> {
    let q = crate::commands::quiet_programs_running(core);
    if q.is_empty() {
        return Ok(());
    }
    Err(CmdError::new(
        "quiet_mode",
        t(core, &format!("Sessiz kip açık ve {} çalışıyor: görsel ve PDF işi çalıştırılmadı.", q.join(", ")), &format!("Quiet mode is on and {} runs: the image and PDF work did not run.", q.join(", "))),
    ))
}

// ---------------------------------------------------------------------------------------------
// Süreç
// ---------------------------------------------------------------------------------------------

fn settings_json(core: &Core) -> Value {
    let g = |k: &str| core.setting(k, None);
    let s = |k: &str| g(k).as_str().unwrap_or("").trim().to_string();
    let image_dir = core.home.join("media-images");
    let _ = std::fs::create_dir_all(&image_dir);
    let mdir = models_dir(core);
    json!({
        "output_name": s("media.output_name"),
        "models_dir": mdir.display().to_string(),
        "idle_seconds": g("media.idle_seconds").as_u64().unwrap_or(120),
        "onnxruntime_path": s("media.onnxruntime_path"),
        "font": s("media.font"),
        "pdfium_dir": mdir.join("pdfium-win-x64").display().to_string(),
        "image_dir": image_dir.display().to_string(),
        "home": core.home.display().to_string(),
    })
}

fn media_exe(core: &Core, d: &Daemon) -> Result<(PathBuf, Vec<String>), CmdError> {
    if let Some(c) = d.media.test_command.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Ok(c);
    }
    crate::yerel::sibling_program(&d.local, MEDIA_PROGRAM).map(|p| (p, Vec::new())).ok_or_else(|| {
        CmdError::new("media_missing", t(core, "Görsel ve PDF programı (orkestra-media) çekirdeğin yanında bulunamadı; Orkestra'yı yeniden kurun.", "The image and PDF program (orkestra-media) is not next to the core; reinstall Orkestra."))
    })
}

fn crashed(core: &Core, tail: &str) -> CmdError {
    let tail = if tail.is_empty() { String::new() } else { format!("\nstderr_tail: {tail}") };
    CmdError::new(
        "media_crashed",
        format!(
            "{}{tail}",
            t(core, "Görsel ve PDF programı beklenmedik biçimde kapandı; komut tekrarlanmadı. Komutu yeniden çağırın (program yeniden başlar).", "The image and PDF program closed unexpectedly; the command was not repeated. Call the command again (the program starts again).")
        ),
    )
}

fn on_exit(core: Option<Arc<Core>>, d: Option<Arc<Daemon>>, p: &Arc<MProc>) {
    let _ = p.dead_tx.send(true);
    let tail = p.tail_text();
    let pending: Pending = std::mem::take(&mut *p.pending.lock().unwrap_or_else(|e| e.into_inner()));
    if let Some(d) = &d {
        let mut st = d.media.st();
        if st.proc.as_ref().is_some_and(|c| Arc::ptr_eq(c, p)) {
            st.proc = None;
        }
    }
    for (_, tx) in pending {
        let e = match &core {
            Some(c) => crashed(c, &tail),
            None => CmdError::new("media_crashed", tail.clone()),
        };
        let _ = tx.send(Err(e));
    }
    if let Some(c) = core {
        c.emit("media.changed", json!({ "state": "stopped", "pid": p.pid }));
    }
}

fn read_loop(core: Weak<Core>, p: Arc<MProc>, out: impl Read) {
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(ev) = v.get("event").and_then(Value::as_str) {
            if ev == "media.ready" {
                if let Some(tx) = p.ready_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(());
                }
            } else if ev.starts_with("media.") && ev != "media.changed" {
                if let Some(c) = core.upgrade() {
                    c.emit(ev, v.get("data").cloned().unwrap_or(Value::Null));
                }
            }
            continue;
        }
        let Some(id) = v.get("id").and_then(Value::as_u64) else { continue };
        let tx = p.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        let Some(tx) = tx else { continue };
        let res = if v["ok"] == true {
            Ok(v.get("result").cloned().unwrap_or(Value::Null))
        } else {
            let e = &v["error"];
            Err(CmdError::new(e["code"].as_str().unwrap_or("media_error"), e["message"].as_str().unwrap_or("")))
        };
        let _ = tx.send(res);
    }
}

fn spawn_proc(core: &Arc<Core>, d: &Arc<Daemon>) -> Result<(Arc<MProc>, tokio::sync::oneshot::Receiver<()>), CmdError> {
    let (exe, args) = media_exe(core, d)?;
    let mut cmd = Command::new(&exe);
    cmd.args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.env("ORKESTRA_MEDIA_IDLE_S", core.setting("media.idle_seconds", None).as_u64().unwrap_or(120).to_string());
    for (k, v) in d.media.test_env.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        cmd.env(k, v);
    }
    no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| CmdError::new("media_start_failed", format!("{} ({}): {e}", t(core, "Görsel ve PDF programı başlamadı", "The image and PDF program did not start"), exe.display())))?;
    let pid = child.id();
    let job = orkestra_pty::Job::for_process(pid);
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let p = Arc::new(MProc {
        pid,
        stdin: Mutex::new(child.stdin.take()),
        pending: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(1),
        tail: Mutex::new(VecDeque::with_capacity(TAIL_BYTES)),
        stopping: AtomicBool::new(false),
        dead_tx: tokio::sync::watch::channel(false).0,
        ready_tx: Mutex::new(Some(ready_tx)),
        job: Mutex::new(job),
    });
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let (cw, p2) = (Arc::downgrade(core), p.clone());
    let reader = std::thread::spawn(move || {
        if let Some(out) = stdout {
            read_loop(cw, p2, out);
        }
    });
    let p3 = p.clone();
    let errs = std::thread::spawn(move || {
        let Some(mut err) = stderr else { return };
        let mut buf = [0u8; 2048];
        while let Ok(n) = err.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut q = p3.tail.lock().unwrap_or_else(|e| e.into_inner());
            q.extend(&buf[..n]);
            while q.len() > TAIL_BYTES {
                q.pop_front();
            }
        }
    });
    let (cw, dw, p4) = (Arc::downgrade(core), Arc::downgrade(d), p.clone());
    std::thread::spawn(move || {
        let _ = child.wait();
        let _ = reader.join();
        let _ = errs.join();
        on_exit(cw.upgrade(), dw.upgrade(), &p4);
    });
    Ok((p, ready_rx))
}

async fn stop_proc(p: &Arc<MProc>) {
    p.stopping.store(true, Ordering::SeqCst);
    // `shutdown` isteği, sonra stdin kapanır; 2 sn sonra iş nesnesiyle kesilir.
    {
        let mut g = p.stdin.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(w) = g.as_mut() {
            let _ = writeln!(w, "{}", json!({"id": 0, "cmd": "shutdown", "params": {}, "settings": {}}));
            let _ = w.flush();
        }
        drop(g.take());
    }
    let mut rx = p.dead_tx.subscribe();
    if tokio::time::timeout(Duration::from_secs(2), rx.wait_for(|d| *d)).await.is_ok() {
        return;
    }
    let job = p.job.lock().unwrap_or_else(|e| e.into_inner()).take();
    match job {
        Some(j) => {
            let _ = j.terminate(Duration::from_secs(3));
        }
        None => {
            #[cfg(windows)]
            let _ = Command::new("taskkill").args(["/F", "/T", "/PID", &p.pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|d| *d)).await;
}

async fn ensure(core: &Arc<Core>, d: &Arc<Daemon>) -> Result<Arc<MProc>, CmdError> {
    let _g = d.media.start_lock.lock().await;
    if let Some(p) = d.media.st().proc.as_ref().filter(|p| !p.dead() && !p.stopping.load(Ordering::SeqCst)) {
        return Ok(p.clone());
    }
    let (p, ready) = spawn_proc(core, d)?;
    let mut dead = p.dead_tx.subscribe();
    let ok = tokio::select! {
        r = tokio::time::timeout(READY_LIMIT, ready) => matches!(r, Ok(Ok(()))),
        _ = dead.wait_for(|x| *x) => false,
    };
    if !ok {
        stop_proc(&p).await;
        let tail = p.tail_text();
        return Err(CmdError::new("media_start_failed", format!("{}{}", t(core, "Görsel ve PDF programı hazır olmadı.", "The image and PDF program did not get ready."), if tail.is_empty() { String::new() } else { format!("\nstderr_tail: {tail}") })));
    }
    d.media.st().proc = Some(p.clone());
    core.emit("media.changed", json!({ "state": "running", "pid": p.pid }));
    Ok(p)
}

async fn raw(core: &Arc<Core>, proc: &Arc<MProc>, cmd: &str, p: &Value) -> Result<Value, CmdError> {
    let id = proc.next_id.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = tokio::sync::oneshot::channel();
    proc.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
    let line = json!({ "id": id, "cmd": cmd, "params": p, "settings": settings_json(core) }).to_string();
    let p2 = proc.clone();
    let wrote = tokio::task::spawn_blocking(move || {
        let mut g = p2.stdin.lock().unwrap_or_else(|e| e.into_inner());
        match g.as_mut() {
            Some(w) => writeln!(w, "{line}").and_then(|_| w.flush()).is_ok(),
            None => false,
        }
    })
    .await
    .unwrap_or(false);
    if !wrote {
        let mut dead = proc.dead_tx.subscribe();
        let _ = tokio::time::timeout(Duration::from_secs(5), dead.wait_for(|x| *x)).await;
        if proc.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id).is_some() {
            return Err(crashed(core, &proc.tail_text()));
        }
    }
    match tokio::time::timeout(REQUEST_LIMIT, rx).await {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => Err(crashed(core, &proc.tail_text())),
        Err(_) => {
            proc.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            Err(CmdError::new("media_timeout", t(core, &format!("Görsel ve PDF programı {} sn içinde cevap vermedi ({cmd}).", REQUEST_LIMIT.as_secs()), &format!("The image and PDF program did not answer in {} s ({cmd}).", REQUEST_LIMIT.as_secs()))))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Sonuç yolu ve özgün dosya koruması
// ---------------------------------------------------------------------------------------------

fn inputs_of(p: &Value) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = p.get("input").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(PathBuf::from).into_iter().collect();
    out.extend(p.get("inputs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from));
    out
}

fn output_ext(cmd: &str) -> &'static str {
    if cmd == "pdf.split" { "-" } else { "" }
}

fn output_pattern(core: &Core) -> String {
    let p = core.setting("media.output_name", None).as_str().unwrap_or("").trim().to_string();
    if outpath::pattern_ok(&p) { p } else { outpath::DEFAULT_PATTERN.to_string() }
}

/// Yazan komutun sonuç yolu: verilmişse girdiyle aynı olmadığı denetlenir, verilmemişse girdinin
/// yanına yeni ad çözülür. Dönen parametrelerde `output` doludur; ikinci değer kendiliğinden çözüldü mü.
pub fn resolve_output(core: &Core, cmd: &str, p: &Value) -> Result<(Value, bool), CmdError> {
    let inputs = inputs_of(p);
    let Some(first) = inputs.first() else { return Ok((p.clone(), false)) };
    let given = p.get("output").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
    let mut out = p.clone();
    match given {
        Some(o) => {
            if inputs.iter().any(|i| outpath::same_file(i, &o)) {
                return Err(CmdError::new("would_overwrite_input", t(core, &format!("Sonuç yolu girdi dosyasının kendisi: {}. Özgün dosya değişmez; output vermeyin ya da başka yol verin.", o.display()), &format!("The output path is the input file itself: {}. The original never changes; leave output out or give another path.", o.display()))));
            }
            Ok((out, false))
        }
        None => {
            let o = outpath::next_path(first, &output_pattern(core), output_ext(cmd));
            if let Some(m) = out.as_object_mut() {
                m.insert("output".into(), json!(o.display().to_string()));
            }
            Ok((out, true))
        }
    }
}

fn digests(paths: &[PathBuf]) -> Vec<(PathBuf, Option<String>)> {
    paths.iter().map(|p| (p.clone(), outpath::sha256_file(p).ok())).collect()
}

/// `pdf.*` ve `image.text.*`: sürece götürür.
async fn call_proc(ctx: &Ctx, d: &Arc<Daemon>, cmd: &str, p: Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    quiet_refusal(core)?;
    let writes = core.registry.get(cmd).is_some_and(|s| s.permission != orkestra_core::Permission::Read);
    // Kendiliğinden çözülen sonuç yolu ilk girdinin klasöründedir: o klasörü çekirdek `format = "path"` denetiminde
    // girdiyle birlikte zaten sordu. Burada ikinci kart açılmaz (tek kart kuralı; sınama
    // `restricted_folder_asks_once_for_a_write_without_output`).
    let (p, _auto) = if writes { resolve_output(core, cmd, &p)? } else { (p, false) };
    let inputs = inputs_of(&p);
    let before = tokio::task::spawn_blocking({
        let i = inputs.clone();
        move || digests(&i)
    })
    .await
    .unwrap_or_default();
    let proc = ensure(core, d).await?;
    let res = raw(core, &proc, cmd, &p).await;
    let after = tokio::task::spawn_blocking(move || digests(&inputs)).await.unwrap_or_default();
    for ((path, a), (_, b)) in before.iter().zip(after.iter()) {
        if a.is_some() && a != b {
            return Err(CmdError::new("input_changed", t(core, &format!("Özgün dosya komut sırasında değişti: {}. Bu bir kusurdur; sonucu kullanmayın.", path.display()), &format!("The original file changed during the command: {}. This is a defect; do not use the result.", path.display()))));
        }
    }
    let mut v = res?;
    if let (Some(o), Some(out)) = (v.as_object_mut(), p.get("output")) {
        o.entry("output").or_insert(out.clone());
        o.insert("input_sha256".into(), json!(before.iter().map(|(_, h)| h.clone()).collect::<Vec<_>>()));
    }
    Ok(v)
}

// ---------------------------------------------------------------------------------------------
// Modeller
// ---------------------------------------------------------------------------------------------

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty())
}

fn model_view(core: &Core, m: &CatalogModel, active: &str) -> Value {
    let files: Vec<Value> = m
        .files
        .iter()
        .map(|f| {
            let (ok, have) = file_state(core, m, f);
            json!({
                "role": f.role, "name": f.name, "bytes": f.bytes, "quant": f.quant, "installed": ok, "bytes_on_disk": have,
                "downloadable": f.local_name().is_some() && !f.url.is_empty(),
                "digest_known": f.sha256.len() == 64,
            })
        })
        .collect();
    json!({
        "id": m.id, "title": m.title, "kind": m.kind, "repo": m.repo, "license": m.license,
        "license_warning": m.license_warning, "steps": m.steps, "source": m.source, "unverified": m.unverified,
        "note": m.note, "installed": installed(core, m), "active": m.id == active,
        "bytes": m.files.iter().map(|f| f.bytes).sum::<u64>(), "files": files,
        "path": model_dir(core, &m.id).display().to_string(),
    })
}

fn models_list(core: &Core, p: &Value) -> Result<Value, CmdError> {
    let cat = catalog(core)?;
    let active = core.setting("media.active_image_model", None).as_str().unwrap_or("").to_string();
    let kind = s(p, "kind");
    let list: Vec<Value> = cat.model.iter().filter(|m| kind.is_none_or(|k| m.kind == k)).map(|m| model_view(core, m, &active)).collect();
    Ok(json!({ "models": list, "models_dir": models_dir(core).display().to_string(), "active": active }))
}

pub(crate) fn find_model(core: &Core, id: &str) -> Result<CatalogModel, CmdError> {
    catalog(core)?.model.into_iter().find(|m| m.id == id).ok_or_else(|| CmdError::not_found(t(core, &format!("Katalogda {id} adlı model yok (image.models.list).", ), &format!("No model {id} in the catalog (image.models.list)."))))
}

/// Yolun bulunduğu diskte boş yer (bayt). Sınamada `test_free_bytes`.
fn free_bytes(d: &Daemon, dir: &Path) -> Option<u64> {
    if let Some(b) = *d.media.test_free_bytes.lock().unwrap_or_else(|e| e.into_inner()) {
        return Some(b);
    }
    let mut at = dir.to_path_buf();
    while !at.exists() {
        at = at.parent()?.to_path_buf();
    }
    disk_free(&at)
}

#[cfg(windows)]
fn disk_free(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut free: u64 = 0;
    // SAFETY: `wide` sıfırla biten geçerli bir UTF-16 yoldur; çıktı işaretçisi yerel değişkene bakar.
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

#[cfg(not(windows))]
fn disk_free(_dir: &Path) -> Option<u64> {
    None
}

fn models_pull(ctx: &Ctx, d: &Arc<Daemon>, p: &Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let id = s(p, "model").ok_or_else(|| CmdError::bad_params("model is required"))?;
    if !safe_id(id) {
        return Err(CmdError::bad_params("model must be a plain name"));
    }
    let m = find_model(core, id)?;
    let unknown: Vec<String> = m.files.iter().filter(|f| f.local_name().is_none() || f.url.trim().is_empty()).map(|f| if f.role.is_empty() { f.quant.clone() } else { f.role.clone() }).collect();
    if m.files.is_empty() || !unknown.is_empty() {
        return Err(CmdError::new(
            "file_unknown",
            t(
                core,
                &format!("{id} indirilemez: katalogda şu dosyaların adı ya da adresi yok: {}. Katalog kaynağı (gorsel-not) bu değeri vermiyor; değer doğrulanınca katalog satırı doldurulur.", if unknown.is_empty() { "(dosya listesi boş)".into() } else { unknown.join(", ") }),
                &format!("{id} cannot be downloaded: the catalog has no name or address for: {}. The catalog source does not give it; the row is filled once the value is verified.", if unknown.is_empty() { "(empty file list)".into() } else { unknown.join(", ") }),
            ),
        ));
    }
    let dir = model_dir(core, id);
    // Disk yeri: kalan bayt (bitmiş dosya ve yarım `.part` düşülür).
    let need: u64 = m
        .files
        .iter()
        .map(|f| {
            let out = dir.join(f.local_name().unwrap_or_default());
            if file_state(core, &m, f).0 {
                0
            } else {
                f.bytes.saturating_sub(std::fs::metadata(crate::yerel::part_of(&out)).map(|x| x.len()).unwrap_or(0))
            }
        })
        .sum();
    if let Some(free) = free_bytes(d, &models_dir(core)) {
        if need > free {
            return Err(CmdError::new(
                "disk_full",
                t(core, &format!("Diskte yer yok: {id} için {need} bayt gerekir, {free} bayt boş ({}).", models_dir(core).display()), &format!("Not enough disk space: {id} needs {need} bytes, {free} bytes are free ({}).", models_dir(core).display())),
            ));
        }
    }
    // Yarım kalmış indirmelerin toplamı: sürdürme bu bayttan başlar.
    let resumed: u64 = m.files.iter().filter_map(|f| f.local_name()).map(|n| std::fs::metadata(crate::yerel::part_of(&dir.join(n))).map(|x| x.len()).unwrap_or(0)).sum();
    let exe = crate::yerel::fetch_exe(core, d)?;
    std::fs::create_dir_all(&dir).map_err(|e| CmdError::internal(format!("{}: {e}", dir.display())))?;
    let job = d.media.job_open("pull", id);
    let hf_base = catalog(core)?.hf_base;
    let (core2, d2, job2) = (core.clone(), d.clone(), job.clone());
    std::thread::spawn(move || {
        let res = run_pull(&core2, &d2, &exe, &job2, &m, &dir, &hf_base);
        let mut ev = json!({});
        d2.media.job_update(&job2, |j| {
            match &res {
                Ok(()) => j.state = "done".into(),
                Err(_) if j.state == "cancelled" => {}
                Err(e) => {
                    j.state = "error".into();
                    j.error = Some(e.clone());
                }
            }
            ev = j.view();
        });
        core2.emit("media.job.done", ev);
        core2.emit("media.changed", json!({"cause": "models"}));
    });
    Ok(json!({ "job_id": job, "model": id, "bytes_needed": need, "resumed_from": resumed, "path": model_dir(core, id).display().to_string() }))
}

/// Bir modelin dosyalarını sırayla indirir (bloklayan iş parçacığı).
fn run_pull(core: &Arc<Core>, d: &Arc<Daemon>, exe: &Path, job: &str, m: &CatalogModel, dir: &Path, hf_base: &str) -> Result<(), String> {
    let total: u64 = m.files.iter().map(|f| f.bytes).sum();
    d.media.job_update(job, |j| j.total = total);
    let mut done_bytes = 0u64;
    for f in &m.files {
        if d.media.job_cancelled(job) {
            return Err("cancelled".into());
        }
        let name = f.local_name().ok_or("file name unknown")?;
        let out = dir.join(&name);
        if file_state(core, m, f).0 {
            done_bytes += f.bytes;
            d.media.job_update(job, |j| j.files.push(json!({"name": name, "state": "present", "digest_verified": Value::Null})));
            continue;
        }
        let mut sha = f.sha256.trim().to_lowercase();
        // Hugging Face dosyasında özet depo cevabından (LFS) okunur; katalog boşsa.
        let repo = if f.repo.is_empty() { &m.repo } else { &f.repo };
        if sha.len() != 64 && !hf_base.is_empty() && f.url.starts_with(hf_base) && !repo.is_empty() {
            let a: Vec<String> = vec!["hf-info".into(), "--repo".into(), repo.clone(), "--file".into(), f.name.clone(), "--base".into(), hf_base.to_string()];
            if let Ok(out) = crate::commands::run_with_timeout(&exe.display().to_string(), &a, Duration::from_secs(60)) {
                if let Some(v) = out.lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok()) {
                    if let Some(h) = v["sha256"].as_str().filter(|h| h.len() == 64) {
                        sha = h.to_string();
                    }
                }
            }
        }
        let mut args: Vec<String> = vec!["get".into(), "--url".into(), f.url.clone(), "--out".into(), out.display().to_string(), "--progress-ms".into(), "300".into()];
        if let Some(stem) = archive_stem(&name) {
            args.extend(["--extract-to".into(), dir.join(stem).display().to_string()]);
        }
        if f.bytes > 0 {
            args.extend(["--size".into(), f.bytes.to_string()]);
        }
        if sha.len() == 64 {
            args.extend(["--sha256".into(), sha.clone()]);
        }
        let mut cmd = Command::new(exe);
        cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        no_window(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("could not start the downloader: {e}"))?;
        let _kill = orkestra_pty::Job::for_process(child.id());
        let stdout = child.stdout.take();
        let slot = d.media.st().jobs.get(job).map(|j| j.child.clone()).ok_or("job is gone")?;
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
        let mut error: Option<String> = None;
        let mut done: Option<Value> = None;
        if let Some(o) = stdout {
            for line in BufReader::new(o).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                match v["event"].as_str() {
                    Some("start") | Some("progress") => {
                        let b = v["bytes"].as_u64().or(v["resumed_from"].as_u64()).unwrap_or(0);
                        let mut ev = Value::Null;
                        d.media.job_update(job, |j| {
                            j.bytes = done_bytes + b;
                            ev = json!({"job_id": j.id, "bytes": j.bytes, "total": j.total, "file": name});
                        });
                        core.emit("media.job.progress", ev);
                    }
                    Some("done") => done = Some(v),
                    Some("error") => error = Some(format!("{}: {}", v["code"].as_str().unwrap_or("error"), v["message"].as_str().unwrap_or(""))),
                    _ => {}
                }
            }
        }
        let status = slot.lock().unwrap_or_else(|e| e.into_inner()).take().and_then(|mut c| c.wait().ok());
        if d.media.job_cancelled(job) {
            return Err("cancelled".into());
        }
        if let Some(e) = error {
            return Err(e);
        }
        if !status.is_some_and(|s| s.success()) {
            return Err("the downloader stopped without finishing".into());
        }
        let verified = sha.len() == 64 && done.as_ref().and_then(|v| v["digest_verified"].as_bool()).unwrap_or(true);
        done_bytes += f.bytes;
        d.media.job_update(job, |j| {
            j.bytes = done_bytes;
            j.files.push(json!({
                "name": name, "state": "done", "digest_verified": verified,
                "note": if verified { Value::Null } else { json!("özet doğrulanamadı") },
            }));
        });
    }
    Ok(())
}

async fn models_remove(ctx: &Ctx, d: &Arc<Daemon>, p: &Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let id = s(p, "model").ok_or_else(|| CmdError::bad_params("model is required"))?;
    if !safe_id(id) {
        return Err(CmdError::bad_params("model must be a plain name"));
    }
    if p.get("confirm").and_then(Value::as_bool) != Some(true) {
        return Err(CmdError::new("confirm_required", t(core, &format!("{id} silinmedi: silme geri alınamaz; onay için confirm=true verin."), &format!("{id} was not removed: removing cannot be undone; pass confirm=true to confirm."))));
    }
    let _ = find_model(core, id)?;
    if d.media.st().jobs.values().any(|j| j.kind == "pull" && j.target == id && j.state == "running") {
        return Err(CmdError::new("busy", t(core, &format!("{id} şu an iniyor; önce image.job.cancel."), &format!("{id} is downloading now; image.job.cancel first."))));
    }
    let root = models_dir(core);
    let dir = model_dir(core, id);
    if !dir.exists() {
        return Ok(json!({ "model": id, "removed": false, "bytes": 0 }));
    }
    // Yalnız model klasörünün içi silinir (bağlantı ya da yol oyunu dışarı taşımaz).
    let (r, dd) = (std::fs::canonicalize(&root).ok(), std::fs::canonicalize(&dir).ok());
    if !matches!((&r, &dd), (Some(r), Some(dd)) if dd.starts_with(r) && dd != r) {
        return Err(CmdError::new("outside_models_dir", format!("{} is not inside {}", dir.display(), root.display())));
    }
    let bytes = dir_size(&dir);
    let d2 = dir.clone();
    tokio::task::spawn_blocking(move || std::fs::remove_dir_all(&d2)).await.map_err(|e| CmdError::internal(e.to_string()))?.map_err(|e| CmdError::internal(format!("{}: {e}", dir.display())))?;
    if core.setting("media.active_image_model", None).as_str() == Some(id) {
        let _ = core.write_setting_as("media.active_image_model", "", None, ctx.actor.as_str(), None);
    }
    core.emit("media.changed", json!({"cause": "models"}));
    Ok(json!({ "model": id, "removed": true, "bytes": bytes }))
}

fn dir_size(p: &Path) -> u64 {
    std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

fn models_use(ctx: &Ctx, p: &Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let id = s(p, "model").ok_or_else(|| CmdError::bad_params("model is required"))?;
    let m = find_model(core, id)?;
    if !matches!(m.kind.as_str(), "edit" | "generate") {
        return Err(CmdError::bad_params(t(core, &format!("{id} bir görsel düzenleme ya da üretim modeli değil (tür {}).", m.kind), &format!("{id} is not an image edit or generate model (kind {}).", m.kind))));
    }
    if !installed(core, &m) {
        return Err(CmdError::new("model_not_installed", t(core, &format!("{id} kurulu değil; önce image.models.pull."), &format!("{id} is not installed; image.models.pull first."))));
    }
    let r = core.write_setting_as("media.active_image_model", "", Some(&json!(id)), ctx.actor.as_str(), None)?;
    Ok(json!({ "model": id, "license_warning": m.license_warning, "license": m.license, "change_id": r["change_id"] }))
}

// ---------------------------------------------------------------------------------------------
// Motor
// ---------------------------------------------------------------------------------------------

pub(crate) fn engine_root(core: &Core) -> PathBuf {
    core.home.join("engines").join(IMAGE_ENGINE)
}

fn engine_status(core: &Core, d: &Daemon) -> Result<Value, CmdError> {
    let cat = crate::yerel::engines(core)?;
    let Some(e) = cat.named(IMAGE_ENGINE) else {
        return Ok(json!({ "engine": IMAGE_ENGINE, "in_catalog": false }));
    };
    let packages: Vec<Value> = e
        .package
        .iter()
        .map(|p| {
            let dir = engine_root(core).join(&e.version).join(&p.name);
            json!({"name": p.name, "backend": p.backend, "gpu": p.gpu, "file": p.file, "bytes": p.bytes, "runtime": p.runtime, "runtime_bytes": p.runtime_bytes, "installed": dir.is_dir(), "digest_known": p.sha256.as_ref().is_some_and(|h| h.len() == 64)})
        })
        .collect();
    let reason = e.base.trim().is_empty().then(|| t(core, "İndirme adresi katalogda yok (kaynak notta yazılı değil); motor indirilemez.", "The download address is not in the catalog (the source note does not give it); the engine cannot be downloaded."));
    Ok(json!({
        "engine": IMAGE_ENGINE, "in_catalog": true, "version": e.version, "source": e.source, "unverified": e.unverified,
        "packages": packages, "download_ready": reason.is_none(), "reason": reason, "gpu": crate::yerel::gpu_probe(d),
        "active_model": core.setting("media.active_image_model", None),
        "active": crate::media_engine::engine_exe(core).map(|(version, package, _, _)| json!({"version": version, "package": package})),
        "running": crate::media_engine::running(d).is_some(),
        "pid": crate::media_engine::running(d).map(|(pid, _)| pid),
        "port": crate::media_engine::running(d).map(|(_, port)| port),
    }))
}

/// Bir indirme adımı: paketin kendisi ya da çalışma zamanı paketi.
#[derive(Clone, Debug, PartialEq)]
struct EngineStep {
    file: String,
    url: String,
    bytes: u64,
    sha256: String,
    runtime: bool,
}

/// `*` herhangi bir parçayla eşleşen dosya adı kalıbı.
fn name_matches(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if name.len() < first.len() + last.len() || !name.starts_with(first) || !name.ends_with(last) {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

fn plain_name(n: &str) -> bool {
    !n.is_empty() && !n.starts_with('.') && safe_id(n)
}

/// Kaynağın sürüm cevabından (GitHub releases API biçimi) sürüm etiketi ve paketin indirme adımları.
/// Özeti (`digest`) olmayan dosya kurulmaz: motor çalıştırılan bir programdır.
fn release_steps(release: &Value, pkg: &crate::yerel::EnginePackage) -> Result<(String, Vec<EngineStep>), String> {
    let tag = release["tag_name"].as_str().filter(|t| plain_name(t)).ok_or("the release has no usable tag_name")?;
    let assets = release["assets"].as_array().ok_or("the release has no assets list")?;
    let mut wanted = vec![(pkg.asset.clone().ok_or("the catalog package has no asset pattern")?, false)];
    if pkg.runtime.is_some() {
        wanted.push((pkg.runtime_asset.clone().ok_or("the catalog package has no runtime_asset pattern")?, true));
    }
    let mut steps = Vec::new();
    for (pattern, runtime) in wanted {
        let hits: Vec<&Value> = assets.iter().filter(|a| a["name"].as_str().is_some_and(|n| name_matches(&pattern, n))).collect();
        let [one] = hits.as_slice() else {
            return Err(format!("{} files of release {tag} match {pattern} (exactly 1 expected)", hits.len()));
        };
        let file = one["name"].as_str().filter(|n| plain_name(n)).ok_or("unusable file name")?.to_string();
        let sha256 = one["digest"]
            .as_str()
            .and_then(|d| d.strip_prefix("sha256:"))
            .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| format!("{file} has no sha256 digest in the release"))?
            .to_lowercase();
        let url = one["browser_download_url"].as_str().filter(|u| !u.is_empty()).ok_or_else(|| format!("{file} has no download address"))?.to_string();
        let bytes = one["size"].as_u64().filter(|b| *b > 0).ok_or_else(|| format!("{file} has no size"))?;
        steps.push(EngineStep { file, url, bytes, sha256, runtime });
    }
    Ok((tag.to_string(), steps))
}

/// Katalogda sabitlenmiş sürümün adımları (kaynağın sürüm bilgisi okunamadığında).
fn pinned_steps(e: &crate::yerel::EngineEntry, pkg: &crate::yerel::EnginePackage) -> Result<Vec<EngineStep>, String> {
    let base = e.base.trim_end_matches('/');
    if base.is_empty() {
        return Err("the catalog has no download address".into());
    }
    let mut steps = vec![EngineStep { file: pkg.file.clone(), url: format!("{base}/{}", pkg.file), bytes: pkg.bytes, sha256: pkg.sha256.clone().unwrap_or_default(), runtime: false }];
    if let Some(rt) = &pkg.runtime {
        steps.push(EngineStep { file: rt.clone(), url: format!("{base}/{rt}"), bytes: pkg.runtime_bytes.unwrap_or(0), sha256: pkg.runtime_sha256.clone().unwrap_or_default(), runtime: true });
    }
    Ok(steps)
}

/// `orkestra-fetch get` çıktısı başarı mı: `done` satırı yoksa hata satırının metni döner.
fn fetch_outcome(stdout: &str) -> Result<(), String> {
    let events: Vec<Value> = stdout.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect();
    if events.iter().any(|v| v["event"] == "done") {
        return Ok(());
    }
    Err(events
        .iter()
        .rev()
        .find(|v| v["event"] == "error")
        .map(|v| format!("{}: {}", v["code"].as_str().unwrap_or("error"), v["message"].as_str().unwrap_or("")))
        .unwrap_or_else(|| "the downloader stopped without finishing".into()))
}

fn read_release(exe: &Path, url: &str, dir: &Path) -> Result<Value, String> {
    let out = dir.join(format!("release-{}.json", uuid::Uuid::new_v4().simple()));
    let a: Vec<String> = vec!["get".into(), "--url".into(), url.into(), "--out".into(), out.display().to_string()];
    let res = crate::commands::run_with_timeout(&exe.display().to_string(), &a, Duration::from_secs(60))
        .and_then(|o| fetch_outcome(&o))
        .and_then(|()| std::fs::read(&out).map_err(|e| e.to_string()))
        .and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| format!("release answer is not JSON: {e}")));
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_file(crate::yerel::part_of(&out));
    res
}

/// `engines/sd-server/current.json`: en son kurulan ya da seçilen (sürüm, paket).
fn write_current(core: &Core, version: &str, package: &str) -> Result<(), String> {
    let root = engine_root(core);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    std::fs::write(root.join("current.json"), json!({"version": version, "package": package}).to_string()).map_err(|e| e.to_string())
}

async fn engine_update(ctx: &Ctx, d: &Arc<Daemon>, p: &Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let cat = crate::yerel::engines(core)?;
    let e = cat.named(IMAGE_ENGINE).ok_or_else(|| CmdError::not_found("sd-server is not in the engine catalog"))?;
    let releases_url = e.releases_url.trim().to_string();
    if e.base.trim().is_empty() && releases_url.is_empty() {
        return Err(CmdError::new("engine_source_unknown", t(core, &format!("{} {} indirilemez: katalogda indirme adresi yok.", IMAGE_ENGINE, e.version), &format!("{} {} cannot be downloaded: the catalog has no download address.", IMAGE_ENGINE, e.version))));
    }
    let name = s(p, "package").map(str::to_string).or_else(|| e.package.first().map(|x| x.name.clone())).ok_or_else(|| CmdError::not_found("no package"))?;
    let pkg = e.package.iter().find(|x| x.name == name).ok_or_else(|| CmdError::not_found(format!("no package {name}")))?.clone();
    let tmp = engine_root(core).join(".download");
    // Sürüm: kaynağın kendi sürüm bilgisi; okunamazsa katalogdaki sabit sürüm ve nedeni cevapta.
    let mut release_error: Option<String> = None;
    let mut from_release: Option<(String, Vec<EngineStep>)> = None;
    if !releases_url.is_empty() {
        let exe = crate::yerel::fetch_exe(core, d)?;
        let (dir, pkg2) = (tmp.clone(), pkg.clone());
        let read = tokio::task::spawn_blocking(move || read_release(&exe, &releases_url, &dir).and_then(|r| release_steps(&r, &pkg2)))
            .await
            .map_err(|x| CmdError::internal(x.to_string()))?;
        match read {
            Ok(x) => from_release = Some(x),
            Err(x) => release_error = Some(x),
        }
    }
    let source = if from_release.is_some() { "release" } else { "catalog" };
    let version = from_release.as_ref().map_or_else(|| e.version.clone(), |x| x.0.clone());
    let dir = engine_root(core).join(&version).join(&pkg.name);
    let runtime_dir = engine_root(core).join(&version).join(format!("{}.runtime", pkg.name));
    let need_main = !dir.is_dir();
    let need_runtime = pkg.runtime.is_some() && !runtime_dir.is_dir();
    let mut reply = json!({"version": version, "package": pkg.name, "path": dir.display().to_string(), "release_source": source, "release_error": release_error});
    if !need_main && !need_runtime {
        write_current(core, &version, &pkg.name).map_err(CmdError::internal)?;
        reply["job_id"] = Value::Null;
        reply["installed"] = json!(true);
        reply["switched"] = json!(true);
        return Ok(reply);
    }
    let steps = match from_release {
        Some(x) => x.1,
        None => pinned_steps(&e, &pkg).map_err(|x| CmdError::new("engine_source_unknown", x))?,
    };
    let exe = crate::yerel::fetch_exe(core, d)?;
    let job = d.media.job_open("engine", &format!("{}/{}", version, pkg.name));
    let (core2, d2, job2, package) = (core.clone(), d.clone(), job.clone(), pkg.name.clone());
    std::thread::spawn(move || {
        let mut err: Option<String> = None;
        let mut made: Vec<PathBuf> = Vec::new();
        for step in steps {
            let to = if step.runtime { &runtime_dir } else { &dir };
            if to.is_dir() {
                continue;
            }
            if d2.media.job_cancelled(&job2) {
                err = Some("cancelled".into());
                break;
            }
            let mut a: Vec<String> = vec!["get".into(), "--url".into(), step.url.clone(), "--out".into(), tmp.join(&step.file).display().to_string(), "--extract-to".into(), to.display().to_string()];
            if step.bytes > 0 {
                a.extend(["--size".into(), step.bytes.to_string()]);
            }
            if step.sha256.len() == 64 {
                a.extend(["--sha256".into(), step.sha256.clone()]);
            }
            made.push(to.clone());
            if let Err(e) = crate::commands::run_with_timeout(&exe.display().to_string(), &a, Duration::from_secs(3600)).and_then(|o| fetch_outcome(&o)) {
                err = Some(format!("{}: {e}", step.file));
                break;
            }
        }
        if err.is_none() {
            err = write_current(&core2, &version, &package).err();
        } else {
            // Yarım kurulum "kurulu" görünmesin: bu işin açtığı klasörler silinir.
            for dir in &made {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
        let mut ev = json!({});
        d2.media.job_update(&job2, |j| {
            match &err {
                None => j.state = "done".into(),
                Some(_) if j.state == "cancelled" => {}
                Some(e) => {
                    j.state = "error".into();
                    j.error = Some(e.clone());
                }
            }
            ev = j.view();
        });
        core2.emit("media.job.done", ev);
    });
    reply["job_id"] = json!(job);
    reply["installed"] = json!(false);
    reply["switched"] = json!(false);
    Ok(reply)
}

// ---------------------------------------------------------------------------------------------
// İş tablosu
// ---------------------------------------------------------------------------------------------

fn job_status(d: &Daemon, p: &Value) -> Result<Value, CmdError> {
    match s(p, "job_id") {
        Some(id) => {
            let st = d.media.st();
            let j = st.jobs.get(id).ok_or_else(|| CmdError::not_found(format!("no job {id}")))?;
            let mut v = j.view();
            if let Some(o) = v.as_object_mut() {
                for (k, x) in &j.inline {
                    o.insert(k.clone(), x.clone());
                }
            }
            Ok(v)
        }
        None => {
            let mut list: Vec<Value> = d.media.st().jobs.values().map(MJob::view).collect();
            list.sort_by_key(|v| v["started_ms"].as_u64().unwrap_or(0));
            Ok(json!({ "jobs": list }))
        }
    }
}

fn job_cancel(d: &Daemon, p: &Value) -> Result<Value, CmdError> {
    let id = s(p, "job_id").ok_or_else(|| CmdError::bad_params("job_id is required"))?;
    let slot = {
        let mut st = d.media.st();
        let j = st.jobs.get_mut(id).ok_or_else(|| CmdError::not_found(format!("no job {id}")))?;
        if j.state != "running" {
            return Ok(json!({ "job_id": id, "cancelled": false, "state": j.state }));
        }
        j.state = "cancelled".into();
        j.child.clone()
    };
    if let Some(c) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let _ = c.kill();
    }
    Ok(json!({ "job_id": id, "cancelled": true, "state": "cancelled" }))
}

// ---------------------------------------------------------------------------------------------
// Durdurma ve kayıt
// ---------------------------------------------------------------------------------------------

/// `orkestra-media` sürecini ve görsel motoru durdurur, süren indirmeleri keser. Bir şey durduysa true.
pub async fn stop(d: &Daemon) -> bool {
    let p = d.media.st().proc.clone();
    let mut any = false;
    if let Some(p) = p.filter(|p| !p.dead()) {
        stop_proc(&p).await;
        any = true;
    }
    let slots: Vec<Arc<Mutex<Option<Child>>>> = {
        let mut st = d.media.st();
        st.jobs
            .values_mut()
            .filter(|j| j.state == "running")
            .map(|j| {
                j.state = "cancelled".into();
                j.child.clone()
            })
            .collect()
    };
    for s in slots {
        if let Some(c) = s.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = c.kill();
            any = true;
        }
    }
    any |= crate::media_engine::stop(d).await;
    any
}

/// Çekirdek kapanışı.
pub async fn shutdown(d: &Daemon) {
    stop(d).await;
}

static HUBS: Mutex<Vec<Weak<Daemon>>> = Mutex::new(Vec::new());

/// `ozellik::stop_work` yalnız çekirdeği bilir: ona ait Daemon kayıttan bulunur.
pub async fn stop_for(core: &Arc<Core>) -> bool {
    let found = {
        let mut hubs = HUBS.lock().unwrap_or_else(|e| e.into_inner());
        hubs.retain(|w| w.strong_count() > 0);
        hubs.iter().filter_map(Weak::upgrade).find(|d| d.core.get().and_then(Weak::upgrade).is_some_and(|c| Arc::ptr_eq(&c, core)))
    };
    match found {
        Some(d) => stop(&d).await,
        None => false,
    }
}

async fn dispatch(ctx: Ctx, d: Arc<Daemon>, cmd: String, p: Value) -> Result<Value, CmdError> {
    match cmd.as_str() {
        "image.edit" | "image.generate" => {
            quiet_refusal(&ctx.core)?;
            crate::media_engine::handle(&ctx, &d, &cmd, p).await
        }
        "image.models.list" => models_list(&ctx.core, &p),
        "image.models.pull" => {
            quiet_refusal(&ctx.core)?;
            models_pull(&ctx, &d, &p)
        }
        "image.models.remove" => models_remove(&ctx, &d, &p).await,
        "image.models.use" => models_use(&ctx, &p),
        "image.engine.status" => engine_status(&ctx.core, &d),
        "image.engine.update" => {
            quiet_refusal(&ctx.core)?;
            engine_update(&ctx, &d, &p).await
        }
        "image.job.status" => job_status(&d, &p),
        "image.job.cancel" => job_cancel(&d, &p),
        _ => call_proc(&ctx, &d, &cmd, p).await,
    }
}

/// Defterdeki her `image.*` ve `pdf.*` komutuna işleyici bağlar.
pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    HUBS.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(&d));
    let ids: Vec<String> = b.registry().ids().filter(|id| id.starts_with("image.") || id.starts_with("pdf.")).cloned().collect();
    for id in ids {
        let (dd, cmd) = (d.clone(), id.clone());
        b.handler(&id, move |ctx, p| dispatch(ctx, dd.clone(), cmd.clone(), p));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_catalog_parses_and_has_no_copyleft_licence() {
        let c: Catalog = toml::from_str(orkestra_core::registry::IMAGE_MODELS).unwrap();
        assert!(c.model.len() >= 9, "{}", c.model.len());
        for m in &c.model {
            let l = m.license.to_uppercase();
            assert!(!l.contains("GPL"), "{} {}", m.id, m.license);
            assert!(safe_id(&m.id), "{}", m.id);
        }
    }

    #[test]
    fn local_name_drops_the_folder_and_refuses_empty() {
        let f = |n: &str| CatalogFile { role: String::new(), repo: String::new(), quant: String::new(), name: n.into(), bytes: 0, sha256: String::new(), url: String::new() };
        assert_eq!(f("split_files/vae/qwen_image_vae.safetensors").local_name().as_deref(), Some("qwen_image_vae.safetensors"));
        assert_eq!(f("").local_name(), None);
        assert_eq!(f("a/..").local_name(), None);
    }
}
