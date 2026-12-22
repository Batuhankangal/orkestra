//! Öğe ağacı farkı (saf işlev; arka uca ve ekrana dokunmaz).
//!
//! İki ağaç (`Vec<ElementNode>`) `key` ile eşleştirilir; numara (`index`) eşleştirmede kullanılmaz,
//! çünkü eylemden sonra numaralar yeniden dağıtılabilir. Aynı `key` bir ağaçta birden çok kez geçerse
//! n'inci geçiş n'inci geçişle eşleşir.
//!
//! Sonuç: `added` (yeni ağaçta olup eskide olmayan), `changed` (ad, değer ya da durum değişenler),
//! `removed` (eski ağaçta olup yenide olmayan). Durumlar küme sayılır: sıra farkı değişiklik değildir.

use crate::backend::ElementNode;
use serde::Serialize;
use std::collections::HashMap;

/// Öğenin fark raporundaki kısa hâli.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Brief {
    pub index: u32,
    pub key: String,
    pub name: String,
    pub role: String,
    pub value: Option<String>,
    pub states: Vec<String>,
}

/// Bir öğenin karşılaştırılan alanları.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Snapshot {
    pub name: String,
    pub value: Option<String>,
    pub states: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Change {
    /// Yeni ağaçtaki numara.
    pub index: u32,
    pub key: String,
    /// Yeni ağaçtaki ad.
    pub name: String,
    pub before: Snapshot,
    pub after: Snapshot,
}

#[derive(Clone, Debug, PartialEq, Serialize, Default)]
pub struct TreeDiff {
    pub added: Vec<Brief>,
    pub changed: Vec<Change>,
    pub removed: Vec<Brief>,
}

impl TreeDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty()
    }
}

fn brief(n: &ElementNode) -> Brief {
    Brief { index: n.index, key: n.key.clone(), name: n.name.clone(), role: n.role.clone(), value: n.value.clone(), states: n.states.clone() }
}

fn snap(n: &ElementNode) -> Snapshot {
    let mut states = n.states.clone();
    states.sort();
    Snapshot { name: n.name.clone(), value: n.value.clone(), states }
}

/// `(key, kaçıncı geçiş)` anahtarıyla düğüm sırası.
fn index_by_key(nodes: &[ElementNode]) -> HashMap<(String, usize), usize> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut out = HashMap::new();
    for (i, n) in nodes.iter().enumerate() {
        let c = seen.entry(n.key.as_str()).or_insert(0);
        out.insert((n.key.clone(), *c), i);
        *c += 1;
    }
    out
}

pub fn diff(old: &[ElementNode], new: &[ElementNode]) -> TreeDiff {
    let old_map = index_by_key(old);
    let new_map = index_by_key(new);
    let mut d = TreeDiff::default();
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for n in new {
        let c = seen.entry(n.key.as_str()).or_insert(0);
        let id = (n.key.clone(), *c);
        *c += 1;
        match old_map.get(&id) {
            None => d.added.push(brief(n)),
            Some(&oi) => {
                let (before, after) = (snap(&old[oi]), snap(n));
                if before != after {
                    d.changed.push(Change { index: n.index, key: n.key.clone(), name: n.name.clone(), before, after });
                }
            }
        }
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for n in old {
        let c = seen.entry(n.key.as_str()).or_insert(0);
        let id = (n.key.clone(), *c);
        *c += 1;
        if !new_map.contains_key(&id) {
            d.removed.push(brief(n));
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Rect;

    fn n(index: u32, key: &str, name: &str, value: Option<&str>, states: &[&str]) -> ElementNode {
        ElementNode {
            index,
            key: key.into(),
            parent: None,
            depth: 0,
            name: name.into(),
            role: "Edit".into(),
            automation_id: String::new(),
            class: String::new(),
            value: value.map(str::to_string),
            states: states.iter().map(|s| s.to_string()).collect(),
            actions: vec![],
            rect: Rect::default(),
        }
    }

    fn keys(v: &[Brief]) -> Vec<&str> {
        v.iter().map(|b| b.key.as_str()).collect()
    }

    /// Beklenen değerler kod yazılmadan önce tabloya yazıldı:
    /// (ad, eski, yeni, eklenen anahtarlar, silinen anahtarlar, değişen anahtarlar)
    #[test]
    fn fark_tablosu() {
        type Case = (&'static str, Vec<ElementNode>, Vec<ElementNode>, Vec<&'static str>, Vec<&'static str>, Vec<&'static str>);
        let a = n(0, "a", "Ad", Some(""), &["enabled"]);
        let b = n(1, "b", "Tamam", None, &["enabled"]);
        let c = n(2, "c", "Kabul", None, &["enabled", "unchecked"]);
        let cases: Vec<Case> = vec![
            ("aynı ağaç boş fark", vec![a.clone(), b.clone()], vec![a.clone(), b.clone()], vec![], vec![], vec![]),
            ("eklenen", vec![a.clone()], vec![a.clone(), b.clone()], vec!["b"], vec![], vec![]),
            ("silinen", vec![a.clone(), b.clone()], vec![a.clone()], vec![], vec!["b"], vec![]),
            ("değer değişti", vec![a.clone()], vec![n(0, "a", "Ad", Some("Ali"), &["enabled"])], vec![], vec![], vec!["a"]),
            ("durum değişti", vec![c.clone()], vec![n(2, "c", "Kabul", None, &["enabled", "checked"])], vec![], vec![], vec!["c"]),
            ("ad değişti", vec![b.clone()], vec![n(1, "b", "İptal", None, &["enabled"])], vec![], vec![], vec!["b"]),
            (
                "hepsi birlikte",
                vec![a.clone(), b.clone(), c.clone()],
                vec![n(0, "a", "Ad", Some("Ali"), &["enabled"]), c.clone(), n(3, "d", "Yeni", None, &[])],
                vec!["d"],
                vec!["b"],
                vec!["a"],
            ),
            ("boş ağaçlar", vec![], vec![], vec![], vec![], vec![]),
            ("boştan doluya", vec![], vec![a.clone(), b.clone()], vec!["a", "b"], vec![], vec![]),
            ("dolu ağaçtan boşa", vec![a.clone(), b.clone()], vec![], vec![], vec!["a", "b"], vec![]),
            ("numara kaydı fark sayılmaz", vec![a.clone(), b.clone()], vec![n(5, "b", "Tamam", None, &["enabled"]), n(6, "a", "Ad", Some(""), &["enabled"])], vec![], vec![], vec![]),
            ("durum sırası fark sayılmaz", vec![c.clone()], vec![n(2, "c", "Kabul", None, &["unchecked", "enabled"])], vec![], vec![], vec![]),
        ];
        for (name, old, new, add, rem, chg) in cases {
            let d = diff(&old, &new);
            assert_eq!(keys(&d.added), add, "{name}: eklenen");
            assert_eq!(keys(&d.removed), rem, "{name}: silinen");
            let got: Vec<&str> = d.changed.iter().map(|c| c.key.as_str()).collect();
            assert_eq!(got, chg, "{name}: değişen");
        }
    }

    #[test]
    fn degisim_ayrintisi_once_sonra_tasir() {
        let old = vec![n(0, "a", "Ad", Some(""), &["enabled"])];
        let new = vec![n(4, "a", "Ad", Some("Ali"), &["focused", "enabled"])];
        let d = diff(&old, &new);
        assert_eq!(d.changed.len(), 1);
        let c = &d.changed[0];
        assert_eq!(c.index, 4, "yeni ağaçtaki numara");
        assert_eq!(c.before.value.as_deref(), Some(""));
        assert_eq!(c.after.value.as_deref(), Some("Ali"));
        assert_eq!(c.after.states, vec!["enabled".to_string(), "focused".to_string()]);
    }

    #[test]
    fn ayni_anahtar_iki_kez_gecerse_sirayla_eslesir() {
        let old = vec![n(0, "x", "Bir", None, &[]), n(1, "x", "İki", None, &[])];
        let new = vec![n(0, "x", "Bir", None, &[]), n(1, "x", "İki", None, &[]), n(2, "x", "Üç", None, &[])];
        let d = diff(&old, &new);
        assert_eq!(d.added.len(), 1);
        assert_eq!(d.added[0].name, "Üç");
        assert!(d.changed.is_empty() && d.removed.is_empty());
    }
}
