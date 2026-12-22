//! Eller (INT-008, MIMARI §16.1): `orkestra-hands` sürecinin yaşam döngüsü. Çekirdek ekran
//! yakalamaz ve giriş göndermez; her `pc.*` komutu satır satır JSON olarak ayrı sürece gider.
//!
//! Bağlayıcı kurallar (yerel modeller kalıbının aynısı, MIMARI §15):
//! - Özellik kapalıyken hiçbir süreç, görev ve zamanlayıcı yoktur (kapalıyken defter zaten
//!   `feature_off` verir). Süreç ilk istekte başlar; `pc.status` ve `pc.release` süreç yokken
//!   süreci BAŞLATMAZ.
//! - Boşta `hands.idle_minutes` dolunca süreç kapanır (stdin kapanır, 2 sn sonra kesilir).
//! - Çökme: bekleyen istekler `hands_crashed` alır ve yazan eylem kendiliğinden tekrarlanmaz;
//!   sonraki istek süreci yeniden başlatır, ama 10 dakikada en çok bir çökme payı vardır: ikinci
//!   çökme `hands_unstable` verir ve süreç, 10 dakika dolana ya da özellik kapatılıp açılana dek
//!   açılmaz.
//! - Ağaç işareti (karar 16; arayüz bu alanı okur): oturum düğümünde `"hands": "using"` (o oturum
//!   son 20 sn içinde yazan bir `pc.*` komutu çağırdı ya da toplu işi sürüyor) ya da `"hands":
//!   "user"` (kullanıcı kontrolü aldı: `hands.user_took_over` geldi ve en son yazan bu oturumdu;
//!   `pc.status` kullanıcıda olmadığını söyleyene ya da süreç kapanana dek). Başka durumda ve
//!   özellik kapalıyken alan hiç yazılmaz.

use crate::commands::Daemon;
use orkestra_core::{CmdError, Core, CoreBuilder, Ctx, now_ms};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// Hata çıktısından tutulan son bayt sayısı (cevaba `stderr_tail` olarak eklenir).
const TAIL_BYTES: usize = 4096;
/// Bir isteğin en uzun bekleme süresi (bekleme komutları kendi süresi + 15 sn).
const REQUEST_LIMIT: Duration = Duration::from_secs(120);
const READY_LIMIT: Duration = Duration::from_secs(10);
/// Çökme payı penceresi.
const CRASH_WINDOW_MS: u64 = 10 * 60_000;
/// Ağaçta "kullanıyor" işaretinin süresi.
const USING_MS: u64 = 20_000;

type Pending = HashMap<u64, tokio::sync::oneshot::Sender<Result<Value, CmdError>>>;

/// Süreç başına durum: bir çökmeden sonra yeni süreç yeni nesne alır.
struct HProc {
    pid: u32,
    stdin: Mutex<Option<ChildStdin>>,
    pending: Mutex<Pending>,
    next_id: AtomicU64,
    tail: Mutex<VecDeque<u8>>,
    /// Bilerek durduruldu (boşta, kapanış, özellik kapatma): çökme sayılmaz.
    stopping: AtomicBool,
    dead_tx: tokio::sync::watch::Sender<bool>,
    ready_tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    /// Gerçek saat (ms): boşta kapanma için; son istek anı.
    last_used: AtomicU64,
    job: Mutex<Option<orkestra_pty::Job>>,
}

impl HProc {
    fn dead(&self) -> bool {
        *self.dead_tx.borrow()
    }
    fn tail_text(&self) -> String {
        let q = self.tail.lock().unwrap_or_else(|e| e.into_inner());
        let v: Vec<u8> = q.iter().copied().collect();
        String::from_utf8_lossy(&v).trim().to_string()
    }
}

#[derive(Default)]
struct HState {
    proc: Option<Arc<HProc>>,
    /// Beklenmedik ölümlerin saati (`now`), pencere dışındakiler atılır.
    crashes: Vec<u64>,
    /// Çökme haberi: bekleyen istek yokken ölen sürecin ardından ilk istek bunu alır.
    crash_notice: Option<String>,
    /// Oturum → son yazan `pc.*` çağrısının anı.
    writes: HashMap<u32, u64>,
    last_writer: Option<u32>,
    /// Oturum → süren `pc.batch` sayısı.
    batches: HashMap<u32, usize>,
    /// Kullanıcı kontrolü aldı (`hands.user_took_over`).
    user: bool,
}

/// Eller sürecinin çekirdek tarafı. Üç test alanı yalnız sınamada doludur.
#[derive(Default)]
pub struct HandsHub {
    st: Mutex<HState>,
    /// Aynı anda iki istek tek süreç başlatır.
    start_lock: tokio::sync::Mutex<()>,
    /// Sınama: `hands.idle_minutes` yerine milisaniye.
    pub test_idle_ms: Mutex<Option<u64>>,
    /// Sınama: sürece eklenen ortam değişkenleri (sahte arka uç, kayıt dosyası).
    pub test_env: Mutex<Vec<(String, String)>>,
    /// Sınama: `orkestra-hands` yerine koşan program ve bayrakları.
    pub test_command: Mutex<Option<(PathBuf, Vec<String>)>>,
    /// Sınama: saate eklenen milisaniye (20 sn işareti, 10 dk çökme penceresi).
    pub test_clock_ms: AtomicU64,
}

impl HandsHub {
    fn st(&self) -> std::sync::MutexGuard<'_, HState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Sınanabilir saat (ms).
    fn now(&self) -> u64 {
        now_ms() + self.test_clock_ms.load(Ordering::SeqCst)
    }
    /// Çalışan sürecin kimliği (yoksa None).
    pub fn pid(&self) -> Option<u32> {
        self.st().proc.as_ref().filter(|p| !p.dead()).map(|p| p.pid)
    }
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

fn t(core: &Core, tr: &str, en: &str) -> String {
    if core.lang() == orkestra_core::Lang::En { en.to_string() } else { tr.to_string() }
}

// ---------------------------------------------------------------------------------------------
// Süreç
// ---------------------------------------------------------------------------------------------

/// Süreç ölünce (tek yer): bekleyenler hata alır, çökme kaydı tutulur, `hands.changed` yayınlanır.
fn on_exit(core: Option<Arc<Core>>, d: Option<Arc<Daemon>>, p: &Arc<HProc>) {
    let _ = p.dead_tx.send(true);
    let tail = p.tail_text();
    let stopping = p.stopping.load(Ordering::SeqCst);
    let pending: Pending = std::mem::take(&mut *p.pending.lock().unwrap_or_else(|e| e.into_inner()));
    let mut code = "hands_stopped";
    if let Some(d) = &d {
        let mut st = d.hands.st();
        if st.proc.as_ref().is_some_and(|c| Arc::ptr_eq(c, p)) {
            st.proc = None;
        }
        st.user = false;
        if !stopping {
            let now = d.hands.now();
            st.crashes.retain(|c| now.saturating_sub(*c) < CRASH_WINDOW_MS);
            st.crashes.push(now);
            code = if st.crashes.len() >= 2 { "hands_unstable" } else { "hands_crashed" };
            // Bekleyen istek yoksa ilk istek haber alır; kararsız hâlde haber yerine `hands_unstable` gider.
            st.crash_notice = (pending.is_empty() && st.crashes.len() < 2).then(|| tail.clone());
        }
    }
    let lang_core = core.clone();
    for (_, tx) in pending {
        let msg = match (&lang_core, code) {
            (Some(c), "hands_unstable") => unstable_text(c, &tail),
            (Some(c), "hands_crashed") => crashed_text(c, &tail),
            (_, _) => format!("Eller programı kapandı.{}", tail_suffix(&tail)),
        };
        let _ = tx.send(Err(CmdError::new(code, msg)));
    }
    if let Some(c) = core {
        c.emit("hands.changed", json!({ "state": "stopped", "pid": p.pid }));
        if !stopping {
            c.signal("tree.changed", json!({ "cause": "hands.changed" }));
        }
    }
}

fn tail_suffix(tail: &str) -> String {
    if tail.is_empty() { String::new() } else { format!("\nstderr_tail: {tail}") }
}

fn crashed_text(core: &Core, tail: &str) -> String {
    format!(
        "{}{}",
        t(
            core,
            "Eller programı beklenmedik biçimde kapandı. Yazan eylem kendiliğinden tekrarlanmadı; ekranı yeniden okuyup durumu denetleyin, sonra komutu yeniden çağırın (program yeniden başlar).",
            "The hands program closed unexpectedly. The writing action was not repeated by itself; read the screen again to check the state, then call the command again (the program starts again)."
        ),
        tail_suffix(tail)
    )
}

fn unstable_text(core: &Core, tail: &str) -> String {
    format!(
        "{}{}",
        t(
            core,
            "Eller programı 10 dakika içinde ikinci kez kapandı ve yeniden başlatılmayacak. 10 dakika dolunca ya da feature.disable {\"name\": \"hands\"} ve feature.enable {\"name\": \"hands\"} komutlarından sonra yeniden denenir.",
            "The hands program closed a second time within 10 minutes and will not be started again. It can be tried again after 10 minutes or after feature.disable {\"name\": \"hands\"} and feature.enable {\"name\": \"hands\"}."
        ),
        tail_suffix(tail)
    )
}

/// Bilerek durdurma: stdin kapanır, 2 sn sonra kesilir. Süreç gidene dek bekler.
async fn stop_proc(p: &Arc<HProc>) {
    p.stopping.store(true, Ordering::SeqCst);
    drop(p.stdin.lock().unwrap_or_else(|e| e.into_inner()).take());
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
            #[cfg(not(windows))]
            let _ = Command::new("kill").args(["-9", &p.pid.to_string()]).status();
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|d| *d)).await;
}

fn hands_exe(core: &Core, d: &Daemon) -> Result<(PathBuf, Vec<String>), CmdError> {
    if let Some(c) = d.hands.test_command.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Ok(c);
    }
    crate::yerel::sibling_program(&d.local, "orkestra-hands").map(|p| (p, Vec::new())).ok_or_else(|| {
        CmdError::new(
            "hands_missing",
            t(core, "Eller programı (orkestra-hands) çekirdeğin yanında bulunamadı; Orkestra'yı yeniden kurun.", "The hands program (orkestra-hands) is not next to the core; reinstall Orkestra."),
        )
    })
}

/// Satır satır okur: cevap `id` ile bekleyene gider, olay yayınlanır.
fn read_loop(core: Weak<Core>, d: Weak<Daemon>, p: Arc<HProc>, out: impl Read) {
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(ev) = v.get("event").and_then(Value::as_str) {
            if ev == "hands.ready" {
                if let Some(tx) = p.ready_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(());
                }
                continue;
            }
            // `hands.changed` yalnız çekirdeğin kendi olayıdır.
            if !ev.starts_with("hands.") || ev == "hands.changed" {
                continue;
            }
            let data = v.get("data").cloned().unwrap_or(Value::Null);
            if ev == "hands.user_took_over" {
                if let Some(d) = d.upgrade() {
                    d.hands.st().user = true;
                }
            }
            if let Some(c) = core.upgrade() {
                c.emit(ev, data);
                if ev == "hands.user_took_over" {
                    c.signal("tree.changed", json!({ "cause": ev }));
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
            // Sürecin kendi hata cevabı olduğu gibi gider; `stderr_tail` yalnız çökme, zaman aşımı
            // ve açılış hatasında eklenir (ilgisiz stderr çıktısı sıradan hataya karışmasın).
            Err(CmdError::new(e["code"].as_str().unwrap_or("hands_error"), e["message"].as_str().unwrap_or("")))
        };
        let _ = tx.send(res);
    }
}

fn spawn_proc(core: &Arc<Core>, d: &Arc<Daemon>) -> Result<(Arc<HProc>, tokio::sync::oneshot::Receiver<()>), CmdError> {
    let (exe, args) = hands_exe(core, d)?;
    let mut cmd = Command::new(&exe);
    cmd.args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in d.hands.test_env.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        cmd.env(k, v);
    }
    no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| {
        CmdError::new("hands_start_failed", t(core, &format!("Eller programı başlamadı ({}): {e}", exe.display()), &format!("The hands program did not start ({}): {e}", exe.display())))
    })?;
    let pid = child.id();
    let job = orkestra_pty::Job::for_process(pid);
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let p = Arc::new(HProc {
        pid,
        stdin: Mutex::new(child.stdin.take()),
        pending: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(1),
        tail: Mutex::new(VecDeque::with_capacity(TAIL_BYTES)),
        stopping: AtomicBool::new(false),
        dead_tx: tokio::sync::watch::channel(false).0,
        ready_tx: Mutex::new(Some(ready_tx)),
        last_used: AtomicU64::new(now_ms()),
        job: Mutex::new(job),
    });
    // stdout: cevaplar ve olaylar; stderr: son 4 KB (boru dolup süreci kilitlemesin diye hep okunur).
    let stdout = child.stdout.take();
    let (cw, dw) = (Arc::downgrade(core), Arc::downgrade(d));
    let p2 = p.clone();
    let reader = std::thread::spawn(move || {
        if let Some(out) = stdout {
            read_loop(cw, dw, p2, out);
        }
    });
    let stderr = child.stderr.take();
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
    // Bekleyici: süreç bitince okuyucuların son satırlarını boşaltır, sonra `on_exit`.
    let (cw, dw, p4) = (Arc::downgrade(core), Arc::downgrade(d), p.clone());
    std::thread::spawn(move || {
        let _ = child.wait();
        let _ = reader.join();
        let _ = errs.join();
        on_exit(cw.upgrade(), dw.upgrade(), &p4);
    });
    Ok((p, ready_rx))
}

/// Çalışan süreci verir; yoksa (ve `start` doğruysa) başlatır. `start` yanlışsa ve süreç yoksa None.
async fn ensure(core: &Arc<Core>, d: &Arc<Daemon>, start: bool) -> Result<Option<Arc<HProc>>, CmdError> {
    let _g = d.hands.start_lock.lock().await;
    {
        let st = d.hands.st();
        if let Some(p) = st.proc.as_ref().filter(|p| !p.dead() && !p.stopping.load(Ordering::SeqCst)) {
            return Ok(Some(p.clone()));
        }
    }
    if !start {
        return Ok(None);
    }
    {
        let mut st = d.hands.st();
        let now = d.hands.now();
        st.crashes.retain(|c| now.saturating_sub(*c) < CRASH_WINDOW_MS);
        if st.crashes.len() >= 2 {
            return Err(CmdError::new("hands_unstable", unstable_text(core, "")));
        }
        if let Some(tail) = st.crash_notice.take() {
            return Err(CmdError::new("hands_crashed", crashed_text(core, &tail)));
        }
    }
    let (p, ready) = spawn_proc(core, d)?;
    let mut dead = p.dead_tx.subscribe();
    let ok = tokio::select! {
        r = tokio::time::timeout(READY_LIMIT, ready) => matches!(r, Ok(Ok(()))),
        _ = dead.wait_for(|x| *x) => false,
    };
    if !ok {
        let died = p.dead();
        stop_proc(&p).await;
        let tail = p.tail_text();
        d.hands.st().crash_notice = None;
        // Açılışta ölen süreç çökme sayılmaz: bilerek durdurulmuşsa `on_exit` kaydı tutmaz; ölmüşse tutar.
        let msg = if died {
            t(core, "Eller programı açılırken kapandı.", "The hands program closed while starting.")
        } else {
            t(core, "Eller programı 10 sn içinde hazır olmadı ve durduruldu.", "The hands program was not ready in 10 s and was stopped.")
        };
        return Err(CmdError::new("hands_start_failed", format!("{msg}{}", tail_suffix(&tail))));
    }
    d.hands.st().proc = Some(p.clone());
    core.emit("hands.changed", json!({ "state": "running", "pid": p.pid }));
    spawn_idle(core, d, p.clone());
    Ok(Some(p))
}

/// Boşta kapanma: süreç yaşadıkça bir görev; süreç ölünce biter.
fn spawn_idle(core: &Arc<Core>, d: &Arc<Daemon>, p: Arc<HProc>) {
    let (cw, dw) = (Arc::downgrade(core), Arc::downgrade(d));
    tokio::spawn(async move {
        let mut dead = p.dead_tx.subscribe();
        loop {
            let (Some(c), Some(d)) = (cw.upgrade(), dw.upgrade()) else { return };
            let idle = d.hands.test_idle_ms.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(|| c.setting("hands.idle_minutes", None).as_u64().unwrap_or(5) * 60_000);
            drop((c, d));
            let last = p.last_used.load(Ordering::SeqCst);
            let wait = Duration::from_millis((last + idle).saturating_sub(now_ms()).max(1));
            tokio::select! {
                _ = dead.wait_for(|x| *x) => return,
                _ = tokio::time::sleep(wait) => {}
            }
            if now_ms() < p.last_used.load(Ordering::SeqCst) + idle {
                continue;
            }
            // İş süren sürece dokunulmaz.
            if !p.pending.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                p.last_used.store(now_ms(), Ordering::SeqCst);
                continue;
            }
            stop_proc(&p).await;
            return;
        }
    });
}

// ---------------------------------------------------------------------------------------------
// İstek
// ---------------------------------------------------------------------------------------------

/// Süre alanları (ms): komutun kendi beklemesi.
fn own_ms(p: &Value) -> u64 {
    let ms = |k: &str| p.get(k).and_then(Value::as_u64);
    [ms("ms"), ms("duration_ms"), ms("timeout_ms"), p.get("seconds").and_then(Value::as_u64).map(|s| s * 1000), p.get("duration_s").and_then(Value::as_u64).map(|s| s * 1000)]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0)
}

/// Bir isteğin en çok bekleme süresi: bekleme komutları ve toplu iş kendi süresi + 15 sn, öbürleri 120 sn.
fn request_limit(cmd: &str, p: &Value, action_delay_ms: u64) -> Duration {
    let own = match cmd {
        "pc.wait" | "pc.wait_for" => Some(own_ms(p).max(if cmd == "pc.wait_for" { 10_000 } else { 0 })),
        "pc.batch" => {
            let list = p.get("actions").and_then(Value::as_array).cloned().unwrap_or_default();
            let sum: u64 = list
                .iter()
                .map(|a| {
                    let inner = a.get("params").unwrap_or(a);
                    let c = a.get("cmd").or_else(|| a.get("action")).and_then(Value::as_str).unwrap_or("");
                    let base = own_ms(inner);
                    // Bekleme eyleminin süresi yoksa wait_for varsayılanı (10 sn) sayılır.
                    let extra = if c.ends_with("wait_for") { base.max(10_000) } else { base };
                    extra + action_delay_ms
                })
                .sum();
            Some(sum)
        }
        _ => None,
    };
    match own {
        // En az 120 sn: öğe ağacı ya da görüntü içeren gerçek bir toplu iş kısa süreli eylemlerle de uzar.
        Some(ms) => Duration::from_millis(ms.min(600_000) + 15_000).max(REQUEST_LIMIT),
        None => REQUEST_LIMIT,
    }
}

fn settings_json(core: &Core) -> Value {
    let dir = core.home.join("hands-images");
    let _ = std::fs::create_dir_all(&dir);
    let g = |k: &str| core.setting(k, None);
    json!({
        "image_long_edge": g("hands.image_long_edge").as_u64().unwrap_or(1568),
        "takeover": g("hands.takeover").as_str().unwrap_or("fallback"),
        "indicator": g("hands.indicator").as_bool().unwrap_or(true),
        "stop_key": g("hands.stop_key").as_str().unwrap_or("ctrl+alt+pause"),
        "user_move_px": g("hands.user_move_px").as_u64().unwrap_or(40),
        "image_keep_s": g("hands.image_keep_s").as_u64().unwrap_or(3600),
        "idle_minutes": g("hands.idle_minutes").as_u64().unwrap_or(5),
        "action_delay_ms": g("hands.action_delay_ms").as_u64().unwrap_or(0),
        "type_delay_ms": g("hands.type_delay_ms").as_u64().unwrap_or(12),
        "image_dir": dir.display().to_string(),
    })
}

/// Süren toplu işi sayar; düşünce azaltır.
struct BatchGuard {
    d: Arc<Daemon>,
    core: Arc<Core>,
    terminal: u32,
}
impl Drop for BatchGuard {
    fn drop(&mut self) {
        {
            let mut st = self.d.hands.st();
            if let Some(n) = st.batches.get_mut(&self.terminal) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    st.batches.remove(&self.terminal);
                }
            }
        }
        // Arayüz ağacı yalnız `tree.changed` ile yeniden okur: toplu iş bitince işaret kalkar.
        self.core.signal("tree.changed", json!({ "cause": "hands.batch_done" }));
    }
}

fn passive_answer(cmd: &str) -> Value {
    match cmd {
        "pc.release" => json!({ "released": [], "state": "idle", "running": false }),
        _ => json!({ "state": "stopped", "state_text": "program kapalı", "running": false, "user_has_control": false, "actions": 0 }),
    }
}

/// Bir `pc.*` komutunu sürece götürür.
async fn call(ctx: &Ctx, d: &Arc<Daemon>, cmd: &str, p: Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let passive = cmd == "pc.status" || cmd == "pc.release";
    // Sessiz kip: yerel motorla aynı denetim (`quiet` açık ve listedeki program çalışıyor).
    if !passive {
        let q = crate::commands::quiet_programs_running(core);
        if !q.is_empty() {
            return Err(CmdError::new(
                "quiet_mode",
                t(core, &format!("Sessiz kip açık ve {} çalışıyor: eller çalıştırılmadı.", q.join(", ")), &format!("Quiet mode is on and {} runs: the hands did not run.", q.join(", "))),
            ));
        }
    }
    let Some(proc) = ensure(core, d, !passive).await? else {
        return Ok(passive_answer(cmd));
    };
    let writes = core.registry.get(cmd).is_some_and(|s| s.permission != orkestra_core::Permission::Read);
    let terminal = ctx.actor.terminal();
    let mut _guard = None;
    if writes {
        if let Some(tid) = terminal {
            let mut st = d.hands.st();
            let now = d.hands.now();
            let new_mark = st.writes.get(&tid).is_none_or(|t0| now.saturating_sub(*t0) > USING_MS);
            st.writes.insert(tid, now);
            st.last_writer = Some(tid);
            if cmd == "pc.batch" {
                *st.batches.entry(tid).or_insert(0) += 1;
                _guard = Some(BatchGuard { d: d.clone(), core: core.clone(), terminal: tid });
            }
            drop(st);
            if new_mark {
                core.signal("tree.changed", json!({ "cause": "hands.used" }));
                // İşaret 20 sn sonra kalkar ama ağaç kendiliğinden yenilenmez: bir kez uyanan görev
                // (eller kullanılmıyorsa hiçbir zamanlayıcı yoktur).
                let cw = Arc::downgrade(core);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(USING_MS + 500)).await;
                    if let Some(c) = cw.upgrade() {
                        c.signal("tree.changed", json!({ "cause": "hands.mark_ended" }));
                    }
                });
            }
        }
    }
    if !passive {
        proc.last_used.store(now_ms(), Ordering::SeqCst);
    }
    let settings = settings_json(core);
    let delay = settings["action_delay_ms"].as_u64().unwrap_or(0);
    let limit = request_limit(cmd, &p, delay);
    let id = proc.next_id.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = tokio::sync::oneshot::channel();
    proc.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
    let line = json!({ "id": id, "cmd": cmd, "params": p, "settings": settings }).to_string();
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
        // Süreç gitmiş: bekleyen kayıt `on_exit` tarafından cevaplanır ya da hiç gelmez.
        let mut dead = proc.dead_tx.subscribe();
        let _ = tokio::time::timeout(Duration::from_secs(5), dead.wait_for(|x| *x)).await;
        if let Some(tx) = proc.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
            drop(tx);
            let tail = proc.tail_text();
            return Err(CmdError::new("hands_crashed", crashed_text(core, &tail)));
        }
    }
    let res = match tokio::time::timeout(limit, rx).await {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => Err(CmdError::new("hands_crashed", crashed_text(core, &proc.tail_text()))),
        Err(_) => {
            proc.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            Err(CmdError::new(
                "hands_timeout",
                t(core, &format!("Eller {} sn içinde cevap vermedi ({cmd}).", limit.as_secs()), &format!("The hands did not answer in {} s ({cmd}).", limit.as_secs())),
            ))
        }
    };
    if cmd == "pc.status" {
        if let Ok(v) = &res {
            if v["state"] != "user" {
                d.hands.st().user = false;
            }
        }
    }
    res
}

// ---------------------------------------------------------------------------------------------
// Ağaç işareti, durdurma, kayıt
// ---------------------------------------------------------------------------------------------

/// Ağaç düğümünün `hands` alanı: `using`, `user` ya da None (alan yazılmaz).
pub fn tree_mark(core: &Core, d: &Daemon, terminal: u32) -> Option<&'static str> {
    if !core.feature_on("hands") {
        return None;
    }
    let st = d.hands.st();
    if st.user && st.last_writer == Some(terminal) {
        return Some("user");
    }
    let now = d.hands.now();
    let recent = st.writes.get(&terminal).is_some_and(|t0| now.saturating_sub(*t0) <= USING_MS);
    let batch = st.batches.get(&terminal).is_some_and(|n| *n > 0);
    (recent || batch).then_some("using")
}

/// Eller sürecini durdurur (özellik kapanışı, çekirdek kapanışı). Çökme kayıtları da silinir:
/// özellik kapatılıp açılınca `hands_unstable` biter.
pub async fn stop(d: &Daemon) -> bool {
    let p = {
        let mut st = d.hands.st();
        st.crashes.clear();
        st.crash_notice = None;
        st.user = false;
        st.writes.clear();
        st.last_writer = None;
        st.proc.clone()
    };
    match p.filter(|p| !p.dead()) {
        Some(p) => {
            stop_proc(&p).await;
            true
        }
        None => false,
    }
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

/// Defterdeki her `pc.*` komutuna işleyici bağlar (defterde olmayan kimlik bağlanmaz).
pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    HUBS.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(&d));
    let ids: Vec<String> = b.registry().ids().filter(|id| id.starts_with("pc.")).cloned().collect();
    for id in ids {
        let dd = d.clone();
        let cmd = id.clone();
        b.handler(&id, move |ctx, p| {
            let (d, cmd) = (dd.clone(), cmd.clone());
            async move { call(&ctx, &d, &cmd, p).await }
        });
    }
}
