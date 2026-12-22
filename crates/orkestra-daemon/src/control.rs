//! INT-007 (MIMARI §5a): the control level. `control.level.get` and `control.level.set` read and
//! write the one setting `permissions.mode` (scope: global, project, single session);
//! `agent.relaunch` reopens an agent program with the level in force, resuming its session.
//! The level's other three places are in `commands.rs` (launch flags), `guard.rs` (the tool
//! hook's check) and `orkestra-core` (`check_permission`, Orkestra commands).

use crate::commands::{self, AgentLaunch, Daemon};
use orkestra_core::{CmdError, CoreBuilder, PERMISSION_MODE, session_scope};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

/// What a level does to the program's own questions: `asks` (sorar: the program asks on its
/// screen), `free` (kritik and tam: the program does not ask), `program` (the program's own
/// setup). A change from one class to another needs the program reopened.
pub fn level_class(level: &str) -> &'static str {
    match level {
        "sorar" => "asks",
        "kritik" | "tam" => "free",
        _ => "program",
    }
}

fn level_cards(core: &orkestra_core::Core) -> Vec<Value> {
    orkestra_core::CONTROL_LEVELS
        .iter()
        .rev()
        .map(|l| json!({ "value": l, "label": core.text(&format!("control.label.{l}")), "description": core.text(&format!("control.level.{l}")) }))
        .collect()
}

/// The permission flags `launch_agent` would give this session's program at `level` now (the same
/// rule: none at `program`, none for a plain launch, none when the user's own permission flag is
/// in `extra_args`, else the definition's `[launch.permission_args]` of the level).
fn flags_now(d: &Daemon, m: &commands::TermMeta, level: &str) -> Vec<String> {
    let Some(agent) = m.agent.as_deref() else { return Vec::new() };
    if m.plain || level == "program" {
        return Vec::new();
    }
    let Ok(def) = d.find_agent(agent) else { return m.permission_flags.clone() };
    let Some(l) = &def.launch else { return Vec::new() };
    let user_owns = m.extra_args.iter().any(|x| l.permission_flag_names.iter().any(|n| x == n || x.strip_prefix(n.as_str()).is_some_and(|r| r.starts_with('='))));
    if user_owns {
        return Vec::new();
    }
    l.permission_args.get(level).cloned().unwrap_or_default()
}

/// Terminal ids of the running agent sessions in `scope` (global: all; project: that project's;
/// session: that one) whose open program was launched under a level class other than the one
/// in force for it now. Helper, debate, review and advisor sessions are not reopened with a
/// level (`agent.relaunch` refuses them), so they are not listed.
fn relaunch_sessions(core: &orkestra_core::Core, d: &Daemon, scope: &str, terminal: Option<u32>, project: Option<&str>) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for info in d.pty.list() {
        if !info.running {
            continue;
        }
        let m = d.meta_of(info.id);
        if m.agent.is_none() || m.helper_id.is_some() || m.role.is_some() {
            continue;
        }
        let inside = match scope {
            "session" => terminal == Some(info.id),
            "project" => m.project_id.as_deref() == project || core.terminal_project(info.id).as_deref() == project,
            _ => true,
        };
        if !inside {
            continue;
        }
        let now = core.control_level(m.project_id.as_deref(), Some(info.id));
        // The class changes AND the flags the program would get now differ from the flags it got:
        // a program with no permission flag in its definition (or one whose user flag wins)
        // gains nothing from a reopening.
        if m.launched_level.as_deref().is_some_and(|l| level_class(l) != level_class(&now)) && flags_now(d, &m, &now) != m.permission_flags {
            out.push(info.id);
        }
    }
    out.sort_unstable();
    out
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.sync_handler("control.level.get", move |ctx, p| {
        let core = &ctx.core;
        let terminal = p.get("terminal_id").and_then(Value::as_u64).map(|v| v as u32);
        let project = p.get("project_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let (level, source) = core.control_level_with_source(project.as_deref(), terminal);
        let stored = |scope: &str| core.store.setting_value(PERMISSION_MODE, scope).ok().flatten();
        let project_id = project.clone().or_else(|| terminal.and_then(|t| core.terminal_project(t)));
        let meta = terminal.map(|t| dd.meta_of(t));
        let launched = meta.as_ref().and_then(|m| m.launched_level.clone());
        let relaunch = launched.as_deref().is_some_and(|l| level_class(l) != level_class(&level));
        Ok(json!({
            "level": level, "source": source,
            "global": stored(""), "project": project_id.as_deref().and_then(stored),
            "session": terminal.and_then(|t| stored(&session_scope(t))),
            "description": core.text(&format!("control.level.{level}")),
            "levels": level_cards(core),
            "launched_level": launched, "relaunch_needed": relaunch,
        }))
    });

    let dd = d.clone();
    b.sync_handler("control.level.set", move |ctx, p| {
        let core = &ctx.core;
        let level = p.get("level").and_then(Value::as_str).unwrap_or("");
        let scope = p.get("scope").and_then(Value::as_str).unwrap_or("global");
        let terminal = p.get("terminal_id").and_then(Value::as_u64).map(|v| v as u32);
        let project = p.get("project_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let scope_id = match scope {
            "global" => String::new(),
            "project" => project.clone().ok_or_else(|| CmdError::bad_params("scope project needs project_id"))?,
            "session" => {
                let t = terminal.ok_or_else(|| CmdError::bad_params("scope session needs terminal_id"))?;
                dd.pty.get(t).map_err(|_| CmdError::not_found(format!("terminal {t} does not exist")))?;
                if dd.meta_of(t).agent.is_none() {
                    return Err(CmdError::bad_params(format!("terminal {t} is not an agent terminal; a session level belongs to an agent session")));
                }
                session_scope(t)
            }
            other => return Err(CmdError::bad_params(format!("scope {other} is not global, project or session"))),
        };
        let spec = core.settings_schema.get(PERMISSION_MODE).ok_or_else(|| CmdError::internal("permissions.mode is not in the schema"))?;
        spec.check_value(&json!(level)).map_err(|e| CmdError::bad_params(format!("level: {e}")))?;
        let r = core.write_setting_as(PERMISSION_MODE, &scope_id, Some(&json!(level)), ctx.actor.as_str(), None)?;
        // The level in force for what the caller named, and the RUNNING agent sessions inside
        // that scope whose program must be reopened to follow it (INT-007, 15a): their launch
        // class (`level_class`) differs from the class in force for them now.
        let eff_terminal = if scope == "session" { terminal } else { None };
        let effective = core.control_level(project.as_deref(), eff_terminal);
        let sessions = relaunch_sessions(core, &dd, scope, terminal, project.as_deref());
        let relaunch = sessions.len();
        Ok(json!({
            "level": level, "scope": scope, "scope_id": scope_id, "old": r["old"], "change_id": r["change_id"],
            "effective": effective, "relaunch_needed": relaunch, "relaunch_sessions": sessions,
            "relaunch_command": if relaunch > 0 { json!("agent.relaunch") } else { Value::Null },
        }))
    });

    let dd = d.clone();
    b.sync_handler("agent.relaunch", move |ctx, p| {
        let core = &ctx.core;
        let id = p.get("terminal_id").and_then(Value::as_u64).map(|v| v as u32).ok_or_else(|| CmdError::bad_params("terminal_id is required"))?;
        let info = dd.pty.get(id).map_err(|_| CmdError::not_found(format!("terminal {id} does not exist")))?;
        let m = dd.meta_of(id);
        let agent = m.agent.clone().ok_or_else(|| CmdError::bad_params(format!("terminal {id} is not an agent terminal")))?;
        if m.helper_id.is_some() || m.role.is_some() {
            return Err(CmdError::bad_params(format!("terminal {id} is a helper or a debate, review or advisor session; it is not reopened with a level")));
        }
        if m.plain || !m.resumable {
            return Err(CmdError::conflict(format!(
                "terminal {id} cannot be resumed (a plain launch, or the program has no session id and resume flag); open a new agent session instead (agent.launch)"
            )));
        }
        let session = m.agent_session.clone().ok_or_else(|| CmdError::conflict(format!("terminal {id} has no session id to resume")))?;
        let before = m.launched_level.clone();
        let openers = crate::tree::opened_by_of(core);
        // Stop the program, then open it again under the same terminal id with the same session.
        dd.pty.close(id).map_err(|e| CmdError::internal(e.to_string()))?;
        // The session's own level survives the reopening (forget_terminal drops it with the session).
        let keep = core.store.setting_value(PERMISSION_MODE, &session_scope(id)).ok().flatten();
        commands::forget_terminal(core, &dd, id);
        if let Some(v) = keep {
            let _ = core.store.with_conn(|c| {
                c.execute("INSERT OR REPLACE INTO settings_values(key, scope_id, value) VALUES (?1, ?2, ?3)", rusqlite::params![PERMISSION_MODE, session_scope(id), v.to_string()])
            });
        }
        let res = commands::launch_agent(
            core,
            &dd,
            AgentLaunch {
                program: &agent,
                project_id: m.project_id.clone(),
                cwd: Some(PathBuf::from(info.cwd.clone())),
                model: m.agent_model.clone(),
                effort: m.agent_effort.clone(),
                tier: m.agent_tier.clone(),
                helper: None,
                member: None,
                resume: true,
                session: Some(session),
                title: Some(info.title.clone()),
                id: Some(id),
                account: m.account.clone(),
                use_selected: false,
                plain: false,
                extra_args: m.extra_args.clone(),
            },
        );
        match res {
            Ok(v) => {
                if let Some(by) = openers.get(&id) {
                    crate::tree::note_opener(core, id, by);
                }
                let level = core.control_level(m.project_id.as_deref(), Some(id));
                core.emit("terminal.relaunched", json!({ "terminal_id": id, "level": level, "was": before }));
                Ok(json!({ "terminal_id": id, "level": level, "was": before, "launch": v }))
            }
            Err(e) => {
                core.emit("terminal.closed", json!({ "terminal_id": id, "processes_left": 0 }));
                Err(e)
            }
        }
    });
}
