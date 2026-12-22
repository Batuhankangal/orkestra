//! Durum izleme: konsol, ağ, ağ engelleme ve yönlendirme, ekran kaydı, ham CDP.
//!
//! Yapı:
//! - `attach` (bağlantı kurulunca bir kez): tek olay abonesi kaydeder; konsol, ağ, indirme olaylarını `Buffers`
//!   halkalarına yazar, `Fetch.requestPaused` olaylarına yönlendirme kuralıyla cevap verir, ekran yayını karelerini
//!   dosyaya yazan iş parçacığına iletir. Abone okuyucu iş parçacığında koşar: CDP cevabı BEKLEMEZ (yalnız `send`,
//!   cevap beklenmeden bırakılır); beklese okuyucu kendi cevabını okuyamaz ve kilitlenirdi.
//! - `on_attach` (sekmeye oturum bağlanınca): engelleme listesini ve `Fetch` desenlerini yeni oturuma uygular.
//! - `detach` (bağlantı kapanırken): CDP kopyasını bırakır (abone ↔ bağlantı döngüsü kırılır), kaydı kapatır.
//! - Çerez ve depolama değeri bu dosyada hiçbir yere yazılmaz. Ağ kayıtları başlık ve gövde TUTMAZ.

use base64::Engine as _;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cdp::{Cdp, CdpEvent};
use crate::engine::{Buffers, Conn, Tabs, CALL_TIMEOUT};
use crate::protocol::{BResult, BrowserError, Settings};

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

const URL_CAP: usize = 2000;

// ---------------------------------------------------------------- durum

/// Yönlendirme kuralı (`browser.network.route`).
#[derive(Clone, Debug)]
pub struct Route {
    pub pattern: String,
    /// `fulfill` | `continue` | `fail`.
    pub action: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub error_reason: String,
}

/// Çalışan ekran kaydı.
pub struct Recording {
    pub id: String,
    pub dir: PathBuf,
    pub session: String,
    pub started: Instant,
    pub every_nth: u64,
    pub max_frames: u64,
    pub received: u64,
    /// Tarayıcı kapandı ya da sekme gitti ya da sınıra ulaşıldı: yeni kare gelmez.
    pub ended: bool,
    pub ended_reason: Option<String>,
    pub last_frame_at: Option<Instant>,
    tx: Option<Sender<(u64, String)>>,
    writer: Option<std::thread::JoinHandle<u64>>,
}

/// Bağlantıya bağlı izleme durumu (`Buffers::mon`).
#[derive(Default)]
pub struct MonState {
    cdp: Mutex<Option<Cdp>>,
    pub routes: Mutex<Vec<Route>>,
    pub blocked: Mutex<Vec<String>>,
    pub rec: Mutex<Option<Recording>>,
    /// Etkin indirme klasörü (bağlantı kurulurken belirlenir).
    pub dl_dir: Mutex<Option<PathBuf>>,
    /// `Browser.setDownloadBehavior` bu bağlantıda uygulandı mı (`kullanici` kipinde yalnız `download.wait` ile).
    pub dl_armed: AtomicBool,
}

impl MonState {
    pub fn cdp(&self) -> Option<Cdp> {
        lk(&self.cdp).clone()
    }
}

/// Bağlantı kurulunca bir kez çağrılır.
pub fn attach(cdp: &Cdp, tabs: Arc<Mutex<Tabs>>, bufs: Arc<Buffers>) {
    *lk(&bufs.mon.cdp) = Some(cdp.clone());
    let b = bufs.clone();
    cdp.subscribe(Arc::new(move |ev: &CdpEvent| on_event(&tabs, &b, ev)));
}

/// Bağlantı kapanırken çağrılır: kayıt kapanır, CDP kopyası bırakılır.
pub fn detach(bufs: &Buffers) {
    finish_recording(&bufs.mon, "tarayıcı kapandı");
    lk(&bufs.mon.cdp).take();
    lk(&bufs.mon.routes).clear();
    lk(&bufs.mon.blocked).clear();
}

/// Sekmeye oturum bağlanınca: engelleme listesi ve `Fetch` desenleri yeni oturuma da uygulanır.
pub fn on_attach(c: &Conn, session: &str) {
    let blocked = lk(&c.bufs.mon.blocked).clone();
    if !blocked.is_empty() {
        let _ = c.cdp.call(Some(session), "Network.setBlockedURLs", json!({ "urls": blocked }), CALL_TIMEOUT);
    }
    let pats = fetch_patterns(&c.bufs.mon);
    if !pats.is_empty() {
        let _ = c.cdp.call(Some(session), "Fetch.enable", json!({ "patterns": pats }), CALL_TIMEOUT);
    }
}

fn fetch_patterns(m: &MonState) -> Vec<Value> {
    let mut seen: Vec<String> = Vec::new();
    for r in lk(&m.routes).iter() {
        if !seen.contains(&r.pattern) {
            seen.push(r.pattern.clone());
        }
    }
    seen.into_iter().map(|p| json!({ "urlPattern": p, "requestStage": "Request" })).collect()
}

// ---------------------------------------------------------------- olaylar

fn level_of_console(t: &str) -> &'static str {
    match t {
        "error" | "assert" => "error",
        "warning" => "warning",
        "info" => "info",
        "debug" => "debug",
        _ => "log",
    }
}

fn level_of_log(l: &str) -> &'static str {
    match l {
        "error" => "error",
        "warning" => "warning",
        "info" => "info",
        "verbose" => "debug",
        _ => "log",
    }
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect()
    }
}

/// Ağ kaydında (oturum, istek kimliği) eşleşen en yeni kayıt.
fn net_find<'a>(items: &'a mut std::collections::VecDeque<Value>, session: &str, id: &Value) -> Option<&'a mut Value> {
    items.iter_mut().rev().find(|e| &e["id"] == id && e["session"] == session)
}

fn on_event(tabs: &Arc<Mutex<Tabs>>, bufs: &Arc<Buffers>, ev: &CdpEvent) {
    let p = &ev.params;
    let session = ev.session.clone().unwrap_or_default();
    let tab_of = || -> String {
        if session.is_empty() {
            return String::new();
        }
        lk(tabs).by_session.get(&session).cloned().unwrap_or_default()
    };
    match ev.method.as_str() {
        "Runtime.consoleAPICalled" => {
            let ty = p["type"].as_str().unwrap_or("log");
            if ty == "clear" {
                return;
            }
            let text: Vec<String> = p["args"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|x| match x.get("value") {
                            Some(Value::String(s)) => s.clone(),
                            Some(v) => v.to_string(),
                            None => x["description"].as_str().unwrap_or("").to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let frame = &p["stackTrace"]["callFrames"][0];
            let tab = tab_of();
            let mut r = lk(&bufs.console);
            let id = r.total + 1;
            r.push(json!({ "id": id, "level": level_of_console(ty), "type": ty, "text": text.join(" "), "tab": tab, "url": frame["url"], "line": frame["lineNumber"], "ts_ms": now_ms() }));
        }
        "Runtime.exceptionThrown" => {
            let d = &p["exceptionDetails"];
            let text = d["exception"]["description"].as_str().or_else(|| d["text"].as_str()).unwrap_or("").to_string();
            let tab = tab_of();
            let mut r = lk(&bufs.console);
            let id = r.total + 1;
            r.push(json!({ "id": id, "level": "error", "type": "exception", "text": text, "tab": tab, "url": d["url"], "line": d["lineNumber"], "ts_ms": now_ms() }));
        }
        "Log.entryAdded" => {
            let e = &p["entry"];
            let tab = tab_of();
            let mut r = lk(&bufs.console);
            let id = r.total + 1;
            r.push(json!({ "id": id, "level": level_of_log(e["level"].as_str().unwrap_or("")), "type": "log-entry", "source": e["source"], "text": e["text"], "tab": tab, "url": e["url"], "line": e["lineNumber"], "ts_ms": now_ms() }));
        }
        "Network.requestWillBeSent" => {
            let tab = tab_of();
            let mut n = lk(&bufs.network);
            if let Some(red) = p.get("redirectResponse").filter(|v| v.is_object()) {
                if let Some(e) = net_find(&mut n.items, &session, &p["requestId"]) {
                    e["status"] = red["status"].clone();
                    e["finished"] = json!(true);
                    e["redirected"] = json!(true);
                    let t0 = e["t0"].as_f64().unwrap_or(0.0);
                    e["time_ms"] = json!(((p["timestamp"].as_f64().unwrap_or(t0) - t0) * 1000.0).round());
                }
            }
            let id = n.total + 1;
            n.push(json!({
                "seq": id, "id": p["requestId"], "session": session, "tab": tab,
                "method": p["request"]["method"], "url": cut(p["request"]["url"].as_str().unwrap_or(""), URL_CAP),
                "type": p["type"], "status": Value::Null, "bytes": Value::Null, "time_ms": Value::Null,
                "finished": false, "t0": p["timestamp"], "ts_ms": now_ms(),
            }));
        }
        "Network.responseReceived" => {
            let mut n = lk(&bufs.network);
            if let Some(e) = net_find(&mut n.items, &session, &p["requestId"]) {
                e["status"] = p["response"]["status"].clone();
                e["mime"] = p["response"]["mimeType"].clone();
                if !p["type"].is_null() {
                    e["type"] = p["type"].clone();
                }
            }
        }
        "Network.loadingFinished" => {
            let mut n = lk(&bufs.network);
            if let Some(e) = net_find(&mut n.items, &session, &p["requestId"]) {
                e["bytes"] = p["encodedDataLength"].clone();
                e["finished"] = json!(true);
                let t0 = e["t0"].as_f64().unwrap_or(0.0);
                e["time_ms"] = json!(((p["timestamp"].as_f64().unwrap_or(t0) - t0) * 1000.0).round());
            }
        }
        "Network.loadingFailed" => {
            let mut n = lk(&bufs.network);
            if let Some(e) = net_find(&mut n.items, &session, &p["requestId"]) {
                // Engellenen istekte tarayıcı `errorText`'i boş bırakabilir; geliştirici araçlarının gösterdiği ad yazılır.
                let et = p["errorText"].as_str().unwrap_or("");
                e["error"] = if et.is_empty() && p["blockedReason"] == "inspector" { json!("net::ERR_BLOCKED_BY_CLIENT") } else if et.is_empty() { json!(format!("blocked:{}", p["blockedReason"].as_str().unwrap_or("bilinmiyor"))) } else { json!(et) };
                if !p["blockedReason"].is_null() {
                    e["blocked_reason"] = p["blockedReason"].clone();
                }
                e["canceled"] = p["canceled"].clone();
                e["finished"] = json!(true);
                let t0 = e["t0"].as_f64().unwrap_or(0.0);
                e["time_ms"] = json!(((p["timestamp"].as_f64().unwrap_or(t0) - t0) * 1000.0).round());
            }
        }
        "Browser.downloadWillBegin" => {
            lk(&bufs.downloads).push(json!({
                "id": p["guid"], "url": cut(p["url"].as_str().unwrap_or(""), URL_CAP), "name": p["suggestedFilename"],
                "state": "inProgress", "bytes": 0, "total": 0, "path": Value::Null, "consumed": false, "ts_ms": now_ms(),
            }));
        }
        "Browser.downloadProgress" => {
            let dir = lk(&bufs.mon.dl_dir).clone();
            let mut d = lk(&bufs.downloads);
            if let Some(e) = d.iter_mut().find(|e| e["id"] == p["guid"]) {
                e["state"] = p["state"].clone();
                e["bytes"] = p["receivedBytes"].clone();
                e["total"] = p["totalBytes"].clone();
                if p["state"] == "completed" {
                    // Yol: tarayıcı `filePath` verirse o; vermezse indirme klasörü + önerilen ad.
                    let path = match p["filePath"].as_str().filter(|s| !s.is_empty()) {
                        Some(f) => Some(f.to_string()),
                        None => dir.map(|d| d.join(e["name"].as_str().unwrap_or("")).display().to_string()),
                    };
                    e["path"] = path.map(Value::String).unwrap_or(Value::Null);
                }
            }
        }
        "Target.detachedFromTarget" => {
            if let Some(sid) = p["sessionId"].as_str() {
                if let Some(r) = lk(&bufs.mon.rec).as_mut() {
                    if r.session == sid && !r.ended {
                        r.ended = true;
                        r.ended_reason = Some("sekme kapandı".into());
                        r.tx = None;
                    }
                }
            }
        }
        "Fetch.requestPaused" => on_paused(bufs, &session, p),
        "Page.screencastFrame" => on_frame(bufs, &session, p),
        _ => {}
    }
}

// ---------------------------------------------------------------- yönlendirme

/// CDP desen eşleşmesi: `*` herhangi dizi, `?` tek karakter.
pub fn glob_match(pat: &str, s: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = s.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn on_paused(bufs: &Arc<Buffers>, session: &str, p: &Value) {
    let Some(cdp) = bufs.mon.cdp() else { return };
    let rid = p["requestId"].clone();
    let url = p["request"]["url"].as_str().unwrap_or("");
    let route = lk(&bufs.mon.routes).iter().find(|r| glob_match(&r.pattern, url)).cloned();
    let sess = Some(session).filter(|s| !s.is_empty());
    // Cevap beklenmez: okuyucu iş parçacığındayız.
    match route {
        Some(r) if r.action == "fulfill" => {
            let headers: Vec<Value> = r.headers.iter().map(|(n, v)| json!({ "name": n, "value": v })).collect();
            let body = base64::engine::general_purpose::STANDARD.encode(&r.body);
            let _ = cdp.send(sess, "Fetch.fulfillRequest", json!({ "requestId": rid, "responseCode": r.status, "responseHeaders": headers, "body": body }));
        }
        Some(r) if r.action == "fail" => {
            let _ = cdp.send(sess, "Fetch.failRequest", json!({ "requestId": rid, "errorReason": r.error_reason }));
        }
        _ => {
            let _ = cdp.send(sess, "Fetch.continueRequest", json!({ "requestId": rid }));
        }
    }
}

// ---------------------------------------------------------------- ekran kaydı

fn on_frame(bufs: &Arc<Buffers>, session: &str, p: &Value) {
    let Some(cdp) = bufs.mon.cdp() else { return };
    let mut guard = lk(&bufs.mon.rec);
    let Some(r) = guard.as_mut() else { return };
    if r.session != session {
        return;
    }
    // Her kare onaylanır (onay gelmezse tarayıcı yeni kare göndermez).
    let _ = cdp.send(Some(session), "Page.screencastFrameAck", json!({ "sessionId": p["sessionId"] }));
    if r.ended {
        return;
    }
    r.received += 1;
    r.last_frame_at = Some(Instant::now());
    if let (Some(tx), Some(data)) = (r.tx.as_ref(), p["data"].as_str()) {
        let _ = tx.send((r.received, data.to_string()));
    }
    if r.max_frames > 0 && r.received >= r.max_frames {
        r.ended = true;
        r.ended_reason = Some("max_frames sınırına ulaşıldı".into());
        r.tx = None;
        let _ = cdp.send(Some(session), "Page.stopScreencast", json!({}));
    }
}

/// Çalışan kaydı kapatır (yazıcı iş parçacığı bitene kadar bekler); özeti saklar.
fn finish_recording(m: &MonState, reason: &str) {
    let mut g = lk(&m.rec);
    if let Some(r) = g.as_mut() {
        if !r.ended {
            r.ended = true;
            r.ended_reason = Some(reason.to_string());
        }
        r.tx = None;
        if let Some(h) = r.writer.take() {
            drop(g);
            let _ = h.join();
        }
    }
}

fn record_start(c: &Conn, s: &Settings, p: &Value) -> BResult<Value> {
    let page = c.selected_page()?;
    if lk(&c.bufs.mon.rec).as_ref().is_some_and(|r| !r.ended) {
        return Err(BrowserError::bad_params("Bir kayıt zaten çalışıyor. Önce browser.record.stop çağır."));
    }
    let max_frames = p.get("max_frames").and_then(|v| v.as_u64()).unwrap_or(300);
    let every = p.get("every_nth_frame").and_then(|v| v.as_u64()).unwrap_or(1).max(1);
    let quality = p.get("quality").and_then(|v| v.as_u64()).unwrap_or(60).clamp(1, 100);
    let id = format!("rec-{}", now_ms());
    let dir = crate::launch::home_dir(s).join("browser-recordings").join(&id);
    std::fs::create_dir_all(&dir).map_err(|e| BrowserError::new("cdp_error", format!("Kayıt klasörü açılamadı ({}): {e}", dir.display())))?;
    let (tx, rx) = channel::<(u64, String)>();
    let wdir = dir.clone();
    let writer = std::thread::Builder::new()
        .name("record-writer".into())
        .spawn(move || {
            let mut ok = 0u64;
            while let Ok((n, data)) = rx.recv() {
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()) {
                    if std::fs::write(wdir.join(format!("frame-{n:05}.jpg")), bytes).is_ok() {
                        ok += 1;
                    }
                }
            }
            ok
        })
        .map_err(|e| BrowserError::new("cdp_error", format!("Yazıcı iş parçacığı açılamadı: {e}")))?;
    {
        let mut g = lk(&c.bufs.mon.rec);
        *g = Some(Recording {
            id: id.clone(),
            dir: dir.clone(),
            session: page.session.clone(),
            started: Instant::now(),
            every_nth: every,
            max_frames,
            received: 0,
            ended: false,
            ended_reason: None,
            last_frame_at: None,
            tx: Some(tx),
            writer: Some(writer),
        });
    }
    let mut params = json!({ "format": "jpeg", "quality": quality, "everyNthFrame": every });
    for (k, key) in [("max_width", "maxWidth"), ("max_height", "maxHeight")] {
        if let Some(v) = p.get(k).and_then(|v| v.as_u64()) {
            params[key] = json!(v);
        }
    }
    if let Err(e) = page.call("Page.startScreencast", params) {
        finish_recording(&c.bufs.mon, "başlatılamadı");
        *lk(&c.bufs.mon.rec) = None;
        return Err(e);
    }
    Ok(json!({ "recording": true, "id": id, "dir": dir.display().to_string(), "max_frames": max_frames, "every_nth_frame": every, "format": "jpeg" }))
}

fn record_stop(c: &Conn, p: &Value) -> BResult<Value> {
    let (session, was_ended) = match lk(&c.bufs.mon.rec).as_ref() {
        Some(r) => (r.session.clone(), r.ended),
        None => return Err(BrowserError::not_found("Çalışan kayıt yok. Önce browser.record.start çağır.")),
    };
    if !was_ended {
        // Yayını durdur; bağlantı ya da sekme gittiyse hata yok sayılır.
        let _ = c.cdp.call(Some(&session), "Page.stopScreencast", json!({}), Duration::from_secs(5));
        // Yoldaki kareler gelsin: kısa bir olay beklemesi yok; yazıcı kuyruğu boşalana kadar bekleniyor (aşağıda).
    }
    finish_recording(&c.bufs.mon, "durduruldu");
    let r = lk(&c.bufs.mon.rec).take().ok_or_else(|| BrowserError::not_found("Kayıt zaten kapanmış."))?;
    let _ = p;
    let mut files: Vec<String> = std::fs::read_dir(&r.dir)
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with("frame-") && n.ends_with(".jpg")).collect())
        .unwrap_or_default();
    files.sort();
    let dur = r.last_frame_at.map(|t| t.duration_since(r.started)).unwrap_or_else(|| r.started.elapsed());
    let path = |n: &String| r.dir.join(n).display().to_string();
    Ok(json!({
        "dir": r.dir.display().to_string(), "id": r.id, "frames": files.len(), "duration_ms": dur.as_millis() as u64,
        "first": files.first().map(path), "last": files.last().map(path),
        "format": "jpeg", "ended_by": r.ended_reason, "max_frames": r.max_frames, "every_nth_frame": r.every_nth,
    }))
}

// ---------------------------------------------------------------- komutlar

fn str_param<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
}

pub fn handle(c: &Conn, s: &Settings, cmd: &str, p: &Value) -> BResult<Value> {
    match cmd {
        "browser.console" => console(c, p),
        "browser.network" => network(c, p),
        "browser.network.body" => network_body(c, p),
        "browser.network.block" => network_block(c, p),
        "browser.network.route" => network_route(c, p),
        "browser.record.start" => record_start(c, s, p),
        "browser.record.stop" => record_stop(c, p),
        "browser.cdp" => raw_cdp(c, p),
        other => Err(BrowserError::not_found(format!("Bilinmeyen komut: {other}"))),
    }
}

/// Hangi sekmenin kayıtları: varsayılan seçili sekme; `all_tabs: true` hepsi; `tab` kimlik.
fn tab_filter(c: &Conn, p: &Value) -> Option<String> {
    if p.get("all_tabs").and_then(|v| v.as_bool()).unwrap_or(false) {
        return None;
    }
    if let Some(t) = str_param(p, "tab") {
        return Some(t.to_string());
    }
    let _ = c.sync_tabs();
    lk(&c.tabs).selected.clone()
}

fn limit_param(p: &Value) -> usize {
    p.get("limit").and_then(|v| v.as_u64()).unwrap_or(100).clamp(1, 1000) as usize
}

fn console(c: &Conn, p: &Value) -> BResult<Value> {
    let want = match str_param(p, "level") {
        None => None,
        Some("warn") | Some("warning") => Some("warning"),
        Some(l @ ("error" | "info" | "log" | "debug")) => Some(l),
        Some(l) => return Err(BrowserError::bad_params(format!("level error, warning (warn), info, log ya da debug olmalı; verilen: {l}"))),
    };
    let since = p.get("since").and_then(|v| v.as_u64()).unwrap_or(0);
    let tab = tab_filter(c, p);
    let limit = limit_param(p);
    let clear = p.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
    let (mut out, total, dropped) = {
        let mut r = lk(&c.bufs.console);
        let out: Vec<Value> = r
            .items
            .iter()
            .filter(|e| e["id"].as_u64().unwrap_or(0) > since)
            .filter(|e| want.is_none_or(|w| e["level"] == w))
            .filter(|e| tab.as_ref().is_none_or(|t| e["tab"] == t.as_str()))
            .cloned()
            .collect();
        let total = r.total;
        let dropped = total - r.items.len() as u64;
        if clear {
            r.items.clear();
        }
        (out, total, dropped)
    };
    let matched = out.len();
    if out.len() > limit {
        out.drain(..out.len() - limit);
    }
    let last_id = out.last().and_then(|e| e["id"].as_u64());
    Ok(json!({ "messages": out, "count": out.len(), "matched": matched, "total_seen": total, "dropped": dropped, "last_id": last_id, "cleared": clear }))
}

fn public_net(e: &Value) -> Value {
    let mut v = e.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("session");
        o.remove("t0");
    }
    v
}

fn network(c: &Conn, p: &Value) -> BResult<Value> {
    let url_contains = str_param(p, "url_contains");
    let status = p.get("status").and_then(|v| v.as_u64());
    let method = str_param(p, "method").map(|m| m.to_ascii_uppercase());
    let since = p.get("since").and_then(|v| v.as_u64()).unwrap_or(0);
    let tab = tab_filter(c, p);
    let limit = limit_param(p);
    let clear = p.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
    let mut out: Vec<Value> = {
        let mut r = lk(&c.bufs.network);
        let out = r
            .items
            .iter()
            .filter(|e| e["seq"].as_u64().unwrap_or(0) > since)
            .filter(|e| url_contains.is_none_or(|u| e["url"].as_str().unwrap_or("").contains(u)))
            .filter(|e| status.is_none_or(|s| e["status"].as_u64() == Some(s)))
            .filter(|e| method.as_ref().is_none_or(|m| e["method"] == m.as_str()))
            .filter(|e| tab.as_ref().is_none_or(|t| e["tab"] == t.as_str()))
            .map(public_net)
            .collect();
        if clear {
            r.items.clear();
        }
        out
    };
    let matched = out.len();
    if out.len() > limit {
        out.drain(..out.len() - limit);
    }
    Ok(json!({ "requests": out, "count": out.len(), "matched": matched, "cleared": clear }))
}

fn network_body(c: &Conn, p: &Value) -> BResult<Value> {
    let rid = str_param(p, "request_id").ok_or_else(|| BrowserError::bad_params("request_id gerekli (browser.network listesindeki id)."))?;
    let max = p.get("max_bytes").and_then(|v| v.as_u64()).unwrap_or(200_000) as usize;
    let session = {
        let r = lk(&c.bufs.network);
        r.items.iter().rev().find(|e| e["id"] == rid).and_then(|e| e["session"].as_str().map(|s| s.to_string()))
    };
    let session = session.ok_or_else(|| BrowserError::not_found(format!("{rid} kimlikli istek kayıtta yok (tampon 1000 kayıt; ya da temizlendi).")))?;
    let r = c.cdp.call(Some(&session), "Network.getResponseBody", json!({ "requestId": rid }), CALL_TIMEOUT).map_err(|e| {
        let msg = e.message.clone();
        if e.closed || e.timeout {
            e.into_browser("Network.getResponseBody")
        } else {
            BrowserError::not_found(format!("Yanıt gövdesi okunamadı ({msg}). İstek bitmemiş, yönlendirme ya da önbellek olabilir."))
        }
    })?;
    let b64 = r["base64Encoded"].as_bool().unwrap_or(false);
    let body = r["body"].as_str().unwrap_or("");
    let total = body.len();
    let (out, truncated) = if total <= max {
        (body.to_string(), false)
    } else if b64 {
        let n = max - max % 4;
        (body[..n].to_string(), true)
    } else {
        let mut n = max;
        while n > 0 && !body.is_char_boundary(n) {
            n -= 1;
        }
        (body[..n].to_string(), true)
    };
    Ok(json!({ "request_id": rid, "body": out, "base64": b64, "truncated": truncated, "bytes": total }))
}

/// Açık bütün sekme oturumları.
fn sessions(c: &Conn) -> Vec<String> {
    lk(&c.tabs).pages.values().map(|p| p.session.clone()).collect()
}

fn network_block(c: &Conn, p: &Value) -> BResult<Value> {
    let clear = p.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
    let pats: Vec<String> = match p.get("patterns") {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        None => Vec::new(),
        Some(_) => return Err(BrowserError::bad_params("patterns bir metin dizisi olmalı.")),
    };
    if !clear && p.get("patterns").is_none() {
        return Err(BrowserError::bad_params("patterns (metin dizisi) ya da clear: true ver."));
    }
    let list = if clear { Vec::new() } else { pats };
    c.selected_page()?; // en az bir oturum bağlı olsun
    *lk(&c.bufs.mon.blocked) = list.clone();
    for sess in sessions(c) {
        c.cdp.call(Some(&sess), "Network.setBlockedURLs", json!({ "urls": list }), CALL_TIMEOUT).map_err(|e| e.into_browser("Network.setBlockedURLs"))?;
    }
    Ok(json!({ "patterns": list, "count": list.len() }))
}

fn route_json(r: &Route) -> Value {
    json!({ "pattern": r.pattern, "action": r.action, "status": r.status, "body_bytes": r.body.len() })
}

fn network_route(c: &Conn, p: &Value) -> BResult<Value> {
    let clear = p.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
    let pattern = str_param(p, "pattern");
    if clear {
        let mut g = lk(&c.bufs.mon.routes);
        match pattern {
            Some(pt) => g.retain(|r| r.pattern != pt),
            None => g.clear(),
        }
    } else {
        let pt = pattern.ok_or_else(|| BrowserError::bad_params("pattern gerekli (örn. \"*/api/*\"); kuralları silmek için clear: true ver."))?;
        let action = str_param(p, "action").unwrap_or("fulfill");
        if !matches!(action, "fulfill" | "continue" | "fail") {
            return Err(BrowserError::bad_params(format!("action fulfill, continue ya da fail olmalı; verilen: {action}")));
        }
        let status = p.get("status").and_then(|v| v.as_u64()).unwrap_or(200);
        if !(100..=599).contains(&status) {
            return Err(BrowserError::bad_params("status 100-599 arası olmalı."));
        }
        let mut headers: Vec<(String, String)> = Vec::new();
        match p.get("headers") {
            None | Some(Value::Null) => {}
            Some(Value::Object(m)) => {
                for (k, v) in m {
                    headers.push((k.clone(), v.as_str().map(|s| s.to_string()).unwrap_or_else(|| v.to_string())));
                }
            }
            Some(_) => return Err(BrowserError::bad_params("headers {ad: değer} biçiminde olmalı.")),
        }
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
            headers.push(("Content-Type".into(), str_param(p, "content_type").unwrap_or("text/plain; charset=utf-8").to_string()));
        }
        let body = match p.get("body") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::String(s)) => s.clone().into_bytes(),
            Some(v) => v.to_string().into_bytes(),
        };
        let r = Route { pattern: pt.to_string(), action: action.to_string(), status: status as u16, headers, body, error_reason: str_param(p, "error_reason").unwrap_or("Failed").to_string() };
        let mut g = lk(&c.bufs.mon.routes);
        g.retain(|x| x.pattern != r.pattern);
        g.push(r);
    }
    c.selected_page()?;
    let pats = fetch_patterns(&c.bufs.mon);
    for sess in sessions(c) {
        if pats.is_empty() {
            c.cdp.call(Some(&sess), "Fetch.disable", json!({}), CALL_TIMEOUT).map_err(|e| e.into_browser("Fetch.disable"))?;
        } else {
            c.cdp.call(Some(&sess), "Fetch.enable", json!({ "patterns": pats }), CALL_TIMEOUT).map_err(|e| e.into_browser("Fetch.enable"))?;
        }
    }
    let routes: Vec<Value> = lk(&c.bufs.mon.routes).iter().map(route_json).collect();
    Ok(json!({ "routes": routes, "count": routes.len() }))
}

fn raw_cdp(c: &Conn, p: &Value) -> BResult<Value> {
    let method = str_param(p, "method").ok_or_else(|| BrowserError::bad_params("method gerekli (örn. \"Browser.getVersion\")."))?;
    let params = p.get("params").cloned().unwrap_or_else(|| json!({}));
    if !params.is_object() {
        return Err(BrowserError::bad_params("params bir nesne olmalı."));
    }
    let timeout = Duration::from_millis(p.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(30_000));
    let kind = str_param(p, "session").unwrap_or("page");
    let result = match kind {
        "browser" => c.cdp.call(None, method, params, timeout).map_err(|e| e.into_browser(method))?,
        "page" => c.selected_page()?.call_t(method, params, timeout)?,
        other => return Err(BrowserError::bad_params(format!("session page ya da browser olmalı; verilen: {other}"))),
    };
    Ok(json!({ "method": method, "session": kind, "result": result }))
}
