//! Eylem komutları: `click`, `hover`, `type`, `fill`, `select`, `key`, `scroll`, `drag`, `upload`, `dialog`,
//! `wait_for`, `eval`, `batch`.
//!
//! Ortak kurallar:
//! - Hedef (`ref` | `selector` | `x`,`y`) `target::resolve_target` ile çözülür (tıklama, üzerine gelme, sürükleme).
//!   Değer yazan komutlar (`fill`, `select`, `upload`, `type`) öğeyi görünürlük koşulu olmadan düğüm olarak
//!   çözer (`node_obj`); ref kuralı aynıdır: tabloda olmayan, gezinmeden sonra kalan ya da DOM'dan kalkmış
//!   öğenin ref'i `stale_ref` verir, hiçbir komut ref numarasından başka öğeye düşmez.
//! - İletişim kutusu (alert/confirm/prompt/beforeunload) sayfayı kilitler: o sırada `Runtime.*` ve `Input.*`
//!   çağrıları cevap vermez. Bu yüzden eylem çağrıları `call_race` ile yapılır: cevap ile
//!   `Page.javascriptDialogOpening` olayından hangisi önce gelirse onunla döner (iş parçacığı + kanal, yoklama
//!   yok). Kutu açıldıysa komut `dialog_opened: true` ve `dialog` alanıyla biter; sonraki komutlar
//!   (`browser.dialog` hariç) kilitlenmez, hemen `dialog_open` hatası alır.
//! - Eylem sonrası sayfa gezindiyse (bağlantı, form gönderme) yükleme olayı beklenir ve sonuçta `navigated: true`
//!   ile yeni adres döner (`wait: none` beklemez). Gezinme yoksa bekleme de yoktur.
//! - Her sonuçta kısa `text` alanı vardır.
//!
//! Ek hata kodları: `dialog_open` (açık iletişim kutusu), `eval_error` (sayfadaki JS hatası).

use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::cdp::{CdpError, CdpEvent};
use crate::engine::{Conn, Engine, PageCtx, Tabs, CALL_TIMEOUT};
use crate::protocol::{BResult, BrowserError, Request};
use crate::target::{resolve_target, Target};

const GROUP: &str = "okb-act";
const DEEP_QUERY: &str = r#"(function(sel){
  function q(root){
    var r = root.querySelector(sel); if (r) return r;
    var all = root.querySelectorAll('*');
    for (var i = 0; i < all.length; i++) {
      var e = all[i];
      if (e.shadowRoot) { r = q(e.shadowRoot); if (r) return r; }
      if (e.tagName === 'IFRAME') { try { var d = e.contentDocument; if (d) { r = q(d); if (r) return r; } } catch (_) {} }
    }
    return null;
  }
  return q(document);
})"#;

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(|v| v.as_str()).filter(|x| !x.is_empty())
}

pub fn handles(cmd: &str) -> bool {
    matches!(
        cmd,
        "browser.click" | "browser.hover" | "browser.type" | "browser.fill" | "browser.select" | "browser.key" | "browser.scroll" | "browser.drag" | "browser.upload" | "browser.dialog"
            | "browser.wait_for" | "browser.eval" | "browser.batch"
    )
}

/// Motorun tek giriş noktası (bkz. `Engine::handle`).
pub fn run(engine: &Engine, conn: &Conn, req: &Request) -> BResult<Value> {
    let p = &req.params;
    match req.cmd.as_str() {
        "browser.batch" => batch(engine, req),
        "browser.dialog" => dialog(&conn.selected_page_any()?, p),
        c => {
            let page = conn.selected_page()?;
            match c {
                "browser.click" => click(&page, p),
                "browser.hover" => hover(&page, p),
                "browser.type" => type_text(&page, p),
                "browser.fill" => fill(&page, p),
                "browser.select" => select(&page, p),
                "browser.key" => key(&page, p),
                "browser.scroll" => scroll(&page, p),
                "browser.drag" => drag(&page, p),
                "browser.upload" => upload(&page, p),
                "browser.wait_for" => wait_for(&page, p),
                "browser.eval" => eval(&page, p),
                other => Err(BrowserError::not_found(format!("Bilinmeyen komut: {other}"))),
            }
        }
    }
}

// ---------------------------------------------------------------- sayfa başına eylem durumu

/// Sayfa durumuna (`PageState::act`) eklenen alanlar.
#[derive(Debug, Default)]
pub struct ActState {
    /// Açık iletişim kutusu.
    pub dialog: Option<Value>,
    /// Son kapanan iletişim kutusunun sonucu (`result`, `userInput`).
    pub last_closed: Option<Value>,
    pub watchers: Vec<(u64, Sender<Msg>)>,
    /// Odak öykünmesi açıldı mı (başsız pencerede klavye için).
    pub prepared: bool,
}

#[derive(Debug)]
pub enum Msg {
    Dialog,
    Reply(Result<Value, CdpError>),
}

/// Olay abonesinden çağrılır (okuyucu iş parçacığı; kısa tutulur).
pub fn on_event(tabs: &Arc<Mutex<Tabs>>, ev: &CdpEvent) {
    let Some(sid) = ev.session.as_ref() else { return };
    let mut t = lk(tabs);
    let Some(tab) = t.by_session.get(sid).cloned() else { return };
    let Some(ps) = t.pages.get_mut(&tab) else { return };
    let p = &ev.params;
    match ev.method.as_str() {
        "Page.javascriptDialogOpening" => {
            ps.act.dialog = Some(json!({
                "type": p["type"], "message": p["message"], "url": p["url"],
                "default_prompt": p["defaultPrompt"], "has_browser_handler": p["hasBrowserHandler"],
            }));
            for (_, w) in &ps.act.watchers {
                let _ = w.send(Msg::Dialog);
            }
        }
        "Page.javascriptDialogClosed" => {
            ps.act.dialog = None;
            ps.act.last_closed = Some(json!({ "result": p["result"], "user_input": p["userInput"] }));
        }
        _ => {}
    }
}

fn dialog_now(page: &PageCtx) -> Option<Value> {
    page.with_state(|ps| ps.act.dialog.clone()).flatten()
}

/// Açık iletişim kutusu varsa hemen hata verir (sayfa kilitli olduğundan diğer komutlar cevap vermezdi).
pub fn guard_dialog(page: &PageCtx) -> BResult<()> {
    match dialog_now(page) {
        None => Ok(()),
        Some(d) => Err(BrowserError::new(
            "dialog_open",
            format!(
                "Sayfada iletişim kutusu açık ({}: \"{}\"). Önce browser.dialog komutuyla accept ya da dismiss uygula.",
                d["type"].as_str().unwrap_or(""),
                d["message"].as_str().unwrap_or("")
            ),
        )),
    }
}

fn dialog_result(what: &str, d: Value) -> Value {
    let text = format!(
        "{what}. İletişim kutusu açıldı ({}: \"{}\"). browser.dialog ile kabul et ya da kapat.",
        d["type"].as_str().unwrap_or(""),
        d["message"].as_str().unwrap_or("")
    );
    json!({ "dialog_opened": true, "dialog": d, "text": text })
}

pub enum Raced {
    Reply(Value),
    Dialog(Value),
}

static WATCH_ID: AtomicU64 = AtomicU64::new(1);

/// CDP çağrısını gönderir; cevap ya da iletişim kutusu açılışından hangisi önce gelirse onunla döner.
fn call_race(page: &PageCtx, method: &str, params: Value, timeout: Duration) -> BResult<Raced> {
    if let Some(d) = dialog_now(page) {
        return Ok(Raced::Dialog(d));
    }
    let pending = page.cdp.send(Some(&page.session), method, params).map_err(|e| e.into_browser(method))?;
    let (tx, rx) = channel::<Msg>();
    let id = WATCH_ID.fetch_add(1, Ordering::SeqCst);
    let watcher = tx.clone();
    let existing = page
        .with_state(|ps| match &ps.act.dialog {
            Some(d) => Some(d.clone()),
            None => {
                ps.act.watchers.push((id, watcher));
                None
            }
        })
        .flatten();
    if let Some(d) = existing {
        return Ok(Raced::Dialog(d));
    }
    std::thread::spawn(move || {
        let r = pending.wait(timeout);
        let _ = tx.send(Msg::Reply(r));
    });
    let got = rx.recv_timeout(timeout + Duration::from_secs(2));
    page.with_state(|ps| ps.act.watchers.retain(|(i, _)| *i != id));
    match got {
        Ok(Msg::Reply(Ok(v))) => Ok(Raced::Reply(v)),
        Ok(Msg::Reply(Err(e))) => Err(e.into_browser(method)),
        Ok(Msg::Dialog) => Ok(Raced::Dialog(dialog_now(page).unwrap_or(Value::Null))),
        Err(_) => Err(BrowserError::new("timeout", format!("{method}: süre doldu."))),
    }
}

/// `Raced::Dialog` olursa çağıran komutu `dialog_result` ile bitirir.
macro_rules! race {
    ($e:expr, $what:expr) => {
        match $e? {
            Raced::Reply(v) => v,
            Raced::Dialog(d) => return Ok(dialog_result($what, d)),
        }
    };
}

/// Yardımcı işlevlerde (`BResult<Raced>` dönenler) iletişim kutusunu yukarı taşır.
macro_rules! until_dialog {
    ($e:expr) => {
        if let Raced::Dialog(d) = $e? {
            return Ok(Raced::Dialog(d));
        }
    };
}

/// Komut boyunca açılan nesne tutamaçlarını bırakır (bekleme yok: iletişim kutusu açıksa takılmasın).
struct Group<'a>(&'a PageCtx);
impl Drop for Group<'_> {
    fn drop(&mut self) {
        let _ = self.0.cdp.send(Some(&self.0.session), "Runtime.releaseObjectGroup", json!({ "objectGroup": GROUP }));
    }
}

fn prep(page: &PageCtx) {
    let need = page
        .with_state(|ps| {
            let n = !ps.act.prepared;
            ps.act.prepared = true;
            n
        })
        .unwrap_or(false);
    if need {
        let _ = page.call("Emulation.setFocusEmulationEnabled", json!({ "enabled": true }));
    }
}

fn eval_err(d: &Value) -> BrowserError {
    let desc = d["exception"]["description"].as_str().or_else(|| d["exception"]["value"].as_str()).or_else(|| d["text"].as_str()).unwrap_or("bilinmiyor");
    let first = desc.lines().next().unwrap_or(desc);
    let where_ = match (d["lineNumber"].as_i64(), d["columnNumber"].as_i64()) {
        (Some(l), Some(c)) => format!(" (satır {}, sütun {})", l + 1, c + 1),
        _ => String::new(),
    };
    BrowserError::new("eval_error", format!("Sayfadaki betik hata verdi: {first}{where_}"))
}

/// `Runtime.callFunctionOn`: değer olarak döner; hata `eval_error`.
fn call_fn(page: &PageCtx, obj: &str, func: &str, args: Vec<Value>, await_promise: bool) -> BResult<Raced> {
    let arguments: Vec<Value> = args.into_iter().map(|a| json!({ "value": a })).collect();
    let params = json!({ "objectId": obj, "functionDeclaration": func, "arguments": arguments, "returnByValue": true, "awaitPromise": await_promise, "userGesture": true });
    match call_race(page, "Runtime.callFunctionOn", params, CALL_TIMEOUT)? {
        Raced::Reply(v) => match v.get("exceptionDetails") {
            Some(d) => Err(eval_err(d)),
            None => Ok(Raced::Reply(v["result"].clone())),
        },
        d => Ok(d),
    }
}

// ---------------------------------------------------------------- hedef çözümleme (görünürlük koşulsuz)

fn ref_backend(page: &PageCtx, r: &str) -> BResult<i64> {
    let cur = page.nav_gen();
    page.with_state(|ps| ps.snap.as_ref().filter(|sn| sn.nav_gen == cur).and_then(|sn| sn.refs.get(r).map(|e| e.backend))).flatten().ok_or_else(BrowserError::stale_ref)
}

/// `ref` ya da `selector` ile öğenin nesne tutamacını (`objectId`) verir.
fn node_obj(page: &PageCtx, p: &Value) -> BResult<String> {
    if let Some(r) = s(p, "ref") {
        let backend = ref_backend(page, r)?;
        let res = page.call("DOM.resolveNode", json!({ "backendNodeId": backend, "objectGroup": GROUP }));
        return match res {
            Ok(v) => v["object"]["objectId"].as_str().map(|x| x.to_string()).ok_or_else(BrowserError::stale_ref),
            Err(e) if e.code == "cdp_error" => Err(BrowserError::stale_ref()),
            Err(e) => Err(e),
        };
    }
    if let Some(sel) = s(p, "selector") {
        let sel_js = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".into());
        let r = page.call("Runtime.evaluate", json!({ "expression": format!("{DEEP_QUERY}({sel_js})"), "returnByValue": false, "objectGroup": GROUP }))?;
        if r.get("exceptionDetails").is_some() {
            return Err(BrowserError::bad_params(format!("Geçersiz CSS seçici: {sel}")));
        }
        return r["result"]["objectId"].as_str().map(|x| x.to_string()).ok_or_else(|| BrowserError::not_found(format!("Seçiciye uyan öğe yok: {sel}")));
    }
    Err(BrowserError::bad_params("Hedef gerekli: ref ya da selector ver."))
}

fn has_node_target(p: &Value) -> bool {
    s(p, "ref").is_some() || s(p, "selector").is_some()
}

fn has_point(p: &Value) -> bool {
    p.get("x").and_then(|v| v.as_f64()).is_some() && p.get("y").and_then(|v| v.as_f64()).is_some()
}

fn describe(page: &PageCtx, p: &Value, t: &Target) -> String {
    if s(p, "ref").is_some() {
        if let Some(b) = t.backend_node_id {
            if let Some(line) = page.with_state(|ps| ps.snap.as_ref().and_then(|sn| sn.items.get(&b).map(|x| x.2.trim().to_string()))).flatten() {
                return line;
            }
        }
        return s(p, "ref").unwrap_or("").to_string();
    }
    if let Some(sel) = s(p, "selector") {
        return format!("seçici {sel}");
    }
    format!("({:.0}, {:.0}) noktası", t.x, t.y)
}

fn page_url(page: &PageCtx) -> Value {
    page.call("Runtime.evaluate", json!({ "expression": "JSON.stringify({url: location.href, title: document.title})", "returnByValue": true }))
        .ok()
        .and_then(|r| r["result"]["value"].as_str().and_then(|x| serde_json::from_str::<Value>(x).ok()))
        .unwrap_or(Value::Null)
}

fn timeout_of(p: &Value, default_ms: u64) -> Duration {
    Duration::from_millis(p.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(default_ms))
}

fn merge(base: &mut Value, extra: Option<Value>) {
    if let (Some(Value::Object(e)), Some(b)) = (extra, base.as_object_mut()) {
        for (k, v) in e {
            b.insert(k, v);
        }
    }
}

/// Eylemden (işaret `mark`) sonra ana çerçeve gezindiyse yükleme olayını bekler ve gezinme bilgisini verir.
fn nav_after(page: &PageCtx, mark: u64, p: &Value, expect: bool) -> Option<Value> {
    let candidate = |e: &CdpEvent| {
        matches!(e.method.as_str(), "Page.frameRequestedNavigation" | "Page.frameStartedNavigating" | "Page.navigatedWithinDocument")
            || (e.method == "Page.frameNavigated" && e.params["frame"].get("parentId").is_none())
    };
    let scan = || -> Vec<CdpEvent> { page.cdp.events_since(mark).into_iter().filter(|e| e.session.as_deref() == Some(page.session.as_str())).collect() };
    let mut evs = scan();
    if !evs.iter().any(candidate) {
        if expect {
            // Bağlantı ya da gönderme düğmesi: gezinme isteği olay olarak biraz sonra gelebilir (olayla beklenir).
            let _ = page.wait_event(mark, Duration::from_millis(400), |e| candidate(e));
        } else {
            // Gezinme isteği eylem cevabından sonra gelebilir: sayfaya bir gidiş-dönüş sırayı oturtur.
            let _ = page.call("Runtime.evaluate", json!({ "expression": "0", "returnByValue": true }));
        }
        evs = scan();
    }
    if !evs.iter().any(candidate) {
        return None;
    }
    let main = page.call("Page.getFrameTree", json!({})).ok().and_then(|r| r["frameTree"]["frame"]["id"].as_str().map(|x| x.to_string()));
    let is_main = |e: &CdpEvent| match e.method.as_str() {
        "Page.frameNavigated" => e.params["frame"].get("parentId").is_none(),
        _ => e.params["frameId"].as_str().map(|f| Some(f) == main.as_deref()).unwrap_or(false),
    };
    if !evs.iter().any(|e| candidate(e) && is_main(e)) {
        return None;
    }
    let wait = s(p, "wait").unwrap_or("load");
    let want_dom = wait == "domcontent";
    let pending = if wait != "none" {
        page.wait_event(mark, timeout_of(p, 15_000), |e| match e.method.as_str() {
            "Page.loadEventFired" => true,
            "Page.domContentEventFired" => want_dom,
            "Page.navigatedWithinDocument" => is_main(e),
            "Page.javascriptDialogOpening" => true,
            _ => false,
        })
        .is_err()
    } else {
        true
    };
    if let Some(d) = dialog_now(page) {
        return Some(json!({ "navigated": true, "load_pending": true, "dialog_opened": true, "dialog": d }));
    }
    let info = if pending && wait == "none" { Value::Null } else { page_url(page) };
    Some(json!({ "navigated": true, "load_pending": pending, "url": info["url"], "title": info["title"] }))
}


/// Sonuç metnine gezinme/iletişim kutusu bilgisini ekler ve alanları birleştirir.
fn with_nav(mut out: Value, nav: Option<Value>) -> Value {
    let base = out["text"].as_str().unwrap_or("").to_string();
    if let Some(n) = &nav {
        if n["dialog_opened"] == json!(true) {
            out["text"] = json!(format!("{base}. Sayfa gezinirken iletişim kutusu açıldı ({}: \"{}\"). browser.dialog ile kabul et ya da kapat", n["dialog"]["type"].as_str().unwrap_or(""), n["dialog"]["message"].as_str().unwrap_or("")));
        } else {
            out["text"] = json!(format!("{base}. Sayfa gezindi: {}", n["url"].as_str().unwrap_or("(yükleniyor)")));
        }
    }
    merge(&mut out, nav);
    out
}

/// Noktadaki öğe gezinmeye yol açacak mı (bağlantı ya da form gönderme düğmesi)?
fn probe_click_nav(page: &PageCtx, x: f64, y: f64) -> bool {
    let expr = format!(
        "(function(x,y){{var e=document.elementFromPoint(x,y); if(!e||!e.closest) return false; var a=e.closest('a[href]'); \
         if(a){{var h=a.getAttribute('href')||''; return h.indexOf('javascript:')!==0 && !(a.target && a.target!=='_self');}} \
         var b=e.closest('button,input'); return !!(b && b.form && (b.type==='submit' || b.type==='image'));}})({x}, {y})"
    );
    page.call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true })).ok().and_then(|r| r["result"]["value"].as_bool()).unwrap_or(false)
}

/// Odaktaki öğede Enter bir form göndermesine ya da bağlantıya gidecek mi?
fn probe_enter_nav(page: &PageCtx) -> bool {
    let expr = "(function(){var a=document.activeElement; return !!(a && a.closest && (a.closest('a[href]') || (a.form && a.tagName!=='TEXTAREA')));})()";
    page.call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true })).ok().and_then(|r| r["result"]["value"].as_bool()).unwrap_or(false)
}

// ---------------------------------------------------------------- fare

fn mods_of(p: &Value) -> BResult<i64> {
    let names: Vec<String> = match p.get("modifiers") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(|x| x.to_string())).collect(),
        Some(Value::String(x)) => x.split(|c: char| c == '+' || c == ',' || c == '|' || c.is_whitespace()).filter(|t| !t.is_empty()).map(|t| t.to_string()).collect(),
        Some(_) => return Err(BrowserError::bad_params("modifiers dizi ya da metin olmalı (Alt, Control, Meta, Shift).")),
    };
    let mut m = 0;
    for n in names {
        m |= mod_bit(&n).ok_or_else(|| BrowserError::bad_params(format!("Bilinmeyen değiştirici tuş: {n}. Alt, Control, Meta ya da Shift kullan.")))?;
    }
    Ok(m)
}

fn mod_bit(n: &str) -> Option<i64> {
    match n.to_lowercase().as_str() {
        "alt" | "option" => Some(1),
        "control" | "ctrl" => Some(2),
        "meta" | "cmd" | "command" | "win" => Some(4),
        "shift" => Some(8),
        _ => None,
    }
}

fn mouse_params(typ: &str, x: f64, y: f64, button: &str, buttons: i64, clicks: i64, mods: i64) -> Value {
    json!({ "type": typ, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": clicks, "modifiers": mods, "pointerType": "mouse" })
}

fn mouse(page: &PageCtx, typ: &str, x: f64, y: f64, button: &str, buttons: i64, clicks: i64, mods: i64) -> BResult<Raced> {
    call_race(page, "Input.dispatchMouseEvent", mouse_params(typ, x, y, button, buttons, clicks, mods), CALL_TIMEOUT)
}

fn click_sequence(page: &PageCtx, x: f64, y: f64, button: &str, count: i64, mods: i64) -> BResult<Raced> {
    let mask = match button {
        "left" => 1,
        "right" => 2,
        "middle" => 4,
        _ => 0,
    };
    until_dialog!(mouse(page, "mouseMoved", x, y, "none", 0, 0, mods));
    for n in 1..=count {
        if let Raced::Dialog(d) = mouse(page, "mousePressed", x, y, button, mask, n, mods)? {
            // Basılı kalan düğmeyi bırak (cevap beklenmez; kutu kapanınca işlenir).
            let _ = page.cdp.send(Some(&page.session), "Input.dispatchMouseEvent", mouse_params("mouseReleased", x, y, button, 0, n, mods));
            return Ok(Raced::Dialog(d));
        }
        until_dialog!(mouse(page, "mouseReleased", x, y, button, 0, n, mods));
    }
    Ok(Raced::Reply(Value::Null))
}

pub fn click(page: &PageCtx, p: &Value) -> BResult<Value> {
    let button = s(p, "button").unwrap_or("left");
    if !matches!(button, "left" | "right" | "middle") {
        return Err(BrowserError::bad_params(format!("button left, right ya da middle olmalı; verilen: {button}")));
    }
    let double = p.get("double").and_then(|v| v.as_bool()).unwrap_or(false);
    let mods = mods_of(p)?;
    let t = resolve_target(page, p)?;
    prep(page);
    let what = format!("{}{}tıklama", if double { "Çift " } else { "" }, if button == "left" { "".to_string() } else { format!("{button} ") });
    let desc = describe(page, p, &t);
    let expect = probe_click_nav(page, t.x, t.y);
    let mark = page.mark();
    race!(click_sequence(page, t.x, t.y, button, if double { 2 } else { 1 }, mods), &format!("{what} yapıldı: {desc}"));
    let out = json!({ "text": format!("{what} yapıldı: {desc}"), "x": t.x, "y": t.y, "source": t.source });
    Ok(with_nav(out, nav_after(page, mark, p, expect)))
}

pub fn hover(page: &PageCtx, p: &Value) -> BResult<Value> {
    let mods = mods_of(p)?;
    let t = resolve_target(page, p)?;
    prep(page);
    let desc = describe(page, p, &t);
    race!(mouse(page, "mouseMoved", t.x, t.y, "none", 0, 0, mods), &format!("Fare üzerine getirilirken ({desc})"));
    Ok(json!({ "text": format!("Fare şunun üzerine getirildi: {desc}"), "x": t.x, "y": t.y, "source": t.source }))
}

// ---------------------------------------------------------------- klavye

struct KeyDef {
    key: String,
    code: String,
    vk: i64,
    text: Option<String>,
}

fn key_def(name: &str, shift: bool) -> Option<KeyDef> {
    let named = |k: &str, c: &str, vk: i64, t: Option<&str>| Some(KeyDef { key: k.into(), code: c.into(), vk, text: t.map(|x| x.to_string()) });
    let lower = name.to_lowercase();
    match lower.as_str() {
        "enter" | "return" => return named("Enter", "Enter", 13, Some("\r")),
        "tab" => return named("Tab", "Tab", 9, None),
        "escape" | "esc" => return named("Escape", "Escape", 27, None),
        "backspace" => return named("Backspace", "Backspace", 8, None),
        "delete" | "del" => return named("Delete", "Delete", 46, None),
        "insert" => return named("Insert", "Insert", 45, None),
        "home" => return named("Home", "Home", 36, None),
        "end" => return named("End", "End", 35, None),
        "pageup" => return named("PageUp", "PageUp", 33, None),
        "pagedown" => return named("PageDown", "PageDown", 34, None),
        "arrowleft" | "left" => return named("ArrowLeft", "ArrowLeft", 37, None),
        "arrowup" | "up" => return named("ArrowUp", "ArrowUp", 38, None),
        "arrowright" | "right" => return named("ArrowRight", "ArrowRight", 39, None),
        "arrowdown" | "down" => return named("ArrowDown", "ArrowDown", 40, None),
        "space" | " " => return named(" ", "Space", 32, Some(" ")),
        "control" | "ctrl" => return named("Control", "ControlLeft", 17, None),
        "shift" => return named("Shift", "ShiftLeft", 16, None),
        "alt" | "option" => return named("Alt", "AltLeft", 18, None),
        "meta" | "cmd" | "command" | "win" => return named("Meta", "MetaLeft", 91, None),
        _ => {}
    }
    if let Some(n) = lower.strip_prefix('f').and_then(|r| r.parse::<i64>().ok()) {
        if (1..=12).contains(&n) {
            return Some(KeyDef { key: format!("F{n}"), code: format!("F{n}"), vk: 111 + n, text: None });
        }
    }
    let mut it = name.chars();
    let c = it.next()?;
    if it.next().is_some() {
        return None;
    }
    if c.is_ascii_alphabetic() {
        let k = if shift { c.to_ascii_uppercase() } else { c };
        return Some(KeyDef { key: k.to_string(), code: format!("Key{}", c.to_ascii_uppercase()), vk: c.to_ascii_uppercase() as i64, text: Some(k.to_string()) });
    }
    if c.is_ascii_digit() {
        return Some(KeyDef { key: c.to_string(), code: format!("Digit{c}"), vk: c as i64, text: Some(c.to_string()) });
    }
    Some(KeyDef { key: c.to_string(), code: String::new(), vk: if c.is_ascii() { c as i64 } else { 0 }, text: Some(c.to_string()) })
}

fn split_keys(spec: &str) -> Vec<String> {
    if spec == "+" {
        return vec!["+".into()];
    }
    if let Some(head) = spec.strip_suffix("++") {
        let mut v: Vec<String> = head.split('+').filter(|x| !x.is_empty()).map(|x| x.to_string()).collect();
        v.push("+".into());
        return v;
    }
    spec.split('+').filter(|x| !x.is_empty()).map(|x| x.to_string()).collect()
}

fn key_event(typ: &str, d: &KeyDef, mods: i64, text: Option<&str>, commands: &[&str]) -> Value {
    let mut ev = json!({ "type": typ, "modifiers": mods, "key": d.key, "code": d.code, "windowsVirtualKeyCode": d.vk, "nativeVirtualKeyCode": d.vk });
    if let Some(t) = text {
        ev["text"] = json!(t);
        ev["unmodifiedText"] = json!(t);
    }
    if !commands.is_empty() {
        ev["commands"] = json!(commands);
    }
    ev
}

fn key_call(page: &PageCtx, ev: Value) -> BResult<Raced> {
    call_race(page, "Input.dispatchKeyEvent", ev, CALL_TIMEOUT)
}

/// `Control+a`, `Shift+Tab`, `Enter` gibi bir tuş ya da tuş birleşimini basıp bırakır.
fn press(page: &PageCtx, spec: &str) -> BResult<Raced> {
    let tokens = split_keys(spec);
    let Some((last, mods_tok)) = tokens.split_last() else {
        return Err(BrowserError::bad_params("key boş olamaz. Örnek: Enter, Tab, Control+a."));
    };
    let mut mask = 0;
    let mut downs: Vec<(KeyDef, i64)> = Vec::new();
    for m in mods_tok {
        let bit = mod_bit(m).ok_or_else(|| BrowserError::bad_params(format!("Bilinmeyen değiştirici tuş: {m} ({spec}). Alt, Control, Meta ya da Shift kullan.")))?;
        mask |= bit;
        let d = key_def(m, false).ok_or_else(|| BrowserError::bad_params(format!("Bilinmeyen tuş: {m}")))?;
        until_dialog!(key_call(page, key_event("rawKeyDown", &d, mask, None, &[])));
        downs.push((d, mask));
    }
    let d = key_def(last, mask & 8 != 0).ok_or_else(|| BrowserError::bad_params(format!("Bilinmeyen tuş: {last}. Örnek: Enter, Tab, Escape, ArrowDown, Control+a, F5, ya da tek karakter.")))?;
    let chord = mask & 7 != 0;
    let text = if chord { None } else { d.text.clone() };
    let mut commands: Vec<&str> = Vec::new();
    if mask & 6 != 0 && mask & 1 == 0 {
        match last.to_lowercase().as_str() {
            "a" => commands.push("selectAll"),
            "c" => commands.push("copy"),
            "v" => commands.push("paste"),
            "x" => commands.push("cut"),
            "z" => commands.push(if mask & 8 != 0 { "redo" } else { "undo" }),
            "y" => commands.push("redo"),
            _ => {}
        }
    }
    let typ = if text.is_some() { "keyDown" } else { "rawKeyDown" };
    until_dialog!(key_call(page, key_event(typ, &d, mask, text.as_deref(), &commands)));
    until_dialog!(key_call(page, key_event("keyUp", &d, mask, None, &[])));
    for (md, m) in downs.iter().rev() {
        let rest = *m & !mod_bit(&md.key).unwrap_or(0);
        until_dialog!(key_call(page, key_event("keyUp", md, rest, None, &[])));
    }
    Ok(Raced::Reply(Value::Null))
}

const FOCUS_JS: &str = r#"function(){
  try { this.scrollIntoView({block:'center', inline:'nearest'}); } catch (_) {}
  this.focus();
  var t = (this.tagName || '').toUpperCase(), ty = (this.type || '').toLowerCase();
  var bad = ['checkbox','radio','button','submit','reset','file','image','color','range','hidden'];
  var editable = !!(this.isContentEditable || t === 'TEXTAREA' || (t === 'INPUT' && bad.indexOf(ty) < 0));
  var root = this.getRootNode ? this.getRootNode() : this.ownerDocument;
  return { tag: t, type: ty, editable: editable, focused: (root && root.activeElement === this) || this.ownerDocument.activeElement === this };
}"#;

/// Hedefe odaklanır (ref/selector: `focus()`; koordinat: tıklama). Öğenin yazmaya uygunluğunu döner.
fn focus_target(page: &PageCtx, p: &Value, what: &str) -> BResult<Result<Option<Value>, Value>> {
    if has_node_target(p) {
        let obj = node_obj(page, p)?;
        let r = match call_fn(page, &obj, FOCUS_JS, vec![], false)? {
            Raced::Reply(r) => r,
            Raced::Dialog(d) => return Ok(Err(dialog_result(what, d))),
        };
        return Ok(Ok(Some(r["value"].clone())));
    }
    if has_point(p) {
        let (x, y) = (p["x"].as_f64().unwrap_or(0.0), p["y"].as_f64().unwrap_or(0.0));
        if let Raced::Dialog(d) = click_sequence(page, x, y, "left", 1, 0)? {
            return Ok(Err(dialog_result(what, d)));
        }
        return Ok(Ok(None));
    }
    Ok(Ok(None))
}

pub fn type_text(page: &PageCtx, p: &Value) -> BResult<Value> {
    let text = p.get("text").and_then(|v| v.as_str()).unwrap_or("");
    let clear = p.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
    let submit = p.get("submit").and_then(|v| v.as_bool()).unwrap_or(false);
    let mode = s(p, "mode").unwrap_or("insert");
    if !matches!(mode, "insert" | "keys") {
        return Err(BrowserError::bad_params(format!("mode insert ya da keys olmalı; verilen: {mode}")));
    }
    if p.get("text").is_none() && !clear && !submit {
        return Err(BrowserError::bad_params("text gerekli (silmek için clear: true, göndermek için submit: true)."));
    }
    prep(page);
    let _g = Group(page);
    let what = "Yazılırken";
    if has_node_target(p) || has_point(p) {
        match focus_target(page, p, what)? {
            Err(done) => return Ok(done),
            Ok(Some(info)) => {
                if info["editable"] != json!(true) {
                    return Err(BrowserError::bad_params(format!(
                        "Öğe metin girişine uygun değil ({} {}). Metin kutusu, metin alanı ya da düzenlenebilir öğe seç.",
                        info["tag"].as_str().unwrap_or(""),
                        info["type"].as_str().unwrap_or("")
                    )));
                }
            }
            Ok(None) => {}
        }
    }
    if clear {
        race!(press(page, "Control+a"), "Alan temizlenirken");
        race!(press(page, "Backspace"), "Alan temizlenirken");
    }
    if !text.is_empty() {
        if mode == "insert" {
            race!(call_race(page, "Input.insertText", json!({ "text": text }), CALL_TIMEOUT), what);
        } else {
            for ch in text.chars() {
                let one = ch.to_string();
                match ch {
                    '\n' => {
                        race!(press(page, "Enter"), what);
                    }
                    '\t' => {
                        race!(press(page, "Tab"), what);
                    }
                    _ => {
                        let d = key_def(&one, false).unwrap_or(KeyDef { key: one.clone(), code: String::new(), vk: 0, text: Some(one.clone()) });
                        race!(key_call(page, key_event("keyDown", &d, 0, Some(&one), &[])), what);
                        race!(key_call(page, key_event("keyUp", &d, 0, None, &[])), what);
                    }
                }
            }
        }
    }
    let mut out = json!({ "text": format!("{} karakter yazıldı{}", text.chars().count(), if clear { " (önce alan temizlendi)" } else { "" }), "typed": text.chars().count() });
    if submit {
        let expect = probe_enter_nav(page);
        let mark = page.mark();
        race!(press(page, "Enter"), "Gönderilirken");
        out["text"] = json!(format!("{}; Enter basıldı", out["text"].as_str().unwrap_or("")));
        out = with_nav(out, nav_after(page, mark, p, expect));
    }
    Ok(out)
}

pub fn key(page: &PageCtx, p: &Value) -> BResult<Value> {
    let spec = s(p, "key").ok_or_else(|| BrowserError::bad_params("key gerekli. Örnek: Enter, Tab, Escape, ArrowDown, Control+a."))?;
    let times = p.get("times").and_then(|v| v.as_u64()).unwrap_or(1).clamp(1, 200);
    prep(page);
    let _g = Group(page);
    if has_node_target(p) || has_point(p) {
        if let Err(done) = focus_target(page, p, "Tuş basılırken")? {
            return Ok(done);
        }
    }
    let expect = spec.eq_ignore_ascii_case("enter") && probe_enter_nav(page);
    let mark = page.mark();
    for _ in 0..times {
        race!(press(page, spec), &format!("{spec} basılırken"));
    }
    let out = json!({ "text": if times > 1 { format!("{spec} {times} kez basıldı") } else { format!("{spec} basıldı") } });
    Ok(with_nav(out, nav_after(page, mark, p, expect)))
}

// ---------------------------------------------------------------- fill / select / upload

const FILL_JS: &str = r#"function(v){
  var el = this, tag = (el.tagName || '').toUpperCase(), w = el.ownerDocument.defaultView || window;
  var type = (el.type || '').toLowerCase();
  function ev(name, ctor) { el.dispatchEvent(ctor ? new ctor(name, {bubbles: true, composed: true}) : new Event(name, {bubbles: true, composed: true})); }
  function setNative(val) {
    var p = Object.getPrototypeOf(el), d = null;
    while (p && !(d = Object.getOwnPropertyDescriptor(p, 'value'))) p = Object.getPrototypeOf(p);
    if (d && d.set) d.set.call(el, val); else el.value = val;
  }
  if (el.disabled) return {ok: false, code: 'bad_params', msg: 'Alan devre dışı.'};
  if (tag === 'INPUT' && type === 'file') return {ok: false, code: 'bad_params', msg: 'Dosya alanı browser.upload ile doldurulur.'};
  if (tag === 'SELECT') {
    var want = Array.isArray(v) ? v.map(String) : [String(v)], got = [], opts = Array.prototype.slice.call(el.options);
    if (!el.multiple && want.length > 1) return {ok: false, code: 'bad_params', msg: 'Seçim kutusu çoklu değil; tek değer ver.'};
    opts.forEach(function (o) { o.selected = false; });
    for (var i = 0; i < want.length; i++) {
      var o = opts.find(function (x) { return x.value === want[i]; }) || opts.find(function (x) { return x.label.trim() === want[i].trim(); });
      if (!o) return {ok: false, code: 'not_found', msg: 'Seçenek yok: ' + want[i] + '. Seçenekler: ' + opts.slice(0, 20).map(function (x) { return x.label; }).join(', ')};
      o.selected = true; got.push(o.label);
    }
    ev('input', w.Event); ev('change', w.Event);
    return {ok: true, kind: 'select', value: got};
  }
  if (tag === 'INPUT' && (type === 'checkbox' || type === 'radio')) {
    var on = v === true || v === 1 || (typeof v === 'string' && ['true', 'on', '1', 'yes', 'evet', 'checked'].indexOf(v.toLowerCase()) >= 0);
    if (el.checked !== on) {
      if (type === 'radio' && !on) return {ok: false, code: 'bad_params', msg: 'Radyo düğmesi kapatılamaz; grupta başka bir düğmeyi seç.'};
      el.click();
    }
    if (el.checked !== on) return {ok: false, code: 'cdp_error', msg: 'Onay durumu değişmedi.'};
    return {ok: true, kind: type, value: el.checked};
  }
  if (tag === 'INPUT' || tag === 'TEXTAREA') {
    if (el.readOnly) return {ok: false, code: 'bad_params', msg: 'Alan salt okunur.'};
    setNative(v === null || v === undefined ? '' : String(v));
    ev('input', w.InputEvent || w.Event); ev('change', w.Event);
    return {ok: true, kind: tag === 'TEXTAREA' ? 'textarea' : (type || 'text'), length: String(el.value).length};
  }
  if (el.isContentEditable) {
    el.focus(); el.textContent = String(v);
    ev('input', w.InputEvent || w.Event);
    return {ok: true, kind: 'contenteditable', length: String(v).length};
  }
  return {ok: false, code: 'bad_params', msg: 'Öğe doldurulamaz (' + tag.toLowerCase() + ').'};
}"#;

fn field_label(f: &Value) -> String {
    if let Some(r) = s(f, "ref") {
        return format!("ref {r}");
    }
    if let Some(sel) = s(f, "selector") {
        return format!("seçici {sel}");
    }
    "hedefsiz".into()
}

pub fn fill(page: &PageCtx, p: &Value) -> BResult<Value> {
    let fields = p.get("fields").and_then(|v| v.as_array()).filter(|a| !a.is_empty()).ok_or_else(|| BrowserError::bad_params("fields gerekli: [{ref ya da selector, value}, ...]."))?;
    let _g = Group(page);
    let mut done: Vec<Value> = Vec::new();
    for (i, f) in fields.iter().enumerate() {
        let fail = |code: &str, msg: &str, filled: usize| BrowserError::new(code, format!("fields[{i}] ({}): {} {filled} alan dolduruldu.", field_label(f), if msg.ends_with('.') { msg.to_string() } else { format!("{msg}.") }));
        let value = f.get("value").cloned().ok_or_else(|| fail("bad_params", "value gerekli", done.len()))?;
        let obj = node_obj(page, f).map_err(|e| fail(&e.code, &e.message, done.len()))?;
        let r = match call_fn(page, &obj, FILL_JS, vec![value], false).map_err(|e| fail(&e.code, &e.message, done.len()))? {
            Raced::Reply(r) => r,
            Raced::Dialog(d) => return Ok(dialog_result(&format!("{} alan dolduruldu, alan {i} doldurulurken", done.len()), d)),
        };
        let v = &r["value"];
        if v["ok"] != json!(true) {
            return Err(fail(v["code"].as_str().unwrap_or("cdp_error"), v["msg"].as_str().unwrap_or("Alan doldurulamadı."), done.len()));
        }
        let mut item = json!({ "index": i, "kind": v["kind"] });
        if !v["value"].is_null() && v["kind"] != json!("password") {
            item["value"] = v["value"].clone();
        }
        done.push(item);
    }
    Ok(json!({ "text": format!("{} alan dolduruldu", done.len()), "count": done.len(), "filled": done }))
}

fn str_list(p: &Value, k: &str) -> Vec<String> {
    match p.get(k) {
        Some(Value::Array(a)) => a.iter().map(|v| v.as_str().map(|x| x.to_string()).unwrap_or_else(|| v.to_string())).collect(),
        Some(Value::String(x)) => vec![x.clone()],
        Some(Value::Number(n)) => vec![n.to_string()],
        _ => vec![],
    }
}

const SELECT_JS: &str = r#"function(values, labels){
  if ((this.tagName || '').toUpperCase() !== 'SELECT') return {ok: false, code: 'bad_params', msg: 'Öğe bir seçim kutusu (select) değil: ' + (this.tagName || '').toLowerCase() + '.'};
  var el = this, opts = Array.prototype.slice.call(el.options), picked = [];
  if (el.disabled) return {ok: false, code: 'bad_params', msg: 'Seçim kutusu devre dışı.'};
  if (!el.multiple && values.length + labels.length > 1) return {ok: false, code: 'bad_params', msg: 'Seçim kutusu çoklu değil; tek değer ver.'};
  for (var i = 0; i < values.length; i++) {
    var o = opts.find(function (x) { return x.value === values[i]; });
    if (!o) return {ok: false, code: 'not_found', msg: 'Değeri ' + values[i] + ' olan seçenek yok. Seçenekler: ' + opts.slice(0, 20).map(function (x) { return x.value + '=' + x.label; }).join(', ')};
    picked.push(o);
  }
  for (var j = 0; j < labels.length; j++) {
    var o2 = opts.find(function (x) { return x.label.trim() === labels[j].trim(); });
    if (!o2) return {ok: false, code: 'not_found', msg: 'Etiketi ' + labels[j] + ' olan seçenek yok. Seçenekler: ' + opts.slice(0, 20).map(function (x) { return x.label; }).join(', ')};
    picked.push(o2);
  }
  opts.forEach(function (o) { o.selected = false; });
  picked.forEach(function (o) { o.selected = true; });
  var w = el.ownerDocument.defaultView || window;
  el.dispatchEvent(new w.Event('input', {bubbles: true, composed: true}));
  el.dispatchEvent(new w.Event('change', {bubbles: true}));
  return {ok: true, values: picked.map(function (o) { return o.value; }), labels: picked.map(function (o) { return o.label; })};
}"#;

pub fn select(page: &PageCtx, p: &Value) -> BResult<Value> {
    let values = str_list(p, "values");
    let values = if values.is_empty() { str_list(p, "value") } else { values };
    let labels = str_list(p, "labels");
    let labels = if labels.is_empty() { str_list(p, "label") } else { labels };
    if values.is_empty() && labels.is_empty() {
        return Err(BrowserError::bad_params("values ya da labels gerekli."));
    }
    let _g = Group(page);
    let obj = node_obj(page, p)?;
    let r = race!(call_fn(page, &obj, SELECT_JS, vec![json!(values), json!(labels)], false), "Seçim yapılırken");
    let v = &r["value"];
    if v["ok"] != json!(true) {
        return Err(BrowserError::new(v["code"].as_str().unwrap_or("cdp_error"), v["msg"].as_str().unwrap_or("Seçim yapılamadı.")));
    }
    let names: Vec<String> = v["labels"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|y| y.to_string())).collect()).unwrap_or_default();
    Ok(json!({ "text": format!("Seçildi: {}", names.join(", ")), "values": v["values"], "labels": v["labels"] }))
}

pub fn upload(page: &PageCtx, p: &Value) -> BResult<Value> {
    let mut paths = str_list(p, "paths");
    if paths.is_empty() {
        paths = str_list(p, "path");
    }
    if paths.is_empty() {
        return Err(BrowserError::bad_params("paths gerekli: yüklenecek dosyaların tam yolları."));
    }
    let mut abs: Vec<String> = Vec::new();
    for x in &paths {
        let md = std::fs::metadata(x).map_err(|_| BrowserError::not_found(format!("Dosya yok: {x}")))?;
        if !md.is_file() {
            return Err(BrowserError::bad_params(format!("Yol bir dosya değil: {x}")));
        }
        let c = std::fs::canonicalize(x).map_err(|_| BrowserError::not_found(format!("Dosya yok: {x}")))?;
        abs.push(c.display().to_string().trim_start_matches(r"\\?\").to_string());
    }
    let _g = Group(page);
    let obj = node_obj(page, p)?;
    let info = race!(
        call_fn(page, &obj, "function(){ return {file: this.tagName === 'INPUT' && this.type === 'file', multiple: !!this.multiple, tag: (this.tagName||'').toLowerCase(), type: this.type || ''}; }", vec![], false),
        "Yüklenirken"
    );
    let v = &info["value"];
    if v["file"] != json!(true) {
        return Err(BrowserError::bad_params(format!("Öğe bir dosya alanı değil ({} {}). input type=file öğesini seç.", v["tag"].as_str().unwrap_or(""), v["type"].as_str().unwrap_or(""))));
    }
    if abs.len() > 1 && v["multiple"] != json!(true) {
        return Err(BrowserError::bad_params("Dosya alanı tek dosya kabul eder; birden fazla yol verildi."));
    }
    page.call("DOM.setFileInputFiles", json!({ "files": abs, "objectId": obj }))?;
    let names: Vec<String> = abs.iter().map(|a| std::path::Path::new(a).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()).collect();
    Ok(json!({ "text": format!("Dosya yüklendi: {}", names.join(", ")), "count": abs.len(), "files": names }))
}

// ---------------------------------------------------------------- kaydırma

const SCROLL_JS: &str = r#"function(c){
  var el = this, d = el.ownerDocument || document, se = (el === d.documentElement || el === d.scrollingElement || el === d.body);
  var cur = function () { var x = se ? (d.defaultView.scrollX) : el.scrollLeft, y = se ? (d.defaultView.scrollY) : el.scrollTop; return [x, y]; };
  var maxX = se ? (d.documentElement.scrollWidth - d.documentElement.clientWidth) : (el.scrollWidth - el.clientWidth);
  var maxY = se ? (d.documentElement.scrollHeight - d.documentElement.clientHeight) : (el.scrollHeight - el.clientHeight);
  var pos = cur(), nx = pos[0], ny = pos[1];
  if (c.to === 'top') ny = 0; else if (c.to === 'bottom') ny = maxY; else if (c.to === 'left') nx = 0; else if (c.to === 'right') nx = maxX;
  else { nx += c.dx || 0; ny += c.dy || 0; }
  nx = Math.max(0, Math.min(maxX, nx)); ny = Math.max(0, Math.min(maxY, ny));
  if (se) d.defaultView.scrollTo({left: nx, top: ny, behavior: 'instant'}); else el.scrollTo({left: nx, top: ny, behavior: 'instant'});
  var after = cur();
  return {x: after[0], y: after[1], max_x: maxX, max_y: maxY, moved: after[0] !== pos[0] || after[1] !== pos[1]};
}"#;

pub fn scroll(page: &PageCtx, p: &Value) -> BResult<Value> {
    let _g = Group(page);
    let dx = p.get("dx").and_then(|v| v.as_f64());
    let dy = p.get("dy").and_then(|v| v.as_f64());
    let to = s(p, "to");
    if let Some(t) = to {
        if !matches!(t, "top" | "bottom" | "left" | "right") {
            return Err(BrowserError::bad_params(format!("to top, bottom, left ya da right olmalı; verilen: {t}")));
        }
    }
    let by_target = has_node_target(p);
    if by_target && dx.is_none() && dy.is_none() && to.is_none() {
        let obj = node_obj(page, p)?;
        race!(call_fn(page, &obj, "function(){ this.scrollIntoView({block:'center', inline:'center', behavior:'instant'}); return true; }", vec![], false), "Kaydırılırken");
        return Ok(json!({ "text": "Öğe görünür alana kaydırıldı" }));
    }
    if dx.is_none() && dy.is_none() && to.is_none() {
        return Err(BrowserError::bad_params("Kaydırma için dx/dy, to (top, bottom, left, right) ya da hedef (ref, selector) ver."));
    }
    let cfg = json!({ "dx": dx.unwrap_or(0.0), "dy": dy.unwrap_or(0.0), "to": to });
    let r = if by_target {
        let obj = node_obj(page, p)?;
        race!(call_fn(page, &obj, SCROLL_JS, vec![cfg], false), "Kaydırılırken")
    } else {
        let expr = format!("({SCROLL_JS}).call(document.scrollingElement || document.documentElement, {cfg})");
        let v = race!(call_race(page, "Runtime.evaluate", json!({ "expression": expr, "returnByValue": true }), CALL_TIMEOUT), "Kaydırılırken");
        if let Some(d) = v.get("exceptionDetails") {
            return Err(eval_err(d));
        }
        v["result"].clone()
    };
    let v = &r["value"];
    Ok(json!({
        "text": format!("Kaydırıldı: konum ({:.0}, {:.0}), en çok ({:.0}, {:.0}){}", v["x"].as_f64().unwrap_or(0.0), v["y"].as_f64().unwrap_or(0.0), v["max_x"].as_f64().unwrap_or(0.0), v["max_y"].as_f64().unwrap_or(0.0),
            if v["moved"] == json!(true) { "" } else { "; konum değişmedi (sınıra ulaşıldı)" }),
        "scroll": v,
    }))
}

// ---------------------------------------------------------------- sürükle-bırak

fn target_param(p: &Value, key: &str) -> BResult<Value> {
    match p.get(key) {
        Some(Value::Object(_)) => Ok(p[key].clone()),
        Some(Value::String(x)) if !x.is_empty() => {
            let is_ref = x.starts_with('e') && x.len() > 1 && x[1..].chars().all(|c| c.is_ascii_digit());
            Ok(if is_ref { json!({ "ref": x }) } else { json!({ "selector": x }) })
        }
        _ => Err(BrowserError::bad_params(format!("{key} gerekli: {{ref}}, {{selector}} ya da {{x, y}} nesnesi."))),
    }
}

pub fn drag(page: &PageCtx, p: &Value) -> BResult<Value> {
    let from = target_param(p, "from")?;
    let to = target_param(p, "to")?;
    let steps = p.get("steps").and_then(|v| v.as_u64()).unwrap_or(10).clamp(2, 100) as i64;
    let a = resolve_target(page, &from)?;
    let b = resolve_target(page, &to)?;
    let a2 = resolve_target(page, &from)?;
    if (a.x - a2.x).abs() > 1.0 || (a.y - a2.y).abs() > 1.0 {
        return Err(BrowserError::bad_params("Başlangıç ve bitiş hedefi aynı görünür alanda değil; sayfa kaydı. Önce ikisini de görünür alana getir (browser.scroll)."));
    }
    let desc_a = describe(page, &from, &a);
    let desc_b = describe(page, &to, &b);
    prep(page);
    // Başlangıç noktası sürüklenebilir bir öğe mi (HTML5)? Öyleyse tarayıcının sürükleme olayı yakalanır.
    let probe = page
        .call(
            "Runtime.evaluate",
            json!({ "expression": format!("(function(x,y){{var e=document.elementFromPoint(x,y); return !!(e && e.closest && e.closest('[draggable=\"true\"],img,a[href]'));}})({}, {})", a.x, a.y), "returnByValue": true }),
        )
        .ok()
        .and_then(|r| r["result"]["value"].as_bool())
        .unwrap_or(false);
    let mark = page.mark();
    if probe {
        page.call("Input.setInterceptDrags", json!({ "enabled": true }))?;
    }
    let result = drag_run(page, &a, &b, steps, probe, mark);
    if probe {
        let _ = page.call_t("Input.setInterceptDrags", json!({ "enabled": false }), Duration::from_secs(3));
    }
    let (method, raced) = result?;
    if let Raced::Dialog(d) = raced {
        return Ok(dialog_result("Sürüklenirken", d));
    }
    Ok(json!({
        "text": format!("Sürüklendi ({}): {desc_a} -> {desc_b}", if method == "html5" { "HTML5 sürükle-bırak olayları" } else { "fare olayları" }),
        "method": method,
        "from": { "x": a.x, "y": a.y }, "to": { "x": b.x, "y": b.y },
    }))
}

fn drag_run(page: &PageCtx, a: &Target, b: &Target, steps: i64, html5: bool, mark: u64) -> BResult<(&'static str, Raced)> {
    let dialog_exit = |d: Value| Ok(("mouse", Raced::Dialog(d)));
    if let Raced::Dialog(d) = mouse(page, "mouseMoved", a.x, a.y, "none", 0, 0, 0)? {
        return dialog_exit(d);
    }
    if let Raced::Dialog(d) = mouse(page, "mousePressed", a.x, a.y, "left", 1, 1, 0)? {
        let _ = page.cdp.send(Some(&page.session), "Input.dispatchMouseEvent", mouse_params("mouseReleased", a.x, a.y, "left", 0, 1, 0));
        return dialog_exit(d);
    }
    let mut intercepted: Option<Value> = None;
    for i in 1..=steps {
        let f = i as f64 / steps as f64;
        let (x, y) = (a.x + (b.x - a.x) * f, a.y + (b.y - a.y) * f);
        if let Raced::Dialog(d) = mouse(page, "mouseMoved", x, y, "left", 1, 0, 0)? {
            return dialog_exit(d);
        }
        if html5 && intercepted.is_none() {
            intercepted = page.cdp.events_since(mark).into_iter().find(|e| e.method == "Input.dragIntercepted").map(|e| e.params["data"].clone());
        }
    }
    if html5 && intercepted.is_none() {
        // Tarayıcı sürüklemeyi başlatmış olabilir ama olay biraz sonra gelir.
        if let Ok(e) = page.wait_event(mark, Duration::from_millis(1500), |e| e.method == "Input.dragIntercepted") {
            intercepted = Some(e.params["data"].clone());
        }
    }
    match intercepted {
        Some(data) => {
            for typ in ["dragEnter", "dragOver", "drop"] {
                page.call("Input.dispatchDragEvent", json!({ "type": typ, "x": b.x, "y": b.y, "data": data, "modifiers": 0 }))?;
            }
            if let Raced::Dialog(d) = mouse(page, "mouseReleased", b.x, b.y, "left", 0, 1, 0)? {
                return Ok(("html5", Raced::Dialog(d)));
            }
            Ok(("html5", Raced::Reply(Value::Null)))
        }
        None => {
            if let Raced::Dialog(d) = mouse(page, "mouseReleased", b.x, b.y, "left", 0, 1, 0)? {
                return dialog_exit(d);
            }
            Ok(("mouse", Raced::Reply(Value::Null)))
        }
    }
}

// ---------------------------------------------------------------- iletişim kutusu

pub fn dialog(page: &PageCtx, p: &Value) -> BResult<Value> {
    let action = s(p, "action").unwrap_or("status");
    match action {
        "status" => {
            let d = dialog_now(page);
            let last = page.with_state(|ps| ps.act.last_closed.clone()).flatten();
            let text = match &d {
                Some(d) => format!("İletişim kutusu açık ({}: \"{}\")", d["type"].as_str().unwrap_or(""), d["message"].as_str().unwrap_or("")),
                None => "Açık iletişim kutusu yok".to_string(),
            };
            Ok(json!({ "open": d.is_some(), "dialog": d, "last_closed": last, "text": text }))
        }
        "accept" | "dismiss" => {
            let known = dialog_now(page);
            let mut params = json!({ "accept": action == "accept" });
            if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                params["promptText"] = json!(t);
            }
            match page.call("Page.handleJavaScriptDialog", params) {
                Ok(_) => {}
                Err(e) if e.code == "cdp_error" => return Err(BrowserError::not_found("Açık iletişim kutusu yok.")),
                Err(e) => return Err(e),
            }
            page.with_state(|ps| ps.act.dialog = None);
            let d = known.unwrap_or(Value::Null);
            Ok(json!({
                "handled": true, "action": action, "dialog": d,
                "text": format!("İletişim kutusu {} ({}: \"{}\")", if action == "accept" { "kabul edildi" } else { "kapatıldı" }, d["type"].as_str().unwrap_or(""), d["message"].as_str().unwrap_or("")),
            }))
        }
        other => Err(BrowserError::bad_params(format!("action accept, dismiss ya da status olmalı; verilen: {other}"))),
    }
}

// ---------------------------------------------------------------- wait_for

const WAIT_JS: &str = r#"function(c){
  return new Promise(function (resolve) {
    var done = false, undo = [], timer = null, seen = new WeakSet(), mo = null;
    function docs(root, out) {
      out.push(root);
      var all = root.querySelectorAll('*');
      for (var i = 0; i < all.length; i++) {
        var e = all[i];
        if (e.shadowRoot) docs(e.shadowRoot, out);
        if (e.tagName === 'IFRAME') { try { if (e.contentDocument) docs(e.contentDocument, out); } catch (_) {} }
      }
      return out;
    }
    function allText() {
      var roots = docs(document, []), t = '';
      for (var i = 0; i < roots.length; i++) {
        var r = roots[i], b = r.body || r.documentElement || r;
        t += (b.innerText !== undefined ? b.innerText : (b.textContent || '')) + '\n';
      }
      return t;
    }
    function dq(sel) {
      var roots = docs(document, []);
      for (var i = 0; i < roots.length; i++) { var r = roots[i].querySelector(sel); if (r) return r; }
      return null;
    }
    function visible(e) {
      var w = e.ownerDocument.defaultView || window, cs = w.getComputedStyle(e);
      if (cs.visibility === 'hidden' || cs.display === 'none') return false;
      var r = e.getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    }
    var re = null;
    if (c.url != null && c.url.indexOf('*') >= 0) re = new RegExp('^' + c.url.replace(/[.+?^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*') + '$');
    function urlOk() { return re ? re.test(location.href) : location.href.indexOf(c.url) >= 0; }
    function unmet() {
      var u = [], t = null;
      if (c.text != null || c.text_gone != null) t = allText();
      if (c.text != null && t.indexOf(c.text) < 0) u.push('text');
      if (c.text_gone != null && t.indexOf(c.text_gone) >= 0) u.push('text_gone');
      if (c.selector != null) {
        var e = dq(c.selector), st = c.selector_state, ok;
        if (st === 'attached') ok = !!e; else if (st === 'detached') ok = !e; else if (st === 'visible') ok = !!e && visible(e); else ok = !e || !visible(e);
        if (!ok) u.push('selector');
      }
      if (c.url != null && !urlOk()) u.push('url');
      if (c.load_state) {
        var rs = document.readyState;
        if (!(c.load_state === 'load' ? rs === 'complete' : rs !== 'loading')) u.push('load_state');
      }
      return u;
    }
    function finish(r) {
      if (done) return;
      done = true;
      if (timer) clearTimeout(timer);
      undo.forEach(function (f) { try { f(); } catch (_) {} });
      resolve(r);
    }
    function check() {
      if (done) return;
      var u;
      try { u = unmet(); } catch (e) { finish({error: String(e && e.message || e)}); return; }
      if (!u.length) finish({ok: true, url: location.href});
    }
    function attach() {
      if (!mo) return;
      docs(document, []).forEach(function (r) {
        if (!seen.has(r)) { seen.add(r); try { mo.observe(r, {subtree: true, childList: true, characterData: true, attributes: true}); } catch (_) {} }
      });
    }
    try { if (c.selector != null) document.querySelector(c.selector); } catch (e) { finish({error: 'Geçersiz CSS seçici: ' + c.selector}); return; }
    mo = new MutationObserver(check);
    attach();
    undo.push(function () { mo.disconnect(); });
    function on(target, name, capture, fn) { target.addEventListener(name, fn, capture); undo.push(function () { target.removeEventListener(name, fn, capture); }); }
    on(document, 'readystatechange', false, check);
    on(window, 'load', false, check);
    on(window, 'hashchange', false, check);
    on(window, 'popstate', false, check);
    on(document, 'load', true, function () { attach(); check(); });
    on(document, 'transitionend', true, check);
    on(document, 'animationend', true, check);
    if (window.navigation && window.navigation.addEventListener) on(window.navigation, 'currententrychange', false, check);
    timer = setTimeout(function () { var u = []; try { u = unmet(); } catch (_) {} finish({timeout: true, unmet: u}); }, c.timeout);
    check();
  });
}"#;

fn ctx_gone(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("navigated or closed") || m.contains("context was destroyed") || m.contains("cannot find context") || m.contains("execution context")
}

pub fn wait_for(page: &PageCtx, p: &Value) -> BResult<Value> {
    let t0 = Instant::now();
    let text = p.get("text").and_then(|v| v.as_str());
    let text_gone = p.get("text_gone").and_then(|v| v.as_str());
    let selector = s(p, "selector");
    let url = s(p, "url");
    let load_state = s(p, "load_state");
    let ms = p.get("ms").and_then(|v| v.as_u64());
    let state = s(p, "selector_state").unwrap_or("visible");
    if let Some(l) = load_state {
        if !matches!(l, "load" | "domcontent") {
            return Err(BrowserError::bad_params(format!("load_state load ya da domcontent olmalı; verilen: {l}")));
        }
    }
    if !matches!(state, "visible" | "attached" | "hidden" | "detached") {
        return Err(BrowserError::bad_params(format!("selector_state visible, attached, hidden ya da detached olmalı; verilen: {state}")));
    }
    let has_cond = text.is_some() || text_gone.is_some() || selector.is_some() || url.is_some() || load_state.is_some();
    if !has_cond && ms.is_none() {
        return Err(BrowserError::bad_params("En az bir koşul ver: text, text_gone, selector, url, load_state ya da ms."));
    }
    if let Some(m) = ms {
        std::thread::sleep(Duration::from_millis(m.min(300_000)));
        if !has_cond {
            return Ok(json!({ "text": format!("{m} ms beklendi"), "waited_ms": t0.elapsed().as_millis() as u64 }));
        }
    }
    let total = timeout_of(p, 10_000);
    let deadline = Instant::now() + total;
    let mut unmet_last: Vec<String> = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(timeout_err(total, &unmet_last, text, text_gone, selector, url, load_state));
        }
        let mark = page.mark();
        let cfg = json!({ "text": text, "text_gone": text_gone, "selector": selector, "selector_state": state, "url": url, "load_state": load_state, "timeout": remaining.as_millis() as u64 });
        let expr = format!("({WAIT_JS})({cfg})");
        let res = call_race(page, "Runtime.evaluate", json!({ "expression": expr, "awaitPromise": true, "returnByValue": true }), remaining + Duration::from_secs(3));
        match res {
            Ok(Raced::Dialog(d)) => return Ok(dialog_result("Beklenirken", d)),
            Ok(Raced::Reply(v)) => {
                if let Some(d) = v.get("exceptionDetails") {
                    let e = eval_err(d);
                    if ctx_gone(&e.message) {
                        wait_new_doc(page, mark, remaining)?;
                        continue;
                    }
                    return Err(e);
                }
                let r = &v["result"]["value"];
                if r["ok"] == json!(true) {
                    let ms = t0.elapsed().as_millis() as u64;
                    return Ok(json!({ "text": format!("Koşul sağlandı ({ms} ms)"), "waited_ms": ms, "url": r["url"] }));
                }
                if let Some(e) = r["error"].as_str() {
                    return Err(BrowserError::bad_params(e));
                }
                if r["timeout"] == json!(true) {
                    unmet_last = r["unmet"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|y| y.to_string())).collect()).unwrap_or_default();
                    return Err(timeout_err(total, &unmet_last, text, text_gone, selector, url, load_state));
                }
                return Err(BrowserError::new("cdp_error", format!("wait_for beklenmeyen sonuç: {r}")));
            }
            Err(e) if e.code == "cdp_error" && ctx_gone(&e.message) => {
                wait_new_doc(page, mark, remaining)?;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Sayfa gezindi: yeni belgenin onaylanmasını (`Page.frameNavigated`) olayla bekler.
fn wait_new_doc(page: &PageCtx, mark: u64, remaining: Duration) -> BResult<()> {
    match page.wait_event(mark, remaining, |e| e.method == "Page.frameNavigated" && e.params["frame"].get("parentId").is_none()) {
        Ok(_) => Ok(()),
        Err(e) if e.code == "timeout" => Ok(()),
        Err(e) => Err(e),
    }
}

fn timeout_err(total: Duration, unmet: &[String], text: Option<&str>, text_gone: Option<&str>, selector: Option<&str>, url: Option<&str>, load: Option<&str>) -> BrowserError {
    let mut parts: Vec<String> = Vec::new();
    let all = unmet.is_empty();
    let hit = |n: &str| all || unmet.iter().any(|x| x == n);
    if let (Some(t), true) = (text, hit("text")) {
        parts.push(format!("text \"{t}\""));
    }
    if let (Some(t), true) = (text_gone, hit("text_gone")) {
        parts.push(format!("text_gone \"{t}\""));
    }
    if let (Some(t), true) = (selector, hit("selector")) {
        parts.push(format!("selector {t}"));
    }
    if let (Some(t), true) = (url, hit("url")) {
        parts.push(format!("url {t}"));
    }
    if let (Some(t), true) = (load, hit("load_state")) {
        parts.push(format!("load_state {t}"));
    }
    BrowserError::new("timeout", format!("Koşul {} ms içinde sağlanmadı: {}.", total.as_millis(), parts.join(", ")))
}

// ---------------------------------------------------------------- eval

pub fn eval(page: &PageCtx, p: &Value) -> BResult<Value> {
    let max_len = p.get("max_length").and_then(|v| v.as_u64()).unwrap_or(100_000) as usize;
    let await_promise = p.get("await_promise").and_then(|v| v.as_bool()).unwrap_or(true);
    let _g = Group(page);
    let expression = s(p, "expression");
    let function = s(p, "function");
    if expression.is_none() && function.is_none() {
        return Err(BrowserError::bad_params("expression ya da function gerekli."));
    }
    let args: Vec<Value> = p.get("args").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    // Önce tutamaç olarak alınır: düz nesne, dizi ve tarih değer olarak çekilir; öğe, pencere, işlev, hata gibi
    // değerler `{}` gibi yanıltıcı bir JSON yerine açıklamayla döner.
    let raced = if let (Some(f), true) = (function, has_node_target(p)) {
        let obj = node_obj(page, p)?;
        let arguments: Vec<Value> = args.iter().map(|a| json!({ "value": a })).collect();
        call_race(page, "Runtime.callFunctionOn", json!({ "objectId": obj, "functionDeclaration": f, "arguments": arguments, "returnByValue": false, "awaitPromise": await_promise, "userGesture": true, "objectGroup": GROUP }), CALL_TIMEOUT)
    } else {
        let expr = match (expression, function) {
            (Some(e), _) => e.to_string(),
            (None, Some(f)) => format!("({f}).apply(null, {})", Value::Array(args.clone())),
            _ => unreachable!(),
        };
        call_race(page, "Runtime.evaluate", json!({ "expression": expr, "returnByValue": false, "awaitPromise": await_promise, "userGesture": true, "objectGroup": GROUP }), CALL_TIMEOUT)
    };
    let mut result = match raced? {
        Raced::Dialog(d) => return Ok(dialog_result("Betik çalışırken", d)),
        Raced::Reply(v) => {
            if let Some(d) = v.get("exceptionDetails") {
                return Err(eval_err(d));
            }
            v["result"].clone()
        }
    };
    if result["type"] == json!("object") && matches!(result["subtype"].as_str(), None | Some("array") | Some("date")) {
        if let Some(obj) = result["objectId"].as_str().map(|x| x.to_string()) {
            if let Ok(Raced::Reply(v)) = call_race(page, "Runtime.callFunctionOn", json!({ "objectId": obj, "functionDeclaration": "function(){ return this; }", "returnByValue": true }), CALL_TIMEOUT) {
                if v.get("exceptionDetails").is_none() && v["result"].get("value").is_some() {
                    result = v["result"].clone();
                }
            }
        }
    }
    let mut out = json!({});
    let mut value = result.get("value").cloned().unwrap_or(Value::Null);
    if let Some(u) = result["unserializableValue"].as_str() {
        value = json!(u);
        out["type"] = json!(result["type"]);
    } else if result["type"] == json!("undefined") {
        out["type"] = json!("undefined");
    } else if result.get("value").is_none() {
        value = json!(result["description"].as_str().unwrap_or(""));
        out["type"] = json!(result["subtype"].as_str().unwrap_or_else(|| result["type"].as_str().unwrap_or("")));
        out["by_reference"] = json!(true);
    }
    let (value, full, shown) = cut_value(value, max_len);
    if let Some(n) = full {
        out["truncated"] = json!(true);
        out["full_length"] = json!(n);
    }
    out["value"] = value;
    out["text"] = json!(format!("Betik çalıştı; sonuç: {shown}"));
    Ok(out)
}

/// Sonucu `max_len` bayta keser: (değer, kesildiyse tam uzunluk, 80 karakterlik gösterim).
pub fn cut_value(mut value: Value, max_len: usize) -> (Value, Option<usize>, String) {
    let mut full = None;
    // Metin sonucu metnin kendisinden kesilir. JSON metninden kesilirse değer tırnakla başlar ve kaçışlı
    // (`\"`, `\n`) gelir; büyük sayfanın HTML'i bozulurdu (kusur 3).
    if let Value::String(s) = &value {
        if s.len() > max_len {
            let mut cut = max_len;
            while !s.is_char_boundary(cut) {
                cut -= 1;
            }
            let shown = format!("{}…", s[..cut].chars().take(80).collect::<String>());
            return (json!(&s[..cut]), Some(s.len()), shown);
        }
    }
    let rendered = value.to_string();
    let mut shown = rendered.clone();
    if rendered.len() > max_len {
        let mut cut = max_len;
        while !rendered.is_char_boundary(cut) {
            cut -= 1;
        }
        value = json!(&rendered[..cut]);
        full = Some(rendered.len());
        shown = format!("{}…", &rendered[..cut.min(80).min(rendered.len())]);
    } else if shown.chars().count() > 80 {
        shown = shown.chars().take(80).collect::<String>() + "…";
    }
    (value, full, shown)
}

#[cfg(test)]
mod cut_tests {
    use super::*;

    /// Beklenen (kusur 3): metin sonucu kesilince değer metnin KENDİSİNİN başıdır: tırnakla başlamaz, kaçış (`\"`, `\n`) taşımaz,
    /// uzunluğu sınırdır (1000 bayt); `full_length` metnin bayt uzunluğudur (6 × 300 = 1800). Sınırın altında metin aynen döner.
    #[test]
    fn a_long_text_is_cut_as_text_not_as_json() {
        let html = "<p a=\"b\">\nç</p>".repeat(1); // 16 bayt: < p a = " b " > \n ç(2) < / p >
        assert_eq!(html.len(), 16);
        let big = "\"a\"\nxx".repeat(300); // 6 bayt × 300
        assert_eq!(big.len(), 1800);
        let (v, full, _) = cut_value(json!(big), 1000);
        let s = v.as_str().unwrap();
        assert!(s.starts_with("\"a\"\nxx\"a\""), "the cut must be of the text itself: {:?}", &s[..20]);
        assert!(!s.contains("\\\"") && !s.contains("\\n"), "escaped JSON text came back");
        assert_eq!((s.len(), full), (1000, Some(1800)));
        let (v, full, _) = cut_value(json!(html), 1000);
        assert_eq!((v, full), (json!(html), None));
        // Metin olmayan değer (nesne) eskisi gibi JSON metninden kesilir.
        let (v, full, _) = cut_value(json!({ "k": "x".repeat(50) }), 20);
        assert_eq!((v.as_str().map(str::len), full), (Some(20), Some(58))); // {"k":" (6) + 50 + "} (2)
    }
}

// ---------------------------------------------------------------- batch

pub fn batch(engine: &Engine, req: &Request) -> BResult<Value> {
    let p = &req.params;
    let actions = p.get("actions").and_then(|v| v.as_array()).filter(|a| !a.is_empty()).ok_or_else(|| BrowserError::bad_params("actions gerekli: [{cmd, ...parametreler}, ...]."))?;
    let snap_mode = s(p, "snapshot_after").unwrap_or("none");
    if !matches!(snap_mode, "each" | "end" | "none") {
        return Err(BrowserError::bad_params(format!("snapshot_after each, end ya da none olmalı; verilen: {snap_mode}")));
    }
    let snap_params = p.get("snapshot_params").cloned().unwrap_or_else(|| json!({ "interactive_only": true }));
    // Önce hepsini doğrula: yarım kalmış iş bırakma.
    let mut plan: Vec<(String, Value)> = Vec::new();
    for (i, a) in actions.iter().enumerate() {
        let name = a.get("cmd").or_else(|| a.get("action")).and_then(|v| v.as_str()).ok_or_else(|| BrowserError::bad_params(format!("actions[{i}]: cmd (ya da action) gerekli.")))?;
        let cmd = if name.contains('.') { name.to_string() } else { format!("browser.{name}") };
        if cmd == "browser.batch" {
            return Err(BrowserError::bad_params(format!("actions[{i}]: batch içinde batch kullanılamaz.")));
        }
        let mut params = match a.get("params") {
            Some(Value::Object(m)) => m.clone(),
            _ => serde_json::Map::new(),
        };
        if let Some(m) = a.as_object() {
            for (k, v) in m {
                if k != "cmd" && k != "action" && k != "params" {
                    params.insert(k.clone(), v.clone());
                }
            }
        }
        plan.push((cmd, Value::Object(params)));
    }
    let snap = |engine: &Engine| -> Value {
        let r = Request { id: req.id, cmd: "browser.snapshot".into(), params: snap_params.clone(), settings: req.settings.clone() };
        match engine.handle(&r) {
            Ok(v) => json!({ "version": v["version"], "url": v["url"], "title": v["title"], "count": v["count"], "text": v["text"] }),
            Err(e) => json!({ "error": { "code": e.code, "message": e.message } }),
        }
    };
    let mut results: Vec<Value> = Vec::new();
    let mut failed = Value::Null;
    let mut stopped = Value::Null;
    for (i, (cmd, params)) in plan.iter().enumerate() {
        let sub = Request { id: req.id, cmd: cmd.clone(), params: params.clone(), settings: req.settings.clone() };
        match engine.handle(&sub) {
            Ok(v) => {
                let paused = v["dialog_opened"] == json!(true);
                let mut item = json!({ "index": i, "cmd": cmd, "ok": true, "result": v });
                if snap_mode == "each" {
                    item["snapshot"] = snap(engine);
                }
                results.push(item);
                if paused {
                    stopped = json!({ "index": i, "reason": "dialog" });
                    break;
                }
            }
            Err(e) => {
                failed = json!({ "index": i, "cmd": cmd, "error": { "code": e.code, "message": e.message } });
                break;
            }
        }
    }
    let done = results.len();
    let mut out = json!({ "ok": failed.is_null(), "done": done, "total": plan.len(), "results": results });
    if !failed.is_null() {
        out["failed"] = failed.clone();
        out["text"] = json!(format!("{done} eylem tamamlandı, eylem {} hata verdi: {}", failed["index"], failed["error"]["message"].as_str().unwrap_or("")));
    } else if !stopped.is_null() {
        out["stopped"] = stopped;
        out["text"] = json!(format!("{done} eylem tamamlandı; iletişim kutusu açıldığı için durdu (browser.dialog ile kapat)"));
    } else {
        out["text"] = json!(format!("{done} eylem tamamlandı"));
    }
    if snap_mode == "end" {
        out["snapshot"] = snap(engine);
    }
    Ok(out)
}
