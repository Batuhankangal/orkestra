//! Local models (adım 5b, MIMARI §15): the engine process (`llama-server`), model and engine
//! downloads (the `orkestra-fetch` process), the catalog, the LM Studio folder (read only),
//! user endpoints and the tool gate of Orkestra's own agent.
//!
//! Binding rules kept here:
//! - The core never goes to the network and never calls a model: it starts processes and
//!   talks HTTP only to the engine it started on 127.0.0.1 (`loopback_get`, std/tokio TCP, no
//!   HTTP client crate). Downloads run in `orkestra-fetch`; model calls in `orkestra-agent`.
//! - Nothing runs while the feature is off: no task, no timer, no process. The supervisor task
//!   exists only while the engine runs; its timers are the idle deadline and, when quiet mode
//!   is on, a 15 s look at the quiet program list.
//! - The engine listens only on 127.0.0.1 on a free port; idle ends the PROCESS; a crash
//!   restarts it once, the second crash stops it with the last 4 KB of its error output.
//! - The LM Studio folder is only read: never written, never deleted.

use crate::commands::Daemon;
use orkestra_core::{CmdError, Core, CoreBuilder, Ctx, now_ms, now_rfc3339, rfc3339};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BUILTIN_MODELS: &str = include_str!("../../orkestra-core/registry/models.toml");
const BUILTIN_ENGINES: &str = include_str!("../../orkestra-core/registry/engines.toml");
/// Error output kept per engine process (karar: the last 4 KB go on the card).
const TAIL_BYTES: usize = 4096;
/// Room kept free on the card beside the model file and its window.
const FIT_MARGIN: u64 = 512 * 1024 * 1024;
const QUIET_LOOK: Duration = Duration::from_secs(15);

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty())
}

/// Text in the user's language (the module's own messages; the registry carries the rest).
fn t(core: &Core, tr: &str, en: &str) -> String {
    if core.lang() == orkestra_core::Lang::En { en.to_string() } else { tr.to_string() }
}

// ---------------------------------------------------------------------------------------------
// Catalog
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    pub title: String,
    pub repo: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub context: Option<u64>,
    #[serde(default)]
    pub tool_template: Option<bool>,
    #[serde(default)]
    pub edit_format: Option<String>,
    #[serde(default)]
    pub uncensored: bool,
    /// "Görsel girdi" (INT-008 karar 11): the model reads images when the engine also loads a vision
    /// projector (a companion file in the model's folder). Information of the catalog; the live value
    /// of `local.start` is `vision` (a projector is attached). Unset = not known to take images.
    #[serde(default)]
    pub vision: Option<bool>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub unverified: Vec<String>,
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Models {
    #[serde(default = "hf_default")]
    pub hf_base: String,
    /// File-name patterns of companion files that are no model (vision projectors): a `.gguf`
    /// whose name holds one (any case) is "görüntü eki", never loadable (gerçek-1 kusuru 2).
    /// Data: a catalog without the key takes the built-in catalog's list.
    #[serde(default)]
    pub companion_patterns: Option<Vec<String>>,
    #[serde(default)]
    pub model: Vec<CatalogModel>,
}

impl Models {
    /// True when the file name is a companion file by the catalog's patterns.
    pub fn is_companion(&self, name: &str) -> bool {
        let n = name.to_lowercase();
        self.companion_patterns.iter().flatten().any(|p| !p.trim().is_empty() && n.contains(&p.trim().to_lowercase()))
    }
}

fn hf_default() -> String {
    "https://huggingface.co".into()
}

#[derive(Clone, Debug, Deserialize)]
pub struct EnginePackage {
    pub name: String,
    pub backend: String,
    #[serde(default)]
    pub gpu: bool,
    #[serde(default)]
    pub order: u32,
    pub file: String,
    /// Name pattern of the file in a newer release (`*` = any part); used by `image.engine.update`.
    #[serde(default)]
    pub asset: Option<String>,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub runtime_asset: Option<String>,
    #[serde(default)]
    pub runtime_bytes: Option<u64>,
    /// Digest of the runtime archive (GitHub release `digest`); checked like the package's own.
    #[serde(default)]
    pub runtime_sha256: Option<String>,
    #[serde(default)]
    pub unverified: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Engines {
    pub version: String,
    pub base: String,
    #[serde(default)]
    pub source: Option<String>,
    /// Catalog-level values not read from the source (e.g. the download address pattern).
    #[serde(default)]
    pub unverified: Vec<String>,
    #[serde(default)]
    pub package: Vec<EnginePackage>,
    /// Further engines (adım 6, MIMARI §16.2: `sd-server`). The top-level keys stay the language
    /// model engine (`llama-server`); each further engine is one `[[engine]]` table.
    #[serde(default)]
    pub engine: Vec<EngineEntry>,
}

/// One further engine of the catalog (`[[engine]]`): the same fields as the top level.
#[derive(Clone, Debug, Deserialize)]
pub struct EngineEntry {
    pub name: String,
    pub version: String,
    /// Download address base; empty when the source did not give it (no download then).
    #[serde(default)]
    pub base: String,
    /// The source's own "latest release" answer (GitHub releases API shape); empty = only the pinned version.
    #[serde(default)]
    pub releases_url: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub unverified: Vec<String>,
    #[serde(default)]
    pub package: Vec<EnginePackage>,
}

impl Engines {
    /// A further engine by name (`sd-server`), packages sorted by `order`.
    pub fn named(&self, name: &str) -> Option<EngineEntry> {
        let mut e = self.engine.iter().find(|e| e.name == name)?.clone();
        e.package.sort_by_key(|p| p.order);
        Some(e)
    }
}

/// The catalog files: `local/models.toml` and `local/engines.toml` in Orkestra's data folder
/// replace the built-in ones (data; the tests point the addresses at 127.0.0.1 this way).
fn local_dir(core: &Core) -> PathBuf {
    core.home.join("local")
}

pub fn models(core: &Core) -> Result<Models, CmdError> {
    let own = local_dir(core).join("models.toml");
    let text = std::fs::read_to_string(&own).unwrap_or_else(|_| BUILTIN_MODELS.to_string());
    let mut m: Models = toml::from_str(&text).map_err(|e| CmdError::internal(format!("models catalog: {e}")))?;
    if m.companion_patterns.is_none() {
        m.companion_patterns = toml::from_str::<Models>(BUILTIN_MODELS).ok().and_then(|b| b.companion_patterns);
    }
    Ok(m)
}

pub fn engines(core: &Core) -> Result<Engines, CmdError> {
    let own = local_dir(core).join("engines.toml");
    let text = std::fs::read_to_string(&own).unwrap_or_else(|_| BUILTIN_ENGINES.to_string());
    let mut e: Engines = toml::from_str(&text).map_err(|e| CmdError::internal(format!("engines catalog: {e}")))?;
    e.package.sort_by_key(|p| p.order);
    Ok(e)
}

// ---------------------------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct EngineInfo {
    state: String,
    pid: Option<u32>,
    port: Option<u16>,
    model_path: Option<String>,
    model_id: Option<String>,
    context: Option<u64>,
    tools: Option<bool>,
    chat_only: bool,
    chat_only_reason: Option<String>,
    started_at: Option<String>,
    last_used_ms: u64,
    restarts: u32,
    error_tail: Option<String>,
    version: Option<String>,
    package: Option<String>,
    stop_reason: Option<String>,
    session: u64,
    /// The engine was started with a vision projector (`--mmproj`): the model takes images.
    vision: bool,
}

struct Pull {
    id: String,
    kind: String,
    target: String,
    bytes: u64,
    total: u64,
    speed_bps: u64,
    state: String,
    error: Option<String>,
    path: String,
    digest_verified: Option<bool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Pull {
    fn json(&self) -> Value {
        json!({
            "pull_id": self.id, "kind": self.kind, "target": self.target, "bytes": self.bytes,
            "total": self.total, "speed_bps": self.speed_bps, "state": self.state, "error": self.error,
            "path": self.path, "digest_verified": self.digest_verified,
        })
    }
}

#[derive(Default)]
struct State {
    engine: EngineInfo,
    stop_tx: Option<tokio::sync::watch::Sender<bool>>,
    pulls: BTreeMap<String, Pull>,
    /// Graphics memory one token of window takes, learned per model file at its first load.
    kv_per_token: HashMap<String, f64>,
    gpu_cache: Option<(Instant, Value)>,
}

/// Local model state of one core. The two test fields are set only by tests.
#[derive(Default)]
pub struct LocalHub {
    state: Mutex<State>,
    /// Serialises engine starts (two agents asking at once start one engine).
    start_lock: tokio::sync::Mutex<()>,
    changed: tokio::sync::Notify,
    /// Test: a JSON file {name, total_mb, free_mb} read instead of nvidia-smi on every probe.
    pub test_gpu_file: Mutex<Option<PathBuf>>,
    /// Test: the folder of orkestra-fetch and orkestra-agent instead of the core's folder.
    pub test_bin_dir: Mutex<Option<PathBuf>>,
    /// Test: idle time in milliseconds instead of `local.idle_minutes` (whose minimum is 1).
    pub test_idle_ms: Mutex<Option<u64>>,
    /// Test: the quiet mode look interval in milliseconds instead of 15 s.
    pub test_quiet_ms: Mutex<Option<u64>>,
}

impl LocalHub {
    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// `<program>.exe` of an Orkestra program (`orkestra-*`) next to the core (or the test
/// folder). None for other programs and when the file is missing.
pub fn sibling_program(hub: &LocalHub, program: &str) -> Option<PathBuf> {
    if !program.starts_with("orkestra-") || program.contains(['/', '\\']) {
        return None;
    }
    let file = if cfg!(windows) && !program.ends_with(".exe") { format!("{program}.exe") } else { program.to_string() };
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = hub.test_bin_dir.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        dirs.push(d);
    }
    if let Some(exe) = std::env::current_exe().ok() {
        if let Some(d) = exe.parent() {
            dirs.push(d.to_path_buf());
            // `target/debug/deps/<test>.exe` → `target/debug`.
            if let Some(up) = d.parent() {
                dirs.push(up.to_path_buf());
            }
        }
    }
    dirs.into_iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

pub(crate) fn fetch_exe(core: &Core, d: &Daemon) -> Result<PathBuf, CmdError> {
    sibling_program(&d.local, "orkestra-fetch").ok_or_else(|| {
        CmdError::new(
            "fetch_missing",
            t(core, "İndirici (orkestra-fetch) çekirdeğin yanında bulunamadı; Orkestra'yı yeniden kurun.", "The downloader (orkestra-fetch) is not next to the core; reinstall Orkestra."),
        )
    })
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
// Graphics memory
// ---------------------------------------------------------------------------------------------

/// {vendor, name, total_mb, free_mb, source}. nvidia-smi answers are kept 3 s; a test file is
/// read every time. No card found → the numbers are null and source says why.
pub(crate) fn gpu_probe(d: &Daemon) -> Value {
    if let Some(f) = d.local.test_gpu_file.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        let v: Value = std::fs::read_to_string(&f).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({}));
        return json!({
            "vendor": v.get("vendor").cloned().unwrap_or(json!("test")),
            "name": v.get("name").cloned().unwrap_or(json!("test")),
            "total_mb": v.get("total_mb").cloned().unwrap_or(Value::Null),
            "free_mb": v.get("free_mb").cloned().unwrap_or(Value::Null),
            "source": "test",
        });
    }
    if let Some((at, v)) = d.local.st().gpu_cache.clone() {
        if at.elapsed() < Duration::from_secs(3) {
            return v;
        }
    }
    let args: Vec<String> = ["--query-gpu=name,memory.total,memory.free", "--format=csv,noheader,nounits"].iter().map(|s| s.to_string()).collect();
    let v = match crate::commands::run_with_timeout("nvidia-smi", &args, Duration::from_secs(5)) {
        Ok(out) => {
            let line = out.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            let parts: Vec<&str> = line.split(',').map(str::trim).collect();
            if parts.len() >= 3 {
                json!({
                    "vendor": "nvidia", "name": parts[0],
                    "total_mb": parts[1].parse::<u64>().ok(), "free_mb": parts[2].parse::<u64>().ok(),
                    "source": "nvidia-smi",
                })
            } else {
                json!({"vendor": Value::Null, "name": Value::Null, "total_mb": Value::Null, "free_mb": Value::Null, "source": "none"})
            }
        }
        Err(_) => json!({"vendor": Value::Null, "name": Value::Null, "total_mb": Value::Null, "free_mb": Value::Null, "source": "none"}),
    };
    d.local.st().gpu_cache = Some((Instant::now(), v.clone()));
    v
}

fn mb(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(Value::as_u64)
}

// ---------------------------------------------------------------------------------------------
// Files on this computer
// ---------------------------------------------------------------------------------------------

pub fn models_dir(core: &Core) -> PathBuf {
    match core.setting("local.models_dir", None).as_str().map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => PathBuf::from(v),
        None => core.home.join("models"),
    }
}

/// The LM Studio model folder, or None when the scan is off (`-`) or the folder is missing.
pub fn lmstudio_dir(core: &Core) -> Option<PathBuf> {
    let v = core.setting("local.lmstudio_dir", None).as_str().map(str::trim).unwrap_or("").to_string();
    if v == "-" {
        return None;
    }
    let p = if v.is_empty() {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
        PathBuf::from(home).join(".lmstudio").join("models")
    } else {
        PathBuf::from(v)
    };
    p.is_dir().then_some(p)
}

#[derive(Clone, Debug)]
struct Found {
    id: String,
    path: PathBuf,
    bytes: u64,
    from: &'static str,
    catalog_id: Option<String>,
    /// A companion file (vision projector) by the catalog's patterns: no model, never loaded.
    companion: bool,
}

/// `.gguf` files under `root`, at most `depth` folders deep (LM Studio: publisher/model/file).
fn gguf_files(root: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() && depth > 0 {
            gguf_files(&p, depth - 1, out);
        } else if ft.is_file() && p.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("gguf")) {
            out.push(p);
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string()
}

/// Every loadable model file found: Orkestra's folder first, then LM Studio (read only).
/// Companion files (vision projectors) are not models; `scan` has them.
fn installed(core: &Core, cat: &Models) -> Vec<Found> {
    scan(core, cat).into_iter().filter(|f| !f.companion).collect()
}

/// The `.gguf` files found, companion files marked.
fn scan(core: &Core, cat: &Models) -> Vec<Found> {
    let mut out = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut sources: Vec<(PathBuf, &'static str)> = vec![(models_dir(core), "orkestra")];
    if let Some(l) = lmstudio_dir(core) {
        sources.push((l, "lmstudio"));
    }
    for (root, from) in sources {
        let mut files = Vec::new();
        gguf_files(&root, 3, &mut files);
        files.sort();
        for f in files {
            let bytes = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
            let name = file_name(&f);
            let companion = cat.is_companion(&name);
            let catalog = cat
                .model
                .iter()
                .find(|m| !companion && !m.file.is_empty() && m.file.eq_ignore_ascii_case(&name) && (m.bytes == 0 || m.bytes == bytes));
            let mut id = catalog.map(|m| m.id.clone()).unwrap_or_else(|| name.trim_end_matches(".gguf").to_string());
            if seen.contains(&id) {
                id = format!("{from}:{id}");
            }
            seen.push(id.clone());
            out.push(Found { id, path: f, bytes, from, catalog_id: catalog.map(|m| m.id.clone()), companion });
        }
    }
    out
}

/// The vision projector next to a model file: a `.gguf` in the model's own folder whose name holds a companion
/// pattern of the catalog (the first by name). The folder is read directly: a model chosen by path may lie
/// outside the folders `scan` walks.
fn projector_of(model: &Path, cat: &Models) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(model.parent()?)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("gguf")) && cat.is_companion(&file_name(p)))
        .collect();
    found.sort();
    found.into_iter().next()
}

/// The refusal for a companion file chosen as a model: says what it is and which model it belongs to.
fn not_a_model(core: &Core, cat: &Models, name: &str, path: Option<&Path>) -> CmdError {
    let owners: Vec<String> = match path.and_then(Path::parent) {
        Some(dir) => installed(core, cat).into_iter().filter(|f| f.path.parent() == Some(dir)).map(|f| f.id).collect(),
        None => vec![],
    };
    let tr_owner = if owners.is_empty() { String::new() } else { format!(" Ait olduğu model: {}.", owners.join(", ")) };
    let en_owner = if owners.is_empty() { String::new() } else { format!(" It belongs to: {}.", owners.join(", ")) };
    CmdError::new(
        "not_a_model",
        t(
            core,
            &format!("{name} bir görüntü eki (model dosyası değil); tek başına yüklenemez, local.use ile seçilemez.{tr_owner}"),
            &format!("{name} is a vision projector (a companion file, not a model); it cannot be loaded alone or chosen with local.use.{en_owner}"),
        ),
    )
}

/// Companion files that sit in the same folder as `model` (they belong to it).
fn attachments_of(model: &Found, all: &[Found], label: &str) -> Vec<Value> {
    all.iter().filter(|a| a.companion && a.path.parent() == model.path.parent()).map(|a| attachment_json(a, label)).collect()
}

fn attachment_json(a: &Found, label: &str) -> Value {
    json!({"file": file_name(&a.path), "path": a.path.display().to_string(), "bytes": a.bytes, "from": a.from, "kind": "vision_projector", "label": label})
}

fn found_json(f: &Found) -> Value {
    json!({"id": f.id, "path": f.path.display().to_string(), "bytes": f.bytes, "from": f.from, "catalog_id": f.catalog_id})
}

fn inside(path: &Path, root: &Path) -> bool {
    let p = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let r = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    p.starts_with(&r)
}

// ---------------------------------------------------------------------------------------------
// Endpoints (user's own local servers)
// ---------------------------------------------------------------------------------------------

fn endpoints_file(core: &Core) -> PathBuf {
    local_dir(core).join("endpoints.json")
}

fn endpoints(core: &Core) -> Vec<Value> {
    std::fs::read_to_string(endpoints_file(core)).ok().and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok()).unwrap_or_default()
}

fn save_endpoints(core: &Core, list: &[Value]) -> Result<(), CmdError> {
    std::fs::create_dir_all(local_dir(core)).map_err(CmdError::internal)?;
    std::fs::write(endpoints_file(core), serde_json::to_string_pretty(list).unwrap_or_default()).map_err(CmdError::internal)
}

// ---------------------------------------------------------------------------------------------
// The chosen model
// ---------------------------------------------------------------------------------------------

enum Choice {
    Endpoint(Value),
    File { id: String, path: PathBuf, catalog: Option<CatalogModel> },
}

fn choice(core: &Core) -> Result<Choice, CmdError> {
    let v = core.setting("local.model", None).as_str().map(str::trim).unwrap_or("").to_string();
    if v.is_empty() {
        return Err(CmdError::new(
            "no_model",
            t(core, "Seçili yerel model yok: önce local.use ile bir model ya da uç seçin.", "No local model is chosen: pick a model or endpoint with local.use first."),
        ));
    }
    if let Some(name) = v.strip_prefix("endpoint:") {
        return endpoints(core)
            .into_iter()
            .find(|e| e["name"].as_str() == Some(name))
            .map(Choice::Endpoint)
            .ok_or_else(|| CmdError::not_found(t(core, &format!("{name} adlı uç yok (local.endpoints)."), &format!("No endpoint named {name} (local.endpoints)."))));
    }
    let cat = models(core)?;
    let p = PathBuf::from(&v);
    if p.is_absolute() {
        if !p.is_file() {
            return Err(CmdError::not_found(t(core, &format!("Model dosyası yok: {v}"), &format!("Model file missing: {v}"))));
        }
        let name = file_name(&p);
        if cat.is_companion(&name) {
            return Err(not_a_model(core, &cat, &name, Some(&p)));
        }
        let catalog = cat.model.iter().find(|m| !m.file.is_empty() && m.file.eq_ignore_ascii_case(&name)).cloned();
        return Ok(Choice::File { id: name.trim_end_matches(".gguf").to_string(), path: p, catalog });
    }
    if let Some(c) = scan(core, &cat).into_iter().find(|f| f.companion && f.id == v) {
        return Err(not_a_model(core, &cat, &file_name(&c.path), Some(&c.path)));
    }
    let found = installed(core, &cat);
    if let Some(f) = found.iter().find(|f| f.id == v || f.catalog_id.as_deref() == Some(v.as_str())) {
        let catalog = f.catalog_id.as_ref().and_then(|c| cat.model.iter().find(|m| &m.id == c)).cloned();
        return Ok(Choice::File { id: v.clone(), path: f.path.clone(), catalog });
    }
    if cat.model.iter().any(|m| m.id == v) {
        return Err(CmdError::new(
            "not_installed",
            t(core, &format!("{v} bu bilgisayarda yok: önce local.pull ile indirin."), &format!("{v} is not on this computer: download it with local.pull first.")),
        ));
    }
    Err(CmdError::not_found(t(core, &format!("{v} adlı model bulunamadı (local.list)."), &format!("No model named {v} (local.list)."))))
}

fn edit_format(core: &Core, id: &str, catalog: Option<&CatalogModel>) -> String {
    let raw = core.setting("local.edit_format", None).as_str().unwrap_or("").trim().to_string();
    let valid = |f: &str| matches!(f, "hashline" | "replace");
    if raw.contains('=') {
        for part in raw.split(';') {
            if let Some((m, f)) = part.split_once('=') {
                if m.trim().eq_ignore_ascii_case(id) && valid(f.trim()) {
                    return f.trim().to_string();
                }
            }
        }
    } else if valid(&raw) {
        return raw;
    }
    catalog.and_then(|c| c.edit_format.clone()).filter(|f| valid(f)).unwrap_or_else(|| "replace".into())
}

fn agent_settings(core: &Core) -> Value {
    let n = |k: &str| core.setting(k, None).as_u64().unwrap_or(0);
    json!({
        "spill_kb": n("local.agent.spill_kb"), "head_kb": n("local.agent.head_kb"), "tail_kb": n("local.agent.tail_kb"),
        "reserve_percent": n("local.agent.reserve_percent"), "reserve_min_tokens": n("local.agent.reserve_min_tokens"),
        "keep_recent_tokens": n("local.agent.keep_recent_tokens"), "background_s": n("local.agent.background_s"),
        "shell_timeout_s": n("local.agent.shell_timeout_s"), "max_turns": n("local.agent.max_turns"),
        "max_minutes": n("local.agent.max_minutes"),
        // Long edge limit of the pictures the model gets (the same setting the hands and the browser use).
        "image_long_edge": n("hands.image_long_edge"),
        "parallel_tools": core.setting("local.agent.parallel_tools", None).as_bool().unwrap_or(true),
    })
}

// ---------------------------------------------------------------------------------------------
// Loopback HTTP (the engine only)
// ---------------------------------------------------------------------------------------------

fn dechunk(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    loop {
        let Some((size_line, after)) = rest.split_once("\r\n") else { break };
        let size = usize::from_str_radix(size_line.trim().split(';').next().unwrap_or("0"), 16).unwrap_or(0);
        if size == 0 || after.len() < size {
            break;
        }
        out.push_str(&after[..size]);
        rest = after[size..].trim_start_matches("\r\n");
    }
    out
}

/// GET `path` from 127.0.0.1:`port`. The only HTTP the core speaks: to the engine it started.
async fn loopback_get(port: u16, path: &str, limit: Duration) -> Option<(u16, String)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let fut = async move {
        let mut st = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n");
        st.write_all(req.as_bytes()).await.ok()?;
        let mut buf = Vec::new();
        st.take(8 * 1024 * 1024).read_to_end(&mut buf).await.ok()?;
        let text = String::from_utf8_lossy(&buf).to_string();
        let (head, body) = text.split_once("\r\n\r\n")?;
        let code: u16 = head.split_whitespace().nth(1)?.parse().ok()?;
        let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") { dechunk(body) } else { body.to_string() };
        Some((code, body))
    };
    tokio::time::timeout(limit, fut).await.ok().flatten()
}

fn free_port() -> Result<u16, CmdError> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(CmdError::internal)?;
    Ok(l.local_addr().map_err(CmdError::internal)?.port())
}

// ---------------------------------------------------------------------------------------------
// Engine install
// ---------------------------------------------------------------------------------------------

fn engines_root(core: &Core) -> PathBuf {
    core.home.join("engines")
}

fn find_server(dir: &Path, depth: usize) -> Option<PathBuf> {
    let name = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let mut subs: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    subs.sort();
    subs.into_iter().find_map(|s| find_server(&s, depth - 1))
}

/// (version, package, path of llama-server) of every installed engine, newest version first.
fn installed_engines(core: &Core) -> Vec<(String, String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(engines_root(core)) else { return out };
    let mut versions: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    versions.sort();
    versions.reverse();
    for v in versions {
        let vname = file_name(&v);
        if vname.starts_with('.') {
            continue;
        }
        let Ok(rd2) = std::fs::read_dir(&v) else { continue };
        let mut pkgs: Vec<PathBuf> = rd2.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        pkgs.sort();
        for p in pkgs {
            let pname = file_name(&p);
            if pname.ends_with(".runtime") {
                continue;
            }
            if let Some(exe) = find_server(&p, 2) {
                out.push((vname.clone(), pname, exe));
            }
        }
    }
    out
}

/// The engine in use: the setting values when that engine is installed, else the newest.
fn active_engine(core: &Core) -> Option<(String, String, PathBuf)> {
    let all = installed_engines(core);
    let want_v = core.setting("local.engine.version", None).as_str().unwrap_or("").trim().to_string();
    let want_p = core.setting("local.engine.package", None).as_str().unwrap_or("").trim().to_string();
    all.iter()
        .find(|(v, p, _)| (want_v.is_empty() || *v == want_v) && (want_p.is_empty() || *p == want_p))
        .or_else(|| all.first())
        .cloned()
}

fn recommended(core: &Core, d: &Daemon, cat: &Engines) -> Option<(String, String)> {
    let gpu = gpu_probe(d);
    let nvidia = gpu["vendor"].as_str() == Some("nvidia") || gpu["source"].as_str() == Some("test");
    let pick = if nvidia {
        cat.package.iter().find(|p| p.backend == "cuda").or_else(|| cat.package.first())
    } else {
        cat.package.iter().find(|p| p.backend == "vulkan").or_else(|| cat.package.iter().find(|p| !p.gpu))
    }?;
    let reason = if nvidia {
        t(core, &format!("NVIDIA kart bulundu ({}); CUDA paketi.", gpu["name"].as_str().unwrap_or("?")), &format!("NVIDIA card found ({}); CUDA package.", gpu["name"].as_str().unwrap_or("?")))
    } else {
        t(core, "NVIDIA kart bulunamadı; Vulkan paketi (kart yoksa işlemci paketi seçilebilir).", "No NVIDIA card found; Vulkan package (choose the processor package without a card).")
    };
    Some((pick.name.clone(), reason))
}

/// Devices the active engine sees (`--list-devices`), read once per engine path.
fn engine_devices(exe: &Path) -> Option<usize> {
    let out = crate::commands::run_with_timeout(&exe.display().to_string(), &["--list-devices".to_string()], Duration::from_secs(10)).ok()?;
    Some(out.lines().filter(|l| l.trim_start().contains(':') && !l.starts_with("Available")).count())
}

// ---------------------------------------------------------------------------------------------
// Downloads (orkestra-fetch processes)
// ---------------------------------------------------------------------------------------------

pub(crate) fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

pub(crate) fn part_of(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

/// Runs `orkestra-fetch <args>` to its end and returns its last JSON line (blocking).
fn fetch_once(exe: &Path, args: &[String], limit: Duration) -> Result<Value, String> {
    let out = crate::commands::run_with_timeout(&exe.display().to_string(), args, limit)?;
    let last = out.lines().rev().find(|l| !l.trim().is_empty()).ok_or("no answer from the downloader")?;
    let v: Value = serde_json::from_str(last).map_err(|e| e.to_string())?;
    if v["event"] == "error" {
        return Err(format!("{}: {}", v["code"].as_str().unwrap_or("error"), v["message"].as_str().unwrap_or("")));
    }
    Ok(v)
}

fn token_args() -> Vec<String> {
    // Only the variable's NAME goes to the downloader; the core never keeps or writes the key.
    if std::env::var_os("HF_TOKEN").is_some_and(|v| !v.is_empty()) { vec!["--token-env".into(), "HF_TOKEN".into()] } else { vec![] }
}

struct PullJob {
    id: String,
    /// Steps run one after another (info → get, or engine → runtime).
    steps: Vec<Vec<String>>,
    /// Model pull: hf-info first (repo, file, base) to learn url, size and digest.
    hf: Option<(String, String, String, Option<u64>, Option<String>)>,
    out: PathBuf,
    on_done: Option<Box<dyn FnOnce(&Core) + Send>>,
}

fn start_pull(core: &Arc<Core>, d: &Arc<Daemon>, kind: &str, target: &str, job: PullJob) -> Result<String, CmdError> {
    let exe = fetch_exe(core, d)?;
    let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let id = job.id.clone();
    let ret = id.clone();
    {
        let mut st = d.local.st();
        st.pulls.insert(
            id.clone(),
            Pull {
                id: id.clone(),
                kind: kind.into(),
                target: target.into(),
                bytes: std::fs::metadata(part_of(&job.out)).map(|m| m.len()).unwrap_or(0),
                total: 0,
                speed_bps: 0,
                state: "running".into(),
                error: None,
                path: job.out.display().to_string(),
                digest_verified: None,
                child: child_slot.clone(),
            },
        );
    }
    let (core2, d2) = (core.clone(), d.clone());
    std::thread::spawn(move || {
        let res = run_pull(&core2, &d2, &exe, job, child_slot);
        let mut st = d2.local.st();
        let ev = if let Some(p) = st.pulls.get_mut(&id) {
            match &res {
                Ok((path, verified)) => {
                    p.state = "done".into();
                    p.path = path.clone();
                    p.digest_verified = *verified;
                    if p.total > 0 {
                        p.bytes = p.total;
                    }
                }
                Err(e) if p.state == "cancelled" => p.error = Some(e.clone()),
                Err(e) => {
                    p.state = "error".into();
                    p.error = Some(e.clone());
                }
            }
            Some(json!({"pull_id": id, "ok": res.is_ok(), "state": p.state, "path": p.path, "digest_verified": p.digest_verified, "error": p.error, "kind": p.kind}))
        } else {
            None
        };
        drop(st);
        if let Some(ev) = ev {
            core2.emit("local.pull.done", ev);
        }
    });
    Ok(ret)
}

/// One pull, start to end (blocking thread). Returns (final path, digest verified).
fn run_pull(core: &Arc<Core>, d: &Arc<Daemon>, exe: &Path, job: PullJob, slot: Arc<Mutex<Option<Child>>>) -> Result<(String, Option<bool>), String> {
    let mut steps = job.steps;
    if let Some((repo, file, base, size, sha)) = &job.hf {
        let mut a = vec!["hf-info".into(), "--repo".into(), repo.clone(), "--file".into(), file.clone(), "--base".into(), base.clone()];
        a.extend(token_args());
        let info = fetch_once(exe, &a, Duration::from_secs(60))?;
        let url = info["url"].as_str().ok_or("no address in the file information")?.to_string();
        let mut g = vec!["get".into(), "--url".into(), url, "--out".into(), job.out.display().to_string(), "--progress-ms".into(), "500".into()];
        if let Some(sz) = info["size"].as_u64().or(*size) {
            g.extend(["--size".into(), sz.to_string()]);
        }
        if let Some(h) = sha.clone().filter(|h| h.len() == 64).or_else(|| info["sha256"].as_str().map(str::to_string)) {
            g.extend(["--sha256".into(), h]);
        }
        g.extend(token_args());
        steps.insert(0, g);
    }
    let mut last_done: Option<Value> = None;
    for args in steps {
        if d.local.st().pulls.get(&job.id).is_some_and(|p| p.state == "cancelled") {
            return Err("cancelled".into());
        }
        let mut cmd = Command::new(exe);
        cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        no_window(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("could not start the downloader: {e}"))?;
        // Kill-on-close: the downloader never outlives the core.
        let _job = orkestra_pty::Job::for_process(child.id());
        let stdout = child.stdout.take();
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
        let mut error: Option<String> = None;
        if let Some(out) = stdout {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                match v["event"].as_str() {
                    Some("start") | Some("progress") => {
                        let mut st = d.local.st();
                        if let Some(p) = st.pulls.get_mut(&job.id) {
                            if let Some(t) = v["total"].as_u64() {
                                p.total = t;
                            }
                            p.bytes = v["bytes"].as_u64().or(v["resumed_from"].as_u64()).unwrap_or(p.bytes);
                            p.speed_bps = v["speed_bps"].as_u64().unwrap_or(p.speed_bps);
                            let ev = json!({"pull_id": p.id, "bytes": p.bytes, "total": p.total, "speed_bps": p.speed_bps, "kind": p.kind});
                            drop(st);
                            core.emit("local.pull.progress", ev);
                        }
                    }
                    Some("done") => last_done = Some(v),
                    Some("error") => error = Some(format!("{}: {}", v["code"].as_str().unwrap_or("error"), v["message"].as_str().unwrap_or(""))),
                    _ => {}
                }
            }
        }
        let status = slot.lock().unwrap_or_else(|e| e.into_inner()).take().and_then(|mut c| c.wait().ok());
        if d.local.st().pulls.get(&job.id).is_some_and(|p| p.state == "cancelled") {
            return Err("cancelled".into());
        }
        if let Some(e) = error {
            return Err(e);
        }
        if !status.is_some_and(|s| s.success()) {
            return Err("the downloader stopped without finishing".into());
        }
    }
    let done = last_done.unwrap_or(json!({}));
    if let Some(f) = job.on_done {
        f(core);
    }
    Ok((done["extracted_to"].as_str().or(done["path"].as_str()).map(str::to_string).unwrap_or_else(|| job.out.display().to_string()), done["digest_verified"].as_bool()))
}

fn cancel_pull(d: &Daemon, id: &str) -> Option<(String, u64)> {
    let (slot, path) = {
        let mut st = d.local.st();
        let p = st.pulls.get_mut(id)?;
        if p.state != "running" {
            return Some((p.path.clone(), 0));
        }
        p.state = "cancelled".into();
        (p.child.clone(), p.path.clone())
    };
    if let Some(c) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let _ = c.kill();
    }
    let part = part_of(Path::new(&path));
    let bytes = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    Some((part.display().to_string(), bytes))
}

// ---------------------------------------------------------------------------------------------
// Engine process
// ---------------------------------------------------------------------------------------------

#[derive(Clone)]
struct Launch {
    exe: PathBuf,
    runtime: Option<PathBuf>,
    args: Vec<String>,
    port: u16,
    model_path: PathBuf,
}

struct Proc {
    pid: u32,
    job: Option<orkestra_pty::Job>,
    exit_rx: tokio::sync::oneshot::Receiver<Option<i32>>,
    tail: Arc<Mutex<VecDeque<u8>>>,
}

fn spawn_engine(l: &Launch) -> Result<Proc, String> {
    let mut cmd = Command::new(&l.exe);
    cmd.args(&l.args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    if let Some(rt) = &l.runtime {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut parts = vec![rt.clone()];
        parts.extend(std::env::split_paths(&path));
        if let Ok(joined) = std::env::join_paths(parts) {
            cmd.env("PATH", joined);
        }
    }
    if let Some(dir) = l.exe.parent() {
        cmd.current_dir(dir);
    }
    no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("could not start {}: {e}", l.exe.display()))?;
    let pid = child.id();
    let job = orkestra_pty::Job::for_process(pid);
    let tail: Arc<Mutex<VecDeque<u8>>> = Arc::new(Mutex::new(VecDeque::with_capacity(TAIL_BYTES)));
    if let Some(mut err) = child.stderr.take() {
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
        });
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let code = child.wait().ok().and_then(|s| s.code());
        let _ = tx.send(code);
    });
    Ok(Proc { pid, job, exit_rx: rx, tail })
}

fn tail_text(p: &Proc) -> String {
    let q = p.tail.lock().unwrap_or_else(|e| e.into_inner());
    let v: Vec<u8> = q.iter().copied().collect();
    String::from_utf8_lossy(&v).to_string()
}

async fn kill(p: &mut Proc) {
    match &p.job {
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
    let _ = tokio::time::timeout(Duration::from_secs(5), &mut p.exit_rx).await;
}

fn set_engine(core: &Core, d: &Daemon, f: impl FnOnce(&mut EngineInfo)) {
    let snap = {
        let mut st = d.local.st();
        f(&mut st.engine);
        engine_json(&st.engine, core)
    };
    d.local.changed.notify_waiters();
    core.emit("local.engine.changed", snap);
}

fn engine_json(e: &EngineInfo, core: &Core) -> Value {
    let idle = core.setting("local.idle_minutes", None).as_u64().unwrap_or(10);
    let stops_at = (e.state == "running" && e.last_used_ms > 0).then(|| rfc3339(e.last_used_ms + idle * 60_000));
    json!({
        "state": if e.state.is_empty() { "stopped" } else { e.state.as_str() },
        "pid": e.pid, "port": e.port,
        "base_url": e.port.filter(|_| e.state == "running").map(|p| format!("http://127.0.0.1:{p}/v1")),
        "model": e.model_id, "model_path": e.model_path, "context": e.context, "tools": e.tools,
        "chat_only": e.chat_only, "chat_only_reason": e.chat_only_reason, "started_at": e.started_at,
        "last_used_at": (e.last_used_ms > 0).then(|| rfc3339(e.last_used_ms)), "stops_at": stops_at,
        "restarts": e.restarts, "error_tail": e.error_tail, "version": e.version, "package": e.package,
        "stop_reason": e.stop_reason,
    })
}

/// Waits until the engine answers /health (200) or its process ends or the time is up.
async fn wait_health(p: &mut Proc, port: u16, limit: Duration) -> Result<(), String> {
    let deadline = Instant::now() + limit;
    loop {
        if let Ok(code) = p.exit_rx.try_recv() {
            return Err(format!("exited ({code:?})"));
        }
        if let Some((200, _)) = loopback_get(port, "/health", Duration::from_secs(2)).await {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("load_timeout".into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Reads the template from /props: (tools supported, reason when not).
async fn read_tools(core: &Core, port: u16) -> (bool, Option<String>) {
    let Some((200, body)) = loopback_get(port, "/props", Duration::from_secs(5)).await else {
        return (false, Some(t(core, "Motorun özellik ucu okunamadı; araç desteği bilinmiyor.", "The engine's properties endpoint could not be read; tool support is unknown.")));
    };
    let v: Value = serde_json::from_str(&body).unwrap_or(json!({}));
    if let Some(b) = v.pointer("/chat_template_caps/supports_tool_calls").and_then(Value::as_bool) {
        return if b { (true, None) } else { (false, Some(t(core, "Modelin sohbet şablonu araç çağrısını desteklemiyor.", "The model's chat template does not support tool calls."))) };
    }
    let tool_use = v["chat_template_tool_use"].as_str().is_some_and(|s| !s.is_empty());
    let tpl = v["chat_template"].as_str().unwrap_or("").to_ascii_lowercase();
    if tool_use || tpl.contains("tool") {
        (true, None)
    } else {
        (false, Some(t(core, "Modelin sohbet şablonunda araç bölümü yok; ajan yalnız sohbet eder.", "The model's chat template has no tool section; the agent only chats.")))
    }
}

fn idle_ms(core: &Core, d: &Daemon) -> u64 {
    d.local.test_idle_ms.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(|| core.setting("local.idle_minutes", None).as_u64().unwrap_or(10) * 60_000)
}

fn quiet_blockers(core: &Core) -> Vec<String> {
    crate::commands::quiet_programs_running(core)
}

/// The engine's life: start, watch, restart once after a crash, stop on idle, quiet or stop.
/// `first` gets the outcome of the first start.
async fn supervise(core: Arc<Core>, d: Arc<Daemon>, l: Launch, mut stop_rx: tokio::sync::watch::Receiver<bool>, first: tokio::sync::oneshot::Sender<Result<(), CmdError>>) {
    let mut first = Some(first);
    let load = Duration::from_secs(core.setting("local.load_timeout_s", None).as_u64().unwrap_or(600));
    let fail = |core: &Arc<Core>, d: &Arc<Daemon>, first: &mut Option<tokio::sync::oneshot::Sender<Result<(), CmdError>>>, code: &str, msg: String, tail: String| {
        set_engine(core, d, |e| {
            e.state = "error".into();
            e.pid = None;
            e.error_tail = Some(tail.clone());
            e.stop_reason = Some(code.into());
        });
        if let Some(f) = first.take() {
            let _ = f.send(Err(CmdError::new(code, format!("{msg}\n{tail}"))));
        }
    };
    loop {
        let mut proc = match spawn_engine(&l) {
            Ok(p) => p,
            Err(e) => {
                fail(&core, &d, &mut first, "engine_start_failed", e, String::new());
                return;
            }
        };
        let pid = proc.pid;
        set_engine(&core, &d, |e| {
            e.state = "starting".into();
            e.pid = Some(pid);
            e.port = Some(l.port);
            e.stop_reason = None;
        });
        match wait_health(&mut proc, l.port, load).await {
            Ok(()) => {}
            Err(why) if why == "load_timeout" => {
                kill(&mut proc).await;
                let tail = tail_text(&proc);
                fail(&core, &d, &mut first, "load_timeout", t(&core, "Model süresi içinde yüklenmedi (local.load_timeout_s).", "The model did not load in time (local.load_timeout_s)."), tail);
                return;
            }
            Err(_) => {
                let tail = tail_text(&proc);
                let restarts = d.local.st().engine.restarts;
                if restarts == 0 && !*stop_rx.borrow() {
                    set_engine(&core, &d, |e| e.restarts = 1);
                    continue;
                }
                fail(
                    &core,
                    &d,
                    &mut first,
                    "engine_crashed",
                    t(
                        &core,
                        "Motor yüklenirken iki kez kapandı. Pencere kart belleğine sığmamış olabilir: local.context ayarını küçültün ya da local.start {\"context\": 8192} deneyin. Hata çıktısının sonu:",
                        "The engine closed twice while loading. The window may not fit graphics memory: lower local.context or try local.start {\"context\": 8192}. End of the error output:",
                    ),
                    tail,
                );
                return;
            }
        }
        // Learn the window's memory cost once per model file (fit check of later starts).
        let (tools, reason) = read_tools(&core, l.port).await;
        set_engine(&core, &d, |e| {
            e.state = "running".into();
            e.tools = Some(tools);
            e.chat_only = !tools;
            e.chat_only_reason = reason.clone();
            e.last_used_ms = now_ms();
            if e.started_at.is_none() {
                e.started_at = Some(now_rfc3339());
            }
        });
        if let Some(f) = first.take() {
            let _ = f.send(Ok(()));
        }
        // Running: wake only at the idle deadline, and every 15 s for quiet mode when it is on.
        let crashed: bool = loop {
            let idle_ms = idle_ms(&core, &d);
            let last = d.local.st().engine.last_used_ms;
            let until_idle = Duration::from_millis((last + idle_ms).saturating_sub(now_ms()));
            // Quiet mode may be turned on while the engine runs: look at least every 15 s.
            let look = d.local.test_quiet_ms.lock().unwrap_or_else(|e| e.into_inner()).map(Duration::from_millis).unwrap_or(QUIET_LOOK);
            let wait = until_idle.min(look);
            tokio::select! {
                _ = &mut proc.exit_rx => break true,
                _ = stop_rx.changed() => {
                    kill(&mut proc).await;
                    set_engine(&core, &d, |e| { e.state = "stopped".into(); e.pid = None; e.stop_reason = Some("stop".into()); });
                    return;
                }
                _ = tokio::time::sleep(wait) => {
                    if core.feature_on("quiet") {
                        let q = quiet_blockers(&core);
                        if !q.is_empty() {
                            kill(&mut proc).await;
                            set_engine(&core, &d, |e| { e.state = "stopped".into(); e.pid = None; e.stop_reason = Some(format!("quiet: {}", q.join(", "))); });
                            return;
                        }
                    }
                    let last = d.local.st().engine.last_used_ms;
                    if now_ms() >= last + idle_ms {
                        // A request still running keeps the engine.
                        let busy = loopback_get(l.port, "/slots", Duration::from_secs(3)).await
                            .and_then(|(c, b)| (c == 200).then_some(b))
                            .and_then(|b| serde_json::from_str::<Value>(&b).ok())
                            .and_then(|v| v.as_array().map(|a| a.iter().any(|s| s["is_processing"].as_bool() == Some(true))))
                            .unwrap_or(false);
                        if busy {
                            d.local.st().engine.last_used_ms = now_ms();
                            continue;
                        }
                        kill(&mut proc).await;
                        set_engine(&core, &d, |e| { e.state = "stopped".into(); e.pid = None; e.stop_reason = Some("idle".into()); });
                        return;
                    }
                }
            }
        };
        if crashed {
            // Let the error reader drain the last bytes.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let tail = tail_text(&proc);
            let restarts = d.local.st().engine.restarts;
            if restarts == 0 {
                set_engine(&core, &d, |e| {
                    e.restarts = 1;
                    e.error_tail = Some(tail);
                });
                continue;
            }
            fail(&core, &d, &mut first, "engine_crashed", String::new(), tail);
            return;
        }
    }
}

/// Fit check (karar 8): file + learned window cost + margin against free graphics memory.
fn fit_check(core: &Core, d: &Daemon, path: &Path, ctx: u64, cat: &Models) -> Result<(), CmdError> {
    let gpu = gpu_probe(d);
    let Some(free_mb) = mb(&gpu, "free_mb") else { return Ok(()) };
    let free = free_mb * 1024 * 1024;
    // The vision projector that `start` loads next to the model takes card memory too (INT-008 karar 11).
    let file = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) + projector_of(path, cat).and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0);
    let kv = d.local.st().kv_per_token.get(&path.display().to_string()).copied();
    let need = file + FIT_MARGIN + kv.map(|k| (k * ctx as f64) as u64).unwrap_or(0);
    if need <= free {
        return Ok(());
    }
    let gb = |b: u64| format!("{:.1}", b as f64 / 1_073_741_824.0);
    let mut tips: Vec<String> = Vec::new();
    if let Some(k) = kv.filter(|k| *k > 0.0) {
        if free > file + FIT_MARGIN {
            let max = (((free - file - FIT_MARGIN) as f64 / k) as u64 / 1024) * 1024;
            if max >= 512 {
                tips.push(t(core, &format!("daha küçük pencere: local.start {{\"context\": {max}}}"), &format!("a smaller window: local.start {{\"context\": {max}}}")));
            }
        }
    }
    let smaller: Vec<String> = cat.model.iter().filter(|m| m.bytes > 0 && m.bytes + FIT_MARGIN <= free).map(|m| m.id.clone()).collect();
    if !smaller.is_empty() {
        tips.push(t(core, &format!("sığan katalog modelleri: {}", smaller.join(", ")), &format!("catalog models that fit: {}", smaller.join(", "))));
    }
    tips.push(t(core, "zorla yüklemek için force: true", "force: true loads anyway"));
    Err(CmdError::new(
        "does_not_fit",
        t(
            core,
            &format!("Model kart belleğine sığmıyor: gereken {} GB, boş {} GB. Öneri: {}.", gb(need), gb(free), tips.join("; ")),
            &format!("The model does not fit graphics memory: needs {} GB, free {} GB. Suggestion: {}.", gb(need), gb(free), tips.join("; ")),
        ),
    ))
}

fn extra_args(core: &Core) -> Result<Vec<String>, CmdError> {
    let raw = core.setting("local.engine.extra_args", None).as_str().unwrap_or("").to_string();
    let parts: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
    if parts.iter().any(|p| p == "--host" || p == "--port" || p.starts_with("--host=") || p.starts_with("--port=")) {
        return Err(CmdError::bad_params(t(core, "local.engine.extra_args --host ve --port almaz: motor yalnız 127.0.0.1'i ve Orkestra'nın seçtiği portu dinler.", "local.engine.extra_args takes no --host or --port: the engine listens only on 127.0.0.1 on the port Orkestra picks.")));
    }
    Ok(parts)
}

fn file_answer(core: &Core, e: &EngineInfo, edit: String, started: bool) -> Value {
    json!({
        "base_url": e.port.map(|p| format!("http://127.0.0.1:{p}/v1")),
        "model": e.model_id, "source": "engine", "context": e.context, "tools": e.tools.unwrap_or(false),
        "chat_only": e.chat_only, "chat_only_reason": e.chat_only_reason, "edit_format": edit,
        "vision": e.vision, "started": started, "agent": agent_settings(core),
    })
}

async fn start(core: &Arc<Core>, d: &Arc<Daemon>, p: &Value) -> Result<Value, CmdError> {
    let force = p.get("force").and_then(Value::as_bool).unwrap_or(false);
    let _guard = d.local.start_lock.lock().await;
    let cat = models(core)?;
    let (id, path, catalog) = match choice(core)? {
        Choice::Endpoint(ep) => {
            let name = ep["name"].as_str().unwrap_or("").to_string();
            let tools = ep["tools"].as_bool().unwrap_or(true);
            return Ok(json!({
                "base_url": ep["url"], "model": ep.get("model").cloned().unwrap_or(json!(name)), "source": "endpoint",
                "context": ep.get("context").cloned().unwrap_or(json!(core.setting("local.context", None))),
                "tools": tools, "chat_only": !tools,
                "chat_only_reason": if tools { Value::Null } else { json!(t(core, "Uç araç desteksiz olarak eklendi.", "The endpoint was added without tool support.")) },
                "edit_format": edit_format(core, &name, None), "vision": ep["vision"].as_bool().unwrap_or(false), "started": false, "agent": agent_settings(core),
            }));
        }
        Choice::File { id, path, catalog } => (id, path, catalog),
    };
    let edit = edit_format(core, &id, catalog.as_ref());
    let path_s = path.display().to_string();
    {
        let mut st = d.local.st();
        if st.engine.state == "running" && st.engine.model_path.as_deref() == Some(path_s.as_str()) {
            st.engine.last_used_ms = now_ms();
            let ans = file_answer(core, &st.engine, edit, false);
            return Ok(ans);
        }
    }
    // A different model, or an engine in error: stop what runs first.
    stop_engine(d).await;
    let q = quiet_blockers(core);
    if !q.is_empty() {
        return Err(CmdError::new(
            "quiet",
            t(core, &format!("Sessiz kip açık ve {} çalışıyor: yerel model yüklenmedi.", q.join(", ")), &format!("Quiet mode is on and {} runs: the local model was not loaded.", q.join(", "))),
        ));
    }
    let mut ctx = p.get("context").and_then(Value::as_u64).unwrap_or_else(|| core.setting("local.context", None).as_u64().unwrap_or(32768));
    if let Some(max) = catalog.as_ref().and_then(|c| c.context) {
        ctx = ctx.min(max);
    }
    if !force {
        fit_check(core, d, &path, ctx, &cat)?;
    }
    let (version, package, exe) = active_engine(core).ok_or_else(|| {
        CmdError::new(
            "engine_missing",
            t(core, "Çalıştırma motoru kurulu değil: local.engine.update ile kurun.", "No engine is installed: install it with local.engine.update."),
        )
    })?;
    let runtime = exe.ancestors().find(|a| a.parent() == Some(&engines_root(core).join(&version))).map(|pkg| pkg.with_file_name(format!("{package}.runtime"))).filter(|r| r.is_dir());
    let port = free_port()?;
    let mut args: Vec<String> = vec!["--host".into(), "127.0.0.1".into(), "--port".into(), port.to_string(), "-m".into(), path_s.clone(), "-c".into(), ctx.to_string(), "--jinja".into()];
    // INT-008 karar 11: a vision projector in the model's folder is loaded with it (the first by name when
    // there are several); only then does the model take images.
    let projector = projector_of(&path, &cat);
    if let Some(pj) = &projector {
        args.push("--mmproj".into());
        args.push(pj.display().to_string());
    }
    args.extend(extra_args(core)?);
    let l = Launch { exe, runtime, args, port, model_path: path.clone() };
    let gpu_before = gpu_probe(d);
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    {
        let mut st = d.local.st();
        let session = st.engine.session + 1;
        st.engine = EngineInfo {
            state: "starting".into(),
            port: Some(port),
            model_path: Some(path_s.clone()),
            model_id: Some(id.clone()),
            context: Some(ctx),
            version: Some(version),
            package: Some(package),
            session,
            vision: projector.is_some(),
            ..Default::default()
        };
        st.stop_tx = Some(stop_tx);
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(supervise(core.clone(), d.clone(), l.clone(), stop_rx, tx));
    match rx.await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err(CmdError::internal("the engine supervisor ended")),
    }
    // Learn the window cost: free memory before minus after, less the file.
    let gpu_after = gpu_probe(d);
    if let (Some(b), Some(a)) = (mb(&gpu_before, "free_mb"), mb(&gpu_after, "free_mb")) {
        let used = b.saturating_sub(a) * 1024 * 1024;
        let file = std::fs::metadata(&l.model_path).map(|m| m.len()).unwrap_or(0) + projector.as_deref().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0);
        if used > file && ctx > 0 {
            d.local.st().kv_per_token.insert(path_s.clone(), (used - file) as f64 / ctx as f64);
        }
    }
    let st = d.local.st();
    Ok(file_answer(core, &st.engine, edit, true))
}

/// Stops the engine and waits until its process is gone. Returns whether one ran.
pub async fn stop_engine(d: &Daemon) -> bool {
    let tx = d.local.st().stop_tx.take();
    let Some(tx) = tx else { return false };
    let _ = tx.send(true);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let notified = d.local.changed.notified();
        {
            let st = d.local.st();
            if st.engine.state != "running" && st.engine.state != "starting" {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return true;
        }
        let _ = tokio::time::timeout(Duration::from_millis(200), notified).await;
    }
}

/// Core shutdown: the engine and every download stop.
pub async fn shutdown(d: &Daemon) {
    stop_engine(d).await;
    let ids: Vec<String> = d.local.st().pulls.values().filter(|p| p.state == "running").map(|p| p.id.clone()).collect();
    for id in ids {
        cancel_pull(d, &id);
    }
}

// ---------------------------------------------------------------------------------------------
// Tool gate (karar 11)
// ---------------------------------------------------------------------------------------------

/// Which tool kinds ask at each control level (INT-007, MIMARI §5a): `sorar` asks for everything
/// that writes or runs; `program` and `tam` ask for nothing; `kritik` asks only for a critical
/// action (the critical list decides, see `gate`). Reading never asks; a restricted folder asks
/// at every level (the core's own check for agent callers, here for the rest).
fn mode_asks(mode: &str, kind: &str) -> bool {
    mode == "sorar" && kind != "read"
}

async fn gate(ctx: &Ctx, d: &Arc<Daemon>, p: &Value) -> Result<Value, CmdError> {
    let core = ctx.core.clone();
    let kind = s(p, "kind").unwrap_or("read").to_string();
    let mode = core.control_level(None, ctx.actor.terminal());
    let mut paths: Vec<String> = p.get("paths").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let cwd = s(p, "cwd").map(PathBuf::from).or_else(|| ctx.actor.terminal().and_then(|t| d.pty.get(t).ok()).map(|i| PathBuf::from(i.cwd)));
    if paths.is_empty() {
        if let Some(c) = &cwd {
            paths.push(c.display().to_string());
        }
    }
    let rules = core.restricted_rules();
    let (r2, p2, b2) = (rules.clone(), paths.clone(), cwd.clone());
    let hits = tokio::task::spawn_blocking(move || orkestra_core::restricted_hits(&r2, &p2, b2.as_deref())).await.unwrap_or_default();
    // INT-007: at `kritik` the same list as the programs' tool hook decides (one list, one rule).
    // INT-008 karar 13: an external tool call (kind `connector`, the full name `mcp__<ad>__<araç>` in `tool`)
    // asks at `sorar` (every call), at `kritik` and `program` only when the name falls on a `connector`
    // rule of the critical list, and never at `tam`.
    let connector_hit = if kind == "connector" && matches!(mode.as_str(), "kritik" | "program") { s(p, "tool").and_then(|t| core.critical_check("connector", t)) } else { None };
    let critical = if connector_hit.is_some() {
        connector_hit
    } else if mode == "kritik" {
        match kind.as_str() {
            "shell" => s(p, "command").and_then(|c| core.critical_check("shell", c)),
            "write" | "edit" => p.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).find_map(|x| core.critical_check("file", x)),
            _ => None,
        }
    } else {
        None
    };
    let answer = |decision: &str, asked: bool, reason: String| {
        json!({"decision": decision, "asked": asked, "mode": mode, "restricted": hits, "reason": reason,
               "critical": critical.as_ref().map(|h| json!({"rule": h.rule_id, "category": h.category}))})
    };
    // An agent caller already passed the core's restricted folder approval (path params):
    // one card per call, not two.
    let core_asked = !hits.is_empty() && ctx.actor.is_agent();
    let ask = !core_asked && (!hits.is_empty() || mode_asks(&mode, &kind) || critical.is_some());
    if !ask {
        let why = if core_asked {
            t(&core, "Kısıtlı klasör için kullanıcı onay verdi.", "The user approved the restricted folder.")
        } else {
            t(&core, &format!("{mode} seviyesinde {kind} sorulmadan yapılır."), &format!("At level {mode}, {kind} runs without asking."))
        };
        return Ok(answer("allow", core_asked, why));
    }
    let mut card = p.clone();
    if let (Some(h), Some(o)) = (&critical, card.as_object_mut()) {
        o.insert("rule".into(), json!(h.rule_id));
        o.insert("category".into(), json!(h.category));
    }
    match core.request_approval("local.tool.gate", &card, &ctx.actor).await {
        Ok(()) => Ok(answer("allow", true, t(&core, "Kullanıcı onay verdi.", "The user approved."))),
        Err(e) => Ok(answer("deny", true, if e.code == "denied" { t(&core, "Kullanıcı onay vermedi ya da süre doldu.", "The user did not approve or the time ran out.") } else { e.message })),
    }
}

// ---------------------------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------------------------

fn status(core: &Core, d: &Daemon) -> Value {
    let gpu = gpu_probe(d);
    let st = d.local.st();
    let model = core.setting("local.model", None).as_str().map(str::to_string).filter(|v| !v.is_empty());
    let endpoint = model.as_deref().and_then(|m| m.strip_prefix("endpoint:")).map(str::to_string);
    json!({
        "model": model.filter(|m| !m.starts_with("endpoint:")),
        "endpoint": endpoint,
        "engine": engine_json(&st.engine, core),
        "gpu": gpu,
        "pulls": st.pulls.values().map(Pull::json).collect::<Vec<_>>(),
    })
}

fn list(core: &Core, d: &Daemon) -> Result<Value, CmdError> {
    let cat = models(core)?;
    let all = scan(core, &cat);
    let found: Vec<Found> = all.iter().filter(|f| !f.companion).cloned().collect();
    let label = t(core, "görüntü eki", "vision projector");
    let installed_json: Vec<Value> = found
        .iter()
        .map(|f| {
            let mut v = found_json(f);
            v["attachments"] = json!(attachments_of(f, &all, &label));
            v
        })
        .collect();
    // A projector with no model in its folder is listed apart, never as a model.
    let orphans: Vec<Value> = all
        .iter()
        .filter(|a| a.companion && !found.iter().any(|m| m.path.parent() == a.path.parent()))
        .map(|a| attachment_json(a, &label))
        .collect();
    let gpu = gpu_probe(d);
    let total = mb(&gpu, "total_mb").map(|m| m * 1024 * 1024);
    let catalog: Vec<Value> = cat
        .model
        .iter()
        .map(|m| {
            let f = found.iter().find(|f| f.catalog_id.as_deref() == Some(m.id.as_str()));
            json!({
                "id": m.id, "title": m.title, "repo": m.repo, "file": m.file, "bytes": m.bytes,
                "license": m.license, "context": m.context, "tool_template": m.tool_template,
                "edit_format": m.edit_format, "uncensored": m.uncensored, "vision": m.vision, "source": m.source,
                "unverified": m.unverified, "installed": f.is_some(),
                "path": f.map(|f| f.path.display().to_string()), "from": f.map(|f| f.from),
                "room_bytes": total.filter(|_| m.bytes > 0).map(|t| t as i64 - m.bytes as i64),
            })
        })
        .collect();
    Ok(json!({
        "catalog": catalog,
        "installed": installed_json,
        "orphan_attachments": orphans,
        "endpoints": endpoints(core),
        "active": core.setting("local.model", None).as_str().filter(|v| !v.is_empty()),
        "models_dir": models_dir(core).display().to_string(),
        "lmstudio_dir": lmstudio_dir(core).map(|p| p.display().to_string()),
    }))
}

async fn pull(core: &Arc<Core>, d: &Arc<Daemon>, p: &Value) -> Result<Value, CmdError> {
    let cat = models(core)?;
    let (repo, file, bytes, sha) = if let Some(id) = s(p, "model") {
        let m = cat.model.iter().find(|m| m.id == id).ok_or_else(|| CmdError::not_found(t(core, &format!("Katalogda {id} yok (local.list)."), &format!("{id} is not in the catalog (local.list)."))))?;
        if m.file.is_empty() {
            return Err(CmdError::new(
                "file_unknown",
                t(core, &format!("{id} için dosya adı katalogda doğrulanmadı: repo ve file ile indirin."), &format!("The file name of {id} is not verified in the catalog: download with repo and file.")),
            ));
        }
        (m.repo.clone(), m.file.clone(), (m.bytes > 0).then_some(m.bytes), m.sha256.clone())
    } else {
        match (s(p, "repo"), s(p, "file")) {
            (Some(r), Some(f)) => (r.to_string(), f.to_string(), None, None),
            _ => return Err(CmdError::bad_params(t(core, "model ya da repo ile file verin.", "Give model, or repo with file."))),
        }
    };
    if repo.contains("..") || file.contains("..") || repo.starts_with('/') || file.starts_with('/') || file.contains('\\') {
        return Err(CmdError::bad_params("repo and file must be plain names"));
    }
    let target = format!("{repo}/{file}");
    // Already on this computer (Orkestra's folder or LM Studio): nothing to download.
    let name = file.rsplit('/').next().unwrap_or(&file).to_string();
    if let Some(f) = scan(core, &cat).into_iter().find(|f| file_name(&f.path).eq_ignore_ascii_case(&name) && bytes.is_none_or(|b| b == f.bytes)) {
        return Ok(json!({"pull_id": Value::Null, "already": f.from, "path": f.path.display().to_string(), "target": target, "resumed_from": 0}));
    }
    if let Some(running) = d.local.st().pulls.values().find(|x| x.target == target && x.state == "running") {
        return Ok(json!({"pull_id": running.id, "already": Value::Null, "path": running.path, "target": target, "resumed_from": running.bytes}));
    }
    let out = models_dir(core).join(repo.replace('/', std::path::MAIN_SEPARATOR_STR)).join(file.replace('/', std::path::MAIN_SEPARATOR_STR));
    let resumed = std::fs::metadata(part_of(&out)).map(|m| m.len()).unwrap_or(0);
    let job = PullJob { id: new_id("p"), steps: vec![], hf: Some((repo, file, cat.hf_base.clone(), bytes, sha)), out: out.clone(), on_done: None };
    let id = start_pull(core, d, "model", &target, job)?;
    Ok(json!({"pull_id": id, "already": Value::Null, "path": out.display().to_string(), "target": target, "resumed_from": resumed}))
}

async fn remove(core: &Arc<Core>, d: &Arc<Daemon>, p: &Value) -> Result<Value, CmdError> {
    let want = s(p, "model").unwrap_or("").to_string();
    let cat = models(core)?;
    let found = installed(core, &cat);
    let f = found
        .iter()
        .find(|f| f.id == want || f.catalog_id.as_deref() == Some(want.as_str()) || f.path.display().to_string() == want)
        .cloned();
    let root = models_dir(core);
    let Some(f) = f else {
        // Not found as a whole file: a partial download of a catalog model can still go.
        if let Some(m) = cat.model.iter().find(|m| m.id == want && !m.file.is_empty()) {
            let out = root.join(m.repo.replace('/', std::path::MAIN_SEPARATOR_STR)).join(&m.file);
            let part = part_of(&out);
            if part.is_file() {
                let bytes = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
                std::fs::remove_file(&part).map_err(CmdError::internal)?;
                return Ok(json!({"removed": [part.display().to_string()], "bytes": bytes, "engine_stopped": false}));
            }
        }
        return Err(CmdError::not_found(t(core, &format!("{want} adlı indirilmiş model yok (local.list installed)."), &format!("No downloaded model named {want} (local.list installed)."))));
    };
    if f.from != "orkestra" || !inside(&f.path, &root) {
        return Err(CmdError::new(
            "read_only",
            t(core, &format!("{} Orkestra'nın indirdiği bir dosya değil ({}); Orkestra bu dosyayı silmez.", f.path.display(), f.from), &format!("{} is not a file Orkestra downloaded ({}); Orkestra does not delete it.", f.path.display(), f.from)),
        ));
    }
    let path_s = f.path.display().to_string();
    let uses = d.local.st().engine.model_path.as_deref() == Some(path_s.as_str());
    let engine_stopped = if uses { stop_engine(d).await } else { false };
    let mut removed = Vec::new();
    let mut bytes = 0;
    for x in [f.path.clone(), part_of(&f.path)] {
        if x.is_file() {
            bytes += std::fs::metadata(&x).map(|m| m.len()).unwrap_or(0);
            std::fs::remove_file(&x).map_err(CmdError::internal)?;
            removed.push(x.display().to_string());
        }
    }
    Ok(json!({"removed": removed, "bytes": bytes, "engine_stopped": engine_stopped}))
}

async fn use_model(ctx: &Ctx, d: &Arc<Daemon>, p: &Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let cat = models(core)?;
    let (value, path, endpoint) = if let Some(name) = s(p, "endpoint") {
        if !endpoints(core).iter().any(|e| e["name"].as_str() == Some(name)) {
            return Err(CmdError::not_found(t(core, &format!("{name} adlı uç yok (local.endpoints)."), &format!("No endpoint named {name} (local.endpoints)."))));
        }
        (format!("endpoint:{name}"), None, Some(name.to_string()))
    } else if let Some(pth) = s(p, "path") {
        let pb = PathBuf::from(pth);
        if !pb.is_absolute() || !pb.is_file() {
            return Err(CmdError::not_found(t(core, &format!("Dosya yok ya da tam yol değil: {pth}"), &format!("No such file, or not a full path: {pth}"))));
        }
        if cat.is_companion(&file_name(&pb)) {
            return Err(not_a_model(core, &cat, &file_name(&pb), Some(&pb)));
        }
        (pb.display().to_string(), Some(pb.display().to_string()), None)
    } else if let Some(id) = s(p, "model") {
        if let Some(c) = scan(core, &cat).into_iter().find(|f| f.companion && (f.id == id || file_name(&f.path).eq_ignore_ascii_case(id))) {
            return Err(not_a_model(core, &cat, &file_name(&c.path), Some(&c.path)));
        }
        let found = installed(core, &cat);
        let f = found.iter().find(|f| f.id == id || f.catalog_id.as_deref() == Some(id));
        if f.is_none() && !cat.model.iter().any(|m| m.id == id) {
            return Err(CmdError::not_found(t(core, &format!("{id} adlı model yok (local.list)."), &format!("No model named {id} (local.list)."))));
        }
        (id.to_string(), f.map(|f| f.path.display().to_string()), None)
    } else {
        return Err(CmdError::bad_params(t(core, "model, path ya da endpoint verin.", "Give model, path or endpoint.")));
    };
    let running_other = {
        let st = d.local.st();
        (st.engine.state == "running" || st.engine.state == "starting") && st.engine.model_path != path
    };
    let engine_stopped = if running_other { stop_engine(d).await } else { false };
    let w = core.write_setting_as("local.model", "", Some(&json!(value)), ctx.actor.as_str(), None)?;
    Ok(json!({"model": value, "path": path, "endpoint": endpoint, "engine_stopped": engine_stopped, "change_id": w["change_id"]}))
}

fn endpoints_cmd(core: &Core, p: &Value) -> Result<Value, CmdError> {
    let action = s(p, "action").unwrap_or("list");
    let mut list = endpoints(core);
    match action {
        "add" => {
            let name = s(p, "name").ok_or_else(|| CmdError::bad_params("name is required"))?.to_string();
            let url = s(p, "url").ok_or_else(|| CmdError::bad_params("url is required"))?.trim_end_matches('/').to_string();
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(CmdError::bad_params(t(core, "Uç adresi http:// ya da https:// ile başlar.", "The endpoint address starts with http:// or https://.")));
            }
            if name.starts_with("endpoint:") || name.contains(char::is_whitespace) {
                return Err(CmdError::bad_params("name: one word, without 'endpoint:'"));
            }
            list.retain(|e| e["name"].as_str() != Some(name.as_str()));
            list.push(json!({
                "name": name, "url": url, "model": p.get("model").cloned().unwrap_or(Value::Null),
                "context": p.get("context").cloned().unwrap_or(Value::Null),
                "tools": p.get("tools").and_then(Value::as_bool).unwrap_or(true),
                "vision": p.get("vision").and_then(Value::as_bool).unwrap_or(false), "added_at": now_rfc3339(),
            }));
            save_endpoints(core, &list)?;
        }
        "remove" => {
            let name = s(p, "name").ok_or_else(|| CmdError::bad_params("name is required"))?;
            let before = list.len();
            list.retain(|e| e["name"].as_str() != Some(name));
            if list.len() == before {
                return Err(CmdError::not_found(format!("no endpoint named {name}")));
            }
            save_endpoints(core, &list)?;
        }
        _ => {}
    }
    Ok(json!({ "endpoints": list }))
}

fn engine_status(core: &Core, d: &Daemon) -> Result<Value, CmdError> {
    let cat = engines(core)?;
    let inst = installed_engines(core);
    let active = active_engine(core);
    let mut rec = recommended(core, d, &cat);
    // A card package whose engine sees no device: suggest the next package.
    if let Some((v, pkg, exe)) = &active {
        let on_gpu = cat.package.iter().find(|p| &p.name == pkg).is_some_and(|p| p.gpu);
        if on_gpu && engine_devices(exe) == Some(0) {
            if let Some(next) = cat.package.iter().skip_while(|p| &p.name != pkg).nth(1) {
                rec = Some((next.name.clone(), t(core, &format!("{v}/{pkg} kart görmüyor (--list-devices); sıradaki paket."), &format!("{v}/{pkg} sees no card (--list-devices); the next package."))));
            }
        }
    }
    Ok(json!({
        "installed": inst.iter().map(|(v, p, e)| json!({"version": v, "package": p, "path": e.display().to_string()})).collect::<Vec<_>>(),
        "active": active.map(|(v, p, _)| json!({"version": v, "package": p})),
        "catalog_version": cat.version,
        "recommended": rec.map(|(p, r)| json!({"package": p, "reason": r})),
        "packages": cat.package.iter().map(|p| json!({
            "name": p.name, "backend": p.backend, "file": p.file, "bytes": p.bytes, "sha256": p.sha256,
            "runtime": p.runtime, "unverified": p.unverified,
        })).collect::<Vec<_>>(),
        "source": cat.source,
        "unverified": cat.unverified,
        "gpu": gpu_probe(d),
    }))
}

async fn engine_update(ctx: &Ctx, d: &Arc<Daemon>, p: &Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let cat = engines(core)?;
    let version = s(p, "version").map(str::to_string).unwrap_or_else(|| cat.version.clone());
    let package = match s(p, "package") {
        Some(x) => x.to_string(),
        None => recommended(core, d, &cat).map(|(p, _)| p).ok_or_else(|| CmdError::not_found("no package in the engine catalog"))?,
    };
    if [&version, &package].iter().any(|x| x.contains(['/', '\\']) || x.contains("..") || x.is_empty()) {
        return Err(CmdError::bad_params("version and package must be plain names"));
    }
    let dir = engines_root(core).join(&version).join(&package);
    let actor = ctx.actor.as_str().to_string();
    let switch = {
        let (v, p, a) = (version.clone(), package.clone(), actor.clone());
        move |core: &Core| {
            let _ = core.write_setting_as("local.engine.version", "", Some(&json!(v)), &a, None);
            let _ = core.write_setting_as("local.engine.package", "", Some(&json!(p)), &a, None);
            core.emit("local.engine.changed", json!({"installed": true, "version": v, "package": p}));
        }
    };
    if find_server(&dir, 2).is_some() {
        // Installed: only switch (the old version stays for going back).
        switch(core);
        return Ok(json!({"pull_id": Value::Null, "version": version, "package": package, "switched": true, "path": dir.display().to_string()}));
    }
    if version != cat.version {
        return Err(CmdError::not_found(t(core, &format!("{version} kurulu değil ve katalogda yok (katalog {}).", cat.version), &format!("{version} is not installed and not in the catalog (catalog {}).", cat.version))));
    }
    let pkg = cat.package.iter().find(|x| x.name == package).ok_or_else(|| CmdError::not_found(format!("no package {package} in the engine catalog")))?.clone();
    let tmp = engines_root(core).join(".download");
    let base = cat.base.trim_end_matches('/');
    let get = |file: &str, bytes: u64, sha: Option<&String>, to: &Path| -> Vec<String> {
        let mut a = vec!["get".into(), "--url".into(), format!("{base}/{file}"), "--out".into(), tmp.join(file).display().to_string(), "--extract-to".into(), to.display().to_string(), "--progress-ms".into(), "500".into()];
        if bytes > 0 && !pkg.unverified.iter().any(|u| u == "bytes") {
            a.extend(["--size".into(), bytes.to_string()]);
        }
        if let Some(h) = sha.filter(|h| h.len() == 64) {
            a.extend(["--sha256".into(), h.clone()]);
        }
        a
    };
    let mut steps = vec![get(&pkg.file, pkg.bytes, pkg.sha256.as_ref(), &dir)];
    if let Some(rt) = &pkg.runtime {
        let rdir = engines_root(core).join(&version).join(format!("{package}.runtime"));
        if !rdir.is_dir() {
            steps.push(get(rt, pkg.runtime_bytes.unwrap_or(0), pkg.runtime_sha256.as_ref(), &rdir));
        }
    }
    let job = PullJob { id: new_id("e"), steps, hf: None, out: tmp.join(&pkg.file), on_done: Some(Box::new(switch)) };
    let id = start_pull(core, d, "engine", &format!("{version}/{package}"), job)?;
    Ok(json!({"pull_id": id, "version": version, "package": package, "switched": false, "path": dir.display().to_string()}))
}

#[path = "agent_mcp.rs"]
pub mod agent_mcp;

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    // INT-008 karar 12: `agent.mcp.*` (the external tool servers of the agent; files only).
    agent_mcp::register(b, d.clone());
    // The engine is reached only on 127.0.0.1 on the port Orkestra picks (karar 8).
    b.setting_guard("local.engine.extra_args", |core, v| {
        let parts: Vec<&str> = v.as_str().unwrap_or("").split_whitespace().collect();
        if parts.iter().any(|p| *p == "--host" || *p == "--port" || p.starts_with("--host=") || p.starts_with("--port=")) {
            return Err(CmdError::bad_params(t(core, "local.engine.extra_args --host ve --port almaz.", "local.engine.extra_args takes no --host or --port.")));
        }
        Ok(())
    });
    let dd = d.clone();
    b.sync_handler("local.status", move |ctx, _p| Ok(status(&ctx.core, &dd)));
    let dd = d.clone();
    b.sync_handler("local.list", move |ctx, _p| list(&ctx.core, &dd));
    let dd = d.clone();
    b.handler("local.pull", move |ctx, p| {
        let d = dd.clone();
        async move { pull(&ctx.core, &d, &p).await }
    });
    let dd = d.clone();
    b.sync_handler("local.pull.cancel", move |ctx, p| {
        let id = s(&p, "pull_id").unwrap_or("").to_string();
        let (part, bytes) = cancel_pull(&dd, &id).ok_or_else(|| CmdError::not_found(t(&ctx.core, &format!("{id} adlı indirme yok."), &format!("No download {id}."))))?;
        Ok(json!({"pull_id": id, "stopped": true, "part_path": part, "bytes": bytes}))
    });
    let dd = d.clone();
    b.handler("local.remove", move |ctx, p| {
        let d = dd.clone();
        async move { remove(&ctx.core, &d, &p).await }
    });
    let dd = d.clone();
    b.handler("local.use", move |ctx, p| {
        let d = dd.clone();
        async move { use_model(&ctx, &d, &p).await }
    });
    let dd = d.clone();
    b.handler("local.start", move |ctx, p| {
        let d = dd.clone();
        async move { start(&ctx.core, &d, &p).await }
    });
    let dd = d.clone();
    b.handler("local.stop", move |_ctx, _p| {
        let d = dd.clone();
        async move {
            let stopped = stop_engine(&d).await;
            Ok(json!({"stopped": stopped, "state": "stopped"}))
        }
    });
    b.sync_handler("local.endpoints", move |ctx, p| endpoints_cmd(&ctx.core, &p));
    let dd = d.clone();
    b.sync_handler("local.engine.status", move |ctx, _p| engine_status(&ctx.core, &dd));
    let dd = d.clone();
    b.handler("local.engine.update", move |ctx, p| {
        let d = dd.clone();
        async move { engine_update(&ctx, &d, &p).await }
    });
    let dd = d.clone();
    b.handler("local.tool.gate", move |ctx, p| {
        let d = dd.clone();
        async move { gate(&ctx, &d, &p).await }
    });
}
