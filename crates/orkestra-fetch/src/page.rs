//! `web.fetch` and `web.search` work (INT-008, MIMARI §16.1c). The core never touches the network:
//! it starts this program and reads one JSON line.
//!
//! Sub-commands (all print one JSON object on the last line; a failure is `{"event":"error",...}`):
//! - `page --url U [--format markdown|text|html] [--max-chars N] [--selector CSS] [--download-dir D] [--timeout-s N]`
//! - `convert --file F --base-url U [--format ..] [--max-chars N] [--selector CSS]` (HTML already in a file: `render: true`)
//! - `search --mode template|searxng --url U --query Q [--count N] [--timeout-s N]`
//! - `parse-search --file F --base-url U [--count N]` (result page already in a file: the browser provider)
//!
//! There is no built-in list of forbidden sites or addresses (product decision, 19.12.2026): local addresses
//! can be fetched. Only `http` and `https` are fetched. Libraries: `htmd` (HTML to markdown),
//! `scraper` (CSS selectors, result parsing), `encoding_rs` (non-UTF-8 pages, e.g. windows-1254).

use crate::{Args, Fail, R, emit, resolve};
use scraper::{ElementRef, Html, Selector, node::Node};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use ureq::Agent;
use ureq::config::Config;
use ureq::tls::{TlsConfig, TlsProvider};

const MAX_REDIRECTS: usize = 10;
/// A text answer is read up to this many bytes; more is cut (and said).
const TEXT_CAP: u64 = 12 * 1024 * 1024;
/// A binary answer is written to disk up to this many bytes.
const BINARY_CAP: u64 = 1024 * 1024 * 1024;
const DEFAULT_MAX_CHARS: usize = 20_000;

fn agent(timeout_s: u64) -> Agent {
    let config: Config = Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(format!("Mozilla/5.0 (compatible; orkestra-fetch/{})", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(timeout_s.min(60))))
        .timeout_global(Some(Duration::from_secs(timeout_s)))
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).build())
        .build();
    Agent::new_with_config(config)
}

struct Got {
    final_url: String,
    redirects: usize,
    status: u16,
    content_type: String,
    disposition: String,
    resp: ureq::http::Response<ureq::Body>,
}

/// GET with redirects followed by hand; every hop must be http or https.
fn get(agent: &Agent, url: &str, accept: &str) -> R<Got> {
    let mut current = url.trim().to_string();
    for hops in 0..=MAX_REDIRECTS {
        let uri: ureq::http::Uri = current.parse().map_err(|_| Fail::new("invalid_url", format!("address cannot be parsed: {current}")))?;
        if !matches!(uri.scheme_str(), Some("http" | "https")) || uri.host().is_none_or(str::is_empty) {
            return Err(Fail::new("invalid_url", format!("only http and https addresses are fetched: {current}")));
        }
        let resp = agent.get(&current).header("Accept", accept).header("Accept-Language", "tr,en;q=0.8").call().map_err(|e| Fail::new("network", e.to_string()))?;
        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = resp.headers().get("location").and_then(|v| v.to_str().ok()).map(|s| s.trim().to_string());
            let Some(loc) = loc else { return Err(Fail::new(&format!("http_{status}"), "redirect without Location")) };
            current = resolve(&current, &loc);
            continue;
        }
        let h = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").trim().to_string();
        return Ok(Got { final_url: current, redirects: hops, status, content_type: h("content-type"), disposition: h("content-disposition"), resp });
    }
    Err(Fail::new("too_many_redirects", format!("more than {MAX_REDIRECTS} redirects")))
}

fn is_textual(ct: &str) -> bool {
    let main = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    main.is_empty() || main.starts_with("text/") || ["json", "xml", "javascript", "html", "yaml", "csv"].iter().any(|k| main.contains(k))
}

fn is_html(ct: &str, body: &str) -> bool {
    let main = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if main.contains("html") {
        return true;
    }
    if !main.is_empty() && main != "application/octet-stream" {
        return false;
    }
    let head: String = body.chars().take(512).collect::<String>().to_ascii_lowercase();
    head.contains("<html") || head.contains("<!doctype html") || head.contains("<body")
}

/// Decode the body: header charset, then `<meta charset>`, then UTF-8.
fn decode(bytes: &[u8], content_type: &str) -> String {
    let from_header = content_type.to_ascii_lowercase().split("charset=").nth(1).map(|c| c.trim().trim_matches('"').split([';', ' ']).next().unwrap_or("").to_string());
    let label = from_header.filter(|l| !l.is_empty()).or_else(|| {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).to_ascii_lowercase();
        let i = head.find("charset=")? + 8;
        let rest = head[i..].trim_start_matches(['"', '\'']);
        Some(rest.split(['"', '\'', ';', '>', ' ', '/']).next().unwrap_or("").to_string()).filter(|l| !l.is_empty())
    });
    let enc = label.and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes())).unwrap_or(encoding_rs::UTF_8);
    enc.decode(bytes).0.into_owned()
}

fn read_capped(resp: ureq::http::Response<ureq::Body>, cap: u64) -> R<(Vec<u8>, bool)> {
    let mut reader = resp.into_body().into_reader();
    let mut buf = Vec::new();
    (&mut reader).take(cap + 1).read_to_end(&mut buf).map_err(|e| Fail::new("network", e.to_string()))?;
    let cut = buf.len() as u64 > cap;
    buf.truncate(cap as usize);
    Ok((buf, cut))
}

fn safe_name(s: &str) -> String {
    let cleaned: String = s.chars().map(|c| if c.is_alphanumeric() || "._- ()".contains(c) { c } else { '_' }).collect();
    let t = cleaned.trim().trim_matches('.').to_string();
    if t.is_empty() { "indirilen".to_string() } else { t.chars().take(120).collect() }
}

fn extension_of(ct: &str) -> &'static str {
    match ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "application/pdf" => ".pdf",
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "image/svg+xml" => ".svg",
        "application/zip" => ".zip",
        _ => ".bin",
    }
}

fn file_name(g: &Got) -> String {
    let from_disp = g.disposition.split("filename=").nth(1).map(|v| v.trim().trim_matches('"').split(';').next().unwrap_or("").trim_matches('"').to_string());
    let from_url = g.final_url.split(['?', '#']).next().and_then(|u| u.rsplit('/').next()).map(str::to_string);
    let name = safe_name(&from_disp.filter(|n| !n.is_empty()).or(from_url.filter(|n| !n.contains(':') && !n.is_empty())).unwrap_or_default());
    let name = if name == "indirilen" { format!("indirilen{}", extension_of(&g.content_type)) } else { name };
    if Path::new(&name).extension().is_none() { format!("{name}{}", extension_of(&g.content_type)) } else { name }
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), format!(".{e}")),
        None => (name.to_string(), String::new()),
    };
    (1..10_000).map(|i| dir.join(format!("{stem}-{i}{ext}"))).find(|p| !p.exists()).unwrap_or_else(|| dir.join(format!("{stem}-x{ext}")))
}

// ---------------------------------------------------------------- conversion

fn skip_node(name: &str) -> bool {
    matches!(name, "script" | "style" | "noscript" | "template" | "svg" | "head")
}

fn block_tag(name: &str) -> bool {
    matches!(name, "p" | "div" | "br" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "section" | "article" | "header" | "footer" | "ul" | "ol" | "table" | "pre" | "blockquote" | "main" | "nav" | "form")
}

fn push_text(node: ego_tree::NodeRef<Node>, out: &mut String) {
    match node.value() {
        Node::Text(t) => {
            let s = t.trim();
            if !s.is_empty() {
                if !out.is_empty() && !out.ends_with(['\n', ' ']) {
                    out.push(' ');
                }
                out.push_str(&s.split_whitespace().collect::<Vec<_>>().join(" "));
            }
        }
        Node::Element(e) => {
            let name = e.name();
            if skip_node(name) {
                return;
            }
            let block = block_tag(name);
            if block && !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            for c in node.children() {
                push_text(c, out);
            }
            if block && !out.ends_with('\n') {
                out.push('\n');
            }
        }
        _ => {
            for c in node.children() {
                push_text(c, out);
            }
        }
    }
}

fn plain_text(html: &str) -> String {
    let doc = Html::parse_document(html);
    let mut out = String::new();
    push_text(*doc.root_element(), &mut out);
    out.trim().to_string()
}

fn markdown(html: &str) -> R<String> {
    let conv = htmd::HtmlToMarkdown::builder().skip_tags(vec!["script", "style", "noscript", "template", "svg", "head"]).build();
    let md = conv.convert(html).map_err(|e| Fail::new("convert", e.to_string()))?;
    // Collapse runs of blank lines.
    let mut out = String::with_capacity(md.len());
    let mut blank = 0;
    for line in md.lines() {
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    Ok(out.trim().to_string())
}

fn title_of(doc: &Html) -> String {
    let sel = Selector::parse("title").unwrap();
    doc.select(&sel).next().map(|t| t.text().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default()
}

/// The part of the page the call asked for (`selector`), as HTML.
fn select_html(html: &str, selector: Option<&str>) -> R<String> {
    let Some(sel) = selector.filter(|s| !s.trim().is_empty()) else { return Ok(html.to_string()) };
    let parsed = Selector::parse(sel).map_err(|_| Fail::new("bad_selector", format!("CSS selector cannot be parsed: {sel}")))?;
    let doc = Html::parse_document(html);
    let parts: Vec<String> = doc.select(&parsed).map(|e| e.html()).collect();
    if parts.is_empty() {
        return Err(Fail::new("selector_no_match", format!("no element matches the selector: {sel}")));
    }
    Ok(parts.join("\n"))
}

fn cut(text: String, max_chars: usize) -> (String, bool, usize) {
    let total = text.chars().count();
    if total <= max_chars {
        return (text, false, total);
    }
    (text.chars().take(max_chars).collect(), true, total)
}

/// HTML body → the asked format, cut at `max_chars`. Returns the answer fields.
fn render_html(html: &str, format: &str, max_chars: usize, selector: Option<&str>) -> R<Value> {
    let title = title_of(&Html::parse_document(html));
    let part = select_html(html, selector)?;
    let body = match format {
        "html" => part,
        "text" => plain_text(&part),
        _ => markdown(&part)?,
    };
    let (text, truncated, total) = cut(body, max_chars);
    Ok(json!({ "title": title, "text": text, "truncated": truncated, "total_chars": total, "returned_chars": text.chars().count() }))
}

fn check_format(a: &Args) -> R<String> {
    let f = a.get("format").unwrap_or("markdown");
    if !matches!(f, "markdown" | "text" | "html") {
        return Err(Fail::new("usage", "--format must be markdown, text or html"));
    }
    Ok(f.to_string())
}

fn max_chars(a: &Args) -> R<usize> {
    Ok(a.num("max-chars")?.map(|n| n as usize).filter(|n| *n > 0).unwrap_or(DEFAULT_MAX_CHARS))
}

// ---------------------------------------------------------------- page

pub fn cmd_page(a: &Args) -> R<()> {
    let url = a.need("url")?;
    let format = check_format(a)?;
    let max = max_chars(a)?;
    let started = Instant::now();
    let timeout = a.num("timeout-s")?.unwrap_or(30).clamp(1, 600);
    let g = get(&agent(timeout), url, "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")?;
    if g.status >= 400 {
        return Err(Fail::new(&format!("http_{}", g.status), format!("server answered {} for {}", g.status, g.final_url)));
    }
    let (final_url, redirects, status, content_type) = (g.final_url.clone(), g.redirects, g.status, g.content_type.clone());
    // Unknown type with no header: read the text first, decide by the bytes.
    let textual = is_textual(&content_type);
    if !textual {
        let dir = PathBuf::from(a.need("download-dir")?);
        std::fs::create_dir_all(&dir)?;
        let path = unique_path(&dir, &file_name(&g));
        let (bytes, cut_by_cap) = {
            let mut reader = g.resp.into_body().into_reader();
            let mut file = std::fs::File::create(&path)?;
            let n = std::io::copy(&mut (&mut reader).take(BINARY_CAP + 1), &mut file).map_err(|e| Fail::new("network", e.to_string()))?;
            (n, n > BINARY_CAP)
        };
        if cut_by_cap {
            let _ = std::fs::remove_file(&path);
            return Err(Fail::new("too_large", format!("the file is larger than {} MB; not saved", BINARY_CAP / 1024 / 1024)));
        }
        emit(json!({ "event": "page", "url": final_url, "requested_url": url, "redirects": redirects, "status": status, "content_type": content_type,
            "binary": true, "path": path.display().to_string(), "bytes": bytes, "elapsed_ms": started.elapsed().as_millis() as u64 }));
        return Ok(());
    }
    let (bytes, body_cut) = read_capped(g.resp, TEXT_CAP)?;
    let body = decode(&bytes, &content_type);
    let mut out = if is_html(&content_type, &body) {
        render_html(&body, &format, max, a.get("selector"))?
    } else {
        // JSON, XML, plain text: given as it is.
        let (text, truncated, total) = cut(body, max);
        json!({ "title": "", "text": text, "truncated": truncated, "total_chars": total, "returned_chars": text.chars().count() })
    };
    out["body_cut_bytes"] = json!(body_cut);
    out["event"] = json!("page");
    out["url"] = json!(final_url);
    out["requested_url"] = json!(url);
    out["redirects"] = json!(redirects);
    out["status"] = json!(status);
    out["content_type"] = json!(content_type);
    out["binary"] = json!(false);
    out["format"] = json!(format);
    out["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
    emit(out);
    Ok(())
}

pub fn cmd_convert(a: &Args) -> R<()> {
    let format = check_format(a)?;
    let html = std::fs::read_to_string(a.need("file")?)?;
    let mut out = render_html(&html, &format, max_chars(a)?, a.get("selector"))?;
    out["event"] = json!("page");
    out["url"] = json!(a.get("base-url").unwrap_or(""));
    out["binary"] = json!(false);
    out["format"] = json!(format);
    emit(out);
    Ok(())
}

// ---------------------------------------------------------------- search

fn percent_encode_query(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn percent_decode_query(s: &str) -> String {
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
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A search-engine redirect link (`.../l/?uddg=<address>`) → the address behind it.
fn unwrap_redirect(href: &str) -> String {
    for key in ["uddg=", "url=", "q="] {
        if let Some((_, rest)) = href.split_once('?') {
            if let Some(v) = rest.split('&').find_map(|kv| kv.strip_prefix(key)) {
                let d = percent_decode_query(v);
                if d.starts_with("http://") || d.starts_with("https://") {
                    return d;
                }
            }
        }
    }
    href.to_string()
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn host_of(u: &str) -> String {
    u.split("://").nth(1).unwrap_or("").split(['/', '?', '#']).next().unwrap_or("").to_ascii_lowercase()
}

/// Result list of a search page. Two shapes: the "html" page of a keyless engine (anchor class
/// `result__a`, snippet class `result__snippet`), and any other page (every outside link with a text).
pub fn parse_results(html: &str, base: &str, count: usize) -> Vec<Value> {
    let doc = Html::parse_document(html);
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<Value> = Vec::new();
    let strict = Selector::parse("a.result__a").unwrap();
    let anchors: Vec<ElementRef> = doc.select(&strict).collect();
    let snippet_sel = Selector::parse(".result__snippet").unwrap();
    let general = anchors.is_empty();
    let all: Vec<ElementRef> = if general { doc.select(&Selector::parse("a[href]").unwrap()).collect() } else { anchors };
    let base_host = host_of(base);
    for a in all {
        let Some(href) = a.value().attr("href") else { continue };
        let url = unwrap_redirect(&resolve(base, href));
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        let title = squash(&a.text().collect::<String>());
        if title.chars().count() < if general { 4 } else { 1 } || (general && host_of(&url) == base_host) {
            continue;
        }
        if !seen.insert(url.clone()) {
            continue;
        }
        // Snippet: strict shape = the snippet inside the same result block; else the text of the nearest block around the link.
        let mut snippet = String::new();
        let mut cur = a.parent();
        while let Some(p) = cur {
            if let Some(el) = ElementRef::wrap(p) {
                if !general {
                    if let Some(s) = el.select(&snippet_sel).next() {
                        snippet = squash(&s.text().collect::<String>());
                        break;
                    }
                } else if matches!(el.value().name(), "li" | "div" | "article" | "p" | "td") {
                    let whole = squash(&el.text().collect::<String>());
                    snippet = whole.strip_prefix(&title).unwrap_or(&whole).trim().chars().take(300).collect();
                    break;
                }
            }
            cur = p.parent();
        }
        out.push(json!({ "title": title, "url": url, "snippet": snippet }));
        if out.len() >= count {
            break;
        }
    }
    out
}

pub fn cmd_parse_search(a: &Args) -> R<()> {
    let html = std::fs::read_to_string(a.need("file")?)?;
    let count = a.num("count")?.unwrap_or(10).clamp(1, 50) as usize;
    let results = parse_results(&html, a.get("base-url").unwrap_or(""), count);
    emit(json!({ "event": "search", "results": results, "count": results.len() }));
    Ok(())
}

pub fn cmd_search(a: &Args) -> R<()> {
    let mode = a.need("mode")?;
    let query = a.need("query")?;
    let count = a.num("count")?.unwrap_or(10).clamp(1, 50) as usize;
    let timeout = a.num("timeout-s")?.unwrap_or(30).clamp(1, 600);
    let started = Instant::now();
    let base = a.need("url")?;
    let ag = agent(timeout);
    let (results, used) = match mode {
        "template" => {
            if !base.contains("{query}") {
                return Err(Fail::new("bad_template", "web.search_url must contain {query}"));
            }
            let url = base.replace("{query}", &percent_encode_query(query)).replace("{count}", &count.to_string());
            let g = get(&ag, &url, "text/html,application/xhtml+xml;q=0.9,*/*;q=0.8")?;
            if g.status >= 400 {
                return Err(Fail::new(&format!("http_{}", g.status), format!("the search page answered {}", g.status)));
            }
            let (final_url, ct) = (g.final_url.clone(), g.content_type.clone());
            let (bytes, _) = read_capped(g.resp, TEXT_CAP)?;
            (parse_results(&decode(&bytes, &ct), &final_url, count), url)
        }
        "searxng" => {
            let url = format!("{}/search?q={}&format=json", base.trim_end_matches('/'), percent_encode_query(query));
            let g = get(&ag, &url, "application/json")?;
            if g.status >= 400 {
                return Err(Fail::new(&format!("http_{}", g.status), format!("SearXNG answered {} (is format=json allowed on that server?)", g.status)));
            }
            let (bytes, _) = read_capped(g.resp, TEXT_CAP)?;
            let v: Value = serde_json::from_slice(&bytes).map_err(|e| Fail::new("bad_answer", format!("SearXNG answer is not JSON: {e}")))?;
            let list: Vec<Value> = v["results"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| r["url"].as_str().is_some_and(|u| !u.is_empty()))
                .take(count)
                .map(|r| json!({ "title": squash(r["title"].as_str().unwrap_or("")), "url": r["url"], "snippet": squash(r["content"].as_str().unwrap_or("")) }))
                .collect();
            (list, url)
        }
        other => return Err(Fail::new("usage", format!("unknown search mode: {other}"))),
    };
    emit(json!({ "event": "search", "results": results, "count": results.len(), "page_url": used, "elapsed_ms": started.elapsed().as_millis() as u64 }));
    Ok(())
}
