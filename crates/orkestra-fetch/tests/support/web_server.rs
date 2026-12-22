//! Yerel sınama sunucusu (INT-008, web özelliği): 127.0.0.1 üzerinde, yalnız `std`. Gerçek siteye bağlanılmaz.
//! Sayfalar: Türkçe karakterli sayfa, uzun sayfa, yönlendiren sayfa, PDF dönen sayfa, windows-1254 sayfa,
//! sahte arama sayfası (anahtarsız arama sayfası biçiminde), genel biçimli arama sayfası, sahte SearXNG cevabı.
//! Başka paketin sınaması `#[path = "..."] mod web_server;` ile alır.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub struct WebServer {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Drop for WebServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub const LONG_CHARS: usize = 60_000;

pub fn home_page() -> String {
    "<!doctype html><html lang=\"tr\"><head><meta charset=\"utf-8\"><title>Türkçe Başlık</title><style>.x{color:red}</style></head><body>\
     <nav><a href=\"/menu\">Menü</a></nav><h1>Merhaba Dünya ğüşiöç</h1><p>Birinci paragraf: <b>kalın</b> ve <a href=\"https://example.org/hedef\">bağlantı</a>.</p>\
     <script>alert('gizli-betik')</script><article id=\"a\"><h2>Makale</h2><p>Makale gövdesi İĞÜŞÖÇ.</p></article><ul><li>bir</li><li>iki</li></ul></body></html>"
        .to_string()
}

/// DuckDuckGo "html" sayfası biçiminde sahte arama sonucu (üç sonuç; ilk ikisi yönlendirme bağlantısı).
pub fn ddg_like_page() -> String {
    let item = |href: &str, title: &str, snip: &str| format!("<div class=\"result results_links\"><div class=\"result__body\"><h2 class=\"result__title\"><a class=\"result__a\" href=\"{href}\">{title}</a></h2><a class=\"result__snippet\" href=\"{href}\">{snip}</a></div></div>");
    format!(
        "<html><body><div class=\"nav\"><a href=\"/\">Ana sayfa</a></div>{}{}{}</body></html>",
        item("//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Frust%3Fa%3D1%26b%3D2&rut=abc", "Rust Programlama Dili", "Güvenli ve hızlı sistem dili."),
        item("//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.net%2Fureq&rut=def", "ureq HTTP istemcisi", "Küçük, engelleyen HTTP kitaplığı."),
        item("https://example.com/ucuncu", "Üçüncü sonuç", "Doğrudan bağlantı.")
    )
}

/// Genel biçimli sayfa: sonuçlar düz listede, sayfanın kendi bağlantıları dışarıda kalmalı.
pub fn generic_search_page() -> String {
    "<html><body><a href=\"/hakkinda\">Hakkında</a><ul>\
     <li><a href=\"https://alfa.example/bir\">Alfa sonuç başlığı</a> Alfa açıklaması burada.</li>\
     <li><a href=\"https://beta.example/iki\">Beta sonuç başlığı</a> Beta açıklaması burada.</li>\
     <li><a href=\"https://alfa.example/bir\">Alfa sonuç başlığı</a> tekrar</li></ul></body></html>"
        .to_string()
}

pub fn searxng_answer() -> String {
    "{\"results\":[{\"title\":\"SearX bir\",\"url\":\"https://sx.example/1\",\"content\":\"Birinci özet\"},{\"title\":\"SearX iki\",\"url\":\"https://sx.example/2\",\"content\":\"İkinci özet\"},{\"title\":\"SearX üç\",\"url\":\"https://sx.example/3\",\"content\":\"Üçüncü\"}]}".to_string()
}

pub fn long_page() -> String {
    let mut s = String::from("<html><head><title>Uzun</title></head><body>");
    while s.len() < LONG_CHARS + 200 {
        s.push_str("<p>abcdefghij</p>");
    }
    s.push_str("</body></html>");
    s
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn html(body: String) -> Resp {
    Resp { status: 200, headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())], body: body.into_bytes() }
}

fn route(path: &str) -> Resp {
    let base = path.split('?').next().unwrap_or("");
    match base {
        "/" | "/index" => html(home_page()),
        "/long" => html(long_page()),
        "/redir1" => Resp { status: 302, headers: vec![("Location".into(), "/redir2".into())], body: vec![] },
        "/redir2" => Resp { status: 301, headers: vec![("Location".into(), "/".into())], body: vec![] },
        "/loop" => Resp { status: 302, headers: vec![("Location".into(), "/loop".into())], body: vec![] },
        "/pdf" => {
            let mut b = b"%PDF-1.4\n".to_vec();
            b.extend((0..2000u32).map(|i| (i % 251) as u8));
            Resp { status: 200, headers: vec![("Content-Type".into(), "application/pdf".into()), ("Content-Disposition".into(), "attachment; filename=\"rapor.pdf\"".into())], body: b }
        }
        "/resim" => Resp { status: 200, headers: vec![("Content-Type".into(), "image/png".into())], body: vec![0x89, b'P', b'N', b'G', 1, 2, 3, 0, 255] },
        "/latin5" => {
            // "ığş İĞŞ" windows-1254 baytlarıyla.
            let body = b"<html><head><title>T\xfcrk\xe7e</title></head><body><p>\xfd\xf0\xfe \xdd\xd0\xde</p></body></html>".to_vec();
            Resp { status: 200, headers: vec![("Content-Type".into(), "text/html; charset=windows-1254".into())], body }
        }
        "/json" => Resp { status: 200, headers: vec![("Content-Type".into(), "application/json".into())], body: b"{\"ad\":\"Orkestra\",\"deger\":42}".to_vec() },
        "/gone" => Resp { status: 404, headers: vec![("Content-Type".into(), "text/plain".into())], body: b"yok".to_vec() },
        "/html/" | "/ara" => html(ddg_like_page()),
        // Sonuçsuz arama sayfası (sağlayıcı otomatik istemciye boş sayfa verir): web.search 0 sonuç.
        "/bos/" => html("<html><body><p>Robot denetimi: lütfen tarayıcıdan deneyin.</p></body></html>".to_string()),
        "/genel" => html(generic_search_page()),
        "/search" => Resp { status: 200, headers: vec![("Content-Type".into(), "application/json".into())], body: searxng_answer().into_bytes() },
        "/searx-kapali" => Resp { status: 403, headers: vec![], body: b"forbidden".to_vec() },
        _ => Resp { status: 404, headers: vec![], body: b"not found".to_vec() },
    }
}

fn handle(mut s: TcpStream, log: &Mutex<Vec<String>>) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let path = head.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("/").to_string();
    log.lock().unwrap().push(path.clone());
    let r = route(&path);
    let mut out = format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n", r.status, r.body.len()).into_bytes();
    for (k, v) in &r.headers {
        out.extend(format!("{k}: {v}\r\n").bytes());
    }
    out.extend(b"\r\n");
    out.extend(&r.body);
    let _ = s.write_all(&out);
    let _ = s.flush();
}

impl WebServer {
    pub fn start() -> WebServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1");
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(Vec::new()));
        let (sp, lg) = (stop.clone(), log.clone());
        thread::spawn(move || {
            while !sp.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((s, _)) => {
                        let _ = s.set_nonblocking(false);
                        let lg = lg.clone();
                        thread::spawn(move || handle(s, &lg));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        WebServer { addr, stop, log }
    }
    pub fn base(&self) -> String {
        format!("http://{}", self.addr)
    }
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
    /// Gelen isteklerin yolları (sorgu dahil).
    pub fn requests(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}
