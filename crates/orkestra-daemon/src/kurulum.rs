//! Kurulu Orkestra (MIMARI §16.3): kurulum klasörü, paketteki her çalışır dosyanın sürümü
//! (`app.info`) ve lisans bildirimleri (`app.licenses`).

use orkestra_core::paket::{self, Program};
use orkestra_core::{CmdError, Core, CoreBuilder, VERSION};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// `app.info` sürüm denetimini en çok bu kadar bekler (pencere `app.info` için 1,5 saniye bekler).
const INFO_WAIT: Duration = Duration::from_millis(700);
/// Bir programın `--version` cevabı için süre; cevap vermeyen eski program kapatılır.
const VERSION_LIMIT: Duration = Duration::from_secs(5);

/// Kurulum klasörü: `ORKESTRA_INSTALL_DIR`, yoksa bu programın klasöründe kaldırıcı
/// (`uninstall.exe`) varsa o klasör. Kurulu olmayan (depodan çalışan) Orkestra için `None`.
pub fn install_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("ORKESTRA_INSTALL_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d));
    }
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    is_installed_folder(&dir).then_some(dir)
}

pub fn is_installed_folder(dir: &Path) -> bool {
    dir.join("uninstall.exe").is_file()
}

#[derive(Debug, Clone, Serialize)]
pub struct Component {
    pub name: String,
    pub file: String,
    pub version: Option<String>,
    pub ok: bool,
    /// `missing`, `no_answer` ya da `mismatch`.
    pub problem: Option<&'static str>,
}

pub fn exe_name(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

/// `dir` içindeki her paket programının sürümü `expected` ile karşılaştırılır.
pub fn probe_components(dir: &Path, programs: &[Program], expected: &str, probe: impl Fn(&Path) -> Option<String> + Sync) -> Vec<Component> {
    std::thread::scope(|s| {
        let probe = &probe;
        let threads: Vec<_> = programs
            .iter()
            .map(|p| {
                s.spawn(move || {
                    let file = exe_name(&p.name);
                    let path = dir.join(&file);
                    let (version, problem) = if !path.is_file() {
                        (None, Some("missing"))
                    } else {
                        match probe(&path) {
                            None => (None, Some("no_answer")),
                            Some(v) => {
                                let problem = (v != expected).then_some("mismatch");
                                (Some(v), problem)
                            }
                        }
                    };
                    Component { name: p.name.clone(), file, version, ok: problem.is_none(), problem }
                })
            })
            .collect();
        threads.into_iter().filter_map(|t| t.join().ok()).collect()
    })
}

/// `<program> --version` çıktısındaki sürüm.
pub fn run_version(path: &Path) -> Option<String> {
    let out = crate::commands::run_with_timeout(&path.display().to_string(), &["--version".to_string()], VERSION_LIMIT).ok()?;
    paket::parse_version_line(&out)
}

type Probe = Arc<(Mutex<Option<Vec<Component>>>, Condvar)>;

fn start_probe(dir: PathBuf) -> Probe {
    let probe: Probe = Arc::new((Mutex::new(None), Condvar::new()));
    let p = probe.clone();
    std::thread::spawn(move || {
        let list = probe_components(&dir, &paket::program_list().programs, VERSION, run_version);
        *p.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(list);
        p.1.notify_all();
    });
    probe
}

/// `app.info` cevabına eklenen kurulum bilgisi.
fn info(install: Option<&Path>, probe: Option<&Probe>, agents_dir: &Path, ui_dir: &Path) -> Value {
    let components = probe.and_then(|p| {
        let guard = p.0.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, _) = p.1.wait_timeout_while(guard, INFO_WAIT, |v| v.is_none()).unwrap_or_else(|e| e.into_inner());
        guard.clone()
    });
    let pending = probe.is_some() && components.is_none();
    let components = components.unwrap_or_default();
    let errors: Vec<Value> = components
        .iter()
        .filter(|c| !c.ok)
        .map(|c| json!({ "file": c.file, "version": c.version, "expected": VERSION, "problem": c.problem }))
        .collect();
    let show = |p: &Path| p.display().to_string().replace('\\', "/");
    json!({
        "install": { "installed": install.is_some(), "dir": install.map(show), "agents_dir": show(agents_dir), "ui_dir": show(ui_dir) },
        "components": components,
        "components_pending": pending,
        "version_errors": errors,
    })
}

/// Çekirdek kurulduktan sonra: sürüm denetimi arka planda başlar.
pub fn attach(core: &Core, agents_dir: PathBuf) {
    let install = install_dir();
    let probe = install.clone().map(start_probe);
    let ui = crate::server::ui_dir();
    core.set_info_extra(move || info(install.as_deref(), probe.as_ref(), &agents_dir, &ui));
}

const LICENSES_JSON: &str = include_str!("../../orkestra-core/registry/licenses.json");

/// Paketteki programların ve arayüzün kullandığı üçüncü taraf kitaplıklar
/// (`scripts/lisanslar.mjs` üretir).
pub fn licenses(query: &str) -> Result<Value, CmdError> {
    let all: Vec<Value> = serde_json::from_str(LICENSES_JSON).map_err(CmdError::internal)?;
    let q = query.trim().to_lowercase();
    let hit = |v: &Value| ["name", "version", "license", "source"].iter().any(|k| v[*k].as_str().is_some_and(|s| s.to_lowercase().contains(&q)));
    let total = all.len();
    let items: Vec<Value> = all.into_iter().filter(|v| q.is_empty() || hit(v)).collect();
    Ok(json!({ "total": total, "packages": items }))
}

pub fn register(b: &mut CoreBuilder) {
    b.sync_handler("app.licenses", |_ctx, p| licenses(p.get("query").and_then(Value::as_str).unwrap_or("")));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn programs(names: &[&str]) -> Vec<Program> {
        names.iter().map(|n| Program { package: n.to_string(), name: n.to_string(), window: false }).collect()
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("orkestra-kurulum-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn every_mismatch_is_named() {
        let dir = temp("surum");
        for n in ["a", "b", "c"] {
            std::fs::write(dir.join(exe_name(n)), "x").unwrap();
        }
        let list = probe_components(&dir, &programs(&["a", "b", "c", "d"]), "0.1.1", |p| {
            match p.file_stem().and_then(|s| s.to_str()) {
                Some("a") => Some("0.1.1".into()),
                Some("b") => Some("0.1.0".into()),
                _ => None,
            }
        });
        let got: Vec<(&str, bool, Option<&str>)> = list.iter().map(|c| (c.name.as_str(), c.ok, c.problem)).collect();
        assert_eq!(got, [("a", true, None), ("b", false, Some("mismatch")), ("c", false, Some("no_answer")), ("d", false, Some("missing"))]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn installed_means_uninstaller_is_there() {
        let dir = temp("kurulu");
        assert!(!is_installed_folder(&dir));
        std::fs::write(dir.join("uninstall.exe"), "x").unwrap();
        assert!(is_installed_folder(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn licenses_are_searchable() {
        let all = licenses("").unwrap();
        assert!(all["total"].as_u64().unwrap() > 100, "{}", all["total"]);
        let tauri = licenses("tauri").unwrap();
        let n = tauri["packages"].as_array().unwrap().len() as u64;
        assert!(n > 0 && n < all["total"].as_u64().unwrap());
        assert_eq!(licenses("yok-boyle-paket").unwrap()["packages"], json!([]));
    }
}
