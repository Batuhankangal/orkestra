//! Güncelleme ve kurulu sürüm denetimi (MIMARI §16.3). Güncelleme sunucusu bu sınamanın içinde, 127.0.0.1'de
//! koşar; anahtar çifti bellekte üretilir ve diske yazılmaz; uygulayıcı süreci başlatılmaz, planı yakalanır.
//! `ORKESTRA_INSTALL_DIR` süreç ortamıdır: bu dosyada tek sınama vardır.
//! İndirici `target/debug/orkestra-fetch.exe` önceden derlenmiş olmalıdır (cargo build -p orkestra-fetch).

use base64::Engine as _;
use orkestra_daemon::Running;
use orkestra_daemon::guncelleme::Plan;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Files = Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>;

/// Dosyaları `GET /<ad>` ile veren küçük sunucu; listede olmayan ad 404.
fn serve(files: Files) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { break };
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = head.split_whitespace().nth(1).unwrap_or("/").trim_start_matches('/').to_string();
            let body = files.lock().unwrap().get(&path).cloned();
            let (status, body) = match body {
                Some(b) => ("200 OK", b),
                None => ("404 Not Found", Vec::new()),
            };
            let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(&body);
        }
    });
    port
}

async fn call(r: &Running, id: &str, params: Value) -> Value {
    let actor = orkestra_core::Actor::parse("user:cli").unwrap();
    match r.core.invoke(id, params, &actor, orkestra_core::Door::Http).await {
        Ok(v) => json!({ "ok": true, "result": v }),
        Err(e) => json!({ "ok": false, "error": { "code": e.code, "message": e.message } }),
    }
}

async fn ok(r: &Running, id: &str, params: Value) -> Value {
    let v = call(r, id, params).await;
    assert_eq!(v["ok"], true, "{id} → {v}");
    v["result"].clone()
}

async fn code(r: &Running, id: &str, params: Value) -> String {
    let v = call(r, id, params).await;
    assert_eq!(v["ok"], false, "{id} must fail → {v}");
    v["error"]["code"].as_str().unwrap().to_string()
}

fn set(r: &Running, key: &str, v: Value) {
    r.core.write_setting_as(key, "", Some(&v), "user:cli", None).unwrap();
}

#[test]
fn update_check_install_and_installed_versions() {
    let debug = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug");
    let fetch = debug.join("orkestra-fetch.exe");
    assert!(fetch.is_file(), "build the downloader first: cargo build -p orkestra-fetch");
    let root = std::env::temp_dir().join(format!("orkestra-test-paket-{}", uuid::Uuid::new_v4().simple()));
    let (home, install, agents) = (root.join("home"), root.join("install"), root.join("agents"));
    for d in [&home, &install, &agents] {
        std::fs::create_dir_all(d).unwrap();
    }
    // Kurulu klasör: çekirdek ve indirici doğru sürümde; öbür altı program yok.
    std::fs::copy(env!("CARGO_BIN_EXE_orkestrad"), install.join("orkestrad.exe")).unwrap();
    std::fs::copy(&fetch, install.join("orkestra-fetch.exe")).unwrap();
    std::fs::write(agents.join("fake.toml"), "name = \"fake\"\ntitle = \"Fake agent\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo agent-ok\"]\n").unwrap();
    // SAFETY: the only test of this binary; set before the runtime and its threads exist.
    unsafe { std::env::set_var("ORKESTRA_INSTALL_DIR", &install) };

    let kp = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    let b64 = |s: String| base64::engine::general_purpose::STANDARD.encode(s);
    let public_key = b64(kp.pk.to_box().unwrap().to_string());
    let setup = b"MZ-sahte-kurulum-dosyasi".to_vec();
    let signature = b64(minisign::sign(Some(&kp.pk), &kp.sk, std::io::Cursor::new(&setup), None, None).unwrap().into_string());

    let files: Files = Default::default();
    let port = serve(files.clone());
    let base = format!("http://127.0.0.1:{port}");
    let publish = |version: &str, sig: &str| {
        let manifest = json!({ "version": version, "notes": "n", "platforms": { "windows-x86_64": { "signature": sig, "url": format!("{base}/setup.exe") } } });
        files.lock().unwrap().insert("latest.json".into(), manifest.to_string().into_bytes());
    };
    files.lock().unwrap().insert("setup.exe".into(), setup.clone());

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(async {
        let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
        let r = orkestra_daemon::start_with(&home, 0, agents.clone(), Some(cli)).await.unwrap();
        *r.daemon.local.test_bin_dir.lock().unwrap() = Some(debug.clone());
        let plans: Arc<Mutex<Vec<Plan>>> = Default::default();
        let seen = plans.clone();
        *r.daemon.update.test_launcher.lock().unwrap() = Some(Box::new(move |p: &Plan| {
            seen.lock().unwrap().push(p.clone());
            Ok(())
        }));

        // app.info: her programın sürümü; eksik olanlar adıyla.
        let mut info = ok(&r, "app.info", json!({})).await;
        for _ in 0..50 {
            if info["components_pending"] == false {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            info = ok(&r, "app.info", json!({})).await;
        }
        assert_eq!(info["install"]["installed"], true, "{info}");
        assert_eq!(info["components"].as_array().unwrap().len(), 8, "{info}");
        let bad: Vec<&str> = info["version_errors"].as_array().unwrap().iter().map(|e| e["file"].as_str().unwrap()).collect();
        assert_eq!(bad, ["orkestra-desktop.exe", "orkestra.exe", "orkestra-agent.exe", "orkestra-hands.exe", "orkestra-browser.exe", "orkestra-media.exe"], "{info}");

        // Kapalıyken komut yok ve ağa çıkılmaz.
        assert_eq!(ok(&r, "settings.get", json!({ "key": "update.enabled" })).await["value"], false);
        assert_eq!(code(&r, "update.check", json!({})).await, "feature_off");
        assert_eq!(code(&r, "update.install", json!({ "confirm": true })).await, "feature_off");

        // Yeni sürüm yok.
        publish(env!("CARGO_PKG_VERSION"), &signature);
        set(&r, "update.endpoint", json!(format!("{base}/latest.json")));
        set(&r, "update.public_key", json!(public_key));
        ok(&r, "feature.enable", json!({ "name": "update" })).await;
        let st = ok(&r, "update.check", json!({})).await;
        assert_eq!((st["available"].clone(), st["error"].clone()), (Value::Null, Value::Null), "{st}");
        assert_eq!(code(&r, "update.install", json!({ "confirm": true })).await, "no_update");

        // Yeni sürüm var; çalışan ajan sayılır.
        ok(&r, "agent.launch", json!({ "program": "fake" })).await;
        publish("99.0.0", &signature);
        let st = ok(&r, "update.check", json!({})).await;
        assert_eq!(st["available"]["version"], "99.0.0", "{st}");
        assert_eq!(st["agents_running"], 1, "{st}");

        // Onaysız, anahtarsız ve imzası tutmayan kurulum yok; çekirdek açık kalır.
        assert_eq!(code(&r, "update.install", json!({})).await, "confirm_required");
        set(&r, "update.public_key", json!(""));
        assert_eq!(code(&r, "update.install", json!({ "confirm": true })).await, "no_public_key");
        set(&r, "update.public_key", json!(public_key));
        files.lock().unwrap().insert("setup.exe".into(), b"MZ-degistirilmis".to_vec());
        assert_eq!(code(&r, "update.install", json!({ "confirm": true })).await, "bad_signature");
        assert!(!home.join("updates/Orkestra-99.0.0-setup.exe").exists(), "the unverified file is deleted");
        assert!(plans.lock().unwrap().is_empty(), "nothing was started");
        assert!(!r.daemon.shutting_down.load(std::sync::atomic::Ordering::SeqCst));
        files.lock().unwrap().insert("setup.exe".into(), setup.clone());

        // Ağ yok.
        set(&r, "update.endpoint", json!("http://127.0.0.1:1/latest.json"));
        assert_eq!(code(&r, "update.check", json!({})).await, "update_unreachable");
        let st = ok(&r, "update.status", json!({})).await;
        assert_eq!(st["error"]["code"], "update_unreachable", "{st}");
        set(&r, "update.endpoint", json!(format!("{base}/latest.json")));

        // Onaylı ve imzalı: uygulayıcıya plan verilir, çekirdek kapanır.
        let done = ok(&r, "update.install", json!({ "confirm": true })).await;
        assert_eq!((done["installing"].clone(), done["version"].clone(), done["agents_running"].clone()), (json!(true), json!("99.0.0"), json!(1)), "{done}");
        let plan = plans.lock().unwrap().clone();
        assert_eq!(plan.len(), 1);
        assert_eq!(std::fs::read(&plan[0].installer).unwrap(), setup);
        assert_eq!(plan[0].install_dir, install);
        assert!(r.daemon.shutting_down.load(std::sync::atomic::Ordering::SeqCst));
        let started = Instant::now();
        r.wait().await;
        assert!(started.elapsed() < Duration::from_secs(20));
    });
    rt.shutdown_timeout(Duration::from_secs(10));
    let _ = std::fs::remove_dir_all(&root);
}
