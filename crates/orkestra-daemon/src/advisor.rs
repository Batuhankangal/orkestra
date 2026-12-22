//! Adım 5a (MIMARI §13.4): advisor. Handlers of registry/commands/advisor.toml.
//!
//! An advisor is a second agent session (read only) that watches a running agent session.
//! At each turn end of the watched session (hook report, status report or quiet time) the core
//! writes the part added since the last look to a file in the advisor folder and gives its
//! path to the advisor's terminal in one line. The advisor answers with `advisor.note`; the
//! note gate here filters every note (limit per look, repeat, empty, immunity after an
//! interruption) before a concern or blocker reaches the watched terminal's input.
//!
//! No timer runs while idle: each advisor has one tokio task that sleeps on the core's event
//! stream and, only for programs without a turn signal, on the watched terminal's output; the
//! quiet timer is armed only after output arrived.

use crate::commands::{self, AgentLaunch, Daemon, MemberRun};
use orkestra_core::{CmdError, Core, CoreBuilder};
use orkestra_pty::TerminalId;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Repeated note memory per advisor: the digests of the last this many accepted notes.
const SEEN_CAPACITY: usize = 4096;
/// Longest note text (characters).
const NOTE_MAX_CHARS: usize = 2000;
/// Largest new part given in one look; a longer part keeps its last bytes.
const LOOK_MAX_BYTES: u64 = 512 * 1024;
/// Scrollback lines read for the screen difference (the terminal keeps 1000).
const SCREEN_LINES: usize = 1000;
/// Lines of the previous screen used to find where the new text starts.
const ANCHOR_LINES: usize = 5;
/// Status texts (agent.status.set) that mean the agent waits or is idle: the turn ended
/// (turn_signal = "status"). Compared with the lowercased start of the status; an empty
/// status (cleared) counts too.
const IDLE_STATUS: &[&str] = &["boşta", "bekliyor", "bekleme", "hazır", "bitti", "idle", "waiting", "ready", "done"];

/// Empty note patterns (registry/advisor-empty.toml, Orkestra's own list).
const EMPTY_PATTERNS: &str = include_str!("../../orkestra-core/registry/advisor-empty.toml");

#[derive(serde::Deserialize)]
struct EmptyFile {
    tr: Vec<String>,
    en: Vec<String>,
}

fn empty_patterns() -> &'static HashSet<String> {
    static SET: OnceLock<HashSet<String>> = OnceLock::new();
    SET.get_or_init(|| {
        let f: EmptyFile = toml::from_str(EMPTY_PATTERNS).expect("registry/advisor-empty.toml is valid");
        f.tr.iter().chain(f.en.iter()).map(|p| words(p)).collect()
    })
}

/// Lowercase for comparing notes, right for Turkish and English alike (INT-006, taşınan
/// gözlem b): Rust's `to_lowercase` turns `I` into `i` and `İ` into `i` + combining dot, so
/// "KIRMIZI" and "kırmızı" differed. The four letters I, ı, İ, i fold into one `i`: a note that
/// differs only in letter case counts as the same in both languages (the price: "kır" and
/// "kir" fold together too, which a repeat check can bear).
pub fn fold_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            'I' | 'ı' | 'İ' | 'i' => out.push('i'),
            '\u{0307}' => {}
            c => out.extend(c.to_lowercase()),
        }
    }
    out
}

/// Lowercase, every character that is not a letter or digit becomes a space, single spaces.
fn words(text: &str) -> String {
    let lower: String = fold_case(text).chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    lower.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A note without content: nothing but signs, or exactly one of the empty patterns.
pub fn is_empty_note(text: &str) -> bool {
    let w = words(text);
    w.is_empty() || empty_patterns().contains(&w)
}

/// Digest of a note for the repeat check (MIMARI §13.4): lowercase, single spaces.
pub fn repeat_key(text: &str) -> u64 {
    let norm = fold_case(text).split_whitespace().collect::<Vec<_>>().join(" ");
    let mut h = std::collections::hash_map::DefaultHasher::new();
    norm.hash(&mut h);
    h.finish()
}

/// Live state of a running advisor (counters are also kept in the `advisors` table).
struct Live {
    /// Data folder of the core the advisor belongs to (one process may hold several cores).
    home: PathBuf,
    watched: TerminalId,
    advisor_tid: TerminalId,
    folder: PathBuf,
    turn_source: String,
    turn_signal: String,
    /// Turn end signal of the advisor's own program (same three sources).
    advisor_signal: String,
    /// A look was given and the advisor has not ended its own turn yet (MIMARI §13.4: turns
    /// that end meanwhile are held and given together in one look).
    busy: bool,
    /// Conversation folders of the watched program (rule 4).
    roots: Vec<PathBuf>,
    looks: u64,
    turns: u64,
    held: u64,
    immune_left: u64,
    notes_in_look: u64,
    seen: HashSet<u64>,
    order: VecDeque<u64>,
    prev_screen: Vec<String>,
    transcript: Option<PathBuf>,
    offset: u64,
    refused: Option<String>,
}

fn live() -> &'static Mutex<HashMap<String, Live>> {
    static LIVE: OnceLock<Mutex<HashMap<String, Live>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_live() -> std::sync::MutexGuard<'static, HashMap<String, Live>> {
    live().lock().unwrap_or_else(|e| e.into_inner())
}

fn ensure_tables(core: &Core) -> Result<(), CmdError> {
    core.store.with_conn(|c| {
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS advisors (
                advisor_id TEXT PRIMARY KEY,
                watched_terminal_id INTEGER NOT NULL,
                advisor_terminal_id INTEGER,
                program TEXT NOT NULL,
                model TEXT,
                effort TEXT,
                state TEXT NOT NULL,
                stop_reason TEXT,
                looks INTEGER NOT NULL DEFAULT 0,
                turns INTEGER NOT NULL DEFAULT 0,
                held_turns INTEGER NOT NULL DEFAULT 0,
                immune_left INTEGER NOT NULL DEFAULT 0,
                folder TEXT NOT NULL,
                attached_at TEXT NOT NULL,
                stopped_at TEXT
             );
             CREATE TABLE IF NOT EXISTS advisor_notes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                advisor_id TEXT NOT NULL,
                look INTEGER NOT NULL,
                severity TEXT NOT NULL,
                note TEXT NOT NULL,
                delivered TEXT NOT NULL,
                reason TEXT,
                at TEXT NOT NULL
             );",
        )
    })?;
    Ok(())
}

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn slash(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

fn norm(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

fn severity_word(core: &Core, severity: &str) -> String {
    core.text(&format!("advisor.severity.{severity}"))
}

/// The advisor record (contract fields) from the table.
fn record_json(core: &Core, id: &str) -> Result<Value, CmdError> {
    let row = core
        .store
        .with_conn(|c| {
            c.query_row(
                "SELECT advisor_id, watched_terminal_id, advisor_terminal_id, program, model, effort, state, stop_reason, looks, turns, held_turns, immune_left, folder, attached_at, stopped_at FROM advisors WHERE advisor_id = ?1",
                params![id],
                |r| {
                    Ok(json!({
                        "advisor_id": r.get::<_, String>(0)?,
                        "watched_terminal_id": r.get::<_, i64>(1)?,
                        "advisor_terminal_id": r.get::<_, Option<i64>>(2)?,
                        "program": r.get::<_, String>(3)?,
                        "model": r.get::<_, Option<String>>(4)?,
                        "effort": r.get::<_, Option<String>>(5)?,
                        "state": r.get::<_, String>(6)?,
                        "stop_reason": r.get::<_, Option<String>>(7)?,
                        "looks": r.get::<_, i64>(8)?,
                        "turns": r.get::<_, i64>(9)?,
                        "held_turns": r.get::<_, i64>(10)?,
                        "immune_left": r.get::<_, i64>(11)?,
                        "folder": r.get::<_, String>(12)?,
                        "attached_at": r.get::<_, String>(13)?,
                        "stopped_at": r.get::<_, Option<String>>(14)?,
                    }))
                },
            )
            .optional()
        })?
        .ok_or_else(|| CmdError::not_found(format!("advisor {id} not found (advisor.list)")))?;
    let mut v = row;
    let counts: Vec<(String, i64)> = core.store.with_conn(|c| {
        let mut st = c.prepare("SELECT severity, COUNT(*) FROM advisor_notes WHERE advisor_id = ?1 GROUP BY severity")?;
        let rows = st.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    })?;
    let mut notes = json!({ "nit": 0, "concern": 0, "blocker": 0 });
    for (sev, n) in counts {
        notes[sev] = json!(n);
    }
    v["notes"] = notes;
    v["last_notes"] = json!(last_notes(core, id, 5)?);
    Ok(v)
}

fn last_notes(core: &Core, id: &str, n: i64) -> Result<Vec<Value>, CmdError> {
    Ok(core.store.with_conn(|c| {
        let mut st = c.prepare("SELECT severity, note, delivered, reason, at, look FROM advisor_notes WHERE advisor_id = ?1 ORDER BY id DESC LIMIT ?2")?;
        let rows = st.query_map(params![id, n], |r| {
            Ok(json!({
                "severity": r.get::<_, String>(0)?, "note": r.get::<_, String>(1)?, "delivered": r.get::<_, String>(2)?,
                "reason": r.get::<_, Option<String>>(3)?, "at": r.get::<_, String>(4)?, "look": r.get::<_, i64>(5)?,
            }))
        })?;
        rows.collect()
    })?)
}

fn persist(core: &Core, id: &str, l: &Live) {
    let _ = core.store.with_conn(|c| {
        c.execute(
            "UPDATE advisors SET looks = ?1, turns = ?2, held_turns = ?3, immune_left = ?4 WHERE advisor_id = ?5",
            params![l.looks as i64, l.turns as i64, l.held as i64, l.immune_left as i64, id],
        )
    });
}

/// Mark an advisor stopped; with `close` its terminal is closed too.
fn stop(core: &Core, d: &Daemon, id: &str, reason: &str, close: bool) {
    let removed = lock_live().remove(id);
    let tid: Option<i64> = core
        .store
        .with_conn(|c| {
            c.query_row("SELECT advisor_terminal_id FROM advisors WHERE advisor_id = ?1 AND state = 'running'", params![id], |r| r.get(0))
                .optional()
        })
        .ok()
        .flatten()
        .flatten();
    if removed.is_none() && tid.is_none() {
        // Already stopped (e.g. the close of its own terminal after advisor.detach).
        return;
    }
    if let Some(l) = &removed {
        persist(core, id, l);
    }
    let _ = core.store.with_conn(|c| {
        c.execute(
            "UPDATE advisors SET state = 'stopped', stop_reason = ?1, stopped_at = ?2 WHERE advisor_id = ?3 AND state = 'running'",
            params![reason, orkestra_core::now_rfc3339(), id],
        )
    });
    if close {
        if let Some(t) = tid.map(|t| t as TerminalId) {
            if let Ok(report) = d.pty.close(t) {
                commands::forget_terminal(core, d, t);
                core.emit("terminal.closed", json!({ "terminal_id": t, "processes_left": report.processes_left }));
            }
        }
    }
    core.emit("advisor.changed", json!({ "advisor_id": id, "change": "stopped", "reason": reason }));
}

/// Rule 4: the conversation folders of the watched program: `<user folder>/.<program>/projects`
/// and, when the session runs with an account, `<account folder>/projects`.
fn transcript_roots(core: &Core, program: &str, account: Option<&str>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        if !home.is_empty() {
            roots.push(Path::new(&home).join(format!(".{program}")).join("projects"));
        }
    }
    if let Some(acc) = account {
        if let Ok((_, path)) = commands::account_row(core, program, acc) {
            roots.push(Path::new(&path).join("projects"));
        }
    }
    roots
}

fn has_secret(p: &Path) -> bool {
    p.components().any(|c| c.as_os_str().to_str().is_some_and(crate::kit::is_secret_name))
}

/// Rule 4: a transcript path from an agent is read only when it is a `.jsonl` file under one
/// of the program's conversation folders and no part of it looks like a credential.
pub fn check_transcript(roots: &[PathBuf], raw: &str) -> Result<PathBuf, String> {
    let p = Path::new(raw);
    if !p.is_absolute() {
        return Err("not an absolute path".into());
    }
    if !p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("jsonl")) {
        return Err("not a .jsonl file".into());
    }
    if has_secret(p) {
        return Err("a credential pattern in the path (auth.json, .credentials*, *token*, oauth*)".into());
    }
    let canon = p.canonicalize().map_err(|_| "the file does not exist".to_string())?;
    if has_secret(&canon) {
        return Err("a credential pattern in the resolved path".into());
    }
    let inside = roots.iter().filter_map(|r| r.canonicalize().ok()).any(|r| canon.starts_with(&r));
    if !inside {
        return Err("outside the program's conversation folder".into());
    }
    Ok(canon)
}

/// Lines of `cur` that came after the screen of the last look (`prev`). The last line of
/// `prev` (the cursor line, which may have grown) starts the new part; it is found through
/// the lines just above it. Scrolled-out text only moves the anchor up, so the search runs
/// from the expected place upwards. Without an anchor (cleared screen) the whole screen.
pub fn screen_new_part(prev: &[String], cur: &[String]) -> Vec<String> {
    if prev.is_empty() {
        return cur.to_vec();
    }
    let k = prev.len() - 1;
    // The longest anchor first; fewer lines when the top of it scrolled out.
    for n in (1..=ANCHOR_LINES.min(k)).rev() {
        let anchor = &prev[k - n..k];
        if cur.len() < n || anchor.iter().all(|l| l.trim().is_empty()) {
            continue;
        }
        let top = (k - n).min(cur.len() - n);
        for p in (0..=top).rev() {
            if &cur[p..p + n] == anchor {
                return cur[p + n..].to_vec();
            }
        }
    }
    cur.to_vec()
}

/// One look: the new part goes to a file in the advisor folder, its path to the advisor.
fn look(core: &Core, d: &Daemon, id: &str, l: &mut Live) {
    let n = l.looks + 1;
    let first_turn = l.turns + 1 - l.held.max(1);
    let mut notes: Vec<String> = Vec::new();
    let use_transcript = l.turn_source == "transcript" && l.transcript.is_some() && l.refused.is_none();
    if let Some(r) = &l.refused {
        notes.push(core.text("advisor.transcript_refused").replace("{reason}", r));
    }
    let (source, body) = if use_transcript {
        let path = l.transcript.clone().unwrap_or_default();
        let bytes = std::fs::read(&path).unwrap_or_default();
        let len = bytes.len() as u64;
        if len < l.offset {
            l.offset = 0;
        }
        let mut from = l.offset;
        if len - from > LOOK_MAX_BYTES {
            from = len - LOOK_MAX_BYTES;
            notes.push(core.text("advisor.truncated").replace("{kb}", &(LOOK_MAX_BYTES / 1024).to_string()));
        }
        l.offset = len;
        (core.text("advisor.source_transcript"), String::from_utf8_lossy(&bytes[from as usize..]).to_string())
    } else {
        let cur: Vec<String> = d
            .pty
            .read_screen(l.watched, SCREEN_LINES)
            .map(|sc| sc.text.lines().map(str::to_string).collect())
            .unwrap_or_default();
        let new = screen_new_part(&l.prev_screen, &cur);
        l.prev_screen = cur;
        let mut text = new.join("\n");
        if text.len() as u64 > LOOK_MAX_BYTES {
            let mut cut = text.len() - LOOK_MAX_BYTES as usize;
            while !text.is_char_boundary(cut) {
                cut += 1;
            }
            text = text[cut..].to_string();
            notes.push(core.text("advisor.truncated").replace("{kb}", &(LOOK_MAX_BYTES / 1024).to_string()));
        }
        (core.text("advisor.source_screen"), text)
    };
    let heading = core
        .text("advisor.look_heading")
        .replace("{n}", &n.to_string())
        .replace("{watched}", &l.watched.to_string())
        .replace("{from}", &first_turn.to_string())
        .replace("{to}", &l.turns.to_string())
        .replace("{source}", &source);
    let mut file = format!("# {heading}\n\n");
    for note in &notes {
        file.push_str(&format!("> {note}\n"));
    }
    if !notes.is_empty() {
        file.push('\n');
    }
    file.push_str("---\n");
    if body.trim().is_empty() {
        file.push_str(&core.text("advisor.nothing_new"));
        file.push('\n');
    } else {
        file.push_str(&body);
        if !body.ends_with('\n') {
            file.push('\n');
        }
    }
    let path = l.folder.join(format!("bakis-{n}.md"));
    if std::fs::write(&path, file).is_err() {
        return;
    }
    let line = core.text("advisor.look_line").replace("{n}", &n.to_string()).replace("{path}", &slash(&path));
    let _ = crate::send::send_line(core, d, l.advisor_tid, &line);
    l.looks = n;
    l.held = 0;
    l.busy = true;
    l.notes_in_look = 0;
    core.emit("advisor.changed", json!({ "advisor_id": id, "change": "look", "looks": n }));
}

/// A turn of the watched session ended (source `hook`, `status` or `quiet`).
fn turn_end(core: &Core, d: &Daemon, id: &str, transcript: Option<&str>) {
    let every = core.setting("advisor.every_turns", None).as_u64().unwrap_or(1).max(1);
    let mut map = lock_live();
    let Some(l) = map.get_mut(id) else { return };
    if let Some(raw) = transcript {
        match check_transcript(&l.roots, raw) {
            Ok(p) => {
                if l.transcript.as_ref() != Some(&p) {
                    l.transcript = Some(p);
                    l.offset = 0;
                }
                l.refused = None;
            }
            Err(r) => l.refused = Some(r),
        }
    }
    l.turns += 1;
    l.held += 1;
    l.immune_left = l.immune_left.saturating_sub(1);
    // While the advisor works on its last look the turn is only held.
    if !l.busy && l.held >= every {
        look(core, d, id, l);
    }
    persist(core, id, l);
}

/// The advisor ended its own turn (its hook report, an idle status or quiet time on its
/// terminal): it is free again; the turns held meanwhile go out in one look.
fn advisor_turn_end(core: &Core, d: &Daemon, id: &str) {
    let every = core.setting("advisor.every_turns", None).as_u64().unwrap_or(1).max(1);
    let mut map = lock_live();
    let Some(l) = map.get_mut(id) else { return };
    if !l.busy {
        return;
    }
    l.busy = false;
    if l.held >= every {
        look(core, d, id, l);
    }
    persist(core, id, l);
}

/// Running advisors whose own terminal is `tid`.
fn advising_in(core: &Core, tid: TerminalId) -> Vec<String> {
    lock_live().iter().filter(|(_, l)| l.home == core.home && l.advisor_tid == tid).map(|(id, _)| id.clone()).collect()
}

/// Running advisors that watch terminal `tid`.
fn watching(core: &Core, tid: TerminalId) -> Vec<String> {
    lock_live().iter().filter(|(_, l)| l.home == core.home && l.watched == tid).map(|(id, _)| id.clone()).collect()
}

async fn recv_opt<T: Clone>(rx: &mut Option<tokio::sync::broadcast::Receiver<T>>) -> Result<T, tokio::sync::broadcast::error::RecvError> {
    match rx {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

async fn sleep_opt(at: Option<tokio::time::Instant>) {
    match at {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

/// The advisor's watcher: sleeps on the core's event stream (terminal closed or exited) and,
/// for a program without a turn signal, on the watched terminal's output. The quiet timer is
/// armed only after output; while the terminal is silent nothing wakes up.
async fn watch(core: Arc<Core>, d: Arc<Daemon>, id: String, watched: TerminalId, advisor_tid: TerminalId, quiet: Option<Duration>, own_quiet: Option<Duration>) {
    use tokio::sync::broadcast::error::RecvError;
    let mut events = core.subscribe();
    let mut output = match quiet {
        Some(_) => d.pty.subscribe(watched).ok().map(|(_, rx)| rx),
        None => None,
    };
    // The advisor's own terminal, when its program has no turn signal either.
    let mut own_output = match own_quiet {
        Some(_) => d.pty.subscribe(advisor_tid).ok().map(|(_, rx)| rx),
        None => None,
    };
    let mut deadline: Option<tokio::time::Instant> = None;
    let mut own_deadline: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            ev = events.recv() => match ev {
                Ok(e) => {
                    let t = e.data["terminal_id"].as_u64().map(|t| t as TerminalId);
                    match (e.kind.as_str(), t) {
                        ("terminal.closed", Some(t)) if t == watched => {
                            let (c, dd, i) = (core.clone(), d.clone(), id.clone());
                            let _ = tokio::task::spawn_blocking(move || stop(&c, &dd, &i, "watched_closed", true)).await;
                            break;
                        }
                        ("terminal.closed", Some(t)) if t == advisor_tid => {
                            let (c, dd, i) = (core.clone(), d.clone(), id.clone());
                            let _ = tokio::task::spawn_blocking(move || stop(&c, &dd, &i, "advisor_closed", false)).await;
                            break;
                        }
                        ("terminal.exited", Some(t)) if t == advisor_tid => {
                            let (c, dd, i) = (core.clone(), d.clone(), id.clone());
                            let _ = tokio::task::spawn_blocking(move || stop(&c, &dd, &i, "advisor_exited", false)).await;
                            break;
                        }
                        ("terminal.exited", Some(t)) if t == watched => {
                            // The watched program ended: no more turns, notes stay on the card.
                            deadline = None;
                            output = None;
                        }
                        ("advisor.changed", _) if e.data["advisor_id"] == id.as_str() && e.data["change"] == "stopped" => break,
                        _ => {}
                    }
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            },
            out = recv_opt(&mut output) => match out {
                Ok(_) | Err(RecvError::Lagged(_)) => {
                    deadline = quiet.map(|q| tokio::time::Instant::now() + q);
                }
                Err(RecvError::Closed) => output = None,
            },
            _ = sleep_opt(deadline) => {
                deadline = None;
                let (c, dd, i) = (core.clone(), d.clone(), id.clone());
                let _ = tokio::task::spawn_blocking(move || turn_end(&c, &dd, &i, None)).await;
            }
            out = recv_opt(&mut own_output) => match out {
                Ok(_) | Err(RecvError::Lagged(_)) => {
                    own_deadline = own_quiet.map(|q| tokio::time::Instant::now() + q);
                }
                Err(RecvError::Closed) => own_output = None,
            },
            _ = sleep_opt(own_deadline) => {
                own_deadline = None;
                let (c, dd, i) = (core.clone(), d.clone(), id.clone());
                let _ = tokio::task::spawn_blocking(move || advisor_turn_end(&c, &dd, &i)).await;
            }
        }
        if !lock_live().contains_key(&id) {
            break;
        }
    }
}

/// True when `folder` is under the work folder `cwd`. The user's own folder and a drive root
/// are not work folders.
fn inside_work_folder(folder: &Path, cwd: &str) -> bool {
    let c = norm(cwd);
    let profile = std::env::var("USERPROFILE").map(|p| norm(&p)).unwrap_or_default();
    let broad = c.is_empty() || c == profile || (c.len() <= 3 && c.ends_with(':')) || !c.contains('/');
    !broad && norm(&slash(folder)).starts_with(&format!("{c}/"))
}

/// The project root of a terminal: its project's folder, else the git root of its folder,
/// else its folder.
fn project_root(core: &Core, project_id: Option<&str>, cwd: &str) -> PathBuf {
    if let Some(pid) = project_id {
        let path: Option<String> = core
            .store
            .with_conn(|c| c.query_row("SELECT path FROM projects WHERE project_id = ?1", params![pid], |r| r.get(0)).optional())
            .ok()
            .flatten();
        if let Some(p) = path {
            return PathBuf::from(p);
        }
    }
    crate::gitfs::locate(Path::new(cwd)).map(|l| l.worktree_root).unwrap_or_else(|| PathBuf::from(cwd))
}

/// The advisor's task text, with the watchdog file of the watched project when it exists.
fn brief_text(core: &Core, id: &str, watched: TerminalId, root: &Path) -> String {
    let max_notes = core.setting("advisor.max_notes", None).as_u64().unwrap_or(4);
    let immune = core.setting("advisor.immune_turns", None).as_u64().unwrap_or(3);
    let mut text = core
        .text("advisor.brief")
        .replace("{watched}", &watched.to_string())
        .replace("{advisor_id}", id)
        .replace("{max_notes}", &max_notes.to_string())
        .replace("{immune}", &immune.to_string());
    let name = core.setting("advisor.watchdog_file", None).as_str().unwrap_or("WATCHDOG.md").to_string();
    // Only a plain file name in the project root; never a credential-looking name.
    let plain = !name.is_empty() && !name.contains(['/', '\\', ':']) && name != "." && name != ".." && !crate::kit::is_secret_name(&name);
    if plain {
        let p = root.join(&name);
        if let Ok(bytes) = std::fs::read(&p) {
            let body = String::from_utf8_lossy(&bytes[..bytes.len().min(64 * 1024)]).to_string();
            text.push_str(&format!("\n## {}\n\n{}\n", core.text("advisor.watchdog_heading").replace("{file}", &slash(&p)), body.trim_end()));
        }
    }
    text
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.sync_handler("advisor.attach", move |ctx, p| {
        let core = &ctx.core;
        ensure_tables(core)?;
        let watched = p
            .get("terminal_id")
            .and_then(Value::as_u64)
            .map(|v| v as TerminalId)
            .ok_or_else(|| CmdError::bad_params("terminal_id is required"))?;
        let info = dd.pty.get(watched).map_err(|_| CmdError::not_found(format!("terminal {watched} not found (terminal.list)")))?;
        let meta = dd.meta_of(watched);
        let Some(watched_program) = meta.agent.clone().filter(|_| info.running) else {
            return Err(CmdError::conflict(format!(
                "terminal {watched} is not a running agent terminal; an advisor watches an agent session (agent.launch, terminal.list)"
            )));
        };
        if meta.role.as_deref() == Some("advisor") {
            return Err(CmdError::bad_params(format!("terminal {watched} is itself an advisor; attach the advisor to the session it watches")));
        }
        let scope = meta.project_id.as_deref();
        let program = crate::ozellik::resolve_program(core, &dd, s(&p, "program"), "agent.default_program", scope)?;
        let (model, effort, tier) = commands::pick_model(core, &program, scope, None, s(&p, "model"), s(&p, "effort"))?;
        let watched_def = dd.find_agent(&watched_program).ok();
        let turn_signal = watched_def.as_ref().and_then(|w| w.turn_signal.clone()).unwrap_or_else(|| "quiet".into());
        let turn_source = watched_def.as_ref().and_then(|w| w.turn_source.clone()).unwrap_or_else(|| "screen".into());
        let advisor_signal = dd.find_agent(&program).ok().and_then(|a| a.turn_signal).unwrap_or_else(|| "quiet".into());
        let id = format!("adv-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let folder = core.home.join("advisors").join(&id);
        // The new parts live outside the watched session's working folder. A session opened
        // in the user's own folder or a drive root has no work folder of its own (the data
        // folder %APPDATA%/Orkestra is always under the user's folder): no check there.
        if inside_work_folder(&folder, &info.cwd) {
            return Err(CmdError::conflict(format!(
                "the advisor folder {} would be inside the watched session's folder {}; move the Orkestra data folder (ORKESTRA_HOME) out of it",
                slash(&folder),
                info.cwd
            )));
        }
        std::fs::create_dir_all(&folder).map_err(|e| CmdError::internal(format!("advisor folder {}: {e}", slash(&folder))))?;
        let root = project_root(core, scope, &info.cwd);
        let brief = folder.join("gorev.md");
        std::fs::write(&brief, brief_text(core, &id, watched, &root)).map_err(|e| CmdError::internal(format!("advisor task file: {e}")))?;
        let out = {
            let _guard = dd.launch_lock.lock().unwrap_or_else(|e| e.into_inner());
            commands::check_limit(core, &dd)?;
            commands::launch_agent(
                core,
                &dd,
                AgentLaunch {
                    program: &program,
                    project_id: meta.project_id.clone(),
                    cwd: Some(PathBuf::from(&info.cwd)),
                    model: model.clone(),
                    effort: effort.clone(),
                    tier,
                    helper: None,
                    member: Some(MemberRun { brief: slash(&brief), readonly: true, role: "advisor".into(), role_of: id.clone(), watches: Some(watched) }),
                    session: None,
                    resume: false,
                    title: Some(format!("{} · {watched}", core.text("advisor.terminal_title"))),
                    id: None,
                    account: None,
                    use_selected: true,
                    plain: false,
                    extra_args: Vec::new(),
                },
            )?
        };
        let advisor_tid = out["terminal"]["id"].as_u64().ok_or_else(|| CmdError::internal("advisor terminal has no id"))? as TerminalId;
        core.store.with_conn(|c| {
            c.execute(
                "INSERT INTO advisors(advisor_id, watched_terminal_id, advisor_terminal_id, program, model, effort, state, folder, attached_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'running', ?7, ?8)",
                params![id, watched, advisor_tid, program, out["model"].as_str(), out["effort"].as_str(), slash(&folder), orkestra_core::now_rfc3339()],
            )
        })?;
        let roots = transcript_roots(core, &watched_program, meta.account.as_deref());
        lock_live().insert(
            id.clone(),
            Live {
                home: core.home.clone(),
                watched,
                advisor_tid,
                folder,
                turn_source,
                turn_signal: turn_signal.clone(),
                advisor_signal: advisor_signal.clone(),
                busy: false,
                roots,
                looks: 0,
                turns: 0,
                held: 0,
                immune_left: 0,
                notes_in_look: 0,
                seen: HashSet::new(),
                order: VecDeque::new(),
                prev_screen: Vec::new(),
                transcript: None,
                offset: 0,
                refused: None,
            },
        );
        let quiet_time = Duration::from_secs(core.setting("advisor.quiet_seconds", None).as_u64().unwrap_or(20));
        let quiet = (turn_signal != "hook" && turn_signal != "status").then_some(quiet_time);
        let own_quiet = (advisor_signal != "hook" && advisor_signal != "status").then_some(quiet_time);
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(watch(ctx.core.clone(), dd.clone(), id.clone(), watched, advisor_tid, quiet, own_quiet));
        }
        core.emit("advisor.changed", json!({ "advisor_id": id, "change": "attached", "watched_terminal_id": watched }));
        Ok(json!({ "advisor": record_json(core, &id)? }))
    });

    let dd = d.clone();
    b.sync_handler("advisor.detach", move |ctx, p| {
        let core = &ctx.core;
        ensure_tables(core)?;
        let id = s(&p, "advisor_id").ok_or_else(|| CmdError::bad_params("advisor_id is required"))?.to_string();
        record_json(core, &id)?;
        stop(core, &dd, &id, "detached", true);
        Ok(json!({ "advisor": record_json(core, &id)? }))
    });

    b.sync_handler("advisor.list", move |ctx, p| {
        let core = &ctx.core;
        ensure_tables(core)?;
        let filter = p.get("terminal_id").and_then(Value::as_u64).map(|v| v as i64);
        let ids: Vec<String> = core.store.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT advisor_id FROM advisors WHERE ?1 IS NULL OR watched_terminal_id = ?1 OR advisor_terminal_id = ?1 ORDER BY attached_at DESC, rowid DESC",
            )?;
            let rows = st.query_map(params![filter], |r| r.get(0))?;
            rows.collect()
        })?;
        let list: Result<Vec<Value>, CmdError> = ids.iter().map(|id| record_json(core, id)).collect();
        Ok(json!({ "advisors": list? }))
    });

    let dd = d.clone();
    b.sync_handler("advisor.note", move |ctx, p| {
        let core = &ctx.core;
        ensure_tables(core)?;
        let tid = match (ctx.actor.is_advisor(), ctx.actor.terminal()) {
            (true, Some(t)) => t,
            _ => {
                return Err(CmdError::new(
                    "denied",
                    "advisor.note is written only by an advisor session from its own terminal (advisor.attach opens one)",
                ));
            }
        };
        let severity = s(&p, "severity").unwrap_or("").to_string();
        if !["nit", "concern", "blocker"].contains(&severity.as_str()) {
            return Err(CmdError::bad_params("severity must be nit, concern or blocker"));
        }
        let note = p.get("note").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if note.chars().count() > NOTE_MAX_CHARS {
            return Err(CmdError::bad_params(format!("note is longer than {NOTE_MAX_CHARS} characters; write the risk and its evidence briefly")));
        }
        let max_notes = core.setting("advisor.max_notes", None).as_u64().unwrap_or(4);
        let immune_turns = core.setting("advisor.immune_turns", None).as_u64().unwrap_or(3);
        let mut map = lock_live();
        let Some((id, l)) = map.iter_mut().find(|(_, l)| l.home == core.home && l.advisor_tid == tid) else {
            return Err(CmdError::new("denied", format!("terminal {tid} is no running advisor (advisor.list)")));
        };
        let id = id.clone();
        let refuse = |reason: &str| -> Result<Value, CmdError> { Ok(json!({ "accepted": false, "delivered": "none", "reason": reason })) };
        // Gate rule 3: a note without content.
        if is_empty_note(&note) {
            return refuse("empty");
        }
        // Gate rule 2: the same note (lowercase, single spaces) among the last 4096 notes.
        let key = repeat_key(&note);
        if l.seen.contains(&key) {
            return refuse("duplicate");
        }
        // Gate rule 1: notes per look; a blocker does not count.
        let counts = severity != "blocker";
        if counts && l.notes_in_look >= max_notes {
            return refuse("limit");
        }
        l.seen.insert(key);
        l.order.push_back(key);
        if l.order.len() > SEEN_CAPACITY {
            if let Some(old) = l.order.pop_front() {
                l.seen.remove(&old);
            }
        }
        if counts {
            l.notes_in_look += 1;
        }
        let running = dd.pty.get(l.watched).map(|i| i.running).unwrap_or(false);
        let (delivered, reason) = if !running {
            ("none", "watched_stopped")
        } else if severity == "nit" {
            ("card", "nit")
        } else if severity == "concern" && l.immune_left > 0 {
            // Gate rule 4: after an interruption only a blocker interrupts.
            ("card", "immune")
        } else {
            let line = core.text("advisor.note_line").replace("{severity}", &severity_word(core, &severity)).replace("{note}", &note);
            match crate::send::send_line(core, &dd, l.watched, &line) {
                Ok(()) => {
                    l.immune_left = immune_turns;
                    ("terminal", "interrupt")
                }
                Err(_) => ("none", "watched_stopped"),
            }
        };
        let at = orkestra_core::now_rfc3339();
        let look_n = l.looks as i64;
        let watched = l.watched;
        persist(core, &id, l);
        drop(map);
        core.store.with_conn(|c| {
            c.execute(
                "INSERT INTO advisor_notes(advisor_id, look, severity, note, delivered, reason, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, look_n, severity, note, delivered, reason, at],
            )
        })?;
        core.emit(
            "advisor.note",
            json!({ "advisor_id": id, "watched_terminal_id": watched, "severity": severity, "note": note, "delivered": delivered, "reason": reason, "at": at }),
        );
        Ok(json!({ "accepted": true, "delivered": delivered, "reason": reason }))
    });

    let dd = d.clone();
    b.sync_handler("agent.turn.report", move |ctx, p| {
        let Some(tid) = ctx.actor.terminal() else {
            return Err(CmdError::bad_params(
                "agent.turn.report comes from an agent terminal (the program's turn end hook runs `orkestra turn-report`); this caller is in none",
            ));
        };
        ensure_tables(&ctx.core)?;
        let transcript = s(&p, "transcript_path");
        let ids = watching(&ctx.core, tid);
        // Gerçek-1, karar 6: the turn end is also a status source of the card.
        crate::commands::on_turn_end(&ctx.core, &dd, tid);
        for id in &ids {
            turn_end(&ctx.core, &dd, id, transcript);
        }
        // From an advisor terminal: the advisor's own turn ended.
        for id in advising_in(&ctx.core, tid) {
            advisor_turn_end(&ctx.core, &dd, &id);
        }
        Ok(json!({ "terminal_id": tid, "advisors": ids }))
    });
}

/// At core start, before terminals are restored: running advisors are marked stopped
/// (`core_stopped`); their terminals are not reopened.
pub fn settle_on_start(core: &Core, _d: &Daemon) {
    if ensure_tables(core).is_err() {
        return;
    }
    let _ = core.store.with_conn(|c| {
        c.execute(
            "UPDATE advisors SET state = 'stopped', stop_reason = 'core_stopped', stopped_at = ?1 WHERE state = 'running'",
            params![orkestra_core::now_rfc3339()],
        )
    });
}

/// agent.status.set of terminal `tid` (commands.rs): a turn end signal when the watched
/// program's definition says `turn_signal = "status"` and the status says waiting or idle.
pub fn on_status(core: &Core, d: &Daemon, tid: TerminalId) {
    let (ids, own): (Vec<String>, Vec<String>) = {
        let map = lock_live();
        let mine = map.iter().filter(|(_, l)| l.home == core.home);
        let ids = mine.clone().filter(|(_, l)| l.watched == tid && l.turn_signal == "status").map(|(id, _)| id.clone()).collect();
        let own = mine.filter(|(_, l)| l.advisor_tid == tid && l.advisor_signal == "status").map(|(id, _)| id.clone()).collect();
        (ids, own)
    };
    if ids.is_empty() && own.is_empty() {
        return;
    }
    let status = d.meta_of(tid).agent_status.unwrap_or_default().trim().to_lowercase();
    let idle = status.is_empty() || IDLE_STATUS.iter().any(|w| status.starts_with(w));
    if !idle {
        return;
    }
    for id in ids {
        turn_end(core, d, &id, None);
    }
    for id in own {
        advisor_turn_end(core, d, &id);
    }
}

/// What the tree shows on an advisor node (tree.rs calls it for every terminal whose role is
/// `advisor`): advisor id, watched terminal, program, state, looks, turns, notes count per
/// severity, the last note and the last notes (newest first, at most 3). Null when the
/// terminal is no advisor.
pub fn tree_info(core: &Core, _d: &Daemon, advisor_terminal: TerminalId) -> Value {
    if ensure_tables(core).is_err() {
        return Value::Null;
    }
    let id: Option<String> = core
        .store
        .with_conn(|c| {
            c.query_row(
                "SELECT advisor_id FROM advisors WHERE advisor_terminal_id = ?1 ORDER BY (state = 'running') DESC, attached_at DESC, rowid DESC LIMIT 1",
                params![advisor_terminal],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some(id) = id else { return Value::Null };
    let Ok(rec) = record_json(core, &id) else { return Value::Null };
    let last: Vec<Value> = rec["last_notes"].as_array().cloned().unwrap_or_default().into_iter().take(3).collect();
    json!({
        "advisor_id": rec["advisor_id"], "watched_terminal_id": rec["watched_terminal_id"], "program": rec["program"],
        "state": rec["state"], "looks": rec["looks"], "turns": rec["turns"], "notes": rec["notes"],
        "last_note": last.first().cloned().unwrap_or(Value::Null), "last_notes": last,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Taşınan gözlem (b): a Turkish note that differs only in letter case is a repeat,
    /// including the dotted and dotless I; English case still folds; other text differs.
    #[test]
    fn repeat_key_folds_turkish_case() {
        assert_eq!(repeat_key("KIRMIZI IŞIK YANIYOR"), repeat_key("kırmızı ışık yanıyor"));
        assert_eq!(repeat_key("İSTANBUL İÇİN İZİN"), repeat_key("istanbul için izin"));
        assert_eq!(repeat_key("IMPORTANT: Fix It"), repeat_key("important: fix it"));
        assert_ne!(repeat_key("kırmızı ışık"), repeat_key("yeşil ışık"));
        // The old lowering failed here (positive control of the fold).
        assert_ne!("KIRMIZI".to_lowercase(), "kırmızı".to_lowercase());
        assert!(is_empty_note("TAMAM") == is_empty_note("tamam"));
    }

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn screen_difference_starts_after_the_previous_screen() {
        let prev = v(&["a", "b", "C:>echo ILK", "ILK", "", "C:>"]);
        let cur = v(&["a", "b", "C:>echo ILK", "ILK", "", "C:>echo IKI", "IKI", "", "C:>"]);
        assert_eq!(screen_new_part(&prev, &cur), v(&["C:>echo IKI", "IKI", "", "C:>"]));
        // Scrolled out at the top: the anchor moved up.
        let cur2 = v(&["b", "C:>echo ILK", "ILK", "", "C:>echo IKI", "IKI"]);
        assert_eq!(screen_new_part(&prev, &cur2), v(&["C:>echo IKI", "IKI"]));
        // Cleared screen: everything is new.
        assert_eq!(screen_new_part(&prev, &v(&["x"])), v(&["x"]));
    }

    #[test]
    fn work_folder_check() {
        assert!(inside_work_folder(Path::new("D:/is/proje/.orkestra/advisors/a"), "D:\\is\\proje"));
        assert!(!inside_work_folder(Path::new("D:/is/proje-2/advisors/a"), "D:/is/proje"));
        assert!(!inside_work_folder(Path::new("D:/veri/advisors/a"), "D:/"));
        assert!(!inside_work_folder(Path::new("D:/veri/advisors/a"), "D:"));
    }

    #[test]
    fn empty_and_repeated_notes() {
        assert!(is_empty_note("LGTM!"));
        assert!(is_empty_note("  Sorun yok.  "));
        assert!(is_empty_note("..."));
        assert!(!is_empty_note("a.rs:12 beklenen değer sınamadan sonra yazılmış"));
        assert_eq!(repeat_key("Aynı  NOT\nburada"), repeat_key("aynı not burada"));
        assert_ne!(repeat_key("not bir"), repeat_key("not iki"));
    }
}
