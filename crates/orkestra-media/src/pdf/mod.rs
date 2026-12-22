//! PDF komutları (`pdf.*`, MIMARI §16.2): okuma, görüntüye çevirme ve yazma `pdfium-render` ile (dinamik bağlama;
//! kitaplığın yeri `kitaplik.rs`), form alanları `lopdf` ile. `pdf.ocr` sayfayı görüntüye çevirir, okumayı
//! `crate::vision::ocr_image` yapar, görünmez metin katmanını bu modül ekler.
//!
//! Sözleşme (lib.rs `handle` bunu sağlar, burada yeniden denetlemeye gerek yok):
//! - Yazan komutta `params.output` HER ZAMAN doludur, girdi dosyasının kendisi değildir ve var olan bir dosya
//!   değildir (`pdf.split` için var olmayan bir klasör). Sonuç yalnız bu yola yazılır; girdi hiç açılıp yazılmaz.
//! - Cevapta sonucun `output` ve `sha256` alanı (`crate::outpath::sha256_file`) bulunur.
//! - `pdf.render` görüntüyü `settings.image_dir` altına yazar ve `image: {path, width, height, bytes, mime}` döner
//!   (MCP kapısı bunu ajana görüntü öğesi olarak verir).
//!
//! Bu modülde ek güvence: sonuç önce `<output>.part` adıyla yazılır, sonra adı değiştirilir; yazmadan hemen önce
//! `output` yeniden girdiyle karşılaştırılır (`guard_output`).
//!
//! Dosyalar: `kitaplik.rs` (Pdfium'u bulma ve bağlama), `oku.rs` (info, text, tables, render), `yaz.rs` (merge,
//! split, sayfa sil, döndür, sırala, metin ve görsel ekle), `form.rs` (form alanları, lopdf), `ocr.rs` (pdf.ocr),
//! `yazitipi.rs` (Windows yazı tipi seçimi ve glif denetimi).

pub mod form;
pub mod kitaplik;
pub mod ocr;
pub mod oku;
pub mod yaz;
pub mod yazitipi;

use crate::error::MediaError;
use crate::outpath;
use crate::protocol::Settings;
use crate::vision::{OcrEngine, TextBox};
use image::RgbaImage;
use pdfium_render::prelude::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Bu modülün komutları (lib.rs tablosu bunu kullanır).
pub const COMMANDS: &[&str] = &[
    "pdf.info",
    "pdf.text",
    "pdf.tables",
    "pdf.render",
    "pdf.merge",
    "pdf.split",
    "pdf.pages.delete",
    "pdf.pages.rotate",
    "pdf.pages.reorder",
    "pdf.add_text",
    "pdf.add_image",
    "pdf.form.fields",
    "pdf.form.fill",
    "pdf.ocr",
];

/// Varsayılan okuma motoru: `crate::vision::ocr_image` (vision modülü).
pub struct VisionOcr<'a>(pub &'a Settings);

impl OcrEngine for VisionOcr<'_> {
    fn recognize(&self, image: &RgbaImage) -> Result<Vec<TextBox>, MediaError> {
        crate::vision::ocr_image(image, self.0)
    }
}

pub fn handle(cmd: &str, params: &Value, settings: &Settings) -> Result<Value, MediaError> {
    handle_with(cmd, params, settings, &VisionOcr(settings))
}

/// `handle` ile aynı, okuma motoru verilir (sınama taklidi ya da başka motor). `params` lib.rs
/// `prepare_output`'tan geçmiş olmalıdır (yazan komutta `output` dolu).
pub fn handle_with(cmd: &str, params: &Value, settings: &Settings, ocr: &dyn OcrEngine) -> Result<Value, MediaError> {
    if !COMMANDS.contains(&cmd) {
        return Err(MediaError::new("unknown_command", format!("pdf modülü {cmd} komutunu bilmiyor")));
    }
    // Form komutları Pdfium'a gerek duymaz (lopdf).
    match cmd {
        "pdf.form.fields" => return form::fields(params),
        "pdf.form.fill" => return form::fill(params),
        _ => {}
    }
    let _work = kitaplik::WORK.lock().unwrap_or_else(|e| e.into_inner());
    let pdfium = kitaplik::pdfium(settings)?;
    match cmd {
        "pdf.info" => oku::info(pdfium, params),
        "pdf.text" => oku::text(pdfium, params, settings, ocr),
        "pdf.tables" => oku::tables(pdfium, params),
        "pdf.render" => oku::render(pdfium, params, settings),
        "pdf.merge" => yaz::merge(pdfium, params),
        "pdf.split" => yaz::split(pdfium, params),
        "pdf.pages.delete" => yaz::delete(pdfium, params),
        "pdf.pages.rotate" => yaz::rotate(pdfium, params),
        "pdf.pages.reorder" => yaz::reorder(pdfium, params),
        "pdf.add_text" => yaz::add_text(pdfium, params, settings),
        "pdf.add_image" => yaz::add_image(pdfium, params),
        "pdf.ocr" => ocr::ocr(pdfium, params, settings, ocr),
        _ => Err(MediaError::not_implemented(cmd)),
    }
}

// ---------------------------------------------------------------------------------------------
// Ortak yardımcılar
// ---------------------------------------------------------------------------------------------

pub(crate) fn pstr<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

pub(crate) fn pnum(params: &Value, key: &str) -> Option<f64> {
    params.get(key).and_then(Value::as_f64)
}

/// 1'den başlayan sayfa numarası (varsayılan `def`); belge sınırı içinde olmalı.
pub(crate) fn ppage(params: &Value, key: &str, def: u32, count: u32) -> Result<u32, MediaError> {
    let p = match params.get(key) {
        None | Some(Value::Null) => def,
        Some(v) => v.as_u64().filter(|n| *n >= 1).ok_or_else(|| MediaError::bad_params(format!("{key}: 1'den başlayan tam sayı olmalı")))? as u32,
    };
    if p > count {
        return Err(MediaError::new("bad_pages", format!("{key} = {p}, belgede {count} sayfa var")));
    }
    Ok(p)
}

pub(crate) fn input(params: &Value) -> Result<PathBuf, MediaError> {
    pstr(params, "input").map(PathBuf::from).ok_or_else(|| MediaError::bad_params("input gerekli"))
}

pub(crate) fn output(params: &Value) -> Result<PathBuf, MediaError> {
    pstr(params, "output").map(PathBuf::from).ok_or_else(|| MediaError::bad_params("output dolu değil (lib.rs prepare_output'tan geçmedi)"))
}

/// Sayfa aralığı: "1-3,5" → [1,2,3,5] (verilen sırada, tekrarsız). Boş ya da yoksa `None`.
pub fn parse_pages(spec: &str, count: u32) -> Result<Vec<u32>, MediaError> {
    let mut out: Vec<u32> = Vec::new();
    let bad = |m: String| MediaError::new("bad_pages", m);
    for part in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (part, part),
        };
        let a: u32 = a.parse().map_err(|_| bad(format!("sayfa aralığı okunamadı: \"{part}\"")))?;
        let b: u32 = b.parse().map_err(|_| bad(format!("sayfa aralığı okunamadı: \"{part}\"")))?;
        if a == 0 || b == 0 || a > b {
            return Err(bad(format!("sayfa aralığı geçersiz: \"{part}\" (1'den başlar, küçükten büyüğe)")));
        }
        if b > count {
            return Err(bad(format!("sayfa {b} yok: belgede {count} sayfa var")));
        }
        for p in a..=b {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    if out.is_empty() {
        return Err(bad(format!("sayfa aralığı boş: \"{spec}\"")));
    }
    Ok(out)
}

/// `pages` parametresi: verilmişse aralık, değilse bütün sayfalar.
pub(crate) fn pages_or_all(params: &Value, count: u32) -> Result<Vec<u32>, MediaError> {
    match pstr(params, "pages") {
        Some(s) => parse_pages(s, count),
        None => Ok((1..=count).collect()),
    }
}

pub(crate) fn perr(context: &str) -> impl Fn(PdfiumError) -> MediaError + '_ {
    move |e| MediaError::new("pdf_error", format!("{context}: {e}"))
}

/// PDF'i açar; şifreli dosyada `encrypted` hatası.
pub(crate) fn open<'a>(pdfium: &'a Pdfium, path: &Path) -> Result<PdfDocument<'a>, MediaError> {
    pdfium.load_pdf_from_file(path, None).map_err(|e| match e {
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => MediaError::new("encrypted", format!("PDF parola ile korunuyor: {}", path.display())),
        other => MediaError::new("bad_pdf", format!("PDF açılamadı ({}): {other}", path.display())),
    })
}

/// Yazmadan hemen önce son denetim: sonuç yolu girdilerden biri olamaz ve var olamaz.
pub(crate) fn guard_output(out: &Path, params: &Value) -> Result<(), MediaError> {
    for i in crate::inputs_of(params) {
        if outpath::same_file(&i, out) {
            return Err(MediaError::new("would_overwrite_input", format!("sonuç yolu girdi dosyasının kendisi: {}", out.display())));
        }
    }
    if out.exists() {
        return Err(MediaError::new("output_exists", format!("sonuç yolu zaten var: {} (üstüne yazılmaz)", out.display())));
    }
    Ok(())
}

fn part_path(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

/// Belgeyi `out` yoluna yazar (önce `.part`, sonra ad değişir) ve sha256'sını döner.
pub(crate) fn save(doc: &PdfDocument, out: &Path, params: &Value) -> Result<String, MediaError> {
    save_with_font(doc, out, params, None)
}

/// `save` ile aynı; yazı tipi gömüldüyse (`font` = dosya baytları ve yazılan metin) adı değişmeden önce
/// ToUnicode eşlemesi düzeltilir (`yazitipi::fix_to_unicode`).
pub(crate) fn save_with_font(doc: &PdfDocument, out: &Path, params: &Value, font: Option<(&[u8], &str)>) -> Result<String, MediaError> {
    guard_output(out, params)?;
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let part = part_path(out);
    let _ = std::fs::remove_file(&part);
    doc.save_to_file(&part).map_err(perr("PDF yazılamadı"))?;
    if let Some((data, text)) = font {
        if let Err(e) = yazitipi::fix_to_unicode(&part, data, text) {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
    }
    finish(&part, out)
}

/// `.part` dosyasını sonuç adına taşır ve özetini döner.
pub(crate) fn finish(part: &Path, out: &Path) -> Result<String, MediaError> {
    if out.exists() {
        let _ = std::fs::remove_file(part);
        return Err(MediaError::new("output_exists", format!("sonuç yolu yazma sırasında oluştu: {}", out.display())));
    }
    std::fs::rename(part, out)?;
    Ok(outpath::sha256_file(out)?)
}

pub(crate) fn part_of(out: &Path) -> PathBuf {
    part_path(out)
}

/// Yazan komutların ortak cevabı.
pub(crate) fn written(out: &Path, sha: String, extra: Value) -> Value {
    let mut v = json!({ "output": out.display().to_string(), "sha256": sha });
    if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
        for (k, x) in e {
            o.insert(k.clone(), x.clone());
        }
    }
    v
}
