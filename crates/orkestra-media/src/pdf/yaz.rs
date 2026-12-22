//! Yazan komutlar: `pdf.merge`, `pdf.split`, `pdf.pages.delete|rotate|reorder`, `pdf.add_text`, `pdf.add_image`.
//! Girdi Pdfium ile yalnız okunur; sonuç `params.output` yoluna (`super::save`) yazılır.
//!
//! Sınır: birleştirme, bölme ve sıralama sayfaları yeni belgeye kopyalar (Pdfium sayfa aktarımı). Sayfa içeriği,
//! yazı tipleri ve görseller gelir; belge düzeyindeki yer imleri ve form alanları (AcroForm) yeni belgeye
//! taşınmaz. Sayfa silme, döndürme, metin ve görsel ekleme belgenin kendisi üzerinde çalışır ve bunları korur.

use super::{input, open, output, pages_or_all, parse_pages, perr, pnum, ppage, pstr, save, written, yazitipi};
use crate::error::MediaError;
use crate::protocol::Settings;
use pdfium_render::prelude::*;
use serde_json::{Value, json};
use std::path::Path;

pub fn merge(pdfium: &Pdfium, params: &Value) -> Result<Value, MediaError> {
    let inputs = crate::inputs_of(params);
    if inputs.len() < 2 {
        return Err(MediaError::bad_params("pdf.merge: en az 2 PDF gerekli (inputs)"));
    }
    let out = output(params)?;
    let mut dest = pdfium.create_new_pdf().map_err(perr("yeni PDF açılamadı"))?;
    let mut parts = Vec::new();
    for i in &inputs {
        let src = open(pdfium, i)?;
        let n = src.pages().len();
        dest.pages_mut().append(&src).map_err(perr("sayfalar eklenemedi"))?;
        parts.push(json!({"input": i.display().to_string(), "pages": n}));
    }
    let pages = dest.pages().len();
    let sha = save(&dest, &out, params)?;
    Ok(written(&out, sha, json!({"pages": pages, "parts": parts})))
}

fn copy_pages<'a>(pdfium: &'a Pdfium, src: &PdfDocument, list: &[u32]) -> Result<PdfDocument<'a>, MediaError> {
    let mut dest = pdfium.create_new_pdf().map_err(perr("yeni PDF açılamadı"))?;
    for p in list {
        let at = dest.pages().len();
        dest.pages_mut().copy_page_from_document(src, (*p - 1) as i32, at).map_err(perr("sayfa kopyalanamadı"))?;
    }
    Ok(dest)
}

pub fn split(pdfium: &Pdfium, params: &Value) -> Result<Value, MediaError> {
    let path = input(params)?;
    let out = output(params)?;
    if out.exists() {
        return Err(MediaError::new("output_exists", format!("sonuç klasörü zaten var: {}", out.display())));
    }
    let src = open(pdfium, &path)?;
    let count = src.pages().len() as u32;
    let ranges: Vec<String> = match params.get("ranges") {
        None | Some(Value::Null) => (1..=count).map(|p| p.to_string()).collect(),
        Some(Value::Array(a)) if !a.is_empty() => a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| MediaError::bad_params("ranges: her öğe \"1-3\" gibi bir metin olmalı"))).collect::<Result<_, _>>()?,
        Some(_) => return Err(MediaError::bad_params("ranges: boş olmayan dizi olmalı (\"1-3\", \"4\")")),
    };
    // Önce bütün aralıklar denetlenir: biri yanlışsa hiçbir dosya yazılmaz.
    let lists: Vec<Vec<u32>> = ranges.iter().map(|r| parse_pages(r, count)).collect::<Result<_, _>>()?;
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "parca".into());
    let part_dir = super::part_of(&out);
    let _ = std::fs::remove_dir_all(&part_dir);
    std::fs::create_dir_all(&part_dir)?;
    let mut names = Vec::new();
    for (r, list) in ranges.iter().zip(&lists) {
        let name = format!("{stem}-{}.pdf", r.replace([',', ' '], "_"));
        let doc = copy_pages(pdfium, &src, list)?;
        doc.save_to_file(&part_dir.join(&name)).map_err(perr("parça yazılamadı"))?;
        names.push((name, list.len()));
    }
    if out.exists() {
        let _ = std::fs::remove_dir_all(&part_dir);
        return Err(MediaError::new("output_exists", format!("sonuç klasörü yazma sırasında oluştu: {}", out.display())));
    }
    std::fs::rename(&part_dir, &out)?;
    let mut files = Vec::new();
    for (name, n) in names {
        let f = out.join(&name);
        files.push(json!({"path": f.display().to_string(), "pages": n, "sha256": crate::outpath::sha256_file(&f)?}));
    }
    let n = files.len();
    Ok(json!({"output": out.display().to_string(), "files": files, "count": n}))
}

pub fn delete(pdfium: &Pdfium, params: &Value) -> Result<Value, MediaError> {
    let path = input(params)?;
    let out = output(params)?;
    let spec = pstr(params, "pages").ok_or_else(|| MediaError::bad_params("pages gerekli: silinecek sayfalar \"2,4-5\""))?;
    let doc = open(pdfium, &path)?;
    let count = doc.pages().len() as u32;
    let mut del = parse_pages(spec, count)?;
    if del.len() as u32 >= count {
        return Err(MediaError::new("no_pages_left", format!("{count} sayfanın hepsi silinemez; en az bir sayfa kalmalı")));
    }
    del.sort_unstable_by(|a, b| b.cmp(a));
    for p in &del {
        doc.pages().get((*p - 1) as i32).map_err(perr("sayfa açılamadı"))?.delete().map_err(perr("sayfa silinemedi"))?;
    }
    let pages = doc.pages().len();
    let sha = save(&doc, &out, params)?;
    del.reverse();
    Ok(written(&out, sha, json!({"pages": pages, "deleted": del})))
}

fn rot_of(deg: u32) -> PdfPageRenderRotation {
    match deg % 360 {
        90 => PdfPageRenderRotation::Degrees90,
        180 => PdfPageRenderRotation::Degrees180,
        270 => PdfPageRenderRotation::Degrees270,
        _ => PdfPageRenderRotation::None,
    }
}

fn deg_of(r: PdfPageRenderRotation) -> u32 {
    match r {
        PdfPageRenderRotation::None => 0,
        PdfPageRenderRotation::Degrees90 => 90,
        PdfPageRenderRotation::Degrees180 => 180,
        PdfPageRenderRotation::Degrees270 => 270,
    }
}

pub fn rotate(pdfium: &Pdfium, params: &Value) -> Result<Value, MediaError> {
    let path = input(params)?;
    let out = output(params)?;
    let deg = params.get("degrees").and_then(Value::as_u64).filter(|d| matches!(d, 90 | 180 | 270)).ok_or_else(|| MediaError::bad_params("degrees 90, 180 ya da 270 olmalı"))? as u32;
    let doc = open(pdfium, &path)?;
    let count = doc.pages().len() as u32;
    let list = pages_or_all(params, count)?;
    let mut done = Vec::new();
    for p in &list {
        let mut page = doc.pages().get((*p - 1) as i32).map_err(perr("sayfa açılamadı"))?;
        let cur = page.rotation().map(deg_of).unwrap_or(0);
        let new = (cur + deg) % 360;
        page.set_rotation(rot_of(new));
        done.push(json!({"page": p, "rotation": new}));
    }
    let sha = save(&doc, &out, params)?;
    Ok(written(&out, sha, json!({"pages": count, "rotated": done})))
}

pub fn reorder(pdfium: &Pdfium, params: &Value) -> Result<Value, MediaError> {
    let path = input(params)?;
    let out = output(params)?;
    let order: Vec<u32> = params
        .get("order")
        .and_then(Value::as_array)
        .ok_or_else(|| MediaError::bad_params("order gerekli: yeni sıradaki sayfa numaraları [3, 1, 2]"))?
        .iter()
        .map(|v| v.as_u64().filter(|n| *n >= 1).map(|n| n as u32).ok_or_else(|| MediaError::bad_params("order: 1'den başlayan tam sayılar olmalı")))
        .collect::<Result<_, _>>()?;
    let src = open(pdfium, &path)?;
    let count = src.pages().len() as u32;
    let mut seen = order.clone();
    seen.sort_unstable();
    seen.dedup();
    if order.len() as u32 != count || seen.len() != order.len() || seen.last().copied().unwrap_or(0) > count {
        return Err(MediaError::new("bad_order", format!("order her sayfayı (1..{count}) tam bir kez içermeli; {} öğe verildi", order.len())));
    }
    let dest = copy_pages(pdfium, &src, &order)?;
    let sha = save(&dest, &out, params)?;
    Ok(written(&out, sha, json!({"pages": count, "order": order})))
}

/// "#rrggbb" → renk.
fn color(params: &Value) -> Result<PdfColor, MediaError> {
    let s = pstr(params, "color").unwrap_or("#000000");
    let h = s.trim_start_matches('#');
    let bad = || MediaError::bad_params(format!("color #rrggbb olmalı (\"{s}\" verildi)"));
    if h.len() != 6 {
        return Err(bad());
    }
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).map_err(|_| bad());
    Ok(PdfColor::new(b(0)?, b(2)?, b(4)?, 255))
}

pub fn add_text(pdfium: &Pdfium, params: &Value, settings: &Settings) -> Result<Value, MediaError> {
    let path = input(params)?;
    let out = output(params)?;
    let text = params.get("text").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).ok_or_else(|| MediaError::bad_params("text gerekli (boş olamaz)"))?;
    let size = pnum(params, "size").unwrap_or(12.0);
    if size < 1.0 {
        return Err(MediaError::bad_params("size en az 1 pt"));
    }
    let x = pnum(params, "x").unwrap_or(72.0) as f32;
    let y = pnum(params, "y").unwrap_or(72.0) as f32;
    let col = color(params)?;
    let explicit = pstr(params, "font").or(Some(settings.font.as_str()).filter(|s| !s.trim().is_empty()));
    // Glif denetimi PDF açılmadan önce: eksik harf varsa hiçbir şey yazılmaz.
    let font = yazitipi::choose(text, explicit)?;
    let mut doc = open(pdfium, &path)?;
    let count = doc.pages().len() as u32;
    let p = ppage(params, "page", 1, count)?;
    let token = doc.fonts_mut().load_true_type_from_bytes(&font.data, true).map_err(perr("yazı tipi yüklenemedi"))?;
    let mut page = doc.pages().get((p - 1) as i32).map_err(perr("sayfa açılamadı"))?;
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let mut obj = PdfPageTextObject::new(&doc, line, token, PdfPoints::new(size as f32)).map_err(perr("metin nesnesi kurulamadı"))?;
        obj.set_fill_color(col).map_err(perr("renk verilemedi"))?;
        obj.translate(PdfPoints::new(x), PdfPoints::new(y - (i as f32) * (size as f32) * 1.2)).map_err(perr("metin yerleştirilemedi"))?;
        page.objects_mut().add_text_object(obj).map_err(perr("metin sayfaya eklenemedi"))?;
    }
    drop(page);
    let sha = super::save_with_font(&doc, &out, params, Some((&font.data, text)))?;
    Ok(written(&out, sha, json!({"page": p, "font": font.path.display().to_string()})))
}

pub fn add_image(pdfium: &Pdfium, params: &Value) -> Result<Value, MediaError> {
    let path = input(params)?;
    let out = output(params)?;
    let img_path = pstr(params, "image").map(Path::new).ok_or_else(|| MediaError::bad_params("image gerekli: png ya da jpeg dosyasının yolu"))?;
    if !img_path.is_file() {
        return Err(MediaError::new("input_missing", format!("görsel dosyası yok: {}", img_path.display())));
    }
    let img = image::open(img_path).map_err(|e| MediaError::new("bad_image", format!("görsel okunamadı ({}): {e}", img_path.display())))?;
    let (iw, ih) = (img.width() as f32, img.height() as f32);
    let (w, h) = match (pnum(params, "width").map(|v| v as f32), pnum(params, "height").map(|v| v as f32)) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, w * ih / iw),
        (None, Some(h)) => (h * iw / ih, h),
        // Boyut verilmezse 1 piksel = 1 pt.
        (None, None) => (iw, ih),
    };
    if w < 1.0 || h < 1.0 {
        return Err(MediaError::bad_params("width ve height en az 1 pt"));
    }
    let x = pnum(params, "x").unwrap_or(72.0) as f32;
    let y = pnum(params, "y").unwrap_or(72.0) as f32;
    let doc = open(pdfium, &path)?;
    let count = doc.pages().len() as u32;
    let p = ppage(params, "page", 1, count)?;
    let mut page = doc.pages().get((p - 1) as i32).map_err(perr("sayfa açılamadı"))?;
    let mut obj = PdfPageImageObject::new_with_size(&doc, &img, PdfPoints::new(w), PdfPoints::new(h)).map_err(perr("görsel nesnesi kurulamadı"))?;
    obj.translate(PdfPoints::new(x), PdfPoints::new(y)).map_err(perr("görsel yerleştirilemedi"))?;
    page.objects_mut().add_image_object(obj).map_err(perr("görsel sayfaya eklenemedi"))?;
    drop(page);
    let sha = save(&doc, &out, params)?;
    Ok(written(&out, sha, json!({"page": p, "rect": {"x": x, "y": y, "width": w, "height": h}})))
}
