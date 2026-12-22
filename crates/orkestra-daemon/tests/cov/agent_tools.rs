//! Registry rule (c) for registry/commands/ask.toml and task.toml (INT-008, ajan araçları): every `ask.*` and `task.*`
//! command once, successfully. The deeper tests live in tests/agent_tools.rs.

use super::super::ok;
use orkestra_daemon::Running;
use serde_json::json;
use std::path::Path;
use std::time::Duration;

pub async fn run(r: &Running, _home: &Path) {
    r.core.write_setting_as("agent_tools.enabled", "", Some(&json!(true)), "user:cli", None).unwrap();
    let term = ok(r, "agent.launch", json!({ "program": "claude" })).await["terminal"]["id"].as_u64().unwrap();
    let asked = {
        let (port, token) = (r.port, r.token.clone());
        tokio::task::spawn_blocking(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
            let mut resp = agent
                .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                .header("Authorization", &format!("Bearer {token}"))
                .send_json(json!({ "id": "ask.user", "params": { "question": "Hangi dal?", "options": ["a", "b"] }, "actor": "user:cli" }))
                .unwrap();
            serde_json::from_str::<serde_json::Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or_default()
        })
    };
    let mut id = String::new();
    for _ in 0..100 {
        let l = ok(r, "ask.list", json!({})).await;
        if let Some(a) = l["asks"].as_array().and_then(|a| a.first()) {
            id = a["ask_id"].as_str().unwrap().to_string();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!id.is_empty(), "ask.user never listed its card");
    ok(r, "ask.answer", json!({ "ask_id": id, "answer": "b" })).await;
    let v = asked.await.unwrap();
    assert_eq!((v["ok"].clone(), v["result"]["answer"].clone()), (json!(true), json!("b")), "{v}");
    ok(r, "task.set", json!({ "terminal_id": term, "items": [{ "text": "bir" }, { "text": "iki", "status": "suruyor" }] })).await;
    ok(r, "task.list", json!({ "terminal_id": term })).await;
    ok(r, "task.update", json!({ "terminal_id": term, "id": "2", "status": "bitti" })).await;
    ok(r, "task.clear", json!({ "terminal_id": term })).await;
    r.core.write_setting_as("agent_tools.enabled", "", Some(&json!(false)), "user:cli", None).unwrap();
}
