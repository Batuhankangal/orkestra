//! Lisans denetimi (MIMARI §16.2, AC-040 negatif örneği: "AGPL lisanslı kitaplık pakete girer").
//! `cargo metadata` cevabında orkestra-media'nın NORMAL bağımlılık ağacı (Windows x64) yürünür: hiçbir paketin
//! lisans alanında GPL ya da AGPL (LGPL hariç) olmaz ve hiçbir paketin adı `mupdf` içermez. Aynı denetleyici
//! sahte bir ağaçla kırmızı verir (pozitif kontrol).

use serde_json::{Value, json};
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// GPL ailesi: `GPL`, `AGPL` sözcüğü (önünde harf olmadan; `LGPL` sayılmaz).
fn is_gpl(license: &str) -> bool {
    let b = license.as_bytes();
    let mut i = 0;
    while let Some(pos) = license[i..].find("GPL") {
        let at = i + pos;
        let start = if at > 0 && b[at - 1] == b'A' { at - 1 } else { at };
        let before_ok = start == 0 || !(b[start - 1] as char).is_ascii_alphabetic();
        if before_ok {
            return true;
        }
        i = at + 3;
    }
    false
}

/// (paket adı, lisans) listesi: `start` paketinden normal bağımlılık kenarlarıyla ulaşılan paketler.
fn reachable(meta: &Value, start_name: &str) -> Vec<(String, String)> {
    let packages = meta["packages"].as_array().unwrap();
    let nodes = meta["resolve"]["nodes"].as_array().unwrap();
    let start = packages.iter().find(|p| p["name"] == start_name).unwrap()["id"].as_str().unwrap().to_string();
    let mut seen = vec![start.clone()];
    let mut stack = vec![start];
    let mut out = Vec::new();
    while let Some(id) = stack.pop() {
        let pkg = packages.iter().find(|p| p["id"] == id.as_str()).unwrap();
        out.push((pkg["name"].as_str().unwrap_or("").to_string(), pkg["license"].as_str().unwrap_or("").to_string()));
        let Some(node) = nodes.iter().find(|n| n["id"] == id.as_str()) else { continue };
        for dep in node["deps"].as_array().unwrap() {
            let normal = dep["dep_kinds"].as_array().unwrap().iter().any(|k| k["kind"].is_null());
            let p = dep["pkg"].as_str().unwrap().to_string();
            if normal && !seen.contains(&p) {
                seen.push(p.clone());
                stack.push(p);
            }
        }
    }
    out
}

fn problems(list: &[(String, String)]) -> Vec<String> {
    list.iter()
        .filter(|(n, l)| is_gpl(l) || n.to_lowercase().contains("mupdf"))
        .map(|(n, l)| format!("{n} ({l})"))
        .collect()
}

#[test]
fn no_gpl_agpl_or_mupdf_in_the_program() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = std::process::Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--offline", "--filter-platform", "x86_64-pc-windows-msvc"])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let meta: Value = serde_json::from_slice(&out.stdout).unwrap();
    let list = reachable(&meta, "orkestra-media");
    assert!(list.len() > 20, "compared only {} packages", list.len());
    for must in ["pdfium-render", "lopdf", "ort", "image", "ab_glyph"] {
        assert!(list.iter().any(|(n, _)| n == must), "{must} is not in the tree: the walk is wrong");
    }
    let bad = problems(&list);
    assert!(bad.is_empty(), "GPL/AGPL or mupdf in orkestra-media: {bad:?}");
    // The download feature of ort must be off: no HTTP client in the program's tree.
    for client in ["ureq", "reqwest", "curl"] {
        assert!(!list.iter().any(|(n, _)| n == client), "{client} is in orkestra-media's tree (ort download-binaries?)");
    }
}

#[test]
fn the_check_turns_red_on_a_gpl_package_and_on_mupdf() {
    assert!(is_gpl("AGPL-3.0") && is_gpl("GPL-2.0-only") && is_gpl("MIT OR GPL-3.0"));
    assert!(!is_gpl("MIT OR Apache-2.0 OR LGPL-2.1-or-later") && !is_gpl("MIT") && !is_gpl(""));
    let fake = json!({
        "packages": [
            {"id": "a", "name": "orkestra-media", "license": "MIT"},
            {"id": "b", "name": "mupdf", "license": "AGPL-3.0"},
            {"id": "c", "name": "r-efi", "license": "MIT OR Apache-2.0 OR LGPL-2.1-or-later"},
            {"id": "d", "name": "devonly", "license": "GPL-3.0"}
        ],
        "resolve": {"nodes": [
            {"id": "a", "deps": [
                {"pkg": "b", "dep_kinds": [{"kind": null}]},
                {"pkg": "c", "dep_kinds": [{"kind": null}]},
                {"pkg": "d", "dep_kinds": [{"kind": "dev"}]}
            ]},
            {"id": "b", "deps": []}, {"id": "c", "deps": []}, {"id": "d", "deps": []}
        ]}
    });
    let list = reachable(&fake, "orkestra-media");
    assert_eq!(problems(&list), vec!["mupdf (AGPL-3.0)".to_string()], "the dev-only GPL package and LGPL are not counted");
}
