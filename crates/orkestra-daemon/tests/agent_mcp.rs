//! INT-008 karar 11, 12, 13 on a real core with stand-ins only: the commands `agent.mcp.*` (files, no server),
//! the model's `vision` field, the gate for external tool calls (the permission matrix). No real engine,
//! no real tool server.

use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SECRET_ENV: &str = "ORTAM-GIZLI-1a2b3c4d-sentinel";
const SECRET_HEAD: &str = "BASLIK-GIZLI-9f8e7d6c-sentinel";
const SECRET_URL: &str = "URL-GIZLI-5e4d3c2b-sentinel";

fn run<F, Fut>(tag: &str, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let p = std::env::temp_dir().join(format!("orkestra-mcp-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&p).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(body(p.clone()));
    rt.shutdown_timeout(Duration::from_secs(15));
    let _ = std::fs::remove_dir_all(&p);
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(root().join("agents/orkestra.toml"), dir.join("orkestra.toml")).unwrap();
    dir
}

async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    set(&r, "local.lmstudio_dir", json!("-"));
    // Never the real graphics card: a fake memory file (plenty free; a test overwrites it).
    *r.daemon.local.test_gpu_file.lock().unwrap() = Some(home.join("gpu.json"));
    std::fs::write(home.join("gpu.json"), r#"{"name":"Sahte Kart","total_mb":16303,"free_mb":15000}"#).unwrap();
    r
}

fn set(r: &Running, key: &str, v: Value) {
    r.core.write_setting_as(key, "", Some(&v), "user:cli", None).unwrap();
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

const MCP_JSON: &str = r#"{ "mcpServers": {
    "dosyalar": { "command": "node", "args": ["a.js", "--anahtar", "ARG-DEGER"], "env": { "API_ANAHTARI": "ORTAM-GIZLI-1a2b3c4d-sentinel", "DIL": "tr" } },
    "uzak": { "url": "https://kullanici:parola@uzak.example:8443/mcp?token=URL-GIZLI-5e4d3c2b-sentinel#x", "headers": { "Authorization": "BASLIK-GIZLI-9f8e7d6c-sentinel" } },
    "kapali": { "command": "x", "disabled": true },
    "bozuk": {}
} }"#;

fn all_secrets_absent(v: &Value) {
    let t = v.to_string();
    for s in [SECRET_ENV, SECRET_HEAD, SECRET_URL, "ARG-DEGER", "parola"] {
        assert!(!t.contains(s), "{s} leaked into {t}");
    }
}

// d01: the four commands are invisible while the feature is off, and exist when it is on.
#[test]
fn d01_commands_follow_the_feature_switch() {
    run("ozellik", |home| async move {
        let r = start(&home).await;
        for id in ["agent.mcp.list", "agent.mcp.reload"] {
            assert_eq!(err(&r, id, json!({})).await["code"], "feature_off", "{id}");
        }
        for id in ["agent.mcp.enable", "agent.mcp.disable"] {
            assert_eq!(err(&r, id, json!({"name": "x"})).await["code"], "feature_off", "{id}");
        }
        set(&r, "local_models.enabled", json!(true));
        let l = ok(&r, "agent.mcp.list", json!({})).await;
        assert_eq!(l["file_found"], false, "{l}");
        assert_eq!(l["servers"], json!([]), "{l}");
        r.stop().await;
    });
}

// d02: list shows names, transports and state; values of env, headers, args and the URL's secret parts appear nowhere;
// enable and disable write only the state file; reload counts; the user's file is never rewritten.
#[test]
fn d02_list_enable_disable_reload_over_files() {
    run("liste", |home| async move {
        let r = start(&home).await;
        set(&r, "local_models.enabled", json!(true));
        std::fs::write(home.join("mcp.json"), MCP_JSON).unwrap();
        let l = ok(&r, "agent.mcp.list", json!({})).await;
        all_secrets_absent(&l);
        let by = |l: &Value, n: &str| l["servers"].as_array().unwrap().iter().find(|s| s["name"] == n).cloned().unwrap();
        assert_eq!(l["servers"].as_array().unwrap().len(), 4, "{l}");
        let d = by(&l, "dosyalar");
        assert_eq!((d["transport"].clone(), d["enabled"].clone(), d["command"].clone(), d["args_count"].clone()), (json!("stdio"), json!(true), json!("node"), json!(3)), "{d}");
        let mut names: Vec<String> = d["env_names"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect();
        names.sort();
        assert_eq!(names, vec!["API_ANAHTARI".to_string(), "DIL".to_string()], "names are shown, values never");
        let u = by(&l, "uzak");
        assert_eq!((u["transport"].clone(), u["url"].clone(), u["header_names"].clone()), (json!("http"), json!("https://uzak.example:8443/mcp"), json!(["Authorization"])), "{u}");
        assert_eq!(by(&l, "kapali")["disabled_by"], "file");
        assert!(by(&l, "bozuk")["problem"].as_str().unwrap().contains("no command or url"));

        // disable → state file; list says so; mcp.json is byte for byte the same.
        let d1 = ok(&r, "agent.mcp.disable", json!({"name": "dosyalar"})).await;
        assert_eq!(d1, json!({"name": "dosyalar", "enabled": false, "changed": true}));
        assert_eq!(ok(&r, "agent.mcp.disable", json!({"name": "dosyalar"})).await["changed"], false, "idempotent");
        let l = ok(&r, "agent.mcp.list", json!({})).await;
        assert_eq!((by(&l, "dosyalar")["enabled"].clone(), by(&l, "dosyalar")["disabled_by"].clone()), (json!(false), json!("state")));
        let state: Value = serde_json::from_str(&std::fs::read_to_string(home.join("mcp-state.json")).unwrap()).unwrap();
        assert_eq!(state["disabled"], json!(["dosyalar"]));
        assert_eq!(std::fs::read_to_string(home.join("mcp.json")).unwrap(), MCP_JSON, "the user's file is not rewritten");
        let e = ok(&r, "agent.mcp.enable", json!({"name": "dosyalar"})).await;
        assert_eq!(e, json!({"name": "dosyalar", "enabled": true, "changed": true}));

        // errors
        assert_eq!(err(&r, "agent.mcp.enable", json!({"name": "yok-boyle"})).await["code"], "not_found");
        assert_eq!(err(&r, "agent.mcp.enable", json!({"name": "kapali"})).await["code"], "file_disabled");
        assert_eq!(err(&r, "agent.mcp.disable", json!({})).await["code"], "bad_params");

        // reload: the counter counts; an invalid file is refused and leaves no mark.
        let r1 = ok(&r, "agent.mcp.reload", json!({})).await;
        assert_eq!((r1["servers"].clone(), r1["reload"].clone()), (json!(4), json!(1)), "{r1}");
        assert_eq!(ok(&r, "agent.mcp.reload", json!({})).await["reload"], 2);
        std::fs::write(home.join("mcp.json"), "{bozuk").unwrap();
        assert_eq!(err(&r, "agent.mcp.reload", json!({})).await["code"], "invalid_file");
        let state: Value = serde_json::from_str(&std::fs::read_to_string(home.join("mcp-state.json")).unwrap()).unwrap();
        assert_eq!(state["reload"], 2, "{state}");
        let l = ok(&r, "agent.mcp.list", json!({})).await;
        assert!(l["file_error"].as_str().unwrap().contains("not JSON"), "{l}");
        r.stop().await;
    });
}

// d03: the live status of agent sessions is merged; a status file of a dead process is removed. The list (and the
// status file the agent wrote, which holds names only) never carries a value.
#[test]
fn d03_live_status_is_merged_and_dead_files_are_removed() {
    run("canli", |home| async move {
        let r = start(&home).await;
        set(&r, "local_models.enabled", json!(true));
        std::fs::write(home.join("mcp.json"), MCP_JSON).unwrap();
        let dir = home.join("mcp-status");
        std::fs::create_dir_all(&dir).unwrap();
        let live = json!({ "pid": std::process::id(), "session": "canli-1", "servers": [
            { "name": "dosyalar", "state": "running", "tools": 7, "error": null, "skipped": ["x: atlandı"] },
            { "name": "uzak", "state": "failed", "tools": 0, "error": "HTTP 401", "skipped": [] } ] });
        std::fs::write(dir.join("canli-1.json"), live.to_string()).unwrap();
        // A pid that cannot be a process: 4_000_000_001 does not fit a real pid.
        std::fs::write(dir.join("olu-2.json"), json!({ "pid": 4_000_000_001u64, "session": "olu-2", "servers": [{ "name": "dosyalar", "state": "running", "tools": 99 }] }).to_string()).unwrap();
        let l = ok(&r, "agent.mcp.list", json!({})).await;
        assert_eq!(l["sessions"], 1, "{l}");
        let d = l["servers"].as_array().unwrap().iter().find(|s| s["name"] == "dosyalar").unwrap();
        assert_eq!(d["sessions"].as_array().unwrap().len(), 1, "{d}");
        assert_eq!((d["sessions"][0]["state"].clone(), d["sessions"][0]["tools"].clone()), (json!("running"), json!(7)));
        let u = l["servers"].as_array().unwrap().iter().find(|s| s["name"] == "uzak").unwrap();
        assert_eq!(u["sessions"][0]["error"], "HTTP 401");
        assert!(!dir.join("olu-2.json").exists(), "the file of a dead process is removed");
        assert!(dir.join("canli-1.json").exists());
        all_secrets_absent(&l);
        r.stop().await;
    });
}

async fn card(r: &Running) -> Value {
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

fn gate_waits(r: &Running, params: Value) -> tokio::task::JoinHandle<Value> {
    let (port, token) = (r.port, r.token.clone());
    tokio::task::spawn_blocking(move || {
        let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({"id": "local.tool.gate", "params": params, "actor": "user:cli"}))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
    })
}

// d04 (karar 13): the permission matrix of an external tool call at the four levels. Written before running:
// a hit (`mcp__x__send_message`, rule gonderim.baglanti-gonder) and a non-hit (`mcp__x__list_items`);
// sorar asks 2 of 2, kritik 1 (the hit), program 1 (the hit), tam 0 => 4 cards in all.
#[test]
fn d04_connector_gate_matrix() {
    run("matris", |home| async move {
        let r = start(&home).await;
        set(&r, "local_models.enabled", json!(true));
        let expect = [("sorar", [true, true]), ("kritik", [true, false]), ("program", [true, false]), ("tam", [false, false])];
        let tools = ["mcp__x__send_message", "mcp__x__list_items"];
        let mut cards = 0;
        for (level, asks) in expect {
            set(&r, "permissions.mode", json!(level));
            for (tool, want) in tools.iter().zip(asks) {
                let params = json!({"tool": tool, "kind": "connector", "paths": []});
                if want {
                    let pending = gate_waits(&r, params);
                    let c = card(&r).await;
                    if *tool == "mcp__x__send_message" && level != "sorar" {
                        assert_eq!(c["params"]["rule"], "gonderim.baglanti-gonder", "{level}: {c}");
                    }
                    ok(&r, "approval.respond", json!({"approval_id": c["approval_id"], "approve": true})).await;
                    let v = pending.await.unwrap();
                    assert_eq!((v["result"]["decision"].clone(), v["result"]["asked"].clone()), (json!("allow"), json!(true)), "{level} {tool}: {v}");
                    cards += 1;
                } else {
                    let g = ok(&r, "local.tool.gate", params).await;
                    assert_eq!((g["decision"].clone(), g["asked"].clone()), (json!("allow"), json!(false)), "{level} {tool}: {g}");
                }
            }
        }
        assert_eq!(cards, 4, "sorar 2 + kritik 1 + program 1 + tam 0");
        // A refusal is a deny.
        set(&r, "permissions.mode", json!("kritik"));
        let pending = gate_waits(&r, json!({"tool": "mcp__x__delete_file", "kind": "connector"}));
        let c = card(&r).await;
        assert_eq!(c["params"]["category"], "gonderim", "{c}");
        ok(&r, "approval.respond", json!({"approval_id": c["approval_id"], "approve": false})).await;
        assert_eq!(pending.await.unwrap()["result"]["decision"], "deny");
        // The user turned the category off: a hit no longer asks.
        set(&r, "permissions.critical.gonderim", json!(false));
        let g = ok(&r, "local.tool.gate", json!({"tool": "mcp__x__send_message", "kind": "connector"})).await;
        assert_eq!(g["asked"], false, "{g}");
        r.stop().await;
    });
}

fn install_fake_engine(home: &Path) -> PathBuf {
    let dir = home.join("engines").join("t1").join("cpu");
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("llama-server.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_orkestra-sahte-motor"), &exe).unwrap();
    exe
}

// d05 (karar 11): a model whose folder holds a vision projector is started with `--mmproj` and says `vision: true`;
// without a projector it says false; an endpoint carries the flag the user gave; the long edge limit of the pictures
// (`hands.image_long_edge`) is part of the `agent` block.
#[test]
fn d05_vision_field_of_the_model_record() {
    run("gorsel", |home| async move {
        let r = start(&home).await;
        set(&r, "local_models.enabled", json!(true));
        let exe = install_fake_engine(&home);
        let dir = home.join("modeller");
        std::fs::create_dir_all(&dir).unwrap();
        let plain = dir.join("duz.gguf");
        std::fs::write(&plain, json!({"load_ms": 100, "tools": true}).to_string()).unwrap();
        ok(&r, "local.use", json!({"path": plain.display().to_string()})).await;
        let s = ok(&r, "local.start", json!({})).await;
        assert_eq!(s["vision"], false, "{s}");
        assert_eq!(s["agent"]["image_long_edge"], 1568, "{s}");
        assert!(!std::fs::read_to_string(exe.parent().unwrap().join("last-args.txt")).unwrap().contains("--mmproj"));
        ok(&r, "local.stop", json!({})).await;

        let vdir = home.join("gorselli");
        std::fs::create_dir_all(&vdir).unwrap();
        let vm = vdir.join("model-V.gguf");
        std::fs::write(&vm, json!({"load_ms": 100, "tools": true}).to_string()).unwrap();
        let pj = vdir.join("mmproj-F16.gguf");
        std::fs::write(&pj, vec![1u8; 64]).unwrap();
        ok(&r, "local.use", json!({"path": vm.display().to_string()})).await;
        let s = ok(&r, "local.start", json!({})).await;
        assert_eq!(s["vision"], true, "{s}");
        let args = std::fs::read_to_string(exe.parent().unwrap().join("last-args.txt")).unwrap();
        assert!(args.contains(&format!("--mmproj\n{}", pj.display())), "{args}");
        ok(&r, "local.stop", json!({})).await;

        // An endpoint: the flag is the user's.
        ok(&r, "local.endpoints", json!({"action": "add", "name": "gozlu", "url": "http://127.0.0.1:9/v1", "vision": true})).await;
        ok(&r, "local.endpoints", json!({"action": "add", "name": "gozsuz", "url": "http://127.0.0.1:9/v1"})).await;
        ok(&r, "local.use", json!({"endpoint": "gozlu"})).await;
        assert_eq!(ok(&r, "local.start", json!({})).await["vision"], true);
        ok(&r, "local.use", json!({"endpoint": "gozsuz"})).await;
        assert_eq!(ok(&r, "local.start", json!({})).await["vision"], false);
        // The catalog record has the field (unknown = null).
        let l = ok(&r, "local.list", json!({})).await;
        assert!(l["catalog"].as_array().unwrap().iter().all(|m| m.get("vision").is_some()), "{l}");
        r.stop().await;
    });
}

// d06 (karar 11, fit): the vision projector takes card memory. Expected, written before running: with 700 MB free,
// a 100 MiB model fits alone (need 100 + 512 = 612 MiB), and with a 100 MiB projector next to it it does not
// (712 MiB): `does_not_fit` and no engine process; `force` loads it.
#[test]
fn d06_projector_counts_in_the_fit_check() {
    run("sigma", |home| async move {
        let r = start(&home).await;
        set(&r, "local_models.enabled", json!(true));
        install_fake_engine(&home);
        std::fs::write(home.join("gpu.json"), r#"{"name":"Sahte Kart","total_mb":8000,"free_mb":700}"#).unwrap();
        let dir = home.join("sigan");
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("buyuk.gguf");
        std::fs::File::create(&model).unwrap().set_len(100 * 1024 * 1024).unwrap();
        ok(&r, "local.use", json!({"path": model.display().to_string()})).await;
        // Control: the model alone fits.
        let s = ok(&r, "local.start", json!({})).await;
        assert_eq!(s["vision"], false, "{s}");
        ok(&r, "local.stop", json!({})).await;
        // With the projector it does not.
        let pj = dir.join("mmproj-F16.gguf");
        std::fs::File::create(&pj).unwrap().set_len(100 * 1024 * 1024).unwrap();
        let e = err(&r, "local.start", json!({})).await;
        assert_eq!(e["code"], "does_not_fit", "{e}");
        let st = ok(&r, "local.status", json!({})).await;
        assert_ne!(st["engine"]["state"], "running", "{st}");
        // force passes.
        let s = ok(&r, "local.start", json!({"force": true})).await;
        assert_eq!(s["vision"], true, "{s}");
        ok(&r, "local.stop", json!({})).await;
        r.stop().await;
    });
}
