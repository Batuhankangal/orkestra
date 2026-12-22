//! orkestra-fetch: Orkestra's downloader (MIMARI §15.1, §15.2).
//!
//! A separate program the core starts as a process. Every output line on stdout is one JSON
//! object; a failure exits non-zero and the last line is `{"event":"error",...}`.
//! Sub-commands: `info`, `hf-info`, `get`.

mod page;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use ureq::config::Config;
use ureq::http::Uri;
use ureq::tls::{TlsConfig, TlsProvider};
use ureq::Agent;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_REDIRECTS: usize = 10;

/// The token value, kept only to scrub it from anything we print.
static SECRET: OnceLock<String> = OnceLock::new();

struct Fail {
    code: String,
    message: String,
}

impl Fail {
    fn new(code: &str, message: impl Into<String>) -> Fail {
        Fail { code: code.to_string(), message: message.into() }
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Fail {
        Fail::new("io", e.to_string())
    }
}

type R<T> = Result<T, Fail>;

fn emit(v: Value) {
    let mut line = v.to_string();
    if let Some(s) = SECRET.get() {
        if !s.is_empty() {
            line = line.replace(s.as_str(), "***");
        }
    }
    let out = std::io::stdout();
    let mut lock = out.lock();
    let _ = writeln!(lock, "{line}");
    let _ = lock.flush();
}

fn main() {
    // Sürüm sorusu (kurulum denetimi) hiçbir şey başlatmadan cevaplanır.
    if std::env::args().nth(1).is_some_and(|a| a == "--version" || a == "-V") {
        println!("orkestra-fetch {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => {}
        Err(f) => {
            emit(json!({"event":"error","code":f.code,"message":f.message}));
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------- arguments

struct Args {
    map: HashMap<String, String>,
}

impl Args {
    fn parse(args: &[String], allowed: &[&str]) -> R<Args> {
        let mut map = HashMap::new();
        let mut i = 0;
        while i < args.len() {
            let key = args[i].as_str();
            let Some(name) = key.strip_prefix("--") else {
                return Err(Fail::new("usage", format!("unexpected argument: {key}")));
            };
            if !allowed.contains(&name) {
                return Err(Fail::new("usage", format!("unknown option: --{name}")));
            }
            let Some(val) = args.get(i + 1) else {
                return Err(Fail::new("usage", format!("--{name} needs a value")));
            };
            map.insert(name.to_string(), val.clone());
            i += 2;
        }
        Ok(Args { map })
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.map.get(k).map(|s| s.as_str())
    }
    fn need(&self, k: &str) -> R<&str> {
        self.get(k).ok_or_else(|| Fail::new("usage", format!("--{k} is required")))
    }
    fn num(&self, k: &str) -> R<Option<u64>> {
        match self.get(k) {
            None => Ok(None),
            Some(v) => v
                .parse::<u64>()
                .map(Some)
                .map_err(|_| Fail::new("usage", format!("--{k} must be a whole number"))),
        }
    }
}

fn run(args: &[String]) -> R<()> {
    let Some(cmd) = args.first() else {
        return Err(Fail::new("usage", "usage: orkestra-fetch <info|hf-info|get|page|convert|search|parse-search> [options]"));
    };
    let rest = &args[1..];
    match cmd.as_str() {
        "info" => {
            let a = Args::parse(rest, &["url", "token-env"])?;
            let net = Net::new(a.get("token-env"))?;
            cmd_info(&net, a.need("url")?)
        }
        "hf-info" => {
            let a = Args::parse(rest, &["repo", "file", "rev", "base", "token-env"])?;
            let net = Net::new(a.get("token-env"))?;
            cmd_hf_info(
                &net,
                a.need("repo")?,
                a.need("file")?,
                a.get("rev").unwrap_or("main"),
                a.get("base").unwrap_or("https://huggingface.co"),
            )
        }
        "get" => {
            let a = Args::parse(
                rest,
                &["url", "out", "size", "sha256", "extract-to", "progress-ms", "token-env"],
            )?;
            let net = Net::new(a.get("token-env"))?;
            cmd_get(&net, &a)
        }
        // INT-008 (web özelliği): sayfa çekme ve arama; ayrıntı page.rs.
        "page" => page::cmd_page(&Args::parse(rest, &["url", "format", "max-chars", "selector", "download-dir", "timeout-s"])?),
        "convert" => page::cmd_convert(&Args::parse(rest, &["file", "base-url", "format", "max-chars", "selector"])?),
        "search" => page::cmd_search(&Args::parse(rest, &["mode", "url", "query", "count", "timeout-s"])?),
        "parse-search" => page::cmd_parse_search(&Args::parse(rest, &["file", "base-url", "count"])?),
        other => Err(Fail::new("usage", format!("unknown command: {other}"))),
    }
}

// ---------------------------------------------------------------- network

#[derive(Clone, Copy, PartialEq)]
enum Method {
    Head,
    Get,
}

struct Resp {
    status: u16,
    url: String,
    resp: ureq::http::Response<ureq::Body>,
}

impl Resp {
    fn header(&self, name: &str) -> Option<String> {
        self.resp.headers().get(name).and_then(|v| v.to_str().ok()).map(|s| s.trim().to_string())
    }
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

struct Net {
    agent: Agent,
    token: Option<String>,
}

impl Net {
    fn new(token_env: Option<&str>) -> R<Net> {
        let token = match token_env {
            None => None,
            Some(name) => match std::env::var(name) {
                Ok(v) if !v.is_empty() => {
                    let _ = SECRET.set(v.clone());
                    Some(v)
                }
                _ => {
                    return Err(Fail::new(
                        "token_missing",
                        format!("environment variable {name} is not set or empty"),
                    ));
                }
            },
        };
        let config: Config = Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .user_agent(format!("orkestra-fetch/{VERSION}"))
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).build())
            .build();
        Ok(Net { agent: Agent::new_with_config(config), token })
    }

    /// One request, following redirects by hand. Every hop is re-checked.
    fn request(&self, method: Method, url: &str, range: Option<&str>) -> R<Resp> {
        let first = check_url(url, None)?;
        let first_https = first.scheme_str() == Some("https");
        let origin = authority_key(&first);
        let mut current = url.to_string();
        for _ in 0..=MAX_REDIRECTS {
            let uri = check_url(&current, Some(first_https))?;
            let mut b = match method {
                Method::Head => self.agent.head(&current),
                Method::Get => self.agent.get(&current),
            };
            if let Some(r) = range {
                b = b.header("Range", r);
            }
            if let Some(t) = &self.token {
                if authority_key(&uri) == origin {
                    b = b.header("Authorization", format!("Bearer {t}"));
                }
            }
            let resp = b.call().map_err(|e| Fail::new("network", e.to_string()))?;
            let status = resp.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let loc = resp
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.trim().to_string());
                let Some(loc) = loc else {
                    return Err(Fail::new(&format!("http_{status}"), "redirect without Location"));
                };
                current = resolve(&current, &loc);
                continue;
            }
            return Ok(Resp { status, url: current, resp });
        }
        Err(Fail::new("too_many_redirects", format!("more than {MAX_REDIRECTS} redirects")))
    }

    fn ensure_ok(&self, r: &Resp) -> R<()> {
        if r.ok() {
            return Ok(());
        }
        Err(http_error(r))
    }
}

fn http_error(r: &Resp) -> Fail {
    let mut msg = format!("server answered {}", r.status);
    if r.status == 429 {
        if let Some(ra) = r.header("retry-after") {
            msg.push_str(&format!("; Retry-After: {ra}"));
        }
    }
    Fail::new(&format!("http_{}", r.status), msg)
}

fn authority_key(u: &Uri) -> String {
    let host = u.host().unwrap_or("").to_ascii_lowercase();
    let port = u.port_u16().unwrap_or(if u.scheme_str() == Some("https") { 443 } else { 80 });
    format!("{host}:{port}")
}

/// `https` only; the one exception is `http://127.0.0.1` (for tests). When the first address
/// was `https`, later hops must be `https` as well.
fn check_url(url: &str, first_https: Option<bool>) -> R<Uri> {
    let uri: Uri = url.parse().map_err(|_| Fail::new("invalid_url", "address cannot be parsed"))?;
    let scheme = uri.scheme_str().unwrap_or("");
    let host = uri.host().unwrap_or("");
    let allowed = match scheme {
        "https" => true,
        "http" => host == "127.0.0.1",
        _ => false,
    };
    if !allowed {
        return Err(Fail::new("insecure_url", format!("only https addresses are allowed: {scheme}://{host}")));
    }
    if first_https == Some(true) && scheme != "https" {
        return Err(Fail::new("insecure_url", "redirect from https to http is not allowed"));
    }
    if host.is_empty() {
        return Err(Fail::new("invalid_url", "address has no host"));
    }
    Ok(uri)
}

/// Resolve a `Location` value against the address that returned it.
fn resolve(base: &str, loc: &str) -> String {
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return loc.to_string();
    }
    let scheme_end = base.find("://").map(|i| i + 3).unwrap_or(0);
    let scheme = &base[..scheme_end];
    if let Some(rest) = loc.strip_prefix("//") {
        return format!("{scheme}{rest}");
    }
    let after = &base[scheme_end..];
    let auth_len = after.find('/').unwrap_or(after.len());
    let origin = &base[..scheme_end + auth_len];
    if loc.starts_with('/') {
        return format!("{origin}{loc}");
    }
    let path_part = &after[auth_len..];
    let path_only = path_part.split(['?', '#']).next().unwrap_or("");
    let dir = match path_only.rfind('/') {
        Some(i) => &path_only[..=i],
        None => "/",
    };
    format!("{origin}{dir}{loc}")
}

// ---------------------------------------------------------------- helpers

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode_path(s: &str) -> String {
    let mut out = String::new();
    for c in s.bytes() {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

fn last_segment(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn file_name_of(r: &Resp) -> String {
    if let Some(cd) = r.header("content-disposition") {
        let lower = cd.to_ascii_lowercase();
        if let Some(i) = lower.find("filename*=") {
            let v = cd[i + 10..].split(';').next().unwrap_or("").trim().trim_matches('"');
            let v = v.splitn(3, '\'').nth(2).unwrap_or(v);
            let n = percent_decode(v);
            if !last_segment(&n).is_empty() {
                return last_segment(&n).to_string();
            }
        }
        if let Some(i) = lower.find("filename=") {
            let v = cd[i + 9..].split(';').next().unwrap_or("").trim().trim_matches('"');
            if !last_segment(v).is_empty() {
                return last_segment(v).to_string();
            }
        }
    }
    let path = r.url.split(['?', '#']).next().unwrap_or("");
    let after = path.find("://").map(|i| &path[i + 3..]).unwrap_or(path);
    let p = after.find('/').map(|i| &after[i..]).unwrap_or("");
    percent_decode(last_segment(p))
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_file(p: &Path) -> R<String> {
    let mut f = File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let d = h.finalize();
    Ok(hex(d.as_slice()))
}

fn random_hex() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    h.write_u128(nanos);
    format!("{:016x}", h.finish())
}

/// `bytes a-b/total` -> (a, total)
fn parse_content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes")?.trim();
    let (range, total) = rest.split_once('/')?;
    let start = range.split('-').next()?.trim().parse::<u64>().ok()?;
    let total = total.trim().parse::<u64>().ok();
    Some((start, total))
}

// ---------------------------------------------------------------- info

fn cmd_info(net: &Net, url: &str) -> R<()> {
    let head = net.request(Method::Head, url, None)?;
    let head_len = head.header("content-length").and_then(|v| v.parse::<u64>().ok());
    if head.ok() && head_len.is_some() {
        emit(json!({
            "event": "info",
            "url": head.url,
            "name": file_name_of(&head),
            "size": head_len,
            "accept_ranges": head
                .header("accept-ranges")
                .map(|v| v.to_ascii_lowercase().contains("bytes"))
                .unwrap_or(false),
        }));
        return Ok(());
    }
    // The server does not answer HEAD usefully: ask for one byte instead.
    let get = net.request(Method::Get, url, Some("bytes=0-0"))?;
    net.ensure_ok(&get)?;
    let (size, ranges) = if get.status == 206 {
        let total = get
            .header("content-range")
            .and_then(|v| parse_content_range(&v))
            .and_then(|(_, t)| t);
        (total, true)
    } else {
        (get.header("content-length").and_then(|v| v.parse::<u64>().ok()), false)
    };
    emit(json!({
        "event": "info",
        "url": get.url,
        "name": file_name_of(&get),
        "size": size,
        "accept_ranges": ranges,
    }));
    Ok(())
}

fn cmd_hf_info(net: &Net, repo: &str, file: &str, rev: &str, base: &str) -> R<()> {
    let base = base.trim_end_matches('/');
    let dir = match file.rfind('/') {
        Some(i) => &file[..i],
        None => "",
    };
    let mut url = format!("{base}/api/models/{}/tree/{}", percent_encode_path(repo), percent_encode_path(rev));
    if !dir.is_empty() {
        url.push('/');
        url.push_str(&percent_encode_path(dir));
    }
    url.push_str("?recursive=false");
    let resp = net.request(Method::Get, &url, None)?;
    net.ensure_ok(&resp)?;
    let mut body = Vec::new();
    resp.resp
        .into_body()
        .into_reader()
        .take(64 * 1024 * 1024)
        .read_to_end(&mut body)
        .map_err(|e| Fail::new("network", e.to_string()))?;
    let v: Value = serde_json::from_slice(&body)
        .map_err(|_| Fail::new("bad_response", "tree answer is not JSON"))?;
    let entry = v
        .as_array()
        .and_then(|a| a.iter().find(|e| e.get("path").and_then(|p| p.as_str()) == Some(file)));
    let Some(entry) = entry else {
        return Err(Fail::new("not_found", format!("{file} is not in {repo}@{rev}")));
    };
    let size = entry.get("size").and_then(|s| s.as_u64());
    let sha = entry
        .get("lfs")
        .and_then(|l| l.get("oid"))
        .and_then(|o| o.as_str())
        .filter(|o| is_hex64(o))
        .map(|o| o.to_ascii_lowercase());
    emit(json!({
        "event": "info",
        "url": format!("{base}/{repo}/resolve/{rev}/{file}"),
        "name": last_segment(file),
        "size": size,
        "sha256": sha,
    }));
    Ok(())
}

// ---------------------------------------------------------------- get

fn part_path(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

fn cmd_get(net: &Net, a: &Args) -> R<()> {
    let url = a.need("url")?;
    let out = PathBuf::from(a.need("out")?);
    let size = a.num("size")?;
    let progress_ms = a.num("progress-ms")?.unwrap_or(500);
    let want_sha = match a.get("sha256") {
        None => None,
        Some(s) if is_hex64(s) => Some(s.to_ascii_lowercase()),
        Some(_) => return Err(Fail::new("usage", "--sha256 must be 64 hex characters")),
    };
    let extract_to = a.get("extract-to").map(PathBuf::from);
    if let Some(d) = &extract_to {
        if d.exists() {
            return Err(Fail::new("exists", format!("{} already exists", d.display())));
        }
    }
    // Reject an unusable address before touching the disk.
    check_url(url, None)?;
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let part = part_path(&out);

    let mut k = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if let Some(s) = size {
        if k > s {
            fs::remove_file(&part)?;
            k = 0;
        }
    }

    let already_complete = k > 0 && size == Some(k);
    if already_complete {
        emit(json!({"event":"start","url":url,"total":size,"resumed_from":k,"range_ignored":false}));
    } else {
        download(net, url, &part, k, size, progress_ms)?;
    }

    // Verify.
    let len = fs::metadata(&part)?.len();
    if let Some(s) = size {
        if len != s {
            let _ = fs::remove_file(&part);
            return Err(Fail::new("size_mismatch", format!("expected {s} bytes, got {len}")));
        }
    }
    let got = sha256_file(&part)?;
    let verified = match &want_sha {
        Some(w) => {
            if !digest_equal(w, &got) {
                let _ = fs::remove_file(&part);
                return Err(Fail::new("digest_mismatch", format!("expected {w}, got {got}")));
            }
            true
        }
        None => false,
    };
    fs::rename(&part, &out)?;

    let mut extracted: Option<String> = None;
    if let Some(dest) = &extract_to {
        let lname = out.to_string_lossy().to_lowercase();
        if lname.ends_with(".tgz") || lname.ends_with(".tar.gz") {
            extract_tgz(&out, dest)?;
        } else {
            extract_zip(&out, dest)?;
        }
        let _ = fs::remove_file(&out);
        extracted = Some(dest.display().to_string());
    }
    let mut done = json!({
        "event":"done",
        "path": out.display().to_string(),
        "bytes": len,
        "sha256": got,
        "digest_verified": verified,
    });
    if let Some(e) = extracted {
        done["extracted_to"] = Value::String(e);
    }
    emit(done);
    Ok(())
}

fn digest_equal(want: &str, got: &str) -> bool {
    want == got
}

/// Fetch into `part` starting at `k` bytes. Emits `start` and `progress` lines.
fn download(net: &Net, url: &str, part: &Path, mut k: u64, size: Option<u64>, progress_ms: u64) -> R<()> {
    let mut retried = false;
    loop {
        let range = if k > 0 { Some(format!("bytes={k}-")) } else { None };
        let resp = net.request(Method::Get, url, range.as_deref())?;
        if resp.status == 416 && k > 0 && !retried {
            // The partial file no longer fits the server's file: start over.
            fs::remove_file(part)?;
            k = 0;
            retried = true;
            continue;
        }
        net.ensure_ok(&resp)?;
        let clen = resp.header("content-length").and_then(|v| v.parse::<u64>().ok());
        let mut range_ignored = false;
        let total;
        let append;
        if resp.status == 206 {
            let cr = resp.header("content-range").and_then(|v| parse_content_range(&v));
            let Some((start, t)) = cr else {
                return Err(Fail::new("bad_range", "206 answer without a usable Content-Range"));
            };
            if start != k {
                return Err(Fail::new("bad_range", format!("server started at {start}, expected {k}")));
            }
            total = t.or_else(|| clen.map(|c| c + k)).or(size);
            append = true;
        } else {
            if k > 0 {
                range_ignored = true;
            }
            k = 0;
            total = clen.or(size);
            append = false;
        }
        let mut file = if append {
            OpenOptions::new().append(true).open(part)?
        } else {
            File::create(part)?
        };
        emit(json!({
            "event":"start","url":resp.url,"total":total,"resumed_from":k,"range_ignored":range_ignored
        }));

        let mut reader = resp.resp.into_body().into_reader();
        let mut buf = vec![0u8; 64 * 1024];
        let mut written = k;
        let mut got_now: u64 = 0;
        let interval = Duration::from_millis(progress_ms);
        let mut last_emit = Instant::now();
        let mut last_bytes = written;
        let mut last_reported = u64::MAX;
        loop {
            let n = match reader.read(&mut buf) {
                Ok(n) => n,
                Err(e) => {
                    let _ = file.flush();
                    return Err(Fail::new("network", e.to_string()));
                }
            };
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            written += n as u64;
            got_now += n as u64;
            let el = last_emit.elapsed();
            if el >= interval {
                let speed = ((written - last_bytes) as f64 / el.as_secs_f64().max(0.000_001)) as u64;
                emit(json!({"event":"progress","bytes":written,"total":total,"speed_bps":speed}));
                last_emit = Instant::now();
                last_bytes = written;
                last_reported = written;
            }
        }
        file.flush()?;
        drop(file);
        if let Some(c) = clen {
            if got_now != c {
                return Err(Fail::new(
                    "network",
                    format!("connection closed early: got {got_now} of {c} bytes"),
                ));
            }
        }
        if last_reported != written {
            let el = last_emit.elapsed();
            let speed = ((written - last_bytes) as f64 / el.as_secs_f64().max(0.000_001)) as u64;
            emit(json!({"event":"progress","bytes":written,"total":total,"speed_bps":speed}));
        }
        return Ok(());
    }
}

// ---------------------------------------------------------------- zip

/// True when the entry path stays inside the target folder.
fn entry_is_safe(name: &str) -> bool {
    let n = name.replace('\\', "/");
    if n.starts_with('/') || n.contains(':') || n.contains('\0') {
        return false;
    }
    !n.split('/').any(|c| c == "..")
}

fn extract_zip(zip_path: &Path, dest: &Path) -> R<()> {
    if dest.exists() {
        return Err(Fail::new("exists", format!("{} already exists", dest.display())));
    }
    let f = File::open(zip_path)?;
    let mut ar = zip::ZipArchive::new(f).map_err(|e| Fail::new("bad_archive", e.to_string()))?;
    // Check every entry before writing anything.
    for i in 0..ar.len() {
        let e = ar.by_index(i).map_err(|e| Fail::new("bad_archive", e.to_string()))?;
        let is_link = e.unix_mode().map(|m| m & 0o170000 == 0o120000).unwrap_or(false);
        let name = String::from_utf8_lossy(e.name_raw()).into_owned();
        if !entry_is_safe(&name) || is_link {
            return Err(Fail::new("unsafe_archive", format!("entry leaves the target folder: {name}")));
        }
    }
    let mut tmp_name = dest.as_os_str().to_os_string();
    tmp_name.push(format!(".tmp-{}", random_hex()));
    let tmp = PathBuf::from(tmp_name);
    fs::create_dir_all(&tmp)?;
    let res = (|| -> R<()> {
        for i in 0..ar.len() {
            let mut e = ar.by_index(i).map_err(|e| Fail::new("bad_archive", e.to_string()))?;
            let rel = String::from_utf8_lossy(e.name_raw()).replace('\\', "/");
            let mut target = tmp.clone();
            for c in rel.split('/').filter(|c| !c.is_empty() && *c != ".") {
                target.push(c);
            }
            if e.is_dir() {
                fs::create_dir_all(&target)?;
                continue;
            }
            if let Some(p) = target.parent() {
                fs::create_dir_all(p)?;
            }
            let mut o = File::create(&target)?;
            std::io::copy(&mut e, &mut o).map_err(|e| Fail::new("bad_archive", e.to_string()))?;
        }
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if dest.exists() {
        let _ = fs::remove_dir_all(&tmp);
        return Err(Fail::new("exists", format!("{} already exists", dest.display())));
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// Opens a `.tgz` (gzip + ustar tar) into `dest`. Same safety rules as the zip path: every entry is checked
/// before anything is written, links and unsafe names are refused, `dest` must not exist (written to a temp
/// folder first, then renamed).
fn extract_tgz(path: &Path, dest: &Path) -> R<()> {
    use std::io::Read;
    if dest.exists() {
        return Err(Fail::new("exists", format!("{} already exists", dest.display())));
    }
    let mut dec = flate2::read::GzDecoder::new(File::open(path)?);
    let mut data = Vec::new();
    dec.read_to_end(&mut data).map_err(|e| Fail::new("bad_archive", e.to_string()))?;
    // (name, start, size, is_dir)
    let mut entries: Vec<(String, usize, usize, bool)> = Vec::new();
    let mut pos = 0usize;
    while pos + 512 <= data.len() {
        let h = &data[pos..pos + 512];
        if h.iter().all(|b| *b == 0) {
            break;
        }
        let field = |a: usize, b: usize| -> String { String::from_utf8_lossy(&h[a..b]).trim_matches(|c| c == '\0' || c == ' ').to_string() };
        let mut name = field(0, 100);
        let prefix = field(345, 500);
        if !prefix.is_empty() {
            name = format!("{prefix}/{name}");
        }
        let size = usize::from_str_radix(&field(124, 136), 8).map_err(|_| Fail::new("bad_archive", "bad tar size"))?;
        let kind = h[156];
        let start = pos + 512;
        if start + size > data.len() {
            return Err(Fail::new("bad_archive", "tar entry runs past the end"));
        }
        match kind {
            b'0' | 0 => entries.push((name, start, size, false)),
            b'5' => entries.push((name, start, 0, true)),
            b'x' | b'g' => {} // pax header: names of this archive family are plain
            _ => return Err(Fail::new("unsafe_archive", format!("entry type not allowed: {name}"))),
        }
        pos = start + size.div_ceil(512) * 512;
    }
    for (n, ..) in &entries {
        if !entry_is_safe(n) {
            return Err(Fail::new("unsafe_archive", format!("entry leaves the target folder: {n}")));
        }
    }
    let mut tmp_name = dest.as_os_str().to_os_string();
    tmp_name.push(format!(".tmp-{}", random_hex()));
    let tmp = PathBuf::from(tmp_name);
    fs::create_dir_all(&tmp)?;
    let res = (|| -> R<()> {
        for (n, start, size, is_dir) in &entries {
            let mut target = tmp.clone();
            for c in n.split('/').filter(|c| !c.is_empty() && *c != ".") {
                target.push(c);
            }
            if *is_dir {
                fs::create_dir_all(&target)?;
                continue;
            }
            if let Some(p) = target.parent() {
                fs::create_dir_all(p)?;
            }
            fs::write(&target, &data[*start..*start + *size])?;
        }
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if dest.exists() {
        let _ = fs::remove_dir_all(&tmp);
        return Err(Fail::new("exists", format!("{} already exists", dest.display())));
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e.into());
    }
    Ok(())
}
