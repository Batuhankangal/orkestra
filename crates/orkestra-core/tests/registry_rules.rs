//! Registry rules (MIMARI §3 rule 3):
//! (a) every registry record has every field filled,
//! (b) every command id used in `ui/src` exists in the registry (plain-literal `invoke("…")` only).
//! Rule (c) (every command is invoked by at least one test) lives in
//! `crates/orkestra-daemon/tests/registry_coverage.rs` because it needs every handler.

use orkestra_core::{Registry, SettingsSchema, Texts};
use std::path::{Path, PathBuf};

#[test]
fn a_every_record_is_complete() {
    let registry = Registry::load().expect("registry files load (a missing field fails here)");
    let settings = SettingsSchema::load().expect("settings.toml loads");
    let mut problems = registry.validate(&settings.keys());
    problems.extend(settings.validate());
    problems.extend(Texts::load().unwrap().incomplete().into_iter().map(|k| format!("text {k} incomplete")));
    assert!(registry.commands.len() >= 30, "expected at least 30 commands, got {}", registry.commands.len());
    assert!(problems.is_empty(), "registry problems:\n{}", problems.join("\n"));
}

#[test]
fn a_detects_a_missing_field_and_an_empty_text() {
    // Positive control: the validator must turn red on a broken record.
    let broken_missing = r#"
[[command]]
id = "demo.thing"
title = { tr = "Deneme", en = "Demo" }
"#;
    let r = Registry::load_from(std::iter::once(("demo.toml".to_string(), broken_missing.to_string())));
    assert!(r.is_err(), "a record without summary/params/... must fail to load");

    let broken_empty = r#"
[[command]]
id = "demo.thing"
title = { tr = "Deneme", en = "" }
summary = { tr = "x", en = "x" }
when_to_use = { tr = "x", en = "x" }
keywords = { tr = "x", en = "x" }
returns = { tr = "x", en = "x" }
settings = []
permission = "write"
undo = "none"
since = "0.1.0"
transport = "any"
remote_scope = "tam"
agent_always_asks = false
advisor_allowed = true
examples = []
[command.params]
type = "object"
properties = {}
"#;
    let r = Registry::load_from(std::iter::once(("demo.toml".to_string(), broken_empty.to_string()))).unwrap();
    let problems = r.validate(&[]);
    assert!(problems.iter().any(|p| p.contains("title")), "{problems:?}");
    assert!(problems.iter().any(|p| p.contains("example")), "{problems:?}");
    assert!(problems.iter().any(|p| p.contains("undo")), "{problems:?}");
}

/// Adım 5a, karar 9: the advisor field. Every command that answers an approval or changes a
/// setting or the permission mode is closed to an advisor; the validator turns red on a record
/// that opens one of them (positive control).
#[test]
fn a_advisor_field_closes_approvals_and_settings() {
    let registry = Registry::load().unwrap();
    let mut checked = 0;
    for id in orkestra_core::registry::ADVISOR_CLOSED {
        let c = registry.get(id).unwrap_or_else(|| panic!("{id} is in the registry"));
        assert!(!c.advisor_allowed, "{id} must be closed to an advisor");
        checked += 1;
    }
    for c in registry.commands.values() {
        if c.permission != orkestra_core::registry::Permission::Read && c.advisor_allowed {
            assert!(
                ["agent.status.set", "agent.child.report", "usage.report", "advisor.note", "agent.turn.report", "agent.tool.check", "agent.notify.report"].contains(&c.id.as_str()),
                "{} is a write command open to an advisor",
                c.id
            );
        }
    }
    assert!(checked >= 4, "compared {checked} closed commands");
    let src = Registry::load().unwrap();
    let mut broken = src.clone();
    broken.commands.get_mut("approval.respond").unwrap().advisor_allowed = true;
    let problems = broken.validate(&SettingsSchema::load().unwrap().keys());
    assert!(problems.iter().any(|p| p.starts_with("approval.respond") && p.contains("advisor_allowed")), "{problems:?}");
}

fn ui_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/src")
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                collect_files(&p, out);
            } else if matches!(p.extension().and_then(|x| x.to_str()), Some("ts" | "tsx")) {
                out.push(p);
            }
        }
    }
}

/// Finds `invoke(` calls and returns (file:line, Some(id)) for literal ids or (file:line, None) otherwise.
pub fn scan_invokes(src: &str, file: &str) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0;
    while let Some(pos) = src[i..].find("invoke(") {
        let start = i + pos;
        i = start + 7;
        // Skip identifiers that merely end in "invoke(" (e.g. `doInvoke(`) and the definition itself.
        if start > 0 {
            let prev = bytes[start - 1] as char;
            if prev.is_alphanumeric() || prev == '_' || prev == '$' {
                continue;
            }
        }
        let line_start = src[..start].rfind('\n').map(|p| p + 1).unwrap_or(0);
        let line = &src[line_start..src[start..].find('\n').map(|p| start + p).unwrap_or(src.len())];
        if line.contains("function invoke(") || line.trim_start().starts_with("//") || line.trim_start().starts_with('*') {
            continue;
        }
        let line_no = src[..start].matches('\n').count() + 1;
        let rest = src[i..].trim_start();
        let id = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => {
                let body = &rest[1..];
                body.find(q).map(|end| body[..end].to_string())
            }
            _ => None,
        };
        out.push((format!("{file}:{line_no}"), id));
    }
    out
}

#[test]
fn b_ui_uses_only_registered_commands() {
    let registry = Registry::load().unwrap();
    let mut files = Vec::new();
    collect_files(&ui_src(), &mut files);
    assert!(!files.is_empty(), "ui/src has no .ts/.tsx files; the check would compare nothing");
    let mut calls = 0;
    let mut problems = Vec::new();
    for f in &files {
        let src = std::fs::read_to_string(f).unwrap();
        for (loc, id) in scan_invokes(&src, &f.display().to_string()) {
            calls += 1;
            match id {
                Some(id) if registry.get(&id).is_some() => {}
                Some(id) => problems.push(format!("{loc}: {id} is not in the registry")),
                None => problems.push(format!("{loc}: invoke( must take a plain string literal command id")),
            }
        }
    }
    assert!(calls >= 10, "expected at least 10 invoke calls in ui/src, found {calls}");
    assert!(problems.is_empty(), "UI uses commands outside the registry:\n{}", problems.join("\n"));
}

#[test]
fn b_scanner_detects_unknown_and_dynamic_ids() {
    // Positive control for the scanner itself.
    let src = "const a = await invoke(\"settings.get\", {});\nawait invoke('nope.cmd', {});\nawait invoke(name, {});\nexport function invoke(id: string) {}\n";
    let found = scan_invokes(src, "x.ts");
    assert_eq!(found.len(), 3, "{found:?}");
    assert_eq!(found[0].1.as_deref(), Some("settings.get"));
    assert_eq!(found[1].1.as_deref(), Some("nope.cmd"));
    assert_eq!(found[2].1, None);
}

/// INT-006 (MIMARI §14.1): every registry command is core or bound to exactly one feature; a
/// command bound to nothing turns this test red. Switches are bool settings, presets name known
/// features.
#[test]
fn every_command_is_core_or_bound_to_one_feature() {
    let registry = Registry::load().unwrap();
    let settings = SettingsSchema::load().unwrap();
    let features = orkestra_core::Features::load().unwrap();
    let problems = features.validate(&registry, &settings);
    assert!(problems.is_empty(), "feature problems:\n{}", problems.join("\n"));
    let bound = registry.ids().filter(|id| features.feature_of(id).is_some()).count();
    assert!(bound >= 30, "expected the feature commands to be bound, got {bound}");
    // Adım 5b adds local_models to the first list of 11; INT-008 adds hands.
    assert_eq!(features.features.len(), 19, "the first list has 11 features, adım 5b adds local_models, INT-008 adds hands, browser, agent_tools, schedule and web, adım 6 adds media and update");
    // Positive control: a registry with one extra unbound command fails.
    let extra = r#"
[[command]]
id = "zzz.unbound"
title = { tr = "x", en = "x" }
summary = { tr = "x", en = "x" }
when_to_use = { tr = "x", en = "x" }
keywords = { tr = "x", en = "x" }
returns = { tr = "x", en = "x" }
settings = []
permission = "read"
undo = "none"
since = "0.1.0"
transport = "any"
remote_scope = "gor"
agent_always_asks = false
advisor_allowed = true
[command.params]
type = "object"
properties = {}
[[command.examples]]
params = {}
note = { tr = "x", en = "x" }
"#;
    let files = orkestra_core::registry::COMMAND_FILES
        .iter()
        .map(|(n, s)| (n.to_string(), s.to_string()))
        .chain(std::iter::once(("extra.toml".to_string(), extra.to_string())));
    let broken = Registry::load_from(files).unwrap();
    let problems = features.validate(&broken, &settings);
    assert!(problems.iter().any(|p| p.contains("zzz.unbound") && p.contains("neither core nor bound")), "{problems:?}");
}

/// INT-006, karar 5: a new install has only the core on; no default carries a value of one
/// computer or one person's setup.
#[test]
fn new_install_defaults_are_core_only_and_not_personal() {
    let settings = SettingsSchema::load().unwrap();
    let features = orkestra_core::Features::load().unwrap();
    for f in &features.features {
        let d = &settings.get(&f.switch).unwrap().default;
        assert_eq!(d, &serde_json::json!(false), "feature {} must be off by default (switch {})", f.name, f.switch);
    }
    for key in ["agent.default_program", "han.program", "agents.quiet_programs", "handover.chain", "ui.shortcut_exceptions"] {
        assert_eq!(settings.get(key).unwrap().default, serde_json::json!(""), "{key} must be empty by default");
    }
}
