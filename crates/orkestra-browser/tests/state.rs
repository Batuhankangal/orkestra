//! Durum izleme sınamaları: çerez, depolama, indirme, konsol, ağ, engelleme, yönlendirme, kayıt, ham CDP.
//! Gerçek penceresiz tarayıcı + yerel sunucu sayfaları (tests/support/pages_state.rs). Gerçek siteye bağlanılmaz.
mod support;

use serde_json::{json, Value};
use std::time::{Duration, Instant};
use support::pages_state::{DOWNLOAD_BODY, SECRET};
use support::*;

/// Yanıtın metin hâlinde gizli değer geçmemeli.
fn clean(what: &str, v: &Value) {
    assert!(!v.to_string().contains(SECRET), "{what}: yanıtta gizli değer sızdı: {v}");
}

fn now_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

/// Sayfada bir ifadeyi çalıştırır (iç komut).
fn js(c: &mut Client, expr: &str) -> Value {
    c.ok("browser._eval", json!({ "expression": expr }))["value"].clone()
}

/// Koşul doğru olana kadar en çok `secs` sn yeniden dener (olay bekleme yok: yalnız sınamanın kendi sayfası için).
fn eventually(secs: u64, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn cookies_set_get_delete_and_values_stay_hidden() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({ "url": c.url("/state/home") }));
    let url = c.url("/state/home");

    // kur: değer yanıtta geçmez
    let r = c.ok("browser.cookies.set", json!({ "name": "oturum", "value": SECRET, "httpOnly": true, "sameSite": "lax" }));
    clean("cookies.set", &r);
    assert_eq!(r["set"], true);
    c.ok("browser.cookies.set", json!({ "name": "tema", "value": "koyu", "url": url, "path": "/" }));
    c.ok("browser.cookies.set", json!({ "name": "kalici", "value": "1", "domain": "127.0.0.1", "expires": now_s() + 30 * 86400, "secure": false }));

    // oku (varsayılan: seçili sekmenin adresine uyanlar): değer YOK, bayraklar VAR
    let g = c.ok("browser.cookies.get", json!({}));
    clean("cookies.get", &g);
    assert_eq!(g["count"], 3, "{g}");
    assert_eq!(g["values_included"], false);
    let oturum = g["cookies"].as_array().unwrap().iter().find(|x| x["name"] == "oturum").expect("oturum çerezi yok");
    assert!(oturum.get("value").is_none(), "varsayılan yanıtta value alanı olmamalı: {oturum}");
    assert_eq!(oturum["http_only"], true);
    assert_eq!(oturum["same_site"], "Lax");
    assert_eq!(oturum["domain"], "127.0.0.1");
    assert_eq!(oturum["session"], true);
    let kalici = g["cookies"].as_array().unwrap().iter().find(|x| x["name"] == "kalici").unwrap();
    assert_eq!(kalici["session"], false);
    let exp = kalici["expires"].as_f64().unwrap() as u64;
    assert!(exp.abs_diff(now_s() + 30 * 86400) <= 2, "expires beklenen değerde değil: {exp}");

    // include_values: değer döner
    let g = c.ok("browser.cookies.get", json!({ "name": "oturum", "include_values": true }));
    assert_eq!(g["count"], 1);
    assert_eq!(g["cookies"][0]["value"], SECRET);
    assert_eq!(g["values_included"], true);

    // süzgeçler: domain, url, olmayan ad
    assert_eq!(c.ok("browser.cookies.get", json!({ "domain": "127.0.0.1" }))["count"], 3);
    assert_eq!(c.ok("browser.cookies.get", json!({ "domain": "example.org" }))["count"], 0);
    assert_eq!(c.ok("browser.cookies.get", json!({ "url": url, "name": "tema" }))["count"], 1);
    assert_eq!(c.ok("browser.cookies.get", json!({ "name": "yok-boyle" }))["count"], 0);

    // sayfa çerezi görür (httpOnly olmayanlar)
    let seen = js(&mut c, "document.cookie");
    assert!(seen.as_str().unwrap().contains("tema=koyu"), "{seen}");
    assert!(!seen.as_str().unwrap().contains("oturum="), "httpOnly çerez sayfa betiğine göründü: {seen}");

    // sil: ad + url
    let d = c.ok("browser.cookies.delete", json!({ "name": "tema", "url": url }));
    assert_eq!(d["deleted"], 1, "{d}");
    assert_eq!(c.ok("browser.cookies.get", json!({}))["count"], 2);
    // ad tek başına yetmez
    assert_eq!(c.err("browser.cookies.delete", json!({ "name": "oturum" })).code, "bad_params");
    // hepsi
    let d = c.ok("browser.cookies.delete", json!({ "all": true }));
    assert_eq!(d["deleted"], 2, "{d}");
    assert_eq!(c.ok("browser.cookies.get", json!({ "all": true }))["count"], 0);

    // hatalı girdi: değer hata iletisinde geçmez
    let e = c.err("browser.cookies.set", json!({ "name": "x", "value": SECRET, "sameSite": "garip" }));
    assert_eq!(e.code, "bad_params");
    assert!(!e.message.contains(SECRET), "hata iletisinde değer var: {}", e.message);
    let e = c.err("browser.cookies.set", json!({ "name": "x", "value": SECRET, "url": "ftp://x" }));
    assert!(!e.message.contains(SECRET));
    // tarayıcı reddederse (secure olmayan siteye SameSite=None): ileti değer taşımaz
    let e = c.err("browser.cookies.set", json!({ "name": "y", "value": SECRET, "domain": "127.0.0.1", "sameSite": "none", "secure": false }));
    assert!(!e.message.contains(SECRET), "{}", e.message);

    // sızıntı: bütün yanıtlar (yukarıdaki kontroller) + olaylar + stderr
    for ev in &c.events {
        assert!(!ev.to_string().contains(SECRET), "olayda gizli değer: {ev}");
    }
    let stderr = std::fs::read_to_string(c.root.join("stderr.log")).unwrap_or_default();
    assert!(!stderr.contains(SECRET), "stderr'de gizli değer: {stderr}");
}

#[test]
fn storage_set_get_delete_clear_and_values_stay_hidden() {
    let Some(mut c) = Client::start() else { return };
    // boş sayfada kaynak yok: açık hata
    c.ok("browser.open", json!({}));
    assert_eq!(c.err("browser.storage.get", json!({})).code, "bad_params");
    c.ok("browser.navigate", json!({ "url": c.url("/state/home") }));

    let r = c.ok("browser.storage.set", json!({ "key": "anahtar", "value": SECRET }));
    clean("storage.set", &r);
    assert_eq!(r["set"], 1);
    c.ok("browser.storage.set", json!({ "items": { "a": "1", "b": "2" } }));
    c.ok("browser.storage.set", json!({ "kind": "session", "key": "oturum-anahtari", "value": SECRET }));

    // sayfa kendi depolamasında görür
    assert_eq!(js(&mut c, "localStorage.getItem('anahtar')"), SECRET);
    assert_eq!(js(&mut c, "sessionStorage.getItem('oturum-anahtari')"), SECRET);

    let g = c.ok("browser.storage.get", json!({}));
    clean("storage.get", &g);
    assert_eq!(g["count"], 3, "{g}");
    assert_eq!(g["origin"], format!("http://127.0.0.1:{}", c.server.port));
    assert!(g.get("items").is_none(), "varsayılan yanıtta items olmamalı: {g}");
    let mut keys: Vec<String> = g["keys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap().to_string()).collect();
    keys.sort();
    assert_eq!(keys, ["a", "anahtar", "b"]);
    let g = c.ok("browser.storage.get", json!({ "kind": "session" }));
    clean("storage.get session", &g);
    assert_eq!(g["count"], 1);

    let g = c.ok("browser.storage.get", json!({ "key": "anahtar", "include_values": true }));
    assert_eq!(g["items"]["anahtar"], SECRET);
    assert_eq!(g["count"], 1);

    // origin açıkça verilir
    let origin = format!("http://127.0.0.1:{}", c.server.port);
    assert_eq!(c.ok("browser.storage.get", json!({ "origin": origin }))["count"], 3);

    // anahtar sil, hepsini sil
    let d = c.ok("browser.storage.set", json!({ "delete": "a" }));
    assert_eq!(d["deleted"], 1);
    assert_eq!(d["count"], 2);
    assert_eq!(js(&mut c, "localStorage.getItem('a')"), Value::Null);
    let d = c.ok("browser.storage.set", json!({ "clear": true }));
    assert_eq!(d["count"], 0, "{d}");
    assert_eq!(js(&mut c, "localStorage.length"), 0);
    assert_eq!(c.ok("browser.storage.get", json!({ "kind": "session" }))["count"], 1, "local temizliği session'a dokunmamalı");
    assert_eq!(c.err("browser.storage.set", json!({})).code, "bad_params");
    assert_eq!(c.err("browser.storage.get", json!({ "kind": "bulut" })).code, "bad_params");

    for ev in &c.events {
        assert!(!ev.to_string().contains(SECRET), "olayda gizli değer: {ev}");
    }
    let stderr = std::fs::read_to_string(c.root.join("stderr.log")).unwrap_or_default();
    assert!(!stderr.contains(SECRET), "stderr'de gizli değer: {stderr}");
}

#[test]
fn downloads_list_and_wait_return_path_and_exact_bytes() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({ "url": c.url("/state/dl") }));
    let dl = c.root.join("dl");
    // başlangıçta liste boş ve izleme açık (orkestra kipi)
    let l = c.ok("browser.downloads", json!({}));
    assert_eq!(l["count"], 0, "{l}");
    assert_eq!(l["tracking"], true);
    assert_eq!(l["dir"], dl.display().to_string());

    js(&mut c, "document.getElementById('dl').click()");
    let w = c.ok("browser.download.wait", json!({ "timeout_ms": 15000 }));
    assert_eq!(w["state"], "completed", "{w}");
    assert_eq!(w["name"], "rapor.txt");
    assert_eq!(w["exists"], true, "{w}");
    let path = std::path::PathBuf::from(w["path"].as_str().expect("path yok"));
    assert!(path.starts_with(&dl), "dosya indirme klasöründe değil: {path:?} / {dl:?}");
    assert_eq!(std::fs::read(&path).unwrap(), DOWNLOAD_BODY.as_bytes(), "indirilen bayt farklı");
    assert_eq!(w["bytes"], DOWNLOAD_BODY.len());

    // aynı indirme ikinci kez "yeni" sayılmaz: yeni indirme yokken zaman aşımı
    let e = c.err("browser.download.wait", json!({ "timeout_ms": 600 }));
    assert_eq!(e.code, "timeout", "{e:?}");

    // ikinci indirme: wait çağrısı indirme başlamadan ÖNCE de gelebilir (başlatma + bekleme art arda)
    js(&mut c, "document.getElementById('dl2').click()");
    let w2 = c.ok("browser.download.wait", json!({ "timeout_ms": 15000 }));
    assert_eq!(w2["name"], "ikinci.txt");
    assert_eq!(std::fs::read(w2["path"].as_str().unwrap()).unwrap(), b"ikinci dosya");

    let l = c.ok("browser.downloads", json!({}));
    assert_eq!(l["count"], 2, "{l}");
    let first = &l["downloads"][0];
    assert_eq!(first["name"], "rapor.txt");
    assert_eq!(first["state"], "completed");
    assert!(first["id"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(first["url"].as_str().unwrap().ends_with("/state/file.txt"));
    assert_eq!(c.ok("browser.downloads", json!({ "state": "inProgress" }))["count"], 0);
}

#[test]
fn user_mode_does_not_touch_download_settings_until_wait() {
    // Kullanıcı tarayıcısı yerine KENDİ başsız geçici tarayıcımız; ona `kullanici` kipiyle ikinci program bağlanır.
    let Some(mut owner) = Client::start() else { return };
    let o = owner.ok("browser.open", json!({ "url": owner.url("/state/dl") }));
    let pid = o["pid"].as_u64().unwrap() as u32;
    let owner_dir = owner.root.join("dl");
    let user_dir = owner.root.join("user-dl");
    let ud = owner.profile.clone();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_orkestra-browser"))
        .env("ORKESTRA_BROWSER_USER_DATA_DIR", &ud)
        .env("ORKESTRA_BROWSER_USER_PORT", "0")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    use std::io::{BufRead, Write};
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    let settings = json!({ "profile": "kullanici", "download_dir": user_dir.display().to_string(), "orkestra_home": owner.root.display().to_string() });
    let mut n = 0u64;
    let mut ask = |cmd: &str, params: Value| -> Value {
        n += 1;
        writeln!(stdin, "{}", json!({ "id": n, "cmd": cmd, "params": params, "settings": settings })).unwrap();
        stdin.flush().unwrap();
        let mut l = String::new();
        out.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap()
    };
    let r = ask("browser.open", json!({}));
    assert_eq!(r["ok"], true, "{r}");
    // bağlanınca indirme ayarına dokunulmadı: izleme kapalı, klasör oluşturulmadı
    let l = ask("browser.downloads", json!({}));
    assert_eq!(l["result"]["tracking"], false, "{l}");
    assert!(l["result"]["note"].is_string());
    assert!(!user_dir.exists(), "kullanici kipi bağlanırken indirme klasörü oluşturuldu");
    // wait: ilk çağrıda ayarlanır ve açık uyarı verir (indirme yok: zaman aşımı iletisi uyarıyı taşır)
    let w = ask("browser.download.wait", json!({ "timeout_ms": 400 }));
    assert_eq!(w["ok"], false);
    assert!(w["error"]["message"].as_str().unwrap().contains("Kullanıcı kipinde indirme izleme açıldı"), "{w}");
    assert!(user_dir.exists());
    let l = ask("browser.downloads", json!({}));
    assert_eq!(l["result"]["tracking"], true);
    // artık indirme izlenir ve kullanıcı klasörüne iner (uyarı yalnız ilk çağrıda)
    owner.ok("browser._eval", json!({ "expression": "document.getElementById('dl').click()" }));
    let w = ask("browser.download.wait", json!({ "timeout_ms": 15000 }));
    assert_eq!(w["ok"], true, "{w}");
    assert!(w["result"].get("warning").is_none());
    let path = std::path::PathBuf::from(w["result"]["path"].as_str().unwrap());
    assert!(path.starts_with(&user_dir), "kullanici kipinde indirme {user_dir:?} altına inmedi: {path:?}");
    assert_eq!(std::fs::read(&path).unwrap(), DOWNLOAD_BODY.as_bytes());
    let _ = owner_dir;
    drop(stdin);
    let _ = child.wait();
    assert!(pid_alive(pid), "program çıkışı kullanıcı tarayıcısını kapattı");
    owner.ok("browser.close", json!({}));
}

#[test]
fn console_collects_levels_exceptions_filter_since_clear() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({ "url": c.url("/state/console") }));
    assert!(eventually(5, || c.ok("browser.console", json!({ "level": "error" }))["messages"].as_array().unwrap().iter().any(|m| m["type"] == "exception")), "istisna gelmedi");
    let all = c.ok("browser.console", json!({}));
    let msgs = all["messages"].as_array().unwrap();
    let find = |t: &str| msgs.iter().find(|m| m["text"].as_str().is_some_and(|x| x.contains(t))).unwrap_or_else(|| panic!("{t} yok: {all}")).clone();
    let log = find("günlük-iletisi");
    assert_eq!(log["level"], "log");
    assert!(log["text"].as_str().unwrap().contains("42"));
    assert_eq!(find("uyarı-iletisi")["level"], "warning");
    assert_eq!(find("hata-iletisi")["level"], "error");
    let ex = find("yakalanmamış-istisna");
    assert_eq!(ex["type"], "exception");
    assert_eq!(ex["level"], "error");

    // düzey süzgeci
    let w = c.ok("browser.console", json!({ "level": "warn" }));
    assert!(w["messages"].as_array().unwrap().iter().all(|m| m["level"] == "warning"));
    assert_eq!(w["count"], 1, "{w}");
    let e = c.ok("browser.console", json!({ "level": "error" }));
    assert!(e["count"].as_u64().unwrap() >= 2);
    assert_eq!(c.err("browser.console", json!({ "level": "yüksek" })).code, "bad_params");

    // since + limit
    let last = all["last_id"].as_u64().unwrap();
    js(&mut c, "console.info('sonradan-ileti')");
    assert!(eventually(5, || c.ok("browser.console", json!({ "since": last }))["count"].as_u64() == Some(1)));
    let s = c.ok("browser.console", json!({ "since": last }));
    assert!(s["messages"][0]["text"].as_str().unwrap().contains("sonradan-ileti"));
    assert_eq!(s["messages"][0]["level"], "info");
    let lim = c.ok("browser.console", json!({ "limit": 1 }));
    assert_eq!(lim["count"], 1);
    assert!(lim["matched"].as_u64().unwrap() > 1);

    // clear: okur ve boşaltır
    let cl = c.ok("browser.console", json!({ "clear": true }));
    assert!(cl["count"].as_u64().unwrap() >= 5);
    assert_eq!(c.ok("browser.console", json!({}))["count"], 0);

    // halka tampon: 1000 sınırı
    js(&mut c, "for (let i = 0; i < 1100; i++) console.log('dolgu-' + i)");
    assert!(eventually(10, || c.ok("browser.console", json!({ "limit": 1 }))["messages"][0]["text"] == "dolgu-1099"));
    let big = c.ok("browser.console", json!({ "limit": 1000 }));
    assert_eq!(big["count"], 1000);
    assert!(big["dropped"].as_u64().unwrap() >= 100, "{}", big["dropped"]);
    assert_eq!(big["messages"][0]["text"], "dolgu-100", "en eski 100 ileti düşmeliydi");
}

#[test]
fn network_lists_200_404_body_truncation_binary_and_filters() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({ "url": c.url("/state/net") }));
    c.ok("browser.network", json!({ "clear": true }));
    assert_eq!(js(&mut c, "window.go()"), 3);

    let all = c.ok("browser.network", json!({}));
    let reqs = all["requests"].as_array().unwrap();
    let ok = reqs.iter().find(|r| r["url"].as_str().unwrap().ends_with("/state/api/ok")).unwrap_or_else(|| panic!("ok isteği yok: {all}"));
    assert_eq!(ok["status"], 200);
    assert_eq!(ok["method"], "GET");
    assert_eq!(ok["type"], "Fetch");
    assert_eq!(ok["finished"], true);
    assert!(ok["bytes"].as_u64().unwrap() > 0, "{ok}");
    assert!(ok["time_ms"].as_f64().is_some(), "{ok}");
    assert!(ok.get("session").is_none() && ok.get("t0").is_none(), "iç alanlar sızdı: {ok}");
    let miss = reqs.iter().find(|r| r["url"].as_str().unwrap().ends_with("/state/api/yok")).unwrap();
    assert_eq!(miss["status"], 404);
    assert_eq!(miss["method"], "POST");

    // süzgeçler
    assert_eq!(c.ok("browser.network", json!({ "status": 404 }))["count"], 1);
    assert_eq!(c.ok("browser.network", json!({ "method": "post" }))["count"], 1);
    assert_eq!(c.ok("browser.network", json!({ "url_contains": "/state/api/" }))["count"], 3);
    assert_eq!(c.ok("browser.network", json!({ "url_contains": "/state/api/", "limit": 2 }))["count"], 2);

    // gövde
    let id = ok["id"].as_str().unwrap().to_string();
    let b = c.ok("browser.network.body", json!({ "request_id": id }));
    assert_eq!(b["body"], "{\"ok\":true,\"kaynak\":\"gercek\"}");
    assert_eq!(b["truncated"], false);
    assert_eq!(b["base64"], false);
    let big = reqs.iter().find(|r| r["url"].as_str().unwrap().ends_with("/state/api/big")).unwrap()["id"].as_str().unwrap().to_string();
    let b = c.ok("browser.network.body", json!({ "request_id": big, "max_bytes": 100 }));
    assert_eq!(b["truncated"], true);
    assert_eq!(b["body"].as_str().unwrap().len(), 100);
    assert_eq!(b["bytes"], 5000);
    // ikili gövde: base64
    js(&mut c, "fetch('/state/api/bin').then(r => r.arrayBuffer()).then(b => b.byteLength)");
    assert!(eventually(5, || c.ok("browser.network", json!({ "url_contains": "/state/api/bin" }))["requests"][0]["finished"] == true));
    let bin = c.ok("browser.network", json!({ "url_contains": "/state/api/bin" }))["requests"][0]["id"].as_str().unwrap().to_string();
    let b = c.ok("browser.network.body", json!({ "request_id": bin }));
    assert_eq!(b["base64"], true, "{b}");
    use base64::Engine as _;
    assert_eq!(base64::engine::general_purpose::STANDARD.decode(b["body"].as_str().unwrap()).unwrap(), vec![0u8, 1, 2, 255, 254, 253, 0, 128]);
    assert_eq!(c.err("browser.network.body", json!({ "request_id": "yok-9" })).code, "not_found");
    assert_eq!(c.err("browser.network.body", json!({})).code, "bad_params");

    // clear
    let cl = c.ok("browser.network", json!({ "clear": true }));
    assert!(cl["count"].as_u64().unwrap() > 0);
    assert_eq!(c.ok("browser.network", json!({}))["count"], 0);
}

#[test]
fn network_block_fails_loading_and_clear_restores() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({}));
    let r = c.ok("browser.network.block", json!({ "patterns": ["*blocked.js"] }));
    assert_eq!(r["count"], 1);
    c.ok("browser.navigate", json!({ "url": c.url("/state/block") }));
    assert_eq!(js(&mut c, "window.blockedLoaded === true"), false, "engellenen betik yüklendi");
    assert_eq!(js(&mut c, "window.blockedFailed === true"), true);
    let n = c.ok("browser.network", json!({ "url_contains": "blocked.js" }));
    let req = &n["requests"][0];
    assert!(req["error"].as_str().unwrap().contains("ERR_BLOCKED_BY_CLIENT"), "{n}");
    assert_eq!(req["finished"], true);

    // yeni sekmeye de uygulanır
    c.ok("browser.tab.new", json!({ "url": c.url("/state/block") }));
    assert_eq!(js(&mut c, "window.blockedLoaded === true"), false, "yeni sekmede engel uygulanmadı");

    // temizle: yüklenir
    c.ok("browser.network.block", json!({ "clear": true }));
    c.ok("browser.navigate", json!({ "url": c.url("/state/block") }));
    assert_eq!(js(&mut c, "window.blockedLoaded === true"), true);
    assert_eq!(c.err("browser.network.block", json!({})).code, "bad_params");
}

#[test]
fn network_route_fulfill_continue_fail_and_clear() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({ "url": c.url("/state/route") }));
    assert_eq!(js(&mut c, "window.loadText()"), "{\"kaynak\":\"gercek\"}");

    let r = c.ok("browser.network.route", json!({ "pattern": "*/state/api/data", "action": "fulfill", "status": 201, "body": "{\"kaynak\":\"sahte\"}", "headers": { "X-Sahte": "evet" }, "content_type": "application/json" }));
    assert_eq!(r["count"], 1, "{r}");
    assert_eq!(js(&mut c, "window.loadText()"), "{\"kaynak\":\"sahte\"}", "sayfa sahte gövdeyi almadı");
    assert_eq!(js(&mut c, "fetch('/state/api/data').then(r => r.status + '|' + r.headers.get('x-sahte'))"), "201|evet");
    // eşleşmeyen istek geçer, kilitlenme yok
    assert_eq!(js(&mut c, "fetch('/state/api/ok').then(r => r.text())"), "{\"ok\":true,\"kaynak\":\"gercek\"}");
    // sayfa gezinmesi de yönlendirmeyle çalışır
    c.ok("browser.navigate", json!({ "url": c.url("/state/route") }));

    // fail
    c.ok("browser.network.route", json!({ "pattern": "*/state/api/ok", "action": "fail" }));
    let failed = js(&mut c, "fetch('/state/api/ok').then(() => 'geldi', () => 'hata')");
    assert_eq!(failed, "hata");
    // continue: önce eşleşen kural kazanır (ekleme sırası); aynı desen yerine konur
    c.ok("browser.network.route", json!({ "pattern": "*/state/api/ok", "action": "continue" }));
    assert_eq!(js(&mut c, "fetch('/state/api/ok').then(r => r.text())"), "{\"ok\":true,\"kaynak\":\"gercek\"}");

    // yeni sekmede de çalışır
    c.ok("browser.tab.new", json!({ "url": c.url("/state/route") }));
    assert_eq!(js(&mut c, "window.loadText()"), "{\"kaynak\":\"sahte\"}", "yeni sekmede yönlendirme yok");

    // tek kuralı sil, sonra hepsini
    let r = c.ok("browser.network.route", json!({ "clear": true, "pattern": "*/state/api/data" }));
    assert_eq!(r["count"], 1);
    assert_eq!(js(&mut c, "window.loadText()"), "{\"kaynak\":\"gercek\"}");
    let r = c.ok("browser.network.route", json!({ "clear": true }));
    assert_eq!(r["count"], 0);
    assert_eq!(js(&mut c, "fetch('/state/api/ok').then(r => r.text())"), "{\"ok\":true,\"kaynak\":\"gercek\"}");
    assert_eq!(c.err("browser.network.route", json!({ "pattern": "*", "action": "uç" })).code, "bad_params");
    assert_eq!(c.err("browser.network.route", json!({})).code, "bad_params");
}

#[test]
fn route_is_cleaned_when_browser_closes_and_reopens_clean() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({ "url": c.url("/state/route") }));
    c.ok("browser.network.route", json!({ "pattern": "*/state/api/data", "action": "fail" }));
    c.ok("browser.network.block", json!({ "patterns": ["*zzz*"] }));
    c.ok("browser.close", json!({}));
    c.ok("browser.open", json!({ "url": c.url("/state/route") }));
    assert_eq!(js(&mut c, "window.loadText()"), "{\"kaynak\":\"gercek\"}", "kapanıştan sonra eski kural kaldı");
    assert_eq!(c.ok("browser.network.route", json!({ "clear": true }))["count"], 0);
}

#[test]
fn record_writes_numbered_frames_and_respects_limits() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({ "url": c.url("/state/rec") }));
    let s = c.ok("browser.record.start", json!({ "max_frames": 5000 }));
    let dir = std::path::PathBuf::from(s["dir"].as_str().unwrap());
    assert!(dir.starts_with(c.root.join("browser-recordings")), "{dir:?}");
    assert_eq!(c.err("browser.record.start", json!({})).code, "bad_params", "ikinci kayıt reddedilmeli");
    std::thread::sleep(Duration::from_millis(900));
    let r = c.ok("browser.record.stop", json!({}));
    let frames = r["frames"].as_u64().unwrap();
    assert!(frames > 0, "kare yok: {r}");
    assert_eq!(r["dir"], dir.display().to_string());
    let first = std::path::PathBuf::from(r["first"].as_str().unwrap());
    let last = std::path::PathBuf::from(r["last"].as_str().unwrap());
    assert_eq!(first.file_name().unwrap(), "frame-00001.jpg");
    assert_eq!(last.file_name().unwrap().to_string_lossy(), format!("frame-{frames:05}.jpg"));
    for f in [&first, &last] {
        let b = std::fs::read(f).unwrap();
        assert!(b.len() > 200, "{f:?} çok küçük");
        assert_eq!(&b[..2], &[0xFF, 0xD8], "JPEG başlığı değil: {f:?}");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count() as u64, frames, "klasördeki dosya sayısı ile kare sayısı farklı");
    assert!(r["duration_ms"].as_u64().unwrap() > 0);
    assert_eq!(c.err("browser.record.stop", json!({})).code, "not_found");

    // max_frames sınırı
    c.ok("browser.record.start", json!({ "max_frames": 3 }));
    std::thread::sleep(Duration::from_millis(1500));
    let r = c.ok("browser.record.stop", json!({}));
    assert_eq!(r["frames"], 3, "{r}");
    assert!(r["ended_by"].as_str().unwrap().contains("max_frames"), "{r}");

    // every_nth_frame: aynı sürede daha az kare
    c.ok("browser.record.start", json!({ "max_frames": 5000 }));
    std::thread::sleep(Duration::from_millis(1200));
    let dense = c.ok("browser.record.stop", json!({}))["frames"].as_u64().unwrap();
    c.ok("browser.record.start", json!({ "max_frames": 5000, "every_nth_frame": 6 }));
    std::thread::sleep(Duration::from_millis(1200));
    let sparse = c.ok("browser.record.stop", json!({}))["frames"].as_u64().unwrap();
    println!("ÖLÇÜM kare: every_nth=1 -> {dense}, every_nth=6 -> {sparse}");
    assert!(sparse < dense, "every_nth_frame kareyi azaltmadı: {sparse} >= {dense}");

    // tarayıcı kapanırsa kayıt kapanır; yazılan kareler durur
    let s = c.ok("browser.record.start", json!({}));
    let dir = std::path::PathBuf::from(s["dir"].as_str().unwrap());
    std::thread::sleep(Duration::from_millis(500));
    c.ok("browser.close", json!({}));
    let n1 = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0);
    std::thread::sleep(Duration::from_millis(500));
    let n2 = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0);
    assert!(n1 > 0 && n1 == n2, "kapanıştan sonra kare yazımı sürdü: {n1} -> {n2}");
    c.ok("browser.open", json!({}));
    assert_eq!(c.err("browser.record.stop", json!({})).code, "not_found", "kapanan kayıt yeni açılışa taşınmamalı");
}

#[test]
fn raw_cdp_browser_and_page_sessions() {
    let Some(mut c) = Client::start() else { return };
    assert_eq!(c.err("browser.cdp", json!({ "method": "Browser.getVersion", "session": "browser" })).code, "not_open");
    c.ok("browser.open", json!({ "url": c.url("/state/home") }));
    let v = c.ok("browser.cdp", json!({ "method": "Browser.getVersion", "session": "browser" }));
    assert!(v["result"]["product"].as_str().unwrap().contains("/"), "{v}");
    assert_eq!(v["session"], "browser");
    // sayfa oturumu varsayılan
    let e = c.ok("browser.cdp", json!({ "method": "Runtime.evaluate", "params": { "expression": "document.title", "returnByValue": true } }));
    assert_eq!(e["result"]["result"]["value"], "Durum");
    // yasak yöntem listesi yok: Browser.close bile çalışır (en sona)
    // hatalar
    assert_eq!(c.err("browser.cdp", json!({})).code, "bad_params");
    assert_eq!(c.err("browser.cdp", json!({ "method": "Yok.yok", "session": "browser" })).code, "cdp_error");
    assert_eq!(c.err("browser.cdp", json!({ "method": "X.y", "session": "kuş" })).code, "bad_params");
    c.ok("browser.cdp", json!({ "method": "Browser.close", "session": "browser" }));
}
