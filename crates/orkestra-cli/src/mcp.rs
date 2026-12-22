//! Agent door: a small MCP server (JSON-RPC 2.0, one message per line on stdin/stdout).
//!
//! Four tools for the agent: it searches, reads and calls instead of loading hundreds of tools
//! into its context (MIMARI §3 rule 4). A fifth tool, `orkestra_permission`, is for the
//! program itself: `claude --permission-prompt-tool` sends its permission questions there and
//! they go to Orkestra's approval list (Han kararı 5). Hand-written instead of an SDK: four tools over a
//! synchronous pipe need no async runtime, which keeps this door small and quick to start.

use crate::{Conn, connect, invoke};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

const SUPPORTED_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Orkestra is the user's AI work environment (projects, real terminals, worktrees, agents, settings). \
Every Orkestra feature is a registry command or a setting. When the user asks for something about Orkestra itself \
(e.g. 'make the terminal font bigger', 'open a terminal in project X', 'undo that change'), do this: \
1) orkestra_search with the user's words (Turkish or English); 2) orkestra_describe the best result to read its params, \
permission and undo; 3) orkestra_invoke it. Settings are changed with the command settings.set and undone with settings.undo; \
every change is recorded. orkestra_guide gives an overview generated from the running version. \
When the hands feature is on, the pc_* tools control this computer (screen image, mouse, keyboard, windows, elements); \
pc_tree (element tree) is the cheapest way to read a screen, a screenshot comes back as an image. \
When the browser feature is on, the browser_* tools use a web browser (open a page, browser_snapshot reads the numbered \
element list, click, type, fill, screenshot as an image); browser_snapshot is the cheapest way to read a page. \
When the agent_tools feature is on, ask_user asks the user a question (a card in the panel, on the phone and in Telegram; it waits for the answer) \
and task_set, task_update, task_list, task_clear keep this session's task list (the tree shows done/total and the running task). \
These are extra tools: when your program has its own question or task tool, use that first. \
When the web feature is on, web_fetch reads a page as markdown (text or html) and web_search searches the web. \
When the media feature is on, the pdf_* tools read and change PDF files and the image_* tools edit pictures and manage image models; \
a changing tool never overwrites the original file, the result is written next to it under a new name.";

fn tools() -> Value {
    json!([
        {
            "name": "orkestra_search",
            "description": "Search Orkestra's commands and settings by meaning, in Turkish or English. Use this first when you do not know which command or setting does what the user wants. Returns ids with kind (command|setting), title and summary, best match first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "What you look for, in plain words, e.g. 'terminal yazı boyutu' or 'open a terminal'." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Maximum results (default 10)." }
                },
                "required": ["query"]
            }
        },
        {
            "name": "orkestra_describe",
            "description": "Read the full record of one Orkestra command or setting: what it does, when to use it, params (JSON Schema), permission, how to undo it, an example; for a setting also type, allowed values, default and current value.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Command id (e.g. terminal.open) or setting key (e.g. terminal.font_size) from orkestra_search." }
                },
                "required": ["id"]
            }
        },
        {
            "name": "orkestra_invoke",
            "description": "Run one Orkestra registry command with params. Example: id='settings.set', params={'key':'terminal.font_size','value':16}. Destructive commands wait for the user's approval in the Orkestra window. The call is recorded with you as the actor.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Command id, e.g. settings.set." },
                    "params": { "type": "object", "description": "Params object matching the command's schema (see orkestra_describe)." }
                },
                "required": ["id"]
            }
        },
        {
            "name": "orkestra_permission",
            "description": "Permission questions of the program itself (claude --permission-prompt-tool): puts the question on Orkestra's approval list and waits for the user's answer. Not for asking things yourself.",
            "inputSchema": { "type": "object" }
        },
        {
            "name": "orkestra_guide",
            "description": "Get the Orkestra guide generated from the running version: overview of every command and setting, or one topic (e.g. 'terminal', 'settings', 'project', or a command id / setting key).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "topic": { "type": "string", "description": "Optional topic, command id or setting key. Empty for the overview." },
                    "lang": { "type": "string", "enum": ["tr", "en"], "description": "Language of the guide (default: the interface language)." }
                }
            }
        }
    ])
}

// ---------------------------------------------------------------------------------------------
// Hands (`pc.*`): dynamic tools and screen images (MIMARI §16.1)
// ---------------------------------------------------------------------------------------------

const PC_PREFIX: &str = "pc_";
const BROWSER_PREFIX: &str = "browser_";
/// Agent tools (agent_tools feature): `ask_user`, `ask_list`, `task_*`. `ask.answer` is for the user, not an agent tool.
const ASK_PREFIX: &str = "ask_";
const TASK_PREFIX: &str = "task_";
const WEB_PREFIX: &str = "web_";
/// Media feature (adım 6, MIMARI §16.2): `image.*` and `pdf.*`.
const IMAGE_PREFIX: &str = "image_";
const PDF_PREFIX: &str = "pdf_";
/// Claude API tool names: `^[a-zA-Z0-9_-]{1,64}$`.
const TOOL_NAME_MAX: usize = 64;
/// A screen image over this size is not sent to the model (the text item says why).
const IMAGE_MAX_BYTES: u64 = 20 * 1024 * 1024;

/// Last seen state of the hands feature: 0 unknown, 1 off, 2 on. `tools/list` writes it, the poller reads it.
static HANDS_STATE: AtomicU8 = AtomicU8::new(0);
/// Same for the browser feature.
static BROWSER_STATE: AtomicU8 = AtomicU8::new(0);
/// Same for the agent_tools feature.
static AGENT_TOOLS_STATE: AtomicU8 = AtomicU8::new(0);
/// Same for the web feature.
static WEB_STATE: AtomicU8 = AtomicU8::new(0);
/// Same for the media feature.
static MEDIA_STATE: AtomicU8 = AtomicU8::new(0);
/// One writer at a time on stdout: the poller's notification must not cut into a reply line.
static OUT_LOCK: Mutex<()> = Mutex::new(());

/// Registry id -> tool name: every character outside `[A-Za-z0-9_-]` (the dots) becomes `_`.
pub fn tool_name_of(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).take(TOOL_NAME_MAX).collect()
}

/// Tool name -> registry id, looked up in the given `pc.` ids (the way back is ambiguous, see `call_tool`).
pub fn resolve_tool_name(name: &str, ids: &[String]) -> Option<String> {
    ids.iter().find(|id| is_tool_id(id) && tool_name_of(id) == name).cloned()
}

/// A command id that becomes a tool: `pc.*` and `browser.*`, never an internal one (`browser._page_url`).
fn is_tool_id(id: &str) -> bool {
    match id.split_once('.') {
        Some(("pc", _)) => true,
        Some(("browser", rest)) => !rest.starts_with('_'),
        // `ask.answer` answers for the user: an agent never gets it as a tool.
        Some(("ask", rest)) => rest != "answer",
        Some(("task", _)) => true,
        Some(("web", _)) => true,
        Some(("image", _)) | Some(("pdf", _)) => true,
        _ => false,
    }
}

/// Is feature `name` (`hands`, `browser`) on? Any failure (core unreachable, odd answer) counts as off.
fn feature_enabled(conn: &Conn, name: &str) -> bool {
    let Ok(v) = invoke(conn, "feature.list", json!({}), &actor()) else { return false };
    v["features"].as_array().is_some_and(|l| l.iter().any(|f| f["name"] == name && f["enabled"] == true))
}

fn hands_enabled(conn: &Conn) -> bool {
    feature_enabled(conn, "hands")
}

fn browser_enabled(conn: &Conn) -> bool {
    feature_enabled(conn, "browser")
}

/// The `pc.` command ids of the running core, sorted. Why this way: `feature.list` gives only the pattern
/// `pc.*`, and `command.search` is a fuzzy search with a limit, so it can miss a command. `guide.render`
/// with topic `pc` lists exactly the commands of that domain, and the core hides them while the feature is off.
fn pc_ids(conn: &Conn) -> Vec<String> {
    if hands_enabled(conn) { ids_listed(conn, "pc") } else { Vec::new() }
}

fn web_enabled(conn: &Conn) -> bool {
    feature_enabled(conn, "web")
}

fn web_ids(conn: &Conn) -> Vec<String> {
    if web_enabled(conn) { ids_listed(conn, "web") } else { Vec::new() }
}

fn media_enabled(conn: &Conn) -> bool {
    feature_enabled(conn, "media")
}

/// The `image.` or `pdf.` command ids while the media feature is on.
fn media_ids(conn: &Conn, topic: &str) -> Vec<String> {
    if media_enabled(conn) { ids_listed(conn, topic) } else { Vec::new() }
}

fn browser_ids(conn: &Conn) -> Vec<String> {
    if browser_enabled(conn) { ids_listed(conn, "browser") } else { Vec::new() }
}

fn agent_tools_enabled(conn: &Conn) -> bool {
    feature_enabled(conn, "agent_tools")
}

/// The `ask.` or `task.` command ids while the agent_tools feature is on.
fn agent_tool_ids(conn: &Conn, topic: &str) -> Vec<String> {
    if agent_tools_enabled(conn) { ids_listed(conn, topic) } else { Vec::new() }
}

/// The program's own question and task tools (`terminal.identity`, from `agents/<program>.toml`): the help text of
/// the agent tools sends the agent to them first. Empty when this is not an agent terminal or the program has none.
fn own_tools(conn: &Conn) -> (Option<String>, Option<String>) {
    let Some(t) = std::env::var("ORKESTRA_TERMINAL_ID").ok().and_then(|v| v.trim().parse::<u64>().ok()) else { return (None, None) };
    let Ok(v) = invoke(conn, "terminal.identity", json!({ "terminal_id": t }), &actor()) else { return (None, None) };
    let name = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    (name("own_ask_tool"), name("own_task_tool"))
}

/// Appends the "use your own tool first" advice to a tool whose program has an own tool of that kind.
fn with_own_tool_help(mut tool: Value, own: &(Option<String>, Option<String>)) -> Value {
    let name = tool["name"].as_str().unwrap_or("").to_string();
    let advice = if name.starts_with(ASK_PREFIX) {
        own.0.as_ref().map(|t| format!(" Your program has its own question tool ({t}): use that first; this tool is an extra and does not replace it."))
    } else if name.starts_with(TASK_PREFIX) {
        own.1.as_ref().map(|t| format!(" Your program has its own task list tool ({t}): use that first; this tool is an extra and does not replace it."))
    } else {
        None
    };
    if let (Some(a), Some(d)) = (advice, tool["description"].as_str().map(str::to_string)) {
        tool["description"] = json!(format!("{d}{a}"));
    }
    tool
}

fn ids_listed(conn: &Conn, topic: &str) -> Vec<String> {
    let Ok(g) = invoke(conn, "guide.render", json!({ "topic": topic, "lang": "en" }), &actor()) else { return Vec::new() };
    let mut ids: Vec<String> = g["markdown"]
        .as_str()
        .unwrap_or("")
        .lines()
        .filter_map(|l| l.strip_prefix("## `"))
        .filter_map(|l| l.split('`').next())
        .filter(|id| is_tool_id(id) && id.starts_with(&format!("{topic}.")))
        .map(str::to_string)
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// One tool definition from the command's own record (`command.describe`).
fn pc_tool(conn: &Conn, id: &str) -> Option<Value> {
    let d = invoke(conn, "command.describe", json!({ "id": id, "lang": "en" }), &actor()).ok()?;
    // The guide of a domain also lists its settings (`ask.timeout_minutes`, `browser.profile`): a setting is no tool.
    if d.get("change_with").is_some() {
        return None;
    }
    let mut schema = d["params"].clone();
    if !schema.is_object() {
        schema = json!({ "type": "object" });
    }
    if schema.get("type").is_none() {
        schema["type"] = json!("object");
    }
    let description = [d["summary"].as_str(), d["when_to_use"].as_str()].iter().flatten().map(|t| t.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
    Some(json!({ "name": tool_name_of(id), "description": format!("{description} (Orkestra command {id}.)"), "inputSchema": schema }))
}

/// The five fixed tools, plus the `pc_*` tools while the hands feature is on and the `browser_*` tools while the
/// browser feature is on (and the core answers).
fn tools_list(get_conn: &dyn Fn() -> Result<Conn, String>) -> Value {
    let mut list = tools();
    let Ok(conn) = get_conn() else { return list };
    let on = hands_enabled(&conn);
    HANDS_STATE.store(if on { 2 } else { 1 }, Ordering::SeqCst);
    let b_on = browser_enabled(&conn);
    BROWSER_STATE.store(if b_on { 2 } else { 1 }, Ordering::SeqCst);
    let at_on = agent_tools_enabled(&conn);
    AGENT_TOOLS_STATE.store(if at_on { 2 } else { 1 }, Ordering::SeqCst);
    let own = if at_on { own_tools(&conn) } else { (None, None) };
    let mut ids = if on { ids_listed(&conn, "pc") } else { Vec::new() };
    if b_on {
        ids.extend(ids_listed(&conn, "browser"));
    }
    if at_on {
        ids.extend(ids_listed(&conn, "ask"));
        ids.extend(ids_listed(&conn, "task"));
    }
    let w_on = web_enabled(&conn);
    WEB_STATE.store(if w_on { 2 } else { 1 }, Ordering::SeqCst);
    if w_on {
        ids.extend(ids_listed(&conn, "web"));
    }
    let m_on = media_enabled(&conn);
    MEDIA_STATE.store(if m_on { 2 } else { 1 }, Ordering::SeqCst);
    if m_on {
        ids.extend(ids_listed(&conn, "image"));
        ids.extend(ids_listed(&conn, "pdf"));
    }
    let mut seen: Vec<String> = Vec::new();
    for id in &ids {
        if let Some(t) = pc_tool(&conn, id) {
            let name = t["name"].as_str().unwrap_or("").to_string();
            if !seen.contains(&name) {
                seen.push(name);
                list.as_array_mut().unwrap().push(with_own_tool_help(t, &own));
            }
        }
    }
    list
}

/// Standard base64 (RFC 4648, with padding): the MCP image item carries the PNG this way.
pub fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { A[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { A[n as usize & 63] as char } else { '=' });
    }
    out
}

/// The `image` object of a command answer: at the top, or under `screenshot` (pc.batch).
fn find_image(v: &Value) -> Option<&Value> {
    [&v["image"], &v["screenshot"]["image"]].into_iter().find(|i| i.is_object() && i["path"].as_str().is_some_and(|p| !p.is_empty()))
}

/// Tool result of a command answer: the JSON as text (the `path` stays in it); when the answer has an image,
/// a text item with size and scale, then an `image` item with the PNG file's base64. A file that cannot be
/// read (missing, over 20 MB) is told in the text item and the call still succeeds.
fn invoke_result(v: &Value) -> Value {
    let json_text = serde_json::to_string_pretty(v).unwrap_or_default();
    let Some(img) = find_image(v) else { return text_result(json_text, false) };
    let path = img["path"].as_str().unwrap_or("");
    let mut head = format!(
        "Ekran görüntüsü: {}x{} piksel, {} bayt, dosya: {}.",
        img["width"].as_u64().unwrap_or(0),
        img["height"].as_u64().unwrap_or(0),
        img["bytes"].as_u64().unwrap_or(0),
        path
    );
    for t in [v["text"].as_str(), v["screenshot"]["text"].as_str()].into_iter().flatten() {
        head.push('\n');
        head.push_str(t);
    }
    let read = match std::fs::metadata(path) {
        Err(e) => Err(format!("dosya okunamadı: {e}")),
        Ok(m) if m.len() > IMAGE_MAX_BYTES => Err(format!("dosya {} MB; sınır {} MB, görüntü modele gönderilmedi", m.len() / (1024 * 1024), IMAGE_MAX_BYTES / (1024 * 1024))),
        Ok(_) => std::fs::read(path).map_err(|e| format!("dosya okunamadı: {e}")),
    };
    match read {
        Ok(bytes) => json!({
            "content": [
                { "type": "text", "text": format!("{head}\n{json_text}") },
                { "type": "image", "data": base64(&bytes), "mimeType": img["mime"].as_str().filter(|m| m.starts_with("image/")).unwrap_or("image/png") }
            ],
            "isError": false
        }),
        Err(why) => text_result(format!("{head}\nGörüntü eklenemedi: {why}.\n{json_text}"), false),
    }
}

/// One state check of the poller: true when the hands feature changed since the last known state.
fn hands_changed(state: &AtomicU8, now_on: bool) -> bool {
    let now = if now_on { 2 } else { 1 };
    let last = state.swap(now, Ordering::SeqCst);
    last != 0 && last != now
}

fn send_line(line: &str) -> bool {
    let _g = OUT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = std::io::stdout().lock();
    out.write_all(format!("{line}\n").as_bytes()).and_then(|_| out.flush()).is_ok()
}

/// The server reads stdin line by line, so it cannot notice a feature switch by itself: this thread asks the
/// core every few seconds and sends `notifications/tools/list_changed` when the hands feature flipped.
fn poll_hands() {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        if HANDS_STATE.load(Ordering::SeqCst) == 0 {
            continue; // the client has not listed the tools yet
        }
        let Ok(conn) = connect() else { continue };
        let hands_flipped = hands_changed(&HANDS_STATE, hands_enabled(&conn));
        let browser_flipped = hands_changed(&BROWSER_STATE, browser_enabled(&conn));
        let tools_flipped = hands_changed(&AGENT_TOOLS_STATE, agent_tools_enabled(&conn));
        let web_flipped = hands_changed(&WEB_STATE, web_enabled(&conn));
        let media_flipped = hands_changed(&MEDIA_STATE, media_enabled(&conn));
        if (hands_flipped || browser_flipped || tools_flipped || web_flipped || media_flipped) && !send_line(&json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }).to_string()) {
            break;
        }
    }
}

fn actor() -> String {
    let raw = std::env::var("ORKESTRA_SESSION").unwrap_or_else(|_| format!("mcp-{}", std::process::id()));
    let clean: String = raw.chars().filter(|c| c.is_ascii_alphanumeric() || "-_.:".contains(*c)).take(100).collect();
    format!("agent:{}", if clean.is_empty() { format!("mcp-{}", std::process::id()) } else { clean })
}

fn text_result(text: String, is_error: bool) -> Value {
    json!({ "content": [ { "type": "text", "text": text } ], "isError": is_error })
}

fn call_tool(get_conn: &dyn Fn() -> Result<Conn, String>, name: &str, args: &Value) -> Value {
    let conn: Conn = match get_conn() {
        Ok(c) => c,
        Err(m) => return text_result(m, true),
    };
    let me = actor();
    let (id, params) = match name {
        "orkestra_search" => {
            let mut p = json!({ "query": args["query"].as_str().unwrap_or("") });
            if let Some(l) = args.get("limit") {
                p["limit"] = l.clone();
            }
            ("command.search".to_string(), p)
        }
        "orkestra_describe" => ("command.describe".to_string(), json!({ "id": args["id"].as_str().unwrap_or("") })),
        "orkestra_guide" => {
            let mut p = json!({});
            if let Some(t) = args.get("topic").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                p["topic"] = json!(t);
            }
            if let Some(l) = args.get("lang").and_then(Value::as_str) {
                p["lang"] = json!(l);
            }
            ("guide.render".to_string(), p)
        }
        "orkestra_invoke" => {
            let id = args["id"].as_str().unwrap_or("").to_string();
            let mut params = args.get("params").cloned().unwrap_or_else(|| json!({}));
            if params.is_null() {
                params = json!({});
            }
            // An agent inside an Orkestra terminal asks about itself without knowing its ids.
            crate::fill_from_caller(&id, &mut params);
            (id, params)
        }
        other if other.starts_with(PC_PREFIX) || other.starts_with(BROWSER_PREFIX) || other.starts_with(ASK_PREFIX) || other.starts_with(TASK_PREFIX) || other.starts_with(WEB_PREFIX) || other.starts_with(IMAGE_PREFIX) || other.starts_with(PDF_PREFIX) => {
            // `pc_element_set_value` -> `pc.element.set_value`: the way back is ambiguous (an underscore can
            // be a dot or part of a word), so the id is looked up in the core's own list of `pc.` or `browser.` commands.
            let ids = if other.starts_with(PC_PREFIX) {
                pc_ids(&conn)
            } else if other.starts_with(BROWSER_PREFIX) {
                browser_ids(&conn)
            } else if other.starts_with(WEB_PREFIX) {
                web_ids(&conn)
            } else if other.starts_with(IMAGE_PREFIX) {
                media_ids(&conn, "image")
            } else if other.starts_with(PDF_PREFIX) {
                media_ids(&conn, "pdf")
            } else if other.starts_with(ASK_PREFIX) {
                agent_tool_ids(&conn, "ask")
            } else {
                agent_tool_ids(&conn, "task")
            };
            let Some(id) = resolve_tool_name(other, &ids) else {
                return text_result(format!("unknown tool {other}"), true);
            };
            let mut params = if args.is_object() { args.clone() } else { json!({}) };
            crate::fill_from_caller(&id, &mut params);
            (id, params)
        }
        "orkestra_permission" => {
            return permission_reply(invoke(&conn, "agent.permission.ask", json!({ "request": args }), &me));
        }
        other => return text_result(format!("unknown tool {other}"), true),
    };
    match invoke(&conn, &id, params, &me) {
        Ok(v) => {
            if id == "guide.render" {
                text_result(v["markdown"].as_str().unwrap_or("").to_string(), false)
            } else {
                invoke_result(&v)
            }
        }
        Err(e) => text_result(serde_json::to_string_pretty(&json!({ "error": e })).unwrap_or_default(), true),
    }
}

/// The answer `--permission-prompt-tool` expects (code.claude.com/docs/en/errors, "Permission
/// prompt tool returned an invalid result", read 19.12.2026): one text block whose text is
/// `{"behavior": "allow"}` or `{"behavior": "deny", "message": "<reason>"}`, no
/// `structuredContent`. Anything but an approval is a deny.
fn permission_reply(r: Result<Value, Value>) -> Value {
    let answer = match r {
        Ok(v) if v["behavior"] == "allow" => json!({ "behavior": "allow" }),
        Ok(v) => json!({ "behavior": "deny", "message": format!("unexpected answer from Orkestra: {v}") }),
        Err(e) => {
            let msg = e["message"].as_str().map(str::to_string).unwrap_or_else(|| e.to_string());
            json!({ "behavior": "deny", "message": format!("Orkestra: {msg}") })
        }
    };
    json!({ "content": [ { "type": "text", "text": answer.to_string() } ] })
}

fn handle(msg: &Value) -> Option<Value> {
    handle_with(&connect, msg)
}

/// `get_conn` is a parameter so that the tests can point the door at a stand-in core.
fn handle_with(get_conn: &dyn Fn() -> Result<Conn, String>, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let id = id?; // notifications get no answer
    let result = match method {
        "initialize" => {
            let asked = msg["params"]["protocolVersion"].as_str().unwrap_or(SUPPORTED_VERSIONS[0]);
            let version = if SUPPORTED_VERSIONS.contains(&asked) { asked } else { SUPPORTED_VERSIONS[0] };
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": { "name": "orkestra", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools_list(get_conn) }),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("");
            let args = msg["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
            call_tool(get_conn, name, &args)
        }
        "resources/list" => json!({ "resources": [] }),
        "prompts/list" => json!({ "prompts": [] }),
        _ => {
            return Some(json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": format!("method not found: {method}") }
            }));
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

pub fn serve() -> ExitCode {
    let stdin = std::io::stdin();
    std::thread::spawn(poll_hands);
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => {
                let out: Vec<Value> = batch.iter().filter_map(handle).collect();
                if out.is_empty() { None } else { Some(Value::Array(out)) }
            }
            Ok(msg) => handle(&msg),
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } })),
        };
        if let Some(r) = reply {
            if !send_line(&r.to_string()) {
                break;
            }
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initialize_and_list() {
        let r = handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}})).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        // Hermetic: no core to reach (a real core on this machine must not change the answer).
        let no_core = || Err::<Conn, String>("çekirdek yok".into());
        let r = handle_with(&no_core, &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).unwrap();
        let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["orkestra_search", "orkestra_describe", "orkestra_invoke", "orkestra_permission", "orkestra_guide"]);
        assert!(handle(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
        let r = handle(&json!({"jsonrpc":"2.0","id":3,"method":"nope"})).unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn permission_reply_is_one_text_block() {
        let ok = permission_reply(Ok(json!({ "behavior": "allow" })));
        assert_eq!(ok["content"].as_array().unwrap().len(), 1);
        assert_eq!(ok["content"][0]["type"], "text");
        assert!(ok.get("structuredContent").is_none());
        let t: Value = serde_json::from_str(ok["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(t, json!({ "behavior": "allow" }));
        let no = permission_reply(Err(json!({ "code": "denied", "message": "the user denied it" })));
        let t: Value = serde_json::from_str(no["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(t["behavior"], "deny");
        assert!(t["message"].as_str().unwrap().contains("denied"), "{t}");
        let odd = permission_reply(Ok(json!({})));
        let t: Value = serde_json::from_str(odd["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(t["behavior"], "deny");
    }

    // ---- stand-in core: a tiny HTTP server answering `POST /v1/invoke` ----------------------------

    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::Arc;

    type Answer = Arc<dyn Fn(&str, &Value) -> Result<Value, Value> + Send + Sync>;

    struct FakeCore {
        port: u16,
        calls: Arc<Mutex<Vec<(String, String, Value)>>>,
    }

    impl FakeCore {
        fn start(answer: Answer) -> FakeCore {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            let calls: Arc<Mutex<Vec<(String, String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
            let c2 = calls.clone();
            std::thread::spawn(move || {
                for mut s in l.incoming().flatten() {
                    let (answer, calls) = (answer.clone(), c2.clone());
                    std::thread::spawn(move || {
                        let mut buf: Vec<u8> = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let (head_end, len) = loop {
                            let n = s.read(&mut chunk).unwrap_or(0);
                            if n == 0 {
                                return;
                            }
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                let head = String::from_utf8_lossy(&buf[..p]).to_ascii_lowercase();
                                let len = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                                break (p + 4, len);
                            }
                        };
                        while buf.len() < head_end + len {
                            let n = s.read(&mut chunk).unwrap_or(0);
                            if n == 0 {
                                return;
                            }
                            buf.extend_from_slice(&chunk[..n]);
                        }
                        let v: Value = serde_json::from_slice(&buf[head_end..head_end + len]).unwrap_or(Value::Null);
                        let id = v["id"].as_str().unwrap_or("").to_string();
                        calls.lock().unwrap().push((id.clone(), v["actor"].as_str().unwrap_or("").to_string(), v["params"].clone()));
                        let body = match answer(&id, &v["params"]) {
                            Ok(r) => json!({ "ok": true, "result": r }),
                            Err(e) => json!({ "ok": false, "error": e }),
                        };
                        let body = body.to_string();
                        let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
                        let _ = s.flush();
                    });
                }
            });
            FakeCore { port, calls }
        }
        fn conn(&self) -> Result<Conn, String> {
            Ok(Conn { port: self.port, token: "t".into() })
        }
        fn ids_called(&self) -> Vec<String> {
            self.calls.lock().unwrap().iter().map(|c| c.0.clone()).collect()
        }
    }

    const PC_IDS: [&str; 4] = ["pc.element.set_value", "pc.screenshot", "pc.tree", "pc.zoom"];

    /// A core with the hands feature `on` or off. Off: `guide.render` for `pc` fails like the real core does.
    fn core_with_hands(on: bool) -> FakeCore {
        FakeCore::start(Arc::new(move |id, p| match id {
            "feature.list" => Ok(json!({ "features": [ { "name": "hands", "enabled": on, "commands": ["pc.*"] }, { "name": "debate", "enabled": true } ] })),
            "guide.render" if on => {
                let mut md = String::from("# Konu `pc`\n\n");
                for i in PC_IDS {
                    md.push_str(&format!("## `{i}` — başlık\n\nözet\n\n- Params:\n  - `x` (string)\n"));
                }
                md.push_str("## `settings.get` — başka alan\n");
                Ok(json!({ "markdown": md }))
            }
            "guide.render" => Err(json!({ "code": "not_found", "message": "unknown topic pc" })),
            "command.describe" => {
                let id = p["id"].as_str().unwrap_or("");
                Ok(json!({ "id": id, "summary": format!("özet of {id}."), "when_to_use": "kullanım zamanı.",
                    "params": { "type": "object", "properties": { "x": { "type": "string" } }, "required": ["x"] } }))
            }
            _ => Ok(json!({ "ok": true })),
        }))
    }

    fn list_names(c: &FakeCore) -> Vec<String> {
        let conn = || c.conn();
        let r = handle_with(&conn, &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).unwrap();
        r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    }

    const FIXED: [&str; 5] = ["orkestra_search", "orkestra_describe", "orkestra_invoke", "orkestra_permission", "orkestra_guide"];

    #[test]
    fn list_has_five_tools_while_hands_is_off() {
        let core = core_with_hands(false);
        assert_eq!(list_names(&core), FIXED);
        assert!(!core.ids_called().contains(&"command.describe".to_string()), "no pc tool is described while off");
    }

    #[test]
    fn list_adds_pc_tools_while_hands_is_on_and_follows_the_switch() {
        // Expected: 5 fixed + 4 pc (the `settings.get` heading of the fake guide is not a pc command).
        let on = core_with_hands(true);
        let names = list_names(&on);
        assert_eq!(names.len(), 5 + PC_IDS.len(), "{names:?}");
        assert_eq!(&names[..5], FIXED);
        assert_eq!(&names[5..], ["pc_element_set_value", "pc_screenshot", "pc_tree", "pc_zoom"]);
        for n in &names {
            assert!(!n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "bad tool name {n}");
        }
        let conn = || on.conn();
        let r = handle_with(&conn, &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).unwrap();
        let t = r["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "pc_screenshot").unwrap().clone();
        assert_eq!(t["inputSchema"]["required"], json!(["x"]));
        assert_eq!(t["inputSchema"]["type"], "object");
        let d = t["description"].as_str().unwrap();
        assert!(d.contains("özet of pc.screenshot.") && d.contains("kullanım zamanı."), "{d}");
        // Switched off: the same door lists 5 again (the list is read fresh on every call).
        assert_eq!(list_names(&core_with_hands(false)).len(), 5);
    }

    #[test]
    fn list_is_five_when_the_core_cannot_be_reached() {
        let down = || Err::<Conn, String>("yok".into());
        let r = handle_with(&down, &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).unwrap();
        assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 5);
        // A port with nobody listening.
        let port = { let l = TcpListener::bind("127.0.0.1:0").unwrap(); l.local_addr().unwrap().port() };
        let closed = move || Ok::<Conn, String>(Conn { port, token: "t".into() });
        let r = handle_with(&closed, &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).unwrap();
        assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn initialize_announces_list_changed() {
        let r = handle(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})).unwrap();
        assert_eq!(r["result"]["capabilities"]["tools"]["listChanged"], true);
    }

    #[test]
    fn tool_name_mapping_round_trips() {
        // (command id, tool name): written before running.
        let table = [
            ("pc.screenshot", "pc_screenshot"),
            ("pc.zoom", "pc_zoom"),
            ("pc.tree", "pc_tree"),
            ("pc.element.set_value", "pc_element_set_value"),
            ("pc.element.invoke", "pc_element_invoke"),
            ("pc.window.move", "pc_window_move"),
            ("pc.registry.read", "pc_registry_read"),
            ("pc.clipboard.get_text", "pc_clipboard_get_text"),
            ("pc.process.list", "pc_process_list"),
            ("pc.batch", "pc_batch"),
        ];
        assert!(table.len() >= 8);
        let ids: Vec<String> = table.iter().map(|(i, _)| i.to_string()).collect();
        for (id, name) in table {
            assert_eq!(tool_name_of(id), name, "{id}");
            assert_eq!(resolve_tool_name(name, &ids).as_deref(), Some(id), "{name}");
        }
        // `pc_element_set_value` could also be read as `pc.element.set.value`: only the core's list decides.
        assert_eq!(resolve_tool_name("pc_element_set_value", &["pc.element.set.value".to_string()]).as_deref(), Some("pc.element.set.value"));
        assert_eq!(resolve_tool_name("pc_element_set_value", &["pc.element.get".to_string()]), None);
        assert_eq!(resolve_tool_name("pc_nope", &ids), None);
        assert_eq!(resolve_tool_name("orkestra_invoke", &["orkestra.invoke".to_string()]), None, "only pc. ids");
        assert!(tool_name_of(&format!("pc.{}", "a".repeat(100))).len() <= 64);
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        for (raw, enc) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(raw.as_bytes()), enc, "{raw:?}");
        }
        assert!(base64(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).starts_with("iVBORw0KGgo"));
    }

    fn temp_file(name: &str, bytes: &[u8]) -> String {
        let p = std::env::temp_dir().join(format!("oa-mcp-{}-{name}", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        p.display().to_string()
    }

    fn png_bytes() -> Vec<u8> {
        let mut b = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        b.extend((0u8..40).map(|i| i.wrapping_mul(7)));
        b
    }

    /// A core whose pc.* commands answer with `reply`.
    fn core_answering(reply: Value) -> FakeCore {
        FakeCore::start(Arc::new(move |id, p| match id {
            "feature.list" => Ok(json!({ "features": [ { "name": "hands", "enabled": true } ] })),
            "guide.render" => Ok(json!({ "markdown": "## `pc.screenshot` — x\n## `pc.batch` — y\n## `pc.element.set_value` — z\n" })),
            "pc.screenshot" | "pc.batch" | "pc.element.set_value" | "pc.zoom" => Ok(reply.clone()),
            "settings.get" => Ok(json!({ "key": p["key"], "image": { "path": "" } })),
            _ => Err(json!({ "code": "not_found", "message": id })),
        }))
    }

    fn call(core: &FakeCore, name: &str, args: Value) -> Value {
        let conn = || core.conn();
        handle_with(&conn, &json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":name,"arguments":args}})).unwrap()["result"].clone()
    }

    #[test]
    fn image_item_carries_the_png_base64_on_every_route() {
        let bytes = png_bytes();
        let path = temp_file("a.png", &bytes);
        let image = json!({ "id": "i1", "path": path, "mime": "image/png", "width": 3, "height": 2, "bytes": bytes.len() });
        let expected = base64(&bytes);
        // top-level image through pc_screenshot and through orkestra_invoke; nested one (pc.batch) through both.
        let top = core_answering(json!({ "image": image, "text": "ölçek 1.0" }));
        let nested = core_answering(json!({ "ok": true, "screenshot": { "image": image, "text": "iç ölçek" } }));
        let routes: [(&FakeCore, &str, Value); 4] = [
            (&top, "pc_screenshot", json!({})),
            (&top, "orkestra_invoke", json!({"id": "pc.screenshot", "params": {}})),
            (&nested, "pc_batch", json!({"actions": []})),
            (&nested, "orkestra_invoke", json!({"id": "pc.batch", "params": {"actions": []}})),
        ];
        for (core, name, args) in routes {
            let r = call(core, name, args);
            let c = r["content"].as_array().unwrap();
            assert_eq!(c.len(), 2, "{name}: {r}");
            assert_eq!(c[0]["type"], "text");
            let t = c[0]["text"].as_str().unwrap();
            assert!(t.contains("3x2 piksel") && t.contains(&path.replace('\\', "\\\\")) || t.contains(&path), "{name}: {t}");
            assert!(t.contains("ölçek"), "text field kept: {t}");
            assert_eq!(c[1]["type"], "image");
            assert_eq!(c[1]["mimeType"], "image/png");
            let data = c[1]["data"].as_str().unwrap();
            assert!(data.starts_with("iVBORw0KGgo"), "{name}: {data}");
            assert_eq!(data, expected);
            assert_eq!(r["isError"], false);
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn image_file_missing_or_too_big_is_told_in_text_and_is_not_an_error() {
        let gone = std::env::temp_dir().join(format!("oa-mcp-{}-yok.png", std::process::id())).display().to_string();
        let core = core_answering(json!({ "image": { "id": "i", "path": gone, "mime": "image/png", "width": 1, "height": 1, "bytes": 1 } }));
        let r = call(&core, "pc_screenshot", json!({}));
        let c = r["content"].as_array().unwrap();
        assert_eq!(c.len(), 1, "no image item: {r}");
        assert!(c[0]["text"].as_str().unwrap().contains("Görüntü eklenemedi: dosya okunamadı"), "{r}");
        assert_eq!(r["isError"], false);
        // 20 MB + 1 byte.
        let big = temp_file("big.png", &vec![0u8; (IMAGE_MAX_BYTES + 1) as usize]);
        let core = core_answering(json!({ "image": { "id": "i", "path": big, "mime": "image/png", "width": 1, "height": 1, "bytes": 1 } }));
        let r = call(&core, "orkestra_invoke", json!({"id": "pc.screenshot"}));
        let c = r["content"].as_array().unwrap();
        assert_eq!(c.len(), 1, "{r}");
        assert!(c[0]["text"].as_str().unwrap().contains("sınır 20 MB"), "{r}");
        assert_eq!(r["isError"], false);
        let _ = std::fs::remove_file(&big);
    }

    #[test]
    fn unchanged_screen_has_no_image_item() {
        let core = core_answering(json!({ "unchanged": true, "text": "ekran değişmedi" }));
        let r = call(&core, "pc_screenshot", json!({}));
        let c = r["content"].as_array().unwrap();
        assert_eq!(c.len(), 1);
        assert!(c[0]["text"].as_str().unwrap().contains("\"unchanged\": true"));
    }

    #[test]
    fn pc_call_runs_the_command_with_the_same_caller_as_orkestra_invoke() {
        let core = core_answering(json!({ "ok": true }));
        let r = call(&core, "pc_element_set_value", json!({"x": "1"}));
        assert_eq!(r["isError"], false, "{r}");
        let r2 = call(&core, "orkestra_invoke", json!({"id": "pc.element.set_value", "params": {"x": "1"}}));
        assert_eq!(r2["isError"], false);
        let calls = core.calls.lock().unwrap().clone();
        let sets: Vec<&(String, String, Value)> = calls.iter().filter(|c| c.0 == "pc.element.set_value").collect();
        assert_eq!(sets.len(), 2, "{calls:?}");
        assert_eq!(sets[0].2, json!({"x": "1"}));
        assert_eq!(sets[0].1, sets[1].1, "same actor on both routes");
        assert!(sets[0].1.starts_with("agent:"));
        drop(calls);
        // Unknown names keep their error.
        let r = call(&core, "pc_unbekannt", json!({}));
        assert_eq!(r["isError"], true);
        assert!(r["content"][0]["text"].as_str().unwrap().contains("unknown tool pc_unbekannt"));
        let r = call(&core, "baska_arac", json!({}));
        assert!(r["content"][0]["text"].as_str().unwrap().contains("unknown tool baska_arac"));
    }

    const BROWSER_IDS: [&str; 4] = ["browser._page_url", "browser.click", "browser.screenshot", "browser.tab.new"];

    /// A core with the hands feature and the browser feature each on or off (the real core hides the commands of an off feature).
    fn core_with_features(hands: bool, browser: bool) -> FakeCore {
        FakeCore::start(Arc::new(move |id, p| match id {
            "feature.list" => Ok(json!({ "features": [ { "name": "hands", "enabled": hands }, { "name": "browser", "enabled": browser } ] })),
            "guide.render" => {
                let (topic, on, ids): (&str, bool, &[&str]) = if p["topic"] == "browser" { ("browser", browser, &BROWSER_IDS) } else { ("pc", hands, &PC_IDS) };
                if !on {
                    return Err(json!({ "code": "not_found", "message": format!("unknown topic {topic}") }));
                }
                let mut md = format!("# Konu `{topic}`\n\n");
                for i in ids {
                    md.push_str(&format!("## `{i}` — başlık\n\nözet\n\n"));
                }
                Ok(json!({ "markdown": md }))
            }
            "command.describe" => {
                let id = p["id"].as_str().unwrap_or("");
                Ok(json!({ "id": id, "summary": format!("özet of {id}."), "when_to_use": "kullanım zamanı.", "params": { "type": "object", "properties": { "x": { "type": "string" } } } }))
            }
            _ => Ok(json!({ "ok": true })),
        }))
    }

    #[test]
    fn browser_tools_follow_the_browser_switch_alone() {
        // Browser off, hands on: only pc tools. Browser on, hands off: only browser tools (no internal command). Both off: five.
        let names = list_names(&core_with_features(true, false));
        assert!(names.iter().any(|n| n == "pc_tree") && !names.iter().any(|n| n.starts_with("browser_")), "{names:?}");
        let names = list_names(&core_with_features(false, true));
        assert_eq!(&names[..5], FIXED);
        assert_eq!(&names[5..], ["browser_click", "browser_screenshot", "browser_tab_new"], "{names:?}");
        for n in &names {
            assert!(n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "bad tool name {n}");
        }
        let off = core_with_features(false, false);
        assert_eq!(list_names(&off), FIXED);
        assert!(!off.ids_called().contains(&"command.describe".to_string()), "no tool is described while both are off");
        // Both on: the two families side by side.
        let names = list_names(&core_with_features(true, true));
        assert_eq!(names.len(), 5 + PC_IDS.len() + 3, "{names:?}");
    }

    #[test]
    fn browser_call_runs_the_command_and_the_internal_one_is_refused() {
        let core = core_with_features(false, true);
        let r = call(&core, "browser_tab_new", json!({"x": "1"}));
        assert_eq!(r["isError"], false, "{r}");
        let calls = core.calls.lock().unwrap().clone();
        let c: Vec<_> = calls.iter().filter(|c| c.0 == "browser.tab.new").collect();
        assert_eq!(c.len(), 1, "{calls:?}");
        assert!(c[0].1.starts_with("agent:"));
        drop(calls);
        let r = call(&core, "browser__page_url", json!({}));
        assert_eq!(r["isError"], true, "the internal command is no tool: {r}");
        // Browser off: the call is unknown and the core never sees it.
        let off = core_with_features(true, false);
        let r = call(&off, "browser_click", json!({}));
        assert_eq!(r["isError"], true);
        assert!(r["content"][0]["text"].as_str().unwrap().contains("unknown tool browser_click"), "{r}");
        assert!(!off.ids_called().contains(&"browser.click".to_string()));
    }

    /// A core with the agent_tools feature on or off. Its guide also lists the domain's settings, like the real one.
    fn core_with_agent_tools(on: bool) -> FakeCore {
        FakeCore::start(Arc::new(move |id, p| match id {
            "feature.list" => Ok(json!({ "features": [ { "name": "agent_tools", "enabled": on, "commands": ["ask.*", "task.*"] } ] })),
            "guide.render" => {
                let ids: &[&str] = match p["topic"].as_str() {
                    Some("ask") => &["ask.answer", "ask.list", "ask.timeout_minutes", "ask.user"],
                    Some("task") => &["task.clear", "task.keep_closed", "task.list", "task.set", "task.update"],
                    _ => return Err(json!({ "code": "not_found", "message": "unknown topic" })),
                };
                let mut md = String::new();
                for i in ids {
                    md.push_str(&format!("## `{i}` — başlık\n\nözet\n\n"));
                }
                Ok(json!({ "markdown": md }))
            }
            "command.describe" => {
                let id = p["id"].as_str().unwrap_or("");
                if id == "ask.timeout_minutes" || id == "task.keep_closed" {
                    return Ok(json!({ "key": id, "change_with": "settings.set", "undo_with": "settings.undo" }));
                }
                Ok(json!({ "id": id, "summary": format!("özet of {id}."), "when_to_use": "kullanım zamanı.", "params": { "type": "object", "properties": { "x": { "type": "string" } } } }))
            }
            "ask.user" => Ok(json!({ "answer": "b", "ask_id": "a1" })),
            _ => Ok(json!({ "ok": true })),
        }))
    }

    #[test]
    fn agent_tools_are_listed_only_while_the_feature_is_on() {
        let off = core_with_agent_tools(false);
        assert_eq!(list_names(&off), FIXED);
        assert!(!off.ids_called().contains(&"command.describe".to_string()), "no tool is described while off");
        assert!(!off.ids_called().contains(&"guide.render".to_string()), "the guide of ask and task is not read while off");
        let names = list_names(&core_with_agent_tools(true));
        assert_eq!(&names[..5], FIXED);
        // ask.answer is for the user and the two settings are no tools.
        assert_eq!(&names[5..], ["ask_list", "ask_user", "task_clear", "task_list", "task_set", "task_update"], "{names:?}");
    }

    #[test]
    fn agent_tool_call_runs_the_command_with_the_caller_and_answer_is_no_tool() {
        let core = core_with_agent_tools(true);
        let r = call(&core, "ask_user", json!({ "question": "Hangi dal?" }));
        assert_eq!(r["isError"], false, "{r}");
        let calls = core.calls.lock().unwrap().clone();
        let c: Vec<_> = calls.iter().filter(|c| c.0 == "ask.user").collect();
        assert_eq!(c.len(), 1, "{calls:?}");
        assert!(c[0].1.starts_with("agent:") && c[0].2["question"] == "Hangi dal?", "{c:?}");
        drop(calls);
        let r = call(&core, "ask_answer", json!({ "ask_id": "x", "answer": "y" }));
        assert_eq!(r["isError"], true, "an agent never answers for the user: {r}");
        assert!(!core.ids_called().contains(&"ask.answer".to_string()));
        let off = core_with_agent_tools(false);
        let r = call(&off, "task_set", json!({}));
        assert_eq!(r["isError"], true);
        assert!(!off.ids_called().contains(&"task.set".to_string()));
    }

    #[test]
    fn own_tool_help_points_to_the_programs_own_tool() {
        let ask = json!({ "name": "ask_user", "description": "Asks." });
        let task = json!({ "name": "task_set", "description": "Writes." });
        let pc = json!({ "name": "pc_tree", "description": "Reads." });
        let own = (Some("AskUserQuestion".to_string()), Some("TodoWrite".to_string()));
        assert!(with_own_tool_help(ask.clone(), &own)["description"].as_str().unwrap().contains("use that first") && with_own_tool_help(ask.clone(), &own)["description"].as_str().unwrap().contains("AskUserQuestion"));
        assert!(with_own_tool_help(task.clone(), &own)["description"].as_str().unwrap().contains("TodoWrite"));
        assert_eq!(with_own_tool_help(pc.clone(), &own), pc, "other tools are untouched");
        assert_eq!(with_own_tool_help(ask.clone(), &(None, Some("x".into()))), ask, "no own question tool, no advice");
        assert_eq!(with_own_tool_help(task.clone(), &(None, None)), task);
    }

    fn core_with_media(on: bool, image: Value) -> FakeCore {
        FakeCore::start(Arc::new(move |id, p| match id {
            "feature.list" => Ok(json!({ "features": [ { "name": "media", "enabled": on, "commands": ["image.*", "pdf.*"] } ] })),
            "guide.render" => {
                let ids: &[&str] = match p["topic"].as_str() {
                    Some("image") => &["image.models.remove", "image.text.find"],
                    Some("pdf") => &["pdf.pages.delete", "pdf.render"],
                    _ => return Err(json!({ "code": "not_found", "message": "unknown topic" })),
                };
                Ok(json!({ "markdown": ids.iter().map(|i| format!("## `{i}` — başlık\n\nözet\n\n")).collect::<String>() }))
            }
            "command.describe" => Ok(json!({ "id": p["id"], "summary": "özet.", "params": { "type": "object" } })),
            "pdf.render" => Ok(json!({ "image": image.clone(), "page": 1 })),
            "pdf.pages.delete" => Ok(json!({ "output": "x.duzenlendi.pdf" })),
            _ => Err(json!({ "code": "not_found", "message": id })),
        }))
    }

    #[test]
    fn media_tools_follow_the_media_switch_and_a_render_is_an_image_item() {
        let bytes = png_bytes();
        let path = temp_file("m.png", &bytes);
        let img = json!({ "path": path, "mime": "image/png", "width": 3, "height": 2, "bytes": bytes.len() });
        let off = core_with_media(false, img.clone());
        assert_eq!(list_names(&off), FIXED, "media off: only the five fixed tools");
        let r = call(&off, "pdf_pages_delete", json!({}));
        assert_eq!(r["isError"], true, "{r}");
        assert!(!off.ids_called().contains(&"pdf.pages.delete".to_string()));
        let on = core_with_media(true, img);
        let names = list_names(&on);
        assert_eq!(&names[5..], ["image_models_remove", "image_text_find", "pdf_pages_delete", "pdf_render"], "{names:?}");
        let r = call(&on, "pdf_pages_delete", json!({ "input": "x.pdf", "pages": [1] }));
        assert_eq!(r["isError"], false, "{r}");
        assert!(on.ids_called().contains(&"pdf.pages.delete".to_string()));
        let r = call(&on, "pdf_render", json!({ "input": "x.pdf" }));
        let c = r["content"].as_array().unwrap();
        assert_eq!(c.len(), 2, "{r}");
        assert_eq!(c[1]["type"], "image");
        assert_eq!(c[1]["data"], base64(&bytes));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn browser_screenshot_comes_back_as_an_image_item() {
        let bytes = png_bytes();
        let path = temp_file("b.png", &bytes);
        let reply = json!({ "image": { "id": "i1", "path": path, "mime": "image/png", "width": 3, "height": 2, "bytes": bytes.len() }, "text": "sayfa" });
        let core = FakeCore::start(Arc::new(move |id, _p| match id {
            "feature.list" => Ok(json!({ "features": [ { "name": "browser", "enabled": true } ] })),
            "guide.render" => Ok(json!({ "markdown": "## `browser.screenshot` — x\n" })),
            "browser.screenshot" => Ok(reply.clone()),
            _ => Err(json!({ "code": "not_found", "message": id })),
        }));
        let r = call(&core, "browser_screenshot", json!({}));
        let c = r["content"].as_array().unwrap();
        assert_eq!(c.len(), 2, "{r}");
        assert_eq!(c[1]["type"], "image");
        assert_eq!(c[1]["data"], base64(&bytes));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn hands_switch_is_noticed_by_the_poller_state() {
        let st = AtomicU8::new(0);
        assert!(!hands_changed(&st, true), "first look only records");
        assert!(!hands_changed(&st, true));
        assert!(hands_changed(&st, false), "on -> off");
        assert!(!hands_changed(&st, false));
        assert!(hands_changed(&st, true), "off -> on");
    }

    /// INT-008 (web özelliği): `web_*` araçları yalnız `web` anahtarı açıkken listelenir; kapalıyken araç da açıklama çağrısı da yoktur.
    fn core_with_web(on: bool) -> FakeCore {
        FakeCore::start(Arc::new(move |id, p| match id {
            "feature.list" => Ok(json!({ "features": [ { "name": "web", "enabled": on } ] })),
            "guide.render" if p["topic"] == "web" && on => Ok(json!({ "markdown": "## `web.fetch` — x\n\n## `web.search` — y\n" })),
            "guide.render" => Err(json!({ "code": "not_found", "message": "unknown topic" })),
            "command.describe" => Ok(json!({ "id": p["id"], "summary": "özet.", "when_to_use": "kullanım.", "params": { "type": "object", "properties": { "url": { "type": "string" } } } })),
            "web.fetch" => Ok(json!({ "text": "sayfa" })),
            _ => Ok(json!({ "ok": true })),
        }))
    }

    #[test]
    fn web_tools_follow_the_web_switch() {
        let off = core_with_web(false);
        assert_eq!(list_names(&off), FIXED);
        assert!(!off.ids_called().contains(&"command.describe".to_string()), "no web tool is described while off");
        let on = core_with_web(true);
        let names = list_names(&on);
        assert_eq!(&names[..5], FIXED);
        assert_eq!(&names[5..], ["web_fetch", "web_search"], "{names:?}");
        let r = call(&on, "web_fetch", json!({"url": "http://127.0.0.1/"}));
        assert_eq!(r["isError"], false, "{r}");
        assert!(r["content"][0]["text"].as_str().unwrap().contains("sayfa"));
        let r = call(&off, "web_fetch", json!({"url": "http://127.0.0.1/"}));
        assert_eq!(r["isError"], true, "a tool of an off feature is unknown: {r}");
    }
}
