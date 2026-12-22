//! System prompt: the agent's own instructions + project rule files + the shared kit
//! (`{ORKESTRA_HOME}/donanim.toml`: rule files in full, skills as name and description only).

use crate::config::{EditFormat, Model};
use crate::util::{show, user_home};
use std::path::{Path, PathBuf};

const BASE: &str = "You are Orkestra's coding agent. You work inside the user's project folder through tools, in an Orkestra terminal on the user's own computer, with a local model.

How to work:
- Do the task the user gave; keep changes as small as the task allows. Say plainly what you changed and what you could not do.
- Look before you act: read the files you change and search for the code you are unsure about. Do not guess file contents.
- Every tool call passes Orkestra's approval gate. If a call is refused, do not try to reach the same result another way; report the refusal.
- Tool results that are too long are cut in the middle; the full text is saved to a file whose path is in the result, and you can read parts of it.
- Answer in the user's language. Be short.

Tools:
- read: file with line numbers (first 300 lines unless you give offset/limit; very long files show an outline first).
- search: text search across files; literal unless regex is true; honours .gitignore.
- write: create or fully replace a file.
- edit: change an existing file (see the edit rule below). You must have read the file in this session; if it changed since, the edit is refused and you get the new content.
- shell: run a command in the working folder. Commands that run long continue in the background and give a job id; use job to see status, output or to stop it.
- image_read: look at an image file; the picture comes with your next message. If the model cannot see images this returns an error: then use the text tools.
- task: hand a separate, self-contained task to an Orkestra helper session; write the full task text in prompt.
- Tools named mcp__<server>__<tool> belong to external tool servers the user connected; use them like the other tools. Each call passes the approval gate.";

const EDIT_REPLACE: &str = "Edit rule: give old_text exactly as it is in the file (spaces and indentation included), with enough lines around it to match only once; new_text replaces it.";
const EDIT_HASHLINE: &str = "Edit rule: read shows a header [path#TAG] and lines as N:text. Send edit with that path, the TAG, and a list of edits (replace start..end with text, insert_before start, insert_after start, delete start..end). Use the line numbers of the last read for every edit in the call; do not shift them yourself. After an edit the tag changes; read again before the next edit if you need new line numbers.";

/// Rule files from the working folder up to the root: in each folder AGENTS.md, else CLAUDE.md.
/// Far to near. A line `@path` inside a file is replaced by that file once (one level).
pub fn rule_files(cwd: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut dir = Some(cwd.to_path_buf());
    while let Some(d) = dir {
        for name in ["AGENTS.md", "CLAUDE.md"] {
            let p = d.join(name);
            if p.is_file() {
                if let Ok(t) = std::fs::read_to_string(&p) {
                    found.push((p.clone(), expand_links(&t, &d)));
                }
                break;
            }
        }
        dir = d.parent().map(Path::to_path_buf);
    }
    found.reverse();
    found
}

fn expand_links(text: &str, base: &Path) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix('@').filter(|r| !r.is_empty() && !r.contains(char::is_whitespace)) {
            let p = crate::util::resolve(base, rest);
            if let Ok(inner) = std::fs::read_to_string(&p) {
                out.push_str(&format!("<!-- {} -->\n{}\n", show(&p), inner.trim_end()));
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub struct Kit {
    pub rules: Vec<(PathBuf, String)>,
    /// (name, description, SKILL.md path)
    pub skills: Vec<(String, String, PathBuf)>,
}

fn fill(s: &str, vars: &[(String, String)]) -> String {
    let mut out = s.to_string();
    // Variables may refer to each other; a few passes settle them.
    for _ in 0..4 {
        for (k, v) in vars {
            out = out.replace(&format!("{{{k}}}"), v);
        }
    }
    out
}

/// The shared kit file, if present.
pub fn kit(home: &Path) -> Option<Kit> {
    let text = std::fs::read_to_string(home.join("donanim.toml")).ok()?;
    let doc: toml::Table = match text.parse() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("[yönerge] donanim.toml okunamadı: {e}");
            return None;
        }
    };
    let h = show(&user_home());
    let mut vars = vec![("home".to_string(), h.clone()), ("home_win".to_string(), h.replace('/', "\\")), ("orkestra_home".to_string(), show(home))];
    if let Some(t) = doc.get("vars").and_then(|v| v.as_table()) {
        for (k, v) in t {
            if let Some(s) = v.as_str() {
                vars.push((k.clone(), s.to_string()));
            }
        }
    }
    let mut kit = Kit { rules: Vec::new(), skills: Vec::new() };
    for item in doc.get("item").and_then(|v| v.as_array()).into_iter().flatten() {
        let kind = item.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let Some(src) = item.get("source").and_then(|v| v.as_str()) else { continue };
        let src = PathBuf::from(fill(src, &vars));
        match kind {
            "rule" => {
                if let Ok(t) = std::fs::read_to_string(&src) {
                    if !kit.rules.iter().any(|(p, _)| *p == src) {
                        kit.rules.push((src, t));
                    }
                }
            }
            "skill" => collect_skills(&src, 0, &mut kit.skills),
            _ => {}
        }
    }
    Some(kit)
}

fn collect_skills(dir: &Path, depth: usize, out: &mut Vec<(String, String, PathBuf)>) {
    if depth > 3 {
        return;
    }
    let skill = dir.join("SKILL.md");
    if skill.is_file() {
        if let Ok(t) = std::fs::read_to_string(&skill) {
            let (name, desc) = front_matter(&t);
            let name = name.unwrap_or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            out.push((name, desc.unwrap_or_default(), skill));
        }
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for d in dirs {
        collect_skills(&d, depth + 1, out);
    }
}

/// `name` and `description` from a `---` front matter block.
pub fn front_matter(t: &str) -> (Option<String>, Option<String>) {
    let mut lines = t.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None);
    }
    let (mut name, mut desc) = (None, None);
    for l in lines {
        if l.trim() == "---" {
            break;
        }
        let unq = |v: &str| v.trim().trim_matches('"').trim_matches('\'').to_string();
        if let Some(v) = l.strip_prefix("name:") {
            name = Some(unq(v));
        } else if let Some(v) = l.strip_prefix("description:") {
            desc = Some(unq(v));
        }
    }
    (name, desc)
}

pub fn build(model: &Model, cwd: &Path, home: &Path, shell: &str) -> String {
    let mut p = String::from(BASE);
    p.push_str("\n\n");
    p.push_str(if model.edit_format == EditFormat::Hashline { EDIT_HASHLINE } else { EDIT_REPLACE });
    p.push_str(&format!("\n\nWorking folder: {}\nOperating system: {}\n", show(cwd), std::env::consts::OS));
    // Asked of the shell now, not written ahead: the version differs per computer.
    p.push_str(&crate::shell::shell_line(shell, crate::shell::shell_version(shell).as_deref()));
    p.push('\n');
    if model.chat_only {
        p.push_str("\nTools are off for this model; answer in text only.\n");
    }
    if let Some(kit) = kit(home) {
        for (path, text) in &kit.rules {
            p.push_str(&format!("\n# Shared rules ({})\n{}\n", show(path), text.trim_end()));
        }
        if !kit.skills.is_empty() {
            p.push_str("\n# Skills\nWhen a task matches a skill, read its SKILL.md with read before you start and follow it.\n");
            for (n, d, path) in &kit.skills {
                p.push_str(&format!("- {n}: {d} ({})\n", show(path)));
            }
        }
    }
    for (path, text) in rule_files(cwd) {
        p.push_str(&format!("\n# Project rules ({})\n{}\n", show(&path), text.trim_end()));
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn front_matter_reads_name_and_description() {
        let (n, d) = front_matter("---\nname: kapat\ndescription: \"Oturum kapanışı\"\n---\nbody");
        assert_eq!(n.as_deref(), Some("kapat"));
        assert_eq!(d.as_deref(), Some("Oturum kapanışı"));
    }
    #[test]
    fn kit_rules_and_skills_only_head() {
        let t = std::env::temp_dir().join(format!("oa-kit-{}", crate::session::new_id()));
        let sk = t.join("paket/skills/bir");
        std::fs::create_dir_all(&sk).unwrap();
        std::fs::write(sk.join("SKILL.md"), "---\nname: bir\ndescription: birinci beceri\n---\nGİZLİ GÖVDE\n").unwrap();
        std::fs::write(t.join("paket/KURAL.md"), "ortak kural satırı").unwrap();
        std::fs::write(
            t.join("donanim.toml"),
            "[vars]\npaket = \"{orkestra_home}/paket\"\n[[item]]\nid=\"k\"\nkind=\"rule\"\nsource=\"{paket}/KURAL.md\"\ncompare=\"file\"\n[[item]]\nid=\"s\"\nkind=\"skill\"\nsource=\"{paket}/skills\"\ncompare=\"tree\"\ninclude=[\"*.md\"]\n",
        )
        .unwrap();
        let k = kit(&t).unwrap();
        assert_eq!(k.rules.len(), 1);
        assert_eq!(k.skills.len(), 1);
        assert_eq!(k.skills[0].0, "bir");
        let _ = std::fs::remove_dir_all(&t);
    }
}
