//! Tarayıcı durumu: çerezler, sayfa depolaması (local/session), indirmeler.
//!
//! Gizlilik kuralı (brif 5): çerez ve depolama DEĞERİ varsayılan olarak hiçbir yanıta girmez; yalnız
//! `include_values: true` ile döner. Değer hiçbir günlüğe, stderr'e, olaya, hata iletisine yazılmaz.
//! Tek geçit: `Visibility::value` ve `Visibility::cookie`; değer taşıyan her yanıt bunlardan geçer.
//!
//! İndirme kipleri:
//! - `orkestra` kipi: bağlantı kurulurken `Browser.setDownloadBehavior{allow, downloadPath, eventsEnabled}` bir kez.
//! - `kullanici` kipi: kullanıcının tarayıcısının indirme klasörü ve davranışı bağlantı kurulurken DEĞİŞTİRİLMEZ.
//!   `browser.download.wait` ilk çağrıldığında davranış ayarlanır ve yanıta `warning` yazılır (bkz. `ensure_download_armed`).

use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::cdp::Cdp;
use crate::engine::{Buffers, Conn, CALL_TIMEOUT};
use crate::protocol::{BResult, BrowserError, Settings};

fn lk<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn str_param<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
}

/// Değerlerin yanıta girip girmeyeceğinin tek karar noktası.
#[derive(Clone, Copy)]
pub struct Visibility {
    pub include_values: bool,
}

impl Visibility {
    pub fn from(p: &Value) -> Self {
        Visibility { include_values: p.get("include_values").and_then(|v| v.as_bool()).unwrap_or(false) }
    }
    /// Değer isteniyorsa değer, değilse `None` (alan yanıta hiç konmaz).
    pub fn value(&self, v: &Value) -> Option<Value> {
        if self.include_values {
            Some(v.clone())
        } else {
            None
        }
    }
    /// Çerezin yanıta girecek hâli: ad, alan adı, bayraklar; değer yalnız istenirse.
    pub fn cookie(&self, c: &Value) -> Value {
        let mut o = json!({
            "name": c["name"], "domain": c["domain"], "path": c["path"], "secure": c["secure"], "http_only": c["httpOnly"],
            "same_site": c["sameSite"], "session": c["session"], "expires": if c["session"] == true { Value::Null } else { c["expires"].clone() },
            "size": c["size"],
        });
        if let Some(v) = self.value(&c["value"]) {
            o["value"] = v;
        }
        o
    }
}

pub fn handle(c: &Conn, s: &Settings, cmd: &str, p: &Value) -> BResult<Value> {
    match cmd {
        "browser.cookies.get" => cookies_get(c, p),
        "browser.cookies.set" => cookies_set(c, p),
        "browser.cookies.delete" => cookies_delete(c, p),
        "browser.storage.get" => storage_get(c, p),
        "browser.storage.set" => storage_set(c, p),
        "browser.downloads" => downloads(c, s, p),
        "browser.download.wait" => download_wait(c, s, p),
        other => Err(BrowserError::not_found(format!("Bilinmeyen komut: {other}"))),
    }
}

// ---------------------------------------------------------------- çerezler

fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn dom_norm(d: &str) -> String {
    d.trim().trim_start_matches('.').to_ascii_lowercase()
}

fn domain_match(cookie_domain: &str, wanted: &str) -> bool {
    let (cd, w) = (dom_norm(cookie_domain), dom_norm(wanted));
    cd == w || cd.ends_with(&format!(".{w}")) || w.ends_with(&format!(".{cd}"))
}

/// Süzgeçle eşleşen ham çerezler (değerli; yalnız bu dosyada kalır, yanıta `Visibility` ile girer).
fn list_cookies(c: &Conn, p: &Value) -> BResult<Vec<Value>> {
    let all = p.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
    let url = str_param(p, "url");
    let domain = str_param(p, "domain");
    let name = str_param(p, "name");
    let raw: Vec<Value> = if let Some(u) = url {
        if !is_http(u) {
            return Err(BrowserError::bad_params("url http:// ya da https:// ile başlamalı."));
        }
        let r = c.selected_page()?.call("Network.getCookies", json!({ "urls": [u] }))?;
        r["cookies"].as_array().cloned().unwrap_or_default()
    } else if all || domain.is_some() {
        let r = c.cdp.call(None, "Storage.getCookies", json!({}), CALL_TIMEOUT).map_err(|e| e.into_browser("Storage.getCookies"))?;
        r["cookies"].as_array().cloned().unwrap_or_default()
    } else if name.is_some() || p.get("url").is_none() {
        // Süzgeç yok ya da yalnız ad var: seçili sekmenin adresine uyan çerezler.
        let u = c.selected_url();
        if !is_http(&u) {
            return Err(BrowserError::bad_params("Seçili sekmenin adresi http(s) değil. url, domain ya da all: true ver."));
        }
        let r = c.selected_page()?.call("Network.getCookies", json!({ "urls": [u] }))?;
        r["cookies"].as_array().cloned().unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(raw
        .into_iter()
        .filter(|ck| name.is_none_or(|n| ck["name"] == n))
        .filter(|ck| domain.is_none_or(|d| domain_match(ck["domain"].as_str().unwrap_or(""), d)))
        .collect())
}

fn cookies_get(c: &Conn, p: &Value) -> BResult<Value> {
    let vis = Visibility::from(p);
    let list = list_cookies(c, p)?;
    let out: Vec<Value> = list.iter().map(|ck| vis.cookie(ck)).collect();
    Ok(json!({ "cookies": out, "count": out.len(), "values_included": vis.include_values }))
}

fn same_site(v: &str) -> Option<&'static str> {
    match v.to_ascii_lowercase().as_str() {
        "strict" => Some("Strict"),
        "lax" => Some("Lax"),
        "none" | "no_restriction" => Some("None"),
        _ => None,
    }
}

fn cookies_set(c: &Conn, p: &Value) -> BResult<Value> {
    let name = str_param(p, "name").ok_or_else(|| BrowserError::bad_params("name gerekli."))?;
    let value = p.get("value").and_then(|v| v.as_str()).ok_or_else(|| BrowserError::bad_params("value gerekli (metin; boş olabilir)."))?;
    let mut ck = json!({ "name": name, "value": value });
    let url = str_param(p, "url");
    let domain = str_param(p, "domain");
    match (url, domain) {
        (Some(u), _) => {
            if !is_http(u) {
                return Err(BrowserError::bad_params("url http:// ya da https:// ile başlamalı."));
            }
            ck["url"] = json!(u);
        }
        (None, Some(_)) => {}
        (None, None) => {
            let u = c.selected_url();
            if !is_http(&u) {
                return Err(BrowserError::bad_params("url ya da domain ver (seçili sekmenin adresi http(s) değil)."));
            }
            ck["url"] = json!(u);
        }
    }
    if let Some(d) = domain {
        ck["domain"] = json!(d);
        ck["path"] = json!(str_param(p, "path").unwrap_or("/"));
    } else if let Some(pa) = str_param(p, "path") {
        ck["path"] = json!(pa);
    }
    for (k, key) in [("secure", "secure"), ("httpOnly", "httpOnly"), ("http_only", "httpOnly")] {
        if let Some(b) = p.get(k).and_then(|v| v.as_bool()) {
            ck[key] = json!(b);
        }
    }
    if let Some(ss) = str_param(p, "sameSite").or_else(|| str_param(p, "same_site")) {
        let n = same_site(ss).ok_or_else(|| BrowserError::bad_params("sameSite strict, lax ya da none olmalı."))?;
        ck["sameSite"] = json!(n);
    }
    if let Some(e) = p.get("expires") {
        let n = e.as_f64().ok_or_else(|| BrowserError::bad_params("expires saniye cinsinden Unix zamanı (sayı) olmalı."))?;
        ck["expires"] = json!(n);
    }
    // Hata iletisinde değer YOK: yalnız ad.
    c.cdp.call(None, "Storage.setCookies", json!({ "cookies": [ck] }), CALL_TIMEOUT).map_err(|e| {
        if e.closed || e.timeout {
            e.into_browser("Storage.setCookies")
        } else {
            BrowserError::bad_params(format!("\"{name}\" çerezi ayarlanamadı: tarayıcı alanları reddetti (alan adı, secure ve sameSite uyumunu denetle)."))
        }
    })?;
    // `Storage.setCookies` reddedilen çerez için hata vermeyebilir: yazıldığı okunarak doğrulanır.
    let host = domain.map(|d| d.to_string()).or_else(|| ck["url"].as_str().map(url_host)).unwrap_or_default();
    let now = list_cookies(c, &json!({ "all": true }))?;
    let stored = now.iter().any(|x| x["name"] == name && domain_match(x["domain"].as_str().unwrap_or(""), &host));
    if !stored {
        return Err(BrowserError::bad_params(format!("\"{name}\" çerezini tarayıcı kabul etmedi (alan adı, secure ve sameSite uyumunu denetle; sameSite none için secure gerekir).")));
    }
    Ok(json!({ "set": true, "name": name }))
}

fn url_host(u: &str) -> String {
    let rest = u.split("://").nth(1).unwrap_or(u);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let auth = auth.rsplit('@').next().unwrap_or(auth);
    if auth.starts_with('[') {
        return auth.split(']').next().unwrap_or("").trim_start_matches('[').to_string();
    }
    auth.split(':').next().unwrap_or("").to_string()
}

fn cookies_delete(c: &Conn, p: &Value) -> BResult<Value> {
    let all = p.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
    let name = str_param(p, "name");
    if all {
        let before = list_cookies(c, &json!({ "all": true }))?.len();
        c.cdp.call(None, "Storage.clearCookies", json!({}), CALL_TIMEOUT).map_err(|e| e.into_browser("Storage.clearCookies"))?;
        return Ok(json!({ "deleted": before, "all": true }));
    }
    let name = name.ok_or_else(|| BrowserError::bad_params("name ile url ya da domain ver; bütün çerezler için all: true."))?;
    if str_param(p, "url").is_none() && str_param(p, "domain").is_none() {
        return Err(BrowserError::bad_params("name ile birlikte url ya da domain gerekli."));
    }
    let found = list_cookies(c, p)?;
    let page = c.selected_page()?;
    for ck in &found {
        let mut params = json!({ "name": name, "domain": ck["domain"], "path": ck["path"] });
        if let Some(u) = str_param(p, "url") {
            params["url"] = json!(u);
        }
        page.call("Network.deleteCookies", params)?;
    }
    Ok(json!({ "deleted": found.len(), "name": name }))
}

// ---------------------------------------------------------------- depolama

struct StoreTarget {
    origin: String,
    local: bool,
}

fn storage_target(c: &Conn, p: &Value) -> BResult<(crate::engine::PageCtx, StoreTarget)> {
    let kind = str_param(p, "kind").unwrap_or("local");
    let local = match kind {
        "local" => true,
        "session" => false,
        other => return Err(BrowserError::bad_params(format!("kind local ya da session olmalı; verilen: {other}"))),
    };
    let page = c.selected_page()?;
    let origin = match str_param(p, "origin") {
        Some(o) => o.trim_end_matches('/').to_string(),
        None => {
            let r = page.call("Runtime.evaluate", json!({ "expression": "location.origin", "returnByValue": true }))?;
            let o = r["result"]["value"].as_str().unwrap_or("").to_string();
            if o.is_empty() || o == "null" || !is_http(&o) {
                return Err(BrowserError::bad_params("Seçili sekmenin kaynağı yok (boş sayfa ya da özel adres). Önce bir http(s) sayfasına git ya da origin ver."));
            }
            o
        }
    };
    page.call("DOMStorage.enable", json!({}))?;
    Ok((page, StoreTarget { origin, local }))
}

fn storage_id(t: &StoreTarget) -> Value {
    json!({ "securityOrigin": t.origin, "isLocalStorage": t.local })
}

fn read_items(page: &crate::engine::PageCtx, t: &StoreTarget) -> BResult<Vec<(String, String)>> {
    let r = page.call("DOMStorage.getDOMStorageItems", json!({ "storageId": storage_id(t) }))?;
    Ok(r["entries"]
        .as_array()
        .map(|a| a.iter().filter_map(|e| Some((e[0].as_str()?.to_string(), e[1].as_str()?.to_string()))).collect())
        .unwrap_or_default())
}

fn storage_get(c: &Conn, p: &Value) -> BResult<Value> {
    let vis = Visibility::from(p);
    let (page, t) = storage_target(c, p)?;
    let mut items = read_items(&page, &t)?;
    if let Some(k) = str_param(p, "key") {
        items.retain(|(key, _)| key == k);
    }
    let keys: Vec<&String> = items.iter().map(|(k, _)| k).collect();
    let mut out = json!({ "kind": if t.local { "local" } else { "session" }, "origin": t.origin, "count": items.len(), "keys": keys, "values_included": vis.include_values });
    if vis.include_values {
        let mut m = serde_json::Map::new();
        for (k, v) in &items {
            m.insert(k.clone(), vis.value(&json!(v)).unwrap_or(Value::Null));
        }
        out["items"] = Value::Object(m);
    }
    Ok(out)
}

fn storage_set(c: &Conn, p: &Value) -> BResult<Value> {
    let (page, t) = storage_target(c, p)?;
    let clear = p.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
    let mut deleted = 0usize;
    let mut set = 0usize;
    if clear {
        page.call("DOMStorage.clear", json!({ "storageId": storage_id(&t) }))?;
    }
    let dels: Vec<String> = match p.get("delete") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect(),
        None | Some(Value::Null) => Vec::new(),
        Some(_) => return Err(BrowserError::bad_params("delete bir anahtar adı ya da ad dizisi olmalı.")),
    };
    for k in &dels {
        page.call("DOMStorage.removeDOMStorageItem", json!({ "storageId": storage_id(&t), "key": k }))?;
        deleted += 1;
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(k) = str_param(p, "key") {
        let v = p.get("value").and_then(|v| v.as_str()).ok_or_else(|| BrowserError::bad_params("key ile birlikte value (metin) gerekli."))?;
        pairs.push((k.to_string(), v.to_string()));
    }
    if let Some(m) = p.get("items").and_then(|v| v.as_object()) {
        for (k, v) in m {
            pairs.push((k.clone(), v.as_str().map(|s| s.to_string()).unwrap_or_else(|| v.to_string())));
        }
    }
    for (k, v) in &pairs {
        page.call("DOMStorage.setDOMStorageItem", json!({ "storageId": storage_id(&t), "key": k, "value": v }))?;
        set += 1;
    }
    if !clear && dels.is_empty() && pairs.is_empty() {
        return Err(BrowserError::bad_params("key+value, items, delete ya da clear: true ver."));
    }
    let count = read_items(&page, &t)?.len();
    let keys: Vec<&String> = pairs.iter().map(|(k, _)| k).collect();
    Ok(json!({ "kind": if t.local { "local" } else { "session" }, "origin": t.origin, "set": set, "keys_set": keys, "deleted": deleted, "cleared": clear, "count": count }))
}

// ---------------------------------------------------------------- indirmeler

/// Bağlantı kurulurken çağrılır (`Engine::connect`). Etkin klasörü kaydeder.
/// `orkestra` kipinde indirme davranışı burada bir kez ayarlanır; `kullanici` kipinde HİÇ dokunulmaz.
pub fn init_downloads(cdp: &Cdp, bufs: &Buffers, s: &Settings, user: bool) {
    let dir = crate::launch::download_dir(s);
    *lk(&bufs.mon.dl_dir) = Some(dir.clone());
    if user {
        return;
    }
    let _ = std::fs::create_dir_all(&dir);
    let r = cdp.call(None, "Browser.setDownloadBehavior", json!({ "behavior": "allow", "downloadPath": dir.display().to_string(), "eventsEnabled": true }), CALL_TIMEOUT);
    if r.is_ok() {
        bufs.mon.dl_armed.store(true, Ordering::SeqCst);
    }
}

/// `kullanici` kipinde `browser.download.wait` ilk çağrılınca indirme davranışını ayarlar; uyarı metni döner.
/// Not: davranış bu bağlantı kapanınca tarayıcıda eski hâline döner (Chromium bunu oturum bağlamında tutar);
/// bu bu işte gerçek kullanıcı tarayıcısıyla DOĞRULANMADI.
fn ensure_download_armed(c: &Conn, s: &Settings) -> BResult<Option<String>> {
    if c.bufs.mon.dl_armed.load(Ordering::SeqCst) {
        return Ok(None);
    }
    let dir = crate::launch::download_dir(s);
    std::fs::create_dir_all(&dir).map_err(|e| BrowserError::new("cdp_error", format!("İndirme klasörü açılamadı ({}): {e}", dir.display())))?;
    *lk(&c.bufs.mon.dl_dir) = Some(dir.clone());
    c.cdp
        .call(None, "Browser.setDownloadBehavior", json!({ "behavior": "allow", "downloadPath": dir.display().to_string(), "eventsEnabled": true }), CALL_TIMEOUT)
        .map_err(|e| e.into_browser("Browser.setDownloadBehavior"))?;
    c.bufs.mon.dl_armed.store(true, Ordering::SeqCst);
    Ok(Some(format!(
        "Kullanıcı kipinde indirme izleme açıldı: bu bağlantı boyunca kullanıcının tarayıcısı indirmeleri {} klasörüne kaydeder. Bundan önce başlayan indirmeler görünmez; indirmeyi şimdi başlat ve browser.download.wait komutunu yeniden çağır.",
        dir.display()
    )))
}

fn download_view(d: &Value) -> Value {
    json!({ "id": d["id"], "name": d["name"], "state": d["state"], "bytes": d["bytes"], "total": d["total"], "path": d["path"], "url": d["url"] })
}

fn downloads(c: &Conn, s: &Settings, p: &Value) -> BResult<Value> {
    let state = str_param(p, "state");
    let list: Vec<Value> = lk(&c.bufs.downloads).iter().filter(|d| state.is_none_or(|s| d["state"] == s)).map(download_view).collect();
    let armed = c.bufs.mon.dl_armed.load(Ordering::SeqCst);
    let dir = lk(&c.bufs.mon.dl_dir).clone().unwrap_or_else(|| crate::launch::download_dir(s));
    let mut out = json!({ "downloads": list, "count": list.len(), "dir": dir.display().to_string(), "tracking": armed });
    if !armed {
        out["note"] = json!("Kullanıcı kipinde indirme izlenmiyor. browser.download.wait çağrılınca izleme açılır (kullanıcının tarayıcısının indirme klasörü değişir).");
    }
    Ok(out)
}

fn download_wait(c: &Conn, s: &Settings, p: &Value) -> BResult<Value> {
    let timeout = Duration::from_millis(p.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(30_000));
    let want = str_param(p, "id");
    let warning = ensure_download_armed(c, s)?;
    let deadline = Instant::now() + timeout;
    loop {
        // Sıra: önce işaret, sonra durum; araya giren olay halka tamponda kalır.
        let mark = c.cdp.mark();
        let pick = {
            let mut d = lk(&c.bufs.downloads);
            let cand = d.iter_mut().find(|e| want.is_none_or(|w| e["id"] == w) && e["consumed"] == false && (e["state"] == "completed" || e["state"] == "canceled"));
            cand.map(|e| {
                e["consumed"] = json!(true);
                e.clone()
            })
        };
        if let Some(d) = pick {
            if d["state"] == "canceled" {
                return Err(BrowserError::new("cdp_error", format!("İndirme iptal edildi: {}", d["name"].as_str().unwrap_or(""))));
            }
            let mut out = download_view(&d);
            if let Some(w) = &warning {
                out["warning"] = json!(w);
            }
            if let Some(path) = d["path"].as_str() {
                out["exists"] = json!(std::path::Path::new(path).is_file());
            }
            return Ok(out);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            let mut msg = "İndirme süresi içinde bitmedi.".to_string();
            if let Some(w) = &warning {
                msg = format!("{msg} {w}");
            }
            return Err(BrowserError::new("timeout", msg));
        }
        let r = c.cdp.wait_event(None, mark, left, |e| e.method == "Browser.downloadProgress" || e.method == "Browser.downloadWillBegin");
        if let Err(e) = r {
            if e.closed {
                return Err(e.into_browser("browser.download.wait"));
            }
        }
    }
}
