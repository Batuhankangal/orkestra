//! INT-007 (MIMARI §5a): the control level through the real core, the real `orkestra tool-check`
//! hook binary inside stand-in agent terminals (cmd.exe), the launch flags and `agent.relaunch`.
//! Only 127.0.0.1; each test in its own temporary data folder. Expected values are written
//! before each run.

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

/// `kab`: a stand-in with the full launch table (the flag is `--perm`); `fake`: a stand-in with
/// no permission flag known (the level then holds only for the tool check and Orkestra commands).
fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fake.toml"), "name = \"fake\"\ntitle = \"Fake agent\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo agent-ok\"]\n").unwrap();
    std::fs::write(
        dir.join("kab.toml"),
        "name = \"kab\"\ntitle = \"Kab stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo agent-ok\"]\nsession_id_arg = \"--session-id\"\nresume_arg = \"--resume\"\nchild_hooks_arg = \"--settings\"\n\n[launch]\npermission_flag_names = [\"--perm\"]\ntool_matcher = \"*\"\nshell_tools = [\"Bash\"]\nfile_write_tools = [\"Write\", \"Edit\"]\n\n[launch.permission_args]\nsorar = [\"--perm\", \"ask\"]\nkritik = [\"--perm\", \"free\"]\ntam = [\"--perm\", \"free\"]\n",
    )
    .unwrap();
    dir
}

async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    for f in &r.core.features.features {
        if f.name != "remote" && f.name != "telegram" && f.name != "autostart" {
            r.core.write_setting_as(&f.switch, "", Some(&json!(true)), "user:cli", None).unwrap();
        }
    }
    std::fs::write(home.join("daemon.json"), json!({ "port": r.port, "pid": std::process::id() }).to_string()).unwrap();
    r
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

async fn err(r: &Running, id: &str, params: Value) -> Value {
    let v = post(r, id, params.clone(), "user:cli").await;
    assert_eq!(v["ok"], false, "{id} {params} should fail: {v}");
    v["error"].clone()
}

async fn wait_screen(r: &Running, tid: u64, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let v = ok(r, "terminal.read", json!({ "terminal_id": tid, "lines": 100 })).await;
        if v["text"].as_str().unwrap_or("").contains(needle) {
            return;
        }
        assert!(Instant::now() < deadline, "terminal {tid} never showed {needle:?}: {v}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn wait_approvals(r: &Running, n: usize) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let l = ok(r, "approval.list", json!({})).await;
        let list = l["approvals"].as_array().cloned().unwrap_or_default();
        if list.len() == n {
            return list;
        }
        assert!(Instant::now() < deadline, "approval.list never had {n} entries: {l}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn no_approval_for(r: &Running, ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
    let l = ok(r, "approval.list", json!({})).await;
    assert_eq!(l["approvals"].as_array().map(Vec::len), Some(0), "an approval appeared: {l}");
}

async fn close_all(r: &Running) {
    let l = ok(r, "terminal.list", json!({})).await;
    for t in l["terminals"].as_array().cloned().unwrap_or_default() {
        let _ = post(r, "terminal.close", json!({ "terminal_id": t["id"], "confirm": true }), "user:cli").await;
    }
}

fn cli_exe() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let exe = root.join("target/debug/orkestra.exe");
    assert!(exe.is_file(), "build the command line first: cargo build -p orkestra-cli ({})", exe.display());
    let built = std::fs::metadata(&exe).unwrap().modified().unwrap();
    let src = std::fs::metadata(root.join("crates/orkestra-cli/src/main.rs")).unwrap().modified().unwrap();
    assert!(built >= src, "target/debug/orkestra.exe is older than its source: cargo build -p orkestra-cli");
    exe
}

async fn hook(r: &Running, home: &Path, tid: u64, tag: &str, input: &Value) -> PathBuf {
    let inp = home.join(format!("hook-{tag}.json"));
    std::fs::write(&inp, input.to_string()).unwrap();
    let out = home.join(format!("hook-{tag}.out"));
    let fin = home.join(format!("hook-{tag}.fin"));
    let line = format!("\"{}\" tool-check < \"{}\" > \"{}\" & echo bitti> \"{}\"\r", cli_exe().display(), inp.display(), out.display(), fin.display());
    prompt::wait_prompt(r, tid).await;
    ok(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    out
}

async fn hook_output(out: &Path) -> String {
    let fin = out.with_extension("fin");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !fin.is_file() {
        assert!(Instant::now() < deadline, "tool-check never finished ({})", out.display());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    std::fs::read_to_string(out).unwrap_or_default()
}

fn shell_call(tool: &str, command: &str, cwd: &Path) -> Value {
    json!({ "session_id": "s", "hook_event_name": "PreToolUse", "cwd": cwd.display().to_string(), "tool_name": tool, "tool_input": { "command": command } })
}

async fn launch(r: &Running, program: &str, extra: Value) -> Value {
    let mut p = json!({ "program": program });
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        p[k] = v;
    }
    ok(r, "agent.launch", p).await
}

fn args_of(a: &Value) -> Vec<String> {
    a["args"].as_array().unwrap_or(&vec![]).iter().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

fn has_pair(args: &[String], a: &str, b: &str) -> bool {
    args.windows(2).any(|w| w[0] == a && w[1] == b)
}

// ---------------------------------------------------------------------------------------------

/// Expected before running: default `program`; global set → `global`; session set on an agent
/// terminal wins (`session`); a plain terminal and an unknown level are refused; the old
/// names are no setting value any more.
#[test]
fn level_scopes_and_refusals() {
    with_home("kontrol-kapsam", |home| async move {
        let r = start(&home).await;
        let g = ok(&r, "control.level.get", json!({})).await;
        assert_eq!((g["level"].clone(), g["source"].clone()), (json!("program"), json!("default")), "{g}");
        assert_eq!(g["levels"].as_array().map(Vec::len), Some(4), "{g}");
        ok(&r, "control.level.set", json!({ "level": "kritik", "scope": "global" })).await;
        let g = ok(&r, "control.level.get", json!({})).await;
        assert_eq!((g["level"].clone(), g["source"].clone()), (json!("kritik"), json!("global")), "{g}");
        let a = launch(&r, "fake", json!({})).await;
        let tid = a["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, tid, "agent-ok").await;
        ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "session", "terminal_id": tid })).await;
        let s = ok(&r, "control.level.get", json!({ "terminal_id": tid })).await;
        assert_eq!((s["level"].clone(), s["source"].clone(), s["session"].clone(), s["global"].clone()), (json!("sorar"), json!("session"), json!("sorar"), json!("kritik")), "{s}");
        // Another session still sees the global value.
        let a2 = launch(&r, "fake", json!({})).await;
        let tid2 = a2["terminal"]["id"].as_u64().unwrap();
        assert_eq!(ok(&r, "control.level.get", json!({ "terminal_id": tid2 })).await["level"], "kritik");
        // Refusals.
        let plain = ok(&r, "terminal.open", json!({})).await["terminal"]["id"].as_u64().unwrap();
        assert_eq!(err(&r, "control.level.set", json!({ "level": "tam", "scope": "session", "terminal_id": plain })).await["code"], "bad_params");
        assert_eq!(err(&r, "control.level.set", json!({ "level": "otomatik", "scope": "global" })).await["code"], "bad_params");
        assert_eq!(err(&r, "settings.set", json!({ "key": "permissions.mode", "value": "denetimli" })).await["code"], "bad_params");
        assert_eq!(err(&r, "control.level.set", json!({ "level": "tam", "scope": "project" })).await["code"], "bad_params");
        // settings.set is the second door to the same value.
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "tam" })).await;
        assert_eq!(ok(&r, "control.level.get", json!({})).await["level"], "tam");
        close_all(&r).await;
        r.stop().await;
    });
}

/// Expected before running: program → no `--perm`; sorar → `--perm ask`; kritik and tam →
/// `--perm free`; the addition is listed as kind `permission`; the user's own `--perm` wins
/// (no Orkestra flag, `user_permission_flag` true); `plain` adds nothing; a program with no
/// flag known adds nothing at any level.
#[test]
fn launch_flags_follow_the_level() {
    with_home("kontrol-acilis", |home| async move {
        let r = start(&home).await;
        let want = [("program", None), ("sorar", Some("ask")), ("kritik", Some("free")), ("tam", Some("free"))];
        for (level, flag) in want {
            ok(&r, "control.level.set", json!({ "level": level, "scope": "global" })).await;
            let a = launch(&r, "kab", json!({})).await;
            let args = args_of(&a);
            match flag {
                None => {
                    assert!(!args.contains(&"--perm".to_string()), "{level}: {args:?}");
                    assert!(!a["launch_additions"].as_array().unwrap().iter().any(|x| x["kind"] == "permission"), "{a}");
                }
                Some(v) => {
                    assert!(has_pair(&args, "--perm", v), "{level}: {args:?}");
                    let add = a["launch_additions"].as_array().unwrap().iter().find(|x| x["kind"] == "permission").cloned();
                    let add = add.unwrap_or_else(|| panic!("{level}: no permission addition in {a}"));
                    assert!(add["off"].as_str().is_some_and(|s| !s.is_empty()), "{add}");
                }
            }
            assert_eq!(a["control_level"], level, "{a}");
            close_all(&r).await;
        }
        // The user's own flag wins.
        ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "global" })).await;
        let a = launch(&r, "kab", json!({ "extra_args": ["--perm", "mine"] })).await;
        let args = args_of(&a);
        assert!(has_pair(&args, "--perm", "mine") && !has_pair(&args, "--perm", "ask"), "{args:?}");
        assert_eq!(a["user_permission_flag"], true, "{a}");
        close_all(&r).await;
        // plain: nothing.
        let a = launch(&r, "kab", json!({ "plain": true })).await;
        assert!(!args_of(&a).contains(&"--perm".to_string()), "{a}");
        close_all(&r).await;
        // No flag known: nothing at any level.
        let a = launch(&r, "fake", json!({})).await;
        assert!(!a["launch_additions"].as_array().unwrap().iter().any(|x| x["kind"] == "permission"), "{a}");
        close_all(&r).await;
        r.stop().await;
    });
}

/// Expected before running: `relaunch_needed` false at first; after sorar → kritik it is true
/// (class asks → free); `agent.relaunch` keeps the terminal id, resumes (`--resume`) and takes
/// the new flag; kritik → tam needs no reopening (same class).
#[test]
fn relaunch_resumes_with_the_new_level() {
    with_home("kontrol-yeniden", |home| async move {
        let r = start(&home).await;
        ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "global" })).await;
        let a = launch(&r, "kab", json!({})).await;
        let tid = a["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, tid, "agent-ok").await;
        assert_eq!(ok(&r, "control.level.get", json!({ "terminal_id": tid })).await["relaunch_needed"], false);
        ok(&r, "control.level.set", json!({ "level": "kritik", "scope": "session", "terminal_id": tid })).await;
        let g = ok(&r, "control.level.get", json!({ "terminal_id": tid })).await;
        assert_eq!((g["relaunch_needed"].clone(), g["launched_level"].clone()), (json!(true), json!("sorar")), "{g}");
        let t = ok(&r, "terminal.list", json!({})).await;
        let row = t["terminals"].as_array().unwrap().iter().find(|x| x["id"].as_u64() == Some(tid)).cloned().unwrap();
        assert_eq!(row["relaunch_needed"], true, "{row}");
        let re = ok(&r, "agent.relaunch", json!({ "terminal_id": tid, "confirm": true })).await;
        assert_eq!((re["terminal_id"].clone(), re["level"].clone(), re["was"].clone()), (json!(tid), json!("kritik"), json!("sorar")), "{re}");
        let args = args_of(&re["launch"]);
        assert!(args.contains(&"--resume".to_string()) && has_pair(&args, "--perm", "free"), "{args:?}");
        wait_screen(&r, tid, "agent-ok").await;
        let g = ok(&r, "control.level.get", json!({ "terminal_id": tid })).await;
        assert_eq!((g["relaunch_needed"].clone(), g["level"].clone()), (json!(false), json!("kritik")), "{g}");
        ok(&r, "control.level.set", json!({ "level": "tam", "scope": "session", "terminal_id": tid })).await;
        assert_eq!(ok(&r, "control.level.get", json!({ "terminal_id": tid })).await["relaunch_needed"], false, "kritik ↔ tam needs no reopening");
        close_all(&r).await;
        r.stop().await;
    });
}

/// INT-007 15a. Expected before running: two running `kab` sessions launched under `sorar`;
/// global sorar → kritik: `relaunch_needed` = 2 and `relaunch_sessions` = both terminal ids
/// (ascending), `relaunch_command` = agent.relaunch; a single-session write for the first one
/// (session scope, tam) counts only that one; a session launched under kritik: kritik → tam
/// and tam → kritik count 0 (empty list, command null), kritik → sorar counts 1; a plain
/// terminal and a `fake` session (no permission flag in its definition: reopening changes
/// nothing) are never listed.
#[test]
fn level_set_counts_the_sessions_to_reopen() {
    with_home("kontrol-yenidenacilacak", |home| async move {
        let r = start(&home).await;
        ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "global" })).await;
        let a = launch(&r, "kab", json!({})).await["terminal"]["id"].as_u64().unwrap();
        let b = launch(&r, "kab", json!({})).await["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, a, "agent-ok").await;
        wait_screen(&r, b, "agent-ok").await;
        let _plain = ok(&r, "terminal.open", json!({})).await["terminal"]["id"].as_u64().unwrap();
        // A program with no permission flag known (`fake`) gains nothing from a reopening: never listed.
        let f = launch(&r, "fake", json!({})).await["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, f, "agent-ok").await;
        let (lo, hi) = (a.min(b), a.max(b));
        let s = ok(&r, "control.level.set", json!({ "level": "kritik", "scope": "global" })).await;
        assert_eq!((s["relaunch_needed"].clone(), s["relaunch_sessions"].clone(), s["relaunch_command"].clone()), (json!(2), json!([lo, hi]), json!("agent.relaunch")), "{s}");
        // One session only: the session scope counts that session, not the other.
        ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "global" })).await;
        let s = ok(&r, "control.level.set", json!({ "level": "tam", "scope": "session", "terminal_id": a })).await;
        assert_eq!((s["relaunch_needed"].clone(), s["relaunch_sessions"].clone()), (json!(1), json!([a])), "{s}");
        // Same class both ways: nothing to reopen. Sessions launched under kritik.
        close_all(&r).await;
        ok(&r, "control.level.set", json!({ "level": "kritik", "scope": "global" })).await;
        let c = launch(&r, "kab", json!({})).await["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, c, "agent-ok").await;
        for level in ["tam", "kritik"] {
            let s = ok(&r, "control.level.set", json!({ "level": level, "scope": "global" })).await;
            assert_eq!((s["relaunch_needed"].clone(), s["relaunch_sessions"].clone(), s["relaunch_command"].clone()), (json!(0), json!([]), Value::Null), "{level}: {s}");
        }
        let s = ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "global" })).await;
        assert_eq!((s["relaunch_needed"].clone(), s["relaunch_sessions"].clone()), (json!(1), json!([c])), "{s}");
        close_all(&r).await;
        r.stop().await;
    });
}

/// The hook binary at each level. Expected before running:
/// - kritik: `ls -la` nothing printed, no card; `git push origin main` → card with the full
///   command, rule `yayin.git-push`, category `yayin`; refusal → deny printed; approval →
///   nothing printed; asked again each time; `bash -c "git push"` asked too; a Write into
///   System32 asked; a connector tool `mcp__x__send_message` asked; `mcp__x__list_items` not.
/// - the switch kritik → tam on the running terminal: the same push is not asked.
/// - program: not asked. Category off (`permissions.critical.yayin=false`): not asked.
/// - user rule `shell: deploy-me`: asked.
#[test]
fn tool_check_follows_the_level() {
    with_home("kontrol-kanca", |home| async move {
        let r = start(&home).await;
        ok(&r, "control.level.set", json!({ "level": "kritik", "scope": "global" })).await;
        let a = launch(&r, "kab", json!({})).await;
        let tid = a["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, tid, "agent-ok").await;

        let out = hook(&r, &home, tid, "ls", &shell_call("Bash", "ls -la", &home)).await;
        assert_eq!(hook_output(&out).await.trim(), "");
        no_approval_for(&r, 300).await;

        let out = hook(&r, &home, tid, "push1", &shell_call("Bash", "git push origin main", &home)).await;
        let cards = wait_approvals(&r, 1).await;
        let p = &cards[0]["params"];
        assert_eq!(cards[0]["command_id"], "agent.tool.check", "{cards:?}");
        assert_eq!((p["command"].clone(), p["rule"].clone(), p["category"].clone()), (json!("git push origin main"), json!("yayin.git-push"), json!("yayin")), "{p}");
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": false })).await;
        let printed = hook_output(&out).await;
        let v: Value = serde_json::from_str(printed.trim()).unwrap_or_else(|e| panic!("deny JSON expected, got {printed:?}: {e}"));
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny", "{v}");

        // Approval: nothing printed; and asked again the next time (not remembered).
        let out = hook(&r, &home, tid, "push2", &shell_call("Bash", "git push origin main", &home)).await;
        let cards = wait_approvals(&r, 1).await;
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": true })).await;
        assert_eq!(hook_output(&out).await.trim(), "");
        let out = hook(&r, &home, tid, "push3", &shell_call("Bash", "git push origin main", &home)).await;
        let cards = wait_approvals(&r, 1).await;
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": false })).await;
        assert!(hook_output(&out).await.contains("\"deny\""));

        // Nested call, file tool, connector tool.
        for (tag, input) in [
            ("nested", shell_call("Bash", "bash -c \"git push origin main\"", &home)),
            ("file", json!({ "session_id": "s", "hook_event_name": "PreToolUse", "cwd": home.display().to_string(), "tool_name": "Write", "tool_input": { "file_path": "C:/Windows/System32/drivers/etc/hosts", "content": "x" } })),
            ("mcp", json!({ "session_id": "s", "hook_event_name": "PreToolUse", "cwd": home.display().to_string(), "tool_name": "mcp__x__send_message", "tool_input": {} })),
        ] {
            let out = hook(&r, &home, tid, tag, &input).await;
            let cards = wait_approvals(&r, 1).await;
            assert!(cards[0]["params"]["rule"].as_str().is_some_and(|s| !s.is_empty()), "{tag}: {cards:?}");
            ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": false })).await;
            assert!(hook_output(&out).await.contains("\"deny\""), "{tag}");
        }
        let out = hook(&r, &home, tid, "mcpread", &json!({ "session_id": "s", "hook_event_name": "PreToolUse", "cwd": home.display().to_string(), "tool_name": "mcp__x__list_items", "tool_input": {} })).await;
        assert_eq!(hook_output(&out).await.trim(), "");
        no_approval_for(&r, 300).await;

        // User rule and category off.
        ok(&r, "settings.set", json!({ "key": "permissions.critical.extra", "value": "shell: deploy-me" })).await;
        let out = hook(&r, &home, tid, "extra", &shell_call("Bash", "deploy-me --now", &home)).await;
        let cards = wait_approvals(&r, 1).await;
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": false })).await;
        assert!(hook_output(&out).await.contains("\"deny\""));
        ok(&r, "settings.set", json!({ "key": "permissions.critical.yayin", "value": false })).await;
        let out = hook(&r, &home, tid, "yayinoff", &shell_call("Bash", "git push origin main", &home)).await;
        assert_eq!(hook_output(&out).await.trim(), "");
        no_approval_for(&r, 300).await;
        ok(&r, "settings.set", json!({ "key": "permissions.critical.yayin", "value": true })).await;

        // Live switch on the running terminal: tam asks nothing; program asks nothing.
        for (level, tag) in [("tam", "tam"), ("program", "program")] {
            ok(&r, "control.level.set", json!({ "level": level, "scope": "session", "terminal_id": tid })).await;
            let out = hook(&r, &home, tid, tag, &shell_call("Bash", "git push origin main", &home)).await;
            assert_eq!(hook_output(&out).await.trim(), "", "{level}");
            no_approval_for(&r, 300).await;
        }
        close_all(&r).await;
        r.stop().await;
    });
}

/// INT-008 küçük kusur (a). Expected before running (kritik, one `kab` session): the tool check of Orkestra's own MCP tools
/// (`mcp__orkestra__browser_cookies_delete`, `..._pc_clipboard_clear`, `..._ask_user`, `..._task_clear`) answers `none` and no card falls
/// (before the fix the generic connector rule `gonderim.baglanti-sil` held them); controls that must still ask: a Drive connector
/// `trash_file`, and the look-alikes `mcp__orkestrax__browser_cookies_delete` and `mcp__other__browser_cookies_delete`
/// (rule `gonderim.baglanti-sil`, category `gonderim`, answer deny after a refusal).
#[test]
fn own_mcp_tools_are_not_connector_tools_in_the_tool_check() {
    with_home("kontrol-kendi-arac", |home| async move {
        let r = start(&home).await;
        ok(&r, "control.level.set", json!({ "level": "kritik", "scope": "global" })).await;
        let tid = launch(&r, "kab", json!({})).await["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, tid, "agent-ok").await;
        let actor = format!("agent:{tid}");
        for tool in ["mcp__orkestra__browser_cookies_delete", "mcp__orkestra__pc_clipboard_clear", "mcp__orkestra__ask_user", "mcp__orkestra__task_clear"] {
            let v = post(&r, "agent.tool.check", json!({ "tool": tool }), &actor).await;
            assert_eq!((v["ok"].clone(), v["result"]["decision"].clone()), (json!(true), json!("none")), "{tool}: {v}");
        }
        no_approval_for(&r, 300).await;
        for tool in ["mcp__claude_ai_Google_Drive__trash_file", "mcp__orkestrax__browser_cookies_delete", "mcp__other__browser_cookies_delete"] {
            let (r2, a2, t2) = (&r, actor.clone(), tool.to_string());
            let check = tokio::spawn({
                let (port, token) = (r2.port, r2.token.clone());
                async move {
                    tokio::task::spawn_blocking(move || {
                        let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                            .header("Authorization", &format!("Bearer {token}"))
                            .send_json(json!({ "id": "agent.tool.check", "params": { "tool": t2 }, "actor": a2 }))
                            .unwrap();
                        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
                    })
                    .await
                    .unwrap()
                }
            });
            let cards = wait_approvals(&r, 1).await;
            assert_eq!((cards[0]["params"]["rule"].clone(), cards[0]["params"]["category"].clone()), (json!("gonderim.baglanti-sil"), json!("gonderim")), "{tool}: {cards:?}");
            ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": false })).await;
            let v = check.await.unwrap();
            assert_eq!(v["result"]["decision"], "deny", "{tool}: {v}");
        }
        close_all(&r).await;
        r.stop().await;
    });
}

/// INT-008 küçük kusur (kontrol seviyesi kusur 3). Expected before running: the hook file Orkestra writes for a program with a tool
/// matcher has a `statusMessage` on the PreToolUse tool-check hook (the program shows it while the hook waits: one line saying a
/// critical call waits in Orkestra's panel), and the other hooks (Stop, SubagentStart, SubagentStop) have none.
#[test]
fn tool_check_hook_tells_the_program_to_show_a_waiting_line() {
    with_home("kontrol-ipucu", |home| async move {
        let r = start(&home).await;
        let v: Value = serde_json::from_str(&std::fs::read_to_string(home.join("hooks-orkestra.json")).unwrap()).unwrap();
        let tool = &v["hooks"]["PreToolUse"][0]["hooks"][0];
        let msg = tool["statusMessage"].as_str().unwrap_or("");
        assert!(msg.contains("Orkestra") && msg.contains("onay"), "{v}");
        assert!(tool["command"].as_str().unwrap().ends_with("tool-check"), "{v}");
        for other in ["Stop", "SubagentStart", "SubagentStop"] {
            assert!(v["hooks"][other][0]["hooks"][0].get("statusMessage").is_none(), "{other} must not carry the waiting line: {v}");
        }
        r.stop().await;
    });
}

/// Orkestra's own commands by level. Expected before running: program → a write passes, an
/// irreversible command by an agent asks; sorar → an agent's write asks, the user's does not;
/// kritik → an agent's write passes; tam → nothing asks the agent but `agent_always_asks`.
/// An agent loosening the level asks at every level; the user changes it unasked.
#[test]
fn orkestra_commands_and_loosening() {
    with_home("kontrol-komut", |home| async move {
        let r = start(&home).await;
        let a = launch(&r, "fake", json!({})).await;
        let tid = a["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, tid, "agent-ok").await;
        let actor = format!("agent:{tid}");
        // sorar: an agent's settings write waits for the user.
        ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "global" })).await;
        let (port, token, a2) = (r.port, r.token.clone(), actor.clone());
        let pending = tokio::task::spawn_blocking(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(30))).build().into();
            let mut resp = agent
                .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                .header("Authorization", &format!("Bearer {token}"))
                .send_json(json!({ "id": "settings.set", "params": { "key": "ui.theme", "value": "dark" }, "actor": a2 }))
                .unwrap();
            serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
        });
        let cards = wait_approvals(&r, 1).await;
        assert_eq!(cards[0]["command_id"], "settings.set", "{cards:?}");
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": true })).await;
        let v = pending.await.unwrap();
        assert_eq!(v["ok"], true, "{v}");
        // kritik: the same write passes without a card.
        ok(&r, "control.level.set", json!({ "level": "kritik", "scope": "global" })).await;
        let v = post(&r, "settings.set", json!({ "key": "ui.theme", "value": "light" }), &actor).await;
        assert_eq!(v["ok"], true, "{v}");
        no_approval_for(&r, 200).await;
        // Loosening by the agent asks, even at kritik: kritik → tam.
        let (port, token, a2) = (r.port, r.token.clone(), actor.clone());
        let pending = tokio::task::spawn_blocking(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(30))).build().into();
            let mut resp = agent
                .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                .header("Authorization", &format!("Bearer {token}"))
                .send_json(json!({ "id": "control.level.set", "params": { "level": "tam", "scope": "global" }, "actor": a2 }))
                .unwrap();
            serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
        });
        let cards = wait_approvals(&r, 1).await;
        assert_eq!(cards[0]["command_id"], "control.level.set", "{cards:?}");
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": false })).await;
        let v = pending.await.unwrap();
        assert_eq!(v["ok"], false, "{v}");
        assert_eq!(ok(&r, "control.level.get", json!({})).await["level"], "kritik");
        // The user loosens unasked.
        ok(&r, "control.level.set", json!({ "level": "tam", "scope": "global" })).await;
        no_approval_for(&r, 200).await;
        close_all(&r).await;
        r.stop().await;
    });
}

/// Presets (karar 12) and the program list (karar 9). Expected before running: `tek-program`
/// → program, `cok-model` → tam, undo gives the old value back; `agent.programs` shows the
/// flag table for `kab` and "tanımsız" for `fake`.
#[test]
fn presets_and_program_list() {
    with_home("kontrol-duzen", |home| async move {
        let r = start(&home).await;
        ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "global" })).await;
        ok(&r, "preset.apply", json!({ "name": "cok-model" })).await;
        assert_eq!(ok(&r, "control.level.get", json!({})).await["level"], "tam");
        ok(&r, "preset.undo", json!({})).await;
        assert_eq!(ok(&r, "control.level.get", json!({})).await["level"], "sorar");
        ok(&r, "preset.apply", json!({ "name": "tek-program" })).await;
        assert_eq!(ok(&r, "control.level.get", json!({})).await["level"], "program");
        let progs = ok(&r, "agent.programs", json!({})).await;
        let list = progs["programs"].as_array().cloned().unwrap_or_default();
        let kab = list.iter().find(|p| p["name"] == "kab").cloned().unwrap_or_else(|| panic!("{progs}"));
        let fake = list.iter().find(|p| p["name"] == "fake").cloned().unwrap_or_else(|| panic!("{progs}"));
        assert_eq!(kab["permission_flag"], "defined", "{kab}");
        assert_eq!(fake["permission_flag"], "undefined", "{fake}");
        assert!(fake["permission_flag_note"].as_str().is_some_and(|s| s.contains("tanımsız")), "{fake}");
        r.stop().await;
    });
}

/// An agent's call as `agent:<tid>`; returns the answer once the call is over (a card, if any,
/// is answered by the caller meanwhile).
async fn agent_call(r: &Running, tid: u64, id: &str, params: Value) -> tokio::task::JoinHandle<Value> {
    let (port, token, id, actor) = (r.port, r.token.clone(), id.to_string(), format!("agent:{tid}"));
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(30))).build().into();
        let mut resp = agent
            .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": actor }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
    })
}

/// An agent's call that must wait for the user: returns the card after refusing it, and the answer.
async fn refused_by_user(r: &Running, tid: u64, id: &str, params: Value) -> (Value, Value) {
    let pending = agent_call(r, tid, id, params).await;
    let cards = wait_approvals(r, 1).await;
    ok(r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": false })).await;
    (cards[0].clone(), pending.await.unwrap())
}

/// Expected before running: an agent loosening the level through its own session (sorar →
/// program, kritik → tam) and switching a critical category off or adding a user rule at
/// kritik each wait for the user and are refused; the values stay.
#[test]
fn agent_cannot_loosen_unasked() {
    with_home("kontrol-gevsetme", |home| async move {
        let r = start(&home).await;
        let a = launch(&r, "fake", json!({})).await;
        let tid = a["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, tid, "agent-ok").await;
        ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "global" })).await;
        let (card, ans) = refused_by_user(&r, tid, "control.level.set", json!({ "level": "program", "scope": "session", "terminal_id": tid })).await;
        assert_eq!((card["command_id"].clone(), ans["ok"].clone()), (json!("control.level.set"), json!(false)), "{card} {ans}");
        assert_eq!(ok(&r, "control.level.get", json!({ "terminal_id": tid })).await["level"], "sorar");
        ok(&r, "control.level.set", json!({ "level": "kritik", "scope": "global" })).await;
        let (_, ans) = refused_by_user(&r, tid, "control.level.set", json!({ "level": "tam", "scope": "session", "terminal_id": tid })).await;
        assert_eq!(ans["ok"], false, "{ans}");
        assert_eq!(ok(&r, "control.level.get", json!({ "terminal_id": tid })).await["level"], "kritik");
        // Tightening is not asked at kritik (a write passes): kritik → sorar through the session.
        let v = agent_call(&r, tid, "control.level.set", json!({ "level": "sorar", "scope": "session", "terminal_id": tid })).await.await.unwrap();
        assert_eq!(v["ok"], true, "{v}");
        ok(&r, "control.level.set", json!({ "level": "kritik", "scope": "session", "terminal_id": tid })).await;
        // The critical list is the guard: switching a category off or adding a rule asks.
        let (_, ans) = refused_by_user(&r, tid, "settings.set", json!({ "key": "permissions.critical.yayin", "value": false })).await;
        assert_eq!(ans["ok"], false, "{ans}");
        let (_, ans) = refused_by_user(&r, tid, "settings.set", json!({ "key": "permissions.critical.extra", "value": "shell: x" })).await;
        assert_eq!(ans["ok"], false, "{ans}");
        assert_eq!(ok(&r, "settings.get", json!({ "key": "permissions.critical.yayin" })).await["value"], true);
        close_all(&r).await;
        r.stop().await;
    });
}

/// Expected before running: program → an agent's write passes, its destructive command asks;
/// tam → the destructive command passes without a card, `kit.sync` (agent_always_asks) asks.
#[test]
fn program_and_tam_rules_for_orkestra_commands() {
    with_home("kontrol-program-tam", |home| async move {
        let r = start(&home).await;
        let a = launch(&r, "fake", json!({})).await;
        let tid = a["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, tid, "agent-ok").await;
        ok(&r, "control.level.set", json!({ "level": "program", "scope": "global" })).await;
        let v = agent_call(&r, tid, "settings.set", json!({ "key": "ui.theme", "value": "dark" })).await.await.unwrap();
        assert_eq!(v["ok"], true, "{v}");
        no_approval_for(&r, 200).await;
        let (card, _) = refused_by_user(&r, tid, "agent.relaunch", json!({ "terminal_id": tid, "confirm": true })).await;
        assert_eq!(card["command_id"], "agent.relaunch", "{card}");
        ok(&r, "control.level.set", json!({ "level": "tam", "scope": "global" })).await;
        let v = agent_call(&r, tid, "agent.relaunch", json!({ "terminal_id": tid, "confirm": true })).await.await.unwrap();
        println!("tam relaunch answer: {v}");
        no_approval_for(&r, 200).await;
        let (card, ans) = refused_by_user(&r, tid, "kit.sync", json!({})).await;
        assert_eq!((card["command_id"].clone(), ans["ok"].clone()), (json!("kit.sync"), json!(false)), "{card} {ans}");
        close_all(&r).await;
        r.stop().await;
    });
}
