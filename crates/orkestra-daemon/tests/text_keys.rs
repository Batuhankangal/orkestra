//! Every `core.text("key")` the daemon calls exists in the text table (registry/texts.toml).
//! A missing key shows its own name to the user (adım 5a: `advisor.placeholder` slipped through).

use std::collections::BTreeSet;
use std::path::Path;

fn used_keys() -> BTreeSet<(String, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = BTreeSet::new();
    for e in std::fs::read_dir(&src).unwrap().flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("rs") {
            continue;
        }
        let body = std::fs::read_to_string(&p).unwrap();
        let mut rest = body.as_str();
        while let Some(i) = rest.find(".text(\"") {
            rest = &rest[i + 7..];
            if let Some(j) = rest.find('"') {
                if rest[j..].starts_with("\")") {
                    out.insert((rest[..j].to_string(), p.file_name().unwrap().to_string_lossy().to_string()));
                }
                rest = &rest[j..];
            }
        }
    }
    out
}

#[test]
fn every_text_key_the_daemon_uses_is_in_the_table() {
    let table: toml::Table = toml::from_str(include_str!("../../orkestra-core/registry/texts.toml")).unwrap();
    let texts = table["texts"].as_table().unwrap();
    let used = used_keys();
    // Positive control: the scan finds the keys (83 at adım 5a; zero would prove nothing).
    assert!(used.len() > 50, "scan found only {} keys", used.len());
    let missing: Vec<String> = used.iter().filter(|(k, _)| !texts.contains_key(k)).map(|(k, f)| format!("{k} ({f})")).collect();
    assert!(missing.is_empty(), "text keys used but not in texts.toml: {missing:?}");
}
