//! Hata ve yardım metinlerindeki komut örnekleri (orkestra-medya-2, karar 8): örnek, defterdeki girdi adlarıyla
//! `komut.adı {"girdi": "değer"}` biçimindedir. Kaynak dosyalar ve katalog metinleri taranır; her örnek JSON olarak
//! ayrıştırılır ve komutun şemasıyla doğrulanır; ardından çıplak değer gelen kalıp (`image.models.pull
//! pdfium-win-x64`) kalmamıştır.

use orkestra_core::Registry;
use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs" || x == "toml") && p.file_name().is_some_and(|n| n != "critical.toml") {
            // critical.toml'daki `komut {…}` satırları metin değil, onay kuralının sınama girdileridir.
            out.push(p);
        }
    }
}

/// Tırnaksız biçim yer tutucusu (`: {max}`) sayı, `: ...` ise metin sayılır.
fn placeholders(s: &str) -> String {
    let mut out = s.replace(": ...", ": \"x\"");
    let mut from = 0;
    while let Some(at) = out[from..].find(": {").map(|i| i + from + 2) {
        let name: usize = out[at + 1..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').map(char::len_utf8).sum();
        if name > 0 && out[at + 1 + name..].starts_with('}') {
            out.replace_range(at..at + name + 2, "1");
        }
        from = at;
    }
    out
}

/// `{` ile başlayan dengeli parça.
fn object(s: &str) -> Option<&str> {
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&s[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

#[test]
fn command_examples_in_messages_match_the_registry() {
    let reg = Registry::load().unwrap();
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for c in std::fs::read_dir(&crates).unwrap().flatten() {
        for sub in ["src", "registry"] {
            if c.path().join(sub).is_dir() {
                sources(&c.path().join(sub), &mut files);
            }
        }
    }
    let bare = ["browser", "hands", "media", "web", "local_models", "restricted_folders", "pdfium-win-x64", "pp-ocrv5-latin", "lama-onnx"];
    let (mut checked, mut bad) = (0, Vec::new());
    for f in &files {
        for (n, line) in std::fs::read_to_string(f).unwrap().lines().enumerate() {
            if line.trim_start().starts_with("//") || line.trim_start().starts_with('#') {
                continue;
            }
            // Rust ve TOML kaçışları: \" → ", biçim yazısında {{ → {.
            let plain = placeholders(&line.replace("\\\"", "\"")).replace("{{", "{").replace("}}", "}");
            let at = format!("{}:{}", f.display(), n + 1);
            for id in reg.ids() {
                for (i, _) in plain.match_indices(id.as_str()) {
                    let Some(rest) = plain[i + id.len()..].strip_prefix(' ') else { continue };
                    if let Some(word) = bare.iter().find(|w| rest.strip_prefix(**w).is_some_and(|t| !t.starts_with(|c: char| c.is_alphanumeric() || c == '-' || c == '_'))) {
                        bad.push(format!("{at}: {id} {word}"));
                    }
                    if !rest.starts_with("{\"") {
                        continue;
                    }
                    checked += 1;
                    let parsed = object(rest).ok_or_else(|| "unbalanced".to_string()).and_then(|o| serde_json::from_str(o).map_err(|e| e.to_string()));
                    if let Err(e) = parsed.and_then(|v| orkestra_core::schema::validate(&reg.get(id).unwrap().params, &v)) {
                        bad.push(format!("{at}: {id}: {e}"));
                    }
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
    // Tarama gerçekten bir şey buldu: web (4), tarayıcı (4), eller (4), ayar açıklamaları (12), PDF, model ve ayar ipuçları.
    assert!(checked >= 26, "only {checked} examples found");
}
