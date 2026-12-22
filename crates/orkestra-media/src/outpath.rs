//! Sonuç dosyasının yolu ve dosya özeti (MIMARI §16.2: özgün dosya değişmez, sonuç yanına yeni adla yazılır).
//!
//! Bu dosya yalnız `std` ve `sha2` kullanır: çekirdek (`orkestra-daemon`) aynı dosyayı `#[path]` ile kendi içine
//! alır, böylece çekirdek bu programın ağır bağımlılıklarına (Pdfium, ONNX, görüntü) bağlanmaz ve ad kuralı tek
//! yerde yazılıdır. Bu yüzden burada crate içi tür (`MediaError`) kullanılmaz.

use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Ayar `media.output_name` varsayılanı.
pub const DEFAULT_PATTERN: &str = "{ad}.duzenlendi";

/// Ad kalıbı geçerli mi: `{ad}` geçer, klasör ayracı ve Windows'un yasak karakterleri geçmez.
pub fn pattern_ok(pattern: &str) -> bool {
    let p = pattern.trim();
    p.contains("{ad}") && !p.chars().any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) && p.replace("{ad}", "x").trim_matches('.').len() > 0
}

/// Girdinin yanında yeni bir yol: `<klasör>/<kalıp(ad)>.<uzantı>`; ad varsa `-2`, `-3` ... eklenir.
/// `ext` boşsa girdinin uzantısı kullanılır (`.` olmadan verilir; `"-"` uzantısız demektir, klasör için).
/// Geçersiz kalıpta varsayılan kalıp kullanılır. Dönen yol hiçbir zaman girdinin kendisi değildir ve var olan
/// bir dosya ya da klasör değildir (sonuç bulunamazsa 10.000'de durur ve zaman damgalı ad verir).
pub fn next_path(input: &Path, pattern: &str, ext: &str) -> PathBuf {
    let pattern = if pattern_ok(pattern) { pattern.trim() } else { DEFAULT_PATTERN };
    let dir = input.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = input.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "sonuc".into());
    let ext = match ext.trim().trim_start_matches('.') {
        "" => input.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default(),
        "-" => String::new(),
        e => e.to_string(),
    };
    let base = pattern.replace("{ad}", &stem);
    let make = |suffix: &str| {
        let name = if ext.is_empty() { format!("{base}{suffix}") } else { format!("{base}{suffix}.{ext}") };
        dir.join(name)
    };
    let first = make("");
    if !first.exists() && !same_file(&first, input) {
        return first;
    }
    for n in 2..10_000u32 {
        let p = make(&format!("-{n}"));
        if !p.exists() && !same_file(&p, input) {
            return p;
        }
    }
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    make(&format!("-{t}"))
}

/// İki yol aynı dosyayı mı gösteriyor (büyük küçük harf ve `..` farkı dahil; dosya yoksa metinle karşılaştırılır).
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => {
            let norm = |p: &Path| p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
            norm(a) == norm(b)
        }
    }
}

/// Dosyanın sha256 özeti (küçük harf onaltılık).
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("orkestra-outpath-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn next_path_is_beside_the_input_with_the_pattern_and_numbers() {
        let d = tmp("num");
        let input = d.join("kedi.png");
        std::fs::write(&input, b"x").unwrap();
        let a = next_path(&input, "{ad}.duzenlendi", "");
        assert_eq!(a, d.join("kedi.duzenlendi.png"));
        std::fs::write(&a, b"y").unwrap();
        let b = next_path(&input, "{ad}.duzenlendi", "");
        assert_eq!(b, d.join("kedi.duzenlendi-2.png"));
        std::fs::write(&b, b"y").unwrap();
        assert_eq!(next_path(&input, "{ad}.duzenlendi", ""), d.join("kedi.duzenlendi-3.png"));
        // Başka uzantı ve uzantısız (klasör).
        assert_eq!(next_path(&input, "{ad}.duzenlendi", "pdf"), d.join("kedi.duzenlendi.pdf"));
        assert_eq!(next_path(&input, "{ad}.parcalar", "-"), d.join("kedi.parcalar"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_pattern_that_would_give_the_input_itself_never_does() {
        let d = tmp("self");
        let input = d.join("rapor.pdf");
        std::fs::write(&input, b"x").unwrap();
        // `{ad}` alone would be the input's own name: a number is added.
        let p = next_path(&input, "{ad}", "");
        assert_ne!(p, input);
        assert_eq!(p, d.join("rapor-2.pdf"));
        // A bad pattern falls back to the default.
        assert_eq!(next_path(&input, "../{ad}", ""), d.join("rapor.duzenlendi.pdf"));
        assert_eq!(next_path(&input, "sabit", ""), d.join("rapor.duzenlendi.pdf"));
        assert!(same_file(&input, &d.join("RAPOR.pdf")) || cfg!(not(windows)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn sha256_of_a_known_text() {
        let d = tmp("sha");
        let f = d.join("abc.txt");
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(sha256_file(&f).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let _ = std::fs::remove_dir_all(&d);
    }
}
