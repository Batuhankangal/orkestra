//! `orkestra`: command line and agent door (MCP) of Orkestra.
//! Every subcommand calls the same registry commands as the UI (POST /v1/invoke).

mod mcp;
mod telegram;

use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "orkestra", version, about = "Orkestra command line. Every feature is a registry command: search, describe, run.")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bildirim yolu: the notification hook forwards only message, title and type (the
    /// documentation's example input); without a message nothing is sent.
    #[test]
    fn notify_hook_input() {
        let doc = r#"{"session_id":"abc123","transcript_path":"C:/t/x.jsonl","cwd":"C:/p","hook_event_name":"Notification","message":"Claude needs your permission","notification_type":"permission_prompt"}"#;
        let p = notify_of(doc).unwrap();
        assert_eq!(p, json!({"message": "Claude needs your permission", "notification_type": "permission_prompt"}));
        assert!(!p.to_string().contains("abc123") && !p.to_string().contains("x.jsonl"), "session and file stay behind");
        let t = notify_of(r#"{"message":"m","title":"T"}"#).unwrap();
        assert_eq!(t, json!({"message": "m", "title": "T"}));
        assert!(notify_of(r#"{"notification_type":"idle_prompt"}"#).is_none());
        assert!(notify_of(r#"{"message":"  "}"#).is_none());
        assert!(notify_of("not json").is_none());
        assert_eq!(notify_of(&json!({"message": "a".repeat(900)}).to_string()).unwrap()["message"].as_str().unwrap().len(), 500);
    }

    /// Adım 5a: the turn end hook forwards only the transcript path and session id; the
    /// tool hook forwards the tool name, its paths and folder; only a `deny` answer prints.
    #[test]
    fn turn_and_tool_hook_inputs() {
        let stop = r#"{"session_id":"abc","transcript_path":"C:/t/x.jsonl","cwd":"C:/p","hook_event_name":"Stop","stop_hook_active":false,"last_assistant_message":"gizli metin"}"#;
        let p = turn_of(stop).unwrap();
        assert_eq!(p, json!({"source": "hook", "transcript_path": "C:/t/x.jsonl", "session_id": "abc"}));
        assert!(!p.to_string().contains("gizli"), "the last message stays behind");
        assert!(turn_of(r#"{"hook_event_name":"SubagentStop","agent_id":"a"}"#).is_none());
        let pre = r#"{"hook_event_name":"PreToolUse","cwd":"C:/p","tool_name":"Write","tool_input":{"file_path":"C:/gizli/a.txt","content":"x"}}"#;
        assert_eq!(tool_check_of(pre).unwrap(), json!({"tool": "Write", "paths": ["C:/gizli/a.txt"], "cwd": "C:/p"}));
        let bash = r#"{"hook_event_name":"PreToolUse","cwd":"C:/p","tool_name":"Bash","tool_input":{"command":"dir"}}"#;
        assert_eq!(tool_check_of(bash).unwrap()["paths"], json!([]));
        assert_eq!(tool_check_of(bash).unwrap()["command"], "dir", "the shell command goes to the critical list");
        let mcp = r#"{"hook_event_name":"PreToolUse","tool_name":"mcp__a__send_message","tool_input":{"to":"x"}}"#;
        assert_eq!(tool_check_of(mcp).unwrap(), json!({"tool": "mcp__a__send_message", "paths": []}));
        assert!(tool_decision_output(&json!({"decision": "none"})).is_none());
        let out: Value = serde_json::from_str(&tool_decision_output(&json!({"decision": "deny", "reason": "r"})).unwrap()).unwrap();
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(out["hookSpecificOutput"]["permissionDecisionReason"], "r");
    }
    /// Adım 5a, bağlayıcı kural 3: an error answer of the core holds the tool back.
    #[test]
    fn tool_check_error_answer_denies() {
        assert_eq!(tool_answer(200, &json!({"ok": true, "result": {"decision": "none"}}))["decision"], "none");
        let bad = tool_answer(200, &json!({"ok": false, "error": {"code": "bad_params", "message": "tool is required"}}));
        assert!(tool_decision_output(&bad).is_some(), "{bad}");
        assert!(bad["reason"].as_str().unwrap().contains("bad_params"));
        let unauth = tool_answer(401, &json!({"ok": false, "error": {"code": "unauthorized", "message": "missing or wrong token"}}));
        assert!(tool_decision_output(&unauth).is_some());
        assert!(tool_decision_output(&tool_answer(500, &Value::Null)).is_some(), "a body that is not JSON");
    }

    #[test]
    fn caller_params_are_filled_only_when_missing() {
        let mut p = json!({});
        fill_from_caller("project.root", &mut p);
        let cwd = std::env::current_dir().unwrap().display().to_string().replace('\\', "/");
        assert_eq!(p["path"], json!(cwd));
        let mut p = json!({"path": "C:/x"});
        fill_from_caller("project.root", &mut p);
        assert_eq!(p["path"], "C:/x");
        let mut p = json!({"terminal_id": 7});
        fill_from_caller("terminal.identity", &mut p);
        assert_eq!(p["terminal_id"], 7);
        let mut p = json!({});
        fill_from_caller("settings.get", &mut p);
        assert_eq!(p, json!({}), "other commands are left alone");
    }

    #[test]
    fn usage_report_sends_only_the_rate_limits() {
        let input = r#"{"session_id":"s1","cwd":"C:/gizli","transcript_path":"C:/x.jsonl","model":{"id":"m"},
            "rate_limits":{"five_hour":{"used_percentage":23.5,"resets_at":1797670000,"extra":1},
            "seven_day":{"used_percentage":41,"resets_at":1798000000}}}"#;
        let rl = rate_limits_of(input).unwrap();
        assert_eq!(
            rl,
            json!({"five_hour":{"used_percentage":23.5,"resets_at":1797670000},"seven_day":{"used_percentage":41,"resets_at":1798000000}})
        );
        assert!(!rl.to_string().contains("gizli") && !rl.to_string().contains("jsonl"));
        let only5 = rate_limits_of(r#"{"rate_limits":{"five_hour":{"used_percentage":5}}}"#).unwrap();
        assert_eq!(only5, json!({"five_hour":{"used_percentage":5,"resets_at":null}}));
        assert_eq!(rate_limits_of(r#"{"session_id":"s1"}"#), None, "no rate_limits: nothing is sent");
        assert_eq!(rate_limits_of(r#"{"rate_limits":{}}"#), None);
        assert_eq!(rate_limits_of("not json"), None);
    }

    /// Karar 12: only context_window.used_percentage leaves the status line input.
    #[test]
    fn usage_report_sends_only_the_context_percentage() {
        let input = r#"{"session_id":"s1","cwd":"C:/gizli","transcript_path":"C:/x.jsonl","workspace":{"current_dir":"C:/gizli"},
            "context_window":{"total_input_tokens":15234,"context_window_size":200000,"used_percentage":42.5,"remaining_percentage":57.5,
            "current_usage":{"input_tokens":8500}}}"#;
        let c = context_of(input).unwrap();
        assert_eq!(c, json!({"used_percentage":42.5}));
        let text = c.to_string();
        assert!(!text.contains("gizli") && !text.contains("jsonl") && !text.contains("s1") && !text.contains("15234"), "{text}");
        assert_eq!(context_of(r#"{"context_window":{"used_percentage":null}}"#), Some(json!({"used_percentage":null})), "null early in a session");
        assert_eq!(context_of(r#"{"session_id":"s1"}"#), None, "no context_window: nothing is sent");
        assert_eq!(context_of("not json"), None);
    }

    #[test]
    fn child_report_keeps_only_id_and_type() {
        let input = r#"{"session_id":"s1","transcript_path":"C:/gizli.jsonl","cwd":"C:/x","hook_event_name":"SubagentStart","agent_id":"ag-1","agent_type":"Explore"}"#;
        assert_eq!(child_of(input), Some(("started".into(), "ag-1".into(), Some("Explore".into()))));
        assert_eq!(child_of(r#"{"hook_event_name":"SubagentStop","agent_id":"ag-1"}"#), Some(("ended".into(), "ag-1".into(), None)));
        assert_eq!(child_of(r#"{"hook_event_name":"PreToolUse","agent_id":"ag-1"}"#), None);
        assert_eq!(child_of(r#"{"hook_event_name":"SubagentStart"}"#), None);
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a registry command: orkestra run settings.set --json '{"key":"terminal.font_size","value":16}'
    Run {
        id: String,
        /// Params as a JSON object.
        #[arg(long, default_value = "{}")]
        json: String,
        /// Caller (default user:cli).
        #[arg(long, default_value = "user:cli")]
        actor: String,
    },
    /// Search commands and settings in Turkish or English.
    Search {
        query: Vec<String>,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 10)]
        limit: u32,
    },
    /// Show the full record of a command or setting.
    Describe { id: String },
    /// Print the guide generated from the running registry (optionally one topic).
    Guide {
        topic: Option<String>,
        #[arg(long)]
        lang: Option<String>,
    },
    /// Open the interface in the browser.
    Open,
    /// Show core info (app.info).
    Status,
    /// Agent door: MCP server on stdin/stdout with 4 tools.
    Mcp,
    /// For a status line script: reads the program's status line input (JSON) on stdin and
    /// reports only its `rate_limits` field and `context_window.used_percentage` with
    /// usage.report. Prints nothing and always exits 0, so the status line never breaks;
    /// without either field it sends nothing.
    UsageReport {
        /// Program whose quota this is (when not called from an Orkestra agent terminal).
        /// Empty: the program of the calling agent terminal (ORKESTRA_AGENT), else the core's
        /// agent.default_program (INT-006: no program name is written in the code).
        #[arg(long)]
        program: Option<String>,
        /// Account name in Orkestra (when not called from an Orkestra agent terminal).
        #[arg(long)]
        account: Option<String>,
    },
    /// For the sub agent hooks (SubagentStart, SubagentStop) of a session Orkestra opened:
    /// reads the hook input (JSON) on stdin and reports only the sub agent's id and type with
    /// agent.child.report. Prints nothing and always exits 0, so the session never breaks.
    ChildReport,
    /// For the turn end hook (claude: Stop) of a session Orkestra opened (adım 5a, MIMARI
    /// §13.4): reads the hook input on stdin and reports the turn end with agent.turn.report
    /// (only the conversation file path and session id go along). Prints nothing, exits 0.
    TurnReport,
    /// For the notification hook (claude: Notification) of a session Orkestra opened (INT-006,
    /// MIMARI §14a): reads the hook input on stdin and reports the notification text with
    /// agent.notify.report, which becomes a terminal.notify event of kind `hook`. Prints
    /// nothing, exits 0.
    NotifyReport,
    /// For the tool hook (claude: PreToolUse) of a session Orkestra opened (adım 5a, MIMARI
    /// §13.7): sends the tool name and the paths it touches to agent.tool.check. When the
    /// core answers `deny`, prints the hook's deny decision. Never breaks the session.
    ToolCheck,
    /// Message connector (Telegram).
    Telegram {
        #[command(subcommand)]
        cmd: TelegramCmd,
    },
}

#[derive(Subcommand)]
enum TelegramCmd {
    /// Register the chat and store the bot key: the key is read from standard input (one line),
    /// never from an argument, and goes to the Windows credential store.
    Setup {
        #[arg(long)]
        chat_id: String,
    },
    /// The connector process (the core starts it when telegram.enabled is on).
    Run,
    /// Turn the connector off, revoke its device and delete both keys.
    Forget,
}

/// Only the sub agent part of a hook input: (event, agent_id, agent_type). Session id,
/// transcript path and folder stay behind (code.claude.com/docs/en/hooks, read 19.12.2026).
pub fn child_of(input: &str) -> Option<(String, String, Option<String>)> {
    let v: Value = serde_json::from_str(input).ok()?;
    let event = match v["hook_event_name"].as_str()? {
        "SubagentStart" => "started",
        "SubagentStop" => "ended",
        _ => return None,
    };
    let id = v["agent_id"].as_str().filter(|s| !s.is_empty())?.chars().take(120).collect();
    let kind = v["agent_type"].as_str().filter(|s| !s.is_empty()).map(|s| s.chars().take(80).collect());
    Some((event.to_string(), id, kind))
}

/// child-report: never fails, never prints, gives up after 2 s.
fn child_report() -> ExitCode {
    use std::io::Read;
    let mut input = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    let Some((event, id, kind)) = child_of(&input) else { return ExitCode::SUCCESS };
    let Ok(conn) = connect() else { return ExitCode::SUCCESS };
    let mut params = json!({ "event": event, "child_id": id });
    if let Some(k) = kind {
        params["name"] = json!(k);
    }
    if let Some(t) = std::env::var("ORKESTRA_TERMINAL_ID").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
        params["terminal_id"] = json!(t);
    }
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(2))).build().into();
    let _ = agent
        .post(&format!("http://127.0.0.1:{}/v1/invoke", conn.port))
        .header("Authorization", &format!("Bearer {}", conn.token))
        .send_json(json!({ "id": "agent.child.report", "params": params, "actor": "user:cli" }));
    ExitCode::SUCCESS
}

/// Only the turn end part of a hook input (code.claude.com/docs/en/hooks, read 19.12.2026:
/// Stop "Runs when the main Claude Code agent has finished responding. Does not run if the
/// stoppage occurred due to a user interrupt."; common fields `session_id`, `transcript_path`,
/// `cwd`, `hook_event_name`; Stop adds `stop_hook_active`, `last_assistant_message`). Returns
/// the agent.turn.report params: source `hook`, `transcript_path`, `session_id`. The last
/// message and the folder stay behind. None for any other event.
pub fn turn_of(input: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(input).ok()?;
    if v["hook_event_name"].as_str()? != "Stop" {
        return None;
    }
    let mut p = json!({ "source": "hook" });
    if let Some(t) = v["transcript_path"].as_str().filter(|s| !s.is_empty() && s.len() < 1024) {
        p["transcript_path"] = json!(t);
    }
    if let Some(sid) = v["session_id"].as_str().filter(|s| !s.is_empty() && s.len() < 200) {
        p["session_id"] = json!(sid);
    }
    Some(p)
}

/// turn-report: never fails, never prints, gives up after 2 s.
fn turn_report() -> ExitCode {
    use std::io::Read;
    let mut input = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    let Some(params) = turn_of(&input) else { return ExitCode::SUCCESS };
    let Ok(conn) = connect() else { return ExitCode::SUCCESS };
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(2))).build().into();
    let _ = agent
        .post(&format!("http://127.0.0.1:{}/v1/invoke", conn.port))
        .header("Authorization", &format!("Bearer {}", conn.token))
        .send_json(json!({ "id": "agent.turn.report", "params": params, "actor": "user:cli" }));
    ExitCode::SUCCESS
}

/// The agent.notify.report params of a notification hook input (code.claude.com/docs/en/hooks,
/// read 20.12.2026, "Notification input": common fields plus `message`, an optional `title` and
/// `notification_type`). The event name is the program definition's data (`notify_hook_event`);
/// the hook file only binds this command to it, so the input is taken as it comes. None without a
/// `message`.
pub fn notify_of(input: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(input).ok()?;
    let message = v["message"].as_str().filter(|s| !s.trim().is_empty())?;
    let mut p = json!({ "message": message.chars().take(500).collect::<String>() });
    for (k, n) in [("title", 120usize), ("notification_type", 60)] {
        if let Some(x) = v[k].as_str().filter(|s| !s.is_empty()) {
            p[k] = json!(x.chars().take(n).collect::<String>());
        }
    }
    Some(p)
}

/// notify-report: never fails, never prints, gives up after 2 s.
fn notify_report() -> ExitCode {
    use std::io::Read;
    let mut input = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    let Some(params) = notify_of(&input) else { return ExitCode::SUCCESS };
    let Ok(conn) = connect() else { return ExitCode::SUCCESS };
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(2))).build().into();
    let _ = agent
        .post(&format!("http://127.0.0.1:{}/v1/invoke", conn.port))
        .header("Authorization", &format!("Bearer {}", conn.token))
        .send_json(json!({ "id": "agent.notify.report", "params": params, "actor": "user:cli" }));
    ExitCode::SUCCESS
}

/// The agent.tool.check params of a PreToolUse hook input (code.claude.com/docs/en/hooks,
/// read 19.12.2026: `tool_name`, `tool_input`, common field `cwd`; Write and Edit carry
/// `tool_input.file_path`, Bash `tool_input.command`). Paths: `file_path`, `notebook_path`,
/// `path` of tool_input. A tool without a path is checked by its folder (`cwd`).
pub fn tool_check_of(input: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(input).ok()?;
    if v["hook_event_name"].as_str()? != "PreToolUse" {
        return None;
    }
    let tool = v["tool_name"].as_str()?.chars().take(120).collect::<String>();
    let mut paths: Vec<String> = Vec::new();
    for k in ["file_path", "notebook_path", "path"] {
        if let Some(x) = v["tool_input"][k].as_str().filter(|s| !s.is_empty() && s.len() < 4096) {
            paths.push(x.to_string());
        }
    }
    let mut p = json!({ "tool": tool, "paths": paths });
    // INT-007: the shell command of a shell tool, for the critical list (karar 6).
    if let Some(c) = v["tool_input"]["command"].as_str().filter(|s| !s.trim().is_empty()) {
        p["command"] = json!(c.chars().take(16384).collect::<String>());
    }
    if let Some(c) = v["cwd"].as_str().filter(|s| !s.is_empty() && s.len() < 4096) {
        p["cwd"] = json!(c);
    }
    Some(p)
}

/// The hook output for the core's answer: a deny decision (shown to the agent with the
/// reason) or nothing (the program's own permission flow continues).
pub fn tool_decision_output(result: &Value) -> Option<String> {
    if result["decision"].as_str() != Some("deny") {
        return None;
    }
    let reason = result["reason"].as_str().unwrap_or("Orkestra: restricted folder (permission.restricted_folders); the user did not approve");
    Some(json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason } }).to_string())
}

/// The answer the hook acts on, from the core's HTTP answer (adım 5a, bağlayıcı kural 3): the
/// command's result when the call succeeded (HTTP 2xx and `ok: true`); a `deny` with the
/// core's error when the core answered with an error (HTTP 200 with `ok: false`, e.g.
/// `bad_params`, or a non-2xx status such as 401 for a wrong token). An error answer never
/// lets the tool through.
pub fn tool_answer(status: u16, body: &Value) -> Value {
    if (200..300).contains(&status) && body["ok"] == true {
        return body["result"].clone();
    }
    let code = body["error"]["code"].as_str().unwrap_or("http_error");
    let msg = body["error"]["message"].as_str().unwrap_or("");
    json!({ "decision": "deny", "reason": format!("Orkestra could not check the tool (HTTP {status}, {code}: {msg}); the tool is held back. Ask the user.") })
}

/// tool-check: waits as long as the core's approval wait (the hook's own timeout is longer).
/// When the core cannot be reached at all (not running, no daemon.json) it prints nothing,
/// so a session outside a running Orkestra is not broken; an error answer prints a deny.
fn tool_check() -> ExitCode {
    use std::io::Read;
    let mut input = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    let Some(params) = tool_check_of(&input) else { return ExitCode::SUCCESS };
    let Ok(conn) = connect() else { return ExitCode::SUCCESS };
    let agent: ureq::Agent =
        ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(std::time::Duration::from_secs(590))).build().into();
    let resp = agent
        .post(&format!("http://127.0.0.1:{}/v1/invoke", conn.port))
        .header("Authorization", &format!("Bearer {}", conn.token))
        .send_json(json!({ "id": "agent.tool.check", "params": params, "actor": "user:cli" }));
    let Ok(mut resp) = resp else { return ExitCode::SUCCESS };
    let status = resp.status().as_u16();
    let body: Value = resp.body_mut().read_json().unwrap_or(Value::Null);
    if let Some(out) = tool_decision_output(&tool_answer(status, &body)) {
        println!("{out}");
    }
    ExitCode::SUCCESS
}

/// Only the quota part of a status line input: `rate_limits.five_hour` and `.seven_day`, each
/// with `used_percentage` and `resets_at`. Every other field (session, folder, transcript path)
/// stays behind. None when the input has no rate limit window.
pub fn rate_limits_of(input: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(input).ok()?;
    let rl = v.get("rate_limits")?;
    let mut out = serde_json::Map::new();
    for w in ["five_hour", "seven_day"] {
        if let Some(x) = rl.get(w).filter(|x| x.is_object()) {
            out.insert(w.to_string(), json!({ "used_percentage": x.get("used_percentage"), "resets_at": x.get("resets_at") }));
        }
    }
    if out.is_empty() { None } else { Some(Value::Object(out)) }
}

/// Only the context fullness of a status line input: `context_window.used_percentage`
/// (code.claude.com/docs/en/statusline, read 19.12.2026; may be null early in a session).
/// None when the input has no `context_window` object. Session id, folder and transcript path
/// stay behind.
pub fn context_of(input: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(input).ok()?;
    let cw = v.get("context_window").filter(|c| c.is_object())?;
    let used = cw.get("used_percentage").filter(|u| u.is_number()).cloned().unwrap_or(Value::Null);
    Some(json!({ "used_percentage": used }))
}

/// usage-report: never fails, never prints, gives up after 2 s.
fn usage_report(program: Option<String>, account: Option<String>) -> ExitCode {
    use std::io::Read;
    let mut input = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    let (rl, ctx) = (rate_limits_of(&input), context_of(&input));
    if rl.is_none() && ctx.is_none() {
        return ExitCode::SUCCESS;
    }
    let Ok(conn) = connect() else { return ExitCode::SUCCESS };
    let program = program.or_else(|| std::env::var("ORKESTRA_AGENT").ok()).filter(|p| !p.trim().is_empty());
    let mut params = match program {
        Some(p) => json!({ "program": p }),
        None => json!({}),
    };
    if let Some(rl) = rl {
        params["rate_limits"] = rl;
    }
    if let Some(c) = ctx {
        params["context"] = c;
    }
    if let Some(a) = account {
        params["account"] = json!(a);
    }
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(2))).build().into();
    let _ = agent
        .post(&format!("http://127.0.0.1:{}/v1/invoke", conn.port))
        .header("Authorization", &format!("Bearer {}", conn.token))
        .send_json(json!({ "id": "usage.report", "params": params, "actor": "user:cli" }));
    ExitCode::SUCCESS
}

pub fn home() -> PathBuf {
    if let Some(h) = std::env::var_os("ORKESTRA_HOME") {
        return PathBuf::from(h);
    }
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("Orkestra")
}

pub struct Conn {
    pub port: u16,
    pub token: String,
}

pub fn connect() -> Result<Conn, String> {
    let h = home();
    let info = std::fs::read_to_string(h.join("daemon.json"))
        .map_err(|_| format!("Orkestra core is not running (no {}); start orkestrad", h.join("daemon.json").display()))?;
    let info: Value = serde_json::from_str(&info).map_err(|e| format!("daemon.json is not valid: {e}"))?;
    let port = info["port"].as_u64().ok_or("daemon.json has no port")? as u16;
    let token = std::fs::read_to_string(h.join("token")).map_err(|e| format!("cannot read token: {e}"))?.trim().to_string();
    Ok(Conn { port, token })
}

/// Call a registry command. Ok(result) or Err(error object {code, message}).
pub fn invoke(conn: &Conn, id: &str, params: Value, actor: &str) -> Result<Value, Value> {
    let url = format!("http://127.0.0.1:{}/v1/invoke", conn.port);
    let body = json!({ "id": id, "params": params, "actor": actor });
    let resp = ureq::post(&url)
        .header("Authorization", &format!("Bearer {}", conn.token))
        .send_json(&body);
    let mut resp = match resp {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(401)) => {
            return Err(json!({"code": "unauthorized", "message": "the token was refused; is this the same ORKESTRA_HOME as the core?"}));
        }
        Err(e) => return Err(json!({"code": "unreachable", "message": format!("cannot reach the core on port {}: {e}", conn.port)})),
    };
    let text = resp.body_mut().read_to_string().map_err(|e| json!({"code": "internal", "message": e.to_string()}))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| json!({"code": "internal", "message": e.to_string()}))?;
    if v["ok"] == true { Ok(v["result"].clone()) } else { Err(v["error"].clone()) }
}

/// Fill params that describe the caller itself, when the caller left them out:
/// `terminal_id` from ORKESTRA_TERMINAL_ID (set in every Orkestra terminal) for
/// terminal.identity and agent.status.set; `path` from the current folder for project.root.
/// The command line and the agent door both use this, so they behave the same.
pub fn fill_from_caller(id: &str, params: &mut Value) {
    if !params.is_object() {
        return;
    }
    match id {
        "terminal.identity" | "agent.status.set" if params.get("terminal_id").is_none() => {
            if let Some(t) = std::env::var("ORKESTRA_TERMINAL_ID").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
                params["terminal_id"] = json!(t);
            }
        }
        "project.root" if params.get("path").is_none() => {
            if let Ok(dir) = std::env::current_dir() {
                params["path"] = json!(dir.display().to_string().replace('\\', "/"));
            }
        }
        _ => {}
    }
}

fn print_json(v: &Value) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn fail(e: Value) -> ExitCode {
    eprintln!("{}: {}", e["code"].as_str().unwrap_or("error"), e["message"].as_str().unwrap_or(""));
    ExitCode::from(1)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Cmd::Mcp = cli.cmd {
        return mcp::serve();
    }
    if let Cmd::UsageReport { program, account } = cli.cmd {
        return usage_report(program, account);
    }
    if let Cmd::ChildReport = cli.cmd {
        return child_report();
    }
    if let Cmd::TurnReport = cli.cmd {
        return turn_report();
    }
    if let Cmd::NotifyReport = cli.cmd {
        return notify_report();
    }
    if let Cmd::ToolCheck = cli.cmd {
        return tool_check();
    }
    if let Cmd::Telegram { cmd } = cli.cmd {
        return match cmd {
            TelegramCmd::Setup { chat_id } => telegram::setup(&chat_id),
            TelegramCmd::Run => telegram::run(),
            TelegramCmd::Forget => telegram::forget(),
        };
    }
    let conn = match connect() {
        Ok(c) => c,
        Err(m) => return fail(json!({"code": "not_running", "message": m})),
    };
    match cli.cmd {
        Cmd::Run { id, json, actor } => {
            let mut params: Value = match serde_json::from_str(&json) {
                Ok(v) => v,
                Err(e) => return fail(json!({"code": "bad_params", "message": format!("--json is not valid JSON: {e}")})),
            };
            fill_from_caller(&id, &mut params);
            match invoke(&conn, &id, params, &actor) {
                Ok(v) => {
                    print_json(&v);
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    print_json(&json!({"error": e}));
                    ExitCode::from(1)
                }
            }
        }
        Cmd::Search { query, json, limit } => {
            let q = query.join(" ");
            match invoke(&conn, "command.search", json!({"query": q, "limit": limit}), "user:cli") {
                Ok(v) if json => {
                    print_json(&v);
                    ExitCode::SUCCESS
                }
                Ok(v) => {
                    for r in v["results"].as_array().into_iter().flatten() {
                        println!(
                            "{:<8} {:<28} {} — {}",
                            r["kind"].as_str().unwrap_or(""),
                            r["id"].as_str().unwrap_or(""),
                            r["title"].as_str().unwrap_or(""),
                            r["summary"].as_str().unwrap_or("")
                        );
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        Cmd::Describe { id } => match invoke(&conn, "command.describe", json!({"id": id}), "user:cli") {
            Ok(v) => {
                print_json(&v);
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        Cmd::Guide { topic, lang } => {
            let mut p = json!({});
            if let Some(t) = topic {
                p["topic"] = json!(t);
            }
            if let Some(l) = lang {
                p["lang"] = json!(l);
            }
            match invoke(&conn, "guide.render", p, "user:cli") {
                Ok(v) => {
                    println!("{}", v["markdown"].as_str().unwrap_or(""));
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        Cmd::Status => match invoke(&conn, "app.info", json!({}), "user:cli") {
            Ok(v) => {
                print_json(&v);
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        Cmd::Open => {
            let url = format!("http://127.0.0.1:{}/#token={}", conn.port, conn.token);
            #[cfg(windows)]
            let r = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", &url]).spawn();
            #[cfg(not(windows))]
            let r = std::process::Command::new("xdg-open").arg(&url).spawn();
            match r {
                Ok(_) => ExitCode::SUCCESS,
                Err(e) => fail(json!({"code": "internal", "message": e.to_string()})),
            }
        }
        Cmd::Mcp | Cmd::UsageReport { .. } | Cmd::ChildReport | Cmd::TurnReport | Cmd::NotifyReport | Cmd::ToolCheck | Cmd::Telegram { .. } => unreachable!(),
    }
}
