//! `pc.batch`, `pc.wait_for`, `pc.status`, `pc.release`, `pc.bench` (MIMARI §16.1).

use crate::backend::*;
use crate::engine::Engine;
use crate::protocol::{HResult, HandsError, Settings};
use crate::util::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub fn handle(e: &Engine, cmd: &str, p: &Value, s: &Settings) -> Option<HResult<Value>> {
    Some(match cmd {
        "pc.batch" => batch(e, p, s),
        "pc.wait_for" => wait_for(e, p),
        "pc.status" => status(e, p),
        "pc.release" => release(e),
        "pc.bench" => bench(e, p, s),
        _ => return None,
    })
}

/// `{"cmd":"pc.click","params":{...}}` ya da düz `{"action":"click","x":1,"y":2}` (önek `pc.` eklenir).
fn split_action(a: &Value) -> HResult<(String, Value)> {
    if let Some(c) = a.get("cmd").and_then(Value::as_str) {
        let c = if c.starts_with("pc.") { c.to_string() } else { format!("pc.{c}") };
        return Ok((c, a.get("params").cloned().unwrap_or_else(|| json!({}))));
    }
    if let Some(c) = a.get("action").and_then(Value::as_str) {
        let c = if c.starts_with("pc.") { c.to_string() } else { format!("pc.{c}") };
        let mut params = a.clone();
        if let Some(o) = params.as_object_mut() {
            o.remove("action");
        }
        return Ok((c, params));
    }
    Err(HandsError::bad_params("Her eylemde `cmd` (ya da `action`) alanı gerekli."))
}

fn batch(e: &Engine, p: &Value, s: &Settings) -> HResult<Value> {
    let actions = p.get("actions").and_then(Value::as_array).ok_or_else(|| HandsError::bad_params("`actions` dizisi gerekli."))?;
    if actions.is_empty() {
        return Err(HandsError::bad_params("`actions` boş."));
    }
    if actions.len() > 200 {
        return Err(HandsError::bad_params("Bir toplu işte en çok 200 eylem olur."));
    }
    let stop_on_error = p_bool(p, "stop_on_error").unwrap_or(true);
    let after = p.get("screenshot_after");
    // Önce bütün eylemleri çöz: bozuk bir eylem hiçbirini çalıştırmadan reddedilir.
    let mut parsed = Vec::new();
    for a in actions {
        let (c, params) = split_action(a)?;
        if c == "pc.batch" {
            return Err(HandsError::bad_params("Toplu iş içinde toplu iş olmaz."));
        }
        parsed.push((c, params));
    }
    let mut results = Vec::new();
    let mut stopped_at: Option<usize> = None;
    let mut completed = 0usize;
    for (i, (c, params)) in parsed.iter().enumerate() {
        if e.session.stop_requested() {
            stopped_at = Some(i);
            break;
        }
        match e.run(c, params, s) {
            Ok(v) => {
                completed += 1;
                results.push(json!({ "cmd": c, "ok": true, "result": v }));
            }
            Err(err) => {
                results.push(json!({ "cmd": c, "ok": false, "error": { "code": err.code, "message": err.message } }));
                if stop_on_error {
                    stopped_at = Some(i);
                    break;
                }
            }
        }
        if s.action_delay_ms > 0 {
            sleep_ms(s.action_delay_ms as u64);
        }
    }
    let mut out = json!({
        "results": results, "completed": completed, "total": parsed.len(),
        "stopped_at": stopped_at, "user_has_control": e.session.user_has_control.load(Ordering::SeqCst),
    });
    // Eylemlerden sonra tek görüntü: `true` bütün masaüstü; nesne `pc.screenshot` parametreleridir.
    if let Some(a) = after.filter(|v| !v.is_null() && **v != json!(false)) {
        let params = if a.is_object() { a.clone() } else { json!({}) };
        match e.run("pc.screenshot", &params, s) {
            Ok(v) => out["screenshot"] = v,
            Err(err) => out["screenshot_error"] = json!({ "code": err.code, "message": err.message }),
        }
    }
    Ok(out)
}

/// Aranan şey görünene dek bekler. `kind`: `window` (başlıkta geçen yazı), `element` (öğe adı, değeri ya da türü),
/// `text` (pencere başlıkları ya da öğe adları ve değerleri). `window` verilirse yalnız o pencerenin ağacına bakılır.
fn wait_for(e: &Engine, p: &Value) -> HResult<Value> {
    let kind = p_str(p, "kind").unwrap_or("text");
    let needle = need_str(p, "text").or_else(|_| need_str(p, "query"))?.to_lowercase();
    let timeout = p_u64(p, "timeout_ms").unwrap_or(10_000).min(300_000);
    let interval = p_u64(p, "interval_ms").unwrap_or(250).clamp(50, 5_000);
    let window = p_str(p, "window").map(str::to_string);
    if !matches!(kind, "text" | "window" | "element") {
        return Err(HandsError::bad_params("`kind` window, element ya da text olmalı."));
    }
    let start = Instant::now();
    loop {
        if e.session.stop_requested() {
            return Ok(json!({ "found": false, "cancelled": true, "waited_ms": start.elapsed().as_millis() as u64 }));
        }
        let mut found: Option<Value> = None;
        if kind == "window" || kind == "text" {
            if let Ok(ws) = e.backend.windows() {
                if let Some(w) = ws.iter().find(|w| w.visible && w.title.to_lowercase().contains(&needle)) {
                    found = Some(json!({ "window": w.id, "title": w.title }));
                }
            }
        }
        if found.is_none() && (kind == "element" || kind == "text") {
            let target = match &window {
                Some(w) => Some(w.clone()),
                None => e.backend.foreground_window().ok().flatten().map(|w| w.id),
            };
            if let Some(w) = target {
                let opts = TreeOpts { max_elements: 400, depth: 0, query: Some(needle.clone()) };
                if let Ok(t) = e.backend.tree(&w, &opts) {
                    if let Some(n) = t.nodes.iter().find(|n| {
                        n.name.to_lowercase().contains(&needle) || n.value.as_deref().unwrap_or("").to_lowercase().contains(&needle) || (kind == "element" && n.role.to_lowercase().contains(&needle))
                    }) {
                        found = Some(json!({ "window": w, "element": n.index, "name": n.name, "role": n.role }));
                    }
                }
            }
        }
        if let Some(m) = found {
            return Ok(json!({ "found": true, "waited_ms": start.elapsed().as_millis() as u64, "match": m }));
        }
        if start.elapsed() >= Duration::from_millis(timeout) {
            return Ok(json!({ "found": false, "timed_out": true, "waited_ms": start.elapsed().as_millis() as u64 }));
        }
        sleep_ms(interval);
    }
}

fn status(e: &Engine, p: &Value) -> HResult<Value> {
    if p_bool(p, "resume").unwrap_or(false) {
        e.session.user_has_control.store(false, Ordering::SeqCst);
        e.session.cancel.store(false, Ordering::SeqCst);
        let mut st = e.session.status.lock().unwrap_or_else(|x| x.into_inner());
        st.state = "idle".into();
        st.took_over_reason = None;
    }
    let st = e.session.status.lock().unwrap_or_else(|x| x.into_inner()).clone();
    let user = e.session.user_has_control.load(Ordering::SeqCst);
    Ok(json!({
        "state": if user { "user" } else { st.state.as_str() },
        "state_text": if user { "kullanıcıda" } else if st.state == "working" { "çalışıyor" } else { "boşta" },
        "user_has_control": user,
        "took_over_reason": st.took_over_reason,
        "backend": e.backend.name(),
        "pid": std::process::id(),
        "uptime_s": e.session.started.elapsed().as_secs(),
        "actions": st.actions,
        "last_cmd": st.last_cmd,
        "last_error": st.last_error,
        "images": e.session.images.lock().unwrap_or_else(|x| x.into_inner()).len(),
    }))
}

/// Kontrolü bırak: sürmekte olan iş durur, basılı düğme ve tuşlar bırakılır, gösterge kapanır, önbellek temizlenir.
fn release(e: &Engine) -> HResult<Value> {
    e.session.cancel.store(true, Ordering::SeqCst);
    let buttons: Vec<Button> = std::mem::take(&mut *e.session.held_buttons.lock().unwrap_or_else(|x| x.into_inner()));
    let keys: Vec<KeyCode> = std::mem::take(&mut *e.session.held_keys.lock().unwrap_or_else(|x| x.into_inner()));
    let mut released = Vec::new();
    for b in buttons {
        if e.backend.mouse_button(b, false).is_ok() {
            released.push(format!("{b:?}").to_lowercase());
        }
    }
    for k in keys {
        if e.backend.key_event(k, false).is_ok() {
            released.push(format!("{k:?}"));
        }
    }
    let _ = e.backend.indicator(false, "");
    e.session.trees.lock().unwrap_or_else(|x| x.into_inner()).clear();
    e.session.last_hash.lock().unwrap_or_else(|x| x.into_inner()).clear();
    {
        let mut st = e.session.status.lock().unwrap_or_else(|x| x.into_inner());
        if st.state != "user" {
            st.state = "idle".into();
        }
    }
    Ok(json!({ "released": released, "state": "idle" }))
}

fn median(v: &mut Vec<u64>) -> u64 {
    v.sort();
    v.get(v.len() / 2).copied().unwrap_or(0)
}

/// Üç süreyi ölçer: ekran görüntüsü, tek eylem, öğe ağacı. Tek eylem varsayılan olarak okuma (`pc.cursor`) ölçer;
/// gerçek fare girişi yalnız `include_input=true` ile ölçülür (imleç aynı yere gönderilir). Sonuç `hands.bench` olayıdır.
fn bench(e: &Engine, p: &Value, s: &Settings) -> HResult<Value> {
    let rounds = p_u64(p, "rounds").unwrap_or(3).clamp(1, 20) as usize;
    let input = p_bool(p, "include_input").unwrap_or(false);
    let (mut shot, mut act, mut tree) = (vec![], vec![], vec![]);
    let mut shot_err = None;
    let mut tree_err = None;
    let mut tree_nodes = 0usize;
    let mut bytes = 0u64;
    // Ekran görüntüsü ölçümü `target`, `format`, `quality`, `long_edge` ile ayarlanır (yoksa `pc.screenshot` varsayılanları).
    let mut shot_params = json!({ "force": true });
    for k in ["target", "format", "quality", "long_edge"] {
        if let Some(v) = p.get(k) {
            shot_params[k] = v.clone();
        }
    }
    let stage_keys = ["capture", "digest", "downscale", "encode", "write"];
    let mut stages: Vec<Vec<u64>> = vec![vec![]; stage_keys.len()];
    let mut mime = Value::Null;
    for _ in 0..rounds {
        let t = Instant::now();
        match e.dispatch("pc.screenshot", &shot_params, s) {
            Ok(v) => {
                shot.push(t.elapsed().as_micros() as u64);
                bytes = v["image"]["bytes"].as_u64().unwrap_or(bytes);
                mime = v["image"]["mime"].clone();
                for (i, k) in stage_keys.iter().enumerate() {
                    if let Some(x) = v["timing_ms"][k].as_f64() {
                        stages[i].push((x * 1000.0) as u64);
                    }
                }
            }
            Err(x) => shot_err = Some(x.message),
        }
        let t = Instant::now();
        let r = if input {
            match e.backend.cursor_pos() {
                Ok((x, y)) => e.backend.mouse_move(x, y),
                Err(x) => Err(x),
            }
        } else {
            e.backend.cursor_pos().map(|_| ())
        };
        if r.is_ok() {
            act.push(t.elapsed().as_micros() as u64);
        }
        let t = Instant::now();
        let fg = e.backend.foreground_window().ok().flatten();
        match fg {
            Some(w) => match e.backend.tree(&w.id, &TreeOpts { max_elements: 500, depth: 0, query: None }) {
                Ok(tr) => {
                    tree_nodes = tr.nodes.len();
                    tree.push(t.elapsed().as_micros() as u64);
                }
                Err(x) => tree_err = Some(x.message),
            },
            None => tree_err = Some("Ön planda pencere yok.".into()),
        }
    }
    let ms = |v: &mut Vec<u64>| if v.is_empty() { Value::Null } else { json!(median(v) as f64 / 1000.0) };
    let out = json!({
        "rounds": rounds, "backend": e.backend.name(),
        "screenshot_ms": ms(&mut shot), "screenshot_bytes": bytes, "screenshot_mime": mime, "screenshot_error": shot_err,
        "screenshot_stages_ms": {
            "capture": ms(&mut stages[0]), "digest": ms(&mut stages[1]), "downscale": ms(&mut stages[2]), "encode": ms(&mut stages[3]), "write": ms(&mut stages[4]),
        },
        "action_ms": ms(&mut act), "action_kind": if input { "mouse_move_same_place" } else { "cursor_read" },
        "tree_ms": ms(&mut tree), "tree_nodes": tree_nodes, "tree_error": tree_err,
    });
    e.event("hands.bench", out.clone());
    Ok(out)
}
