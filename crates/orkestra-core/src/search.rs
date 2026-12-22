//! Search over commands and settings, in both languages, with Turkish letter folding.

use crate::registry::Registry;
use crate::settings::SettingsSchema;
use crate::text::{Lang, Text, fold, tokens};
use serde_json::{Value, json};

const STOP_WORDS: &[&str] = &[
    "the", "a", "an", "to", "of", "and", "or", "in", "on", "for", "how", "do", "i", "my", "is", "it", "me", "can",
    "ve", "veya", "bir", "ile", "icin", "nasil", "ne", "bu", "su", "o", "de", "da", "mi", "mu", "ben", "beni",
    "bana", "lutfen", "biraz",
];

/// Stems (after Turkish letter folding) of words that name a size: "boyut", "büyüt", "büyük",
/// "küçük", "küçült", "size", "bigger", "smaller"… A query with such a word asks about a size,
/// so entries whose id or title names a size go first (karar 8: "terminal yazı tipi boyutu"
/// is the size of the font, not the font).
const SIZE_STEMS: &[&str] = &["boyut", "buyu", "kucu", "punto", "size", "big", "small", "large"];

fn is_size_word(token: &str) -> bool {
    SIZE_STEMS.iter().any(|s| token.starts_with(s))
}

struct Field {
    weight: f64,
    tokens: Vec<String>,
}

struct Entry {
    kind: &'static str,
    id: String,
    title: Text,
    summary: Text,
    fields: Vec<Field>,
    /// The id or the title names a size.
    about_size: bool,
}

fn names_size(id: &str, title: &Text) -> bool {
    tokens(id).iter().chain(text_tokens(title).iter()).any(|t| is_size_word(t))
}

fn text_tokens(t: &Text) -> Vec<String> {
    let mut v = tokens(&t.tr);
    v.extend(tokens(&t.en));
    v
}

fn entries(registry: &Registry, settings: &SettingsSchema) -> Vec<Entry> {
    let mut out = Vec::new();
    for c in registry.commands.values() {
        out.push(Entry {
            kind: "command",
            id: c.id.clone(),
            title: c.title.clone(),
            summary: c.summary.clone(),
            about_size: names_size(&c.id, &c.title),
            fields: vec![
                Field { weight: 3.0, tokens: tokens(&c.id) },
                Field { weight: 2.0, tokens: text_tokens(&c.title) },
                Field { weight: 1.5, tokens: text_tokens(&c.keywords) },
                Field { weight: 1.0, tokens: text_tokens(&c.summary) },
                Field { weight: 0.8, tokens: text_tokens(&c.when_to_use) },
            ],
        });
    }
    for s in settings.settings.values() {
        let mut allowed = Vec::new();
        for a in &s.allowed {
            allowed.extend(tokens(&a.value));
            allowed.extend(text_tokens(&a.label));
        }
        out.push(Entry {
            kind: "setting",
            id: s.key.clone(),
            title: s.title.clone(),
            summary: s.description.clone(),
            about_size: names_size(&s.key, &s.title),
            fields: vec![
                Field { weight: 3.0, tokens: tokens(&s.key) },
                Field { weight: 2.0, tokens: text_tokens(&s.title) },
                Field { weight: 1.5, tokens: text_tokens(&s.keywords) },
                Field { weight: 1.0, tokens: text_tokens(&s.description) },
                Field { weight: 0.8, tokens: allowed },
            ],
        });
    }
    out
}

fn common_prefix(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
}

/// How well query token `q` matches entry token `t` (0 = no match).
fn token_match(q: &str, t: &str) -> f64 {
    let ql = q.chars().count();
    let tl = t.chars().count();
    if q == t {
        return 3.0;
    }
    if ql >= 3 && t.starts_with(q) {
        return 2.0; // "boy" -> "boyutu"
    }
    if tl >= 4 && q.starts_with(t) {
        return 2.0; // "boyutunu" -> "boyutu" (Turkish suffixes)
    }
    let cp = common_prefix(q, t);
    if cp >= 5 || (cp >= 4 && ql >= 5 && tl >= 5) {
        return 1.0;
    }
    if ql >= 4 && t.contains(q) {
        return 1.0;
    }
    0.0
}

pub fn search(
    registry: &Registry,
    settings: &SettingsSchema,
    query: &str,
    lang: Lang,
    kind: &str,
    limit: usize,
) -> Vec<Value> {
    let folded_query = fold(query.trim());
    let mut q_tokens: Vec<String> = tokens(query).into_iter().filter(|t| !STOP_WORDS.contains(&t.as_str())).collect();
    if q_tokens.is_empty() {
        q_tokens = tokens(query);
    }
    let asks_size = q_tokens.iter().any(|t| is_size_word(t));
    let mut scored: Vec<(f64, Entry)> = Vec::new();
    for e in entries(registry, settings) {
        if kind != "all" && kind != e.kind {
            continue;
        }
        let mut total = 0.0;
        let mut matched = 0usize;
        for q in &q_tokens {
            let mut best = 0.0f64;
            for f in &e.fields {
                for t in &f.tokens {
                    let m = token_match(q, t) * f.weight;
                    if m > best {
                        best = m;
                    }
                }
            }
            if best > 0.0 {
                matched += 1;
                total += best;
            }
        }
        if fold(&e.id) == folded_query {
            total += 20.0;
            matched = q_tokens.len().max(1);
        }
        if matched == 0 {
            continue;
        }
        let coverage = matched as f64 / q_tokens.len().max(1) as f64;
        let mut score = total * coverage * coverage;
        if asks_size && e.about_size {
            score *= 1.5;
        }
        scored.push((score, e));
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.id.cmp(&b.1.id)));
    scored
        .into_iter()
        .take(limit)
        .map(|(score, e)| {
            json!({
                "kind": e.kind,
                "id": e.id,
                "title": e.title.get(lang),
                "summary": e.summary.get(lang),
                "score": (score * 100.0).round() / 100.0,
            })
        })
        .collect()
}
