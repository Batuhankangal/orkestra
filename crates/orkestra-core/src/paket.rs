//! Kurulum paketine giren çalışır dosyalar (MIMARI §16.3) ve sürüm karşılaştırması.
//! Liste `registry/programs.json` içinde TEK yerde durur; `scripts/paket.mjs` aynı dosyayı okur.

use serde::Deserialize;
use std::sync::OnceLock;

#[derive(Debug, Clone, Deserialize)]
pub struct Program {
    /// Cargo paketi.
    pub package: String,
    /// Çalışır dosyanın uzantısız adı.
    pub name: String,
    /// Pencere programı (paketin ana dosyası; diğerleri ek dosyadır).
    #[serde(default)]
    pub window: bool,
}

#[derive(Debug, Deserialize)]
pub struct ProgramList {
    pub programs: Vec<Program>,
    /// Yalnız sınamada kullanılan vekil programlar; pakete girmez.
    pub stand_ins: Vec<String>,
}

pub const PROGRAMS_JSON: &str = include_str!("../registry/programs.json");

pub fn program_list() -> &'static ProgramList {
    static LIST: OnceLock<ProgramList> = OnceLock::new();
    LIST.get_or_init(|| serde_json::from_str(PROGRAMS_JSON).expect("registry/programs.json is valid"))
}

/// `--version` cevabından sürüm numarası (`orkestra-fetch 0.1.0` → `0.1.0`).
pub fn parse_version_line(out: &str) -> Option<String> {
    let line = out.lines().find(|l| !l.trim().is_empty())?;
    let last = line.split_whitespace().last()?;
    parse(last).map(|_| last.to_string())
}

/// (ana, alt, yama, ön sürüm eki). Üç sayı zorunludur.
fn parse(v: &str) -> Option<([u64; 3], Option<&str>)> {
    let v = v.trim().trim_start_matches('v');
    let v = v.split('+').next()?;
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let mut it = core.split('.');
    let n = [it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?];
    it.next().is_none().then_some((n, pre))
}

/// `candidate`, `current` sürümünden yeni mi? Okunamayan sürüm yeni sayılmaz.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (Some((a, ap)), Some((b, bp))) = (parse(candidate), parse(current)) else { return false };
    if a != b {
        return a > b;
    }
    match (ap, bp) {
        (None, Some(_)) => true,
        (Some(x), Some(y)) => x > y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_number() {
        assert!(is_newer("0.1.1", "0.1.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0.0", "1.0.0-rc.1"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("9", "0.1.0"), "unreadable is never newer");
        assert_eq!(parse_version_line("orkestra-fetch 0.1.0\r\n"), Some("0.1.0".into()));
        assert_eq!(parse_version_line("usage: x"), None);
    }

    #[test]
    fn eight_programs_one_window() {
        let l = program_list();
        assert_eq!(l.programs.len(), 8);
        assert_eq!(l.programs.iter().filter(|p| p.window).count(), 1);
    }
}
