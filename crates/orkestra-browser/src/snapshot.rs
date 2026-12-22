//! `browser.snapshot`: erişilebilirlik ağacından numaralı öğe listesi.
//!
//! - Her çerçeve için `Accessibility.getFullAXTree{frameId}` (`Page.getFrameTree` ile bulunur); alt
//!   çerçevelerin öğeleri ana çerçevenin metninden sonra `--- çerçeve fN ---` başlığıyla gelir ve
//!   `frame` alanı taşır. Gölge kök içeriği düz ağaçta zaten vardır (erişilebilirlik ağacı düz ağaç
//!   üzerinden kurulur; sınamayla doğrulanır).
//! - Ref numaraları: aynı sayfa içinde aynı öğe (backendNodeId) aynı `eN` ref'ini alır; numara asla
//!   yeniden kullanılmaz. Her snapshot yeni bir sürüm açar ve ref tablosunu DEĞİŞTİRİR: tabloda olmayan
//!   (kaybolmuş ya da başka sayfadan kalmış) ref `stale_ref` verir. Böylece eski bir ref başka bir
//!   öğeye denk gelemez.
//! - Açık sınır: farklı süreçteki (siteler arası) çerçeveler ayrı hedef olur; bu sürümde yalnız aynı
//!   süreçteki çerçeveler görünür (açık iş).

use serde_json::{json, Value};
use std::collections::HashMap;

use crate::engine::{PageCtx, RefEntry, Snapshot};
use crate::protocol::{BResult, BrowserError};

const INTERACTIVE: &[&str] = &[
    "button", "link", "textbox", "searchbox", "checkbox", "radio", "combobox", "listbox", "option", "menuitem", "menuitemcheckbox", "menuitemradio", "tab",
    "switch", "slider", "spinbutton", "treeitem", "PopUpButton", "DisclosureTriangle", "ColorWell", "ComboBoxSelect", "ComboBoxMenuButton", "TextField", "Button",
    "LinkButton",
];
const SKIP_ROLES: &[&str] = &["generic", "none", "presentation", "InlineTextBox", "LineBreak", "RootWebArea", "WebArea", "Ignored", "paragraph", "Section"];
const MAX_ITEMS: usize = 3000;

#[derive(Clone, Debug)]
struct Item {
    backend: i64,
    role: String,
    name: String,
    value: Option<String>,
    props: Vec<(String, String)>,
    frame: Option<String>,
    depth: usize,
    is_text: bool,
}

fn ax_str(v: &Value) -> Option<String> {
    match v.get("value") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) | None => None,
        Some(x) => Some(x.to_string()),
    }
}

fn collect(nodes: &[Value], frame: Option<&str>, interactive_only: bool, out: &mut Vec<Item>) {
    let by_id: HashMap<&str, &Value> = nodes.iter().filter_map(|n| n["nodeId"].as_str().map(|id| (id, n))).collect();
    let root = nodes.iter().find(|n| n.get("parentId").is_none()).or_else(|| nodes.first());
    let Some(root) = root else { return };
    // Yığın: (düğüm, eklenen atalar sayısı, en yakın eklenen atanın adı)
    let mut stack: Vec<(&Value, usize, String)> = vec![(root, 0, String::new())];
    while let Some((n, depth, parent_name)) = stack.pop() {
        let ignored = n["ignored"].as_bool().unwrap_or(false);
        let role = ax_str(&n["role"]).unwrap_or_default();
        let name = ax_str(&n["name"]).unwrap_or_default();
        let value = ax_str(&n["value"]).filter(|v| !v.is_empty());
        let backend = n["backendDOMNodeId"].as_i64();
        let interactive = INTERACTIVE.contains(&role.as_str());
        let is_text = role == "StaticText";
        let mut include = false;
        if !ignored && backend.is_some() && !SKIP_ROLES.contains(&role.as_str()) {
            if interactive {
                include = true;
            } else if !interactive_only {
                include = if is_text { !name.trim().is_empty() && name != parent_name } else { !name.trim().is_empty() || value.is_some() || is_structural(&role) };
            }
        }
        let mut child_depth = depth;
        let mut child_parent = parent_name.clone();
        if include {
            let mut props = Vec::new();
            if let Some(ps) = n["properties"].as_array() {
                for p in ps {
                    let k = p["name"].as_str().unwrap_or("");
                    let v = &p["value"]["value"];
                    match k {
                        "checked" | "pressed" => {
                            let s = v.as_str().map(|x| x.to_string()).unwrap_or_else(|| v.to_string());
                            if s != "false" {
                                props.push((k.to_string(), s));
                            }
                        }
                        "disabled" | "focused" | "required" | "readonly" | "selected" | "expanded" | "invalid" | "modal" => {
                            let on = v.as_bool().unwrap_or(false) || v.as_str().is_some_and(|s| s != "false");
                            if on {
                                props.push((k.to_string(), "true".into()));
                            } else if k == "expanded" && v.as_bool() == Some(false) {
                                props.push((k.to_string(), "false".into()));
                            }
                        }
                        "level" => props.push((k.to_string(), v.to_string())),
                        _ => {}
                    }
                }
            }
            out.push(Item { backend: backend.unwrap_or(0), role: role.clone(), name: name.clone(), value, props, frame: frame.map(|f| f.to_string()), depth, is_text });
            if out.len() >= MAX_ITEMS {
                return;
            }
            child_depth = depth + 1;
            child_parent = name;
        }
        if let Some(ch) = n["childIds"].as_array() {
            for c in ch.iter().rev() {
                if let Some(cn) = c.as_str().and_then(|id| by_id.get(id)) {
                    stack.push((cn, child_depth, child_parent.clone()));
                }
            }
        }
    }
}

fn is_structural(role: &str) -> bool {
    matches!(
        role,
        "heading" | "list" | "listitem" | "table" | "row" | "cell" | "columnheader" | "rowheader" | "form" | "main" | "navigation" | "banner" | "contentinfo" | "region" | "dialog" | "alertdialog" | "alert"
            | "img" | "image" | "article" | "complementary" | "search" | "toolbar" | "menu" | "menubar" | "tablist" | "tabpanel" | "tree" | "grid" | "separator" | "group" | "status"
    )
}

fn quote(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = if one.chars().count() > 160 { one.chars().take(160).collect::<String>() + "…" } else { one };
    format!("\"{}\"", cut.replace('"', "'"))
}

fn line_of(it: &Item, ref_: Option<&str>) -> String {
    let mut s = String::new();
    if let Some(r) = ref_ {
        s.push_str(&format!("[{r}] "));
    }
    if it.is_text {
        s.push_str(&format!("text {}", quote(&it.name)));
        return s;
    }
    s.push_str(&it.role);
    if !it.name.trim().is_empty() {
        s.push(' ');
        s.push_str(&quote(&it.name));
    }
    if let Some(v) = &it.value {
        s.push_str(&format!(" value={}", quote(v)));
    }
    for (k, v) in &it.props {
        if v == "true" {
            s.push_str(&format!(" {k}"));
        } else {
            s.push_str(&format!(" {k}={v}"));
        }
    }
    s
}

fn signature(it: &Item) -> String {
    format!("{}|{}|{:?}|{:?}", it.role, it.name, it.value, it.props)
}

/// Ana işlev: görüntüyü alır, ref tablosunu günceller, sonucu döner.
pub fn take(page: &PageCtx, params: &Value) -> BResult<Value> {
    let interactive_only = params.get("interactive_only").and_then(|v| v.as_bool()).unwrap_or(false);
    let diff = params.get("diff").and_then(|v| v.as_bool()).unwrap_or(false);
    let boxes = params.get("boxes").and_then(|v| v.as_bool()).unwrap_or(false);
    let nav_gen0 = page.nav_gen();

    // Çerçeve ağacı (önce ana çerçeve).
    let ft = page.call("Page.getFrameTree", json!({}))?;
    let mut frames: Vec<(String, String)> = Vec::new(); // (frameId, url)
    fn walk(t: &Value, out: &mut Vec<(String, String)>) {
        if let Some(id) = t["frame"]["id"].as_str() {
            out.push((id.to_string(), t["frame"]["url"].as_str().unwrap_or("").to_string()));
        }
        if let Some(ch) = t["childFrames"].as_array() {
            for c in ch {
                walk(c, out);
            }
        }
    }
    walk(&ft["frameTree"], &mut frames);

    // Çerçeve ağaçlarını art arda gönder, sonra topla.
    let mut pend = Vec::new();
    for (id, _) in &frames {
        pend.push(page.cdp.send(Some(&page.session), "Accessibility.getFullAXTree", json!({ "frameId": id })).map_err(|e| e.into_browser("Accessibility.getFullAXTree"))?);
    }
    let mut items: Vec<Item> = Vec::new();
    let mut headers: Vec<(usize, String)> = Vec::new(); // items içindeki başlangıç dizini, başlık
    for (i, p) in pend.into_iter().enumerate() {
        let r = p.wait(crate::engine::CALL_TIMEOUT).map_err(|e| e.into_browser("Accessibility.getFullAXTree"));
        let r = match r {
            Ok(r) => r,
            Err(e) if i > 0 => {
                // Alt çerçeve okunamadıysa ana görüntü yine verilir.
                let _ = e;
                continue;
            }
            Err(e) => return Err(e),
        };
        let nodes = r["nodes"].as_array().cloned().unwrap_or_default();
        let fname = if i == 0 { None } else { Some(format!("f{i}")) };
        if i > 0 {
            headers.push((items.len(), format!("--- çerçeve f{i} ({}) ---", frames[i].1)));
        }
        collect(&nodes, fname.as_deref(), interactive_only, &mut items);
    }

    // Sayfa gezindiyse görüntü eskidir: yeniden dene değil, hata ver.
    if page.nav_gen() != nav_gen0 {
        return Err(BrowserError::new("cdp_error", "Görüntü alınırken sayfa değişti; browser.snapshot komutunu yeniden çalıştır."));
    }

    // Ref ata.
    let (version, refs_out) = page
        .with_state(|ps| {
            if ps.ids_gen != ps.nav_gen {
                ps.ids.clear();
                ps.ids_gen = ps.nav_gen;
            }
            ps.next_version += 1;
            let mut refs: Vec<Option<String>> = Vec::with_capacity(items.len());
            for it in &items {
                if it.is_text {
                    refs.push(None);
                    continue;
                }
                let n = match ps.ids.get(&it.backend) {
                    Some(n) => *n,
                    None => {
                        ps.next_ref += 1;
                        ps.ids.insert(it.backend, ps.next_ref);
                        ps.next_ref
                    }
                };
                refs.push(Some(format!("e{n}")));
            }
            (ps.next_version, refs)
        })
        .ok_or_else(BrowserError::stale_ref)?;

    // Metin ve öğe listesi.
    let mut lines: Vec<String> = Vec::new();
    let mut elems: Vec<Value> = Vec::new();
    let mut new_items: HashMap<i64, (String, String, String)> = HashMap::new();
    let mut ref_table: HashMap<String, RefEntry> = HashMap::new();
    let mut hdr = headers.iter().peekable();
    // Kutular: art arda gönder.
    let mut box_pending: HashMap<usize, crate::cdp::Pending> = HashMap::new();
    if boxes {
        for (i, it) in items.iter().enumerate() {
            if refs_out[i].is_some() && box_pending.len() < 300 {
                if let Ok(p) = page.cdp.send(Some(&page.session), "DOM.getBoxModel", json!({ "backendNodeId": it.backend })) {
                    box_pending.insert(i, p);
                }
            }
        }
    }
    let mut box_vals: HashMap<usize, Value> = HashMap::new();
    for (i, p) in box_pending {
        if let Ok(r) = p.wait(crate::engine::CALL_TIMEOUT) {
            if let Some(q) = r["model"]["border"].as_array() {
                let xs: Vec<f64> = q.iter().step_by(2).filter_map(|v| v.as_f64()).collect();
                let ys: Vec<f64> = q.iter().skip(1).step_by(2).filter_map(|v| v.as_f64()).collect();
                if xs.len() == 4 && ys.len() == 4 {
                    let (x0, x1) = (xs.iter().cloned().fold(f64::MAX, f64::min), xs.iter().cloned().fold(f64::MIN, f64::max));
                    let (y0, y1) = (ys.iter().cloned().fold(f64::MAX, f64::min), ys.iter().cloned().fold(f64::MIN, f64::max));
                    box_vals.insert(i, json!({ "x": x0, "y": y0, "w": x1 - x0, "h": y1 - y0 }));
                }
            }
        }
    }
    for (i, it) in items.iter().enumerate() {
        while let Some((at, title)) = hdr.peek() {
            if *at == i {
                lines.push(title.clone());
                hdr.next();
            } else {
                break;
            }
        }
        let r = refs_out[i].as_deref();
        let line = format!("{}{}", "  ".repeat(it.depth), line_of(it, r));
        let sig = signature(it);
        if r.is_none() {
            // Metin satırı: ref'siz, ama fark için imzası tutulur.
            new_items.insert(it.backend, (String::new(), sig.clone(), line.clone()));
        }
        if let Some(rf) = r {
            ref_table.insert(rf.to_string(), RefEntry { backend: it.backend, frame: it.frame.clone() });
            new_items.insert(it.backend, (rf.to_string(), sig, line.clone()));
            let mut e = json!({ "ref": rf, "role": it.role, "name": it.name });
            if let Some(v) = &it.value {
                e["value"] = json!(v);
            }
            for (k, v) in &it.props {
                match k.as_str() {
                    "checked" => e["checked"] = json!(v),
                    "disabled" => e["disabled"] = json!(true),
                    "focused" => e["focused"] = json!(true),
                    _ => {}
                }
            }
            if let Some(f) = &it.frame {
                e["frame"] = json!(f);
            }
            if let Some(b) = box_vals.get(&i) {
                e["box"] = b.clone();
            }
            elems.push(e);
        }
        lines.push(line);
    }
    while let Some((_, title)) = hdr.next() {
        lines.push(title.clone());
    }

    // Fark: önceki görüntü aynı sayfadan ve aynı gezinme sayacındaysa.
    let prev: Option<Snapshot> = page.with_state(|ps| ps.snap.clone()).flatten().filter(|s| s.nav_gen == nav_gen0 && s.interactive_only == interactive_only);
    let mut diff_json = Value::Null;
    let mut text = lines.join("\n");
    let mut out_elems = elems.clone();
    if diff {
        match &prev {
            Some(pv) => {
                let mut added = Vec::new();
                let mut changed = Vec::new();
                let mut removed = Vec::new();
                let mut dl: Vec<String> = Vec::new();
                for (b, (r, sig, line)) in &new_items {
                    match pv.items.get(b) {
                        None => {
                            if !r.is_empty() {
                                added.push(r.clone());
                            }
                            dl.push(format!("+ {}", line.trim_start()));
                        }
                        Some((_, psig, _)) if psig != sig => {
                            if !r.is_empty() {
                                changed.push(r.clone());
                            }
                            dl.push(format!("~ {}", line.trim_start()));
                        }
                        _ => {}
                    }
                }
                for (b, (r, _, line)) in &pv.items {
                    if !new_items.contains_key(b) {
                        if !r.is_empty() {
                            removed.push(r.clone());
                        }
                        dl.push(format!("- {}", line.trim_start()));
                    }
                }
                dl.sort();
                added.sort();
                changed.sort();
                removed.sort();
                text = if dl.is_empty() { "Önceki görüntüden fark yok.".to_string() } else { dl.join("\n") };
                out_elems.retain(|e| e["ref"].as_str().is_some_and(|r| added.iter().any(|a| a == r) || changed.iter().any(|a| a == r)));
                diff_json = json!({ "added": added, "removed": removed, "changed": changed, "unchanged": new_items.len().saturating_sub(dl.iter().filter(|l| !l.starts_with("- ")).count()) });
            }
            None => {
                diff_json = json!({ "full": true, "reason": "Önceki görüntü yok, sayfa değişti ya da süzgeç (interactive_only) farklı; tam görüntü verildi." });
            }
        }
    }

    // Tabloyu yaz (sürüm değişir).
    let count = elems.len();
    page.with_state(|ps| ps.snap = Some(Snapshot { version, nav_gen: nav_gen0, interactive_only, refs: ref_table, items: new_items }));
    let meta = page
        .call("Runtime.evaluate", json!({ "expression": "JSON.stringify({url: location.href, title: document.title})", "returnByValue": true }))
        .ok()
        .and_then(|r| r["result"]["value"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()))
        .unwrap_or(Value::Null);
    let mut res = json!({ "version": version, "url": meta["url"], "title": meta["title"], "count": count, "frames": frames.len(), "elements": out_elems, "text": text });
    if !diff_json.is_null() {
        res["diff"] = diff_json;
    }
    Ok(res)
}
