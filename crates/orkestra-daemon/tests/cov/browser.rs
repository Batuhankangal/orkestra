//! Registry rule (c) for registry/commands/browser.toml (INT-008, tarayıcı kolu): every browser.* command once,
//! successfully, against a small PowerShell stand-in for `orkestra-browser` (nothing here opens a real browser or
//! touches a real site). The deeper tests live in tests/browser.rs.

use super::super::ok;
use orkestra_daemon::Running;
use serde_json::json;
use std::path::{Path, PathBuf};

pub async fn run(r: &Running, home: &Path) {
    let script = home.join("cov-browser.ps1");
    std::fs::write(
        &script,
        r#"$o = [Console]::Out
$o.WriteLine('{"event":"browser.ready","data":{"pid":1}}')
while ($true) {
  $l = [Console]::In.ReadLine()
  if ($l -eq $null) { break }
  $id = 0
  if ($l -match '"id":(\d+)') { $id = $Matches[1] }
  $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"echo":true}}')
}
"#,
    )
    .unwrap();
    *r.daemon.browser.test_command.lock().unwrap() =
        Some((PathBuf::from("powershell.exe"), vec!["-NoProfile".into(), "-NonInteractive".into(), "-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), script.display().to_string()]));
    r.core.write_setting_as("browser.enabled", "", Some(&json!(true)), "user:cli", None).unwrap();

    let calls = [
        ("browser.status", json!({})),
        ("browser.open", json!({"url": "https://example.com"})),
        ("browser.tabs", json!({})),
        ("browser.tab.new", json!({"url": "https://example.com/b"})),
        ("browser.tab.select", json!({"tab": "t1"})),
        ("browser.tab.close", json!({"tab": "t2"})),
        ("browser.navigate", json!({"url": "https://example.com/c"})),
        ("browser.back", json!({})),
        ("browser.forward", json!({})),
        ("browser.reload", json!({"hard": true})),
        ("browser.snapshot", json!({"interactive_only": true, "diff": true})),
        ("browser.screenshot", json!({"full_page": true})),
        ("browser.pdf", json!({"path": home.join("kapsam.pdf").display().to_string()})),
        ("browser.click", json!({"ref": "e1"})),
        ("browser.hover", json!({"selector": "#m"})),
        ("browser.type", json!({"text": "merhaba", "submit": true})),
        ("browser.fill", json!({"fields": [{"ref": "e2", "value": "a"}]})),
        ("browser.select", json!({"ref": "e3", "values": ["TR"]})),
        ("browser.key", json!({"key": "Enter"})),
        ("browser.scroll", json!({"dy": 100})),
        ("browser.drag", json!({"from": {"ref": "e1"}, "to": {"ref": "e2"}})),
        ("browser.upload", json!({"ref": "e4", "paths": [home.join("yukle.txt").display().to_string()]})),
        ("browser.dialog", json!({"action": "accept"})),
        ("browser.wait_for", json!({"text": "tamam", "timeout_ms": 100})),
        ("browser.eval", json!({"expression": "document.title"})),
        ("browser.cookies.get", json!({})),
        ("browser.cookies.set", json!({"name": "a", "value": "b", "url": "https://example.com"})),
        ("browser.cookies.delete", json!({"name": "a", "url": "https://example.com"})),
        ("browser.storage.get", json!({"kind": "session"})),
        ("browser.storage.set", json!({"items": {"k": "v"}})),
        ("browser.downloads", json!({})),
        ("browser.download.wait", json!({"timeout_ms": 100})),
        ("browser.console", json!({"level": "error"})),
        ("browser.network", json!({"resource_type": "xhr"})),
        ("browser.network.body", json!({"request_id": "r1"})),
        ("browser.network.block", json!({"patterns": ["*://ads.example/*"]})),
        ("browser.network.route", json!({"pattern": "*/api/x", "body": "{}"})),
        ("browser.record.start", json!({"max_frames": 10})),
        ("browser.record.stop", json!({})),
        ("browser.cdp", json!({"method": "Page.getLayoutMetrics"})),
        ("browser.batch", json!({"actions": [{"cmd": "browser.click", "params": {"ref": "e1"}}]})),
        ("browser._page_url", json!({})),
        ("browser.close", json!({})),
    ];
    assert_eq!(calls.len(), r.core.registry.ids().filter(|id| id.starts_with("browser.")).count(), "every browser.* command is called once");
    for (id, p) in calls {
        ok(r, id, p).await;
    }
    r.core.write_setting_as("browser.enabled", "", Some(&json!(false)), "user:cli", None).unwrap();
}
