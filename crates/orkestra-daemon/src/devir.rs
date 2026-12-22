//! Adım 3: remaining usage threshold, handover to a backup target, news records.
//!
//! - Threshold (karar 4): remaining = 100 − `used_percentage`. Trigger (a) is a quota report
//!   (`usage.report`) of a window whose reset time is in the future and whose remaining share is
//!   at or below `usage.stop_remaining_percent`; trigger (b) is a limit marker of the agent
//!   definition (`status_markers.limit`) seen on an agent's screen. The state is computed on
//!   each event (report, marker, launch, card); nothing polls and no timer runs: a passed reset
//!   time simply stops counting.
//! - At the threshold (karar 5): new agents and helpers of the program are refused or go to the
//!   backup target; running helpers are handed over or stopped; the user's own agent terminal is
//!   not closed, its card warns; every situation writes a news record.
//! - Handover (karar 6, 7): close the process tree, write the handover note, open the same task
//!   on the target, link the two cards. A task goes to a target at most once.
//! - News records (karar 8): `notice.list`, `notice.close`, event `notice.created`.

use crate::commands::{self, Daemon};
use crate::gitfs::{self, slash};
use crate::helpers::{self, Row, StartReq};
use orkestra_core::settings::{Target, parse_chain, parse_target};
use orkestra_core::{Actor, CmdError, Core, CoreBuilder};
use orkestra_pty::TerminalId;
use rusqlite::params;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

// ---------------------------------------------------------------------------------------------
// Threshold
// ---------------------------------------------------------------------------------------------

/// A program (and account) at or below the threshold, and why.
#[derive(Clone, Debug)]
pub struct Low {
    /// `five_hour`, `seven_day` or `marker`.
    pub window: String,
    pub used: Option<f64>,
    pub remaining: Option<f64>,
    /// Unix seconds; None for a marker (the screen gives no reset time).
    pub resets_at: Option<u64>,
    /// `status_line` (trigger a) or `marker` (trigger b).
    pub source: &'static str,
    pub marker: Option<String>,
    pub threshold: i64,
    /// Who reported it (Han kararı tur 2, karar 2): `actor` and `terminal_id` of the report,
    /// or the helper terminal whose screen showed the marker.
    pub reporter: Value,
}

impl Low {
    pub fn json(&self, core: &Core) -> Value {
        let resets_utc = self.resets_at.map(|x| orkestra_core::rfc3339(x * 1000));
        json!({
            "window": self.window,
            "used_percentage": self.used,
            "remaining_percentage": self.remaining,
            "threshold": self.threshold,
            "resets_at": self.resets_at,
            "resets_at_local": resets_utc.as_deref().and_then(orkestra_core::local_time_of),
            "source": self.source,
            "marker": self.marker,
            "reporter": self.reporter,
            "message": self.message(core),
        })
    }

    /// One sentence: why the program stops and until when.
    pub fn message(&self, core: &Core) -> String {
        let resets = self
            .resets_at
            .and_then(|x| orkestra_core::local_time_of(&orkestra_core::rfc3339(x * 1000)))
            .unwrap_or_else(|| core.text("limit.reset_unknown"));
        match self.source {
            "marker" => core
                .text("limit.reason_marker")
                .replace("{marker}", self.marker.as_deref().unwrap_or(""))
                .replace("{resets}", &resets),
            _ => core
                .text("limit.reason_report")
                .replace("{window}", &self.window)
                .replace("{remaining}", &format!("{:.1}", self.remaining.unwrap_or(0.0)))
                .replace("{threshold}", &self.threshold.to_string())
                .replace("{resets}", &resets),
        }
    }

    /// Same window and same reset time = same threshold event (one news record).
    fn dedupe(&self, program: &str, account: Option<&str>) -> String {
        let at = match (self.resets_at, &self.marker) {
            (Some(r), _) => r.to_string(),
            (None, Some(m)) => format!("marker:{m}"),
            _ => String::new(),
        };
        format!("threshold:{program}:{}:{}:{at}", account.unwrap_or(""), self.window)
    }
}

pub fn threshold(core: &Core) -> i64 {
    core.setting("usage.stop_remaining_percent", None).as_i64().unwrap_or(8)
}

fn key(program: &str, account: Option<&str>) -> (String, String) {
    (program.to_string(), account.unwrap_or("").to_string())
}

/// Trigger (a): the last report of (program, account) has a window whose reset time is in
/// the future and whose remaining share is at or below the threshold. No report, no reset
/// time or a passed reset time: None. The lowest remaining window wins.
pub fn below_report(core: &Core, d: &Daemon, program: &str, account: Option<&str>) -> Option<Low> {
    let rep = d.usage_reports.lock().unwrap_or_else(|e| e.into_inner()).get(&key(program, account)).cloned()?;
    // Karar 6 (tur 2): usage.limit_clear lifted this report by hand; the next report counts.
    if rep["cleared_at"].is_string() {
        return None;
    }
    let reporter = json!({ "actor": rep["reporter"], "terminal_id": rep["reporter_terminal"] });
    let now_s = orkestra_core::now_ms() / 1000;
    let t = threshold(core);
    let mut best: Option<Low> = None;
    for w in ["five_hour", "seven_day"] {
        let win = &rep[w];
        let (Some(used), Some(resets)) = (win["used_percentage"].as_f64(), win["resets_at"].as_u64()) else { continue };
        if resets <= now_s {
            continue;
        }
        let remaining = 100.0 - used;
        if remaining <= t as f64 && best.as_ref().is_none_or(|b| b.remaining.unwrap_or(100.0) > remaining) {
            best = Some(Low {
                window: w.to_string(),
                used: Some(used),
                remaining: Some(remaining),
                resets_at: Some(resets),
                source: "status_line",
                marker: None,
                threshold: t,
                reporter: reporter.clone(),
            });
        }
    }
    best
}

/// Karar 6 (tur 2): a marker has no reset time of its own. It lapses when a reported window
/// that was running when the marker was seen (its reset time is after the marker) has reset.
/// The earliest such reset counts; if the program is still limited, its screen shows the
/// marker again and the threshold fires again.
fn marker_lapsed(d: &Daemon, program: &str, account: Option<&str>, mark: &Value) -> bool {
    let Some(at) = mark["at_s"].as_u64() else { return false };
    let Some(rep) = d.usage_reports.lock().unwrap_or_else(|e| e.into_inner()).get(&key(program, account)).cloned() else { return false };
    let now_s = orkestra_core::now_ms() / 1000;
    ["five_hour", "seven_day"].iter().filter_map(|w| rep[*w]["resets_at"].as_u64()).filter(|r| *r > at).min().is_some_and(|r| r <= now_s)
}

/// The threshold state of (program, account) now: trigger (a), else trigger (b).
pub fn below(core: &Core, d: &Daemon, program: &str, account: Option<&str>) -> Option<Low> {
    // INT-006: the threshold belongs to the usage feature; off, nothing is below it.
    if !core.feature_on("usage") {
        return None;
    }
    if let Some(l) = below_report(core, d, program, account) {
        return Some(l);
    }
    let mark = d.limit_marks.lock().unwrap_or_else(|e| e.into_inner()).get(&key(program, account)).cloned()?;
    if marker_lapsed(d, program, account, &mark) {
        d.limit_marks.lock().unwrap_or_else(|e| e.into_inner()).remove(&key(program, account));
        return None;
    }
    Some(Low {
        window: "marker".into(),
        used: None,
        remaining: None,
        resets_at: None,
        source: "marker",
        marker: mark["marker"].as_str().map(str::to_string),
        threshold: threshold(core),
        reporter: json!({ "actor": "screen", "terminal_id": mark["terminal_id"] }),
    })
}

/// Called by usage.report after a quota report was stored. A report that is not below the
/// threshold lifts a marker of the same (program, account) (Han'a kalan karar: the marker has
/// no reset time). At the threshold the enforcement runs detached on the blocking pool, so
/// the status line gets its answer at once. Returns the threshold state for the answer.
pub fn on_report(core: &Arc<Core>, d: &Arc<Daemon>, program: &str, account: Option<&str>) -> Value {
    match below_report(core, d, program, account) {
        None => {
            d.limit_marks.lock().unwrap_or_else(|e| e.into_inner()).remove(&key(program, account));
            if revert_policy(core) == "on_reset" {
                returned(core, program, account);
            }
            Value::Null
        }
        Some(low) => {
            let v = low.json(core);
            let (c, dd, p, a) = (core.clone(), d.clone(), program.to_string(), account.map(str::to_string));
            match tokio::runtime::Handle::try_current() {
                Ok(h) => {
                    h.spawn_blocking(move || enforce(&c, &dd, &p, a.as_deref(), &low, None));
                }
                Err(_) => enforce(core, d, program, account, &low, None),
            }
            v
        }
    }
}

/// Trigger (b): a limit marker appeared on terminal `id`'s screen. Han kararı (tur 2, karar
/// 2): only the program's own helper terminals are watched (agent.launch sets the watch only
/// for a helper); a marker from any other terminal is ignored here as well.
pub fn on_marker(core: &Arc<Core>, d: &Arc<Daemon>, id: TerminalId, marker: &str) {
    if !core.feature_on("usage") {
        return;
    }
    let m = d.meta_of(id);
    let Some(program) = m.agent.clone() else { return };
    if m.helper_id.is_none() {
        return;
    }
    let account = m.account.clone();
    d.limit_marks.lock().unwrap_or_else(|e| e.into_inner()).insert(
        key(&program, account.as_deref()),
        json!({ "marker": marker, "terminal_id": id, "at": orkestra_core::now_rfc3339(), "at_s": orkestra_core::now_ms() / 1000 }),
    );
    core.emit("usage.limit_marker", json!({ "terminal_id": id, "program": program, "account": account, "marker": marker }));
    if let Some(low) = below(core, d, &program, account.as_deref()) {
        enforce(core, d, &program, account.as_deref(), &low, m.helper_id.as_deref());
    }
}

/// Karar 5: hand over or stop the running helpers of (program, account), write the news
/// records. `also` is a helper whose own screen showed the marker: it is handled even when its
/// process already ended (a program usually exits after its limit message).
pub fn enforce(core: &Core, d: &Daemon, program: &str, account: Option<&str>, low: &Low, also: Option<&str>) {
    let mut list: Vec<Row> = helpers::rows(core, "WHERE state = 'running' AND program = ?1", &[&program])
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.account.as_deref().unwrap_or("") == account.unwrap_or(""))
        .collect();
    if let Some(hid) = also {
        if !list.iter().any(|r| r.helper_id == hid) {
            if let Ok(Some(r)) = helpers::rows(core, "WHERE helper_id = ?1", &[&hid]).map(|mut v| v.pop()) {
                if matches!(r.state.as_str(), "running" | "error" | "done_no_result") && r.handed_over_to.is_none() {
                    list.push(r);
                }
            }
        }
    }
    // The user's own agents of this program keep running (karar 5c); their cards warn.
    let own_agents: Vec<Value> = {
        let meta = d.meta.lock().unwrap_or_else(|e| e.into_inner());
        d.pty
            .list()
            .into_iter()
            .filter(|i| i.running)
            .filter(|i| {
                meta.get(&i.id).is_some_and(|m| {
                    m.helper_id.is_none() && m.agent.as_deref() == Some(program) && m.account.as_deref().unwrap_or("") == account.unwrap_or("")
                })
            })
            .map(|i| json!({ "terminal_id": i.id, "title": i.title }))
            .collect()
    };
    let mut actions = Vec::new();
    for r in &list {
        actions.push(auto_handover(core, d, r, low));
    }
    let title = core.text("notice.threshold_title").replace("{program}", &label_of(program, account));
    let by = match (low.reporter["actor"].as_str(), low.reporter["terminal_id"].as_u64()) {
        (Some("screen"), Some(t)) => core.text("notice.reported_by_screen").replace("{terminal}", &t.to_string()),
        (Some(a), Some(t)) => core.text("notice.reported_by_terminal").replace("{actor}", a).replace("{terminal}", &t.to_string()),
        (Some(a), None) => core.text("notice.reported_by_user").replace("{actor}", a),
        _ => String::new(),
    };
    let body = format!(
        "{} {} {}",
        low.message(core),
        core.text("notice.threshold_body").replace("{helpers}", &list.len().to_string()).replace("{agents}", &own_agents.len().to_string()),
        by
    )
    .trim_end()
    .to_string();
    let data = json!({ "limit": low.json(core), "helpers": actions, "agents_kept": own_agents, "reported_by": low.reporter });
    // One record per threshold event; a later event with helpers to handle writes again.
    let dedupe = if actions.is_empty() { Some(low.dedupe(program, account)) } else { None };
    notice(core, "threshold", Some(program), account, dedupe.as_deref(), &title, &body, data);
}

fn label_of(program: &str, account: Option<&str>) -> String {
    match account {
        Some(a) if !a.is_empty() => format!("{program}@{a}"),
        _ => program.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// Targets
// ---------------------------------------------------------------------------------------------

/// Some(()) when `program` has a tier table that holds `tier`.
pub fn tier_table(core: &Core, program: &str, tier: Option<&str>) -> Option<()> {
    let tier = tier?;
    let key = format!("agents.{program}.tiers");
    core.settings_schema.get(&key)?;
    let rows = orkestra_core::settings::parse_tiers(core.setting(&key, None).as_str().unwrap_or("")).ok()?;
    rows.iter().any(|r| r.tier == tier).then_some(())
}

/// Whether a target can take a task now: its definition exists (with a [helper] section for a
/// helper), its program is found, its account exists, it is not below the threshold and the
/// task has not been on it. Ok = the account it would use.
pub fn eligible(core: &Core, d: &Daemon, t: &Target, need_helper: bool, visited: &[(String, String)]) -> Result<Option<String>, String> {
    let def = d.find_agent(&t.program)?;
    if need_helper && def.helper.is_none() {
        return Err(format!("{} has no [helper] section", t.program));
    }
    orkestra_pty::resolve_program(&orkestra_pty::OpenOptions { program: Some(def.program.clone()), ..Default::default() })
        .map_err(|_| format!("program {} is not found on this computer", def.program))?;
    let account = match &t.account {
        Some(a) => {
            let (_, path) = commands::account_row(core, &t.program, a).map_err(|e| e.message)?;
            if !Path::new(&path).is_dir() {
                return Err(format!("the folder of account {a} does not exist"));
            }
            Some(a.clone())
        }
        None => commands::selected_account(core, &t.program).map_err(|e| e.message)?,
    };
    if visited.contains(&key(&t.program, account.as_deref())) {
        return Err(format!("this task was already on {}", label_of(&t.program, account.as_deref())));
    }
    if let Some(low) = below(core, d, &t.program, account.as_deref()) {
        return Err(format!("{} is below the threshold itself ({})", label_of(&t.program, account.as_deref()), low.message(core)));
    }
    Ok(account)
}

/// The first eligible target of handover.chain, with the reasons the others were skipped.
fn first_eligible(core: &Core, d: &Daemon, need_helper: bool, visited: &[(String, String)]) -> (Option<(Target, Option<String>)>, Vec<Value>) {
    let chain = parse_chain(core.setting("handover.chain", None).as_str().unwrap_or("")).unwrap_or_default();
    let mut skipped = Vec::new();
    for t in chain {
        match eligible(core, d, &t, need_helper, visited) {
            Ok(acc) => return (Some((t, acc)), skipped),
            Err(why) => skipped.push(json!({ "target": t.label(), "why": why })),
        }
    }
    (None, skipped)
}

fn handover_on(core: &Core) -> bool {
    core.feature_on("handover")
}

/// Karar 5a for agent.launch and helper.start: Ok(None) = launch as asked; Ok(Some) = the
/// program is below the threshold and the launch goes to this target (its account filled in);
/// Err = refused with the reason and the reset time.
pub fn gate(core: &Core, d: &Daemon, program: &str, account: Option<&str>, need_helper: bool) -> Result<Option<(Target, Low)>, CmdError> {
    let Some(low) = below(core, d, program, account) else { return Ok(after_limit(core, d, program, account, need_helper)) };
    let visited = vec![key(program, account)];
    let (found, skipped) = if handover_on(core) { first_eligible(core, d, need_helper, &visited) } else { (None, vec![]) };
    if let Some((mut t, acc)) = found {
        t.account = acc;
        return Ok(Some((t, low)));
    }
    let why = if !handover_on(core) {
        core.text("limit.handover_off")
    } else if skipped.is_empty() {
        core.text("limit.no_chain")
    } else {
        let list: Vec<String> = skipped.iter().map(|s| format!("{} ({})", s["target"].as_str().unwrap_or(""), s["why"].as_str().unwrap_or(""))).collect();
        core.text("limit.no_target").replace("{list}", &list.join("; "))
    };
    let msg = core
        .text("limit.refused")
        .replace("{program}", &label_of(program, account))
        .replace("{reason}", &low.message(core))
        .replace("{why}", &why);
    Err(CmdError::new("usage_limit", msg))
}

// ---------------------------------------------------------------------------------------------
// Backup trigger and return (adım 5a, MIMARI §13.6)
// ---------------------------------------------------------------------------------------------

/// `handover.revert`: `on_reset` (default) or `never`.
fn revert_policy(core: &Core) -> String {
    core.setting("handover.revert", None).as_str().unwrap_or("on_reset").to_string()
}

/// `handover.trigger = "any"`: a helper whose program ends with an error code is handed over
/// too (default `limit`: only at the quota threshold).
pub fn trigger_any(core: &Core) -> bool {
    handover_on(core) && core.setting("handover.trigger", None).as_str() == Some("any")
}

/// The newest threshold record of (program, account): (notice id, its `limit` data). With
/// `open_only` a record the user closed does not count.
fn threshold_record(core: &Core, program: &str, account: Option<&str>, open_only: bool) -> Option<(String, Value)> {
    let open = if open_only { " AND closed_at IS NULL" } else { "" };
    let sql = format!("SELECT notice_id, data FROM notices WHERE kind = 'threshold' AND program = ?1 AND COALESCE(account, '') = ?2{open} ORDER BY created_at DESC LIMIT 1");
    core.store
        .with_conn(|c| {
            c.query_row(
                &sql,
                params![program, account.unwrap_or("")],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
        })
        .ok()
        .map(|(id, data)| (id, serde_json::from_str::<Value>(&data).map(|v| v["limit"].clone()).unwrap_or(Value::Null)))
}

/// On a launch or a report while (program, account) is not below the threshold: with
/// `on_reset` new work opens on the program again (the gate lets it through) and one news
/// record per threshold record says so; with `never` new work keeps going to the backup
/// target while the threshold record is open (closing the record ends it). No timer: this
/// runs on the next launch or report.
fn after_limit(core: &Core, d: &Daemon, program: &str, account: Option<&str>, need_helper: bool) -> Option<(Target, Low)> {
    if revert_policy(core) != "never" {
        returned(core, program, account);
        return None;
    }
    let (_, limit) = threshold_record(core, program, account, true)?;
    if !handover_on(core) {
        return None;
    }
    let (found, _) = first_eligible(core, d, need_helper, &[key(program, account)]);
    let (mut t, acc) = found?;
    t.account = acc;
    let low = Low {
        window: limit["window"].as_str().unwrap_or("").to_string(),
        used: limit["used_percentage"].as_f64(),
        remaining: limit["remaining_percentage"].as_f64(),
        resets_at: limit["resets_at"].as_u64(),
        source: if limit["source"] == "marker" { "marker" } else { "status_line" },
        marker: limit["marker"].as_str().map(str::to_string),
        threshold: limit["threshold"].as_i64().unwrap_or_else(|| threshold(core)),
        reporter: json!({ "actor": "handover.revert", "terminal_id": Value::Null, "policy": "never" }),
    };
    Some((t, low))
}

/// `on_reset`: the news record "back on the main program", once for the newest threshold
/// record, also when the user closed that record before the reset.
fn returned(core: &Core, program: &str, account: Option<&str>) {
    let Some((tid, limit)) = threshold_record(core, program, account, false) else { return };
    let dedupe = format!("revert:{tid}");
    let seen: i64 = core.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM notices WHERE dedupe = ?1", params![dedupe], |r| r.get(0))).unwrap_or(1);
    if seen > 0 {
        return;
    }
    let label = label_of(program, account);
    let title = core.text("notice.revert_title").replace("{program}", &label);
    let body = core.text("notice.revert_body").replace("{program}", &label);
    notice(core, "revert", Some(program), account, Some(&dedupe), &title, &body, json!({ "threshold_notice": tid, "limit": limit, "policy": "on_reset" }));
}

/// `handover.trigger = "any"` (MIMARI §13.6): helper `helper_id` ended with error code `code`;
/// hand its task to the first eligible target of `handover.chain`, as at the threshold. No
/// eligible target: a news record says why; the card stays `error`.
pub fn on_program_error(core: &Core, d: &Daemon, helper_id: &str, code: Option<i64>) {
    if !trigger_any(core) || !handover_on(core) {
        return;
    }
    let Ok(Some(r)) = helpers::rows(core, "WHERE helper_id = ?1", &[&helper_id]).map(|mut v| v.pop()) else { return };
    if r.state != "error" || r.handed_over_to.is_some() {
        return;
    }
    let reason = core.text("handover.program_error").replace("{code}", &code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()));
    let (found, skipped) = first_eligible(core, d, true, &visited_of(core, &r));
    match found {
        Some((t, _)) => {
            let _ = handover(core, d, &r, &t, &Actor::system(), &reason);
        }
        None => {
            let why = if skipped.is_empty() { core.text("limit.no_chain") } else { core.text("limit.no_target").replace("{list}", &skipped.len().to_string()) };
            let title = core.text("notice.error_no_handover_title").replace("{name}", &r.name);
            notice(core, "handover_failed", Some(&r.program), r.account.as_deref(), None, &title, &format!("{reason} {why}"), json!({ "helper_id": r.helper_id, "stopped": false, "exit_code": code, "skipped": skipped }));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Handover
// ---------------------------------------------------------------------------------------------

/// Every (program, account) the task of `r` has been on, the original included.
fn visited_of(core: &Core, r: &Row) -> Vec<(String, String)> {
    let root = r.chain_root.clone().unwrap_or_else(|| r.helper_id.clone());
    let mut out: Vec<(String, String)> = helpers::rows(core, "WHERE chain_root = ?1 OR helper_id = ?1", &[&root])
        .unwrap_or_default()
        .iter()
        .map(|x| key(&x.program, x.account.as_deref()))
        .collect();
    out.push(key(&r.program, r.account.as_deref()));
    out
}

/// Automatic handling of one helper at the threshold: handover to the first eligible target,
/// else stop. Returns what happened (for the threshold record).
fn auto_handover(core: &Core, d: &Daemon, r: &Row, low: &Low) -> Value {
    let reason = low.message(core);
    let (found, skipped) = if handover_on(core) { first_eligible(core, d, true, &visited_of(core, r)) } else { (None, vec![]) };
    let Some((t, _)) = found else {
        let why = if handover_on(core) { core.text("limit.no_target").replace("{list}", &skipped.len().to_string()) } else { core.text("limit.handover_off") };
        let _ = helpers::end_card(core, d, r, "stopped", &format!("threshold: {reason}"));
        let title = core.text("notice.stopped_title").replace("{name}", &r.name);
        let body = format!("{reason} {why}");
        notice(core, "handover_failed", Some(&r.program), r.account.as_deref(), None, &title, &body, json!({ "helper_id": r.helper_id, "stopped": true, "skipped": skipped }));
        return json!({ "helper_id": r.helper_id, "name": r.name, "action": "stopped", "why": why, "skipped": skipped });
    };
    match handover(core, d, r, &t, &Actor::system(), &reason) {
        Ok(v) => json!({ "helper_id": r.helper_id, "name": r.name, "action": "handed_over", "to": v["helper"]["name"], "target": t.label() }),
        Err(e) => json!({ "helper_id": r.helper_id, "name": r.name, "action": "stopped", "why": e.message }),
    }
}

/// Last `n` lines of a text.
fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(dir).args(args).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim_end().to_string(),
        Ok(o) => format!("(git {}: {})", args.join(" "), String::from_utf8_lossy(&o.stderr).trim()),
        Err(e) => format!("(git could not start: {e})"),
    }
}

/// The handover note (karar 6): task file, elapsed time, the last 200 lines of the terminal,
/// the result file's state and, when the working folder is a repository, `git status --short`
/// and `git diff --stat`.
fn note_text(core: &Core, r: &Row, screen: &str, target: &Target, reason: &str) -> String {
    let elapsed_s = orkestra_core::now_ms().saturating_sub(helpers::ms_of(&r.started_at)) / 1000;
    let result = Path::new(&r.result);
    let result_state = match std::fs::metadata(result) {
        Ok(m) => format!("{} ({} bayt)", core.text("handover.result_exists"), m.len()),
        Err(_) => core.text("handover.result_missing"),
    };
    let cwd = Path::new(&r.cwd);
    let repo = if gitfs::locate(cwd).is_some() {
        format!(
            "## git status --short\n\n```\n{}\n```\n\n## git diff --stat\n\n```\n{}\n```\n",
            git_out(cwd, &["status", "--short"]),
            git_out(cwd, &["diff", "--stat"])
        )
    } else {
        format!("{}\n", core.text("handover.not_a_repo"))
    };
    format!(
        "# {title}\n\n- {task}: {brief}\n- {folder}: {cwd}\n- {from}: {name} ({program}{model})\n- {to}: {target}\n- {why}: {reason}\n- {elapsed}: {m} dk {s} sn\n- {res}: {result} — {result_state}\n\n{repo}\n## {dump}\n\n```\n{screen}\n```\n",
        title = core.text("handover.note_title"),
        task = core.text("handover.task"),
        brief = r.brief,
        folder = core.text("handover.folder"),
        cwd = r.cwd,
        from = core.text("handover.from"),
        name = r.name,
        program = r.program,
        model = r.model.as_deref().map(|m| format!(", {m}")).unwrap_or_default(),
        to = core.text("handover.to"),
        target = target.label(),
        why = core.text("handover.why"),
        elapsed = core.text("handover.elapsed"),
        m = elapsed_s / 60,
        s = elapsed_s % 60,
        res = core.text("handover.result"),
        result = r.result,
        dump = core.text("handover.dump"),
        screen = tail_lines(screen, 200),
    )
}

/// A result path that does not exist yet: the old one if the first helper did not write it,
/// else `<stem>-d<n>.md` next to it.
fn free_result(old: &str, n: usize) -> String {
    if !Path::new(old).exists() {
        return old.to_string();
    }
    let p = Path::new(old);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("sonuc");
    let dir = p.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut i = n;
    loop {
        let cand = dir.join(format!("{stem}-d{i}.md"));
        if !cand.exists() {
            return slash(&cand);
        }
        i += 1;
    }
}

/// Karar 6: hand helper `r` over to `t`. Holds the launch lock from the close to the new
/// start, so the new helper takes the old one's place under agents.max_running.
pub(crate) fn handover(core: &Core, d: &Daemon, r: &Row, t: &Target, actor: &Actor, reason: &str) -> Result<Value, CmdError> {
    let visited = visited_of(core, r);
    let account = eligible(core, d, t, true, &visited).map_err(|why| CmdError::conflict(core.text("handover.not_eligible").replace("{target}", &t.label()).replace("{why}", &why)))?;
    let _guard = d.launch_lock.lock().unwrap_or_else(|e| e.into_inner());
    // 1. The terminal dump is read before the close (the terminal is gone afterwards).
    let screen = d.pty.read_screen(r.terminal_id, 200).map(|s| s.text).unwrap_or_default();
    // 2. Close the process tree; the card says handed_over (written before the close).
    // Taşınan gözlem (a): the link to the new helper is written before the state, so the
    // moment a card shows handed_over its target is already there (no targetless state).
    let new_id = helpers::new_helper_id();
    core.store.with_conn(|c| c.execute("UPDATE helpers SET handed_over_to = ?1 WHERE helper_id = ?2", params![new_id, r.helper_id]))?;
    helpers::end_card(core, d, r, "handed_over", &format!("handover to {}: {reason}", t.label()))?;
    // 3. The handover note in the helper's own folder (the result file's folder).
    let dir = Path::new(&r.result).parent().map(Path::to_path_buf).unwrap_or_else(|| core.home.join("helpers").join(&r.helper_id));
    let _ = std::fs::create_dir_all(&dir);
    let note_path: PathBuf = dir.join(format!("devir-{}.md", r.helper_id));
    let note = slash(&note_path);
    std::fs::write(&note_path, note_text(core, r, &screen, t, reason)).map_err(|e| CmdError::internal(format!("cannot write {note}: {e}")))?;
    // 4. The same task and working folder on the target.
    let root = r.chain_root.clone().unwrap_or_else(|| r.helper_id.clone());
    let depth = helpers::rows(core, "WHERE chain_root = ?1", &[&root]).map(|v| v.len()).unwrap_or(1).max(1);
    let base: String = helpers::rows(core, "WHERE helper_id = ?1", &[&root])
        .ok()
        .and_then(|mut v| v.pop())
        .map(|x| x.name)
        .unwrap_or_else(|| r.name.clone())
        .chars()
        .take(34)
        .collect();
    let name = format!("{base}-d{depth}");
    let tier = tier_table(core, &t.program, r.tier.as_deref()).and(r.tier.as_deref());
    let (model, effort, tier) = commands::pick_model(core, &t.program, r.project_id.as_deref(), tier, t.model.as_deref(), None)?;
    let started = helpers::start_locked(
        core,
        d,
        StartReq {
            helper_id: new_id.clone(),
            name,
            brief: r.brief.clone(),
            result: free_result(&r.result, depth),
            cwd: PathBuf::from(&r.cwd),
            project_id: r.project_id.clone(),
            program: t.program.clone(),
            model,
            effort,
            tier,
            account,
            parent: r.parent,
            eta: r.eta_min,
            started_by: actor.as_str().to_string(),
            handed_over_from: Some(r.helper_id.clone()),
            chain_root: Some(root),
            target: Some(t.label()),
            note: Some(note.clone()),
        },
    );
    let (nr, _) = match started {
        Ok(x) => x,
        Err(e) => {
            let _ = core.store.with_conn(|c| {
                c.execute(
                    "UPDATE helpers SET state = 'stopped', handed_over_to = NULL, note = ?1, handover_note = ?2 WHERE helper_id = ?3",
                    params![format!("handover to {} failed: {}", t.label(), e.message), note, r.helper_id],
                )
            });
            let title = core.text("notice.handover_failed_title").replace("{name}", &r.name).replace("{target}", &t.label());
            notice(core, "handover_failed", Some(&r.program), r.account.as_deref(), None, &title, &e.message, json!({ "helper_id": r.helper_id, "target": t.label(), "note": note, "stopped": true }));
            return Err(e);
        }
    };
    core.store.with_conn(|c| {
        c.execute("UPDATE helpers SET handed_over_to = ?1, handover_note = ?2 WHERE helper_id = ?3", params![nr.helper_id, note, r.helper_id])
    })?;
    core.emit("helper.changed", json!({ "helper_id": r.helper_id, "change": "handed_over", "to": nr.helper_id }));
    let title = core.text("notice.handover_title").replace("{name}", &r.name).replace("{new}", &nr.name).replace("{target}", &t.label());
    notice(
        core,
        "handover",
        Some(&r.program),
        r.account.as_deref(),
        None,
        &title,
        reason,
        json!({ "from": r.helper_id, "to": nr.helper_id, "target": t.label(), "note": note, "actor": actor.as_str() }),
    );
    let old = helpers::rows(core, "WHERE helper_id = ?1", &[&r.helper_id])?.pop().ok_or_else(|| CmdError::internal("card vanished"))?;
    Ok(json!({ "helper": helpers::card(core, d, &nr), "from": helpers::card(core, d, &old), "note": note }))
}

// ---------------------------------------------------------------------------------------------
// News records
// ---------------------------------------------------------------------------------------------

fn notice_json(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let created: String = r.get(8)?;
    let data: String = r.get(7)?;
    Ok(json!({
        "notice_id": r.get::<_, String>(0)?,
        "kind": r.get::<_, String>(1)?,
        "program": r.get::<_, Option<String>>(2)?,
        "account": r.get::<_, Option<String>>(3)?,
        "title": r.get::<_, String>(5)?,
        "body": r.get::<_, String>(6)?,
        "data": serde_json::from_str::<Value>(&data).unwrap_or(Value::Null),
        "created_at_local": orkestra_core::local_time_of(&created),
        "created_at": created,
        "closed_at": r.get::<_, Option<String>>(9)?,
        "closed_by": r.get::<_, Option<String>>(10)?,
    }))
}

const NOTICE_COLS: &str = "notice_id, kind, program, account, dedupe, title, body, data, created_at, closed_at, closed_by";

/// Writes a news record and sends `notice.created`. With `dedupe`, nothing is written while
/// an open record with the same key exists (returns None).
#[allow(clippy::too_many_arguments)]
pub fn notice(core: &Core, kind: &str, program: Option<&str>, account: Option<&str>, dedupe: Option<&str>, title: &str, body: &str, data: Value) -> Option<Value> {
    if let Some(k) = dedupe {
        let open: i64 = core
            .store
            .with_conn(|c| c.query_row("SELECT COUNT(*) FROM notices WHERE dedupe = ?1 AND closed_at IS NULL", params![k], |r| r.get(0)))
            .unwrap_or(0);
        if open > 0 {
            return None;
        }
    }
    let id = format!("n-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let now = orkestra_core::now_rfc3339();
    core.store
        .with_conn(|c| {
            c.execute(
                &format!("INSERT INTO notices({NOTICE_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, NULL)"),
                params![id, kind, program, account, dedupe, title, body, data.to_string(), now],
            )
        })
        .ok()?;
    let v = core
        .store
        .with_conn(|c| c.query_row(&format!("SELECT {NOTICE_COLS} FROM notices WHERE notice_id = ?1"), params![id], notice_json))
        .ok()?;
    core.emit("notice.created", json!({ "notice": v }));
    Some(v)
}

/// `context` of a card (karar 12): the agent's own report, or "cannot be read" and why.
pub fn context_json(core: &Core, c: Option<&Value>) -> Value {
    match c {
        Some(v) if v["used_percentage"].is_number() => json!({
            "readable": true,
            "used_percentage": v["used_percentage"],
            "reported_at": v["reported_at"],
            "reported_at_local": v["reported_at"].as_str().and_then(orkestra_core::local_time_of),
            "source": "status_line",
            "reason": Value::Null,
        }),
        Some(v) => json!({ "readable": false, "reported_at": v["reported_at"], "reason": core.text("context.null_value") }),
        None => json!({ "readable": false, "reason": core.text("context.not_reported") }),
    }
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    b.sync_handler("notice.list", |ctx, p| {
        let all = p.get("include_closed").and_then(Value::as_bool) == Some(true);
        let kind = p.get("kind").and_then(Value::as_str).filter(|s| !s.is_empty());
        let limit = p.get("limit").and_then(Value::as_i64).unwrap_or(100);
        let list: Vec<Value> = ctx.core.store.with_conn(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {NOTICE_COLS} FROM notices WHERE (?1 OR closed_at IS NULL) AND (?2 IS NULL OR kind = ?2) ORDER BY created_at DESC LIMIT ?3"
            ))?;
            let it = st.query_map(params![all, kind, limit], notice_json)?;
            it.collect()
        })?;
        let open: i64 = ctx.core.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM notices WHERE closed_at IS NULL", [], |r| r.get(0)))?;
        Ok(json!({ "notices": list, "open": open }))
    });

    b.sync_handler("notice.close", |ctx, p| {
        let now = orkestra_core::now_rfc3339();
        let who = ctx.actor.as_str().to_string();
        let ids: Vec<String> = match (p.get("notice_id").and_then(Value::as_str).filter(|s| !s.is_empty()), p.get("all").and_then(Value::as_bool)) {
            (Some(id), _) => {
                let n: i64 = ctx.core.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM notices WHERE notice_id = ?1", params![id], |r| r.get(0)))?;
                if n == 0 {
                    return Err(CmdError::not_found(format!("no news record {id} (notice.list)")));
                }
                vec![id.to_string()]
            }
            (None, Some(true)) => ctx.core.store.with_conn(|c| {
                let mut st = c.prepare("SELECT notice_id FROM notices WHERE closed_at IS NULL")?;
                let it = st.query_map([], |r| r.get(0))?;
                it.collect()
            })?,
            _ => return Err(CmdError::bad_params("notice_id or all = true is required")),
        };
        let mut closed = 0;
        for id in &ids {
            closed += ctx.core.store.with_conn(|c| {
                c.execute("UPDATE notices SET closed_at = ?1, closed_by = ?2 WHERE notice_id = ?3 AND closed_at IS NULL", params![now, who, id])
            })?;
        }
        ctx.core.emit("notice.closed", json!({ "notice_ids": ids, "closed": closed }));
        Ok(json!({ "closed": closed, "notice_ids": ids }))
    });

    // Karar 6 (tur 2): lifts the limit state of a program (and account) by hand: the marker is
    // removed and the stored report stops counting until the next report. The approval rule
    // is in the core: a user call passes, an agent call waits (registry field agent_always_asks).
    let dd = d.clone();
    b.sync_handler("usage.limit_clear", move |ctx, p| {
        let core = &ctx.core;
        let program = p.get("program").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| CmdError::bad_params("program is required"))?.to_string();
        let account = p.get("account").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let k = key(&program, account.as_deref());
        let before = below(core, &dd, &program, account.as_deref()).map(|l| l.json(core));
        let marker = dd.limit_marks.lock().unwrap_or_else(|e| e.into_inner()).remove(&k).is_some();
        let now = orkestra_core::now_rfc3339();
        let report = match dd.usage_reports.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&k) {
            Some(r) if !r["cleared_at"].is_string() => {
                r["cleared_at"] = json!(now);
                r["cleared_by"] = json!(ctx.actor.as_str());
                true
            }
            _ => false,
        };
        let after = below(core, &dd, &program, account.as_deref()).map(|l| l.json(core));
        let message = core.text("usage.limit_cleared").replace("{program}", &label_of(&program, account.as_deref())).replace("{actor}", ctx.actor.as_str());
        core.emit("usage.limit_cleared", json!({ "program": program, "account": account, "marker": marker, "report": report, "actor": ctx.actor.as_str() }));
        Ok(json!({ "program": program, "account": account, "cleared": { "marker": marker, "report": report }, "before": before, "limit": after, "message": message }))
    });

    let dd = d.clone();
    b.sync_handler("helper.handover", move |ctx, p| {
        let core = &ctx.core;
        let r = helpers::find(core, &p)?;
        if r.state != "running" {
            return Err(CmdError::conflict(format!("helper {} is not running (state {}); only a running helper is handed over", r.name, r.state)));
        }
        let target = match p.get("target").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            Some(t) => parse_target(t).map_err(CmdError::bad_params)?,
            None => {
                let (found, skipped) = first_eligible(core, &dd, true, &visited_of(core, &r));
                let (mut t, acc) = found.ok_or_else(|| {
                    let list: Vec<String> = skipped.iter().map(|s| format!("{} ({})", s["target"].as_str().unwrap_or(""), s["why"].as_str().unwrap_or(""))).collect();
                    CmdError::conflict(core.text("limit.no_target").replace("{list}", &if list.is_empty() { core.text("limit.no_chain") } else { list.join("; ") }))
                })?;
                t.account = acc;
                t
            }
        };
        let reason = p.get("reason").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| core.text("handover.manual"));
        handover(core, &dd, &r, &target, &ctx.actor, &reason)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_keeps_the_last_lines() {
        let text: String = (1..=250).map(|i| format!("satir {i}\n")).collect();
        let t = tail_lines(&text, 200);
        assert_eq!(t.lines().count(), 200);
        assert_eq!(t.lines().next(), Some("satir 51"));
        assert_eq!(t.lines().last(), Some("satir 250"));
    }
}
