//! Registry rule (c) for registry/commands/control.toml and agent.relaunch (INT-007). The deep
//! tests are in `tests/kontrol.rs`.

#[allow(unused_imports)]
use super::super::{curl_line, ok};
use orkestra_daemon::Running;
use serde_json::json;
use std::path::Path;

pub async fn run(r: &Running, _home: &Path) {
    // Expected before running: the default level is program (source default); setting kritik for
    // everything is read back as kritik from the global scope; a stand-in agent that follows the
    // level is reopened with the same terminal id.
    let g = ok(r, "control.level.get", json!({})).await;
    assert_eq!((g["level"].clone(), g["source"].clone()), (json!("program"), json!("default")), "{g}");
    let s = ok(r, "control.level.set", json!({ "level": "kritik" })).await;
    assert_eq!((s["level"].clone(), s["effective"].clone()), (json!("kritik"), json!("kritik")), "{s}");
    let t = ok(r, "agent.launch", json!({ "program": "kontrol" })).await;
    let tid = t["terminal"]["id"].as_u64().unwrap();
    assert_eq!(t["control_level"], "kritik", "{t}");
    let re = ok(r, "agent.relaunch", json!({ "terminal_id": tid, "confirm": true })).await;
    assert_eq!(re["terminal_id"], tid, "{re}");
    ok(r, "control.level.set", json!({ "level": "program" })).await;
}
