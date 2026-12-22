//! Kurulum paketinin içeriği ve ayarı (MIMARI §16.3, AC-041). Paket üretilmez: çalışma alanı, `tauri.conf.json`
//! ve kurucu kancası okunur. Beklenen değerler çalıştırmadan önce yazılıdır.

use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn metadata() -> Value {
    let out = std::process::Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc"])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Çalışma alanındaki her program ya paket listesindedir ya da sınama vekilidir.
#[test]
fn every_workspace_program_is_in_the_package_list() {
    let meta = metadata();
    let members: BTreeSet<&str> = meta["workspace_members"].as_array().unwrap().iter().map(|m| m.as_str().unwrap()).collect();
    let mut bins = BTreeSet::new();
    for p in meta["packages"].as_array().unwrap().iter().filter(|p| members.contains(p["id"].as_str().unwrap())) {
        for t in p["targets"].as_array().unwrap() {
            if t["kind"].as_array().unwrap().iter().any(|k| k == "bin") {
                bins.insert((p["name"].as_str().unwrap().to_string(), t["name"].as_str().unwrap().to_string()));
            }
        }
    }
    let list = orkestra_core::paket::program_list();
    let product: BTreeSet<(String, String)> = list.programs.iter().map(|p| (p.package.clone(), p.name.clone())).collect();
    let rest: BTreeSet<(String, String)> = bins.iter().filter(|(_, name)| !list.stand_ins.contains(name)).cloned().collect();
    assert_eq!(rest, product, "registry/programs.json must list every product program");
    assert_eq!(product.len(), 8);
}

/// Sürüm tek yerde yazılıdır.
#[test]
fn every_member_takes_the_workspace_version() {
    let manifests: Vec<PathBuf> = std::fs::read_dir(root().join("crates")).unwrap().flatten().map(|e| e.path().join("Cargo.toml")).chain([root().join("desktop/Cargo.toml")]).collect();
    assert_eq!(manifests.len(), 10);
    for m in manifests {
        let text = std::fs::read_to_string(&m).unwrap();
        assert!(text.lines().any(|l| l.trim() == "version.workspace = true"), "{}", m.display());
    }
    let conf: Value = serde_json::from_str(&std::fs::read_to_string(root().join("desktop/tauri.conf.json")).unwrap()).unwrap();
    assert!(conf.get("version").is_none(), "tauri.conf.json must not carry its own version");
}

#[test]
fn installer_is_per_user_nsis_without_admin() {
    let conf: Value = serde_json::from_str(&std::fs::read_to_string(root().join("desktop/tauri.conf.json")).unwrap()).unwrap();
    let b = &conf["bundle"];
    assert_eq!(b["active"], true);
    assert_eq!(b["targets"], serde_json::json!(["nsis"]), "no MSI");
    assert_eq!(b["windows"]["nsis"]["installMode"], "currentUser");
    assert_eq!(b["windows"]["nsis"]["languages"], serde_json::json!(["Turkish", "English"]));
    assert_eq!(b["windows"]["nsis"]["installerHooks"], "nsis/kancalar.nsh");
    assert_eq!(b["windows"]["webviewInstallMode"]["type"], "downloadBootstrapper");
    // Ek dosyalar yalnız paketleme ayarında: burada olsaydı her `cargo test` onları arardı.
    assert!(b.get("externalBin").is_none() && b.get("resources").is_none());
}

fn hooks() -> String {
    let raw = std::fs::read(root().join("desktop/nsis/kancalar.nsh")).unwrap();
    assert!(raw.starts_with(&[0xEF, 0xBB, 0xBF]), "NSIS reads Turkish text only with a BOM");
    String::from_utf8(raw).unwrap()
}

/// Bir kancanın `!macro AD` ile `!macroend` arasındaki satırları, yorumsuz.
fn macro_body(text: &str, name: &str) -> Vec<String> {
    let start = format!("!macro {name}");
    text.lines()
        .map(str::trim)
        .skip_while(|l| *l != start && !l.starts_with(&format!("{start} ")))
        .skip(1)
        .take_while(|l| *l != "!macroend")
        .filter(|l| !l.starts_with(';') && !l.is_empty())
        .map(String::from)
        .collect()
}

/// Veri klasörünü silen her `RMDir`, "kutu işaretli" ve "güncelleme değil" koşulunun içindedir.
fn unguarded_removals(text: &str) -> Vec<String> {
    let mut bad = Vec::new();
    // (koşul metni) yığını.
    let mut stack: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.starts_with(';')) {
        if let Some(c) = line.strip_prefix("${If} ") {
            stack.push(c.to_string());
        } else if let Some(c) = line.strip_prefix("${AndIf} ") {
            if let Some(top) = stack.last_mut() {
                top.push_str(" && ");
                top.push_str(c);
            }
        } else if line == "${EndIf}" {
            stack.pop();
        } else if line.to_ascii_lowercase().starts_with("rmdir") || line.starts_with("Delete ") {
            let all = stack.join(" && ");
            if !(all.contains("$DeleteAppDataCheckboxState = 1") && all.contains("$UpdateMode <> 1")) {
                bad.push(line.to_string());
            }
        }
    }
    bad
}

#[test]
fn uninstall_deletes_data_only_when_the_box_is_checked() {
    let text = hooks();
    assert_eq!(unguarded_removals(&text), Vec::<String>::new());
    let post = macro_body(&text, "NSIS_HOOK_POSTUNINSTALL").join("\n");
    assert!(post.contains(r#"RMDir /r "$1""#), "the checked box removes the data folder: {post}");
    assert!(post.contains(r#"${FileExists} "$1\orkestra.db""#) && post.contains(r#"${FileExists} "$1\token""#), "only an Orkestra data folder: {post}");
    let guard = format!("${{If}} $2 == \"\"\n${{OrIf}} ${{FileExists}} \"$1\\{}\"", orkestra_daemon::home::OWN_MARK);
    let guard_at = post.find(&guard).expect("a chosen folder needs the mark");
    let remove_at = post.find("RMDir").expect("removal");
    assert!(guard_at < remove_at, "{post}");
    // NSIS "C:/..." yolunu silemez (makensis denemesi, 22.12.2026): ev yolu kullanılmadan önce çevrilir.
    let home = macro_body(&text, "ORKESTRA_EV").join("\n");
    assert!(home.contains("GetFullPathName"), "{home}");
    // Denetleyicinin kendisi: koşulsuz ve yalnız kutuya bağlı silme yakalanır.
    assert_eq!(unguarded_removals("RMDir /r \"$1\"").len(), 1);
    assert_eq!(unguarded_removals("${If} $DeleteAppDataCheckboxState = 1\nRMDir /r \"$1\"\n${EndIf}").len(), 1);
}

/// Beklenen: olmayan ve boş klasör işaret alır; içinde başka dosya olan klasör hiçbir çağrıda almaz.
#[test]
fn only_a_folder_orkestra_made_gets_the_mark() {
    use orkestra_daemon::home::{acquire_lock, OWN_MARK};
    let tmp = std::env::temp_dir().join(format!("orkestra-test-isaret-{}", std::process::id()));
    let (new, empty, full) = (tmp.join("yeni"), tmp.join("bos"), tmp.join("dolu"));
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::create_dir_all(&full).unwrap();
    std::fs::write(full.join("tez.docx"), b"x").unwrap();
    for dir in [&new, &empty, &full] {
        drop(acquire_lock(dir).unwrap());
    }
    assert!(new.join(OWN_MARK).exists() && empty.join(OWN_MARK).exists());
    assert!(!full.join(OWN_MARK).exists());
    drop(acquire_lock(&full).unwrap());
    assert!(!full.join(OWN_MARK).exists());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn install_and_uninstall_close_running_processes_first() {
    let text = hooks();
    for m in ["NSIS_HOOK_PREINSTALL", "NSIS_HOOK_PREUNINSTALL"] {
        assert!(macro_body(&text, m).iter().any(|l| l.contains("ORKESTRA_SURECLERI_KAPAT")), "{m}");
    }
    let stop = macro_body(&text, "ORKESTRA_SURECLERI_KAPAT").join("\n");
    assert!(stop.contains("app.shutdown") && stop.contains("Abort"), "asks the core first, stops visibly if a process stays");
    assert!(!text.to_ascii_lowercase().contains("taskkill"), "processes are closed by folder, never by name alone");
}

/// Kancadaki PowerShell komutu gerçek süreçlerle: kurulum klasöründen çalışan kapanır, dışarıdaki kalır.
#[cfg(windows)]
#[test]
fn hook_command_closes_only_programs_of_the_install_folder() {
    use std::process::{Command, Stdio};
    let text = hooks();
    let line = text.lines().find(|l| l.trim_start().starts_with("nsExec::Exec `powershell")).expect("hook command");
    let script = line.split("-Command \"").nth(1).unwrap().trim_end().trim_end_matches('`').trim_end_matches('"').replace("$$", "$");
    let tmp = std::env::temp_dir().join(format!("orkestra-kanca-{}", uuid::Uuid::new_v4().simple()));
    let (inside, outside) = (tmp.join("Ork O'Test"), tmp.join("Ork O'Test2"));
    for d in [&inside, &outside] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::copy(env!("CARGO_BIN_EXE_orkestra-vekil"), d.join("orkestra-hands.exe")).unwrap();
    }
    // Vekil, girdisi açık kaldıkça çalışır.
    let spawn = |d: &PathBuf| Command::new(d.join("orkestra-hands.exe")).current_dir(d).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let (mut a, mut b) = (spawn(&inside), spawn(&outside));
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(a.try_wait().unwrap().is_none() && b.try_wait().unwrap().is_none(), "both run before the hook");
    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .env("ORKESTRA_KURULUM", &inside)
        .env("ORKESTRA_MOTORLAR", "")
        .status()
        .unwrap();
    let (inside_done, outside_done) = (a.try_wait().unwrap().is_some(), b.try_wait().unwrap().is_some());
    let _ = (a.kill(), b.kill(), a.wait(), b.wait());
    let _ = std::fs::remove_dir_all(&tmp);
    assert_eq!(status.code(), Some(0));
    assert_eq!((inside_done, outside_done), (true, false));
}

/// `app.licenses` listesi derlemeye giren her bağımlılığı taşır (`node scripts/lisanslar.mjs`).
#[test]
fn license_list_covers_every_shipped_dependency() {
    let meta = metadata();
    let packages = meta["packages"].as_array().unwrap();
    let nodes = meta["resolve"]["nodes"].as_array().unwrap();
    let members: BTreeSet<&str> = meta["workspace_members"].as_array().unwrap().iter().map(|m| m.as_str().unwrap()).collect();
    let product: BTreeSet<&str> = orkestra_core::paket::program_list().programs.iter().map(|p| p.package.as_str()).collect();
    let mut stack: Vec<&str> = packages.iter().filter(|p| product.contains(p["name"].as_str().unwrap())).map(|p| p["id"].as_str().unwrap()).collect();
    let mut seen: BTreeSet<&str> = stack.iter().copied().collect();
    while let Some(id) = stack.pop() {
        for d in nodes.iter().find(|n| n["id"] == id).unwrap()["deps"].as_array().unwrap() {
            let shipped = d["dep_kinds"].as_array().unwrap().iter().any(|k| k["kind"] != "dev");
            let pkg = d["pkg"].as_str().unwrap();
            if shipped && seen.insert(pkg) {
                stack.push(pkg);
            }
        }
    }
    let listed: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(root().join("crates/orkestra-core/registry/licenses.json")).unwrap()).unwrap();
    let have: BTreeSet<(&str, &str)> = listed.iter().map(|v| (v["name"].as_str().unwrap(), v["version"].as_str().unwrap())).collect();
    let missing: Vec<String> = seen
        .iter()
        .filter(|id| !members.contains(*id))
        .map(|id| packages.iter().find(|p| p["id"] == *id).unwrap())
        .filter(|p| !have.contains(&(p["name"].as_str().unwrap(), p["version"].as_str().unwrap())))
        .map(|p| format!("{} {}", p["name"], p["version"]))
        .collect();
    assert_eq!(missing, Vec::<String>::new(), "run: node scripts/lisanslar.mjs");
    assert!(have.contains(&("minisign-verify", "0.3.2")));
    assert!(listed.iter().any(|v| v["source"] == "npm" && v["name"] == "react"));
}
