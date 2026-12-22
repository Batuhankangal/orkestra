//! Test helper (gerçek-1): the core sends a line as text first and its Enter after the program's
//! wait (400 ms by default). A test that types a command into a `cmd.exe` stand-in right after
//! the core wrote a line to it would type its command onto the end of that line. This waits until
//! the stand-in shows an empty prompt (the last screen line ends with `>`), at most 4 s.

use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub async fn wait_prompt(r: &Running, tid: impl serde::Serialize) {
    let tid = serde_json::to_value(tid).unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let (port, token, tid2) = (r.port, r.token.clone(), tid.clone());
        let text = tokio::task::spawn_blocking(move || {
            let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                .header("Authorization", &format!("Bearer {token}"))
                .send_json(json!({ "id": "terminal.read", "params": { "terminal_id": tid2, "lines": 20 }, "actor": "user:cli" }))
                .ok()?;
            let v: Value = serde_json::from_str(&resp.body_mut().read_to_string().ok()?).ok()?;
            v["result"]["text"].as_str().map(str::to_string)
        })
        .await
        .ok()
        .flatten();
        if text.is_some_and(|t| t.lines().rev().find(|l| !l.trim().is_empty()).is_some_and(|l| l.trim_end().ends_with('>'))) || Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
}
