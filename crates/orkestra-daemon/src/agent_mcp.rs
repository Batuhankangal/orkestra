//! INT-008 karar 12: the commands of the external tool servers (MCP) of Orkestra's own agent:
//! `agent.mcp.list`, `agent.mcp.reload`, `agent.mcp.enable`, `agent.mcp.disable` (feature `local_models`).
//!
//! The core never talks to a server; the servers live in the agent process (`orkestra-agent`, `mcp.rs`).
//! Three files connect the two sides, all in the Orkestra home folder:
//! - `mcp.json`: the user's own file (`mcpServers` form). Read here, NEVER written ("Orkestra sır tutmaz").
//! - `mcp-state.json`: written here: `{"disabled": [names], "reload": counter}`. The agent reads it again
//!   before each model request, so a command takes effect without a channel into the agent.
//! - `mcp-status/<session>.json`: written by the agent while it runs (state, tool count, cleaned error,
//!   pid), deleted on exit; a file whose process is gone is removed here (a crashed agent).
//!
//! Values: `env` and `headers` values appear nowhere in an answer, an event or a log of this file, only
//! their names. A URL is shown without user info, query and fragment.

use orkestra_core::{CmdError, CoreBuilder};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::commands::Daemon;

static STATE_LOCK: Mutex<()> = Mutex::new(());

fn file_of(home: &Path) -> PathBuf {
    home.join("mcp.json")
}

fn state_of(home: &Path) -> PathBuf {
    home.join("mcp-state.json")
}

/// One server of `mcp.json` as far as the core needs it. No value of `env` or `headers` is kept.
struct Entry {
    name: String,
    http: bool,
    command: String,
    args_count: usize,
    url: String,
    env_names: Vec<String>,
    header_names: Vec<String>,
    file_disabled: bool,
    problem: Option<String>,
}

/// Same rule as the agent's own parser (written again on purpose: the two crates share nothing).
fn parse(text: &str) -> Result<Vec<Entry>, String> {
    if text.trim().is_empty() {
        return Ok(vec![]);
    }
    let v: Value = serde_json::from_str(text).map_err(|e| format!("mcp.json is not JSON: {e}"))?;
    let map = match v.get("mcpServers") {
        Some(Value::Object(m)) => m,
        Some(_) => return Err("mcp.json: mcpServers must be an object".into()),
        None => return Ok(vec![]),
    };
    let clean = |s: &str| -> String { s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect() };
    let mut out: Vec<Entry> = Vec::new();
    for (name, e) in map {
        let names = |k: &str| -> Vec<String> { e.get(k).and_then(Value::as_object).map(|o| o.keys().cloned().collect()).unwrap_or_default() };
        let url = e.get("url").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
        let command = e.get("command").and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
        let http = !url.is_empty();
        let mut problem = None;
        if clean(name).is_empty() {
            problem = Some("name is empty".to_string());
        } else if out.iter().any(|o| clean(&o.name) == clean(name)) {
            problem = Some(format!("name '{}' is the same as another server's (special characters become '_' in tool names)", clean(name)));
        }
        if http {
            if e.get("type").and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case("sse")) {
                problem.get_or_insert("the old SSE transport is not supported (use streamable HTTP)".into());
            } else if !(url.starts_with("http://") || url.starts_with("https://")) {
                problem.get_or_insert("url starts with http:// or https://".into());
            }
        } else if command.is_empty() {
            problem.get_or_insert("no command or url".into());
        }
        out.push(Entry {
            name: name.clone(),
            http,
            command,
            args_count: e.get("args").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
            url: shown_url(&url),
            env_names: names("env"),
            header_names: names("headers"),
            file_disabled: e.get("disabled").and_then(Value::as_bool).unwrap_or(false),
            problem,
        });
    }
    Ok(out)
}

/// An address without user info, query and fragment (a token may sit in any of them).
pub fn shown_url(u: &str) -> String {
    let Some((scheme, rest)) = u.split_once("://") else { return String::new() };
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let host = authority.rsplit('@').next().unwrap_or(authority);
    format!("{scheme}://{host}{path}")
}

fn read_file(home: &Path) -> (bool, Result<Vec<Entry>, String>) {
    match std::fs::read_to_string(file_of(home)) {
        Ok(t) => (true, parse(&t)),
        Err(_) => (false, Ok(vec![])),
    }
}

/// (disabled names, reload counter).
fn read_state(home: &Path) -> (Vec<String>, u64) {
    let v: Value = std::fs::read_to_string(state_of(home)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    (v["disabled"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(), v["reload"].as_u64().unwrap_or(0))
}

fn write_state(home: &Path, disabled: &[String], reload: u64) -> Result<(), CmdError> {
    let tmp = home.join("mcp-state.json.tmp");
    std::fs::write(&tmp, json!({ "disabled": disabled, "reload": reload }).to_string()).map_err(|e| CmdError::internal(format!("mcp-state.json could not be written: {e}")))?;
    std::fs::rename(&tmp, state_of(home)).map_err(|e| CmdError::internal(format!("mcp-state.json could not be replaced: {e}")))
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: plain handle calls; the handle is closed.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ok && code == 259 // STILL_ACTIVE
    }
}

#[cfg(not(windows))]
fn pid_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Status files of the running agent sessions; a file of a dead process is deleted.
fn live_sessions(home: &Path) -> Vec<Value> {
    let Ok(rd) = std::fs::read_dir(home.join("mcp-status")) else { return vec![] };
    let mut out = Vec::new();
    for f in rd.flatten() {
        let p = f.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(v) = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
        let pid = v["pid"].as_u64().unwrap_or(0) as u32;
        if pid == 0 || !pid_alive(pid) {
            let _ = std::fs::remove_file(&p);
            continue;
        }
        out.push(v);
    }
    out
}

fn list(home: &Path) -> Value {
    let (found, parsed) = read_file(home);
    let (disabled, reload) = read_state(home);
    let live = live_sessions(home);
    let (entries, file_error) = match parsed {
        Ok(e) => (e, None),
        Err(e) => (vec![], Some(e)),
    };
    let servers: Vec<Value> = entries
        .iter()
        .map(|e| {
            let by_state = disabled.contains(&e.name);
            let sessions: Vec<Value> = live
                .iter()
                .filter_map(|s| {
                    let st = s["servers"].as_array()?.iter().find(|x| x["name"] == e.name)?;
                    Some(json!({ "session": s["session"], "pid": s["pid"], "state": st["state"], "tools": st["tools"], "error": st["error"], "skipped": st["skipped"] }))
                })
                .collect();
            json!({
                "name": e.name,
                "transport": if e.http { "http" } else { "stdio" },
                "enabled": !e.file_disabled && !by_state,
                "disabled_by": if e.file_disabled { json!("file") } else if by_state { json!("state") } else { Value::Null },
                "command": if e.http { Value::Null } else { json!(e.command) },
                "args_count": e.args_count,
                "url": if e.http { json!(e.url) } else { Value::Null },
                "env_names": e.env_names,
                "header_names": e.header_names,
                "problem": e.problem,
                "sessions": sessions,
            })
        })
        .collect();
    json!({ "file": file_of(home).display().to_string(), "file_found": found, "file_error": file_error, "servers": servers, "sessions": live.len(), "reload": reload })
}

fn set_enabled(home: &Path, name: &str, enable: bool) -> Result<Value, CmdError> {
    let _g = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (found, parsed) = read_file(home);
    let entries = parsed.map_err(|e| CmdError::new("invalid_file", e))?;
    let Some(entry) = entries.iter().find(|e| e.name == name) else {
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        let msg = if found { format!("No server named '{name}' in mcp.json. Servers: {}.", if names.is_empty() { "(none)".to_string() } else { names.join(", ") }) } else { "mcp.json does not exist in the Orkestra folder; write it first.".to_string() };
        return Err(CmdError::not_found(msg));
    };
    if enable && entry.file_disabled {
        return Err(CmdError::new("file_disabled", format!("'{name}' is marked \"disabled\": true in mcp.json; remove that line yourself (Orkestra does not write the file).")));
    }
    let (mut disabled, reload) = read_state(home);
    let was_off = disabled.iter().any(|d| d == name);
    let changed = if enable {
        disabled.retain(|d| d != name);
        was_off
    } else if !was_off {
        disabled.push(name.to_string());
        true
    } else {
        false
    };
    if changed {
        write_state(home, &disabled, reload)?;
    }
    Ok(json!({ "name": name, "enabled": enable, "changed": changed }))
}

fn reload(home: &Path) -> Result<Value, CmdError> {
    let _g = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_, parsed) = read_file(home);
    let entries = parsed.map_err(|e| CmdError::new("invalid_file", e))?;
    let (disabled, n) = read_state(home);
    write_state(home, &disabled, n + 1)?;
    Ok(json!({ "servers": entries.len(), "sessions": live_sessions(home).len(), "reload": n + 1 }))
}

pub fn register(b: &mut CoreBuilder, _d: Arc<Daemon>) {
    b.sync_handler("agent.mcp.list", move |ctx, _p| Ok(list(&ctx.core.home)));
    b.sync_handler("agent.mcp.reload", move |ctx, _p| reload(&ctx.core.home));
    for (id, enable) in [("agent.mcp.enable", true), ("agent.mcp.disable", false)] {
        b.sync_handler(id, move |ctx, p| {
            let name = p.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| CmdError::bad_params("name is required"))?;
            set_enabled(&ctx.core.home, name, enable)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_lose_user_info_query_and_fragment() {
        assert_eq!(shown_url("https://kullanici:parola@host.example:8443/mcp?token=gizli#x"), "https://host.example:8443/mcp");
        assert_eq!(shown_url("http://127.0.0.1:9/mcp"), "http://127.0.0.1:9/mcp");
        assert_eq!(shown_url("http://h?t=1"), "http://h");
        assert_eq!(shown_url("duz-yazi"), "");
    }
}
