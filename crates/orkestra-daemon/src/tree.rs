//! INT-004 (MIMARI §12): the agent tree. Han is the fixed root node; below it the projects
//! and the "no project" heading; under each project the sessions working in it (agent
//! terminals and helpers, nested by opener when the opener works in the same project); under
//! each session the sub agents it reported (`agent.child.report`).
//!
//! The tree is built when asked (`tree.show`); `tree.changed` tells the open streams to ask
//! again. No timer and no polling: a task wakes only when another event arrives.

use crate::commands::{AgentLaunch, Daemon, launch_agent};
use crate::gitfs::slash;
use crate::helpers;
use orkestra_core::{CmdError, Core, CoreBuilder};
use orkestra_pty::TerminalId;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Events after which the tree may look different.
const TREE_CAUSES: &[&str] = &[
    "terminal.opened",
    "terminal.closed",
    "terminal.exited",
    "terminal.renamed",
    "terminal.lineage",
    "helper.changed",
    "agent.status",
    "agent.child",
    "approval.requested",
    "approval.resolved",
    "project.changed",
    "han.changed",
    "hands.changed",
    "hands.user_took_over",
    "browser.changed",
    "browser.action",
    "ask.requested",
    "ask.resolved",
    "task.changed",
    "schedule.run_started",
    "schedule.run_finished",
    "usage.limit_marker",
    "usage.limit_cleared",
];

/// Settings whose change changes the tree (Han's name).
const TREE_SETTINGS: &[&str] = &["han.name"];

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn norm(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

fn inside(path: &str, root: &str) -> bool {
    let (p, r) = (norm(path), norm(root));
    !r.is_empty() && (p == r || p.starts_with(&format!("{r}/")))
}

struct Project {
    id: String,
    name: String,
    path: String,
}

fn projects(core: &Core) -> Vec<Project> {
    core.store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT project_id, name, path FROM projects ORDER BY name")?;
            let it = st.query_map([], |r| Ok(Project { id: r.get(0)?, name: r.get(1)?, path: r.get(2)? }))?;
            it.collect()
        })
        .unwrap_or_default()
}

/// The project a folder belongs to: the registered project that contains it, else the
/// project that contains the main folder of its git worktree. The longest match wins.
fn project_of_cwd(list: &[Project], cwd: &str) -> Option<String> {
    let best = |path: &str| list.iter().filter(|p| inside(path, &p.path)).max_by_key(|p| p.path.len()).map(|p| p.id.clone());
    best(cwd).or_else(|| crate::gitfs::locate(Path::new(cwd)).and_then(|l| best(&slash(&l.main_root))))
}

#[derive(Default, Clone)]
pub struct HanRow {
    pub terminal_id: Option<TerminalId>,
    pub program: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub cwd: Option<String>,
    pub session: Option<String>,
    pub opened_at: Option<String>,
    pub closed_at: Option<String>,
}

pub fn han_row(core: &Core) -> HanRow {
    core.store
        .with_conn(|c| {
            c.query_row("SELECT terminal_id, program, model, effort, cwd, session, opened_at, closed_at FROM han WHERE id = 1", [], |r| {
                Ok(HanRow {
                    terminal_id: r.get(0)?,
                    program: r.get(1)?,
                    model: r.get(2)?,
                    effort: r.get(3)?,
                    cwd: r.get(4)?,
                    session: r.get(5)?,
                    opened_at: r.get(6)?,
                    closed_at: r.get(7)?,
                })
            })
            .optional()
        })
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Han's terminal when it runs now.
pub fn han_terminal(core: &Core, d: &Daemon) -> Option<TerminalId> {
    let tid = han_row(core).terminal_id?;
    let info = d.pty.get(tid).ok()?;
    (info.running && d.meta_of(tid).agent.is_some()).then_some(tid)
}

fn tree_state(raw: &str) -> &'static str {
    match raw {
        "running" => "running",
        "waiting" => "waiting",
        "idle" => "idle",
        "done" | "done_no_result" | "handed_over" => "done",
        "error" => "error",
        "closed" | "stopped" | "exited" => "closed",
        _ => "unknown",
    }
}

/// "Unknown" for a measure without a source (MIMARI §13.5: never made up).
fn unknown(core: &Core) -> Value {
    json!({ "known": false, "text": core.text("tree.metric_unknown") })
}

/// Node measures (adım 5a, MIMARI §13.5): context fullness (the agent's own status line
/// report), quota share (the program's last report), elapsed time and reported sub agents.
/// A measure whose source is missing says so (`known: false`).
fn metrics(core: &Core, d: &Daemon, m: &crate::commands::TermMeta, program: Option<&str>, account: Option<&str>, started_ms: u64, ended_ms: Option<u64>, children: Option<&[Value]>) -> Value {
    let context = match m.context.as_ref().and_then(|c| c["used_percentage"].as_f64()) {
        Some(u) => json!({ "known": true, "used_percentage": u, "text": format!("%{u:.0}") }),
        None => unknown(core),
    };
    let quota = match program.and_then(|p| helpers::reported_usage(d, p, account)) {
        Some(q) => {
            let used = |w: &str| q[w]["used_percentage"].as_f64();
            let (five, seven) = (used("five_hour"), used("seven_day"));
            let parts: Vec<String> = [("5s", five), ("7g", seven)].iter().filter_map(|(n, v)| v.map(|v| format!("{n} %{v:.0}"))).collect();
            if parts.is_empty() {
                unknown(core)
            } else {
                json!({ "known": true, "five_hour": five, "seven_day": seven, "stale": q["stale"], "reported_at": q["reported_at"], "text": parts.join(" · ") })
            }
        }
        None => unknown(core),
    };
    let duration = if started_ms > 0 {
        let s = ended_ms.unwrap_or_else(orkestra_core::now_ms).saturating_sub(started_ms) / 1000;
        json!({ "known": true, "seconds": s, "text": format!("{} dk", s / 60) })
    } else {
        unknown(core)
    };
    let subagents = match children {
        Some(list) => {
            let running = list.iter().filter(|c| c["state"] == "running").count();
            json!({ "known": true, "count": list.len(), "running": running, "text": format!("{running}/{}", list.len()) })
        }
        None => unknown(core),
    };
    json!({ "context": context, "quota": quota, "duration_s": duration, "subagents": subagents })
}

/// MIMARI §13.5: a session whose program closed, whose conversation id is kept and can be
/// reopened (its definition has `resume_arg`), and that has been quiet (no input or output
/// since the exit) for `tree.park_minutes` shows `park`. Computed when the tree is read: no
/// timer, no polling; the process is never closed by this.
fn parked(core: &Core, d: &Daemon, m: &crate::commands::TermMeta, running: bool) -> bool {
    if running || m.agent_session.as_deref().is_none_or(str::is_empty) {
        return false;
    }
    let resumable = m.agent.as_deref().and_then(|p| d.find_agent(p).ok()).is_some_and(|def| def.resume_arg.is_some());
    if !resumable {
        return false;
    }
    let Some(exited) = m.exited_at else { return false };
    let minutes = core.setting("tree.park_minutes", None).as_u64().unwrap_or(7);
    orkestra_core::now_ms().saturating_sub(exited) >= minutes * 60_000
}

/// First meaningful line of a task file: the "what it does" of a helper without a status.
fn first_line(path: &str) -> Option<String> {
    use std::io::Read;
    let mut buf = Vec::new();
    std::fs::File::open(path).ok()?.take(4096).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    text.lines()
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(160).collect())
}

/// Does the program of this session report its sub agents (its definition binds the hooks
/// and Orkestra wrote the hook file)?
fn reports_children(d: &Daemon, program: Option<&str>) -> bool {
    let Some(p) = program else { return false };
    d.hooks_config.is_some() && d.find_agent(p).map(|def| def.child_hooks_arg.is_some()).unwrap_or(false)
}

fn subagents(core: &Core, tid: TerminalId, include_done: bool) -> Vec<Value> {
    core.store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT child_id, name, task, state, started_at, ended_at FROM subagents WHERE terminal_id = ?1 ORDER BY started_at")?;
            let it = st.query_map(params![tid], |r| {
                let (child, name, task, state, started, ended): (String, Option<String>, Option<String>, String, String, Option<String>) =
                    (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?);
                Ok(json!({
                    "id": format!("c:{tid}:{child}"),
                    "kind": "subagent",
                    "child_id": child,
                    "name": name.clone().unwrap_or_else(|| child.clone()),
                    "program": Value::Null,
                    "model": Value::Null,
                    "state": tree_state(&state),
                    "doing": task.unwrap_or_default(),
                    "started_at": started,
                    "started_at_local": orkestra_core::local_time_of(&started),
                    "ended_at": ended,
                    "opened_by": format!("agent:{tid}"),
                    "terminal_id": tid,
                    "children": [],
                }))
            })?;
            it.collect::<rusqlite::Result<Vec<Value>>>()
        })
        .unwrap_or_default()
        .into_iter()
        .filter(|v| include_done || v["state"] != "done")
        .collect()
}

struct Session {
    node: Value,
    terminal_id: Option<TerminalId>,
    parent: Option<TerminalId>,
    project: Option<String>,
}

pub fn opened_by_of(core: &Core) -> HashMap<TerminalId, String> {
    core.store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT terminal_id, opened_by FROM terminals WHERE opened_by IS NOT NULL")?;
            let it = st.query_map([], |r| Ok((r.get::<_, TerminalId>(0)?, r.get::<_, String>(1)?)))?;
            it.collect()
        })
        .unwrap_or_default()
}

fn parent_of_actor(a: &str) -> Option<TerminalId> {
    a.strip_prefix("agent:").and_then(|t| t.parse().ok())
}

/// Eller işareti (INT-008, karar 16): düğüme `"hands": "using"` (oturum son 20 sn içinde yazan bir
/// `pc.*` komutu çağırdı ya da toplu işi sürüyor) ya da `"hands": "user"` (kullanıcı kontrolü
/// aldı) yazılır; başka durumda ve özellik kapalıyken alan hiç yazılmaz. Arayüz bu alanı okur.
fn hands_mark(core: &Core, d: &Daemon, node: &mut Value, terminal: TerminalId) {
    if let Some(m) = crate::eller::tree_mark(core, d, terminal) {
        node["hands"] = json!(m);
    }
}

/// Tarayıcı işareti (INT-008): düğüme `"browser": "using"` ve varsa `"browser_last": "<komut> <özet>"` yazılır;
/// başka durumda ve özellik kapalıyken alanlar hiç yazılmaz. Arayüz bu alanları okur.
fn browser_mark(core: &Core, d: &Daemon, node: &mut Value, terminal: TerminalId) {
    if let Some(last) = crate::browser::tree_mark(core, d, terminal) {
        node["browser"] = json!("using");
        if !last.is_empty() {
            node["browser_last"] = json!(last);
        }
    }
}

/// Zamanlanmış işaret (INT-008): oturumu bir zamanlanmış iş açtıysa düğüme `"scheduled": {job_id, name}` yazılır;
/// özellik kapalıyken ve başka oturumlarda alan hiç yazılmaz. Arayüz bu alanı okur.
fn schedule_mark(core: &Core, node: &mut Value) {
    let opener = node["opened_by"].as_str().map(str::to_string);
    if let Some(m) = crate::zamanlama::tree_mark(core, opener.as_deref()) {
        node["scheduled"] = m;
    }
}

/// The Han node (also the answer of han.show).
pub fn han_node(core: &Core, d: &Daemon) -> Value {
    let row = han_row(core);
    let name = core.setting("han.name", None).as_str().unwrap_or("Han").to_string();
    let live = row.terminal_id.and_then(|t| d.pty.get(t).ok().filter(|_| d.meta_of(t).agent.is_some()));
    let card = live.as_ref().map(|i| d.terminal_json(core, i));
    let state = match &card {
        Some(c) if c["state"] == "done" => "closed",
        Some(c) => tree_state(c["state"].as_str().unwrap_or("")),
        None => "closed",
    };
    let program = card.as_ref().and_then(|c| c["agent"].as_str().map(str::to_string)).or(row.program.clone()).or_else(|| core.setting("han.program", None).as_str().map(str::to_string));
    let doing = card.as_ref().and_then(|c| c["agent_status"].as_str().map(str::to_string)).unwrap_or_default();
    let tid = live.as_ref().map(|i| i.id);
    let subs = tid.map(|t| subagents(core, t, true)).unwrap_or_default();
    let reported = reports_children(d, program.as_deref());
    let measures = match &live {
        Some(i) => {
            let m = d.meta_of(i.id);
            metrics(core, d, &m, program.as_deref(), m.account.as_deref(), i.created_at_ms, if i.running { None } else { m.exited_at }, reported.then_some(subs.as_slice()))
        }
        None => metrics(core, d, &Default::default(), None, None, 0, None, None),
    };
    let mut node = json!({
        "id": "han",
        "kind": "han",
        "name": name,
        "program": program,
        "model": card.as_ref().map(|c| c["model"].clone()).unwrap_or(json!(row.model)),
        "effort": card.as_ref().map(|c| c["effort"].clone()).unwrap_or(json!(row.effort)),
        "cwd": card.as_ref().map(|c| c["cwd"].clone()).unwrap_or(json!(row.cwd)),
        "state": state,
        "doing": doing,
        "started_at": row.opened_at,
        "started_at_local": row.opened_at.as_deref().and_then(orkestra_core::local_time_of),
        "closed_at": row.closed_at,
        "opened_by": "user",
        "terminal_id": tid,
        "project_id": Value::Null,
        "pending_approvals": card.as_ref().map(|c| c["pending_approvals"].clone()).unwrap_or(json!(0)),
        "subagents_reported": reported,
        "control_level": tid.map(|t| core.control_level(None, Some(t))),
        "subagents": subs,
        "metrics": measures,
        "card": card,
        "children": [],
    });
    if let Some(t) = tid {
        hands_mark(core, d, &mut node, t);
        browser_mark(core, d, &mut node, t);
        crate::agent_tools::tree_mark(core, d, &mut node, t);
    }
    node
}

/// The whole tree (tree.show).
pub fn build_tree(core: &Core, d: &Daemon, include_done: bool) -> Value {
    let projs = projects(core);
    let han = han_node(core, d);
    let han_tid = han["terminal_id"].as_u64().map(|t| t as TerminalId);
    let opened_by = opened_by_of(core);
    let mut sessions: Vec<Session> = Vec::new();
    let mut helper_terms: std::collections::HashSet<TerminalId> = Default::default();

    // Helpers (running and, with include_done, finished).
    for r in helpers::rows(core, "ORDER BY started_at", &[]).unwrap_or_default() {
        helper_terms.insert(r.terminal_id);
        let card = helpers::card(core, d, &r);
        let state = tree_state(card["state"].as_str().unwrap_or(""));
        if !include_done && matches!(state, "done" | "error" | "closed") {
            continue;
        }
        let live = d.pty.get(r.terminal_id).ok().map(|i| d.terminal_json(core, &i));
        let status = live.as_ref().and_then(|t| t["agent_status"].as_str().map(str::to_string));
        let project = r.project_id.clone().or_else(|| project_of_cwd(&projs, &r.cwd));
        let pending = live.as_ref().map(|t| t["pending_approvals"].clone()).unwrap_or(json!(0));
        let subs = subagents(core, r.terminal_id, include_done);
        let reported = reports_children(d, Some(&r.program));
        let hm = d.meta_of(r.terminal_id);
        let ended = r.ended_at.as_deref().map(helpers::ms_of);
        let measures = metrics(core, d, &hm, Some(&r.program), r.account.as_deref(), helpers::ms_of(&r.started_at), ended, reported.then_some(subs.as_slice()));
        let node = json!({
            "id": format!("h:{}", r.helper_id),
            "kind": "helper",
            "name": r.name,
            "program": r.program,
            "model": r.model,
            "state": state,
            "doing": status.or_else(|| first_line(&r.brief)).unwrap_or_default(),
            "started_at": r.started_at,
            "started_at_local": orkestra_core::local_time_of(&r.started_at),
            "opened_by": if Some(r.parent) == Some(han_tid) && han_tid.is_some() { json!("han") } else { json!(r.started_by) },
            "terminal_id": r.terminal_id,
            "helper_id": r.helper_id,
            "project_id": project,
            "pending_approvals": pending,
            "subagents_reported": reported,
            "control_level": core.control_level(project.as_deref(), Some(r.terminal_id)),
            "subagents": subs,
            "metrics": measures,
            "card": { "helper": card, "terminal": live },
            "children": [],
        });
        let mut node = node;
        hands_mark(core, d, &mut node, r.terminal_id);
        browser_mark(core, d, &mut node, r.terminal_id);
        crate::agent_tools::tree_mark(core, d, &mut node, r.terminal_id);
        schedule_mark(core, &mut node);
        sessions.push(Session { node, terminal_id: Some(r.terminal_id), parent: r.parent, project });
    }

    // Agent terminals that are not helpers and not Han. Advisor sessions (adım 5a, §13.4) go
    // under the session they watch, kind `advisor`.
    let mut advisors: Vec<(Option<TerminalId>, Value)> = Vec::new();
    let mut infos = d.pty.list();
    infos.sort_by_key(|i| i.id);
    for info in infos {
        if helper_terms.contains(&info.id) || Some(info.id) == han_tid {
            continue;
        }
        let m = d.meta_of(info.id);
        let Some(program) = m.agent.clone() else { continue };
        let card = d.terminal_json(core, &info);
        let state = if parked(core, d, &m, info.running) { "park" } else { tree_state(card["state"].as_str().unwrap_or("")) };
        if !include_done && state == "done" {
            continue;
        }
        let ended = if info.running { None } else { m.exited_at };
        if m.role.as_deref() == Some("advisor") {
            let started = chrono_of_ms(info.created_at_ms);
            let node = json!({
                "id": format!("a:{}", info.id),
                "kind": "advisor",
                "name": info.title,
                "program": program,
                "model": m.agent_model,
                "state": state,
                "doing": card["agent_status"].as_str().unwrap_or_default(),
                "started_at": started,
                "started_at_local": orkestra_core::local_time_of(&started),
                "opened_by": opened_by.get(&info.id).cloned(),
                "terminal_id": info.id,
                "watches": m.watches,
                "advisor": crate::advisor::tree_info(core, d, info.id),
                "metrics": metrics(core, d, &m, Some(&program), m.account.as_deref(), info.created_at_ms, ended, None),
                "card": card,
                "children": [],
            });
            advisors.push((m.watches, node));
            continue;
        }
        let project = m.project_id.clone().or_else(|| project_of_cwd(&projs, &info.cwd));
        let opener = opened_by.get(&info.id).cloned();
        let parent = opener.as_deref().and_then(parent_of_actor);
        let started = chrono_of_ms(info.created_at_ms);
        let subs = subagents(core, info.id, include_done);
        let reported = reports_children(d, Some(&program));
        let measures = metrics(core, d, &m, Some(&program), m.account.as_deref(), info.created_at_ms, ended, reported.then_some(subs.as_slice()));
        let node = json!({
            "id": format!("t:{}", info.id),
            "kind": "session",
            "name": info.title,
            "program": program,
            "model": m.agent_model,
            "state": state,
            "session_id": m.agent_session,
            "doing": card["agent_status"].as_str().unwrap_or_default(),
            "started_at": started,
            "started_at_local": orkestra_core::local_time_of(&started),
            "opened_by": if parent.is_some() && parent == han_tid { Some("han".to_string()) } else { opener },
            "terminal_id": info.id,
            "helper_id": Value::Null,
            "project_id": project,
            "pending_approvals": card["pending_approvals"],
            "subagents_reported": reported,
            "control_level": core.control_level(project.as_deref(), Some(info.id)),
            "subagents": subs,
            "metrics": measures,
            "card": card,
            "children": [],
        });
        let mut node = node;
        hands_mark(core, d, &mut node, info.id);
        browser_mark(core, d, &mut node, info.id);
        crate::agent_tools::tree_mark(core, d, &mut node, info.id);
        schedule_mark(core, &mut node);
        sessions.push(Session { node, terminal_id: Some(info.id), parent, project });
    }

    // Nesting: a session goes under its opener when both work in the same project.
    let index: HashMap<TerminalId, usize> = sessions.iter().enumerate().filter_map(|(i, s)| s.terminal_id.map(|t| (t, i))).collect();
    let mut kids: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for (i, sess) in sessions.iter().enumerate() {
        let up = sess.parent.and_then(|p| index.get(&p).copied()).filter(|&pi| pi != i && sessions[pi].project == sess.project);
        match up {
            Some(pi) => kids.entry(pi).or_default().push(i),
            None => roots.push(i),
        }
    }
    // An advisor whose watched session is not in the tree (closed, or Han) is kept apart.
    let mut watchers: HashMap<usize, Vec<Value>> = HashMap::new();
    let mut han = han;
    let mut stray_advisors: Vec<Value> = Vec::new();
    for (watched, node) in advisors {
        match watched {
            Some(w) if index.contains_key(&w) => watchers.entry(index[&w]).or_default().push(node),
            Some(w) if Some(w) == han_tid => {
                if let Some(a) = han["children"].as_array_mut() {
                    a.push(node);
                }
            }
            _ => stray_advisors.push(node),
        }
    }
    fn assemble(i: usize, sessions: &[Session], kids: &HashMap<usize, Vec<usize>>, watchers: &HashMap<usize, Vec<Value>>, depth: usize) -> Value {
        let mut node = sessions[i].node.clone();
        if depth < 32 {
            let mut children: Vec<Value> = kids.get(&i).into_iter().flatten().map(|&k| assemble(k, sessions, kids, watchers, depth + 1)).collect();
            children.extend(watchers.get(&i).cloned().unwrap_or_default());
            node["children"] = Value::Array(children);
        }
        node
    }
    let mut by_project: HashMap<Option<String>, Vec<Value>> = HashMap::new();
    for &i in &roots {
        by_project.entry(sessions[i].project.clone()).or_default().push(assemble(i, &sessions, &kids, &watchers, 0));
    }
    let count = |want: &str| sessions.iter().filter(|s| s.node["state"] == want).count() + usize::from(han["state"] == want);
    let projects_json: Vec<Value> = projs
        .iter()
        .map(|p| {
            json!({
                "id": format!("p:{}", p.id),
                "kind": "project",
                "project_id": p.id,
                "name": p.name,
                "path": p.path.replace('\\', "/"),
                "sessions": by_project.remove(&Some(p.id.clone())).unwrap_or_default(),
            })
        })
        .collect();
    // A session whose project was removed falls under "no project".
    let mut unassigned = by_project.remove(&None).unwrap_or_default();
    for (_, v) in by_project {
        unassigned.extend(v);
    }
    unassigned.extend(stray_advisors);
    json!({
        "han": han,
        "projects": projects_json,
        "unassigned": unassigned,
        "counts": { "running": count("running"), "waiting": count("waiting") + count("asking"), "total": sessions.len() },
        "at": orkestra_core::now_rfc3339(),
    })
}

fn chrono_of_ms(ms: u64) -> String {
    // RFC 3339 in UTC from milliseconds since 1970, without a date crate.
    let secs = (ms / 1000) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Civil date from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Record who opened a terminal (agent.launch, terminal.open): the tree nests by it.
pub fn note_opener(core: &Core, tid: TerminalId, actor: &str) {
    let _ = core.store.with_conn(|c| c.execute("UPDATE terminals SET opened_by = ?1 WHERE terminal_id = ?2", params![actor, tid]));
}

/// Han's default folder: `han.cwd`, else the user's folder.
fn han_cwd(core: &Core) -> PathBuf {
    match core.setting("han.cwd", None).as_str().map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => PathBuf::from(c),
        None => std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| core.home.clone()),
    }
}

/// Re-send `tree.changed` after any event that changes the tree. Sleeps on the event stream.
pub fn spawn_watcher(core: Arc<Core>) {
    let mut rx = core.subscribe();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    let setting = ev.kind == "settings.changed" && ev.data["key"].as_str().is_some_and(|k| TREE_SETTINGS.contains(&k));
                    if TREE_CAUSES.contains(&ev.kind.as_str()) || setting {
                        core.signal("tree.changed", json!({ "cause": ev.kind }));
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => core.signal("tree.changed", json!({ "cause": "lagged" })),
                Err(_) => break,
            }
        }
    });
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.sync_handler("tree.show", move |ctx, p| {
        let include_done = p.get("include_done").and_then(Value::as_bool).unwrap_or(true);
        Ok(build_tree(&ctx.core, &dd, include_done))
    });

    let dd = d.clone();
    b.sync_handler("han.show", move |ctx, _p| Ok(han_node(&ctx.core, &dd)));

    let dd = d.clone();
    b.sync_handler("han.open", move |ctx, p| {
        let core = &ctx.core;
        let _guard = dd.launch_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tid) = han_terminal(core, &dd) {
            let term = dd.pty.get(tid).map(|i| dd.terminal_json(core, &i)).unwrap_or(Value::Null);
            return Ok(json!({ "han": han_node(core, &dd), "opened": false, "terminal": term }));
        }
        crate::commands::check_limit(core, &dd)?;
        let program = crate::ozellik::resolve_program(core, &dd, s(&p, "program"), "han.program", None)?;
        let model_in = s(&p, "model").map(str::to_string).or_else(|| core.setting("han.model", None).as_str().filter(|v| !v.is_empty()).map(str::to_string));
        let effort_in = s(&p, "effort").map(str::to_string).or_else(|| core.setting("han.effort", None).as_str().filter(|v| !v.is_empty()).map(str::to_string));
        let (model, effort, tier) = crate::commands::pick_model(core, &program, None, None, model_in.as_deref(), effort_in.as_deref())?;
        let cwd = han_cwd(core);
        if !cwd.is_dir() {
            return Err(CmdError::not_found(format!("Han's folder does not exist: {} (setting han.cwd)", cwd.display())));
        }
        let name = core.setting("han.name", None).as_str().unwrap_or("Han").to_string();
        let out = launch_agent(
            core,
            &dd,
            AgentLaunch {
                program: &program,
                project_id: None,
                cwd: Some(cwd.clone()),
                model,
                effort,
                tier,
                helper: None,
                member: None,
                session: None,
                resume: false,
                title: Some(name),
                id: None,
                account: None,
                use_selected: true,
                plain: false,
                extra_args: Vec::new(),
            },
        )?;
        let tid = out["terminal"]["id"].as_u64().unwrap_or(0) as TerminalId;
        let now = orkestra_core::now_rfc3339();
        core.store.with_conn(|c| {
            c.execute(
                "INSERT OR REPLACE INTO han(id, terminal_id, program, model, effort, cwd, session, opened_at, closed_at) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
                params![tid, program, out["model"].as_str(), out["effort"].as_str(), slash(&cwd), out["session_id"].as_str(), now],
            )?;
            c.execute("UPDATE terminals SET role = 'han', opened_by = ?1 WHERE terminal_id = ?2", params![ctx.actor.as_str(), tid])
        })?;
        core.emit("han.changed", json!({ "terminal_id": tid, "state": "running" }));
        Ok(json!({ "han": han_node(core, &dd), "opened": true, "terminal": out["terminal"] }))
    });

    let dd = d.clone();
    b.sync_handler("agent.child.report", move |ctx, p| {
        let core = &ctx.core;
        // Only from the session's own terminal lineage: the core found the caller in the
        // process tree of that terminal. A declaration is not enough.
        let Some(own) = ctx.actor.terminal() else {
            return Err(CmdError::new(
                "denied",
                format!("a sub agent is reported only from inside the session's own terminal (its hook runs there); this caller is {}", ctx.actor.as_str()),
            ));
        };
        if let Some(asked) = p.get("terminal_id").and_then(Value::as_u64) {
            if asked as TerminalId != own {
                return Err(CmdError::new("denied", format!("a session reports only its own sub agents: you are terminal {own}, not {asked}")));
            }
        }
        if dd.meta_of(own).agent.is_none() {
            return Err(CmdError::new("denied", format!("terminal {own} is not an agent session; only an agent session has sub agents")));
        }
        let event = s(&p, "event").unwrap_or("");
        let child: String = s(&p, "child_id").unwrap_or("").chars().take(120).collect();
        if child.is_empty() {
            return Err(CmdError::bad_params("child_id is required"));
        }
        let clean = |k: &str, n: usize| s(&p, k).map(|v| v.replace(['\r', '\n'], " ").chars().take(n).collect::<String>());
        let (name, task) = (clean("name", 80), clean("task", 200));
        let now = orkestra_core::now_rfc3339();
        core.store.with_conn(|c| match event {
            "started" => c.execute(
                "INSERT INTO subagents(terminal_id, child_id, name, task, state, started_at) VALUES (?1, ?2, ?3, ?4, 'running', ?5)
                 ON CONFLICT(terminal_id, child_id) DO UPDATE SET name = COALESCE(excluded.name, name), task = COALESCE(excluded.task, task)
                 WHERE state = 'running'",
                params![own, child, name, task, now],
            ),
            _ => c.execute(
                "INSERT INTO subagents(terminal_id, child_id, name, task, state, started_at, ended_at) VALUES (?1, ?2, ?3, ?4, 'done', ?5, ?5)
                 ON CONFLICT(terminal_id, child_id) DO UPDATE SET state = 'done', ended_at = excluded.ended_at",
                params![own, child, name, task, now],
            ),
        })?;
        // MIMARI §13.5: a finished sub agent is not brought back by a late "started" report;
        // the answer gives the state the tree shows.
        let state: String = core
            .store
            .with_conn(|c| c.query_row("SELECT state FROM subagents WHERE terminal_id = ?1 AND child_id = ?2", params![own, child], |r| r.get(0)))
            .unwrap_or_else(|_| "unknown".into());
        core.emit("agent.child", json!({ "terminal_id": own, "child_id": child, "event": event, "name": name }));
        Ok(json!({ "terminal_id": own, "child_id": child, "event": event, "state": state }))
    });
}
