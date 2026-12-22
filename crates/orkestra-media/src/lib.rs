//! `orkestra-media`: görsel ve PDF programının kitaplığı (MIMARI §16.2).
//!
//! Modüller:
//! - `protocol`, `error`, `outpath`: protokol, hata ve sonuç yolu (iskelet işi; `outpath.rs` çekirdekte de
//!   `#[path]` ile kullanılır, yalnız std ve sha2'ye dayanır).
//! - `pdf`: bütün `pdf.*` komutları (`pdf::handle`).
//! - `vision`: `image.text.find`, `image.text.replace` ve `pdf.ocr`'nin okuma kısmı (`vision::handle`, `vision::ocr_image`).
//!
//! `handle` tek giriş kapısıdır: komutu tablodan bulur ve yazan komutta özgün dosyayı koruyan denetimi
//! İŞLEYİCİDEN ÖNCE yapar (`prepare_output`): girdi var olmalı, `output` boşsa girdinin yanına
//! `media.output_name` kalıbıyla yeni ad verilir, `output` girdi dosyalarından biri ya da var olan bir dosya
//! olamaz. Böylece hiçbir işleyici özgün dosyanın üstüne yazamaz.

pub mod error;
pub mod inline;
pub mod outpath;
pub mod pdf;
pub mod protocol;
pub mod vision;

// Bağımlılıklar pdf/ ve vision/ dolunca kullanılır; o güne dek "kullanılmayan bağımlılık" uyarısı susar.
use ab_glyph as _;
use lopdf as _;
use ndarray as _;
use ort as _;
use pdfium_render as _;
use ttf_parser as _;

pub use error::MediaError;
pub use protocol::Settings;

use serde_json::Value;
use std::path::PathBuf;

/// Komutun işleyici modülü.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Module {
    Pdf,
    Vision,
}

/// Bu programın yürüttüğü komutlar (defterdeki `image.*` komutlarının öbürleri çekirdektedir:
/// modeller, motor ve iş tablosu `media.rs`, düzenleme ve üretim `media_engine.rs`).
pub fn module_of(cmd: &str) -> Option<Module> {
    if pdf::COMMANDS.contains(&cmd) {
        Some(Module::Pdf)
    } else if vision::COMMANDS.contains(&cmd) {
        Some(Module::Vision)
    } else {
        None
    }
}

/// Bütün komutlar, tablo sırasıyla.
pub fn commands() -> Vec<&'static str> {
    pdf::COMMANDS.iter().chain(vision::COMMANDS.iter()).copied().collect()
}

/// Sonuç dosyası yazan komutlar (öbürleri yalnız okur; `pdf.render` görüntüyü veri klasörüne yazar).
pub const WRITES: &[&str] = &[
    "pdf.merge",
    "pdf.split",
    "pdf.pages.delete",
    "pdf.pages.rotate",
    "pdf.pages.reorder",
    "pdf.add_text",
    "pdf.add_image",
    "pdf.form.fill",
    "pdf.ocr",
    "image.text.replace",
];

/// Sonuç yolunun uzantısı: `pdf.split` bir klasördür (`-`), öbürleri girdinin uzantısını alır.
pub fn output_ext(cmd: &str) -> &'static str {
    if cmd == "pdf.split" { "-" } else { "" }
}

/// Komutun girdi dosyaları (`input` ya da `inputs`).
pub fn inputs_of(params: &Value) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Some(s) = params.get("input").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        out.push(PathBuf::from(s));
    }
    for s in params.get("inputs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        out.push(PathBuf::from(s));
    }
    out
}

/// Yazan komutun sonuç yolunu hazırlar ve özgün dosyayı korur. Dönen parametrelerde `output` doludur.
/// Okuyan komutta yalnız girdinin varlığı denetlenir.
pub fn prepare_output(cmd: &str, params: &Value, settings: &Settings) -> Result<Value, MediaError> {
    let inputs = inputs_of(params);
    if inputs.is_empty() {
        return Err(MediaError::bad_params(format!("{cmd}: input (ya da inputs) gerekli")));
    }
    for i in &inputs {
        if !i.is_file() {
            return Err(MediaError::new("input_missing", format!("girdi dosyası yok: {}", i.display())));
        }
    }
    if !WRITES.contains(&cmd) {
        return Ok(params.clone());
    }
    let mut p = params.clone();
    let given = params.get("output").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
    let out = match given {
        Some(o) => {
            if inputs.iter().any(|i| outpath::same_file(i, &o)) {
                return Err(MediaError::new("would_overwrite_input", format!("sonuç yolu girdi dosyasının kendisi: {} (özgün dosya değişmez; output vermeyin ya da başka yol verin)", o.display())));
            }
            if o.exists() {
                return Err(MediaError::new("output_exists", format!("sonuç yolu zaten var: {} (üstüne yazılmaz)", o.display())));
            }
            o
        }
        None => outpath::next_path(&inputs[0], &settings.output_name, output_ext(cmd)),
    };
    if let Some(o) = p.as_object_mut() {
        o.insert("output".into(), Value::String(out.display().to_string()));
    }
    Ok(p)
}

/// Bir isteği yürütür: `media.ping`, sonra tablo (önce `prepare_output`, sonra modülün `handle`'ı).
pub fn handle(cmd: &str, params: &Value, settings: &Settings) -> Result<Value, MediaError> {
    if cmd == "media.ping" {
        return Ok(serde_json::json!({ "pong": true, "commands": commands() }));
    }
    let module = module_of(cmd).ok_or_else(|| MediaError::new("unknown_command", format!("orkestra-media {cmd} komutunu bilmiyor")))?;
    let p = prepare_output(cmd, params, settings)?;
    match module {
        Module::Pdf => pdf::handle(cmd, &p, settings),
        Module::Vision => vision::handle(cmd, &p, settings),
    }
}

/// Girdi dosyalarının özetleri (sınama ve kayıt için): (yol, sha256).
pub fn input_digests(params: &Value) -> Vec<(PathBuf, String)> {
    inputs_of(params).into_iter().filter_map(|p| outpath::sha256_file(&p).ok().map(|h| (p, h))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("orkestra-media-lib-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_table_has_the_seventeen_program_commands_once() {
        let c = commands();
        assert_eq!(c.len(), 17, "{c:?}");
        let mut s = c.clone();
        s.sort();
        s.dedup();
        assert_eq!(s.len(), 17);
        for w in WRITES {
            assert!(module_of(w).is_some(), "{w}");
        }
        assert_eq!(module_of("pdf.ocr"), Some(Module::Pdf));
        assert_eq!(module_of("image.text.find"), Some(Module::Vision));
        assert_eq!(module_of("image.preview"), Some(Module::Vision));
        assert_eq!(module_of("image.edit"), None, "image.edit is the core's (media_engine.rs)");
    }

    #[test]
    fn output_is_never_the_input_and_the_input_bytes_stay() {
        let d = tmp("guard");
        let input = d.join("rapor.pdf");
        std::fs::write(&input, b"%PDF-1.4 ozgun").unwrap();
        let before = outpath::sha256_file(&input).unwrap();
        let s = Settings { output_name: "{ad}.duzenlendi".into(), ..Default::default() };
        // output == input: refused before any handler runs.
        let e = handle("pdf.pages.delete", &json!({"input": input.display().to_string(), "pages": "1", "output": input.display().to_string()}), &s).unwrap_err();
        assert_eq!(e.code, "would_overwrite_input", "{e:?}");
        // Same file written another way (case) is refused too on Windows.
        if cfg!(windows) {
            let other = d.join("RAPOR.PDF");
            let e = handle("pdf.pages.delete", &json!({"input": input.display().to_string(), "pages": "1", "output": other.display().to_string()}), &s).unwrap_err();
            assert_eq!(e.code, "would_overwrite_input", "{e:?}");
        }
        // An existing other file is refused.
        let exists = d.join("baska.pdf");
        std::fs::write(&exists, b"x").unwrap();
        let e = handle("pdf.merge", &json!({"inputs": [input.display().to_string(), exists.display().to_string()], "output": exists.display().to_string()}), &s).unwrap_err();
        assert_eq!(e.code, "would_overwrite_input", "{e:?}");
        // Default output: beside the input with the pattern. The input is not a real PDF: the handler fails
        // (pdfium_missing without the library, bad_pdf with it) and writes no result file.
        let p = prepare_output("pdf.pages.delete", &json!({"input": input.display().to_string(), "pages": "1"}), &s).unwrap();
        assert_eq!(p["output"], json!(d.join("rapor.duzenlendi.pdf").display().to_string()));
        let e = handle("pdf.pages.delete", &json!({"input": input.display().to_string(), "pages": "1"}), &s).unwrap_err();
        assert!(matches!(e.code.as_str(), "pdfium_missing" | "bad_pdf"), "{e:?}");
        assert!(!d.join("rapor.duzenlendi.pdf").exists(), "a failed writer left a result file");
        let split = prepare_output("pdf.split", &json!({"input": input.display().to_string()}), &s).unwrap();
        assert_eq!(split["output"], json!(d.join("rapor.duzenlendi").display().to_string()));
        // Reading commands keep their params; a missing input is told.
        assert_eq!(handle("pdf.info", &json!({"input": d.join("yok.pdf").display().to_string()}), &s).unwrap_err().code, "input_missing");
        assert_eq!(outpath::sha256_file(&input).unwrap(), before, "the input bytes never change");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unknown_and_ping() {
        let s = Settings::default();
        assert_eq!(handle("image.edit", &json!({}), &s).unwrap_err().code, "unknown_command");
        assert_eq!(handle("media.ping", &json!({}), &s).unwrap()["pong"], true);
    }
}
