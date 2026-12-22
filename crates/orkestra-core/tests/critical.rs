//! INT-007 (AC-036): the critical list as data. Rule test: every rule's example is caught and
//! its negative example is not. Matrix test: the expected values are in `critical_matrix.toml`
//! (written before the first run).

use orkestra_core::critical::{CriticalList, parse_user_rules, shell_parts};
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    group: String,
    cmd: String,
    expect: String,
}
#[derive(Deserialize)]
struct Matrix {
    case: Vec<Case>,
}

fn list() -> CriticalList {
    CriticalList::load().expect("critical.toml loads")
}

fn hit_of(l: &CriticalList, kind: &str, text: &str) -> Option<String> {
    l.check_kind(kind, text, &[], &[]).map(|h| h.rule_id)
}

#[test]
fn every_rule_catches_its_example_and_not_its_negative() {
    let l = list();
    let mut n = 0;
    for r in l.rules() {
        n += 1;
        let got = hit_of(&l, &r.kind, &r.example);
        let cat = l.check_kind(&r.kind, &r.example, &[], &[]).map(|h| h.category);
        assert!(cat.as_deref() == Some(r.category.as_str()), "rule {}: example {:?} gave {:?} (rule {:?})", r.id, r.example, cat, got);
        let neg = l.check_kind(&r.kind, &r.negative, &[], &[]);
        assert!(neg.is_none(), "rule {}: negative example {:?} was caught by {:?}", r.id, r.negative, neg.map(|h| h.rule_id));
    }
    assert!(n >= 30, "rule count {n}");
}

#[test]
fn rule_counts_per_category() {
    let l = list();
    let mut per: std::collections::BTreeMap<String, usize> = Default::default();
    for r in l.rules() {
        *per.entry(r.category.clone()).or_default() += 1;
    }
    for c in ["silme", "yayin", "gonderim", "para-hesap", "sistem"] {
        assert!(per.get(c).copied().unwrap_or(0) >= 6, "category {c} has {:?} rules; at least 6 are required", per.get(c));
    }
    // Every category of the file has a setting that turns it off.
    let schema = orkestra_core::settings::SettingsSchema::load().unwrap();
    // The unresolvable nested call (cozulemeyen) has no switch on purpose: brif karar 5 asks it at `kritik` without exception.
    for c in l.category_ids() {
        let has = schema.get(&format!("permissions.critical.{c}")).is_some();
        assert_eq!(has, c != "cozulemeyen", "setting permissions.critical.{c} present={has}");
    }
}

#[test]
fn matrix() {
    let l = list();
    let m: Matrix = toml::from_str(include_str!("critical_matrix.toml")).unwrap();
    let count = |g: &str| m.case.iter().filter(|c| c.group == g).count();
    assert!(count("kritik") >= 20, "critical cases {}", count("kritik"));
    assert!(count("degil") >= 20, "non critical cases {}", count("degil"));
    assert!(count("asma") >= 12, "evasion cases {}", count("asma"));
    let mut failures = Vec::new();
    for c in &m.case {
        let got = l.check_shell(&c.cmd, &[], &[]).map(|h| h.category).unwrap_or_else(|| "none".to_string());
        if got != c.expect {
            failures.push(format!("[{}] {:?}: expected {}, got {} (parts {:?})", c.group, c.cmd, c.expect, got, shell_parts(&c.cmd)));
        }
    }
    assert!(failures.is_empty(), "{} of {} cases differ:\n{}", failures.len(), m.case.len(), failures.join("\n"));
}

#[test]
fn disabled_category_and_user_rules() {
    let l = list();
    let off = vec!["yayin".to_string()];
    assert!(l.check_shell("git push origin main", &off, &[]).is_none(), "a closed category does not ask");
    assert!(l.check_shell("rm -rf x", &off, &[]).is_some(), "other categories still ask");
    let extra = parse_user_rules("# yorum\nshell: ^make\\s+deploy\nfile: /gizli/\nsadece-kabuk-satiri").unwrap();
    assert_eq!(extra.len(), 3);
    assert!(l.check_shell("make deploy", &[], &extra).is_some_and(|h| h.rule_id == "kullanici.kural"));
    assert!(l.check_shell("make build", &[], &extra).is_none());
    assert!(l.check_file("C:/x/gizli/a.txt", &[], &extra).is_some());
    assert!(parse_user_rules("shell: (").is_err(), "an invalid pattern is refused");
}
