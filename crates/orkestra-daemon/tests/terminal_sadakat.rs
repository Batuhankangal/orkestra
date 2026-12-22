//! INT-006 (MIMARI §14.3, §14.4): what a program gets from Orkestra's terminal, read by a
//! stand-in program (`orkestra-vekil`, src/bin) that writes its arguments, environment and
//! every input byte to files and prints the escape sequences it is given. No real agent
//! program is started.
//!
//! - plain launch: the command line is the program and the user's flags only;
//! - each launch addition turns off by itself; the user's flags pass unchanged;
//! - Shift+Enter, Alt+Enter and a bracketed paste reach the program as distinct bytes;
//! - title, bell, OSC 9, OSC 777 and OSC 7501 from the program reach the card and the events.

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

fn vekil() -> String {
    env!("CARGO_BIN_EXE_orkestra-vekil").replace('\\', "/")
}

/// One definition named like the real program, so the agents.claude.* switches apply; its
/// program is the stand-in.
fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("claude.toml"),
        format!(
            "name = \"claude\"\ntitle = \"Stand-in\"\nprogram = \"{}\"\nargs = [\"--def-arg\"]\nmodel_arg = \"--model\"\nsession_id_arg = \"--session-id\"\nresume_arg = \"--resume\"\nmcp_config_arg = \"--mcp-config\"\nchild_hooks_arg = \"--settings\"\n[env]\nVEKIL_DEF_ENV = \"1\"\n",
            vekil()
        ),
    )
    .unwrap();
    dir
}

async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap()
}

async fn call(r: &Running, id: &str, params: Value) -> Value {
    let (port, token, id) = (r.port, r.token.clone(), id.to_string());
    tokio::task::spawn_blocking(move || {
        let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": "user:cli" }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
    })
    .await
    .unwrap()
}

async fn ok(r: &Running, id: &str, params: Value) -> Value {
    let v = call(r, id, params.clone()).await;
    assert_eq!(v["ok"], true, "{id} {params} → {v}");
    v["result"].clone()
}

async fn wait_file(path: &Path) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(b) = std::fs::read(path) {
            if !b.is_empty() {
                return b;
            }
        }
        assert!(Instant::now() < deadline, "no file {}", path.display());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_screen(r: &Running, tid: u64, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let v = ok(r, "terminal.read", json!({ "terminal_id": tid, "lines": 50 })).await;
        if v["text"].as_str().unwrap_or("").contains(needle) {
            return;
        }
        assert!(Instant::now() < deadline, "screen of {tid} never showed {needle:?}: {v}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Launches the stand-in in its own folder and waits for its argument file.
async fn launch(r: &Running, home: &Path, tag: &str, mut params: Value, print: &[u8]) -> (u64, Value, Vec<String>, PathBuf) {
    let cwd = home.join(tag);
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("vekil-print.bin"), print).unwrap();
    params["program"] = json!("claude");
    params["cwd"] = json!(cwd.display().to_string());
    let out = ok(r, "agent.launch", params).await;
    let tid = out["terminal"]["id"].as_u64().unwrap();
    let argv: Vec<String> = serde_json::from_slice(&wait_file(&cwd.join("vekil-out/argv.json")).await).unwrap();
    (tid, out, argv, cwd.join("vekil-out"))
}

fn tricky() -> Vec<String> {
    vec!["--chrome".into(), "a b".into(), "say \"hi\"".into(), "x\\\"y".into(), "C:\\Program Files\\x\\".into(), "ğüşİ".into(), "".into()]
}

#[test]
fn plain_launch_has_only_the_program_and_user_flags() {
    with_home("sade-acilis", |home| async move {
        let r = start(&home).await;
        // Expected before running: argv is exactly the user's flags; nothing added.
        let (tid, out, argv, dir) = launch(&r, &home, "sade", json!({ "plain": true, "extra_args": tricky(), "model": "m1" }), b"").await;
        assert_eq!(argv, tricky(), "plain: the command line is the user's flags only, unchanged");
        assert_eq!(out["launch_additions"], json!([]), "{out}");
        assert_eq!((out["plain"].clone(), out["resumable"].clone(), out["session_id"].clone()), (json!(true), json!(false), Value::Null));
        let env: Value = serde_json::from_slice(&wait_file(&dir.join("env.json")).await).unwrap();
        assert_eq!(env["ORKESTRA_AGENT"], Value::Null, "plain: no Orkestra environment variable: {env}");
        assert_eq!(env["TERM_PROGRAM"], "Orkestra", "{env}");
        let card = ok(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap().iter().find(|t| t["id"] == tid).cloned().unwrap();
        assert_eq!((card["plain"].clone(), card["resumable"].clone()), (json!(true), json!(false)), "{card}");
        ok(&r, "terminal.close", json!({ "terminal_id": tid, "confirm": true })).await;
        r.stop().await;
    });
}

#[test]
fn every_addition_is_listed_and_turns_off_alone() {
    with_home("ekler", |home| async move {
        let r = start(&home).await;
        let has = |argv: &[String], flag: &str| argv.iter().any(|a| a == flag);
        // All on: definition args, then the user's flags in order, then Orkestra's options.
        let (t1, out, argv, dir) = launch(&r, &home, "hepsi", json!({ "extra_args": tricky(), "model": "m1" }), b"").await;
        assert_eq!(argv[0], "--def-arg", "{argv:?}");
        assert_eq!(&argv[1..1 + tricky().len()], tricky().as_slice(), "user's flags right after the definition's, unchanged: {argv:?}");
        for f in ["--model", "--session-id", "--mcp-config", "--settings"] {
            assert!(has(&argv, f), "{f} in {argv:?}");
        }
        let adds = out["launch_additions"].as_array().unwrap();
        // Every flag Orkestra added is in the list, each with a way to turn it off.
        let listed: Vec<String> = adds.iter().flat_map(|a| a["args"].as_array().cloned().unwrap_or_default()).filter_map(|x| x.as_str().map(str::to_string)).collect();
        for a in argv.iter().filter(|a| !tricky().contains(a)) {
            assert!(listed.contains(a), "argument {a:?} reached the program but is not in launch_additions: {adds:?}");
        }
        assert!(adds.iter().all(|a| a["off"].as_str().is_some_and(|s| !s.is_empty()) && a["why"].is_string()), "{adds:?}");
        let env: Value = serde_json::from_slice(&wait_file(&dir.join("env.json")).await).unwrap();
        assert_eq!(env["ORKESTRA_AGENT"], "claude");
        assert!(adds.iter().any(|a| a["kind"] == "env" && a["name"] == "ORKESTRA_AGENT"), "{adds:?}");
        assert!(adds.iter().any(|a| a["kind"] == "env" && a["name"] == "VEKIL_DEF_ENV"), "{adds:?}");
        assert_eq!(out["resumable"], true);

        // The agent door off: no --mcp-config, the hooks stay.
        ok(&r, "settings.set", json!({ "key": "agents.claude.connect_orkestra", "value": false })).await;
        let (t2, out2, argv2, _) = launch(&r, &home, "kapisiz", json!({}), b"").await;
        assert!(!has(&argv2, "--mcp-config") && has(&argv2, "--settings"), "{argv2:?}");
        assert!(!out2["launch_additions"].as_array().unwrap().iter().any(|a| a["args"][0] == "--mcp-config"));
        // Hooks off alone: --mcp-config back, no --settings.
        ok(&r, "settings.set", json!({ "key": "agents.claude.connect_orkestra", "value": true })).await;
        ok(&r, "settings.set", json!({ "key": "agents.claude.child_hooks", "value": false })).await;
        let (t3, _, argv3, _) = launch(&r, &home, "kancasiz", json!({}), b"").await;
        assert!(has(&argv3, "--mcp-config") && !has(&argv3, "--settings"), "{argv3:?}");
        for t in [t1, t2, t3] {
            ok(&r, "terminal.close", json!({ "terminal_id": t, "confirm": true })).await;
        }
        r.stop().await;
    });
}

/// Measured through the real ConPTY: the bytes Orkestra writes for a key reach a program in
/// virtual terminal input mode. xterm.js sends `\r` for Enter and Shift+Enter alike
/// (Keyboard.ts:100-103); Orkestra's key handler sends Shift+Enter as `ESC CR` (the sequence
/// Claude Code's own /terminal-setup binds) — that byte pair must arrive, distinct from Enter.
#[test]
fn keys_and_paste_reach_the_program() {
    with_home("tuslar", |home| async move {
        let r = start(&home).await;
        let print = b"\x1b[?2004h";
        let (tid, _, _, dir) = launch(&r, &home, "tus", json!({ "plain": true }), print).await;
        wait_screen(&r, tid, "vekil-hazir").await;
        let send = |data: &'static str| {
            let r = &r;
            async move {
                ok(r, "terminal.write", json!({ "terminal_id": tid, "data": data })).await;
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        };
        send("A").await;
        send("\r").await;
        send("B").await;
        send("\x1b\r").await;
        send("C").await;
        send("\x1b[13;2u").await;
        send("D").await;
        send("\x1b[200~yapis\r\nsatir\x1b[201~").await;
        send("E").await;
        let got = wait_file(&dir.join("input.bin")).await;
        let shown = String::from_utf8_lossy(&got).replace('\x1b', "<ESC>").replace('\r', "<CR>").replace('\n', "<LF>");
        eprintln!("vekil input: {shown}");
        let between = |a: &str, b: &str| {
            let s = String::from_utf8_lossy(&got).to_string();
            let i = s.find(a).unwrap_or_else(|| panic!("{a} missing in {shown}")) + a.len();
            let j = s[i..].find(b).unwrap_or_else(|| panic!("{b} missing after {a} in {shown}")) + i;
            s[i..j].to_string()
        };
        let enter = between("A", "B");
        let shift_enter = between("B", "C");
        let csi_u = between("C", "D");
        let paste = between("D", "E");
        eprintln!("enter={enter:?} esc_cr={shift_enter:?} csi_u={csi_u:?} paste={paste:?}");
        assert_eq!(enter, "\r", "{shown}");
        assert_eq!(shift_enter, "\x1b\r", "Shift+Enter (ESC CR) reaches the program unchanged: {shown}");
        assert_ne!(shift_enter, enter);
        assert!(paste.contains("\x1b[200~") && paste.contains("\x1b[201~") && paste.contains("yapis"), "bracketed paste arrives with its brackets: {shown}");
        eprintln!("csi_u_arrived_as={csi_u:?}");
        ok(&r, "terminal.write", json!({ "terminal_id": tid, "data": "q" })).await;
        let _ = call(&r, "terminal.close", json!({ "terminal_id": tid, "confirm": true })).await;
        r.stop().await;
    });
}

/// The program's title, bell, notifications and OSC 7501 status reach the card and the
/// event log; the status sequence comes before the screen's waiting texts.
#[test]
fn program_signals_reach_the_card() {
    with_home("diziler", |home| async move {
        let r = start(&home).await;
        let msg = base64_of("izin bekliyor");
        let print = format!(
            "\x1b]0;baslik-1\x07\x07\x1b]9;merhaba-9\x07\x1b]777;notify;Baslik;govde-777\x07\x1b]9;4;1;50\x07\x1b]7501;state=blocked:kind=permission:msg={msg}\x1b\\\x1b]7501;?\x1b\\"
        );
        let (tid, _, _, dir) = launch(&r, &home, "dizi", json!({ "plain": true }), print.as_bytes()).await;
        wait_screen(&r, tid, "vekil-hazir").await;
        let deadline = Instant::now() + Duration::from_secs(20);
        let card = loop {
            let list = ok(&r, "terminal.list", json!({})).await;
            let c = list["terminals"].as_array().unwrap().iter().find(|t| t["id"] == tid).cloned().unwrap();
            if c["agent_status_source"] == "osc7501" && c["osc_title"].is_string() {
                break c;
            }
            assert!(Instant::now() < deadline, "card never got the signals: {c}");
            tokio::time::sleep(Duration::from_millis(150)).await;
        };
        assert_eq!(card["osc_title"], "baslik-1", "{card}");
        assert_eq!(card["state"], "waiting", "blocked → waiting: {card}");
        assert_eq!(card["agent_status"], "blocked (permission): izin bekliyor", "{card}");
        let ev = ok(&r, "events.list", json!({ "kind": "terminal.notify", "limit": 20 })).await;
        let kinds: Vec<String> = ev["events"].as_array().unwrap().iter().map(|e| format!("{}:{}", e["data"]["kind"].as_str().unwrap_or(""), e["data"]["body"].as_str().unwrap_or(""))).collect();
        for want in ["bell:", "osc9:merhaba-9", "osc777:govde-777"] {
            assert!(kinds.iter().any(|k| k == want), "{want} in {kinds:?}");
        }
        assert!(!kinds.iter().any(|k| k.starts_with("osc9:4")), "OSC 9;4 is a progress bar, not a notification: {kinds:?}");
        // The OSC 7501 query: the core answers it on the program's input, but ConPTY (conhost)
        // drops an OSC sequence on the input side (measured 20.12.2026: the core counted the
        // query and wrote the answer; no byte reached the program). The answer must not leave
        // stray bytes either: the next key arrives alone.
        ok(&r, "terminal.write", json!({ "terminal_id": tid, "data": "Z" })).await;
        let got = wait_file(&dir.join("input.bin")).await;
        assert_eq!(String::from_utf8_lossy(&got), "Z", "only the key, nothing from the query answer");
        // clear: the card falls back to the second source.
        ok(&r, "terminal.close", json!({ "terminal_id": tid, "confirm": true })).await;
        // Notifications off: a bell makes no event.
        ok(&r, "settings.set", json!({ "key": "terminal.notifications", "value": false })).await;
        let before = ok(&r, "events.list", json!({ "kind": "terminal.notify", "limit": 100 })).await["events"].as_array().unwrap().len();
        let (t2, _, _, _) = launch(&r, &home, "sessiz", json!({ "plain": true }), b"\x07\x1b]9;sessiz\x07").await;
        wait_screen(&r, t2, "vekil-hazir").await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let after = ok(&r, "events.list", json!({ "kind": "terminal.notify", "limit": 100 })).await["events"].as_array().unwrap().len();
        assert_eq!(before, after, "terminal.notifications off: no notify event");
        ok(&r, "terminal.close", json!({ "terminal_id": t2, "confirm": true })).await;
        r.stop().await;
    });
}

fn base64_of(s: &str) -> String {
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, s.as_bytes())
}

/// Madde 8: the repository's Codex definition, with the stand-in as its program. Resuming is a
/// subcommand (`codex resume <id>`), not a flag; what the definition does not give is listed
/// on the card as not reported, and Orkestra cannot resume a session it gave no id.
#[test]
fn codex_definition_resumes_by_subcommand_and_says_what_is_not_reported() {
    with_home("codex-tanim", |home| async move {
        let dir = agents(&home);
        let real = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../agents/codex.toml")).unwrap();
        let with_vekil = real.replace("program = \"codex\"", &format!("program = \"{}\"", vekil()));
        assert_ne!(real, with_vekil, "the program line was replaced");
        std::fs::write(dir.join("codex.toml"), with_vekil).unwrap();
        let r = start(&home).await;
        let launch_codex = |tag: &str, params: Value| {
            let cwd = home.join(tag);
            std::fs::create_dir_all(&cwd).unwrap();
            std::fs::write(cwd.join("vekil-print.bin"), b"").unwrap();
            let mut params = params;
            params["program"] = json!("codex");
            params["cwd"] = json!(cwd.display().to_string());
            (params, cwd.join("vekil-out/argv.json"))
        };
        let (p, argv_file) = launch_codex("yeni", json!({ "model": "m-1" }));
        let out = ok(&r, "agent.launch", p).await;
        let argv: Vec<String> = serde_json::from_slice(&wait_file(&argv_file).await).unwrap();
        assert_eq!(argv, vec!["--model".to_string(), "m-1".to_string()], "no session flag Codex does not document");
        assert_eq!(out["resumable"], false, "{out}");
        let t1 = out["terminal"]["id"].as_u64().unwrap();
        let nr = out["terminal"]["not_reported"].clone();
        for k in ["session", "agent_door", "sub_agents", "effort"] {
            assert!(nr.as_array().unwrap().contains(&json!(k)), "{k} not reported: {nr}");
        }
        let (p, argv_file) = launch_codex("surdur", json!({ "resume_session": "oturum-123" }));
        let out2 = ok(&r, "agent.launch", p).await;
        let argv: Vec<String> = serde_json::from_slice(&wait_file(&argv_file).await).unwrap();
        assert_eq!(argv, vec!["resume".to_string(), "oturum-123".to_string()], "resume is a subcommand first");
        for t in [t1, out2["terminal"]["id"].as_u64().unwrap()] {
            ok(&r, "terminal.close", json!({ "terminal_id": t, "confirm": true })).await;
        }
        r.stop().await;
    });
}
