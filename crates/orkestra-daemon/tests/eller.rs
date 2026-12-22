//! INT-008 (MIMARI §16.1): the hands process through a real core. The process is the real
//! `orkestra-hands` program with the MOCK back end (`ORKESTRA_HANDS_BACKEND=mock`): nothing here
//! touches the real desktop. The mock writes one line per call to `ORKESTRA_HANDS_LOG`; the
//! tests read that file. Two tests use a small PowerShell stand-in instead of the program
//! (event forwarding, a crash in the middle of a request): `HandsHub.test_command`.
//!
//! `target/debug/orkestra-hands.exe` must be built: `cargo build -p orkestra-hands -j 2`.
//! Only 127.0.0.1; each test has its own data folder and its own core. Expected values are
//! written before each run.

use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn run<F, Fut>(tag: &str, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let p = std::env::temp_dir().join(format!("orkestra-eller-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&p).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(body(p.clone()));
    rt.shutdown_timeout(Duration::from_secs(15));
    let _ = std::fs::remove_dir_all(&p);
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn hands_dir() -> PathBuf {
    let exe = root().join("target/debug/orkestra-hands.exe");
    assert!(exe.is_file(), "build the hands program first: cargo build -p orkestra-hands ({})", exe.display());
    exe.parent().unwrap().to_path_buf()
}

fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fake.toml"), "name = \"fake\"\ntitle = \"Fake agent\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo agent-ok\"]\n").unwrap();
    dir
}

/// A core with the hands program found next to the tests and the mock back end in its
/// environment. The feature is still OFF.
async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    *r.daemon.local.test_bin_dir.lock().unwrap() = Some(hands_dir());
    *r.daemon.hands.test_env.lock().unwrap() = vec![("ORKESTRA_HANDS_BACKEND".into(), "mock".into()), ("ORKESTRA_HANDS_LOG".into(), log_path(home).display().to_string())];
    r
}

fn log_path(home: &Path) -> PathBuf {
    home.join("hands.log")
}

fn log_lines(home: &Path) -> Vec<String> {
    std::fs::read_to_string(log_path(home)).unwrap_or_default().lines().map(str::to_string).collect()
}

fn set(r: &Running, key: &str, v: Value) {
    r.core.write_setting_as(key, "", Some(&v), "user:cli", None).unwrap();
}

fn on(r: &Running) {
    set(r, "hands.enabled", json!(true));
}

async fn post(r: &Running, id: &str, params: Value, actor: &str) -> Value {
    let (port, token, id, actor) = (r.port, r.token.clone(), id.to_string(), actor.to_string());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
        let mut resp = agent
            .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": actor }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
    })
    .await
    .unwrap()
}

async fn ok(r: &Running, id: &str, params: Value) -> Value {
    let v = post(r, id, params.clone(), "user:cli").await;
    assert_eq!(v["ok"], true, "{id} {params} → {v}");
    v["result"].clone()
}

async fn err(r: &Running, id: &str, params: Value) -> Value {
    let v = post(r, id, params.clone(), "user:cli").await;
    assert_eq!(v["ok"], false, "{id} {params} must fail → {v}");
    v["error"].clone()
}

fn alive(pid: u32) -> bool {
    let out = std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
}

fn kill(pid: u32) {
    let _ = std::process::Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).output();
}

/// Waits until `f` holds (50 ms interval, at most `secs`).
async fn until<F: Fn() -> bool>(what: &str, secs: u64, f: F) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn pid_of(r: &Running) -> Option<u32> {
    r.daemon.hands.pid()
}

fn has_command(r: &Running, id: &str) -> bool {
    r.core.registry.get(id).is_some()
}

// ---------------------------------------------------------------------------------------------

/// Expected before running: off → `pc.screenshot` and `pc.click` answer `feature_off` (with the
/// command that turns the feature on), no process exists and the mock back end never ran. On →
/// turning the feature on starts nothing; the process starts at the first call.
#[test]
fn off_answers_feature_off_and_starts_no_process() {
    run("kapali", |home| async move {
        let r = start(&home).await;
        for id in ["pc.screenshot", "pc.click"] {
            let e = err(&r, id, json!({ "x": 1, "y": 2 })).await;
            assert_eq!(e["code"], "feature_off", "{id}: {e}");
            assert!(e["enable"].as_str().unwrap_or("").contains("hands"), "{id}: {e}");
        }
        assert_eq!(pid_of(&r), None);
        assert!(log_lines(&home).is_empty(), "the mock back end ran while the feature was off");
        on(&r);
        assert_eq!(pid_of(&r), None, "turning the feature on must not start the process");
        ok(&r, "pc.screenshot", json!({})).await;
        assert!(pid_of(&r).is_some());
        r.stop().await;
    });
}

/// Expected before running: the first `pc.screenshot` starts the process; its answer has
/// `image.path` (a file inside `<home>/hands-images`, PNG signature 89 50 4E 47) and the mock log
/// shows the default settings arrived: `start_user_monitor ctrl+alt+pause 40`.
#[test]
fn screenshot_works_and_default_settings_reach_the_process() {
    run("goruntu", |home| async move {
        let r = start(&home).await;
        on(&r);
        let v = ok(&r, "pc.screenshot", json!({})).await;
        let path = PathBuf::from(v["image"]["path"].as_str().unwrap_or_else(|| panic!("{v}")));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(&bytes[..4], &[0x89, 0x50, 0x4E, 0x47], "not a PNG");
        assert!(path.starts_with(home.join("hands-images")), "{}", path.display());
        assert_eq!(v["image"]["mime"], "image/png", "{v}");
        let pid = pid_of(&r).expect("the process runs after the first call");
        assert!(alive(pid));
        assert!(log_lines(&home).iter().any(|l| l == "start_user_monitor ctrl+alt+pause 40"), "{:?}", log_lines(&home));
        r.stop().await;
        assert!(!alive(pid), "core shutdown left the hands process {pid}");
    });
}

/// Expected before running: changed settings travel with the request: stop key `ctrl+shift+f12`
/// and move distance 77 reach the monitor (`start_user_monitor ctrl+shift+f12 77`), image long
/// edge 400 makes the whole-desktop image at most 400 pixels wide (and more than 0).
#[test]
fn changed_settings_reach_the_process() {
    run("ayar", |home| async move {
        let r = start(&home).await;
        on(&r);
        set(&r, "hands.stop_key", json!("ctrl+shift+f12"));
        set(&r, "hands.user_move_px", json!(77));
        set(&r, "hands.image_long_edge", json!(400));
        let v = ok(&r, "pc.screenshot", json!({})).await;
        let w = v["image"]["width"].as_u64().unwrap_or(0);
        let h = v["image"]["height"].as_u64().unwrap_or(0);
        assert!(w > 0 && h > 0 && w.max(h) <= 400, "{v}");
        assert!(log_lines(&home).iter().any(|l| l == "start_user_monitor ctrl+shift+f12 77"), "{:?}", log_lines(&home));
        r.stop().await;
    });
}

/// Expected before running: with a 600 ms idle time the process closes by itself after the last
/// request (its pid is gone and the hub has none); the next request starts a NEW process (a
/// different pid) and answers.
#[test]
fn idle_closes_the_process_and_the_next_request_starts_it_again() {
    run("bosta", |home| async move {
        let r = start(&home).await;
        on(&r);
        *r.daemon.hands.test_idle_ms.lock().unwrap() = Some(600);
        ok(&r, "pc.screenshot", json!({})).await;
        let first = pid_of(&r).unwrap();
        until("idle close", 15, || pid_of(&r).is_none() && !alive(first)).await;
        // Boşta saati varsayılana döner: yük altında yeni süreç 600 ms içinde yeniden kapanıp denetimi yanıltmasın.
        *r.daemon.hands.test_idle_ms.lock().unwrap() = None;
        ok(&r, "pc.screenshot", json!({})).await;
        let second = pid_of(&r).expect("restarted by the request");
        assert_ne!(first, second);
        assert!(alive(second));
        r.stop().await;
    });
}

/// Expected before running (the crash policy): kill the idle process → the next request answers
/// `hands_crashed` and runs nothing; the request after it starts a new process (new pid) and
/// answers. A second kill inside 10 minutes → `hands_unstable` for the next request and the one
/// after it, with no process. After the clock passes 10 minutes the request starts a process
/// again. A new crash, a restart and a crash again → `hands_unstable`; `feature.disable hands`
/// then `feature.enable hands` clears it: the request runs.
#[test]
fn crash_is_reported_then_restarted_then_unstable() {
    run("cokme", |home| async move {
        let r = start(&home).await;
        on(&r);
        ok(&r, "pc.screenshot", json!({})).await;
        let p1 = pid_of(&r).unwrap();
        kill(p1);
        until("crash seen", 15, || pid_of(&r).is_none()).await;
        let e = err(&r, "pc.screenshot", json!({})).await;
        assert_eq!(e["code"], "hands_crashed", "{e}");
        assert_eq!(pid_of(&r), None, "the notice must not start a process");
        ok(&r, "pc.screenshot", json!({})).await;
        let p2 = pid_of(&r).unwrap();
        assert_ne!(p1, p2);
        kill(p2);
        until("second crash seen", 15, || pid_of(&r).is_none()).await;
        for _ in 0..2 {
            let e = err(&r, "pc.screenshot", json!({})).await;
            assert_eq!(e["code"], "hands_unstable", "{e}");
            assert_eq!(pid_of(&r), None, "an unstable hands program must not be started");
        }
        // 10 minutes later the window is over.
        r.daemon.hands.test_clock_ms.fetch_add(10 * 60_000 + 1000, Ordering::SeqCst);
        ok(&r, "pc.screenshot", json!({})).await;
        let p3 = pid_of(&r).unwrap();
        // Crash, notice, restart, crash again: unstable. Disable and enable clear it.
        kill(p3);
        until("crash 3 seen", 15, || pid_of(&r).is_none()).await;
        assert_eq!(err(&r, "pc.screenshot", json!({})).await["code"], "hands_crashed");
        ok(&r, "pc.screenshot", json!({})).await;
        let p4 = pid_of(&r).unwrap();
        kill(p4);
        until("crash 4 seen", 15, || pid_of(&r).is_none()).await;
        assert_eq!(err(&r, "pc.screenshot", json!({})).await["code"], "hands_unstable");
        ok(&r, "feature.disable", json!({ "name": "hands" })).await;
        ok(&r, "feature.enable", json!({ "name": "hands" })).await;
        ok(&r, "pc.screenshot", json!({})).await;
        assert!(pid_of(&r).is_some());
        r.stop().await;
    });
}

/// The stand-in for the hands program: PowerShell. Behaviour by what a request line contains.
/// `FAKE_TOOKOVER=1` makes it announce `hands.user_took_over` right after `hands.ready`;
/// `FAKE_LOG` is a file that gets every request line; a `pc.process.kill` request makes it write
/// `KAPANIS-NEDENI` to stderr and exit WITHOUT an answer (a crash in the middle of a request); a
/// `pc.batch` request is answered after 3 s; `pc.status` answers state `user`.
fn fake_hands(home: &Path) -> (PathBuf, Vec<String>) {
    let script = home.join("fake-hands.ps1");
    std::fs::write(
        &script,
        r#"$o = [Console]::Out
$o.WriteLine('{"event":"hands.ready","data":{"backend":"fake","pid":1}}')
if ($env:FAKE_TOOKOVER -eq '1') { $o.WriteLine('{"event":"hands.user_took_over","data":{"reason":"fake: mouse moved"}}') }
while ($true) {
  $l = [Console]::In.ReadLine()
  if ($l -eq $null) { break }
  if ($env:FAKE_LOG) { Add-Content -Path $env:FAKE_LOG -Value $l }
  $id = 0
  if ($l -match '"id":(\d+)') { $id = $Matches[1] }
  if ($l -match 'pc\.process\.kill') { [Console]::Error.WriteLine('KAPANIS-NEDENI'); exit 3 }
  if ($l -match 'pc\.batch') { Start-Sleep -Seconds 3 }
  if ($l -match 'pc\.status') { $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"state":"user"}}') }
  else { $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"echo":true}}') }
}
"#,
    )
    .unwrap();
    (PathBuf::from("powershell.exe"), vec!["-NoProfile".into(), "-NonInteractive".into(), "-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), script.display().to_string()])
}

fn use_fake(r: &Running, home: &Path, took_over: bool) -> PathBuf {
    *r.daemon.hands.test_command.lock().unwrap() = Some(fake_hands(home));
    let log = home.join("fake-requests.log");
    let mut env = r.daemon.hands.test_env.lock().unwrap();
    env.push(("FAKE_LOG".into(), log.display().to_string()));
    env.push(("FAKE_TOOKOVER".into(), if took_over { "1" } else { "0" }.into()));
    log
}

/// Expected before running: the process dies in the middle of a `pc.process.kill` request →
/// that request answers `hands_crashed` and its message carries `stderr_tail: KAPANIS-NEDENI`;
/// the writing action is NOT repeated: the request log of the stand-in holds the kill line
/// once even after the next request (which starts a new process and answers).
#[test]
fn crash_in_the_middle_of_a_request_answers_hands_crashed_and_does_not_repeat() {
    run("cokme-icinde", |home| async move {
        let r = start(&home).await;
        on(&r);
        let log = use_fake(&r, &home, false);
        let e = err(&r, "pc.process.kill", json!({ "pid": 4001 })).await;
        assert_eq!(e["code"], "hands_crashed", "{e}");
        assert!(e["message"].as_str().unwrap_or("").contains("stderr_tail: KAPANIS-NEDENI"), "{e}");
        until("process gone", 15, || pid_of(&r).is_none()).await;
        // A pending request got the answer, so no separate notice waits: the next call restarts.
        let v = ok(&r, "pc.screenshot", json!({})).await;
        assert_eq!(v["echo"], true, "{v}");
        let kills = std::fs::read_to_string(&log).unwrap().lines().filter(|l| l.contains("pc.process.kill")).count();
        assert_eq!(kills, 1, "the kill request was repeated");
        r.stop().await;
    });
}

/// Expected before running: `hands.user_took_over` from the process reaches the event stream
/// (with its `reason`); `hands.changed` says `running` with the pid when the process starts
/// and `stopped` when it ends. A `pc.click` by the agent session then shows `hands: "user"` on
/// that session's tree node (the process said the user took control).
#[test]
fn user_took_over_is_forwarded_and_marks_the_tree() {
    run("devralma", |home| async move {
        let r = start(&home).await;
        on(&r);
        use_fake(&r, &home, true);
        let mut rx = r.core.subscribe();
        let tid = ok(&r, "agent.launch", json!({ "program": "fake" })).await["terminal"]["id"].as_u64().unwrap();
        let v = post(&r, "pc.click", json!({ "x": 5, "y": 6 }), &format!("agent:{tid}")).await;
        assert_eq!(v["ok"], true, "{v}");
        let pid = pid_of(&r).unwrap();
        let (mut took, mut running) = (None, false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while took.is_none() || !running {
            assert!(Instant::now() < deadline, "events missing: took_over {took:?}, running {running}");
            if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
                match ev.kind.as_str() {
                    "hands.user_took_over" => took = Some(ev.data["reason"].as_str().unwrap_or("").to_string()),
                    "hands.changed" if ev.data["state"] == "running" => {
                        assert_eq!(ev.data["pid"].as_u64(), Some(pid as u64), "{ev:?}");
                        running = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(took.unwrap().contains("fake: mouse moved"));
        let node = tree_node(&r, tid).await;
        assert_eq!(node["hands"], "user", "{node}");
        // The process ends: `stopped` with the same pid.
        kill(pid);
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(Instant::now() < deadline, "no hands.changed stopped");
            if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
                if ev.kind == "hands.changed" && ev.data["state"] == "stopped" {
                    assert_eq!(ev.data["pid"].as_u64(), Some(pid as u64), "{ev:?}");
                    break;
                }
            }
        }
        r.stop().await;
    });
}

async fn tree_node(r: &Running, tid: u64) -> Value {
    let t = ok(r, "tree.show", json!({})).await;
    let mut all = vec![];
    fn walk(v: &Value, out: &mut Vec<Value>) {
        match v {
            Value::Object(m) => {
                if m.get("kind").is_some() && m.get("terminal_id").is_some() {
                    out.push(v.clone());
                }
                m.values().for_each(|x| walk(x, out));
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    walk(&t, &mut all);
    all.into_iter().find(|n| n["terminal_id"].as_u64() == Some(tid) && n["kind"] != "advisor").unwrap_or_else(|| panic!("terminal {tid} not in the tree: {t}"))
}

/// Expected before running (tree mark): an agent session that called a writing `pc.*` command
/// has `hands: "using"` on its node; a second session that did not has NO `hands` key; 21 s
/// later (test clock) the key is gone; while a `pc.batch` of that session is still running (the
/// stand-in answers it after 3 s) the mark is back even though the clock is 40 s on; with the
/// feature off the key is gone for everyone.
#[test]
fn tree_node_shows_hands_using_for_20_seconds_and_during_a_batch() {
    run("agac", |home| async move {
        let r = start(&home).await;
        on(&r);
        use_fake(&r, &home, false);
        let a = ok(&r, "agent.launch", json!({ "program": "fake" })).await["terminal"]["id"].as_u64().unwrap();
        let b = ok(&r, "agent.launch", json!({ "program": "fake" })).await["terminal"]["id"].as_u64().unwrap();
        assert!(tree_node(&r, a).await.get("hands").is_none());
        let v = post(&r, "pc.click", json!({ "x": 1, "y": 1 }), &format!("agent:{a}")).await;
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(tree_node(&r, a).await["hands"], "using");
        assert!(tree_node(&r, b).await.get("hands").is_none(), "the other session never used the hands");
        r.daemon.hands.test_clock_ms.fetch_add(21_000, Ordering::SeqCst);
        assert!(tree_node(&r, a).await.get("hands").is_none(), "the mark must end after 20 s");
        // A batch in progress: the mark holds while it runs, however late the clock is.
        r.daemon.hands.test_clock_ms.fetch_add(40_000, Ordering::SeqCst);
        let pending = {
            let (port, token, actor) = (r.port, r.token.clone(), format!("agent:{a}"));
            tokio::task::spawn_blocking(move || {
                let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
                let mut resp = agent
                    .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                    .header("Authorization", &format!("Bearer {token}"))
                    .send_json(json!({ "id": "pc.batch", "params": { "actions": [{ "cmd": "pc.click", "params": { "x": 1, "y": 1 } }] }, "actor": actor }))
                    .unwrap();
                serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
            })
        };
        // The batch call itself refreshes the write time, so look at the clock-independent part:
        // move the clock again after the call has started, then read while it still runs.
        tokio::time::sleep(Duration::from_millis(800)).await;
        r.daemon.hands.test_clock_ms.fetch_add(60_000, Ordering::SeqCst);
        assert_eq!(tree_node(&r, a).await["hands"], "using", "a running batch keeps the mark");
        let v = pending.await.unwrap();
        assert_eq!(v["ok"], true, "{v}");
        assert!(tree_node(&r, a).await.get("hands").is_none(), "the batch is over and the clock is far on");
        // Feature off: no key, for a session that just used the hands.
        r.daemon.hands.test_clock_ms.store(0, Ordering::SeqCst);
        post(&r, "pc.click", json!({ "x": 1, "y": 1 }), &format!("agent:{a}")).await;
        assert_eq!(tree_node(&r, a).await["hands"], "using");
        ok(&r, "feature.disable", json!({ "name": "hands" })).await;
        assert!(tree_node(&r, a).await.get("hands").is_none());
        r.stop().await;
    });
}

/// Expected before running: with quiet mode on and this test program in `agents.quiet_programs`
/// the request answers `quiet_mode` and starts no process; without quiet mode it runs.
#[test]
fn quiet_mode_refuses_the_request() {
    run("sessiz", |home| async move {
        let r = start(&home).await;
        on(&r);
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
        set(&r, "quiet.enabled", json!(true));
        set(&r, "agents.quiet_programs", json!(me));
        let e = err(&r, "pc.screenshot", json!({})).await;
        assert_eq!(e["code"], "quiet_mode", "{e}");
        assert_eq!(pid_of(&r), None);
        set(&r, "quiet.enabled", json!(false));
        ok(&r, "pc.screenshot", json!({})).await;
        assert!(pid_of(&r).is_some());
        r.stop().await;
    });
}

/// Expected before running: `feature.disable hands` closes the process (its pid is gone) and the
/// commands answer `feature_off`; the same through `settings.set hands.enabled false`.
#[test]
fn turning_the_feature_off_closes_the_process() {
    run("kapat", |home| async move {
        let r = start(&home).await;
        on(&r);
        ok(&r, "pc.screenshot", json!({})).await;
        let p1 = pid_of(&r).unwrap();
        ok(&r, "feature.disable", json!({ "name": "hands" })).await;
        assert!(!alive(p1), "feature.disable left process {p1}");
        assert_eq!(pid_of(&r), None);
        assert_eq!(err(&r, "pc.screenshot", json!({})).await["code"], "feature_off");
        on(&r);
        ok(&r, "pc.screenshot", json!({})).await;
        let p2 = pid_of(&r).unwrap();
        assert_ne!(p1, p2);
        ok(&r, "settings.set", json!({ "key": "hands.enabled", "value": false })).await;
        until("process closed by the switch", 15, || !alive(p2)).await;
        r.stop().await;
    });
}

/// Expected before running: `pc.status` and `pc.release` (when the registry has them) never
/// start the process: with no process they answer `running: false` and the hub has no pid.
#[test]
fn status_and_release_do_not_start_the_process() {
    run("durum", |home| async move {
        let r = start(&home).await;
        on(&r);
        for id in ["pc.status", "pc.release"] {
            if !has_command(&r, id) {
                eprintln!("{id} is not in the registry yet: skipped");
                continue;
            }
            let v = ok(&r, id, json!({})).await;
            assert_eq!(v["running"], false, "{id}: {v}");
            assert_eq!(pid_of(&r), None, "{id} started the process");
        }
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// Control level, end to end (agent call, mock back end)
// ---------------------------------------------------------------------------------------------

async fn agent_call(r: &Running, tid: u64, id: &str, params: Value) -> tokio::task::JoinHandle<Value> {
    let (port, token, id, actor) = (r.port, r.token.clone(), id.to_string(), format!("agent:{tid}"));
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
        let mut resp = agent
            .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": actor }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
    })
}

async fn cards(r: &Running) -> Vec<Value> {
    ok(r, "approval.list", json!({})).await["approvals"].as_array().cloned().unwrap_or_default()
}

/// One agent call; `asks` says whether a card must fall. Returns (card count seen, answer). A
/// card is answered with `approve`.
async fn call_with(r: &Running, tid: u64, id: &str, params: Value, asks: bool, approve: bool) -> (usize, Value) {
    let pending = agent_call(r, tid, id, params.clone()).await;
    let mut seen = 0;
    if asks {
        let deadline = Instant::now() + Duration::from_secs(20);
        let list = loop {
            let l = cards(r).await;
            if !l.is_empty() {
                break l;
            }
            assert!(Instant::now() < deadline, "{id} {params}: no card fell");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        seen = list.len();
        // A second card must not follow (batch: one card).
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(cards(r).await.len(), 1, "{id} {params}: more than one card");
        ok(r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": approve })).await;
    }
    let ans = pending.await.unwrap();
    assert!(cards(r).await.is_empty(), "{id} {params}: a card is left over");
    (seen, ans)
}

/// Expected before running (levels × actions for an agent call; A = one approval card):
///
/// | level   | pc.screenshot (reads) | pc.click (writes) | pc.process.kill (critical) | pc.batch[click, click] |
/// |---------|-----------------------|-------------------|----------------------------|------------------------|
/// | program | -                     | -                 | A                          | -                      |
/// | sorar   | -                     | A                 | A                          | A (one card)           |
/// | kritik  | -                     | -                 | A                          | -                      |
/// | tam     | -                     | -                 | -                          | -                      |
///
/// An approved kill leaves a `kill 4001` line in the mock log, a refused one leaves none;
/// totals at the end: approved kills at program, sorar, kritik = 3 lines; at tam no card and
/// one more line = 4; the refused one at sorar adds none.
#[test]
fn control_levels_end_to_end_with_the_mock_back_end() {
    run("seviye", |home| async move {
        let r = start(&home).await;
        on(&r);
        let tid = ok(&r, "agent.launch", json!({ "program": "fake" })).await["terminal"]["id"].as_u64().unwrap();
        let kills = |home: &Path| log_lines(home).iter().filter(|l| *l == "kill 4001").count();
        let table: [(&str, bool, bool, bool); 4] = [
            // level, click asks, kill asks, batch asks
            ("program", false, true, false),
            ("sorar", true, true, true),
            ("kritik", false, true, false),
            ("tam", false, false, false),
        ];
        let mut want_kills = 0;
        for (level, click, kill_asks, batch) in table {
            ok(&r, "control.level.set", json!({ "level": level, "scope": "global" })).await;
            let (n, v) = call_with(&r, tid, "pc.screenshot", json!({}), false, true).await;
            assert_eq!((n, v["ok"].clone()), (0, json!(true)), "{level} screenshot: {v}");
            let (n, v) = call_with(&r, tid, "pc.click", json!({ "x": 10, "y": 20 }), click, true).await;
            assert_eq!((n > 0, v["ok"].clone()), (click, json!(true)), "{level} click: {v}");
            let (n, v) = call_with(&r, tid, "pc.process.kill", json!({ "pid": 4001 }), kill_asks, true).await;
            assert_eq!((n > 0, v["ok"].clone()), (kill_asks, json!(true)), "{level} kill: {v}");
            want_kills += 1;
            assert_eq!(kills(&home), want_kills, "{level}: the approved kill must leave one more `kill 4001` line");
            let (n, v) = call_with(&r, tid, "pc.batch", json!({ "actions": [{ "cmd": "pc.click", "params": { "x": 1, "y": 1 } }, { "cmd": "pc.click", "params": { "x": 2, "y": 2 } }] }), batch, true).await;
            assert_eq!((n > 0, v["ok"].clone()), (batch, json!(true)), "{level} batch: {v}");
            assert_eq!(v["result"]["completed"], 2, "{level} batch: {v}");
        }
        // Refused: the kill does not run.
        ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "global" })).await;
        let (n, v) = call_with(&r, tid, "pc.process.kill", json!({ "pid": 4001 }), true, false).await;
        assert_eq!((n > 0, v["ok"].clone()), (true, json!(false)), "{v}");
        assert_eq!(kills(&home), want_kills, "a refused kill reached the mock back end");
        r.stop().await;
    });
}
