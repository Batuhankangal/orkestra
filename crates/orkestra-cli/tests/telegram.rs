//! Message connector (adım 4, items 8-10) against a local fake Telegram server. No real
//! Telegram, no real message. The bot key and the device key go to the Windows credential store
//! under a test prefix that is deleted at the end.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BOT_KEY: &str = "987654321:SAHTE-anahtar-ZXCVBNM-sizmamali";
const CHAT: &str = "4242";

#[derive(Default)]
struct Fake {
    /// Updates waiting for the next getUpdates.
    queue: Vec<Value>,
    /// (method, body) of every call.
    calls: Vec<(String, Value)>,
    /// Paths that did not carry the expected bot key.
    wrong_key: usize,
    next_id: i64,
}

fn fake_server(state: Arc<Mutex<Fake>>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(mut s) = stream else { continue };
            let state = state.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).is_err() {
                    return;
                }
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h == "\r\n" || h.is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let method = path.rsplit('/').next().unwrap_or("").to_string();
                let answer = {
                    let mut st = state.lock().unwrap();
                    if !path.starts_with(&format!("/bot{BOT_KEY}/")) {
                        st.wrong_key += 1;
                    }
                    st.calls.push((method.clone(), body.clone()));
                    match method.as_str() {
                        "getUpdates" => {
                            let ups: Vec<Value> = st.queue.drain(..).collect();
                            json!({ "ok": true, "result": ups })
                        }
                        _ => {
                            st.next_id += 1;
                            json!({ "ok": true, "result": { "message_id": st.next_id } })
                        }
                    }
                };
                if method == "getUpdates" && answer["result"].as_array().is_some_and(|a| a.is_empty()) {
                    std::thread::sleep(Duration::from_millis(300));
                }
                let text = answer.to_string();
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
            });
        }
    });
    format!("http://{addr}")
}

fn cli() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_orkestra"))
}

fn sent_texts(state: &Arc<Mutex<Fake>>) -> Vec<Value> {
    state.lock().unwrap().calls.iter().filter(|(m, _)| m == "sendMessage").map(|(_, b)| b.clone()).collect()
}

fn wait_for<F: Fn() -> bool>(what: &str, f: F) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn update(id: i64, chat: &str, text: &str) -> Value {
    json!({ "update_id": id, "message": { "message_id": id, "chat": { "id": chat.parse::<i64>().unwrap() }, "text": text } })
}

fn button(id: i64, chat: &str, data: &str) -> Value {
    json!({ "update_id": id, "callback_query": { "id": format!("cb{id}"), "from": { "id": 1 }, "data": data, "message": { "message_id": 1, "chat": { "id": chat.parse::<i64>().unwrap() } } } })
}

fn grep_tree(dir: &Path, needle: &[u8], hits: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            grep_tree(&p, needle, hits);
        } else if let Ok(b) = std::fs::read(&p) {
            if b.windows(needle.len()).any(|w| w == needle) {
                hits.push(p.display().to_string());
            }
        }
    }
}

/// Deletes the test credentials even when the test fails (`orkestra telegram forget`).
struct Forget(String);
impl Drop for Forget {
    fn drop(&mut self) {
        let _ = Command::new(cli()).args(["telegram", "forget"]).env("ORKESTRA_CRED_PREFIX", &self.0).env("ORKESTRA_HOME", std::env::temp_dir().join("orkestra-yok")).output();
    }
}

#[test]
fn telegram_connector_with_a_fake_server() {
    let home = std::env::temp_dir().join(format!("orkestra-test-telegram-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(home.join("agents")).unwrap();
    let prefix = format!("OrkestraTest-{}", uuid::Uuid::new_v4().simple());
    let _forget = Forget(prefix.clone());
    let state = Arc::new(Mutex::new(Fake::default()));
    let api = fake_server(state.clone());
    // The connector is started by the core and inherits these (karar 9: the API address can be
    // pointed at a local fake server). Set before any thread of this test binary starts.
    // SAFETY: this test binary has one test and sets them before starting the runtime.
    unsafe {
        std::env::set_var("ORKESTRA_TELEGRAM_API", &api);
        std::env::set_var("ORKESTRA_TELEGRAM_POLL_S", "1");
        std::env::set_var("ORKESTRA_CRED_PREFIX", &prefix);
        std::env::set_var("ORKESTRA_HOME", &home);
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let r = rt.block_on(orkestra_daemon::start_with(&home, 0, home.join("agents"), Some(cli()))).unwrap();
    std::fs::write(home.join("daemon.json"), json!({ "pid": std::process::id(), "port": r.port }).to_string()).unwrap();
    let call = |id: &str, params: Value| -> Value {
        let mut resp = ureq::post(&format!("http://127.0.0.1:{}/v1/invoke", r.port))
            .header("Authorization", &format!("Bearer {}", r.token))
            .send_json(json!({ "id": id, "params": params, "actor": "user:cli" }))
            .unwrap();
        serde_json::from_str(&resp.body_mut().read_to_string().unwrap()).unwrap()
    };

    // Off by default.
    assert_eq!(call("telegram.status", json!({}))["result"]["running"], false);

    // Setup: the key comes on stdin; an argument is not accepted as a key.
    let mut child = Command::new(cli()).args(["telegram", "setup", "--chat-id", CHAT]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(format!("{BOT_KEY}\n").as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let (so, se) = (String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string());
    assert!(out.status.success(), "setup failed: {so} {se}");
    assert!(!so.contains(BOT_KEY) && !se.contains(BOT_KEY), "setup printed the key");

    // The core starts the connector; it subscribes and polls the fake server.
    wait_for("connector running", || call("telegram.status", json!({}))["result"]["running"] == true);
    wait_for("first getUpdates", || state.lock().unwrap().calls.iter().any(|(m, _)| m == "getUpdates"));
    std::thread::sleep(Duration::from_millis(500));

    // An agent's call waits for approval → the chat gets it with two buttons.
    let (port, token) = (r.port, r.token.clone());
    let ask = std::thread::spawn(move || {
        let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": "agent.permission.ask", "params": { "request": { "soru": "telegram" } }, "actor": "agent:tg-test" }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
    });
    wait_for("approval message", || sent_texts(&state).iter().any(|b| b["reply_markup"]["inline_keyboard"][0][0]["callback_data"].as_str().is_some_and(|d| d.starts_with("ok:"))));
    let msg = sent_texts(&state).into_iter().find(|b| b["reply_markup"].is_object()).unwrap();
    assert_eq!(msg["chat_id"], CHAT);
    let ok_data = msg["reply_markup"]["inline_keyboard"][0][0]["callback_data"].as_str().unwrap().to_string();
    assert!(ok_data.len() <= 64);

    // Another chat's button is dropped and counted; the approval still waits.
    state.lock().unwrap().queue.push(button(10, "777", &ok_data));
    wait_for("dropped counted", || call("telegram.status", json!({}))["result"]["dropped"] == 1);
    assert_eq!(call("approval.list", json!({}))["result"]["approvals"].as_array().unwrap().len(), 1, "a foreign chat must not answer");

    // The registered chat approves; the agent's call runs. A second answer is refused.
    state.lock().unwrap().queue.push(button(11, CHAT, &ok_data));
    let res = ask.join().unwrap();
    assert_eq!(res["result"]["behavior"], "allow", "{res}");
    wait_for("approved reply", || sent_texts(&state).iter().any(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Onaylandı"))));
    assert!(state.lock().unwrap().calls.iter().any(|(m, b)| m == "answerCallbackQuery" && b["callback_query_id"] == "cb11"));
    state.lock().unwrap().queue.push(button(12, CHAT, &ok_data));
    wait_for("second answer refused", || sent_texts(&state).iter().any(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Cevap işlenmedi"))));

    // INT-008 (agent_tools): a question card of an agent reaches the chat with one button per option; the
    // button answers it (the agent's call returns that option); a free text question is answered with
    // `/cevap <no> <metin>`; a foreign chat's button does not answer.
    call("settings.set", json!({ "key": "agent_tools.enabled", "value": true }));
    let ask_call = |params: Value| {
        let (port, token) = (r.port, r.token.clone());
        std::thread::spawn(move || {
            let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                .header("Authorization", &format!("Bearer {token}"))
                .send_json(json!({ "id": "ask.user", "params": params, "actor": "agent:tg-ask" }))
                .unwrap();
            serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
        })
    };
    let asked = ask_call(json!({ "question": "Hangi dal?", "options": ["ana", "gelistirme"] }));
    wait_for("question card with buttons", || {
        sent_texts(&state).iter().any(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Soru: Hangi dal?")) && b["reply_markup"]["inline_keyboard"][1][0]["callback_data"].as_str().is_some_and(|d| d.starts_with("ask:")))
    });
    let card = sent_texts(&state).into_iter().find(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Soru: Hangi dal?"))).unwrap();
    assert_eq!(card["chat_id"], CHAT);
    let second = card["reply_markup"]["inline_keyboard"][1][0]["callback_data"].as_str().unwrap().to_string();
    assert!(second.len() <= 64 && second.ends_with(":1"), "{second}");
    state.lock().unwrap().queue.push(button(30, "777", &second));
    wait_for("foreign ask button dropped", || call("telegram.status", json!({}))["result"]["dropped"] == 2);
    assert_eq!(call("ask.list", json!({}))["result"]["asks"].as_array().unwrap().len(), 1, "a foreign chat must not answer a question");
    state.lock().unwrap().queue.push(button(31, CHAT, &second));
    let res = asked.join().unwrap();
    assert_eq!(res["result"]["answer"], "gelistirme", "{res}");
    wait_for("ask answered reply", || sent_texts(&state).iter().any(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Cevaplandı (") && t.contains("gelistirme"))));
    state.lock().unwrap().queue.push(button(32, CHAT, &second));
    wait_for("second ask answer refused", || sent_texts(&state).iter().any(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Cevap işlenmedi (") && t.contains("artık beklemiyor"))));
    let asked = ask_call(json!({ "question": "Dosya adı?" }));
    wait_for("free text question", || sent_texts(&state).iter().any(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Soru: Dosya adı?") && t.contains("/cevap "))));
    let ask_id = call("ask.list", json!({}))["result"]["asks"][0]["ask_id"].as_str().unwrap().to_string();
    state.lock().unwrap().queue.push(update(33, CHAT, &format!("/cevap {ask_id} rapor sonu.txt")));
    let res = asked.join().unwrap();
    assert_eq!(res["result"]["answer"], "rapor sonu.txt", "{res}");
    call("settings.set", json!({ "key": "agent_tools.enabled", "value": false }));
    // The two foreign-chat drops above are counted: the later "dropped" checks expect the count at the time.
    let dropped_now = call("telegram.status", json!({}))["result"]["dropped"].as_u64().unwrap();
    assert_eq!(dropped_now, 2);

    // Expiry: an approval nobody answers is refused when its time ends (no answer is not
    // approval); the button pressed afterwards is refused too.
    call("settings.set", json!({ "key": "permissions.approval_timeout_s", "value": 10 }));
    let (port, token) = (r.port, r.token.clone());
    let late_ask = std::thread::spawn(move || {
        let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": "agent.permission.ask", "params": { "request": { "soru": "sure" } }, "actor": "agent:tg-sure" }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
    });
    wait_for("second approval message", || sent_texts(&state).iter().filter(|b| b["reply_markup"].is_object()).count() == 2);
    let late_data = sent_texts(&state).into_iter().filter(|b| b["reply_markup"].is_object()).nth(1).unwrap()["reply_markup"]["inline_keyboard"][0][0]["callback_data"]
        .as_str()
        .unwrap()
        .to_string();
    let expired = late_ask.join().unwrap();
    assert_ne!(expired["result"]["behavior"], "allow", "no answer must not count as approval: {expired}");
    let refused_before = sent_texts(&state).iter().filter(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Cevap işlenmedi"))).count();
    state.lock().unwrap().queue.push(button(20, CHAT, &late_data));
    wait_for("expired answer refused", || sent_texts(&state).iter().filter(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Cevap işlenmedi"))).count() == refused_before + 1);
    call("settings.set", json!({ "key": "permissions.approval_timeout_s", "value": 300 }));

    // News: a new notice reaches the registered chat.
    orkestra_daemon::devir::notice(&r.core, "test", None, None, None, "Sınama haberi", "Haber gövdesi", json!({}));
    wait_for("news forwarded", || sent_texts(&state).iter().any(|b| b["chat_id"] == CHAT && b["text"].as_str().is_some_and(|t| t.starts_with("Haber: Sınama haberi"))));

    // Status, pairing code, plain message to the chief.
    state.lock().unwrap().queue.push(update(13, CHAT, "/durum"));
    wait_for("status reply", || sent_texts(&state).iter().any(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Durum:"))));
    state.lock().unwrap().queue.push(update(14, CHAT, "/kod"));
    wait_for("pairing code", || sent_texts(&state).iter().any(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Eşleme kodu:"))));
    call("device.pair.cancel", json!({}));
    state.lock().unwrap().queue.push(update(15, CHAT, "merhaba şef"));
    wait_for("no chief yet", || sent_texts(&state).iter().any(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Şef terminali açık değil"))));
    let t = call("terminal.open", json!({ "shell": "cmd" }));
    let tid = t["result"]["terminal"]["id"].as_u64().unwrap();
    call("settings.set", json!({ "key": "telegram.chef_terminal", "value": tid }));
    state.lock().unwrap().queue.push(update(16, CHAT, "echo sefe-iletildi-42"));
    wait_for("written to the chief", || {
        call("terminal.read", json!({ "terminal_id": tid, "lines": 50 }))["result"]["text"].as_str().is_some_and(|s| s.contains("sefe-iletildi-42"))
    });
    call("settings.set", json!({ "key": "telegram.forward_to_chef", "value": false }));
    state.lock().unwrap().queue.push(update(17, CHAT, "bunu yazma"));
    wait_for("forwarding off", || sent_texts(&state).iter().any(|b| b["text"].as_str().is_some_and(|t| t.starts_with("Şefe iletim kapalı"))));
    // A foreign chat's message is dropped too.
    state.lock().unwrap().queue.push(update(18, "777", "echo yabanci"));
    wait_for("dropped 3", || call("telegram.status", json!({}))["result"]["dropped"] == 3);

    // Every call carried the key from the credential store.
    assert_eq!(state.lock().unwrap().wrong_key, 0);

    // Leak check: the bot key is nowhere in the data folder (database, status file, settings),
    // the settings dump, the event log, or the connector's error text.
    let dump = call("settings.list", json!({})).to_string() + &call("events.list", json!({ "limit": 500 })).to_string() + &call("telegram.status", json!({})).to_string();
    assert!(!dump.contains(BOT_KEY) && !dump.contains("SAHTE-anahtar"), "key leaked into a command answer");
    let mut hits = Vec::new();
    grep_tree(&home, BOT_KEY.as_bytes(), &mut hits);
    grep_tree(&home, b"SAHTE-anahtar", &mut hits);
    assert!(hits.is_empty(), "key found in files: {hits:?}");

    // Off: the connector stops; forget deletes the keys.
    call("settings.set", json!({ "key": "telegram.enabled", "value": false }));
    wait_for("connector stopped", || call("telegram.status", json!({}))["result"]["running"] == false);
    let f = Command::new(cli()).args(["telegram", "forget"]).output().unwrap();
    let fv: Value = serde_json::from_slice(&f.stdout).unwrap();
    assert_eq!((fv["bot_key_deleted"].as_bool(), fv["device_key_deleted"].as_bool()), (Some(true), Some(true)), "{fv}");
    rt.block_on(r.stop());
    rt.shutdown_timeout(Duration::from_secs(10));
    let _ = std::fs::remove_dir_all(&home);
}
