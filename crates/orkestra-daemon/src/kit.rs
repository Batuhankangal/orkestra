//! Adım 3: the shared kit (ortak donanım) of the agent programs — rules, skills, hooks, tool
//! links, memory, lessons, recipes — as data (karar 9, 10).
//!
//! The item list lives in `ORKESTRA_HOME/donanim.toml` (example: `docs/donanim.ornek.toml`).
//! Each item has a kind, a source, one target per program and a comparison: `file` (content
//! digest), `tree` (digest of a folder tree; only the files matching the item's `include`
//! patterns), `link` (the target is a link to the source), `line` (a thin link file holds a
//! given line) or `json_keys` (the values at the listed JSON Pointer paths are equal).
//! `kit.status` only reads; it is computed when asked (command, agent launch, handover); there
//! is no file watcher. `kit.sync` backs the targets up under `ORKESTRA_HOME/kit-backups/` first,
//! then runs the kit file's installer command once (it syncs every program) if one is defined,
//! else copies the items; `kit.restore` puts a backup back.
//!
//! Han kararları (tur 2): a `tree` item MUST list `include` patterns; a file outside them is
//! never hashed, copied, backed up or removed, and an item without them is "incomplete" (tanım
//! eksik) in the status. A `json_keys` item reads, writes, backs up and restores only the
//! listed paths; the rest of the file keeps its values (the file is written back as indented
//! JSON in its own key order).
//!
//! Credentials are never read, listed or copied: a path with a component named `auth.json`,
//! `.credentials*`, `*token*` or `oauth*` is refused by the code, whatever the data says
//! (karar 3, 15).

use crate::commands::Daemon;
use crate::gitfs::slash;
use orkestra_core::{CmdError, Core, CoreBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const KIT_FILE: &str = "donanim.toml";
pub const BACKUP_DIR: &str = "kit-backups";
pub const KINDS: &[&str] = &["rule", "skill", "hook", "tool_link", "memory", "lesson", "recipe"];
pub const COMPARES: &[&str] = &["file", "tree", "link", "line", "json_keys"];

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KitFile {
    /// Placeholders (`{name}`) used in paths; `{home}` (the user's folder) and
    /// `{orkestra_home}` are built in.
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
    /// Optional installer command run by kit.sync instead of copying (e.g. the package's
    /// install script). It runs once and syncs every program; it takes no program argument.
    #[serde(default)]
    pub install: Option<Install>,
    #[serde(default, rename = "item")]
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub timeout_s: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub title: Option<String>,
    pub source: String,
    pub compare: String,
    /// For `compare = "line"`: the line the target file must hold.
    #[serde(default)]
    pub line: Option<String>,
    /// For `compare = "tree"`: relative paths (or their first parts) left out of the
    /// comparison and the copy (e.g. a program's own sub folder).
    #[serde(default)]
    pub skip: Vec<String>,
    /// For `compare = "tree"` (required): patterns of the files that belong to the item. A
    /// pattern matches the relative path or the file name; `*` matches any run of characters
    /// (the path separator included). Files outside them are never read or written.
    #[serde(default)]
    pub include: Vec<String>,
    /// For `compare = "json_keys"` (required): JSON Pointer paths (`/hooks`, `/statusLine`).
    #[serde(default)]
    pub keys: Vec<String>,
    /// Program name (agents/*.toml) → target path.
    pub targets: BTreeMap<String, String>,
    /// Placeholders an installer opens when it copies the source (adım 4, karar 12a; e.g.
    /// `{{USERPROFILE}}`). The comparison opens them in the source first: a target equal to
    /// any listed form counts as the same. The sync writes the copy opened with the first
    /// form. Values may use the path placeholders (`{home}`, `{home_win}`, `[vars]`).
    #[serde(default)]
    pub expand: Vec<Expand>,
    /// Adım 4, karar 12b: the item only shows a state; kit.sync and its backup leave it alone
    /// (e.g. lesson and recipe books that grow in the live home).
    #[serde(default)]
    pub status_only: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expand {
    /// The text in the source, e.g. `{{USERPROFILE}}`.
    pub placeholder: String,
    /// The forms it may take in a target, e.g. `["{home}", "{home_win}"]`.
    pub values: Vec<String>,
}

/// The source bytes opened with every form of the item's placeholders: form i uses the i-th
/// value of each placeholder (or its last value). One form (the raw bytes) without placeholders.
fn opened_forms(bytes: &[u8], expand: &[Expand]) -> Vec<Vec<u8>> {
    let present: Vec<&Expand> = expand.iter().filter(|e| !e.placeholder.is_empty() && !e.values.is_empty() && contains(bytes, e.placeholder.as_bytes())).collect();
    if present.is_empty() {
        return vec![bytes.to_vec()];
    }
    let n = present.iter().map(|e| e.values.len()).max().unwrap_or(1);
    (0..n)
        .map(|i| {
            let mut out = bytes.to_vec();
            for e in &present {
                let v = &e.values[i.min(e.values.len() - 1)];
                out = replace_bytes(&out, e.placeholder.as_bytes(), v.as_bytes());
            }
            out
        })
        .collect()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

fn replace_bytes(hay: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if hay[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    out
}

/// Digests of every opened form of a source file (one digest when nothing is opened).
fn source_digests(p: &Path, expand: &[Expand]) -> Option<Vec<String>> {
    if expand.is_empty() {
        return file_digest(p).map(|d| vec![d]);
    }
    let bytes = std::fs::read(p).ok()?;
    Some(opened_forms(&bytes, expand).iter().map(|b| hex(&Sha256::digest(b))).collect())
}

/// A path component that may hold a credential: never opened, listed or copied.
pub fn is_secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "auth.json" || n.starts_with(".credentials") || n.contains("token") || n.starts_with("oauth")
}

fn has_secret(p: &Path) -> bool {
    p.components().any(|c| c.as_os_str().to_str().is_some_and(is_secret_name))
}

fn kit_path(core: &Core) -> PathBuf {
    core.home.join(KIT_FILE)
}

fn expand(raw: &str, vars: &BTreeMap<String, String>) -> String {
    expand_text(raw, vars).replace('\\', "/")
}

/// Placeholders only (no slash change): for the `line` of a thin link file.
fn expand_text(raw: &str, vars: &BTreeMap<String, String>) -> String {
    let mut s = raw.to_string();
    // Two rounds: a variable may use another one or a built-in.
    for _ in 0..2 {
        for (k, v) in vars {
            s = s.replace(&format!("{{{k}}}"), v);
        }
    }
    s
}

/// The kit file with every path expanded. Err = the file is missing or invalid (the reason).
pub fn load(core: &Core) -> Result<KitFile, String> {
    let path = kit_path(core);
    let text = std::fs::read_to_string(&path).map_err(|_| format!("no kit file at {} (example: docs/donanim.ornek.toml)", slash(&path)))?;
    let mut kit: KitFile = toml::from_str(&text).map_err(|e| format!("kit file {} is invalid: {e}", slash(&path)))?;
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    vars.insert("home".into(), home.replace('\\', "/"));
    vars.insert("home_win".into(), home.replace('/', "\\"));
    vars.insert("orkestra_home".into(), slash(&core.home));
    for (k, v) in kit.vars.clone() {
        let e = expand(&v, &vars);
        vars.insert(k, e);
    }
    let mut problems = Vec::new();
    let mut ids = Vec::new();
    for it in &mut kit.items {
        if ids.contains(&it.id) {
            problems.push(format!("item {} is written twice", it.id));
        }
        ids.push(it.id.clone());
        if !KINDS.contains(&it.kind.as_str()) {
            problems.push(format!("item {}: kind must be one of {}", it.id, KINDS.join(", ")));
        }
        if !COMPARES.contains(&it.compare.as_str()) {
            problems.push(format!("item {}: compare must be one of {}", it.id, COMPARES.join(", ")));
        }
        if it.compare == "line" && it.line.as_deref().is_none_or(|l| l.trim().is_empty()) {
            problems.push(format!("item {}: compare = \"line\" needs line", it.id));
        }
        if let Some(k) = it.keys.iter().find(|k| !k.starts_with('/')) {
            problems.push(format!("item {}: key {k:?} is not a JSON Pointer (it must start with /)", it.id));
        }
        it.source = expand(&it.source, &vars);
        it.line = it.line.as_deref().map(|l| expand_text(l, &vars));
        for t in it.targets.values_mut() {
            *t = expand(t, &vars);
        }
        for e in &mut it.expand {
            // A form keeps its own separators (the installer writes both kinds).
            e.values = e.values.iter().map(|v| expand_text(v, &vars)).collect();
            if e.placeholder.is_empty() || e.values.is_empty() {
                problems.push(format!("item {}: expand needs a placeholder and at least one value", it.id));
            }
        }
    }
    if let Some(i) = &mut kit.install {
        if i.program.contains("{program}") || i.args.iter().any(|a| a.contains("{program}")) {
            problems.push("[install] runs once for every program; {program} is not available".to_string());
        }
        i.program = expand(&i.program, &vars);
        i.args = i.args.iter().map(|a| expand(a, &vars)).collect();
    }
    if !problems.is_empty() {
        return Err(format!("kit file {} is invalid: {}", slash(&path), problems.join("; ")));
    }
    Ok(kit)
}

// ---------------------------------------------------------------------------------------------
// Comparison
// ---------------------------------------------------------------------------------------------

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn file_digest(p: &Path) -> Option<String> {
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(hex(&h.finalize()))
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false)
}

/// Path written for comparison: forward slashes, no `\\?\` prefix, lower case.
fn norm(p: &str) -> String {
    p.replace('\\', "/").trim_start_matches("//?/").trim_start_matches("/??/").trim_end_matches('/').to_lowercase()
}

/// Relative path → digest of every file in a tree (links are recorded by their target and not
/// followed; credential names and `skip` entries are left out).
/// A `skip` entry is a relative path (the entry and everything under it) or, when it holds
/// `*`, a pattern matched against the file or folder name at any depth (e.g. `*.bak-*`).
fn skipped(rel: &str, name: &str, skip: &[String]) -> bool {
    skip.iter().any(|s| if s.contains('*') { wildcard(s, name) } else { rel == s || rel.starts_with(&format!("{s}/")) })
}

/// `*` matches any run of characters (no other special character).
fn wildcard(pat: &str, text: &str) -> bool {
    let parts: Vec<&str> = pat.split('*').collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

/// Han kararı (tur 2, karar 3): a file belongs to a tree item only when an `include` pattern
/// matches its relative path or its name.
fn included(rel: &str, name: &str, include: &[String]) -> bool {
    include.iter().any(|p| wildcard(p, rel) || wildcard(p, name))
}

/// Why an item cannot be compared as written (state `incomplete`), or None.
fn incomplete(it: &Item) -> Option<String> {
    match it.compare.as_str() {
        "tree" if it.include.is_empty() => Some("tanım eksik: a tree item needs include patterns (e.g. include = [\"*.md\"]); no file of it is read".into()),
        "json_keys" if it.keys.is_empty() => Some("tanım eksik: a json_keys item needs keys (JSON Pointer paths, e.g. keys = [\"/hooks\"])".into()),
        _ => None,
    }
}

/// Like [`tree_map`] for a source tree: every file maps to the digests of its opened forms.
fn tree_map_forms(root: &Path, include: &[String], skip: &[String], expand: &[Expand]) -> BTreeMap<String, Vec<String>> {
    let raw = tree_map(root, include, skip);
    if expand.is_empty() {
        return raw.into_iter().map(|(k, v)| (k, vec![v])).collect();
    }
    raw.into_iter()
        .map(|(k, v)| {
            if v.starts_with("link:") {
                return (k, vec![v]);
            }
            let forms = source_digests(&root.join(&k), expand).unwrap_or_else(|| vec![v.clone()]);
            (k, forms)
        })
        .collect()
}

fn tree_map(root: &Path, include: &[String], skip: &[String]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if is_secret_name(&name) {
                continue;
            }
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if skipped(&r, &name, skip) {
                continue;
            }
            let p = e.path();
            let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
            if m.is_dir() && !m.file_type().is_symlink() {
                stack.push((p, r));
                continue;
            }
            if !included(&r, &name, include) {
                continue;
            }
            if m.file_type().is_symlink() {
                let to = std::fs::read_link(&p).map(|t| norm(&t.display().to_string())).unwrap_or_default();
                out.insert(r, format!("link:{to}"));
            } else if let Some(d) = file_digest(&p) {
                out.insert(r, d);
            }
        }
    }
    out
}

/// State of one item for one program: (state, detail). States: `same`, `different`,
/// `missing` (no target), `source_missing`, `refused` (a credential path).
fn compare(it: &Item, target: &str) -> (&'static str, Value) {
    let (src, dst) = (Path::new(&it.source), Path::new(target));
    if has_secret(src) || has_secret(dst) {
        return ("refused", json!("a credential path is never read"));
    }
    if let Some(why) = incomplete(it) {
        return ("incomplete", json!(why));
    }
    match it.compare.as_str() {
        "file" => {
            let Some(a) = (src.is_file()).then(|| source_digests(src, &it.expand)).flatten() else { return ("source_missing", Value::Null) };
            if !dst.exists() {
                return ("missing", Value::Null);
            }
            match file_digest(dst) {
                Some(b) if a.contains(&b) => ("same", Value::Null),
                Some(_) => ("different", json!("content differs")),
                None => ("different", json!("target is not a readable file")),
            }
        }
        "tree" => {
            if !src.is_dir() {
                return ("source_missing", Value::Null);
            }
            if !dst.exists() {
                return ("missing", Value::Null);
            }
            let (a, b) = (tree_map_forms(src, &it.include, &it.skip, &it.expand), tree_map(dst, &it.include, &it.skip));
            let mut diff: Vec<String> = Vec::new();
            for (k, forms) in &a {
                match b.get(k) {
                    None => diff.push(format!("missing {k}")),
                    Some(w) if !forms.contains(w) => diff.push(format!("different {k}")),
                    _ => {}
                }
            }
            for k in b.keys().filter(|k| !a.contains_key(*k)) {
                diff.push(format!("extra {k}"));
            }
            if diff.is_empty() {
                return ("same", json!({ "files": a.len() }));
            }
            let n = diff.len();
            diff.truncate(10);
            ("different", json!({ "files": a.len(), "differences": n, "first": diff }))
        }
        "link" => {
            if !src.exists() {
                return ("source_missing", Value::Null);
            }
            if std::fs::symlink_metadata(dst).is_err() {
                return ("missing", Value::Null);
            }
            if !is_link(dst) {
                return ("different", json!("target is not a link"));
            }
            let to = std::fs::read_link(dst).map(|t| norm(&t.display().to_string())).unwrap_or_default();
            let want = std::fs::canonicalize(src).map(|c| norm(&c.display().to_string())).unwrap_or_else(|_| norm(&it.source));
            let to_canon = std::fs::canonicalize(dst).map(|c| norm(&c.display().to_string())).unwrap_or_default();
            if to == want || to_canon == want || to == norm(&it.source) {
                ("same", json!({ "link_to": to }))
            } else {
                ("different", json!({ "link_to": to, "expected": norm(&it.source) }))
            }
        }
        "json_keys" => {
            let Some(a) = read_json(src) else {
                return if src.is_file() { ("different", json!("the source is not valid JSON")) } else { ("source_missing", Value::Null) };
            };
            if !dst.exists() {
                return ("missing", Value::Null);
            }
            let Some(b) = read_json(dst) else { return ("different", json!("the target is not valid JSON")) };
            // Only the paths are reported, never the values (a settings file may hold secrets).
            let diff: Vec<&String> = it.keys.iter().filter(|k| a.pointer(k) != b.pointer(k)).collect();
            if diff.is_empty() {
                ("same", json!({ "keys": it.keys.len() }))
            } else {
                ("different", json!({ "keys": it.keys.len(), "differences": diff.len(), "first": diff }))
            }
        }
        "line" => {
            if !src.exists() {
                return ("source_missing", Value::Null);
            }
            let Ok(text) = std::fs::read_to_string(dst) else { return ("missing", Value::Null) };
            let want = it.line.as_deref().unwrap_or("").trim();
            if text.lines().any(|l| l.trim() == want) {
                ("same", Value::Null)
            } else {
                ("different", json!(format!("line {want:?} is not in the file")))
            }
        }
        _ => ("different", json!("unknown comparison")),
    }
}

/// Status of every program in the kit (or only `program`).
pub fn status(core: &Core, only: Option<&str>) -> Value {
    let kit = match load(core) {
        Ok(k) => k,
        Err(reason) => return json!({ "file": slash(&kit_path(core)), "exists": kit_path(core).is_file(), "readable": false, "reason": reason, "programs": {}, "backups": backups(core) }),
    };
    let mut programs: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for it in &kit.items {
        for (prog, target) in &it.targets {
            if only.is_some_and(|o| o != prog) {
                continue;
            }
            let (state, detail) = compare(it, target);
            programs.entry(prog.clone()).or_default().push(json!({
                "id": it.id, "kind": it.kind, "title": it.title, "compare": it.compare,
                "source": it.source, "target": target, "state": state, "detail": detail,
                "status_only": it.status_only,
            }));
        }
    }
    let out: serde_json::Map<String, Value> = programs
        .into_iter()
        .map(|(p, items)| {
            let count = |s: &str| items.iter().filter(|i| i["state"] == s).count();
            let state = if items.iter().all(|i| i["state"] == "same") { "same" } else { "different" };
            let v = json!({
                "state": state,
                "same": count("same"), "different": count("different"), "missing": count("missing"),
                "source_missing": count("source_missing"), "refused": count("refused"), "incomplete": count("incomplete"),
                "items": items,
            });
            (p, v)
        })
        .collect();
    json!({
        "file": slash(&kit_path(core)), "exists": true, "readable": true, "reason": Value::Null,
        "installer": kit.install.as_ref().map(|i| json!({ "program": i.program, "args": i.args })),
        "programs": out, "checked_at": orkestra_core::now_rfc3339(), "backups": backups(core),
    })
}

/// Karar 9: the card warning of an agent opened in `program` when its kit is not "same";
/// writes one open `kit_drift` news record per program. None when the kit file is missing or
/// does not list the program.
pub fn warning_for(core: &Core, program: &str) -> Option<Value> {
    let st = status(core, Some(program));
    let p = st["programs"].get(program)?;
    // Adım 5a (MIMARI §13.8, Han kararı 5): an item that only shows a state (`status_only`,
    // e.g. a lesson book that grows in the live home) never counts in the card warning.
    let counted: Vec<&Value> = p["items"].as_array()?.iter().filter(|i| i["status_only"] != true).collect();
    let ids: Vec<Value> = counted.iter().filter(|i| i["state"] != "same").map(|i| json!({ "id": i["id"], "state": i["state"] })).collect();
    if ids.is_empty() {
        return None;
    }
    let n_of = |s: &str| counted.iter().filter(|i| i["state"] == s).count();
    // Karar 12d: items whose definition is incomplete are counted apart from real differences.
    let incomplete_n = n_of("incomplete") as u64;
    let unequal_n = ids.len() as u64 - incomplete_n;
    let mut message = core.text("kit.warning").replace("{program}", program).replace("{n}", &unequal_n.to_string());
    if unequal_n == 0 {
        // Only incomplete definitions: the card does not say "0 items are not the same".
        message = core.text("kit.warning_only_incomplete").replace("{program}", program).replace("{k}", &incomplete_n.to_string());
    } else if incomplete_n > 0 {
        message = format!("{message} {}", core.text("kit.warning_incomplete").replace("{k}", &incomplete_n.to_string()));
    }
    let w = json!({
        "state": "different", "different": n_of("different"), "missing": n_of("missing"), "source_missing": n_of("source_missing"), "incomplete": incomplete_n,
        "status_only_left_out": p["items"].as_array().map(|a| a.iter().filter(|i| i["status_only"] == true && i["state"] != "same").count()).unwrap_or(0),
        "unequal": unequal_n, "items": ids, "checked_at": st["checked_at"], "message": message,
    });
    let title = core.text("notice.kit_title").replace("{program}", program);
    crate::devir::notice(core, "kit_drift", Some(program), None, Some(&format!("kit:{program}")), &title, w["message"].as_str().unwrap_or(""), w.clone());
    Some(w)
}

// ---------------------------------------------------------------------------------------------
// Backup, sync, restore
// ---------------------------------------------------------------------------------------------

fn backups(core: &Core) -> Vec<Value> {
    let dir = core.home.join(BACKUP_DIR);
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let m = e.path().join("manifest.json");
            if let Ok(t) = std::fs::read_to_string(&m) {
                if let Ok(v) = serde_json::from_str::<Value>(&t) {
                    out.push(json!({ "name": e.file_name().to_string_lossy(), "path": slash(&e.path()), "program": v["program"], "programs": v["programs"], "created_at": v["created_at"], "items": v["items"].as_array().map(|a| a.len()) }));
                }
            }
        }
    }
    out.sort_by(|a, b| b["created_at"].as_str().cmp(&a["created_at"].as_str()));
    out
}

fn read_json(p: &Path) -> Option<Value> {
    let t = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()
}

fn write_json(p: &Path, v: &Value) -> Result<(), String> {
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(v).map_err(|e| e.to_string())?;
    std::fs::write(p, format!("{text}\n")).map_err(|e| e.to_string())
}

/// JSON Pointer tokens of `/a/b~1c` → ["a", "b/c"].
fn tokens(ptr: &str) -> Vec<String> {
    ptr.split('/').skip(1).map(|t| t.replace("~1", "/").replace("~0", "~")).collect()
}

/// Sets (`Some`) or removes (`None`) the value at `ptr`; missing objects on the way are
/// created. An array on the way is entered only by an existing index.
fn pointer_put(doc: &mut Value, ptr: &str, val: Option<Value>) -> Result<(), String> {
    let toks = tokens(ptr);
    let Some((last, path)) = toks.split_last() else {
        return Err("the empty pointer (the whole file) is not a key".into());
    };
    let mut cur = doc;
    for t in path {
        if cur.is_null() {
            if val.is_none() {
                return Ok(());
            }
            *cur = json!({});
        }
        cur = match cur {
            Value::Object(m) => {
                if !m.contains_key(t) {
                    if val.is_none() {
                        return Ok(());
                    }
                    m.insert(t.clone(), json!({}));
                }
                m.get_mut(t).ok_or("unreachable")?
            }
            Value::Array(a) => match t.parse::<usize>().ok().and_then(|i| a.get_mut(i)) {
                Some(x) => x,
                None if val.is_none() => return Ok(()),
                None => return Err(format!("{ptr}: {t} is not an index of the array")),
            },
            _ if val.is_none() => return Ok(()),
            _ => return Err(format!("{ptr}: {t} is under a value that is not an object")),
        };
    }
    match (cur, val) {
        (Value::Object(m), Some(v)) => {
            m.insert(last.clone(), v);
            Ok(())
        }
        (Value::Object(m), None) => {
            m.remove(last);
            Ok(())
        }
        (Value::Array(a), v) => match (last.parse::<usize>().ok(), v) {
            (Some(i), Some(v)) if i < a.len() => {
                a[i] = v;
                Ok(())
            }
            (Some(i), None) if i < a.len() => {
                a.remove(i);
                Ok(())
            }
            (_, None) => Ok(()),
            _ => Err(format!("{ptr}: {last} is not an index of the array")),
        },
        (x @ Value::Null, Some(v)) => {
            let mut m = serde_json::Map::new();
            m.insert(last.clone(), v);
            *x = Value::Object(m);
            Ok(())
        }
        (_, None) => Ok(()),
        _ => Err(format!("{ptr}: the parent is not an object")),
    }
}

/// Copies the files of a tree that match `include` (and are not skipped); links inside are
/// recorded in `links` (relative path, target) and not followed; credential names are left
/// out. Folders are created only for the files copied.
fn copy_tree(src: &Path, dst: &Path, include: &[String], skip: &[String], expand: &[Expand], links: &mut Vec<(String, String)>) -> std::io::Result<u64> {
    let mut n = 0;
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf(), String::new())];
    while let Some((s, d, rel)) = stack.pop() {
        for e in std::fs::read_dir(&s)?.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if is_secret_name(&name) {
                continue;
            }
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if skipped(&r, &name, skip) {
                continue;
            }
            let p = e.path();
            let m = std::fs::symlink_metadata(&p)?;
            let to = d.join(&name);
            if m.is_dir() && !m.file_type().is_symlink() {
                stack.push((p, to, r));
                continue;
            }
            if !included(&r, &name, include) {
                continue;
            }
            if m.file_type().is_symlink() {
                links.push((r, std::fs::read_link(&p).map(|t| t.display().to_string()).unwrap_or_default()));
            } else {
                std::fs::create_dir_all(&d)?;
                copy_opened(&p, &to, expand)?;
                n += 1;
            }
        }
    }
    Ok(n)
}

/// Copies a file; with placeholders (karar 12a) the copy is opened with the first form.
fn copy_opened(from: &Path, to: &Path, expand: &[Expand]) -> std::io::Result<()> {
    if expand.is_empty() {
        return std::fs::copy(from, to).map(|_| ());
    }
    let bytes = std::fs::read(from)?;
    let forms = opened_forms(&bytes, expand);
    std::fs::write(to, &forms[0])
}

/// Removes the files (and links) of a tree that match `include` and are not skipped; every
/// other file stays where it is (Han kararı tur 2, karar 3). Returns how many were removed.
fn clear_included(root: &Path, include: &[String], skip: &[String]) -> std::io::Result<u64> {
    let mut n = 0;
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if is_secret_name(&name) {
                continue;
            }
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if skipped(&r, &name, skip) {
                continue;
            }
            let p = e.path();
            let m = std::fs::symlink_metadata(&p)?;
            if m.is_dir() && !m.file_type().is_symlink() {
                stack.push((p, r));
            } else if included(&r, &name, include) {
                remove_target(&p)?;
                n += 1;
            }
        }
    }
    Ok(n)
}

/// Removes a target: a link only as a link (its target is not touched), a folder with its
/// contents, a file.
fn remove_target(p: &Path) -> std::io::Result<()> {
    let Ok(m) = std::fs::symlink_metadata(p) else { return Ok(()) };
    if m.file_type().is_symlink() {
        // A directory link (junction or symlink) is removed with remove_dir; a file link with
        // remove_file. Neither follows the link.
        return std::fs::remove_dir(p).or_else(|_| std::fs::remove_file(p));
    }
    if m.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }
}

/// Creates `link` pointing at `to`: a directory junction for a folder (no extra right
/// needed), a symbolic link for a file.
fn make_link(link: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if to.is_dir() {
        let mut cmd = std::process::Command::new("cmd.exe");
        // cmd's mklink reads "/" as a switch: hand it backslash paths.
        let win = |p: &Path| p.display().to_string().replace('/', "\\");
        cmd.args(["/d", "/c", "mklink", "/J"]).arg(win(link)).arg(win(to));
        cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let o = cmd.output().map_err(|e| e.to_string())?;
        if o.status.success() { Ok(()) } else { Err(format!("mklink /J failed: {}", String::from_utf8_lossy(&o.stderr).trim())) }
    } else {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(to, link).map_err(|e| format!("file link failed: {e}"))
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(to, link).map_err(|e| e.to_string())
        }
    }
}

/// Every program the kit file has a target for.
fn programs_of(kit: &KitFile) -> Vec<String> {
    let mut v: Vec<String> = kit.items.iter().flat_map(|i| i.targets.keys().cloned()).collect();
    v.sort();
    v.dedup();
    v
}

/// Backs up every target of `programs` and returns (backup folder, manifest). A tree target
/// is backed up only for its `include` files, a json_keys target only for its keys.
fn backup(core: &Core, kit: &KitFile, programs: &[String], label: &str) -> Result<(PathBuf, Value), CmdError> {
    let stamp = orkestra_core::now_rfc3339().replace([':', '.'], "-");
    let dir = core.home.join(BACKUP_DIR).join(format!("{label}-{stamp}"));
    std::fs::create_dir_all(dir.join("items")).map_err(|e| CmdError::internal(format!("cannot create {}: {e}", dir.display())))?;
    let mut items = Vec::new();
    let mut n = 0;
    for program in programs {
        for it in &kit.items {
            let Some(target) = it.targets.get(program) else { continue };
            let t = Path::new(target);
            // Karar 12b: a status-only item is never written, so it is not backed up either.
            if has_secret(t) || incomplete(it).is_some() || it.status_only {
                continue;
            }
            n += 1;
            let copy = dir.join("items").join(n.to_string());
            let base = json!({ "id": it.id, "program": program, "target": target, "compare": it.compare });
            let mut entry = match std::fs::symlink_metadata(t) {
                Err(_) => json!({ "saved": "missing" }),
                Ok(m) if m.file_type().is_symlink() => {
                    let to = std::fs::read_link(t).map(|x| x.display().to_string()).unwrap_or_default();
                    json!({ "saved": "link", "link_to": to, "dir": t.is_dir() })
                }
                Ok(_) if it.compare == "json_keys" => {
                    let doc = read_json(t).ok_or_else(|| CmdError::conflict(format!("{target} is not valid JSON; nothing was synced")))?;
                    let keys: Vec<Value> = it.keys.iter().map(|k| json!({ "key": k, "present": doc.pointer(k).is_some(), "value": doc.pointer(k) })).collect();
                    json!({ "saved": "json_keys", "keys": keys })
                }
                Ok(m) if m.is_dir() => {
                    // A tree item: only its include files. Any other item whose target is a
                    // folder (a link item: the sync replaces the whole folder): all of it.
                    let (include, skip) = if it.compare == "tree" { (it.include.clone(), it.skip.clone()) } else { (vec!["*".to_string()], vec![]) };
                    let mut links = Vec::new();
                    copy_tree(t, &copy, &include, &skip, &[], &mut links).map_err(|e| CmdError::internal(format!("backup of {target} failed: {e}")))?;
                    json!({ "saved": "tree", "copy": slash(&copy), "links": links, "include": include, "skip": skip })
                }
                Ok(_) => {
                    std::fs::copy(t, &copy).map_err(|e| CmdError::internal(format!("backup of {target} failed: {e}")))?;
                    json!({ "saved": "file", "copy": slash(&copy) })
                }
            };
            for (k, v) in base.as_object().into_iter().flatten() {
                entry[k] = v.clone();
            }
            items.push(entry);
        }
    }
    let program = if programs.len() == 1 { json!(programs[0]) } else { Value::Null };
    let manifest = json!({ "program": program, "programs": programs, "created_at": orkestra_core::now_rfc3339(), "kit_file": slash(&kit_path(core)), "items": items });
    std::fs::write(dir.join("manifest.json"), serde_json::to_string_pretty(&manifest).unwrap_or_default())
        .map_err(|e| CmdError::internal(format!("cannot write the backup manifest: {e}")))?;
    Ok((dir, manifest))
}

/// Copy mode of kit.sync for one item.
fn sync_item(it: &Item, target: &str) -> Result<&'static str, String> {
    let (src, dst) = (Path::new(&it.source), Path::new(target));
    match it.compare.as_str() {
        "file" => {
            if let Some(p) = dst.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            if is_link(dst) {
                remove_target(dst).map_err(|e| e.to_string())?;
            }
            copy_opened(src, dst, &it.expand).map_err(|e| e.to_string())?;
            Ok("copied")
        }
        "tree" => {
            // Only the included files of the target are replaced; every other file stays.
            if is_link(dst) {
                remove_target(dst).map_err(|e| e.to_string())?;
            } else if dst.is_dir() {
                clear_included(dst, &it.include, &it.skip).map_err(|e| e.to_string())?;
            }
            std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
            let mut links = Vec::new();
            copy_tree(src, dst, &it.include, &it.skip, &it.expand, &mut links).map_err(|e| e.to_string())?;
            for (rel, to) in links {
                make_link(&dst.join(&rel), Path::new(&to))?;
            }
            Ok("copied")
        }
        "json_keys" => {
            let from = read_json(src).ok_or("the source is not valid JSON")?;
            let mut doc = if dst.exists() { read_json(dst).ok_or("the target is not valid JSON; it was not written")? } else { json!({}) };
            for k in &it.keys {
                pointer_put(&mut doc, k, from.pointer(k).cloned())?;
            }
            write_json(dst, &doc)?;
            Ok("keys written")
        }
        "link" => {
            remove_target(dst).map_err(|e| e.to_string())?;
            make_link(dst, src)?;
            Ok("linked")
        }
        "line" => {
            let line = it.line.as_deref().unwrap_or("").trim();
            let old = std::fs::read_to_string(dst).unwrap_or_default();
            if old.lines().any(|l| l.trim() == line) {
                return Ok("unchanged");
            }
            if let Some(p) = dst.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            let sep = if old.is_empty() || old.ends_with('\n') { "" } else { "\n" };
            std::fs::write(dst, format!("{old}{sep}{line}\n")).map_err(|e| e.to_string())?;
            Ok("line added")
        }
        _ => Err("unknown comparison".into()),
    }
}

/// Runs the kit file's installer once (it syncs every program).
fn run_installer(i: &Install) -> Value {
    let args: Vec<String> = i.args.clone();
    let mut cmd = std::process::Command::new(&i.program);
    cmd.args(&args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let limit = std::time::Duration::from_secs(i.timeout_s.unwrap_or(600));
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return json!({ "program": i.program, "args": args, "ok": false, "error": format!("could not start: {e}") }),
    };
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let ro = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = out.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let re = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = err.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let deadline = std::time::Instant::now() + limit;
    let code = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code(),
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let tail = |s: String| s.lines().rev().take(20).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
    let (o, e) = (ro.join().unwrap_or_default(), re.join().unwrap_or_default());
    json!({ "program": i.program, "args": args, "ok": code == Some(0), "exit_code": code, "output_tail": tail(o), "error_tail": tail(e) })
}

fn find_backup(core: &Core, name: &str) -> Result<PathBuf, CmdError> {
    let root = core.home.join(BACKUP_DIR);
    let p = Path::new(name);
    let dir = if p.is_absolute() { p.to_path_buf() } else { root.join(name) };
    let canon_root = std::fs::canonicalize(&root).map_err(|_| CmdError::not_found("there is no backup yet (kit.status lists backups)"))?;
    let canon = std::fs::canonicalize(&dir).map_err(|_| CmdError::not_found(format!("no backup {name} (kit.status lists backups)")))?;
    if !canon.starts_with(&canon_root) || !dir.join("manifest.json").is_file() {
        return Err(CmdError::bad_params(format!("{name} is not a backup under {}", slash(&root))));
    }
    Ok(dir)
}

/// Puts one backup entry back.
fn restore_entry(e: &Value, t: &Path) -> Result<(), String> {
    let strs = |k: &str| -> Vec<String> { e[k].as_array().cloned().unwrap_or_default().iter().filter_map(|x| x.as_str().map(str::to_string)).collect() };
    match e["saved"].as_str() {
        Some("file") => {
            remove_target(t).map_err(|x| x.to_string())?;
            if let Some(p) = t.parent() {
                std::fs::create_dir_all(p).map_err(|x| x.to_string())?;
            }
            std::fs::copy(e["copy"].as_str().unwrap_or(""), t).map(|_| ()).map_err(|x| x.to_string())
        }
        Some("tree") => {
            // Only the included files go back; every other file of the target stays.
            let (include, skip) = (strs("include"), strs("skip"));
            if is_link(t) {
                remove_target(t).map_err(|x| x.to_string())?;
            } else if t.is_dir() {
                clear_included(t, &include, &skip).map_err(|x| x.to_string())?;
            }
            std::fs::create_dir_all(t).map_err(|x| x.to_string())?;
            let copy = PathBuf::from(e["copy"].as_str().unwrap_or(""));
            if copy.is_dir() {
                let mut ignored = Vec::new();
                copy_tree(&copy, t, &["*".to_string()], &[], &[], &mut ignored).map_err(|x| x.to_string())?;
            }
            for l in e["links"].as_array().cloned().unwrap_or_default() {
                make_link(&t.join(l[0].as_str().unwrap_or("")), Path::new(l[1].as_str().unwrap_or("")))?;
            }
            Ok(())
        }
        Some("json_keys") => {
            let mut doc = read_json(t).unwrap_or_else(|| json!({}));
            for k in e["keys"].as_array().cloned().unwrap_or_default() {
                let key = k["key"].as_str().unwrap_or("");
                let val = (k["present"] == true).then(|| k["value"].clone());
                pointer_put(&mut doc, key, val)?;
            }
            write_json(t, &doc)
        }
        Some("link") => {
            remove_target(t).map_err(|x| x.to_string())?;
            make_link(t, Path::new(e["link_to"].as_str().unwrap_or("")))
        }
        // Missing before the sync: removed again (for a tree only its included files, and the
        // folder when nothing else is left in it).
        _ if e["compare"] == "tree" && t.is_dir() && !is_link(t) => {
            let (include, skip) = (strs("include"), strs("skip"));
            clear_included(t, &include, &skip).map_err(|x| x.to_string())?;
            let _ = std::fs::remove_dir(t);
            Ok(())
        }
        _ => remove_target(t).map_err(|x| x.to_string()),
    }
}

pub fn register(b: &mut CoreBuilder, _d: Arc<Daemon>) {
    b.sync_handler("kit.status", |ctx, p| {
        let only = p.get("program").and_then(Value::as_str).filter(|s| !s.is_empty());
        Ok(status(&ctx.core, only))
    });

    b.sync_handler("kit.sync", |ctx, p| {
        let core = &ctx.core;
        let program = p.get("program").and_then(Value::as_str).filter(|s| !s.is_empty());
        let kit = load(core).map_err(CmdError::not_found)?;
        let all = programs_of(&kit);
        if let Some(pr) = program {
            if !all.iter().any(|x| x == pr) {
                return Err(CmdError::not_found(format!("the kit file has no target for {pr} (kit.status)")));
            }
        }
        // Han kararı (tur 2, karar 4): the installer runs once and syncs every program, so
        // every program's targets are backed up first, whatever program was asked.
        if let Some(i) = &kit.install {
            let (dir, manifest) = backup(core, &kit, &all, "hepsi")?;
            let installer = run_installer(i);
            let after = status(core, None);
            let note = core
                .text(if program.is_some() { "kit.installer_all_asked" } else { "kit.installer_all" })
                .replace("{program}", program.unwrap_or(""))
                .replace("{programs}", &all.join(", "));
            core.emit("kit.synced", json!({ "program": program, "programs": all, "backup": slash(&dir), "installer": true }));
            let st = match program {
                Some(pr) => after["programs"][pr].clone(),
                None => after["programs"].clone(),
            };
            return Ok(json!({
                "program": program, "programs": all, "backup": slash(&dir), "backed_up": manifest["items"],
                "installer": installer, "installer_note": note, "items": [], "status": st, "status_all": after["programs"],
            }));
        }
        let program = program.ok_or_else(|| CmdError::bad_params("program is required (the kit file has no installer command)"))?;
        // 1. Backup first; its path is in the answer.
        let (dir, manifest) = backup(core, &kit, &[program.to_string()], program)?;
        // 2. A copy of the items (no installer command).
        let mut results = Vec::new();
        for it in &kit.items {
            let Some(target) = it.targets.get(program) else { continue };
            let r = if has_secret(Path::new(target)) || has_secret(Path::new(&it.source)) {
                Err("a credential path is never written".to_string())
            } else if let Some(why) = incomplete(it) {
                Err(why)
            } else if it.status_only {
                Ok("status only: not written (status_only = true)".to_string())
            } else if compare(it, target).0 == "source_missing" {
                Err("the source does not exist".to_string())
            } else {
                sync_item(it, target).map(str::to_string)
            };
            results.push(match r {
                Ok(done) => json!({ "id": it.id, "target": target, "done": done }),
                Err(e) => json!({ "id": it.id, "target": target, "error": e }),
            });
        }
        let after = status(core, Some(program));
        core.emit("kit.synced", json!({ "program": program, "backup": slash(&dir), "state": after["programs"][program]["state"] }));
        Ok(json!({ "program": program, "programs": [program], "backup": slash(&dir), "backed_up": manifest["items"], "installer": Value::Null, "installer_note": Value::Null, "items": results, "status": after["programs"][program] }))
    });

    b.sync_handler("kit.restore", |ctx, p| {
        let core = &ctx.core;
        let name = p.get("backup").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| CmdError::bad_params("backup is required (kit.status lists backups)"))?;
        let dir = find_backup(core, name)?;
        let manifest: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).map_err(|e| CmdError::internal(e.to_string()))?)
            .map_err(|e| CmdError::internal(format!("manifest is invalid: {e}")))?;
        let mut done = Vec::new();
        for e in manifest["items"].as_array().cloned().unwrap_or_default() {
            let target = e["target"].as_str().unwrap_or("").to_string();
            let t = Path::new(&target);
            if target.is_empty() || has_secret(t) {
                continue;
            }
            done.push(match restore_entry(&e, t) {
                Ok(()) => json!({ "id": e["id"], "program": e["program"], "target": target, "restored": e["saved"] }),
                Err(x) => json!({ "id": e["id"], "program": e["program"], "target": target, "error": x }),
            });
        }
        let program = manifest["program"].as_str().map(str::to_string);
        let after = status(core, program.as_deref());
        let st = match &program {
            Some(pr) => after["programs"][pr.as_str()].clone(),
            None => after["programs"].clone(),
        };
        core.emit("kit.restored", json!({ "program": program, "programs": manifest["programs"], "backup": slash(&dir) }));
        Ok(json!({ "program": program, "programs": manifest["programs"], "backup": slash(&dir), "items": done, "status": st }))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_names_are_refused() {
        for n in ["auth.json", ".credentials.json", ".CREDENTIALS", "github-token.txt", "oauth_creds.json", "OAuth"] {
            assert!(is_secret_name(n), "{n}");
        }
        for n in ["AGENTS.md", "skills", "settings.json", "hooks"] {
            assert!(!is_secret_name(n), "{n}");
        }
        assert!(has_secret(Path::new("C:/x/.codex/auth.json")));
        assert!(!has_secret(Path::new("C:/x/.codex/AGENTS.md")));
    }

    #[test]
    fn the_example_file_parses_and_holds_no_personal_path() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/donanim.ornek.toml")).unwrap();
        let kit: KitFile = toml::from_str(&text).unwrap();
        assert!(kit.items.len() >= 5, "{}", kit.items.len());
        for it in &kit.items {
            assert!(KINDS.contains(&it.kind.as_str()) && COMPARES.contains(&it.compare.as_str()), "{}", it.id);
            assert!(incomplete(it).is_none(), "the example item {} is complete (tree: include, json_keys: keys)", it.id);
        }
        assert!(kit.items.iter().any(|i| i.compare == "json_keys"), "the example shows json_keys");
        let low = text.to_ascii_lowercase().replace('\\', "/");
        assert!(!low.contains("c:/users"), "no personal path in the example");
    }

    #[test]
    fn skip_patterns() {
        let skip = vec!["synced".to_string(), "*.bak-*".to_string(), "*.tasindi".to_string()];
        assert!(skipped("synced/x.md", "x.md", &skip));
        assert!(skipped("a/b/kanca.mjs.bak-20261015", "kanca.mjs.bak-20261015", &skip));
        assert!(skipped("LESSONS.md.tasindi", "LESSONS.md.tasindi", &skip));
        assert!(!skipped("kanca.mjs", "kanca.mjs", &skip));
        assert!(!skipped("syncedx/a", "a", &skip));
        assert!(wildcard("*", "x") && wildcard("a*c", "abc") && !wildcard("a*c", "ab") && !wildcard("ab*ba", "aba"));
    }

    #[test]
    fn include_patterns() {
        let inc = vec!["*.md".to_string(), "hooks/*.mjs".to_string()];
        assert!(included("a/b/SKILL.md", "SKILL.md", &inc));
        assert!(included("hooks/kanca.mjs", "kanca.mjs", &inc));
        assert!(!included("x/kanca.mjs", "kanca.mjs", &inc));
        assert!(!included("sol/config.json", "config.json", &inc));
        assert!(!included("a.md", "a.md", &[]), "no pattern, no file");
    }

    #[test]
    fn json_pointer_put() {
        let mut d = json!({ "a": 1, "hooks": { "Stop": [1] }, "x": [0, 1] });
        pointer_put(&mut d, "/hooks", Some(json!({ "Stop": [2] }))).unwrap();
        pointer_put(&mut d, "/new/deep", Some(json!(true))).unwrap();
        pointer_put(&mut d, "/a", None).unwrap();
        pointer_put(&mut d, "/gone/too", None).unwrap();
        pointer_put(&mut d, "/x/1", Some(json!(9))).unwrap();
        pointer_put(&mut d, "/k~1v", Some(json!("s"))).unwrap();
        assert_eq!(d, json!({ "hooks": { "Stop": [2] }, "new": { "deep": true }, "x": [0, 9], "k/v": "s" }));
        assert_eq!(d.pointer("/k~1v"), Some(&json!("s")));
        assert!(pointer_put(&mut d, "/x/5", Some(json!(1))).is_err());
        assert!(pointer_put(&mut d, "", Some(json!(1))).is_err());
    }

    #[test]
    fn placeholders_expand() {
        let mut v = BTreeMap::new();
        v.insert("home".to_string(), "C:/U".to_string());
        v.insert("paket".to_string(), "{home}/paket".to_string());
        assert_eq!(expand("{paket}\\ortak/AGENTS.md", &v), "C:/U/paket/ortak/AGENTS.md");
        assert_eq!(expand_text("@{home}/.agents/AGENTS.md", &v), "@C:/U/.agents/AGENTS.md");
    }
}
