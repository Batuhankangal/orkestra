//! Okuyan komutlar: `pdf.info`, `pdf.text`, `pdf.tables`, `pdf.render`. Hiçbiri girdi PDF'ine yazmaz;
//! `pdf.render` yalnız görüntü klasörüne (settings.image_dir) yeni bir dosya yazar.

use super::{input, open, pages_or_all, perr, pnum, ppage, pstr};
use crate::error::MediaError;
use crate::protocol::Settings;
use crate::vision::{OcrEngine, TextBox};
use image::RgbaImage;
use pdfium_render::prelude::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn r2(v: f32) -> f64 {
    ((v as f64) * 100.0).round() / 100.0
}

/// Bir sayfanın metni (satır sonu `\n`).
pub(crate) fn page_text(page: &PdfPage) -> Result<String, MediaError> {
    let t = page.text().map_err(perr("sayfa metni okunamadı"))?.all();
    Ok(t.replace("\r\n", "\n").replace('\r', "\n"))
}

pub fn info(pdfium: &Pdfium, params: &Value) -> Result<Value, MediaError> {
    let path = input(params)?;
    let bytes = std::fs::metadata(&path)?.len();
    let doc = match open(pdfium, &path) {
        Ok(d) => d,
        Err(e) if e.code == "encrypted" => {
            return Ok(json!({"pages": null, "page_sizes": [], "title": null, "author": null, "encrypted": true, "password_required": true, "has_form": null, "has_text": null, "bytes": bytes}));
        }
        Err(e) => return Err(e),
    };
    let pages = doc.pages();
    let n = pages.len();
    let mut sizes = Vec::new();
    let mut has_text = false;
    for i in 0..n {
        let page = pages.get(i).map_err(perr("sayfa açılamadı"))?;
        sizes.push(json!({"width": r2(page.width().value), "height": r2(page.height().value)}));
        if !has_text && page_text(&page)?.chars().any(|c| !c.is_whitespace()) {
            has_text = true;
        }
    }
    let meta = |t: PdfDocumentMetadataTagType| doc.metadata().get(t).map(|m| m.value().to_string()).filter(|s| !s.is_empty());
    let encrypted = !matches!(doc.permissions().security_handler_revision(), Ok(PdfSecurityHandlerRevision::Unprotected) | Err(_));
    let has_form = match super::form::field_count(&path) {
        Some(c) => c > 0,
        None => doc.form().is_some(),
    };
    Ok(json!({
        "pages": n,
        "page_sizes": sizes,
        "title": meta(PdfDocumentMetadataTagType::Title),
        "author": meta(PdfDocumentMetadataTagType::Author),
        "encrypted": encrypted,
        "has_form": has_form,
        "has_text": has_text,
        "bytes": bytes,
    }))
}

/// `ocr` seçeneği: "off" (varsayılan) ya da "auto" (metin katmanı olmayan sayfa okunur).
fn ocr_mode(params: &Value) -> Result<bool, MediaError> {
    match params.get("ocr") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::String(s)) => match s.trim() {
            "" | "off" => Ok(false),
            "auto" => Ok(true),
            o => Err(MediaError::bad_params(format!("ocr: \"off\" ya da \"auto\" olmalı (\"{o}\" verildi)"))),
        },
        Some(_) => Err(MediaError::bad_params("ocr: \"off\" ya da \"auto\" olmalı")),
    }
}

/// OCR için sayfa görüntüsünün çözünürlüğü.
pub(crate) const OCR_DPI: f32 = 200.0;

/// Okunan kutuları satır sırasıyla metne çevirir (üstten alta, soldan sağa).
pub(crate) fn boxes_text(boxes: &[TextBox]) -> String {
    let mut b: Vec<&TextBox> = boxes.iter().filter(|b| !b.text.trim().is_empty()).collect();
    b.sort_by_key(|x| (x.rect.y, x.rect.x));
    let mut lines: Vec<Vec<&TextBox>> = Vec::new();
    for x in b {
        match lines.last_mut() {
            Some(l) if {
                let f = l[0];
                let mid = x.rect.y + x.rect.h / 2;
                mid >= f.rect.y && mid <= f.rect.y + f.rect.h
            } => l.push(x),
            _ => lines.push(vec![x]),
        }
    }
    lines
        .into_iter()
        .map(|mut l| {
            l.sort_by_key(|x| x.rect.x);
            l.iter().map(|x| x.text.trim()).collect::<Vec<_>>().join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn text(pdfium: &Pdfium, params: &Value, settings: &Settings, ocr: &dyn OcrEngine) -> Result<Value, MediaError> {
    let path = input(params)?;
    let use_ocr = ocr_mode(params)?;
    let _ = settings;
    let doc = open(pdfium, &path)?;
    let pages = doc.pages();
    let list = pages_or_all(params, pages.len() as u32)?;
    let mut out = Vec::new();
    let mut chars = 0usize;
    let mut missing = false;
    for p in list {
        let page = pages.get((p - 1) as i32).map_err(perr("sayfa açılamadı"))?;
        let t = page_text(&page)?;
        let no_layer = !t.chars().any(|c| !c.is_whitespace());
        if no_layer && use_ocr {
            let img = render_rgba(&page, OCR_DPI)?;
            match ocr.recognize(&img) {
                Ok(boxes) => {
                    let ot = boxes_text(&boxes);
                    chars += ot.chars().count();
                    out.push(json!({"page": p, "text": ot, "no_text_layer": true, "ocr": true}));
                }
                Err(e) => {
                    missing = true;
                    out.push(json!({"page": p, "text": "", "no_text_layer": true, "ocr": false, "ocr_error": {"code": e.code, "message": e.message}}));
                }
            }
            continue;
        }
        if no_layer {
            missing = true;
        }
        chars += t.chars().count();
        out.push(json!({"page": p, "text": t, "no_text_layer": no_layer}));
    }
    let mut v = json!({"pages": out, "chars": chars});
    if missing {
        v["suggest"] = json!("pdf.ocr");
        v["note"] = json!("Metin katmanı olmayan sayfa var (taranmış olabilir): pdf.ocr okur ve aranabilir katman ekler, ya da pdf.text ocr=\"auto\".");
    }
    Ok(v)
}

// ---------------------------------------------------------------------------------------------
// Tablolar
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Glyph {
    c: char,
    x0: f32,
    x1: f32,
    y: f32,
    size: f32,
}

#[derive(Clone, Debug)]
struct Cell {
    text: String,
    x0: f32,
    x1: f32,
}

/// Sayfadaki karakterler satırlara, satırlar hücrelere bölünür.
fn page_lines(page: &PdfPage) -> Result<Vec<Vec<Cell>>, MediaError> {
    let text = page.text().map_err(perr("sayfa metni okunamadı"))?;
    let mut gl: Vec<Glyph> = Vec::new();
    for ch in text.chars().iter() {
        let Some(c) = ch.unicode_char() else { continue };
        if c.is_whitespace() || c.is_control() {
            continue;
        }
        let Ok(b) = ch.loose_bounds() else { continue };
        let y = ch.origin_y().map(|v| v.value).unwrap_or(b.bottom().value);
        let size = ch.scaled_font_size().value.max(1.0);
        gl.push(Glyph { c, x0: b.left().value, x1: b.right().value, y, size });
    }
    // Satırlar: taban çizgisi yakın olanlar (yazı boyunun 0,4'ü).
    gl.sort_by(|a, b| b.y.partial_cmp(&a.y).unwrap_or(std::cmp::Ordering::Equal));
    let mut rows: Vec<Vec<Glyph>> = Vec::new();
    for g in gl {
        match rows.last_mut() {
            Some(r) if (r[0].y - g.y).abs() <= 0.4 * r[0].size.max(g.size) => r.push(g),
            _ => rows.push(vec![g]),
        }
    }
    let mut lines = Vec::new();
    for mut r in rows {
        r.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));
        let mut cells: Vec<Cell> = Vec::new();
        let mut last_x1 = f32::MIN;
        for g in r {
            let gap = g.x0 - last_x1;
            match cells.last_mut() {
                // Hücre arası: yazı boyu kadar boşluk.
                Some(c) if gap <= g.size * 1.0 => {
                    if gap > g.size * 0.2 {
                        c.text.push(' ');
                    }
                    c.text.push(g.c);
                    c.x1 = c.x1.max(g.x1);
                }
                _ => cells.push(Cell { text: g.c.to_string(), x0: g.x0, x1: g.x1 }),
            }
            last_x1 = last_x1.max(g.x1);
        }
        lines.push(cells);
    }
    Ok(lines)
}

/// İki satırın sütunları hizalı mı: hücre sayısı aynı ve her hücre bir öncekinin sütunuyla örtüşüyor.
fn aligned(a: &[Cell], b: &[Cell], tol: f32) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.x0 - tol <= y.x1 && y.x0 - tol <= x.x1)
}

pub fn tables(pdfium: &Pdfium, params: &Value) -> Result<Value, MediaError> {
    let path = input(params)?;
    let doc = open(pdfium, &path)?;
    let pages = doc.pages();
    let list = pages_or_all(params, pages.len() as u32)?;
    let mut tables = Vec::new();
    for p in list {
        let page = pages.get((p - 1) as i32).map_err(perr("sayfa açılamadı"))?;
        let lines = page_lines(&page)?;
        let mut i = 0;
        while i < lines.len() {
            if lines[i].len() < 2 {
                i += 1;
                continue;
            }
            let mut j = i + 1;
            while j < lines.len() && aligned(&lines[i], &lines[j], 6.0) {
                j += 1;
            }
            if j - i >= 2 {
                let rows: Vec<Vec<String>> = lines[i..j].iter().map(|l| l.iter().map(|c| c.text.clone()).collect()).collect();
                tables.push(json!({"page": p, "rows": rows, "columns": lines[i].len()}));
                i = j;
            } else {
                i += 1;
            }
        }
    }
    let count = tables.len();
    Ok(json!({
        "tables": tables,
        "count": count,
        "method": "metin konumu: satır = aynı taban çizgisi, hücre = yazı boyundan geniş boşluk, tablo = aynı sayıda hizalı hücreli en az 2 ardışık satır (çizgi, birleşik hücre ve çok satırlı hücre okunmaz)",
    }))
}

// ---------------------------------------------------------------------------------------------
// Görüntüye çevirme
// ---------------------------------------------------------------------------------------------

/// Sayfanın piksel boyutu: nokta × dpi / 72, yuvarlanmış.
pub fn pixel_size(width_pt: f32, height_pt: f32, dpi: f32) -> (u32, u32) {
    (((width_pt * dpi / 72.0).round() as u32).max(1), ((height_pt * dpi / 72.0).round() as u32).max(1))
}

pub(crate) fn render_rgba(page: &PdfPage, dpi: f32) -> Result<RgbaImage, MediaError> {
    let (w, h) = pixel_size(page.width().value, page.height().value, dpi);
    let cfg = PdfRenderConfig::new().set_target_size(w as i32, h as i32).render_form_data(true);
    let bmp = page.render_with_config(&cfg).map_err(perr("sayfa görüntüye çevrilemedi"))?;
    let img = bmp.as_image().map_err(perr("görüntü alınamadı"))?;
    let mut rgba = img.to_rgba8();
    if rgba.width() != w || rgba.height() != h {
        rgba = image::imageops::resize(&rgba, w, h, image::imageops::FilterType::Triangle);
    }
    Ok(rgba)
}

fn image_dir(settings: &Settings) -> PathBuf {
    if !settings.image_dir.trim().is_empty() {
        PathBuf::from(settings.image_dir.trim())
    } else if !settings.home.trim().is_empty() {
        PathBuf::from(settings.home.trim()).join("media-images")
    } else {
        std::env::temp_dir().join("orkestra-media-images")
    }
}

fn free_name(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{base}.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 2..10_000u32 {
        let p = dir.join(format!("{base}-{n}.{ext}"));
        if !p.exists() {
            return p;
        }
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    dir.join(format!("{base}-{t}.{ext}"))
}

pub fn render(pdfium: &Pdfium, params: &Value, settings: &Settings) -> Result<Value, MediaError> {
    let path = input(params)?;
    let dpi = match pnum(params, "dpi") {
        None => 150.0,
        Some(d) if (36.0..=600.0).contains(&d) => d as f32,
        Some(d) => return Err(MediaError::bad_params(format!("dpi 36 ile 600 arasında olmalı ({d} verildi)"))),
    };
    let (fmt, ext, mime) = match pstr(params, "format").unwrap_or("png") {
        "png" => (image::ImageFormat::Png, "png", "image/png"),
        "jpeg" | "jpg" => (image::ImageFormat::Jpeg, "jpg", "image/jpeg"),
        o => return Err(MediaError::bad_params(format!("format png ya da jpeg olmalı (\"{o}\" verildi)"))),
    };
    let inline = crate::inline::from_params(params)?;
    let doc = open(pdfium, &path)?;
    let pages = doc.pages();
    let count = pages.len() as u32;
    // `pages` (aralık) verilirse her sayfa için bir öğe; verilmezse bugünkü tek sayfa cevabı.
    let many = match pstr(params, "pages") {
        Some(spec) => {
            if params.get("page").is_some_and(|v| !v.is_null()) {
                return Err(MediaError::bad_params("page ve pages birlikte verilmez"));
            }
            Some(super::parse_pages(spec, count)?)
        }
        None => None,
    };
    let list = match &many {
        Some(l) => l.clone(),
        None => vec![ppage(params, "page", 1, count)?],
    };
    let dir = image_dir(settings);
    std::fs::create_dir_all(&dir)?;
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "sayfa".into());
    let mut items: Vec<Value> = Vec::with_capacity(list.len());
    for p in list {
        let page = pages.get((p - 1) as i32).map_err(perr("sayfa açılamadı"))?;
        let img = render_rgba(&page, dpi)?;
        let out = free_name(&dir, &format!("{stem}-s{p}-{}dpi", dpi.round() as u32), ext);
        let part = super::part_of(&out);
        let saved = if fmt == image::ImageFormat::Jpeg {
            image::DynamicImage::ImageRgba8(img.clone()).to_rgb8().save_with_format(&part, fmt)
        } else {
            img.save_with_format(&part, fmt)
        };
        saved.map_err(|e| MediaError::new("io", format!("görüntü yazılamadı: {e}")))?;
        let sha = super::finish(&part, &out)?;
        let bytes = std::fs::metadata(&out)?.len();
        let mut v = json!({
            "image": {"path": out.display().to_string(), "width": img.width(), "height": img.height(), "bytes": bytes, "mime": mime},
            "page": p,
            "page_size": {"width": r2(page.width().value), "height": r2(page.height().value)},
            "sha256": sha,
        });
        if let (Some(opt), Some(o)) = (inline, v.as_object_mut()) {
            crate::inline::attach(o, &img, opt)?;
        }
        items.push(v);
    }
    if many.is_some() {
        return Ok(json!({ "pages": items, "dpi": dpi }));
    }
    let mut v = items.pop().unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.insert("dpi".into(), json!(dpi));
    }
    Ok(v)
}
