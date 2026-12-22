//! Güncelleme (MIMARI §16.3, özellik `update`): denetim, imzalı kurulum dosyasını indirme ve
//! kurulumu kullanıcının onayıyla başlatma. Ağ işi `orkestra-fetch` programındadır; çekirdek
//! ağa çıkmaz. Denetim açılışta ve günde bir kez yapılır; zamanlayıcı hiçbir zaman kurmaz.
//!
//! Kurulum sırası: indir → imzayı doğrula → `orkestrad` kopyası veri klasöründe
//! `updates/` altına alınır ve `--apply-update` ile başlatılır → çekirdek kapanır
//! (`app.shutdown` ile aynı yol) → uygulayıcı süreç listesinde kurulum klasöründen çalışan
//! program kalmadığını doğrular → imzayı yeniden doğrular → kurucuyu başlatır.

use crate::commands::Daemon;
use crate::surecler;
use base64::Engine as _;
use orkestra_core::paket::{self, is_newer};
use orkestra_core::{CmdError, Core, CoreBuilder, Lang, VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Yayın derlemesinde `scripts/paket.mjs --guncelleme-anahtari` açık anahtarı buraya gömer.
const BUILT_IN_KEY: Option<&str> = option_env!("ORKESTRA_UPDATE_PUBKEY");
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const FETCH_LIMIT: Duration = Duration::from_secs(30 * 60);
/// Passive (yalnız ilerleme çubuğu), güncelleme kipi, bitince Orkestra yeniden açılır.
pub const INSTALLER_ARGS: [&str; 3] = ["/P", "/UPDATE", "/R"];
/// Uygulayıcının veri klasöründeki adı: kurulum klasörünün dışında olduğu için kurucu onu
/// değiştirmek ya da kapatmak zorunda kalmaz.
const APPLIER_NAME: &str = "orkestra-guncelle";

type Launcher = Box<dyn Fn(&Plan) -> Result<(), String> + Send + Sync>;

#[derive(Default)]
pub struct Hub {
    state: Mutex<State>,
    wake: tokio::sync::Notify,
    installing: AtomicBool,
    /// Sınamalar uygulayıcı sürecini başlatmak yerine planı yakalar.
    pub test_launcher: Mutex<Option<Launcher>>,
}

#[derive(Default, Clone)]
struct State {
    checked_at: Option<String>,
    available: Option<Release>,
    error: Option<Value>,
}

/// `latest.json` içindeki bu bilgisayara ait sürüm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub url: String,
    pub signature: String,
}

/// `latest.json` (Tauri biçimi): `version`, `notes`, `platforms.windows-x86_64{signature,url}`.
pub fn parse_manifest(text: &str) -> Result<Release, String> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("latest.json is not JSON: {e}"))?;
    let version = v["version"].as_str().ok_or("latest.json has no version")?.trim_start_matches('v').to_string();
    let platform = ["windows-x86_64-nsis", "windows-x86_64"]
        .iter()
        .map(|k| &v["platforms"][*k])
        .find(|p| p.is_object())
        .ok_or("latest.json has no windows-x86_64 entry")?;
    let get = |k: &str| platform[k].as_str().filter(|s| !s.is_empty()).map(String::from).ok_or_else(|| format!("latest.json has no {k}"));
    // The version goes into a file name: only version characters.
    if !version.chars().all(|c| c.is_ascii_alphanumeric() || ".-+".contains(c)) {
        return Err("latest.json version has unexpected characters".into());
    }
    Ok(Release { notes: v["notes"].as_str().unwrap_or("").to_string(), url: get("url")?, signature: get("signature")?, version })
}

/// Minisign imzası, Tauri'nin biçiminde: açık anahtar ve imza, `.pub` ve `.sig` dosyalarının
/// base64 hâlidir. Boş anahtar hatadır, "doğrulama yok" anlamına gelmez.
pub fn verify_signature(data: &[u8], signature_b64: &str, public_key_b64: &str) -> Result<(), String> {
    let text = |b64: &str, what: &str| -> Result<String, String> {
        let raw = base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|e| format!("{what} is not base64: {e}"))?;
        String::from_utf8(raw).map_err(|_| format!("{what} is not text"))
    };
    if public_key_b64.trim().is_empty() {
        return Err("no public key".into());
    }
    let key = minisign_verify::PublicKey::decode(&text(public_key_b64, "public key")?).map_err(|e| format!("public key: {e}"))?;
    let signature = minisign_verify::Signature::decode(&text(signature_b64, "signature")?).map_err(|e| format!("signature: {e}"))?;
    key.verify(data, &signature, true).map_err(|e| format!("signature does not match: {e}"))
}

fn t(core: &Core, tr: &str, en: &str) -> String {
    if core.lang() == Lang::Tr { tr.to_string() } else { en.to_string() }
}

fn updates_dir(core: &Core) -> PathBuf {
    core.home.join("updates")
}

fn setting_text(core: &Core, key: &str) -> String {
    core.setting(key, None).as_str().unwrap_or("").trim().to_string()
}

fn public_key(core: &Core) -> String {
    let set = setting_text(core, "update.public_key");
    if set.is_empty() { BUILT_IN_KEY.unwrap_or("").trim().to_string() } else { set }
}

/// `orkestra-fetch get`: adres yalnız https (sınama için `http://127.0.0.1`).
fn download(core: &Core, d: &Daemon, url: &str, out: &Path) -> Result<(), CmdError> {
    let exe = crate::yerel::fetch_exe(core, d)?;
    let _ = std::fs::remove_file(out);
    // Yarım kalan eski indirme sürdürülmez: her indirme baştan başlar.
    let _ = std::fs::remove_file(PathBuf::from(format!("{}.part", out.display())));
    let args: Vec<String> = ["get", "--url", url, "--out", &out.display().to_string()].iter().map(|s| s.to_string()).collect();
    let text = crate::commands::run_with_timeout(&exe.display().to_string(), &args, FETCH_LIMIT).map_err(|e| CmdError::new("update_unreachable", e))?;
    let last: Value = text.lines().rev().find(|l| !l.trim().is_empty()).and_then(|l| serde_json::from_str(l).ok()).unwrap_or(Value::Null);
    if last["event"] == "error" || !out.is_file() {
        let why = last["message"].as_str().unwrap_or("no answer").to_string();
        return Err(CmdError::new(
            "update_unreachable",
            t(core, &format!("Güncelleme adresine ulaşılamadı: {url} ({why})"), &format!("The update address could not be read: {url} ({why})")),
        ));
    }
    Ok(())
}

/// `latest.json` okunur ve sonuç saklanır. Yeni sürüm yoksa `None`.
fn check(core: &Core, d: &Daemon) -> Result<Option<Release>, CmdError> {
    let result = (|| -> Result<Option<Release>, CmdError> {
        let endpoint = setting_text(core, "update.endpoint");
        std::fs::create_dir_all(updates_dir(core)).map_err(CmdError::internal)?;
        let file = updates_dir(core).join(format!("latest-{}.json", uuid::Uuid::new_v4().simple()));
        let read = download(core, d, &endpoint, &file).and_then(|()| std::fs::read_to_string(&file).map_err(CmdError::internal));
        let _ = std::fs::remove_file(&file);
        let release = parse_manifest(&read?).map_err(|e| CmdError::new("update_bad_manifest", e))?;
        Ok(is_newer(&release.version, VERSION).then_some(release))
    })();
    let (changed, new) = {
        let mut st = d.update.state.lock().unwrap_or_else(|e| e.into_inner());
        st.checked_at = Some(orkestra_core::now_rfc3339());
        match &result {
            Ok(found) => {
                let new = found.is_some() && st.available.as_ref().map(|r| &r.version) != found.as_ref().map(|r| &r.version);
                let changed = st.available != *found || st.error.is_some();
                st.available = found.clone();
                st.error = None;
                (changed, new)
            }
            Err(e) => {
                st.error = Some(json!({ "code": e.code, "message": e.message }));
                (true, false)
            }
        }
    };
    if new {
        if let Ok(Some(r)) = &result {
            core.emit("update.available", json!({ "version": r.version, "agents_running": d.running_agents().len() }));
        }
    }
    if changed {
        core.emit("update.changed", json!({}));
    }
    result
}

/// Uygulayıcının yazdığı son kurulum sonucu (`updates/result.json`).
fn last_result(core: &Core) -> Value {
    std::fs::read_to_string(updates_dir(core).join("result.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

pub fn status(core: &Core, d: &Daemon) -> Value {
    let st = d.update.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let agents: Vec<Value> = d.running_agents().into_iter().map(|(id, name)| json!({ "terminal_id": id, "agent": name })).collect();
    json!({
        "current": VERSION,
        "available": st.available.map(|r| json!({ "version": r.version, "notes": r.notes })),
        "checked_at": st.checked_at,
        "error": st.error,
        "agents_running": agents.len(),
        "agents": agents,
        "installed": crate::kurulum::install_dir().is_some(),
        "public_key_set": !public_key(core).is_empty(),
        "installing": d.update.installing.load(Ordering::SeqCst),
        "last_result": last_result(core),
    })
}

/// Uygulayıcıya verilen iş.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Plan {
    pub version: String,
    pub installer: PathBuf,
    pub signature: String,
    pub public_key: String,
    pub install_dir: PathBuf,
    pub home: PathBuf,
}

fn install(core: &Arc<Core>, d: &Daemon) -> Result<Value, CmdError> {
    let install_dir = crate::kurulum::install_dir().ok_or_else(|| {
        CmdError::new("not_installed", t(core, "Bu Orkestra kurulum paketiyle kurulmamış; güncelleme kurulamaz.", "This Orkestra was not installed with the package; an update cannot be installed."))
    })?;
    let key = public_key(core);
    if key.is_empty() {
        return Err(CmdError::new("no_public_key", t(core, "Açık anahtar yok (update.public_key); imzasız güncelleme kurulmaz.", "No public key (update.public_key); an unverified update is not installed.")));
    }
    let release = check(core, d)?.ok_or_else(|| CmdError::new("no_update", t(core, "Yeni sürüm yok.", "There is no newer version.")))?;
    let installer = updates_dir(core).join(format!("Orkestra-{}-setup.exe", release.version));
    download(core, d, &release.url, &installer)?;
    let bytes = std::fs::read(&installer).map_err(CmdError::internal)?;
    if let Err(why) = verify_signature(&bytes, &release.signature, &key) {
        let _ = std::fs::remove_file(&installer);
        return Err(CmdError::new("bad_signature", t(core, &format!("İndirilen dosyanın imzası tutmuyor; dosya silindi ({why})."), &format!("The signature of the downloaded file does not match; the file was deleted ({why})."))));
    }
    let plan = Plan { version: release.version.clone(), installer, signature: release.signature, public_key: key, install_dir, home: core.home.clone() };
    let launcher = d.update.test_launcher.lock().unwrap_or_else(|e| e.into_inner());
    match launcher.as_ref() {
        Some(f) => f(&plan),
        None => spawn_applier(&plan),
    }
    .map_err(|e| CmdError::new("update_failed", e))?;
    let agents = d.running_agents().len();
    core.emit("update.changed", json!({}));
    d.request_shutdown();
    Ok(json!({ "installing": true, "version": plan.version, "agents_running": agents }))
}

/// `orkestrad` kopyasını kurulum klasörünün dışından `--apply-update` ile başlatır.
fn spawn_applier(plan: &Plan) -> Result<(), String> {
    let dir = plan.home.join("updates");
    let applier = dir.join(crate::kurulum::exe_name(APPLIER_NAME));
    std::fs::copy(plan.install_dir.join(crate::kurulum::exe_name("orkestrad")), &applier).map_err(|e| format!("cannot copy the applier: {e}"))?;
    let file = dir.join("plan.json");
    std::fs::write(&file, serde_json::to_vec_pretty(plan).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(&applier);
    cmd.arg("--apply-update").arg(&file).current_dir(&dir);
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP: the applier outlives the core.
        cmd.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    cmd.spawn().map(|_| ()).map_err(|e| format!("cannot start the applier: {e}"))
}

/// Uygulayıcının dış dünyası (sınamada sahte süreçler).
pub trait System {
    fn processes(&self) -> Vec<(u32, PathBuf)>;
    fn kill(&self, pid: u32);
    fn start_installer(&self, installer: &Path, args: &[&str]) -> Result<(), String>;
    fn pause(&self, d: Duration);
}

struct RealSystem;

impl System for RealSystem {
    fn processes(&self) -> Vec<(u32, PathBuf)> {
        surecler::list()
    }
    fn kill(&self, pid: u32) {
        surecler::kill(pid);
    }
    fn start_installer(&self, installer: &Path, args: &[&str]) -> Result<(), String> {
        std::process::Command::new(installer).args(args).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    fn pause(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

const POLL: Duration = Duration::from_millis(250);

/// Kurulum klasöründen çalışan yan programlar (pencere ve kaldırıcı hariç: pencereyi kurucu kapatır).
pub fn running_from(sys: &dyn System, dir: &Path) -> Vec<(u32, PathBuf)> {
    let window: Vec<String> = paket::program_list().programs.iter().filter(|p| p.window).map(|p| crate::kurulum::exe_name(&p.name)).collect();
    sys.processes()
        .into_iter()
        .filter(|(_, exe)| surecler::is_under(exe, dir))
        .filter(|(_, exe)| {
            let name = exe.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            name != "uninstall.exe" && !window.iter().any(|w| w.to_lowercase() == name)
        })
        .collect()
}

fn wait_gone(sys: &dyn System, dir: &Path, limit: Duration) -> Vec<(u32, PathBuf)> {
    let mut waited = Duration::ZERO;
    loop {
        let left = running_from(sys, dir);
        if left.is_empty() || waited >= limit {
            return left;
        }
        sys.pause(POLL);
        waited += POLL;
    }
}

/// Kapanışı doğrular ve kurucuyu başlatır. `grace`: çekirdeğin kendi kendine kapanması için süre.
pub fn apply(plan: &Plan, sys: &dyn System, grace: Duration) -> Result<(), String> {
    let mut left = wait_gone(sys, &plan.install_dir, grace);
    for (pid, _) in &left {
        sys.kill(*pid);
    }
    if !left.is_empty() {
        left = wait_gone(sys, &plan.install_dir, Duration::from_secs(5));
    }
    if !left.is_empty() {
        let names: Vec<String> = left.iter().map(|(pid, p)| format!("{} ({pid})", p.display())).collect();
        return Err(format!("processes are still running, nothing was installed: {}", names.join(", ")));
    }
    // Dosya indirildikten sonra değişmiş olabilir: kurmadan hemen önce yeniden doğrulanır.
    let bytes = std::fs::read(&plan.installer).map_err(|e| e.to_string())?;
    verify_signature(&bytes, &plan.signature, &plan.public_key)?;
    sys.start_installer(&plan.installer, &INSTALLER_ARGS)
}

/// `orkestrad --apply-update <plan.json>`.
pub fn apply_from_file(file: &Path) -> Result<(), String> {
    let plan: Plan = serde_json::from_slice(&std::fs::read(file).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let result = apply(&plan, &RealSystem, Duration::from_secs(30));
    let record = json!({
        "version": plan.version,
        "installer_started": result.is_ok(),
        "error": result.as_ref().err(),
        "at": orkestra_core::now_rfc3339(),
    });
    let _ = std::fs::write(plan.home.join("updates").join("result.json"), record.to_string());
    result
}

/// Açılışta ve günde bir kez denetleyen tek uyuyan görev. Özellik kapalıyken yalnız uyandırılmayı bekler.
pub fn spawn_timer(core: Arc<Core>, d: Arc<Daemon>) {
    tokio::spawn(async move {
        loop {
            // Kendiliğinden denetim yalnız kurulu Orkestra'da: depodan çalışan çekirdek
            // (sınamalar dahil) hazır düzen uygulanınca ağa çıkmaz; `update.check` her yerde çalışır.
            if core.feature_on("update") && crate::kurulum::install_dir().is_some() {
                let (c, dd) = (core.clone(), d.clone());
                let _ = tokio::task::spawn_blocking(move || check(&c, &dd)).await;
                tokio::select! {
                    _ = tokio::time::sleep(CHECK_EVERY) => {}
                    _ = d.update.wake.notified() => {}
                }
            } else {
                d.update.wake.notified().await;
            }
        }
    });
}

/// `update.enabled` değişti: zamanlayıcı uyanır.
pub fn reconcile(d: &Daemon) {
    d.update.wake.notify_one();
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.sync_handler("update.check", move |ctx, _p| {
        check(&ctx.core, &dd)?;
        Ok(status(&ctx.core, &dd))
    });
    let dd = d.clone();
    b.sync_handler("update.status", move |ctx, _p| Ok(status(&ctx.core, &dd)));
    let dd = d;
    b.sync_handler("update.install", move |ctx, p| {
        if p.get("confirm").and_then(Value::as_bool) != Some(true) {
            return Err(CmdError::new(
                "confirm_required",
                t(&ctx.core, "Kurulum onay ister: confirm=true. Çekirdek kapanır, açık ajan oturumları kapanır.", "Installing needs your approval: confirm=true. The core shuts down and open agent sessions close."),
            ));
        }
        if dd.update.installing.swap(true, Ordering::SeqCst) {
            return Err(CmdError::new("conflict", t(&ctx.core, "Bir kurulum zaten sürüyor.", "An installation is already running.")));
        }
        let result = install(&ctx.core, &dd);
        if result.is_err() {
            dd.update.installing.store(false, Ordering::SeqCst);
        }
        result
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn keys() -> (minisign::KeyPair, String) {
        let kp = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
        let pk = kp.pk.to_box().unwrap().to_string();
        let b64 = base64::engine::general_purpose::STANDARD.encode(pk);
        (kp, b64)
    }

    fn sign(kp: &minisign::KeyPair, data: &[u8]) -> String {
        let sig = minisign::sign(Some(&kp.pk), &kp.sk, std::io::Cursor::new(data), None, None).unwrap();
        base64::engine::general_purpose::STANDARD.encode(sig.into_string())
    }

    #[test]
    fn only_the_right_key_and_the_same_bytes_pass() {
        let (kp, pk) = keys();
        let (_, other) = keys();
        let sig = sign(&kp, b"setup-bytes");
        assert_eq!(verify_signature(b"setup-bytes", &sig, &pk), Ok(()));
        assert!(verify_signature(b"setup-bytez", &sig, &pk).is_err(), "changed file");
        assert!(verify_signature(b"setup-bytes", &sig, &other).is_err(), "other key");
        assert!(verify_signature(b"setup-bytes", &sig, "").is_err(), "empty key never passes");
        assert!(verify_signature(b"setup-bytes", "", &pk).is_err(), "no signature");
    }

    #[test]
    fn manifest_needs_version_url_and_signature() {
        let ok = r#"{"version":"v0.1.1","notes":"n","platforms":{"windows-x86_64":{"signature":"s","url":"u"}}}"#;
        assert_eq!(parse_manifest(ok).unwrap(), Release { version: "0.1.1".into(), notes: "n".into(), url: "u".into(), signature: "s".into() });
        for bad in [
            "x",
            r#"{"platforms":{}}"#,
            r#"{"version":"0.1.1","platforms":{"linux-x86_64":{"signature":"s","url":"u"}}}"#,
            r#"{"version":"0.1.1","platforms":{"windows-x86_64":{"url":"u"}}}"#,
            r#"{"version":"../../x","platforms":{"windows-x86_64":{"signature":"s","url":"u"}}}"#,
        ] {
            assert!(parse_manifest(bad).is_err(), "{bad}");
        }
    }

    /// Sahte süreç listesi: her `pause` bir adım; süreç `ends_after` adımda ya da `kill` ile biter.
    struct Fake {
        procs: RefCell<Vec<(u32, PathBuf, Option<u32>, bool)>>,
        steps: RefCell<u32>,
        killed: RefCell<Vec<u32>>,
        started: RefCell<Vec<Vec<String>>>,
    }

    impl System for Fake {
        fn processes(&self) -> Vec<(u32, PathBuf)> {
            let now = *self.steps.borrow();
            self.procs.borrow().iter().filter(|p| p.2.is_none_or(|end| now < end)).map(|p| (p.0, p.1.clone())).collect()
        }
        fn kill(&self, pid: u32) {
            self.killed.borrow_mut().push(pid);
            self.procs.borrow_mut().retain(|p| p.0 != pid || !p.3);
        }
        fn start_installer(&self, _installer: &Path, args: &[&str]) -> Result<(), String> {
            assert!(running_from(self, Path::new("C:/Ork")).is_empty(), "installer started while a program still runs");
            self.started.borrow_mut().push(args.iter().map(|s| s.to_string()).collect());
            Ok(())
        }
        fn pause(&self, _d: Duration) {
            *self.steps.borrow_mut() += 1;
        }
    }

    /// (pid, yol, kendiliğinden bittiği adım, kapatılabilir mi)
    fn fake(procs: &[(u32, &str, Option<u32>, bool)]) -> Fake {
        Fake {
            procs: RefCell::new(procs.iter().map(|p| (p.0, PathBuf::from(p.1), p.2, p.3)).collect()),
            steps: RefCell::new(0),
            killed: RefCell::new(Vec::new()),
            started: RefCell::new(Vec::new()),
        }
    }

    fn plan(tag: &str) -> (Plan, PathBuf) {
        let dir = std::env::temp_dir().join(format!("orkestra-guncelleme-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let installer = dir.join("setup.exe");
        std::fs::write(&installer, b"setup").unwrap();
        let (kp, pk) = keys();
        let plan = Plan { version: "0.1.1".into(), installer, signature: sign(&kp, b"setup"), public_key: pk, install_dir: "C:/Ork".into(), home: dir.clone() };
        (plan, dir)
    }

    #[test]
    fn installer_starts_after_the_core_is_gone_and_kills_what_stays() {
        let (plan, dir) = plan("kapanis");
        let sys = fake(&[
            (1, "C:\\Ork\\orkestrad.exe", Some(3), true),
            (2, "c:/ork/orkestra-hands.exe", None, true),
            (3, "C:\\Ork\\orkestra-desktop.exe", None, false),
            (4, "C:\\Other\\orkestrad.exe", None, false),
            (5, "C:\\OrkX\\orkestra.exe", None, false),
        ]);
        apply(&plan, &sys, Duration::from_secs(1)).unwrap();
        assert_eq!(*sys.killed.borrow(), [2], "only the program that stayed, only under the install folder");
        assert_eq!(*sys.started.borrow(), [vec!["/P".to_string(), "/UPDATE".into(), "/R".into()]]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_surviving_process_or_a_changed_file_stops_the_installation() {
        let (plan, dir) = plan("direnen");
        let sys = fake(&[(7, "C:/Ork/orkestra.exe", None, false)]);
        let err = apply(&plan, &sys, Duration::from_secs(1)).unwrap_err();
        assert!(err.contains("orkestra.exe (7)"), "{err}");
        assert!(sys.started.borrow().is_empty());
        std::fs::write(&plan.installer, b"other").unwrap();
        let sys = fake(&[]);
        assert!(apply(&plan, &sys, Duration::from_secs(1)).unwrap_err().contains("signature"));
        assert!(sys.started.borrow().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
