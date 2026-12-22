//! Adım 5a (MIMARI §13.3): multi-model review. Handlers of registry/commands/review.toml.
//!
//! `review.start` splits the diff of a git folder into parts (setting `review.max_parts`) and
//! opens read-only reviewer sessions; each part goes to two reviewers. Reviewers write
//! findings with `review.finding`; findings on the same file within 3 lines merge into one
//! group; a group where two reviewers contradict is `divergent` and `review::prefill` gives the
//! `debate.start` input for it. A reviewer ends in one of three ways: it wrote findings
//! (`found`), it said "no findings" (`no_findings`) or it closed without an answer
//! (`no_answer`). The review ends when every reviewer ended.

use crate::commands::{self, AgentLaunch, Daemon, MemberRun};
use crate::gitfs::slash;
use orkestra_core::{CmdError, Core, CoreBuilder, Ctx};
use orkestra_pty::{PtyEvent, TerminalId};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

/// Findings of the same file whose lines differ by at most this much are one group.
pub const MERGE_LINES: i64 = 3;
/// A divergent pair of issue findings differs by at least this many severity steps.
pub const SEVERITY_GAP: i64 = 2;
/// The caller of the last finding gets its answer before its terminal closes.
const CLOSE_DELAY: Duration = Duration::from_millis(1500);
/// Per part diff file limit (bytes).
const DIFF_CAP: usize = 300_000;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS reviews(
  review_id TEXT PRIMARY KEY, state TEXT NOT NULL, path TEXT NOT NULL, project_id TEXT, base TEXT NOT NULL, rev TEXT NOT NULL,
  focus TEXT, author_terminal INTEGER, started_by TEXT NOT NULL, folder TEXT NOT NULL, parts TEXT NOT NULL,
  note TEXT, created_at TEXT NOT NULL, ended_at TEXT);
CREATE TABLE IF NOT EXISTS review_reviewers(
  review_id TEXT NOT NULL, name TEXT NOT NULL, terminal_id INTEGER NOT NULL, program TEXT NOT NULL, model TEXT, effort TEXT,
  state TEXT NOT NULL, done INTEGER NOT NULL DEFAULT 0, parts TEXT NOT NULL, PRIMARY KEY(review_id, name));
CREATE TABLE IF NOT EXISTS review_findings(
  id INTEGER PRIMARY KEY AUTOINCREMENT, review_id TEXT NOT NULL, reviewer TEXT NOT NULL, severity TEXT, file TEXT NOT NULL,
  line INTEGER NOT NULL, finding TEXT, evidence TEXT, verdict TEXT NOT NULL, at TEXT NOT NULL);
";

fn ensure(core: &Core) -> Result<(), CmdError> {
    core.store.with_conn(|c| c.execute_batch(SCHEMA))?;
    Ok(())
}

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).filter(|x| !x.trim().is_empty())
}

fn denied(m: impl Into<String>) -> CmdError {
    CmdError::new("denied", m)
}

// ---------------------------------------------------------------- records

#[derive(Clone, Debug)]
struct Review {
    review_id: String,
    state: String,
    path: String,
    project_id: Option<String>,
    base: String,
    rev: String,
    focus: Option<String>,
    author_terminal: Option<i64>,
    started_by: String,
    folder: String,
    /// `[{part, files}]`
    parts: Value,
    note: Option<String>,
    created_at: String,
    ended_at: Option<String>,
}

const REVIEW_COLS: &str = "review_id, state, path, project_id, base, rev, focus, author_terminal, started_by, folder, parts, note, created_at, ended_at";

fn load_review(core: &Core, id: &str) -> Result<Review, CmdError> {
    ensure(core)?;
    core.store
        .with_conn(|c| {
            c.query_row(&format!("SELECT {REVIEW_COLS} FROM reviews WHERE review_id = ?1"), params![id], |r| {
                Ok(Review {
                    review_id: r.get(0)?,
                    state: r.get(1)?,
                    path: r.get(2)?,
                    project_id: r.get(3)?,
                    base: r.get(4)?,
                    rev: r.get(5)?,
                    focus: r.get(6)?,
                    author_terminal: r.get(7)?,
                    started_by: r.get(8)?,
                    folder: r.get(9)?,
                    parts: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or(Value::Null),
                    note: r.get(11)?,
                    created_at: r.get(12)?,
                    ended_at: r.get(13)?,
                })
            })
            .optional()
        })?
        .ok_or_else(|| CmdError::not_found(format!("no review {id} (review.list)")))
}

#[derive(Clone, Debug)]
struct Reviewer {
    name: String,
    terminal_id: TerminalId,
    program: String,
    model: Option<String>,
    effort: Option<String>,
    state: String,
    done: bool,
    parts: Vec<u64>,
}

fn reviewers_of(core: &Core, id: &str) -> Result<Vec<Reviewer>, CmdError> {
    Ok(core.store.with_conn(|c| {
        let mut st = c.prepare("SELECT name, terminal_id, program, model, effort, state, done, parts FROM review_reviewers WHERE review_id = ?1 ORDER BY rowid")?;
        let it = st.query_map(params![id], |r| {
            Ok(Reviewer {
                name: r.get(0)?,
                terminal_id: r.get::<_, i64>(1)? as TerminalId,
                program: r.get(2)?,
                model: r.get(3)?,
                effort: r.get(4)?,
                state: r.get(5)?,
                done: r.get::<_, i64>(6)? != 0,
                parts: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
            })
        })?;
        it.collect::<rusqlite::Result<Vec<_>>>()
    })?)
}

#[derive(Clone, Debug)]
struct Finding {
    id: i64,
    reviewer: String,
    severity: Option<String>,
    file: String,
    line: i64,
    finding: Option<String>,
    evidence: Option<String>,
    verdict: String,
}

fn findings_of(core: &Core, id: &str) -> Result<Vec<Finding>, CmdError> {
    Ok(core.store.with_conn(|c| {
        let mut st = c.prepare("SELECT id, reviewer, severity, file, line, finding, evidence, verdict FROM review_findings WHERE review_id = ?1 ORDER BY id")?;
        let it = st.query_map(params![id], |r| {
            Ok(Finding {
                id: r.get(0)?,
                reviewer: r.get(1)?,
                severity: r.get(2)?,
                file: r.get(3)?,
                line: r.get(4)?,
                finding: r.get(5)?,
                evidence: r.get(6)?,
                verdict: r.get(7)?,
            })
        })?;
        it.collect::<rusqlite::Result<Vec<_>>>()
    })?)
}

// ---------------------------------------------------------------- groups

/// 0 for P0 … 3 for P3.
fn rank(sev: &str) -> i64 {
    sev.trim_start_matches('P').parse().unwrap_or(3)
}

#[derive(Clone, Debug)]
struct Group {
    group_id: String,
    pub file: String,
    pub line_from: i64,
    pub line_to: i64,
    pub severity: Option<String>,
    pub divergent: bool,
    pub findings: Vec<usize>,
}

/// Merges findings: same file (case folded), lines at most [`MERGE_LINES`] apart from the
/// previous finding of the group. A group is divergent when two different reviewers wrote it
/// and either one says `ok` while the other says `issue`, or two `issue` severities are at
/// least [`SEVERITY_GAP`] apart.
fn groups_of(findings: &[Finding]) -> Vec<Group> {
    let mut by_file: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, f) in findings.iter().enumerate() {
        by_file.entry(f.file.to_lowercase()).or_default().push(i);
    }
    let mut out = Vec::new();
    for (_, mut idx) in by_file {
        idx.sort_by_key(|i| (findings[*i].line, findings[*i].id));
        let mut cur: Vec<usize> = Vec::new();
        let flush = |cur: &mut Vec<usize>, out: &mut Vec<Group>| {
            if cur.is_empty() {
                return;
            }
            let list: Vec<&Finding> = cur.iter().map(|i| &findings[*i]).collect();
            let min_id = list.iter().map(|f| f.id).min().unwrap_or(0);
            let severity = list.iter().filter(|f| f.verdict != "ok").filter_map(|f| f.severity.as_deref()).min_by_key(|s| rank(s)).map(str::to_string);
            let mut divergent = false;
            for (a, fa) in list.iter().enumerate() {
                for fb in list.iter().skip(a + 1) {
                    if fa.reviewer == fb.reviewer {
                        continue;
                    }
                    if (fa.verdict == "ok") != (fb.verdict == "ok") {
                        divergent = true;
                    } else if fa.verdict != "ok" {
                        let (ra, rb) = (rank(fa.severity.as_deref().unwrap_or("P3")), rank(fb.severity.as_deref().unwrap_or("P3")));
                        if (ra - rb).abs() >= SEVERITY_GAP {
                            divergent = true;
                        }
                    }
                }
            }
            out.push(Group {
                group_id: format!("g{min_id}"),
                file: list[0].file.clone(),
                line_from: list.iter().map(|f| f.line).min().unwrap_or(0),
                line_to: list.iter().map(|f| f.line).max().unwrap_or(0),
                severity,
                divergent,
                findings: std::mem::take(cur),
            });
        };
        let mut last = i64::MIN;
        for i in idx {
            let line = findings[i].line;
            if !cur.is_empty() && line - last > MERGE_LINES {
                flush(&mut cur, &mut out);
            }
            cur.push(i);
            last = line;
        }
        flush(&mut cur, &mut out);
    }
    out.sort_by(|a, b| (a.file.to_lowercase(), a.line_from).cmp(&(b.file.to_lowercase(), b.line_from)));
    out
}

fn group_json(g: &Group, findings: &[Finding]) -> Value {
    json!({
        "group_id": g.group_id, "file": g.file, "line_from": g.line_from, "line_to": g.line_to,
        "severity": g.severity, "divergent": g.divergent,
        "findings": g.findings.iter().map(|i| {
            let f = &findings[*i];
            json!({ "reviewer": f.reviewer, "severity": f.severity, "line": f.line, "finding": f.finding, "evidence": f.evidence, "verdict": f.verdict })
        }).collect::<Vec<_>>(),
    })
}

fn counts_of(groups: &[Group]) -> Value {
    let mut c = [0u64; 4];
    for g in groups {
        if let Some(sev) = &g.severity {
            c[rank(sev).clamp(0, 3) as usize] += 1;
        }
    }
    json!({ "P0": c[0], "P1": c[1], "P2": c[2], "P3": c[3] })
}

// ---------------------------------------------------------------- prefill

fn prefill_of(core: &Core, r: &Review, reviewers: &[Reviewer], findings: &[Finding], g: &Group) -> Value {
    let lines = if g.line_from == g.line_to { g.line_from.to_string() } else { format!("{}-{}", g.line_from, g.line_to) };
    let summary: Vec<String> = g
        .findings
        .iter()
        .map(|i| {
            let f = &findings[*i];
            let what = if f.verdict == "ok" { "ok".to_string() } else { f.severity.clone().unwrap_or_default() };
            format!("{} [{}] satır {}: {}", f.reviewer, what, f.line, f.finding.clone().unwrap_or_default().replace(['\r', '\n'], " "))
        })
        .collect();
    let question = core
        .text("review.prefill_question")
        .replace("{file}", &g.file)
        .replace("{lines}", &lines)
        .replace("{summary}", &summary.join(" | "));
    let mut names: Vec<&str> = Vec::new();
    for i in &g.findings {
        let n = findings[*i].reviewer.as_str();
        if !names.contains(&n) {
            names.push(n);
        }
    }
    let members: Vec<Value> = names
        .iter()
        .filter_map(|n| reviewers.iter().find(|x| x.name == *n))
        .map(|x| {
            let mut m = json!({ "program": x.program, "name": x.name });
            if let Some(v) = &x.model {
                m["model"] = json!(v);
            }
            if let Some(v) = &x.effort {
                m["effort"] = json!(v);
            }
            m
        })
        .collect();
    let mut v = json!({
        "question": question,
        "context_files": [format!("{}/{}", r.path.trim_end_matches('/'), g.file)],
        "members": members,
        "cwd": r.path,
        "from_review": { "review_id": r.review_id, "group_id": g.group_id },
    });
    if let Some(p) = &r.project_id {
        v["project_id"] = json!(p);
    }
    v
}

/// Adım 5a (§13.3): the debate.start params for a divergent finding group of a review
/// (question, context_files, members), so a disagreement opens as a debate with one command
/// (`debate.start {from_review: {review_id, group_id}}` calls this; review.show shows the same
/// params as `debate_prefill`). Err(bad_params) when the group is not divergent; not_found
/// when the review or the group does not exist.
pub fn prefill(core: &Core, review_id: &str, group_id: &str) -> Result<Value, CmdError> {
    let r = load_review(core, review_id)?;
    let findings = findings_of(core, review_id)?;
    let groups = groups_of(&findings);
    let g = groups
        .iter()
        .find(|g| g.group_id == group_id)
        .ok_or_else(|| CmdError::not_found(format!("review {review_id} has no finding group {group_id} (review.show)")))?;
    if !g.divergent {
        return Err(CmdError::bad_params(format!(
            "group {group_id} of review {review_id} is not divergent: only a group where two reviewers contradict opens a debate (review.show lists them in `divergent`)"
        )));
    }
    let reviewers = reviewers_of(core, review_id)?;
    Ok(prefill_of(core, &r, &reviewers, &findings, g))
}

// ---------------------------------------------------------------- json views

fn reviewer_json(x: &Reviewer) -> Value {
    json!({ "name": x.name, "terminal_id": x.terminal_id, "program": x.program, "model": x.model, "effort": x.effort, "state": x.state, "parts": x.parts })
}

fn review_json(r: &Review, reviewers: &[Reviewer], agent: bool) -> Value {
    let mut v = json!({
        "review_id": r.review_id, "state": r.state, "path": r.path, "project_id": r.project_id, "base": r.base, "rev": r.rev,
        "focus": r.focus, "author_terminal_id": r.author_terminal, "started_by": r.started_by, "parts": r.parts,
        "reviewers": reviewers.iter().map(reviewer_json).collect::<Vec<_>>(),
        "note": r.note, "created_at": r.created_at, "ended_at": r.ended_at,
    });
    // The task folder holds the task files and the diff; it goes to the user, not to an agent.
    if !agent {
        v["folder"] = json!(r.folder);
    }
    v
}

// ---------------------------------------------------------------- git

fn git(dir: &Path, args: &[&str]) -> Result<String, CmdError> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().map_err(|e| CmdError::internal(format!("git could not start: {e}")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(CmdError::new("git_failed", String::from_utf8_lossy(&out.stderr).trim().to_string()))
    }
}

#[derive(Clone, Debug)]
struct ChangedFile {
    path: String,
    added: u64,
    removed: u64,
    untracked: bool,
}

fn changed_files(root: &Path, rev: &str) -> Result<Vec<ChangedFile>, CmdError> {
    let q = ["-c", "core.quotepath=false"];
    let mut files = Vec::new();
    for line in git(root, &[q[0], q[1], "diff", "--no-renames", "--numstat", rev, "--"])?.lines() {
        let mut it = line.splitn(3, '\t');
        let (a, r, f) = (it.next().unwrap_or(""), it.next().unwrap_or(""), it.next().unwrap_or(""));
        if f.is_empty() || a == "-" {
            continue; // binary files are not reviewed
        }
        files.push(ChangedFile { path: f.to_string(), added: a.parse().unwrap_or(0), removed: r.parse().unwrap_or(0), untracked: false });
    }
    for f in git(root, &[q[0], q[1], "ls-files", "--others", "--exclude-standard"])?.lines() {
        match std::fs::read(root.join(f)) {
            Ok(bytes) if !bytes.iter().take(8192).any(|b| *b == 0) => {
                files.push(ChangedFile { path: f.to_string(), added: bytes.iter().filter(|b| **b == b'\n').count() as u64 + 1, removed: 0, untracked: true })
            }
            _ => {}
        }
    }
    files.retain(|f| !(f.path.ends_with(".lock") || f.path.ends_with("package-lock.json")));
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// Splits `n` sorted files into `min(max_parts, n)` contiguous parts of nearly equal size
/// (files of one folder stay close).
fn split_parts(n: usize, max_parts: usize) -> Vec<std::ops::Range<usize>> {
    let k = max_parts.min(n).max(1);
    let (base, extra) = (n / k, n % k);
    let mut at = 0;
    (0..k)
        .map(|i| {
            let len = base + usize::from(i < extra);
            let r = at..at + len;
            at += len;
            r
        })
        .collect()
}

fn cut(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n... (diff cut; read the files directly)\n");
    }
    text
}

fn part_diff(root: &Path, rev: &str, files: &[ChangedFile]) -> String {
    let mut text = String::new();
    let tracked: Vec<&ChangedFile> = files.iter().filter(|f| !f.untracked).collect();
    for chunk in tracked.chunks(40) {
        let mut args: Vec<&str> = vec!["-c", "core.quotepath=false", "diff", "--no-renames", rev, "--"];
        args.extend(chunk.iter().map(|f| f.path.as_str()));
        if let Ok(t) = git(root, &args) {
            text.push_str(&t);
        }
    }
    for f in files.iter().filter(|f| f.untracked) {
        text.push_str(&format!("diff --git a/{0} b/{0}\nnew file\n--- /dev/null\n+++ b/{0}\n", f.path));
        if let Ok(body) = std::fs::read_to_string(root.join(&f.path)) {
            for l in body.lines() {
                text.push('+');
                text.push_str(l);
                text.push('\n');
            }
        }
    }
    cut(text, DIFF_CAP)
}

/// Characters that a Windows command wrapper (`cmd /c`) would read as commands.
fn path_is_plain(p: &str) -> bool {
    !p.chars().any(|c| "\"%^&|<>!\r\n".contains(c))
}

// ---------------------------------------------------------------- lifecycle

fn is_running(core: &Core, id: &str) -> bool {
    load_review(core, id).map(|r| r.state == "running").unwrap_or(false)
}

fn close_terminals(core: &Core, d: &Daemon, tids: &[TerminalId]) {
    for t in tids {
        let _ = d.pty.close(*t);
        commands::forget_terminal(core, d, *t);
    }
}

/// When every reviewer ended, the review ends and the reviewer sessions close (after the
/// caller of the last finding got its answer).
fn finish_if_done(core: &Arc<Core>, d: &Arc<Daemon>, id: &str) {
    let Ok(r) = load_review(core, id) else { return };
    if r.state != "running" {
        return;
    }
    let Ok(list) = reviewers_of(core, id) else { return };
    if list.iter().any(|x| !x.done) {
        return;
    }
    let changed = core
        .store
        .with_conn(|c| {
            c.execute("UPDATE reviews SET state = 'done', ended_at = ?1 WHERE review_id = ?2 AND state = 'running'", params![orkestra_core::now_rfc3339(), id])
        })
        .unwrap_or(0);
    if changed == 0 {
        return;
    }
    core.signal("review.changed", json!({ "review_id": id, "change": "done" }));
    let tids: Vec<TerminalId> = list.iter().map(|x| x.terminal_id).collect();
    let (c, dd) = (core.clone(), d.clone());
    // Timer set after the event; it sleeps, it does not poll.
    std::thread::spawn(move || {
        std::thread::sleep(CLOSE_DELAY);
        close_terminals(&c, &dd, &tids);
    });
}

/// A reviewer's terminal ended by itself: it answered with findings (`found` stays) or not
/// at all (`no_answer`).
fn on_reviewer_exit(core: &Arc<Core>, d: &Arc<Daemon>, tid: TerminalId) {
    let row: Option<(String, String)> = core
        .store
        .with_conn(|c| {
            c.query_row(
                "SELECT rr.review_id, rr.name FROM review_reviewers rr JOIN reviews r ON r.review_id = rr.review_id WHERE rr.terminal_id = ?1 AND rr.done = 0 AND r.state = 'running'",
                params![tid as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        })
        .ok()
        .flatten();
    let Some((review_id, name)) = row else { return };
    let _ = core.store.with_conn(|c| {
        c.execute(
            "UPDATE review_reviewers SET done = 1, state = CASE WHEN state = 'running' THEN 'no_answer' ELSE state END WHERE review_id = ?1 AND name = ?2",
            params![review_id, name],
        )
    });
    core.signal("review.changed", json!({ "review_id": review_id, "change": "reviewer_ended" }));
    finish_if_done(core, d, &review_id);
}

/// One sleeping thread per running review: it wakes on terminal exits only.
fn watch_exits(core: Arc<Core>, d: Arc<Daemon>, review_id: String, mut rx: tokio::sync::broadcast::Receiver<PtyEvent>) {
    std::thread::spawn(move || {
        loop {
            match rx.blocking_recv() {
                Ok(PtyEvent::Exited { id, .. }) => {
                    if d.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    on_reviewer_exit(&core, &d, id);
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    // Missed events: look at every reviewer terminal once.
                    for x in reviewers_of(&core, &review_id).unwrap_or_default() {
                        if !x.done && d.pty.get(x.terminal_id).map(|i| !i.running).unwrap_or(true) {
                            on_reviewer_exit(&core, &d, x.terminal_id);
                        }
                    }
                }
                Err(_) => break,
            }
            if !is_running(&core, &review_id) {
                break;
            }
        }
    });
}

/// At core start, before terminals are restored: records whose sessions were running are
/// marked stopped (`core_stopped`); their terminals are not reopened.
pub fn settle_on_start(core: &Core, _d: &Daemon) {
    if ensure(core).is_err() {
        return;
    }
    let now = orkestra_core::now_rfc3339();
    let _ = core.store.with_conn(|c| {
        c.execute(
            "UPDATE review_reviewers SET done = 1, state = CASE WHEN state = 'running' THEN 'no_answer' ELSE state END WHERE review_id IN (SELECT review_id FROM reviews WHERE state = 'running')",
            [],
        )?;
        c.execute("UPDATE reviews SET state = 'stopped', note = 'core_stopped', ended_at = ?1 WHERE state = 'running'", params![now])
    });
}

// ---------------------------------------------------------------- handlers

fn new_review_id() -> String {
    format!("r-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

struct Pick {
    program: String,
    model: Option<String>,
    effort: Option<String>,
    terminal_id: Option<u64>,
}

fn pick_reviewers(d: &Daemon, p: &Value) -> Result<Vec<Pick>, CmdError> {
    let mut picks: Vec<Pick> = Vec::new();
    match p.get("reviewers").and_then(Value::as_array) {
        Some(list) if !list.is_empty() => {
            for x in list {
                let program = s(x, "program").ok_or_else(|| CmdError::bad_params("every reviewer needs a program (agent.list)"))?.to_string();
                picks.push(Pick { program, model: s(x, "model").map(str::to_string), effort: s(x, "effort").map(str::to_string), terminal_id: x.get("terminal_id").and_then(Value::as_u64) });
            }
        }
        _ => {
            // INT-006 (karar 6): only installed programs; one installed program gives two
            // sessions of the same program below.
            let mut defs: Vec<String> = crate::ozellik::installed_programs(d)
                .into_iter()
                .filter(|(def, _)| def.member.is_some())
                .map(|(def, _)| def.name)
                .collect();
            defs.sort();
            defs.truncate(2);
            for n in defs {
                picks.push(Pick { program: n, model: None, effort: None, terminal_id: None });
            }
        }
    }
    if picks.is_empty() {
        return Err(CmdError::bad_params("no agent program has a [member] section in its definition, so nothing can review; give `reviewers` or add a [member] section (agent.list)"));
    }
    // One definition: two separate sessions of the same program (§13.3).
    if picks.len() == 1 {
        let p0 = &picks[0];
        picks.push(Pick { program: p0.program.clone(), model: p0.model.clone(), effort: p0.effort.clone(), terminal_id: None });
    }
    for x in &picks {
        let def = d.find_agent(&x.program).map_err(CmdError::not_found)?;
        if def.member.is_none() {
            return Err(CmdError::bad_params(format!("agent {} has no [member] section in its definition; it cannot review", def.name)));
        }
    }
    Ok(picks)
}

fn start(ctx: &Ctx, d: &Arc<Daemon>, p: Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    ensure(core)?;
    // Folder.
    let project_id = s(&p, "project_id").map(str::to_string);
    let given = match (s(&p, "path"), &project_id) {
        (Some(x), _) => PathBuf::from(x),
        (None, Some(pid)) => PathBuf::from(
            core.store
                .with_conn(|c| c.query_row("SELECT path FROM projects WHERE project_id = ?1", params![pid], |r| r.get::<_, String>(0)).optional())?
                .ok_or_else(|| CmdError::not_found(format!("project {pid} not found (project.list)")))?,
        ),
        (None, None) => return Err(CmdError::bad_params("path or project_id is required")),
    };
    if !given.is_dir() {
        return Err(CmdError::not_found(format!("folder {} does not exist", given.display())));
    }
    let root_s = git(&given, &["rev-parse", "--show-toplevel"])
        .map_err(|e| CmdError::bad_params(format!("{} is not a git folder: {}", given.display(), e.message)))?;
    let root = PathBuf::from(root_s.trim());
    let root_slash = slash(&root);
    // Base: the diff is against the point where the working copy left the base (like worktree.diff).
    let base = s(&p, "base").unwrap_or("HEAD~1").to_string();
    if base.starts_with('-') {
        return Err(CmdError::bad_params("base must not start with -"));
    }
    git(&root, &["rev-parse", "--verify", "--quiet", &format!("{base}^{{commit}}")])
        .map_err(|_| CmdError::bad_params(format!("base {base} is not a commit or branch of {root_slash}; give `base`")))?;
    let rev = git(&root, &["merge-base", &base, "HEAD"]).map(|t| t.trim().to_string()).unwrap_or_else(|_| base.clone());
    let files = changed_files(&root, &rev)?;
    if files.is_empty() {
        return Err(CmdError::bad_params(format!("no reviewable change between {base} and the working copy of {root_slash}")));
    }
    // Reviewers and the author rule.
    let picks = pick_reviewers(d, &p)?;
    let author: Option<u64> = p.get("author_terminal_id").and_then(Value::as_u64).or_else(|| ctx.actor.terminal().map(u64::from));
    if let Some(a) = author {
        if picks.iter().any(|x| x.terminal_id == Some(a)) {
            return Err(CmdError::bad_params(format!(
                "terminal {a} wrote this work and is in the reviewer list; the session that wrote the work cannot review it. Remove it from `reviewers`"
            )));
        }
    }
    // Parts and who gets which part: part i goes to reviewers i and i+1 (mod count).
    let max_parts = core.setting("review.max_parts", project_id.as_deref()).as_u64().unwrap_or(4) as usize;
    let ranges = split_parts(files.len(), max_parts);
    let n = picks.len();
    let mut assigned: Vec<Vec<u64>> = vec![Vec::new(); n];
    for i in 0..ranges.len() {
        assigned[i % n].push(i as u64 + 1);
        assigned[(i + 1) % n].push(i as u64 + 1);
    }
    let used: Vec<usize> = (0..n).filter(|i| !assigned[*i].is_empty()).collect();
    // Task folder.
    let review_id = new_review_id();
    let folder = core.home.join("reviews").join(&review_id);
    std::fs::create_dir_all(&folder).map_err(|e| CmdError::internal(format!("cannot create {}: {e}", folder.display())))?;
    let folder_s = slash(&folder);
    if !path_is_plain(&folder_s) || !path_is_plain(&root_slash) {
        return Err(CmdError::bad_params("the review folder and the data folder paths must not contain \" % ^ & | < > !"));
    }
    let mut parts_json = Vec::new();
    let mut part_text = Vec::new();
    for (i, rg) in ranges.iter().enumerate() {
        let list = &files[rg.clone()];
        let diff_file = folder.join(format!("parca-{}.diff", i + 1));
        std::fs::write(&diff_file, part_diff(&root, &rev, list)).map_err(|e| CmdError::internal(format!("cannot write {}: {e}", diff_file.display())))?;
        let names: Vec<String> = list.iter().map(|f| f.path.clone()).collect();
        part_text.push(format!(
            "Parça {} (fark dosyası: {}):\n{}",
            i + 1,
            slash(&diff_file),
            list.iter().map(|f| format!("  - {} (+{} -{}{})", f.path, f.added, f.removed, if f.untracked { ", yeni dosya" } else { "" })).collect::<Vec<_>>().join("\n")
        ));
        parts_json.push(json!({ "part": i + 1, "files": names }));
    }
    // Limit: all reviewers open or none (karar 9a).
    let _guard = d.launch_lock.lock().unwrap_or_else(|e| e.into_inner());
    let running = d.running_agents().len();
    let limit = core.setting("agents.max_running", None).as_u64().unwrap_or(4) as usize;
    if running + used.len() > limit {
        let _ = std::fs::remove_dir_all(&folder);
        let msg = core
            .text("review.limit")
            .replace("{need}", &used.len().to_string())
            .replace("{free}", &limit.saturating_sub(running).to_string())
            .replace("{running}", &running.to_string())
            .replace("{limit}", &limit.to_string());
        return Err(CmdError::new("limit_reached", msg));
    }
    let now = orkestra_core::now_rfc3339();
    let started_by = ctx.actor.as_str().to_string();
    let parts_text = serde_json::to_string(&parts_json).unwrap_or_default();
    core.store.with_conn(|c| {
        c.execute(
            &format!("INSERT INTO reviews({REVIEW_COLS}) VALUES (?1, 'running', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, ?11, NULL)"),
            params![review_id, root_slash, project_id, base, rev, s(&p, "focus"), author.map(|a| a as i64), started_by, folder_s, parts_text, now],
        )
    })?;
    let rx = d.pty.events();
    let mut opened: Vec<TerminalId> = Vec::new();
    for &i in &used {
        let x = &picks[i];
        let name = format!("{}-{}", x.program, i + 1);
        let tid = d.alloc_id();
        let brief_path = folder.join(format!("gorev-{name}.md"));
        let brief = core
            .text("review.brief")
            .replace("{review_id}", &review_id)
            .replace("{reviewer}", &name)
            .replace("{path}", &root_slash)
            .replace("{base}", &base)
            .replace("{focus}", s(&p, "focus").unwrap_or("-"))
            .replace("{parts}", &assigned[i].iter().map(|n| part_text[*n as usize - 1].clone()).collect::<Vec<_>>().join("\n\n"))
            .replace("{my_parts}", &assigned[i].iter().map(u64::to_string).collect::<Vec<_>>().join(", "));
        let step = (|| -> Result<Value, CmdError> {
            std::fs::write(&brief_path, brief).map_err(|e| CmdError::internal(format!("cannot write {}: {e}", brief_path.display())))?;
            core.store.with_conn(|c| {
                c.execute(
                    "INSERT INTO review_reviewers(review_id, name, terminal_id, program, model, effort, state, done, parts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'running', 0, ?7)",
                    params![review_id, name, tid as i64, x.program, x.model, x.effort, serde_json::to_string(&assigned[i]).unwrap_or_default()],
                )
            })?;
            commands::launch_agent(
                core,
                d,
                AgentLaunch {
                    program: &x.program,
                    project_id: project_id.clone(),
                    cwd: Some(root.clone()),
                    model: x.model.clone(),
                    effort: x.effort.clone(),
                    tier: None,
                    helper: None,
                    member: Some(MemberRun { brief: slash(&brief_path), readonly: true, role: "reviewer".into(), role_of: review_id.clone(), watches: None }),
                    session: None,
                    resume: false,
                    title: Some(format!("inceleme {name}")),
                    id: Some(tid),
                    account: None,
                    use_selected: false,
                    plain: false,
                    extra_args: Vec::new(),
                },
            )
        })();
        match step {
            Ok(launched) => {
                opened.push(tid);
                let _ = core.store.with_conn(|c| {
                    c.execute(
                        "UPDATE review_reviewers SET model = ?1, effort = ?2 WHERE review_id = ?3 AND name = ?4",
                        params![launched["model"].as_str(), launched["effort"].as_str(), review_id, name],
                    )
                });
            }
            Err(e) => {
                close_terminals(core, d, &opened);
                let _ = core.store.with_conn(|c| {
                    c.execute("DELETE FROM review_reviewers WHERE review_id = ?1", params![review_id])?;
                    c.execute("DELETE FROM reviews WHERE review_id = ?1", params![review_id])
                });
                let _ = std::fs::remove_dir_all(&folder);
                return Err(e);
            }
        }
    }
    watch_exits(core.clone(), d.clone(), review_id.clone(), rx);
    core.signal("review.changed", json!({ "review_id": review_id, "change": "started" }));
    let r = load_review(core, &review_id)?;
    Ok(json!({ "review": review_json(&r, &reviewers_of(core, &review_id)?, ctx.actor.is_agent()) }))
}

/// Folder-relative form of a reported file: slashes, no `./`, no repository root prefix.
fn norm_file(root: &str, f: &str) -> String {
    let f = f.trim().replace('\\', "/");
    let root = root.trim_end_matches('/');
    let rel = if f.len() > root.len() && f[..root.len()].eq_ignore_ascii_case(root) && f.as_bytes()[root.len()] == b'/' { &f[root.len() + 1..] } else { &f };
    rel.trim_start_matches("./").to_string()
}

fn finding(ctx: &Ctx, d: &Arc<Daemon>, p: Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let id = s(&p, "review_id").ok_or_else(|| CmdError::bad_params("review_id is required"))?;
    let r = load_review(core, id)?;
    let mine = ctx
        .actor
        .terminal()
        .filter(|_| ctx.actor.is_agent() && !ctx.actor.is_advisor())
        .and_then(|t| reviewers_of(core, id).ok().and_then(|l| l.into_iter().find(|x| x.terminal_id == t)))
        .ok_or_else(|| denied(format!("only a reviewer session of review {id} may write findings; this caller is not one (review.show)")))?;
    if r.state != "running" {
        return Err(CmdError::conflict(format!("review {id} is {}; it takes no more findings", r.state)));
    }
    if mine.done {
        return Err(CmdError::conflict(format!("reviewer {} already finished its answer ({}); it cannot write more", mine.name, mine.state)));
    }
    let wrote: i64 = core.store.with_conn(|c| {
        c.query_row("SELECT COUNT(*) FROM review_findings WHERE review_id = ?1 AND reviewer = ?2", params![id, mine.name], |x| x.get(0))
    })?;
    let state = if p.get("no_findings").and_then(Value::as_bool) == Some(true) {
        if ["severity", "file", "line", "finding", "evidence", "verdict"].iter().any(|k| p.get(*k).is_some()) {
            return Err(CmdError::bad_params("no_findings=true is the whole call; do not send a finding with it (write the finding in its own call first)"));
        }
        // "No findings" with nothing written; with findings written it only means "no more".
        let st = if wrote == 0 { "no_findings" } else { "found" };
        core.store.with_conn(|c| c.execute("UPDATE review_reviewers SET state = ?1, done = 1 WHERE review_id = ?2 AND name = ?3", params![st, id, mine.name]))?;
        st
    } else {
        let verdict = s(&p, "verdict").unwrap_or("issue");
        let file = s(&p, "file").ok_or_else(|| CmdError::bad_params("file is required for a finding"))?;
        let line = p.get("line").and_then(Value::as_i64).ok_or_else(|| CmdError::bad_params("line is required for a finding"))?;
        let sev = s(&p, "severity");
        if verdict == "issue" && (sev.is_none() || s(&p, "finding").is_none()) {
            return Err(CmdError::bad_params("an issue needs severity (P0..P3) and finding; to say a spot is fine use verdict \"ok\""));
        }
        let file = norm_file(&r.path, file);
        core.store.with_conn(|c| {
            c.execute(
                "INSERT INTO review_findings(review_id, reviewer, severity, file, line, finding, evidence, verdict, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![id, mine.name, if verdict == "ok" { None } else { sev }, file, line, s(&p, "finding"), s(&p, "evidence"), verdict, orkestra_core::now_rfc3339()],
            )?;
            c.execute("UPDATE review_reviewers SET state = 'found' WHERE review_id = ?1 AND name = ?2", params![id, mine.name])
        })?;
        "found"
    };
    core.signal("review.changed", json!({ "review_id": id, "change": "finding" }));
    finish_if_done(core, d, id);
    let r = load_review(core, id)?;
    Ok(json!({ "review": review_json(&r, &reviewers_of(core, id)?, true), "reviewer": { "name": mine.name, "state": state } }))
}

fn show(ctx: &Ctx, p: Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let id = s(&p, "review_id").ok_or_else(|| CmdError::bad_params("review_id is required"))?;
    let r = load_review(core, id)?;
    let reviewers = reviewers_of(core, id)?;
    let findings = findings_of(core, id)?;
    let groups = groups_of(&findings);
    let mut prefill = serde_json::Map::new();
    for g in groups.iter().filter(|g| g.divergent) {
        prefill.insert(g.group_id.clone(), prefill_of(core, &r, &reviewers, &findings, g));
    }
    Ok(json!({
        "review": review_json(&r, &reviewers, ctx.actor.is_agent()),
        "counts": counts_of(&groups),
        "groups": groups.iter().map(|g| group_json(g, &findings)).collect::<Vec<_>>(),
        "divergent": groups.iter().filter(|g| g.divergent).map(|g| g.group_id.clone()).collect::<Vec<_>>(),
        "reviewers": reviewers.iter().map(reviewer_json).collect::<Vec<_>>(),
        "parts": r.parts,
        "debate_prefill": prefill,
    }))
}

fn list(ctx: &Ctx) -> Result<Value, CmdError> {
    let core = &ctx.core;
    ensure(core)?;
    let ids: Vec<String> = core.store.with_conn(|c| {
        let mut st = c.prepare("SELECT review_id FROM reviews ORDER BY created_at DESC, rowid DESC")?;
        let it = st.query_map([], |r| r.get(0))?;
        it.collect::<rusqlite::Result<Vec<String>>>()
    })?;
    let mut out = Vec::new();
    for id in ids {
        let r = load_review(core, &id)?;
        let reviewers = reviewers_of(core, &id)?;
        let groups = groups_of(&findings_of(core, &id)?);
        let mut card = review_json(&r, &reviewers, ctx.actor.is_agent());
        card["counts"] = counts_of(&groups);
        out.push(card);
    }
    Ok(json!({ "reviews": out }))
}

fn stop(ctx: &Ctx, d: &Arc<Daemon>, p: Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let id = s(&p, "review_id").ok_or_else(|| CmdError::bad_params("review_id is required"))?;
    let r = load_review(core, id)?;
    if r.state != "running" {
        return Err(CmdError::conflict(format!("review {id} is already {}; nothing to stop", r.state)));
    }
    let list = reviewers_of(core, id)?;
    // State first: an exit event that comes later changes nothing.
    core.store.with_conn(|c| {
        c.execute(
            "UPDATE review_reviewers SET done = 1, state = CASE WHEN state = 'running' THEN 'no_answer' ELSE state END WHERE review_id = ?1",
            params![id],
        )?;
        c.execute("UPDATE reviews SET state = 'stopped', ended_at = ?1 WHERE review_id = ?2", params![orkestra_core::now_rfc3339(), id])
    })?;
    core.signal("review.changed", json!({ "review_id": id, "change": "stopped" }));
    let tids: Vec<TerminalId> = list.iter().map(|x| x.terminal_id).collect();
    if ctx.actor.is_agent() {
        // The caller may be one of the reviewers: it gets its answer first.
        let (c, dd) = (core.clone(), d.clone());
        std::thread::spawn(move || {
            std::thread::sleep(CLOSE_DELAY);
            close_terminals(&c, &dd, &tids);
        });
    } else {
        close_terminals(core, d, &tids);
    }
    let r = load_review(core, id)?;
    Ok(json!({ "review": review_json(&r, &reviewers_of(core, id)?, ctx.actor.is_agent()) }))
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.sync_handler("review.start", move |ctx, p| start(ctx, &dd, p));
    let dd = d.clone();
    b.sync_handler("review.finding", move |ctx, p| finding(ctx, &dd, p));
    b.sync_handler("review.show", |ctx, p| show(ctx, p));
    b.sync_handler("review.list", |ctx, _p| list(ctx));
    let dd = d.clone();
    b.sync_handler("review.stop", move |ctx, p| stop(ctx, &dd, p));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(id: i64, who: &str, sev: Option<&str>, file: &str, line: i64, verdict: &str) -> Finding {
        Finding { id, reviewer: who.into(), severity: sev.map(str::to_string), file: file.into(), line, finding: Some("x".into()), evidence: None, verdict: verdict.into() }
    }

    #[test]
    fn split_is_even_and_bounded() {
        let r = split_parts(10, 4);
        assert_eq!(r.iter().map(|x| x.len()).collect::<Vec<_>>(), vec![3, 3, 2, 2]);
        assert_eq!(split_parts(2, 4).len(), 2);
        assert_eq!(split_parts(5, 1).len(), 1);
    }

    #[test]
    fn merge_boundary_three_joins_four_does_not() {
        let join = groups_of(&[f(1, "a", Some("P2"), "x.rs", 10, "issue"), f(2, "b", Some("P2"), "x.rs", 13, "issue")]);
        assert_eq!(join.len(), 1);
        let apart = groups_of(&[f(1, "a", Some("P2"), "x.rs", 10, "issue"), f(2, "b", Some("P2"), "x.rs", 14, "issue")]);
        assert_eq!(apart.len(), 2);
        let back = groups_of(&[f(1, "a", Some("P2"), "x.rs", 13, "issue"), f(2, "b", Some("P2"), "x.rs", 10, "issue")]);
        assert_eq!(back.len(), 1);
        let back4 = groups_of(&[f(1, "a", Some("P2"), "x.rs", 14, "issue"), f(2, "b", Some("P2"), "x.rs", 10, "issue")]);
        assert_eq!(back4.len(), 2);
    }

    #[test]
    fn divergence_rules() {
        // Severity gap 2 → divergent; gap 1 → not.
        assert!(groups_of(&[f(1, "a", Some("P0"), "x", 1, "issue"), f(2, "b", Some("P2"), "x", 1, "issue")])[0].divergent);
        assert!(!groups_of(&[f(1, "a", Some("P1"), "x", 1, "issue"), f(2, "b", Some("P2"), "x", 1, "issue")])[0].divergent);
        // ok against issue → divergent; ok against ok → not; the same reviewer alone → not.
        assert!(groups_of(&[f(1, "a", None, "x", 1, "ok"), f(2, "b", Some("P3"), "x", 2, "issue")])[0].divergent);
        assert!(!groups_of(&[f(1, "a", None, "x", 1, "ok"), f(2, "b", None, "x", 2, "ok")])[0].divergent);
        assert!(!groups_of(&[f(1, "a", Some("P0"), "x", 1, "issue"), f(2, "a", Some("P3"), "x", 1, "issue")])[0].divergent);
    }
}
