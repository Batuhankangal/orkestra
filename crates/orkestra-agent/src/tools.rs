//! Tools: read, search, write, edit (replace or hashline), shell, job, task. Every call asks the
//! approval gate first; every result goes through the output wrapper (spill to a file).

use crate::config::{EditFormat, Model};
use crate::core::Core;
use crate::shell::Jobs;
use crate::util::{cut_line, fnv64, resolve, show};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

pub const READ_DEFAULT_LINES: usize = 300;
pub const READ_SKELETON_OVER: usize = 2000;
pub const READ_LINE_MAX: usize = 768;
pub const SEARCH_PER_FILE: usize = 10;
pub const SEARCH_TOTAL: usize = 100;
pub const SEARCH_LINE_MAX: usize = 512;

pub struct ToolCtx {
    pub cwd: PathBuf,
    pub core: Core,
    pub model: Model,
    /// Session folder: artifacts/ and tasks/ live here.
    pub session_dir: PathBuf,
    /// Last seen content fingerprint per file (from read or the agent's own write).
    pub seen: Mutex<HashMap<PathBuf, u64>>,
    pub jobs: Jobs,
    pub shell: String,
    pub spill_seq: AtomicU64,
    pub task_seq: AtomicU64,
    /// Caller name of the `pc_*` calls in the core (`agent:orkestra-<session>`).
    pub actor: String,
    /// `pc_*` tool list read from the core (see `hands`).
    pub pc: Mutex<crate::hands::PcCache>,
    /// Images of this turn's tool calls: call id -> copies in the session folder.
    pub images: Mutex<HashMap<String, Vec<PathBuf>>>,
    /// External tool servers (`mcp.json`; see `mcp`).
    pub mcp: crate::mcp::McpHub,
}

impl ToolCtx {
    pub fn new(cwd: PathBuf, core: Core, model: Model, session_dir: PathBuf, shell: String) -> ToolCtx {
        let actor = crate::hands::actor_of(&session_dir);
        ToolCtx {
            cwd,
            core,
            model,
            session_dir: session_dir.clone(),
            seen: Mutex::new(HashMap::new()),
            jobs: Jobs::default(),
            shell,
            spill_seq: AtomicU64::new(0),
            task_seq: AtomicU64::new(0),
            actor,
            pc: Mutex::new(crate::hands::PcCache::default()),
            images: Mutex::new(HashMap::new()),
            mcp: crate::mcp::McpHub::new(crate::util::home(), crate::hands::session_id_of(&session_dir)),
        }
    }
    fn cwd_s(&self) -> String {
        show(&self.cwd)
    }
    fn remember(&self, p: &Path, bytes: &[u8]) {
        self.seen.lock().unwrap().insert(key(p), fnv64(bytes));
    }
}

fn key(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Function schemas offered to the model.
pub fn schemas(format: EditFormat) -> Value {
    let f = |name: &str, desc: &str, params: Value| json!({ "type": "function", "function": { "name": name, "description": desc, "parameters": params } });
    let edit = match format {
        EditFormat::Replace => f(
            "edit",
            "Replace text in an existing file. old_text must match the file exactly and only once (unless replace_all). Read the file first in this session.",
            json!({ "type": "object", "properties": {
                "path": { "type": "string" },
                "old_text": { "type": "string", "description": "Exact current text, with enough context to be unique." },
                "new_text": { "type": "string" },
                "replace_all": { "type": "boolean" } }, "required": ["path", "old_text", "new_text"] }),
        ),
        EditFormat::Hashline => f(
            "edit",
            "Edit an existing file by line numbers from the latest read. tag is the 4-hex value in the read header [path#TAG]. Line numbers refer to the file as last read; all edits in one call use those numbers.",
            json!({ "type": "object", "properties": {
                "path": { "type": "string" },
                "tag": { "type": "string" },
                "edits": { "type": "array", "items": { "type": "object", "properties": {
                    "op": { "type": "string", "enum": ["replace", "insert_before", "insert_after", "delete"] },
                    "start": { "type": "integer" },
                    "end": { "type": "integer", "description": "Last line of the range (inclusive); default start." },
                    "text": { "type": "string", "description": "New lines (replace, insert_*)." } },
                    "required": ["op", "start"] } } }, "required": ["path", "tag", "edits"] }),
        ),
    };
    json!([
        f("read", "Read a file with line numbers. Without offset/limit: first 300 lines; files over 2000 lines show an outline first.",
          json!({ "type": "object", "properties": { "path": { "type": "string" }, "offset": { "type": "integer", "description": "First line (1-based)." }, "limit": { "type": "integer" } }, "required": ["path"] })),
        f("search", "Search file contents under a folder (respects .gitignore). Literal text unless regex is true.",
          json!({ "type": "object", "properties": { "pattern": { "type": "string" }, "path": { "type": "string" }, "glob": { "type": "string", "description": "File name filter, e.g. *.rs" }, "regex": { "type": "boolean" } }, "required": ["pattern"] })),
        f("write", "Create or overwrite a whole file.",
          json!({ "type": "object", "properties": { "path": { "type": "string" }, "content": { "type": "string" } }, "required": ["path", "content"] })),
        edit,
        f("shell", "Run a shell command in the working folder. Output is stdout and stderr together. Long commands move to the background and return a job id.",
          json!({ "type": "object", "properties": { "command": { "type": "string" }, "timeout_s": { "type": "integer" } }, "required": ["command"] })),
        f("job", "Background shell job: status, output so far, or kill.",
          json!({ "type": "object", "properties": { "job_id": { "type": "string" }, "action": { "type": "string", "enum": ["status", "output", "kill"] } }, "required": ["job_id", "action"] })),
        f("image_read", "Look at an image file (png, jpeg, gif, webp): the picture comes with your next message. Only for models that take images; else this returns an error and you read the text with other tools.",
          json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] })),
        f("task", "Hand a self-contained task to a separate Orkestra helper session (its own terminal).",
          json!({ "type": "object", "properties": { "prompt": { "type": "string" }, "name": { "type": "string" }, "program": { "type": "string" }, "tier": { "type": "string" } }, "required": ["prompt"] })),
    ])
}

fn s<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str)
}

fn req<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    s(a, k).ok_or_else(|| format!("'{k}' argümanı eksik"))
}

/// Run one tool call: gate, run, wrap. Returns the text for the `tool` message.
pub fn run(ctx: &ToolCtx, call_id: &str, name: &str, arguments: &str) -> String {
    let args: Value = match serde_json::from_str(arguments) {
        Ok(v @ Value::Object(_)) => v,
        _ => return format!("hata: '{name}' argümanları geçerli bir JSON nesnesi değil; yeniden gönder"),
    };
    let out = match name {
        "read" => read_tool(ctx, &args),
        "search" => search_tool(ctx, &args),
        "write" => write_tool(ctx, &args),
        "edit" => edit_tool(ctx, &args),
        "shell" => crate::shell::shell_tool(ctx, &args),
        "job" => crate::shell::job_tool(ctx, &args),
        "task" => task_tool(ctx, &args),
        "image_read" => image_read_tool(ctx, call_id, &args),
        other if ctx.mcp.owns(other) => ctx.mcp.call(ctx, call_id, other, &args),
        other if other.starts_with(crate::hands::PC_PREFIX) || other.starts_with(crate::hands::BROWSER_PREFIX) => crate::hands::run_pc(ctx, call_id, other, &args),
        other => Err(format!("bilinmeyen araç: {other}")),
    };
    let text = match out {
        Ok(t) => t,
        Err(e) => format!("hata: {e}"),
    };
    wrap_output(ctx, call_id, name, text)
}

/// Output wrapper: results over `spill_kb` go to `artifacts/`; the model gets head + marker + tail.
pub fn wrap_output(ctx: &ToolCtx, call_id: &str, name: &str, text: String) -> String {
    let l = &ctx.model.limits;
    if (text.len() as u64) <= l.spill_kb * 1024 {
        return text;
    }
    let dir = ctx.session_dir.join("artifacts");
    let n = ctx.spill_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let safe_id: String = call_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(40).collect();
    let file = dir.join(format!("{n:03}-{name}-{safe_id}.txt"));
    let saved = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&file, text.as_bytes()));
    let head_end = crate::util::floor_boundary(&text, (l.head_kb * 1024) as usize);
    let tail_start = crate::util::ceil_boundary(&text, text.len().saturating_sub((l.tail_kb * 1024) as usize)).max(head_end);
    let skipped = tail_start - head_end;
    let where_ = match saved {
        Ok(()) => show(&file),
        Err(e) => format!("(dosyaya yazılamadı: {e})"),
    };
    format!("{}\n[… {} bayt atlandı; tam çıktı: {}]\n{}", &text[..head_end], skipped, where_, &text[tail_start..])
}

// ---------- read ----------

pub fn split_lines(content: &str) -> Vec<&str> {
    let mut v: Vec<&str> = content.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    if content.ends_with('\n') {
        v.pop();
    }
    if content.is_empty() {
        v.clear();
    }
    v
}

/// The 4-hex file tag: every line without trailing spaces, tabs and `\r`, hashed together.
pub fn hashline_tag(content: &str) -> String {
    let norm: Vec<&str> = split_lines(content).iter().map(|l| l.trim_end_matches([' ', '\t', '\r'])).collect();
    let h = fnv64(norm.join("\n").as_bytes());
    let folded = (h ^ (h >> 16) ^ (h >> 32) ^ (h >> 48)) & 0xffff;
    format!("{folded:04X}")
}

fn skeleton_re() -> regex::Regex {
    regex::Regex::new(
        r"^\s*(?:(?:pub(?:\([^)]*\))?|export|default|async|static|public|private|protected|abstract|unsafe|extern|const)\s+)*(?:fn|struct|enum|trait|impl|mod|type|union|macro_rules!|class|def|function|interface|module|namespace|func|package|record)\b|^#{1,4}\s",
    )
    .unwrap()
}

/// Read output text for a file's content (also used for stale-edit rejections).
pub fn render_read(ctx: &ToolCtx, path: &Path, content: &str, offset: Option<usize>, limit: Option<usize>) -> String {
    let lines = split_lines(content);
    let total = lines.len();
    let hashline = ctx.model.edit_format == EditFormat::Hashline;
    let mut out = if hashline {
        format!("[{}#{}] ({} satır)\n", show(path), hashline_tag(content), total)
    } else {
        format!("[{}] ({} satır)\n", show(path), total)
    };
    let fmt = |n: usize, l: &str| if hashline { format!("{n}:{}\n", cut_line(l, READ_LINE_MAX)) } else { format!("{n:>6}\t{}\n", cut_line(l, READ_LINE_MAX)) };
    if offset.is_none() && limit.is_none() && total > READ_SKELETON_OVER {
        out.push_str(&format!("Dosya {total} satır; önce iskelet (bildirim satırları). Bölüm okumak için offset ve limit ver.\n"));
        let re = skeleton_re();
        let mut shown = 0;
        for (i, l) in lines.iter().enumerate() {
            if re.is_match(l) {
                out.push_str(&fmt(i + 1, l));
                shown += 1;
                if shown >= 400 {
                    out.push_str("[… iskelet 400 satırda kesildi]\n");
                    break;
                }
            }
        }
        return out;
    }
    let start = offset.unwrap_or(1).max(1);
    let count = limit.unwrap_or(READ_DEFAULT_LINES).clamp(1, READ_SKELETON_OVER);
    if start > total && total > 0 {
        out.push_str(&format!("[offset {start} dosya sonunun ötesinde; dosya {total} satır]\n"));
        return out;
    }
    let end = (start - 1 + count).min(total);
    for (i, l) in lines.iter().enumerate().take(end).skip(start - 1) {
        out.push_str(&fmt(i + 1, l));
    }
    if end < total {
        out.push_str(&format!("[… {} satır daha; devam için offset={} ver]\n", total - end, end + 1));
    }
    out
}

fn read_text(path: &Path) -> Result<(Vec<u8>, String), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{} okunamadı: {e}", show(path)))?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok((bytes, text))
}

fn read_tool(ctx: &ToolCtx, a: &Value) -> Result<String, String> {
    let path = resolve(&ctx.cwd, req(a, "path")?);
    ctx.core.gate("read", "read", &[show(&path)], &ctx.cwd_s(), None, None)?;
    if path.is_dir() {
        let mut names: Vec<String> = std::fs::read_dir(&path)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                if e.path().is_dir() { format!("{n}/") } else { n }
            })
            .collect();
        names.sort();
        return Ok(format!("[{}] klasör, {} kalem\n{}", show(&path), names.len(), names.join("\n")));
    }
    let (bytes, text) = read_text(&path)?;
    let off = a.get("offset").and_then(Value::as_u64).map(|v| v as usize);
    let lim = a.get("limit").and_then(Value::as_u64).map(|v| v as usize);
    ctx.remember(&path, &bytes);
    Ok(render_read(ctx, &path, &text, off, lim))
}

// ---------- search ----------

fn search_tool(ctx: &ToolCtx, a: &Value) -> Result<String, String> {
    let pattern = req(a, "pattern")?;
    let root = resolve(&ctx.cwd, s(a, "path").unwrap_or("."));
    ctx.core.gate("search", "read", &[show(&root)], &ctx.cwd_s(), None, Some(pattern))?;
    let is_regex = a.get("regex").and_then(Value::as_bool).unwrap_or(false);
    let re = regex::Regex::new(&if is_regex { pattern.to_string() } else { regex::escape(pattern) }).map_err(|e| format!("geçersiz düzenli ifade: {e}"))?;
    let mut wb = ignore::WalkBuilder::new(&root);
    wb.hidden(false).git_ignore(true).git_exclude(true).parents(true).require_git(false);
    wb.filter_entry(|e| e.file_name() != ".git");
    if let Some(g) = s(a, "glob").filter(|g| !g.trim().is_empty()) {
        let mut ob = ignore::overrides::OverrideBuilder::new(&root);
        ob.add(g).map_err(|e| format!("geçersiz glob: {e}"))?;
        wb.overrides(ob.build().map_err(|e| format!("geçersiz glob: {e}"))?);
    }
    let mut out = String::new();
    let mut total = 0usize;
    let mut files = 0usize;
    let mut capped = false;
    'walk: for entry in wb.build().flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else { continue };
        if bytes.iter().take(8192).any(|b| *b == 0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut in_file = 0;
        for (i, l) in split_lines(&text).iter().enumerate() {
            if re.is_match(l) {
                if in_file == 0 {
                    files += 1;
                }
                if in_file >= SEARCH_PER_FILE {
                    out.push_str(&format!("{}: [… dosyada başka eşleşmeler var]\n", show(entry.path())));
                    break;
                }
                out.push_str(&format!("{}:{}: {}\n", show(entry.path()), i + 1, cut_line(l, SEARCH_LINE_MAX)));
                in_file += 1;
                total += 1;
                if total >= SEARCH_TOTAL {
                    capped = true;
                    break 'walk;
                }
            }
        }
    }
    if total == 0 {
        return Ok(format!("eşleşme yok ({})", show(&root)));
    }
    let mut head = format!("{total} eşleşme, {files} dosya\n");
    if capped {
        out.push_str(&format!("[… toplam sınır {SEARCH_TOTAL} eşleşme; aramayı daralt]\n"));
        head = format!("{total}+ eşleşme, {files}+ dosya\n");
    }
    Ok(head + &out)
}

// ---------- write ----------

fn write_tool(ctx: &ToolCtx, a: &Value) -> Result<String, String> {
    let path = resolve(&ctx.cwd, req(a, "path")?);
    let content = req(a, "content")?;
    ctx.core.gate("write", "write", &[show(&path)], &ctx.cwd_s(), None, None)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("klasör açılamadı: {e}"))?;
    }
    std::fs::write(&path, content.as_bytes()).map_err(|e| format!("{} yazılamadı: {e}", show(&path)))?;
    ctx.remember(&path, content.as_bytes());
    let mut msg = format!("yazıldı: {} ({} bayt, {} satır)", show(&path), content.len(), split_lines(content).len());
    if ctx.model.edit_format == EditFormat::Hashline {
        msg.push_str(&format!("; etiket #{}", hashline_tag(content)));
    }
    Ok(msg)
}

// ---------- edit ----------

/// The stale-file rule shared by both edit formats: the file must have been read (or written by
/// the agent) in this session and must not have changed since. On refusal the file is untouched
/// and the result carries the current content.
pub fn check_fresh(ctx: &ToolCtx, path: &Path) -> Result<(Vec<u8>, String), String> {
    let (bytes, text) = read_text(path).map_err(|e| format!("{e}; yeni dosya için write kullan"))?;
    let known = ctx.seen.lock().unwrap().get(&key(path)).copied();
    let why = match known {
        None => Some("dosya bu oturumda okunmamış"),
        Some(h) if h != fnv64(&bytes) => Some("dosya son okumadan (ya da ajanın son yazmasından) sonra değişmiş"),
        _ => None,
    };
    if let Some(why) = why {
        ctx.remember(path, &bytes);
        return Err(format!("düzenleme reddedildi: {why}; dosyaya dokunulmadı. Güncel içerik aşağıda; düzenlemeyi buna göre yeniden gönder.\n{}", render_read(ctx, path, &text, None, None)));
    }
    Ok((bytes, text))
}

fn edit_tool(ctx: &ToolCtx, a: &Value) -> Result<String, String> {
    let path = resolve(&ctx.cwd, req(a, "path")?);
    ctx.core.gate("edit", "edit", &[show(&path)], &ctx.cwd_s(), None, None)?;
    let (_, text) = check_fresh(ctx, &path)?;
    let new_text = match ctx.model.edit_format {
        EditFormat::Replace => apply_replace(&text, a)?,
        EditFormat::Hashline => {
            let tag = req(a, "tag")?.trim().trim_start_matches('#').to_uppercase();
            let now = hashline_tag(&text);
            if tag != now {
                return Err(format!(
                    "düzenleme reddedildi: etiket #{tag} dosyanın şimdiki etiketi #{now} ile tutmuyor; dosyaya dokunulmadı. Güncel içerik aşağıda.\n{}",
                    render_read(ctx, &path, &text, None, None)
                ));
            }
            apply_hashline(&text, a.get("edits").unwrap_or(&Value::Null))?
        }
    };
    if new_text == text {
        return Err("düzenleme değişiklik üretmedi; dosya aynı kaldı".into());
    }
    std::fs::write(&path, new_text.as_bytes()).map_err(|e| format!("{} yazılamadı: {e}", show(&path)))?;
    ctx.remember(&path, new_text.as_bytes());
    let mut msg = format!("düzenlendi: {} ({} satır)", show(&path), split_lines(&new_text).len());
    if ctx.model.edit_format == EditFormat::Hashline {
        msg.push_str(&format!("; yeni etiket #{} (satır numaraları değişmiş olabilir; gerekirse yeniden oku)", hashline_tag(&new_text)));
    }
    Ok(msg)
}

pub fn apply_replace(text: &str, a: &Value) -> Result<String, String> {
    let old = req(a, "old_text")?;
    let new = req(a, "new_text")?;
    let all = a.get("replace_all").and_then(Value::as_bool).unwrap_or(false);
    if old.is_empty() {
        return Err("old_text boş olamaz".into());
    }
    let (mut old_s, mut new_s) = (old.to_string(), new.to_string());
    let mut count = text.matches(&old_s).count();
    if count == 0 && text.contains("\r\n") && !old.contains("\r\n") {
        old_s = old.replace('\n', "\r\n");
        new_s = new.replace("\r\n", "\n").replace('\n', "\r\n");
        count = text.matches(&old_s).count();
    }
    match count {
        0 => Err("old_text dosyada bulunamadı (tam eşleşme gerekir; boşluklara dikkat)".into()),
        1 => Ok(text.replacen(&old_s, &new_s, 1)),
        n if all => {
            let _ = n;
            Ok(text.replace(&old_s, &new_s))
        }
        n => Err(format!("old_text dosyada {n} kez geçiyor; tek eşleşme için daha fazla çevre metin ver ya da replace_all kullan")),
    }
}

pub fn apply_hashline(text: &str, edits: &Value) -> Result<String, String> {
    let edits = edits.as_array().filter(|e| !e.is_empty()).ok_or("'edits' boş ya da liste değil")?;
    let crlf = text.contains("\r\n");
    let trailing = text.ends_with('\n') || text.is_empty();
    let mut lines: Vec<String> = split_lines(text).iter().map(|s| s.to_string()).collect();
    let n = lines.len();
    struct Op {
        kind: String,
        s: usize,
        e: usize,
        text: Vec<String>,
    }
    let mut ops = Vec::new();
    for (i, e) in edits.iter().enumerate() {
        let kind = e["op"].as_str().ok_or(format!("edits[{i}]: op eksik"))?.to_string();
        let start = e["start"].as_u64().ok_or(format!("edits[{i}]: start eksik"))? as usize;
        let end = e["end"].as_u64().map(|v| v as usize).unwrap_or(start);
        let body: Vec<String> = match e["text"].as_str() {
            Some(t) => {
                let t = t.strip_suffix('\n').unwrap_or(t);
                if t.is_empty() && e["text"].as_str() == Some("") { Vec::new() } else { t.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect() }
            }
            None => Vec::new(),
        };
        match kind.as_str() {
            "replace" | "delete" => {
                if start < 1 || end < start || end > n {
                    return Err(format!("edits[{i}]: {start}-{end} aralığı geçersiz (dosya {n} satır)"));
                }
            }
            "insert_before" => {
                if start < 1 || start > n + 1 {
                    return Err(format!("edits[{i}]: insert_before {start} geçersiz (dosya {n} satır)"));
                }
                if body.is_empty() {
                    return Err(format!("edits[{i}]: eklenecek metin boş"));
                }
            }
            "insert_after" => {
                if start > n {
                    return Err(format!("edits[{i}]: insert_after {start} geçersiz (dosya {n} satır)"));
                }
                if body.is_empty() {
                    return Err(format!("edits[{i}]: eklenecek metin boş"));
                }
            }
            other => return Err(format!("edits[{i}]: bilinmeyen op '{other}'")),
        }
        ops.push(Op { kind, s: start, e: end, text: body });
    }
    // Ranges must not overlap; insertion points must not fall inside a replaced range.
    for (i, a) in ops.iter().enumerate() {
        for b in ops.iter().skip(i + 1) {
            let ranged = |o: &Op| o.kind == "replace" || o.kind == "delete";
            if ranged(a) && ranged(b) && a.s <= b.e && b.s <= a.e {
                return Err(format!("düzenlemeler çakışıyor: {}-{} ve {}-{}", a.s, a.e, b.s, b.e));
            }
            let point_in = |p: &Op, r: &Op| {
                ranged(r) && !ranged(p) && {
                    let at = if p.kind == "insert_before" { p.s } else { p.s + 1 };
                    at > r.s && at <= r.e
                }
            };
            if point_in(a, b) || point_in(b, a) {
                return Err("bir ekleme, değiştirilen aralığın içine düşüyor".into());
            }
        }
    }
    // Apply from the bottom so earlier line numbers stay valid.
    let pos = |o: &Op| match o.kind.as_str() {
        "insert_after" => o.s + 1,
        _ => o.s,
    };
    ops.sort_by(|a, b| pos(b).cmp(&pos(a)));
    for o in ops {
        match o.kind.as_str() {
            "replace" => {
                lines.splice(o.s - 1..o.e, o.text);
            }
            "delete" => {
                lines.drain(o.s - 1..o.e);
            }
            "insert_before" => {
                lines.splice(o.s - 1..o.s - 1, o.text);
            }
            _ => {
                lines.splice(o.s..o.s, o.text);
            }
        }
    }
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut out = lines.join(eol);
    if trailing && !lines.is_empty() {
        out.push_str(eol);
    }
    Ok(out)
}

// ---------- image_read ----------

/// `image.read` (karar 11); the function name is `image_read` (function names allow no dot).
fn image_read_tool(ctx: &ToolCtx, call_id: &str, a: &Value) -> Result<String, String> {
    if !ctx.model.vision {
        return Err(crate::hands::NO_VISION_ERROR.into());
    }
    let path = resolve(&ctx.cwd, req(a, "path")?);
    ctx.core.gate("image_read", "read", &[show(&path)], &ctx.cwd_s(), None, None)?;
    crate::hands::image_read(ctx, call_id, &path, ctx.model.limits.image_long_edge)
}

// ---------- task ----------

fn task_tool(ctx: &ToolCtx, a: &Value) -> Result<String, String> {
    let prompt = req(a, "prompt")?;
    let n = ctx.task_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let name = s(a, "name").map(str::to_string).filter(|v| !v.trim().is_empty()).unwrap_or_else(|| format!("ajan-yardimci-{n}"));
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    let brief = ctx.session_dir.join("tasks").join(format!("{}-{safe}.md", crate::util::now_file()));
    ctx.core.gate("task", "task", &[show(&brief)], &ctx.cwd_s(), None, Some(&name))?;
    std::fs::create_dir_all(brief.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(&brief, prompt.as_bytes()).map_err(|e| format!("görev metni yazılamadı: {e}"))?;
    let mut p = json!({ "name": name, "brief": show(&brief), "cwd": ctx.cwd_s() });
    for k in ["program", "tier"] {
        if let Some(v) = s(a, k).filter(|v| !v.trim().is_empty()) {
            p[k] = json!(v);
        }
    }
    let r = ctx.core.invoke("helper.start", p, 120).map_err(|e| format!("yardımcı açılamadı: {e}"))?;
    Ok(format!("yardımcı açıldı: {name}; görev metni {}\n{}", show(&brief), r))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hashline_ops_apply_against_original_numbers() {
        let t = "a\nb\nc\nd\n";
        let e = json!([{"op":"replace","start":2,"text":"B"},{"op":"insert_after","start":4,"text":"e"},{"op":"delete","start":3},{"op":"insert_before","start":1,"text":"0"}]);
        assert_eq!(apply_hashline(t, &e).unwrap(), "0\na\nB\nd\ne\n");
    }
    #[test]
    fn hashline_keeps_crlf_and_rejects_overlap() {
        assert_eq!(apply_hashline("a\r\nb\r\n", &json!([{"op":"replace","start":1,"text":"x"}])).unwrap(), "x\r\nb\r\n");
        assert!(apply_hashline("a\nb\nc\n", &json!([{"op":"replace","start":1,"end":2,"text":"x"},{"op":"delete","start":2}])).is_err());
    }
    #[test]
    fn tag_ignores_trailing_space_and_cr() {
        assert_eq!(hashline_tag("a  \r\nb\r\n"), hashline_tag("a\nb\n"));
        assert_ne!(hashline_tag("a\nb\n"), hashline_tag("a\nc\n"));
        assert_eq!(hashline_tag("x").len(), 4);
    }
    #[test]
    fn replace_needs_single_match() {
        assert!(apply_replace("x x", &json!({"old_text":"x","new_text":"y"})).is_err());
        assert_eq!(apply_replace("x x", &json!({"old_text":"x","new_text":"y","replace_all":true})).unwrap(), "y y");
        assert_eq!(apply_replace("a\r\nb\r\n", &json!({"old_text":"a\nb","new_text":"c\nd"})).unwrap(), "c\r\nd\r\n");
    }
}
