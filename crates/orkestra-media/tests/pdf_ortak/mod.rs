//! `pdf_*` sınamalarının ortak kurulumu.
//!
//! Pdfium: `%TEMP%/orkestra-test-media/pdfium/` altında önbelleklidir. Yoksa Orkestra'nın kendi indiricisi
//! (`target/<profil>/orkestra-fetch.exe get`) katalog satırındaki adresi, bayt sayısını ve özeti (GitHub sürüm
//! API `digest` alanı) vererek indirir; Windows'un `tar.exe`'si açar (yalnız sınama kurulumu; ürün paketi açmaz).
//! İndirici yoksa, indirme ya da açma başarısızsa sınama FAIL eder (atlanmaz).

#![allow(dead_code)]

use orkestra_media::Settings;
use orkestra_media::outpath::sha256_file;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Katalog satırı `pdfium-win-x64` (crates/orkestra-core/registry/image-models.toml) ile aynı değerler.
pub const PDFIUM_URL: &str = "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F8206/pdfium-win-x64.tgz";
pub const PDFIUM_BYTES: u64 = 4_136_978;
pub const PDFIUM_SHA256: &str = "6b24b1d1247e2471ef90042546ec8500bffc3d6948b03c367bc148e87dd45489";

pub fn cache_root() -> PathBuf {
    std::env::temp_dir().join("orkestra-test-media")
}

fn fetch_exe() -> PathBuf {
    // Sınama programı `target/<profil>/deps/` ya da `target/<profil>/build/<paket>/<özet>/out/` altında olabilir:
    // üst klasörlerin her birinde `orkestra-fetch.exe`, `debug/` ve `release/` aranır; sonra depo kökündeki `target/`.
    let exe = std::env::current_exe().unwrap();
    let mut dirs: Vec<PathBuf> = exe.ancestors().skip(1).map(Path::to_path_buf).collect();
    dirs.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("target"));
    for d in &dirs {
        for c in [d.join("orkestra-fetch.exe"), d.join("debug").join("orkestra-fetch.exe"), d.join("release").join("orkestra-fetch.exe")] {
            if c.is_file() {
                return c;
            }
        }
    }
    panic!("FAIL: Pdfium indirilecek ama orkestra-fetch.exe yok ({} üstünde); önce `cargo build -p orkestra-fetch`", exe.display());
}

fn setup() -> PathBuf {
    let base = cache_root().join("pdfium");
    let lib = base.join("lib");
    let dll = lib.join("bin").join("pdfium.dll");
    let tgz = base.join("pdfium-win-x64.tgz");
    std::fs::create_dir_all(&base).unwrap();
    let tgz_ok = tgz.is_file() && sha256_file(&tgz).map(|h| h == PDFIUM_SHA256).unwrap_or(false);
    if dll.is_file() && tgz_ok {
        return lib;
    }
    if !tgz_ok {
        let _ = std::fs::remove_file(&tgz);
        let out = Command::new(fetch_exe())
            .args(["get", "--url", PDFIUM_URL, "--out"])
            .arg(&tgz)
            .args(["--size", &PDFIUM_BYTES.to_string(), "--sha256", PDFIUM_SHA256])
            .output()
            .expect("FAIL: orkestra-fetch başlatılamadı");
        assert!(out.status.success(), "FAIL: Pdfium indirilemedi: {}", String::from_utf8_lossy(&out.stdout));
    }
    assert_eq!(sha256_file(&tgz).unwrap(), PDFIUM_SHA256, "FAIL: indirilen paketin özeti katalogdakiyle aynı değil");
    let tmp = base.join(format!("lib.part-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    // Git Bash'in GNU tar'ı değil: Windows'un kendi tar.exe'si (bsdtar) mutlak yoluyla.
    let tar = PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())).join("System32").join("tar.exe");
    let st = Command::new(&tar).arg("-xzf").arg(&tgz).arg("-C").arg(&tmp).status().expect("FAIL: tar.exe başlatılamadı");
    assert!(st.success(), "FAIL: Pdfium paketi açılamadı ({})", tar.display());
    assert!(tmp.join("bin").join("pdfium.dll").is_file(), "FAIL: pakette bin/pdfium.dll yok");
    let _ = std::fs::remove_dir_all(&lib);
    std::fs::rename(&tmp, &lib).unwrap();
    lib
}

/// Pdfium klasörü (indirir ve açar; süreç başına bir kez).
pub fn pdfium_dir() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(setup)
}

pub fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join(name)
}

/// Sınamaya özgü boş klasör.
pub fn work(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("orkestra-pdf-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Sınama PDF'ini klasöre kopyalar.
pub fn copy(dir: &Path, name: &str) -> PathBuf {
    let to = dir.join(name);
    std::fs::copy(data(name), &to).unwrap();
    to
}

pub fn settings(dir: &Path) -> Settings {
    Settings {
        output_name: "{ad}.duzenlendi".into(),
        pdfium_dir: pdfium_dir().display().to_string(),
        image_dir: dir.join("goruntuler").display().to_string(),
        home: dir.display().to_string(),
        ..Default::default()
    }
}

/// Klasördeki dosyalar ve özetleri (okuyan komutun hiçbir şey yazmadığını görmek için).
pub fn listing(dir: &Path) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        let h = if p.is_file() { sha256_file(&p).unwrap() } else { "<klasör>".into() };
        v.push((e.file_name().to_string_lossy().to_string(), h));
    }
    v.sort();
    v
}

/// Yazan komutun cevabı: `output` var, `sha256` dosyanın gerçek özeti.
pub fn check_written(v: &Value) -> PathBuf {
    let out = PathBuf::from(v["output"].as_str().unwrap_or_else(|| panic!("output yok: {v}")));
    assert!(out.is_file(), "sonuç dosyası yok: {}", out.display());
    assert_eq!(v["sha256"].as_str().unwrap(), sha256_file(&out).unwrap(), "cevaptaki sha256 dosyanın özeti değil");
    out
}

/// Bağımsız denetim: `python -P -E tests/data/uret/denetle.py <cmd> <pdf>` (pdfplumber/pdfminer).
pub fn py(cmd: &str, pdf: &Path) -> Value {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("uret").join("denetle.py");
    let out = Command::new("python").args(["-P", "-E"]).arg(&script).arg(cmd).arg(pdf).output().expect("FAIL: python başlatılamadı (bağımsız denetim pdfplumber ister)");
    assert!(out.status.success(), "FAIL: denetle.py {cmd}: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}
