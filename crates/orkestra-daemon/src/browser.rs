//! Tarayıcı kolu (INT-008): `orkestra-browser` sürecinin yaşam döngüsü. Çekirdek CDP konuşmaz;
//! her `browser.*` komutu satır satır JSON olarak ayrı sürece gider. Kalıp `eller.rs` ile aynıdır
//! (MIMARI §16.1a); bu dosya onun tarayıcı uyarlamasıdır.
//!
//! Bağlayıcı kurallar:
//! - Özellik kapalıyken hiçbir süreç, görev ve zamanlayıcı yoktur (kapalıyken defter zaten
//!   `feature_off` verir). Süreç ilk istekte başlar; `browser.status`, `browser.close` ve
//!   `browser._page_url` süreç yokken süreci BAŞLATMAZ.
//! - Boşta `browser.idle_minutes` dolunca süreç kapanır (stdin kapanır, 2 sn sonra kesilir).
//! - Çökme: bekleyen istekler `browser_crashed` alır ve yazan eylem kendiliğinden tekrarlanmaz;
//!   10 dakikada en çok bir çökme payı vardır, ikinci çökme `browser_unstable` verir.
//! - `browser.close` cevaplandıktan sonra çekirdek süreci de durdurur (artık süreç kalmaz).
//! - Ağaç işareti: oturum düğümünde `"browser": "using"` (son 20 sn içinde yazan bir `browser.*`
//!   komutu ya da süren toplu iş) ve `"browser_last": "<komut> <kısa özet>"`. Başka durumda ve
//!   özellik kapalıyken alanlar hiç yazılmaz. Özet değer taşımaz (çerez, depolama, yazılan metin yok).
//! - İzin (MIMARI 5a): genel kural çekirdekte (`Core::check_permission`). Burada yalnız ayarla
//!   belirlenen ödeme sayfası kuralı ve batch içindeki kısıtlı klasör yolları işlenir.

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

const TAIL_BYTES: usize = 4096;
const REQUEST_LIMIT: Duration = Duration::from_secs(120);
const READY_LIMIT: Duration = Duration::from_secs(10);
const CRASH_WINDOW_MS: u64 = 10 * 60_000;
/// Ağaçta "kullanıyor" işaretinin süresi.
const USING_MS: u64 = 20_000;
/// Ödeme sayfası denetimi gereken yazan komutlar (adı `browser.` önekiyle).
const PAY_CMDS: &[&str] = &["click", "fill", "type", "key", "select", "drag", "hover"];
/// Ayar boş ya da bozuksa kullanılan ödeme deseni (settings.toml varsayılanı ile aynı).
const DEFAULT_PAYMENT: &str = "checkout|payment|odeme|billing|kasse|bezahlen";

type Pending = HashMap<u64, tokio::sync::oneshot::Sender<Result<Value, CmdError>>>;

struct BProc {
    pid: u32,
    stdin: Mutex<Option<ChildStdin>>,
    pending: Mutex<Pending>,
    next_id: AtomicU64,
    tail: Mutex<VecDeque<u8>>,
    /// Bilerek durduruldu (boşta, kapanış, özellik kapatma, browser.close): çökme sayılmaz.
    stopping: AtomicBool,
    dead_tx: tokio::sync::watch::Sender<bool>,
    ready_tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    last_used: AtomicU64,
    job: Mutex<Option<orkestra_pty::Job>>,
}

impl BProc {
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
struct BState {
    proc: Option<Arc<BProc>>,
    crashes: Vec<u64>,
    crash_notice: Option<String>,
    /// Oturum → son yazan `browser.*` çağrısının anı.
    writes: HashMap<u32, u64>,
    /// Oturum → son yazan eylemin satırı (`<komut> <kısa özet>`).
    last: HashMap<u32, String>,
    /// Oturum → süren `browser.batch` sayısı.
    batches: HashMap<u32, usize>,
    /// Sınama için: son istek yazan (ağaçta kısa ömürlü) ve toplam yazan eylem sayısı.
    actions: u64,
}

/// Tarayıcı sürecinin çekirdek tarafı. Dört test alanı yalnız sınamada doludur.
#[derive(Default)]
pub struct BrowserHub {
    st: Mutex<BState>,
    start_lock: tokio::sync::Mutex<()>,
    /// Sınama: `browser.idle_minutes` yerine milisaniye.
    pub test_idle_ms: Mutex<Option<u64>>,
    /// Sınama: sürece eklenen ortam değişkenleri.
    pub test_env: Mutex<Vec<(String, String)>>,
    /// Sınama: `orkestra-browser` yerine koşan program ve bayrakları.
    pub test_command: Mutex<Option<(PathBuf, Vec<String>)>>,
    /// Sınama: saate eklenen milisaniye (20 sn işareti, 10 dk çökme penceresi).
    pub test_clock_ms: AtomicU64,
    /// `web.*` kullanımı (kusur 2): tarayıcı kapalıysa penceresiz açılır, son kullanan bırakınca kendi açtığı kapanır.
    hidden: tokio::sync::Mutex<HiddenUse>,
}

#[derive(Default)]
struct HiddenUse {
    users: usize,
    /// Tarayıcıyı bu kullanım açtı (kullanıcının açtığı tarayıcı kapatılmaz).
    opened: bool,
}

/// `web.fetch render` ve tarayıcıyla arama için: tarayıcı kapalıysa penceresiz açar. Dönen bekçi iş bitince
/// [`HiddenGuard::release`] ile bırakılır; çağrı yarıda düşerse (istemci koptu, süre doldu) bekçinin düşmesi bırakmayı
/// kendisi başlatır. Yoksa sayaç kalır, tarayıcı kapanmaz ve sonraki çağrılar açık sanıp `not_open` alır.
pub async fn hidden_acquire(core: &Arc<Core>, d: &Arc<Daemon>) -> Result<HiddenGuard, CmdError> {
    let sys = orkestra_core::Actor::system();
    let door = orkestra_core::Door::Internal;
    let mut g = d.browser.hidden.lock().await;
    // Süreç yoksa `browser.status` süreci başlatmaz ve `open` alanı taşımaz: kapalı sayılır.
    let need_open = !(g.users > 0 && g.opened) && core.invoke("browser.status", json!({}), &sys, door).await?["open"] != true;
    // Sayaç açmadan ÖNCE artar ve bekçi kurulur: açma sırasında düşen çağrı da bırakır (açılan tarayıcı kapanır).
    g.users += 1;
    let guard = HiddenGuard { core: core.clone(), d: d.clone(), armed: true };
    if need_open {
        g.opened = true;
        core.invoke("browser.open", json!({ "headless": true }), &sys, door).await?;
    }
    Ok(guard)
}

/// [`hidden_acquire`] bekçisi.
pub struct HiddenGuard {
    core: Arc<Core>,
    d: Arc<Daemon>,
    armed: bool,
}

impl HiddenGuard {
    /// Son kullanan bırakınca, tarayıcıyı bu kullanım açtıysa kapatır (süreç de durur).
    pub async fn release(mut self) {
        self.armed = false;
        hidden_release(&self.core, &self.d).await;
    }
}

impl Drop for HiddenGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let (core, d) = (self.core.clone(), self.d.clone());
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            h.spawn(async move { hidden_release(&core, &d).await });
        }
    }
}

async fn hidden_release(core: &Arc<Core>, d: &Daemon) {
    let mut g = d.browser.hidden.lock().await;
    g.users = g.users.saturating_sub(1);
    if g.users == 0 && g.opened {
        g.opened = false;
        let _ = core.invoke("browser.close", json!({}), &orkestra_core::Actor::system(), orkestra_core::Door::Internal).await;
    }
}

impl BrowserHub {
    fn st(&self) -> std::sync::MutexGuard<'_, BState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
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

fn on_exit(core: Option<Arc<Core>>, d: Option<Arc<Daemon>>, p: &Arc<BProc>) {
    let _ = p.dead_tx.send(true);
    let tail = p.tail_text();
    let stopping = p.stopping.load(Ordering::SeqCst);
    let pending: Pending = std::mem::take(&mut *p.pending.lock().unwrap_or_else(|e| e.into_inner()));
    let mut code = "browser_stopped";
    if let Some(d) = &d {
        let mut st = d.browser.st();
        if st.proc.as_ref().is_some_and(|c| Arc::ptr_eq(c, p)) {
            st.proc = None;
        }
        if !stopping {
            let now = d.browser.now();
            st.crashes.retain(|c| now.saturating_sub(*c) < CRASH_WINDOW_MS);
            st.crashes.push(now);
            code = if st.crashes.len() >= 2 { "browser_unstable" } else { "browser_crashed" };
            st.crash_notice = (pending.is_empty() && st.crashes.len() < 2).then(|| tail.clone());
        }
    }
    for (_, tx) in pending {
        let msg = match (&core, code) {
            (Some(c), "browser_unstable") => unstable_text(c, &tail),
            (Some(c), "browser_crashed") => crashed_text(c, &tail),
            (_, _) => format!("Tarayıcı programı kapandı.{}", tail_suffix(&tail)),
        };
        let _ = tx.send(Err(CmdError::new(code, msg)));
    }
    if let Some(c) = core {
        c.emit("browser.changed", json!({ "state": "stopped", "pid": p.pid }));
        if !stopping {
            c.signal("tree.changed", json!({ "cause": "browser.changed" }));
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
            "Tarayıcı programı beklenmedik biçimde kapandı. Yazan eylem kendiliğinden tekrarlanmadı; sayfayı yeniden okuyup durumu denetleyin, sonra komutu yeniden çağırın (program yeniden başlar).",
            "The browser program closed unexpectedly. The writing action was not repeated by itself; read the page again to check the state, then call the command again (the program starts again)."
        ),
        tail_suffix(tail)
    )
}

fn unstable_text(core: &Core, tail: &str) -> String {
    format!(
        "{}{}",
        t(
            core,
            "Tarayıcı programı 10 dakika içinde ikinci kez kapandı ve yeniden başlatılmayacak. 10 dakika dolunca ya da feature.disable {\"name\": \"browser\"} ve feature.enable {\"name\": \"browser\"} komutlarından sonra yeniden denenir.",
            "The browser program closed a second time within 10 minutes and will not be started again. It can be tried again after 10 minutes or after feature.disable {\"name\": \"browser\"} and feature.enable {\"name\": \"browser\"}."
        ),
        tail_suffix(tail)
    )
}

async fn stop_proc(p: &Arc<BProc>) {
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

fn browser_exe(core: &Core, d: &Daemon) -> Result<(PathBuf, Vec<String>), CmdError> {
    if let Some(c) = d.browser.test_command.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Ok(c);
    }
    crate::yerel::sibling_program(&d.local, "orkestra-browser").map(|p| (p, Vec::new())).ok_or_else(|| {
        CmdError::new(
            "browser_missing",
            t(core, "Tarayıcı programı (orkestra-browser) çekirdeğin yanında bulunamadı; Orkestra'yı yeniden kurun.", "The browser program (orkestra-browser) is not next to the core; reinstall Orkestra."),
        )
    })
}

fn read_loop(core: Weak<Core>, p: Arc<BProc>, out: impl Read) {
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(ev) = v.get("event").and_then(Value::as_str) {
            if ev == "browser.ready" {
                if let Some(tx) = p.ready_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(());
                }
                continue;
            }
            // `browser.changed` ve `browser.action` çekirdeğin kendi olaylarıdır.
            if !ev.starts_with("browser.") || ev == "browser.changed" || ev == "browser.action" {
                continue;
            }
            let data = v.get("data").cloned().unwrap_or(Value::Null);
            if let Some(c) = core.upgrade() {
                c.emit(ev, data);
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
            Err(CmdError::new(e["code"].as_str().unwrap_or("browser_error"), e["message"].as_str().unwrap_or("")))
        };
        let _ = tx.send(res);
    }
}

fn spawn_proc(core: &Arc<Core>, d: &Arc<Daemon>) -> Result<(Arc<BProc>, tokio::sync::oneshot::Receiver<()>), CmdError> {
    let (exe, args) = browser_exe(core, d)?;
    let mut cmd = Command::new(&exe);
    cmd.args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in d.browser.test_env.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        cmd.env(k, v);
    }
    no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| {
        CmdError::new("browser_start_failed", t(core, &format!("Tarayıcı programı başlamadı ({}): {e}", exe.display()), &format!("The browser program did not start ({}): {e}", exe.display())))
    })?;
    let pid = child.id();
    let job = orkestra_pty::Job::for_process(pid);
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let p = Arc::new(BProc {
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
    let stdout = child.stdout.take();
    let cw = Arc::downgrade(core);
    let p2 = p.clone();
    let reader = std::thread::spawn(move || {
        if let Some(out) = stdout {
            read_loop(cw, p2, out);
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
    let (cw, dw, p4) = (Arc::downgrade(core), Arc::downgrade(d), p.clone());
    std::thread::spawn(move || {
        let _ = child.wait();
        let _ = reader.join();
        let _ = errs.join();
        on_exit(cw.upgrade(), dw.upgrade(), &p4);
    });
    Ok((p, ready_rx))
}

/// Çalışan süreci verir; yoksa (ve `start` doğruysa) başlatır.
async fn ensure(core: &Arc<Core>, d: &Arc<Daemon>, start: bool) -> Result<Option<Arc<BProc>>, CmdError> {
    let _g = d.browser.start_lock.lock().await;
    {
        let st = d.browser.st();
        if let Some(p) = st.proc.as_ref().filter(|p| !p.dead() && !p.stopping.load(Ordering::SeqCst)) {
            return Ok(Some(p.clone()));
        }
    }
    if !start {
        return Ok(None);
    }
    {
        let mut st = d.browser.st();
        let now = d.browser.now();
        st.crashes.retain(|c| now.saturating_sub(*c) < CRASH_WINDOW_MS);
        if st.crashes.len() >= 2 {
            return Err(CmdError::new("browser_unstable", unstable_text(core, "")));
        }
        if let Some(tail) = st.crash_notice.take() {
            return Err(CmdError::new("browser_crashed", crashed_text(core, &tail)));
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
        d.browser.st().crash_notice = None;
        let msg = if died {
            t(core, "Tarayıcı programı açılırken kapandı.", "The browser program closed while starting.")
        } else {
            t(core, "Tarayıcı programı 10 sn içinde hazır olmadı ve durduruldu.", "The browser program was not ready in 10 s and was stopped.")
        };
        return Err(CmdError::new("browser_start_failed", format!("{msg}{}", tail_suffix(&tail))));
    }
    d.browser.st().proc = Some(p.clone());
    core.emit("browser.changed", json!({ "state": "running", "pid": p.pid }));
    spawn_idle(core, d, p.clone());
    Ok(Some(p))
}

/// Boşta kapanma: süreç yaşadıkça bir görev; süreç ölünce biter.
fn spawn_idle(core: &Arc<Core>, d: &Arc<Daemon>, p: Arc<BProc>) {
    let (cw, dw) = (Arc::downgrade(core), Arc::downgrade(d));
    tokio::spawn(async move {
        let mut dead = p.dead_tx.subscribe();
        loop {
            let (Some(c), Some(d)) = (cw.upgrade(), dw.upgrade()) else { return };
            let idle = d.browser.test_idle_ms.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(|| c.setting("browser.idle_minutes", None).as_u64().unwrap_or(10) * 60_000);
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

fn own_ms(p: &Value) -> u64 {
    let ms = |k: &str| p.get(k).and_then(Value::as_u64);
    [ms("ms"), ms("duration_ms"), ms("timeout_ms")].into_iter().flatten().max().unwrap_or(0)
}

/// Bir isteğin en çok bekleme süresi: bekleme, gezinme ve toplu iş kendi süresi + 15 sn, öbürleri 120 sn.
fn request_limit(cmd: &str, p: &Value) -> Duration {
    let long = |c: &str| matches!(c, "browser.wait_for" | "browser.download.wait" | "browser.navigate" | "browser.tab.new" | "browser.open");
    let own = match cmd {
        c if long(c) => Some(own_ms(p).max(10_000)),
        "browser.batch" => {
            let list = p.get("actions").and_then(Value::as_array).cloned().unwrap_or_default();
            let sum: u64 = list
                .iter()
                .map(|a| {
                    let inner = a.get("params").unwrap_or(a);
                    let name = a.get("cmd").or_else(|| a.get("action")).and_then(Value::as_str).unwrap_or("");
                    let full = if name.starts_with("browser.") { name.to_string() } else { format!("browser.{name}") };
                    if long(&full) { own_ms(inner).max(10_000) } else { own_ms(inner) }
                })
                .sum();
            Some(sum)
        }
        _ => None,
    };
    match own {
        Some(ms) => Duration::from_millis(ms.min(600_000) + 15_000).max(REQUEST_LIMIT),
        None => REQUEST_LIMIT,
    }
}

fn settings_json(core: &Core) -> Value {
    let image_dir = core.home.join("browser-images");
    let profile_dir = core.home.join("browser-profile");
    let _ = std::fs::create_dir_all(&image_dir);
    let g = |k: &str| core.setting(k, None);
    let dl = g("browser.download_dir").as_str().unwrap_or("").trim().to_string();
    let download_dir = if dl.is_empty() { core.home.join("downloads") } else { PathBuf::from(dl) };
    json!({
        "program": g("browser.program").as_str().unwrap_or("auto"),
        "profile": g("browser.profile").as_str().unwrap_or("orkestra"),
        "headless": g("browser.headless").as_bool().unwrap_or(false),
        "download_dir": download_dir.display().to_string(),
        "payment_pattern": payment_pattern(core),
        "image_long_edge": g("browser.image_long_edge").as_u64().unwrap_or(1568),
        "image_keep_s": g("browser.image_keep_s").as_u64().unwrap_or(3600),
        "idle_minutes": g("browser.idle_minutes").as_u64().unwrap_or(10),
        "image_dir": image_dir.display().to_string(),
        "profile_dir": profile_dir.display().to_string(),
        "orkestra_home": core.home.display().to_string(),
    })
}

fn payment_pattern(core: &Core) -> String {
    let p = core.setting("browser.payment_pattern", None).as_str().unwrap_or("").trim().to_string();
    if p.is_empty() { DEFAULT_PAYMENT.to_string() } else { p }
}

fn full_name(name: &str) -> String {
    if name.starts_with("browser.") { name.to_string() } else { format!("browser.{name}") }
}

/// `browser.batch` eylemleri: (tam komut kimliği, parametreler).
fn batch_actions(p: &Value) -> Vec<(String, Value)> {
    p.get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let obj = a.as_object()?;
            let name = obj.get("cmd").or_else(|| obj.get("action")).and_then(Value::as_str)?;
            let inner = obj.get("params").cloned().unwrap_or_else(|| Value::Object(obj.iter().filter(|(k, _)| k.as_str() != "cmd" && k.as_str() != "action").map(|(k, v)| (k.clone(), v.clone())).collect()));
            Some((full_name(name), inner))
        })
        .collect()
}

fn is_pay_cmd(cmd: &str) -> bool {
    cmd.strip_prefix("browser.").is_some_and(|n| PAY_CMDS.contains(&n))
}

/// Sayfa adresinden sorgu ve parça atılır (kart ve günlükte anahtar kalmasın).
fn short_url(u: &str) -> String {
    u.split(['?', '#']).next().unwrap_or("").chars().take(200).collect()
}

/// Eylemin kısa özeti: değer taşımaz (yazılan metin, çerez, depolama, CDP parametresi yok).
fn summarize(cmd: &str, p: &Value) -> String {
    let s = |k: &str| p.get(k).and_then(Value::as_str).filter(|v| !v.is_empty());
    let n = |k: &str| p.get(k).and_then(Value::as_array).map(Vec::len);
    let target = || {
        s("ref").map(|r| format!("ref {r}")).or_else(|| s("selector").map(|v| format!("seçici {}", v.chars().take(40).collect::<String>()))).or_else(|| match (p.get("x").and_then(Value::as_i64), p.get("y").and_then(Value::as_i64)) {
            (Some(x), Some(y)) => Some(format!("{x},{y}")),
            _ => None,
        })
    };
    let detail = match cmd.strip_prefix("browser.").unwrap_or(cmd) {
        "open" | "navigate" | "tab.new" => s("url").map(short_url),
        "click" | "hover" | "select" | "scroll" | "upload" => target(),
        "type" => Some(format!("{} karakter", s("text").map(|t| t.chars().count()).unwrap_or(0))),
        "fill" => Some(format!("{} alan", n("fields").unwrap_or(1))),
        "key" => s("key").map(str::to_string),
        "batch" => Some(format!("{} eylem", n("actions").unwrap_or(0))),
        "tab.select" | "tab.close" => s("tab").map(str::to_string),
        "wait_for" | "eval" | "cdp" | "cookies.set" | "cookies.delete" | "storage.set" | "network.route" | "network.block" => None,
        _ => None,
    };
    match detail {
        Some(d) if !d.is_empty() => format!("{cmd} {d}"),
        _ => cmd.to_string(),
    }
}

fn passive_answer(cmd: &str) -> Value {
    match cmd {
        "browser.close" => json!({ "closed": false, "text": "program kapalı" }),
        "browser._page_url" => json!({ "url": "" }),
        _ => json!({ "running": false, "browser_open": false, "state": "stopped", "tabs": 0, "url": "", "actions": 0, "text": "program kapalı" }),
    }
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
            let mut st = self.d.browser.st();
            if let Some(n) = st.batches.get_mut(&self.terminal) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    st.batches.remove(&self.terminal);
                }
            }
        }
        self.core.signal("tree.changed", json!({ "cause": "browser.batch_done" }));
    }
}

/// Ham istek: sürece yazar ve cevabı bekler. İzin ve işaret işi `call`'dadır.
async fn raw(core: &Arc<Core>, proc: &Arc<BProc>, cmd: &str, p: &Value, touch: bool) -> Result<Value, CmdError> {
    if touch {
        proc.last_used.store(now_ms(), Ordering::SeqCst);
    }
    let settings = settings_json(core);
    let limit = request_limit(cmd, p);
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
        let mut dead = proc.dead_tx.subscribe();
        let _ = tokio::time::timeout(Duration::from_secs(5), dead.wait_for(|x| *x)).await;
        if let Some(tx) = proc.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
            drop(tx);
            return Err(CmdError::new("browser_crashed", crashed_text(core, &proc.tail_text())));
        }
    }
    match tokio::time::timeout(limit, rx).await {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => Err(CmdError::new("browser_crashed", crashed_text(core, &proc.tail_text()))),
        Err(_) => {
            proc.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            Err(CmdError::new(
                "browser_timeout",
                t(core, &format!("Tarayıcı {} sn içinde cevap vermedi ({cmd}).", limit.as_secs()), &format!("The browser did not answer in {} s ({cmd}).", limit.as_secs())),
            ))
        }
    }
}

/// Ajan çağrısında ödeme sayfası ve batch içindeki kısıtlı klasör denetimi. `Err` = reddedildi.
async fn extra_checks(ctx: &Ctx, d: &Arc<Daemon>, cmd: &str, p: &Value) -> Result<(), CmdError> {
    let core = &ctx.core;
    if !ctx.actor.is_agent() {
        return Ok(());
    }
    let actions = if cmd == "browser.batch" { batch_actions(p) } else { Vec::new() };
    // (1) Kısıtlı klasör: çekirdek üst düzey `format = "path"` alanlarını zaten denetler; burada
    // batch içindeki yollar ve yolu verilmemiş `browser.pdf` (indirme klasörü) bakılır. Tek kart.
    let rules = core.restricted_rules();
    if !rules.is_empty() {
        let mut paths: Vec<String> = Vec::new();
        for (c, ip) in &actions {
            match c.as_str() {
                "browser.upload" => paths.extend(ip.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string)),
                "browser.pdf" => paths.push(ip.get("path").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| settings_json(core)["download_dir"].as_str().unwrap_or("").to_string())),
                _ => {}
            }
        }
        if cmd == "browser.pdf" && p.get("path").and_then(Value::as_str).is_none_or(str::is_empty) {
            paths.push(settings_json(core)["download_dir"].as_str().unwrap_or("").to_string());
        }
        paths.retain(|x| !x.trim().is_empty());
        if !paths.is_empty() {
            let (r2, p2) = (rules, paths);
            let hits = tokio::task::spawn_blocking(move || orkestra_core::restricted_hits(&r2, &p2, None)).await.unwrap_or_default();
            if !hits.is_empty() {
                core.request_approval(cmd, p, &ctx.actor).await?;
            }
        }
    }
    // (2) Ödeme sayfası: yalnız `kritik` ve `program` seviyesinde (`sorar`da çekirdek zaten sorar,
    // `tam`da hiçbir şey sorulmaz).
    let pays = is_pay_cmd(cmd) || actions.iter().any(|(c, _)| is_pay_cmd(c));
    if !pays {
        return Ok(());
    }
    let level = core.control_level(None, ctx.actor.terminal());
    if !matches!(level.as_str(), "kritik" | "program") {
        return Ok(());
    }
    // Süreç yoksa sayfa da yoktur: sorulacak bir şey yok, süreç başlatılmaz.
    let Some(proc) = ensure(core, d, false).await? else { return Ok(()) };
    let url = match raw(core, &proc, "browser._page_url", &json!({}), false).await {
        Ok(v) => v["url"].as_str().unwrap_or("").to_string(),
        Err(_) => return Ok(()),
    };
    if url.is_empty() {
        return Ok(());
    }
    let pat = payment_pattern(core);
    let re = regex::RegexBuilder::new(&pat).case_insensitive(true).build().or_else(|_| regex::RegexBuilder::new(DEFAULT_PAYMENT).case_insensitive(true).build());
    let Ok(re) = re else { return Ok(()) };
    if !re.is_match(&url) {
        return Ok(());
    }
    // Kategori kapalıysa `critical_check` None verir: sorulmaz.
    let Some(hit) = core.critical_check("screen", &format!("{cmd} {{\"_pay\":true}}")) else { return Ok(()) };
    let mut card = p.clone();
    if let Some(o) = card.as_object_mut() {
        o.insert("_critical".into(), core.critical_mark(&hit));
        o.insert("_page".into(), json!(short_url(&url)));
    }
    core.request_approval(cmd, &card, &ctx.actor).await
}

/// Bir `browser.*` komutunu sürece götürür.
async fn call(ctx: &Ctx, d: &Arc<Daemon>, cmd: &str, p: Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let passive = matches!(cmd, "browser.status" | "browser.close" | "browser._page_url");
    if !passive {
        let q = crate::commands::quiet_programs_running(core);
        if !q.is_empty() {
            return Err(CmdError::new(
                "quiet_mode",
                t(core, &format!("Sessiz kip açık ve {} çalışıyor: tarayıcı çalıştırılmadı.", q.join(", ")), &format!("Quiet mode is on and {} runs: the browser did not run.", q.join(", "))),
            ));
        }
    }
    if !passive {
        extra_checks(ctx, d, cmd, &p).await?;
    }
    let Some(proc) = ensure(core, d, !passive).await? else {
        return Ok(passive_answer(cmd));
    };
    let writes = core.registry.get(cmd).is_some_and(|s| s.permission != orkestra_core::Permission::Read);
    let terminal = ctx.actor.terminal();
    let mut _guard = None;
    if writes {
        let line = summarize(cmd, &p);
        let mut new_mark = false;
        if let Some(tid) = terminal {
            let mut st = d.browser.st();
            let now = d.browser.now();
            new_mark = st.writes.get(&tid).is_none_or(|t0| now.saturating_sub(*t0) > USING_MS);
            st.writes.insert(tid, now);
            st.last.insert(tid, line.clone());
            if cmd == "browser.batch" {
                *st.batches.entry(tid).or_insert(0) += 1;
                _guard = Some(BatchGuard { d: d.clone(), core: core.clone(), terminal: tid });
            }
        }
        d.browser.st().actions += 1;
        core.emit("browser.action", json!({ "cmd": cmd, "summary": line, "actor": ctx.actor.as_str() }));
        if new_mark {
            core.signal("tree.changed", json!({ "cause": "browser.used" }));
            let cw = Arc::downgrade(core);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(USING_MS + 500)).await;
                if let Some(c) = cw.upgrade() {
                    c.signal("tree.changed", json!({ "cause": "browser.mark_ended" }));
                }
            });
        }
    }
    let res = raw(core, &proc, cmd, &p, !passive).await;
    // `browser.close`: program tarayıcıyı kapattı; çekirdek süreci de durdurur (artık süreç kalmaz).
    if cmd == "browser.close" && res.is_ok() {
        stop_proc(&proc).await;
    }
    res
}

// ---------------------------------------------------------------------------------------------
// Ağaç işareti, durdurma, kayıt
// ---------------------------------------------------------------------------------------------

/// Ağaç düğümünün tarayıcı işareti: oturum son 20 sn içinde yazan bir `browser.*` komutu çağırdıysa
/// ya da toplu işi sürüyorsa `Some(son eylem satırı)` (satır yoksa boş), başka durumda None.
pub fn tree_mark(core: &Core, d: &Daemon, terminal: u32) -> Option<String> {
    if !core.feature_on("browser") {
        return None;
    }
    let st = d.browser.st();
    let now = d.browser.now();
    let recent = st.writes.get(&terminal).is_some_and(|t0| now.saturating_sub(*t0) <= USING_MS);
    let batch = st.batches.get(&terminal).is_some_and(|n| *n > 0);
    (recent || batch).then(|| st.last.get(&terminal).cloned().unwrap_or_default())
}

/// Tarayıcı sürecini durdurur (özellik kapanışı, çekirdek kapanışı). Çökme kayıtları da silinir.
pub async fn stop(d: &Daemon) -> bool {
    let p = {
        let mut st = d.browser.st();
        st.crashes.clear();
        st.crash_notice = None;
        st.writes.clear();
        st.last.clear();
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

/// Defterdeki her `browser.*` komutuna işleyici bağlar.
pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    HUBS.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(&d));
    let ids: Vec<String> = b.registry().ids().filter(|id| id.starts_with("browser.")).cloned().collect();
    for id in ids {
        let dd = d.clone();
        let cmd = id.clone();
        b.handler(&id, move |ctx, p| {
            let (d, cmd) = (dd.clone(), cmd.clone());
            async move { call(&ctx, &d, &cmd, p).await }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_never_carries_a_value() {
        assert_eq!(summarize("browser.type", &json!({"text": "gizli parola"})), "browser.type 12 karakter");
        assert_eq!(summarize("browser.cookies.set", &json!({"name": "a", "value": "gizli"})), "browser.cookies.set");
        assert_eq!(summarize("browser.fill", &json!({"fields": [{"ref": "e1", "value": "x"}, {"ref": "e2", "value": "y"}]})), "browser.fill 2 alan");
        assert_eq!(summarize("browser.navigate", &json!({"url": "https://example.com/a?token=abc#x"})), "browser.navigate https://example.com/a");
        assert_eq!(summarize("browser.click", &json!({"ref": "e12"})), "browser.click ref e12");
    }

    #[test]
    fn batch_actions_accept_both_forms() {
        let p = json!({"actions": [{"cmd": "browser.click", "params": {"ref": "e1"}}, {"action": "type", "text": "a"}]});
        let a = batch_actions(&p);
        assert_eq!(a[0].0, "browser.click");
        assert_eq!(a[0].1["ref"], "e1");
        assert_eq!(a[1].0, "browser.type");
        assert_eq!(a[1].1["text"], "a");
        assert!(is_pay_cmd("browser.fill") && !is_pay_cmd("browser.scroll") && !is_pay_cmd("pc.click"));
    }
}
