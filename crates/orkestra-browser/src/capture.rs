//! `browser.screenshot` ve `browser.pdf`.
//!
//! Ekran görüntüsü sonucu `orkestra-hands` `pc.screenshot` sonucuyla aynı biçimdedir:
//! `{image:{id,path,mime,width,height,bytes}, text}`; çekirdek/MCP `image.path` dosyasını okuyup
//! `image` öğesine çevirir. Dosyalar `image_dir` altında `img-<sayaç>-<ms>.png` adıyla durur;
//! `image_keep_s` saniyeden eskileri silinir.

use base64::Engine as _;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::engine::PageCtx;
use crate::protocol::{BResult, BrowserError, Settings};

/// PNG başlığından (IHDR) genişlik ve yükseklik.
pub fn png_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 24 || &b[1..4] != b"PNG" {
        return None;
    }
    Some((u32::from_be_bytes(b[16..20].try_into().ok()?), u32::from_be_bytes(b[20..24].try_into().ok()?)))
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn image_dir(s: &Settings) -> PathBuf {
    if s.image_dir.trim().is_empty() {
        std::env::temp_dir().join("orkestra-browser")
    } else {
        PathBuf::from(&s.image_dir)
    }
}

/// `keep_s` saniyeden eski `img-*.png` dosyalarını siler (yalnız bu klasörde, yalnız bu ada uyanlar).
fn cleanup_old(dir: &std::path::Path, keep_s: u64) {
    if keep_s == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let limit = std::time::Duration::from_secs(keep_s);
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if !(name.starts_with("img-") && name.ends_with(".png")) {
            continue;
        }
        let Ok(meta) = ent.metadata() else { continue };
        let age = meta.modified().ok().and_then(|m| SystemTime::now().duration_since(m).ok()).unwrap_or_default();
        if meta.is_file() && age > limit {
            let _ = std::fs::remove_file(ent.path());
        }
    }
}

fn dpr(page: &PageCtx) -> f64 {
    page.call("Runtime.evaluate", json!({ "expression": "window.devicePixelRatio", "returnByValue": true }))
        .ok()
        .and_then(|r| r["result"]["value"].as_f64())
        .filter(|d| *d > 0.0)
        .unwrap_or(1.0)
}

fn decode(b64: &str, what: &str) -> BResult<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| BrowserError::new("cdp_error", format!("{what}: veri çözülemedi: {e}")))
}

/// Görünen alan (varsayılan), `full_page: true` ya da `ref`/`selector` öğesi.
/// Uzun kenar `settings.image_long_edge` pikselden büyükse yakalama sırasında `clip.scale` ile küçültülür.
pub fn screenshot(page: &PageCtx, s: &Settings, p: &Value, counter: u64) -> BResult<Value> {
    let full = p.get("full_page").and_then(|v| v.as_bool()).unwrap_or(false);
    let has_target = ["ref", "selector"].iter().any(|k| p.get(*k).and_then(|v| v.as_str()).is_some_and(|x| !x.is_empty()));
    let long_edge = p.get("long_edge").and_then(|v| v.as_u64()).map(|v| v as u32).unwrap_or(s.image_long_edge);

    // Öğe kipinde önce öğeyi görünür alana getir.
    let target = if has_target { Some(crate::target::resolve_target(page, p)?) } else { None };
    let lm = page.call("Page.getLayoutMetrics", json!({}))?;
    let vv = &lm["cssVisualViewport"];
    let (px, py) = (vv["pageX"].as_f64().unwrap_or(0.0), vv["pageY"].as_f64().unwrap_or(0.0));
    let (mode, x, y, w, h) = if let Some(t) = &target {
        ("öğe", px + t.x - t.w / 2.0, py + t.y - t.h / 2.0, t.w, t.h)
    } else if full {
        let c = &lm["cssContentSize"];
        // Çok uzun sayfalarda doku sınırı: 16000 CSS pikseline kadar.
        ("tam sayfa", 0.0, 0.0, c["width"].as_f64().unwrap_or(0.0), c["height"].as_f64().unwrap_or(0.0).min(16000.0))
    } else {
        ("görünen alan", px, py, vv["clientWidth"].as_f64().unwrap_or(0.0), vv["clientHeight"].as_f64().unwrap_or(0.0))
    };
    if w < 1.0 || h < 1.0 {
        return Err(BrowserError::new("cdp_error", "Yakalanacak alanın boyutu sıfır."));
    }
    let ratio = dpr(page);
    let mut scale = if long_edge > 0 { (long_edge as f64 / (w.max(h) * ratio)).min(1.0) } else { 1.0 };
    let shot = |scale: f64| -> BResult<Vec<u8>> {
        let r = page.call(
            "Page.captureScreenshot",
            json!({ "format": "png", "fromSurface": true, "captureBeyondViewport": full, "clip": { "x": x, "y": y, "width": w, "height": h, "scale": scale } }),
        )?;
        decode(r["data"].as_str().unwrap_or(""), "Page.captureScreenshot")
    };
    let mut png = shot(scale)?;
    let (mut iw, mut ih) = png_size(&png).ok_or_else(|| BrowserError::new("cdp_error", "Page.captureScreenshot: PNG başlığı okunamadı."))?;
    // Tarayıcı ölçeği beklenenden farklı uyguladıysa bir kez düzelt.
    if long_edge > 0 && iw.max(ih) as f64 > long_edge as f64 * 1.02 {
        scale *= long_edge as f64 / iw.max(ih) as f64;
        png = shot(scale)?;
        (iw, ih) = png_size(&png).unwrap_or((iw, ih));
    }
    let dir = image_dir(s);
    std::fs::create_dir_all(&dir).map_err(|e| BrowserError::new("cdp_error", format!("Görüntü klasörü açılamadı ({}): {e}", dir.display())))?;
    let path = dir.join(format!("img-b{counter}-{}.png", now_ms()));
    std::fs::write(&path, &png).map_err(|e| BrowserError::new("cdp_error", format!("Görüntü dosyası yazılamadı ({}): {e}", path.display())))?;
    cleanup_old(&dir, s.image_keep_s);
    let url = page
        .call("Runtime.evaluate", json!({ "expression": "location.href", "returnByValue": true }))
        .ok()
        .and_then(|r| r["result"]["value"].as_str().map(|x| x.to_string()))
        .unwrap_or_default();
    let text = format!("Tarayıcı görüntüsü ({mode}): {iw}x{ih} piksel, ölçek {scale:.2}, sayfa: {url}");
    Ok(json!({
        "image": { "id": format!("b{counter}"), "path": path.display().to_string(), "mime": "image/png", "width": iw, "height": ih, "bytes": png.len() },
        "text": text, "mode": mode, "scale": scale, "url": url,
    }))
}

/// `Page.printToPDF`. Dosya `path` parametresine, yoksa indirme klasörüne yazılır.
/// Başsız (headless) tarayıcıda çalışır. Pencereli tarayıcıda `Page.printToPDF` desteklenmez:
/// bu durumda `unsupported` döner ve başsız kipi önerilir (pencereli kipte denenmedi: doğrulanamadı).
pub fn pdf(page: &PageCtx, s: &Settings, p: &Value) -> BResult<Value> {
    let r = page.call(
        "Page.printToPDF",
        json!({
            "printBackground": p.get("print_background").and_then(|v| v.as_bool()).unwrap_or(true),
            "landscape": p.get("landscape").and_then(|v| v.as_bool()).unwrap_or(false),
            "preferCSSPageSize": true,
        }),
    );
    let r = match r {
        Ok(r) => r,
        Err(e) if e.code == "cdp_error" && (e.message.contains("not implemented") || e.message.contains("PrintToPDF")) => {
            return Err(BrowserError::new("unsupported", "Pencereli tarayıcıda PDF alınamıyor. browser.headless ayarını aç ve browser.open komutunu yeniden çalıştır."));
        }
        Err(e) => return Err(e),
    };
    let bytes = decode(r["data"].as_str().unwrap_or(""), "Page.printToPDF")?;
    let path = match p.get("path").and_then(|v| v.as_str()).filter(|x| !x.is_empty()) {
        Some(x) => PathBuf::from(x),
        None => crate::launch::download_dir(s).join(format!("page-{}.pdf", now_ms())),
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&path, &bytes).map_err(|e| BrowserError::new("cdp_error", format!("PDF dosyası yazılamadı ({}): {e}", path.display())))?;
    Ok(json!({ "path": path.display().to_string(), "bytes": bytes.len(), "text": format!("PDF yazıldı: {} ({} bayt)", path.display(), bytes.len()) }))
}
