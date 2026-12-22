//! Daemon tests over the real doors (HTTP + WebSocket) with real ConPTY terminals.
//! No network beyond 127.0.0.1; each test uses its own temporary data folder.
//!
//! `registry_coverage` is registry rule (c): every registry command is invoked successfully
//! by at least one test. It reads the core's own event log, so a command that is registered
//! but never exercised turns it red.

use futures_util::{SinkExt, StreamExt};
#[path = "support/prompt.rs"]
mod prompt;

use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

#[path = "cov/mod.rs"]
mod cov;

struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_home(tag: &str) -> Home {
    let p = std::env::temp_dir().join(format!("orkestra-test-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&p).unwrap();
    Home(p)
}

/// Runs an async test body with its own runtime and data folder. The runtime is shut down
/// before the folder is removed: background tasks keep the core (and its open database)
/// alive until the runtime goes away, so removing the folder earlier leaves it behind.
fn with_home<F, Fut>(tag: &str, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let home = temp_home(tag);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(body(home.0.clone()));
    rt.shutdown_timeout(Duration::from_secs(15));
    drop(home);
}

/// Agent definitions for tests: a fake agent that stays alive and prints a marker.
fn test_agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("fake.toml"),
        concat!(
            "name = \"fake\"\ntitle = \"Fake agent\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo agent-ok cfg=%FAKE_CONFIG_DIR%\"]\n",
            "config_dir_env = \"FAKE_CONFIG_DIR\"\nusage_args = [\"/c\", \"echo usage-ok\"]\n",
            "[helper]\nargs = [\"/c\", \"echo helper-for\"]\nprompt = \"{brief}\"\n",
        ),
    )
    .unwrap();
    // Named like the real one so the agents.claude.connect_orkestra setting applies.
    std::fs::write(
        dir.join("claude.toml"),
        "name = \"claude\"\ntitle = \"Claude stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo\"]\nmcp_config_arg = \"--mcp-config\"\nusage_note = \"no quota command\"\n",
    )
    .unwrap();
    // INT-007: a resumable stand-in with permission flags per control level and the tool hook.
    std::fs::write(
        dir.join("kontrol.toml"),
        concat!(
            "name = \"kontrol\"\ntitle = \"Control stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo kontrol-ok\"]\n",
            "session_id_arg = \"--session-id\"\nresume_arg = \"--resume\"\nchild_hooks_arg = \"--settings\"\n",
            "[launch]\npermission_flag_names = [\"--perm\"]\ntool_matcher = \"*\"\nshell_tools = [\"Bash\"]\nfile_write_tools = [\"Write\"]\n",
            "[launch.permission_args]\nsorar = [\"--perm\", \"ask\"]\nkritik = [\"--perm\", \"free\"]\ntam = [\"--perm\", \"free\"]\n",
        ),
    )
    .unwrap();
    // A helper that stays open (cmd /k): something running to hand over.
    std::fs::write(dir.join("uzun.toml"), "name = \"uzun\"\ntitle = \"Long helper\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo\"]\n[helper]\nargs = [\"/k\", \"echo uzun-helper\"]\nprompt = \"{brief}\"\n").unwrap();
    dir
}

async fn start(home: &Path) -> Running {
    // Any existing file stands in for orkestra.exe: the agent door config is written for it.
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, test_agents(home), Some(cli)).await.unwrap();
    features_on(&r);
    // INT-006: agent.default_program is empty by default (first installed program); these
    // tests were written for the old default "claude", so they name it.
    r.core.write_setting_as("agent.default_program", "", Some(&serde_json::json!("claude")), "user:cli", None).unwrap();
    r
}

async fn call(r: &Running, id: &str, params: Value, actor: &str) -> Value {
    let (port, token, id, actor) = (r.port, r.token.clone(), id.to_string(), actor.to_string());
    tokio::task::spawn_blocking(move || {
        let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": actor }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
    })
    .await
    .unwrap()
}

async fn ok(r: &Running, id: &str, params: Value) -> Value {
    let v = call(r, id, params.clone(), "user:cli").await;
    assert_eq!(v["ok"], true, "{id} {params} → {v}");
    v["result"].clone()
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws_connect(r: &Running) -> Ws {
    let url = format!("ws://127.0.0.1:{}/v1/ws?token={}&actor=user:desktop", r.port, r.token);
    tokio_tungstenite::connect_async(url).await.unwrap().0
}

async fn ws_invoke(ws: &mut Ws, req: u64, id: &str, params: Value) -> Value {
    let f = json!({ "type": "invoke", "req": req, "id": id, "params": params });
    ws.send(Message::Text(f.to_string().into())).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let m = tokio::time::timeout_at(deadline.into(), ws.next()).await.expect("ws result in time").unwrap().unwrap();
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(t.as_str()).unwrap();
            if v["type"] == "result" && v["req"] == req {
                assert_eq!(v["ok"], true, "{id} → {v}");
                return v["result"].clone();
            }
        }
    }
}

/// Read binary frames of `tid` until the collected text contains `needle`.
async fn ws_wait_output(ws: &mut Ws, tid: u32, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut text = String::new();
    while !text.contains(needle) {
        let m = tokio::time::timeout_at(deadline.into(), ws.next())
            .await
            .unwrap_or_else(|_| panic!("no {needle:?} in terminal {tid} output: {text:?}"))
            .unwrap()
            .unwrap();
        if let Message::Binary(b) = m {
            if b.len() >= 4 && u32::from_le_bytes([b[0], b[1], b[2], b[3]]) == tid {
                text.push_str(&String::from_utf8_lossy(&b[4..]));
            }
        }
    }
    text
}

async fn wait_screen(r: &Running, tid: u64, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let v = ok(r, "terminal.read", json!({ "terminal_id": tid, "lines": 100 })).await;
        let text = v["text"].as_str().unwrap_or("").to_string();
        if text.contains(needle) {
            return text;
        }
        assert!(Instant::now() < deadline, "screen of terminal {tid} never showed {needle:?}: {text:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn git(dir: &Path, args: &[&str]) {
    let st = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(st.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&st.stderr));
}

#[test]
fn registry_coverage() {
    with_home("coverage", |home| async move {
        let r = start(&home).await;

        // Discovery and settings.
        ok(&r, "app.info", json!({})).await;
        let s = ok(&r, "command.search", json!({ "query": "yazı boyutu" })).await;
        assert_eq!(s["results"][0]["id"], "terminal.font_size");
        ok(&r, "command.describe", json!({ "id": "terminal.open" })).await;
        ok(&r, "guide.render", json!({ "topic": "terminal" })).await;
        ok(&r, "settings.list", json!({ "prefix": "terminal." })).await;
        ok(&r, "settings.set", json!({ "key": "terminal.font_size", "value": 17 })).await;
        ok(&r, "settings.get", json!({ "key": "terminal.font_size" })).await;
        ok(&r, "settings.history", json!({})).await;
        ok(&r, "settings.undo", json!({})).await;
        ok(&r, "settings.reset", json!({ "key": "terminal.font_size" })).await;
        ok(&r, "events.list", json!({ "limit": 5 })).await;

        // Projects and worktrees on a throwaway repository inside the test folder.
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "init"]);
        let p = ok(&r, "project.add", json!({ "path": repo.display().to_string() })).await;
        let pid = p["project"]["project_id"].as_str().unwrap().to_string();
        ok(&r, "project.list", json!({})).await;
        ok(&r, "project.open", json!({ "project_id": pid })).await;
        let wt = ok(&r, "worktree.create", json!({ "project_id": pid, "branch": "is/deneme" })).await;
        let wt_path = wt["worktree"]["path"].as_str().unwrap().to_string();
        let list = ok(&r, "worktree.list", json!({ "project_id": pid })).await;
        assert_eq!(list["worktrees"].as_array().unwrap().len(), 2, "{list}");
        ok(&r, "worktree.status", json!({ "project_id": pid, "path": wt_path })).await;

        // project.root (K11): from a folder inside the worktree to the main project.
        let sub = Path::new(&wt_path).join("alt");
        std::fs::create_dir_all(&sub).unwrap();
        let root = ok(&r, "project.root", json!({ "path": sub.display().to_string() })).await;
        let repo_s = repo.display().to_string().replace('\\', "/");
        assert_eq!(root["root"], json!(repo_s), "{root}");
        assert_eq!(root["worktree_root"], json!(wt_path), "{root}");
        assert_eq!(root["is_worktree"], true);
        assert_eq!(root["project_id"], json!(pid));
        let root = ok(&r, "project.root", json!({ "path": repo_s })).await;
        assert_eq!((root["root"].clone(), root["is_worktree"].clone()), (json!(repo_s), json!(false)), "{root}");
        let plain = home.join("duz-klasor");
        std::fs::create_dir_all(&plain).unwrap();
        let root = ok(&r, "project.root", json!({ "path": plain.display().to_string() })).await;
        // The test folder is in %TEMP%, outside any repository.
        assert_eq!(root["root"], Value::Null, "{root}");

        // worktree.diff (S7): one changed tracked file and one new file in the worktree.
        std::fs::write(Path::new(&wt_path).join("a.txt"), "bir\niki\n").unwrap();
        git(Path::new(&wt_path), &["add", "a.txt"]);
        git(Path::new(&wt_path), &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "a"]);
        std::fs::write(Path::new(&wt_path).join("a.txt"), "bir\nuc\ndort\n").unwrap();
        std::fs::write(Path::new(&wt_path).join("yeni.txt"), "x\ny\nz\n").unwrap();
        let df = ok(&r, "worktree.diff", json!({ "project_id": pid, "path": wt_path })).await;
        let files = df["files"].as_array().unwrap();
        let a = files.iter().find(|f| f["path"] == "a.txt").expect("a.txt in diff");
        assert_eq!((a["added"].as_u64(), a["removed"].as_u64()), (Some(2), Some(1)), "{df}");
        let n = files.iter().find(|f| f["path"] == "yeni.txt").expect("yeni.txt in diff");
        assert_eq!((n["status"].as_str(), n["added"].as_u64()), (Some("??"), Some(3)), "{df}");
        assert_eq!((df["added"].as_u64(), df["removed"].as_u64()), (Some(5), Some(1)), "{df}");
        let df = ok(&r, "worktree.diff", json!({ "project_id": pid, "path": wt_path, "file": "a.txt" })).await;
        let patch = df["patch"].as_str().unwrap();
        assert!(patch.contains("\n+uc\n") && patch.contains("\n-iki\n"), "{patch}");
        let df = ok(&r, "worktree.diff", json!({ "project_id": pid, "path": wt_path, "base": "main" })).await;
        assert!(df["files"].as_array().unwrap().iter().any(|f| f["path"] == "a.txt" && f["status"] == "A"), "base main: {df}");
        let df = ok(&r, "worktree.diff", json!({ "project_id": pid, "path": wt_path, "file": "yeni.txt", "max_bytes": 1024 })).await;
        assert!(df["patch"].as_str().unwrap().contains("+z"), "{df}");
        let e = call(&r, "worktree.diff", json!({ "project_id": pid, "path": wt_path, "base": "--output=x" }), "user:cli").await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");

        // terminal.identity (K7): the variables reach the program; the identity comes from the core.
        let it = ok(&r, "terminal.open", json!({ "shell": "cmd", "project_id": pid, "cwd": wt_path, "title": "kimlik", "cols": 400 })).await;
        let itid = it["terminal"]["id"].as_u64().unwrap();
        ok(&r, "terminal.write", json!({ "terminal_id": itid, "data": "echo id=%ORKESTRA_TERMINAL_ID% p=%ORKESTRA_PROJECT_ID% w=%ORKESTRA_WORKTREE%\r" })).await;
        wait_screen(&r, itid, &format!("id={itid} p={pid} w={wt_path}")).await;
        let idn = ok(&r, "terminal.identity", json!({ "terminal_id": itid })).await;
        assert_eq!(idn["project_id"], json!(pid), "{idn}");
        assert_eq!(idn["worktree"]["path"], json!(wt_path), "{idn}");
        assert_eq!(idn["worktree"]["main_root"], json!(repo_s), "{idn}");
        assert_eq!(idn["worktree"]["branch"], "is/deneme", "{idn}");
        assert_eq!(idn["env"]["ORKESTRA_TERMINAL_ID"], json!(itid.to_string()), "{idn}");
        let e = call(&r, "terminal.identity", json!({}), "user:cli").await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");
        let closed = ok(&r, "terminal.close", json!({ "terminal_id": itid, "confirm": true })).await;
        assert_eq!(closed["closed"], true, "{closed}");
        assert_eq!(closed["processes_left"], 0, "{closed}");
        assert!(closed["processes"].as_u64().unwrap() >= 1, "{closed}");

        ok(&r, "worktree.remove", json!({ "project_id": pid, "path": wt_path, "confirm": true, "force": true })).await;

        // Terminals.
        let t = ok(&r, "terminal.open", json!({ "shell": "cmd", "project_id": pid, "title": "t1" })).await;
        let tid = t["terminal"]["id"].as_u64().unwrap();
        ok(&r, "terminal.list", json!({ "project_id": pid })).await;
        ok(&r, "terminal.write", json!({ "terminal_id": tid, "data": "echo scenario-ok\r" })).await;
        wait_screen(&r, tid, "scenario-ok").await;
        ok(&r, "terminal.resize", json!({ "terminal_id": tid, "cols": 100, "rows": 40 })).await;
        ok(&r, "terminal.rename", json!({ "terminal_id": tid, "title": "renamed" })).await;
        let mut ws = ws_connect(&r).await;
        ws_invoke(&mut ws, 1, "events.subscribe", json!({})).await;
        ws_invoke(&mut ws, 2, "terminal.attach", json!({ "terminal_id": tid })).await;
        ws_wait_output(&mut ws, tid as u32, "scenario-ok").await; // replay
        ws_invoke(&mut ws, 3, "terminal.detach", json!({ "terminal_id": tid })).await;

        // Accounts (K8): a folder handed over by environment variable.
        let acc = home.join("hesap-is");
        std::fs::create_dir_all(&acc).unwrap();
        let acc_s = acc.display().to_string().replace('\\', "/");
        ok(&r, "account.add", json!({ "name": "is", "path": acc_s, "program": "fake" })).await;
        let e = call(&r, "account.add", json!({ "name": "is", "path": acc_s, "program": "fake" }), "user:cli").await;
        assert_eq!(e["error"]["code"], "conflict", "{e}");
        let e = call(&r, "account.add", json!({ "name": "yok", "path": home.join("yok").display().to_string(), "program": "fake" }), "user:cli").await;
        assert_eq!(e["error"]["code"], "not_found", "{e}");
        let e = call(&r, "account.add", json!({ "name": "c", "path": acc_s, "program": "claude" }), "user:cli").await;
        assert_eq!(e["error"]["code"], "bad_params", "the stand-in claude has no config_dir_env: {e}");
        let sel = ok(&r, "account.select", json!({ "name": "is", "program": "fake" })).await;
        assert_eq!((sel["selected"].clone(), sel["previous"].clone(), sel["env"].clone()), (json!("is"), Value::Null, json!("FAKE_CONFIG_DIR")));
        let l = ok(&r, "account.list", json!({ "program": "fake" })).await;
        assert_eq!(l["selected"]["fake"], "is", "{l}");
        assert_eq!(l["accounts"][0]["folder_exists"], true, "{l}");

        // Usage (K12): an official command is read verbatim; without one, "cannot read" and why.
        let u = ok(&r, "usage.read", json!({ "program": "fake" })).await;
        assert_eq!(u["readable"], true, "{u}");
        assert!(u["output"].as_str().unwrap().contains("usage-ok"), "{u}");
        let u = ok(&r, "usage.read", json!({ "program": "claude" })).await;
        assert_eq!(u["readable"], false, "{u}");
        assert_eq!(u["output"], Value::Null, "no invented numbers: {u}");
        assert!(u["reason"].as_str().unwrap().contains("no quota command"), "{u}");

        // Agents.
        let agents = ok(&r, "agent.list", json!({})).await;
        assert!(agents["agents"].as_array().unwrap().iter().any(|a| a["name"] == "fake" && a["available"] == true), "{agents}");
        let a = ok(&r, "agent.launch", json!({ "program": "fake", "project_id": pid })).await;
        let atid = a["terminal"]["id"].as_u64().unwrap();
        assert!(a["session_id"].as_str().unwrap().len() >= 32);
        assert_eq!(a["account"], "is", "{a}");
        wait_screen(&r, atid, &format!("agent-ok cfg={acc_s}")).await;
        // Card status (S6): a running agent with no pending approval.
        let l = ok(&r, "terminal.list", json!({})).await;
        let card = l["terminals"].as_array().unwrap().iter().find(|t| t["id"] == atid).unwrap().clone();
        assert_eq!((card["state"].clone(), card["pending_approvals"].clone()), (json!("running"), json!(0)), "{card}");

        // Agent door (K15): connected by default, off with agents.claude.connect_orkestra = false.
        let c1 = ok(&r, "agent.launch", json!({ "program": "claude" })).await;
        assert_eq!(c1["orkestra_connected"], true, "{c1}");
        let args: Vec<&str> = c1["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
        let at = args.iter().position(|a| *a == "--mcp-config").expect("--mcp-config passed");
        let cfg: Value = serde_json::from_str(&std::fs::read_to_string(args[at + 1]).unwrap()).unwrap();
        assert_eq!(cfg["mcpServers"]["orkestra"]["args"], json!(["mcp"]), "{cfg}");
        assert!(Path::new(args[at + 1]).starts_with(&home), "the config lives in Orkestra's data folder");
        ok(&r, "settings.set", json!({ "key": "agents.claude.connect_orkestra", "value": false })).await;
        let c2 = ok(&r, "agent.launch", json!({ "program": "claude" })).await;
        assert_eq!(c2["orkestra_connected"], false, "{c2}");
        assert!(!c2["args"].as_array().unwrap().iter().any(|a| a == "--mcp-config"), "{c2}");
        for t in [&c1, &c2] {
            ok(&r, "terminal.close", json!({ "terminal_id": t["terminal"]["id"], "confirm": true })).await;
        }
        ok(&r, "agent.status.set", json!({ "terminal_id": atid, "status": "testler koşuyor" })).await;
        let l = ok(&r, "terminal.list", json!({})).await;
        assert!(l["terminals"].as_array().unwrap().iter().any(|t| t["agent_status"] == "testler koşuyor"));

        // Approval: an agent asks to close a terminal; the user denies, then the terminal is closed by the user.
        let (port, token) = (r.port, r.token.clone());
        let asker = format!("agent:{}", a["session_id"].as_str().unwrap());
        let agent_call = tokio::task::spawn_blocking(move || {
            let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                .header("Authorization", &format!("Bearer {token}"))
                .send_json(json!({ "id": "terminal.close", "params": { "terminal_id": atid }, "actor": asker }))
                .unwrap();
            serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
        });
        let approval_id = loop {
            let l = ok(&r, "approval.list", json!({})).await;
            if let Some(a) = l["approvals"].as_array().and_then(|a| a.first()) {
                break a["approval_id"].as_str().unwrap().to_string();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        // While the approval waits, the asking agent's card says "waiting" with 1 pending approval.
        let l = ok(&r, "terminal.list", json!({})).await;
        let card = l["terminals"].as_array().unwrap().iter().find(|t| t["id"] == atid).unwrap().clone();
        assert_eq!((card["state"].clone(), card["pending_approvals"].clone()), (json!("waiting"), json!(1)), "{card}");
        ok(&r, "approval.respond", json!({ "approval_id": approval_id, "approve": false })).await;
        let denied = agent_call.await.unwrap();
        assert_eq!(denied["error"]["code"], "denied", "{denied}");
        ok(&r, "terminal.close", json!({ "terminal_id": atid, "confirm": true })).await;
        ok(&r, "terminal.close", json!({ "terminal_id": tid, "confirm": true })).await;
        // Adım 2: helper.* and usage.report (a fake helper that ends at once).
        let brief = home.join("kapsama-brif.md");
        std::fs::write(&brief, "0\n").unwrap();
        let h = ok(&r, "helper.start", json!({ "name": "kapsama", "brief": brief.display().to_string(), "program": "fake" })).await;
        let hid = h["helper"]["helper_id"].as_str().unwrap().to_string();
        let l = ok(&r, "helper.list", json!({})).await;
        assert!(l["helpers"].as_array().unwrap().iter().any(|c| c["helper_id"] == hid.as_str()), "{l}");
        ok(&r, "helper.result", json!({ "helper_id": hid })).await;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let st = call(&r, "helper.stop", json!({ "helper_id": hid, "confirm": true }), "user:cli").await;
            if st["ok"] == true || st["error"]["code"] == "conflict" {
                if st["ok"] != true {
                    // It ended first: stop a long one instead so helper.stop has a success.
                    std::fs::write(&brief, "0\n").unwrap();
                    let h2 = ok(&r, "helper.start", json!({ "name": "kapsama2", "brief": brief.display().to_string(), "program": "claude" })).await;
                    ok(&r, "helper.stop", json!({ "helper_id": h2["helper"]["helper_id"], "confirm": true })).await;
                    ok(&r, "helper.remove", json!({ "helper_id": h2["helper"]["helper_id"] })).await;
                }
                break;
            }
            assert!(Instant::now() < deadline, "{st}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        ok(&r, "helper.remove", json!({ "helper_id": hid })).await;
        ok(&r, "usage.report", json!({ "program": "fake", "account": "is", "rate_limits": { "five_hour": { "used_percentage": 10 } } })).await;
        ok(&r, "usage.limit_clear", json!({ "program": "fake", "account": "is" })).await;
        let u = ok(&r, "usage.read", json!({ "program": "fake" })).await;
        assert_eq!(u["source"], "status_line", "{u}");
        ok(&r, "account.select", json!({ "name": "", "program": "fake" })).await;
        let rm = ok(&r, "account.remove", json!({ "name": "is", "program": "fake" })).await;
        assert_eq!(rm["was_selected"], false, "{rm}");
        assert!(acc.is_dir(), "removing an account must not touch its folder");
        ok(&r, "project.remove", json!({ "project_id": pid })).await;

        // A program's permission question waits for the user; approved, it allows.
        let ask = self::agent_call(&r, "agent.permission.ask", json!({ "request": { "soru": "kapsama" } }));
        let list = wait_approvals(&r, 1).await;
        ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": true })).await;
        assert_eq!(ask.await.unwrap()["result"]["behavior"], "allow");

        // Adım 3: handover, notices and the shared kit (a temporary kit file in this home).
        let long = ok(&r, "helper.start", json!({ "name": "devir-kapsama", "brief": brief.display().to_string(), "program": "uzun" })).await;
        let hv = ok(&r, "helper.handover", json!({ "helper_id": long["helper"]["helper_id"], "target": "fake", "confirm": true })).await;
        assert_eq!(hv["from"]["state"], "handed_over", "{hv}");
        let nl = ok(&r, "notice.list", json!({ "kind": "handover" })).await;
        assert_eq!(nl["notices"].as_array().unwrap().len(), 1, "{nl}");
        ok(&r, "notice.close", json!({ "all": true })).await;
        let src = home.join("kit-kaynak.md");
        std::fs::write(&src, "kural\n").unwrap();
        let fwd = |p: &Path| p.display().to_string().replace('\\', "/");
        std::fs::write(
            home.join("donanim.toml"),
            format!("[[item]]\nid = \"k\"\nkind = \"rule\"\nsource = \"{}\"\ncompare = \"file\"\n[item.targets]\nfake = \"{}\"\n", fwd(&src), fwd(&home.join("ev-fake/AGENTS.md"))),
        )
        .unwrap();
        assert_eq!(ok(&r, "kit.status", json!({})).await["programs"]["fake"]["state"], "different");
        let ks = ok(&r, "kit.sync", json!({ "program": "fake", "confirm": true })).await;
        assert_eq!(ks["status"]["state"], "same", "{ks}");
        ok(&r, "kit.restore", json!({ "backup": ks["backup"], "confirm": true })).await;
        assert!(!home.join("ev-fake/AGENTS.md").exists(), "restore removes what the sync created");
        // Adım 4: devices, remote access, the agent tree, sign-in record, connector status.
        ok(&r, "remote.status", json!({})).await;
        let code = ok(&r, "device.pair.start", json!({ "scope": "gor" })).await;
        ok(&r, "device.pair.cancel", json!({})).await;
        let code2 = ok(&r, "device.pair.start", json!({ "scope": "gor" })).await;
        assert_ne!(code["code"], code2["code"]);
        let dev = ok(&r, "device.pair.claim", json!({ "code": code2["code"], "name": "kapsama" })).await;
        ok(&r, "device.list", json!({})).await;
        ok(&r, "device.rename", json!({ "device_id": dev["device_id"], "name": "kapsama-2" })).await;
        ok(&r, "device.revoke", json!({ "device_id": dev["device_id"], "confirm": true })).await;
        ok(&r, "telegram.status", json!({})).await;
        *r.daemon.run_key.lock().unwrap() = format!("Software\\OrkestraTest-coverage-{}\\Run", std::process::id());
        r.core.write_setting_as("autostart.enabled", "", Some(&json!(true)), "user:cli", None).unwrap();
        ok(&r, "app.autostart.status", json!({})).await;
        ok(&r, "app.autostart.enable", json!({})).await;
        ok(&r, "app.autostart.disable", json!({})).await;
        let _ = orkestra_daemon::netaddr::reg_delete_tree(&format!("Software\\OrkestraTest-coverage-{}", std::process::id()));
        let han = ok(&r, "han.open", json!({})).await;
        let htid = han["terminal"]["id"].as_u64().unwrap();
        ok(&r, "han.show", json!({})).await;
        let report = json!({ "id": "agent.child.report", "params": { "event": "started", "child_id": "alt-1", "name": "Explore" }, "actor": "user:cli" });
        let (line, out) = curl_line(&r, &home, "child", &report);
        ok(&r, "terminal.write", json!({ "terminal_id": htid, "data": line })).await;
        let deadline = Instant::now() + Duration::from_secs(15);
        while !out.is_file() || std::fs::read_to_string(&out).unwrap_or_default().is_empty() {
            assert!(Instant::now() < deadline, "the child report never answered");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let ans: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
        assert_eq!(ans["ok"], true, "{ans}");
        let tree = ok(&r, "tree.show", json!({})).await;
        assert_eq!(tree["han"]["subagents"][0]["child_id"], "alt-1", "{tree}");
        // Bildirim yolu: the hook notification from the terminal itself answers ok and emits.
        let notify = json!({ "id": "agent.notify.report", "params": { "message": "kapsama", "notification_type": "idle_prompt" }, "actor": "user:cli" });
        let (line, out) = curl_line(&r, &home, "notify", &notify);
        ok(&r, "terminal.write", json!({ "terminal_id": htid, "data": line })).await;
        let deadline = Instant::now() + Duration::from_secs(15);
        while !out.is_file() || std::fs::read_to_string(&out).unwrap_or_default().is_empty() {
            assert!(Instant::now() < deadline, "the notify report never answered");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let ans: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
        assert_eq!((ans["ok"].clone(), ans["result"]["emitted"].clone()), (json!(true), json!(true)), "{ans}");

        // Adım 5a: every new command (tests/cov/*.rs).
        cov::run_all(&r, &home).await;

        for t in ok(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap() {
            ok(&r, "terminal.close", json!({ "terminal_id": t["id"], "confirm": true })).await;
        }

        // Rule (c): compare successful invokes in the event log with the registry.
        let invoked: Vec<String> = r
            .core
            .store
            .with_conn(|c| {
                let mut st = c.prepare("SELECT DISTINCT command_id FROM events WHERE kind = 'command.invoked' AND ok = 1")?;
                let rows = st.query_map([], |row| row.get(0))?;
                rows.collect()
            })
            .unwrap();
        // app.shutdown is the last call; it is checked below. A successful update.install also stops the core:
        // tests/guncelleme.rs runs it.
        let missing: Vec<&String> = r.core.registry.ids().filter(|id| *id != "app.shutdown" && *id != "update.install" && !invoked.contains(id)).collect();
        assert!(!invoked.is_empty(), "compared zero invokes");
        assert!(missing.is_empty(), "registry commands never invoked successfully by a test: {missing:?}");

        let core = r.core.clone();
        ok(&r, "app.shutdown", json!({ "confirm": true })).await;
        tokio::time::timeout(Duration::from_secs(10), r.wait()).await.expect("core stops after app.shutdown");
        let n: i64 = core
            .store
            .with_conn(|c| c.query_row("SELECT COUNT(*) FROM events WHERE command_id = 'app.shutdown' AND ok = 1", [], |row| row.get(0)))
            .unwrap();
        assert_eq!(n, 1);
    });
}

#[test]
fn two_clients_share_one_terminal() {
    with_home("two", |home| async move {
        let r = start(&home).await;
        let t = ok(&r, "terminal.open", json!({ "shell": "cmd" })).await;
        let tid = t["terminal"]["id"].as_u64().unwrap() as u32;
        let mut a = ws_connect(&r).await;
        let mut b = ws_connect(&r).await;
        ws_invoke(&mut a, 1, "terminal.attach", json!({ "terminal_id": tid })).await;
        ws_invoke(&mut b, 1, "terminal.attach", json!({ "terminal_id": tid })).await;
        // Client A types; both clients see the output.
        let mut frame = tid.to_le_bytes().to_vec();
        frame.extend_from_slice(b"echo shared-%COMPUTERNAME%-ok\r");
        a.send(Message::Binary(frame.into())).await.unwrap();
        // The needle exists only after cmd expands the variable, not in the typed echo.
        let needle = format!("shared-{}-ok", std::env::var("COMPUTERNAME").unwrap());
        ws_wait_output(&mut a, tid, &needle).await;
        ws_wait_output(&mut b, tid, &needle).await;
        // A client that is not attached cannot type into the terminal.
        let mut c = ws_connect(&r).await;
        let mut frame = tid.to_le_bytes().to_vec();
        frame.extend_from_slice(b"echo intruder-xyz\r");
        c.send(Message::Binary(frame.into())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(800)).await;
        let screen = ok(&r, "terminal.read", json!({ "terminal_id": tid, "lines": 50 })).await;
        assert!(!screen["text"].as_str().unwrap().contains("intruder-xyz"), "unattached client typed into the terminal");
        ok(&r, "terminal.close", json!({ "terminal_id": tid, "confirm": true })).await;
        r.stop().await;
    });
}

#[test]
fn token_and_actor_are_enforced() {
    with_home("auth", |home| async move {
        let r = start(&home).await;
        let port = r.port;
        let status = tokio::task::spawn_blocking(move || {
            match ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                .header("Authorization", "Bearer wrong")
                .send_json(json!({ "id": "app.info" }))
            {
                Err(ureq::Error::StatusCode(c)) => c,
                Ok(r) => r.status().as_u16(),
                Err(e) => panic!("{e}"),
            }
        })
        .await
        .unwrap();
        assert_eq!(status, 401);
        let v = call(&r, "app.info", json!({}), "root").await;
        assert_eq!(v["error"]["code"], "bad_actor");
        let v = call(&r, "terminal.attach", json!({ "terminal_id": 1 }), "user:cli").await;
        assert_eq!(v["error"]["code"], "bad_params", "ws-only command over HTTP");
        r.stop().await;
    });
}

#[test]
fn terminals_come_back_after_restart() {
    with_home("restore", |home| async move {
        let r = start(&home).await;
        let t = ok(&r, "terminal.open", json!({ "shell": "cmd", "title": "kalici" })).await;
        let tid = t["terminal"]["id"].as_u64().unwrap();
        r.stop().await;
        let r = start(&home).await;
        assert_eq!(r.restored, 1);
        let l = ok(&r, "terminal.list", json!({})).await;
        let t = &l["terminals"][0];
        assert_eq!(t["id"].as_u64().unwrap(), tid);
        assert_eq!(t["title"], "kalici");
        ok(&r, "terminal.close", json!({ "terminal_id": tid, "confirm": true })).await;
        r.stop().await;
        let r = start(&home).await;
        assert_eq!(r.restored, 0, "a closed terminal must not come back");
        r.stop().await;
    });
}

#[test]
fn second_instance_is_refused() {
    let home = temp_home("lock");
    let first = match orkestra_daemon::home::acquire_lock(&home.0).unwrap() {
        orkestra_daemon::home::LockResult::Acquired(l) => l,
        _ => panic!("first lock must succeed"),
    };
    assert!(matches!(orkestra_daemon::home::acquire_lock(&home.0).unwrap(), orkestra_daemon::home::LockResult::AlreadyRunning));
    drop(first);
    assert!(matches!(orkestra_daemon::home::acquire_lock(&home.0).unwrap(), orkestra_daemon::home::LockResult::Acquired(_)));
}

/// Starts an agent call over HTTP in the background (it may wait for an approval).
fn agent_call(r: &Running, id: &str, params: Value) -> tokio::task::JoinHandle<Value> {
    let (port, token, id) = (r.port, r.token.clone(), id.to_string());
    tokio::task::spawn_blocking(move || {
        let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": "agent:wait-test" }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
    })
}

/// Polls approval.list until it holds `n` entries; returns them.
async fn wait_approvals(r: &Running, n: usize) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(10);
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

/// Karar 6: while an agent's call waits for approval, approval.list shows it; approving runs
/// the call, denying returns `denied` and leaves the value alone.
#[test]
fn pending_approval_is_listed_while_the_agent_waits() {
    with_home("approval-wait", |home| async move {
        let r = start(&home).await;
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "sorar" })).await;

        let call = agent_call(&r, "settings.set", json!({ "key": "terminal.font_size", "value": 20 }));
        let list = wait_approvals(&r, 1).await;
        assert_eq!(list[0]["command_id"], "settings.set");
        assert_eq!(list[0]["actor"], "agent:wait-test");
        assert!(!call.is_finished(), "the agent call must still be waiting");
        ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": true })).await;
        let done = call.await.unwrap();
        assert_eq!(done["ok"], true, "{done}");
        assert_eq!(ok(&r, "settings.get", json!({ "key": "terminal.font_size" })).await["value"], 20);
        wait_approvals(&r, 0).await;

        let call = agent_call(&r, "settings.set", json!({ "key": "terminal.font_size", "value": 24 }));
        let list = wait_approvals(&r, 1).await;
        ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": false })).await;
        let done = call.await.unwrap();
        assert_eq!(done["error"]["code"], "denied", "{done}");
        assert_eq!(ok(&r, "settings.get", json!({ "key": "terminal.font_size" })).await["value"], 20);
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// Adım 2 (şef ve ajanlar)
// ---------------------------------------------------------------------------------------------

/// A stand-in agent program named `claude` (so agents.claude.tiers applies): PowerShell runs
/// a script that prints every argument it got ("fake-args: …"). As a helper (`--task
/// <brief>;<result>`) it follows the task file: line 1 is the exit code, "sleep N" waits,
/// "write X" writes X to the result file. Without a task it stays alive for 120 s.
fn step2_agents(home: &Path) -> PathBuf {
    let dir = home.join("agents2");
    std::fs::create_dir_all(&dir).unwrap();
    let script = home.join("fake-agent.ps1");
    std::fs::write(
        &script,
        r#"Write-Output ("fake-args: " + ($args -join ' '))
$i = [array]::IndexOf($args, '--task')
if ($i -ge 0) {
  $parts = $args[$i + 1] -split ';'
  $lines = @(Get-Content -LiteralPath $parts[0])
  foreach ($l in $lines) {
    if ($l -like 'sleep *') { Start-Sleep -Seconds ([int]$l.Substring(6)) }
    if ($l -like 'write *') { Set-Content -LiteralPath $parts[1] -Value $l.Substring(6) }
  }
  exit [int]$lines[0]
}
Start-Sleep -Seconds 120
"#,
    )
    .unwrap();
    let script_s = script.display().to_string().replace('\\', "/");
    std::fs::write(
        dir.join("claude.toml"),
        format!(
            "name = \"claude\"\ntitle = \"Claude stand-in\"\nprogram = \"powershell.exe\"\nargs = [\"-NoProfile\", \"-ExecutionPolicy\", \"Bypass\", \"-File\", \"{script_s}\"]\nmodel_arg = \"--model\"\neffort_arg = \"--effort\"\n[helper]\nargs = [\"--task\"]\nprompt = \"{{brief}};{{result}}\"\n"
        ),
    )
    .unwrap();
    // Han kararı 5: a helper whose permission comes from its definition (data), like the real
    // claude.toml; and one whose table misses modes and that has no agent door.
    std::fs::write(
        dir.join("perm.toml"),
        format!(
            "name = \"perm\"\ntitle = \"Permission stand-in\"\nprogram = \"powershell.exe\"\nargs = [\"-NoProfile\", \"-ExecutionPolicy\", \"Bypass\", \"-File\", \"{script_s}\"]\nmcp_config_arg = \"--mcp-config\"\n[helper]\nargs = [\"--task\"]\nprompt = \"{{brief}};{{result}}\"\nadd_dir_arg = \"--add-dir\"\n[helper.permission_args]\nsorar = [\"--permission-mode\", \"manual\", \"--permission-prompt-tool\", \"{{permission_tool}}\"]\nprogram = [\"--permission-mode\", \"auto\", \"--permission-prompt-tool\", \"{{permission_tool}}\"]\nkritik = [\"--permission-mode\", \"bypassPermissions\"]\ntam = [\"--permission-mode\", \"bypassPermissions\"]\n"
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("perm-eksik.toml"),
        format!(
            "name = \"perm-eksik\"\ntitle = \"Missing modes\"\nprogram = \"powershell.exe\"\nargs = [\"-NoProfile\", \"-File\", \"{script_s}\"]\n[helper]\nargs = [\"--task\"]\nprompt = \"{{brief}};{{result}}\"\n[helper.permission_args]\nsorar = [\"--permission-mode\", \"manual\", \"--permission-prompt-tool\", \"{{permission_tool}}\"]\n"
        ),
    )
    .unwrap();
    // An agent that starts 3 child processes (karar 7: the card counts the whole tree).
    std::fs::write(
        dir.join("agac.toml"),
        "name = \"agac\"\ntitle = \"Tree stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"start /b ping -n 120 127.0.0.1 >nul & start /b ping -n 120 127.0.0.1 >nul & start /b ping -n 120 127.0.0.1 >nul & echo agac-ok\"]\n",
    )
    .unwrap();
    // A plain agent (chief stand-in) that stays open as a cmd prompt.
    std::fs::write(dir.join("chief.toml"), "name = \"chief\"\ntitle = \"Chief stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo chief-ok\"]\n").unwrap();
    dir
}

async fn start2(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, step2_agents(home), Some(cli)).await.unwrap();
    features_on(&r);
    // INT-006: agent.default_program is empty by default (first installed program); these
    // tests were written for the old default "claude", so they name it.
    r.core.write_setting_as("agent.default_program", "", Some(&serde_json::json!("claude")), "user:cli", None).unwrap();
    r
}

fn card_of(list: &Value, key: &str, field: &str, id: &Value) -> Value {
    list[key].as_array().unwrap().iter().find(|t| &t[field] == id).cloned().unwrap_or(Value::Null)
}

async fn helper_card(r: &Running, helper_id: &str) -> Value {
    let l = ok(r, "helper.list", json!({})).await;
    card_of(&l, "helpers", "helper_id", &json!(helper_id))
}

/// Waits until the core recorded the helper's end (its result source is set).
async fn wait_helper_settled(r: &Running, helper_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let c = helper_card(r, helper_id).await;
        if !c["result_source"].is_null() {
            return c;
        }
        assert!(Instant::now() < deadline, "helper {helper_id} never settled: {c}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_file(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(t) = std::fs::read_to_string(path) {
            if !t.trim().is_empty() {
                return t;
            }
        }
        assert!(Instant::now() < deadline, "{} never appeared", path.display());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Writes `body` to a file and returns the curl command line (typed into a cmd terminal)
/// that POSTs it to the core and stores the answer in `out`.
fn curl_line(r: &Running, home: &Path, tag: &str, body: &Value) -> (String, PathBuf) {
    let body_file = home.join(format!("body-{tag}.json"));
    std::fs::write(&body_file, body.to_string()).unwrap();
    let out = home.join(format!("out-{tag}.json"));
    let line = format!(
        "C:\\Windows\\System32\\curl.exe -s -o \"{}\" -H \"Authorization: Bearer {}\" -H \"Content-Type: application/json\" --data-binary \"@{}\" http://127.0.0.1:{}/v1/invoke\r",
        out.display(),
        r.token,
        body_file.display(),
        r.port
    );
    (line, out)
}

/// MIMARI §5 (Han kararı 1) and AC-010: a process inside an agent terminal that declares itself
/// the user is still the agent; a destructive call waits for approval. The same call from a
/// plain terminal is a user call. The WebSocket door follows the same rule. Han kararı 2: the
/// agent's own status line passes at once in `sorar`, other writes wait.
#[test]
fn caller_identity_comes_from_the_process_tree() {
    with_home("identity", |home| async move {
        let r = start(&home).await;
        let agent = ok(&r, "agent.launch", json!({ "program": "fake" })).await;
        let atid = agent["terminal"]["id"].as_u64().unwrap();
        let plain = ok(&r, "terminal.open", json!({ "shell": "cmd" })).await["terminal"]["id"].as_u64().unwrap();
        let target = ok(&r, "terminal.open", json!({ "shell": "cmd", "title": "hedef" })).await["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, atid, "agent-ok").await;
        let close = json!({ "id": "terminal.close", "params": { "terminal_id": target }, "actor": "user:cli" });

        // From the agent's tree, declaring user:cli: the core calls it agent:<terminal>.
        let (line, out) = curl_line(&r, &home, "agent", &close);
        ok(&r, "terminal.write", json!({ "terminal_id": atid, "data": line })).await;
        let list = wait_approvals(&r, 1).await;
        assert_eq!(list[0]["command_id"], "terminal.close", "{list:?}");
        assert_eq!(list[0]["actor"], json!(format!("agent:{atid}")), "declared user:cli, tree says agent: {list:?}");
        let tl = ok(&r, "terminal.list", json!({})).await;
        let card = card_of(&tl, "terminals", "id", &json!(atid));
        assert_eq!((card["state"].clone(), card["pending_approvals"].clone()), (json!("waiting"), json!(1)), "{card}");
        ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": false })).await;
        let answer: Value = serde_json::from_str(&wait_file(&out).await).unwrap();
        assert_eq!(answer["error"]["code"], "denied", "{answer}");

        // Control: the same call from a plain (non-agent) terminal is the user's: no approval,
        // the destructive command asks for confirm at once.
        let (line, out) = curl_line(&r, &home, "plain", &close);
        ok(&r, "terminal.write", json!({ "terminal_id": plain, "data": line })).await;
        let answer: Value = serde_json::from_str(&wait_file(&out).await).unwrap();
        assert_eq!(answer["error"]["code"], "approval_required", "{answer}");
        wait_approvals(&r, 0).await;
        assert!(ok(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap().iter().any(|t| t["id"] == target));

        // WebSocket door: an agent that opens the socket as user:desktop is still the agent.
        let ws_script = home.join("ws.ps1");
        std::fs::write(
            &ws_script,
            format!(
                "$ws = New-Object System.Net.WebSockets.ClientWebSocket\n$ws.ConnectAsync([Uri]'ws://127.0.0.1:{}/v1/ws?token={}&actor=user:desktop', [Threading.CancellationToken]::None).Wait()\n$b = [Text.Encoding]::UTF8.GetBytes('{{\"type\":\"invoke\",\"req\":1,\"id\":\"terminal.close\",\"params\":{{\"terminal_id\":{target}}}}}')\n$ws.SendAsync([ArraySegment[byte]]$b, 'Text', $true, [Threading.CancellationToken]::None).Wait()\nStart-Sleep -Seconds 20\n",
                r.port, r.token
            ),
        )
        .unwrap();
        ok(&r, "terminal.write", json!({ "terminal_id": atid, "data": format!("powershell -NoProfile -ExecutionPolicy Bypass -File \"{}\"\r", ws_script.display()) })).await;
        let list = wait_approvals(&r, 1).await;
        assert_eq!(list[0]["actor"], json!(format!("agent:{atid}")), "WebSocket door: {list:?}");
        ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": false })).await;
        wait_approvals(&r, 0).await;
        ok(&r, "terminal.write", json!({ "terminal_id": atid, "data": "\u{3}" })).await;

        // Han kararı 2 in `sorar`, from the agent's tree: the status line passes at once
        // (terminal id filled from the caller), another write waits for approval.
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "sorar" })).await;
        let (line, out) = curl_line(&r, &home, "status", &json!({ "id": "agent.status.set", "params": { "status": "agactan durum" }, "actor": "user:cli" }));
        ok(&r, "terminal.write", json!({ "terminal_id": atid, "data": line })).await;
        let answer: Value = serde_json::from_str(&wait_file(&out).await).unwrap();
        assert_eq!(answer["ok"], true, "{answer}");
        assert_eq!(answer["result"]["terminal_id"], json!(atid), "{answer}");
        wait_approvals(&r, 0).await;
        // Writing another terminal's card is refused.
        let (line, out) = curl_line(&r, &home, "status-other", &json!({ "id": "agent.status.set", "params": { "terminal_id": plain, "status": "x" } }));
        ok(&r, "terminal.write", json!({ "terminal_id": atid, "data": line })).await;
        let answer: Value = serde_json::from_str(&wait_file(&out).await).unwrap();
        assert_eq!(answer["error"]["code"], "denied", "{answer}");
        // Another write (settings.set) from the same tree waits for approval.
        let (line, out) = curl_line(&r, &home, "write", &json!({ "id": "settings.set", "params": { "key": "terminal.font_size", "value": 21 }, "actor": "user:cli" }));
        ok(&r, "terminal.write", json!({ "terminal_id": atid, "data": line })).await;
        let list = wait_approvals(&r, 1).await;
        assert_eq!((list[0]["command_id"].clone(), list[0]["actor"].clone()), (json!("settings.set"), json!(format!("agent:{atid}"))));
        ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": false })).await;
        let answer: Value = serde_json::from_str(&wait_file(&out).await).unwrap();
        assert_eq!(answer["error"]["code"], "denied", "{answer}");
        assert_eq!(ok(&r, "settings.get", json!({ "key": "terminal.font_size" })).await["value"], 14);
        for t in [atid, plain, target] {
            ok(&r, "terminal.close", json!({ "terminal_id": t, "confirm": true })).await;
        }
        r.stop().await;
    });
}

/// Han kararı 2 in every permission mode: agent.status.set never waits; in `sorar` another
/// write (settings.set) does wait (the agent here is a declared one, outside every tree).
#[test]
fn status_line_never_waits_for_approval() {
    with_home("status-mode", |home| async move {
        let r = start(&home).await;
        let t = ok(&r, "terminal.open", json!({ "shell": "cmd" })).await["terminal"]["id"].as_u64().unwrap();
        for mode in ["sorar", "program", "kritik", "tam"] {
            ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": mode })).await;
            let call = agent_call(&r, "agent.status.set", json!({ "terminal_id": t, "status": format!("kip {mode}") }));
            let done = tokio::time::timeout(Duration::from_secs(5), call).await.expect("status set must not wait").unwrap();
            assert_eq!(done["ok"], true, "{mode}: {done}");
            wait_approvals(&r, 0).await;
        }
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "sorar" })).await;
        let call = agent_call(&r, "settings.set", json!({ "key": "terminal.font_size", "value": 19 }));
        let list = wait_approvals(&r, 1).await;
        assert_eq!(list[0]["command_id"], "settings.set");
        ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": false })).await;
        assert_eq!(call.await.unwrap()["error"]["code"], "denied");
        ok(&r, "terminal.close", json!({ "terminal_id": t, "confirm": true })).await;
        r.stop().await;
    });
}

/// Karar 7 and AC-007: the tier table gives model and effort; the card shows exactly what the
/// process got (read back from the program's own printout); an explicit model wins; a table
/// change applies only to new launches.
#[test]
fn tier_table_gives_the_model_the_process_gets() {
    with_home("tiers", |home| async move {
        let r = start2(&home).await;
        let a = ok(&r, "agent.launch", json!({ "program": "claude", "tier": "agir" })).await;
        assert_eq!((a["model"].clone(), a["effort"].clone(), a["tier"].clone()), (json!("opus"), json!("high"), json!("agir")), "{a}");
        let atid = a["terminal"]["id"].as_u64().unwrap();
        let screen = wait_screen(&r, atid, "fake-args:").await;
        assert!(screen.contains("--model opus --effort high"), "the process got: {screen}");
        let card = card_of(&ok(&r, "terminal.list", json!({})).await, "terminals", "id", &json!(atid));
        assert_eq!((card["model"].clone(), card["effort"].clone(), card["tier"].clone()), (json!("opus"), json!("high"), json!("agir")), "{card}");

        // Explicit model wins over the tier's model; the tier's effort stays.
        let b = ok(&r, "agent.launch", json!({ "program": "claude", "tier": "arama", "model": "ozel-model" })).await;
        let btid = b["terminal"]["id"].as_u64().unwrap();
        assert!(wait_screen(&r, btid, "fake-args:").await.contains("--model ozel-model --effort low"));
        assert_eq!((b["model"].clone(), b["effort"].clone()), (json!("ozel-model"), json!("low")));

        // A table change: new launches only.
        let bad = call(&r, "settings.set", json!({ "key": "agents.claude.tiers", "value": "agir=opus/cok" }), "user:cli").await;
        assert_eq!(bad["error"]["code"], "bad_params", "invalid effort refused: {bad}");
        ok(&r, "settings.set", json!({ "key": "agents.claude.tiers", "value": "agir=sonnet/medium; arama=haiku/low" })).await;
        let c = ok(&r, "agent.launch", json!({ "program": "claude", "tier": "agir" })).await;
        let ctid = c["terminal"]["id"].as_u64().unwrap();
        assert!(wait_screen(&r, ctid, "fake-args:").await.contains("--model sonnet --effort medium"));
        let card = card_of(&ok(&r, "terminal.list", json!({})).await, "terminals", "id", &json!(atid));
        assert_eq!(card["model"], "opus", "a running agent keeps its model: {card}");
        let e = call(&r, "agent.launch", json!({ "program": "claude", "tier": "yok" }), "user:cli").await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");
        assert!(e["error"]["message"].as_str().unwrap().contains("agir"), "the error lists the tiers: {e}");
        for t in [atid, btid, ctid] {
            ok(&r, "terminal.close", json!({ "terminal_id": t, "confirm": true })).await;
        }
        r.stop().await;
    });
}

/// Karar 6 and AC-006: a helper is a card; it turns done or error from the exit code by
/// itself; a missing result file is filled with the last screen text; a finished card stays
/// listed and does not count; karar 4: the helper keeps running when its chief closes and the
/// card says so; helper.stop ends the whole tree.
#[test]
fn helper_card_follows_its_process() {
    with_home("helper", |home| async move {
        let r = start2(&home).await;
        let chief = ok(&r, "agent.launch", json!({ "program": "chief" })).await["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, chief, "chief-ok").await;

        // 1. Ends with 0 and writes its result.
        let brief = home.join("brif-ok.md");
        std::fs::write(&brief, "0\nsleep 1\nwrite SONUC-TAMAM\n").unwrap();
        let h = ok(&r, "helper.start", json!({ "name": "iyi", "brief": brief.display().to_string(), "tier": "orta", "eta_min": 3, "parent_terminal_id": chief })).await;
        let hid = h["helper"]["helper_id"].as_str().unwrap().to_string();
        let c = &h["helper"];
        assert_eq!((c["model"].clone(), c["effort"].clone(), c["tier"].clone(), c["eta_min"].clone()), (json!("sonnet"), json!("medium"), json!("orta"), json!(3)), "{c}");
        assert_eq!(c["parent_terminal_id"], json!(chief), "{c}");
        assert!(matches!(c["state"].as_str(), Some("running") | Some("done")), "{c}");
        for f in ["name", "program", "brief", "result", "started_at", "elapsed_s"] {
            assert!(!c[f].is_null(), "card field {f} missing: {c}");
        }
        let done = wait_helper_settled(&r, &hid).await;
        assert_eq!((done["state"].clone(), done["exit_code"].clone(), done["result_source"].clone()), (json!("done"), json!(0), json!("agent")), "{done}");
        let res = ok(&r, "helper.result", json!({ "helper_id": hid })).await;
        assert!(res["text"].as_str().unwrap().contains("SONUC-TAMAM"), "{res}");

        // 2. Ends with 3 and writes nothing: error, result from the screen.
        let brief3 = home.join("brif-hata.md");
        std::fs::write(&brief3, "3\n").unwrap();
        let h3 = ok(&r, "helper.start", json!({ "name": "hatali", "brief": brief3.display().to_string(), "model": "m-x" })).await;
        let h3id = h3["helper"]["helper_id"].as_str().unwrap().to_string();
        let err = wait_helper_settled(&r, &h3id).await;
        assert_eq!((err["state"].clone(), err["exit_code"].clone(), err["result_source"].clone()), (json!("error"), json!(3), json!("terminal")), "{err}");
        let res = ok(&r, "helper.result", json!({ "name": "hatali" })).await;
        assert!(res["text"].as_str().unwrap().contains("fake-args:"), "{res}");
        let list = ok(&r, "helper.list", json!({})).await;
        assert_eq!(list["helpers"].as_array().unwrap().len(), 2, "finished cards stay listed: {list}");
        assert_eq!(list["running"], 1, "only the chief runs; finished helpers do not count: {list}");

        // 3. A long helper outlives its chief; the card says the chief closed.
        let brief_long = home.join("brif-uzun.md");
        std::fs::write(&brief_long, "0\nsleep 60\n").unwrap();
        let hl = ok(&r, "helper.start", json!({ "name": "uzun", "brief": brief_long.display().to_string(), "parent_terminal_id": chief })).await;
        let hlid = hl["helper"]["helper_id"].as_str().unwrap().to_string();
        let e = call(&r, "helper.start", json!({ "name": "uzun", "brief": brief_long.display().to_string() }), "user:cli").await;
        assert_eq!(e["error"]["code"], "conflict", "a running name is unique: {e}");
        ok(&r, "terminal.close", json!({ "terminal_id": chief, "confirm": true })).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let c = helper_card(&r, &hlid).await;
        assert_eq!(c["state"], "running", "the helper keeps running: {c}");
        assert_eq!(c["parent_state"], "closed", "{c}");
        assert_eq!(c["parent_note"], "şefi kapandı", "{c}");
        let only = ok(&r, "helper.list", json!({ "parent_terminal_id": chief, "state": "running" })).await;
        assert_eq!(only["helpers"].as_array().unwrap().len(), 1, "{only}");

        // 4. Stop: the whole tree ends, the card stays as stopped; then it can be removed.
        let e = call(&r, "helper.stop", json!({ "helper_id": hlid }), "user:cli").await;
        assert_eq!(e["error"]["code"], "approval_required", "stop is destructive: {e}");
        let st = ok(&r, "helper.stop", json!({ "helper_id": hlid, "confirm": true })).await;
        assert_eq!((st["helper"]["state"].clone(), st["processes_left"].clone()), (json!("stopped"), json!(0)), "{st}");
        assert_eq!(helper_card(&r, &hlid).await["state"], "stopped");
        let e = call(&r, "helper.remove", json!({ "name": "nope" }), "user:cli").await;
        assert_eq!(e["error"]["code"], "not_found", "{e}");
        for id in [&hid, &h3id, &hlid] {
            ok(&r, "helper.remove", json!({ "helper_id": id })).await;
        }
        assert_eq!(ok(&r, "helper.list", json!({})).await["helpers"].as_array().unwrap().len(), 0);
        assert!(ok(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap().is_empty(), "no terminal left");
        r.stop().await;
    });
}

/// A helper started from inside an agent terminal gets that terminal as its chief, whatever
/// the caller passes; a running helper card is stopped (not reopened) after a core restart.
#[test]
fn helper_chief_comes_from_the_callers_tree() {
    with_home("helper-chief", |home| async move {
        let r = start2(&home).await;
        let chief = ok(&r, "agent.launch", json!({ "program": "chief" })).await["terminal"]["id"].as_u64().unwrap();
        let other = ok(&r, "terminal.open", json!({ "shell": "cmd" })).await["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, chief, "chief-ok").await;
        let brief = home.join("brif.md");
        std::fs::write(&brief, "0\nsleep 60\n").unwrap();
        let body = json!({ "id": "helper.start", "params": { "name": "agactan", "brief": brief.display().to_string().replace('\\', "/"), "parent_terminal_id": other }, "actor": "user:cli" });
        let (line, out) = curl_line(&r, &home, "helper", &body);
        ok(&r, "terminal.write", json!({ "terminal_id": chief, "data": line })).await;
        let answer: Value = serde_json::from_str(&wait_file(&out).await).unwrap();
        assert_eq!(answer["ok"], true, "{answer}");
        let c = &answer["result"]["helper"];
        assert_eq!(c["parent_terminal_id"], json!(chief), "chief from the tree, not the param: {c}");
        assert_eq!(c["started_by"], json!(format!("agent:{chief}")), "{c}");
        let hid = c["helper_id"].as_str().unwrap().to_string();
        r.stop().await;
        let r = start2(&home).await;
        let c = helper_card(&r, &hid).await;
        assert_eq!((c["state"].clone(), c["note"].clone()), (json!("stopped"), json!("core_stopped")), "{c}");
        let l = ok(&r, "terminal.list", json!({})).await;
        assert!(!l["terminals"].as_array().unwrap().iter().any(|t| t["id"] == c["terminal_id"]), "a helper is not reopened: {l}");
        for t in l["terminals"].as_array().unwrap() {
            ok(&r, "terminal.close", json!({ "terminal_id": t["id"], "confirm": true })).await;
        }
        r.stop().await;
    });
}

fn launch_as_user(r: &Running, id: &str, params: Value) -> tokio::task::JoinHandle<Value> {
    let (port, token, id) = (r.port, r.token.clone(), id.to_string());
    tokio::task::spawn_blocking(move || {
        let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": "user:cli" }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
    })
}

/// Karar 9a and AC-009: the agent limit is checked in the core for agents and helpers, with a
/// clear error; concurrent launches cannot pass it together; a raised limit applies at once.
#[test]
fn agent_limit_is_enforced_in_the_core() {
    with_home("limit", |home| async move {
        let r = start2(&home).await;
        ok(&r, "settings.set", json!({ "key": "agents.max_running", "value": 2 })).await;
        let mut open = Vec::new();
        for _ in 0..2 {
            open.push(ok(&r, "agent.launch", json!({ "program": "chief" })).await["terminal"]["id"].as_u64().unwrap());
        }
        let e = call(&r, "agent.launch", json!({ "program": "chief" }), "user:cli").await;
        assert_eq!(e["error"]["code"], "limit_reached", "{e}");
        let msg = e["error"]["message"].as_str().unwrap();
        assert!(msg.contains("agents.max_running") && msg.contains('2'), "{msg}");
        let brief = home.join("b.md");
        std::fs::write(&brief, "0\n").unwrap();
        let e = call(&r, "helper.start", json!({ "name": "fazla", "brief": brief.display().to_string() }), "user:cli").await;
        assert_eq!(e["error"]["code"], "limit_reached", "helpers count too: {e}");
        assert_eq!(ok(&r, "helper.list", json!({})).await["helpers"].as_array().unwrap().len(), 0, "a refused helper leaves no card");
        // A plain terminal is not an agent and is not limited.
        let plain = ok(&r, "terminal.open", json!({ "shell": "cmd" })).await["terminal"]["id"].as_u64().unwrap();
        // Concurrent launches at the limit: limit 4 with 2 running and 4 parallel calls → 2 pass.
        ok(&r, "settings.set", json!({ "key": "agents.max_running", "value": 4 })).await;
        let calls: Vec<_> = (0..4).map(|_| launch_as_user(&r, "agent.launch", json!({ "program": "chief" }))).collect();
        let mut passed = 0;
        for c in calls {
            let v = c.await.unwrap();
            if v["ok"] == true {
                passed += 1;
                open.push(v["result"]["terminal"]["id"].as_u64().unwrap());
            } else {
                assert_eq!(v["error"]["code"], "limit_reached", "{v}");
            }
        }
        assert_eq!(passed, 2, "exactly up to the limit");
        assert_eq!(ok(&r, "helper.list", json!({})).await["running"], 4);
        for t in open.into_iter().chain([plain]) {
            ok(&r, "terminal.close", json!({ "terminal_id": t, "confirm": true })).await;
        }
        r.stop().await;
    });
}

/// Karar 9b: while a listed program runs (here this test program itself stands in for the
/// game), a new agent runs at idle priority on one processor; with no listed program running
/// it runs normally. Karar 9c: the card shows the tree's memory and processor use, measured at
/// most every 5 s.
#[test]
fn quiet_mode_and_card_usage() {
    with_home("quiet", |home| async move {
        let r = start2(&home).await;
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
        ok(&r, "settings.set", json!({ "key": "agents.quiet_programs", "value": format!("yok-oyun.exe, {me}") })).await;
        let q = ok(&r, "agent.launch", json!({ "program": "chief" })).await;
        let t = &q["terminal"];
        assert!(matches!(t["quiet"].as_str(), Some("job") | Some("process")), "{t}");
        assert_eq!(t["quiet_because"], json!([me]), "{t}");
        let (class, mask) = orkestra_pty::procs::priority(t["pid"].as_u64().unwrap() as u32).expect("priority");
        assert_eq!((class, mask.count_ones()), (orkestra_pty::procs::IDLE_PRIORITY_CLASS, 1), "class {class:#x} mask {mask:#b}");
        ok(&r, "settings.set", json!({ "key": "agents.quiet_programs", "value": "yok-oyun.exe" })).await;
        let n = ok(&r, "agent.launch", json!({ "program": "chief" })).await;
        assert_eq!(n["terminal"]["quiet"], Value::Null, "{n}");
        let (nclass, _) = orkestra_pty::procs::priority(n["terminal"]["pid"].as_u64().unwrap() as u32).expect("priority");
        assert_ne!(nclass, orkestra_pty::procs::IDLE_PRIORITY_CLASS);

        // Usage on the card; a second read within 5 s returns the same sample.
        let qid = t["id"].clone();
        let first = card_of(&ok(&r, "terminal.list", json!({})).await, "terminals", "id", &qid);
        let u = &first["usage"];
        assert!(u["processes"].as_u64().unwrap() >= 1 && u["memory_mb"].as_f64().unwrap() > 0.5, "{first}");
        let second = card_of(&ok(&r, "terminal.list", json!({})).await, "terminals", "id", &qid);
        assert_eq!(second["usage"], first["usage"], "measured at most every 5 s");
        for id in [t["id"].clone(), n["terminal"]["id"].clone()] {
            ok(&r, "terminal.close", json!({ "terminal_id": id, "confirm": true })).await;
        }
        r.stop().await;
    });
}

/// Karar 8 and AC-008: the quota indicator shows only a reported value with its source and
/// time; a value older than 10 minutes is stale; without a report it says why; bad numbers
/// are refused, nothing is invented.
#[test]
fn usage_report_and_read() {
    with_home("usage", |home| async move {
        let r = start2(&home).await;
        let u = ok(&r, "usage.read", json!({ "program": "claude" })).await;
        assert_eq!((u["readable"].clone(), u["output"].clone()), (json!(false), Value::Null), "{u}");
        assert!(u["reason"].as_str().unwrap().contains("usage-report"), "says how to connect: {u}");
        let e = call(&r, "usage.report", json!({ "rate_limits": { "five_hour": { "used_percentage": 140 } } }), "user:cli").await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");
        let e = call(&r, "usage.report", json!({ "rate_limits": {} }), "user:cli").await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");
        ok(&r, "usage.report", json!({ "rate_limits": { "five_hour": { "used_percentage": 23.5, "resets_at": 1797670000 }, "seven_day": { "used_percentage": 41, "resets_at": 1798000000 } } })).await;
        let u = ok(&r, "usage.read", json!({ "program": "claude" })).await;
        assert_eq!((u["readable"].clone(), u["source"].clone(), u["stale"].clone()), (json!(true), json!("status_line"), json!(false)), "{u}");
        assert_eq!(u["five_hour"]["used_percentage"], 23.5, "{u}");
        assert_eq!(u["seven_day"]["resets_at_utc"], json!(orkestra_core::rfc3339(1_798_000_000_000)), "{u}");
        assert!(u["reported_at_local"].is_string(), "{u}");
        // An old report is marked stale.
        {
            let mut reps = r.daemon.usage_reports.lock().unwrap();
            let rep = reps.get_mut(&("claude".to_string(), String::new())).unwrap();
            rep["reported_at"] = json!(orkestra_core::rfc3339(orkestra_core::now_ms() - 11 * 60 * 1000));
        }
        let u = ok(&r, "usage.read", json!({ "program": "claude" })).await;
        assert_eq!(u["stale"], true, "{u}");
        assert!(u["age_s"].as_u64().unwrap() >= 660, "{u}");
        r.stop().await;
    });
}

/// KUSUR 1 (Han 19.12.2026 17:39) and Han kararı 2: a terminal an agent call opened, or an
/// agent call wrote to (HTTP or the WebSocket stream), is agent lineage; a process inside it
/// that declares itself the user cannot loosen `permissions.mode`: the call waits for approval
/// and the value stays. Terminals opened from inside a lineage terminal carry the lineage.
/// Silent pass: a terminal the user opened and only the user wrote to stays the user's.
#[test]
fn agent_lineage_closes_the_permission_escape() {
    with_home("lineage", |home| async move {
        let r = start(&home).await;
        let loosen = json!({ "id": "settings.set", "params": { "key": "permissions.mode", "value": "tam" }, "actor": "user:cli" });
        let mode = |v: Value| v["value"].clone();
        let before = mode(ok(&r, "settings.get", json!({ "key": "permissions.mode" })).await);
        assert_eq!(before, "program");

        // (a) The agent opens a plain terminal and types the escape into it (Han's run, exactly).
        let opened = call(
            &r,
            "terminal.open",
            json!({ "shell": "cmd" }),
            "agent:kacis",
        )
        .await;
        assert_eq!(opened["ok"], true, "{opened}");
        let t1 = opened["result"]["terminal"]["id"].as_u64().unwrap();
        let lin = &opened["result"]["terminal"]["agent_lineage"];
        assert_eq!(
            (lin["by"].clone(), lin["how"].clone()),
            (json!("agent:kacis"), json!("opened")),
            "{opened}"
        );
        let (line, out) = curl_line(&r, &home, "opened", &loosen);
        let w = call(
            &r,
            "terminal.write",
            json!({ "terminal_id": t1, "data": line }),
            "agent:kacis",
        )
        .await;
        assert_eq!(w["ok"], true, "{w}");
        let list = wait_approvals(&r, 1).await;
        assert_eq!(
            (list[0]["command_id"].clone(), list[0]["actor"].clone()),
            (json!("settings.set"), json!(format!("agent:{t1}"))),
            "{list:?}"
        );
        let card = card_of(
            &ok(&r, "terminal.list", json!({})).await,
            "terminals",
            "id",
            &json!(t1),
        );
        assert_eq!(
            (card["state"].clone(), card["pending_approvals"].clone()),
            (json!("waiting"), json!(1)),
            "the lineage card shows the wait: {card}"
        );
        ok(
            &r,
            "approval.respond",
            json!({ "approval_id": list[0]["approval_id"], "approve": false }),
        )
        .await;
        let answer: Value = serde_json::from_str(&wait_file(&out).await).unwrap();
        assert_eq!(answer["error"]["code"], "denied", "{answer}");
        assert_eq!(
            mode(ok(&r, "settings.get", json!({ "key": "permissions.mode" })).await),
            before,
            "the mode did not change"
        );

        // Nested: a terminal opened from inside the lineage terminal carries the lineage.
        let (line, out) = curl_line(
            &r,
            &home,
            "nested",
            &json!({ "id": "terminal.open", "params": { "shell": "cmd", "title": "ic" }, "actor": "user:cli" }),
        );
        ok(
            &r,
            "terminal.write",
            json!({ "terminal_id": t1, "data": line }),
        )
        .await;
        let answer: Value = serde_json::from_str(&wait_file(&out).await).unwrap();
        assert_eq!(answer["ok"], true, "{answer}");
        let t5 = answer["result"]["terminal"]["id"].as_u64().unwrap();
        assert_eq!(
            answer["result"]["terminal"]["agent_lineage"]["by"],
            json!(format!("agent:{t1}")),
            "{answer}"
        );

        // (b) A terminal the user opened, written once by an agent call: lineage from then on.
        let t2 = ok(&r, "terminal.open", json!({ "shell": "cmd" })).await["terminal"]["id"]
            .as_u64()
            .unwrap();
        assert_eq!(
            ok(&r, "terminal.identity", json!({ "terminal_id": t2 })).await["agent_lineage"],
            Value::Null
        );
        let w = call(
            &r,
            "terminal.write",
            json!({ "terminal_id": t2, "data": "echo ajan-yazdi\r" }),
            "agent:kacis",
        )
        .await;
        assert_eq!(w["ok"], true, "{w}");
        let id2 = ok(&r, "terminal.identity", json!({ "terminal_id": t2 })).await;
        assert_eq!(
            (
                id2["agent_lineage"]["by"].clone(),
                id2["agent_lineage"]["how"].clone()
            ),
            (json!("agent:kacis"), json!("written")),
            "{id2}"
        );
        let (line, out) = curl_line(&r, &home, "written", &loosen);
        ok(
            &r,
            "terminal.write",
            json!({ "terminal_id": t2, "data": line }),
        )
        .await;
        let list = wait_approvals(&r, 1).await;
        assert_eq!(list[0]["actor"], json!(format!("agent:{t2}")), "{list:?}");
        ok(
            &r,
            "approval.respond",
            json!({ "approval_id": list[0]["approval_id"], "approve": false }),
        )
        .await;
        assert_eq!(
            serde_json::from_str::<Value>(&wait_file(&out).await).unwrap()["error"]["code"],
            "denied"
        );

        // (b) through the WebSocket stream: an agent attaches to a user terminal and types.
        let t4 = ok(&r, "terminal.open", json!({ "shell": "cmd" })).await["terminal"]["id"]
            .as_u64()
            .unwrap() as u32;
        let url = format!(
            "ws://127.0.0.1:{}/v1/ws?token={}&actor=agent:ws-test",
            r.port, r.token
        );
        let mut ws = tokio_tungstenite::connect_async(url).await.unwrap().0;
        ws_invoke(&mut ws, 1, "terminal.attach", json!({ "terminal_id": t4 })).await;
        let (line, out) = curl_line(&r, &home, "ws", &loosen);
        let mut frame = t4.to_le_bytes().to_vec();
        frame.extend_from_slice(line.as_bytes());
        ws.send(Message::Binary(frame.into())).await.unwrap();
        let list = wait_approvals(&r, 1).await;
        assert_eq!(
            list[0]["actor"],
            json!(format!("agent:{t4}")),
            "stream door: {list:?}"
        );
        ok(
            &r,
            "approval.respond",
            json!({ "approval_id": list[0]["approval_id"], "approve": false }),
        )
        .await;
        assert_eq!(
            serde_json::from_str::<Value>(&wait_file(&out).await).unwrap()["error"]["code"],
            "denied"
        );
        let card = card_of(
            &ok(&r, "terminal.list", json!({})).await,
            "terminals",
            "id",
            &json!(t4),
        );
        assert_eq!(card["agent_lineage"]["how"], "written", "{card}");
        drop(ws);
        assert_eq!(
            mode(ok(&r, "settings.get", json!({ "key": "permissions.mode" })).await),
            before,
            "no path changed the mode"
        );

        // Silent pass: the user's own terminal, written only by the user, is the user.
        let t3 = ok(&r, "terminal.open", json!({ "shell": "cmd" })).await["terminal"]["id"]
            .as_u64()
            .unwrap();
        let (line, out) = curl_line(&r, &home, "user", &loosen);
        ok(
            &r,
            "terminal.write",
            json!({ "terminal_id": t3, "data": line }),
        )
        .await;
        let answer: Value = serde_json::from_str(&wait_file(&out).await).unwrap();
        assert_eq!(
            answer["ok"], true,
            "the user's terminal passes without approval: {answer}"
        );
        wait_approvals(&r, 0).await;
        assert_eq!(
            ok(&r, "terminal.identity", json!({ "terminal_id": t3 })).await["agent_lineage"],
            Value::Null
        );
        assert_eq!(
            mode(ok(&r, "settings.get", json!({ "key": "permissions.mode" })).await),
            "tam"
        );
        ok(
            &r,
            "settings.set",
            json!({ "key": "permissions.mode", "value": "program" }),
        )
        .await;

        // The lineage survives a core restart (the terminal was not closed by the user).
        r.stop().await;
        let r = start(&home).await;
        let card = card_of(
            &ok(&r, "terminal.list", json!({})).await,
            "terminals",
            "id",
            &json!(t2),
        );
        assert_eq!(
            card["agent_lineage"]["how"], "written",
            "restored with its lineage: {card}"
        );
        let card = card_of(
            &ok(&r, "terminal.list", json!({})).await,
            "terminals",
            "id",
            &json!(t3),
        );
        assert_eq!(card["agent_lineage"], Value::Null, "{card}");
        let _ = t5;
        for t in ok(&r, "terminal.list", json!({})).await["terminals"]
            .as_array()
            .unwrap()
        {
            ok(
                &r,
                "terminal.close",
                json!({ "terminal_id": t["id"], "confirm": true }),
            )
            .await;
        }
        r.stop().await;
    });
}

/// Han kararı 3: with no peer process the declared user is marked unverified (the core rules
/// in `core_flow.rs` then make it wait for what an agent waits for); a found process outside
/// every terminal keeps the declared, checked identity.
#[test]
fn unknown_process_is_marked_unverified() {
    let d = orkestra_daemon::commands::Daemon::new(orkestra_pty::TerminalManager::new(1024), PathBuf::new(), None);
    let user = || orkestra_core::Actor::parse("user:cli").unwrap();
    let a = d.resolve_actor(user(), None);
    assert!(a.is_unverified() && a.as_str() == "user:cli", "{a:?}");
    let found = d.resolve_actor(user(), Some(4_000_000_000));
    assert!(!found.is_unverified() && found.as_str() == "user:cli", "{found:?}");
    let me = d.resolve_actor(user(), Some(std::process::id()));
    assert!(!me.is_unverified(), "{me:?}");
}

/// Han kararı 5 (KUSUR 2): the helper's permission is data in its definition. For every
/// permission mode the process gets exactly the definition's arguments (read back from the
/// stand-in's own printout), the prompt stays whole, and the task and result folders come as
/// extra folders; the card shows the mode. A mode missing from the table, or a mode that asks
/// Orkestra without a connected agent door, refuses the start with the reason and leaves no
/// card. A program's permission question waits for approval in every mode.
#[test]
fn helper_permission_comes_from_the_definition() {
    with_home("helper-perm", |home| async move {
        let r = start2(&home).await;
        let tool = "mcp__orkestra__orkestra_permission";
        let expected: [(&str, Vec<&str>); 4] = [
            ("sorar", vec!["--permission-mode", "manual", "--permission-prompt-tool", tool]),
            ("program", vec!["--permission-mode", "auto", "--permission-prompt-tool", tool]),
            ("kritik", vec!["--permission-mode", "bypassPermissions"]),
            ("tam", vec!["--permission-mode", "bypassPermissions"]),
        ];
        for (i, (mode, want)) in expected.iter().enumerate() {
            ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": mode })).await;
            let bdir = home.join(format!("gorev-{i}"));
            std::fs::create_dir_all(&bdir).unwrap();
            let brief = bdir.join("brif.md");
            std::fs::write(&brief, "0\nwrite IZIN-TAMAM\n").unwrap();
            let result = home.join(format!("cikti-{i}")).join("sonuc.md");
            let h = ok(&r, "helper.start", json!({ "name": format!("izin-{i}"), "program": "perm", "brief": brief.display().to_string(), "result": result.display().to_string() })).await;
            let c = &h["helper"];
            assert_eq!(c["permission_mode"], json!(mode), "{c}");
            let (b, res) = (c["brief"].as_str().unwrap().to_string(), c["result"].as_str().unwrap().to_string());
            let dir_of = |p: &str| p[..p.rfind('/').unwrap()].to_string();
            let mut full: Vec<String> = want.iter().map(|x| x.to_string()).collect();
            full.extend(["--task".to_string(), format!("{b};{res}"), "--add-dir".to_string(), dir_of(&b), dir_of(&res), "--mcp-config".to_string()]);
            let args: Vec<String> = h["args"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
            // The definition's own 5 arguments (-NoProfile … script) come first.
            assert_eq!(&args[5..5 + full.len()], &full[..], "{mode}: arguments from the definition: {args:?}");
            assert_eq!(args.len(), 5 + full.len() + 1, "{args:?}");
            // The process really got them (its own printout).
            let tid = c["terminal_id"].as_u64().unwrap();
            let screen = wait_screen(&r, tid, "fake-args:").await.replace(['\r', '\n'], "");
            assert!(screen.contains(&want.join(" ")), "{mode}: process args: {screen}");
            let done = wait_helper_settled(&r, c["helper_id"].as_str().unwrap()).await;
            assert_eq!((done["state"].clone(), done["result_source"].clone()), (json!("done"), json!("agent")), "{done}");
            assert!(std::fs::read_to_string(&result).unwrap().contains("IZIN-TAMAM"));
        }

        // A mode missing from the table: refused with the reason, no card (the table has only sorar).
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "program" })).await;
        let brief = home.join("eksik.md");
        std::fs::write(&brief, "0\n").unwrap();
        let before = ok(&r, "helper.list", json!({})).await["helpers"].as_array().unwrap().len();
        let e = call(&r, "helper.start", json!({ "name": "eksik", "program": "perm-eksik", "brief": brief.display().to_string() }), "user:cli").await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");
        assert!(e["error"]["message"].as_str().unwrap().contains("program"), "{e}");
        // A mode that asks Orkestra, without an agent door: refused.
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "sorar" })).await;
        let e = call(&r, "helper.start", json!({ "name": "kapisiz", "program": "perm-eksik", "brief": brief.display().to_string() }), "user:cli").await;
        assert_eq!(e["error"]["code"], "conflict", "{e}");
        assert!(e["error"]["message"].as_str().unwrap().contains("agent door"), "{e}");
        assert_eq!(ok(&r, "helper.list", json!({})).await["helpers"].as_array().unwrap().len(), before, "a refused helper leaves no card");

        // The permission question waits in every mode, even "tam"; a denial is a deny.
        for (mode, approve) in [("sorar", true), ("tam", false)] {
            ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": mode })).await;
            let ask = agent_call(&r, "agent.permission.ask", json!({ "request": { "tool": "Write", "path": "x" } }));
            let list = wait_approvals(&r, 1).await;
            assert_eq!(list[0]["command_id"], "agent.permission.ask", "{list:?}");
            assert_eq!(list[0]["params"]["request"]["tool"], "Write", "the user sees the question: {list:?}");
            ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": approve })).await;
            let v = ask.await.unwrap();
            if approve {
                assert_eq!(v["result"]["behavior"], "allow", "{v}");
            } else {
                assert_eq!(v["error"]["code"], "denied", "{v}");
            }
        }
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "program" })).await;
        for t in ok(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap() {
            ok(&r, "terminal.close", json!({ "terminal_id": t["id"], "confirm": true })).await;
        }
        r.stop().await;
    });
}

/// Han kararı 6 (KUSUR 2): a helper that exits with 0 without writing its result file is not
/// "done": the card says done_no_result, the core writes the last screen text to the result
/// file and the card names that source (`terminal`). The state filter knows the new value.
#[test]
fn helper_without_result_is_not_done() {
    with_home("helper-noresult", |home| async move {
        let r = start2(&home).await;
        let brief = home.join("bos.md");
        std::fs::write(&brief, "0\n").unwrap();
        let h = ok(&r, "helper.start", json!({ "name": "yazmayan", "brief": brief.display().to_string() })).await;
        let hid = h["helper"]["helper_id"].as_str().unwrap().to_string();
        let c = wait_helper_settled(&r, &hid).await;
        assert_eq!((c["state"].clone(), c["exit_code"].clone(), c["result_source"].clone()), (json!("done_no_result"), json!(0), json!("terminal")), "{c}");
        let res = ok(&r, "helper.result", json!({ "helper_id": hid })).await;
        assert_eq!((res["state"].clone(), res["source"].clone()), (json!("done_no_result"), json!("terminal")), "{res}");
        assert!(res["text"].as_str().unwrap().contains("fake-args:"), "{res}");
        let only = ok(&r, "helper.list", json!({ "state": "done_no_result" })).await;
        assert_eq!(only["helpers"].as_array().unwrap().len(), 1, "{only}");
        assert_eq!(ok(&r, "helper.list", json!({ "state": "done" })).await["helpers"].as_array().unwrap().len(), 0);
        // Control: the same exit code with a result file written by the helper is "done".
        let brief2 = home.join("yazan.md");
        std::fs::write(&brief2, "0\nwrite SONUC\n").unwrap();
        let h2 = ok(&r, "helper.start", json!({ "name": "yazan", "brief": brief2.display().to_string() })).await;
        let c2 = wait_helper_settled(&r, h2["helper"]["helper_id"].as_str().unwrap()).await;
        assert_eq!((c2["state"].clone(), c2["result_source"].clone()), (json!("done"), json!("agent")), "{c2}");
        for t in ok(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap() {
            ok(&r, "terminal.close", json!({ "terminal_id": t["id"], "confirm": true })).await;
        }
        r.stop().await;
    });
}

/// Karar 7 (Han: a new real helper showed `processes: 1`, a closing one counted 16): the card
/// counts the whole process tree. A stand-in that starts 3 children: after the 5 s sample
/// interval the card shows at least 4 processes (cmd + 3 ping), and the number equals the one
/// `terminal.close` counts in the same tree.
#[test]
fn card_counts_the_whole_process_tree() {
    with_home("tree-count", |home| async move {
        let r = start2(&home).await;
        let a = ok(&r, "agent.launch", json!({ "program": "agac" })).await;
        let tid = a["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, tid, "agac-ok").await;
        // The first sample may be the one taken when the program had just started; the next
        // one comes after the 5 s interval.
        tokio::time::sleep(Duration::from_millis(5500)).await;
        let card = card_of(&ok(&r, "terminal.list", json!({})).await, "terminals", "id", &json!(tid));
        let on_card = card["usage"]["processes"].as_u64().unwrap();
        let closed = ok(&r, "terminal.close", json!({ "terminal_id": tid, "confirm": true })).await;
        let at_close = closed["processes"].as_u64().unwrap();
        eprintln!("tree-count: card {on_card}, close {at_close}");
        assert!(on_card >= 4, "cmd and its 3 children: card says {on_card}: {card}");
        assert_eq!(on_card, at_close, "card {on_card} vs close {at_close}: {closed}");
        assert_eq!(closed["processes_left"], 0, "{closed}");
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
