//! `orkestrad`: the Orkestra core process. Owns the registry, settings, terminals, projects
//! and agent sessions; serves HTTP + WebSocket on 127.0.0.1 and the built UI.

pub mod advisor;
pub mod agents;
pub mod commands;
pub mod control;
pub mod debate;
pub mod devir;
pub mod agent_tools;
pub mod browser;
pub mod web;
pub mod eller;
pub mod gitfs;
pub mod guard;
pub mod helpers;
pub mod home;
pub mod kit;
pub mod media;
pub mod media_engine;
pub mod netaddr;
pub mod ozellik;
pub mod remote;
pub mod review;
pub mod room;
pub mod send;
pub mod server;
pub mod service;
pub mod tree;
pub mod surecler;
pub mod tray;
pub mod yerel;
pub mod zamanlama;
pub mod guncelleme;
pub mod kurulum;

use commands::Daemon;
use orkestra_core::{Core, CoreBuilder};
use orkestra_pty::{PtyEvent, TerminalManager};
use serde_json::json;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub const DEFAULT_PORT: u16 = 47317;

/// `orkestra.exe` next to this program, if present.
pub fn find_cli() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let cli = exe.parent()?.join(if cfg!(windows) { "orkestra.exe" } else { "orkestra" });
    cli.is_file().then_some(cli)
}

/// Write the MCP config file that agent programs receive (`--mcp-config`), so an agent opened
/// inside Orkestra always has the Orkestra agent door. The file lives in Orkestra's data
/// folder; the user's own agent settings are not written. None without a command line program.
fn write_mcp_config(home: &Path, cli: Option<PathBuf>) -> Option<PathBuf> {
    let cli = cli?;
    let cfg = json!({
        "mcpServers": {
            "orkestra": { "type": "stdio", "command": cli.display().to_string(), "args": ["mcp"] }
        }
    });
    let path = home.join("mcp-orkestra.json");
    home::write_atomic(&path, serde_json::to_string_pretty(&cfg).ok()?.as_bytes()).ok()?;
    Some(path)
}

/// INT-008 küçük kusur (kontrol seviyesi kusur 3): the line the program shows while the tool hook waits. A critical call waits for
/// the user's answer in Orkestra's panel; without this line the program's screen only says "running PreToolUse hooks".
const TOOL_CHECK_STATUS: &str = "Orkestra denetliyor; iş kritikse onay kartı Orkestra panelinde bekliyor";

/// Write the hook settings file that agent programs receive for this session only
/// (`child_hooks_arg`, e.g. claude `--settings <file>`): the SubagentStart and SubagentStop
/// hook events run `orkestra child-report`, which forwards only the sub agent's id and type to
/// agent.child.report (INT-004). Hook entries merge with the user's own settings; the user's
/// settings file is not written. None without a command line program.
fn write_hooks_config(home: &Path, cli: Option<PathBuf>, agents_dir: &Path) -> Option<PathBuf> {
    let cli = cli?;
    let exe = cli.display().to_string().replace('\\', "/");
    let command = format!("\"{exe}\" child-report");
    let entry = json!([{ "hooks": [{ "type": "command", "command": command, "timeout": 10 }] }]);
    // Adım 5a: the turn end (Stop) feeds the advisor (MIMARI §13.4); the tool hook
    // (PreToolUse) checks the restricted folders (§13.7). The tool hook waits for the user's
    // approval; after 600 s the program gives the hook up and, with "onFailure": "block",
    // blocks the call (an approval wait longer than 600 s ends as a refusal).
    let turn = json!([{ "hooks": [{ "type": "command", "command": format!("\"{exe}\" turn-report"), "timeout": 10 }] }]);
    // INT-007 (karar 6): the matcher covers every tool (connector tools too); it is data of the
    // program definition (`[launch] tool_matcher`), not code. A program with no matcher gets no
    // tool hook.
    let matcher = agents::load_all(agents_dir)
        .into_iter()
        .find_map(|(def, err)| if err.is_none() && def.child_hooks_arg.is_some() { def.launch.and_then(|l| l.tool_matcher) } else { None });
    let tool = json!([{ "matcher": matcher.clone().unwrap_or_default(), "hooks": [{ "type": "command", "command": format!("\"{exe}\" tool-check"), "timeout": 600, "onFailure": "block", "statusMessage": TOOL_CHECK_STATUS }] }]);
    let mut cfg = json!({ "hooks": { "SubagentStart": entry, "SubagentStop": entry, "Stop": turn } });
    if matcher.is_some() {
        cfg["hooks"]["PreToolUse"] = tool;
    }
    // The program's notification event (INT-006, MIMARI §14a) comes from its definition file
    // (`notify_hook_event`); the user's own notification setting and hooks stay as they are.
    let notify = json!([{ "hooks": [{ "type": "command", "command": format!("\"{exe}\" notify-report"), "timeout": 10 }] }]);
    for (def, err) in agents::load_all(agents_dir) {
        if let (None, Some(ev), Some(_)) = (err, def.notify_hook_event.as_deref().filter(|e| !e.is_empty()), def.child_hooks_arg.as_ref()) {
            cfg["hooks"][ev] = notify.clone();
        }
    }
    let path = home.join("hooks-orkestra.json");
    home::write_atomic(&path, serde_json::to_string_pretty(&cfg).ok()?.as_bytes()).ok()?;
    Some(path)
}

/// Build the core with every handler. Fails if a registry command has no handler.
pub fn build(home_dir: &Path, agents_dir: PathBuf, cli: Option<PathBuf>) -> anyhow::Result<(Arc<Core>, Arc<Daemon>)> {
    let mut b = CoreBuilder::new(home_dir)?;
    // Karar 10: offer only the shells found on this computer.
    let shells = commands::available_shells();
    b.restrict_setting_choices("terminal.default_shell", &shells);
    b.restrict_param_choices("terminal.open", "shell", &shells);
    let pty = TerminalManager::new(1024 * 1024);
    let mcp = write_mcp_config(home_dir, cli.clone());
    let hooks = write_hooks_config(home_dir, cli.clone(), &agents_dir);
    let d = Daemon::with_cli(pty, agents_dir, mcp, cli, hooks);
    commands::register(&mut b, d.clone());
    helpers::register(&mut b, d.clone());
    devir::register(&mut b, d.clone());
    kit::register(&mut b, d.clone());
    remote::register(&mut b, d.clone());
    service::register(&mut b, d.clone());
    tree::register(&mut b, d.clone());
    // Adım 5a (MIMARI §13).
    room::register(&mut b, d.clone());
    debate::register(&mut b, d.clone());
    review::register(&mut b, d.clone());
    advisor::register(&mut b, d.clone());
    guard::register(&mut b, d.clone());
    // INT-007 (MIMARI §5a): control level.
    control::register(&mut b, d.clone());
    ozellik::register(&mut b, d.clone());
    ozellik::register_more(&mut b, d.clone());
    // Adım 5b (MIMARI §15): local models.
    yerel::register(&mut b, d.clone());
    // Adım 6 (MIMARI §16.1): eller, `pc.*`.
    eller::register(&mut b, d.clone());
    // INT-008: tarayıcı, `browser.*`.
    browser::register(&mut b, d.clone());
    // Adım 6 (MIMARI §16.2): görsel ve PDF, `image.*` ve `pdf.*`.
    media::register(&mut b, d.clone());
    // INT-008: ajan araçları, `ask.*` ve `task.*`.
    agent_tools::register(&mut b, d.clone());
    // INT-008: zamanlanmış iş, `schedule.*`.
    zamanlama::register(&mut b, d.clone());
    // INT-008 (üçüncü yapım işi): web, `web.*`.
    web::register(&mut b, d.clone());
    // Dağıtım (MIMARI §16.3): güncelleme `update.*` ve lisans bildirimleri `app.licenses`.
    guncelleme::register(&mut b, d.clone());
    kurulum::register(&mut b);
    let missing = b.missing_handlers();
    if !missing.is_empty() {
        anyhow::bail!("registry commands without a handler: {}", missing.join(", "));
    }
    let core = b.build();
    let _ = d.core.set(Arc::downgrade(&core));
    kurulum::attach(&core, d.agents_dir.clone());
    Ok((core, d))
}

pub struct Running {
    pub core: Arc<Core>,
    pub daemon: Arc<Daemon>,
    pub port: u16,
    pub token: String,
    pub restored: usize,
    server: tokio::task::JoinHandle<()>,
}

impl Running {
    /// Ask the server to stop and wait until it stopped and every terminal is closed.
    pub async fn stop(self) {
        self.daemon.request_shutdown();
        self.wait().await;
    }

    /// Wait until the server stops (app.shutdown, tray or Ctrl+C), then close every terminal.
    pub async fn wait(mut self) {
        tokio::select! {
            _ = &mut self.server => {}
            _ = self.daemon.shutdown_requested() => {
                // Open WebSocket connections must not keep the core alive.
                let _ = tokio::time::timeout(std::time::Duration::from_secs(3), &mut self.server).await;
                self.server.abort();
            }
        }
        self.daemon.shutting_down.store(true, Ordering::SeqCst);
        self.daemon.remote.stop();
        service::stop_connector(&self.daemon);
        yerel::shutdown(&self.daemon).await;
        eller::shutdown(&self.daemon).await;
        browser::shutdown(&self.daemon).await;
        media::shutdown(&self.daemon).await;
        zamanlama::shutdown(&self.daemon).await;
        self.daemon.pty.shutdown();
    }
}

/// Port preference: `ORKESTRA_PORT` (0 = any free port), else 47317, else any free port.
pub fn port_preference() -> u16 {
    std::env::var("ORKESTRA_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT)
}

pub async fn start(home_dir: &Path, port: u16, agents_dir: PathBuf) -> anyhow::Result<Running> {
    start_with(home_dir, port, agents_dir, find_cli()).await
}

/// Same as [`start`] with a given command line program for the agent door (tests).
pub async fn start_with(home_dir: &Path, port: u16, agents_dir: PathBuf, cli: Option<PathBuf>) -> anyhow::Result<Running> {
    let token = home::load_or_create_token(home_dir)?;
    let (core, daemon) = build(home_dir, agents_dir, cli)?;
    helpers::settle_on_start(&core, &daemon);
    // Adım 5a: members, reviewers and advisors are not reopened; their records stop.
    room::settle_on_start(&core, &daemon);
    debate::settle_on_start(&core, &daemon);
    review::settle_on_start(&core, &daemon);
    advisor::settle_on_start(&core, &daemon);
    let restored = commands::restore_terminals(&core, &daemon);

    // Terminal event watcher: a program that ends by itself is not restored next time; a
    // watched limit marker on an agent's screen is trigger (b) of the threshold (adım 3).
    let mut events = daemon.pty.events();
    let (c2, d2) = (core.clone(), daemon.clone());
    tokio::spawn(async move {
        loop {
            let ev = match events.recv().await {
                Ok(ev) => ev,
                // A lagging receiver skips what it missed; one lag must not end the watcher.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            };
            if d2.shutting_down.load(Ordering::SeqCst) {
                continue;
            }
            match ev {
                PtyEvent::Exited { id, exit_code } => {
                    // Adım 5a (§13.5): the exit time feeds the tree's `park` state.
                    if let Some(m) = d2.meta.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&id) {
                        m.exited_at = Some(orkestra_core::now_ms());
                    }
                    let _ = c2
                        .store
                        .with_conn(|c| c.execute("DELETE FROM terminals WHERE terminal_id = ?1", rusqlite::params![id]));
                    c2.emit("terminal.exited", json!({ "terminal_id": id, "exit_code": exit_code }));
                    helpers::on_exit(&c2, &d2, id, exit_code);
                }
                PtyEvent::Marker { id, marker } => {
                    let (c3, d3) = (c2.clone(), d2.clone());
                    // Handover closes terminals and starts programs: off the async workers.
                    tokio::task::spawn_blocking(move || devir::on_marker(&c3, &d3, id, &marker));
                }
                PtyEvent::Signal { id, signal } => commands::on_signal(&c2, &d2, id, signal),
            }
        }
    });

    let listener = match tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await {
        Ok(l) => l,
        Err(_) if port != 0 => tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?,
        Err(e) => return Err(e.into()),
    };
    let port = listener.local_addr()?.port();
    core.set_port(port);
    let state = server::AppState { core: core.clone(), daemon: daemon.clone(), token: Arc::new(token.clone()), remote: false };
    let _ = daemon.remote.app.set(state.clone());
    let app = server::router(state);
    // Adım 4: remote access and the message connector follow their settings; the agent tree
    // re-sends tree.changed. Each task sleeps on the event stream (no timer).
    if let Err(e) = daemon.remote.reconcile(&core) {
        eprintln!("remote access: {e}");
    }
    service::reconcile_connector(&core, &daemon);
    tree::spawn_watcher(core.clone());
    agent_tools::spawn_watcher(core.clone(), daemon.clone());
    // INT-008: zamanlanmış iş açıksa tek uyuyan görev başlar.
    zamanlama::reconcile(&core, &daemon);
    // Güncelleme denetimi açıksa açılışta ve günde bir kez; kurulum yalnız kullanıcının onayıyla.
    guncelleme::spawn_timer(core.clone(), daemon.clone());
    {
        let (c4, d4) = (core.clone(), daemon.clone());
        let mut rx = core.subscribe();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) if ev.kind == "settings.changed" => {
                        let key = ev.data["key"].as_str().unwrap_or("");
                        // INT-006: every write of a feature switch (feature.*, preset.*,
                        // settings.set, reset, undo) is announced here, once; a switch turned
                        // off stops the feature's running work (feature.disable stopped it
                        // already: then the lists are empty).
                        if let Some(f) = c4.features.by_switch(key).cloned() {
                            let on = c4.feature_on(&f.name);
                            if !on {
                                let c6 = c4.clone();
                                let name = f.name.clone();
                                tokio::spawn(async move {
                                    let _ = ozellik::stop_work(&c6, &name).await;
                                });
                            }
                            c4.emit("feature.changed", serde_json::json!({ "name": f.name, "enabled": on }));
                        }
                        if key == "update.enabled" || key == "update.endpoint" {
                            guncelleme::reconcile(&d4);
                        }
                        if key == "schedule.enabled" {
                            zamanlama::reconcile(&c4, &d4);
                        }
                        if key.starts_with("remote.") {
                            let _ = d4.remote.reconcile(&c4);
                        } else if key == "telegram.enabled" {
                            let (c5, d5) = (c4.clone(), d4.clone());
                            tokio::task::spawn_blocking(move || service::reconcile_connector(&c5, &d5));
                        }
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
        });
    }
    let d3 = daemon.clone();
    let server = tokio::spawn(async move {
        // The peer address lets the core find the calling process (MIMARI §5).
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(async move { d3.shutdown_requested().await })
            .await;
    });
    Ok(Running { core, daemon, port, token, restored, server })
}
