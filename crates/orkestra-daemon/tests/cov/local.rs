//! Registry rule (c) for registry/commands/local.toml (adım 5b). Every local.* command once
//! successfully, with stand-ins only: a fake LM Studio file, a fake engine folder (switch
//! only), an endpoint, a download that fails at once (closed port) and is then cancelled.
//! The deeper tests live in tests/yerel.rs.

#[allow(unused_imports)]
use super::super::{curl_line, ok};
use orkestra_daemon::Running;
use serde_json::json;
use std::path::Path;

pub async fn run(r: &Running, home: &Path) {
    let set = |k: &str, v: serde_json::Value| r.core.write_setting_as(k, "", Some(&v), "user:cli", None).unwrap();
    let lms = home.join("cov-lmstudio");
    let f = lms.join("pub/cov-GGUF/cov.gguf");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(&f, b"cov").unwrap();
    set("local.lmstudio_dir", json!(lms.display().to_string()));
    std::fs::create_dir_all(home.join("local")).unwrap();
    std::fs::write(home.join("local/models.toml"), "hf_base = \"http://127.0.0.1:1\"\n").unwrap();
    std::fs::write(home.join("gpu.json"), r#"{"name":"Sahte","total_mb":16303,"free_mb":15000}"#).unwrap();
    *r.daemon.local.test_gpu_file.lock().unwrap() = Some(home.join("gpu.json"));
    let fetch_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug");
    *r.daemon.local.test_bin_dir.lock().unwrap() = Some(fetch_dir);

    ok(r, "local.status", json!({})).await;
    let l = ok(r, "local.list", json!({})).await;
    assert_eq!(l["installed"][0]["from"], "lmstudio", "{l}");
    let p = ok(r, "local.pull", json!({"repo": "pub/cov-GGUF", "file": "cov.gguf"})).await;
    assert_eq!(p["already"], "lmstudio", "{p}");
    // A download that cannot reach its server, then stopped.
    let p = ok(r, "local.pull", json!({"repo": "pub/yok-GGUF", "file": "yok.gguf"})).await;
    ok(r, "local.pull.cancel", json!({"pull_id": p["pull_id"]})).await;
    // Orkestra's own file goes.
    let own = home.join("models/pub/sil-GGUF/sil.gguf");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, b"sil").unwrap();
    ok(r, "local.remove", json!({"model": "sil", "confirm": true})).await;
    ok(r, "local.endpoints", json!({"action": "add", "name": "cov", "url": "http://127.0.0.1:1234/v1"})).await;
    ok(r, "local.use", json!({"endpoint": "cov"})).await;
    let s = ok(r, "local.start", json!({})).await;
    assert_eq!(s["source"], "endpoint", "{s}");
    ok(r, "local.stop", json!({})).await;
    let eng = home.join("engines/cov/cpu");
    std::fs::create_dir_all(&eng).unwrap();
    std::fs::write(eng.join("llama-server.exe"), b"").unwrap();
    ok(r, "local.engine.status", json!({})).await;
    let u = ok(r, "local.engine.update", json!({"version": "cov", "package": "cpu"})).await;
    assert_eq!(u["switched"], true, "{u}");
    let g = ok(r, "local.tool.gate", json!({"tool": "read", "kind": "read"})).await;
    assert_eq!(g["decision"], "allow", "{g}");
    // INT-008 karar 12: the external tool server commands (files only; the deeper tests are in tests/agent_mcp.rs).
    std::fs::write(home.join("mcp.json"), r#"{"mcpServers":{"cov":{"command":"yok-boyle-bir-program"}}}"#).unwrap();
    let l = ok(r, "agent.mcp.list", json!({})).await;
    assert_eq!(l["servers"][0]["name"], "cov", "{l}");
    ok(r, "agent.mcp.disable", json!({"name": "cov"})).await;
    ok(r, "agent.mcp.enable", json!({"name": "cov"})).await;
    ok(r, "agent.mcp.reload", json!({})).await;
    let _ = std::fs::remove_file(home.join("mcp.json"));
    let _ = std::fs::remove_file(home.join("mcp-state.json"));
    // Back to the defaults the rest of the coverage run expects.
    set("local.model", json!(""));
}
