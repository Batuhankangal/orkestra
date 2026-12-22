//! Registry rule (c) for registry/commands/web.toml (INT-008, web özelliği): `web.fetch` and `web.search` once, successfully,
//! against the local test server (nothing here reaches a real site). The deeper tests live in tests/web.rs.

#[path = "../../../orkestra-fetch/tests/support/web_server.rs"]
mod web_server;

use super::super::ok;
use orkestra_daemon::Running;
use serde_json::json;
use std::path::Path;
use web_server::WebServer;

pub async fn run(r: &Running, home: &Path) {
    let set = |k: &str, v: serde_json::Value| r.core.write_setting_as(k, "", Some(&v), "user:cli", None).unwrap();
    *r.daemon.local.test_bin_dir.lock().unwrap() = Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug"));
    let s = WebServer::start();
    set("web.enabled", json!(true));
    set("web.search_url", json!(format!("{}/html/?q={{query}}", s.base())));
    set("web.download_dir", json!(home.join("cov-web-dl").display().to_string()));
    let page = ok(r, "web.fetch", json!({ "url": s.url("/") })).await;
    assert!(page["text"].as_str().is_some_and(|m| !m.is_empty()), "{page}");
    let found = ok(r, "web.search", json!({ "query": "orkestra", "count": 3 })).await;
    assert!(found.to_string().contains("http"), "{found}");
}
