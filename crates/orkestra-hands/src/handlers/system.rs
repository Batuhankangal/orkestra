//! Pencere, uygulama, süreç, pano, bildirim ve kayıt defteri komutları (MIMARI §16.1).
//! Bu dosya yalnız `Backend` arayüzüne konuşur; Windows'a özgü hiçbir şey içermez.

use crate::backend::*;
use crate::engine::Engine;
use crate::protocol::{HResult, HandsError, Settings};
use crate::util::*;
use serde_json::{Value, json};

/// `pc.process.kill` ile `name` verildiğinde en çok bu kadar süreç sonlandırılır.
const KILL_BY_NAME_MAX: usize = 20;

pub fn handle(e: &Engine, cmd: &str, p: &Value, _s: &Settings) -> Option<HResult<Value>> {
    Some(match cmd {
        "pc.windows" => windows(e, p),
        "pc.window.focus" => window_cmd(e, p, "focus"),
        "pc.window.move" => window_cmd(e, p, "move"),
        "pc.window.resize" => window_cmd(e, p, "resize"),
        "pc.window.minimize" => window_cmd(e, p, "minimize"),
        "pc.window.maximize" => window_cmd(e, p, "maximize"),
        "pc.window.close" => window_cmd(e, p, "close"),
        "pc.apps" => apps(e),
        "pc.app.launch" => launch(e, p),
        "pc.process.list" => process_list(e, p),
        "pc.process.kill" => process_kill(e, p),
        "pc.clipboard.get" => clipboard_get(e),
        "pc.clipboard.set" => clipboard_set(e, p),
        "pc.notify" => notify(e, p),
        "pc.registry.get" => registry_get(e, p),
        "pc.registry.set" => registry_set(e, p),
        "pc.registry.delete" => registry_delete(e, p),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// Pencere
// ---------------------------------------------------------------------------------------------

pub fn window_json(w: &WindowInfo) -> Value {
    json!({
        "id": w.id, "title": w.title, "class": w.class, "pid": w.pid, "process": w.process,
        "x": w.rect.x, "y": w.rect.y, "w": w.rect.w, "h": w.rect.h,
        "visible": w.visible, "minimized": w.minimized, "maximized": w.maximized,
        "foreground": w.foreground, "elevated": w.elevated, "screen": w.screen,
    })
}

fn contains_ci(hay: &str, needle_lower: &str) -> bool {
    hay.to_lowercase().contains(needle_lower)
}

fn windows(e: &Engine, p: &Value) -> HResult<Value> {
    let query = p_str(p, "query").map(str::to_lowercase);
    let visible_only = p_bool(p, "visible_only").unwrap_or(true);
    let include_minimized = p_bool(p, "include_minimized").unwrap_or(true);
    let all = e.backend.windows()?;
    let list: Vec<Value> = all
        .iter()
        .filter(|w| !visible_only || w.visible)
        .filter(|w| include_minimized || !w.minimized)
        .filter(|w| query.as_deref().map(|q| contains_ci(&w.title, q) || contains_ci(&w.process, q)).unwrap_or(true))
        .map(window_json)
        .collect();
    Ok(json!({ "count": list.len(), "windows": list }))
}

/// `window` (kimlik `w:...`) ya da `title` (başlıkta geçen yazı) ile tek pencere bulur.
/// Birden çok pencere eşleşirse `ambiguous` döner ve adayları mesaja yazar.
fn resolve_window(e: &Engine, p: &Value) -> HResult<WindowInfo> {
    let all = e.backend.windows()?;
    if let Some(id) = p_str(p, "window") {
        let id = id.trim();
        return all
            .into_iter()
            .find(|w| w.id.eq_ignore_ascii_case(id))
            .ok_or_else(|| HandsError::not_found(format!("{id} kimlikli pencere yok.")));
    }
    let Some(title) = p_str(p, "title") else {
        return Err(HandsError::bad_params("`window` (kimlik) ya da `title` (başlıkta geçen yazı) alanlarından biri gerekli."));
    };
    let needle = title.to_lowercase();
    let mut found: Vec<WindowInfo> = all.into_iter().filter(|w| w.visible && contains_ci(&w.title, &needle)).collect();
    // Başlığı yazıya tam eşit olan tek pencere varsa o seçilir.
    let exact: Vec<usize> = found.iter().enumerate().filter(|(_, w)| w.title.to_lowercase() == needle).map(|(i, _)| i).collect();
    if exact.len() == 1 {
        return Ok(found.swap_remove(exact[0]));
    }
    match found.len() {
        0 => Err(HandsError::not_found(format!("Başlığında \"{title}\" geçen görünür pencere yok."))),
        1 => Ok(found.remove(0)),
        n => {
            let shown: Vec<String> = found.iter().take(10).map(|w| format!("{} \"{}\" ({}, pid {})", w.id, w.title, w.process, w.pid)).collect();
            Err(HandsError::new(
                "ambiguous",
                format!("Başlığında \"{title}\" geçen {n} pencere var; `window` alanına bir kimlik yaz. Adaylar: {}.", shown.join("; ")),
            ))
        }
    }
}

fn window_cmd(e: &Engine, p: &Value, kind: &str) -> HResult<Value> {
    // Parametreleri pencereyi aramadan önce denetle: bozuk istek hiçbir şey yapmaz.
    let op = match kind {
        "focus" => WindowOp::Focus,
        "move" => {
            let x = need_i64(p, "x")?;
            let y = need_i64(p, "y")?;
            WindowOp::Move { x: coord(x, "x")?, y: coord(y, "y")? }
        }
        "resize" => {
            let w = need_i64(p, "w")?;
            let h = need_i64(p, "h")?;
            if !(1..=32_000).contains(&w) || !(1..=32_000).contains(&h) {
                return Err(HandsError::bad_params("`w` ve `h` 1 ile 32000 arasında olmalı."));
            }
            WindowOp::Resize { w: w as i32, h: h as i32 }
        }
        "minimize" => WindowOp::Minimize,
        "maximize" => WindowOp::Maximize,
        "close" => WindowOp::Close,
        _ => return Err(HandsError::bad_params("Bilinmeyen pencere işlemi.")),
    };
    let win = resolve_window(e, p)?;
    // Küçültülmüş pencere öne alınırken önce geri getirilir.
    if kind == "focus" && win.minimized {
        e.backend.window_op(&win.id, &WindowOp::Restore)?;
    }
    let after = e.backend.window_op(&win.id, &op)?;
    let mut out = window_json(&after);
    if kind == "close" {
        // Kapatma isteği gönderildi; pencere kaydetme sorusu gösterip açık kalabilir.
        out["close_requested"] = json!(true);
    }
    Ok(out)
}

fn coord(v: i64, name: &str) -> HResult<i32> {
    if !(-100_000..=100_000).contains(&v) {
        return Err(HandsError::bad_params(format!("`{name}` -100000 ile 100000 arasında olmalı.")));
    }
    Ok(v as i32)
}

// ---------------------------------------------------------------------------------------------
// Uygulama
// ---------------------------------------------------------------------------------------------

fn app_json(a: &AppInfo) -> Value {
    json!({ "name": a.name, "pid": a.pid, "path": a.path, "windows": a.windows })
}

fn apps(e: &Engine) -> HResult<Value> {
    let list = e.backend.apps()?;
    let apps: Vec<Value> = list.iter().map(app_json).collect();
    Ok(json!({ "count": apps.len(), "apps": apps }))
}

fn launch(e: &Engine, p: &Value) -> HResult<Value> {
    let target = need_str(p, "target")?.to_string();
    let args: Vec<String> = match p.get("args") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => {
            let mut out = Vec::new();
            for v in a {
                match v {
                    Value::String(s) => out.push(s.clone()),
                    Value::Number(n) => out.push(n.to_string()),
                    _ => return Err(HandsError::bad_params("`args` yazı listesi olmalı.")),
                }
            }
            out
        }
        Some(_) => return Err(HandsError::bad_params("`args` yazı listesi olmalı.")),
    };
    let wait = p_u64(p, "wait_window_ms").unwrap_or(5000).min(60_000);
    let spec = LaunchSpec { target, args, cwd: p_str(p, "cwd").map(str::to_string), wait_window_ms: wait };
    let app = e.backend.launch(&spec)?;
    let window = app.windows.first().cloned();
    let window_info = match &window {
        Some(id) => e.backend.windows().ok().and_then(|ws| ws.into_iter().find(|w| &w.id == id)),
        None => None,
    };
    Ok(json!({
        "app": app_json(&app),
        "pid": app.pid,
        "window": window,
        "window_info": window_info.as_ref().map(window_json),
        "window_found": window.is_some(),
        "waited_ms_max": wait,
    }))
}

// ---------------------------------------------------------------------------------------------
// Süreç
// ---------------------------------------------------------------------------------------------

fn process_json(pr: &ProcessInfo) -> Value {
    json!({ "pid": pr.pid, "parent": pr.parent, "name": pr.name, "path": pr.path, "threads": pr.threads, "memory_bytes": pr.memory_bytes })
}

fn process_list(e: &Engine, p: &Value) -> HResult<Value> {
    let query = p_str(p, "query").map(str::to_lowercase);
    let limit = p_u64(p, "limit").unwrap_or(200).clamp(1, 5000) as usize;
    let all = e.backend.processes()?;
    let matched: Vec<&ProcessInfo> = all
        .iter()
        .filter(|pr| query.as_deref().map(|q| contains_ci(&pr.name, q) || pr.path.as_deref().map(|x| contains_ci(x, q)).unwrap_or(false)).unwrap_or(true))
        .collect();
    let total = matched.len();
    let list: Vec<Value> = matched.into_iter().take(limit).map(process_json).collect();
    Ok(json!({ "count": list.len(), "total": total, "truncated": total > list.len(), "processes": list }))
}

fn process_kill(e: &Engine, p: &Value) -> HResult<Value> {
    let pid = p_u64(p, "pid");
    let name = p_str(p, "name");
    match (pid, name) {
        (Some(_), Some(_)) => Err(HandsError::bad_params("`pid` ve `name` birlikte verilmez; birini seç.")),
        (None, None) => Err(HandsError::bad_params("`pid` (sayı) ya da `name` (tam süreç adı) gerekli.")),
        (Some(pid), None) => {
            let pid = u32::try_from(pid).map_err(|_| HandsError::bad_params("`pid` çok büyük."))?;
            e.backend.kill_process(pid)?;
            Ok(json!({ "killed": [pid], "failed": [], "count": 1 }))
        }
        (None, Some(name)) => {
            let want = name.to_lowercase();
            let pids: Vec<u32> = e.backend.processes()?.into_iter().filter(|pr| pr.name.to_lowercase() == want).map(|pr| pr.pid).collect();
            if pids.is_empty() {
                return Err(HandsError::not_found(format!("\"{name}\" adlı çalışan süreç yok. Ad tam olmalı (örnek: notepad.exe).")));
            }
            if pids.len() > KILL_BY_NAME_MAX {
                return Err(HandsError::new(
                    "too_many",
                    format!("\"{name}\" adıyla {} süreç çalışıyor; bir seferde en çok {KILL_BY_NAME_MAX} süreç sonlandırılır. Süreç numaralarını `pid` ile tek tek ver.", pids.len()),
                ));
            }
            let mut killed = Vec::new();
            let mut failed = Vec::new();
            let mut first_err: Option<HandsError> = None;
            for pid in pids {
                match e.backend.kill_process(pid) {
                    Ok(()) => killed.push(pid),
                    Err(err) => {
                        failed.push(json!({ "pid": pid, "code": err.code, "message": err.message }));
                        first_err.get_or_insert(err);
                    }
                }
            }
            if killed.is_empty() {
                return Err(first_err.unwrap_or_else(|| HandsError::new("kill_failed", "Hiçbir süreç sonlandırılamadı.")));
            }
            Ok(json!({ "killed": killed, "failed": failed, "count": killed.len() }))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Pano ve bildirim
// ---------------------------------------------------------------------------------------------

fn clipboard_get(e: &Engine) -> HResult<Value> {
    let t = e.backend.clipboard_get()?;
    Ok(json!({ "text": t }))
}

fn clipboard_set(e: &Engine, p: &Value) -> HResult<Value> {
    let Some(text) = p.get("text").and_then(Value::as_str) else {
        return Err(HandsError::bad_params("`text` alanı (yazı) gerekli; boş yazı panoyu boşaltır."));
    };
    e.backend.clipboard_set(text)?;
    Ok(json!({ "set": true, "chars": text.chars().count() }))
}

fn notify(e: &Engine, p: &Value) -> HResult<Value> {
    let title = need_str(p, "title")?;
    let body = need_str(p, "body")?;
    e.backend.notify(title, body)?;
    Ok(json!({ "shown": true }))
}

// ---------------------------------------------------------------------------------------------
// Kayıt defteri
// ---------------------------------------------------------------------------------------------

/// `HKCU\...`, `HKEY_CURRENT_USER\...` (ve HKLM, HKCR, HKU) anahtarını kısa kök adıyla normalleştirir.
/// Kök çözülemezse ya da alt anahtar boşsa `bad_params`. Çıktı her zaman `KÖK\alt\anahtar` biçimindedir.
pub fn normalize_key(key: &str) -> HResult<String> {
    let k = key.trim().replace('/', "\\");
    let k = k.trim_matches('\\');
    let (root, rest) = match k.split_once('\\') {
        Some((r, s)) => (r, s.trim_matches('\\')),
        None => (k, ""),
    };
    let short = match root.to_ascii_uppercase().as_str() {
        "HKCU" | "HKEY_CURRENT_USER" => "HKCU",
        "HKLM" | "HKEY_LOCAL_MACHINE" => "HKLM",
        "HKCR" | "HKEY_CLASSES_ROOT" => "HKCR",
        "HKU" | "HKEY_USERS" => "HKU",
        _ => {
            return Err(HandsError::bad_params(format!(
                "Anahtarın kökü çözülemedi: \"{root}\". Kök HKCU, HKLM, HKCR, HKU ya da HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_CLASSES_ROOT, HKEY_USERS olmalı."
            )));
        }
    };
    if rest.is_empty() {
        return Err(HandsError::bad_params("Anahtarda kökten sonra bir alt anahtar yolu olmalı (örnek: HKCU\\Software\\Ad)."));
    }
    Ok(format!("{short}\\{rest}"))
}

const REG_KINDS: &[&str] = &["string", "expand_string", "dword", "qword", "binary", "multi_string"];

fn hex_clean(s: &str) -> HResult<String> {
    let h: String = s.chars().filter(|c| !c.is_whitespace() && *c != ',' && *c != ':').collect();
    let h = h.strip_prefix("0x").map(str::to_string).unwrap_or(h);
    if h.len() % 2 != 0 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(HandsError::bad_params("`binary` değeri çift sayıda onaltılı rakamdan oluşan yazı (örnek: \"0aff10\") ya da bayt sayıları listesi olmalı."));
    }
    Ok(h.to_lowercase())
}

/// Değeri türüne göre doğrular ve arka uca giden biçime çevirir.
/// string/expand_string: yazı · dword/qword: sayı · binary: onaltılı yazı · multi_string: yazı listesi.
fn check_value(kind: &str, v: &Value) -> HResult<Value> {
    match kind {
        "string" | "expand_string" => match v {
            Value::String(_) => Ok(v.clone()),
            _ => Err(HandsError::bad_params(format!("`{kind}` türünde `value` yazı olmalı."))),
        },
        "dword" => {
            let n = v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
            match n {
                Some(n) if n <= u32::MAX as u64 => Ok(json!(n)),
                _ => Err(HandsError::bad_params("`dword` türünde `value` 0 ile 4294967295 arasında bir sayı olmalı.")),
            }
        }
        "qword" => {
            let n = v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
            match n {
                Some(n) => Ok(json!(n)),
                None => Err(HandsError::bad_params("`qword` türünde `value` negatif olmayan bir sayı olmalı (çok büyükse yazı olarak ver).")),
            }
        }
        "binary" => match v {
            Value::String(s) => Ok(json!(hex_clean(s)?)),
            Value::Array(a) => {
                let mut h = String::new();
                for b in a {
                    let n = b.as_u64().filter(|n| *n <= 255).ok_or_else(|| HandsError::bad_params("`binary` listesi 0-255 arası sayılardan oluşmalı."))?;
                    h.push_str(&format!("{n:02x}"));
                }
                Ok(json!(h))
            }
            _ => Err(HandsError::bad_params("`binary` türünde `value` onaltılı yazı ya da bayt listesi olmalı.")),
        },
        "multi_string" => match v {
            Value::Array(a) if a.iter().all(Value::is_string) => Ok(v.clone()),
            _ => Err(HandsError::bad_params("`multi_string` türünde `value` yazı listesi olmalı.")),
        },
        _ => Err(HandsError::bad_params(format!("`kind` şunlardan biri olmalı: {}.", REG_KINDS.join(", ")))),
    }
}

fn registry_get(e: &Engine, p: &Value) -> HResult<Value> {
    let key = normalize_key(need_str(p, "key")?)?;
    let name = p_str(p, "name").unwrap_or("");
    let v = e.backend.registry_get(&key, name)?;
    Ok(json!({ "key": key, "name": name, "default_value": name.is_empty(), "kind": v.get("kind"), "value": v.get("value") }))
}

fn registry_set(e: &Engine, p: &Value) -> HResult<Value> {
    let key = normalize_key(need_str(p, "key")?)?;
    let Some(name) = p.get("name").and_then(Value::as_str) else {
        return Err(HandsError::bad_params("`name` alanı gerekli; boş yazı anahtarın varsayılan değerini seçer."));
    };
    let kind = need_str(p, "kind")?.to_lowercase();
    if !REG_KINDS.contains(&kind.as_str()) {
        return Err(HandsError::bad_params(format!("`kind` şunlardan biri olmalı: {}.", REG_KINDS.join(", "))));
    }
    let raw = p.get("value").ok_or_else(|| HandsError::bad_params("`value` alanı gerekli."))?;
    let value = check_value(&kind, raw)?;
    e.backend.registry_set(&key, name, &kind, &value)?;
    Ok(json!({ "key": key, "name": name, "kind": kind, "value": value, "written": true }))
}

fn registry_delete(e: &Engine, p: &Value) -> HResult<Value> {
    let key = normalize_key(need_str(p, "key")?)?;
    match p_str(p, "name") {
        Some(name) => {
            e.backend.registry_delete(&key, Some(name))?;
            Ok(json!({ "key": key, "name": name, "deleted": "value" }))
        }
        None => {
            e.backend.registry_delete(&key, None)?;
            Ok(json!({ "key": key, "deleted": "key" }))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Sınamalar (sahte arka uç; gerçek masaüstüne dokunmaz)
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{Fixture, MockBackend};
    use std::sync::Arc;

    fn win(id: &str, title: &str, process: &str, pid: u32) -> WindowInfo {
        WindowInfo {
            id: id.into(),
            title: title.into(),
            class: "Sinif".into(),
            pid,
            process: process.into(),
            rect: Rect::new(10, 20, 640, 480),
            visible: true,
            minimized: false,
            maximized: false,
            foreground: false,
            elevated: false,
            screen: Some("screen:0".into()),
        }
    }

    fn proc(pid: u32, name: &str) -> ProcessInfo {
        ProcessInfo { pid, parent: 1, name: name.into(), path: Some(format!("C:\\x\\{name}")), threads: 2, memory_bytes: Some(4096) }
    }

    fn setup() -> (Arc<Engine>, Arc<MockBackend>) {
        let mut fx = Fixture::default();
        let mut a = win("w:a1", "Belge - Not Defteri", "notepad.exe", 100);
        a.foreground = true;
        let b = win("w:a2", "Liste - Not Defteri", "notepad.exe", 101);
        let mut c = win("w:b1", "Hesap Makinesi", "calc.exe", 200);
        c.minimized = true;
        let mut d = win("w:c1", "Gizli Pencere", "gizli.exe", 300);
        d.visible = false;
        fx.windows = vec![a, b, c, d];
        let mut ps = vec![proc(100, "notepad.exe"), proc(101, "notepad.exe"), proc(200, "calc.exe")];
        for i in 0..25u32 {
            ps.push(proc(1000 + i, "cok.exe"));
        }
        fx.processes = ps;
        let mock = Arc::new(MockBackend::with_fixture(fx));
        let be: Arc<dyn Backend> = mock.clone();
        (Engine::new(be, Arc::new(|_| {})), mock)
    }

    fn run(e: &Engine, cmd: &str, p: Value) -> HResult<Value> {
        e.dispatch(cmd, &p, &Settings::default())
    }

    #[test]
    fn windows_suzgecleri() {
        let (e, _m) = setup();
        // Varsayılan: yalnız görünür (3 pencere; küçültülmüş dahil).
        let r = run(&e, "pc.windows", json!({})).unwrap();
        assert_eq!(r["count"], 3);
        assert_eq!(r["windows"][0]["id"], "w:a1");
        assert_eq!(r["windows"][0]["foreground"], true);
        // Tüm alanlar var.
        for k in ["id", "title", "class", "pid", "process", "x", "y", "w", "h", "visible", "minimized", "maximized", "foreground", "elevated", "screen"] {
            assert!(r["windows"][0].get(k).is_some(), "{k} eksik");
        }
        assert_eq!(run(&e, "pc.windows", json!({"visible_only": false})).unwrap()["count"], 4);
        assert_eq!(run(&e, "pc.windows", json!({"include_minimized": false})).unwrap()["count"], 2);
        // Başlıkta ve süreç adında arama; küçük büyük harf fark etmez.
        assert_eq!(run(&e, "pc.windows", json!({"query": "not defteri"})).unwrap()["count"], 2);
        let r = run(&e, "pc.windows", json!({"query": "CALC"})).unwrap();
        assert_eq!(r["count"], 1);
        assert_eq!(r["windows"][0]["id"], "w:b1");
        assert_eq!(run(&e, "pc.windows", json!({"query": "yok-boyle-bir-sey"})).unwrap()["count"], 0);
    }

    #[test]
    fn ambiguous_ve_bulunamayan_baslik() {
        let (e, m) = setup();
        let err = run(&e, "pc.window.focus", json!({"title": "Not Defteri"})).unwrap_err();
        assert_eq!(err.code, "ambiguous");
        assert!(err.message.contains("w:a1") && err.message.contains("w:a2"), "adaylar mesajda olmalı: {}", err.message);
        // Belirsiz istek pencereye dokunmaz.
        assert!(!m.log().iter().any(|l| l.starts_with("window_op")));
        assert_eq!(run(&e, "pc.window.focus", json!({"title": "Liste"})).unwrap()["id"], "w:a2");
        assert_eq!(run(&e, "pc.window.focus", json!({"title": "yoktur-boyle"})).unwrap_err().code, "not_found");
        assert_eq!(run(&e, "pc.window.focus", json!({"window": "w:zzz"})).unwrap_err().code, "not_found");
        // Gizli pencere başlıkla bulunmaz.
        assert_eq!(run(&e, "pc.window.focus", json!({"title": "Gizli"})).unwrap_err().code, "not_found");
        assert_eq!(run(&e, "pc.window.focus", json!({})).unwrap_err().code, "bad_params");
    }

    #[test]
    fn tam_baslik_esitligi_belirsizligi_cozer() {
        let (e, _m) = setup();
        let r = run(&e, "pc.window.focus", json!({"title": "belge - not defteri"})).unwrap();
        assert_eq!(r["id"], "w:a1");
    }

    #[test]
    fn pencere_islemleri_log_ve_durum() {
        let (e, m) = setup();
        let r = run(&e, "pc.window.move", json!({"window": "w:a1", "x": 5, "y": -7})).unwrap();
        assert_eq!((r["x"].as_i64(), r["y"].as_i64()), (Some(5), Some(-7)));
        let r = run(&e, "pc.window.resize", json!({"window": "w:a1", "w": 300, "h": 200})).unwrap();
        assert_eq!((r["w"].as_i64(), r["h"].as_i64()), (Some(300), Some(200)));
        assert_eq!(run(&e, "pc.window.maximize", json!({"window": "w:a2"})).unwrap()["maximized"], true);
        assert_eq!(run(&e, "pc.window.minimize", json!({"window": "w:a2"})).unwrap()["minimized"], true);
        let log = m.log();
        assert!(log.contains(&"window_op w:a1 Move { x: 5, y: -7 }".to_string()), "{log:?}");
        assert!(log.contains(&"window_op w:a1 Resize { w: 300, h: 200 }".to_string()));
        assert!(log.contains(&"window_op w:a2 Maximize".to_string()));
        assert!(log.contains(&"window_op w:a2 Minimize".to_string()));
        // Kapatma: istek gidildi işareti ve pencere artık listede yok.
        let r = run(&e, "pc.window.close", json!({"title": "Hesap"})).unwrap();
        assert_eq!(r["close_requested"], true);
        assert!(m.log().contains(&"window_op w:b1 Close".to_string()));
        assert_eq!(run(&e, "pc.windows", json!({"query": "Hesap"})).unwrap()["count"], 0);
    }

    #[test]
    fn focus_kucultulmusu_geri_getirir() {
        let (e, m) = setup();
        m.clear_log();
        let r = run(&e, "pc.window.focus", json!({"window": "w:b1"})).unwrap();
        assert_eq!(r["foreground"], true);
        assert_eq!(r["minimized"], false);
        let ops: Vec<String> = m.log().into_iter().filter(|l| l.starts_with("window_op")).collect();
        assert_eq!(ops, vec!["window_op w:b1 Restore".to_string(), "window_op w:b1 Focus".to_string()]);
        // Küçültülmemiş pencerede Restore çağrısı yok.
        m.clear_log();
        run(&e, "pc.window.focus", json!({"window": "w:a2"})).unwrap();
        let ops: Vec<String> = m.log().into_iter().filter(|l| l.starts_with("window_op")).collect();
        assert_eq!(ops, vec!["window_op w:a2 Focus".to_string()]);
    }

    #[test]
    fn pencere_bad_params() {
        let (e, m) = setup();
        for (cmd, p) in [
            ("pc.window.move", json!({"window": "w:a1", "x": 1})),
            ("pc.window.move", json!({"window": "w:a1", "x": 1, "y": 99999999})),
            ("pc.window.resize", json!({"window": "w:a1", "w": 0, "h": 10})),
            ("pc.window.resize", json!({"window": "w:a1", "w": 10})),
            ("pc.window.close", json!({})),
        ] {
            assert_eq!(run(&e, cmd, p.clone()).unwrap_err().code, "bad_params", "{cmd} {p}");
        }
        assert!(!m.log().iter().any(|l| l.starts_with("window_op")));
    }

    #[test]
    fn apps_gruplama_ve_launch() {
        let (e, _m) = setup();
        let r = run(&e, "pc.apps", json!({})).unwrap();
        // notepad.exe iki pencere, tek süreç değil: iki pid → iki uygulama; pid'e göre gruplanır.
        let apps = r["apps"].as_array().unwrap();
        assert_eq!(r["count"].as_u64().unwrap() as usize, apps.len());
        let a100 = apps.iter().find(|a| a["pid"] == 100).unwrap();
        assert_eq!(a100["windows"], json!(["w:a1"]));
        let r = run(&e, "pc.app.launch", json!({"target": "notepad.exe", "args": ["a.txt", 5]})).unwrap();
        assert_eq!(r["pid"], 9000);
        assert_eq!(r["window_found"], false);
        assert_eq!(run(&e, "pc.app.launch", json!({"target": "x", "args": "tek"})).unwrap_err().code, "bad_params");
        assert_eq!(run(&e, "pc.app.launch", json!({})).unwrap_err().code, "bad_params");
    }

    #[test]
    fn launch_log_satiri() {
        let (e, m) = setup();
        m.clear_log();
        run(&e, "pc.app.launch", json!({"target": "calc.exe", "args": ["/x"], "wait_window_ms": 999999})).unwrap();
        assert_eq!(m.log(), vec!["launch calc.exe [\"/x\"]".to_string()]);
    }

    #[test]
    fn process_list_suzgec_ve_sinir() {
        let (e, _m) = setup();
        let r = run(&e, "pc.process.list", json!({})).unwrap();
        assert_eq!(r["total"], 28);
        assert_eq!(r["count"], 28);
        let r = run(&e, "pc.process.list", json!({"query": "NOTEPAD"})).unwrap();
        assert_eq!(r["count"], 2);
        let r = run(&e, "pc.process.list", json!({"query": "cok", "limit": 5})).unwrap();
        assert_eq!((r["count"].as_u64(), r["total"].as_u64(), r["truncated"].as_bool()), (Some(5), Some(25), Some(true)));
    }

    #[test]
    fn process_kill_pid_name_ve_too_many() {
        let (e, m) = setup();
        let r = run(&e, "pc.process.kill", json!({"pid": 200})).unwrap();
        assert_eq!(r["killed"], json!([200]));
        assert_eq!(m.killed(), vec![200]);
        assert!(m.log().contains(&"kill 200".to_string()));
        // Ad ile: bütün pid'ler (büyük küçük harf fark etmez).
        let r = run(&e, "pc.process.kill", json!({"name": "NotePad.exe"})).unwrap();
        assert_eq!(r["count"], 2);
        assert_eq!(m.killed(), vec![200, 100, 101]);
        // 25 süreç > 20: hiçbiri sonlandırılmaz.
        let before = m.killed().len();
        let err = run(&e, "pc.process.kill", json!({"name": "cok.exe"})).unwrap_err();
        assert_eq!(err.code, "too_many");
        assert_eq!(m.killed().len(), before);
        // Kısmi ad eşleşmez.
        assert_eq!(run(&e, "pc.process.kill", json!({"name": "notepa"})).unwrap_err().code, "not_found");
        // Parametre hataları.
        assert_eq!(run(&e, "pc.process.kill", json!({})).unwrap_err().code, "bad_params");
        assert_eq!(run(&e, "pc.process.kill", json!({"pid": 1, "name": "x"})).unwrap_err().code, "bad_params");
        assert_eq!(m.killed().len(), before);
    }

    #[test]
    fn pano_gidis_donus_ve_notify() {
        let (e, m) = setup();
        assert_eq!(run(&e, "pc.clipboard.get", json!({})).unwrap()["text"], Value::Null);
        run(&e, "pc.clipboard.set", json!({"text": "merhaba İğüşöç"})).unwrap();
        assert_eq!(run(&e, "pc.clipboard.get", json!({})).unwrap()["text"], "merhaba İğüşöç");
        assert_eq!(run(&e, "pc.clipboard.set", json!({})).unwrap_err().code, "bad_params");
        run(&e, "pc.notify", json!({"title": "Başlık", "body": "Gövde"})).unwrap();
        assert_eq!(m.notifications(), vec![("Başlık".to_string(), "Gövde".to_string())]);
        assert_eq!(run(&e, "pc.notify", json!({"title": "x"})).unwrap_err().code, "bad_params");
    }

    #[test]
    fn kayit_defteri_set_get_delete() {
        let (e, m) = setup();
        run(&e, "pc.registry.set", json!({"key": "HKEY_CURRENT_USER\\Software\\Sinama", "name": "Ad", "kind": "string", "value": "değer"})).unwrap();
        run(&e, "pc.registry.set", json!({"key": "hkcu/Software/Sinama", "name": "Sayi", "kind": "dword", "value": 42})).unwrap();
        // Kök kısa ada çevrilir: iki yazış aynı anahtarda.
        let r = run(&e, "pc.registry.get", json!({"key": "HKCU\\Software\\Sinama", "name": "Ad"})).unwrap();
        assert_eq!((r["key"].as_str(), r["kind"].as_str(), r["value"].as_str()), (Some("HKCU\\Software\\Sinama"), Some("string"), Some("değer")));
        assert_eq!(run(&e, "pc.registry.get", json!({"key": "HKCU\\Software\\Sinama", "name": "Sayi"})).unwrap()["value"], 42);
        assert!(m.log().iter().any(|l| l.starts_with("registry_set HKCU\\Software\\Sinama Sayi dword 42")));
        // Ada göre silme yalnız o değeri siler.
        let r = run(&e, "pc.registry.delete", json!({"key": "HKCU\\Software\\Sinama", "name": "Ad"})).unwrap();
        assert_eq!(r["deleted"], "value");
        assert!(m.log().contains(&"registry_delete HKCU\\Software\\Sinama Ad".to_string()));
        assert_eq!(run(&e, "pc.registry.get", json!({"key": "HKCU\\Software\\Sinama", "name": "Ad"})).unwrap_err().code, "not_found");
        assert_eq!(run(&e, "pc.registry.get", json!({"key": "HKCU\\Software\\Sinama", "name": "Sayi"})).unwrap()["value"], 42);
        // Adsız silme anahtarın kendisini siler.
        let r = run(&e, "pc.registry.delete", json!({"key": "HKCU\\Software\\Sinama"})).unwrap();
        assert_eq!(r["deleted"], "key");
        assert!(m.log().contains(&"registry_delete HKCU\\Software\\Sinama <anahtar>".to_string()));
        assert_eq!(run(&e, "pc.registry.get", json!({"key": "HKCU\\Software\\Sinama", "name": "Sayi"})).unwrap_err().code, "not_found");
    }

    #[test]
    fn kayit_defteri_bad_params() {
        let (e, m) = setup();
        let ok = json!({"key": "HKCU\\Software\\S", "name": "N", "kind": "string", "value": "x"});
        assert!(run(&e, "pc.registry.set", ok.clone()).is_ok());
        let mut bad = vec![];
        for (k, v) in [
            ("key", json!("HKXX\\Software\\S")),
            ("key", json!("Software\\S")),
            ("key", json!("HKCU")),
            ("key", json!("HKCU\\")),
            ("kind", json!("float")),
            ("kind", json!("dword")),
            ("value", json!(5)),
        ] {
            let mut p = ok.clone();
            p[k] = v;
            bad.push(p);
        }
        let mut p = ok.clone();
        p.as_object_mut().unwrap().remove("name");
        bad.push(p);
        let mut p = ok.clone();
        p.as_object_mut().unwrap().remove("value");
        bad.push(p);
        bad.push(json!({"key": "HKCU\\S\\T", "name": "N", "kind": "dword", "value": 4294967296u64}));
        bad.push(json!({"key": "HKCU\\S\\T", "name": "N", "kind": "dword", "value": -1}));
        bad.push(json!({"key": "HKCU\\S\\T", "name": "N", "kind": "binary", "value": "xyz"}));
        bad.push(json!({"key": "HKCU\\S\\T", "name": "N", "kind": "multi_string", "value": ["a", 1]}));
        let n = m.log().len();
        for p in bad {
            assert_eq!(run(&e, "pc.registry.set", p.clone()).unwrap_err().code, "bad_params", "{p}");
        }
        assert_eq!(m.log().len(), n, "hatalı istek arka uca ulaşmamalı");
        assert_eq!(run(&e, "pc.registry.delete", json!({"key": "HKXX\\a"})).unwrap_err().code, "bad_params");
        assert_eq!(run(&e, "pc.registry.delete", json!({"key": "HKCU"})).unwrap_err().code, "bad_params");
        assert_eq!(run(&e, "pc.registry.get", json!({"key": "HKXX\\a"})).unwrap_err().code, "bad_params");
    }

    #[test]
    fn kayit_defteri_deger_cevirileri() {
        let (e, m) = setup();
        let k = "HKCU\\Software\\T";
        run(&e, "pc.registry.set", json!({"key": k, "name": "b", "kind": "binary", "value": "0A FF 10"})).unwrap();
        run(&e, "pc.registry.set", json!({"key": k, "name": "b2", "kind": "binary", "value": [1, 2, 255]})).unwrap();
        run(&e, "pc.registry.set", json!({"key": k, "name": "m", "kind": "multi_string", "value": ["a", "b"]})).unwrap();
        run(&e, "pc.registry.set", json!({"key": k, "name": "q", "kind": "qword", "value": "18446744073709551615"})).unwrap();
        assert_eq!(run(&e, "pc.registry.get", json!({"key": k, "name": "b"})).unwrap()["value"], "0aff10");
        assert_eq!(run(&e, "pc.registry.get", json!({"key": k, "name": "b2"})).unwrap()["value"], "0102ff");
        assert_eq!(run(&e, "pc.registry.get", json!({"key": k, "name": "m"})).unwrap()["value"], json!(["a", "b"]));
        assert_eq!(run(&e, "pc.registry.get", json!({"key": k, "name": "q"})).unwrap()["value"], json!(u64::MAX));
        let _ = m;
    }

    #[test]
    fn normalize_key_ornekleri() {
        assert_eq!(normalize_key("HKEY_LOCAL_MACHINE\\SOFTWARE\\X\\").unwrap(), "HKLM\\SOFTWARE\\X");
        assert_eq!(normalize_key(" hkcu/a/b ").unwrap(), "HKCU\\a\\b");
        assert_eq!(normalize_key("HKEY_USERS\\S-1\\x").unwrap(), "HKU\\S-1\\x");
        assert_eq!(normalize_key("HKEY_CLASSES_ROOT\\.txt").unwrap(), "HKCR\\.txt");
        assert_eq!(normalize_key("HKEY_DYN_DATA\\x").unwrap_err().code, "bad_params");
    }

    #[test]
    fn okuyan_komutlar_yazmayan_listede() {
        // Motor okuyanları READ_COMMANDS'ta tutar; bu parçanın okuyanları orada olmalı.
        for c in ["pc.windows", "pc.apps", "pc.process.list", "pc.clipboard.get", "pc.registry.get"] {
            assert!(crate::engine::is_read(c), "{c} okuyan sayılmalı");
        }
        for c in ["pc.window.close", "pc.process.kill", "pc.clipboard.set", "pc.registry.set", "pc.registry.delete", "pc.notify", "pc.app.launch"] {
            assert!(!crate::engine::is_read(c), "{c} yazan sayılmalı");
        }
    }
}
