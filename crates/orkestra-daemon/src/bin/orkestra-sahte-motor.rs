//! Test stand-in for `llama-server` (adım 5b, karar 7). It is not an engine: it answers the
//! endpoints Orkestra reads (`/health`, `/props`, `/slots`, `/v1/models`,
//! `/v1/chat/completions`) on the address it is given, so the tests can start, watch, idle-stop
//! and crash an engine without a model or a graphics card.
//!
//! Behaviour comes from the model file (`-m <path>`): when it is JSON these keys count, else
//! the defaults hold.
//! - `load_ms` (200): `/health` answers 503 this long after start.
//! - `tools` (true): `/props` carries a chat template with a tool section.
//! - `crash_after_ms`: the process writes `stderr_bytes` (6000) bytes to standard error and
//!   exits with code 3 this long after start.
//! - `crash_once_marker`: with `crash_after_ms`, crash only when this file is missing (it is
//!   created first), so the restart runs normally.
//! - `busy` (false): `/slots` reports a running request.
//!
//! `--list-devices` prints one CUDA device unless `no-devices` exists next to the program.
//! Every launch writes its arguments to `last-args.txt` next to the program.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_default();
    let _ = std::fs::write(exe_dir.join("last-args.txt"), args.join("\n"));
    if args.iter().any(|a| a == "--list-devices") {
        if exe_dir.join("no-devices").exists() {
            println!("Available devices:");
        } else {
            println!("Available devices:\n  CUDA0: Sahte Kart (16303 MiB, 15000 MiB free)");
        }
        return;
    }
    if args.iter().any(|a| a == "--version") {
        println!("version: 0 (sahte)");
        return;
    }
    let host = arg(&args, "--host").unwrap_or_else(|| "127.0.0.1".into());
    let port = arg(&args, "--port").unwrap_or_else(|| "8080".into());
    let model = arg(&args, "-m").unwrap_or_default();
    let ctx: u64 = arg(&args, "-c").and_then(|c| c.parse().ok()).unwrap_or(4096);
    let cfg: serde_json::Value = std::fs::read_to_string(&model).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(serde_json::json!({}));
    let load_ms = cfg["load_ms"].as_u64().unwrap_or(200);
    let tools = cfg["tools"].as_bool().unwrap_or(true);
    let busy = cfg["busy"].as_bool().unwrap_or(false);
    let start = Instant::now();

    if let Some(ms) = cfg["crash_after_ms"].as_u64() {
        let marker = cfg["crash_once_marker"].as_str().map(std::path::PathBuf::from);
        let crash = match &marker {
            Some(m) if m.exists() => false,
            Some(m) => {
                let _ = std::fs::write(m, b"1");
                true
            }
            None => true,
        };
        if crash {
            let n = cfg["stderr_bytes"].as_u64().unwrap_or(6000) as usize;
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(ms));
                let mut err = std::io::stderr();
                let line = "sahte motor hata satiri 0123456789\n";
                let mut written = 0;
                while written + line.len() < n {
                    let _ = err.write_all(line.as_bytes());
                    written += line.len();
                }
                let _ = err.write_all(b"SON SATIR: sahte motor coktu\n");
                let _ = err.flush();
                std::process::exit(3);
            });
        }
    }

    let listener = match TcpListener::bind(format!("{host}:{port}")) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("bind failed: {e}");
            std::process::exit(2);
        }
    };
    eprintln!("sahte motor dinliyor {host}:{port} model {model}");
    for stream in listener.incoming().flatten() {
        let loaded = start.elapsed() >= Duration::from_millis(load_ms);
        let model = model.clone();
        std::thread::spawn(move || answer(stream, loaded, tools, busy, ctx, &model));
    }
}

fn answer(mut s: TcpStream, loaded: bool, tools: bool, busy: bool, ctx: u64, model: &str) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut r = BufReader::new(match s.try_clone() {
        Ok(c) => c,
        Err(_) => return,
    });
    let mut first = String::new();
    if r.read_line(&mut first).is_err() {
        return;
    }
    let mut len = 0usize;
    loop {
        let mut l = String::new();
        if r.read_line(&mut l).is_err() || l == "\r\n" || l.is_empty() {
            break;
        }
        if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; len];
    let _ = r.read_exact(&mut body);
    let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
    let (code, out) = if !loaded {
        (503, serde_json::json!({"error": {"code": 503, "message": "Loading model"}}))
    } else {
        match path.as_str() {
            "/health" => (200, serde_json::json!({"status": "ok"})),
            "/props" => {
                let tpl = if tools {
                    "{% if tools %}# Tools\nYou have access to the following functions:{% endif %}<tool_call>"
                } else {
                    "{{ messages }}"
                };
                (200, serde_json::json!({
                    "chat_template": tpl,
                    "default_generation_settings": {"n_ctx": ctx},
                    "model_path": model,
                }))
            }
            "/slots" => (200, serde_json::json!([{"id": 0, "is_processing": busy}])),
            "/v1/models" => (200, serde_json::json!({"data": [{"id": "sahte"}]})),
            "/v1/chat/completions" => (200, serde_json::json!({
                "id": "x", "object": "chat.completion",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "tamam"}, "finish_reason": "stop"}],
            })),
            _ => (404, serde_json::json!({"error": "not found"})),
        }
    };
    let text = out.to_string();
    let reason = match code {
        200 => "OK",
        503 => "Service Unavailable",
        _ => "Not Found",
    };
    let _ = write!(s, "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
    let _ = s.flush();
}
