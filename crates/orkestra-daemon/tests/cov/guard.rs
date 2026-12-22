//! Registry rule (c) for registry/commands/guard.toml (adım 5a).

#[allow(unused_imports)]
use super::super::{curl_line, ok};
use orkestra_daemon::Running;
use serde_json::json;
use std::path::Path;

pub async fn run(r: &Running, home: &Path) {
    // The user's call with an empty restricted folder list: "none", nothing asked.
    let v = ok(r, "agent.tool.check", json!({ "tool": "Write", "paths": [home.join("x.txt").display().to_string()] })).await;
    assert_eq!(v["decision"], "none", "{v}");
}
