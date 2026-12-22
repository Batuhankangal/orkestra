//! Adım 5b (MIMARI §15, AC-032…034): local models on a real core with stand-ins only (karar
//! 7): the stand-in engine `orkestra-sahte-motor`, the range file server of orkestra-fetch's
//! tests, a fake graphics memory file. No real engine, model or graphics card load.
//!
//! The downloader `target/debug/orkestra-fetch.exe` must be built (cargo test --workspace does).

#[path = "../../orkestra-fetch/tests/support/range_server.rs"]
mod range_server;

use orkestra_daemon::Running;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn run<F, Fut>(tag: &str, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let p = std::env::temp_dir().join(format!("orkestra-yerel-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&p).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(body(p.clone()));
    rt.shutdown_timeout(Duration::from_secs(15));
    let _ = std::fs::remove_dir_all(&p);
}

fn hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The downloader built next to the tests; an old binary would test old code: refused.
fn fetch_exe() -> PathBuf {
    let exe = root().join("target/debug/orkestra-fetch.exe");
    assert!(exe.is_file(), "build the downloader first: cargo build -p orkestra-fetch ({})", exe.display());
    let built = std::fs::metadata(&exe).unwrap().modified().unwrap();
    let src = std::fs::metadata(root().join("crates/orkestra-fetch/src/main.rs")).unwrap().modified().unwrap();
    assert!(built >= src, "target/debug/orkestra-fetch.exe is older than its source: cargo build -p orkestra-fetch");
    exe
}

/// Agents folder with Orkestra's own definition (copied from the repository).
fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(root().join("agents/orkestra.toml"), dir.join("orkestra.toml")).unwrap();
    // The agent's title signs (agents/orkestra.toml owner adds the same two lists; until then the test adds them).
    let mut text = std::fs::read_to_string(dir.join("orkestra.toml")).unwrap();
    if !text.contains("[title_marks]") {
        text.push_str("\n[title_marks]\nworking = [\"◐\"]\nidle = [\"✳\"]\n");
        std::fs::write(dir.join("orkestra.toml"), text).unwrap();
    }
    dir
}

async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    // Never the user's real LM Studio folder.
    set(&r, "local.lmstudio_dir", json!("-"));
    *r.daemon.local.test_gpu_file.lock().unwrap() = Some(home.join("gpu.json"));
    std::fs::write(home.join("gpu.json"), r#"{"name":"Sahte Kart","total_mb":16303,"free_mb":15000}"#).unwrap();
    *r.daemon.local.test_bin_dir.lock().unwrap() = Some(fetch_exe().parent().unwrap().to_path_buf());
    r
}

fn set(r: &Running, key: &str, v: Value) {
    r.core.write_setting_as(key, "", Some(&v), "user:cli", None).unwrap();
}

fn on(r: &Running) {
    set(r, "local_models.enabled", json!(true));
}

async fn call(r: &Running, id: &str, params: Value) -> Value {
    let (port, token, id) = (r.port, r.token.clone(), id.to_string());
    tokio::task::spawn_blocking(move || {
        let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": "user:cli" }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
    })
    .await
    .unwrap()
}

async fn ok(r: &Running, id: &str, params: Value) -> Value {
    let v = call(r, id, params.clone()).await;
    assert_eq!(v["ok"], true, "{id} {params} → {v}");
    v["result"].clone()
}

async fn err(r: &Running, id: &str, params: Value) -> Value {
    let v = call(r, id, params.clone()).await;
    assert_eq!(v["ok"], false, "{id} {params} must fail → {v}");
    v["error"].clone()
}

fn alive(pid: u64) -> bool {
    let out = std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
}

/// Puts the stand-in engine where an installed engine lives: engines/<version>/<package>.
fn install_fake_engine(home: &Path, version: &str) -> PathBuf {
    let dir = home.join("engines").join(version).join("cpu");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("llama-server.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_orkestra-sahte-motor"), &exe).unwrap();
    exe
}

/// A model file for the stand-in engine: its JSON says how the engine behaves.
fn fake_model(home: &Path, name: &str, cfg: Value) -> PathBuf {
    let dir = home.join("modeller");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, cfg.to_string()).unwrap();
    p
}

async fn wait_engine(r: &Running, want: &str, secs: u64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let st = ok(r, "local.status", json!({})).await;
        if st["engine"]["state"] == want {
            return st;
        }
        assert!(Instant::now() < deadline, "engine state never became {want}: {st}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_pull(r: &Running, id: &str, secs: u64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let st = ok(r, "local.status", json!({})).await;
        let p = st["pulls"].as_array().unwrap().iter().find(|p| p["pull_id"] == id).cloned().unwrap();
        if p["state"] != "running" {
            return p;
        }
        assert!(Instant::now() < deadline, "pull {id} still running: {p}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn names(programs: &Value) -> Vec<String> {
    programs["programs"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap_or("").to_string()).collect()
}

// ---------------------------------------------------------------------------------------------
// AC-029: off = invisible and idle
// ---------------------------------------------------------------------------------------------

#[test]
fn feature_off_hides_commands_and_the_agent() {
    run("kapali", |home| async move {
        let r = start(&home).await;
        // Expected: every local.* command answers feature_off; the agent list has no orkestra.
        let e = err(&r, "local.status", json!({})).await;
        assert_eq!(e["code"], "feature_off", "{e}");
        let e = err(&r, "local.tool.gate", json!({"tool": "write", "kind": "write"})).await;
        assert_eq!(e["code"], "feature_off", "{e}");
        let progs = ok(&r, "agent.programs", json!({})).await;
        assert!(!names(&progs).contains(&"orkestra".to_string()), "{progs}");
        let launch = err(&r, "agent.launch", json!({"program": "orkestra"})).await;
        assert_ne!(launch["code"], Value::Null, "{launch}");
        // On: the definition is listed.
        on(&r);
        let progs = ok(&r, "agent.programs", json!({})).await;
        assert!(names(&progs).contains(&"orkestra".to_string()), "{progs}");
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// LM Studio folder: found, not downloaded again, never deleted (karar 9)
// ---------------------------------------------------------------------------------------------

#[test]
fn lmstudio_model_is_found_not_downloaded_and_not_deleted() {
    run("lmstudio", |home| async move {
        let r = start(&home).await;
        on(&r);
        let body = vec![7u8; 4096];
        std::fs::create_dir_all(home.join("local")).unwrap();
        std::fs::write(
            home.join("local/models.toml"),
            "hf_base = \"http://127.0.0.1:1\"\n[[model]]\nid = \"deneme\"\ntitle = \"Deneme\"\nrepo = \"pub/deneme-GGUF\"\nfile = \"deneme-Q4.gguf\"\nbytes = 4096\n",
        )
        .unwrap();
        let lms = home.join("lmstudio");
        let file = lms.join("pub/deneme-GGUF/deneme-Q4.gguf");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, &body).unwrap();
        set(&r, "local.lmstudio_dir", json!(lms.display().to_string()));

        let l = ok(&r, "local.list", json!({})).await;
        let c = &l["catalog"][0];
        assert_eq!(c["installed"], true, "{l}");
        assert_eq!(c["from"], "lmstudio", "{l}");
        // Expected: no pull id, `already` = lmstudio, the LM Studio path.
        let p = ok(&r, "local.pull", json!({"model": "deneme"})).await;
        assert_eq!(p["pull_id"], Value::Null, "{p}");
        assert_eq!(p["already"], "lmstudio", "{p}");
        assert!(!home.join("models").join("pub").exists(), "nothing written to Orkestra's folder");
        // Expected: read_only, the file stays byte for byte.
        let e = err(&r, "local.remove", json!({"model": "deneme", "confirm": true})).await;
        assert_eq!(e["code"], "read_only", "{e}");
        assert_eq!(std::fs::read(&file).unwrap(), body);
        // Choosing it works (read only use).
        let u = ok(&r, "local.use", json!({"model": "deneme"})).await;
        assert_eq!(PathBuf::from(u["path"].as_str().unwrap()), file, "{u}");
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// Download: resumes from the last byte, digest checked (karar 6), remove deletes Orkestra's file
// ---------------------------------------------------------------------------------------------

#[test]
fn pull_resumes_from_the_cut_byte_and_checks_the_digest() {
    run("indir", |home| async move {
        let srv = range_server::Server::start();
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let sha = hex(&body);
        srv.add_hf_tree("pub/deneme-GGUF", "main", "", &[("deneme-Q4.gguf", body.len() as u64, Some(&sha))]);
        srv.add_file("/pub/deneme-GGUF/resolve/main/deneme-Q4.gguf", body.clone());
        srv.cut_after("/pub/deneme-GGUF/resolve/main/deneme-Q4.gguf", 70_000);
        let r = start(&home).await;
        on(&r);
        std::fs::create_dir_all(home.join("local")).unwrap();
        std::fs::write(
            home.join("local/models.toml"),
            format!("hf_base = \"{}\"\n[[model]]\nid = \"deneme\"\ntitle = \"Deneme\"\nrepo = \"pub/deneme-GGUF\"\nfile = \"deneme-Q4.gguf\"\nbytes = {}\n", srv.base(), body.len()),
        )
        .unwrap();
        let p1 = ok(&r, "local.pull", json!({"model": "deneme"})).await;
        assert_eq!(p1["resumed_from"], 0, "{p1}");
        let id1 = p1["pull_id"].as_str().unwrap().to_string();
        let done1 = wait_pull(&r, &id1, 30).await;
        assert_eq!(done1["state"], "error", "first try is cut: {done1}");
        let out = PathBuf::from(p1["path"].as_str().unwrap());
        let part = PathBuf::from(format!("{}.part", out.display()));
        let k = std::fs::metadata(&part).unwrap().len();
        // Expected: 0 < k ≤ 70 000 (the bytes sent before the cut).
        assert!(k > 0 && k <= 70_000, "part file has {k} bytes");

        let p2 = ok(&r, "local.pull", json!({"model": "deneme"})).await;
        assert_eq!(p2["resumed_from"], k, "{p2}");
        let id2 = p2["pull_id"].as_str().unwrap().to_string();
        let done2 = wait_pull(&r, &id2, 30).await;
        assert_eq!(done2["state"], "done", "{done2}");
        assert_eq!(done2["digest_verified"], true, "{done2}");
        // The server got `Range: bytes=k-` on the second file request.
        let reqs = srv.requests_for("/pub/deneme-GGUF/resolve/main/deneme-Q4.gguf");
        let want = format!("bytes={k}-");
        assert!(reqs.iter().any(|q| q.method == "GET" && q.range.as_deref() == Some(want.as_str())), "{reqs:?}");
        assert_eq!(std::fs::read(&out).unwrap(), body);
        let l = ok(&r, "local.list", json!({})).await;
        assert_eq!(l["catalog"][0]["from"], "orkestra", "{l}");
        // Orkestra's own file: remove deletes it.
        let rm = ok(&r, "local.remove", json!({"model": "deneme", "confirm": true})).await;
        assert_eq!(rm["bytes"], body.len(), "{rm}");
        assert!(!out.exists());
        r.stop().await;
    });
}

#[test]
fn pull_with_a_wrong_digest_never_becomes_ready() {
    run("ozet", |home| async move {
        let srv = range_server::Server::start();
        let body = vec![3u8; 10_000];
        let wrong = "0".repeat(64);
        srv.add_hf_tree("pub/bozuk-GGUF", "main", "", &[("bozuk.gguf", body.len() as u64, Some(&wrong))]);
        srv.add_file("/pub/bozuk-GGUF/resolve/main/bozuk.gguf", body);
        let r = start(&home).await;
        on(&r);
        std::fs::create_dir_all(home.join("local")).unwrap();
        std::fs::write(home.join("local/models.toml"), format!("hf_base = \"{}\"\n", srv.base())).unwrap();
        let p = ok(&r, "local.pull", json!({"repo": "pub/bozuk-GGUF", "file": "bozuk.gguf"})).await;
        let d = wait_pull(&r, p["pull_id"].as_str().unwrap(), 30).await;
        // Expected: error, no finished file, the model is not listed as installed.
        assert_eq!(d["state"], "error", "{d}");
        assert!(!PathBuf::from(p["path"].as_str().unwrap()).exists());
        let l = ok(&r, "local.list", json!({})).await;
        assert_eq!(l["installed"].as_array().unwrap().len(), 0, "{l}");
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// Engine (karar 8)
// ---------------------------------------------------------------------------------------------

#[test]
fn engine_starts_on_loopback_idles_out_and_reports_tools() {
    run("motor", |home| async move {
        let r = start(&home).await;
        on(&r);
        let exe = install_fake_engine(&home, "t1");
        let m = fake_model(&home, "araçlı.gguf", json!({"load_ms": 300, "tools": true}));
        ok(&r, "local.use", json!({"path": m.display().to_string()})).await;
        *r.daemon.local.test_idle_ms.lock().unwrap() = Some(1500);
        let s = ok(&r, "local.start", json!({})).await;
        assert_eq!(s["started"], true, "{s}");
        assert_eq!(s["tools"], true, "{s}");
        assert_eq!(s["chat_only"], false, "{s}");
        let url = s["base_url"].as_str().unwrap();
        assert!(url.starts_with("http://127.0.0.1:") && url.ends_with("/v1"), "{s}");
        assert_eq!(s["agent"]["spill_kb"], 50, "{s}");
        assert_eq!(s["agent"]["background_s"], 60, "{s}");
        let args = std::fs::read_to_string(exe.parent().unwrap().join("last-args.txt")).unwrap();
        assert!(args.contains("--host\n127.0.0.1"), "{args}");
        // A second call only refreshes the last use.
        let s2 = ok(&r, "local.start", json!({})).await;
        assert_eq!(s2["started"], false, "{s2}");
        let st = ok(&r, "local.status", json!({})).await;
        let pid = st["engine"]["pid"].as_u64().unwrap();
        assert!(alive(pid));
        // Expected: idle 1.5 s → state stopped, reason idle, the process is gone.
        let st = wait_engine(&r, "stopped", 20).await;
        assert_eq!(st["engine"]["stop_reason"], "idle", "{st}");
        assert!(!alive(pid), "engine process {pid} still alive after idle stop");
        r.stop().await;
    });
}

#[test]
fn engine_without_tool_template_is_chat_only() {
    run("sohbet", |home| async move {
        let r = start(&home).await;
        on(&r);
        install_fake_engine(&home, "t1");
        let m = fake_model(&home, "sohbet.gguf", json!({"load_ms": 100, "tools": false}));
        ok(&r, "local.use", json!({"path": m.display().to_string()})).await;
        let s = ok(&r, "local.start", json!({})).await;
        assert_eq!(s["chat_only"], true, "{s}");
        assert!(s["chat_only_reason"].as_str().unwrap_or("").len() > 10, "{s}");
        ok(&r, "local.stop", json!({})).await;
        r.stop().await;
    });
}

#[test]
fn engine_restarts_once_then_stops_with_the_error_tail() {
    run("cokme", |home| async move {
        let r = start(&home).await;
        on(&r);
        install_fake_engine(&home, "t1");
        let m = fake_model(&home, "coker.gguf", json!({"load_ms": 100, "crash_after_ms": 700, "stderr_bytes": 9000}));
        ok(&r, "local.use", json!({"path": m.display().to_string()})).await;
        // Under load both crashes may come before the first health answer: then the start
        // itself reports the crash. Either way the end state below holds.
        let first = call(&r, "local.start", json!({})).await;
        assert!(first["ok"] == true || first["error"]["code"] == "engine_crashed", "{first}");
        // Expected: crash → one restart → second crash → error, restarts 1, tail ≤ 4096 bytes
        // ending with the last line, no process.
        let st = wait_engine(&r, "error", 30).await;
        let e = &st["engine"];
        assert_eq!(e["restarts"], 1, "{st}");
        let tail = e["error_tail"].as_str().unwrap();
        assert!(tail.len() <= 4096 && tail.len() > 1000, "tail {} bytes", tail.len());
        assert!(tail.contains("SON SATIR: sahte motor coktu"), "{tail}");
        assert_eq!(e["pid"], Value::Null, "{st}");
        r.stop().await;
    });
}

#[test]
fn engine_crash_once_is_restarted() {
    run("bircokme", |home| async move {
        let r = start(&home).await;
        on(&r);
        install_fake_engine(&home, "t1");
        let marker = home.join("cokti.txt");
        let m = fake_model(&home, "bir.gguf", json!({"load_ms": 100, "crash_after_ms": 500, "crash_once_marker": marker.display().to_string()}));
        ok(&r, "local.use", json!({"path": m.display().to_string()})).await;
        let first = ok(&r, "local.start", json!({})).await;
        assert_eq!(first["started"], true);
        // The crash may come before or after the first health answer (machine load): either
        // way the end state is one restart, running, the marker written by the crashed run.
        // Why it was fragile: after the crash the supervisor sets `restarts = 1` while the state
        // still says `running` with the DEAD first pid, for the 100 ms it waits before it starts
        // the second run. A single status read in that gap passed the state check and then the
        // process check failed on the dead pid. Now the loop polls (50 ms, up to 10 s) until the
        // state, the restart count AND a live process all hold; no condition is weaker.
        let deadline = Instant::now() + Duration::from_secs(10);
        let pid = loop {
            let st = ok(&r, "local.status", json!({})).await;
            if st["engine"]["state"] == "running" && st["engine"]["restarts"] == 1 {
                let pid = st["engine"]["pid"].as_u64().unwrap();
                if alive(pid) {
                    break pid;
                }
            }
            assert!(Instant::now() < deadline, "no restart with a live process: {st}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert!(marker.is_file(), "the first run did not crash");
        assert!(alive(pid), "the restarted engine {pid} is not running");
        // It stays up (the second run does not crash).
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let st = ok(&r, "local.status", json!({})).await;
        assert_eq!(st["engine"]["state"], "running", "{st}");
        assert_eq!(st["engine"]["pid"].as_u64(), Some(pid), "{st}");
        ok(&r, "local.stop", json!({})).await;
        r.stop().await;
    });
}

#[test]
fn load_that_does_not_fit_is_refused_and_force_passes() {
    run("sigma", |home| async move {
        let r = start(&home).await;
        on(&r);
        install_fake_engine(&home, "t1");
        std::fs::write(home.join("gpu.json"), r#"{"name":"Sahte Kart","total_mb":16303,"free_mb":100}"#).unwrap();
        let m = fake_model(&home, "buyuk.gguf", json!({"load_ms": 100}));
        ok(&r, "local.use", json!({"path": m.display().to_string()})).await;
        // Expected: does_not_fit (file + 512 MiB margin > 100 MiB free), suggestion names force.
        let e = err(&r, "local.start", json!({})).await;
        assert_eq!(e["code"], "does_not_fit", "{e}");
        assert!(e["message"].as_str().unwrap().contains("force"), "{e}");
        let st = ok(&r, "local.status", json!({})).await;
        assert_eq!(st["engine"]["state"], "stopped", "nothing started: {st}");
        let s = ok(&r, "local.start", json!({"force": true})).await;
        assert_eq!(s["started"], true, "{s}");
        ok(&r, "local.stop", json!({})).await;
        r.stop().await;
    });
}

#[test]
fn quiet_mode_blocks_the_load() {
    run("sessiz", |home| async move {
        let r = start(&home).await;
        on(&r);
        install_fake_engine(&home, "t1");
        let m = fake_model(&home, "sessiz.gguf", json!({"load_ms": 100}));
        ok(&r, "local.use", json!({"path": m.display().to_string()})).await;
        // This test process is a running program: listed, it blocks the load.
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
        set(&r, "quiet.enabled", json!(true));
        set(&r, "agents.quiet_programs", json!(me));
        let e = err(&r, "local.start", json!({})).await;
        assert_eq!(e["code"], "quiet", "{e}");
        set(&r, "quiet.enabled", json!(false));
        ok(&r, "local.start", json!({})).await;
        ok(&r, "local.stop", json!({})).await;
        r.stop().await;
    });
}

#[test]
fn endpoint_is_used_without_an_engine() {
    run("uc", |home| async move {
        let r = start(&home).await;
        on(&r);
        ok(&r, "local.endpoints", json!({"action": "add", "name": "lms", "url": "http://127.0.0.1:1234/v1", "model": "qwen", "tools": true})).await;
        ok(&r, "local.use", json!({"endpoint": "lms"})).await;
        let s = ok(&r, "local.start", json!({})).await;
        assert_eq!(s["source"], "endpoint", "{s}");
        assert_eq!(s["base_url"], "http://127.0.0.1:1234/v1", "{s}");
        assert_eq!(s["started"], false, "{s}");
        let st = ok(&r, "local.status", json!({})).await;
        assert_eq!(st["engine"]["state"], "stopped", "{st}");
        assert_eq!(st["endpoint"], "lms", "{st}");
        assert!(!home.join("engines").exists(), "no engine installed for an endpoint");
        r.stop().await;
    });
}

#[test]
fn turning_the_feature_off_stops_the_engine() {
    run("kapat", |home| async move {
        let r = start(&home).await;
        on(&r);
        install_fake_engine(&home, "t1");
        let m = fake_model(&home, "kapat.gguf", json!({"load_ms": 100}));
        ok(&r, "local.use", json!({"path": m.display().to_string()})).await;
        ok(&r, "local.start", json!({})).await;
        let pid = ok(&r, "local.status", json!({})).await["engine"]["pid"].as_u64().unwrap();
        // A plain settings write (not feature.disable): the watcher stops the work.
        set(&r, "local_models.enabled", json!(false));
        let deadline = Instant::now() + Duration::from_secs(15);
        while alive(pid) {
            assert!(Instant::now() < deadline, "engine {pid} alive after the feature was turned off");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        r.stop().await;
    });
}

#[test]
fn engine_update_downloads_unpacks_and_keeps_the_old_version() {
    run("kur", |home| async move {
        use std::io::Write;
        let srv = range_server::Server::start();
        let mut zip_bytes = Vec::new();
        {
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
            let o: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
            z.start_file("llama-server.exe", o).unwrap();
            z.write_all(&std::fs::read(env!("CARGO_BIN_EXE_orkestra-sahte-motor")).unwrap()).unwrap();
            z.finish().unwrap();
        }
        srv.add_file("/rel/llama-t2-cpu.zip", zip_bytes.clone());
        let r = start(&home).await;
        on(&r);
        install_fake_engine(&home, "t1");
        std::fs::create_dir_all(home.join("local")).unwrap();
        std::fs::write(
            home.join("local/engines.toml"),
            format!(
                "version = \"t2\"\nbase = \"{}/rel\"\n[[package]]\nname = \"cpu\"\nbackend = \"cpu\"\norder = 1\nfile = \"llama-t2-cpu.zip\"\nbytes = {}\nsha256 = \"{}\"\n",
                srv.base(),
                zip_bytes.len(),
                hex(&zip_bytes)
            ),
        )
        .unwrap();
        let s0 = ok(&r, "local.engine.status", json!({})).await;
        assert_eq!(s0["active"]["version"], "t1", "{s0}");
        let u = ok(&r, "local.engine.update", json!({"package": "cpu"})).await;
        let d = wait_pull(&r, u["pull_id"].as_str().unwrap(), 30).await;
        assert_eq!(d["state"], "done", "{d}");
        assert!(home.join("engines/t2/cpu/llama-server.exe").is_file());
        assert!(home.join("engines/t1/cpu/llama-server.exe").is_file(), "old version stays");
        let s1 = ok(&r, "local.engine.status", json!({})).await;
        assert_eq!(s1["active"]["version"], "t2", "{s1}");
        assert_eq!(s1["installed"].as_array().unwrap().len(), 2, "{s1}");
        // Going back: the installed old version is chosen without a download.
        let back = ok(&r, "local.engine.update", json!({"version": "t1", "package": "cpu"})).await;
        assert_eq!(back["switched"], true, "{back}");
        assert_eq!(back["pull_id"], Value::Null, "{back}");
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// Tool gate (karar 11)
// ---------------------------------------------------------------------------------------------

#[test]
fn strictest_mode_makes_a_write_wait_for_approval() {
    run("kapi", |home| async move {
        let r = start(&home).await;
        on(&r);
        set(&r, "permissions.mode", json!("sorar"));
        // Reading never asks.
        let g = ok(&r, "local.tool.gate", json!({"tool": "read", "kind": "read", "paths": [home.display().to_string()]})).await;
        assert_eq!(g["decision"], "allow", "{g}");
        assert_eq!(g["asked"], false, "{g}");
        for (answer, want) in [(true, "allow"), (false, "deny")] {
            let (port, token) = (r.port, r.token.clone());
            let target = home.join("a.txt").display().to_string();
            let pending = tokio::task::spawn_blocking(move || {
                let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                    .header("Authorization", &format!("Bearer {token}"))
                    .send_json(json!({"id": "local.tool.gate", "params": {"tool": "write", "kind": "write", "paths": [target]}, "actor": "user:cli"}))
                    .unwrap();
                serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
            });
            // Expected: one approval card, the call waits until it is answered.
            let deadline = Instant::now() + Duration::from_secs(10);
            let card = loop {
                let l = ok(&r, "approval.list", json!({})).await;
                if let Some(c) = l["approvals"].as_array().and_then(|a| a.first()).cloned() {
                    break c;
                }
                assert!(Instant::now() < deadline, "no approval card");
                tokio::time::sleep(Duration::from_millis(50)).await;
            };
            assert_eq!(card["command_id"], "local.tool.gate", "{card}");
            assert!(!pending.is_finished(), "the write did not wait for the answer");
            ok(&r, "approval.respond", json!({"approval_id": card["approval_id"], "approve": answer})).await;
            let v = pending.await.unwrap();
            assert_eq!(v["result"]["decision"], want, "{v}");
            assert_eq!(v["result"]["asked"], true, "{v}");
        }
        // Full mode: the same write passes without a card.
        set(&r, "permissions.mode", json!("tam"));
        let g = ok(&r, "local.tool.gate", json!({"tool": "write", "kind": "write"})).await;
        assert_eq!(g["decision"], "allow", "{g}");
        assert_eq!(g["asked"], false, "{g}");
        r.stop().await;
    });
}

/// INT-007 karar 10: the own agent's gate uses the same level and the same critical list.
/// Expected before running: kritik → `git push` asks (card carries `yayin.git-push`), `ls` and a
/// write do not; sorar → a write asks; tam and program → `git push` does not ask.
#[test]
fn gate_follows_the_control_level_and_the_critical_list() {
    run("kapi-seviye", |home| async move {
        let r = start(&home).await;
        on(&r);
        let gate_waits = |r: &orkestra_daemon::Running, params: Value| {
            let (port, token) = (r.port, r.token.clone());
            tokio::task::spawn_blocking(move || {
                let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                    .header("Authorization", &format!("Bearer {token}"))
                    .send_json(json!({"id": "local.tool.gate", "params": params, "actor": "user:cli"}))
                    .unwrap();
                serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
            })
        };
        async fn card(r: &orkestra_daemon::Running) -> Value {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let l = ok(r, "approval.list", json!({})).await;
                if let Some(c) = l["approvals"].as_array().and_then(|a| a.first()).cloned() {
                    return c;
                }
                assert!(Instant::now() < deadline, "no approval card");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        set(&r, "permissions.mode", json!("kritik"));
        let g = ok(&r, "local.tool.gate", json!({"tool": "bash", "kind": "shell", "command": "ls -la"})).await;
        assert_eq!((g["decision"].clone(), g["asked"].clone()), (json!("allow"), json!(false)), "{g}");
        let g = ok(&r, "local.tool.gate", json!({"tool": "write", "kind": "write"})).await;
        assert_eq!(g["asked"], false, "{g}");
        let pending = gate_waits(&r, json!({"tool": "bash", "kind": "shell", "command": "git push origin main"}));
        let c = card(&r).await;
        assert_eq!(c["params"]["rule"], "yayin.git-push", "{c}");
        ok(&r, "approval.respond", json!({"approval_id": c["approval_id"], "approve": false})).await;
        let v = pending.await.unwrap();
        assert_eq!((v["result"]["decision"].clone(), v["result"]["asked"].clone()), (json!("deny"), json!(true)), "{v}");
        set(&r, "permissions.mode", json!("sorar"));
        let pending = gate_waits(&r, json!({"tool": "write", "kind": "write"}));
        let c = card(&r).await;
        ok(&r, "approval.respond", json!({"approval_id": c["approval_id"], "approve": true})).await;
        assert_eq!(pending.await.unwrap()["result"]["decision"], "allow");
        for level in ["tam", "program"] {
            set(&r, "permissions.mode", json!(level));
            let g = ok(&r, "local.tool.gate", json!({"tool": "bash", "kind": "shell", "command": "git push origin main"})).await;
            assert_eq!((g["decision"].clone(), g["asked"].clone()), (json!("allow"), json!(false)), "{level}: {g}");
        }
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// Karar 5: no HTTP client in the core's dependency tree
// ---------------------------------------------------------------------------------------------

#[test]
fn core_dependency_tree_has_no_http_client() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = std::process::Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--offline"])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let meta: Value = serde_json::from_slice(&out.stdout).unwrap();
    let nodes = meta["resolve"]["nodes"].as_array().unwrap();
    let name_of = |id: &str| meta["packages"].as_array().unwrap().iter().find(|p| p["id"] == id).map(|p| p["name"].as_str().unwrap().to_string()).unwrap();
    // Client crates (hyper and hyper-util also serve: axum's server is allowed).
    let forbidden = ["ureq", "reqwest", "isahc", "attohttpc", "curl", "surf", "hyper-tls", "hyper-rustls"];
    for root_name in ["orkestra-daemon", "orkestra-core"] {
        let start = meta["packages"].as_array().unwrap().iter().find(|p| p["name"] == root_name).unwrap()["id"].as_str().unwrap().to_string();
        let mut seen = vec![start.clone()];
        let mut stack = vec![start];
        let mut count = 0;
        while let Some(id) = stack.pop() {
            count += 1;
            let node = nodes.iter().find(|n| n["id"] == id.as_str()).unwrap();
            for dep in node["deps"].as_array().unwrap() {
                // Normal dependencies only (dev and build kinds are not in the program).
                let normal = dep["dep_kinds"].as_array().unwrap().iter().any(|k| k["kind"].is_null());
                let pkg = dep["pkg"].as_str().unwrap().to_string();
                if normal && !seen.contains(&pkg) {
                    let n = name_of(&pkg);
                    assert!(!forbidden.contains(&n.as_str()), "{root_name} depends on the HTTP client {n}");
                    seen.push(pkg.clone());
                    stack.push(pkg);
                }
            }
        }
        // A walk over nothing proves nothing: the daemon has tokio, axum, rusqlite, ….
        assert!(count > 20, "{root_name}: only {count} packages walked");
    }
}

// ---------------------------------------------------------------------------------------------
// The real orkestra-agent against this core (karar 10, 11): the gate decides, local.start
// gives the model. The model is the agent tests' stand-in chat server.
// ---------------------------------------------------------------------------------------------

mod ajan_destek {
    #![allow(dead_code)]
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;

    pub fn read_request(stream: &TcpStream) -> Option<(String, String, Vec<(String, String)>, Vec<u8>)> {
        let mut r = BufReader::new(stream.try_clone().ok()?);
        let mut first = String::new();
        r.read_line(&mut first).ok()?;
        let mut parts = first.split_whitespace();
        let method = parts.next()?.to_string();
        let path = parts.next()?.to_string();
        let mut headers = Vec::new();
        let mut len = 0usize;
        loop {
            let mut l = String::new();
            if r.read_line(&mut l).ok()? == 0 {
                break;
            }
            let l = l.trim_end();
            if l.is_empty() {
                break;
            }
            if let Some((k, v)) = l.split_once(':') {
                let k = k.trim().to_ascii_lowercase();
                let v = v.trim().to_string();
                if k == "content-length" {
                    len = v.parse().unwrap_or(0);
                }
                headers.push((k, v));
            }
        }
        let mut body = vec![0u8; len];
        r.read_exact(&mut body).ok()?;
        Some((method, path, headers, body))
    }

    pub fn write_response(mut stream: &TcpStream, status: u16, ctype: &str, body: &[u8]) {
        let head = format!("HTTP/1.1 {status} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }

    #[path = "../../../orkestra-agent/tests/support/fake_chat.rs"]
    pub mod fake_chat;
}

use ajan_destek::fake_chat::{FakeChat, Step};

/// The agent built next to the tests; an old binary would test old code: refused.
fn agent_exe() -> PathBuf {
    let exe = root().join("target/debug/orkestra-agent.exe");
    assert!(exe.is_file(), "build the agent first: cargo build -p orkestra-agent ({})", exe.display());
    let built = std::fs::metadata(&exe).unwrap().modified().unwrap();
    for e in std::fs::read_dir(root().join("crates/orkestra-agent/src")).unwrap().flatten() {
        let src = e.metadata().unwrap().modified().unwrap();
        assert!(built >= src, "target/debug/orkestra-agent.exe is older than {}: cargo build -p orkestra-agent", e.path().display());
    }
    exe
}

/// Runs the agent once (`--prompt`) with this core as its core; returns (exit code, stdout, stderr).
fn run_agent(r: &Running, home: &Path, work: &Path, args: &[&str]) -> std::sync::mpsc::Receiver<(i32, String, String)> {
    std::fs::write(home.join("daemon.json"), json!({"port": r.port, "pid": std::process::id()}).to_string()).unwrap();
    std::fs::write(home.join("token"), &r.token).unwrap();
    let mut cmd = std::process::Command::new(agent_exe());
    cmd.env("ORKESTRA_HOME", home)
        .env_remove("ORKESTRA_TERMINAL_ID")
        .current_dir(work)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = cmd.spawn().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let out = child.wait_with_output().unwrap();
        let _ = tx.send((out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned()));
    });
    rx
}

#[test]
fn agent_write_waits_for_the_gate_in_the_strictest_mode() {
    run("ajan-kapi", |home| async move {
        let r = start(&home).await;
        on(&r);
        set(&r, "permissions.mode", json!("sorar"));
        let work = home.join("is");
        std::fs::create_dir_all(&work).unwrap();
        for (answer, written) in [(false, false), (true, true)] {
            let _ = std::fs::remove_file(work.join("yeni.txt"));
            let chat = FakeChat::start(vec![Step::call("w1", "write", json!({"path": "yeni.txt", "content": "x"})), Step::text("bitti")], "");
            let rx = run_agent(&r, &home, &work, &["--base-url", &chat.url, "--model", "m", "--context", "32000", "--prompt", "yaz"]);
            // Expected: a card for local.tool.gate with kind write; nothing written before the answer.
            let deadline = Instant::now() + Duration::from_secs(60);
            let card = loop {
                let l = ok(&r, "approval.list", json!({})).await;
                if let Some(c) = l["approvals"].as_array().and_then(|a| a.first()).cloned() {
                    break c;
                }
                assert!(Instant::now() < deadline, "the agent's write asked nothing");
                tokio::time::sleep(Duration::from_millis(50)).await;
            };
            assert_eq!(card["command_id"], "local.tool.gate", "{card}");
            assert_eq!(card["params"]["kind"], "write", "{card}");
            assert!(!work.join("yeni.txt").exists(), "written before the answer");
            ok(&r, "approval.respond", json!({"approval_id": card["approval_id"], "approve": answer})).await;
            let (code, out, err) = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(60)).unwrap()).await.unwrap();
            assert_eq!(code, 0, "{out}\n{err}");
            assert_eq!(work.join("yeni.txt").exists(), written, "approve={answer}: {out}\n{err}");
        }
        r.stop().await;
    });
}

#[test]
fn agent_takes_its_model_from_local_start() {
    run("ajan-uc", |home| async move {
        let r = start(&home).await;
        on(&r);
        let chat = FakeChat::start(vec![Step::text("merhaba")], "");
        ok(&r, "local.endpoints", json!({"action": "add", "name": "sahte", "url": chat.url, "model": "uc-modeli", "context": 32000, "tools": true})).await;
        ok(&r, "local.use", json!({"endpoint": "sahte"})).await;
        let work = home.join("is");
        std::fs::create_dir_all(&work).unwrap();
        let rx = run_agent(&r, &home, &work, &["--prompt", "selam"]);
        let (code, out, err) = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(60)).unwrap()).await.unwrap();
        assert_eq!(code, 0, "{out}\n{err}");
        // Expected: one model request, with the endpoint's model name.
        let reqs = chat.reqs();
        assert_eq!(reqs.len(), 1, "{reqs:?}");
        assert_eq!(reqs[0]["model"], "uc-modeli", "{}", reqs[0]);
        assert!(out.contains("merhaba"), "{out}");
        r.stop().await;
    });
}

#[test]
fn agent_opens_in_an_orkestra_terminal_and_shows_in_the_tree() {
    run("ajan-ac", |home| async move {
        let r = start(&home).await;
        on(&r);
        agent_exe();
        let work = home.join("is");
        std::fs::create_dir_all(&work).unwrap();
        let l = ok(&r, "agent.launch", json!({"program": "orkestra", "cwd": work.display().to_string()})).await;
        let tid = l["terminal"]["id"].clone();
        assert_eq!(l["terminal"]["agent"], "orkestra", "{l}");
        assert_eq!(l["resumable"], true, "{l}");
        // The program is the agent next to the core, given with its full path.
        assert!(l["program"].as_str().unwrap().ends_with("orkestra-agent.exe"), "{l}");
        let tree = ok(&r, "tree.show", json!({})).await.to_string();
        assert!(tree.contains(&format!("\"terminal_id\":{tid}")), "{tree}");
        ok(&r, "terminal.close", json!({"terminal_id": tid, "confirm": true})).await;
        r.stop().await;
    });
}

async fn cards(r: &Running) -> Vec<Value> {
    ok(r, "approval.list", json!({})).await["approvals"].as_array().cloned().unwrap_or_default()
}

#[test]
fn local_start_from_an_agent_never_waits_for_approval() {
    run("start-onay", |home| async move {
        let r = start(&home).await;
        on(&r);
        set(&r, "permissions.mode", json!("sorar"));
        ok(&r, "local.endpoints", json!({"action": "add", "name": "uc", "url": "http://127.0.0.1:1234/v1"})).await;
        ok(&r, "local.use", json!({"endpoint": "uc"})).await;
        // Expected: an agent's local.start in the strictest mode answers at once, no card.
        let call = {
            let (port, token) = (r.port, r.token.clone());
            tokio::task::spawn_blocking(move || {
                let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                    .header("Authorization", &format!("Bearer {token}"))
                    .send_json(json!({"id": "local.start", "params": {}, "actor": "agent:7"}))
                    .unwrap();
                serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
            })
        };
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let open = cards(&r).await;
        if !call.is_finished() {
            for c in &open {
                ok(&r, "approval.respond", json!({"approval_id": c["approval_id"], "approve": false})).await;
            }
        }
        let v = call.await.unwrap();
        assert!(open.is_empty(), "local.start asked: {open:?}");
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["result"]["source"], "endpoint", "{v}");
        r.stop().await;
    });
}

#[test]
fn agent_write_in_a_restricted_folder_asks_once() {
    run("tek-kart", |home| async move {
        let r = start(&home).await;
        on(&r);
        let work = home.join("gizli");
        std::fs::create_dir_all(&work).unwrap();
        set(&r, "restricted_folders.enabled", json!(true));
        set(&r, "permission.restricted_folders", json!(work.display().to_string()));
        set(&r, "permissions.mode", json!("sorar"));
        let target = work.join("x.txt").display().to_string();
        let call = {
            let (port, token) = (r.port, r.token.clone());
            tokio::task::spawn_blocking(move || {
                let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                    .header("Authorization", &format!("Bearer {token}"))
                    .send_json(json!({"id": "local.tool.gate", "params": {"tool": "write", "kind": "write", "paths": [target]}, "actor": "agent:7"}))
                    .unwrap();
                serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
            })
        };
        // Expected: exactly one card; after it is approved no second card, decision allow.
        let deadline = Instant::now() + Duration::from_secs(10);
        let first = loop {
            let c = cards(&r).await;
            if !c.is_empty() {
                break c;
            }
            assert!(Instant::now() < deadline, "no card");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(first.len(), 1, "{first:?}");
        ok(&r, "approval.respond", json!({"approval_id": first[0]["approval_id"], "approve": true})).await;
        tokio::time::sleep(Duration::from_millis(800)).await;
        let second = cards(&r).await;
        for c in &second {
            ok(&r, "approval.respond", json!({"approval_id": c["approval_id"], "approve": true})).await;
        }
        let v = call.await.unwrap();
        assert!(second.is_empty(), "a second card: {second:?}");
        assert_eq!(v["result"]["decision"], "allow", "{v}");
        assert_eq!(v["result"]["asked"], true, "{v}");
        r.stop().await;
    });
}

#[test]
fn card_package_that_sees_no_device_suggests_the_next() {
    run("aygit", |home| async move {
        let r = start(&home).await;
        on(&r);
        let dir = home.join("engines/t1/kart");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(env!("CARGO_BIN_EXE_orkestra-sahte-motor"), dir.join("llama-server.exe")).unwrap();
        std::fs::create_dir_all(home.join("local")).unwrap();
        std::fs::write(
            home.join("local/engines.toml"),
            "version = \"t1\"\nbase = \"http://127.0.0.1:1\"\n[[package]]\nname = \"kart\"\nbackend = \"cuda\"\ngpu = true\norder = 1\nfile = \"a.zip\"\n[[package]]\nname = \"islemci\"\nbackend = \"cpu\"\norder = 2\nfile = \"b.zip\"\n",
        )
        .unwrap();
        // With a device the card package stays recommended.
        let s = ok(&r, "local.engine.status", json!({})).await;
        assert_eq!(s["recommended"]["package"], "kart", "{s}");
        // Expected: no device → the next package, with the reason.
        std::fs::write(dir.join("no-devices"), b"").unwrap();
        let s = ok(&r, "local.engine.status", json!({})).await;
        assert_eq!(s["recommended"]["package"], "islemci", "{s}");
        assert!(s["recommended"]["reason"].as_str().unwrap().contains("--list-devices"), "{s}");
        r.stop().await;
    });
}

#[test]
fn quiet_program_unloads_a_running_engine() {
    run("sessiz-kapat", |home| async move {
        let r = start(&home).await;
        on(&r);
        install_fake_engine(&home, "t1");
        let m = fake_model(&home, "q.gguf", json!({"load_ms": 100}));
        ok(&r, "local.use", json!({"path": m.display().to_string()})).await;
        *r.daemon.local.test_quiet_ms.lock().unwrap() = Some(300);
        ok(&r, "local.start", json!({})).await;
        let pid = ok(&r, "local.status", json!({})).await["engine"]["pid"].as_u64().unwrap();
        // Quiet mode turned on while the engine runs, with this test program listed.
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
        set(&r, "agents.quiet_programs", json!(me));
        set(&r, "quiet.enabled", json!(true));
        let st = wait_engine(&r, "stopped", 15).await;
        assert!(st["engine"]["stop_reason"].as_str().unwrap_or("").starts_with("quiet"), "{st}");
        assert!(!alive(pid), "engine {pid} alive after the quiet stop");
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// Gerçek-1 küçük kusurlar: görüntü eki dosyası (kusur 2) ve ajan terminalinin başlığı (kusur 3)
// ---------------------------------------------------------------------------------------------

#[test]
fn vision_projector_is_no_model_and_shows_beside_its_model() {
    run("goruntu-eki", |home| async move {
        let r = start(&home).await;
        on(&r);
        let lms = home.join("lmstudio");
        let dir = lms.join("pub/Qwen-GGUF");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Qwen-Q4.gguf"), vec![1u8; 2048]).unwrap();
        std::fs::write(dir.join("mmproj-F16.gguf"), vec![2u8; 512]).unwrap();
        // The name only holds the word (not at the start), in another case.
        std::fs::write(dir.join("Qwen-MMProj-BF16.gguf"), vec![3u8; 512]).unwrap();
        // A projector with no model beside it.
        let lone = lms.join("pub/yalniz");
        std::fs::create_dir_all(&lone).unwrap();
        std::fs::write(lone.join("mmproj-yalniz.gguf"), vec![4u8; 256]).unwrap();
        set(&r, "local.lmstudio_dir", json!(lms.display().to_string()));

        let l = ok(&r, "local.list", json!({})).await;
        // Expected: 1 model (not 4 files); its 2 attachments; the lone one listed apart.
        let inst = l["installed"].as_array().unwrap();
        assert_eq!(inst.len(), 1, "yalnız model: {l}");
        assert_eq!(inst[0]["id"], "Qwen-Q4", "{l}");
        let att: Vec<String> = inst[0]["attachments"].as_array().unwrap().iter().map(|a| a["file"].as_str().unwrap().to_string()).collect();
        assert_eq!(att, vec!["Qwen-MMProj-BF16.gguf".to_string(), "mmproj-F16.gguf".to_string()], "{l}");
        assert_eq!(inst[0]["attachments"][0]["label"], "görüntü eki", "{l}");
        assert_eq!(l["orphan_attachments"].as_array().unwrap().len(), 1, "{l}");
        assert_eq!(l["orphan_attachments"][0]["file"], "mmproj-yalniz.gguf", "{l}");

        // local.use refuses each way of naming a projector, says why, and the choice stays empty.
        let by_id = err(&r, "local.use", json!({"model": "mmproj-F16"})).await;
        assert_eq!(by_id["code"], "not_a_model", "{by_id}");
        assert!(by_id["message"].as_str().unwrap().contains("görüntü eki"), "neden söylenmeli: {by_id}");
        let by_path = err(&r, "local.use", json!({"path": dir.join("mmproj-F16.gguf").display().to_string()})).await;
        assert_eq!(by_path["code"], "not_a_model", "{by_path}");
        let upper = err(&r, "local.use", json!({"path": dir.join("Qwen-MMProj-BF16.gguf").display().to_string()})).await;
        assert_eq!(upper["code"], "not_a_model", "{upper}");
        assert_eq!(r.core.setting("local.model", None).as_str().unwrap_or(""), "", "seçim değişmemeli");
        // A start with a projector already stored as the choice (older state) is refused too.
        set(&r, "local.model", json!(dir.join("mmproj-F16.gguf").display().to_string()));
        let st = err(&r, "local.start", json!({})).await;
        assert_eq!(st["code"], "not_a_model", "{st}");
        // The real model still works.
        let u = ok(&r, "local.use", json!({"model": "Qwen-Q4"})).await;
        assert_eq!(PathBuf::from(u["path"].as_str().unwrap()), dir.join("Qwen-Q4.gguf"), "{u}");
        r.stop().await;
    });
}

#[test]
fn companion_rule_is_catalog_data_not_code() {
    run("goruntu-eki-veri", |home| async move {
        let r = start(&home).await;
        on(&r);
        // A user catalog with its own pattern: `mmproj` is then an ordinary name, `-eslik-` is the companion.
        std::fs::create_dir_all(home.join("local")).unwrap();
        std::fs::write(home.join("local/models.toml"), "companion_patterns = [\"-eslik-\"]\n").unwrap();
        let lms = home.join("lmstudio/pub/m");
        std::fs::create_dir_all(&lms).unwrap();
        std::fs::write(lms.join("a-Q4.gguf"), vec![1u8; 64]).unwrap();
        std::fs::write(lms.join("a-eslik-x.gguf"), vec![1u8; 64]).unwrap();
        std::fs::write(lms.join("mmproj-b.gguf"), vec![1u8; 64]).unwrap();
        set(&r, "local.lmstudio_dir", json!(home.join("lmstudio").display().to_string()));
        let l = ok(&r, "local.list", json!({})).await;
        let ids: Vec<String> = l["installed"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_string()).collect();
        assert_eq!(ids, vec!["a-Q4".to_string(), "mmproj-b".to_string()], "{l}");
        // A user catalog that says nothing about it keeps the built-in rule.
        std::fs::write(home.join("local/models.toml"), "hf_base = \"http://127.0.0.1:1\"\n").unwrap();
        let l = ok(&r, "local.list", json!({})).await;
        let ids: Vec<String> = l["installed"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_string()).collect();
        assert_eq!(ids, vec!["a-Q4".to_string(), "a-eslik-x".to_string()], "{l}");
        r.stop().await;
    });
}

#[test]
fn agent_terminal_title_is_the_agent_name_and_model_with_state_signs() {
    run("ajan-baslik", |home| async move {
        let r = start(&home).await;
        on(&r);
        agent_exe();
        let chat = FakeChat::start(vec![Step::text("merhaba")], "");
        ok(&r, "local.endpoints", json!({"action": "add", "name": "sahte", "url": chat.url, "model": "uc-modeli", "context": 32000, "tools": true})).await;
        ok(&r, "local.use", json!({"endpoint": "sahte"})).await;
        std::fs::write(home.join("daemon.json"), json!({"port": r.port, "pid": std::process::id()}).to_string()).unwrap();
        std::fs::write(home.join("token"), &r.token).unwrap();
        let work = home.join("is");
        std::fs::create_dir_all(&work).unwrap();
        let l = ok(&r, "agent.launch", json!({"program": "orkestra", "cwd": work.display().to_string()})).await;
        let tid = l["terminal"]["id"].clone();
        // Expected: within 30 s the terminal's title is exactly "Orkestra ajanı · uc-modeli" (the
        // state sign in front is cut off by [title_marks]; the path of the exe is gone).
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut last: Value;
        loop {
            let list = ok(&r, "terminal.list", json!({})).await;
            let t = list["terminals"].as_array().unwrap().iter().find(|t| t["id"] == tid).cloned().unwrap_or(Value::Null);
            last = t["osc_title"].clone();
            if last == json!("Orkestra ajanı · uc-modeli") {
                // The sign says the agent waits: the title-derived state is idle (status from the sign or OSC 7501).
                break;
            }
            assert!(Instant::now() < deadline, "başlık gelmedi; son osc_title: {last} / terminal: {t}");
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        assert_eq!(last, json!("Orkestra ajanı · uc-modeli"));
        ok(&r, "terminal.close", json!({"terminal_id": tid, "confirm": true})).await;
        r.stop().await;
    });
}
