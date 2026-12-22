//! Kapsama: `app.licenses`, `update.check`, `update.status`. `update.install` başarılı olunca çekirdeği
//! kapattığı için burada çağrılmaz; başarılı yolu `tests/guncelleme.rs` koşar.

use super::super::ok;
use orkestra_daemon::Running;
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;

pub async fn run(r: &Running, _home: &Path) {
    // Tek istekli yerel sunucu: kurulu sürümden eski bir `latest.json`.
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = server.accept() else { return };
        let mut request = [0u8; 4096];
        let _ = stream.read(&mut request);
        let body = r#"{"version":"0.0.1","platforms":{"windows-x86_64":{"url":"http://127.0.0.1/kur.exe","signature":"x"}}}"#;
        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    });

    let licenses = ok(r, "app.licenses", json!({ "query": "tokio" })).await;
    assert!(licenses["total"].as_u64().unwrap() > 100, "{licenses}");
    ok(r, "feature.enable", json!({ "name": "update" })).await;
    ok(r, "settings.set", json!({ "key": "update.endpoint", "value": format!("http://127.0.0.1:{port}/latest.json") })).await;
    let checked = ok(r, "update.check", json!({})).await;
    assert!(checked["available"].is_null(), "{checked}");
    ok(r, "update.status", json!({})).await;
    ok(r, "settings.reset", json!({ "key": "update.endpoint" })).await;
    ok(r, "feature.disable", json!({ "name": "update" })).await;
}
