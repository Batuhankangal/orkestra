//! Edit benchmark (`orkestra-agent bench`): put one small seeded bug into a copy of a small
//! source file, ask the agent (prompt mode) to fix it, compare the result byte for byte with the
//! original, print the success rate. Runs the real model: only when the user asks for it.

use crate::util::{Rng, show};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const EXTS: &[&str] = &["rs", "py", "js", "ts", "go", "c", "h", "cpp", "java", "cs", "rb", "mjs", "kt", "swift"];
pub const MAX_FILE: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub file: String,
    pub line: usize,
    pub kind: String,
    pub original: String,
    pub mutated: String,
}

struct Cand {
    line: usize,
    start: usize,
    end: usize,
    with: String,
    kind: &'static str,
}

fn candidates(text: &str) -> Vec<Cand> {
    let ops: &[(&str, &str, &str)] = &[
        ("==", "!=", "karşılaştırma çevrildi"),
        ("!=", "==", "karşılaştırma çevrildi"),
        ("<=", "<", "sınır karşılaştırması"),
        (">=", ">", "sınır karşılaştırması"),
        ("&&", "||", "mantık işleci"),
        ("||", "&&", "mantık işleci"),
        ("true", "false", "mantık değeri"),
        ("false", "true", "mantık değeri"),
    ];
    let num = regex::Regex::new(r"\b\d{1,6}\b").unwrap();
    let mut out = Vec::new();
    let mut offset = 0usize;
    for (i, line) in text.split_inclusive('\n').enumerate() {
        let trimmed = line.trim_start();
        let comment = trimmed.starts_with("//") || trimmed.starts_with('#') || trimmed.starts_with("/*") || trimmed.starts_with('*');
        if !comment {
            for (from, to, kind) in ops {
                for (pos, _) in line.match_indices(from) {
                    let word = from.chars().all(char::is_alphabetic);
                    if word {
                        let before = line[..pos].chars().last();
                        let after = line[pos + from.len()..].chars().next();
                        if before.is_some_and(|c| c.is_alphanumeric() || c == '_') || after.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                            continue;
                        }
                    }
                    // Skip `<=`/`>=` parts of `<<=`, `>>=`, `=>`, `->`.
                    if (*from == "<=" || *from == ">=") && pos > 0 && matches!(line.as_bytes()[pos - 1], b'<' | b'>' | b'=') {
                        continue;
                    }
                    if *from == "==" && line[pos + 2..].starts_with('=') {
                        continue;
                    }
                    out.push(Cand { line: i + 1, start: offset + pos, end: offset + pos + from.len(), with: to.to_string(), kind });
                }
            }
            for m in num.find_iter(line) {
                if let Ok(n) = m.as_str().parse::<u64>() {
                    out.push(Cand { line: i + 1, start: offset + m.start(), end: offset + m.end(), with: (n + 1).to_string(), kind: "sayı bir artırıldı" });
                }
            }
        }
        offset += line.len();
    }
    out
}

/// Seeded task generation: the same files and seed give the same tasks.
pub fn make_tasks(files: &[(String, String)], seed: u64, count: usize) -> Vec<Task> {
    let mut rng = Rng(seed);
    let usable: Vec<&(String, String)> = files.iter().filter(|(_, t)| !candidates(t).is_empty()).collect();
    let mut out = Vec::new();
    if usable.is_empty() {
        return out;
    }
    for _ in 0..count {
        let (name, text) = usable[rng.below(usable.len())];
        let c = candidates(text);
        let pick = &c[rng.below(c.len())];
        let mut mutated = String::with_capacity(text.len() + 2);
        mutated.push_str(&text[..pick.start]);
        mutated.push_str(&pick.with);
        mutated.push_str(&text[pick.end..]);
        out.push(Task { file: name.clone(), line: pick.line, kind: pick.kind.to_string(), original: text.clone(), mutated });
    }
    out
}

pub fn collect(dir: &Path) -> Vec<(String, String)> {
    let mut v = Vec::new();
    for e in ignore::WalkBuilder::new(dir).build().flatten() {
        let p = e.path();
        if !p.is_file() || !p.extension().and_then(|x| x.to_str()).is_some_and(|x| EXTS.contains(&x)) {
            continue;
        }
        let Ok(t) = std::fs::read_to_string(p) else { continue };
        if t.len() > MAX_FILE || t.is_empty() {
            continue;
        }
        let rel = p.strip_prefix(dir).unwrap_or(p);
        v.push((show(rel), t));
    }
    v.sort();
    v
}

pub fn main(argv: &[String]) -> i32 {
    let mut dir: Option<PathBuf> = None;
    let mut seed = 1u64;
    let mut count = 10usize;
    let mut pass: Vec<String> = Vec::new();
    let mut it = argv.iter();
    while let Some(k) = it.next() {
        match k.as_str() {
            "--dir" => dir = it.next().map(PathBuf::from),
            "--seed" => seed = it.next().and_then(|v| v.parse().ok()).unwrap_or(1),
            "--count" => count = it.next().and_then(|v| v.parse().ok()).unwrap_or(10),
            "--base-url" | "--model" | "--context" | "--edit-format" => {
                pass.push(k.clone());
                if let Some(v) = it.next() {
                    pass.push(v.clone());
                }
            }
            other => {
                eprintln!("bench: bilinmeyen seçenek {other}");
                return 2;
            }
        }
    }
    let Some(dir) = dir else {
        eprintln!("bench: --dir <klasör> gerekli");
        return 2;
    };
    let files = collect(&dir);
    let tasks = make_tasks(&files, seed, count);
    if tasks.is_empty() {
        eprintln!("bench: {} içinde uygun küçük kaynak dosya yok", show(&dir));
        return 2;
    }
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("bench: program yolu bulunamadı: {e}");
            return 2;
        }
    };
    let root = std::env::temp_dir().join(format!("orkestra-agent-bench-{seed}-{}", crate::session::new_id()));
    let mut ok = 0usize;
    for (i, t) in tasks.iter().enumerate() {
        let work = root.join(format!("{i:03}"));
        let target = work.join(&t.file);
        if let Some(p) = target.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        if std::fs::write(&target, &t.mutated).is_err() {
            eprintln!("bench: {} yazılamadı", show(&target));
            continue;
        }
        let prompt = format!(
            "{} dosyasında tek bir küçük hata var (satır {} civarında). Hatayı bul ve yalnız onu düzelt; dosyada başka hiçbir şeyi değiştirme.",
            t.file, t.line
        );
        let status = Command::new(&exe).arg("--cwd").arg(&work).arg("--prompt").arg(&prompt).args(&pass).status();
        let got = std::fs::read(&target).unwrap_or_default();
        let pass_ = got == t.original.as_bytes();
        if pass_ {
            ok += 1;
        }
        println!("{:>3} {} {}:{} ({}) çıkış {:?}", i + 1, if pass_ { "GEÇTİ" } else { "KALDI" }, t.file, t.line, t.kind, status.ok().and_then(|s| s.code()));
    }
    println!("başarı: {ok}/{} (yüzde {:.1}); tohum {seed}; çalışma klasörü {}", tasks.len(), ok as f64 * 100.0 / tasks.len() as f64, show(&root));
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_seed_same_tasks() {
        let files = vec![
            ("a.rs".to_string(), "fn f(x: i32) -> bool {\n    x >= 10 && x != 3\n}\n".to_string()),
            ("b.py".to_string(), "def g(n):\n    return n == 2 or True\n".to_string()),
        ];
        let a = make_tasks(&files, 42, 8);
        let b = make_tasks(&files, 42, 8);
        assert_eq!(a.len(), 8);
        assert_eq!(a, b);
        for t in &a {
            assert_ne!(t.original, t.mutated, "every task changes its file");
            assert_eq!(t.mutated.lines().count(), t.original.lines().count());
        }
        let c = make_tasks(&files, 7, 8);
        assert_ne!(a, c, "another seed gives other tasks");
    }
}
