//! Test proxy server on 127.0.0.1, `std` only so other packages can pull it in with
//! `#[path = "..."] mod range_server;`.
//!
//! Features: path -> body map, HEAD and GET, `Range: bytes=k-` (206 + Content-Range),
//! "cut the connection after N bytes on the first GET", "ignore Range and answer 200",
//! redirects, a Hugging Face tree answer, and a log of every request (path, Range,
//! Authorization) that the test can read.
#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Req {
    pub method: String,
    /// Request target as sent, query included.
    pub path: String,
    pub range: Option<String>,
    pub authorization: Option<String>,
}

#[derive(Default)]
struct State {
    files: HashMap<String, Vec<u8>>,
    /// path -> bytes to send before dropping the connection (first GET only)
    cut_after: HashMap<String, usize>,
    cut_done: HashMap<String, bool>,
    ignore_range: HashMap<String, bool>,
    no_head: HashMap<String, bool>,
    redirects: HashMap<String, (u16, String)>,
    /// path prefix -> JSON body
    json: Vec<(String, String)>,
    /// path -> status for a plain error answer
    errors: HashMap<String, (u16, Vec<(String, String)>)>,
    /// path -> extra headers on file answers
    headers: HashMap<String, Vec<(String, String)>>,
    chunk: usize,
    chunk_delay_ms: u64,
    log: Vec<Req>,
}

pub struct Server {
    pub addr: SocketAddr,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
}

impl Server {
    pub fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1");
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(State { chunk: 16 * 1024, ..State::default() }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st, sp) = (state.clone(), stop.clone());
        thread::spawn(move || {
            while !sp.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((s, _)) => {
                        let st = st.clone();
                        thread::spawn(move || {
                            let _ = handle(s, st);
                        });
                    }
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Server { addr, state, stop }
    }

    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }
    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base(), path)
    }
    pub fn add_file(&self, path: &str, body: Vec<u8>) {
        self.state.lock().unwrap().files.insert(path.to_string(), body);
    }
    /// First GET of `path` sends `n` body bytes and then drops the connection.
    pub fn cut_after(&self, path: &str, n: usize) {
        self.state.lock().unwrap().cut_after.insert(path.to_string(), n);
    }
    pub fn ignore_range(&self, path: &str) {
        self.state.lock().unwrap().ignore_range.insert(path.to_string(), true);
    }
    /// HEAD on this path answers 405.
    pub fn no_head(&self, path: &str) {
        self.state.lock().unwrap().no_head.insert(path.to_string(), true);
    }
    pub fn add_redirect(&self, path: &str, status: u16, location: &str) {
        self.state.lock().unwrap().redirects.insert(path.to_string(), (status, location.to_string()));
    }
    /// Answer any request whose path (query stripped) starts with `prefix` with this JSON.
    pub fn add_json(&self, prefix: &str, body: &str) {
        self.state.lock().unwrap().json.push((prefix.to_string(), body.to_string()));
    }
    /// Hugging Face style tree answer: entries are (path, size, lfs oid or None).
    pub fn add_hf_tree(&self, repo: &str, rev: &str, dir: &str, entries: &[(&str, u64, Option<&str>)]) {
        let mut items = Vec::new();
        for (p, size, oid) in entries {
            let lfs = match oid {
                Some(o) => format!(r#","lfs":{{"oid":"{o}","size":{size},"pointerSize":134}}"#),
                None => String::new(),
            };
            items.push(format!(r#"{{"type":"file","oid":"abc","size":{size},"path":"{p}"{lfs}}}"#));
        }
        let prefix = if dir.is_empty() {
            format!("/api/models/{repo}/tree/{rev}")
        } else {
            format!("/api/models/{repo}/tree/{rev}/{dir}")
        };
        self.add_json(&prefix, &format!("[{}]", items.join(",")));
    }
    pub fn add_error(&self, path: &str, status: u16, headers: &[(&str, &str)]) {
        let h = headers.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        self.state.lock().unwrap().errors.insert(path.to_string(), (status, h));
    }
    pub fn add_header(&self, path: &str, name: &str, value: &str) {
        self.state
            .lock()
            .unwrap()
            .headers
            .entry(path.to_string())
            .or_default()
            .push((name.to_string(), value.to_string()));
    }
    /// Send bodies in `chunk`-byte pieces with `delay_ms` between pieces.
    pub fn throttle(&self, chunk: usize, delay_ms: u64) {
        let mut s = self.state.lock().unwrap();
        s.chunk = chunk;
        s.chunk_delay_ms = delay_ms;
    }
    pub fn requests(&self) -> Vec<Req> {
        self.state.lock().unwrap().log.clone()
    }
    pub fn requests_for(&self, path: &str) -> Vec<Req> {
        self.requests().into_iter().filter(|r| r.path.split('?').next() == Some(path)).collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle(mut s: TcpStream, state: Arc<Mutex<State>>) -> std::io::Result<()> {
    s.set_nonblocking(false)?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut tmp)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split(' ');
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    let mut range = None;
    let mut auth = None;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "range" => range = Some(v.trim().to_string()),
                "authorization" => auth = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }
    let bare = path.split('?').next().unwrap_or("").to_string();

    // Decide the answer while holding the lock, then write without it.
    let (chunk, delay, reply) = {
        let mut st = state.lock().unwrap();
        st.log.push(Req { method: method.clone(), path: path.clone(), range: range.clone(), authorization: auth });
        let reply = decide(&mut st, &method, &bare, range.as_deref());
        (st.chunk.max(1), st.chunk_delay_ms, reply)
    };

    match reply {
        Reply::Plain(status, headers, body) => {
            let mut h = format!("HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
            for (k, v) in headers {
                h.push_str(&format!("{k}: {v}\r\n"));
            }
            h.push_str("\r\n");
            s.write_all(h.as_bytes())?;
            if method != "HEAD" {
                s.write_all(&body)?;
            }
        }
        Reply::File { status, headers, body, cut } => {
            let mut h = format!("HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
            for (k, v) in headers {
                h.push_str(&format!("{k}: {v}\r\n"));
            }
            h.push_str("\r\n");
            s.write_all(h.as_bytes())?;
            if method != "HEAD" {
                let limit = cut.unwrap_or(body.len()).min(body.len());
                let mut sent = 0;
                while sent < limit {
                    let end = (sent + chunk).min(limit);
                    s.write_all(&body[sent..end])?;
                    s.flush()?;
                    sent = end;
                    if delay > 0 {
                        thread::sleep(Duration::from_millis(delay));
                    }
                }
            }
        }
    }
    s.flush()?;
    let _ = s.shutdown(Shutdown::Both);
    Ok(())
}

enum Reply {
    Plain(u16, Vec<(String, String)>, Vec<u8>),
    File { status: u16, headers: Vec<(String, String)>, body: Vec<u8>, cut: Option<usize> },
}

fn decide(st: &mut State, method: &str, path: &str, range: Option<&str>) -> Reply {
    if let Some((status, loc)) = st.redirects.get(path) {
        return Reply::Plain(*status, vec![("Location".into(), loc.clone())], Vec::new());
    }
    if let Some((status, h)) = st.errors.get(path) {
        return Reply::Plain(*status, h.clone(), b"error".to_vec());
    }
    for (prefix, body) in &st.json {
        if path.starts_with(prefix.as_str()) {
            return Reply::Plain(
                200,
                vec![("Content-Type".into(), "application/json".into())],
                body.clone().into_bytes(),
            );
        }
    }
    let Some(file) = st.files.get(path).cloned() else {
        return Reply::Plain(404, Vec::new(), b"not found".to_vec());
    };
    if method == "HEAD" && st.no_head.get(path).copied().unwrap_or(false) {
        return Reply::Plain(405, Vec::new(), Vec::new());
    }
    let mut headers = vec![("Accept-Ranges".to_string(), "bytes".to_string())];
    if let Some(extra) = st.headers.get(path) {
        headers.extend(extra.iter().cloned());
    }
    let total = file.len();
    let spec = range.and_then(|r| r.strip_prefix("bytes="));
    let want_start = spec.and_then(|r| r.split('-').next()).and_then(|a| a.parse::<usize>().ok());
    let want_end = spec.and_then(|r| r.split('-').nth(1)).and_then(|a| a.parse::<usize>().ok());
    let ignore = st.ignore_range.get(path).copied().unwrap_or(false);
    // The "cut" applies to the first GET that sends a body.
    let mut cut = None;
    if method == "GET" && !st.cut_done.get(path).copied().unwrap_or(false) {
        if let Some(n) = st.cut_after.get(path) {
            cut = Some(*n);
            st.cut_done.insert(path.to_string(), true);
        }
    }
    match want_start {
        Some(k) if !ignore => {
            if k >= total {
                return Reply::Plain(
                    416,
                    vec![("Content-Range".into(), format!("bytes */{total}"))],
                    Vec::new(),
                );
            }
            let end = want_end.map(|e| e.min(total - 1)).unwrap_or(total - 1);
            headers.push(("Content-Range".into(), format!("bytes {k}-{end}/{total}")));
            Reply::File { status: 206, headers, body: file[k..=end].to_vec(), cut }
        }
        _ => Reply::File { status: 200, headers, body: file, cut },
    }
}
