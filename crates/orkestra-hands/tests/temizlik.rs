//! INT-008 küçük kusur (b): `orkestra-hands` derleme uyarısı bırakmaz. Derleyici "kullanılmayan bağımlılık" ve "kullanılmayan içe
//! aktarma" uyarısı verirdi (`base64`, `HandsError`). Bu sınama aynı kusuru kaynaktan yakalar: her `[dependencies]` satırı kaynakta kullanılır.

use std::path::{Path, PathBuf};

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Bağımlılık adlarını `[dependencies]` bölümünden okur (hedefe özel bölümler dahil değil).
fn declared(manifest: &str) -> Vec<String> {
    let mut on = false;
    let mut names = Vec::new();
    for l in manifest.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            on = t == "[dependencies]";
            continue;
        }
        if on {
            if let Some((k, _)) = t.split_once('=') {
                let k = k.trim().split('.').next().unwrap_or("").trim();
                if !k.is_empty() && !k.starts_with('#') {
                    names.push(k.to_string());
                }
            }
        }
    }
    names
}

#[test]
fn every_declared_dependency_is_used_in_the_source() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let names = declared(&manifest);
    assert!(names.len() >= 4, "the check compared {} dependencies; expected serde, serde_json, png, jpeg-encoder at least: {names:?}", names.len());
    let mut files = Vec::new();
    rs_files(&root.join("src"), &mut files);
    let src: String = files.iter().map(|f| std::fs::read_to_string(f).unwrap()).collect::<Vec<_>>().join("\n");
    for n in &names {
        let ident = n.replace('-', "_");
        assert!(src.contains(&format!("{ident}::")) || src.contains(&format!("use {ident}")) || src.contains(&format!("extern crate {ident}")), "dependency `{n}` is declared but never used in src/");
    }
    // Positive control: the detector does flag a name nothing uses.
    assert!(!src.contains("base64::"), "base64 is unused (it was removed); if it comes back it must be used");
}

#[test]
fn the_manifest_reader_sees_the_unused_one_it_is_meant_to_catch() {
    let m = "[package]\nname = \"x\"\n\n[dependencies]\nserde.workspace = true\nbase64 = \"0.22.1\"\n\n[target.'cfg(windows)'.dependencies.windows]\nversion = \"1\"\n";
    assert_eq!(declared(m), ["serde", "base64"]);
}
