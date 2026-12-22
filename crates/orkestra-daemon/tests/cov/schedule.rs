//! Registry rule (c) for registry/commands/schedule.toml (INT-008, zamanlanmış iş): every schedule.* command once,
//! successfully. The deeper tests live in tests/zamanlama.rs.

use super::super::ok;
use orkestra_daemon::Running;
use serde_json::json;
use std::path::Path;

pub async fn run(r: &Running, _home: &Path) {
    r.core.write_setting_as("schedule.enabled", "", Some(&json!(true)), "user:cli", None).unwrap();
    let calls = ["schedule.list", "schedule.add", "schedule.update", "schedule.disable", "schedule.enable", "schedule.run_now", "schedule.history", "schedule.remove"];
    assert_eq!(calls.len(), r.core.registry.ids().filter(|id| id.starts_with("schedule.")).count(), "every schedule.* command is called once");
    ok(r, "schedule.list", json!({})).await;
    let added = ok(r, "schedule.add", json!({ "name": "kapsam", "command": "app.info", "every_minutes": 30 })).await;
    let id = added["job_id"].as_str().unwrap().to_string();
    ok(r, "schedule.update", json!({ "job_id": id, "every_minutes": 45 })).await;
    ok(r, "schedule.disable", json!({ "job_id": id })).await;
    ok(r, "schedule.enable", json!({ "job_id": id })).await;
    let run = ok(r, "schedule.run_now", json!({ "job_id": id, "wait": true })).await;
    assert_eq!(run["run"]["state"], "tamam", "{run}");
    let h = ok(r, "schedule.history", json!({ "job_id": id })).await;
    assert_eq!(h["count"], 1, "{h}");
    ok(r, "schedule.remove", json!({ "job_id": id })).await;
    r.core.write_setting_as("schedule.enabled", "", Some(&json!(false)), "user:cli", None).unwrap();
}
