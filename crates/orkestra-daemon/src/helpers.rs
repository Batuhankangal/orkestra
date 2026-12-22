//! Helper sessions (`helper.*`) and quota reports (`usage.report`) — yapım sırası adım 2.
//!
//! A helper is an agent terminal opened with a task file. It runs one task and exits; its card
//! (SQLite table `helpers`) stays listed after the exit and shows done or error from the exit
//! code. The chief is the agent terminal whose process tree called `helper.start` (the core
//! finds it, MIMARI §5); the helper has its own process tree, so it keeps running when the
//! chief closes (MIMARI §7).

use crate::commands::{self, AgentLaunch, Daemon, HelperRun};
use crate::gitfs::slash;
use orkestra_core::{CmdError, Core, CoreBuilder, Ctx};
use orkestra_pty::TerminalId;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A quota report older than this is marked stale.
pub const STALE_AFTER_S: u64 = 600;

#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub helper_id: String,
    pub name: String,
    pub terminal_id: TerminalId,
    pub parent: Option<TerminalId>,
    pub started_by: String,
    pub program: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub tier: Option<String>,
    pub brief: String,
    pub result: String,
    pub eta_min: Option<i64>,
    pub cwd: String,
    pub project_id: Option<String>,
    pub state: String,
    pub exit_code: Option<i64>,
    pub result_source: Option<String>,
    pub note: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub permission_mode: Option<String>,
    /// Account (account.add) whose folder the helper got, if any.
    pub account: Option<String>,
    /// Handover (karar 6): the helper that took over this task, the one it came from, the
    /// first helper of the task, the target written as in handover.chain, the handover note.
    pub handed_over_to: Option<String>,
    pub handed_over_from: Option<String>,
    pub chain_root: Option<String>,
    pub target: Option<String>,
    pub handover_note: Option<String>,
}

const COLS: &str = "helper_id, name, terminal_id, parent_terminal_id, started_by, program, model, effort, tier, brief_path, result_path, eta_min, cwd, project_id, state, exit_code, result_source, note, started_at, ended_at, permission_mode, account, handed_over_to, handed_over_from, chain_root, target, handover_note";

fn row_of(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        helper_id: r.get(0)?,
        name: r.get(1)?,
        terminal_id: r.get(2)?,
        parent: r.get(3)?,
        started_by: r.get(4)?,
        program: r.get(5)?,
        model: r.get(6)?,
        effort: r.get(7)?,
        tier: r.get(8)?,
        brief: r.get(9)?,
        result: r.get(10)?,
        eta_min: r.get(11)?,
        cwd: r.get(12)?,
        project_id: r.get(13)?,
        state: r.get(14)?,
        exit_code: r.get(15)?,
        result_source: r.get(16)?,
        note: r.get(17)?,
        started_at: r.get(18)?,
        ended_at: r.get(19)?,
        permission_mode: r.get(20)?,
        account: r.get(21)?,
        handed_over_to: r.get(22)?,
        handed_over_from: r.get(23)?,
        chain_root: r.get(24)?,
        target: r.get(25)?,
        handover_note: r.get(26)?,
    })
}

pub(crate) fn rows(core: &Core, filter: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Row>, CmdError> {
    Ok(core.store.with_conn(|c| {
        let mut st = c.prepare(&format!("SELECT {COLS} FROM helpers {filter}"))?;
        let it = st.query_map(args, row_of)?;
        it.collect()
    })?)
}

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The helper named by `helper_id`, else the newest helper called `name`.
pub(crate) fn find(core: &Core, p: &Value) -> Result<Row, CmdError> {
    let found = match (s(p, "helper_id"), s(p, "name")) {
        (Some(id), _) => rows(core, "WHERE helper_id = ?1", &[&id])?.pop(),
        (None, Some(n)) => rows(core, "WHERE name = ?1 ORDER BY started_at DESC LIMIT 1", &[&n])?.pop(),
        (None, None) => return Err(CmdError::bad_params("helper_id or name is required")),
    };
    found.ok_or_else(|| CmdError::not_found("no such helper (helper.list)"))
}

pub(crate) fn ms_of(t: &str) -> u64 {
    orkestra_core::parse_rfc3339_utc(t).unwrap_or(0)
}

/// The state of a helper whose process ended by itself (Han kararı 6): `done` (exit code 0 and
/// the helper wrote its result file), `done_no_result` (exit code 0, no result file from the
/// helper) or `error`. `on_exit` and the card's live branch both use this one rule.
pub(crate) fn end_state(exit_code: Option<i64>, wrote_result: bool) -> &'static str {
    match exit_code {
        Some(0) if wrote_result => "done",
        Some(0) => "done_no_result",
        _ => "error",
    }
}

/// Name and id of another helper card, for the handover links.
fn link(core: &Core, id: &Option<String>) -> Value {
    let Some(id) = id else { return Value::Null };
    let name = rows(core, "WHERE helper_id = ?1", &[id]).ok().and_then(|mut v| v.pop()).map(|r| r.name);
    json!({ "helper_id": id, "name": name })
}

/// The card of a helper: stored facts plus the live state of its terminal.
pub(crate) fn card(core: &Core, d: &Daemon, r: &Row) -> Value {
    let live = d.pty.get(r.terminal_id).ok().map(|i| d.terminal_json(core, &i));
    let state = match (r.state.as_str(), &live) {
        ("running", Some(t)) => match t["state"].as_str() {
            // The process ended but on_exit has not recorded it yet: same rule as on_exit.
            Some("done") => end_state(t["exit_code"].as_i64(), Path::new(&r.result).is_file()),
            Some(other) => other,
            None => "running",
        }
        .to_string(),
        (other, _) => other.to_string(),
    };
    let parent_state = r.parent.map(|pt| match d.pty.get(pt) {
        Ok(i) if i.running => "running",
        Ok(_) => "exited",
        Err(_) => "closed",
    });
    let parent_note = match parent_state {
        Some("exited") | Some("closed") => json!(core.text("helper.parent_closed")),
        _ => Value::Null,
    };
    let end_ms = r.ended_at.as_deref().map(ms_of).unwrap_or_else(orkestra_core::now_ms);
    let elapsed_s = end_ms.saturating_sub(ms_of(&r.started_at)) / 1000;
    let live = live.unwrap_or(Value::Null);
    json!({
        "helper_id": r.helper_id,
        "name": r.name,
        "terminal_id": r.terminal_id,
        "parent_terminal_id": r.parent,
        "parent_state": parent_state,
        "parent_note": parent_note,
        "started_by": r.started_by,
        "program": r.program,
        "model": r.model,
        "effort": r.effort,
        "tier": r.tier,
        "permission_mode": r.permission_mode,
        "state": state,
        "exit_code": r.exit_code.or_else(|| live["exit_code"].as_i64()),
        "started_at": r.started_at,
        "started_at_local": orkestra_core::local_time_of(&r.started_at),
        "ended_at": r.ended_at,
        "elapsed_s": elapsed_s,
        "eta_min": r.eta_min,
        "brief": r.brief,
        "result": r.result,
        "result_exists": Path::new(&r.result).is_file(),
        "result_source": r.result_source,
        "note": r.note,
        "cwd": r.cwd,
        "project_id": r.project_id,
        "agent_status": live["agent_status"],
        "pending_approvals": live["pending_approvals"].as_u64().unwrap_or(0),
        "quiet": live["quiet"],
        "quiet_because": live["quiet_because"],
        "usage": live["usage"],
        "account": r.account,
        "handed_over_to": link(core, &r.handed_over_to),
        "handed_over_from": link(core, &r.handed_over_from),
        "chain_root": r.chain_root,
        "target": r.target,
        "handover_note": r.handover_note,
        "limit": live["limit"],
        "kit": live["kit"],
        "context": live["context"],
    })
}

/// Characters that a Windows command wrapper (`cmd /c`) would read as commands.
fn path_is_plain(p: &str) -> bool {
    !p.chars().any(|c| "\"%^&|<>!\r\n".contains(c))
}

/// A helper's terminal ended by itself: done (exit code 0 and the helper wrote its result
/// file), done_no_result (exit code 0, no result file from the helper) or error. When the
/// helper did not write its result file, the core writes the terminal's last screen text there
/// (`result_source: terminal`).
pub fn on_exit(core: &Core, d: &Daemon, id: TerminalId, exit_code: Option<i64>) {
    let Ok(mut found) = rows(core, "WHERE terminal_id = ?1 AND state = 'running'", &[&id]) else { return };
    let Some(r) = found.pop() else { return };
    let wrote = Path::new(&r.result).is_file();
    // Han kararı 6: exit code 0 without the helper's own result file is not "done".
    let state = end_state(exit_code, wrote);
    let source = if wrote {
        "agent"
    } else {
        let text = d.pty.read_screen(id, 1000).map(|sc| sc.text).unwrap_or_default();
        if let Some(dir) = Path::new(&r.result).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match std::fs::write(&r.result, text) {
            Ok(()) => "terminal",
            Err(_) => "none",
        }
    };
    let _ = core.store.with_conn(|c| {
        c.execute(
            "UPDATE helpers SET state = ?1, exit_code = ?2, ended_at = ?3, result_source = ?4 WHERE helper_id = ?5 AND state = 'running'",
            params![state, exit_code, orkestra_core::now_rfc3339(), source, r.helper_id],
        )
    });
    core.emit("helper.changed", json!({ "helper_id": r.helper_id, "change": state, "exit_code": exit_code }));
    // Adım 5a (MIMARI §13.6): with handover.trigger = "any" an error exit is handed over too.
    // The handover closes terminals and starts a program: off the async event watcher.
    if state == "error" && exit_code.is_some_and(|c| c != 0) && crate::devir::trigger_any(core) {
        let hid = r.helper_id.clone();
        match (d.remote.app.get(), tokio::runtime::Handle::try_current()) {
            (Some(app), Ok(h)) => {
                let (c, dd) = (app.core.clone(), app.daemon.clone());
                h.spawn_blocking(move || crate::devir::on_program_error(&c, &dd, &hid, exit_code));
            }
            _ => crate::devir::on_program_error(core, d, &hid, exit_code),
        }
    }
}

/// At start: helpers that were running when the core stopped are stopped (their processes
/// ended with the core) and are not reopened as terminals.
pub fn settle_on_start(core: &Core, d: &Daemon) {
    let Ok(list) = rows(core, "WHERE state = 'running'", &[]) else { return };
    let now = orkestra_core::now_rfc3339();
    for r in &list {
        let _ = core.store.with_conn(|c| {
            c.execute(
                "UPDATE helpers SET state = 'stopped', note = 'core_stopped', ended_at = ?1 WHERE helper_id = ?2",
                params![now, r.helper_id],
            )?;
            c.execute("DELETE FROM terminals WHERE terminal_id = ?1", params![r.terminal_id])
        });
    }
    // Terminal ids of old cards are not given out again (a card names its chief by id).
    let max: Option<i64> = core
        .store
        .with_conn(|c| c.query_row("SELECT MAX(COALESCE(MAX(terminal_id), 0), COALESCE(MAX(parent_terminal_id), 0)) FROM helpers", [], |r| r.get(0)))
        .ok()
        .flatten();
    if let Some(m) = max {
        d.set_min_next_id(m as TerminalId + 1);
    }
}

/// The last quota value reported for (program, account), as `usage.read` returns it.
pub fn reported_usage(d: &Daemon, program: &str, account: Option<&str>) -> Option<Value> {
    let rep = d
        .usage_reports
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(program.to_string(), account.unwrap_or("").to_string()))
        .cloned()?;
    let at = rep["reported_at"].as_str().unwrap_or("").to_string();
    let age_s = orkestra_core::now_ms().saturating_sub(ms_of(&at)) / 1000;
    let window = |w: &Value| -> Value {
        if w.is_null() {
            return Value::Null;
        }
        let resets = w["resets_at"].as_f64().map(|x| x as u64);
        json!({
            "used_percentage": w["used_percentage"],
            "resets_at": resets,
            "resets_at_utc": resets.map(|x| orkestra_core::rfc3339(x * 1000)),
            "resets_at_local": resets.and_then(|x| orkestra_core::local_time_of(&orkestra_core::rfc3339(x * 1000))),
        })
    };
    Some(json!({
        "program": program,
        "account": account,
        "readable": true,
        "reason": Value::Null,
        "source": "status_line",
        "source_detail": "rate_limits from the program's status line input (usage.report)",
        "reported_at": at,
        "reported_at_local": orkestra_core::local_time_of(&at),
        "age_s": age_s,
        "stale": age_s > STALE_AFTER_S,
        "five_hour": window(&rep["five_hour"]),
        "seven_day": window(&rep["seven_day"]),
        "output": Value::Null,
    }))
}

/// `used_percentage` (0–100) and `resets_at` (Unix seconds) of one rate limit window.
fn take_window(v: Option<&Value>, name: &str) -> Result<Value, CmdError> {
    let Some(w) = v.filter(|w| !w.is_null()) else { return Ok(Value::Null) };
    let used = w
        .get("used_percentage")
        .and_then(Value::as_f64)
        .filter(|u| (0.0..=100.0).contains(u))
        .ok_or_else(|| CmdError::bad_params(format!("rate_limits.{name}.used_percentage must be a number from 0 to 100")))?;
    let resets = w.get("resets_at").and_then(Value::as_f64).filter(|r| *r >= 0.0);
    Ok(json!({ "used_percentage": used, "resets_at": resets.map(|r| r as u64) }))
}

pub(crate) fn new_helper_id() -> String {
    format!("h-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

/// What a new helper gets (helper.start, or a handover).
pub(crate) struct StartReq {
    pub helper_id: String,
    pub name: String,
    pub brief: String,
    pub result: String,
    pub cwd: PathBuf,
    pub project_id: Option<String>,
    pub program: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub tier: Option<String>,
    pub account: Option<String>,
    pub parent: Option<TerminalId>,
    pub eta: Option<i64>,
    pub started_by: String,
    pub handed_over_from: Option<String>,
    pub chain_root: Option<String>,
    pub target: Option<String>,
    pub note: Option<String>,
}

/// Opens a helper's card and terminal. The caller holds `d.launch_lock` and either checked
/// the agent limit (helper.start) or freed the slot of the helper it replaces (handover).
pub(crate) fn start_locked(core: &Core, d: &Daemon, q: StartReq) -> Result<(Row, Value), CmdError> {
    let busy: i64 = core.store.with_conn(|c| {
        c.query_row("SELECT COUNT(*) FROM helpers WHERE name = ?1 AND state = 'running'", params![q.name], |r| r.get(0))
    })?;
    if busy > 0 {
        return Err(CmdError::conflict(format!("a helper named {} is running (helper.list)", q.name)));
    }
    let helper_id = q.helper_id.clone();
    // The card exists before the process: a program that ends at once still finds it.
    let tid = d.alloc_id();
    let now = orkestra_core::now_rfc3339();
    let cwd_s = slash(&q.cwd);
    core.store.with_conn(|c| {
        c.execute(
            &format!("INSERT INTO helpers({COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 'running', NULL, NULL, NULL, ?15, NULL, NULL, ?16, NULL, ?17, ?18, ?19, NULL)"),
            params![helper_id, q.name, tid, q.parent, q.started_by, q.program, q.model, q.effort, q.tier, q.brief, q.result, q.eta, cwd_s, q.project_id, now, q.account, q.handed_over_from, q.chain_root.clone().unwrap_or_else(|| helper_id.clone()), q.target],
        )
    })?;
    let launched = commands::launch_agent(
        core,
        d,
        AgentLaunch {
            program: &q.program,
            project_id: q.project_id.clone(),
            cwd: Some(q.cwd.clone()),
            model: q.model.clone(),
            effort: q.effort.clone(),
            tier: q.tier.clone(),
            helper: Some(HelperRun { id: helper_id.clone(), brief: q.brief.clone(), result: q.result.clone(), note: q.note.clone() }),
            member: None,
            session: None,
            resume: false,
            title: Some(q.name.clone()),
            id: Some(tid),
            account: q.account.clone(),
            use_selected: false,
            plain: false,
            extra_args: Vec::new(),
        },
    );
    let launched = match launched {
        Ok(v) => v,
        Err(e) => {
            let _ = core.store.with_conn(|c| c.execute("DELETE FROM helpers WHERE helper_id = ?1", params![helper_id]));
            return Err(e);
        }
    };
    // Store what the process really got (the card shows these).
    core.store.with_conn(|c| {
        c.execute(
            "UPDATE helpers SET model = ?1, effort = ?2, permission_mode = ?3, account = ?4 WHERE helper_id = ?5",
            params![launched["model"].as_str(), launched["effort"].as_str(), launched["permission_mode"].as_str(), launched["account"].as_str(), helper_id],
        )
    })?;
    core.emit("helper.changed", json!({ "helper_id": helper_id, "change": "started", "parent_terminal_id": q.parent }));
    let r = rows(core, "WHERE helper_id = ?1", &[&helper_id])?.pop().ok_or_else(|| CmdError::internal("card vanished"))?;
    Ok((r, launched))
}

/// Stops a helper: the card becomes `state` (stopped or handed_over) with `note`, then the
/// process tree is closed. The state is written first, so `on_exit` (which only changes
/// running cards) cannot overwrite it. Returns the processes left after the close.
pub(crate) fn end_card(core: &Core, d: &Daemon, r: &Row, state: &str, note: &str) -> Result<u32, CmdError> {
    core.store.with_conn(|c| {
        c.execute(
            "UPDATE helpers SET state = ?1, ended_at = COALESCE(ended_at, ?2), note = ?3 WHERE helper_id = ?4",
            params![state, orkestra_core::now_rfc3339(), note, r.helper_id],
        )
    })?;
    let left = d.pty.close(r.terminal_id).map(|rep| rep.processes_left).unwrap_or(0);
    commands::forget_terminal(core, d, r.terminal_id);
    core.emit("helper.changed", json!({ "helper_id": r.helper_id, "change": state }));
    Ok(left)
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.sync_handler("helper.start", move |ctx, p| {
        let core = &ctx.core;
        let name = s(&p, "name").unwrap_or("").to_string();
        if name.len() > 40 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') || name.is_empty() {
            return Err(CmdError::bad_params("name must be 1-40 letters, digits, - or _"));
        }
        let brief_raw = s(&p, "brief").ok_or_else(|| CmdError::bad_params("brief is required"))?;
        let brief_path = PathBuf::from(brief_raw);
        if !brief_path.is_file() {
            return Err(CmdError::not_found(format!("task file {brief_raw} does not exist")));
        }
        let brief = slash(&std::fs::canonicalize(&brief_path).unwrap_or(brief_path)).trim_start_matches("//?/").to_string();
        // The chief: the caller's own agent terminal (found by the core); a user may name one.
        let parent: Option<TerminalId> = match ctx.actor.terminal() {
            Some(t) if dd.pty.get(t).is_ok() => Some(t),
            Some(_) => None,
            None if ctx.actor.is_person() => match p.get("parent_terminal_id").and_then(Value::as_u64) {
                Some(t) => {
                    dd.pty.get(t as TerminalId).map_err(|_| CmdError::not_found(format!("terminal {t} not found (terminal.list)")))?;
                    Some(t as TerminalId)
                }
                None => None,
            },
            None => None,
        };
        let parent_info = parent.and_then(|t| dd.pty.get(t).ok());
        let parent_meta = parent.map(|t| dd.meta.lock().unwrap_or_else(|e| e.into_inner()).get(&t).cloned().unwrap_or_default());
        let project_id = s(&p, "project_id")
            .map(str::to_string)
            .or_else(|| parent_meta.as_ref().and_then(|m| m.project_id.clone()));
        let scope = project_id.as_deref();
        let cwd: PathBuf = match (s(&p, "cwd"), &project_id) {
            (Some(c), _) => PathBuf::from(c),
            (None, Some(pid)) => {
                let row = core
                    .store
                    .with_conn(|c| c.query_row("SELECT path FROM projects WHERE project_id = ?1", params![pid], |r| r.get::<_, String>(0)).optional())?
                    .ok_or_else(|| CmdError::not_found(format!("project {pid} not found (project.list)")))?;
                PathBuf::from(row)
            }
            (None, None) => match &parent_info {
                Some(i) => PathBuf::from(&i.cwd),
                None => Path::new(&brief).parent().map(Path::to_path_buf).unwrap_or_else(|| core.home.clone()),
            },
        };
        if !cwd.is_dir() {
            return Err(CmdError::not_found(format!("folder {} does not exist", cwd.display())));
        }
        let mut program = crate::ozellik::resolve_program(core, &dd, s(&p, "program"), "agent.default_program", scope)?;
        let mut account = commands::resolve_account(core, &program, None, true)?;
        // Karar 5a: below the threshold the helper is refused, or opens on the first eligible
        // backup target when handover is on (the answer says so).
        let redirect = crate::devir::gate(core, &dd, &program, account.as_deref(), true)?;
        let (mut tier_in, mut model_in, mut effort_in) = (s(&p, "tier"), s(&p, "model"), s(&p, "effort"));
        let mut redirected = Value::Null;
        let mut target = None;
        if let Some((t, low)) = &redirect {
            redirected = json!({ "from": program, "to": t.label(), "reason": low.json(core) });
            target = Some(t.label());
            program = t.program.clone();
            account = match &t.account {
                Some(a) => Some(a.clone()),
                None => commands::resolve_account(core, &program, None, true)?,
            };
            model_in = t.model.as_deref();
            effort_in = None;
            if crate::devir::tier_table(core, &program, tier_in).is_none() {
                tier_in = None;
            }
        }
        let (model, effort, tier) = commands::pick_model(core, &program, scope, tier_in, model_in, effort_in)?;
        let helper_id = new_helper_id();
        let result = match s(&p, "result") {
            Some(r) => slash(Path::new(r)),
            None => slash(&core.home.join("helpers").join(&helper_id).join("sonuc.md")),
        };
        if Path::new(&result).exists() {
            return Err(CmdError::conflict(format!("result file {result} already exists; choose a new path")));
        }
        if !path_is_plain(&brief) || !path_is_plain(&result) {
            return Err(CmdError::bad_params("task and result paths must not contain \" % ^ & | < > !"));
        }
        if let Some(dir) = Path::new(&result).parent() {
            std::fs::create_dir_all(dir).map_err(|e| CmdError::internal(format!("cannot create {}: {e}", dir.display())))?;
        }
        let eta = p.get("eta_min").and_then(Value::as_i64);
        let _guard = dd.launch_lock.lock().unwrap_or_else(|e| e.into_inner());
        commands::check_limit(core, &dd)?;
        let (r, launched) = start_locked(
            core,
            &dd,
            StartReq {
                helper_id,
                name,
                brief,
                result,
                cwd,
                project_id,
                program,
                model,
                effort,
                tier,
                account,
                parent,
                eta,
                started_by: ctx.actor.as_str().to_string(),
                handed_over_from: None,
                chain_root: None,
                target,
                note: None,
            },
        )?;
        Ok(json!({ "helper": card(core, &dd, &r), "args": launched["args"], "session_id": launched["session_id"], "redirected": redirected }))
    });

    let dd = d.clone();
    b.sync_handler("helper.list", move |ctx, p| {
        let core = &ctx.core;
        let parent = p.get("parent_terminal_id").and_then(Value::as_u64);
        let want = s(&p, "state");
        let list: Vec<Value> = rows(core, "ORDER BY started_at", &[])?
            .iter()
            .filter(|r| parent.is_none() || r.parent.map(u64::from) == parent)
            .map(|r| card(core, &dd, r))
            .filter(|c| want.is_none() || c["state"].as_str() == want)
            .collect();
        let limit = core.setting("agents.max_running", None);
        Ok(json!({ "helpers": list, "running": dd.running_agents().len(), "limit": limit }))
    });

    let dd = d.clone();
    b.sync_handler("helper.stop", move |ctx: &Ctx, p| {
        let core = &ctx.core;
        let r = match s(&p, "helper_id") {
            Some(_) => find(core, &p)?,
            None => {
                let n = s(&p, "name").ok_or_else(|| CmdError::bad_params("helper_id or name is required"))?;
                rows(core, "WHERE name = ?1 AND state = 'running'", &[&n])?
                    .pop()
                    .ok_or_else(|| CmdError::not_found(format!("no running helper named {n} (helper.list)")))?
            }
        };
        if r.state != "running" {
            return Err(CmdError::conflict(format!("helper {} is not running (state {})", r.name, r.state)));
        }
        let left = end_card(core, &dd, &r, "stopped", &format!("stopped by {}", ctx.actor.as_str()))?;
        let r = rows(core, "WHERE helper_id = ?1", &[&r.helper_id])?.pop().ok_or_else(|| CmdError::internal("card vanished"))?;
        Ok(json!({ "helper": card(core, &dd, &r), "processes_left": left }))
    });

    let dd = d.clone();
    b.sync_handler("helper.result", move |ctx, p| {
        let core = &ctx.core;
        let r = find(core, &p)?;
        let c = card(core, &dd, &r);
        let max = p.get("max_bytes").and_then(Value::as_u64).unwrap_or(65_536) as usize;
        let (text, truncated, exists) = match std::fs::read(&r.result) {
            Ok(bytes) => {
                let cut = bytes.len() > max;
                let mut t = String::from_utf8_lossy(&bytes[..bytes.len().min(max)]).to_string();
                if cut {
                    while t.ends_with('\u{FFFD}') {
                        t.pop();
                    }
                }
                (Value::String(t), cut, true)
            }
            Err(_) => (Value::Null, false, false),
        };
        Ok(json!({
            "helper_id": r.helper_id, "name": r.name, "state": c["state"], "path": r.result,
            "exists": exists, "source": r.result_source, "text": text, "truncated": truncated,
        }))
    });

    let dd = d.clone();
    b.sync_handler("helper.remove", move |ctx, p| {
        let core = &ctx.core;
        let r = match s(&p, "helper_id") {
            Some(_) => find(core, &p)?,
            None => {
                let n = s(&p, "name").ok_or_else(|| CmdError::bad_params("helper_id or name is required"))?;
                rows(core, "WHERE name = ?1 AND state != 'running' ORDER BY started_at DESC LIMIT 1", &[&n])?
                    .pop()
                    .ok_or_else(|| CmdError::not_found(format!("no finished helper named {n} (helper.list)")))?
            }
        };
        let live_running = dd.pty.get(r.terminal_id).map(|i| i.running).unwrap_or(false);
        if r.state == "running" && live_running {
            return Err(CmdError::conflict(format!("helper {} is running; stop it first (helper.stop)", r.name)));
        }
        if dd.pty.get(r.terminal_id).is_ok() {
            let _ = dd.pty.close(r.terminal_id);
            commands::forget_terminal(core, &dd, r.terminal_id);
        }
        core.store.with_conn(|c| c.execute("DELETE FROM helpers WHERE helper_id = ?1", params![r.helper_id]))?;
        core.emit("helper.changed", json!({ "helper_id": r.helper_id, "change": "removed" }));
        Ok(json!({ "helper_id": r.helper_id, "removed": true }))
    });

    // Han kararı 5: reached only after the user approved (the core waits for the approval
    // before the handler runs); a denial or timeout returns `denied` instead.
    b.sync_handler("agent.permission.ask", |_ctx, _p| Ok(json!({ "behavior": "allow" })));

    let dd = d.clone();
    b.sync_handler("usage.report", move |ctx, p| {
        let rl = p.get("rate_limits").cloned().unwrap_or(Value::Null);
        let five = take_window(rl.get("five_hour"), "five_hour")?;
        let seven = take_window(rl.get("seven_day"), "seven_day")?;
        // Karar 12: the context fullness from the status line input (context_window.used_percentage).
        let context = match p.get("context").filter(|c| !c.is_null()) {
            None => None,
            Some(c) => Some(match c.get("used_percentage") {
                None | Some(Value::Null) => Value::Null,
                Some(v) => json!(v.as_f64().filter(|u| (0.0..=100.0).contains(u)).ok_or_else(|| {
                    CmdError::bad_params("context.used_percentage must be a number from 0 to 100 or null")
                })?),
            }),
        };
        if five.is_null() && seven.is_null() && context.is_none() {
            return Err(CmdError::bad_params("the report has neither rate_limits (five_hour, seven_day) nor context"));
        }
        // Han kararı (tur 2, karar 2): a report is taken from two sources only: a user call, or
        // the agent terminal that runs the reported program itself (its account included). A
        // plain terminal an agent opened or wrote into, an agent terminal of another program
        // and an agent caller the core cannot place in a terminal are refused with the reason.
        let own_tid = ctx.actor.terminal().filter(|t| dd.pty.get(*t).is_ok());
        let own = own_tid.map(|t| dd.meta_of(t));
        let (program, account) = if ctx.actor.is_agent() {
            let refuse = |why: String| CmdError::new("report_source", ctx.core.text("usage.report_refused").replace("{why}", &why));
            let Some(m) = own.as_ref() else {
                return Err(refuse(ctx.core.text("usage.report_no_terminal").replace("{actor}", ctx.actor.as_str())));
            };
            let Some(agent) = m.agent.clone() else {
                return Err(refuse(ctx.core.text("usage.report_plain_terminal").replace("{terminal}", &own_tid.unwrap_or(0).to_string())));
            };
            if let Some(asked) = s(&p, "program").filter(|x| *x != agent) {
                return Err(refuse(
                    ctx.core.text("usage.report_other_program").replace("{terminal}", &own_tid.unwrap_or(0).to_string()).replace("{agent}", &agent).replace("{asked}", asked),
                ));
            }
            if let Some(asked) = s(&p, "account").filter(|x| Some(*x) != m.account.as_deref()) {
                return Err(refuse(
                    ctx.core
                        .text("usage.report_other_account")
                        .replace("{terminal}", &own_tid.unwrap_or(0).to_string())
                        .replace("{account}", m.account.as_deref().unwrap_or("-"))
                        .replace("{asked}", asked),
                ));
            }
            (agent, m.account.clone())
        } else {
            (crate::ozellik::resolve_program(&ctx.core, &dd, s(&p, "program"), "agent.default_program", None)?, s(&p, "account").map(str::to_string))
        };
        let at = orkestra_core::now_rfc3339();
        // The context belongs to one agent: the terminal the core found the caller in.
        let context_terminal = match (&context, own_tid, &own) {
            (Some(c), Some(t), Some(m)) if m.agent.is_some() => {
                if let Some(e) = dd.meta.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&t) {
                    e.context = Some(json!({ "used_percentage": c, "reported_at": at }));
                }
                ctx.core.emit("agent.context", json!({ "terminal_id": t, "used_percentage": c }));
                Some(t)
            }
            _ => None,
        };
        let has_quota = !(five.is_null() && seven.is_null());
        let rep = json!({ "program": program, "account": account, "reported_at": at, "five_hour": five, "seven_day": seven, "reporter": ctx.actor.as_str(), "reporter_terminal": own_tid });
        let mut limit = Value::Null;
        if has_quota {
            dd.usage_reports
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((program.clone(), account.clone().unwrap_or_default()), rep.clone());
            ctx.core.emit("usage.reported", json!({ "program": program, "account": account }));
            // Karar 4a: evaluated now, on the event; no polling.
            limit = crate::devir::on_report(&ctx.core, &dd, &program, account.as_deref());
        }
        let mut out = rep;
        out["context"] = json!(context);
        out["context_terminal_id"] = json!(context_terminal);
        out["limit"] = limit;
        Ok(out)
    });
}
