//! Uygulama öğeleri: `pc.tree` ve `pc.element.*` (MIMARI §16.1, karar 9, 10, 14).
//!
//! Akış: `pc.tree` ağacı okur ve oturumda (`session.trees`) önbelleğe alır; öğe eylemleri ağaçtaki
//! numarayı (`n`) ya da öğe adını alır, önbellekten `key`'e çevirir ve ÖNCE arka planda (UI Automation
//! kalıbı, fareyi oynatmadan) dener. Kalıp yoksa `hands.takeover` ayarı karar verir. Eylemden sonra
//! aynı pencerenin ağacı yeniden okunur ve eskisiyle farkı (`diff`) cevaba konur.
//! Uygulama adına özel kod yoktur.

use crate::backend::*;
use crate::engine::Engine;
use crate::protocol::{HResult, HandsError, Settings, Takeover};
use crate::tree_diff;
use crate::util::*;
use serde_json::{Value, json};

// Tarama kodları (keys.rs başka parçanın dosyasıdır; burada yalnız Ctrl+A ve Geri Sil için yerel sabit).
const SC_CTRL: u16 = 0x1D;
const SC_A: u16 = 0x1E;
const SC_BACKSPACE: u16 = 0x0E;

const DEFAULT_MAX: u64 = 300;
const LIMIT_MAX: u64 = 2000;
const DEFAULT_SETTLE_MS: u64 = 120;
const LIMIT_SETTLE_MS: u64 = 3000;

pub fn handle(e: &Engine, cmd: &str, p: &Value, s: &Settings) -> Option<HResult<Value>> {
    Some(match cmd {
        "pc.tree" => tree(e, p),
        "pc.element.invoke" => act(e, p, s, "invoke"),
        "pc.element.set_value" => act(e, p, s, "set_value"),
        "pc.element.toggle" => act(e, p, s, "toggle"),
        "pc.element.expand" => act(e, p, s, "expand"),
        "pc.element.select" => act(e, p, s, "select"),
        "pc.element.scroll" => act(e, p, s, "scroll"),
        "pc.element.focus" => act(e, p, s, "focus"),
        _ => return None,
    })
}

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn partial_key(window: &str) -> String {
    format!("tree_partial:{window}")
}

/// Önbelleği yazar: yalnız bu pencerenin ağacı kalır (başka pencerenin önbelleği düşer).
/// `partial` = ağaç sorguyla ya da derinlik sınırıyla kısıtlı okundu (eylem farkı için temel yeniden okunur).
fn cache_tree(e: &Engine, t: &Tree, partial: bool) {
    let mut trees = lock(&e.session.trees);
    trees.retain(|k, _| k == &t.window);
    trees.insert(t.window.clone(), t.clone());
    let mut h = lock(&e.session.last_hash);
    h.retain(|k, _| !k.starts_with("tree_partial:"));
    h.insert(partial_key(&t.window), partial as u64);
}

// --- pc.tree -------------------------------------------------------------------------------

fn elements_json(t: &Tree) -> Vec<Value> {
    t.nodes
        .iter()
        .map(|n| {
            json!({
                "n": n.index, "name": n.name, "role": n.role, "value": n.value,
                "states": n.states, "actions": n.actions, "rect": n.rect,
                "depth": n.depth, "parent": n.parent,
            })
        })
        .collect()
}

/// İnsanın okuyacağı numaralı, girintili metin.
fn render_text(title: &str, t: &Tree) -> String {
    let mut out = format!("Pencere: {title} ({})\n", t.window);
    for n in &t.nodes {
        let mut line = format!("{}[{}] {}", "  ".repeat(n.depth as usize), n.index, n.role);
        if !n.name.is_empty() {
            line.push_str(&format!(" \"{}\"", n.name));
        }
        if let Some(v) = &n.value {
            line.push_str(&format!(" = \"{v}\""));
        }
        if !n.states.is_empty() {
            line.push_str(&format!(" [{}]", n.states.join(",")));
        }
        if !n.actions.is_empty() {
            line.push_str(&format!(" ({})", n.actions.join(",")));
        }
        out.push_str(&line);
        out.push('\n');
    }
    if t.truncated {
        out.push_str("... ağaç kesildi (max_elements); daha dar bir `query` ya da `window` ile yeniden oku.\n");
    }
    out
}

fn tree(e: &Engine, p: &Value) -> HResult<Value> {
    let mut title = String::new();
    let window = match p_str(p, "window") {
        Some(w) => w.to_string(),
        None => {
            let fg = e.backend.foreground_window()?.ok_or_else(|| HandsError::new("no_window", "Ön planda pencere yok; `window` ver (pc.windows listesinden)."))?;
            title = fg.title.clone();
            fg.id
        }
    };
    let max = p_u64(p, "max_elements").unwrap_or(DEFAULT_MAX).clamp(1, LIMIT_MAX) as u32;
    let depth = p_u64(p, "depth").unwrap_or(0).min(200) as u32;
    let query = p_str(p, "query").map(str::to_string);
    let opts = TreeOpts { max_elements: max, depth, query: query.clone() };
    let t = e.backend.tree(&window, &opts)?;
    cache_tree(e, &t, query.is_some() || depth > 0);
    if title.is_empty() {
        title = e
            .backend
            .windows()
            .ok()
            .and_then(|ws| ws.into_iter().find(|w| w.id == window).map(|w| w.title))
            .or_else(|| t.nodes.first().map(|n| n.name.clone()))
            .unwrap_or_default();
    }
    let empty = t.nodes.is_empty() && query.is_none();
    let text = if empty {
        "öğe ağacı boş: yalnız görüntü yolu çalışır (pc.screenshot)".to_string()
    } else if t.nodes.is_empty() {
        "sorguya uyan öğe yok".to_string()
    } else {
        render_text(&title, &t)
    };
    let mut out = json!({
        "window": window, "title": title, "elements": elements_json(&t),
        "count": t.nodes.len(), "truncated": t.truncated, "text": text,
    });
    if empty {
        out["empty"] = json!(true);
    }
    Ok(out)
}

// --- Öğe çözümü ----------------------------------------------------------------------------

fn resolve(e: &Engine, p: &Value) -> HResult<(String, Tree, ElementNode)> {
    let (window, tree) = {
        let trees = lock(&e.session.trees);
        let window = match p_str(p, "window") {
            Some(w) => w.to_string(),
            None => trees.keys().next().cloned().ok_or_else(|| HandsError::new("no_tree", "Önbellekte öğe ağacı yok: önce pc.tree çağır."))?,
        };
        let tree = trees.get(&window).cloned().ok_or_else(|| HandsError::new("no_tree", format!("{window} penceresinin ağacı önbellekte yok: önce pc.tree çağır (window ile).")))?;
        (window, tree)
    };
    let node = if let Some(n) = p.get("element").and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))) {
        tree.nodes.iter().find(|x| x.index as u64 == n).cloned().ok_or_else(|| HandsError::new("no_element", format!("{n} numaralı öğe önbellekteki ağaçta yok: pc.tree ile ağacı yenile.")))?
    } else if let Some(name) = p_str(p, "name") {
        let want = name.to_lowercase();
        let role = p_str(p, "role").map(str::to_lowercase);
        let ok_role = |n: &&ElementNode| role.as_ref().is_none_or(|r| n.role.to_lowercase() == *r);
        let mut hits: Vec<&ElementNode> = tree.nodes.iter().filter(ok_role).filter(|n| n.name.to_lowercase() == want).collect();
        if hits.is_empty() {
            hits = tree.nodes.iter().filter(ok_role).filter(|n| n.name.to_lowercase().contains(&want)).collect();
        }
        match hits.len() {
            0 => return Err(HandsError::new("no_element", format!("\"{name}\" adlı öğe önbellekteki ağaçta yok: pc.tree ile ağacı yenile ya da `query` ver."))),
            1 => hits[0].clone(),
            _ => {
                let list: Vec<String> = hits.iter().take(10).map(|n| format!("[{}] {} \"{}\"", n.index, n.role, n.name)).collect();
                return Err(HandsError::new("ambiguous", format!("\"{name}\" adına {} öğe uyuyor: {}. `element` numarası ya da `role` ver.", hits.len(), list.join("; "))));
            }
        }
    } else {
        return Err(HandsError::bad_params("`element` (ağaçtaki numara) ya da `name` (öğe adı) gerekli."));
    };
    Ok((window, tree, node))
}

// --- Eylemler ------------------------------------------------------------------------------

fn to_action(kind: &str, p: &Value) -> HResult<ElementAction> {
    Ok(match kind {
        "invoke" => ElementAction::Invoke,
        "set_value" => ElementAction::SetValue(p.get("value").and_then(Value::as_str).ok_or_else(|| HandsError::bad_params("`value` alanı (yazı) gerekli; boş yazı verilebilir."))?.to_string()),
        "toggle" => ElementAction::Toggle(p_bool(p, "state")),
        "expand" => ElementAction::Expand(p_bool(p, "open").unwrap_or(true)),
        "select" => ElementAction::Select,
        "scroll" => {
            let dx = p_i64(p, "dx").unwrap_or(0) as i32;
            let dy = p_i64(p, "dy").unwrap_or(0) as i32;
            if dx == 0 && dy == 0 {
                return Err(HandsError::bad_params("`dx` ya da `dy` (sıfırdan farklı tekerlek adımı) gerekli."));
            }
            ElementAction::Scroll { dx, dy }
        }
        _ => ElementAction::Focus,
    })
}

fn act(e: &Engine, p: &Value, s: &Settings, kind: &str) -> HResult<Value> {
    let action = to_action(kind, p)?;
    let (window, old_tree, node) = resolve(e, p)?;
    let settle = p_u64(p, "settle_ms").unwrap_or(DEFAULT_SETTLE_MS).min(LIMIT_SETTLE_MS);
    let max = p_u64(p, "max_elements").unwrap_or(DEFAULT_MAX.max(old_tree.nodes.len() as u64)).clamp(1, LIMIT_MAX) as u32;
    let partial = lock(&e.session.last_hash).get(&partial_key(&window)).copied().unwrap_or(0) == 1;
    // Önbellek sorguyla ya da derinlikle kısıtlı okunduysa fark için temel eylemden önce tam okunur.
    let baseline: Vec<ElementNode> = if partial {
        e.backend.tree(&window, &TreeOpts { max_elements: max, depth: 0, query: None })?.nodes
    } else {
        old_tree.nodes.clone()
    };

    let delivery = deliver(e, s, &window, &node, &action)?;

    sleep_ms(settle);
    let mut out = json!({
        "action": kind,
        "delivery": delivery,
        "element": { "n": node.index, "name": node.name, "role": node.role },
        "window": window,
    });
    match e.backend.tree(&window, &TreeOpts { max_elements: max, depth: 0, query: None }) {
        Ok(fresh) => {
            let d = tree_diff::diff(&baseline, &fresh.nodes);
            out["diff"] = serde_json::to_value(&d).unwrap_or_else(|_| json!({}));
            if p_bool(p, "full_tree").unwrap_or(false) {
                let title = fresh.nodes.first().map(|n| n.name.clone()).unwrap_or_default();
                out["tree"] = json!({ "elements": elements_json(&fresh), "truncated": fresh.truncated, "text": render_text(&title, &fresh) });
            }
            cache_tree(e, &fresh, false);
        }
        Err(err) => {
            // Eylem yapıldı; yalnız yeniden okuma başarısız oldu (pencere kapanmış olabilir).
            out["diff"] = json!({ "added": [], "changed": [], "removed": [] });
            out["diff_error"] = json!({ "code": err.code, "message": err.message });
            lock(&e.session.trees).remove(&window);
        }
    }
    Ok(out)
}

/// Arka plan, olmazsa ayara göre ön plan. Döner: "background" ya da "foreground".
fn deliver(e: &Engine, s: &Settings, window: &str, node: &ElementNode, action: &ElementAction) -> HResult<&'static str> {
    if s.takeover != Takeover::Foreground {
        match e.backend.element_action(window, &node.key, action) {
            Ok(Delivery::Background) => return Ok("background"),
            Ok(Delivery::Foreground) => return Ok("foreground"),
            Err(err) if err.code == "no_pattern" => {
                if s.takeover == Takeover::Refuse {
                    return Err(HandsError::new(
                        "no_background",
                        format!("\"{}\" öğesinde arka plan yolu yok ve `hands.takeover` ayarı \"refuse\": ön plana düşülmedi, fare ve klavye kullanılmadı. Ayarı \"fallback\" yaparsan Orkestra pencereyi öne alıp fareyle dener.", node.name),
                    ));
                }
            }
            Err(err) => return Err(err),
        }
    }
    foreground(e, s, window, node, action)?;
    Ok("foreground")
}

fn check_alive(e: &Engine) -> HResult<()> {
    if e.session.stop_requested() {
        return Err(HandsError::new("user_has_control", "Kullanıcı kontrolü aldı; eller durdu."));
    }
    Ok(())
}

fn check_elevated(e: &Engine, x: i32, y: i32) -> HResult<()> {
    if let Some(w) = e.backend.window_at(x, y)? {
        if w.elevated {
            return Err(HandsError::new("elevated_window", format!("yönetici penceresi: giriş ulaşmaz (\"{}\"). Orkestra yönetici yetkisiyle çalışmadığı için fare ve klavye bu pencereye gönderilemez.", w.title)));
        }
    }
    Ok(())
}

fn click(e: &Engine, s: &Settings, x: i32, y: i32) -> HResult<()> {
    check_alive(e)?;
    e.backend.mouse_move(x, y)?;
    e.backend.note_own_cursor(x, y);
    e.backend.mouse_button(Button::Left, true)?;
    e.backend.mouse_button(Button::Left, false)?;
    sleep_ms(s.action_delay_ms as u64);
    Ok(())
}

fn key(e: &Engine, k: KeyCode) -> HResult<()> {
    e.backend.key_event(k, true)?;
    e.backend.key_event(k, false)
}

/// Ön plan yolu: pencereyi öne al, öğenin merkezine fareyle in, eyleme göre giriş gönder.
fn foreground(e: &Engine, s: &Settings, window: &str, node: &ElementNode, action: &ElementAction) -> HResult<()> {
    if node.rect.w <= 0 || node.rect.h <= 0 {
        return Err(HandsError::new("no_geometry", format!("\"{}\" öğesinin ekranda konumu yok (görünmüyor ya da ekran dışında); ön plan yolu kullanılamaz.", node.name)));
    }
    let (cx, cy) = node.rect.center();
    check_elevated(e, cx, cy)?;
    e.backend.window_op(window, &WindowOp::Focus)?;
    check_elevated(e, cx, cy)?;
    let has = |st: &str| node.states.iter().any(|x| x == st);
    match action {
        ElementAction::Invoke | ElementAction::Select | ElementAction::Focus => click(e, s, cx, cy)?,
        ElementAction::Toggle(t) => {
            let now = has("checked");
            if t.is_none_or(|t| t != now) {
                click(e, s, cx, cy)?;
            }
        }
        ElementAction::Expand(open) => {
            if *open != has("expanded") {
                click(e, s, cx, cy)?;
            }
        }
        ElementAction::SetValue(text) => {
            click(e, s, cx, cy)?;
            e.backend.key_event(KeyCode::Scan { scan: SC_CTRL, extended: false }, true)?;
            key(e, KeyCode::Scan { scan: SC_A, extended: false })?;
            e.backend.key_event(KeyCode::Scan { scan: SC_CTRL, extended: false }, false)?;
            if text.is_empty() {
                key(e, KeyCode::Scan { scan: SC_BACKSPACE, extended: false })?;
            }
            for u in text.encode_utf16() {
                check_alive(e)?;
                key(e, KeyCode::Unicode(u))?;
            }
            sleep_ms(s.action_delay_ms as u64);
        }
        ElementAction::Scroll { dx, dy } => {
            check_alive(e)?;
            e.backend.mouse_move(cx, cy)?;
            e.backend.note_own_cursor(cx, cy);
            e.backend.mouse_wheel(*dx, *dy)?;
            sleep_ms(s.action_delay_ms as u64);
        }
    }
    Ok(())
}
