//! `pdf.ocr`: taranmış sayfa → görüntü (`OCR_DPI`) → okuma motoru (`OcrEngine`; varsayılanı
//! `crate::vision::ocr_image`) → her kutu için görünmez metin (render mode 3, `Invisible`) aynı yere yazılır.
//! Yazı tipi gömülür (Türkçe harfler için CID TrueType; `yazitipi.rs`). Metin katmanı zaten olan sayfa okunmaz
//! (`skipped`), çünkü üstüne ikinci katman yazmak aramayı bozar.
//!
//! Konum: kutu piksel → nokta (× 72 / dpi), y ekseni ters çevrilir (görüntüde üstten, PDF'te alttan). Metin
//! kutunun genişliğine yatay ölçekle oturtulur. Sınır: döndürülmüş (/Rotate) sayfada konum döndürülmez.

use super::oku::{OCR_DPI, boxes_text, page_text, render_rgba};
use super::{input, open, output, pages_or_all, perr, written, yazitipi};
use crate::error::MediaError;
use crate::protocol::Settings;
use crate::vision::{OcrEngine, TextBox};
use pdfium_render::prelude::*;
use serde_json::{Value, json};

pub fn ocr(pdfium: &Pdfium, params: &Value, settings: &Settings, engine: &dyn OcrEngine) -> Result<Value, MediaError> {
    let path = input(params)?;
    let out = output(params)?;
    let mut doc = open(pdfium, &path)?;
    let count = doc.pages().len() as u32;
    let list = pages_or_all(params, count)?;
    // 1. Okuma (belgeye dokunmadan).
    let mut read: Vec<(u32, Vec<TextBox>, f32)> = Vec::new();
    let mut skipped = Vec::new();
    for p in &list {
        let page = doc.pages().get((*p - 1) as i32).map_err(perr("sayfa açılamadı"))?;
        if page_text(&page)?.chars().any(|c| !c.is_whitespace()) {
            skipped.push(json!({"page": p, "reason": "has_text_layer"}));
            continue;
        }
        let img = render_rgba(&page, OCR_DPI)?;
        let boxes = engine.recognize(&img)?;
        read.push((*p, boxes, page.height().value));
    }
    // 2. Yazı tipi: bütün okunan metnin harfleri bulunmalı.
    let all: String = read.iter().flat_map(|(_, b, _)| b.iter().map(|x| x.text.as_str())).collect::<Vec<_>>().join(" ");
    let mut pages_out = Vec::new();
    let mut font_path = None;
    let mut font_data: Option<Vec<u8>> = None;
    if all.chars().any(|c| !c.is_whitespace()) {
        let explicit = Some(settings.font.as_str()).filter(|s| !s.trim().is_empty());
        let font = yazitipi::choose(&all, explicit)?;
        let token = doc.fonts_mut().load_true_type_from_bytes(&font.data, true).map_err(perr("yazı tipi yüklenemedi"))?;
        font_path = Some(font.path.display().to_string());
        font_data = Some(font.data.clone());
        let k = 72.0 / OCR_DPI;
        for (p, boxes, page_h) in &read {
            let mut page = doc.pages().get((*p - 1) as i32).map_err(perr("sayfa açılamadı"))?;
            for b in boxes.iter().filter(|b| !b.text.trim().is_empty() && b.rect.w > 0 && b.rect.h > 0) {
                let (x, w, h) = (b.rect.x as f32 * k, b.rect.w as f32 * k, b.rect.h as f32 * k);
                let y_bottom = page_h - (b.rect.y + b.rect.h) as f32 * k;
                let size = (h * 0.85).max(1.0);
                let mut obj = PdfPageTextObject::new(&doc, b.text.trim(), token, PdfPoints::new(size)).map_err(perr("metin nesnesi kurulamadı"))?;
                obj.set_render_mode(PdfPageTextRenderMode::Invisible).map_err(perr("görünmez kip verilemedi"))?;
                if let Ok(tw) = obj.width() {
                    if tw.value > 0.0 {
                        obj.scale(w / tw.value, 1.0).map_err(perr("metin ölçeklenemedi"))?;
                    }
                }
                // Taban çizgisi kutunun altından inen harf payı kadar yukarıda.
                obj.translate(PdfPoints::new(x), PdfPoints::new(y_bottom + h * 0.2)).map_err(perr("metin yerleştirilemedi"))?;
                page.objects_mut().add_text_object(obj).map_err(perr("metin sayfaya eklenemedi"))?;
            }
        }
    }
    for (p, boxes, _) in &read {
        pages_out.push(json!({"page": p, "text": boxes_text(boxes), "boxes": boxes, "dpi": OCR_DPI}));
    }
    let sha = super::save_with_font(&doc, &out, params, font_data.as_deref().map(|d| (d, all.as_str())))?;
    Ok(written(&out, sha, json!({"pages": pages_out, "skipped": skipped, "font": font_path})))
}
