//! Pdfium kitaplığını bulma ve bağlama (süreç başına bir kez).
//!
//! Arama sırası (ilk bulunan kullanılır):
//! 1. Ortam değişkeni `ORKESTRA_PDFIUM`: `pdfium.dll` dosyasının kendisi ya da onu taşıyan klasör.
//! 2. Ayar `media.pdfium_path` (çekirdek `settings` içinde `pdfium_path` olarak gönderirse; `Settings.extra`).
//! 3. `settings.pdfium_dir` (çekirdek katalog klasörünü verir): `<klasör>/pdfium.dll`, `<klasör>/bin/pdfium.dll`.
//!
//! Klasör verilen yerde `bin/pdfium.dll` de aranır: bblanchon paketi (.tgz) açılınca kitaplık `bin/` altındadır.
//! Bulunamazsa ya da yüklenemezse `pdfium_missing` hatası tek adımla döner. Bağlama süreç genelidir
//! (pdfium-render bağları bir kez kurar; ikinci yol kabul etmez): ilk başarılı bağlama sürecin sonuna dek kalır.

use crate::error::MediaError;
use crate::protocol::Settings;
use pdfium_render::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Katalogdaki Pdfium satırının kimliği (`registry/image-models.toml`).
pub const CATALOG_ID: &str = "pdfium-win-x64";

static PDFIUM: OnceLock<Pdfium> = OnceLock::new();
static BIND: Mutex<()> = Mutex::new(());
/// Pdfium iş parçacığı güvenli değil: her `pdf.*` komutu bu kilidi baştan sona tutar.
pub static WORK: Mutex<()> = Mutex::new(());

fn dll_in(p: &Path) -> Option<PathBuf> {
    if p.is_file() {
        return Some(p.to_path_buf());
    }
    if p.is_dir() {
        for c in [p.join("pdfium.dll"), p.join("bin").join("pdfium.dll"), p.join("lib").join("bin").join("pdfium.dll"), p.join(CATALOG_ID).join("bin").join("pdfium.dll")] {
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

/// Kitaplık dosyasının yolu (bağlamadan). Hangi yerlere bakıldığı hata iletisine yazılır.
pub fn find(settings: &Settings) -> Result<PathBuf, MediaError> {
    let mut looked: Vec<String> = Vec::new();
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(v) = std::env::var("ORKESTRA_PDFIUM") {
        if !v.trim().is_empty() {
            cands.push(PathBuf::from(v.trim()));
        }
    }
    if let Some(v) = settings.extra.get("pdfium_path").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        cands.push(PathBuf::from(v));
    }
    if !settings.pdfium_dir.trim().is_empty() {
        cands.push(PathBuf::from(settings.pdfium_dir.trim()));
    }
    for c in &cands {
        if let Some(d) = dll_in(c) {
            return Ok(d);
        }
        looked.push(c.display().to_string());
    }
    let tgz_hint = cands.iter().any(|c| c.join("pdfium-win-x64.tgz").is_file());
    Err(missing(&format!(
        "Pdfium kitaplığı (pdfium.dll) bulunamadı{}{}",
        if looked.is_empty() { String::new() } else { format!("; bakılan yerler: {}", looked.join(", ")) },
        if tgz_hint { "; pdfium-win-x64.tgz var ama açılmamış" } else { "" }
    )))
}

fn missing(why: &str) -> MediaError {
    MediaError::new("pdfium_missing", format!("{why}. Tek adım: `image.models.pull {{\"model\": \"{CATALOG_ID}\"}}` (ya da ORKESTRA_PDFIUM ortam değişkenine pdfium.dll yolunu yazın)."))
}

/// Bağlı Pdfium (ilk çağrıda bağlar).
pub fn pdfium(settings: &Settings) -> Result<&'static Pdfium, MediaError> {
    if let Some(p) = PDFIUM.get() {
        return Ok(p);
    }
    let _g = BIND.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = PDFIUM.get() {
        return Ok(p);
    }
    let dll = find(settings)?;
    let b = Pdfium::bind_to_library(&dll).map_err(|e| missing(&format!("Pdfium kitaplığı yüklenemedi ({}): {e}", dll.display())))?;
    let _ = PDFIUM.set(Pdfium::new(b));
    PDFIUM.get().ok_or_else(|| missing("Pdfium bağlanamadı"))
}
