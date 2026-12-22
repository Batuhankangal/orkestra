//! Handlers of the terminal, project, worktree, agent and app.shutdown commands.
//! Their registry records are in `crates/orkestra-core/registry/commands/`.

use crate::agents;
use crate::gitfs::{self, slash};
use orkestra_core::{Actor, CmdError, Core, CoreBuilder, Ctx};
use orkestra_pty::{OpenOptions, PtyError, ShellKind, TerminalId, TerminalInfo, TerminalManager};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default)]
pub struct TermMeta {
    pub project_id: Option<String>,
    pub shell: Option<String>,
    pub agent: Option<String>,
    pub agent_session: Option<String>,
    pub agent_status: Option<String>,
    pub agent_model: Option<String>,
    pub agent_effort: Option<String>,
    /// Work type (tier) the model and effort came from, if any.
    pub agent_tier: Option<String>,
    /// Set when the terminal is a helper session (helper.start).
    pub helper_id: Option<String>,
    /// Programs from agents.quiet_programs that ran when this agent opened (quiet mode).
    pub quiet_because: Vec<String>,
    /// Account (account.add) whose folder the agent got, if any.
    pub account: Option<String>,
    /// ORKESTRA_* variables given to the terminal (terminal.identity shows them).
    pub env: Vec<(String, String)>,
    /// Screen texts that mean the agent waits for the user (agents/*.toml status_markers.waiting).
    pub waiting_markers: Vec<String>,
    /// Agent lineage (Han kararı, MIMARI §5): set when an agent call opened this terminal or
    /// wrote to it. From then until the terminal closes every call from its process tree is
    /// `agent:<terminal>`.
    pub lineage: Option<Lineage>,
    /// Last context report of the agent in this terminal (usage.report from its own status
    /// line): `used_percentage` and `reported_at`. Adım 3, karar 12.
    pub context: Option<Value>,
    /// Shared kit warning computed when the agent opened (kit status of its program is not
    /// "same"); None when the kit is equal or not configured. Adım 3, karar 9.
    pub kit: Option<Value>,
    /// Limit texts watched on this terminal's screen (trigger (b) of the threshold). Filled
    /// only for a program's own helper terminals (Han kararı tur 2); shown on the card so the
    /// rule has its own test (adım 4, karar 12e).
    pub limit_watch: Vec<String>,
    /// Role of a session opened for shared decision and review (adım 5a): `member` (debate),
    /// `reviewer` (review) or `advisor`. An advisor's calls are `advisor:<terminal>`.
    pub role: Option<String>,
    /// Debate, review or advisor id the role belongs to.
    pub role_of: Option<String>,
    /// For an advisor session: the terminal it watches (the tree puts the advisor node
    /// under that session, MIMARI §13.4).
    pub watches: Option<TerminalId>,
    /// When the program of this terminal ended by itself (ms since 1970), for the tree's
    /// `park` state (adım 5a, MIMARI §13.5).
    pub exited_at: Option<u64>,
    /// For a member, reviewer or advisor: the folder of its task file (the only folder in
    /// the data folder its own tools may touch; karar 6, `guard.rs`).
    pub own_dir: Option<String>,
    /// INT-006 (MIMARI §14.3): what Orkestra added to this agent's launch (flags, files,
    /// environment variables), each with the setting or option that turns it off.
    pub launch_additions: Vec<Value>,
    /// INT-007: the control level the program was opened with (None for a plain launch) and the
    /// permission flags Orkestra gave it. A change of the level between "asks" (sorar), "free"
    /// (kritik, tam) and "program" needs the program to be reopened (`agent.relaunch`).
    pub launched_level: Option<String>,
    pub permission_flags: Vec<String>,
    /// Opened with `plain` (no Orkestra addition): Orkestra cannot resume it.
    pub plain: bool,
    /// The user's own flags (`extra_args`), kept for a restart.
    pub extra_args: Vec<String>,
    /// Orkestra can resume this session by its id (definition has a session id and a resume
    /// flag or command, and the launch was not plain).
    pub resumable: bool,
    /// Title the program set with OSC 0/2 (terminal sadakati, §14.4).
    pub osc_title: Option<String>,
    /// Where `agent_status` came from: `osc7501` (the program's status sequence), `agent`
    /// (agent.status.set) or `screen` (waiting markers on the screen; second source).
    pub agent_status_source: Option<String>,
    /// Last OSC 7501 `state` (idle, working, blocked, done, error); None after `clear`.
    pub osc_state: Option<String>,
    /// What the program's definition gives Orkestra no way to know (karar 8: the card says
    /// "not reported"): `session`, `agent_door`, `sub_agents`, `model`, `effort`.
    pub not_reported: Vec<String>,
    /// Wait between a sent text and its Enter (definition `send_delay_ms`; None = 400 ms).
    pub send_delay_ms: Option<u64>,
    /// Title signs of the definition (`title_marks`): the program works / waits (gerçek-1).
    pub title_working: Vec<String>,
    pub title_idle: Vec<String>,
    /// What the title sign says now: `working` or `idle`; None without a listed sign.
    pub title_state: Option<String>,
    /// The program reports its turn ends to Orkestra (hook bound at launch): the turn end
    /// report is a status source (gerçek-1, karar 6).
    pub turn_hook: bool,
    /// What the last turn report or input says: `working` or `idle`; None before the first.
    pub turn_state: Option<String>,
    /// Definition `command_prefixes`: typed lines of the program's own commands.
    pub command_prefixes: Vec<String>,
    /// Input tracking for the turn source: text typed since the last Enter, and its first
    /// characters (to tell a program command from a prompt).
    pub typed: String,
}

/// Why a terminal counts as agent lineage: which agent call (`by`), how (`opened` or
/// `written`) and when.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Lineage {
    pub by: String,
    pub how: String,
    pub at: String,
}

impl Lineage {
    pub fn new(by: &Actor, how: &str) -> Lineage {
        Lineage { by: by.as_str().to_string(), how: how.to_string(), at: orkestra_core::now_rfc3339() }
    }
}

/// Daemon state shared by the handlers.
pub struct Daemon {
    pub pty: Arc<TerminalManager>,
    pub agents_dir: PathBuf,
    pub mcp_config: Option<PathBuf>,
    /// Orkestra's hook settings file (sub agent reports, INT-004) in its data folder.
    pub hooks_config: Option<PathBuf>,
    pub meta: Mutex<HashMap<TerminalId, TermMeta>>,
    next_id: AtomicU32,
    pub shutting_down: AtomicBool,
    pub shutdown_tx: tokio::sync::watch::Sender<bool>,
    /// Held while an agent or helper launch counts the running agents and opens its terminal,
    /// so two launches at the limit cannot both pass (karar 9a).
    pub launch_lock: Mutex<()>,
    /// Last resource sample per terminal: measured only when asked, at most every 5 s.
    pub usage_cache: Mutex<HashMap<TerminalId, UsageSample>>,
    /// Last quota report per (program, account) (usage.report).
    pub usage_reports: Mutex<HashMap<(String, String), Value>>,
    /// Limit markers seen on an agent's screen per (program, account): trigger (b) of the
    /// threshold. A later report above the threshold removes the entry (devir.rs).
    pub limit_marks: Mutex<HashMap<(String, String), Value>>,
    /// Remote access, pairing and paired devices (adım 4, remote.rs).
    pub remote: crate::remote::RemoteHub,
    /// The message connector process when `telegram.enabled` is on (service.rs).
    pub connector: Mutex<Option<std::process::Child>>,
    /// `orkestra.exe` next to the core: the connector and the hook binding run it.
    pub cli: Option<PathBuf>,
    /// Registry key (under HKEY_CURRENT_USER) of the sign-in record. Tests point it at a test
    /// key so the real Run record is never touched (karar 10).
    pub run_key: Mutex<String>,
    /// The core this daemon serves, set once in `build` (the feature switches of agent
    /// definitions, adım 5b).
    pub core: std::sync::OnceLock<std::sync::Weak<Core>>,
    /// Local models (adım 5b, MIMARI §15): engine process, downloads, endpoints.
    pub local: crate::yerel::LocalHub,
    /// Güncelleme durumu (guncelleme.rs).
    pub update: crate::guncelleme::Hub,
    /// Eller (INT-008, MIMARI §16.1): `orkestra-hands` süreci (eller.rs).
    pub hands: crate::eller::HandsHub,
    /// Tarayıcı (INT-008): `orkestra-browser` süreci (browser.rs).
    pub browser: crate::browser::BrowserHub,
    /// Görsel ve PDF (adım 6, MIMARI §16.2): `orkestra-media` süreci ve iş tablosu (media.rs).
    pub media: crate::media::MediaHub,
    /// Ajan araçları (INT-008): bekleyen sorular ve görev listeleri (agent_tools.rs).
    pub tools: crate::agent_tools::ToolsHub,
    /// Zamanlanmış işler (INT-008): tek uyuyan görev ve süren koşular (zamanlama.rs).
    pub schedule: crate::zamanlama::ScheduleHub,
    /// Per terminal: the moment its input is free again after a line sent with `send_line`
    /// (the text is written, its Enter follows after the program's wait; the next line waits).
    pub send_free: Mutex<HashMap<TerminalId, std::time::Instant>>,
}

#[derive(Clone, Copy, Debug)]
pub struct UsageSample {
    pub at: std::time::Instant,
    pub usage: orkestra_pty::TreeUsage,
    pub cpu_percent: Option<f64>,
}

/// Minimum time between two resource measurements of one terminal.
pub const USAGE_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

impl Daemon {
    pub fn new(pty: Arc<TerminalManager>, agents_dir: PathBuf, mcp_config: Option<PathBuf>) -> Arc<Daemon> {
        Arc::new(Daemon {
            pty,
            agents_dir,
            mcp_config,
            hooks_config: None,
            meta: Mutex::new(HashMap::new()),
            next_id: AtomicU32::new(1),
            shutting_down: AtomicBool::new(false),
            shutdown_tx: tokio::sync::watch::channel(false).0,
            launch_lock: Mutex::new(()),
            usage_cache: Mutex::new(HashMap::new()),
            usage_reports: Mutex::new(HashMap::new()),
            limit_marks: Mutex::new(HashMap::new()),
            remote: crate::remote::RemoteHub::default(),
            connector: Mutex::new(None),
            cli: None,
            run_key: Mutex::new(crate::netaddr::RUN_KEY.to_string()),
            core: std::sync::OnceLock::new(),
            local: crate::yerel::LocalHub::default(),
            update: crate::guncelleme::Hub::default(),
            hands: crate::eller::HandsHub::default(),
            browser: crate::browser::BrowserHub::default(),
            media: crate::media::MediaHub::default(),
            tools: crate::agent_tools::ToolsHub::default(),
            schedule: crate::zamanlama::ScheduleHub::default(),
            send_free: Mutex::new(HashMap::new()),
        })
    }

    /// Same as [`Daemon::new`] with the command line program (agent door, connector, hooks).
    pub fn with_cli(pty: Arc<TerminalManager>, agents_dir: PathBuf, mcp_config: Option<PathBuf>, cli: Option<PathBuf>, hooks_config: Option<PathBuf>) -> Arc<Daemon> {
        let mut d = Arc::into_inner(Daemon::new(pty, agents_dir, mcp_config)).expect("fresh");
        d.cli = cli;
        d.hooks_config = hooks_config;
        Arc::new(d)
    }

    /// Agent definitions whose feature is on (a definition without `feature` always counts).
    /// A bare program name that is not on PATH but sits next to the core (orkestra-agent) is
    /// given with its full path.
    pub fn agent_defs(&self) -> Vec<(agents::AgentDef, Option<String>)> {
        let core = self.core.get().and_then(|w| w.upgrade());
        agents::load_all(&self.agents_dir)
            .into_iter()
            .filter(|(def, _)| match (&def.feature, &core) {
                (Some(f), Some(c)) => c.feature_on(f),
                (Some(_), None) => false,
                (None, _) => true,
            })
            .map(|(mut def, err)| {
                if let Some(p) = crate::yerel::sibling_program(&self.local, &def.program) {
                    def.program = p.display().to_string();
                }
                (def, err)
            })
            .collect()
    }

    /// The definition named `name` among [`agent_defs`](Self::agent_defs).
    pub fn find_agent(&self, name: &str) -> Result<agents::AgentDef, String> {
        for (def, err) in self.agent_defs() {
            if def.name == name {
                return match err {
                    None => Ok(def),
                    Some(e) => Err(format!("agent definition {name} is invalid: {e}")),
                };
            }
        }
        Err(format!("no agent definition named {name} in {}", self.agents_dir.display()))
    }

    pub fn run_key(&self) -> String {
        self.run_key.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Caller identity (Han kararı, MIMARI §5): when the connecting process `peer_pid` is in
    /// the process tree of an agent terminal, the caller is `agent:<terminal>` whatever it
    /// declared. Otherwise the declared actor stands (a user may declare itself an agent,
    /// which only lowers its rights).
    pub fn resolve_actor(&self, declared: Actor, peer_pid: Option<u32>) -> Actor {
        // Han kararı 3: no process found → the declaration stands only for commands that need
        // no agent approval (the core marks the caller unverified).
        let Some(pid) = peer_pid else { return declared.unverified() };
        if pid == std::process::id() {
            return declared;
        }
        match self.pty.terminal_of_pid(pid) {
            // Adım 5a, karar 9: an advisor session's calls carry the caller kind `advisor`.
            Some(tid) if self.meta_of(tid).role.as_deref() == Some("advisor") => Actor::advisor_terminal(tid),
            Some(tid) if self.is_agent_terminal(tid) => Actor::agent_terminal(tid),
            _ => declared,
        }
    }

    /// An agent terminal or a terminal of agent lineage (opened or written by an agent call).
    pub fn is_agent_terminal(&self, id: TerminalId) -> bool {
        let m = self.meta_of(id);
        m.agent.is_some() || m.lineage.is_some()
    }

    /// Karar 2: an agent call that writes to a terminal makes it agent lineage. Called BEFORE
    /// the bytes reach the terminal, so a command typed in cannot call the core as the user.
    /// A user call changes nothing; the first mark stays.
    pub fn mark_written(&self, core: &Core, id: TerminalId, actor: &Actor) {
        if !actor.is_agent() {
            return;
        }
        let lineage = {
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            let Some(m) = meta.get_mut(&id) else { return };
            if m.agent.is_some() || m.lineage.is_some() {
                return;
            }
            let l = Lineage::new(actor, "written");
            m.lineage = Some(l.clone());
            l
        };
        let text = serde_json::to_string(&lineage).unwrap_or_default();
        let _ = core.store.with_conn(|c| c.execute("UPDATE terminals SET agent_lineage = ?1 WHERE terminal_id = ?2", params![text, id]));
        core.emit("terminal.lineage", json!({ "terminal_id": id, "agent_lineage": lineage }));
    }

    /// Running agent and helper terminals: (id, title).
    pub fn running_agents(&self) -> Vec<(TerminalId, String)> {
        let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        self.pty
            .list()
            .into_iter()
            .filter(|i| i.running && meta.get(&i.id).is_some_and(|m| m.agent.is_some()))
            .map(|i| (i.id, i.title))
            .collect()
    }

    /// Memory and processor use of a terminal's process tree. Measured only when asked and
    /// at most every 5 s per terminal; in between the last sample is returned. Nothing is
    /// measured in the background, so an idle core does no work (karar 9c, 10).
    pub fn usage_of(&self, id: TerminalId) -> Option<UsageSample> {
        let now = std::time::Instant::now();
        let mut cache = self.usage_cache.lock().unwrap_or_else(|e| e.into_inner());
        let prev = cache.get(&id).copied();
        if let Some(p) = prev {
            if now.duration_since(p.at) < USAGE_MIN_INTERVAL {
                return Some(p);
            }
        }
        let usage = self.pty.usage(id).ok()?;
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
        let cpu_percent = prev.map(|p| {
            let wall_ms = now.duration_since(p.at).as_secs_f64() * 1000.0;
            let used = usage.cpu_time_ms.saturating_sub(p.usage.cpu_time_ms) as f64;
            ((used / (wall_ms * cpus)) * 1000.0).round() / 10.0
        });
        let s = UsageSample { at: now, usage, cpu_percent };
        cache.insert(id, s);
        Some(s)
    }

    /// Ask the core to stop (app.shutdown, tray, Ctrl+C).
    pub fn request_shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        self.shutdown_tx.send_replace(true);
    }

    pub async fn shutdown_requested(&self) {
        let mut rx = self.shutdown_tx.subscribe();
        let _ = rx.wait_for(|v| *v).await;
    }

    pub(crate) fn alloc_id(&self) -> TerminalId {
        self.next_id.fetch_add(1, Ordering::SeqCst)
    }

    pub fn set_min_next_id(&self, n: TerminalId) {
        self.next_id.fetch_max(n, Ordering::SeqCst);
    }

    pub(crate) fn meta_of(&self, id: TerminalId) -> TermMeta {
        self.meta.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned().unwrap_or_default()
    }

    /// Terminal fields plus the card status: `state` ("done" when the program ended,
    /// "waiting" when an approval of its agent is pending or its screen shows a waiting
    /// marker, else "running") and `pending_approvals`.
    pub fn terminal_json(&self, core: &Core, info: &TerminalInfo) -> Value {
        let m = self.meta_of(info.id);
        let mut v = serde_json::to_value(info).unwrap_or(Value::Null);
        v["project_id"] = json!(m.project_id);
        v["shell"] = json!(m.shell);
        v["agent"] = json!(m.agent);
        v["session_id"] = json!(m.agent_session);
        v["agent_status"] = json!(m.agent_status);
        v["account"] = json!(m.account);
        v["model"] = json!(m.agent_model);
        v["effort"] = json!(m.agent_effort);
        v["tier"] = json!(m.agent_tier);
        v["helper_id"] = json!(m.helper_id);
        v["quiet_because"] = json!(m.quiet_because);
        v["agent_lineage"] = json!(m.lineage);
        v["kit"] = json!(m.kit);
        v["limit_watch"] = json!(m.limit_watch);
        v["launch_additions"] = json!(m.launch_additions);
        // INT-007: the level the program was opened with and the level in force now; the tree and
        // the top bar show the second, and `relaunch_needed` says the two differ in a way only a
        // reopened program can follow.
        if m.agent.is_some() {
            let now = core.control_level(None, Some(info.id));
            v["control_level"] = json!(now);
            v["launched_level"] = json!(m.launched_level);
            v["relaunch_needed"] = json!(m.launched_level.as_deref().is_some_and(|l| crate::control::level_class(l) != crate::control::level_class(&now)));
        }
        v["plain"] = json!(m.plain);
        v["extra_args"] = json!(m.extra_args);
        v["resumable"] = json!(m.resumable);
        v["osc_title"] = json!(m.osc_title);
        v["agent_status_source"] = json!(m.agent_status_source);
        v["osc_state"] = json!(m.osc_state);
        v["not_reported"] = json!(m.not_reported);
        // Karar 5c: the user's own agent is not closed at the threshold; its card warns.
        v["limit"] = match (&m.agent, info.running) {
            (Some(program), true) => crate::devir::below(core, self, program, m.account.as_deref()).map(|l| l.json(core)).unwrap_or(Value::Null),
            _ => Value::Null,
        };
        v["context"] = if m.agent.is_some() { crate::devir::context_json(core, m.context.as_ref()) } else { Value::Null };
        v["usage"] = match self.usage_of(info.id) {
            Some(s) if info.running || s.usage.processes > 0 => json!({
                "processes": s.usage.processes,
                "memory_mb": (s.usage.memory_bytes as f64 / 1_048_576.0 * 10.0).round() / 10.0,
                "cpu_percent": s.cpu_percent,
                "cpu_time_ms": s.usage.cpu_time_ms,
            }),
            _ => Value::Null,
        };
        // An agent's approvals carry `agent:<terminal>` (the core's identity) or the session
        // the agent door declared.
        let pending = if m.agent.is_some() || m.lineage.is_some() {
            let by_terminal = Actor::agent_terminal(info.id);
            let by_session = m.agent_session.as_ref().map(|s| format!("agent:{s}"));
            core.pending_approvals()
                .iter()
                .filter(|a| {
                    let who = a["actor"].as_str();
                    who == Some(by_terminal.as_str()) || (by_session.is_some() && who == by_session.as_deref())
                })
                .count()
        } else {
            0
        };
        // INT-006 (§14.4): the program's own status sequence (OSC 7501) comes first; the
        // waiting texts on the screen are the second source, used only without it.
        let osc_waiting = m.osc_state.as_deref() == Some("blocked");
        let marker_waiting = info.running
            && m.osc_state.is_none()
            && !m.waiting_markers.is_empty()
            && self
                .pty
                .read_screen(info.id, 0)
                .map(|sc| m.waiting_markers.iter().any(|mk| sc.text.contains(mk.as_str())))
                .unwrap_or(false);
        // Gerçek-1, karar 6: the waiting texts on the screen are the last status source; the
        // card says so. With any other source the card keeps that source's value.
        if marker_waiting && m.agent_status_source.is_none() {
            v["agent_status"] = json!(core.text("agent.state.idle"));
            v["agent_status_source"] = json!("screen");
        }
        v["pending_approvals"] = json!(pending);
        v["state"] = json!(if !info.running {
            "done"
        } else if pending > 0 || osc_waiting || marker_waiting {
            "waiting"
        } else {
            "running"
        });
        v
    }
}

fn pty_err(e: PtyError) -> CmdError {
    match e {
        PtyError::NotFound(id) => CmdError::not_found(format!("terminal {id} not found (terminal.list)")),
        PtyError::ProgramNotFound(p) => CmdError::not_found(format!("program not found: {p}")),
        PtyError::Io(m) => CmdError::internal(m),
    }
}

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn tid(p: &Value) -> Result<TerminalId, CmdError> {
    p.get("terminal_id")
        .and_then(Value::as_u64)
        .map(|v| v as TerminalId)
        .ok_or_else(|| CmdError::bad_params("terminal_id is required"))
}

fn shell_kind(name: &str) -> Result<ShellKind, CmdError> {
    match name {
        "powershell" => Ok(ShellKind::Powershell),
        "pwsh" => Ok(ShellKind::Pwsh),
        "cmd" => Ok(ShellKind::Cmd),
        "git-bash" => Ok(ShellKind::GitBash),
        o => Err(CmdError::bad_params(format!("unknown shell {o}"))),
    }
}

fn project_row(core: &Core, project_id: &str) -> Result<Value, CmdError> {
    core.store
        .with_conn(|c| {
            c.query_row(
                "SELECT project_id, name, path, added_at, last_opened FROM projects WHERE project_id = ?1",
                params![project_id],
                |r| {
                    let path: String = r.get(2)?;
                    Ok(json!({
                        "project_id": r.get::<_, String>(0)?,
                        "id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "is_git": Path::new(&path).join(".git").exists(),
                        "path": path,
                        "added_at": r.get::<_, String>(3)?,
                        "last_opened": r.get::<_, Option<String>>(4)?,
                    }))
                },
            )
            .optional()
        })?
        .ok_or_else(|| CmdError::not_found(format!("project {project_id} not found (project.list)")))
}

fn project_path(core: &Core, project_id: &str) -> Result<PathBuf, CmdError> {
    Ok(PathBuf::from(project_row(core, project_id)?["path"].as_str().unwrap_or_default()))
}

pub struct OpenRequest {
    pub id: Option<TerminalId>,
    pub opts: OpenOptions,
    pub meta: TermMeta,
}

/// Open a terminal, remember its meta data and store it for restore.
pub fn open_terminal(core: &Core, d: &Daemon, req: OpenRequest) -> Result<Value, CmdError> {
    let id = req.id.unwrap_or_else(|| d.alloc_id());
    let mut opts = req.opts;
    let mut meta = req.meta;
    // K7: the program inside learns its terminal, project and worktree from these.
    let mut ork: Vec<(String, String)> = vec![
        ("ORKESTRA_TERMINAL_ID".into(), id.to_string()),
        ("ORKESTRA_HOME".into(), core.home.display().to_string()),
    ];
    if let Some(pid) = &meta.project_id {
        ork.push(("ORKESTRA_PROJECT_ID".into(), pid.clone()));
    }
    if let Some(loc) = opts.cwd.as_deref().and_then(gitfs::locate) {
        ork.push(("ORKESTRA_WORKTREE".into(), slash(&loc.worktree_root)));
    }
    if let Some(sess) = &meta.agent_session {
        ork.push(("ORKESTRA_SESSION".into(), sess.clone()));
    }
    if let Some(h) = &meta.helper_id {
        ork.push(("ORKESTRA_HELPER_ID".into(), h.clone()));
    }
    opts.env.extend(ork.iter().cloned());
    meta.env = ork;
    d.meta.lock().unwrap_or_else(|e| e.into_inner()).insert(id, meta.clone());
    let info = match d.pty.open_with_id(id, opts) {
        Ok(i) => i,
        Err(e) => {
            d.meta.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(pty_err(e));
        }
    };
    let m = &meta;
    core.store.with_conn(|c| {
        c.execute(
            "INSERT OR REPLACE INTO terminals(terminal_id, project_id, title, program, args, cwd, shell, agent, agent_session, agent_status, agent_model, agent_effort, created_at, account, agent_tier, agent_lineage, launch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                id, m.project_id, info.title, info.program, serde_json::to_string(&info.args).unwrap_or_default(),
                info.cwd, m.shell, m.agent, m.agent_session, m.agent_status, m.agent_model, m.agent_effort,
                orkestra_core::now_rfc3339(), m.account, m.agent_tier,
                m.lineage.as_ref().and_then(|l| serde_json::to_string(l).ok()),
                m.agent.as_ref().map(|_| json!({ "plain": m.plain, "extra_args": m.extra_args }).to_string())
            ],
        )
    })?;
    let v = d.terminal_json(core, &info);
    core.emit("terminal.opened", json!({ "terminal": v }));
    Ok(v)
}

pub fn forget_terminal(core: &Core, d: &Daemon, id: TerminalId) {
    d.meta.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    d.usage_cache.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    let _ = core.store.with_conn(|c| c.execute("DELETE FROM terminals WHERE terminal_id = ?1", params![id]));
    let _ = core.store.with_conn(|c| c.execute("DELETE FROM subagents WHERE terminal_id = ?1", params![id]));
    // INT-007: a session's own control level goes with the session.
    let _ = core.store.with_conn(|c| c.execute("DELETE FROM settings_values WHERE key = ?1 AND scope_id = ?2", params![orkestra_core::PERMISSION_MODE, orkestra_core::session_scope(id)]));
}

pub(crate) struct HelperRun {
    pub id: String,
    pub brief: String,
    pub result: String,
    /// Handover note of the previous helper (karar 6): its folder is an extra folder and its
    /// path goes into the prompt.
    pub note: Option<String>,
}

/// A member session (adım 5a): debate member, reviewer or advisor. Interactive; the first
/// prompt points at the task file; the core writes later messages to its terminal input.
pub(crate) struct MemberRun {
    /// Task file of the member (its folder becomes an extra folder).
    pub brief: String,
    /// Open with the definition's read-only arguments.
    pub readonly: bool,
    /// `member`, `reviewer` or `advisor`.
    pub role: String,
    /// Debate, review or advisor id.
    pub role_of: String,
    /// For an advisor: the watched terminal.
    pub watches: Option<TerminalId>,
}

pub(crate) struct AgentLaunch<'a> {
    pub program: &'a str,
    pub project_id: Option<String>,
    pub cwd: Option<PathBuf>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub tier: Option<String>,
    /// Helper run: helper id, task file, result file and (after a handover) the handover note.
    pub helper: Option<HelperRun>,
    /// Member run (adım 5a); None for every other launch.
    pub member: Option<MemberRun>,
    pub session: Option<String>,
    pub resume: bool,
    pub title: Option<String>,
    pub id: Option<TerminalId>,
    /// Account name to use; with `use_selected` and no name, the program's selected account.
    pub account: Option<String>,
    pub use_selected: bool,
    /// INT-006: open with no Orkestra addition (only the program and `extra_args`).
    pub plain: bool,
    /// The user's own flags, in order, unescaped; they go right after the definition's args.
    pub extra_args: Vec<String>,
}

/// Model, effort and tier for a launch (karar 7): an explicit model or effort wins, then the
/// tier's row of `agents.<program>.tiers`, then agent.default_model / agent.default_effort.
pub(crate) fn pick_model(
    core: &Core,
    program: &str,
    scope: Option<&str>,
    tier: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<(Option<String>, Option<String>, Option<String>), CmdError> {
    let row = match tier {
        Some(t) => {
            let key = format!("agents.{program}.tiers");
            if core.settings_schema.get(&key).is_none() {
                return Err(CmdError::bad_params(format!(
                    "agent {program} has no tier table (setting {key}); pass model and effort instead"
                )));
            }
            let table = core.setting(&key, scope);
            let rows = orkestra_core::settings::parse_tiers(table.as_str().unwrap_or("")).map_err(CmdError::bad_params)?;
            let names: Vec<String> = rows.iter().map(|r| r.tier.clone()).collect();
            Some(rows.into_iter().find(|r| r.tier == t).ok_or_else(|| {
                CmdError::bad_params(format!("tier {t} is not in {key}; tiers: {}", names.join(", ")))
            })?)
        }
        None => None,
    };
    let from_setting = |k: &str| core.setting(k, scope).as_str().filter(|v| !v.is_empty()).map(str::to_string);
    let model = model
        .filter(|m| !m.is_empty())
        .map(str::to_string)
        .or_else(|| row.as_ref().map(|r| r.model.clone()))
        .or_else(|| from_setting("agent.default_model"));
    let effort = effort
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .or_else(|| row.as_ref().and_then(|r| r.effort.clone()))
        .or_else(|| from_setting("agent.default_effort"));
    Ok((model, effort, row.map(|r| r.tier)))
}

/// Karar 9a: refuse a new agent or helper while agents.max_running agents run.
/// Call with `d.launch_lock` held until the terminal is open.
pub(crate) fn check_limit(core: &Core, d: &Daemon) -> Result<(), CmdError> {
    let limit = core.setting("agents.max_running", None).as_u64().unwrap_or(4) as usize;
    let running = d.running_agents();
    if running.len() < limit {
        return Ok(());
    }
    let names: Vec<String> = running.iter().map(|(id, t)| format!("{t} (#{id})")).collect();
    let msg = core
        .text("limit.reached")
        .replace("{n}", &running.len().to_string())
        .replace("{limit}", &limit.to_string())
        .replace("{names}", &names.join(", "));
    Err(CmdError::new("limit_reached", msg))
}

/// Programs of agents.quiet_programs that run now (read once, at launch).
pub(crate) fn quiet_programs_running(core: &Core) -> Vec<String> {
    // INT-006: the process list is scanned only while the quiet feature is on.
    if !core.feature_on("quiet") {
        return Vec::new();
    }
    let list: Vec<String> = core
        .setting("agents.quiet_programs", None)
        .as_str()
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    orkestra_pty::procs::running(&list)
}

/// (name, folder) of an account of `program`.
pub(crate) fn account_row(core: &Core, program: &str, name: &str) -> Result<(String, String), CmdError> {
    core.store
        .with_conn(|c| {
            c.query_row(
                "SELECT name, path FROM accounts WHERE program = ?1 AND name = ?2",
                params![program, name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        })?
        .ok_or_else(|| CmdError::not_found(format!("no {program} account named {name} (account.list)")))
}

/// The account a launch uses: the given name, else (with `use_selected`) the program's
/// selected account, else none.
pub(crate) fn resolve_account(core: &Core, program: &str, name: Option<&str>, use_selected: bool) -> Result<Option<String>, CmdError> {
    match (name.filter(|n| !n.is_empty()), use_selected) {
        (Some(n), _) => Ok(Some(n.to_string())),
        (None, true) => selected_account(core, program),
        _ => Ok(None),
    }
}

pub(crate) fn selected_account(core: &Core, program: &str) -> Result<Option<String>, CmdError> {
    Ok(core.store.with_conn(|c| {
        c.query_row("SELECT name FROM accounts WHERE program = ?1 AND selected = 1", params![program], |r| r.get(0))
            .optional()
    })?)
}

pub(crate) fn launch_agent(core: &Core, d: &Daemon, a: AgentLaunch) -> Result<Value, CmdError> {
    let def = d.find_agent(a.program).map_err(CmdError::not_found)?;
    let helper_def = match &a.helper {
        Some(_) => Some(def.helper.clone().ok_or_else(|| {
            CmdError::bad_params(format!("agent {} has no [helper] section in its definition; it cannot run as a helper", def.name))
        })?),
        None => None,
    };
    let session = a.session.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    // K15: connect Orkestra's agent door unless agents.<name>.connect_orkestra is off.
    let connect_key = format!("agents.{}.connect_orkestra", def.name);
    let connect = !a.plain
        && (core.settings_schema.get(&connect_key).is_none() || core.setting(&connect_key, a.project_id.as_deref()).as_bool() == Some(true));
    // INT-006 (karar 8): the hook settings file has its own switch, agents.<name>.child_hooks.
    // A debate member, reviewer or advisor always gets it (its disk path check, §13a).
    let hooks_key = format!("agents.{}.child_hooks", def.name);
    let hooks_on = !a.plain
        && (a.member.is_some()
            || core.settings_schema.get(&hooks_key).is_none()
            || core.setting(&hooks_key, a.project_id.as_deref()).as_bool() == Some(true));
    let hooks_config = if hooks_on && def.child_hooks_arg.is_some() { d.hooks_config.as_deref() } else { None };
    let mcp_config = if connect && def.mcp_config_arg.is_some() { d.mcp_config.as_deref() } else { None };
    // Han kararı 5: the helper's permission comes from its definition (data): the current
    // permissions.mode picks the program's own permission arguments, and the task and result
    // folders are given as extra folders. The caller cannot choose the mode.
    let mut permission_mode: Option<String> = None;
    let helper_args = match (&a.helper, &helper_def) {
        (Some(run), Some(h)) => {
            let (brief, result) = (&run.brief, &run.result);
            let permission = match &h.permission_args {
                None => Vec::new(),
                Some(table) => {
                    let mode = core.control_level(a.project_id.as_deref(), a.id);
                    let list = table.get(&mode).ok_or_else(|| {
                        CmdError::bad_params(format!(
                            "agent {} has no permission arguments for permissions.mode {mode} in its definition ([helper.permission_args]); the helper is not started without them",
                            def.name
                        ))
                    })?;
                    let uses_tool = list.iter().any(|x| x.contains(agents::PERMISSION_TOOL_PLACEHOLDER));
                    if uses_tool && mcp_config.is_none() {
                        return Err(CmdError::conflict(format!(
                            "in permissions.mode {mode} the helper's permission questions go to Orkestra's approval list through the agent door, but the agent door is not connected (setting {connect_key}, or orkestra.exe is missing next to the core); the helper is not started"
                        )));
                    }
                    permission_mode = Some(mode);
                    list.iter().map(|x| x.replace(agents::PERMISSION_TOOL_PLACEHOLDER, agents::PERMISSION_TOOL)).collect()
                }
            };
            let add_dirs = h.add_dir_arg.clone().map(|flag| {
                let mut dirs: Vec<String> = Vec::new();
                for f in [Some(brief), Some(result), run.note.as_ref()].into_iter().flatten() {
                    if let Some(dir) = Path::new(f).parent().map(slash) {
                        if !dir.is_empty() && !dirs.iter().any(|x| norm(x) == norm(&dir)) {
                            dirs.push(dir);
                        }
                    }
                }
                (flag, dirs)
            });
            let mut prompt = agents::helper_prompt(h, brief, result);
            if let Some(note) = &run.note {
                prompt = format!("{prompt} {}", core.text("handover.prompt").replace("{note}", note));
            }
            Some(agents::HelperArgs { permission, extra: h.args.clone(), prompt, add_dirs })
        }
        _ => None,
    };
    let member_args = match &a.member {
        Some(run) => {
            let m = def.member.clone().ok_or_else(|| {
                CmdError::bad_params(format!("agent {} has no [member] section in its definition; it cannot join a debate, a review or an advisor", def.name))
            })?;
            let add_dirs = m.add_dir_arg.clone().map(|flag| {
                let dirs: Vec<String> = Path::new(&run.brief).parent().map(slash).into_iter().filter(|d| !d.is_empty()).collect();
                (flag, dirs)
            });
            Some(agents::MemberArgs {
                prompt: agents::member_prompt(&m, &run.brief),
                readonly: if run.readonly { m.readonly_args.clone() } else { vec![] },
                extra: m.args.clone(),
                add_dirs,
            })
        }
        None => None,
    };
    // INT-007 (karar 7): the control level's flags from the definition's `[launch.permission_args]`.
    // Level `program` adds none; a plain launch adds none; a helper and a member have their own;
    // a flag of the user's own (`permission_flag_names` in `extra_args`) wins.
    let level = core.control_level(a.project_id.as_deref(), a.id);
    let mut permission_flags: Vec<String> = Vec::new();
    let mut user_owns_permission = false;
    if !a.plain && a.helper.is_none() && a.member.is_none() && level != "program" {
        if let Some(l) = &def.launch {
            user_owns_permission = a.extra_args.iter().any(|x| l.permission_flag_names.iter().any(|n| x == n || x.strip_prefix(n.as_str()).is_some_and(|r| r.starts_with('='))));
            if let (Some(list), false) = (l.permission_args.get(&level), user_owns_permission) {
                if level == "kritik" && hooks_config.is_none() {
                    return Err(CmdError::conflict(format!(
                        "level kritik needs the tool hook, which asks Orkestra about critical work, but the hook file is not bound to {} (setting agents.{}.child_hooks, or orkestra.exe is missing next to the core); the program is not opened without it. Choose another level (control.level.set) or open with plain",
                        def.name, def.name
                    )));
                }
                permission_flags = list.clone();
            }
        }
    }
    // INT-006 (karar 8): a plain launch is the program and the user's flags, nothing else.
    let (model_in, effort_in) = if a.plain { (None, None) } else { (a.model.clone(), a.effort.clone()) };
    let mut args = if a.plain {
        a.extra_args.clone()
    } else {
        agents::build_args(
            &def,
            &agents::LaunchArgs {
                model: model_in.as_deref(),
                effort: effort_in.as_deref(),
                session_id: &session,
                resume: a.resume,
                mcp_config,
                child_hooks: hooks_config,
                permission: permission_flags.clone(),
                helper: helper_args,
                member: member_args,
            },
        )
    };
    if !a.plain && !a.extra_args.is_empty() {
        // The user's flags go right after the definition's own args (and a resume subcommand),
        // before Orkestra's options that take several values.
        let head = if a.resume { def.resume_command.as_ref().map(|r| r.len()).unwrap_or(0) } else { 0 } + def.args.len();
        let at = head.min(args.len());
        args.splice(at..at, a.extra_args.iter().cloned());
    }
    let resumable = !a.plain && def.resumable();
    let mut launch_additions = additions(
        &def,
        &AdditionInputs {
            model: model_in.as_deref(),
            effort: effort_in.as_deref(),
            session: &session,
            resume: a.resume,
            mcp: mcp_config,
            hooks: hooks_config,
            plain: a.plain,
            helper: a.helper.is_some(),
            member: a.member.is_some(),
        },
    );
    if !permission_flags.is_empty() {
        launch_additions.push(json!({
            "kind": "permission", "args": permission_flags,
            "why": format!("control level {level} ([launch.permission_args] in agents/{}.toml)", def.name),
            "off": "control.level.set program (Orkestra then adds no permission flag), or open with plain, or give your own permission flag in extra_args",
        }));
    }
    let mut env: Vec<(String, String)> = if a.plain { Vec::new() } else { def.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect() };
    if !a.plain {
        env.push(("ORKESTRA_AGENT".into(), def.name.clone()));
    }
    // K8: the account is a settings folder handed over by environment variable; never read.
    let account = resolve_account(core, &def.name, a.account.as_deref(), a.use_selected)?;
    if let Some(name) = &account {
        let var = def.config_dir_env.clone().ok_or_else(|| {
            CmdError::bad_params(format!("agent {} has no config_dir_env in its definition; it cannot use accounts", def.name))
        })?;
        let (_, path) = account_row(core, &def.name, name)?;
        if !Path::new(&path).is_dir() {
            return Err(CmdError::not_found(format!("the folder of account {name} does not exist: {path}")));
        }
        launch_additions.push(json!({
            "kind": "env", "name": var, "value": path,
            "why": "the chosen account's settings folder",
            "off": "launch without an account (no `account` option and agents.<program>.selected_account empty)",
        }));
        env.push((var, path));
    }
    // Karar 9b: while a listed program (e.g. a game) runs, the new agent's whole process
    // tree runs on one processor at idle priority. Checked once, now; no polling.
    let quiet_because = quiet_programs_running(core);
    if !quiet_because.is_empty() {
        launch_additions.push(json!({
            "kind": "process", "name": "quiet", "value": quiet_because.join(", "),
            "why": "a program in agents.quiet_programs is running: one processor, idle priority",
            "off": orkestra_core::features::enable_command("quiet").replace("feature.enable", "feature.disable"),
        }));
    }
    // Trigger (b) of the threshold: the definition's limit texts (status_markers.limit).
    // Han kararı (tur 2, karar 2): watched only in the program's own helper terminals; the
    // user's own agent terminal is not watched.
    // INT-006: the screen is watched only while the usage feature is on.
    let limit_watch: Vec<String> = if a.helper.is_some() && core.feature_on("usage") { def.status_markers.get("limit").cloned().unwrap_or_default() } else { vec![] };
    let opts = OpenOptions {
        shell: None,
        program: Some(def.program.clone()),
        args: args.clone(),
        cwd: a.cwd,
        env,
        title: Some(a.title.unwrap_or_else(|| def.title.clone())),
        cols: 0,
        rows: 0,
        quiet: !quiet_because.is_empty(),
        watch: limit_watch.clone(),
    };
    // Karar 9: the shared kit status of this program, computed now (no file watcher).
    // INT-006: the kit file is read only while the kit feature is on.
    let kit = if core.feature_on("kit") { crate::kit::warning_for(core, &def.name) } else { None };
    let meta = TermMeta {
        project_id: a.project_id,
        shell: None,
        agent: Some(def.name.clone()),
        // A plain session has no id Orkestra gave; nothing to resume.
        agent_session: if a.plain { None } else { Some(session.clone()) },
        agent_status: None,
        // The card shows exactly the values build_args gave the process.
        agent_model: model_in.clone().filter(|_| def.model_arg.is_some()),
        agent_effort: effort_in.clone().filter(|_| def.effort_arg.is_some()),
        agent_tier: a.tier.clone(),
        helper_id: a.helper.as_ref().map(|h| h.id.clone()),
        quiet_because,
        account: account.clone(),
        env: vec![],
        waiting_markers: def.status_markers.get("waiting").cloned().unwrap_or_default(),
        // An agent terminal is an agent by itself; lineage is for plain terminals.
        lineage: None,
        context: None,
        kit: kit.clone(),
        limit_watch,
        role: a.member.as_ref().map(|m| m.role.clone()),
        role_of: a.member.as_ref().map(|m| m.role_of.clone()),
        watches: a.member.as_ref().and_then(|m| m.watches),
        exited_at: None,
        own_dir: a.member.as_ref().and_then(|m| Path::new(&m.brief).parent().map(slash)).filter(|d| !d.is_empty()),
        launch_additions: launch_additions.clone(),
        launched_level: if a.plain || a.member.is_some() { None } else { Some(level.clone()) },
        permission_flags: permission_flags.clone(),
        plain: a.plain,
        extra_args: a.extra_args.clone(),
        resumable,
        osc_title: None,
        agent_status_source: None,
        osc_state: None,
        not_reported: [
            ("session", def.session_id_arg.is_none()),
            ("agent_door", def.mcp_config_arg.is_none()),
            ("sub_agents", def.child_hooks_arg.is_none()),
            ("model", def.model_arg.is_none()),
            ("effort", def.effort_arg.is_none()),
        ]
        .into_iter()
        .filter(|(_, missing)| *missing)
        .map(|(k, _)| k.to_string())
        .collect(),
        send_delay_ms: def.send_delay_ms,
        title_working: def.title_marks.as_ref().map(|t| t.working.clone()).unwrap_or_default(),
        title_idle: def.title_marks.as_ref().map(|t| t.idle.clone()).unwrap_or_default(),
        title_state: None,
        turn_hook: !a.plain && hooks_config.is_some() && def.child_hooks_arg.is_some() && def.turn_signal.as_deref() == Some("hook"),
        turn_state: None,
        command_prefixes: def.command_prefixes.clone(),
        typed: String::new(),
    };
    let (model, effort) = (meta.agent_model.clone(), meta.agent_effort.clone());
    let role = meta.role.clone();
    let term = open_terminal(core, d, OpenRequest { id: a.id, opts, meta })?;
    // Adım 5a: a member, reviewer or advisor terminal is never reopened after a restart
    // (its role would be lost; restore_terminals skips and removes it).
    if let (Some(role), Some(tid)) = (role, term["id"].as_u64()) {
        core.store.with_conn(|c| c.execute("UPDATE terminals SET role = ?1 WHERE terminal_id = ?2", params![role, tid as i64]))?;
    }
    Ok(json!({
        "terminal": term, "program": def.program, "args": args,
        "model": model, "effort": effort, "tier": a.tier,
        "account": account, "orkestra_connected": mcp_config.is_some(), "permission_mode": permission_mode,
        "control_level": level, "permission_flags": permission_flags, "user_permission_flag": user_owns_permission,
        "kit": kit, "plain": a.plain, "resumable": resumable, "launch_additions": launch_additions,
        "session_id": if a.plain { Value::Null } else { json!(session) },
    }))
}

/// INT-006 (MIMARI §14.4): a signal the program sent through its terminal. The title goes to
/// the card; a bell or a notification becomes `terminal.notify` (setting
/// terminal.notifications); OSC 7501 sets the card's status (first source, before the waiting
/// texts on the screen).
pub(crate) fn notifications_on(core: &Core) -> bool {
    core.setting("terminal.notifications", None).as_bool() != Some(false)
}

pub(crate) fn on_signal(core: &Core, d: &Daemon, id: TerminalId, signal: orkestra_pty::Signal) {
    use orkestra_pty::Signal;
    let notify = |kind: &str, title: Option<String>, body: String| {
        if notifications_on(core) {
            core.emit("terminal.notify", json!({ "terminal_id": id, "kind": kind, "title": title, "body": body }));
        }
    };
    match signal {
        Signal::Title(raw) => {
            // Gerçek-1, karar 5: the sign at the start only says what the program does; a sign
            // change is no title event, a change of the text after it is.
            let (working, idle) = {
                let m = d.meta_of(id);
                (m.title_working, m.title_idle)
            };
            let (text, state) = split_title(&raw, &working, &idle);
            let text = Some(text).filter(|t| !t.trim().is_empty());
            let changed = {
                let mut m = d.meta.lock().unwrap_or_else(|e| e.into_inner());
                let e = m.entry(id).or_default();
                e.title_state = state;
                std::mem::replace(&mut e.osc_title, text.clone()) != text
            };
            if changed {
                core.emit("terminal.title", json!({ "terminal_id": id, "title": text }));
            }
            refresh_derived_status(core, d, id);
        }
        Signal::Bell => notify("bell", None, String::new()),
        Signal::Notify { kind, title, body } => notify(kind, title, body),
        Signal::Status { fields } => {
            let get = |k: &str| fields.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
            let Some(state) = get("state") else { return };
            if !["idle", "working", "blocked", "done", "error", "clear"].contains(&state.as_str()) {
                return;
            }
            let b64 = |k: &str| {
                get(k).and_then(|v| base64::Engine::decode(&base64::engine::general_purpose::STANDARD, v.as_bytes()).ok()).map(|b| {
                    String::from_utf8_lossy(&b).chars().filter(|c| !c.is_control()).take(200).collect::<String>()
                })
            };
            let (osc_state, status) = if state == "clear" {
                (None, None)
            } else {
                let kind = get("kind").filter(|_| state == "blocked");
                let word = match kind {
                    Some(k) => format!("{state} ({k})"),
                    None => state.clone(),
                };
                let text = match b64("msg") {
                    Some(m) if !m.trim().is_empty() => format!("{word}: {m}"),
                    _ => word,
                };
                (Some(state.clone()), Some(text))
            };
            {
                let mut m = d.meta.lock().unwrap_or_else(|e| e.into_inner());
                let e = m.entry(id).or_default();
                e.osc_state = osc_state.clone();
                e.agent_status = status.clone();
                e.agent_status_source = status.as_ref().map(|_| "osc7501".to_string());
            }
            let _ = core.store.with_conn(|c| c.execute("UPDATE terminals SET agent_status = ?1 WHERE terminal_id = ?2", params![status, id]));
            core.emit(
                "agent.status",
                json!({ "terminal_id": id, "status": status, "source": "osc7501", "state": osc_state, "progress": get("progress") }),
            );
            if matches!(state.as_str(), "idle" | "done" | "blocked") {
                crate::advisor::on_status(core, d, id);
            }
        }
    }
}

/// Split a window title into its text and what its leading sign says (gerçek-1, karar 5):
/// `working` for a sign in `working`, `idle` for one in `idle`, None without a listed sign.
/// The text is what follows the sign.
pub(crate) fn split_title(raw: &str, working: &[String], idle: &[String]) -> (String, Option<String>) {
    let t = raw.trim_start();
    for (list, state) in [(working, "working"), (idle, "idle")] {
        for m in list.iter().filter(|m| !m.is_empty()) {
            if let Some(rest) = t.strip_prefix(m.as_str()) {
                return (rest.trim_start().to_string(), Some(state.to_string()));
            }
        }
    }
    (raw.to_string(), None)
}

/// Card status from the sources after the program's own status sequence (gerçek-1, karar 6):
/// the title sign, then the turn report. The first source with a value wins; the card says
/// which one in `agent_status_source` (`title` or `turn`). OSC 7501 (`osc7501`) and the agent's
/// own report (`agent`) are never overwritten. Without any value the status stays empty.
/// An event goes out only when the status or its source really changed.
pub(crate) fn refresh_derived_status(core: &Core, d: &Daemon, id: TerminalId) {
    let word = |state: &str| core.text(&format!("agent.state.{state}"));
    let (status, source) = {
        let mut m = d.meta.lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = m.get_mut(&id) else { return };
        if matches!(e.agent_status_source.as_deref(), Some("osc7501" | "agent")) {
            return;
        }
        let (state, source) = match (&e.title_state, &e.turn_state) {
            (Some(s), _) => (Some(s.clone()), "title"),
            (None, Some(s)) => (Some(s.clone()), "turn"),
            _ => (None, ""),
        };
        let status = state.map(|s| word(&s));
        let source = status.as_ref().map(|_| source.to_string());
        if e.agent_status == status && e.agent_status_source == source {
            return;
        }
        e.agent_status = status.clone();
        e.agent_status_source = source.clone();
        (status, source)
    };
    let _ = core.store.with_conn(|c| c.execute("UPDATE terminals SET agent_status = ?1 WHERE terminal_id = ?2", params![status, id]));
    core.emit("agent.status", json!({ "terminal_id": id, "status": status, "source": source }));
}

/// A turn end report of the program (agent.turn.report): the turn source says it waits.
pub(crate) fn on_turn_end(core: &Core, d: &Daemon, id: TerminalId) {
    {
        let mut m = d.meta.lock().unwrap_or_else(|e| e.into_inner());
        let e = m.entry(id).or_default();
        e.turn_state = Some("idle".to_string());
        e.typed.clear();
    }
    refresh_derived_status(core, d, id);
}

/// Bytes written to the terminal's input (typed by the user, sent by the core or by an agent):
/// an Enter after typed text, in a program that reports its turn ends, is new input, so the
/// turn source says it works. A line that starts like a program command (definition
/// `command_prefixes`) and an empty line start no turn.
pub(crate) fn on_input(core: &Core, d: &Daemon, id: TerminalId, data: &[u8]) {
    let started = {
        let mut m = d.meta.lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = m.get_mut(&id) else { return };
        if !e.turn_hook {
            return;
        }
        let mut started = false;
        let mut i = 0;
        while i < data.len() {
            let b = data[i];
            i += 1;
            if b == 0x1b {
                // An escape sequence is no typed text: skip it up to its final byte.
                if data.get(i) == Some(&b'[') {
                    i += 1;
                    while i < data.len() && !(0x40..=0x7e).contains(&data[i]) {
                        i += 1;
                    }
                    i += 1;
                } else {
                    i += 1;
                }
            } else if b == b'\r' || b == b'\n' {
                let typed = std::mem::take(&mut e.typed);
                let is_command = e.command_prefixes.iter().any(|p| !p.is_empty() && typed.starts_with(p.as_str()));
                if !typed.trim().is_empty() && !is_command {
                    started = true;
                }
            } else if b >= 0x20 && b != 0x7f && e.typed.len() < 64 {
                // Only the start of the line matters.
                e.typed.push(b as char);
            } else if b == 0x7f || b == 0x08 {
                e.typed.pop();
            }
        }
        if started && e.turn_state.as_deref() != Some("working") {
            e.turn_state = Some("working".to_string());
            true
        } else {
            false
        }
    };
    if started {
        refresh_derived_status(core, d, id);
    }
}

/// What `additions` needs to know about one launch.
struct AdditionInputs<'a> {
    model: Option<&'a str>,
    effort: Option<&'a str>,
    session: &'a str,
    resume: bool,
    mcp: Option<&'a Path>,
    hooks: Option<&'a Path>,
    plain: bool,
    helper: bool,
    member: bool,
}

/// INT-006 (MIMARI §14.3, karar 7): every flag, file and environment variable Orkestra adds to
/// an agent's launch, with what it is for and how to turn it off. A plain launch adds nothing.
fn additions(def: &agents::AgentDef, i: &AdditionInputs) -> Vec<Value> {
    if i.plain {
        return Vec::new();
    }
    let mut out = Vec::new();
    let name = &def.name;
    if !def.args.is_empty() {
        out.push(json!({ "kind": "flag", "args": def.args, "why": format!("the agent definition's own arguments (agents/{name}.toml, args)"), "off": format!("edit agents/{name}.toml, or launch with plain: true") }));
    }
    if let (Some(flag), Some(m)) = (&def.model_arg, i.model.filter(|s| !s.is_empty())) {
        out.push(json!({ "kind": "flag", "args": [flag, m], "why": "the model chosen by the launch, its tier or agent.default_model", "off": "leave model, tier and agent.default_model empty (the program picks its own model)" }));
    }
    if let (Some(flag), Some(e)) = (&def.effort_arg, i.effort.filter(|s| !s.is_empty())) {
        out.push(json!({ "kind": "flag", "args": [flag, e], "why": "the effort chosen by the launch, its tier or agent.default_effort", "off": "leave effort, tier and agent.default_effort empty" }));
    }
    if i.resume {
        if let Some(words) = &def.resume_command {
            let w: Vec<String> = words.iter().map(|w| w.replace("{session}", i.session)).collect();
            out.push(json!({ "kind": "flag", "args": w, "why": "resume the stored session", "off": "launch without resume" }));
        } else if let Some(flag) = &def.resume_arg {
            out.push(json!({ "kind": "flag", "args": [flag, i.session], "why": "resume the stored session", "off": "launch without resume" }));
        }
    } else if let Some(flag) = &def.session_id_arg {
        out.push(json!({ "kind": "flag", "args": [flag, i.session], "why": "a session id Orkestra knows, so it can resume the session after a restart", "off": "launch with plain: true (then Orkestra cannot resume it)" }));
    }
    if i.helper {
        out.push(json!({ "kind": "flag", "name": "helper", "why": "a helper run: its permission arguments, task prompt and folders ([helper] in the definition)", "off": "this is the helper's job itself; not a separate switch" }));
    }
    if i.member {
        out.push(json!({ "kind": "flag", "name": "member", "why": "a debate, review or advisor session: its prompt, read-only arguments and folder ([member] in the definition)", "off": "this is the session's job itself; not a separate switch" }));
    }
    if let (Some(flag), Some(p)) = (&def.mcp_config_arg, i.mcp) {
        out.push(json!({ "kind": "file", "args": [flag, p.display().to_string()], "name": p.display().to_string(), "why": "Orkestra's agent door (the agent can call Orkestra's commands)", "off": format!("settings.set agents.{name}.connect_orkestra false") }));
    }
    if let (Some(flag), Some(p)) = (&def.child_hooks_arg, i.hooks) {
        let off = if i.member { "always on for a debate, review or advisor session (its disk path check)".to_string() } else { format!("settings.set agents.{name}.child_hooks false") };
        out.push(json!({ "kind": "file", "args": [flag, p.display().to_string()], "name": p.display().to_string(), "why": "hook settings: sub agent reports and the tool check", "off": off }));
    }
    for (k, v) in &def.env {
        out.push(json!({ "kind": "env", "name": k, "value": v, "why": format!("the agent definition's environment (agents/{name}.toml, env)"), "off": format!("edit agents/{name}.toml, or launch with plain: true") }));
    }
    out.push(json!({ "kind": "env", "name": "ORKESTRA_AGENT", "value": name, "why": "tells Orkestra's hooks which program runs", "off": "launch with plain: true" }));
    out
}

/// Reopen terminals stored before the last shutdown (MIMARI §8).
pub fn restore_terminals(core: &Core, d: &Daemon) -> usize {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(TerminalId, Option<String>, String, String, String, String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>)> = core
        .store
        .with_conn(|c| {
            // Adım 5a: debate members, reviewers and advisors are not reopened (like helpers);
            // their records become stopped in each module's settle_on_start.
            c.execute("DELETE FROM terminals WHERE role IN ('member', 'reviewer', 'advisor')", [])?;
            let mut st = c.prepare(
                "SELECT terminal_id, project_id, title, program, args, cwd, shell, agent, agent_session, agent_model, agent_effort, account, agent_tier, agent_lineage, launch FROM terminals ORDER BY terminal_id",
            )?;
            let rows = st.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?, r.get(12)?, r.get(13)?, r.get(14)?))
            })?;
            rows.collect()
        })
        .unwrap_or_default();
    if let Some(max) = rows.iter().map(|r| r.0).max() {
        d.set_min_next_id(max + 1);
    }
    if core.setting("terminal.restore_on_start", None).as_bool() == Some(false) {
        let _ = core.store.with_conn(|c| c.execute("DELETE FROM terminals", []));
        return 0;
    }
    let mut n = 0;
    // The opener (agent tree nesting) survives the restart.
    let openers = crate::tree::opened_by_of(core);
    for (id, project_id, title, program, args, cwd, shell, agent, session, model, effort, account, tier, lineage, launch) in rows {
        // INT-006: a plain launch reopens plain (a new session; it was never resumable) and
        // the user's own flags come back in the same order.
        let launch: Value = launch.and_then(|l| serde_json::from_str(&l).ok()).unwrap_or(Value::Null);
        let plain = launch["plain"].as_bool() == Some(true);
        let extra_args: Vec<String> = launch["extra_args"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        // A restored plain terminal keeps its agent lineage (karar 2: until the user closes it).
        let lineage: Option<Lineage> = lineage.and_then(|l| serde_json::from_str(&l).ok());
        let res = if let Some(agent) = agent {
            launch_agent(
                core,
                d,
                AgentLaunch {
                    program: &agent,
                    project_id,
                    cwd: Some(PathBuf::from(cwd)),
                    model,
                    effort,
                    tier,
                    helper: None,
                    member: None,
                    resume: !plain && session.is_some(),
                    session: if plain { None } else { session },
                    title: Some(title),
                    id: Some(id),
                    // A resumed session lives in the folder it started in.
                    account,
                    use_selected: false,
                    plain,
                    extra_args,
                },
            )
        } else {
            let args: Vec<String> = serde_json::from_str(&args).unwrap_or_default();
            let opts = OpenOptions {
                shell: None,
                program: Some(program),
                args,
                cwd: Some(PathBuf::from(cwd)),
                env: vec![],
                title: Some(title),
                cols: 0,
                rows: 0,
                quiet: false,
                watch: vec![],
            };
            open_terminal(core, d, OpenRequest { id: Some(id), opts, meta: TermMeta { project_id, shell, lineage, ..Default::default() } })
        };
        if res.is_ok() {
            if let Some(by) = openers.get(&id) {
                crate::tree::note_opener(core, id, by);
            }
        }
        match res {
            Ok(_) => n += 1,
            Err(_) => forget_terminal(core, d, id),
        }
    }
    n
}

async fn git(dir: &Path, args: &[&str]) -> Result<String, CmdError> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = cmd.output().await.map_err(|e| CmdError::internal(format!("git could not start: {e}")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(CmdError::new("git_failed", String::from_utf8_lossy(&out.stderr).trim().to_string()))
    }
}

fn parse_worktrees(porcelain: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut cur: Option<serde_json::Map<String, Value>> = None;
    for line in porcelain.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            if let Some(m) = cur.take() {
                out.push(Value::Object(m));
            }
            continue;
        }
        let m = cur.get_or_insert_with(serde_json::Map::new);
        if let Some(p) = line.strip_prefix("worktree ") {
            m.insert("path".into(), json!(p));
            m.insert("is_main".into(), json!(out.is_empty()));
            m.insert("branch".into(), Value::Null);
        } else if let Some(h) = line.strip_prefix("HEAD ") {
            m.insert("head".into(), json!(h));
        } else if let Some(b) = line.strip_prefix("branch ") {
            m.insert("branch".into(), json!(b.trim_start_matches("refs/heads/")));
        } else if line == "detached" {
            m.insert("detached".into(), json!(true));
        }
    }
    out
}

fn norm(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// Line count of a new file and whether it looks binary (a NUL byte in the first 8 KB).
fn count_lines(path: &Path) -> (u64, bool) {
    match std::fs::read(path) {
        Ok(bytes) => {
            if bytes.iter().take(8192).any(|b| *b == 0) {
                (0, true)
            } else {
                let n = bytes.iter().filter(|b| **b == b'\n').count() as u64;
                (if bytes.last().is_some_and(|b| *b != b'\n') { n + 1 } else { n }, false)
            }
        }
        Err(_) => (0, false),
    }
}

/// Diff text for a file git does not track yet: every line is added.
fn untracked_patch(full: &Path, rel: &str) -> String {
    let (n, binary) = count_lines(full);
    if binary {
        return format!("Binary file {rel} is new\n");
    }
    let body = std::fs::read_to_string(full).unwrap_or_default();
    let mut out = format!("--- /dev/null\n+++ b/{rel}\n@@ -0,0 +1,{n} @@\n");
    for line in body.lines() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Cut `text` to at most `max` bytes on a character boundary.
fn cut_text(text: String, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// Run a program without a window, wait at most `limit`, return its standard output.
pub(crate) fn run_with_timeout(exe: &str, args: &[String], limit: std::time::Duration) -> Result<String, String> {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not start {exe}: {e}"))?;
    let mut out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = out.as_mut() {
            use std::io::Read;
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let deadline = std::time::Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{exe} did not finish within {} s", limit.as_secs()));
            }
        }
    }
    reader.join().map_err(|_| "output reader failed".to_string())
}

/// Shells found on this computer (karar 10): only these are offered as choices.
pub fn available_shells() -> Vec<String> {
    [("powershell", ShellKind::Powershell), ("pwsh", ShellKind::Pwsh), ("cmd", ShellKind::Cmd), ("git-bash", ShellKind::GitBash)]
        .into_iter()
        .filter(|(_, k)| orkestra_pty::resolve_program(&OpenOptions { shell: Some(k.clone()), ..Default::default() }).is_ok())
        .map(|(n, _)| n.to_string())
        .collect()
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    // ---------------- hook notification (INT-006, MIMARI §14a) ----------------
    // The program's notification hook runs `orkestra notify-report`, which calls this. It is the
    // same event as a notification sequence (`terminal.notify`, setting `terminal.notifications`),
    // with kind `hook`; accepted only from the caller's own terminal (found in the process tree),
    // so no terminal can claim to be another one.
    b.sync_handler("agent.notify.report", move |ctx, p| {
        let Some(own) = ctx.actor.terminal() else {
            return Err(CmdError::new("denied", format!("a hook notification comes only from inside a terminal (the program's hook runs there); this caller is {}", ctx.actor.as_str())));
        };
        let clean = |k: &str, n: usize| {
            s(&p, k).map(|v| v.chars().filter(|c| !c.is_control() || *c == ' ').take(n).collect::<String>()).filter(|v| !v.trim().is_empty())
        };
        let (body, title, kind) = (clean("message", 500).unwrap_or_default(), clean("title", 120), clean("notification_type", 60));
        let on = notifications_on(&ctx.core);
        if on {
            ctx.core.emit("terminal.notify", json!({ "terminal_id": own, "kind": "hook", "title": title, "body": body, "notification_type": kind }));
        }
        Ok(json!({ "terminal_id": own, "emitted": on }))
    });

    // ---------------- terminal ----------------
    let dd = d.clone();
    b.sync_handler("terminal.open", move |ctx, p| {
        let core = &ctx.core;
        let project_id = s(&p, "project_id").map(str::to_string);
        let cwd = match (s(&p, "cwd"), &project_id) {
            (Some(c), _) => Some(PathBuf::from(c)),
            (None, Some(pid)) => Some(project_path(core, pid)?),
            _ => None,
        };
        let program = s(&p, "program").map(str::to_string);
        let shell_name = match s(&p, "shell") {
            Some(sh) => sh.to_string(),
            None => core.setting("terminal.default_shell", project_id.as_deref()).as_str().unwrap_or("powershell").to_string(),
        };
        let shell = if program.is_none() { Some(shell_kind(&shell_name)?) } else { None };
        let meta_shell = shell.as_ref().map(|_| shell_name.clone());
        let args: Vec<String> = p
            .get("args")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let opts = OpenOptions {
            shell,
            program,
            args,
            cwd,
            env: vec![],
            title: s(&p, "title").map(str::to_string),
            cols: p.get("cols").and_then(Value::as_u64).unwrap_or(0) as u16,
            rows: p.get("rows").and_then(Value::as_u64).unwrap_or(0) as u16,
            quiet: false,
            watch: vec![],
        };
        let kb = core.setting("terminal.buffer_kb", None).as_u64().unwrap_or(1024) as usize;
        dd.pty.set_buffer_bytes(kb * 1024);
        // Karar 2a: a terminal an agent call opens is agent lineage from its first byte.
        let lineage = ctx.actor.is_agent().then(|| Lineage::new(&ctx.actor, "opened"));
        let meta = TermMeta { project_id, shell: meta_shell, lineage, ..Default::default() };
        let t = open_terminal(core, &dd, OpenRequest { id: None, opts, meta })?;
        Ok(json!({ "terminal": t }))
    });

    let dd = d.clone();
    b.sync_handler("terminal.list", move |ctx, p| {
        let pid = s(&p, "project_id");
        let list: Vec<Value> = dd
            .pty
            .list()
            .iter()
            .map(|i| dd.terminal_json(&ctx.core, i))
            .filter(|v| pid.is_none() || v["project_id"].as_str() == pid)
            .collect();
        Ok(json!({ "terminals": list }))
    });

    let dd = d.clone();
    b.sync_handler("terminal.write", move |ctx, p| {
        let id = tid(&p)?;
        let data = p.get("data").and_then(Value::as_str).unwrap_or("");
        dd.pty.get(id).map_err(pty_err)?;
        dd.mark_written(&ctx.core, id, &ctx.actor);
        if p.get("submit").and_then(Value::as_bool).unwrap_or(false) {
            // The text goes first; its Enter goes in a second write after the program's wait.
            crate::send::send_line(&ctx.core, &dd, id, data).map_err(pty_err)?;
            return Ok(json!({ "terminal_id": id, "bytes": data.len(), "submit": true }));
        }
        dd.pty.write(id, data.as_bytes()).map_err(pty_err)?;
        on_input(&ctx.core, &dd, id, data.as_bytes());
        Ok(json!({ "terminal_id": id, "bytes": data.len() }))
    });

    let dd = d.clone();
    b.sync_handler("terminal.resize", move |_ctx, p| {
        let id = tid(&p)?;
        let cols = p["cols"].as_u64().unwrap_or(120) as u16;
        let rows = p["rows"].as_u64().unwrap_or(30) as u16;
        dd.pty.resize(id, cols, rows).map_err(pty_err)?;
        Ok(json!({ "terminal_id": id, "cols": cols, "rows": rows }))
    });

    let dd = d.clone();
    b.sync_handler("terminal.read", move |ctx, p| {
        let id = tid(&p)?;
        // Adım 5a, karar 6: in phase 1 a debate member cannot read a fellow member's screen.
        if let Some(why) = crate::debate::peek_blocked(&ctx.core, &dd, &ctx.actor, id) {
            return Err(CmdError::new("denied", why));
        }
        let lines = p.get("lines").and_then(Value::as_u64).unwrap_or(0) as usize;
        let sc = dd.pty.read_screen(id, lines).map_err(pty_err)?;
        Ok(serde_json::to_value(sc).unwrap_or(Value::Null))
    });

    let dd = d.clone();
    b.sync_handler("terminal.close", move |ctx, p| {
        let id = tid(&p)?;
        let report = dd.pty.close(id).map_err(pty_err)?;
        forget_terminal(&ctx.core, &dd, id);
        let closed = report.processes_left == 0;
        ctx.core.emit("terminal.closed", json!({ "terminal_id": id, "processes_left": report.processes_left }));
        Ok(json!({ "terminal_id": id, "closed": closed, "processes": report.processes, "processes_left": report.processes_left }))
    });

    let dd = d.clone();
    b.sync_handler("terminal.rename", move |ctx, p| {
        let id = tid(&p)?;
        let title = p.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if title.is_empty() {
            return Err(CmdError::bad_params("title is empty"));
        }
        let old = dd.pty.get(id).map_err(pty_err)?.title;
        dd.pty.rename(id, &title).map_err(pty_err)?;
        ctx.core.store.with_conn(|c| c.execute("UPDATE terminals SET title = ?1 WHERE terminal_id = ?2", params![title, id]))?;
        ctx.core.emit("terminal.renamed", json!({ "terminal_id": id, "title": title }));
        Ok(json!({ "terminal_id": id, "title": title, "old_title": old }))
    });

    // The WebSocket layer streams the data after these succeed.
    let dd = d.clone();
    b.sync_handler("terminal.attach", move |ctx, p| {
        let id = tid(&p)?;
        dd.pty.get(id).map_err(pty_err)?;
        // Adım 5a, karar 6: no stream of a fellow member's terminal in phase 1.
        if let Some(why) = crate::debate::peek_blocked(&ctx.core, &dd, &ctx.actor, id) {
            return Err(CmdError::new("denied", why));
        }
        Ok(json!({ "terminal_id": id }))
    });
    b.sync_handler("terminal.detach", move |_ctx, p| Ok(json!({ "terminal_id": tid(&p)? })));

    // ---------------- project ----------------
    b.sync_handler("project.add", |ctx, p| {
        let raw = s(&p, "path").ok_or_else(|| CmdError::bad_params("path is required"))?;
        let path = raw.replace('\\', "/").trim_end_matches('/').to_string();
        if !Path::new(&path).is_dir() {
            return Err(CmdError::not_found(format!("folder {path} does not exist")));
        }
        let existing: Option<String> = ctx.core.store.with_conn(|c| {
            let mut st = c.prepare("SELECT project_id, path FROM projects")?;
            let rows: Vec<(String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            Ok(rows.into_iter().find(|(_, pp)| norm(pp) == norm(&path)).map(|(id, _)| id))
        })?;
        if let Some(id) = existing {
            return Ok(json!({ "project": project_row(&ctx.core, &id)?, "existed": true }));
        }
        let name = s(&p, "name").map(str::to_string).unwrap_or_else(|| {
            Path::new(&path).file_name().and_then(|n| n.to_str()).unwrap_or(&path).to_string()
        });
        let id = format!("p-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        ctx.core.store.with_conn(|c| {
            c.execute(
                "INSERT INTO projects(project_id, name, path, added_at) VALUES (?1, ?2, ?3, ?4)",
                params![id, name, path, orkestra_core::now_rfc3339()],
            )
        })?;
        ctx.core.emit("project.changed", json!({ "project_id": id, "change": "added" }));
        Ok(json!({ "project": project_row(&ctx.core, &id)? }))
    });

    b.sync_handler("project.list", |ctx, _p| {
        let ids: Vec<String> = ctx.core.store.with_conn(|c| {
            let mut st = c.prepare("SELECT project_id FROM projects ORDER BY name COLLATE NOCASE")?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect()
        })?;
        let list: Result<Vec<Value>, CmdError> = ids.iter().map(|id| project_row(&ctx.core, id)).collect();
        Ok(json!({ "projects": list? }))
    });

    b.sync_handler("project.remove", |ctx, p| {
        let id = s(&p, "project_id").unwrap_or("");
        let row = project_row(&ctx.core, id)?;
        ctx.core.store.with_conn(|c| c.execute("DELETE FROM projects WHERE project_id = ?1", params![id]))?;
        ctx.core.emit("project.changed", json!({ "project_id": id, "change": "removed" }));
        Ok(json!({ "project_id": id, "removed": true, "path": row["path"] }))
    });

    let dd = d.clone();
    b.handler("project.open", move |ctx: Ctx, p: Value| {
        let dd = dd.clone();
        async move {
            let id = s(&p, "project_id").unwrap_or("").to_string();
            let project = project_row(&ctx.core, &id)?;
            ctx.core.store.with_conn(|c| {
                c.execute("UPDATE projects SET last_opened = ?1 WHERE project_id = ?2", params![orkestra_core::now_rfc3339(), id])
            })?;
            let path = PathBuf::from(project["path"].as_str().unwrap_or_default());
            let worktrees = if project["is_git"] == true {
                git(&path, &["worktree", "list", "--porcelain"]).await.map(|o| parse_worktrees(&o)).unwrap_or_default()
            } else {
                vec![]
            };
            let terminals: Vec<Value> = dd
                .pty
                .list()
                .iter()
                .map(|i| dd.terminal_json(&ctx.core, i))
                .filter(|v| v["project_id"].as_str() == Some(id.as_str()))
                .collect();
            Ok(json!({ "project": project, "worktrees": worktrees, "terminals": terminals }))
        }
    });

    // ---------------- worktree ----------------
    b.handler("worktree.list", |ctx: Ctx, p: Value| async move {
        let path = project_path(&ctx.core, s(&p, "project_id").unwrap_or(""))?;
        let out = git(&path, &["worktree", "list", "--porcelain"]).await?;
        Ok(json!({ "worktrees": parse_worktrees(&out) }))
    });

    b.handler("worktree.create", |ctx: Ctx, p: Value| async move {
        let pid = s(&p, "project_id").unwrap_or("").to_string();
        let path = project_path(&ctx.core, &pid)?;
        let branch = s(&p, "branch").ok_or_else(|| CmdError::bad_params("branch is required"))?.to_string();
        if branch.starts_with('-') || branch.contains("..") || branch.chars().any(|c| c.is_whitespace()) {
            return Err(CmdError::bad_params("branch name is not valid"));
        }
        let wt_path = match s(&p, "path") {
            Some(x) => PathBuf::from(x),
            None => {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("project");
                path.parent().unwrap_or(&path).join(format!("{name}-worktrees")).join(branch.replace('/', "-"))
            }
        };
        let wt = wt_path.display().to_string().replace('\\', "/");
        let mut args = vec!["worktree", "add", "-b", branch.as_str(), wt.as_str()];
        if let Some(base) = s(&p, "base") {
            args.push(base);
        }
        git(&path, &args).await?;
        let list = parse_worktrees(&git(&path, &["worktree", "list", "--porcelain"]).await?);
        let created = list
            .into_iter()
            .find(|w| w["path"].as_str().map(norm) == Some(norm(&wt)))
            .unwrap_or_else(|| json!({ "path": wt, "branch": branch }));
        ctx.core.emit("project.changed", json!({ "project_id": pid, "change": "worktree.created", "path": wt }));
        Ok(json!({ "worktree": created }))
    });

    b.handler("worktree.remove", |ctx: Ctx, p: Value| async move {
        let pid = s(&p, "project_id").unwrap_or("").to_string();
        let path = project_path(&ctx.core, &pid)?;
        let wt = s(&p, "path").ok_or_else(|| CmdError::bad_params("path is required"))?.to_string();
        let list = parse_worktrees(&git(&path, &["worktree", "list", "--porcelain"]).await?);
        let found = list.iter().find(|w| w["path"].as_str().map(norm) == Some(norm(&wt)));
        match found {
            None => return Err(CmdError::not_found(format!("{wt} is not a worktree of this project (worktree.list)"))),
            Some(w) if w["is_main"] == true => return Err(CmdError::bad_params("the main folder cannot be removed")),
            _ => {}
        }
        let mut args = vec!["worktree", "remove"];
        if p.get("force").and_then(Value::as_bool) == Some(true) {
            args.push("--force");
        }
        args.push(&wt);
        git(&path, &args).await?;
        ctx.core.emit("project.changed", json!({ "project_id": pid, "change": "worktree.removed", "path": wt }));
        Ok(json!({ "path": wt, "removed": true }))
    });

    b.handler("worktree.status", |ctx: Ctx, p: Value| async move {
        let main = project_path(&ctx.core, s(&p, "project_id").unwrap_or(""))?;
        let path = s(&p, "path").map(PathBuf::from).unwrap_or(main);
        let out = git(&path, &["status", "--porcelain=v1", "-b"]).await?;
        let mut branch = Value::Null;
        let (mut ahead, mut behind) = (0i64, 0i64);
        let mut files = Vec::new();
        for line in out.lines() {
            if let Some(h) = line.strip_prefix("## ") {
                let name = h.split("...").next().unwrap_or(h).split(' ').next().unwrap_or(h);
                branch = json!(name);
                if let Some(i) = h.find("ahead ") {
                    ahead = h[i + 6..].split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse().ok()).unwrap_or(0);
                }
                if let Some(i) = h.find("behind ") {
                    behind = h[i + 7..].split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse().ok()).unwrap_or(0);
                }
            } else if line.len() > 3 {
                files.push(json!({ "status": line[..2].trim(), "path": &line[3..] }));
            }
        }
        let summary = format!("{} changed, {} ahead, {} behind", files.len(), ahead, behind);
        Ok(json!({ "path": path.display().to_string().replace('\\', "/"), "branch": branch, "changed_files": files, "ahead": ahead, "behind": behind, "summary": summary }))
    });

    // ---------------- agent ----------------
    let dd = d.clone();
    b.sync_handler("agent.list", move |_ctx, _p| {
        let list: Vec<Value> = dd.agent_defs()
            .into_iter()
            .map(|(def, err)| {
                let resolved = if err.is_none() {
                    orkestra_pty::resolve_program(&OpenOptions { program: Some(def.program.clone()), ..Default::default() }).ok()
                } else {
                    None
                };
                json!({
                    "name": def.name, "title": def.title, "program": def.program,
                    "available": resolved.is_some(),
                    "path": resolved.map(|r| r.0),
                    "error": err,
                })
            })
            .collect();
        Ok(json!({ "agents": list, "folder": dd.agents_dir.display().to_string() }))
    });

    let dd = d.clone();
    b.sync_handler("agent.launch", move |ctx, p| {
        let core = &ctx.core;
        let project_id = s(&p, "project_id").map(str::to_string);
        let scope = project_id.as_deref();
        // INT-006 (karar 5, 6): no program name is written in the code; an empty
        // agent.default_program resolves to the first installed program.
        let program = crate::ozellik::resolve_program(core, &dd, s(&p, "program"), "agent.default_program", scope)?;
        let plain = p.get("plain").and_then(Value::as_bool) == Some(true);
        let extra_args: Vec<String> = p
            .get("extra_args")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        if plain && s(&p, "resume_session").is_some() {
            return Err(CmdError::bad_params("plain and resume_session do not go together: a plain launch has no Orkestra session id to resume; give the program's own resume flag in extra_args"));
        }
        let cwd = match (s(&p, "cwd"), &project_id) {
            (Some(c), _) => Some(PathBuf::from(c)),
            (None, Some(pid)) => Some(project_path(core, pid)?),
            _ => None,
        };
        let resume = s(&p, "resume_session").map(str::to_string);
        let mut account = resolve_account(core, &program, s(&p, "account"), true)?;
        // Karar 5a: below the threshold a new agent of this program is refused, or goes to
        // the first eligible backup target when handover is on.
        let redirect = crate::devir::gate(core, &dd, &program, account.as_deref(), false)?;
        let (mut program, mut tier_in, mut model_in, mut effort_in) = (program, s(&p, "tier"), s(&p, "model"), s(&p, "effort"));
        let mut redirected = Value::Null;
        if let Some((target, low)) = &redirect {
            redirected = json!({ "from": program, "to": target.label(), "reason": low.json(core) });
            program = target.program.clone();
            account = target.account.clone().or(resolve_account(core, &program, None, true)?);
            model_in = target.model.as_deref();
            effort_in = None;
            if crate::devir::tier_table(core, &program, tier_in).is_none() {
                tier_in = None;
            }
        }
        let (model, effort, tier) = pick_model(core, &program, scope, tier_in, model_in, effort_in)?;
        let _guard = dd.launch_lock.lock().unwrap_or_else(|e| e.into_inner());
        check_limit(core, &dd)?;
        let mut out = launch_agent(
            core,
            &dd,
            AgentLaunch {
                program: &program,
                project_id,
                cwd,
                model,
                effort,
                tier,
                helper: None,
                member: None,
                resume: resume.is_some(),
                session: resume,
                title: s(&p, "title").map(str::to_string),
                id: None,
                account,
                use_selected: false,
                plain,
                extra_args,
            },
        )?;
        out["redirected"] = redirected;
        if let Some(tid) = out["terminal"]["id"].as_u64() {
            crate::tree::note_opener(core, tid as TerminalId, ctx.actor.as_str());
        }
        Ok(out)
    });

    let dd = d.clone();
    b.sync_handler("agent.status.set", move |ctx, p| {
        // An agent the core found in a terminal's process tree writes only its own card.
        let id = match (ctx.actor.terminal(), p.get("terminal_id").and_then(Value::as_u64)) {
            (Some(own), None) => own,
            (Some(own), Some(asked)) if asked as TerminalId != own => {
                return Err(CmdError::new(
                    "denied",
                    format!("an agent writes only its own card: you are terminal {own}, not {asked}"),
                ));
            }
            _ => tid(&p)?,
        };
        dd.pty.get(id).map_err(pty_err)?;
        let status: String = p.get("status").and_then(Value::as_str).unwrap_or("").chars().take(200).collect();
        let status = status.replace(['\r', '\n'], " ");
        let new = if status.trim().is_empty() { None } else { Some(status) };
        let old = {
            let mut m = dd.meta.lock().unwrap_or_else(|e| e.into_inner());
            let e = m.entry(id).or_default();
            e.agent_status_source = new.as_ref().map(|_| "agent".to_string());
            std::mem::replace(&mut e.agent_status, new.clone())
        };
        ctx.core
            .store
            .with_conn(|c| c.execute("UPDATE terminals SET agent_status = ?1 WHERE terminal_id = ?2", params![new, id]))?;
        ctx.core.emit("agent.status", json!({ "terminal_id": id, "status": new, "actor": ctx.actor.as_str() }));
        // Adım 5a: a status report is a turn end signal for an advisor (turn_signal = status).
        crate::advisor::on_status(&ctx.core, &dd, id);
        Ok(json!({ "terminal_id": id, "status": new, "old_status": old }))
    });

    // ---------------- identity, root (K7, K11) ----------------
    let dd = d.clone();
    b.sync_handler("terminal.identity", move |ctx, p| {
        let id = p.get("terminal_id").and_then(Value::as_u64).ok_or_else(|| {
            CmdError::bad_params(
                "terminal_id is required; inside an Orkestra terminal `orkestra run terminal.identity` and the agent door fill it from ORKESTRA_TERMINAL_ID",
            )
        })? as TerminalId;
        let info = dd.pty.get(id).map_err(pty_err)?;
        let m = dd.meta_of(id);
        let project_path = m.project_id.as_deref().and_then(|pid| project_path(&ctx.core, pid).ok()).map(|p| slash(&p));
        let worktree = gitfs::locate(Path::new(&info.cwd)).map(|l| {
            json!({ "path": slash(&l.worktree_root), "main_root": slash(&l.main_root), "is_linked": l.is_linked, "branch": l.branch })
        });
        let env: serde_json::Map<String, Value> = m.env.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        Ok(json!({
            "terminal_id": id, "title": info.title, "cwd": info.cwd.replace('\\', "/"),
            "project_id": m.project_id, "project_path": project_path, "worktree": worktree,
            "agent": m.agent, "session_id": m.agent_session, "account": m.account, "env": env,
            "agent_lineage": m.lineage,
            // INT-008 (agent_tools): the program's own question and task tools; the agent door adds them to its help text.
            "own_ask_tool": m.agent.as_deref().and_then(|a| dd.find_agent(a).ok()).and_then(|def| def.own_ask_tool),
            "own_task_tool": m.agent.as_deref().and_then(|a| dd.find_agent(a).ok()).and_then(|def| def.own_task_tool),
        }))
    });

    b.sync_handler("project.root", |ctx, p| {
        let raw = s(&p, "path").ok_or_else(|| CmdError::bad_params("path is required"))?;
        let path = PathBuf::from(raw);
        if !path.exists() {
            return Err(CmdError::not_found(format!("{raw} does not exist")));
        }
        let loc = gitfs::locate(&path);
        let root = loc.as_ref().map(|l| slash(&l.main_root));
        let worktree_root = loc.as_ref().map(|l| slash(&l.worktree_root));
        let projects: Vec<(String, String)> = ctx.core.store.with_conn(|c| {
            let mut st = c.prepare("SELECT project_id, path FROM projects")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        })?;
        let project_id = root
            .as_deref()
            .and_then(|r| projects.iter().find(|(_, pp)| norm(pp) == norm(r)))
            .map(|(id, _)| id.clone());
        Ok(json!({
            "path": slash(&path), "root": root, "worktree_root": worktree_root,
            "is_worktree": loc.as_ref().map(|l| l.is_linked).unwrap_or(false),
            "branch": loc.and_then(|l| l.branch), "project_id": project_id,
        }))
    });

    // ---------------- accounts, usage (K8, K12) ----------------
    let dd = d.clone();
    b.sync_handler("account.list", move |ctx, p| {
        let _ = &dd;
        let filter = s(&p, "program").map(str::to_string);
        let rows: Vec<(String, String, String, String, bool)> = ctx.core.store.with_conn(|c| {
            let mut st = c.prepare("SELECT program, name, path, added_at, selected FROM accounts ORDER BY program, name")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, i64>(4)? == 1)))?;
            rows.collect()
        })?;
        let mut selected = serde_json::Map::new();
        let list: Vec<Value> = rows
            .into_iter()
            .filter(|r| filter.as_deref().map(|f| f == r.0).unwrap_or(true))
            .map(|(program, name, path, added_at, sel)| {
                if sel {
                    selected.insert(program.clone(), json!(name));
                }
                // Only whether the folder exists; its contents are never read.
                let exists = Path::new(&path).is_dir();
                json!({ "name": name, "program": program, "path": path, "folder_exists": exists, "selected": sel, "added_at": added_at })
            })
            .collect();
        Ok(json!({ "accounts": list, "selected": selected }))
    });

    let dd = d.clone();
    b.sync_handler("account.add", move |ctx, p| {
        let name = s(&p, "name").unwrap_or("").to_string();
        if name.is_empty() || name.len() > 40 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(CmdError::bad_params("name must be 1-40 letters, digits, - or _"));
        }
        let program = crate::ozellik::resolve_program(&ctx.core, &dd, s(&p, "program"), "agent.default_program", None)?;
        let def = dd.find_agent(&program).map_err(CmdError::not_found)?;
        if def.config_dir_env.is_none() {
            return Err(CmdError::bad_params(format!("agent {program} has no config_dir_env in its definition; it cannot use accounts")));
        }
        let path = s(&p, "path").unwrap_or("").replace('\\', "/").trim_end_matches('/').to_string();
        if !Path::new(&path).is_dir() {
            return Err(CmdError::not_found(format!("folder {path} does not exist; create it first (the program fills it at its first login)")));
        }
        if account_row(&ctx.core, &program, &name).is_ok() {
            return Err(CmdError::conflict(format!("{program} already has an account named {name}")));
        }
        let at = orkestra_core::now_rfc3339();
        ctx.core.store.with_conn(|c| {
            c.execute("INSERT INTO accounts(program, name, path, added_at) VALUES (?1, ?2, ?3, ?4)", params![program, name, path, at])
        })?;
        ctx.core.emit("account.changed", json!({ "program": program, "name": name, "change": "added" }));
        Ok(json!({ "account": { "name": name, "program": program, "path": path, "folder_exists": true, "selected": false, "added_at": at } }))
    });

    let dd = d.clone();
    b.sync_handler("account.remove", move |ctx, p| {
        let name = s(&p, "name").unwrap_or("").to_string();
        let program = crate::ozellik::resolve_program(&ctx.core, &dd, s(&p, "program"), "agent.default_program", None)?;
        let (_, path) = account_row(&ctx.core, &program, &name)?;
        let was_selected = selected_account(&ctx.core, &program)?.as_deref() == Some(name.as_str());
        ctx.core
            .store
            .with_conn(|c| c.execute("DELETE FROM accounts WHERE program = ?1 AND name = ?2", params![program, name]))?;
        ctx.core.emit("account.changed", json!({ "program": program, "name": name, "change": "removed" }));
        Ok(json!({ "name": name, "program": program, "path": path, "removed": true, "was_selected": was_selected }))
    });

    let dd = d.clone();
    b.sync_handler("account.select", move |ctx, p| {
        let name = s(&p, "name").map(str::to_string);
        let program = crate::ozellik::resolve_program(&ctx.core, &dd, s(&p, "program"), "agent.default_program", None)?;
        let def = dd.find_agent(&program).map_err(CmdError::not_found)?;
        let var = def.config_dir_env.clone().ok_or_else(|| {
            CmdError::bad_params(format!("agent {program} has no config_dir_env in its definition; it cannot use accounts"))
        })?;
        if let Some(n) = &name {
            account_row(&ctx.core, &program, n)?;
        }
        let previous = selected_account(&ctx.core, &program)?;
        ctx.core.store.with_conn(|c| {
            let tx = c.transaction()?;
            tx.execute("UPDATE accounts SET selected = 0 WHERE program = ?1", params![program])?;
            if let Some(n) = &name {
                tx.execute("UPDATE accounts SET selected = 1 WHERE program = ?1 AND name = ?2", params![program, n])?;
            }
            tx.commit()
        })?;
        ctx.core.emit("account.changed", json!({ "program": program, "name": name, "change": "selected" }));
        Ok(json!({ "program": program, "selected": name, "previous": previous, "env": var }))
    });

    let dd = d.clone();
    b.sync_handler("usage.read", move |ctx, p| {
        let program = crate::ozellik::resolve_program(&ctx.core, &dd, s(&p, "program"), "agent.default_program", None)?;
        let def = dd.find_agent(&program).map_err(CmdError::not_found)?;
        let account = match s(&p, "account") {
            Some(a) => Some(a.to_string()),
            None => selected_account(&ctx.core, &program)?,
        };
        // 1. The last value the program's own status line reported (usage.report).
        if let Some(rep) = crate::helpers::reported_usage(&dd, &program, account.as_deref()) {
            return Ok(rep);
        }
        let Some(args) = def.usage_args.clone() else {
            let mut reason = ctx.core.text("usage.no_official_command");
            if let Some(note) = &def.usage_note {
                reason = format!("{reason} {note}");
            }
            reason = format!("{reason} {}", ctx.core.text("usage.not_reported"));
            return Ok(json!({ "program": program, "account": account, "readable": false, "reason": reason, "source": Value::Null, "output": Value::Null }));
        };
        let (exe, full_args) = orkestra_pty::resolve_program(&OpenOptions { program: Some(def.program.clone()), args: args.clone(), ..Default::default() })
            .map_err(pty_err)?;
        let source = format!("{} {}", def.program, args.join(" "));
        match run_with_timeout(&exe, &full_args, std::time::Duration::from_secs(20)) {
            Ok(out) => Ok(json!({ "program": program, "readable": true, "reason": Value::Null, "source": source, "output": out })),
            Err(e) => Ok(json!({ "program": program, "readable": false, "reason": e, "source": source, "output": Value::Null })),
        }
    });

    // ---------------- diff (S7) ----------------
    b.handler("worktree.diff", |ctx: Ctx, p: Value| async move {
        let main = project_path(&ctx.core, s(&p, "project_id").unwrap_or(""))?;
        let path = s(&p, "path").map(PathBuf::from).unwrap_or(main);
        let max = p.get("max_bytes").and_then(Value::as_u64).unwrap_or(262_144) as usize;
        let base = s(&p, "base").map(str::to_string);
        let rev = match &base {
            Some(b) if b.starts_with('-') => return Err(CmdError::bad_params("base must not start with -")),
            Some(b) => git(&path, &["merge-base", b, "HEAD"]).await?.trim().to_string(),
            None => "HEAD".to_string(),
        };
        let q = ["-c", "core.quotepath=false"];
        let mut status_of = HashMap::new();
        for line in git(&path, &[q[0], q[1], "diff", "--no-renames", "--name-status", &rev, "--"]).await?.lines() {
            if let Some((st, f)) = line.split_once('\t') {
                status_of.insert(f.to_string(), st.to_string());
            }
        }
        let mut files = Vec::new();
        let (mut added, mut removed) = (0u64, 0u64);
        for line in git(&path, &[q[0], q[1], "diff", "--no-renames", "--numstat", &rev, "--"]).await?.lines() {
            let mut it = line.splitn(3, '\t');
            let (a, r, f) = (it.next().unwrap_or(""), it.next().unwrap_or(""), it.next().unwrap_or(""));
            let binary = a == "-";
            let (a, r) = (a.parse::<u64>().unwrap_or(0), r.parse::<u64>().unwrap_or(0));
            added += a;
            removed += r;
            files.push(json!({ "path": f, "status": status_of.get(f).cloned().unwrap_or_else(|| "M".into()), "added": a, "removed": r, "binary": binary }));
        }
        let untracked: Vec<String> = git(&path, &[q[0], q[1], "ls-files", "--others", "--exclude-standard"])
            .await?
            .lines()
            .map(str::to_string)
            .collect();
        for f in &untracked {
            let (lines, binary) = count_lines(&path.join(f));
            added += lines;
            files.push(json!({ "path": f, "status": "??", "added": lines, "removed": 0, "binary": binary }));
        }
        let mut patch = Value::Null;
        let mut truncated = false;
        if let Some(file) = s(&p, "file") {
            if file.starts_with('-') {
                return Err(CmdError::bad_params("file must not start with -"));
            }
            let text = if untracked.iter().any(|u| u == file) {
                untracked_patch(&path.join(file), file)
            } else {
                git(&path, &[q[0], q[1], "diff", "--no-renames", &rev, "--", file]).await?
            };
            let (t, cut) = cut_text(text, max);
            truncated = cut;
            patch = json!(t);
        }
        Ok(json!({
            "path": slash(&path), "base": base, "rev": rev, "files": files,
            "added": added, "removed": removed, "patch": patch, "truncated": truncated,
        }))
    });

    // ---------------- app ----------------
    let dd = d.clone();
    b.sync_handler("app.shutdown", move |_ctx, _p| {
        dd.request_shutdown();
        Ok(json!({ "shutting_down": true }))
    });
}

#[cfg(test)]
mod title_tests {
    use super::split_title;

    #[test]
    fn title_sign_is_split_from_its_text() {
        let w = vec!["◐".to_string(), "◑".to_string()];
        let i = vec!["✳".to_string()];
        assert_eq!(split_title("◐ görev", &w, &i), ("görev".to_string(), Some("working".to_string())));
        assert_eq!(split_title("✳ görev", &w, &i), ("görev".to_string(), Some("idle".to_string())));
        assert_eq!(split_title("görev", &w, &i), ("görev".to_string(), None), "a title without a listed sign keeps its text");
        assert_eq!(split_title("◐ görev", &[], &[]), ("◐ görev".to_string(), None), "no list, no split");
    }
}
