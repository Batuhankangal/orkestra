//! Registry rule (c) for registry/commands/pc.toml (INT-008): every pc.* command once, successfully,
//! against the MOCK back end of `orkestra-hands` (nothing here touches the real desktop). The deeper
//! tests live in tests/eller.rs.

use super::super::ok;
use orkestra_daemon::Running;
use serde_json::json;
use std::path::Path;

pub async fn run(r: &Running, home: &Path) {
    let set = |k: &str, v: serde_json::Value| r.core.write_setting_as(k, "", Some(&v), "user:cli", None).unwrap();
    let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug");
    *r.daemon.local.test_bin_dir.lock().unwrap() = Some(bin);
    *r.daemon.hands.test_env.lock().unwrap() = vec![
        ("ORKESTRA_HANDS_BACKEND".into(), "mock".into()),
        ("ORKESTRA_HANDS_LOG".into(), home.join("cov-hands.log").display().to_string()),
    ];
    set("hands.enabled", json!(true));

    let sc = ok(r, "pc.screens", json!({})).await;
    assert!(sc.to_string().contains("screen:0"), "{sc}");
    let shot = ok(r, "pc.screenshot", json!({})).await;
    assert!(shot["image"]["path"].as_str().is_some_and(|p| Path::new(p).is_file()), "{shot}");
    ok(r, "pc.zoom", json!({"x": 0, "y": 0, "w": 100, "h": 100})).await;
    ok(r, "pc.cursor", json!({})).await;
    ok(r, "pc.move", json!({"x": 50, "y": 50})).await;
    ok(r, "pc.click", json!({"x": 50, "y": 50})).await;
    ok(r, "pc.mouse_down", json!({"x": 50, "y": 50})).await;
    ok(r, "pc.mouse_up", json!({"x": 50, "y": 50})).await;
    ok(r, "pc.drag", json!({"from_x": 10, "from_y": 10, "to_x": 60, "to_y": 60})).await;
    ok(r, "pc.scroll", json!({"x": 50, "y": 50, "dx": 0, "dy": 3})).await;
    ok(r, "pc.type", json!({"text": "çğıİöşü"})).await;
    ok(r, "pc.key", json!({"keys": "ctrl+a"})).await;
    ok(r, "pc.hold_key", json!({"keys": "shift", "duration_ms": 10})).await;
    ok(r, "pc.wait", json!({"ms": 10})).await;
    ok(r, "pc.wait_for", json!({"kind": "window", "text": "Sınama", "timeout_ms": 2000})).await;
    let tree = ok(r, "pc.tree", json!({"window": "w:1001"})).await;
    assert!(tree.to_string().contains("Tamam"), "{tree}");
    for (cmd, p) in [
        ("pc.element.invoke", json!({"window": "w:1001", "name": "Tamam"})),
        ("pc.element.set_value", json!({"window": "w:1001", "name": "Ad", "value": "x"})),
        ("pc.element.toggle", json!({"window": "w:1001", "name": "Kabul"})),
        ("pc.element.expand", json!({"window": "w:1001", "name": "Ayrıntılar"})),
        ("pc.element.select", json!({"window": "w:1001", "name": "Ayrıntılar"})),
        ("pc.element.scroll", json!({"window": "w:1001", "name": "Ad", "dy": 1})),
        ("pc.element.focus", json!({"window": "w:1001", "name": "Ad"})),
    ] {
        ok(r, cmd, p).await;
    }
    ok(r, "pc.windows", json!({})).await;
    for (cmd, p) in [
        ("pc.window.focus", json!({"window": "w:1001"})),
        ("pc.window.move", json!({"window": "w:1001", "x": 10, "y": 10})),
        ("pc.window.resize", json!({"window": "w:1001", "w": 500, "h": 400})),
        ("pc.window.minimize", json!({"window": "w:1001"})),
        ("pc.window.maximize", json!({"window": "w:1001"})),
        ("pc.window.close", json!({"window": "w:1001"})),
    ] {
        ok(r, cmd, p).await;
    }
    ok(r, "pc.apps", json!({})).await;
    ok(r, "pc.app.launch", json!({"target": "sahte.exe", "wait_window_ms": 0})).await;
    ok(r, "pc.process.list", json!({})).await;
    ok(r, "pc.process.kill", json!({"pid": 4001})).await;
    ok(r, "pc.clipboard.set", json!({"text": "kapsam"})).await;
    let c = ok(r, "pc.clipboard.get", json!({})).await;
    assert_eq!(c["text"], "kapsam", "{c}");
    ok(r, "pc.notify", json!({"title": "t", "body": "b"})).await;
    ok(r, "pc.registry.set", json!({"key": "HKCU\\Software\\Kapsam", "name": "a", "kind": "string", "value": "b"})).await;
    ok(r, "pc.registry.get", json!({"key": "HKCU\\Software\\Kapsam", "name": "a"})).await;
    ok(r, "pc.registry.delete", json!({"key": "HKCU\\Software\\Kapsam", "name": "a"})).await;
    let b = ok(r, "pc.batch", json!({"actions": [{"cmd": "pc.move", "params": {"x": 5, "y": 5}}], "screenshot_after": {}})).await;
    assert_eq!(b["completed"], 1, "{b}");
    ok(r, "pc.bench", json!({"rounds": 1})).await;
    ok(r, "pc.status", json!({})).await;
    ok(r, "pc.release", json!({})).await;
    set("hands.enabled", json!(false));
}
