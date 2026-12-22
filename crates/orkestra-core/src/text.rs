//! Bilingual text (Turkish / English) and search normalisation.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Tr,
    En,
}

impl Lang {
    pub fn parse(s: &str) -> Option<Lang> {
        match s {
            "tr" => Some(Lang::Tr),
            "en" => Some(Lang::En),
            _ => None,
        }
    }
    pub fn code(self) -> &'static str {
        match self {
            Lang::Tr => "tr",
            Lang::En => "en",
        }
    }
}

/// A user-visible text in both languages. Both must be non-empty (registry test a).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Text {
    pub tr: String,
    pub en: String,
}

impl Text {
    pub fn get(&self, lang: Lang) -> &str {
        match lang {
            Lang::Tr => &self.tr,
            Lang::En => &self.en,
        }
    }
    pub fn is_complete(&self) -> bool {
        !self.tr.trim().is_empty() && !self.en.trim().is_empty()
    }
}

pub const TEXTS_FILE: &str = include_str!("../registry/texts.toml");

/// Text table (metin tablosu): user-visible texts of the core, keyed by id.
#[derive(Clone, Debug, Default)]
pub struct Texts {
    pub map: std::collections::BTreeMap<String, Text>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextsFile {
    texts: std::collections::BTreeMap<String, Text>,
}

impl Texts {
    pub fn load() -> anyhow::Result<Texts> {
        let f: TextsFile = toml::from_str(TEXTS_FILE).map_err(|e| anyhow::anyhow!("texts.toml: {e}"))?;
        Ok(Texts { map: f.texts })
    }
    /// Text for `key`; the key itself if it is missing (a test checks that every used key exists).
    pub fn get(&self, key: &str, lang: Lang) -> String {
        self.map.get(key).map(|t| t.get(lang).to_string()).unwrap_or_else(|| key.to_string())
    }
    pub fn incomplete(&self) -> Vec<String> {
        self.map.iter().filter(|(_, t)| !t.is_complete()).map(|(k, _)| k.clone()).collect()
    }
}

/// Lower-case and fold Turkish letters to ASCII so that "Yazı Boyutu" matches "yazi boyutu".
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let mapped: &str = match ch {
            'ı' | 'I' | 'İ' | 'i' => "i",
            'ş' | 'Ş' => "s",
            'ğ' | 'Ğ' => "g",
            'ü' | 'Ü' => "u",
            'ö' | 'Ö' => "o",
            'ç' | 'Ç' => "c",
            'â' | 'Â' => "a",
            'î' | 'Î' => "i",
            'û' | 'Û' => "u",
            '\u{0307}' => "", // combining dot above (from "İ".to_lowercase())
            _ => {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
                continue;
            }
        };
        out.push_str(mapped);
    }
    out
}

/// Split folded text into word tokens (letters, digits; '.', '_' and '-' split too).
pub fn tokens(s: &str) -> Vec<String> {
    fold(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fold_turkish() {
        assert_eq!(fold("Yazı Boyutu ŞĞÜÖÇİ"), "yazi boyutu sguoci");
        assert_eq!(tokens("terminal.font_size Yazı-boyutu"), vec!["terminal", "font", "size", "yazi", "boyutu"]);
    }
}
