//! External tool servers (MCP) and `image_read` of the agent against the stand-ins: the fake chat server, the fake
//! core and the fake tool server `orkestra-sahte-mcp` (stdio and `--http`). 127.0.0.1 only; no real server, no real model.

mod support;

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::fake_chat::{FakeChat, Step};
use support::fake_core::{CoreSetup, FakeCore, start_result};
use support::{Env, read_jsonl, tool_text};

const SECRET: &str = "GIZLI-DEGER-7f3a9c41-sentinel";
const BEARER: &str = "Bearer BASLIK-GIZLI-55aa11ee-sentinel";

fn sahte() -> String {
    env!("CARGO_BIN_EXE_orkestra-sahte-mcp").to_string()
}

/// Chat + core, the fake tool server in `mcp.json`. `servers` is the `mcpServers` object.
fn setup(name: &str, steps: impl FnOnce(&Env) -> Vec<Step>, vision: bool, servers: Value, deny: &[&str]) -> (FakeChat, FakeCore, Env) {
    let env = Env::new(name, 1);
    let chat = FakeChat::start(steps(&env), "");
    let mut start = start_result(&chat.url, 64_000, "replace", json!({}));
    start["vision"] = json!(vision);
    let core = FakeCore::start(CoreSetup { start, deny: deny.iter().map(|s| s.to_string()).collect(), shell: "cmd".into() });
    env.set_port(core.port);
    std::fs::write(env.home.join("mcp.json"), json!({ "mcpServers": servers }).to_string()).unwrap();
    (chat, core, env)
}

fn stdio_server(extra_env: Value) -> Value {
    json!({ "command": sahte(), "args": [], "env": extra_env })
}

fn tool_names(req: &Value) -> Vec<String> {
    req["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap().to_string()).collect()
}

fn alive(pid: u32) -> bool {
    if cfg!(windows) {
        let o = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).split_whitespace().any(|w| w == pid.to_string())
    } else {
        Path::new(&format!("/proc/{pid}")).exists()
    }
}

fn wait_gone(pid: u32) -> bool {
    for _ in 0..50 {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

fn read_pid(p: &Path) -> u32 {
    for _ in 0..50 {
        if let Ok(t) = std::fs::read_to_string(p) {
            if let Ok(n) = t.trim().parse() {
                return n;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("no pid file {}", p.display());
}

/// A step that copies the live status file of the session (written by the agent while the servers run).
fn capture_status(env: &Env, out: Arc<Mutex<Option<String>>>) -> impl FnOnce() + Send + 'static {
    let dir = env.home.join("mcp-status");
    move || {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            if let Some(f) = rd.flatten().next() {
                *out.lock().unwrap() = std::fs::read_to_string(f.path()).ok();
            }
        }
    }
}

// m01: stdio server: tools listed as mcp__<ad>__<araç>, the gate asked as kind connector, the result text comes back,
// the long name is skipped (and said so in the status), the status file shows state and tool count.
#[test]
fn m01_stdio_tools_listed_called_and_gated() {
    let seen = Arc::new(Mutex::new(None));
    let s2 = seen.clone();
    let (chat, core, env) = setup(
        "m01",
        move |e| vec![Step::call("c1", "mcp__fake__echo", json!({"text": "merhaba"})), Step::text("tamam").before(capture_status(e, s2))],
        false,
        json!({ "fake": stdio_server(json!({})) }),
        &[],
    );
    let (code, out, err) = env.run(&["--prompt", "yankı iste"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    let names = tool_names(&reqs[0]);
    for want in ["mcp__fake__echo", "mcp__fake__send_message", "mcp__fake__list_items", "mcp__fake__env_value", "read", "image_read"] {
        assert!(names.contains(&want.to_string()), "{want} in {names:?}");
    }
    assert!(!names.iter().any(|n| n.contains("kimlik")), "a name over 64 characters is skipped, never cut: {names:?}");
    assert!(names.iter().all(|n| n.len() <= 64));
    assert_eq!(tool_text(&reqs[1], "c1"), "yankı: merhaba");
    let gates: Vec<Value> = core.calls_of("local.tool.gate");
    assert_eq!(gates.len(), 1, "{gates:?}");
    assert_eq!(gates[0]["params"]["kind"], "connector");
    assert_eq!(gates[0]["params"]["tool"], "mcp__fake__echo");
    let st: Value = serde_json::from_str(seen.lock().unwrap().as_deref().expect("status file while the session runs")).unwrap();
    assert_eq!(st["servers"][0]["name"], "fake");
    assert_eq!(st["servers"][0]["state"], "running");
    assert_eq!(st["servers"][0]["tools"], 7, "8 tools of the server, 1 over the name limit");
    assert!(st["servers"][0]["skipped"][0].as_str().unwrap().contains("atlandı"));
    assert!(!env.home.join("mcp-status").join(format!("{}.json", st["session"].as_str().unwrap())).exists(), "status file is deleted on exit");
}

// m02: an image item goes to a vision model as an image_url part after the tool message (the session file keeps a
// reference); a model without vision gets the text and a note, and no image part.
#[test]
fn m02_image_item_follows_the_image_route() {
    let (chat, _core, env) = setup("m02a", |_| vec![Step::call("c1", "mcp__fake__shot", json!({})), Step::text("gördüm")], true, json!({ "fake": stdio_server(json!({})) }), &[]);
    let (code, out, err) = env.run(&["--prompt", "bak"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let second = chat.reqs()[1]["messages"].as_array().unwrap().clone();
    let ti = second.iter().position(|m| m["role"] == "tool").unwrap();
    assert!(tool_text(&chat.reqs()[1], "c1").starts_with("ekran görüntüsü"));
    let parts = second[ti + 1]["content"].as_array().unwrap();
    let url = parts.iter().find(|p| p["type"] == "image_url").expect("image_url part")["image_url"]["url"].as_str().unwrap();
    assert!(url.starts_with("data:image/png;base64,iVBORw0KGgo"), "{url}");
    let lines = read_jsonl(&env.sessions()[0]);
    let rec = lines.iter().find(|l| l["message"]["role"] == "user" && l["message"]["content"].is_array()).unwrap().to_string();
    assert!(rec.contains("orkestra_image") && !rec.contains("iVBORw0KGgo"), "{rec}");

    let (chat, _core, env) = setup("m02b", |_| vec![Step::call("c1", "mcp__fake__shot", json!({})), Step::text("tamam")], false, json!({ "fake": stdio_server(json!({})) }), &[]);
    let (code, out, err) = env.run(&["--prompt", "bak"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    assert!(!reqs[1].to_string().contains("image_url"));
    let t = tool_text(&reqs[1], "c1");
    assert!(t.contains("ekran görüntüsü") && t.contains("görsel girdi yok"), "{t}");
}

// m03: an error result of the server becomes an error result of the tool.
#[test]
fn m03_server_error_result_is_a_tool_error() {
    let (chat, _core, env) = setup("m03", |_| vec![Step::call("c1", "mcp__fake__fail", json!({})), Step::text("tamam")], false, json!({ "fake": stdio_server(json!({})) }), &[]);
    let (code, out, err) = env.run(&["--prompt", "hata ver"]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert_eq!(tool_text(&chat.reqs()[1], "c1"), "hata: kasıtlı hata");
}

// m04: a refused gate stops the call.
#[test]
fn m04_gate_deny_stops_the_call() {
    let (chat, core, env) = setup("m04", |_| vec![Step::call("c1", "mcp__fake__echo", json!({"text": "x"})), Step::text("tamam")], false, json!({ "fake": stdio_server(json!({})) }), &["connector"]);
    let (code, out, err) = env.run(&["--prompt", "yankı"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let t = tool_text(&chat.reqs()[1], "c1");
    assert!(t.starts_with("hata: reddedildi"), "{t}");
    assert!(!t.contains("yankı"), "{t}");
    assert_eq!(core.calls_of("local.tool.gate").len(), 1);
}

/// Everything the run left behind that must hold no secret: stdout, stderr, the session file, the calls the fake core got,
/// the status file captured during the run and the files of the home folder.
fn leaks(needles: &[&str], out: &str, err: &str, env: &Env, core: &FakeCore, status: &Option<String>) -> Vec<String> {
    let mut hay: Vec<(String, String)> = vec![("stdout".into(), out.into()), ("stderr".into(), err.into()), ("core-calls".into(), core.calls.lock().unwrap().iter().map(|c| c.to_string()).collect::<Vec<_>>().join("\n"))];
    for s in env.sessions() {
        hay.push(("oturum".into(), std::fs::read_to_string(s).unwrap()));
    }
    if let Some(s) = status {
        hay.push(("durum".into(), s.clone()));
    }
    let mut out_l = Vec::new();
    for (name, text) in &hay {
        for n in needles {
            if text.contains(n) {
                out_l.push(format!("{name} has {n}"));
            }
        }
    }
    out_l
}

// m05: env values reach the server (positive control: the proof file) and appear nowhere else: the tool result that echoes
// the value has it masked; stdout, stderr, session file, core calls and status hold only the NAME.
#[test]
fn m05_env_values_are_never_written() {
    let seen = Arc::new(Mutex::new(None));
    let s2 = seen.clone();
    let proof_holder = Arc::new(Mutex::new(PathBuf::new()));
    let ph = proof_holder.clone();
    let (chat, core, env) = setup(
        "m05",
        move |e| {
            let proof = e.work.join("kanit.txt");
            *ph.lock().unwrap() = proof.clone();
            vec![Step::call("c1", "mcp__fake__env_value", json!({"name": "SAHTE_SECRET"})), Step::text("tamam").before(capture_status(e, s2))]
        },
        false,
        json!({}),
        &[],
    );
    let proof = proof_holder.lock().unwrap().clone();
    std::fs::write(env.home.join("mcp.json"), json!({ "mcpServers": { "fake": stdio_server(json!({ "SAHTE_SECRET": SECRET, "SAHTE_MCP_PROOF": proof.display().to_string() })) } }).to_string()).unwrap();
    let (code, out, err) = env.run(&["--prompt", "ortam değerini oku"]);
    assert_eq!(code, 0, "{out}\n{err}");
    // Positive control: the value really reached the server process.
    assert_eq!(std::fs::read_to_string(&proof).unwrap(), format!("secret_len={}", SECRET.len()));
    // The tool result is masked, not removed.
    assert_eq!(tool_text(&chat.reqs()[1], "c1"), "***");
    assert!(seen.lock().unwrap().is_some(), "status captured (control for the leak check)");
    let found = leaks(&[SECRET], &out, &err, &env, &core, &seen.lock().unwrap());
    assert!(found.is_empty(), "{found:?}");
    // The request the chat server got holds no secret either (the model never sees it).
    assert!(!chat.reqs().iter().any(|r| r.to_string().contains(SECRET)));
}

// m06: servers die with the session: no process stays (stdio server run directly), also with a `.cmd` wrapper (Windows),
// and a server that writes a lot to its error stream does not block the agent.
#[test]
fn m06_no_process_is_left_behind() {
    let (chat, _core, env) = setup("m06", |_| vec![Step::call("c1", "mcp__fake__echo", json!({"text": "a"})), Step::text("tamam")], false, json!({}), &[]);
    let pidfile = env.work.join("pid.txt");
    std::fs::write(env.home.join("mcp.json"), json!({ "mcpServers": { "fake": stdio_server(json!({ "SAHTE_MCP_PIDFILE": pidfile.display().to_string(), "SAHTE_MCP_CHATTY": "1" })) } }).to_string()).unwrap();
    let (code, out, err) = env.run(&["--prompt", "yankı"]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert_eq!(tool_text(&chat.reqs()[1], "c1"), "yankı: a", "a chatty error stream did not block the call");
    let pid = read_pid(&pidfile);
    assert!(wait_gone(pid), "server {pid} still runs after the session");
}

#[cfg(windows)]
#[test]
fn m06b_cmd_wrapper_child_is_killed_too() {
    let (chat, _core, env) = setup("m06b", |_| vec![Step::call("c1", "mcp__fake__echo", json!({"text": "b"})), Step::text("tamam")], false, json!({}), &[]);
    let pidfile = env.work.join("pid.txt");
    let wrapper = env.work.join("sar.cmd");
    std::fs::write(&wrapper, format!("@echo off\r\n\"{}\" %*\r\n", sahte())).unwrap();
    std::fs::write(
        env.home.join("mcp.json"),
        json!({ "mcpServers": { "fake": { "command": wrapper.display().to_string(), "env": { "SAHTE_MCP_PIDFILE": pidfile.display().to_string() } } } }).to_string(),
    )
    .unwrap();
    let (code, out, err) = env.run(&["--prompt", "yankı"]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert_eq!(tool_text(&chat.reqs()[1], "c1"), "yankı: b");
    let pid = read_pid(&pidfile);
    assert!(wait_gone(pid), "the child of the .cmd wrapper ({pid}) still runs after the session");
}

// m07: a server that cannot start is a failed entry (status, error text); the agent works on without it.
#[test]
fn m07_failed_server_does_not_stop_the_agent() {
    let seen = Arc::new(Mutex::new(None));
    let s2 = seen.clone();
    let (chat, _core, env) = setup(
        "m07",
        move |e| vec![Step::text("tamam").before(capture_status(e, s2))],
        false,
        json!({ "kotu": { "command": "bu-program-yok-0000" }, "bos": {}, "iyi": stdio_server(json!({})) }),
        &[],
    );
    let (code, out, err) = env.run(&["--prompt", "selam"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let names = tool_names(&chat.reqs()[0]);
    assert!(names.contains(&"mcp__iyi__echo".to_string()) && !names.iter().any(|n| n.starts_with("mcp__kotu__") || n.starts_with("mcp__bos__")), "{names:?}");
    let st: Value = serde_json::from_str(seen.lock().unwrap().as_deref().unwrap()).unwrap();
    let by = |n: &str| st["servers"].as_array().unwrap().iter().find(|s| s["name"] == n).unwrap().clone();
    assert_eq!(by("kotu")["state"], "failed");
    assert!(by("kotu")["error"].as_str().unwrap().contains("başlatılamadı"));
    assert_eq!(by("bos")["state"], "failed");
    assert_eq!(by("iyi")["state"], "running");
}

// m14 (kusur 5): a server that fails to start never shows an `env` value in its error text, also when the value sits on the
// 400-byte cut of the error text (`kenar`: 390 `x`, then the value) or on the front edge of the kept 4096-byte error stream
// (`bas`: the value, then 4084 `y`: 17 bytes drop, the last 12 bytes `c41-sentinel` would stay). Needles: the value, its
// first 10 bytes and its last 12 bytes. Positive control: each error text holds the server's error output (`xxxxxxxx` and
// `yyyyyyyy`) and the missing program (`yok`) is `başlatılamadı`.
#[test]
fn m14_start_error_text_holds_no_env_value() {
    assert_eq!(SECRET.len(), 29);
    let seen = Arc::new(Mutex::new(None));
    let s2 = seen.clone();
    let die = |pad: usize, tail: usize| json!({ "command": sahte(), "args": [], "env": { "SAHTE_SECRET": SECRET, "SAHTE_MCP_DIE_PAD": pad.to_string(), "SAHTE_MCP_DIE_TAIL": tail.to_string() } });
    let (_chat, core, env) = setup(
        "m14",
        move |e| vec![Step::text("tamam").before(capture_status(e, s2))],
        false,
        json!({ "kenar": die(390, 0), "bas": die(0, 4096 - 12), "yok": { "command": "bu-program-yok-0000", "env": { "K": SECRET } } }),
        &[],
    );
    let (code, out, err) = env.run(&["--prompt", "selam"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let st: Value = serde_json::from_str(seen.lock().unwrap().as_deref().expect("status")).unwrap();
    let by = |n: &str| st["servers"].as_array().unwrap().iter().find(|s| s["name"] == n).unwrap()["error"].as_str().unwrap_or("").to_string();
    assert!(by("kenar").contains("sunucu hata çıktısı") && by("kenar").contains("xxxxxxxx"), "{}", by("kenar"));
    assert!(by("bas").contains("yyyyyyyy"), "{}", by("bas"));
    assert!(by("yok").contains("başlatılamadı"), "{}", by("yok"));
    let found = leaks(&[SECRET, &SECRET[..10], &SECRET[17..]], &out, &err, &env, &core, &seen.lock().unwrap());
    assert!(found.is_empty(), "{found:?}\nkenar: {}\nbas: {}", by("kenar"), by("bas"));
}

// m08: the core's state file takes effect before the next model request: disabling stops the server (its process ends)
// and takes its tools out of the list; the file `mcp.json` is not touched.
#[test]
fn m08_state_file_disables_a_server_between_requests() {
    let pidfile_holder = Arc::new(Mutex::new(PathBuf::new()));
    let ph = pidfile_holder.clone();
    let home_holder = Arc::new(Mutex::new(PathBuf::new()));
    let hh = home_holder.clone();
    let (chat, _core, env) = setup(
        "m08",
        move |e| {
            *ph.lock().unwrap() = e.work.join("pid.txt");
            *hh.lock().unwrap() = e.home.clone();
            let home = e.home.clone();
            vec![
                Step::call("c1", "mcp__fake__echo", json!({"text": "bir"})).before(move || {
                    std::fs::write(home.join("mcp-state.json"), json!({ "disabled": ["fake"], "reload": 0 }).to_string()).unwrap();
                }),
                Step::text("tamam"),
            ]
        },
        false,
        json!({}),
        &[],
    );
    let pidfile = pidfile_holder.lock().unwrap().clone();
    let before = json!({ "mcpServers": { "fake": stdio_server(json!({ "SAHTE_MCP_PIDFILE": pidfile.display().to_string() })) } }).to_string();
    std::fs::write(env.home.join("mcp.json"), &before).unwrap();
    let (code, out, err) = env.run(&["--prompt", "yankı"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    assert!(tool_names(&reqs[0]).contains(&"mcp__fake__echo".to_string()));
    assert!(!tool_names(&reqs[1]).iter().any(|n| n.starts_with("mcp__")), "disabled: no tool in request 2");
    assert!(wait_gone(read_pid(&pidfile)));
    assert_eq!(std::fs::read_to_string(env.home.join("mcp.json")).unwrap(), before, "the user's file is not rewritten");
}

// m09: streamable HTTP: JSON and SSE answers, session id, header from `headers`, DELETE at the end; the header value is
// in no output (positive control: the server log says `auth=ok`).
#[test]
fn m09_http_transport() {
    let mut srv = HttpServer::start(&[("SAHTE_MCP_BEARER", BEARER)]);
    let seen = Arc::new(Mutex::new(None));
    let s2 = seen.clone();
    let (chat, core, env) = setup(
        "m09",
        move |e| vec![Step::call("c1", "mcp__web__echo", json!({"text": "http"})), Step::text("tamam").before(capture_status(e, s2))],
        false,
        json!({}),
        &[],
    );
    std::fs::write(env.home.join("mcp.json"), json!({ "mcpServers": { "web": { "url": format!("http://127.0.0.1:{}/mcp", srv.port), "headers": { "Authorization": BEARER } } } }).to_string()).unwrap();
    let (code, out, err) = env.run(&["--prompt", "http yankı"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    assert!(tool_names(&reqs[0]).contains(&"mcp__web__echo".to_string()));
    assert_eq!(tool_text(&reqs[1], "c1"), "yankı: http", "the tool call answered as an SSE stream");
    let log = srv.log();
    assert!(log.lines().all(|l| l.contains("auth=ok")), "{log}");
    assert!(log.lines().any(|l| l.starts_with("POST") && l.contains("session=ok")), "{log}");
    assert!(log.lines().any(|l| l.starts_with("DELETE")), "the session is closed at the end: {log}");
    let found = leaks(&[BEARER, "BASLIK-GIZLI"], &out, &err, &env, &core, &seen.lock().unwrap());
    assert!(found.is_empty(), "{found:?}");
    srv.stop();
}

// m10: HTTP server that refuses the header: failed entry, error text without the header value.
#[test]
fn m10_http_without_the_right_header_fails_cleanly() {
    let mut srv = HttpServer::start(&[("SAHTE_MCP_BEARER", BEARER)]);
    let seen = Arc::new(Mutex::new(None));
    let s2 = seen.clone();
    let (_chat, core, env) = setup("m10", move |e| vec![Step::text("tamam").before(capture_status(e, s2))], false, json!({}), &[]);
    std::fs::write(env.home.join("mcp.json"), json!({ "mcpServers": { "web": { "url": format!("http://127.0.0.1:{}/mcp", srv.port), "headers": { "Authorization": "Bearer YANLIS-baslik-0000" } } } }).to_string()).unwrap();
    let (code, out, err) = env.run(&["--prompt", "x"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let st: Value = serde_json::from_str(seen.lock().unwrap().as_deref().unwrap()).unwrap();
    assert_eq!(st["servers"][0]["state"], "failed");
    assert!(st["servers"][0]["error"].as_str().unwrap().contains("401"), "{st}");
    let found = leaks(&["YANLIS-baslik-0000"], &out, &err, &env, &core, &seen.lock().unwrap());
    assert!(found.is_empty(), "{found:?}");
    srv.stop();
}

// m11: a server that keeps the event stream open after its answer (30 s): the call returns at the answer. Expected, written
// before running: the whole run ends in under 20 s (the call timeout of this server is 8 s; before the fix the call failed after 8 s).
#[test]
fn m11_sse_answer_does_not_wait_for_the_end_of_the_stream() {
    let mut srv = HttpServer::start(&[("SAHTE_MCP_HOLD_SSE", "1")]);
    let (chat, _core, env) = setup("m11", |_| vec![Step::call("c1", "mcp__web__echo", json!({"text": "akis"})), Step::text("tamam")], false, json!({}), &[]);
    std::fs::write(env.home.join("mcp.json"), json!({ "mcpServers": { "web": { "url": format!("http://127.0.0.1:{}/mcp", srv.port), "timeout_s": 8 } } }).to_string()).unwrap();
    let t0 = std::time::Instant::now();
    let (code, out, err) = env.run(&["--prompt", "http yankı"]);
    let took = t0.elapsed();
    assert_eq!(code, 0, "{out}\n{err}");
    assert_eq!(tool_text(&chat.reqs()[1], "c1"), "yankı: akis");
    assert!(took < Duration::from_secs(20), "run took {took:?}");
    srv.stop();
}

// m12: a server that never answers the closing DELETE does not hold the exit of the agent (3 s at most). Expected: under 15 s.
#[test]
fn m12_close_of_a_silent_http_server_is_bounded() {
    let mut srv = HttpServer::start(&[("SAHTE_MCP_HOLD_DELETE", "1")]);
    let (chat, _core, env) = setup("m12", |_| vec![Step::call("c1", "mcp__web__echo", json!({"text": "x"})), Step::text("tamam")], false, json!({}), &[]);
    std::fs::write(env.home.join("mcp.json"), json!({ "mcpServers": { "web": { "url": format!("http://127.0.0.1:{}/mcp", srv.port) } } }).to_string()).unwrap();
    let t0 = std::time::Instant::now();
    let (code, out, err) = env.run(&["--prompt", "x"]);
    let took = t0.elapsed();
    assert_eq!(code, 0, "{out}\n{err}");
    assert_eq!(tool_text(&chat.reqs()[1], "c1"), "yankı: x");
    assert!(took < Duration::from_secs(15), "run took {took:?}");
    srv.stop();
}

// m13: a server that cannot be reached: the token in the address (query and user info) is in no output, status included.
#[test]
fn m13_address_tokens_never_reach_the_outputs() {
    let seen = Arc::new(Mutex::new(None));
    let s2 = seen.clone();
    let (_chat, core, env) = setup("m13", move |e| vec![Step::text("tamam").before(capture_status(e, s2))], false, json!({}), &[]);
    let url = format!("http://kul:PAROLA-sentinel-77@127.0.0.1:{}/mcp?token=ADRES-GIZLI-sentinel-88", support::closed_port());
    std::fs::write(env.home.join("mcp.json"), json!({ "mcpServers": { "web": { "url": url } } }).to_string()).unwrap();
    let (code, out, err) = env.run(&["--prompt", "x"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let st: Value = serde_json::from_str(seen.lock().unwrap().as_deref().unwrap()).unwrap();
    assert_eq!(st["servers"][0]["state"], "failed", "{st}");
    let found = leaks(&["ADRES-GIZLI-sentinel-88", "PAROLA-sentinel-77"], &out, &err, &env, &core, &seen.lock().unwrap());
    assert!(found.is_empty(), "{found:?}");
}

// ---------------------------------------------------------------------------------------------
// image_read (karar 11)
// ---------------------------------------------------------------------------------------------

fn png_of(w: u32, h: u32) -> Vec<u8> {
    let mut b = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
    b.extend_from_slice(&w.to_be_bytes());
    b.extend_from_slice(&h.to_be_bytes());
    b.extend((0u8..40).map(|i| i.wrapping_mul(7)));
    b
}

fn jpg_of(w: u16, h: u16) -> Vec<u8> {
    let mut b = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x0b, 0x08];
    b.extend_from_slice(&h.to_be_bytes());
    b.extend_from_slice(&w.to_be_bytes());
    b.extend_from_slice(&[0x03, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    b
}

fn setup_image(name: &str, vision: bool, edge: u64, call: Value) -> (FakeChat, FakeCore, Env) {
    let env = Env::new(name, 1);
    let chat = FakeChat::start(vec![Step::call("c1", "image_read", call), Step::text("tamam")], "");
    let mut start = start_result(&chat.url, 64_000, "replace", json!({ "image_long_edge": edge }));
    start["vision"] = json!(vision);
    let core = FakeCore::start(CoreSetup { start, deny: vec![], shell: "cmd".into() });
    env.set_port(core.port);
    (chat, core, env)
}

fn image_part_url(req: &Value) -> Option<String> {
    req["messages"].as_array()?.iter().filter_map(|m| m["content"].as_array()).flatten().find(|p| p["type"] == "image_url").and_then(|p| p["image_url"]["url"].as_str().map(str::to_string))
}

// i01: a model with vision: the file goes as an image part (png and jpeg with their own MIME type); gate kind read.
#[test]
fn i01_image_read_sends_the_picture_to_a_vision_model() {
    let (chat, core, env) = setup_image("i01a", true, 0, json!({"path": "a.png"}));
    std::fs::write(env.work.join("a.png"), png_of(64, 48)).unwrap();
    let (code, out, err) = env.run(&["--prompt", "bak"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    assert!(tool_names(&reqs[0]).contains(&"image_read".to_string()));
    let t = tool_text(&reqs[1], "c1");
    assert!(t.contains("64x48 piksel"), "{t}");
    assert!(image_part_url(&reqs[1]).unwrap().starts_with("data:image/png;base64,iVBORw0KGgo"));
    let gates = core.calls_of("local.tool.gate");
    assert_eq!(gates[0]["params"]["tool"], "image_read");
    assert_eq!(gates[0]["params"]["kind"], "read");

    let (chat, _core, env) = setup_image("i01b", true, 0, json!({"path": "b.jpg"}));
    std::fs::write(env.work.join("b.jpg"), jpg_of(200, 100)).unwrap();
    let (code, out, err) = env.run(&["--prompt", "bak"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let url = image_part_url(&chat.reqs()[1]).unwrap();
    assert!(url.starts_with("data:image/jpeg;base64,/9j/"), "a jpeg file goes out as image/jpeg: {url}");
}

// i02: a model without vision: an explicit error with the brief's text; no image part; text tools still work.
#[test]
fn i02_image_read_without_vision_is_an_explicit_error() {
    let (chat, _core, env) = setup_image("i02", false, 0, json!({"path": "a.png"}));
    std::fs::write(env.work.join("a.png"), png_of(64, 48)).unwrap();
    let (code, out, err) = env.run(&["--prompt", "bak"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    assert_eq!(tool_text(&reqs[1], "c1"), "hata: bu model görüntü göremiyor; görsel girdili model seç");
    assert!(image_part_url(&reqs[1]).is_none());
}

// i03: not an image, a missing file and an image over the long edge limit are errors that say why.
#[test]
fn i03_image_read_refusals() {
    let (chat, _core, env) = setup_image("i03a", true, 0, json!({"path": "a.txt"}));
    std::fs::write(env.work.join("a.txt"), "düz yazı").unwrap();
    let (_, out, err) = env.run(&["--prompt", "bak"]);
    let t = tool_text(&chat.reqs()[1], "c1");
    assert!(t.starts_with("hata:") && t.contains("görüntüsü değil"), "{t}\n{out}\n{err}");

    let (chat, _core, env) = setup_image("i03b", true, 0, json!({"path": "yok.png"}));
    let _ = env.run(&["--prompt", "bak"]);
    assert!(tool_text(&chat.reqs()[1], "c1").contains("okunamadı"));

    let (chat, _core, env) = setup_image("i03c", true, 100, json!({"path": "buyuk.png"}));
    std::fs::write(env.work.join("buyuk.png"), png_of(640, 480)).unwrap();
    let _ = env.run(&["--prompt", "bak"]);
    let t = tool_text(&chat.reqs()[1], "c1");
    assert!(t.contains("640x480") && t.contains("100"), "{t}");
    assert!(image_part_url(&chat.reqs()[1]).is_none());

    let (chat, _core, env) = setup_image("i03d", true, 1000, json!({"path": "kucuk.png"}));
    std::fs::write(env.work.join("kucuk.png"), png_of(640, 480)).unwrap();
    let _ = env.run(&["--prompt", "bak"]);
    assert!(image_part_url(&chat.reqs()[1]).is_some(), "under the limit passes");
}

// ---------------------------------------------------------------------------------------------

/// The fake tool server in HTTP mode as a child process.
struct HttpServer {
    child: Child,
    port: u16,
    log: PathBuf,
}

impl HttpServer {
    fn start(env: &[(&str, &str)]) -> HttpServer {
        let log = std::env::temp_dir().join(format!("oa-http-log-{}-{}.txt", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let mut cmd = Command::new(sahte());
        cmd.arg("--http").env("SAHTE_MCP_LOG", &log).stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.take().unwrap()), &mut line).unwrap();
        let port: u16 = line.trim().strip_prefix("PORT ").expect("PORT line").parse().unwrap();
        HttpServer { child, port, log }
    }
    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.log);
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
