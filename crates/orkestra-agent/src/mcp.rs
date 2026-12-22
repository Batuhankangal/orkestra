//! External tool servers (MCP) of Orkestra's own agent (MIMARI §16.1c, INT-008 karar 12 and 13).
//!
//! Where it lives: in the agent process, not in the core. The servers start when the agent session opens and stop
//! when it closes (`McpHub::shutdown`, also on drop); the core never talks to a server. Files carry everything
//! the core needs:
//! - `<home>/mcp.json`: the user's file, `mcpServers` form (name -> `command`, `args`, `env` or `url`, `headers`).
//!   Orkestra never writes it ("Orkestra sır tutmaz": the user writes the file).
//! - `<home>/mcp-state.json`: written by the core's `agent.mcp.enable|disable|reload` (`disabled` names and a
//!   `reload` counter). The agent reads it again before every model request, so a change needs no new channel.
//! - `<home>/mcp-status/<session>.json`: written by the agent (state, tool count, cleaned error, pid), deleted on
//!   exit; the core's `agent.mcp.list` merges it with the config. It holds NO env or header value, only names.
//!
//! Wire: hand written JSON-RPC 2.0 (newline delimited over stdio; POST with a JSON or SSE answer over HTTP). The
//! official `rmcp` kit was not taken: it needs tokio and a large tree, while this agent is synchronous (ureq, std
//! threads) and the wire is a few hundred lines. Protocol version sent: `PROTOCOL_VERSION` (from memory of the
//! 2025-06-18 specification, not read from the document in this work: the server's reply version is accepted).
//!
//! Secrets: the values of `env` and `headers` are collected as `secrets`; every text that leaves this module
//! (tool result, error, server stderr, status) goes through `redact`. The core's answers carry names only.

use crate::tools::ToolCtx;
use crate::util::{fnv64, show};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const TOOL_PREFIX: &str = "mcp__";
/// OpenAI and Claude function names: `^[a-zA-Z0-9_-]{1,64}$`. A longer name is skipped, never cut (the critical
/// connector rules anchor at the end of the name; a cut name could slip past them).
pub const TOOL_NAME_MAX: usize = 64;
pub const INIT_TIMEOUT_S: u64 = 30;
pub const CALL_TIMEOUT_S: u64 = 120;
const IMAGE_MAX_BYTES: usize = 20 * 1024 * 1024;
const STDERR_KEEP: usize = 4096;
pub const MASK: &str = "***";

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Stdio,
    Http,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServerCfg {
    pub name: String,
    pub kind: Kind,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub timeout_s: u64,
    /// `"disabled": true` in the user's file.
    pub disabled: bool,
    /// Why this entry cannot run (bad shape, duplicate name); shown as the server's error.
    pub problem: Option<String>,
}

fn str_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The part of a name that goes into a tool name: every character outside `[A-Za-z0-9_-]` becomes `_`.
pub fn clean_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

/// `mcp.json` text -> servers. The whole file bad (not JSON, no object) is an `Err`; one bad entry becomes a
/// server with a `problem`.
pub fn parse_config(text: &str) -> Result<Vec<ServerCfg>, String> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let v: Value = serde_json::from_str(text).map_err(|e| format!("mcp.json JSON değil: {e}"))?;
    let map = match v.get("mcpServers") {
        Some(Value::Object(m)) => m,
        Some(_) => return Err("mcp.json: mcpServers bir nesne olmalı".into()),
        None => return Ok(Vec::new()),
    };
    let mut out: Vec<ServerCfg> = Vec::new();
    for (name, e) in map {
        let clean = clean_name(name);
        let pairs = |k: &str| -> Vec<(String, String)> { e.get(k).and_then(Value::as_object).map(|o| o.iter().map(|(k, v)| (k.clone(), str_of(v))).collect()).unwrap_or_default() };
        let mut cfg = ServerCfg {
            name: name.clone(),
            kind: Kind::Stdio,
            command: String::new(),
            args: e.get("args").and_then(Value::as_array).map(|a| a.iter().map(str_of).collect()).unwrap_or_default(),
            env: pairs("env"),
            url: String::new(),
            headers: pairs("headers"),
            timeout_s: e.get("timeout_s").and_then(Value::as_u64).filter(|t| *t > 0).unwrap_or(CALL_TIMEOUT_S),
            disabled: e.get("disabled").and_then(Value::as_bool).unwrap_or(false),
            problem: None,
        };
        if clean.is_empty() {
            cfg.problem = Some("sunucu adı boş".into());
        } else if out.iter().any(|o| clean_name(&o.name) == clean) {
            cfg.problem = Some(format!("ad '{clean}' başka bir sunucuyla aynı (araç adında özel karakterler '_' olur)"));
        }
        let ty = e.get("type").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        if let Some(u) = e.get("url").and_then(Value::as_str).filter(|u| !u.trim().is_empty()) {
            cfg.kind = Kind::Http;
            cfg.url = u.trim().to_string();
            if ty == "sse" {
                cfg.problem.get_or_insert("eski SSE taşıması desteklenmiyor (akışlı HTTP kullanın)".into());
            } else if !(cfg.url.starts_with("http://") || cfg.url.starts_with("https://")) {
                cfg.problem.get_or_insert("url http:// ya da https:// ile başlar".into());
            }
        } else if let Some(c) = e.get("command").and_then(Value::as_str).filter(|c| !c.trim().is_empty()) {
            cfg.command = c.trim().to_string();
        } else {
            cfg.problem.get_or_insert("command ya da url yok".into());
        }
        out.push(cfg);
    }
    Ok(out)
}

/// Every secret text of the servers: env values and header values (3 characters or longer; a shorter value would
/// damage unrelated text and cannot be told apart from it).
pub fn secrets_of(cfgs: &[ServerCfg]) -> Vec<String> {
    let mut v: Vec<String> = cfgs.iter().flat_map(|c| c.env.iter().chain(c.headers.iter()).map(|(_, v)| v.clone()).chain(url_secrets(&c.url))).filter(|s| s.chars().count() >= 3).collect();
    v.sort_by_key(|s| std::cmp::Reverse(s.len()));
    v.dedup();
    v
}

/// The parts of an address that may hold a token: the user info (`user:pass@`) and the query string. An error text of the
/// HTTP kit may carry the address; these parts are masked wherever they appear.
fn url_secrets(url: &str) -> Vec<String> {
    let Some((_, rest)) = url.split_once("://") else { return vec![] };
    let mut out = Vec::new();
    let (before_query, query) = match rest.split_once('?') {
        Some((b, q)) => (b, Some(q.split('#').next().unwrap_or(""))),
        None => (rest.split('#').next().unwrap_or(rest), None),
    };
    if let Some(q) = query.filter(|q| !q.is_empty()) {
        out.push(q.to_string());
    }
    let authority = before_query.split('/').next().unwrap_or("");
    if let Some((info, _)) = authority.rsplit_once('@') {
        out.push(info.to_string());
    }
    out
}

/// The text with every secret replaced by `***`.
pub fn redact(secrets: &[String], text: &str) -> String {
    let mut out = text.to_string();
    for s in secrets {
        if out.contains(s.as_str()) {
            out = out.replace(s.as_str(), MASK);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Wire
// ---------------------------------------------------------------------------------------------

trait Rpc: Send {
    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String>;
    fn notify(&mut self, method: &str, params: Value);
    fn close(&mut self);
    /// The last bytes the server wrote to its error stream (stdio), else empty.
    fn stderr_tail(&self) -> String {
        String::new()
    }
}

fn rpc_result(v: &Value) -> Result<Value, String> {
    if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
        let code = e["code"].as_i64().unwrap_or(0);
        let msg = e["message"].as_str().unwrap_or("bilinmeyen hata");
        return Err(format!("sunucu hatası {code}: {msg}"));
    }
    Ok(v["result"].clone())
}

/// Windows: a bare name such as `npx` is `npx.cmd` on disk, which `CreateProcess` does not find. Look in PATH for
/// the `.exe` first, then `.cmd` and `.bat`; return the path to run.
fn resolve_command(cmd: &str) -> String {
    if !cfg!(windows) || Path::new(cmd).extension().is_some() || cmd.contains(['/', '\\']) {
        return cmd.to_string();
    }
    let Some(path) = std::env::var_os("PATH") else { return cmd.to_string() };
    for ext in ["exe", "cmd", "bat"] {
        for dir in std::env::split_paths(&path) {
            let p = dir.join(format!("{cmd}.{ext}"));
            if p.is_file() {
                return p.display().to_string();
            }
        }
    }
    cmd.to_string()
}

/// Stop a child and everything it started (Windows: a `.cmd` wrapper leaves its child behind when only it is killed).
fn kill_tree(child: &mut Child) {
    if cfg!(windows) {
        let _ = Command::new("taskkill").args(["/PID", &child.id().to_string(), "/T", "/F"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

struct StdioRpc {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<String>,
    next: u64,
    err: Arc<Mutex<Vec<u8>>>,
    /// The `env` values of this server: the error tail is masked before anything cuts it (kusur 5).
    secrets: Vec<String>,
    /// The front of the error stream was dropped: its first bytes may be the end of a secret.
    cut_front: Arc<std::sync::atomic::AtomicBool>,
}

impl StdioRpc {
    fn spawn(cfg: &ServerCfg) -> Result<StdioRpc, String> {
        let mut cmd = Command::new(resolve_command(&cfg.command));
        cmd.args(&cfg.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        // Never `{cmd:?}`: on Windows the debug text of a Command includes its environment.
        let mut child = cmd.spawn().map_err(|e| format!("başlatılamadı ({}): {e}", cfg.command))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("çıkış akışı yok")?;
        let stderr = child.stderr.take().ok_or("hata akışı yok")?;
        let (tx, rx) = channel::<String>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        // Drain the error stream: a server that talks a lot must not fill the pipe and block. The kept part is longer than
        // STDERR_KEEP by the longest secret: `stderr_tail` drops that much from a cut front after masking.
        let secrets = secrets_of(std::slice::from_ref(cfg));
        let margin = secrets.first().map(String::len).unwrap_or(0);
        let keep = STDERR_KEEP + margin;
        let err = Arc::new(Mutex::new(Vec::new()));
        let cut_front = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (e2, c2) = (err.clone(), cut_front.clone());
        std::thread::spawn(move || {
            let mut r = stderr;
            let mut buf = [0u8; 2048];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut g = e2.lock().unwrap();
                g.extend_from_slice(&buf[..n]);
                let len = g.len();
                if len > keep {
                    g.drain(..len - keep);
                    c2.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
        });
        Ok(StdioRpc { child, stdin, rx, next: 0, err, secrets, cut_front })
    }

    fn send(&mut self, v: &Value) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("sunucu girişi kapalı")?;
        let mut line = v.to_string();
        line.push('\n');
        stdin.write_all(line.as_bytes()).and_then(|_| stdin.flush()).map_err(|e| format!("sunucuya yazılamadı: {e}"))
    }
}

impl Rpc for StdioRpc {
    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = match self.rx.recv_timeout(left) {
                Ok(l) => l,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Err(format!("{method}: {} sn içinde cevap gelmedi", timeout.as_secs())),
                Err(_) => return Err(format!("{method}: sunucu kapandı")),
            };
            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
            if v.get("method").is_some() {
                // A request of the server (ping and the like) gets an answer; a notification is ignored.
                if let Some(rid) = v.get("id").filter(|i| !i.is_null()) {
                    let reply = if v["method"] == "ping" { json!({ "jsonrpc": "2.0", "id": rid, "result": {} }) } else { json!({ "jsonrpc": "2.0", "id": rid, "error": { "code": -32601, "message": "method not found" } }) };
                    let _ = self.send(&reply);
                }
                continue;
            }
            if v["id"] == json!(id) {
                return rpc_result(&v);
            }
        }
    }
    fn notify(&mut self, method: &str, params: Value) {
        let _ = self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }
    fn close(&mut self) {
        self.stdin.take(); // the server sees the end of its input
        let deadline = Instant::now() + Duration::from_millis(600);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // Always the tree: a `.cmd` wrapper may have exited while its child still runs.
        kill_tree(&mut self.child);
    }
    fn stderr_tail(&self) -> String {
        let raw = String::from_utf8_lossy(&self.err.lock().unwrap()).into_owned();
        let mut t = redact(&self.secrets, &raw);
        if self.cut_front.load(std::sync::atomic::Ordering::SeqCst) {
            // A secret cut by the front edge is shorter than the longest secret and sits at the very start.
            let mut i = self.secrets.first().map(String::len).unwrap_or(0).min(t.len());
            while !t.is_char_boundary(i) {
                i += 1;
            }
            t = t[i..].to_string();
        }
        t
    }
}

struct HttpRpc {
    url: String,
    headers: Vec<(String, String)>,
    session: Option<String>,
    version: Option<String>,
    next: u64,
}

impl HttpRpc {
    fn new(cfg: &ServerCfg) -> HttpRpc {
        HttpRpc { url: cfg.url.clone(), headers: cfg.headers.clone(), session: None, version: None, next: 0 }
    }

    /// POST one message. Returns (status, content type, body). An event stream stays a reader: a server may keep the
    /// stream open after the answer (the specification only says it SHOULD close it), so the answer is read event by event.
    fn post(&mut self, body: &Value, timeout: Duration) -> Result<(u16, String, Body), String> {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(10))).timeout_global(Some(timeout)).http_status_as_error(false).build().into();
        let mut req = agent.post(&self.url).header("Content-Type", "application/json").header("Accept", "application/json, text/event-stream");
        if let Some(s) = &self.session {
            req = req.header("Mcp-Session-Id", s);
        }
        if let Some(v) = &self.version {
            req = req.header("MCP-Protocol-Version", v);
        }
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        // The error text of ureq may carry the address; it is cleaned by the caller (`redact`).
        let resp = req.send(body.to_string()).map_err(|e| format!("sunucuya ulaşılamadı: {e}"))?;
        let status = resp.status().as_u16();
        if let Some(s) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            self.session = Some(s.to_string());
        }
        let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
        let (_, mut b) = resp.into_parts();
        if ctype.contains("text/event-stream") && status < 400 {
            return Ok((status, ctype, Body::Stream(Box::new(b.into_reader()))));
        }
        let text = b.with_config().limit(32 * 1024 * 1024).read_to_string().map_err(|e| format!("cevap okunamadı: {e}"))?;
        Ok((status, ctype, Body::Text(text)))
    }
}

enum Body {
    Text(String),
    Stream(Box<dyn Read + Send>),
}

/// Read an SSE stream event by event and return at the first JSON-RPC answer with this id (a notice or a request of the
/// server before it is skipped). The reader is dropped by the caller: the connection closes even when the server holds it open.
fn sse_read(r: impl Read, id: u64) -> Option<Value> {
    let mut data: Vec<String> = Vec::new();
    let take = |data: &mut Vec<String>| -> Option<Value> {
        if data.is_empty() {
            return None;
        }
        let v = serde_json::from_str::<Value>(&data.join("\n")).ok();
        data.clear();
        v.filter(|v| v["id"] == json!(id) && v.get("method").is_none())
    };
    for line in BufReader::new(r).lines() {
        let Ok(line) = line else { break };
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if let Some(v) = take(&mut data) {
                return Some(v);
            }
        } else if let Some(d) = line.strip_prefix("data:") {
            data.push(d.strip_prefix(' ').unwrap_or(d).to_string());
        }
    }
    take(&mut data)
}

/// The JSON-RPC message with this id inside an SSE body (`data:` lines of one event joined by newlines).
pub fn sse_message(body: &str, id: u64) -> Option<Value> {
    let mut data: Vec<&str> = Vec::new();
    let mut found: Option<Value> = None;
    let flush = |data: &mut Vec<&str>, found: &mut Option<Value>| {
        if !data.is_empty() {
            if let Ok(v) = serde_json::from_str::<Value>(&data.join("\n")) {
                if v["id"] == json!(id) && v.get("method").is_none() {
                    *found = Some(v);
                }
            }
            data.clear();
        }
    };
    for line in body.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            flush(&mut data, &mut found);
        } else if let Some(d) = line.strip_prefix("data:") {
            data.push(d.strip_prefix(' ').unwrap_or(d));
        }
    }
    flush(&mut data, &mut found);
    found
}

impl Rpc for HttpRpc {
    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        let (status, ctype, body) = self.post(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }), timeout)?;
        let msg = match body {
            Body::Stream(r) => sse_read(r, id).ok_or_else(|| format!("{method}: akışta cevap yok"))?,
            Body::Text(text) => {
                if status >= 400 {
                    return Err(format!("{method}: HTTP {status}: {}", crate::util::cut_line(text.trim(), 300)));
                }
                if ctype.contains("text/event-stream") {
                    sse_message(&text, id).ok_or_else(|| format!("{method}: akışta cevap yok"))?
                } else {
                    let v: Value = serde_json::from_str(text.trim()).map_err(|e| format!("{method}: cevap JSON değil: {e}"))?;
                    match v {
                        Value::Array(a) => a.into_iter().find(|m| m["id"] == json!(id)).ok_or_else(|| format!("{method}: cevap listesinde yok"))?,
                        other => other,
                    }
                }
            }
        };
        if method == "initialize" {
            if let Some(ver) = msg["result"]["protocolVersion"].as_str() {
                self.version = Some(ver.to_string());
            }
        }
        rpc_result(&msg)
    }
    fn notify(&mut self, method: &str, params: Value) {
        let _ = self.post(&json!({ "jsonrpc": "2.0", "method": method, "params": params }), Duration::from_secs(10));
    }
    fn close(&mut self) {
        if let Some(s) = self.session.take() {
            // A server that never answers must not hold the exit of the agent: a few seconds at most.
            let agent: ureq::Agent = ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(2))).timeout_global(Some(Duration::from_secs(3))).http_status_as_error(false).build().into();
            let mut req = agent.delete(&self.url).header("Mcp-Session-Id", &s);
            for (k, v) in &self.headers {
                req = req.header(k, v);
            }
            let _ = req.call();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Hub
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ToolInfo {
    full: String,
    orig: String,
    description: String,
    schema: Value,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Running,
    Failed(String),
    Disabled,
}

struct Server {
    cfg: ServerCfg,
    state: State,
    tools: Vec<ToolInfo>,
    conn: Option<Arc<Mutex<Box<dyn Rpc>>>>,
    /// Tools left out and why (a name over 64 characters, a clash).
    skipped: Vec<String>,
}

#[derive(Default)]
struct Hub {
    servers: Vec<Server>,
    secrets: Vec<String>,
    /// Hash of the two files at the last `sync`.
    stamp: Option<u64>,
    reload: u64,
}

pub struct McpHub {
    home: PathBuf,
    session: String,
    st: Mutex<Hub>,
}

fn state_file(home: &Path) -> PathBuf {
    home.join("mcp-state.json")
}

/// (disabled names, reload counter) from `mcp-state.json`.
pub fn read_state(home: &Path) -> (Vec<String>, u64) {
    let v: Value = std::fs::read_to_string(state_file(home)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    let disabled = v["disabled"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    (disabled, v["reload"].as_u64().unwrap_or(0))
}

fn connect(cfg: &ServerCfg) -> Result<(Box<dyn Rpc>, Vec<Value>), String> {
    let mut rpc: Box<dyn Rpc> = match cfg.kind {
        Kind::Stdio => Box::new(StdioRpc::spawn(cfg)?),
        Kind::Http => Box::new(HttpRpc::new(cfg)),
    };
    let init = Duration::from_secs(INIT_TIMEOUT_S);
    let r = rpc.request("initialize", json!({ "protocolVersion": PROTOCOL_VERSION, "capabilities": {}, "clientInfo": { "name": "orkestra-agent", "version": env!("CARGO_PKG_VERSION") } }), init);
    if let Err(e) = r {
        let tail = rpc.stderr_tail();
        rpc.close();
        return Err(if tail.trim().is_empty() { e } else { format!("{e}; sunucu hata çıktısı: {}", crate::util::cut_line(tail.trim(), 400)) });
    }
    rpc.notify("notifications/initialized", json!({}));
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..50 {
        let p = match &cursor {
            Some(c) => json!({ "cursor": c }),
            None => json!({}),
        };
        match rpc.request("tools/list", p, init) {
            Ok(v) => {
                if let Some(a) = v["tools"].as_array() {
                    tools.extend(a.iter().cloned());
                }
                match v["nextCursor"].as_str().filter(|c| !c.is_empty()) {
                    Some(c) => cursor = Some(c.to_string()),
                    None => break,
                }
            }
            Err(e) => {
                rpc.close();
                return Err(e);
            }
        }
    }
    Ok((rpc, tools))
}

fn tool_infos(cfg: &ServerCfg, raw: &[Value], taken: &mut Vec<String>) -> (Vec<ToolInfo>, Vec<String>) {
    let prefix = format!("{TOOL_PREFIX}{}__", clean_name(&cfg.name));
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    for t in raw {
        let Some(orig) = t["name"].as_str().filter(|n| !n.is_empty()) else { continue };
        let full = format!("{prefix}{}", clean_name(orig));
        if full.len() > TOOL_NAME_MAX {
            skipped.push(format!("{orig}: araç adı {} karakter, sınır {TOOL_NAME_MAX}; atlandı", full.len()));
            continue;
        }
        if taken.contains(&full) {
            skipped.push(format!("{orig}: ad '{full}' başka bir araçla aynı; atlandı"));
            continue;
        }
        taken.push(full.clone());
        let mut schema = t["inputSchema"].clone();
        if !schema.is_object() {
            schema = json!({ "type": "object" });
        }
        if schema.get("type").is_none() {
            schema["type"] = json!("object");
        }
        out.push(ToolInfo { full, orig: orig.to_string(), description: t["description"].as_str().unwrap_or("").to_string(), schema });
    }
    (out, skipped)
}

impl McpHub {
    pub fn new(home: PathBuf, session: String) -> McpHub {
        McpHub { home, session, st: Mutex::new(Hub::default()) }
    }

    fn files_stamp(&self) -> (u64, Option<String>) {
        let mut bytes = std::fs::read(self.home.join("mcp.json")).unwrap_or_default();
        bytes.push(0);
        bytes.extend(std::fs::read(state_file(&self.home)).unwrap_or_default());
        (fnv64(&bytes), None)
    }

    /// Bring the running servers in line with `mcp.json` and `mcp-state.json`: start what is enabled and new,
    /// stop what was removed, disabled or changed. A reload (counter change) restarts every server. Cheap when
    /// nothing changed (two small file reads).
    pub fn sync(&self) {
        let (stamp, _) = self.files_stamp();
        {
            let g = self.st.lock().unwrap();
            if g.stamp == Some(stamp) {
                return;
            }
        }
        let text = std::fs::read_to_string(self.home.join("mcp.json")).unwrap_or_default();
        let (disabled, reload) = read_state(&self.home);
        let parsed = parse_config(&text);
        let (cfgs, file_error) = match parsed {
            Ok(c) => (c, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let mut g = self.st.lock().unwrap();
        let restart_all = g.reload != reload && g.stamp.is_some();
        let old: Vec<Server> = std::mem::take(&mut g.servers);
        let mut keep: HashMap<String, Server> = HashMap::new();
        for s in old {
            let same = cfgs.iter().any(|c| *c == s.cfg) && !restart_all;
            let wanted = same && !disabled.contains(&s.cfg.name) && !s.cfg.disabled && s.state != State::Disabled;
            if wanted && s.state == State::Running {
                keep.insert(s.cfg.name.clone(), s);
            } else {
                Self::stop(s);
            }
        }
        let secrets = secrets_of(&cfgs);
        // Connect the new ones in parallel, each with its own time limit.
        let mut jobs: Vec<(usize, ServerCfg)> = Vec::new();
        let mut slots: Vec<Option<Server>> = Vec::new();
        for (i, c) in cfgs.iter().enumerate() {
            if let Some(k) = keep.remove(&c.name) {
                slots.push(Some(k));
                continue;
            }
            if let Some(p) = &c.problem {
                slots.push(Some(Server { cfg: c.clone(), state: State::Failed(p.clone()), tools: vec![], conn: None, skipped: vec![] }));
            } else if c.disabled || disabled.contains(&c.name) {
                slots.push(Some(Server { cfg: c.clone(), state: State::Disabled, tools: vec![], conn: None, skipped: vec![] }));
            } else {
                slots.push(None);
                jobs.push((i, c.clone()));
            }
        }
        drop(g);
        let results: Vec<(usize, ServerCfg, Result<(Box<dyn Rpc>, Vec<Value>), String>)> = std::thread::scope(|s| {
            let hs: Vec<_> = jobs.into_iter().map(|(i, c)| s.spawn(move || { let r = connect(&c); (i, c, r) })).collect();
            hs.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        let mut taken: Vec<String> = slots.iter().flatten().flat_map(|s| s.tools.iter().map(|t| t.full.clone())).collect();
        for (i, c, r) in results {
            let srv = match r {
                Ok((rpc, raw)) => {
                    let (tools, skipped) = tool_infos(&c, &raw, &mut taken);
                    Server { cfg: c, state: State::Running, tools, conn: Some(Arc::new(Mutex::new(rpc))), skipped }
                }
                Err(e) => Server { cfg: c, state: State::Failed(redact(&secrets, &e)), tools: vec![], conn: None, skipped: vec![] },
            };
            slots[i] = Some(srv);
        }
        let mut g = self.st.lock().unwrap();
        g.servers = slots.into_iter().flatten().collect();
        g.secrets = secrets;
        g.stamp = Some(stamp);
        g.reload = reload;
        let status_error = file_error.map(|e| redact(&g.secrets, &e));
        self.write_status(&g, status_error.as_deref());
    }

    fn stop(s: Server) {
        if let Some(c) = s.conn {
            if let Ok(mut rpc) = c.lock() {
                rpc.close();
            }
        }
    }

    /// Stop every server and delete the status file. Safe to call twice.
    pub fn shutdown(&self) {
        let servers = std::mem::take(&mut self.st.lock().unwrap().servers);
        for s in servers {
            Self::stop(s);
        }
        let _ = std::fs::remove_file(self.status_path());
    }

    fn status_path(&self) -> PathBuf {
        let safe: String = self.session.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        self.home.join("mcp-status").join(format!("{safe}.json"))
    }

    /// The status file the core reads. Names and counts only; the error texts are cleaned.
    fn write_status(&self, g: &Hub, file_error: Option<&str>) {
        if g.servers.is_empty() && file_error.is_none() {
            let _ = std::fs::remove_file(self.status_path());
            return;
        }
        let servers: Vec<Value> = g
            .servers
            .iter()
            .map(|s| {
                let (state, error) = match &s.state {
                    State::Running => ("running", None),
                    State::Failed(e) => ("failed", Some(e.clone())),
                    State::Disabled => ("disabled", None),
                };
                json!({ "name": s.cfg.name, "state": state, "tools": s.tools.len(), "error": error.map(|e| crate::util::cut_line(&e, 600)), "skipped": s.skipped.iter().map(|x| redact(&g.secrets, x)).collect::<Vec<_>>() })
            })
            .collect();
        let doc = json!({ "pid": std::process::id(), "session": self.session, "updated": crate::util::now_iso(), "file_error": file_error, "servers": servers });
        let p = self.status_path();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(&p, doc.to_string());
    }

    /// Function schemas of every running server's tools (OpenAI function format).
    pub fn schemas(&self) -> Vec<Value> {
        let g = self.st.lock().unwrap();
        g.servers
            .iter()
            .filter(|s| s.state == State::Running)
            .flat_map(|s| s.tools.iter())
            .map(|t| {
                let desc = if t.description.trim().is_empty() { "(açıklama yok)".to_string() } else { t.description.trim().to_string() };
                json!({ "type": "function", "function": { "name": t.full, "description": redact(&g.secrets, &desc), "parameters": t.schema } })
            })
            .collect()
    }

    pub fn owns(&self, name: &str) -> bool {
        name.starts_with(TOOL_PREFIX) && self.st.lock().unwrap().servers.iter().any(|s| s.state == State::Running && s.tools.iter().any(|t| t.full == name))
    }

    /// One call of an external tool: the approval gate first (kind `connector`, the full name), then the server.
    pub fn call(&self, ctx: &ToolCtx, call_id: &str, name: &str, args: &Value) -> Result<String, String> {
        let (conn, orig, timeout, secrets) = {
            let g = self.st.lock().unwrap();
            let found = g.servers.iter().find(|s| s.state == State::Running && s.tools.iter().any(|t| t.full == name));
            let Some(s) = found else { return Err(format!("bilinmeyen araç: {name}")) };
            let t = s.tools.iter().find(|t| t.full == name).unwrap();
            (s.conn.clone().ok_or("sunucu bağlı değil")?, t.orig.clone(), Duration::from_secs(s.cfg.timeout_s), g.secrets.clone())
        };
        // The card shows the arguments (cut), so the user sees who a `send_message` goes to.
        let detail = redact(&secrets, &format!("{name} {}", crate::util::cut_line(&args.to_string(), 300)));
        ctx.core.gate(name, "connector", &[], &show(&ctx.cwd), None, Some(&detail))?;
        let r = {
            let mut rpc = conn.lock().map_err(|_| "sunucu kilidi bozuk".to_string())?;
            rpc.request("tools/call", json!({ "name": orig, "arguments": args }), timeout)
        };
        let r = r.map_err(|e| redact(&secrets, &e))?;
        let (text, is_error) = self.render(ctx, call_id, &r, &secrets);
        if is_error { Err(text) } else { Ok(text) }
    }

    /// Result of `tools/call` -> text (images go to the session folder and the next user message).
    fn render(&self, ctx: &ToolCtx, call_id: &str, r: &Value, secrets: &[String]) -> (String, bool) {
        let mut parts: Vec<String> = Vec::new();
        for item in r["content"].as_array().into_iter().flatten() {
            match item["type"].as_str().unwrap_or("") {
                "text" => parts.push(item["text"].as_str().unwrap_or("").to_string()),
                "image" => parts.push(image_item(ctx, call_id, item)),
                "audio" => parts.push("[ses öğesi atlandı: kendi ajan sesi okumaz]".into()),
                "resource" => {
                    let res = &item["resource"];
                    if let Some(t) = res["text"].as_str() {
                        parts.push(t.to_string());
                    } else {
                        parts.push(format!("[kaynak {}: ikili içerik atlandı]", res["uri"].as_str().unwrap_or("")));
                    }
                }
                "resource_link" => parts.push(format!("[bağlantı: {}]", item["uri"].as_str().unwrap_or(""))),
                other => parts.push(format!("[bilinmeyen öğe türü: {other}]")),
            }
        }
        if parts.is_empty() {
            if !r["structuredContent"].is_null() {
                parts.push(r["structuredContent"].to_string());
            } else {
                parts.push("(boş sonuç)".into());
            }
        }
        (redact(secrets, &parts.join("\n")), r["isError"].as_bool().unwrap_or(false))
    }
}

impl Drop for McpHub {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// One image item: a model with vision gets it as an image part of the next user message; else a note.
fn image_item(ctx: &ToolCtx, call_id: &str, item: &Value) -> String {
    let mime = item["mimeType"].as_str().unwrap_or("image/png");
    if !ctx.model.vision {
        return format!("{} [görüntü öğesi atlandı]", crate::hands::NO_VISION_NOTE_MCP);
    }
    let Some(bytes) = item["data"].as_str().and_then(crate::util::base64_decode) else { return "[görüntü öğesi okunamadı: veri base64 değil]".into() };
    if bytes.len() > IMAGE_MAX_BYTES {
        return format!("[görüntü öğesi atlandı: {} MB; sınır {} MB]", bytes.len() / (1024 * 1024), IMAGE_MAX_BYTES / (1024 * 1024));
    }
    match crate::hands::keep_bytes(ctx, call_id, &bytes, crate::hands::ext_of_mime(mime)) {
        Ok(()) => "[görüntü öğesi bir sonraki iletide gelir]".into(),
        Err(e) => format!("[görüntü öğesi saklanamadı: {e}]"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_forms_and_problems() {
        let t = r#"{"mcpServers":{
            "a":{"command":"node","args":["x.js"],"env":{"K":"gizli-deger"}},
            "b":{"url":"http://127.0.0.1:9/mcp","headers":{"Authorization":"Bearer abc"}},
            "c":{},
            "d":{"url":"http://x/sse","type":"sse"},
            "e f":{"command":"x"},"e_f":{"command":"y"},
            "g":{"command":"z","disabled":true}}}"#;
        let v = parse_config(t).unwrap();
        assert_eq!(v.len(), 7);
        assert_eq!(v[0].kind, Kind::Stdio);
        assert_eq!(v[0].env, vec![("K".to_string(), "gizli-deger".to_string())]);
        assert_eq!(v[1].kind, Kind::Http);
        assert!(v[2].problem.as_deref().unwrap().contains("command ya da url yok"));
        assert!(v[3].problem.as_deref().unwrap().contains("SSE"));
        assert!(v[5].problem.as_deref().unwrap().contains("aynı"), "{:?}", v[5].problem);
        assert!(v[6].disabled);
        assert!(parse_config("{bozuk").is_err());
        assert!(parse_config("").unwrap().is_empty());
        assert!(parse_config(r#"{"mcpServers":[]}"#).is_err());
    }

    #[test]
    fn secrets_are_masked_longest_first() {
        let cfgs = parse_config(r#"{"mcpServers":{"a":{"command":"x","env":{"A":"abcd","B":"abcdef","C":"ab"},"headers":{"H":"Bearer tok123"}}}}"#).unwrap();
        let s = secrets_of(&cfgs);
        assert_eq!(s.len(), 3, "the 2-character value is not a secret to mask: {s:?}");
        assert_eq!(redact(&s, "x abcdef y abcd z Bearer tok123 ab"), "x *** y *** z *** ab");
    }

    #[test]
    fn address_secrets_are_the_query_and_the_user_info() {
        assert_eq!(url_secrets("https://kul:par@host:1/mcp?token=abc&x=1#f"), vec!["token=abc&x=1".to_string(), "kul:par".to_string()]);
        assert_eq!(url_secrets("http://127.0.0.1:9/mcp"), Vec::<String>::new());
        assert_eq!(url_secrets("http://h/p@q"), Vec::<String>::new(), "an @ in the path is no user info");
    }

    #[test]
    fn sse_read_returns_at_the_answer_without_waiting_for_the_end() {
        // The reader hands out the two events and then blocks for ever; the function must return at the answer.
        struct Held(std::io::Cursor<Vec<u8>>);
        impl Read for Held {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(b)?;
                if n == 0 {
                    panic!("read past the answer: the stream was waited for");
                }
                Ok(n)
            }
        }
        let body = "data: {\"jsonrpc\":\"2.0\",\"method\":\"x\"}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"a\":1}}\n\n";
        assert_eq!(sse_read(Held(std::io::Cursor::new(body.as_bytes().to_vec())), 3).unwrap()["result"]["a"], 1);
    }

    #[test]
    fn sse_picks_the_answer_with_the_id() {
        let body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{}}\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":5,\"result\":{\"ok\":true}}\n\n";
        assert_eq!(sse_message(body, 5).unwrap()["result"]["ok"], true);
        assert!(sse_message(body, 6).is_none());
        // Two data lines make one event.
        let split = "data: {\"jsonrpc\":\"2.0\",\ndata: \"id\":1,\"result\":{}}\n\n";
        assert!(sse_message(split, 1).is_some());
    }

    #[test]
    fn long_and_clashing_tool_names_are_skipped_not_cut() {
        let cfg = parse_config(r#"{"mcpServers":{"srv":{"command":"x"}}}"#).unwrap().remove(0);
        let long = "a".repeat(80);
        let raw = vec![json!({"name": "list.items"}), json!({"name": "list_items"}), json!({"name": long}), json!({"name": "send_message", "inputSchema": {"properties": {}}})];
        let mut taken = Vec::new();
        let (tools, skipped) = tool_infos(&cfg, &raw, &mut taken);
        let names: Vec<&str> = tools.iter().map(|t| t.full.as_str()).collect();
        assert_eq!(names, vec!["mcp__srv__list_items", "mcp__srv__send_message"]);
        assert_eq!(skipped.len(), 2, "{skipped:?}");
        assert_eq!(tools[1].schema["type"], "object", "a schema without type gets one");
    }
}
