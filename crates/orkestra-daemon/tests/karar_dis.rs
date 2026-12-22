//! Adım 5a, dış parça (MIMARI §13.5–13.8): `orkestrad` arguments, kit warning count, the
//! restricted folder (hook binary and core path params), the tree additions (park, measures,
//! no revival, advisor node) and the backup trigger and return. Real ConPTY terminals and
//! stand-in agent programs (cmd.exe, PowerShell); only 127.0.0.1; each test in its own
//! temporary data folder. Expected values are written before each run.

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

/// The PowerShell stand-in of devir.rs: as a helper (`--task <brief>;<result>`) line 1 of the
/// task file is the exit code, `sleep N` waits, `write X` writes the result file.
const SCRIPT: &str = r#"Write-Output ("fake-args: " + ($args -join ' '))
$i = [array]::IndexOf($args, '--task')
if ($i -ge 0) {
  $parts = $args[$i + 1] -split ';'
  $res = ($parts[1] -split ' ')[0]
  $lines = @(Get-Content -LiteralPath $parts[0])
  foreach ($l in $lines) {
    if ($l -like 'sleep *') { Start-Sleep -Seconds ([int]$l.Substring(6)) }
    if ($l -like 'write *') { Set-Content -LiteralPath $res -Value $l.Substring(6) }
  }
  exit [int]$lines[0]
}
Start-Sleep -Seconds 120
"#;

fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fake.toml"), "name = \"fake\"\ntitle = \"Fake agent\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo agent-ok\"]\n").unwrap();
    // A stand-in whose conversation can be reopened (resume_arg): the park state needs it.
    std::fs::write(dir.join("devam.toml"), "name = \"devam\"\ntitle = \"Devam vekil\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo agent-ok\"]\nsession_id_arg = \"--session-id\"\nresume_arg = \"--resume\"\n").unwrap();
    std::fs::write(dir.join("claude.toml"), "name = \"claude\"\ntitle = \"Claude stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo han-ok\"]\nchild_hooks_arg = \"--settings\"\n").unwrap();
    let script = home.join("vekil.ps1");
    std::fs::write(&script, SCRIPT).unwrap();
    let s = script.display().to_string().replace('\\', "/");
    for name in ["ana", "yedek"] {
        std::fs::write(
            dir.join(format!("{name}.toml")),
            format!(
                "name = \"{name}\"\ntitle = \"{name} vekil\"\nprogram = \"powershell.exe\"\nargs = [\"-NoProfile\", \"-ExecutionPolicy\", \"Bypass\", \"-File\", \"{s}\"]\nmodel_arg = \"--model\"\n[helper]\nargs = [\"--task\"]\nprompt = \"{{brief}};{{result}}\"\nadd_dir_arg = \"--add-dir\"\n"
            ),
        )
        .unwrap();
    }
    dir
}

async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    features_on(&r);
    r
}

/// POST /v1/invoke with a chosen token; returns (HTTP status, body).
async fn post(r: &Running, token: &str, id: &str, params: Value, actor: &str) -> (u16, Value) {
    let (port, token, id, actor) = (r.port, token.to_string(), id.to_string(), actor.to_string());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(30))).build().into();
        let mut resp = agent
            .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": actor }))
            .unwrap();
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        (status, serde_json::from_str::<Value>(&text).unwrap_or(json!({ "raw": text })))
    })
    .await
    .unwrap()
}

async fn call(r: &Running, id: &str, params: Value) -> Value {
    post(r, &r.token, id, params, "user:cli").await.1
}

async fn ok(r: &Running, id: &str, params: Value) -> Value {
    let v = call(r, id, params.clone()).await;
    assert_eq!(v["ok"], true, "{id} {params} → {v}");
    v["result"].clone()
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

/// Types a curl call into terminal `tid` (the call comes from that terminal's process tree)
/// and returns the file its answer goes to; `wait_json` reads it.
async fn type_call(r: &Running, home: &Path, tid: u64, tag: &str, id: &str, params: Value) -> PathBuf {
    let body_file = home.join(format!("body-{tag}.json"));
    std::fs::write(&body_file, json!({ "id": id, "params": params, "actor": "user:cli" }).to_string()).unwrap();
    let out = home.join(format!("out-{tag}.json"));
    let line = format!(
        "C:\\Windows\\System32\\curl.exe -s -o \"{}\" -H \"Authorization: Bearer {}\" -H \"Content-Type: application/json\" --data-binary \"@{}\" http://127.0.0.1:{}/v1/invoke\r",
        out.display(),
        r.token,
        body_file.display(),
        r.port
    );
    crate::prompt::wait_prompt(r, tid).await;
    ok(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    out
}

async fn wait_json(path: &Path) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(t) = std::fs::read_to_string(path) {
            if let Ok(v) = serde_json::from_str::<Value>(&t) {
                return v;
            }
        }
        assert!(Instant::now() < deadline, "no answer in {}", path.display());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn call_from(r: &Running, home: &Path, tid: u64, tag: &str, id: &str, params: Value) -> Value {
    let out = type_call(r, home, tid, tag, id, params).await;
    wait_json(&out).await
}

/// Waits for exactly `n` pending approvals and returns them.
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

/// No approval appears within `ms` (a call that must not ask).
async fn no_approval_for(r: &Running, ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
    let l = ok(r, "approval.list", json!({})).await;
    assert_eq!(l["approvals"].as_array().map(|a| a.len()), Some(0), "{l}");
}

fn mklink_j(link: &Path, to: &Path) {
    let st = std::process::Command::new("cmd.exe").args(["/d", "/c", "mklink", "/J"]).arg(link).arg(to).output().unwrap();
    assert!(st.status.success(), "mklink: {}", String::from_utf8_lossy(&st.stderr));
}

fn fwd(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

async fn close_all(r: &Running) {
    for t in ok(r, "terminal.list", json!({})).await["terminals"].as_array().unwrap() {
        ok(r, "terminal.close", json!({ "terminal_id": t["id"], "confirm": true })).await;
    }
}

fn find<'a>(nodes: &'a [Value], tid: u64) -> Option<&'a Value> {
    for n in nodes {
        if n["terminal_id"] == tid {
            return Some(n);
        }
        if let Some(f) = find(n["children"].as_array().map(|v| v.as_slice()).unwrap_or(&[]), tid) {
            return Some(f);
        }
    }
    None
}

/// Every node of the tree (Han, project sessions, unassigned), children included.
fn tree_node(tree: &Value, tid: u64) -> Option<Value> {
    let mut roots: Vec<Value> = vec![tree["han"].clone()];
    roots.extend(tree["unassigned"].as_array().cloned().unwrap_or_default());
    for p in tree["projects"].as_array().cloned().unwrap_or_default() {
        roots.extend(p["sessions"].as_array().cloned().unwrap_or_default());
    }
    find(&roots, tid).cloned()
}

// ---------------------------------------------------------------------------------------------
// 1a. orkestrad arguments (MIMARI §13.8, karar 14)
// ---------------------------------------------------------------------------------------------

fn files_in(dir: &Path) -> Option<usize> {
    std::fs::read_dir(dir).ok().map(|rd| rd.count())
}

/// Runs the real `orkestrad` with `args`; the data folder is `home` (ORKESTRA_HOME). Returns
/// the exit code; a process still running after 5 s is killed and counts as "started".
fn run_orkestrad(args: &[&str], home: &Path) -> Option<i32> {
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_orkestrad"))
        .args(args)
        .env("ORKESTRA_HOME", home)
        .env("ORKESTRA_NO_TRAY", "1")
        .env("ORKESTRA_PORT", "0")
        .env("ORKESTRA_AGENTS_DIR", Path::new(env!("CARGO_MANIFEST_DIR")).join("../../agents"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(st) = child.try_wait().unwrap() {
            return st.code();
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `--help`, `--version` and an unknown argument do not start the core and do not create the
/// data folder; `--home <folder>` (the sign-in record's argument) is accepted.
#[test]
fn orkestrad_help_version_and_unknown_do_not_start() {
    let base = std::env::temp_dir().join(format!("orkestra-test-args-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&base).unwrap();
    let mut compared = 0;
    // Expected before running: help 0, version 0, unknown 2, --home X --help 0.
    for (args, want) in [(vec!["--help"], 0), (vec!["--version"], 0), (vec!["--bilinmeyen"], 2), (vec!["-h"], 0), (vec!["-V"], 0)] {
        // (a) a data folder that does not exist stays absent.
        let absent = base.join(format!("yok-{compared}"));
        assert_eq!(run_orkestrad(&args, &absent), Some(want), "{args:?}");
        assert!(!absent.exists(), "{args:?} created {}", absent.display());
        // (b) an empty data folder keeps 0 files.
        let empty = base.join(format!("bos-{compared}"));
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(run_orkestrad(&args, &empty), Some(want), "{args:?}");
        assert_eq!(files_in(&empty), Some(0), "{args:?} wrote into {}", empty.display());
        compared += 1;
    }
    // The sign-in record's argument with --help: neither folder is created.
    let given = base.join("home-arg");
    let env_home = base.join("env-home");
    assert_eq!(run_orkestrad(&["--home", &given.display().to_string(), "--help"], &env_home), Some(0));
    assert!(!given.exists() && !env_home.exists());
    // --home without a folder is an error, not a start.
    assert_eq!(run_orkestrad(&["--home"], &env_home), Some(2));
    assert!(!env_home.exists());
    compared += 2;
    // Positive control: `--home <folder>` starts the core (killed after 5 s) and the folder
    // gets its lock file, so the absence above is not a broken method.
    let started = base.join("calisan");
    assert_eq!(run_orkestrad(&["--home", &started.display().to_string()], &env_home), None, "--home is accepted and the core runs");
    assert!(started.join("daemon.lock").is_file(), "the started core took its lock in {}", started.display());
    assert!(compared >= 7, "compared {compared}");
    let _ = std::fs::remove_dir_all(&base);
}

// ---------------------------------------------------------------------------------------------
// 1b. Kit card warning: status-only items are not counted
// ---------------------------------------------------------------------------------------------

#[test]
fn kit_warning_leaves_out_status_only_items() {
    with_home("dis-kit", |home| async move {
        let (pk, ev) = (home.join("paket"), home.join("ev"));
        for d in [&pk, &ev] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(pk.join("RECIPES.md"), "paket\n").unwrap();
        std::fs::write(ev.join("RECIPES.md"), "canlı daha yeni\n").unwrap();
        std::fs::write(pk.join("AGENTS.md"), "aynı\n").unwrap();
        std::fs::write(ev.join("AGENTS.md"), "aynı\n").unwrap();
        let (p, e) = (fwd(&pk), fwd(&ev));
        let only_status = format!(
            "[[item]]\nid = \"receteler\"\nkind = \"recipe\"\nsource = \"{p}/RECIPES.md\"\ncompare = \"file\"\nstatus_only = true\ntargets = {{ fake = \"{e}/RECIPES.md\" }}\n\n\
             [[item]]\nid = \"kurallar\"\nkind = \"recipe\"\nsource = \"{p}/AGENTS.md\"\ncompare = \"file\"\ntargets = {{ fake = \"{e}/AGENTS.md\" }}\n"
        );
        std::fs::write(home.join("donanim.toml"), &only_status).unwrap();
        let r = start(&home).await;
        // Expected before running: the status-only item differs, the counted item is the same →
        // no card warning and no kit_drift record.
        let st = ok(&r, "kit.status", json!({ "program": "fake" })).await;
        let items = st["programs"]["fake"]["items"].as_array().unwrap().clone();
        assert_eq!(items.iter().filter(|i| i["status_only"] == true && i["state"] == "different").count(), 1, "{st}");
        let a = ok(&r, "agent.launch", json!({ "program": "fake" })).await;
        assert_eq!(a["kit"], Value::Null, "a status-only item makes no card warning: {a}");
        let drift = ok(&r, "notice.list", json!({ "kind": "kit_drift" })).await;
        assert_eq!(drift["notices"].as_array().unwrap().len(), 0, "{drift}");
        // Control: the counted item differs too → the warning counts 1 (not 2).
        std::fs::write(ev.join("AGENTS.md"), "farklı\n").unwrap();
        let a = ok(&r, "agent.launch", json!({ "program": "fake" })).await;
        assert_eq!((a["kit"]["unequal"].clone(), a["kit"]["different"].clone(), a["kit"]["status_only_left_out"].clone()), (json!(1), json!(1), json!(1)), "{a}");
        assert!(a["kit"]["message"].as_str().unwrap().contains(" 1 "), "{a}");
        close_all(&r).await;
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// 2. Restricted folder (MIMARI §13.7, karar 11, bağlayıcı kural 3)
// ---------------------------------------------------------------------------------------------

/// The `orkestra` command line built next to this test (`cargo build -p orkestra-cli`). A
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

/// Runs the real `orkestra tool-check` inside terminal `tid` with a PreToolUse input on
/// standard input; returns (the hook's printed output, done-marker path).
async fn tool_check_in(r: &Running, home: &Path, tid: u64, tag: &str, input: &Value) -> PathBuf {
    let inp = home.join(format!("hook-{tag}.json"));
    std::fs::write(&inp, input.to_string()).unwrap();
    let out = home.join(format!("hook-{tag}.out"));
    let fin = home.join(format!("hook-{tag}.fin"));
    let line = format!("\"{}\" tool-check < \"{}\" > \"{}\" & echo bitti> \"{}\"\r", cli_exe().display(), inp.display(), out.display(), fin.display());
    crate::prompt::wait_prompt(r, tid).await;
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

fn pre_tool(tool: &str, file: &str, cwd: &Path) -> Value {
    json!({ "session_id": "s", "hook_event_name": "PreToolUse", "cwd": cwd.display().to_string(), "tool_name": tool, "tool_input": { "file_path": file, "content": "x" } })
}

/// The hook binary in an agent terminal, in the freest permission mode: a write into the
/// restricted folder waits for the user (card visible); refusal → deny printed; the same path
/// asks again (not remembered); approval → nothing printed (the program's own flow goes on);
/// the neighbour `foobar` never asks. An error answer of the core prints a deny too.
#[test]
fn restricted_folder_hook_binary_asks_every_time() {
    with_home("dis-kisit-kanca", |home| async move {
        let foo = home.join("foo");
        let foobar = home.join("foobar");
        std::fs::create_dir_all(&foo).unwrap();
        std::fs::create_dir_all(&foobar).unwrap();
        let r = start(&home).await;
        // `orkestra` finds the core through daemon.json (main.rs writes it; start_with does not).
        std::fs::write(home.join("daemon.json"), json!({ "port": r.port, "pid": std::process::id() }).to_string()).unwrap();
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "tam" })).await;
        ok(&r, "settings.set", json!({ "key": "permission.restricted_folders", "value": fwd(&foo) })).await;
        let atid = ok(&r, "agent.launch", json!({ "program": "fake" })).await["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, atid, "agent-ok").await;

        // Expected before running: approval card with command agent.tool.check from agent:<atid>;
        // refusal → the hook prints permissionDecision deny.
        let target = format!("{}\\yeni.txt", foo.display());
        let out = tool_check_in(&r, &home, atid, "ret", &pre_tool("Write", &target, &home)).await;
        let cards = wait_approvals(&r, 1).await;
        assert_eq!((cards[0]["command_id"].clone(), cards[0]["actor"].clone()), (json!("agent.tool.check"), json!(format!("agent:{atid}"))), "{cards:?}");
        assert_eq!(cards[0]["params"]["paths"][0], json!(target), "{cards:?}");
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": false })).await;
        let printed = hook_output(&out).await;
        let v: Value = serde_json::from_str(printed.trim()).unwrap_or_else(|e| panic!("deny JSON expected, got {printed:?}: {e}"));
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny", "{v}");
        assert!(v["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains(&fwd(&foo)), "{v}");

        // The same path again: asked again (not remembered); approval → nothing printed.
        let out = tool_check_in(&r, &home, atid, "onay", &pre_tool("Write", &target, &home)).await;
        let cards = wait_approvals(&r, 1).await;
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": true })).await;
        assert_eq!(hook_output(&out).await.trim(), "", "an approved tool goes on");
        // And a third time: asked again.
        let out = tool_check_in(&r, &home, atid, "ucuncu", &pre_tool("Edit", &target, &home)).await;
        let cards = wait_approvals(&r, 1).await;
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": false })).await;
        assert!(hook_output(&out).await.contains("\"deny\""));

        // The neighbour foobar: no question, nothing printed.
        let out = tool_check_in(&r, &home, atid, "komsu", &pre_tool("Write", &format!("{}\\x.txt", foobar.display()), &home)).await;
        assert_eq!(hook_output(&out).await.trim(), "");
        no_approval_for(&r, 300).await;

        // Error answer of the core: the format, measured on the server …
        let (st, body) = post(&r, &r.token, "agent.tool.check", json!({ "paths": [] }), "user:cli").await;
        println!("measured error answer (bad params): HTTP {st} {body}");
        assert_eq!((st, body["ok"].clone(), body["error"]["code"].clone()), (200, json!(false), json!("bad_params")), "{body}");
        let (st, body) = post(&r, "yanlis-belirtec", "agent.tool.check", json!({ "tool": "Write" }), "user:cli").await;
        println!("measured error answer (wrong token): HTTP {st} {body}");
        assert_eq!((st, body["error"]["code"].clone()), (401, json!("unauthorized")), "{body}");
        // … and the hook: with a wrong token on disk the core answers 401 → the tool is held back.
        let token = std::fs::read_to_string(home.join("token")).unwrap();
        std::fs::write(home.join("token"), "yanlis-belirtec").unwrap();
        let out = tool_check_in(&r, &home, atid, "hata", &pre_tool("Write", &format!("{}\\x.txt", foobar.display()), &home)).await;
        let printed = hook_output(&out).await;
        std::fs::write(home.join("token"), token).unwrap();
        let v: Value = serde_json::from_str(printed.trim()).unwrap_or_else(|e| panic!("deny on an error answer, got {printed:?}: {e}"));
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny", "{v}");
        assert!(v["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("401"), "{v}");
        close_all(&r).await;
        r.stop().await;
    });
}

/// agent.tool.check rules over the agent door: letter case and a junction are resolved, the
/// neighbour does not match, an empty list and a user call give `none`, a relative path is
/// read against cwd. Core commands: an agent's path param into the folder (terminal.open cwd)
/// waits in the freest mode; the user's same call does not.
#[test]
fn restricted_folder_rules_and_core_path_params() {
    with_home("dis-kisit", |home| async move {
        let foo = home.join("foo");
        let foobar = home.join("foobar");
        std::fs::create_dir_all(foo.join("alt")).unwrap();
        std::fs::create_dir_all(&foobar).unwrap();
        let link = home.join("baglanti");
        mklink_j(&link, &foo);
        let r = start(&home).await;
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "tam" })).await;
        let atid = ok(&r, "agent.launch", json!({ "program": "fake" })).await["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, atid, "agent-ok").await;
        let upper = format!("{}\\FOO\\Yeni.txt", home.display());
        let check = |paths: Vec<String>| json!({ "tool": "Write", "paths": paths, "cwd": home.display().to_string() });

        // Default: the list is empty → none, no question (karar 11).
        let v = call_from(&r, &home, atid, "bos", "agent.tool.check", check(vec![format!("{}\\x", foo.display())])).await;
        assert_eq!(v["result"]["decision"], "none", "{v}");
        ok(&r, "settings.set", json!({ "key": "permission.restricted_folders", "value": format!("{};C:/olmayan/klasor", fwd(&foo)) })).await;

        // Letter case + backslash, a junction into the rule, a relative path: each asks.
        let mut asked = 0;
        for (tag, path) in [("harf", upper.clone()), ("bag", format!("{}\\henuz-yok.txt", link.display())), ("goreli", "foo\\alt\\y.txt".to_string())] {
            let out = type_call(&r, &home, atid, tag, "agent.tool.check", check(vec![path.clone()])).await;
            let cards = wait_approvals(&r, 1).await;
            assert_eq!(cards[0]["command_id"], "agent.tool.check", "{tag}: {cards:?}");
            ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": false })).await;
            let v = wait_json(&out).await;
            // Bağlayıcı kural 3: a refusal is a result, not an error.
            assert_eq!((v["ok"].clone(), v["result"]["decision"].clone()), (json!(true), json!("deny")), "{tag}: {v}");
            assert_eq!(v["result"]["restricted"], json!([fwd(&foo)]), "{tag}: {v}");
            asked += 1;
        }
        assert_eq!(asked, 3);
        // The neighbour foobar and a path outside: none, no question.
        for (tag, path) in [("komsu", format!("{}\\x.txt", foobar.display())), ("disari", format!("{}\\agents\\x", home.display()))] {
            let v = call_from(&r, &home, atid, tag, "agent.tool.check", check(vec![path])).await;
            assert_eq!(v["result"]["decision"], "none", "{tag}: {v}");
        }
        no_approval_for(&r, 200).await;
        // No paths: the folder (cwd) is checked.
        let out = type_call(&r, &home, atid, "cwd", "agent.tool.check", json!({ "tool": "Bash", "paths": [], "cwd": foo.display().to_string() })).await;
        let cards = wait_approvals(&r, 1).await;
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": true })).await;
        assert_eq!(wait_json(&out).await["result"]["decision"], "allow");
        // The user's own call: none, never asks.
        let u = ok(&r, "agent.tool.check", check(vec![upper.clone()])).await;
        assert_eq!(u["decision"], "none", "{u}");

        // Core command with a path param (terminal.open cwd), freest mode "tam".
        let out = type_call(&r, &home, atid, "cekirdek", "terminal.open", json!({ "shell": "cmd", "cwd": format!("{}\\alt", foo.display()) })).await;
        let cards = wait_approvals(&r, 1).await;
        assert_eq!((cards[0]["command_id"].clone(), cards[0]["actor"].clone()), (json!("terminal.open"), json!(format!("agent:{atid}"))), "{cards:?}");
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": false })).await;
        let v = wait_json(&out).await;
        assert_eq!(v["error"]["code"], "denied", "{v}");
        // Asked again the next time (not remembered); approved → opens.
        let out = type_call(&r, &home, atid, "cekirdek2", "terminal.open", json!({ "shell": "cmd", "cwd": foo.display().to_string() })).await;
        let cards = wait_approvals(&r, 1).await;
        ok(&r, "approval.respond", json!({ "approval_id": cards[0]["approval_id"], "approve": true })).await;
        assert_eq!(wait_json(&out).await["ok"], true);
        // Control: the agent's terminal.open into foobar passes at once in "tam".
        let v = call_from(&r, &home, atid, "cekirdek-komsu", "terminal.open", json!({ "shell": "cmd", "cwd": foobar.display().to_string() })).await;
        assert_eq!(v["ok"], true, "{v}");
        // The user's terminal.open into foo: no question.
        ok(&r, "terminal.open", json!({ "shell": "cmd", "cwd": foo.display().to_string() })).await;
        no_approval_for(&r, 200).await;
        let _ = std::fs::remove_dir(&link);
        close_all(&r).await;
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// 3. Tree additions (MIMARI §13.5)
// ---------------------------------------------------------------------------------------------

/// park: a session whose program ended, with a kept session id, quiet for tree.park_minutes;
/// measures: unknown without a source, known with one; a finished sub agent is not revived by
/// a late report; an advisor terminal sits under the session it watches, kind `advisor`.
#[test]
fn tree_park_measures_no_revival_and_advisor_node() {
    with_home("dis-agac", |home| async move {
        let r = start(&home).await;
        ok(&r, "settings.set", json!({ "key": "agents.max_running", "value": 8 })).await;
        let launch = |p: &'static str| {
            let r = &r;
            async move { ok(r, "agent.launch", json!({ "program": p })).await["terminal"]["id"].as_u64().unwrap() }
        };
        let (a, b, c) = (launch("devam").await, launch("fake").await, launch("devam").await);
        let main = launch("claude").await;
        let adv = launch("fake").await;
        for t in [a, b, c] {
            wait_screen(&r, t, "agent-ok").await;
            ok(&r, "terminal.write", json!({ "terminal_id": t, "data": "exit\r" })).await;
        }
        // Wait until the three programs ended (exit time recorded by the event watcher).
        let deadline = Instant::now() + Duration::from_secs(15);
        while [a, b, c].iter().any(|t| r.daemon.meta.lock().unwrap().get(&(*t as orkestra_pty::TerminalId)).and_then(|m| m.exited_at).is_none()) {
            assert!(Instant::now() < deadline, "programs never ended");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        {
            let mut meta = r.daemon.meta.lock().unwrap();
            let eight_min_ago = orkestra_core::now_ms() - 8 * 60_000;
            // a: resumable program, session id kept, quiet 8 min (> 7 default) → park.
            let m = meta.get_mut(&(a as orkestra_pty::TerminalId)).unwrap();
            m.agent_session = Some("oturum-a".into());
            m.exited_at = Some(eight_min_ago);
            // b: a program that cannot reopen its conversation (no resume_arg), quiet 8 min →
            // not park (control).
            meta.get_mut(&(b as orkestra_pty::TerminalId)).unwrap().exited_at = Some(eight_min_ago);
            // c: resumable, session id kept, ended just now → not park (control).
            assert!(meta.get(&(c as orkestra_pty::TerminalId)).unwrap().agent_session.is_some());
            // adv: an advisor session watching `main`.
            let m = meta.get_mut(&(adv as orkestra_pty::TerminalId)).unwrap();
            m.role = Some("advisor".into());
            m.watches = Some(main as orkestra_pty::TerminalId);
        }
        let tree = ok(&r, "tree.show", json!({})).await;
        // Expected before running: a park (session id kept), b and c done.
        let na = tree_node(&tree, a).unwrap();
        assert_eq!((na["state"].clone(), na["session_id"].clone()), (json!("park"), json!("oturum-a")), "{na}");
        assert_eq!(tree_node(&tree, b).unwrap()["state"], "done");
        assert_eq!(tree_node(&tree, c).unwrap()["state"], "done");
        // A park longer than the setting: with 10 minutes a is done again.
        ok(&r, "settings.set", json!({ "key": "tree.park_minutes", "value": 10 })).await;
        assert_eq!(tree_node(&ok(&r, "tree.show", json!({})).await, a).unwrap()["state"], "done");

        // Measures of the running claude stand-in: no context and no quota report → unknown.
        let nm = tree_node(&tree, main).unwrap();
        let unknown = json!({ "known": false, "text": "bilinmiyor" });
        assert_eq!((nm["metrics"]["context"].clone(), nm["metrics"]["quota"].clone()), (unknown.clone(), unknown.clone()), "{nm}");
        assert_eq!(nm["metrics"]["duration_s"]["known"], true, "{nm}");
        // fake does not report sub agents → unknown; claude stand-in does → a count.
        assert_eq!(tree_node(&tree, c).unwrap()["metrics"]["subagents"], unknown);
        assert_eq!(nm["metrics"]["subagents"]["count"], 0, "{nm}");
        // A quota report makes the quota known.
        ok(&r, "usage.report", json!({ "program": "claude", "rate_limits": { "five_hour": { "used_percentage": 30.0, "resets_at": orkestra_core::now_ms() / 1000 + 3600 } } })).await;
        let nm = tree_node(&ok(&r, "tree.show", json!({})).await, main).unwrap();
        assert_eq!((nm["metrics"]["quota"]["known"].clone(), nm["metrics"]["quota"]["five_hour"].clone()), (json!(true), json!(30.0)), "{nm}");

        // Advisor node: under the watched session, kind advisor, not a session of its own.
        let tree = ok(&r, "tree.show", json!({})).await;
        let nm = tree_node(&tree, main).unwrap();
        let kids = nm["children"].as_array().unwrap();
        assert!(kids.iter().any(|k| k["terminal_id"] == adv && k["kind"] == "advisor" && k["watches"] == main), "{nm}");
        let top: Vec<Value> = tree["unassigned"].as_array().unwrap().clone();
        assert!(!top.iter().any(|n| n["terminal_id"] == adv), "the advisor is not a top-level session");

        // A late "started" report does not revive a finished sub agent.
        let rep = |tag: &'static str, event: &'static str| {
            let (r, home) = (&r, &home);
            async move { call_from(r, home, main, tag, "agent.child.report", json!({ "event": event, "child_id": "alt-1", "name": "Explore" })).await }
        };
        assert_eq!(rep("c1", "started").await["result"]["state"], "running");
        assert_eq!(rep("c2", "ended").await["result"]["state"], "done");
        let late = rep("c3", "started").await;
        assert_eq!(late["result"]["state"], "done", "{late}");
        let nm = tree_node(&ok(&r, "tree.show", json!({})).await, main).unwrap();
        assert_eq!(nm["subagents"][0]["state"], "done", "{nm}");
        assert_eq!((nm["metrics"]["subagents"]["count"].clone(), nm["metrics"]["subagents"]["running"].clone()), (json!(1), json!(0)), "{nm}");
        close_all(&r).await;
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// 4. Backup trigger and return (MIMARI §13.6)
// ---------------------------------------------------------------------------------------------

fn brief(home: &Path, name: &str, text: &str) -> String {
    let p = home.join(format!("{name}.md"));
    std::fs::write(&p, text).unwrap();
    p.display().to_string()
}

async fn helper_card(r: &Running, helper_id: &str) -> Value {
    let l = ok(r, "helper.list", json!({})).await;
    l["helpers"].as_array().unwrap().iter().find(|h| h["helper_id"] == helper_id).cloned().unwrap_or(Value::Null)
}

async fn wait_card(r: &Running, helper_id: &str, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let c = helper_card(r, helper_id).await;
        if pred(&c) {
            return c;
        }
        assert!(Instant::now() < deadline, "helper {helper_id} never became {what}: {c}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// News records of one kind (filtered here: the `revert` kind is not in notice.list's filter list).
async fn notices(r: &Running, kind: &str) -> Vec<Value> {
    let all = ok(r, "notice.list", json!({ "include_closed": true, "limit": 500 })).await["notices"].as_array().cloned().unwrap_or_default();
    all.into_iter().filter(|n| n["kind"] == kind).collect()
}

/// handover.trigger: `limit` (default) leaves an error exit alone; `any` hands it over to the
/// chain's target like at the threshold.
#[test]
fn handover_trigger_any_hands_over_an_error_exit() {
    with_home("dis-tetik", |home| async move {
        let r = start(&home).await;
        ok(&r, "settings.set", json!({ "key": "handover.chain", "value": "yedek" })).await;
        // Expected before running: default `limit` → the helper ends `error`, no handover.
        let h = ok(&r, "helper.start", json!({ "name": "hatali", "brief": brief(&home, "hatali", "3\n"), "program": "ana" })).await;
        let hid = h["helper"]["helper_id"].as_str().unwrap().to_string();
        let c = wait_card(&r, &hid, "error", |c| c["state"] == "error").await;
        tokio::time::sleep(Duration::from_millis(800)).await;
        let c2 = helper_card(&r, &hid).await;
        assert_eq!((c2["state"].clone(), c2["handed_over_to"].clone()), (json!("error"), Value::Null), "{c} {c2}");
        // `any` → the next error exit is handed over to yedek.
        ok(&r, "settings.set", json!({ "key": "handover.trigger", "value": "any" })).await;
        let h = ok(&r, "helper.start", json!({ "name": "hatali2", "brief": brief(&home, "hatali2", "3\n"), "program": "ana" })).await;
        let hid = h["helper"]["helper_id"].as_str().unwrap().to_string();
        // The card says handed_over before the new helper exists (devir.rs writes the state, closes
        // the tree, then opens the target): wait for the link, not only for the state.
        let c = wait_card(&r, &hid, "handed_over", |c| c["state"] == "handed_over" && c["handed_over_to"]["helper_id"].is_string()).await;
        let to = c["handed_over_to"]["helper_id"].as_str().unwrap().to_string();
        let n = helper_card(&r, &to).await;
        assert_eq!((n["program"].clone(), n["handed_over_from"]["helper_id"].clone()), (json!("yedek"), json!(hid)), "{n}");
        // The handover news is written after the link: wait for it (up to 5 s) instead of reading once.
        let mut hv = notices(&r, "handover").await;
        let news_deadline = Instant::now() + Duration::from_secs(5);
        while !hv.iter().any(|x| x["data"]["from"] == hid && x["body"].as_str().unwrap().contains("kod 3")) && Instant::now() < news_deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
            hv = notices(&r, "handover").await;
        }
        assert!(hv.iter().any(|x| x["data"]["from"] == hid && x["body"].as_str().unwrap().contains("kod 3")), "{hv:?}");
        // A zero exit is no error: not handed over.
        let h = ok(&r, "helper.start", json!({ "name": "temiz", "brief": brief(&home, "temiz", "0\nwrite TAMAM\n"), "program": "ana" })).await;
        let hid = h["helper"]["helper_id"].as_str().unwrap().to_string();
        wait_card(&r, &hid, "done", |c| c["state"] == "done").await;
        // The user closing a running helper's terminal is no program error: not handed over.
        let before = notices(&r, "handover").await.len();
        assert_eq!(before, 1, "one handover so far");
        let h = ok(&r, "helper.start", json!({ "name": "kapatilan", "brief": brief(&home, "kapatilan", "0\nsleep 30\n"), "program": "ana" })).await;
        let hid = h["helper"]["helper_id"].as_str().unwrap().to_string();
        let term = h["helper"]["terminal_id"].clone();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        ok(&r, "terminal.close", json!({ "terminal_id": term, "confirm": true })).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let c = helper_card(&r, &hid).await;
        assert!(c["state"] != "handed_over" && c["handed_over_to"].is_null(), "{c}");
        assert_eq!(notices(&r, "handover").await.len(), before, "a user close is not handed over");
        close_all(&r).await;
        r.stop().await;
    });
}

/// handover.revert: `on_reset` (default) — after the reset time new work opens on the main
/// program and one news record says so; `never` — new work stays on the backup target while
/// the threshold record is open.
#[test]
fn handover_revert_on_reset_and_never() {
    with_home("dis-donus", |home| async move {
        let r = start(&home).await;
        ok(&r, "settings.set", json!({ "key": "handover.chain", "value": "yedek" })).await;
        let report = |used: f64, in_s: u64| {
            let r = &r;
            async move { ok(r, "usage.report", json!({ "program": "ana", "rate_limits": { "five_hour": { "used_percentage": used, "resets_at": orkestra_core::now_ms() / 1000 + in_s } } })).await }
        };
        // Expected before running: at the threshold the launch goes to yedek; 3 s later (reset
        // passed) it opens on ana and one revert record appears; a second launch adds none.
        assert!(report(95.0, 3).await["limit"].is_object());
        let a = ok(&r, "agent.launch", json!({ "program": "ana" })).await;
        assert_eq!(a["redirected"]["to"], "yedek", "{a}");
        assert_eq!(notices(&r, "revert").await.len(), 0);
        tokio::time::sleep(Duration::from_millis(4200)).await;
        let a = ok(&r, "agent.launch", json!({ "program": "ana" })).await;
        assert_eq!((a["redirected"].clone(), a["terminal"]["agent"].clone()), (Value::Null, json!("ana")), "{a}");
        let rv = notices(&r, "revert").await;
        assert_eq!(rv.len(), 1, "{rv:?}");
        assert_eq!(rv[0]["program"], "ana");
        ok(&r, "agent.launch", json!({ "program": "ana" })).await;
        assert_eq!(notices(&r, "revert").await.len(), 1, "one record per threshold");
        close_all(&r).await;
        ok(&r, "notice.close", json!({ "all": true })).await;

        // `never`: after the reset new work still goes to yedek; closing the threshold record ends it.
        ok(&r, "settings.set", json!({ "key": "handover.revert", "value": "never" })).await;
        assert!(report(96.0, 3).await["limit"].is_object());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !notices(&r, "threshold").await.iter().any(|n| n["closed_at"].is_null()) {
            assert!(Instant::now() < deadline, "no open threshold record");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_millis(4200)).await;
        let a = ok(&r, "agent.launch", json!({ "program": "ana" })).await;
        assert_eq!((a["redirected"]["to"].clone(), a["terminal"]["agent"].clone()), (json!("yedek"), json!("yedek")), "{a}");
        assert_eq!(notices(&r, "revert").await.len(), 1, "never writes no revert record");
        ok(&r, "notice.close", json!({ "all": true })).await;
        let a = ok(&r, "agent.launch", json!({ "program": "ana" })).await;
        assert_eq!((a["redirected"].clone(), a["terminal"]["agent"].clone()), (Value::Null, json!("ana")), "{a}");
        close_all(&r).await;

        // `on_reset` and the user closed the threshold record before the reset: the revert
        // record still comes, once. Expected: 1 → 2 revert records.
        ok(&r, "settings.set", json!({ "key": "handover.revert", "value": "on_reset" })).await;
        assert!(report(97.0, 3).await["limit"].is_object());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !notices(&r, "threshold").await.iter().any(|n| n["closed_at"].is_null()) {
            assert!(Instant::now() < deadline, "no open threshold record");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        ok(&r, "notice.close", json!({ "all": true })).await;
        tokio::time::sleep(Duration::from_millis(4200)).await;
        ok(&r, "agent.launch", json!({ "program": "ana" })).await;
        assert_eq!(notices(&r, "revert").await.len(), 2, "closed threshold record still gets its revert record");
        ok(&r, "agent.launch", json!({ "program": "ana" })).await;
        assert_eq!(notices(&r, "revert").await.len(), 2, "one record per threshold");
        close_all(&r).await;
        r.stop().await;
    });
}

/// INT-006: a new install has only the core on; these tests were written for the whole
/// product, so every feature switch is turned on (remote and telegram stay off: they open a
/// listener or a connection, autostart writes the sign-in record; the tests that need them
/// turn them on).
fn features_on(r: &orkestra_daemon::Running) {
    for f in &r.core.features.features {
        // autostart writes the Windows sign-in record: only a test that first points the core
        // at its own test key turns it on.
        if f.name != "remote" && f.name != "telegram" && f.name != "autostart" {
            r.core.write_setting_as(&f.switch, "", Some(&serde_json::json!(true)), "user:cli", None).unwrap();
        }
    }
}
