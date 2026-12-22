//! Test support: two stand-in servers (std only) and helpers to run the agent binary.
#![allow(dead_code)]

pub mod fake_chat;
pub mod fake_core;

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub const TOKEN: &str = "sinama-belirteci";

/// One HTTP/1.1 request: (method, path, headers lowercased, body).
pub fn read_request(stream: &TcpStream) -> Option<(String, String, Vec<(String, String)>, Vec<u8>)> {
    let mut r = BufReader::new(stream.try_clone().ok()?);
    let mut first = String::new();
    r.read_line(&mut first).ok()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = Vec::new();
    let mut len = 0usize;
    loop {
        let mut l = String::new();
        if r.read_line(&mut l).ok()? == 0 {
            break;
        }
        let l = l.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            if k == "content-length" {
                len = v.parse().unwrap_or(0);
            }
            headers.push((k, v));
        }
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).ok()?;
    Some((method, path, headers, body))
}

pub fn write_response(mut stream: &TcpStream, status: u16, ctype: &str, body: &[u8]) {
    let head = format!("HTTP/1.1 {status} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// A fresh temporary folder pair: ORKESTRA_HOME and a working folder.
pub struct Env {
    pub home: PathBuf,
    pub work: PathBuf,
}

impl Env {
    pub fn new(name: &str, core_port: u16) -> Env {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("oa-sinama-{name}-{}-{nanos}", std::process::id()));
        let home = root.join("home");
        let work = root.join("is");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(home.join("daemon.json"), json!({ "port": core_port, "pid": 1 }).to_string()).unwrap();
        std::fs::write(home.join("token"), TOKEN).unwrap();
        Env { home, work }
    }

    pub fn set_port(&self, port: u16) {
        std::fs::write(self.home.join("daemon.json"), json!({ "port": port, "pid": 1 }).to_string()).unwrap();
    }

    pub fn sessions(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(self.home.join("agent-sessions")) {
            for d in rd.flatten() {
                for f in std::fs::read_dir(d.path()).unwrap().flatten() {
                    if f.path().extension().is_some_and(|x| x == "jsonl") {
                        out.push(f.path());
                    }
                }
            }
        }
        out.sort();
        out
    }

    /// Run the agent; returns (exit code, stdout, stderr).
    pub fn run(&self, args: &[&str]) -> (i32, String, String) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_orkestra-agent"));
        cmd.env("ORKESTRA_HOME", &self.home)
            .env_remove("ORKESTRA_TERMINAL_ID")
            .current_dir(&self.work)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = cmd.spawn().expect("agent starts");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        let out = rx.recv_timeout(Duration::from_secs(120)).expect("agent finished within 120 s").unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Some(root) = self.home.parent() {
            let _ = std::fs::remove_dir_all(root);
        }
    }
}

/// A port nobody listens on.
pub fn closed_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// The `tool` messages of a recorded chat request.
pub fn tool_messages(req: &Value) -> Vec<Value> {
    req["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").cloned().collect()
}

pub fn tool_text(req: &Value, call_id: &str) -> String {
    tool_messages(req).iter().find(|m| m["tool_call_id"] == call_id).and_then(|m| m["content"].as_str().map(str::to_string)).unwrap_or_else(|| panic!("no tool result for {call_id}"))
}

pub fn read_jsonl(p: &Path) -> Vec<Value> {
    std::fs::read_to_string(p).unwrap().lines().map(|l| serde_json::from_str(l).expect("every line is JSON")).collect()
}
