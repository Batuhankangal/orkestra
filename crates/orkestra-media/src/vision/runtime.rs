//! ONNX Runtime kitaplığı ve model dosyalarının yeri.
//!
//! Kitaplık (`ort` `load-dynamic`) süreç başına BİR kez yüklenir ve süreç bitene dek kalır. Yol sırası:
//! `media.onnxruntime_path` ayarı → `ORKESTRA_ONNXRUNTIME` ortam değişkeni →
//! `<models_dir>/onnxruntime-win-x64/onnxruntime.dll` → `%SystemRoot%/System32/onnxruntime.dll` (Windows'un kendi
//! kopyası; hiçbir ayar yapılmamış kurulum bununla çalışır). Hiçbiri yoksa `onnxruntime_missing`.
//! İkinci istekte başka yol verilirse `onnxruntime_already_loaded` (yüklü kitaplık değiştirilemez).
//!
//! `ort` 2.0.0-rc.15 `api-*` özelliği açılmadan en düşük API 17'yi ister: ONNX Runtime 1.17 ve üstü yüklenir.
//! Ölçüm (20.12.2026, kanit/medya-vision.md): 1.17 (System32) OCR ve LaMa'yı açar; 1.32 OCR'ı açar, LaMa'yı
//! açmaz (`DFT` düğümünde şekil çıkarım hatası).
//!
//! Model klasörü: `media.models_dir` ayarı → `ORKESTRA_MEDIA_MODELS`. Dosya yerleşimi çekirdeğin indirmesiyle
//! aynıdır (`<models_dir>/<katalog kimliği>/<dosya adı>`, `orkestra-daemon/src/media.rs` `model_dir`).

use crate::error::MediaError;
use crate::protocol::Settings;
use ort::environment::Environment;
use ort::session::Session;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub const OCR_MODEL_ID: &str = "pp-ocrv5-latin";
pub const OCR_DET: &str = "PP-OCRv5_mobile_det_infer.onnx";
pub const OCR_REC: &str = "latin_PP-OCRv5_mobile_rec_infer.onnx";
pub const OCR_DICT: &str = "ppocrv5_latin_dict.txt";
pub const LAMA_MODEL_ID: &str = "lama-onnx";
pub const LAMA_FILE: &str = "lama.onnx";
pub const ORT_MODEL_ID: &str = "onnxruntime-win-x64";

static ENV: OnceLock<(PathBuf, Environment)> = OnceLock::new();
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn nonempty(s: &str) -> Option<PathBuf> {
    let t = s.trim();
    (!t.is_empty()).then(|| PathBuf::from(t))
}

/// Model klasörü (ayar, sonra ortam değişkeni).
pub fn models_dir(settings: &Settings) -> Option<PathBuf> {
    nonempty(&settings.models_dir).or_else(|| std::env::var("ORKESTRA_MEDIA_MODELS").ok().and_then(|v| nonempty(&v)))
}

/// Arama sırası (saf işlev): `media.onnxruntime_path` ayarı → `ORKESTRA_ONNXRUNTIME` → katalogdan kurulmuş kopya
/// (`<models_dir>/onnxruntime-win-x64/onnxruntime.dll`) → Windows'un kendi kopyası
/// (`<SystemRoot>/System32/onnxruntime.dll`). Ayar ve ortam değişkeni verilmişse dosya yoksa da o yol döner
/// (yanlış yol sessizce başka kopyaya düşmesin); son iki aday yalnız dosya varsa seçilir.
pub fn pick_onnxruntime(setting: Option<PathBuf>, env: Option<PathBuf>, models_dir: Option<&Path>, system_root: Option<&Path>) -> Option<PathBuf> {
    setting.or(env).or_else(|| {
        let catalog = models_dir.map(|d| d.join(ORT_MODEL_ID).join("onnxruntime.dll"));
        let windows = system_root.map(|r| r.join("System32").join("onnxruntime.dll"));
        [catalog, windows].into_iter().flatten().find(|p| p.is_file())
    })
}

/// ONNX Runtime kitaplığının yolu.
pub fn onnxruntime_path(settings: &Settings) -> Result<PathBuf, MediaError> {
    let var = |k: &str| std::env::var(k).ok().and_then(|v| nonempty(&v));
    pick_onnxruntime(nonempty(&settings.onnxruntime_path), var("ORKESTRA_ONNXRUNTIME"), models_dir(settings).as_deref(), var("SystemRoot").as_deref()).ok_or_else(|| {
        MediaError::new(
            "onnxruntime_missing",
            "ONNX Runtime kitaplığı bulunamadı (Windows'un kendi kopyası da yok). Çözüm: settings.set {\"key\": \"media.onnxruntime_path\", \"value\": \"<onnxruntime.dll tam yolu>\"}",
        )
    })
}

/// Yüklü ortam (ilk çağrıda kitaplığı yükler).
pub fn environment(settings: &Settings) -> Result<&'static Environment, MediaError> {
    let want = onnxruntime_path(settings)?;
    if let Some((p, env)) = ENV.get() {
        return check_same(p, &want).map(|_| env);
    }
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((p, env)) = ENV.get() {
        return check_same(p, &want).map(|_| env);
    }
    if !want.is_file() {
        return Err(MediaError::new("onnxruntime_missing", format!("ONNX Runtime kitaplığı yok: {}", want.display())));
    }
    let abs = std::fs::canonicalize(&want).unwrap_or(want.clone());
    let builder = ort::init_from(&abs).map_err(|e| MediaError::new("onnxruntime_load", format!("{}: {e}", abs.display())))?;
    let env = builder.with_name("orkestra-media").build().map_err(|e| MediaError::new("onnxruntime_load", e.to_string()))?;
    let _ = ENV.set((want, env));
    Ok(&ENV.get().expect("set above").1)
}

fn check_same(loaded: &Path, want: &Path) -> Result<(), MediaError> {
    if crate::outpath::same_file(loaded, want) {
        Ok(())
    } else {
        Err(MediaError::new(
            "onnxruntime_already_loaded",
            format!("bu süreçte {} yüklü; {} yüklenemez (program yeniden başlayınca geçer)", loaded.display(), want.display()),
        ))
    }
}

/// Bir model dosyasının yolu; yoksa `model_missing` ve çözüm adımı.
pub fn model_file(settings: &Settings, id: &str, name: &str) -> Result<PathBuf, MediaError> {
    let Some(dir) = models_dir(settings) else {
        return Err(missing(id, name, None));
    };
    let p = dir.join(id).join(name);
    if p.is_file() { Ok(p) } else { Err(missing(id, name, Some(&p))) }
}

fn missing(id: &str, name: &str, at: Option<&Path>) -> MediaError {
    let at = at.map(|p| format!(" ({})", p.display())).unwrap_or_else(|| " (media.models_dir boş)".into());
    MediaError::new("model_missing", format!("{id} modelinin {name} dosyası yok{at}. Çözüm: image.models.pull {{\"model\": \"{id}\"}}"))
}

/// Oturum açar.
pub fn open_session(settings: &Settings, model: &Path) -> Result<Session, MediaError> {
    let env = environment(settings)?;
    let mut b = Session::builder(env).map_err(|e| MediaError::new("onnx", e.to_string()))?;
    b.commit_from_file(model).map_err(|e| MediaError::new("model_load", format!("{}: {e}", model.display())))
}

/// Tensörü f32 dilimi olarak alır.
pub fn onnx_err(e: impl std::fmt::Display) -> MediaError {
    MediaError::new("onnx", e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Beklenen sıra: ayar → `ORKESTRA_ONNXRUNTIME` → `<models>/onnxruntime-win-x64/onnxruntime.dll` →
    /// `<SystemRoot>/System32/onnxruntime.dll` → yok.
    #[test]
    fn onnxruntime_search_order() {
        let root = std::env::temp_dir().join(format!("orkestra-ort-sira-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (models, win) = (root.join("models"), root.join("windows"));
        let catalog = models.join(ORT_MODEL_ID).join("onnxruntime.dll");
        let system = win.join("System32").join("onnxruntime.dll");
        for f in [&catalog, &system] {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"x").unwrap();
        }
        let (set, env) = (PathBuf::from("ayar.dll"), PathBuf::from("ortam.dll"));
        let pick = |s: Option<&PathBuf>, e: Option<&PathBuf>| pick_onnxruntime(s.cloned(), e.cloned(), Some(&models), Some(&win));
        assert_eq!(pick(Some(&set), Some(&env)), Some(set.clone()));
        assert_eq!(pick(None, Some(&env)), Some(env.clone()));
        assert_eq!(pick(None, None), Some(catalog.clone()));
        std::fs::remove_file(&catalog).unwrap();
        assert_eq!(pick(None, None), Some(system.clone()));
        std::fs::remove_file(&system).unwrap();
        assert_eq!(pick(None, None), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
