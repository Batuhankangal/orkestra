//! Message connector (adım 4, karar 8 and 9): Telegram. A separate process started by the
//! core when `telegram.enabled` is on (`orkestra telegram run`). It connects to the core as a
//! paired device (device key, never the local token), listens to the event stream (no polling
//! of the core) and long-polls the Telegram API in its own process.
//!
//! Secrets: the bot key and the connector's device key live in the Windows credential store
//! (CredWriteW / CredReadW / CredDeleteW, generic credentials). They are never written to the
//! settings store, the event log, the status file, a log or an error text. `setup` reads the
//! bot key from standard input, never from an argument.
//!
//! Only the registered chat is served: any other chat's message or button answer is dropped
//! silently and counted (`dropped` in telegram.status).

use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Credential targets (generic credentials of the user). `ORKESTRA_CRED_PREFIX` changes the
/// prefix (tests use their own, then delete it).
fn target(kind: &str) -> String {
    let prefix = std::env::var("ORKESTRA_CRED_PREFIX").unwrap_or_else(|_| "Orkestra".into());
    format!("{prefix}/telegram-{kind}")
}

pub const DEFAULT_API: &str = "https://api.telegram.org";

/// The API address: `ORKESTRA_TELEGRAM_API` (a local fake server in tests), else Telegram.
fn api_base() -> String {
    std::env::var("ORKESTRA_TELEGRAM_API").unwrap_or_else(|_| DEFAULT_API.into()).trim_end_matches('/').to_string()
}

// ------------------------------------------------------------------------------------------
// Windows credential store
// ------------------------------------------------------------------------------------------

#[cfg(windows)]
pub mod cred {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Security::Credentials::{CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Store `secret` under `target` (replaces an existing one). Max 2560 bytes (5*512).
    pub fn write(target: &str, secret: &str) -> Result<(), String> {
        if secret.len() > 2560 {
            return Err("the secret is longer than the credential store allows (2560 bytes)".into());
        }
        let mut t = wide(target);
        let mut user = wide("orkestra");
        let mut blob = secret.as_bytes().to_vec();
        let c = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: t.as_mut_ptr(),
            Comment: std::ptr::null_mut(),
            LastWritten: FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: user.as_mut_ptr(),
        };
        // SAFETY: every pointer points into a live local buffer for the duration of the call.
        let ok = unsafe { CredWriteW(&c, 0) };
        blob.iter_mut().for_each(|b| *b = 0);
        if ok == 0 { Err(format!("the credential store refused the write ({})", std::io::Error::last_os_error())) } else { Ok(()) }
    }

    /// The secret under `target`, None when there is none.
    pub fn read(target: &str) -> Option<String> {
        let t = wide(target);
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: CredReadW fills `p` with one buffer that CredFree releases.
        let ok = unsafe { CredReadW(t.as_ptr(), CRED_TYPE_GENERIC, 0, &mut p) };
        if ok == 0 || p.is_null() {
            return None;
        }
        // SAFETY: on success `p` points to a CREDENTIALW whose blob has CredentialBlobSize bytes.
        let out = unsafe {
            let c = &*p;
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            String::from_utf8(bytes.to_vec()).ok()
        };
        // SAFETY: the single returned buffer must be freed by calling CredFree.
        unsafe { CredFree(p as *const core::ffi::c_void) };
        out
    }

    pub fn delete(target: &str) -> bool {
        let t = wide(target);
        // SAFETY: a valid NUL-terminated target name.
        unsafe { CredDeleteW(t.as_ptr(), CRED_TYPE_GENERIC, 0) != 0 }
    }
}

#[cfg(not(windows))]
pub mod cred {
    pub fn write(_t: &str, _s: &str) -> Result<(), String> {
        Err("the message connector keeps its keys in the Windows credential store; not available here".into())
    }
    pub fn read(_t: &str) -> Option<String> {
        None
    }
    pub fn delete(_t: &str) -> bool {
        false
    }
}

// ------------------------------------------------------------------------------------------
// Helpers
// ------------------------------------------------------------------------------------------

/// Replace every occurrence of a secret in a text (errors of the HTTP client may carry the URL).
fn scrub(text: &str, secrets: &[&str]) -> String {
    let mut t = text.to_string();
    for s in secrets.iter().filter(|s| s.len() >= 8) {
        t = t.replace(s, "***");
    }
    t
}

struct Status {
    path: PathBuf,
    dropped: AtomicU64,
    forwarded: AtomicU64,
    last_error: Mutex<Option<String>>,
}

impl Status {
    fn save(&self) {
        let v = json!({
            "running": true,
            "pid": std::process::id(),
            "dropped": self.dropped.load(Ordering::SeqCst),
            "forwarded": self.forwarded.load(Ordering::SeqCst),
            "last_error": self.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            "updated_at": now_text(),
        });
        let tmp = self.path.with_extension("json.tmp");
        if std::fs::write(&tmp, v.to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, &self.path);
        }
    }
    fn error(&self, e: String) {
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
        self.save();
    }
}

fn now_text() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{s}")
}

/// Call the core over HTTP with the device key.
struct CoreLink {
    port: u16,
    key: String,
}

impl CoreLink {
    fn call(&self, id: &str, params: Value) -> Result<Value, String> {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).http_status_as_error(false).build().into();
        let mut resp = agent
            .post(&format!("http://127.0.0.1:{}/v1/invoke", self.port))
            .header("Authorization", &format!("Device {}", self.key))
            .send_json(json!({ "id": id, "params": params }))
            .map_err(|e| scrub(&format!("the core did not answer: {e}"), &[&self.key]))?;
        let text = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        if v["ok"] == true { Ok(v["result"].clone()) } else { Err(v["error"]["message"].as_str().unwrap_or("refused").to_string()) }
    }
}

/// The Telegram API (or the fake server in tests).
struct Bot {
    base: String,
    token: String,
    agent: ureq::Agent,
}

impl Bot {
    fn new(token: String, timeout_s: u64) -> Bot {
        let tls = ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).build();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(Duration::from_secs(timeout_s + 15)))
            .http_status_as_error(false)
            .build()
            .into();
        Bot { base: api_base(), token, agent }
    }

    /// POST a method; errors never carry the bot key.
    fn call(&self, method: &str, body: Value) -> Result<Value, String> {
        let url = format!("{}/bot{}/{method}", self.base, self.token);
        let mut resp = self.agent.post(&url).send_json(&body).map_err(|e| scrub(&format!("Telegram {method}: {e}"), &[&self.token]))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().map_err(|e| scrub(&format!("Telegram {method}: {e}"), &[&self.token]))?;
        let v: Value = serde_json::from_str(&text).map_err(|_| format!("Telegram {method}: answer is not JSON (HTTP {status})"))?;
        if v["ok"] == true {
            Ok(v["result"].clone())
        } else {
            Err(scrub(&format!("Telegram {method}: HTTP {status} {}", v["description"].as_str().unwrap_or("")), &[&self.token]))
        }
    }

    fn send(&self, chat: &str, text: &str, buttons: Option<Value>) -> Result<Value, String> {
        let mut body = json!({ "chat_id": chat, "text": text });
        if let Some(b) = buttons {
            body["reply_markup"] = json!({ "inline_keyboard": b });
        }
        self.call("sendMessage", body)
    }
}

fn approval_text(a: &Value) -> String {
    let params = a["params"].to_string();
    let params: String = params.chars().take(300).collect();
    // The critical-list rule: at the top for a tool-check card, under `_critical` for a screen or browser action.
    let mark = if a["params"]["_critical"]["rule"].is_string() { &a["params"]["_critical"] } else { &a["params"] };
    let rule = match mark["rule"].as_str() {
        Some(id) => format!("\nKural: {} ({})", mark["rule_title"].as_str().unwrap_or(id), mark["category_title"].as_str().or(mark["category"].as_str()).unwrap_or("")),
        None => String::new(),
    };
    format!(
        "Onay isteği: {}\nKomut: {}\nİsteyen: {}{rule}\nParametreler: {params}",
        a["title"].as_str().unwrap_or(""),
        a["command_id"].as_str().unwrap_or(""),
        a["actor"].as_str().unwrap_or("")
    )
}

/// Buttons of an approval: the answer carries the approval id (1-64 bytes of callback data).
fn approval_buttons(id: &str) -> Value {
    json!([[{ "text": "Onayla", "callback_data": format!("ok:{id}") }, { "text": "Reddet", "callback_data": format!("no:{id}") }]])
}

/// A question card of an agent (agent_tools, `ask.requested`): the text names the question and how to answer.
fn ask_text(a: &Value) -> String {
    let id = a["ask_id"].as_str().unwrap_or("");
    let opts: Vec<&str> = a["options"].as_array().map(|l| l.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let how = if opts.is_empty() {
        format!("Cevap için: /cevap {id} <metin>")
    } else if a["multi"] == true {
        format!("Seçenekler: {}\nCevap için (birden çok seçilir, ; ile ayır): /cevap {id} <seçenek>;<seçenek>", opts.join("; "))
    } else {
        "Cevap için bir düğmeye bas.".to_string()
    };
    format!("Soru: {}\nSoran: {}\n{how}", a["question"].as_str().unwrap_or(""), a["actor"].as_str().unwrap_or(""))
}

/// One button per option (single choice only); the callback carries the question id and the option's place, 1-64 bytes.
fn ask_buttons(a: &Value) -> Option<Value> {
    let id = a["ask_id"].as_str()?;
    let opts = a["options"].as_array().filter(|l| !l.is_empty() && a["multi"] != true)?;
    let rows: Vec<Value> = opts.iter().enumerate().map(|(i, o)| json!([{ "text": o.as_str().unwrap_or("").chars().take(60).collect::<String>(), "callback_data": format!("ask:{id}:{i}") }])).collect();
    Some(Value::Array(rows))
}

fn chat_of_update(u: &Value) -> Option<String> {
    let c = u.get("message").map(|m| &m["chat"]["id"]).or_else(|| u.get("callback_query").map(|q| &q["message"]["chat"]["id"]))?;
    match c {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

// ------------------------------------------------------------------------------------------
// setup / forget
// ------------------------------------------------------------------------------------------

/// `orkestra telegram setup --chat-id <id>`: bot key from standard input → credential store;
/// pair the connector as a full-rights device ("Telegram"); store its device key; register the
/// chat and turn the connector on. Prints no secret.
pub fn setup(chat_id: &str) -> ExitCode {
    use std::io::{BufRead, Read};
    let chat = chat_id.trim();
    if chat.is_empty() || !chat.trim_start_matches('-').chars().all(|c| c.is_ascii_digit()) {
        eprintln!("bad_params: --chat-id must be the chat's number (e.g. 123456789)");
        return ExitCode::from(1);
    }
    // One line from standard input (pasted and Enter, or piped); never an argument.
    eprintln!("Bot anahtarını yapıştır ve Enter'a bas:");
    let mut input = String::new();
    let _ = std::io::BufReader::new(std::io::stdin().lock().take(4096)).read_line(&mut input);
    let token = input.trim().to_string();
    if token.is_empty() || !token.contains(':') {
        eprintln!("bad_params: give the bot key on standard input (one line, the form 123456:ABC...), never as an argument");
        return ExitCode::from(1);
    }
    if let Err(e) = cred::write(&target("bot"), &token) {
        eprintln!("internal: {}", scrub(&e, &[&token]));
        return ExitCode::from(1);
    }
    let conn = match crate::connect() {
        Ok(c) => c,
        Err(m) => {
            eprintln!("not_running: {m}");
            return ExitCode::from(1);
        }
    };
    let call = |id: &str, p: Value| crate::invoke(&conn, id, p, "user:cli");
    // A previous connector device is revoked first: one connector device at a time.
    if let Ok(list) = call("device.list", json!({})) {
        for dev in list["devices"].as_array().into_iter().flatten() {
            if dev["name"] == "Telegram" {
                let _ = call("device.revoke", json!({ "device_id": dev["device_id"], "confirm": true }));
            }
        }
    }
    let code = match call("device.pair.start", json!({ "scope": "tam" })) {
        Ok(v) => v["code"].as_str().unwrap_or("").to_string(),
        Err(e) => {
            eprintln!("{}: {}", e["code"].as_str().unwrap_or("error"), e["message"].as_str().unwrap_or(""));
            return ExitCode::from(1);
        }
    };
    let paired = match call("device.pair.claim", json!({ "code": code, "name": "Telegram" })) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{}: {}", e["code"].as_str().unwrap_or("error"), e["message"].as_str().unwrap_or(""));
            return ExitCode::from(1);
        }
    };
    let key = paired["key"].as_str().unwrap_or("").to_string();
    if let Err(e) = cred::write(&target("device"), &key) {
        eprintln!("internal: {}", scrub(&e, &[&token, &key]));
        return ExitCode::from(1);
    }
    for (k, v) in [("telegram.chat_id", json!(chat)), ("telegram.enabled", json!(true))] {
        if let Err(e) = call("settings.set", json!({ "key": k, "value": v })) {
            eprintln!("{}: {}", e["code"].as_str().unwrap_or("error"), e["message"].as_str().unwrap_or(""));
            return ExitCode::from(1);
        }
    }
    println!("{}", json!({ "ok": true, "device_id": paired["device_id"], "chat_id": chat, "enabled": true, "bot_key": "Windows kimlik deposunda", "device_key": "Windows kimlik deposunda" }));
    ExitCode::SUCCESS
}

/// `orkestra telegram forget`: turn the connector off, revoke its device, delete both keys.
pub fn forget() -> ExitCode {
    if let Ok(conn) = crate::connect() {
        let call = |id: &str, p: Value| crate::invoke(&conn, id, p, "user:cli");
        let _ = call("settings.set", json!({ "key": "telegram.enabled", "value": false }));
        if let Ok(list) = call("device.list", json!({})) {
            for dev in list["devices"].as_array().into_iter().flatten() {
                if dev["name"] == "Telegram" {
                    let _ = call("device.revoke", json!({ "device_id": dev["device_id"], "confirm": true }));
                }
            }
        }
    }
    let (a, b) = (cred::delete(&target("bot")), cred::delete(&target("device")));
    println!("{}", json!({ "ok": true, "bot_key_deleted": a, "device_key_deleted": b }));
    ExitCode::SUCCESS
}

// ------------------------------------------------------------------------------------------
// run
// ------------------------------------------------------------------------------------------

/// `orkestra telegram run`: the connector loop. Ends when the core's stream closes (core
/// stopped, device revoked) or the keys are missing.
pub fn run() -> ExitCode {
    let home = crate::home();
    let status = Arc::new(Status { path: home.join("telegram-status.json"), dropped: AtomicU64::new(0), forwarded: AtomicU64::new(0), last_error: Mutex::new(None) });
    let (Some(token), Some(key)) = (cred::read(&target("bot")), cred::read(&target("device"))) else {
        status.error("the bot key or the connector's device key is missing in the credential store; run `orkestra telegram setup --chat-id <id>`".into());
        return ExitCode::from(2);
    };
    let port = match crate::connect() {
        Ok(c) => c.port,
        Err(m) => {
            status.error(m);
            return ExitCode::from(2);
        }
    };
    let core = Arc::new(CoreLink { port, key: key.clone() });
    let chat = match core.call("settings.get", json!({ "key": "telegram.chat_id" })) {
        Ok(v) => v["value"].as_str().unwrap_or("").trim().to_string(),
        Err(e) => {
            status.error(scrub(&e, &[&token, &key]));
            return ExitCode::from(2);
        }
    };
    if chat.is_empty() {
        status.error("telegram.chat_id is empty; run `orkestra telegram setup --chat-id <id>`".into());
        return ExitCode::from(2);
    }
    let poll_s: u64 = std::env::var("ORKESTRA_TELEGRAM_POLL_S").ok().and_then(|v| v.parse().ok()).unwrap_or(25);
    let bot = Arc::new(Bot::new(token.clone(), poll_s));
    status.save();

    // Thread 1: Telegram long poll (its own process; the core is never polled).
    {
        let (bot, core, status, chat, secrets) = (bot.clone(), core.clone(), status.clone(), chat.clone(), [token.clone(), key.clone()]);
        std::thread::spawn(move || {
            let mut offset: i64 = 0;
            loop {
                let r = bot.call("getUpdates", json!({ "offset": offset, "timeout": poll_s, "allowed_updates": ["message", "callback_query"] }));
                let updates = match r {
                    Ok(v) => v.as_array().cloned().unwrap_or_default(),
                    Err(e) => {
                        status.error(scrub(&e, &[&secrets[0], &secrets[1]]));
                        std::thread::sleep(Duration::from_secs(5));
                        continue;
                    }
                };
                for u in updates {
                    offset = offset.max(u["update_id"].as_i64().unwrap_or(0) + 1);
                    if chat_of_update(&u).as_deref() != Some(chat.as_str()) {
                        status.dropped.fetch_add(1, Ordering::SeqCst);
                        status.save();
                        continue;
                    }
                    handle_update(&bot, &core, &status, &chat, &u);
                }
            }
        });
    }

    // Main thread: the core's event stream with the device key (WebSocket subprotocol).
    let url = format!("ws://127.0.0.1:{port}/v1/ws");
    let mut req = match tungstenite::client::IntoClientRequest::into_client_request(url.as_str()) {
        Ok(r) => r,
        Err(e) => {
            status.error(e.to_string());
            return ExitCode::from(2);
        }
    };
    let proto = format!("orkestra.v1, orkestra.device.{key}");
    match proto.parse() {
        Ok(h) => {
            req.headers_mut().insert("Sec-WebSocket-Protocol", h);
        }
        Err(_) => return ExitCode::from(2),
    }
    let mut ws = match tungstenite::connect(req) {
        Ok((ws, _)) => ws,
        Err(e) => {
            status.error(scrub(&format!("cannot open the core's event stream: {e}"), &[&token, &key]));
            return ExitCode::from(2);
        }
    };
    let sub = json!({ "type": "invoke", "req": 1, "id": "events.subscribe", "params": {} });
    if ws.send(tungstenite::Message::Text(sub.to_string().into())).is_err() {
        return ExitCode::from(2);
    }
    loop {
        let msg = match ws.read() {
            Ok(m) => m,
            Err(_) => break,
        };
        let tungstenite::Message::Text(t) = msg else { continue };
        let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else { continue };
        if v["type"] != "event" {
            continue;
        }
        let ev = &v["event"];
        let sent = match ev["kind"].as_str().unwrap_or("") {
            "notice.created" => {
                let n = &ev["data"]["notice"];
                Some(bot.send(&chat, &format!("Haber: {}\n{}", n["title"].as_str().unwrap_or(""), n["body"].as_str().unwrap_or("")), None))
            }
            "approval.requested" => {
                let a = &ev["data"];
                let id = a["approval_id"].as_str().unwrap_or("");
                Some(bot.send(&chat, &approval_text(a), Some(approval_buttons(id))))
            }
            "ask.requested" => {
                let a = &ev["data"];
                Some(bot.send(&chat, &ask_text(a), ask_buttons(a)))
            }
            "device.pair.code" => {
                let d = &ev["data"];
                Some(bot.send(&chat, &format!("Eşleme kodu: {} (son geçerlilik {})", d["code"].as_str().unwrap_or(""), d["expires_at_local"].as_str().unwrap_or("")), None))
            }
            _ => None,
        };
        match sent {
            Some(Ok(_)) => {
                status.forwarded.fetch_add(1, Ordering::SeqCst);
                status.save();
            }
            Some(Err(e)) => status.error(scrub(&e, &[&token, &key])),
            None => {}
        }
    }
    let mut v: Value = std::fs::read_to_string(&status.path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({}));
    v["running"] = json!(false);
    let _ = std::fs::write(&status.path, v.to_string());
    ExitCode::SUCCESS
}

fn handle_update(bot: &Bot, core: &CoreLink, status: &Status, chat: &str, u: &Value) {
    let reply = |text: &str| {
        if let Err(e) = bot.send(chat, text, None) {
            status.error(scrub(&e, &[&bot.token, &core.key]));
        }
    };
    if let Some(q) = u.get("callback_query") {
        let data = q["data"].as_str().unwrap_or("");
        // A question card's button: `ask:<id>:<option number>`.
        if let Some(rest) = data.strip_prefix("ask:") {
            let (id, idx) = rest.rsplit_once(':').unwrap_or((rest, ""));
            let text = answer_ask_by_button(core, id, idx);
            let _ = bot.call("answerCallbackQuery", json!({ "callback_query_id": q["id"], "text": text.chars().take(190).collect::<String>() }));
            reply(&text);
            return;
        }
        let (approve, id) = match data.split_once(':') {
            Some(("ok", id)) => (true, id),
            Some(("no", id)) => (false, id),
            _ => return,
        };
        let text = match core.call("approval.respond", json!({ "approval_id": id, "approve": approve })) {
            Ok(_) if approve => format!("Onaylandı ({id})."),
            Ok(_) => format!("Reddedildi ({id})."),
            // A second answer or an expired approval: the core no longer has it.
            Err(e) => format!("Cevap işlenmedi ({id}): {e}"),
        };
        let _ = bot.call("answerCallbackQuery", json!({ "callback_query_id": q["id"], "text": text.chars().take(190).collect::<String>() }));
        reply(&text);
        return;
    }
    let text = u["message"]["text"].as_str().unwrap_or("").trim();
    if text.is_empty() {
        return;
    }
    let cmd = text.split_whitespace().next().unwrap_or("").split('@').next().unwrap_or("").to_lowercase();
    match cmd.as_str() {
        "/durum" | "/status" => {
            let tree = core.call("tree.show", json!({ "include_done": false }));
            let approvals = core.call("approval.list", json!({}));
            let msg = match (tree, approvals) {
                (Ok(t), Ok(a)) => format!(
                    "Durum: {} çalışıyor, {} onay bekliyor, toplam {} oturum. Han: {}. Bekleyen onay: {}.",
                    t["counts"]["running"], t["counts"]["waiting"], t["counts"]["total"],
                    t["han"]["state"].as_str().unwrap_or("unknown"),
                    a["approvals"].as_array().map(|x| x.len()).unwrap_or(0)
                ),
                (Err(e), _) | (_, Err(e)) => format!("Durum okunamadı: {e}"),
            };
            reply(&msg);
        }
        "/onaylar" | "/approvals" => match core.call("approval.list", json!({})) {
            Ok(a) => {
                let list = a["approvals"].as_array().cloned().unwrap_or_default();
                if list.is_empty() {
                    reply("Bekleyen onay yok.");
                }
                for x in list {
                    let id = x["approval_id"].as_str().unwrap_or("");
                    if let Err(e) = bot.send(chat, &approval_text(&x), Some(approval_buttons(id))) {
                        status.error(scrub(&e, &[&bot.token, &core.key]));
                    }
                }
            }
            Err(e) => reply(&format!("Onaylar okunamadı: {e}")),
        },
        "/sorular" | "/asks" => match core.call("ask.list", json!({})) {
            Ok(a) => {
                let list = a["asks"].as_array().cloned().unwrap_or_default();
                if list.is_empty() {
                    reply("Bekleyen soru yok.");
                }
                for x in list {
                    if let Err(e) = bot.send(chat, &ask_text(&x), ask_buttons(&x)) {
                        status.error(scrub(&e, &[&bot.token, &core.key]));
                    }
                }
            }
            Err(e) => reply(&format!("Sorular okunamadı: {e}")),
        },
        // `/cevap <soru no> <metin>`: free text answer (and multi choice, options separated by `;`).
        "/cevap" | "/answer" => {
            let mut parts = text.splitn(3, char::is_whitespace);
            let _ = parts.next();
            let (id, answer) = (parts.next().unwrap_or("").trim(), parts.next().unwrap_or("").trim());
            if id.is_empty() || answer.is_empty() {
                reply("Kullanım: /cevap <soru no> <metin>");
            } else {
                match core.call("ask.answer", json!({ "ask_id": id, "answer": answer })) {
                    Ok(_) => reply(&format!("Cevaplandı ({id}).")),
                    Err(e) => reply(&format!("Cevap işlenmedi ({id}): {e}")),
                }
            }
        }
        // The code itself comes back as the device.pair.code event (one message, not two).
        "/kod" | "/code" => {
            if let Err(e) = core.call("device.pair.start", json!({ "scope": "tam" })) {
                reply(&format!("Eşleme kodu üretilemedi: {e}"));
            }
        }
        _ if cmd.starts_with('/') => reply("Komutlar: /durum, /onaylar, /sorular, /cevap, /kod. Düz mesaj şefe yazılır."),
        _ => forward_to_chef(core, text, &reply),
    }
}

/// The answer of a question button: the option is looked up in the core's list (the callback carries only its place).
fn answer_ask_by_button(core: &CoreLink, id: &str, idx: &str) -> String {
    let option = idx.parse::<usize>().ok().and_then(|i| {
        let list = core.call("ask.list", json!({})).ok()?;
        let ask = list["asks"].as_array()?.iter().find(|a| a["ask_id"] == id)?.clone();
        ask["options"].get(i)?.as_str().map(str::to_string)
    });
    let Some(option) = option else { return format!("Cevap işlenmedi ({id}): soru artık beklemiyor ya da seçenek yok.") };
    match core.call("ask.answer", json!({ "ask_id": id, "answer": option })) {
        Ok(_) => format!("Cevaplandı ({id}): {option}."),
        Err(e) => format!("Cevap işlenmedi ({id}): {e}"),
    }
}

/// A plain message goes to the selected chief terminal (telegram.chef_terminal; 0 = Han) when
/// telegram.forward_to_chef is on.
fn forward_to_chef(core: &CoreLink, text: &str, reply: &dyn Fn(&str)) {
    let on = core.call("settings.get", json!({ "key": "telegram.forward_to_chef" })).map(|v| v["value"] == true).unwrap_or(false);
    if !on {
        reply("Şefe iletim kapalı (ayar telegram.forward_to_chef).");
        return;
    }
    let chosen = core.call("settings.get", json!({ "key": "telegram.chef_terminal" })).ok().and_then(|v| v["value"].as_u64()).unwrap_or(0);
    let tid = if chosen > 0 {
        Some(chosen)
    } else {
        core.call("han.show", json!({})).ok().and_then(|h| h["terminal_id"].as_u64())
    };
    let Some(tid) = tid else {
        reply("Şef terminali açık değil (Han kapalı; han.open ya da telegram.chef_terminal).");
        return;
    };
    let line: String = text.replace(['\r', '\n'], " ").chars().take(2000).collect();
    match core.call("terminal.write", json!({ "terminal_id": tid, "data": line, "submit": true })) {
        Ok(_) => reply(&format!("Şefe iletildi (terminal {tid}).")),
        Err(e) => reply(&format!("Şefe iletilemedi: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_removes_secrets_and_chat_filter_reads_both_kinds() {
        assert_eq!(scrub("GET https://x/bot123456:ABCDEFGH/getUpdates failed", &["123456:ABCDEFGH"]), "GET https://x/bot***/getUpdates failed");
        assert_eq!(chat_of_update(&json!({"message": {"chat": {"id": 42}}})), Some("42".into()));
        assert_eq!(chat_of_update(&json!({"callback_query": {"message": {"chat": {"id": -7}}}})), Some("-7".into()));
        assert_eq!(chat_of_update(&json!({"edited_message": {}})), None);
        let b = approval_buttons("abcdef123456");
        assert!(b[0][0]["callback_data"].as_str().unwrap().len() <= 64);
    }
}
