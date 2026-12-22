//! Ekran komutları: `pc.screens`, `pc.screenshot`, `pc.zoom`, `pc.cursor` (MIMARI §16.1).
//!
//! Her görüntü `engine.session.images` listesine `ImageMeta` olarak eklenir (en çok 32); tıklama
//! koordinatları bu kayıtla fiziksele çevrilir (`coords`). Ekran son görüntüden beri değişmediyse
//! (`force` yoksa) dosya yazılmaz ve `{"unchanged":true,"image_id":..}` döner.

use crate::backend::*;
use crate::coords;
use crate::engine::{Engine, ImageMeta};
use crate::image;
use crate::protocol::{HResult, HandsError, Settings};
use crate::util::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::time::Instant;

/// Oturumda tutulan görüntü kaydı sayısı.
pub const MAX_IMAGES: usize = 32;

pub fn handle(e: &Engine, cmd: &str, p: &Value, s: &Settings) -> Option<HResult<Value>> {
    Some(match cmd {
        "pc.screens" => screens(e),
        "pc.screenshot" => screenshot(e, p, s),
        "pc.zoom" => zoom(e, p, s),
        "pc.cursor" => cursor(e, p),
        _ => return None,
    })
}

fn rect_json(r: &Rect) -> Value {
    json!({ "x": r.x, "y": r.y, "w": r.w, "h": r.h })
}

/// `image` parametresi metin (`img-3`), sayı (`3`) ya da yok olabilir.
pub fn image_param(p: &Value) -> Option<String> {
    match p.get("image")? {
        Value::String(s) if !s.is_empty() => Some(if s.chars().all(|c| c.is_ascii_digit()) { format!("img-{s}") } else { s.clone() }),
        Value::Number(n) => n.as_u64().map(|n| format!("img-{n}")),
        _ => None,
    }
}

/// Verilen kimlikli görüntü kaydı; kimlik yoksa en son görüntü. Hiç görüntü yoksa `no_image`.
pub fn find_image(e: &Engine, id: Option<&str>) -> HResult<ImageMeta> {
    let list = e.session.images.lock().unwrap_or_else(|x| x.into_inner());
    match id {
        Some(id) => list.iter().find(|m| m.id == id).cloned().ok_or_else(|| {
            HandsError::new("unknown_image", format!("{id} adlı görüntü kaydı yok (en çok {MAX_IMAGES} görüntü tutulur). Yeni görüntü için pc.screenshot çağır."))
        }),
        None => list.last().cloned().ok_or_else(no_image),
    }
}

pub fn no_image() -> HandsError {
    HandsError::new("no_image", "Henüz görüntü yok: önce pc.screenshot çağır ya da `screen` ile ekranın kendi piksel koordinatını ver.")
}

fn screens(e: &Engine) -> HResult<Value> {
    let list = e.backend.screens()?;
    let v = coords::virtual_bounds(&list);
    let arr: Vec<Value> = list
        .iter()
        .map(|s| json!({ "id": s.id, "name": s.name, "x": s.rect.x, "y": s.rect.y, "w": s.rect.w, "h": s.rect.h, "scale": s.scale, "rotation": s.rotation, "primary": s.primary }))
        .collect();
    let text = format!(
        "{} ekran; sanal masaüstü x={}, y={}, {}x{} piksel. Birincil ekran: {}.",
        list.len(),
        v.x,
        v.y,
        v.w,
        v.h,
        list.iter().find(|s| s.primary).map(|s| s.id.as_str()).unwrap_or("yok")
    );
    Ok(json!({ "screens": arr, "virtual": rect_json(&v), "count": list.len(), "text": text }))
}

fn parse_region(p: &Value) -> HResult<Rect> {
    let r = p.get("region").filter(|v| v.is_object()).ok_or_else(|| HandsError::bad_params("`region` alanı gerekli: {x, y, w, h} (fiziksel piksel)."))?;
    let (x, y, w, h) = (need_i64(r, "x")?, need_i64(r, "y")?, need_i64(r, "w")?, need_i64(r, "h")?);
    if w <= 0 || h <= 0 {
        return Err(HandsError::bad_params("Bölgenin genişliği ve yüksekliği sıfırdan büyük olmalı."));
    }
    Ok(Rect::new(x as i32, y as i32, w as i32, h as i32))
}

/// Hedef: (yakalama hedefi, `unchanged` anahtarı, ImageMeta.target adı).
fn parse_target(p: &Value) -> HResult<(CaptureTarget, String, String)> {
    let t = p_str(p, "target").unwrap_or(if p.get("region").is_some_and(|v| v.is_object()) { "region" } else { "desktop" });
    match t {
        "desktop" => Ok((CaptureTarget::Desktop, "desktop".into(), "desktop".into())),
        "region" => {
            let r = parse_region(p)?;
            Ok((CaptureTarget::Region(r), format!("region:{},{},{},{}", r.x, r.y, r.w, r.h), "region".into()))
        }
        t if t.starts_with("screen:") && t[7..].chars().all(|c| c.is_ascii_digit()) && t.len() > 7 => Ok((CaptureTarget::Screen(t.to_string()), t.to_string(), t.to_string())),
        t if t.starts_with("w:") && t.len() > 2 => Ok((CaptureTarget::Window(t.to_string()), t.to_string(), t.to_string())),
        other => Err(HandsError::bad_params(format!("`target` desktop, screen:N, w:<pencere kimliği> ya da region olmalı; gelen: `{other}`."))),
    }
}

fn long_edge(p: &Value, s: &Settings) -> u32 {
    p_u64(p, "long_edge").map(|v| v.min(u32::MAX as u64) as u32).unwrap_or(s.image_long_edge)
}

fn image_json(m: &ImageMeta, bytes: usize) -> Value {
    json!({
        "id": m.id, "path": m.path, "mime": m.mime, "width": m.img_w, "height": m.img_h, "bytes": bytes,
        "target": m.target,
        "physical": { "x": m.origin.0, "y": m.origin.1, "w": m.phys_w, "h": m.phys_h },
        "scale": { "x": m.img_w as f64 / m.phys_w.max(1) as f64, "y": m.img_h as f64 / m.phys_h.max(1) as f64 },
    })
}

fn summary_text(m: &ImageMeta) -> String {
    let sc = m.img_w as f64 / m.phys_w.max(1) as f64;
    format!(
        "{}: {}x{} piksel (ölçek {:.2}; fiziksel {}x{}, sol üst {},{}); dosya: {}",
        m.id, m.img_w, m.img_h, sc, m.phys_w, m.phys_h, m.origin.0, m.origin.1, m.path
    )
}

/// Biçim ve kalite: `format` png (varsayılan) ya da jpeg/jpg; `quality` 1-100 (yalnız JPEG, varsayılan 80).
fn format_param(p: &Value) -> HResult<(image::Format, u8)> {
    let fmt = match p_str(p, "format") {
        None => image::Format::Png,
        Some(f) => image::Format::parse(f).ok_or_else(|| HandsError::bad_params(format!("`format` png ya da jpeg olmalı; gelen: `{f}`.")))?,
    };
    let quality = match p.get("quality") {
        None | Some(Value::Null) => image::DEFAULT_JPEG_QUALITY,
        Some(v) => match v.as_u64() {
            Some(q) if (1..=100).contains(&q) => q as u8,
            _ => return Err(HandsError::bad_params("`quality` 1 ile 100 arasında bir tam sayı olmalı.")),
        },
    };
    Ok((fmt, quality))
}

/// Aşama süreleri (ms): küçültme, kodlama, dosyaya yazma. Yakalama ve özet süresini çağıran ekler.
#[derive(Default, Clone, Copy)]
struct Stages {
    downscale_ms: f64,
    encode_ms: f64,
    write_ms: f64,
}

fn ms_since(t: Instant) -> f64 {
    (t.elapsed().as_secs_f64() * 1e6).round() / 1e3
}

/// Ham görüntüyü küçültür, seçilen biçimde kodlar, dosyaya yazar, eski dosyaları siler ve oturum listesine ekler.
fn store(e: &Engine, s: &Settings, raw: &RawImage, label: &str, le: u32, fmt: image::Format, quality: u8) -> HResult<(ImageMeta, usize, Stages)> {
    let t = Instant::now();
    let (iw, ih, rgba) = image::downscale(&raw.rgba, raw.width, raw.height, le);
    let downscale_ms = ms_since(t);
    let t = Instant::now();
    let bytes = image::encode(fmt, &rgba, iw, ih, quality)?;
    let encode_ms = ms_since(t);
    let t = Instant::now();
    let counter = e.session.image_counter.fetch_add(1, Ordering::SeqCst) + 1;
    let dir = image::resolve_dir(&s.image_dir);
    let path = image::write_image(&dir, counter, fmt, &bytes)?;
    image::cleanup_old(&dir, s.image_keep_s);
    let write_ms = ms_since(t);
    let meta = ImageMeta {
        id: format!("img-{counter}"),
        path: path.to_string_lossy().to_string(),
        origin: raw.origin,
        phys_w: raw.width,
        phys_h: raw.height,
        img_w: iw,
        img_h: ih,
        target: label.to_string(),
        mime: fmt.mime(),
    };
    let mut list = e.session.images.lock().unwrap_or_else(|x| x.into_inner());
    list.push(meta.clone());
    while list.len() > MAX_IMAGES {
        list.remove(0);
    }
    Ok((meta, bytes.len(), Stages { downscale_ms, encode_ms, write_ms }))
}

fn check_raw(raw: &RawImage) -> HResult<()> {
    if raw.width == 0 || raw.height == 0 || raw.rgba.len() != raw.width as usize * raw.height as usize * 4 {
        return Err(HandsError::new("capture_failed", "Yakalanan görüntünün boyutu ile piksel verisi uyuşmuyor."));
    }
    Ok(())
}

fn screenshot(e: &Engine, p: &Value, s: &Settings) -> HResult<Value> {
    let (fmt, quality) = format_param(p)?;
    let (target, key, label) = parse_target(p)?;
    let le = long_edge(p, s);
    let force = p_bool(p, "force").unwrap_or(false);
    let t = Instant::now();
    let raw = e.backend.capture(&target)?;
    let capture_ms = ms_since(t);
    check_raw(&raw)?;
    let t = Instant::now();
    let dig = image::digest(&raw.rgba, raw.width, raw.height);
    let digest_ms = ms_since(t);
    // Aynı hedef ve boyut için biçim/kalite farklıysa önceki görüntü yeniden kullanılmaz.
    let hkey = format!("shot:{key}|{le}|{}|{quality}", fmt.ext());
    if !force {
        let same = e.session.last_hash.lock().unwrap_or_else(|x| x.into_inner()).get(&hkey) == Some(&dig);
        if same {
            let (nw, nh) = image::target_size(raw.width, raw.height, le);
            let prev = e
                .session
                .images
                .lock()
                .unwrap_or_else(|x| x.into_inner())
                .iter()
                .rev()
                .find(|m| m.target == label && m.origin == raw.origin && (m.phys_w, m.phys_h) == (raw.width, raw.height) && (m.img_w, m.img_h) == (nw, nh) && m.mime == fmt.mime())
                .cloned();
            if let Some(m) = prev {
                return Ok(json!({
                    "unchanged": true, "image_id": m.id,
                    "text": format!("Ekran {} görüntüsünden beri değişmedi; yeni dosya yazılmadı.", m.id),
                }));
            }
        }
    }
    let (meta, bytes, st) = store(e, s, &raw, &label, le, fmt, quality)?;
    e.session.last_hash.lock().unwrap_or_else(|x| x.into_inner()).insert(hkey, dig);
    let timing = json!({ "capture": capture_ms, "digest": digest_ms, "downscale": st.downscale_ms, "encode": st.encode_ms, "write": st.write_ms });
    Ok(json!({ "image": image_json(&meta, bytes), "unchanged": false, "timing_ms": timing, "text": summary_text(&meta) }))
}

fn zoom(e: &Engine, p: &Value, s: &Settings) -> HResult<Value> {
    let le = long_edge(p, s);
    let (rect, from) = if p.get("region").is_some_and(|v| v.is_object()) {
        (parse_region(p)?, None)
    } else {
        let meta = find_image(e, image_param(p).as_deref())?;
        let (x, y, w, h) = (need_i64(p, "x")?, need_i64(p, "y")?, need_i64(p, "w")?, need_i64(p, "h")?);
        (coords::image_rect_to_physical(&meta, x, y, w, h)?, Some(meta.id))
    };
    // Kaynak görüntüyü büyütmek yerine bölgeyi yeniden, tam çözünürlükte yakala.
    let raw = e.backend.capture(&CaptureTarget::Region(rect))?;
    check_raw(&raw)?;
    let (meta, bytes, _) = store(e, s, &raw, "region", le, image::Format::Png, image::DEFAULT_JPEG_QUALITY)?;
    let mut out = json!({ "image": image_json(&meta, bytes), "unchanged": false, "text": summary_text(&meta) });
    out["from_image"] = from.map(Value::from).unwrap_or(Value::Null);
    Ok(out)
}

fn cursor(e: &Engine, p: &Value) -> HResult<Value> {
    let (x, y) = e.backend.cursor_pos()?;
    let screens = e.backend.screens().unwrap_or_default();
    let sc = coords::screen_of_point(&screens, x, y);
    let meta = match image_param(p) {
        Some(id) => Some(find_image(e, Some(&id))?),
        None => find_image(e, None).ok(),
    };
    let img = meta.as_ref().and_then(|m| coords::physical_to_image(m, x, y).map(|pt| (m.id.clone(), pt)));
    let text = format!(
        "İmleç x={x}, y={y}{}{}.",
        sc.map(|s| format!(" ({} ekranında)", s.id)).unwrap_or_default(),
        img.as_ref().map(|(id, (ix, iy))| format!("; {id} görüntüsünde {ix},{iy}")).unwrap_or_default()
    );
    Ok(json!({
        "x": x, "y": y,
        "screen": sc.map(|s| s.id.clone()),
        "screen_x": sc.map(|s| x - s.rect.x),
        "screen_y": sc.map(|s| y - s.rect.y),
        "image_id": img.as_ref().map(|(id, _)| id.clone()),
        "image_x": img.as_ref().map(|(_, (ix, _))| *ix),
        "image_y": img.as_ref().map(|(_, (_, iy))| *iy),
        "text": text,
    }))
}
