//! Registry rule (c) for registry/commands/feature.toml and program.toml (INT-006): every
//! command once, successfully. The deeper tests live in `tests/ozellik.rs` and
//! `tests/terminal_sadakat.rs`.

use super::super::ok;
use orkestra_daemon::Running;
use serde_json::json;
use std::path::Path;

pub async fn run(r: &Running, home: &Path) {
    let list = ok(r, "feature.list", json!({})).await;
    assert_eq!(list["features"].as_array().unwrap().len(), 19, "{list}"); // adım 5b: local_models; INT-008: hands, browser, agent_tools, schedule, web; adım 6: media, update
    let off = ok(r, "feature.disable", json!({ "name": "quiet" })).await;
    assert_eq!(off["enabled"], false, "{off}");
    let on = ok(r, "feature.enable", json!({ "name": "quiet" })).await;
    assert_eq!(on["enabled"], true, "{on}");

    let presets = ok(r, "preset.list", json!({})).await;
    assert!(presets["presets"].as_array().unwrap().len() >= 3, "{presets}");
    ok(r, "preset.show", json!({ "name": "cok-model" })).await;
    let applied = ok(r, "preset.apply", json!({ "name": "cok-model" })).await;
    ok(r, "preset.undo", json!({ "undo_id": applied["undo_id"] })).await;
    let saved = ok(r, "preset.save", json!({ "name": "kapsam" })).await;
    assert!(Path::new(saved["path"].as_str().unwrap()).is_file(), "{saved}");

    let progs = ok(r, "agent.programs", json!({ "version": false })).await;
    assert!(progs["installed_count"].as_u64().unwrap() >= 1, "{progs}");
    let feats = ok(r, "agent.features", json!({})).await;
    assert!(feats["programs"].is_array(), "{feats}");

    let t = ok(r, "terminal.open", json!({ "shell": "cmd", "title": "kapsam-yukleme" })).await["terminal"]["id"].as_u64().unwrap();
    let data = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"resim yerine");
    let up = ok(r, "terminal.upload", json!({ "terminal_id": t, "name": "kapsam.png", "data_base64": data, "type_path": false })).await;
    let path = up["path"].as_str().unwrap();
    assert!(path.replace('\\', "/").starts_with(&home.display().to_string().replace('\\', "/")), "{up}");
    assert_eq!(std::fs::read(path).unwrap(), b"resim yerine");
    ok(r, "terminal.close", json!({ "terminal_id": t, "confirm": true })).await;

    // SAFETY: set before the call in this test binary; only app.open_url reads it.
    unsafe { std::env::set_var("ORKESTRA_TEST_NO_BROWSER", "1") };
    ok(r, "app.open_url", json!({ "url": "https://example.com/kapsam" })).await;
}
