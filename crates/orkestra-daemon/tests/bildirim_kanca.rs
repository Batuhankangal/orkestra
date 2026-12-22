//! Bildirim yolu (20.12.2026): the real Claude Code sends no notification sequence to Orkestra's
//! terminal (C21), so its Notification hook (code.claude.com/docs/en/hooks, "Notification
//! input") runs `orkestra notify-report`, which calls `agent.notify.report`; the core emits
//! `terminal.notify` of kind `hook`. Real ConPTY terminals, the real `orkestra` command line in
//! them, a cmd.exe stand-in for the program; only 127.0.0.1. Expected values were written
//! before the runs.

#[path = "support/prompt.rs"]
mod prompt;

use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn with_home<F, Fut>(tag: &str, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let p = std::env::temp_dir().join(format!("orkestra-test-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&p).unwrap();
    let home = Home(p);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(body(home.0.clone()));
    rt.shutdown_timeout(Duration::from_secs(15));
    drop(home);
}

/// `claude` stand-in with the notification event as data; `other` has none.
fn agents(home: &Path, notify_event: bool) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    let ev = if notify_event { "notify_hook_event = \"Notification\"\n" } else { "" };
    std::fs::write(
        dir.join("claude.toml"),
        format!("name = \"claude\"\ntitle = \"Claude stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo han-ok\"]\nchild_hooks_arg = \"--settings\"\n{ev}[launch]\ntool_matcher = \"*\"\n"),
    )
    .unwrap();
    dir
}

async fn start(home: &Path, notify_event: bool) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    orkestra_daemon::start_with(home, 0, agents(home, notify_event), Some(cli)).await.unwrap()
}

async fn post(r: &Running, id: &str, params: Value, actor: &str) -> Value {
    let (port, token, id, actor) = (r.port, r.token.clone(), id.to_string(), actor.to_string());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(30))).build().into();
        let mut resp = agent
            .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": actor }))
            .unwrap();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        serde_json::from_str::<Value>(&text).unwrap_or(json!({ "raw": text }))
    })
    .await
    .unwrap()
}

async fn ok(r: &Running, id: &str, params: Value) -> Value {
    let v = post(r, id, params.clone(), "user:cli").await;
    assert_eq!(v["ok"], true, "{id} {params} → {v}");
    v["result"].clone()
}

async fn wait_screen(r: &Running, tid: u64, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let v = ok(r, "terminal.read", json!({ "terminal_id": tid, "lines": 100 })).await;
        if v["text"].as_str().unwrap_or("").contains(needle) {
            return;
        }
        assert!(Instant::now() < deadline, "terminal {tid} never showed {needle:?}: {v}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn hook_events(r: &Running) -> Vec<Value> {
    ok(r, "events.list", json!({ "kind": "terminal.notify", "limit": 100 })).await["events"].as_array().unwrap().iter().map(|e| e["data"].clone()).collect()
}

/// The `orkestra` command line built next to this test (`cargo build -p orkestra-cli`); a
/// binary older than its source would test old code: refused.
fn cli_exe() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let exe = root.join("target/debug/orkestra.exe");
    assert!(exe.is_file(), "build the command line first: cargo build -p orkestra-cli ({})", exe.display());
    let built = std::fs::metadata(&exe).unwrap().modified().unwrap();
    let src = std::fs::metadata(root.join("crates/orkestra-cli/src/main.rs")).unwrap().modified().unwrap();
    assert!(built >= src, "target/debug/orkestra.exe is older than crates/orkestra-cli/src/main.rs: cargo build -p orkestra-cli");
    exe
}

/// Runs the real `orkestra notify-report` inside terminal `tid` with a hook input on standard
/// input and waits until it finished.
async fn notify_in(r: &Running, home: &Path, tid: u64, tag: &str, input: &Value) {
    let inp = home.join(format!("hook-{tag}.json"));
    std::fs::write(&inp, input.to_string()).unwrap();
    let fin = home.join(format!("hook-{tag}.fin"));
    let line = format!("\"{}\" notify-report < \"{}\" & echo bitti> \"{}\"\r", cli_exe().display(), inp.display(), fin.display());
    prompt::wait_prompt(r, tid).await;
    ok(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    let deadline = Instant::now() + Duration::from_secs(30);
    while !fin.is_file() {
        assert!(Instant::now() < deadline, "notify-report never finished ({tag})");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Expected before running: with `notify_hook_event = "Notification"` in the definition the hook
/// file has the key `Notification` whose command ends with `notify-report` (5 event keys: the 4
/// old ones stay); without the field there is no such key (4 keys).
#[test]
fn hook_file_gets_the_notification_event_from_the_definition() {
    with_home("bildirim-dosya", |home| async move {
        let r = start(&home, true).await;
        let v: Value = serde_json::from_str(&std::fs::read_to_string(home.join("hooks-orkestra.json")).unwrap()).unwrap();
        let hooks = v["hooks"].as_object().unwrap();
        assert_eq!(hooks.len(), 5, "{v}");
        let cmd = hooks["Notification"][0]["hooks"][0]["command"].as_str().unwrap_or_default();
        assert!(cmd.ends_with("notify-report"), "{v}");
        for old in ["SubagentStart", "SubagentStop", "Stop", "PreToolUse"] {
            assert!(hooks.contains_key(old), "{old} stays: {v}");
        }
        r.stop().await;
        std::fs::remove_file(home.join("hooks-orkestra.json")).unwrap();
        let r = start(&home, false).await;
        let v: Value = serde_json::from_str(&std::fs::read_to_string(home.join("hooks-orkestra.json")).unwrap()).unwrap();
        assert_eq!(v["hooks"].as_object().unwrap().len(), 4, "no field, no Notification key: {v}");
        assert!(v["hooks"].get("Notification").is_none(), "{v}");
        r.stop().await;
    });
}

/// Expected before running: the hook input of the program's documentation (message, title,
/// notification_type) in the real `orkestra notify-report` inside the terminal → exactly 1
/// `terminal.notify` event {terminal_id: tid, kind: "hook", body: message, title,
/// notification_type}; an input without a message → still 1; `terminal.notifications` off →
/// still 1 and the command answers emitted=false; a caller outside any terminal is denied.
#[test]
fn notification_hook_becomes_a_terminal_notify_event() {
    with_home("bildirim-olay", |home| async move {
        let r = start(&home, true).await;
        std::fs::write(home.join("daemon.json"), json!({ "port": r.port, "pid": std::process::id() }).to_string()).unwrap();
        let tid = ok(&r, "agent.launch", json!({ "program": "claude" })).await["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, tid, "han-ok").await;
        assert_eq!(hook_events(&r).await.len(), 0, "no event before the hook");

        let doc = json!({ "session_id": "abc123", "cwd": "C:/x", "hook_event_name": "Notification",
            "message": "Claude needs your permission", "title": "Izin", "notification_type": "permission_prompt" });
        notify_in(&r, &home, tid, "bir", &doc).await;
        let ev = hook_events(&r).await;
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(
            (ev[0]["terminal_id"].as_u64(), ev[0]["kind"].as_str(), ev[0]["body"].as_str(), ev[0]["title"].as_str(), ev[0]["notification_type"].as_str()),
            (Some(tid), Some("hook"), Some("Claude needs your permission"), Some("Izin"), Some("permission_prompt")),
            "{ev:?}"
        );

        // No message: nothing to show, no event (and the hook still exits quietly).
        notify_in(&r, &home, tid, "bos", &json!({ "hook_event_name": "Notification", "notification_type": "idle_prompt" })).await;
        assert_eq!(hook_events(&r).await.len(), 1, "no message, no event");

        // Setting off: the command answers, no event.
        ok(&r, "settings.set", json!({ "key": "terminal.notifications", "value": false })).await;
        notify_in(&r, &home, tid, "kapali", &doc).await;
        assert_eq!(hook_events(&r).await.len(), 1, "terminal.notifications off: no notify event");

        // Outside a terminal the caller is refused: a terminal cannot be claimed by declaration.
        let denied = post(&r, "agent.notify.report", json!({ "message": "x" }), "user:cli").await;
        assert_eq!(denied["ok"], false, "{denied}");
        assert_eq!(denied["error"]["code"], "denied", "{denied}");
        r.stop().await;
    });
}
