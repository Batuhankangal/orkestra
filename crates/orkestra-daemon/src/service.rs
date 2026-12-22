//! Adım 4, karar 8 and 10: start at sign-in (the user's Run record) and the message connector
//! process (Telegram). The connector is a separate process (`orkestra telegram run`); the core
//! only starts and stops it and reads its status file. The core never reads the bot key and
//! never goes to the network.

use crate::commands::Daemon;
use crate::netaddr;
use orkestra_core::{CmdError, Core, CoreBuilder};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The connector writes its state here (no secret in it): running, dropped, last_error.
pub const TELEGRAM_STATUS_FILE: &str = "telegram-status.json";

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The command written into the sign-in record: the core program (`orkestrad.exe` next to
/// this program, else this program) and its data folder. The window is not opened at sign-in;
/// the core runs in the tray.
pub fn autostart_command(home: &Path) -> String {
    let me = std::env::current_exe().unwrap_or_default();
    let core = me.parent().map(|d| d.join(if cfg!(windows) { "orkestrad.exe" } else { "orkestrad" })).filter(|p| p.is_file()).unwrap_or(me);
    format!("\"{}\" --home \"{}\"", core.display(), home.display())
}

fn autostart_json(d: &Daemon, core: &Core) -> Value {
    let key = d.run_key();
    let current = netaddr::reg_read(&key, netaddr::RUN_VALUE);
    let expected = autostart_command(&core.home);
    json!({
        "enabled": current.is_some(),
        "matches": current.as_deref() == Some(expected.as_str()),
        "command": current,
        "expected": expected,
        "key": format!("HKEY_CURRENT_USER\\{key}"),
        "value_name": netaddr::RUN_VALUE,
    })
}

/// Start or stop the connector process to match `telegram.enabled`.
pub fn reconcile_connector(core: &Core, d: &Daemon) {
    let want = core.setting("telegram.enabled", None).as_bool() == Some(true);
    let mut slot = lock(&d.connector);
    if let Some(child) = slot.as_mut() {
        if let Ok(Some(_)) = child.try_wait() {
            *slot = None;
        }
    }
    match (want, slot.is_some()) {
        (true, false) => {
            let Some(cli) = d.cli.clone() else {
                write_status_error(core, "orkestra.exe is not next to the core; the connector cannot start");
                return;
            };
            let mut cmd = std::process::Command::new(&cli);
            cmd.args(["telegram", "run"]).env("ORKESTRA_HOME", &core.home).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            match cmd.spawn() {
                Ok(child) => {
                    core.emit("telegram.changed", json!({ "running": true, "pid": child.id() }));
                    *slot = Some(child);
                }
                Err(e) => write_status_error(core, &format!("the connector could not start: {e}")),
            }
        }
        (false, true) => {
            if let Some(mut child) = slot.take() {
                let _ = child.kill();
                let _ = child.wait();
                core.emit("telegram.changed", json!({ "running": false }));
            }
        }
        _ => {}
    }
}

pub fn stop_connector(d: &Daemon) {
    if let Some(mut child) = lock(&d.connector).take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn status_path(core: &Core) -> PathBuf {
    core.home.join(TELEGRAM_STATUS_FILE)
}

fn write_status_error(core: &Core, msg: &str) {
    let mut v: Value = std::fs::read_to_string(status_path(core)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    v["last_error"] = json!(msg);
    v["updated_at"] = json!(orkestra_core::now_rfc3339());
    let _ = crate::home::write_atomic(&status_path(core), v.to_string().as_bytes());
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.sync_handler("app.autostart.status", move |ctx, _p| Ok(autostart_json(&dd, &ctx.core)));

    let dd = d.clone();
    b.sync_handler("app.autostart.enable", move |ctx, _p| {
        let cmd = autostart_command(&ctx.core.home);
        if cmd.chars().count() > 260 {
            return Err(CmdError::bad_params(format!("the command is {} characters; the sign-in record takes at most 260", cmd.chars().count())));
        }
        let before = netaddr::reg_read(&dd.run_key(), netaddr::RUN_VALUE);
        netaddr::reg_write(&dd.run_key(), netaddr::RUN_VALUE, &cmd).map_err(CmdError::internal)?;
        let mut v = autostart_json(&dd, &ctx.core);
        v["changed"] = json!(before.as_deref() != Some(cmd.as_str()));
        ctx.core.emit("app.autostart.changed", json!({ "enabled": true }));
        Ok(v)
    });

    let dd = d.clone();
    b.sync_handler("app.autostart.disable", move |ctx, _p| {
        let before = netaddr::reg_read(&dd.run_key(), netaddr::RUN_VALUE);
        netaddr::reg_delete(&dd.run_key(), netaddr::RUN_VALUE).map_err(CmdError::internal)?;
        let mut v = autostart_json(&dd, &ctx.core);
        v["changed"] = json!(before.is_some());
        ctx.core.emit("app.autostart.changed", json!({ "enabled": false }));
        Ok(v)
    });

    let dd = d.clone();
    b.sync_handler("telegram.status", move |ctx, _p| {
        let core = &ctx.core;
        let file: Value = std::fs::read_to_string(status_path(core)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
        let pid = {
            let mut slot = lock(&dd.connector);
            if let Some(child) = slot.as_mut() {
                if let Ok(Some(_)) = child.try_wait() {
                    *slot = None;
                }
            }
            slot.as_ref().map(|c| c.id())
        };
        Ok(json!({
            "enabled": core.setting("telegram.enabled", None),
            "running": pid.is_some(),
            "pid": pid,
            "chat_registered": core.setting("telegram.chat_id", None).as_str().is_some_and(|s| !s.trim().is_empty()),
            "forward_to_chef": core.setting("telegram.forward_to_chef", None),
            "chef_terminal": core.setting("telegram.chef_terminal", None),
            "dropped": file.get("dropped").cloned().unwrap_or(json!(0)),
            "last_error": file.get("last_error").cloned().unwrap_or(Value::Null),
            "updated_at": file.get("updated_at").cloned().unwrap_or(Value::Null),
            "setup_hint": "orkestra telegram setup --chat-id <sohbet kimliği>  (bot anahtarı standart girdiden okunur)",
        }))
    });
}
