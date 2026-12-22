//! Session record: one JSONL file per session. Line 1 is the header (`type: "session"`), every
//! later line an entry with `id` and `parent_id`. Entries are appended and flushed at once.

use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const INTERRUPTED: &str = "oturum kapandığı için çağrı yarıda kaldı";

pub fn root() -> PathBuf {
    crate::util::home().join("agent-sessions")
}

/// Folder name derived from the working folder (letters and digits kept, the rest `-`).
pub fn cwd_dir_name(cwd: &Path) -> String {
    let s: String = crate::util::show(cwd).chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    let s = s.trim_matches('-').to_string();
    let s = if s.is_empty() { "kok".to_string() } else { s };
    // Keep the name short enough for Windows paths: tail of the path wins.
    if s.chars().count() > 120 { s.chars().rev().take(120).collect::<Vec<_>>().into_iter().rev().collect() } else { s }
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

pub struct Session {
    pub path: PathBuf,
    pub id: String,
    pub cwd: String,
    pub entries: Vec<Value>,
    file: File,
}

impl Session {
    /// Folder for the session's own files (artifacts, task files).
    pub fn dir(&self) -> PathBuf {
        self.path.with_extension("")
    }

    pub fn create(cwd: &Path, id: Option<&str>, parent_session: Option<&str>) -> Result<Session, String> {
        let id = id.map(str::to_string).unwrap_or_else(new_id);
        let folder = root().join(cwd_dir_name(cwd));
        std::fs::create_dir_all(&folder).map_err(|e| format!("oturum klasörü açılamadı: {e}"))?;
        let path = folder.join(format!("{}_{}.jsonl", crate::util::now_file(), id));
        let mut file = OpenOptions::new().create_new(true).append(true).open(&path).map_err(|e| format!("oturum dosyası açılamadı: {e}"))?;
        let cwd_s = crate::util::show(cwd);
        let header = json!({ "type": "session", "version": 1, "id": id, "timestamp": crate::util::now_iso(), "cwd": cwd_s, "parent_session": parent_session });
        writeln!(file, "{header}").and_then(|_| file.flush()).map_err(|e| e.to_string())?;
        Ok(Session { path, id, cwd: cwd_s, entries: Vec::new(), file })
    }

    /// Find a session file by session id (any working folder).
    pub fn find(id: &str) -> Option<PathBuf> {
        let suffix = format!("_{id}.jsonl");
        for d in std::fs::read_dir(root()).ok()?.flatten() {
            if let Ok(files) = std::fs::read_dir(d.path()) {
                for f in files.flatten() {
                    if f.file_name().to_string_lossy().ends_with(&suffix) {
                        return Some(f.path());
                    }
                }
            }
        }
        None
    }

    /// Newest session file of this working folder.
    pub fn latest(cwd: &Path) -> Option<PathBuf> {
        let folder = root().join(cwd_dir_name(cwd));
        let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
            .collect();
        files.sort();
        files.pop()
    }

    /// Read a session file. A torn last line (crash mid-write) is dropped and cut from the file.
    pub fn open(path: &Path) -> Result<Session, String> {
        let (header, entries, good_len, bytes) = Self::parse(path)?;
        if good_len < bytes.len() {
            let f = OpenOptions::new().write(true).open(path).map_err(|e| e.to_string())?;
            f.set_len(good_len as u64).map_err(|e| e.to_string())?;
        }
        let mut file = OpenOptions::new().append(true).open(path).map_err(|e| e.to_string())?;
        if good_len > 0 && bytes.get(good_len - 1) != Some(&b'\n') {
            file.write_all(b"\n").map_err(|e| e.to_string())?;
        }
        Ok(Session {
            path: path.to_path_buf(),
            id: header["id"].as_str().unwrap_or("").to_string(),
            cwd: header["cwd"].as_str().unwrap_or("").to_string(),
            entries,
            file,
        })
    }

    /// Parse without touching the file: (header, entries, length of the intact part, bytes).
    fn parse(path: &Path) -> Result<(Value, Vec<Value>, usize, Vec<u8>), String> {
        let bytes = std::fs::read(path).map_err(|e| format!("oturum dosyası okunamadı: {e}"))?;
        let mut good_len = 0usize;
        let mut header: Option<Value> = None;
        let mut entries = Vec::new();
        let mut pos = 0usize;
        while pos < bytes.len() {
            let end = bytes[pos..].iter().position(|b| *b == b'\n').map(|i| pos + i);
            let (line, next, complete) = match end {
                Some(e) => (&bytes[pos..e], e + 1, true),
                None => (&bytes[pos..], bytes.len(), false),
            };
            let parsed: Option<Value> = std::str::from_utf8(line).ok().and_then(|s| serde_json::from_str(s.trim_end_matches('\r')).ok());
            match parsed {
                Some(v) if complete || next == bytes.len() => {
                    if header.is_none() {
                        if v["type"] != "session" {
                            return Err("oturum dosyasının ilk satırı başlık değil".into());
                        }
                        header = Some(v);
                    } else {
                        entries.push(v);
                    }
                    good_len = next;
                    if !complete {
                        // Parsed but no newline: keep it, add the newline on next append.
                        good_len = bytes.len();
                    }
                }
                _ => {
                    if !complete || next == bytes.len() {
                        eprintln!("[oturum] son satır yarım; atıldı ({} bayt)", line.len());
                        break;
                    }
                    eprintln!("[oturum] bozuk satır atlandı");
                    good_len = next;
                }
            }
            pos = next;
        }
        let header = header.ok_or("oturum dosyası boş")?;
        Ok((header, entries, good_len, bytes))
    }

    pub fn leaf(&self) -> Option<String> {
        self.entries.last().and_then(|e| e["id"].as_str()).map(str::to_string)
    }

    fn append(&mut self, mut entry: Value) -> Result<String, String> {
        let id = new_id();
        entry["id"] = json!(id);
        entry["parent_id"] = json!(self.leaf());
        entry["timestamp"] = json!(crate::util::now_iso());
        writeln!(self.file, "{entry}").and_then(|_| self.file.flush()).map_err(|e| format!("oturum kaydı yazılamadı: {e}"))?;
        self.entries.push(entry);
        Ok(id)
    }

    pub fn add_message(&mut self, message: &Value) -> Result<String, String> {
        self.append(json!({ "type": "message", "message": message }))
    }

    pub fn add_compaction(&mut self, summary: &str, first_kept: &str, tokens_before: u64) -> Result<String, String> {
        self.append(json!({ "type": "compaction", "compaction": { "summary": summary, "first_kept_entry_id": first_kept, "tokens_before": tokens_before } }))
    }

    /// Entries on the path from the root to `leaf` (default: the last entry).
    pub fn path_to(&self, leaf: Option<&str>) -> Vec<Value> {
        path_in(&self.entries, leaf)
    }

    /// Fork: write the path root → `at` (default leaf) of `src` into a new session file.
    /// The old file is only read, never changed.
    pub fn fork(src: &Path, at: Option<&str>, cwd: &Path) -> Result<Session, String> {
        let (_, entries, _, _) = Session::parse(src)?;
        if let Some(a) = at {
            if !entries.iter().any(|e| e["id"] == a) {
                return Err(format!("{a} kaydı oturumda yok"));
            }
        }
        let path = path_in(&entries, at);
        let mut s = Session::create(cwd, None, Some(&crate::util::show(src)))?;
        for e in path {
            writeln!(s.file, "{e}").map_err(|e| e.to_string())?;
            s.entries.push(e);
        }
        s.file.flush().map_err(|e| e.to_string())?;
        Ok(s)
    }
}

/// Entries from the root to `leaf` (default: the last entry), following `parent_id`.
pub fn path_in(entries: &[Value], leaf: Option<&str>) -> Vec<Value> {
    let leaf = match leaf {
        Some(l) => Some(l.to_string()),
        None => entries.last().and_then(|e| e["id"].as_str()).map(str::to_string),
    };
    let Some(mut cur) = leaf else { return Vec::new() };
    let by_id: std::collections::HashMap<&str, &Value> = entries.iter().filter_map(|e| e["id"].as_str().map(|i| (i, e))).collect();
    let mut out = Vec::new();
    while let Some(e) = by_id.get(cur.as_str()) {
        out.push((*e).clone());
        match e["parent_id"].as_str() {
            Some(p) if out.len() <= entries.len() => cur = p.to_string(),
            _ => break,
        }
    }
    out.reverse();
    out
}

/// Model context from a path of entries: messages + the entry id of each message.
/// The last compaction stands for everything before its first kept entry.
pub fn context_of(path: &[Value]) -> (Vec<Value>, Vec<Option<String>>) {
    let last_c = path.iter().rposition(|e| e["type"] == "compaction");
    let mut msgs = Vec::new();
    let mut ids = Vec::new();
    let mut start = 0;
    if let Some(ci) = last_c {
        let c = &path[ci]["compaction"];
        let first = c["first_kept_entry_id"].as_str().unwrap_or("");
        start = path.iter().position(|e| e["id"] == first).unwrap_or(ci);
        msgs.push(summary_message(c["summary"].as_str().unwrap_or("")));
        ids.push(None);
    }
    for e in &path[start..] {
        if e["type"] == "message" {
            msgs.push(e["message"].clone());
            ids.push(e["id"].as_str().map(str::to_string));
        }
    }
    (msgs, ids)
}

pub fn summary_message(summary: &str) -> Value {
    json!({ "role": "user", "content": format!("[Önceki konuşmanın özeti — bağlam sıkıştırıldı]\n{summary}") })
}

/// Tool calls at the tail without results: the results to add.
pub fn unpaired_tail(msgs: &[Value]) -> Vec<Value> {
    let Some(ai) = msgs.iter().rposition(|m| m["role"] == "assistant") else { return Vec::new() };
    let Some(calls) = msgs[ai]["tool_calls"].as_array() else { return Vec::new() };
    let answered: Vec<&str> = msgs[ai + 1..].iter().filter(|m| m["role"] == "tool").filter_map(|m| m["tool_call_id"].as_str()).collect();
    calls
        .iter()
        .filter(|c| !answered.contains(&c["id"].as_str().unwrap_or("")))
        .map(|c| json!({ "role": "tool", "tool_call_id": c["id"], "content": INTERRUPTED }))
        .collect()
}
