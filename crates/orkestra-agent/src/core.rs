//! Connection to the Orkestra core: `daemon.json` port + `token`, `POST /v1/invoke`.

use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Core {
    pub port: Option<u16>,
    pub token: String,
    /// Why there is no connection (no daemon.json, bad file), if so.
    pub missing: Option<String>,
}

/// Read timeouts (seconds) per command.
pub const START_TIMEOUT_S: u64 = 900;
pub const GATE_TIMEOUT_S: u64 = 3600;
pub const SMALL_TIMEOUT_S: u64 = 10;

impl Core {
    pub fn load() -> Core {
        let h = crate::util::home();
        let info = match std::fs::read_to_string(h.join("daemon.json")) {
            Ok(s) => s,
            Err(_) => {
                return Core { port: None, token: String::new(), missing: Some(format!("çekirdek çalışmıyor ({} yok)", crate::util::show(&h.join("daemon.json")))) };
            }
        };
        let port = serde_json::from_str::<Value>(&info).ok().and_then(|v| v["port"].as_u64()).map(|p| p as u16);
        let token = std::fs::read_to_string(h.join("token")).map(|t| t.trim().to_string()).unwrap_or_default();
        match port {
            Some(p) => Core { port: Some(p), token, missing: None },
            None => Core { port: None, token, missing: Some("daemon.json içinde port yok".into()) },
        }
    }

    /// Call a registry command. Ok(result) or Err("code: message").
    pub fn invoke(&self, id: &str, params: Value, timeout_s: u64) -> Result<Value, String> {
        self.invoke_as(id, params, timeout_s, "user:cli")
    }

    /// Same as `invoke`, with the caller named: the `pc_*` tools run in the core as this agent (`agent:...`),
    /// and the core's own permission rules apply to that caller.
    pub fn invoke_as(&self, id: &str, params: Value, timeout_s: u64, actor: &str) -> Result<Value, String> {
        let Some(port) = self.port else {
            return Err(self.missing.clone().unwrap_or_else(|| "çekirdek yok".into()));
        };
        let mut params = params;
        if (id == "agent.status.set") && params.get("terminal_id").is_none() {
            if let Some(t) = std::env::var("ORKESTRA_TERMINAL_ID").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
                params["terminal_id"] = json!(t);
            }
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(timeout_s.max(1))))
            .timeout_connect(Some(Duration::from_secs(5)))
            .http_status_as_error(false)
            .build()
            .into();
        let url = format!("http://127.0.0.1:{port}/v1/invoke");
        let resp = agent
            .post(&url)
            .header("Authorization", &format!("Bearer {}", self.token))
            .send_json(json!({ "id": id, "params": params, "actor": actor }));
        let mut resp = match resp {
            Ok(r) => r,
            Err(e) => return Err(format!("unreachable: port {port}: {e}")),
        };
        let status = resp.status().as_u16();
        if status == 401 {
            return Err("unauthorized: belirteç reddedildi".into());
        }
        let text = resp.body_mut().read_to_string().map_err(|e| format!("internal: {e}"))?;
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("internal: HTTP {status}: cevap JSON değil: {e}"))?;
        if v["ok"] == true {
            Ok(v["result"].clone())
        } else {
            let code = v["error"]["code"].as_str().unwrap_or("error");
            let msg = v["error"]["message"].as_str().unwrap_or("bilinmeyen hata");
            Err(format!("{code}: {msg}"))
        }
    }

    /// Ask the approval gate. Ok(()) only on an explicit `allow`.
    pub fn gate(&self, tool: &str, kind: &str, paths: &[String], cwd: &str, command: Option<&str>, detail: Option<&str>) -> Result<(), String> {
        let mut p = json!({ "tool": tool, "kind": kind, "paths": paths, "cwd": cwd });
        if let Some(c) = command {
            p["command"] = json!(c);
        }
        if let Some(d) = detail {
            p["detail"] = json!(d);
        }
        match self.invoke("local.tool.gate", p, GATE_TIMEOUT_S) {
            Err(e) => Err(format!("onay kapısına ulaşılamadı: {e}")),
            Ok(r) => match r["decision"].as_str() {
                Some("allow") => Ok(()),
                Some(other) => {
                    let reason = r["reason"].as_str().unwrap_or("");
                    Err(format!("reddedildi: {}", if reason.is_empty() { other } else { reason }))
                }
                None => Err("reddedildi: onay kapısının cevabında karar yok".into()),
            },
        }
    }

    /// Report a one-line status; errors are ignored (status never stops the agent).
    pub fn status(&self, line: &str) {
        if self.port.is_some() {
            let _ = self.invoke("agent.status.set", json!({ "status": line }), SMALL_TIMEOUT_S);
        }
    }
}
