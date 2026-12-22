//! Stand-in Orkestra core: `POST /v1/invoke` for local.start, local.tool.gate, agent.status.set,
//! helper.start and settings.get. Keeps every call. The gate denies the kinds the test names.

use super::{TOKEN, read_request, write_response};
use serde_json::{Value, json};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

pub struct FakeCore {
    pub port: u16,
    pub calls: Arc<Mutex<Vec<Value>>>,
}

pub struct CoreSetup {
    /// Result of local.start.
    pub start: Value,
    /// Gate kinds answered with deny.
    pub deny: Vec<String>,
    /// terminal.default_shell value.
    pub shell: String,
}

/// Hands (`pc.*`) of the stand-in core: the feature switch and the answer of each command.
pub struct HandsSetup {
    pub enabled: bool,
    /// (command id, answer), ids sorted by the caller.
    pub results: Vec<(String, Value)>,
}

/// A local.start result pointing at the chat stand-in.
pub fn start_result(chat_url: &str, context: u64, edit_format: &str, agent: Value) -> Value {
    json!({
        "base_url": chat_url, "model": "vekil-model", "source": "sinama", "context": context, "tools": true,
        "chat_only": false, "chat_only_reason": "", "edit_format": edit_format, "started": true, "agent": agent
    })
}

impl FakeCore {
    pub fn start(setup: CoreSetup) -> FakeCore {
        FakeCore::start_hands(setup, None)
    }

    pub fn start_hands(setup: CoreSetup, hands: Option<HandsSetup>) -> FakeCore {
        let hands = Arc::new(hands);
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let setup = Arc::new(setup);
        let c2 = calls.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (calls, setup, hands) = (c2.clone(), setup.clone(), hands.clone());
                std::thread::spawn(move || {
                    let Some((_, path, headers, body)) = read_request(&s) else { return };
                    let auth = headers.iter().find(|(k, _)| k == "authorization").map(|(_, v)| v.clone()).unwrap_or_default();
                    if auth != format!("Bearer {TOKEN}") {
                        write_response(&s, 401, "application/json", br#"{"ok":false,"error":{"code":"unauthorized","message":"token"}}"#);
                        return;
                    }
                    if path != "/v1/invoke" {
                        write_response(&s, 404, "text/plain", b"not found");
                        return;
                    }
                    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    calls.lock().unwrap().push(v.clone());
                    let p = &v["params"];
                    let result = match v["id"].as_str().unwrap_or("") {
                        "local.start" => setup.start.clone(),
                        "local.tool.gate" => {
                            let kind = p["kind"].as_str().unwrap_or("");
                            if setup.deny.iter().any(|d| d == kind) {
                                json!({ "decision": "deny", "asked": false, "mode": "sinama", "restricted": false, "reason": format!("sınama {kind} türünü reddediyor") })
                            } else {
                                json!({ "decision": "allow", "asked": false, "mode": "sinama", "restricted": false, "reason": "" })
                            }
                        }
                        "agent.status.set" => json!({}),
                        "helper.start" => json!({ "helper_id": 7, "name": p["name"], "terminal_id": 99 }),
                        "settings.get" => json!({ "key": p["key"], "value": setup.shell }),
                        "feature.list" if hands.is_some() => {
                            let h = hands.as_ref().as_ref().unwrap();
                            let mut list = vec![json!({ "name": "hands", "enabled": h.enabled, "commands": ["pc.*"] })];
                            // The browser feature is listed when the stand-in has browser commands (same switch).
                            if h.results.iter().any(|(id, _)| id.starts_with("browser.")) {
                                list.push(json!({ "name": "browser", "enabled": h.enabled, "commands": ["browser.*"] }));
                            }
                            json!({ "features": list })
                        }
                        "guide.render" if hands.as_ref().as_ref().is_some_and(|h| h.enabled) => {
                            let md: String = hands.as_ref().as_ref().unwrap().results.iter().map(|(id, _)| format!("## `{id}` — başlık\n\n")).collect();
                            json!({ "markdown": md })
                        }
                        "command.describe" if hands.is_some() => {
                            let id = p["id"].as_str().unwrap_or("");
                            json!({ "id": id, "summary": format!("özet of {id}."), "when_to_use": "kullanım zamanı.",
                                "params": { "type": "object", "properties": { "x": { "type": "string" } } } })
                        }
                        other if hands.as_ref().as_ref().is_some_and(|h| h.results.iter().any(|(id, _)| id == other)) => {
                            hands.as_ref().as_ref().unwrap().results.iter().find(|(id, _)| id == other).unwrap().1.clone()
                        }
                        other => {
                            let body = json!({ "ok": false, "error": { "code": "not_found", "message": format!("unknown command {other}") } });
                            write_response(&s, 200, "application/json", body.to_string().as_bytes());
                            return;
                        }
                    };
                    write_response(&s, 200, "application/json", json!({ "ok": true, "result": result }).to_string().as_bytes());
                });
            }
        });
        FakeCore { port, calls }
    }

    pub fn calls_of(&self, id: &str) -> Vec<Value> {
        self.calls.lock().unwrap().iter().filter(|c| c["id"] == id).cloned().collect()
    }
}
