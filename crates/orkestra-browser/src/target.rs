//! Eylem hedefi çözümleme: eylem komutlarının (tıklama, yazma, sürükleme...) ortak temeli.
//!
//! `resolve_target(page, params)` üç hedef biçimini tek sonuca çevirir (öncelik sırası bu sıradadır):
//! 1. `ref`: son `browser.snapshot` içindeki `eN`. Ref tabloda yoksa, sayfa gezindiyse ya da öğe artık
//!    DOM'da değilse `stale_ref` ("Sayfa değişti, yeniden görüntü al (browser.snapshot)."). Yanlış
//!    öğeye ASLA düşülmez: ref numarası yeniden kullanılmaz.
//! 2. `selector`: CSS seçici. Önce belgede, bulunamazsa açık gölge köklerde ve aynı kaynaklı
//!    iframe belgelerinde aranır (ilk eşleşme). Geçersiz seçici `bad_params`, eşleşme yoksa `not_found`.
//! 3. `x`, `y`: görünür alan koordinatı (CSS pikseli).
//!
//! Sonuç koordinatları ana çerçevenin GÖRÜNÜR ALANINA göredir (CSS pikseli, sol üst = 0,0): bu,
//! `Input.dispatchMouseEvent` ve `Input.dispatchTouchEvent` alanlarının beklediği koordinattır
//! (sayfa koordinatı için `Page.getLayoutMetrics` içindeki `cssVisualViewport.pageX/pageY` eklenir).
//! `ref` ve `selector` için öğe önce `DOM.scrollIntoViewIfNeeded` ile görünür alana getirilir; sonra
//! `DOM.getContentQuads` ile merkez bulunur. Eylem komutu `x`,`y` ile `Input.dispatchMouseEvent` çağırır.

use serde_json::{json, Value};

use crate::engine::PageCtx;
use crate::protocol::{BResult, BrowserError};

#[derive(Clone, Debug)]
pub struct Target {
    /// Merkez noktası (görünür alan, CSS pikseli).
    pub x: f64,
    pub y: f64,
    /// Öğenin kutusu (koordinat hedefinde 0).
    pub w: f64,
    pub h: f64,
    pub backend_node_id: Option<i64>,
    /// `ref` | `selector` | `point`.
    pub source: &'static str,
}

impl Target {
    pub fn to_json(&self) -> Value {
        json!({ "x": self.x, "y": self.y, "w": self.w, "h": self.h, "backend_node_id": self.backend_node_id, "source": self.source })
    }
}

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

/// Hedefi çözer ve öğeyi görünür alana getirir. Bkz. modül belgesi.
pub fn resolve_target(page: &PageCtx, params: &Value) -> BResult<Target> {
    if let Some(r) = params.get("ref").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        return by_ref(page, r);
    }
    if let Some(sel) = params.get("selector").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        return by_selector(page, sel);
    }
    if let (Some(x), Some(y)) = (params.get("x").and_then(|v| v.as_f64()), params.get("y").and_then(|v| v.as_f64())) {
        let backend = page
            .call("DOM.getNodeForLocation", json!({ "x": x.round() as i64, "y": y.round() as i64, "includeUserAgentShadowDOM": false }))
            .ok()
            .and_then(|r| r["backendNodeId"].as_i64());
        return Ok(Target { x, y, w: 0.0, h: 0.0, backend_node_id: backend, source: "point" });
    }
    Err(BrowserError::bad_params("Hedef gerekli: ref, selector ya da x ile y ver."))
}

fn by_ref(page: &PageCtx, r: &str) -> BResult<Target> {
    let cur = page.nav_gen();
    let entry = page
        .with_state(|ps| ps.snap.as_ref().filter(|s| s.nav_gen == cur).and_then(|s| s.refs.get(r).cloned()))
        .flatten()
        .ok_or_else(BrowserError::stale_ref)?;
    locate(page, entry.backend, "ref").map_err(|e| if e.code == "cdp_error" { BrowserError::stale_ref() } else { e })
}

fn by_selector(page: &PageCtx, sel: &str) -> BResult<Target> {
    let sel_js = serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".into());
    let expr = format!("{DEEP_QUERY}({sel_js})");
    let r = page.call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": false }))?;
    if r.get("exceptionDetails").is_some() {
        return Err(BrowserError::bad_params(format!("Geçersiz CSS seçici: {sel}")));
    }
    let Some(obj) = r["result"]["objectId"].as_str() else {
        return Err(BrowserError::not_found(format!("Seçiciye uyan öğe yok: {sel}")));
    };
    let d = page.call("DOM.describeNode", json!({ "objectId": obj }));
    let _ = page.call("Runtime.releaseObject", json!({ "objectId": obj }));
    let backend = d?["node"]["backendNodeId"].as_i64().ok_or_else(|| BrowserError::not_found(format!("Seçiciye uyan öğe çözülemedi: {sel}")))?;
    locate(page, backend, "selector")
}

fn locate(page: &PageCtx, backend: i64, source: &'static str) -> BResult<Target> {
    page.call("DOM.scrollIntoViewIfNeeded", json!({ "backendNodeId": backend }))?;
    let q = page.call("DOM.getContentQuads", json!({ "backendNodeId": backend }))?;
    let quads = q["quads"].as_array().cloned().unwrap_or_default();
    for quad in quads {
        let n: Vec<f64> = quad.as_array().map(|a| a.iter().filter_map(|v| v.as_f64()).collect()).unwrap_or_default();
        if n.len() < 8 {
            continue;
        }
        let xs = [n[0], n[2], n[4], n[6]];
        let ys = [n[1], n[3], n[5], n[7]];
        let (x0, x1) = (xs.iter().cloned().fold(f64::MAX, f64::min), xs.iter().cloned().fold(f64::MIN, f64::max));
        let (y0, y1) = (ys.iter().cloned().fold(f64::MAX, f64::min), ys.iter().cloned().fold(f64::MIN, f64::max));
        if (x1 - x0) * (y1 - y0) < 1.0 {
            continue;
        }
        return Ok(Target { x: (x0 + x1) / 2.0, y: (y0 + y1) / 2.0, w: x1 - x0, h: y1 - y0, backend_node_id: Some(backend), source });
    }
    Err(BrowserError::not_found("Öğenin görünür kutusu yok (gizli ya da boyutsuz)."))
}
