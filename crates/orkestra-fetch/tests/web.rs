//! INT-008 (web özelliği): `orkestra-fetch` alt komutları `page`, `convert`, `search`, `parse-search`.
//! Ağ: yalnız 127.0.0.1 üzerindeki yerel sınama sunucusu (tests/support/web_server.rs); gerçek siteye bağlanılmaz.
//! Beklenen değerler çalıştırmadan önce yazılıdır.

#[path = "support/web_server.rs"]
mod web_server;

use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;
use web_server::{LONG_CHARS, WebServer};

const BIN: &str = env!("CARGO_BIN_EXE_orkestra-fetch");

fn run(args: &[&str]) -> (i32, Value) {
    let o = Command::new(BIN).args(args).output().expect("start program");
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let last = out.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_else(|| panic!("no output; stderr: {}", String::from_utf8_lossy(&o.stderr)));
    (o.status.code().unwrap_or(-1), serde_json::from_str(last).unwrap_or_else(|_| panic!("not JSON: {last}")))
}

fn ok(args: &[&str]) -> Value {
    let (code, v) = run(args);
    assert_eq!(code, 0, "{args:?} → {v}");
    v
}

fn fail(args: &[&str]) -> Value {
    let (code, v) = run(args);
    assert_ne!(code, 0, "{args:?} must fail → {v}");
    assert_eq!(v["event"], "error");
    v
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("orkweb-{}-{tag}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn page(url: &str, extra: &[&str]) -> Value {
    let mut a = vec!["page", "--url", url, "--download-dir", "."];
    a.extend_from_slice(extra);
    ok(&a)
}

#[test]
fn markdown_is_the_default_and_drops_scripts() {
    let s = WebServer::start();
    let v = page(&s.url("/"), &[]);
    let text = v["text"].as_str().unwrap();
    assert_eq!(v["format"], "markdown");
    assert_eq!(v["title"], "Türkçe Başlık");
    assert!(text.contains("# Merhaba Dünya ğüşiöç"), "{text}");
    assert!(text.contains("[bağlantı](https://example.org/hedef)"), "{text}");
    assert!(text.contains("Makale gövdesi İĞÜŞÖÇ."), "{text}");
    assert!(!text.contains("gizli-betik") && !text.contains("color:red"), "script and style must be gone: {text}");
    assert_eq!(v["truncated"], false);
    assert_eq!(v["binary"], false);
    assert_eq!(v["status"], 200);
}

#[test]
fn text_and_html_formats() {
    let s = WebServer::start();
    let t = page(&s.url("/"), &["--format", "text"]);
    let text = t["text"].as_str().unwrap();
    assert!(text.contains("Merhaba Dünya ğüşiöç") && !text.contains('<') && !text.contains("gizli-betik"), "{text}");
    assert!(text.contains("Makale") && text.contains("bir") && text.contains("iki"));
    let h = page(&s.url("/"), &["--format", "html"]);
    assert!(h["text"].as_str().unwrap().contains("<h1>Merhaba Dünya ğüşiöç</h1>"), "{h}");
    let bad = fail(&["page", "--url", &s.url("/"), "--download-dir", ".", "--format", "pdf"]);
    assert_eq!(bad["code"], "usage");
}

#[test]
fn selector_takes_one_part_and_a_miss_is_a_clear_error() {
    let s = WebServer::start();
    let v = page(&s.url("/"), &["--selector", "#a"]);
    let text = v["text"].as_str().unwrap();
    assert!(text.contains("Makale gövdesi") && !text.contains("Merhaba Dünya"), "{text}");
    let miss = fail(&["page", "--url", &s.url("/"), "--download-dir", ".", "--selector", "#yok"]);
    assert_eq!(miss["code"], "selector_no_match");
    let bad = fail(&["page", "--url", &s.url("/"), "--download-dir", ".", "--selector", "###"]);
    assert_eq!(bad["code"], "bad_selector");
}

#[test]
fn long_content_is_cut_and_says_so() {
    let s = WebServer::start();
    let v = page(&s.url("/long"), &["--format", "text", "--max-chars", "1000"]);
    assert_eq!(v["truncated"], true);
    assert_eq!(v["returned_chars"], 1000);
    assert_eq!(v["text"].as_str().unwrap().chars().count(), 1000);
    // Sayfa ≥ LONG_CHARS bayt; her 17 baytlık paragraf düz yazıda 10 harf + satır sonu = 11 karakter → ≥ 11/17 oranı.
    assert!(v["total_chars"].as_u64().unwrap() as usize >= LONG_CHARS * 11 / 17 - 11, "{v}");
    let all = page(&s.url("/long"), &["--format", "text", "--max-chars", "2000000"]);
    assert_eq!(all["truncated"], false);
    assert_eq!(all["returned_chars"], all["total_chars"]);
}

#[test]
fn redirects_are_followed_and_the_final_address_returns() {
    let s = WebServer::start();
    let v = page(&s.url("/redir1"), &[]);
    assert_eq!(v["url"], s.url("/"));
    assert_eq!(v["requested_url"], s.url("/redir1"));
    assert_eq!(v["redirects"], 2);
    assert_eq!(v["title"], "Türkçe Başlık");
    let looped = fail(&["page", "--url", &s.url("/loop"), "--download-dir", "."]);
    assert_eq!(looped["code"], "too_many_redirects");
}

#[test]
fn binary_content_goes_to_the_download_folder() {
    let s = WebServer::start();
    let dir = tmp("indirme");
    let v = ok(&["page", "--url", &s.url("/pdf"), "--download-dir", &dir.display().to_string()]);
    assert_eq!(v["binary"], true);
    assert_eq!(v["bytes"], 9 + 2000);
    let path = PathBuf::from(v["path"].as_str().unwrap());
    assert_eq!(path.file_name().unwrap(), "rapor.pdf");
    assert!(path.starts_with(&dir));
    let data = std::fs::read(&path).unwrap();
    assert_eq!(data.len(), 2009);
    assert!(data.starts_with(b"%PDF-1.4"));
    assert!(v.get("text").is_none(), "no text for binary content: {v}");
    // Aynı ad ikinci kez: üzerine yazılmaz.
    let v2 = ok(&["page", "--url", &s.url("/pdf"), "--download-dir", &dir.display().to_string()]);
    assert_ne!(v2["path"], v["path"]);
    // Görüntü: ad adresten, uzantı türden.
    let img = ok(&["page", "--url", &s.url("/resim"), "--download-dir", &dir.display().to_string()]);
    assert!(img["path"].as_str().unwrap().ends_with("resim.png"), "{img}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn other_encodings_and_plain_types() {
    let s = WebServer::start();
    let v = page(&s.url("/latin5"), &["--format", "text"]);
    assert_eq!(v["title"], "Türkçe");
    assert!(v["text"].as_str().unwrap().contains("ığş İĞŞ"), "{v}");
    let j = page(&s.url("/json"), &[]);
    assert_eq!(j["text"], "{\"ad\":\"Orkestra\",\"deger\":42}");
}

#[test]
fn errors_are_named() {
    let s = WebServer::start();
    assert_eq!(fail(&["page", "--url", &s.url("/gone"), "--download-dir", "."])["code"], "http_404");
    assert_eq!(fail(&["page", "--url", "file:///C:/Windows/win.ini", "--download-dir", "."])["code"], "invalid_url");
    assert_eq!(fail(&["page", "--url", "http://127.0.0.1:1/", "--download-dir", ".", "--timeout-s", "5"])["code"], "network");
    assert_eq!(fail(&["page", "--download-dir", "."])["code"], "usage");
}

#[test]
fn local_addresses_are_fetched_without_any_list() {
    // Karar 7: koda gömülü yasak adres listesi yoktur. Bu dosyadaki her sınama 127.0.0.1'e gider; burada açıkça: localhost adı da.
    let s = WebServer::start();
    let by_name = format!("http://localhost:{}/", s.addr.port());
    let v = page(&by_name, &[]);
    assert_eq!(v["status"], 200, "{v}");
}

#[test]
fn convert_reads_html_from_a_file() {
    let dir = tmp("convert");
    let f = dir.join("s.html");
    std::fs::write(&f, web_server::home_page()).unwrap();
    let v = ok(&["convert", "--file", &f.display().to_string(), "--base-url", "https://x.example/a", "--selector", "article", "--format", "text"]);
    assert!(v["text"].as_str().unwrap().starts_with("Makale"), "{v}");
    assert_eq!(v["url"], "https://x.example/a");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn template_search_parses_a_keyless_search_page() {
    let s = WebServer::start();
    let tpl = s.url("/html/?q={query}");
    let v = ok(&["search", "--mode", "template", "--url", &tpl, "--query", "rust ürün & ara", "--count", "10"]);
    let r = v["results"].as_array().unwrap();
    assert_eq!(r.len(), 3, "{v}");
    assert_eq!(r[0]["title"], "Rust Programlama Dili");
    assert_eq!(r[0]["url"], "https://example.org/rust?a=1&b=2", "the redirect link is unwrapped");
    assert_eq!(r[0]["snippet"], "Güvenli ve hızlı sistem dili.");
    assert_eq!(r[2]["url"], "https://example.com/ucuncu");
    // Sorgu doğru kodlandı: "rust ürün & ara" → rust+%C3%BCr%C3%BCn+%26+ara
    assert!(s.requests().iter().any(|p| p == "/html/?q=rust+%C3%BCr%C3%BCn+%26+ara"), "{:?}", s.requests());
    let two = ok(&["search", "--mode", "template", "--url", &tpl, "--query", "x", "--count", "2"]);
    assert_eq!(two["results"].as_array().unwrap().len(), 2);
    let none = fail(&["search", "--mode", "template", "--url", &s.url("/html/"), "--query", "x"]);
    assert_eq!(none["code"], "bad_template");
}

#[test]
fn generic_result_page_keeps_outside_links_once() {
    let s = WebServer::start();
    let v = ok(&["search", "--mode", "template", "--url", &s.url("/genel?q={query}"), "--query", "x"]);
    let r = v["results"].as_array().unwrap();
    assert_eq!(r.len(), 2, "own-site link and the duplicate are dropped: {v}");
    assert_eq!(r[0]["url"], "https://alfa.example/bir");
    assert_eq!(r[0]["title"], "Alfa sonuç başlığı");
    assert!(r[0]["snippet"].as_str().unwrap().starts_with("Alfa açıklaması"), "{v}");
}

#[test]
fn searxng_json_answer() {
    let s = WebServer::start();
    let v = ok(&["search", "--mode", "searxng", "--url", &s.base(), "--query", "orkestra", "--count", "2"]);
    let r = v["results"].as_array().unwrap();
    assert_eq!(r.len(), 2);
    assert_eq!(r[1]["title"], "SearX iki");
    assert_eq!(r[1]["snippet"], "İkinci özet");
    assert!(s.requests().iter().any(|p| p == "/search?q=orkestra&format=json"), "{:?}", s.requests());
    let closed = fail(&["search", "--mode", "searxng", "--url", &format!("{}/searx-kapali", s.base()), "--query", "x"]);
    assert_eq!(closed["code"], "http_404", "the fake serves /searx-kapali/search → 404");
}

#[test]
fn parse_search_reads_a_page_from_a_file() {
    let dir = tmp("parse");
    let f = dir.join("r.html");
    std::fs::write(&f, web_server::ddg_like_page()).unwrap();
    let v = ok(&["parse-search", "--file", &f.display().to_string(), "--base-url", "https://arama.example/html/?q=x", "--count", "2"]);
    assert_eq!(v["count"], 2);
    assert_eq!(v["results"][1]["url"], "https://example.net/ureq");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn local_fetch_time_is_measured() {
    // Ölçüm: yerel sayfada çekme süresi (kanıt dosyasına yazılır). Üst sınır gevşek: yalnız takılmayı yakalar.
    let s = WebServer::start();
    let mut ms = Vec::new();
    for _ in 0..5 {
        let t = std::time::Instant::now();
        let v = page(&s.url("/"), &[]);
        ms.push((t.elapsed().as_millis() as u64, v["elapsed_ms"].as_u64().unwrap()));
    }
    eprintln!("ÖLÇÜM web.fetch yerel sayfa (süreç dahil ms, program içi ms): {ms:?}");
    assert!(ms.iter().all(|(total, _)| *total < 5000), "{ms:?}");
}
