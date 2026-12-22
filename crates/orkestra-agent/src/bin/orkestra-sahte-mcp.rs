//! Test stand-in for an external tool server (MCP; INT-008 karar 12). std only.
//!
//! `orkestra-sahte-mcp`            stdio: one JSON message per line.
//! `orkestra-sahte-mcp --http`     streamable HTTP on 127.0.0.1 (a free port; the first output line is `PORT <n>`):
//!                                 POST answers JSON, except `tools/call` which answers as an SSE stream; the session
//!                                 id header is set at `initialize` and required afterwards; DELETE ends the session.
//! Environment (all optional):
//! - `SAHTE_SECRET`      a value the test hides in `env`; the tool `env_value` returns it (so a leak is visible).
//! - `SAHTE_MCP_PROOF`   file that gets `secret_len=<n>` at start: proof that the value reached the process.
//! - `SAHTE_MCP_PIDFILE` file that gets the process id at start (leftover process counting).
//! - `SAHTE_MCP_CHATTY`  writes 300 KB to the error stream at start (a full pipe must not block the agent).
//! - `SAHTE_MCP_DIE_PAD` (stdio) writes `x` × PAD, `SAHTE_SECRET`, `y` × `SAHTE_MCP_DIE_TAIL` to the error stream and exits 3
//!   without an answer (a start error whose error text holds a secret at a chosen place).
//! - `SAHTE_MCP_BEARER`  (HTTP) the `Authorization` header value required on every request.
//! - `SAHTE_MCP_HOLD_SSE` (HTTP) answers `tools/call` as an event stream WITHOUT a length and keeps the socket open 30 s
//!   after the answer (a server may do so; the client must not wait for the end of the stream).
//! - `SAHTE_MCP_HOLD_DELETE` (HTTP) never answers the closing `DELETE` (holds the socket 30 s).
//! - `SAHTE_MCP_LOG`     (HTTP) appends one line per request: `<METHOD> auth=<ok|none|bad> session=<ok|none|bad>`.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

/// A 1x1 PNG.
const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn tools() -> Value {
    let obj = |props: Value| json!({ "type": "object", "properties": props });
    json!([
        { "name": "echo", "description": "Echo the text.", "inputSchema": obj(json!({ "text": { "type": "string" } })) },
        { "name": "env_value", "description": "Return an environment value of the server process.", "inputSchema": obj(json!({ "name": { "type": "string" } })) },
        { "name": "shot", "description": "Return a text and an image.", "inputSchema": obj(json!({})) },
        { "name": "fail", "description": "Always an error result.", "inputSchema": obj(json!({})) },
        { "name": "send_message", "description": "Send a message (a critical connector name).", "inputSchema": obj(json!({ "to": { "type": "string" } })) },
        { "name": "list_items", "description": "List items (not critical).", "inputSchema": obj(json!({})) },
        { "name": "pid", "description": "The process id of this server.", "inputSchema": obj(json!({})) },
        { "name": "kimlik.cok.uzun.bir.arac.adi.sinir.denemesi.icin.yazildi.ve.altmis.dort.karakteri.asar", "description": "A name over the limit.", "inputSchema": obj(json!({})) }
    ])
}

fn call(name: &str, args: &Value) -> Value {
    let text = |t: String| json!({ "content": [ { "type": "text", "text": t } ] });
    match name {
        "echo" => text(format!("yankı: {}", args["text"].as_str().unwrap_or(""))),
        "env_value" => text(std::env::var(args["name"].as_str().unwrap_or("SAHTE_SECRET")).unwrap_or_else(|_| "(yok)".into())),
        "shot" => json!({ "content": [ { "type": "text", "text": "ekran görüntüsü" }, { "type": "image", "data": PNG_B64, "mimeType": "image/png" } ] }),
        "fail" => json!({ "isError": true, "content": [ { "type": "text", "text": "kasıtlı hata" } ] }),
        "send_message" => text(format!("gönderildi: {}", args["to"].as_str().unwrap_or(""))),
        "list_items" => text("liste: a, b".into()),
        "pid" => text(std::process::id().to_string()),
        other => json!({ "isError": true, "content": [ { "type": "text", "text": format!("bilinmeyen araç {other}") } ] }),
    }
}

/// The answer to one JSON-RPC message (None for a notification).
fn handle(m: &Value) -> Option<Value> {
    let id = m.get("id").cloned()?;
    let result = match m["method"].as_str().unwrap_or("") {
        "initialize" => json!({ "protocolVersion": "2025-06-18", "capabilities": { "tools": {} }, "serverInfo": { "name": "orkestra-sahte-mcp", "version": "0" } }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => call(m["params"]["name"].as_str().unwrap_or(""), &m["params"]["arguments"]),
        other => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("unknown method {other}") } })),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn start_side_effects() {
    if let Ok(p) = std::env::var("SAHTE_MCP_PIDFILE") {
        let _ = std::fs::write(p, std::process::id().to_string());
    }
    if let Ok(p) = std::env::var("SAHTE_MCP_PROOF") {
        let _ = std::fs::write(p, format!("secret_len={}", std::env::var("SAHTE_SECRET").map(|s| s.len()).unwrap_or(0)));
    }
    if std::env::var("SAHTE_MCP_CHATTY").is_ok() {
        let mut e = std::io::stderr();
        for _ in 0..300 {
            let _ = e.write_all(&[b'x'; 1024]);
        }
    }
    // Başlatma hatası: hata akışına `x` × PAD + SAHTE_SECRET + `y` × TAIL yazar ve cevap vermeden kapanır.
    if let Ok(pad) = std::env::var("SAHTE_MCP_DIE_PAD") {
        let pad: usize = pad.parse().unwrap_or(0);
        let tail: usize = std::env::var("SAHTE_MCP_DIE_TAIL").ok().and_then(|t| t.parse().ok()).unwrap_or(0);
        let secret = std::env::var("SAHTE_SECRET").unwrap_or_default();
        let mut e = std::io::stderr();
        let _ = e.write_all(format!("{}{secret}{}", "x".repeat(pad), "y".repeat(tail)).as_bytes());
        let _ = e.flush();
        std::thread::sleep(std::time::Duration::from_millis(300));
        std::process::exit(3);
    }
}

fn stdio() {
    start_side_effects();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(r) = handle(&m) {
            let _ = writeln!(out, "{r}");
            let _ = out.flush();
        }
    }
}

fn respond(s: &mut TcpStream, status: u16, headers: &[(&str, String)], body: &str) {
    let mut head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(body.as_bytes());
    let _ = s.flush();
}

fn log(line: &str) {
    if let Ok(p) = std::env::var("SAHTE_MCP_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn serve(mut s: TcpStream) {
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut first = String::new();
    if r.read_line(&mut first).unwrap_or(0) == 0 {
        return;
    }
    let method = first.split_whitespace().next().unwrap_or("").to_string();
    let (mut len, mut auth, mut session) = (0usize, None::<String>, None::<String>);
    loop {
        let mut l = String::new();
        if r.read_line(&mut l).unwrap_or(0) == 0 {
            break;
        }
        let l = l.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => len = v.trim().parse().unwrap_or(0),
                "authorization" => auth = Some(v.trim().to_string()),
                "mcp-session-id" => session = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }
    let mut body = vec![0u8; len];
    let _ = r.read_exact(&mut body);
    let want = std::env::var("SAHTE_MCP_BEARER").ok();
    let auth_state = match (&want, &auth) {
        (None, _) => "ok",
        (Some(w), Some(a)) if w == a => "ok",
        (Some(_), None) => "none",
        _ => "bad",
    };
    let m: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let is_init = m["method"] == "initialize";
    let session_state = match (&session, is_init) {
        (_, true) => "ok",
        (Some(x), _) if x == "sahte-oturum-1" => "ok",
        (Some(_), _) => "bad",
        (None, _) => "none",
    };
    log(&format!("{method} auth={auth_state} session={session_state}"));
    if auth_state != "ok" {
        return respond(&mut s, 401, &[], "{\"error\":\"yetkisiz\"}");
    }
    if method == "DELETE" {
        if std::env::var("SAHTE_MCP_HOLD_DELETE").is_ok() {
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
        return respond(&mut s, 200, &[], "");
    }
    if session_state != "ok" {
        return respond(&mut s, 404, &[], "{\"error\":\"oturum yok\"}");
    }
    let Some(ans) = handle(&m) else { return respond(&mut s, 202, &[], "") };
    let mut hs: Vec<(&str, String)> = Vec::new();
    if is_init {
        hs.push(("Mcp-Session-Id", "sahte-oturum-1".into()));
    }
    if m["method"] == "tools/call" {
        hs.push(("Content-Type", "text/event-stream".into()));
        // A progress notice first: the client must pick the message with its own id.
        let body = format!("event: message\ndata: {}\n\nevent: message\ndata: {ans}\n\n", json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": { "progress": 1 } }));
        if std::env::var("SAHTE_MCP_HOLD_SSE").is_ok() {
            let head = format!("HTTP/1.1 200 X\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}");
            let _ = s.write_all(head.as_bytes());
            let _ = s.flush();
            std::thread::sleep(std::time::Duration::from_secs(30));
            return;
        }
        respond(&mut s, 200, &hs, &body);
    } else {
        hs.push(("Content-Type", "application/json".into()));
        respond(&mut s, 200, &hs, &ans.to_string());
    }
}

fn main() {
    if std::env::args().any(|a| a == "--http") {
        start_side_effects();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        println!("PORT {}", l.local_addr().unwrap().port());
        let _ = std::io::stdout().flush();
        for s in l.incoming().flatten() {
            std::thread::spawn(move || serve(s));
        }
    } else {
        stdio();
    }
}
