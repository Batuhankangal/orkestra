//! Registry rule (c) for registry/commands/advisor.toml (adım 5a): every advisor command is
//! invoked once successfully. advisor.note comes from the advisor's own terminal and
//! agent.turn.report from the watched agent's terminal (curl typed into each).

use super::super::{curl_line, ok};
use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};

async fn wait_json(path: &Path) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(t) = std::fs::read_to_string(path) {
            if let Ok(v) = serde_json::from_str::<Value>(&t) {
                return v;
            }
        }
        assert!(Instant::now() < deadline, "no answer in {}", path.display());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn from_terminal(r: &Running, home: &Path, tid: u64, tag: &str, id: &str, params: Value) -> Value {
    let (line, out) = curl_line(r, home, tag, &json!({ "id": id, "params": params, "actor": "user:cli" }));
    crate::prompt::wait_prompt(r, tid).await;
    ok(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    let v = wait_json(&out).await;
    assert_eq!(v["ok"], true, "{id} from terminal {tid} → {v}");
    v["result"].clone()
}

pub async fn run(r: &Running, home: &Path) {
    std::fs::write(
        home.join("agents").join("cov-danisman.toml"),
        "name = \"cov-danisman\"\ntitle = \"Advisor stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo\"]\n[member]\nprompt = \"cov-danisman {brief}\"\n",
    )
    .unwrap();
    let w = ok(r, "agent.launch", json!({ "program": "fake", "title": "cov-izlenen" })).await["terminal"]["id"].as_u64().unwrap();
    let a = ok(r, "advisor.attach", json!({ "terminal_id": w, "program": "cov-danisman" })).await["advisor"].clone();
    let t = a["advisor_terminal_id"].as_u64().unwrap();
    let id = a["advisor_id"].as_str().unwrap().to_string();
    ok(r, "advisor.list", json!({ "terminal_id": w })).await;
    let turn = from_terminal(r, home, w, "cov-adv-turn", "agent.turn.report", json!({ "source": "hook" })).await;
    assert_eq!(turn["advisors"], json!([id]), "{turn}");
    let n = from_terminal(r, home, t, "cov-adv-note", "advisor.note", json!({ "severity": "nit", "note": "kapsam sinamasi icin kucuk not" })).await;
    assert_eq!(n["delivered"], "card", "{n}");
    let d = ok(r, "advisor.detach", json!({ "advisor_id": id })).await;
    assert_eq!(d["advisor"]["state"], "stopped", "{d}");
    ok(r, "terminal.close", json!({ "terminal_id": w, "confirm": true })).await;
}
