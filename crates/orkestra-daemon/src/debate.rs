//! Adım 5a (MIMARI §13.2): debate. Handlers of registry/commands/debate.toml.
//!
//! Phases: `opinion` (independent first opinion) → `rebuttal` (one per round) → `decision` →
//! `done` (or `stopped`). A phase ends when every member answered or its time is up (phase
//! time = timeout / (1 + rounds)). The only timer is one sleeping tokio task per debate,
//! started when the debate opens (no polling).
//!
//! Karar 6 (phase 1 invisibility) is enforced here: every answer goes through `debate_json`,
//! which shows an agent only its own opinion in phase 1 and never the debate folder; opinion
//! files are written when phase 2 opens; `peek_blocked` stops a member from reading a fellow
//! member's terminal; `room.post` refuses a member in phase 1 (room.rs).

use crate::commands::{self, AgentLaunch, Daemon, MemberRun};
use crate::room::{self, NewMember};
use orkestra_core::{Actor, CmdError, Core, CoreBuilder};
use orkestra_pty::TerminalId;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS debates (
    debate_id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL,
    question TEXT NOT NULL,
    context TEXT NOT NULL,
    phase TEXT NOT NULL,
    round INTEGER NOT NULL,
    rounds INTEGER NOT NULL,
    decider TEXT NOT NULL,
    timeout_minutes INTEGER NOT NULL,
    phase_ms INTEGER NOT NULL,
    started_at TEXT NOT NULL,
    deadline_ms INTEGER NOT NULL,
    phase_deadline_ms INTEGER,
    folder TEXT NOT NULL,
    decision TEXT,
    decision_file TEXT,
    started_by TEXT NOT NULL,
    note TEXT,
    ended_at TEXT
);
CREATE TABLE IF NOT EXISTS debate_members (
    debate_id TEXT NOT NULL,
    name TEXT NOT NULL,
    program TEXT NOT NULL,
    model TEXT,
    effort TEXT,
    tier TEXT,
    terminal_id INTEGER,
    started_at TEXT,
    state TEXT NOT NULL,
    PRIMARY KEY (debate_id, name)
);
CREATE TABLE IF NOT EXISTS debate_opinions (
    debate_id TEXT NOT NULL,
    member TEXT NOT NULL,
    proposal TEXT,
    rationale TEXT,
    simplest_path TEXT,
    risk TEXT,
    missing INTEGER NOT NULL DEFAULT 0,
    at TEXT NOT NULL,
    PRIMARY KEY (debate_id, member)
);
CREATE TABLE IF NOT EXISTS debate_rebuttals (
    debate_id TEXT NOT NULL,
    member TEXT NOT NULL,
    round INTEGER NOT NULL,
    responses TEXT NOT NULL,
    own TEXT NOT NULL,
    change_note TEXT,
    at TEXT NOT NULL,
    PRIMARY KEY (debate_id, member, round)
);
";

/// Test-only switch (rapor: sapma): when `ORKESTRA_TEST_DEBATE_SECONDS` is set to N, one
/// minute of `timeout_minutes` lasts N seconds, so a test can let a phase time out quickly.
/// Unset (always outside tests) a minute is 60 s.
fn minute_ms() -> i64 {
    std::env::var("ORKESTRA_TEST_DEBATE_SECONDS").ok().and_then(|v| v.trim().parse::<i64>().ok()).filter(|n| *n > 0).map(|n| n * 1000).unwrap_or(60_000)
}

/// Phase changes are compared and set under this lock (the last opinion and the timer cannot
/// both advance a phase).
static PHASE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug)]
struct Deb {
    id: String,
    room_id: String,
    question: String,
    context: Vec<String>,
    phase: String,
    round: i64,
    rounds: i64,
    decider: String,
    timeout_minutes: i64,
    phase_ms: i64,
    started_at: String,
    deadline_ms: i64,
    phase_deadline_ms: Option<i64>,
    folder: String,
    decision: Option<String>,
    decision_file: Option<String>,
    started_by: String,
    note: Option<String>,
}

#[derive(Clone, Debug)]
struct Mem {
    name: String,
    program: String,
    model: Option<String>,
    effort: Option<String>,
    terminal_id: Option<TerminalId>,
    started_at: Option<String>,
    state: String,
}

#[derive(Clone, Debug)]
struct Opinion {
    member: String,
    proposal: String,
    rationale: String,
    simplest_path: String,
    risk: String,
    missing: bool,
    at: String,
}

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn slash(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

const DEB_COLS: &str = "debate_id, room_id, question, context, phase, round, rounds, decider, timeout_minutes, phase_ms, started_at, deadline_ms, phase_deadline_ms, folder, decision, decision_file, started_by, note";

fn deb_row(r: &rusqlite::Row) -> rusqlite::Result<Deb> {
    let ctx: String = r.get(3)?;
    Ok(Deb {
        id: r.get(0)?,
        room_id: r.get(1)?,
        question: r.get(2)?,
        context: serde_json::from_str(&ctx).unwrap_or_default(),
        phase: r.get(4)?,
        round: r.get(5)?,
        rounds: r.get(6)?,
        decider: r.get(7)?,
        timeout_minutes: r.get(8)?,
        phase_ms: r.get(9)?,
        started_at: r.get(10)?,
        deadline_ms: r.get(11)?,
        phase_deadline_ms: r.get(12)?,
        folder: r.get(13)?,
        decision: r.get(14)?,
        decision_file: r.get(15)?,
        started_by: r.get(16)?,
        note: r.get(17)?,
    })
}

fn load(core: &Core, id: &str) -> Option<Deb> {
    core.store
        .with_conn(|c| c.query_row(&format!("SELECT {DEB_COLS} FROM debates WHERE debate_id = ?1"), params![id], deb_row).optional())
        .ok()
        .flatten()
}

fn find(core: &Core, id: &str) -> Result<Deb, CmdError> {
    load(core, id).ok_or_else(|| CmdError::not_found(format!("debate {id} not found (debate.list)")))
}

fn mems(core: &Core, id: &str) -> Vec<Mem> {
    core.store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT name, program, model, effort, terminal_id, started_at, state FROM debate_members WHERE debate_id = ?1 ORDER BY rowid")?;
            let rows = st.query_map(params![id], |r| {
                Ok(Mem { name: r.get(0)?, program: r.get(1)?, model: r.get(2)?, effort: r.get(3)?, terminal_id: r.get(4)?, started_at: r.get(5)?, state: r.get(6)? })
            })?;
            rows.collect()
        })
        .unwrap_or_default()
}

fn opinions(core: &Core, id: &str) -> Vec<Opinion> {
    core.store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT member, proposal, rationale, simplest_path, risk, missing, at FROM debate_opinions WHERE debate_id = ?1 ORDER BY rowid")?;
            let rows = st.query_map(params![id], |r| {
                Ok(Opinion {
                    member: r.get(0)?,
                    proposal: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    rationale: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    simplest_path: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    risk: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    missing: r.get::<_, i64>(5)? != 0,
                    at: r.get(6)?,
                })
            })?;
            rows.collect()
        })
        .unwrap_or_default()
}

/// (member, round, responses, own, change_note, at)
type RebRow = (String, i64, String, String, Option<String>, String);

fn rebuttals(core: &Core, id: &str) -> Vec<RebRow> {
    core.store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT member, round, responses, own, change_note, at FROM debate_rebuttals WHERE debate_id = ?1 ORDER BY round, rowid")?;
            let rows = st.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?;
            rows.collect()
        })
        .unwrap_or_default()
}

fn objections(core: &Core, id: &str) -> usize {
    rebuttals(core, id)
        .iter()
        .map(|(_, _, resp, ..)| serde_json::from_str::<Vec<Value>>(resp).unwrap_or_default().iter().filter(|r| r["stance"] == "object").count())
        .sum()
}

/// Phase of a debate (room.rs uses it), or None.
pub(crate) fn phase_of(core: &Core, id: &str) -> Option<String> {
    core.store.with_conn(|c| c.query_row("SELECT phase FROM debates WHERE debate_id = ?1", params![id], |r| r.get(0)).optional()).ok().flatten()
}

fn is_active(phase: &str) -> bool {
    matches!(phase, "opinion" | "rebuttal")
}

fn running(d: &Daemon, tid: Option<TerminalId>) -> bool {
    tid.is_some_and(|t| d.pty.get(t).is_ok_and(|i| i.running))
}

/// The member of debate `id` whose terminal is the caller's own terminal.
fn caller_member(core: &Core, id: &str, actor: &Actor) -> Option<String> {
    let t = actor.terminal()?;
    core.store
        .with_conn(|c| c.query_row("SELECT name FROM debate_members WHERE debate_id = ?1 AND terminal_id = ?2", params![id, t], |r| r.get(0)).optional())
        .ok()
        .flatten()
}

fn is_person(actor: &Actor) -> bool {
    actor.is_person() || actor.as_str() == "system:core"
}

/// The debate as `actor` may see it (karar 6): in phase 1 an agent sees only its own opinion
/// (a non-member agent sees none); the debate folder goes only to the user and a device with
/// full rights. Every debate answer goes through here.
fn debate_json(core: &Core, d: &Daemon, deb: &Deb, actor: &Actor) -> Value {
    let person = is_person(actor);
    let me = caller_member(core, &deb.id, actor);
    let phase1 = deb.phase == "opinion";
    let ops = opinions(core, &deb.id);
    let members: Vec<Value> = mems(core, &deb.id)
        .into_iter()
        .map(|m| {
            let op = ops.iter().find(|o| o.member == m.name);
            let state = if m.state == "running" && !running(d, m.terminal_id) { "exited".to_string() } else { m.state.clone() };
            json!({
                "name": m.name, "program": m.program, "model": m.model, "effort": m.effort,
                "terminal_id": m.terminal_id, "started_at": m.started_at, "state": state,
                "opinion": match op { Some(o) if o.missing => "none", Some(_) => "given", None => "pending" },
            })
        })
        .collect();
    let missing_text = core.text("debate.missing");
    let visible: Vec<Value> = ops
        .iter()
        .filter(|o| person || !phase1 || me.as_deref() == Some(o.member.as_str()))
        .map(|o| {
            if o.missing {
                json!({ "member": o.member, "missing": true, "opinion": "none", "text": missing_text, "at": o.at })
            } else {
                json!({ "member": o.member, "proposal": o.proposal, "rationale": o.rationale, "simplest_path": o.simplest_path, "risk": o.risk, "at": o.at })
            }
        })
        .collect();
    let rebs: Vec<Value> = if phase1 && !person {
        vec![]
    } else {
        rebuttals(core, &deb.id)
            .into_iter()
            .map(|(member, round, resp, own, note, at)| {
                json!({ "member": member, "round": round, "responses": serde_json::from_str::<Value>(&resp).unwrap_or(json!([])), "own": own, "change_note": note, "at": at })
            })
            .collect()
    };
    let phase_deadline = deb.phase_deadline_ms.filter(|_| is_active(&deb.phase)).map(|ms| orkestra_core::rfc3339(ms as u64));
    json!({
        "debate_id": deb.id, "room_id": deb.room_id, "question": deb.question, "context_files": deb.context,
        "phase": deb.phase, "round": deb.round, "rounds": deb.rounds, "decider": deb.decider,
        "deadline_at": orkestra_core::rfc3339(deb.deadline_ms as u64), "phase_deadline_at": phase_deadline,
        "timeout_minutes": deb.timeout_minutes, "started_at": deb.started_at, "started_by": deb.started_by,
        "folder": if person { json!(deb.folder) } else { Value::Null },
        "members": members, "opinions": visible, "rebuttals": rebs, "objections": objections(core, &deb.id),
        "decision": deb.decision.as_deref().and_then(|t| serde_json::from_str::<Value>(t).ok()),
        // The decision file lies in the debate folder: only the user sees its path here
        // (debate.decide returns it to the decider).
        "decision_file": if person { json!(deb.decision_file) } else { Value::Null }, "note": deb.note,
    })
}

/// Close the members' sessions (state `closed`, or `stopped` with `stopped`).
fn close_members(core: &Core, d: &Daemon, id: &str, state: &str) {
    for m in mems(core, id) {
        if m.state != "running" {
            continue;
        }
        let _ = core.store.with_conn(|c| c.execute("UPDATE debate_members SET state = ?1 WHERE debate_id = ?2 AND name = ?3", params![state, id, m.name]));
        if let Some(tid) = m.terminal_id {
            if d.pty.get(tid).is_ok() {
                let _ = d.pty.close(tid);
                commands::forget_terminal(core, d, tid);
                core.emit("terminal.closed", json!({ "terminal_id": tid }));
            }
        }
    }
}

fn changed(core: &Core, deb_id: &str, change: &str) {
    if let Some(deb) = load(core, deb_id) {
        core.emit("debate.changed", json!({ "debate_id": deb_id, "phase": deb.phase, "round": deb.round, "change": change }));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    Answered,
    Timeout,
}

/// Compare and advance the phase of debate `id` from (`phase`, `round`) when every member
/// answered (`Answered`) or the phase time is up (`Timeout`). The side effects (opinion files,
/// terminal announcements, closing members) run after the change. True when it advanced.
fn advance(core: &Arc<Core>, d: &Arc<Daemon>, id: &str, phase: &str, round: i64, why: Why) -> bool {
    let guard = PHASE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(deb) = load(core, id) else { return false };
    if deb.phase != phase || deb.round != round || !is_active(phase) {
        return false;
    }
    let now = orkestra_core::now_ms() as i64;
    let members = mems(core, id);
    let ops = opinions(core, id);
    let given: Vec<String> = ops.iter().filter(|o| !o.missing).map(|o| o.member.clone()).collect();
    match why {
        Why::Timeout => {
            if deb.phase_deadline_ms.is_some_and(|dl| now < dl) {
                return false;
            }
        }
        Why::Answered => {
            let alive = |m: &Mem| m.state == "running" && running(d, m.terminal_id);
            let done = if phase == "opinion" {
                members.iter().filter(|m| alive(m)).all(|m| ops.iter().any(|o| o.member == m.name))
            } else {
                let rebs = rebuttals(core, id);
                members
                    .iter()
                    .filter(|m| alive(m) && given.contains(&m.name))
                    .all(|m| rebs.iter().any(|(mm, r, ..)| mm == &m.name && *r == round))
            };
            if !done {
                return false;
            }
        }
    }
    // Next phase.
    let at = orkestra_core::now_rfc3339();
    let mut newly_missing = Vec::new();
    if phase == "opinion" {
        for m in &members {
            if !ops.iter().any(|o| o.member == m.name) {
                newly_missing.push(m.name.clone());
            }
        }
    }
    let (next, next_round) = if given.len() >= 2 && now < deb.deadline_ms && (phase == "opinion" || round < deb.rounds) {
        ("rebuttal", if phase == "opinion" { 1 } else { round + 1 })
    } else {
        ("decision", round)
    };
    let next_deadline = (next == "rebuttal").then(|| (now + deb.phase_ms).min(deb.deadline_ms));
    let ok = core
        .store
        .with_conn(|c| {
            let tx = c.transaction()?;
            for m in &newly_missing {
                tx.execute("INSERT OR IGNORE INTO debate_opinions(debate_id, member, missing, at) VALUES (?1, ?2, 1, ?3)", params![id, m, at])?;
            }
            let n = tx.execute(
                "UPDATE debates SET phase = ?1, round = ?2, phase_deadline_ms = ?3 WHERE debate_id = ?4 AND phase = ?5 AND round = ?6",
                params![next, next_round, next_deadline, id, phase, round],
            )?;
            tx.commit()?;
            Ok(n == 1)
        })
        .unwrap_or(false);
    drop(guard);
    if !ok {
        return false;
    }
    let deb = load(core, id).unwrap_or(deb);
    if phase == "opinion" {
        write_opinion_files(core, &deb);
    }
    if next == "rebuttal" {
        let line = core
            .text("debate.phase2_line")
            .replace("{debate_id}", id)
            .replace("{round}", &next_round.to_string())
            .replace("{rounds}", &deb.rounds.to_string())
            .replace("{room_id}", &deb.room_id);
        for m in mems(core, id) {
            if m.state == "running" {
                if let Some(t) = m.terminal_id {
                    room::write_line(core, d, t, &line);
                }
            }
        }
    } else {
        // Decision phase: the members' work is over (MIMARI §13.2); they close unless
        // debate.keep_members is on. The starter and Han (decider han) get one line.
        // The members close a moment later: the last member's own call (its rebuttal) gets
        // its answer before its terminal closes.
        if core.setting("debate.keep_members", None).as_bool() != Some(true) {
            let (c2, d2, id2) = (core.clone(), d.clone(), id.to_string());
            match tokio::runtime::Handle::try_current() {
                Ok(h) => {
                    h.spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                        let _ = tokio::task::spawn_blocking(move || close_members(&c2, &d2, &id2, "closed")).await;
                    });
                }
                Err(_) => close_members(core, d, id, "closed"),
            }
        }
        let line = core.text("debate.decision_line").replace("{debate_id}", id);
        let mut told: Vec<TerminalId> = Vec::new();
        let starter = deb.started_by.strip_prefix("agent:").and_then(|t| t.parse::<TerminalId>().ok());
        let han = (deb.decider == "han").then(|| crate::tree::han_terminal(core, d)).flatten();
        for t in [starter, han].into_iter().flatten() {
            if !told.contains(&t) && room::write_line(core, d, t, &line) {
                told.push(t);
            }
        }
    }
    changed(core, id, if why == Why::Timeout { "timeout" } else { "answered" });
    true
}

/// Opinion files (`gorus-<member>.md`) are written when phase 2 opens (karar 6: none on disk
/// in phase 1).
fn write_opinion_files(core: &Core, deb: &Deb) {
    let folder = PathBuf::from(&deb.folder);
    let _ = std::fs::create_dir_all(&folder);
    for o in opinions(core, &deb.id) {
        let body = if o.missing {
            format!("# {}\n\n{}\n", o.member, core.text("debate.missing"))
        } else {
            format!(
                "# {}\n\n## Öneri / Proposal\n\n{}\n\n## Gerekçe / Rationale\n\n{}\n\n## En basit yol / Simplest path\n\n{}\n\n## Risk\n\n{}\n",
                o.member, o.proposal, o.rationale, o.simplest_path, o.risk
            )
        };
        let _ = std::fs::write(folder.join(format!("gorus-{}.md", o.member)), body);
    }
}

/// The one timer of a debate: a tokio task that sleeps until the current phase's deadline,
/// then advances the phase if it did not change meanwhile. It ends with the active phases.
fn arm_timer(core: Arc<Core>, d: Arc<Daemon>, id: String) {
    let Ok(h) = tokio::runtime::Handle::try_current() else { return };
    h.spawn(async move {
        loop {
            let Some(deb) = load(&core, &id) else { break };
            let Some(deadline) = deb.phase_deadline_ms.filter(|_| is_active(&deb.phase)) else { break };
            let wait = deadline - orkestra_core::now_ms() as i64;
            if wait > 0 {
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_millis(wait as u64)) => {}
                    _ = d.shutdown_requested() => break,
                }
            }
            if d.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            let (c2, d2, id2) = (core.clone(), d.clone(), id.clone());
            let _ = tokio::task::spawn_blocking(move || advance(&c2, &d2, &id2, &deb.phase, deb.round, Why::Timeout)).await;
        }
    });
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 40 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Merge `debate.start` params over a review's prefill (`from_review`): a field given here wins.
fn merged_params(core: &Core, p: &Value) -> Result<Value, CmdError> {
    let Some(fr) = p.get("from_review") else { return Ok(p.clone()) };
    let review_id = fr.get("review_id").and_then(Value::as_str).unwrap_or("");
    let group_id = fr.get("group_id").and_then(Value::as_str).unwrap_or("");
    let mut base = crate::review::prefill(core, review_id, group_id)?;
    if !base.is_object() {
        base = json!({});
    }
    if let Some(obj) = p.as_object() {
        for (k, v) in obj {
            if k != "from_review" {
                base[k] = v.clone();
            }
        }
    }
    Ok(base)
}

struct Plan {
    name: String,
    program: String,
    model: Option<String>,
    effort: Option<String>,
    tier: Option<String>,
}

fn start(core: &Arc<Core>, d: &Arc<Daemon>, actor: &Actor, p: &Value) -> Result<Value, CmdError> {
    let p = merged_params(core, p)?;
    let question = s(&p, "question").map(str::trim).unwrap_or("").to_string();
    if question.is_empty() {
        return Err(CmdError::bad_params("question is required (or from_review)"));
    }
    let project_id = s(&p, "project_id").map(str::to_string);
    let scope = project_id.as_deref();
    let raw: Vec<Value> = p.get("members").and_then(Value::as_array).cloned().unwrap_or_default();
    if !(2..=8).contains(&raw.len()) {
        return Err(CmdError::bad_params(format!("a debate has 2 to 8 members; {} given", raw.len())));
    }
    let mut plans: Vec<Plan> = Vec::new();
    for m in &raw {
        let program = m.get("program").and_then(Value::as_str).filter(|x| !x.is_empty()).ok_or_else(|| CmdError::bad_params("every member needs a program"))?.to_string();
        let def = d.find_agent(&program).map_err(CmdError::not_found)?;
        if def.member.is_none() {
            return Err(CmdError::bad_params(format!("agent {program} has no [member] section in its definition; it cannot join a debate")));
        }
        let base = m.get("name").and_then(Value::as_str).filter(|x| !x.is_empty()).unwrap_or(&program).to_string();
        if !valid_name(&base) || base == room::USER {
            return Err(CmdError::bad_params(format!("member name {base} must be 1-40 letters, digits, - or _ (and not {})", room::USER)));
        }
        let mut name = base.clone();
        let mut k = 2;
        while plans.iter().any(|x| x.name == name) {
            name = format!("{base}-{k}");
            k += 1;
        }
        let get = |k: &str| m.get(k).and_then(Value::as_str).filter(|x| !x.is_empty());
        let (model, effort, tier) = commands::pick_model(core, &program, scope, get("tier"), get("model"), get("effort"))?;
        plans.push(Plan { name, program, model, effort, tier });
    }
    let rounds = p.get("rounds").and_then(Value::as_i64).unwrap_or_else(|| core.setting("debate.rounds", None).as_i64().unwrap_or(1)).clamp(1, 3);
    let timeout = p.get("timeout_minutes").and_then(Value::as_i64).unwrap_or_else(|| core.setting("debate.timeout_minutes", None).as_i64().unwrap_or(20)).clamp(2, 240);
    let han_runs = crate::tree::han_terminal(core, d).is_some();
    let decider = s(&p, "decider").map(str::to_string).unwrap_or_else(|| if han_runs { "han".into() } else { "user".into() });
    let mut context: Vec<String> = Vec::new();
    for f in p.get("context_files").and_then(Value::as_array).into_iter().flatten() {
        let f = f.as_str().unwrap_or("");
        if !Path::new(f).is_file() {
            return Err(CmdError::not_found(format!("context file {f} does not exist")));
        }
        context.push(f.replace('\\', "/"));
    }
    let debate_id = format!("d-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    // Working folder: given, else the project's, else the caller's terminal folder, else a
    // folder of its own. Never the debate folder or one of its parents (karar 6).
    let cwd: PathBuf = match (s(&p, "cwd"), &project_id) {
        (Some(c), _) => PathBuf::from(c),
        (None, Some(pid)) => {
            let path: Option<String> = core.store.with_conn(|c| c.query_row("SELECT path FROM projects WHERE project_id = ?1", params![pid], |r| r.get(0)).optional())?;
            PathBuf::from(path.ok_or_else(|| CmdError::not_found(format!("project {pid} not found (project.list)")))?)
        }
        (None, None) => match actor.terminal().and_then(|t| d.pty.get(t).ok()) {
            Some(i) => PathBuf::from(i.cwd),
            None => core.home.join("debate-work").join(&debate_id),
        },
    };
    std::fs::create_dir_all(&cwd).ok();
    if !cwd.is_dir() {
        return Err(CmdError::not_found(format!("folder {} does not exist", cwd.display())));
    }
    let folder = core.home.join("debates").join(&debate_id);
    let briefs = core.home.join("debate-briefs").join(&debate_id);
    let unit = minute_ms();
    let phase_ms = timeout * unit / (1 + rounds);
    let phase_minutes = format!("{:.1}", timeout as f64 / (1 + rounds) as f64);
    let context_text = if context.is_empty() { core.text("debate.no_context") } else { context.iter().map(|c| format!("- {c}")).collect::<Vec<_>>().join("\n") };

    // Karar 8: every member counts toward agents.max_running; checked under the launch lock,
    // before any record exists. Not enough room → no member opens.
    let _guard = d.launch_lock.lock().unwrap_or_else(|e| e.into_inner());
    let limit = core.setting("agents.max_running", None).as_u64().unwrap_or(4) as usize;
    let run = d.running_agents().len();
    if run + plans.len() > limit {
        let msg = core
            .text("debate.limit")
            .replace("{need}", &plans.len().to_string())
            .replace("{running}", &run.to_string())
            .replace("{limit}", &limit.to_string())
            .replace("{free}", &limit.saturating_sub(run).to_string());
        return Err(CmdError::new("limit_reached", msg));
    }
    std::fs::create_dir_all(&folder).map_err(|e| CmdError::internal(format!("cannot create {}: {e}", folder.display())))?;
    let now_ms = orkestra_core::now_ms() as i64;
    let started_at = orkestra_core::now_rfc3339();
    let room_id = room::create(core, &question.chars().take(60).collect::<String>(), "debate", actor.as_str(), Some(&debate_id), None, &[])?;
    core.store.with_conn(|c| {
        c.execute(
            &format!("INSERT INTO debates({DEB_COLS}) VALUES (?1, ?2, ?3, ?4, 'opinion', 0, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL, ?13, NULL)"),
            params![debate_id, room_id, question, serde_json::to_string(&context).unwrap_or_default(), rounds, decider, timeout, phase_ms, started_at, now_ms + timeout * unit, now_ms + phase_ms, slash(&folder), actor.as_str()],
        )
    })?;
    let names: Vec<String> = plans.iter().map(|x| x.name.clone()).collect();
    let mut opened: Vec<TerminalId> = Vec::new();
    let fail = |opened: &[TerminalId], e: CmdError| -> CmdError {
        for t in opened {
            let _ = d.pty.close(*t);
            commands::forget_terminal(core, d, *t);
        }
        let _ = core.store.with_conn(|c| {
            c.execute("DELETE FROM debate_members WHERE debate_id = ?1", params![debate_id])?;
            c.execute("DELETE FROM debates WHERE debate_id = ?1", params![debate_id])
        });
        room::remove(core, &room_id);
        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_dir_all(&briefs);
        e
    };
    for plan in &plans {
        let others: Vec<&str> = names.iter().filter(|n| **n != plan.name).map(String::as_str).collect();
        let dir = briefs.join(&plan.name);
        let brief = dir.join("gorev.md");
        let text = core
            .text("debate.brief")
            .replace("{member}", &plan.name)
            .replace("{debate_id}", &debate_id)
            .replace("{others}", &others.join(", "))
            .replace("{question}", &question)
            .replace("{context}", &context_text)
            .replace("{phase_minutes}", &phase_minutes);
        if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&brief, text)) {
            return Err(fail(&opened, CmdError::internal(format!("cannot write {}: {e}", brief.display()))));
        }
        let launched = commands::launch_agent(
            core,
            d,
            AgentLaunch {
                program: &plan.program,
                project_id: project_id.clone(),
                cwd: Some(cwd.clone()),
                model: plan.model.clone(),
                effort: plan.effort.clone(),
                tier: plan.tier.clone(),
                helper: None,
                member: Some(MemberRun { brief: slash(&brief), readonly: true, role: "member".into(), role_of: debate_id.clone(), watches: None }),
                session: None,
                resume: false,
                title: Some(format!("{} · {debate_id}", plan.name)),
                id: None,
                account: None,
                use_selected: true,
                plain: false,
                extra_args: Vec::new(),
            },
        );
        let launched = match launched {
            Ok(v) => v,
            Err(e) => return Err(fail(&opened, e)),
        };
        let Some(tid) = launched["terminal"]["id"].as_u64().map(|t| t as TerminalId) else {
            return Err(fail(&opened, CmdError::internal("member terminal has no id")));
        };
        opened.push(tid);
        let at = orkestra_core::now_rfc3339();
        let rec = core.store.with_conn(|c| {
            c.execute(
                "INSERT INTO debate_members(debate_id, name, program, model, effort, tier, terminal_id, started_at, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'running')",
                params![debate_id, plan.name, plan.program, launched["model"].as_str(), launched["effort"].as_str(), plan.tier, tid, at],
            )
        });
        if let Err(e) = rec {
            return Err(fail(&opened, e.into()));
        }
        if let Err(e) = room::add_member(core, &room_id, &NewMember { member: plan.name.clone(), terminal_id: Some(tid), program: Some(plan.program.clone()), role: "member".into() }) {
            return Err(fail(&opened, e));
        }
        crate::tree::note_opener(core, tid, actor.as_str());
    }
    drop(_guard);
    arm_timer(core.clone(), d.clone(), debate_id.clone());
    changed(core, &debate_id, "started");
    let deb = find(core, &debate_id)?;
    Ok(json!({ "debate": debate_json(core, d, &deb, actor) }))
}

fn decision_doc(deb: &Deb, p: &Value, decided_by: &str, at: &str) -> String {
    let list = |k: &str| p.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut md = format!("# Karar / Decision — {}\n\n", deb.id);
    md.push_str(&format!("Soru / Question: {}\n\nKarar veren / Decided by: {decided_by} · {at}\n\n", deb.question));
    md.push_str(&format!("## Karar / Decision\n\n{}\n\n", p["decision"].as_str().unwrap_or("")));
    md.push_str(&format!("## Gerekçe / Rationale\n\n{}\n\n", p["rationale"].as_str().unwrap_or("")));
    md.push_str("## Uzlaşılan maddeler / Agreed\n\n");
    for a in list("agreed") {
        md.push_str(&format!("- {}\n", a.as_str().unwrap_or("")));
    }
    md.push_str("\n## Ayrışan maddeler / Divergent\n\n");
    for dv in list("divergent") {
        md.push_str(&format!("- {}\n", dv["item"].as_str().unwrap_or("")));
        for pos in dv["positions"].as_array().into_iter().flatten() {
            md.push_str(&format!("  - {}: {}\n", pos["member"].as_str().unwrap_or(""), pos["says"].as_str().unwrap_or("")));
        }
    }
    md.push_str("\n## Benimsenmeyen görüşler / Rejected\n\n");
    for r in list("rejected") {
        md.push_str(&format!("- {}: {}\n", r["member"].as_str().unwrap_or(""), r["reason"].as_str().unwrap_or("")));
    }
    md
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.sync_handler("debate.start", move |ctx, p| start(&ctx.core, &dd, &ctx.actor, &p));

    let dd = d.clone();
    b.sync_handler("debate.opinion", move |ctx, p| {
        let core = &ctx.core;
        let deb = find(core, s(&p, "debate_id").unwrap_or(""))?;
        let me = caller_member(core, &deb.id, &ctx.actor)
            .ok_or_else(|| CmdError::new("denied", format!("only a member of debate {} gives an opinion; the core found no member terminal for this call", deb.id)))?;
        if deb.phase != "opinion" {
            return Err(CmdError::new("phase_closed", format!("debate {} is in phase {}; an opinion is taken only in phase 1 (opinion)", deb.id, deb.phase)));
        }
        if p.get("simplest_path").and_then(Value::as_str).unwrap_or("").trim().is_empty() {
            return Err(CmdError::bad_params("simplest_path is empty: write the simplest solution that does the job and why it is enough or not (İ1-10)"));
        }
        let field = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let n = core.store.with_conn(|c| {
            c.execute(
                "INSERT OR IGNORE INTO debate_opinions(debate_id, member, proposal, rationale, simplest_path, risk, missing, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
                params![deb.id, me, field("proposal"), field("rationale"), field("simplest_path"), field("risk"), orkestra_core::now_rfc3339()],
            )
        })?;
        if n == 0 {
            return Err(CmdError::conflict(format!("you gave your opinion in debate {} already; one opinion per member", deb.id)));
        }
        changed(core, &deb.id, "opinion");
        advance(&ctx.core, &dd, &deb.id, "opinion", deb.round, Why::Answered);
        let deb = find(core, &deb.id)?;
        Ok(json!({ "debate": debate_json(core, &dd, &deb, &ctx.actor) }))
    });

    let dd = d.clone();
    b.sync_handler("debate.rebuttal", move |ctx, p| {
        let core = &ctx.core;
        let deb = find(core, s(&p, "debate_id").unwrap_or(""))?;
        let me = caller_member(core, &deb.id, &ctx.actor)
            .ok_or_else(|| CmdError::new("denied", format!("only a member of debate {} writes a rebuttal; the core found no member terminal for this call", deb.id)))?;
        if deb.phase != "rebuttal" {
            return Err(CmdError::new("phase_closed", format!("debate {} is in phase {}; a rebuttal is taken only in phase 2 (rebuttal)", deb.id, deb.phase)));
        }
        let ops = opinions(core, &deb.id);
        if !ops.iter().any(|o| o.member == me && !o.missing) {
            return Err(CmdError::conflict(format!("you gave no opinion in debate {}; only members with an opinion write a rebuttal", deb.id)));
        }
        let mut expected: Vec<String> = ops.iter().filter(|o| !o.missing && o.member != me).map(|o| o.member.clone()).collect();
        expected.sort();
        let responses: Vec<Value> = p.get("responses").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut got: Vec<String> = responses.iter().map(|r| r["member"].as_str().unwrap_or("").to_string()).collect();
        got.sort();
        if got != expected {
            return Err(CmdError::bad_params(format!(
                "responses must answer every other opinion exactly once: expected members [{}], got [{}]",
                expected.join(", "),
                got.join(", ")
            )));
        }
        if let Some(r) = responses.iter().find(|r| r["reason"].as_str().unwrap_or("").trim().is_empty()) {
            return Err(CmdError::bad_params(format!("the answer to {} has an empty reason", r["member"].as_str().unwrap_or(""))));
        }
        let n = core.store.with_conn(|c| {
            c.execute(
                "INSERT OR IGNORE INTO debate_rebuttals(debate_id, member, round, responses, own, change_note, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![deb.id, me, deb.round, Value::Array(responses.clone()).to_string(), s(&p, "own").unwrap_or("keep"), s(&p, "change_note"), orkestra_core::now_rfc3339()],
            )
        })?;
        if n == 0 {
            return Err(CmdError::conflict(format!("you wrote your rebuttal for round {} already", deb.round)));
        }
        changed(core, &deb.id, "rebuttal");
        advance(&ctx.core, &dd, &deb.id, "rebuttal", deb.round, Why::Answered);
        let deb = find(core, &deb.id)?;
        Ok(json!({ "debate": debate_json(core, &dd, &deb, &ctx.actor) }))
    });

    let dd = d.clone();
    b.sync_handler("debate.decide", move |ctx, p| {
        let core = &ctx.core;
        let deb = find(core, s(&p, "debate_id").unwrap_or(""))?;
        let han = crate::tree::han_terminal(core, &dd);
        let allowed = is_person(&ctx.actor) || (deb.decider == "han" && ctx.actor.terminal().is_some() && ctx.actor.terminal() == han);
        if !allowed {
            let who = if deb.decider == "han" { "Han or the user" } else { "the user" };
            return Err(CmdError::new("denied", format!("debate {} is decided by {who} (decider {}); this caller cannot decide", deb.id, deb.decider)));
        }
        if deb.phase != "decision" {
            return Err(CmdError::new("phase_closed", format!("debate {} is in phase {}; the decision is written only in the decision phase", deb.id, deb.phase)));
        }
        // Karar 7: a decision document cannot hide a disagreement.
        let objections = objections(core, &deb.id);
        let divergent = p.get("divergent").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
        if objections > 0 && divergent == 0 {
            return Err(CmdError::new(
                "divergence_required",
                format!("debate {} has {objections} recorded objection(s); list the divergent items (divergent: item and who said what) before the decision is written", deb.id),
            ));
        }
        let at = orkestra_core::now_rfc3339();
        let file = PathBuf::from(&deb.folder).join("karar.md");
        std::fs::create_dir_all(&deb.folder).and_then(|_| std::fs::write(&file, decision_doc(&deb, &p, ctx.actor.as_str(), &at))).map_err(|e| CmdError::internal(format!("cannot write {}: {e}", file.display())))?;
        let decision = json!({
            "decision": p["decision"], "rationale": p["rationale"],
            "agreed": p.get("agreed").cloned().unwrap_or(json!([])), "divergent": p.get("divergent").cloned().unwrap_or(json!([])),
            "rejected": p.get("rejected").cloned().unwrap_or(json!([])), "decided_by": ctx.actor.as_str(), "at": at,
        });
        let file_s = slash(&file);
        let n = core.store.with_conn(|c| {
            c.execute(
                "UPDATE debates SET phase = 'done', decision = ?1, decision_file = ?2, ended_at = ?3 WHERE debate_id = ?4 AND phase = 'decision'",
                params![decision.to_string(), file_s, at, deb.id],
            )
        })?;
        if n == 0 {
            return Err(CmdError::conflict(format!("debate {} changed meanwhile (debate.show)", deb.id)));
        }
        if core.setting("debate.keep_members", None).as_bool() != Some(true) {
            close_members(core, &dd, &deb.id, "closed");
        }
        room::close(core, &deb.room_id);
        changed(core, &deb.id, "decided");
        let deb = find(core, &deb.id)?;
        Ok(json!({ "debate": debate_json(core, &dd, &deb, &ctx.actor), "file": file_s }))
    });

    let dd = d.clone();
    b.sync_handler("debate.show", move |ctx, p| {
        let deb = find(&ctx.core, s(&p, "debate_id").unwrap_or(""))?;
        Ok(json!({ "debate": debate_json(&ctx.core, &dd, &deb, &ctx.actor) }))
    });

    let dd = d.clone();
    b.sync_handler("debate.list", move |ctx, p| {
        let core = &ctx.core;
        let all = p.get("include_done").and_then(Value::as_bool) == Some(true);
        let list: Vec<Deb> = core.store.with_conn(|c| {
            let mut st = c.prepare(&format!("SELECT {DEB_COLS} FROM debates WHERE (?1 OR phase IN ('opinion', 'rebuttal', 'decision')) ORDER BY started_at"))?;
            let rows = st.query_map(params![all], deb_row)?;
            rows.collect()
        })?;
        Ok(json!({ "debates": list.iter().map(|deb| debate_json(core, &dd, deb, &ctx.actor)).collect::<Vec<_>>() }))
    });

    let dd = d.clone();
    b.sync_handler("debate.stop", move |ctx, p| {
        let core = &ctx.core;
        let deb = find(core, s(&p, "debate_id").unwrap_or(""))?;
        let han = crate::tree::han_terminal(core, &dd);
        let allowed = is_person(&ctx.actor) || ctx.actor.as_str() == deb.started_by || (ctx.actor.terminal().is_some() && ctx.actor.terminal() == han);
        if !allowed || caller_member(core, &deb.id, &ctx.actor).is_some() {
            return Err(CmdError::new("denied", format!("debate {} is stopped by the user, the session that started it or Han; a member cannot stop it", deb.id)));
        }
        if !matches!(deb.phase.as_str(), "opinion" | "rebuttal" | "decision") {
            return Err(CmdError::conflict(format!("debate {} is already {}", deb.id, deb.phase)));
        }
        let _guard = PHASE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        core.store.with_conn(|c| {
            c.execute(
                "UPDATE debates SET phase = 'stopped', note = ?1, ended_at = ?2 WHERE debate_id = ?3",
                params![format!("stopped by {}", ctx.actor.as_str()), orkestra_core::now_rfc3339(), deb.id],
            )
        })?;
        drop(_guard);
        close_members(core, &dd, &deb.id, "stopped");
        room::close(core, &deb.room_id);
        changed(core, &deb.id, "stopped");
        let deb = find(core, &deb.id)?;
        Ok(json!({ "debate": debate_json(core, &dd, &deb, &ctx.actor) }))
    });
}

/// At core start, before terminals are restored: debates in phase 1 or 2 become `stopped`
/// (note `core_stopped`); their members' terminals are not reopened (karar 1). A debate in the
/// decision phase has no running session and stays decidable.
pub fn settle_on_start(core: &Core, d: &Daemon) {
    room::ensure_tables(core);
    let _ = core.store.with_conn(|c| c.execute_batch(TABLES));
    let now = orkestra_core::now_rfc3339();
    let _ = core.store.with_conn(|c| {
        let ids: Vec<(String, String)> = {
            let mut st = c.prepare("SELECT debate_id, room_id FROM debates WHERE phase IN ('opinion', 'rebuttal')")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (id, room_id) in ids {
            c.execute("UPDATE debates SET phase = 'stopped', note = 'core_stopped', ended_at = ?1 WHERE debate_id = ?2", params![now, id])?;
            c.execute("UPDATE rooms SET state = 'closed', closed_at = ?1 WHERE room_id = ?2", params![now, room_id])?;
        }
        c.execute("UPDATE debate_members SET state = 'stopped' WHERE state = 'running'", [])
    });
    let max: Option<i64> = core.store.with_conn(|c| c.query_row("SELECT MAX(terminal_id) FROM debate_members", [], |r| r.get(0))).ok().flatten();
    if let Some(m) = max {
        d.set_min_next_id(m as TerminalId + 1);
    }
}

/// The member terminal of an active debate whose phase is `opinion`, with its debate id.
fn phase1_member(core: &Core, tid: TerminalId) -> Option<String> {
    core.store
        .with_conn(|c| {
            c.query_row(
                "SELECT m.debate_id FROM debate_members m JOIN debates d ON d.debate_id = m.debate_id WHERE m.terminal_id = ?1 AND d.phase = 'opinion'",
                params![tid],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten()
}

/// Adım 5a, karar 6: why `actor` may not read or stream terminal `target` now (a debate
/// member looking at a fellow member's terminal in phase 1), or None. Called by
/// terminal.read and terminal.attach (commands.rs). The caller's terminal is followed up its
/// agent lineage and opener (at most 8 steps), so a terminal or agent a member opened is
/// treated as that member.
pub fn peek_blocked(core: &Core, d: &Daemon, actor: &Actor, target: TerminalId) -> Option<String> {
    let mut t = actor.terminal()?;
    let debate = phase1_member(core, target)?;
    for _ in 0..8 {
        if t == target {
            return None;
        }
        let same: bool = core
            .store
            .with_conn(|c| c.query_row("SELECT COUNT(*) FROM debate_members WHERE debate_id = ?1 AND terminal_id = ?2", params![debate, t], |r| r.get::<_, i64>(0)))
            .map(|n| n > 0)
            .unwrap_or(false);
        if same {
            return Some(format!(
                "debate {debate} is in phase 1 (independent first opinion): a member cannot read another member's terminal until phase 2 opens"
            ));
        }
        let up = d.meta_of(t).lineage.map(|l| l.by).or_else(|| {
            core.store.with_conn(|c| c.query_row("SELECT opened_by FROM terminals WHERE terminal_id = ?1", params![t], |r| r.get::<_, Option<String>>(0)).optional()).ok().flatten().flatten()
        });
        match up.as_deref().and_then(|a| a.strip_prefix("agent:").or_else(|| a.strip_prefix("advisor:"))).and_then(|x| x.parse::<TerminalId>().ok()) {
            Some(next) if next != t => t = next,
            _ => return None,
        }
    }
    None
}
