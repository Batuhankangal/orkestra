//! Adım 4 tests: remote access (second address), pairing, device keys, scopes over the real
//! doors, the agent tree (INT-004), the sign-in record and the core outliving the window.
//! Only loopback addresses are used: 127.0.0.1 for the core and 127.0.0.2 as "the second
//! address" (no real network address is bound, so no firewall question appears).

use futures_util::{SinkExt, StreamExt};
use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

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

fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fake.toml"), "name = \"fake\"\ntitle = \"Fake agent\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo agent-ok\"]\n").unwrap();
    std::fs::write(dir.join("claude.toml"), "name = \"claude\"\ntitle = \"Claude stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo han-ok\"]\nchild_hooks_arg = \"--settings\"\n").unwrap();
    dir
}

async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    features_on(&r);
    r
}

/// POST /v1/invoke to any address with a chosen header; returns (HTTP status, body).
async fn post(addr: String, auth: Option<String>, id: &str, params: Value) -> (u16, Value) {
    let id = id.to_string();
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(10))).build().into();
        let mut req = agent.post(&format!("http://{addr}/v1/invoke"));
        if let Some(a) = auth {
            req = req.header("Authorization", &a);
        }
        let mut resp = req.send_json(json!({ "id": id, "params": params, "actor": "user:cli" })).unwrap();
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        (status, serde_json::from_str::<Value>(&text).unwrap_or(json!({ "raw": text })))
    })
    .await
    .unwrap()
}

async fn user(r: &Running, id: &str, params: Value) -> Value {
    let (st, v) = post(format!("127.0.0.1:{}", r.port), Some(format!("Bearer {}", r.token)), id, params.clone()).await;
    assert_eq!((st, &v["ok"]), (200, &json!(true)), "{id} {params} → {v}");
    v["result"].clone()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.2:0").unwrap().local_addr().unwrap().port()
}

fn can_connect(addr: &str) -> bool {
    std::net::TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_millis(500)).is_ok()
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws_device(addr: &str, key: Option<&str>) -> Result<Ws, String> {
    let mut req = format!("ws://{addr}/v1/ws").into_client_request().unwrap();
    let proto = match key {
        Some(k) => format!("orkestra.v1, orkestra.device.{k}"),
        None => "orkestra.v1".to_string(),
    };
    req.headers_mut().insert("Sec-WebSocket-Protocol", proto.parse().unwrap());
    tokio_tungstenite::connect_async(req).await.map(|(ws, _)| ws).map_err(|e| e.to_string())
}

async fn ws_send(ws: &mut Ws, req: u64, id: &str, params: Value) {
    let f = json!({ "type": "invoke", "req": req, "id": id, "params": params });
    ws.send(Message::Text(f.to_string().into())).await.unwrap();
}

/// Collect event kinds for `wait`.
async fn ws_events(ws: &mut Ws, wait: Duration) -> Vec<String> {
    let deadline = Instant::now() + wait;
    let mut kinds = Vec::new();
    while let Ok(Some(Ok(m))) = tokio::time::timeout_at(deadline.into(), ws.next()).await {
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(t.as_str()).unwrap();
            if v["type"] == "event" {
                kinds.push(v["event"]["kind"].as_str().unwrap_or("").to_string());
            }
        }
    }
    kinds
}

/// Items 2-6: remote listening off by default, one address, device keys, pairing rules,
/// full and narrow devices, log names, the event stream and revocation.
#[test]
fn remote_access_pairing_and_device_keys() {
    with_home("telefon-remote", |home| async move {
        let r = start(&home).await;
        let port = free_port();
        let remote = format!("127.0.0.2:{port}");
        user(&r, "settings.set", json!({ "key": "remote.port", "value": port })).await;

        // Off by default: nothing listens on the second address.
        let st = user(&r, "remote.status", json!({})).await;
        assert_eq!(st["listening"], false, "{st}");
        assert!(!can_connect(&remote), "remote listener must be off by default");

        // First pairing opens remote access in one step, on that one address.
        let p = user(&r, "device.pair.start", json!({ "address": "127.0.0.2" })).await;
        assert_eq!(p["listening"], true, "{p}");
        assert!(can_connect(&remote));
        assert!(!can_connect(&format!("127.0.0.3:{port}")), "only the chosen address listens");

        // The interface itself loads on the phone without a key (it then pairs).
        let page = {
            let url = format!("http://{remote}/");
            tokio::task::spawn_blocking(move || ureq::get(&url).call().map(|mut r| (r.status().as_u16(), r.body_mut().read_to_string().unwrap_or_default()))).await.unwrap()
        };
        let (st, html) = page.expect("the interface loads from the remote address (404: ui/dist is missing, build the interface first)");
        assert_eq!(st, 200);
        assert!(html.contains("<html") || html.contains("<!doctype") || html.contains("<!DOCTYPE"), "index.html served: {html}");

        // No key: only device.pair.claim; the local token is refused on the remote address.
        let (s1, v1) = post(remote.clone(), None, "remote.status", json!({})).await;
        assert_eq!((s1, v1["error"]["code"].as_str()), (200, Some("scope_denied")), "{v1}");
        let (s2, v2) = post(remote.clone(), Some(format!("Bearer {}", r.token)), "remote.status", json!({})).await;
        assert_eq!(s2, 401, "local token on the remote address: {v2}");
        let (s3, _) = post(remote.clone(), Some(format!("Device {}", "0".repeat(64))), "remote.status", json!({})).await;
        assert_eq!(s3, 401, "unknown device key");

        // Claim: a wrong code costs a try; the right code gives the key once; reuse fails.
        let (_, w) = post(remote.clone(), None, "device.pair.claim", json!({ "code": "AAAA-AAAA", "name": "iPhone" })).await;
        assert!(w["error"]["message"].as_str().unwrap().contains("4 tries left"), "{w}");
        let (_, c) = post(remote.clone(), None, "device.pair.claim", json!({ "code": p["code"], "name": "iPhone" })).await;
        assert_eq!(c["ok"], true, "{c}");
        let key = c["result"]["key"].as_str().unwrap().to_string();
        assert_eq!(key.len(), 64, "256 bits as hex");
        assert_eq!(c["result"]["scope"], "tam", "a paired phone has full rights by default");
        let (_, again) = post(remote.clone(), None, "device.pair.claim", json!({ "code": p["code"], "name": "iPhone2" })).await;
        assert_eq!(again["error"]["code"], "pair_refused", "{again}");
        // Only the digest is stored.
        let db = std::fs::read(home.join("orkestra.db")).unwrap_or_default();
        assert!(!db.windows(key.len()).any(|w| w == key.as_bytes()), "the device key must not be stored");

        // Full device: changes a setting and the permission mode, approves an agent's call,
        // pairs a new device. The log names the device.
        let auth = Some(format!("Device {key}"));
        let (_, s) = post(remote.clone(), auth.clone(), "settings.set", json!({ "key": "terminal.font_size", "value": 19 })).await;
        assert_eq!(s["ok"], true, "{s}");
        let (_, m) = post(remote.clone(), auth.clone(), "settings.set", json!({ "key": "permissions.mode", "value": "sorar" })).await;
        assert_eq!(m["ok"], true, "{m}");
        let ev = user(&r, "events.list", json!({ "limit": 50 })).await;
        let named = ev["events"].as_array().unwrap().iter().any(|e| e["actor"].as_str().is_some_and(|a| a.starts_with("remote:")) && e["data"]["device_name"] == "iPhone");
        assert!(named, "a remote call is logged with the device name: {ev}");
        let (port_l, token_l) = (r.port, r.token.clone());
        let ask = tokio::task::spawn_blocking(move || {
            let mut resp = ureq::post(&format!("http://127.0.0.1:{port_l}/v1/invoke"))
                .header("Authorization", &format!("Bearer {token_l}"))
                .send_json(json!({ "id": "settings.set", "params": { "key": "terminal.font_size", "value": 13 }, "actor": "agent:uzak-test" }))
                .unwrap();
            serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let approval_id = loop {
            let l = user(&r, "approval.list", json!({})).await;
            if let Some(a) = l["approvals"].as_array().and_then(|a| a.first()) {
                break a["approval_id"].clone();
            }
            assert!(Instant::now() < deadline, "no approval appeared");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let (_, ar) = post(remote.clone(), auth.clone(), "approval.respond", json!({ "approval_id": approval_id, "approve": true })).await;
        assert_eq!(ar["ok"], true, "{ar}");
        assert_eq!(ask.await.unwrap()["ok"], true, "the phone's approval lets the agent's call run");
        // The phone loosens the permission mode itself: no approval appears, the call passes.
        let (_, loose) = post(remote.clone(), auth.clone(), "settings.set", json!({ "key": "permissions.mode", "value": "tam" })).await;
        assert_eq!(loose["ok"], true, "a full device loosens the mode like the user: {loose}");
        assert_eq!(user(&r, "approval.list", json!({})).await["approvals"].as_array().unwrap().len(), 0);
        assert_eq!(user(&r, "settings.get", json!({ "key": "permissions.mode" })).await["value"], "tam");
        let (_, back) = post(remote.clone(), auth.clone(), "settings.set", json!({ "key": "permissions.mode", "value": "program" })).await;
        assert_eq!(back["ok"], true, "{back}");

        // A narrow device (gor), paired from the full device: reads, cannot write, cannot raise.
        let (_, p2) = post(remote.clone(), auth.clone(), "device.pair.start", json!({ "scope": "gor" })).await;
        assert_eq!(p2["ok"], true, "a full device pairs a new device: {p2}");
        let (_, c2) = post(remote.clone(), None, "device.pair.claim", json!({ "code": p2["result"]["code"], "name": "Tablet" })).await;
        let key2 = c2["result"]["key"].as_str().unwrap().to_string();
        let auth2 = Some(format!("Device {key2}"));
        let (_, rd) = post(remote.clone(), auth2.clone(), "tree.show", json!({})).await;
        assert_eq!(rd["ok"], true, "{rd}");
        let (_, wr) = post(remote.clone(), auth2.clone(), "settings.set", json!({ "key": "terminal.font_size", "value": 20 })).await;
        assert_eq!(wr["error"]["code"], "scope_denied", "{wr}");
        assert!(wr["error"]["message"].as_str().unwrap().contains("gor"), "the reason names the scope: {wr}");
        let (_, up) = post(remote.clone(), auth2.clone(), "device.pair.start", json!({ "scope": "tam" })).await;
        assert_eq!(up["error"]["code"], "scope_denied", "a narrow device cannot raise its scope: {up}");

        // Event stream: needs a key; the pairing code goes to full devices only.
        assert!(ws_device(&remote, None).await.is_err(), "the stream needs a device key");
        let mut full = ws_device(&remote, Some(&key)).await.unwrap();
        let mut narrow = ws_device(&remote, Some(&key2)).await.unwrap();
        ws_send(&mut full, 1, "events.subscribe", json!({})).await;
        ws_send(&mut narrow, 1, "events.subscribe", json!({})).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        user(&r, "device.pair.start", json!({})).await;
        user(&r, "device.pair.cancel", json!({})).await;
        let fk = ws_events(&mut full, Duration::from_millis(800)).await;
        let nk = ws_events(&mut narrow, Duration::from_millis(800)).await;
        assert!(fk.iter().any(|k| k == "device.pair.code"), "full device sees the code: {fk:?}");
        assert!(!nk.iter().any(|k| k == "device.pair.code"), "narrow device must not see the code: {nk:?}");
        assert!(nk.iter().any(|k| k == "device.pair.cancelled"), "narrow device still gets other events: {nk:?}");

        // Expired code and five wrong tries.
        let p3 = user(&r, "device.pair.start", json!({})).await;
        r.daemon.remote.age_pairing(10 * 60 * 1000);
        let (_, ex) = post(remote.clone(), None, "device.pair.claim", json!({ "code": p3["code"], "name": "Geç" })).await;
        assert!(ex["error"]["message"].as_str().unwrap().contains("expired"), "{ex}");
        let p4 = user(&r, "device.pair.start", json!({})).await;
        for i in 0..5 {
            let (_, w) = post(remote.clone(), None, "device.pair.claim", json!({ "code": "BBBB-BBBB", "name": "Kötü" })).await;
            if i == 4 {
                assert!(w["error"]["message"].as_str().unwrap().contains("cancelled"), "{w}");
            }
        }
        let (_, late) = post(remote.clone(), None, "device.pair.claim", json!({ "code": p4["code"], "name": "Kötü" })).await;
        assert_eq!(late["error"]["code"], "pair_refused", "after 5 wrong tries the right code is dead too: {late}");

        // Revoke: the open stream closes, the key stops working.
        let list = user(&r, "device.list", json!({})).await;
        let phone = list["devices"].as_array().unwrap().iter().find(|d| d["name"] == "iPhone").unwrap()["device_id"].clone();
        let rv = user(&r, "device.revoke", json!({ "device_id": phone, "confirm": true })).await;
        assert!(rv["closed_connections"].as_u64().unwrap() >= 1, "{rv}");
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match full.next().await {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return true,
                    _ => {}
                }
            }
        })
        .await
        .unwrap_or(false);
        assert!(closed, "the revoked device's stream must close");
        let (s4, _) = post(remote.clone(), auth.clone(), "remote.status", json!({})).await;
        assert_eq!(s4, 401, "revoked key");

        // A device key on the local listener: the device, not the user.
        let (_, lw) = post(format!("127.0.0.1:{}", r.port), auth2.clone(), "settings.set", json!({ "key": "terminal.font_size", "value": 20 })).await;
        assert_eq!(lw["error"]["code"], "scope_denied", "{lw}");

        // Turning remote access off closes the second address.
        user(&r, "settings.set", json!({ "key": "remote.enabled", "value": false })).await;
        let deadline = Instant::now() + Duration::from_secs(5);
        while can_connect(&remote) {
            assert!(Instant::now() < deadline, "remote listener did not stop");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        drop(narrow);
        r.stop().await;
    });
}

async fn wait_file_json(path: &Path) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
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

/// Type a curl call into terminal `tid` (the call comes from that terminal's process tree).
async fn call_from(r: &Running, home: &Path, tid: u64, tag: &str, id: &str, params: Value) -> Value {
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
    user(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    wait_file_json(&out).await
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

/// Shape of a tree for the restart comparison: (where, id, name, kind, depth).
fn shape(tree: &Value) -> Vec<String> {
    fn walk(n: &Value, at: &str, depth: usize, out: &mut Vec<String>) {
        out.push(format!("{at}|{}|{}|{}|{depth}", n["terminal_id"], n["name"], n["kind"]));
        for c in n["children"].as_array().into_iter().flatten() {
            walk(c, at, depth + 1, out);
        }
    }
    let mut out = vec![format!("han|{}|{}", tree["han"]["name"], tree["han"]["kind"])];
    for p in tree["projects"].as_array().into_iter().flatten() {
        for s in p["sessions"].as_array().into_iter().flatten() {
            walk(s, p["project_id"].as_str().unwrap_or(""), 0, &mut out);
        }
    }
    for s in tree["unassigned"].as_array().into_iter().flatten() {
        walk(s, "-", 0, &mut out);
    }
    out
}

/// Item 13: three nested sessions under the right project, a session without a project, a
/// sub agent report from another session refused, Han closed shows "closed", same tree after
/// a restart.
#[test]
fn agent_tree_nesting_reports_and_restart() {
    with_home("telefon-tree", |home| async move {
        let repo = home.join("proje");
        std::fs::create_dir_all(&repo).unwrap();
        let elsewhere = home.join("baska");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let r = start(&home).await;
        user(&r, "settings.set", json!({ "key": "han.cwd", "value": elsewhere.display().to_string() })).await;
        user(&r, "settings.set", json!({ "key": "agents.max_running", "value": 8 })).await;
        let p = user(&r, "project.add", json!({ "path": repo.display().to_string() })).await;
        let pid = p["project"]["project_id"].as_str().unwrap().to_string();

        // An agent asking "who is doing what" finds the tree command first.
        let found = user(&r, "command.search", json!({ "query": "kim ne yapıyor" })).await;
        assert_eq!(found["results"][0]["id"], "tree.show", "{found}");
        // Han: the fixed root; tree.show answers even before Han opens.
        let t0 = user(&r, "tree.show", json!({})).await;
        assert_eq!((t0["han"]["name"].as_str(), t0["han"]["state"].as_str()), (Some("Han"), Some("closed")), "{t0}");
        let han = user(&r, "han.open", json!({})).await;
        let htid = han["terminal"]["id"].as_u64().unwrap();
        let again = user(&r, "han.open", json!({})).await;
        assert_eq!(again["opened"], false, "one Han");
        assert!(han["terminal"]["args"].as_array().unwrap().iter().any(|a| a == "--settings"), "hook binding by launch argument: {han}");
        let hooks: Value = serde_json::from_str(&std::fs::read_to_string(home.join("hooks-orkestra.json")).unwrap()).unwrap();
        assert!(hooks["hooks"]["SubagentStart"][0]["hooks"][0]["command"].as_str().unwrap().ends_with("child-report"), "{hooks}");

        // Han opens session A in the project; A opens B; B opens C (all in the project).
        let a = call_from(&r, &home, htid, "a", "agent.launch", json!({ "program": "fake", "project_id": pid, "title": "A" })).await;
        let atid = a["result"]["terminal"]["id"].as_u64().expect(&a.to_string());
        let b = call_from(&r, &home, atid, "b", "agent.launch", json!({ "program": "fake", "cwd": repo.display().to_string(), "title": "B" })).await;
        let btid = b["result"]["terminal"]["id"].as_u64().expect(&b.to_string());
        let c = call_from(&r, &home, btid, "c", "agent.launch", json!({ "program": "fake", "cwd": repo.join("").display().to_string(), "title": "C" })).await;
        let ctid = c["result"]["terminal"]["id"].as_u64().expect(&c.to_string());
        // A session without a project.
        let lone = user(&r, "agent.launch", json!({ "program": "fake", "cwd": elsewhere.display().to_string(), "title": "Yalniz" })).await;
        let ltid = lone["terminal"]["id"].as_u64().unwrap();

        let tree = user(&r, "tree.show", json!({})).await;
        let proj = tree["projects"].as_array().unwrap().iter().find(|x| x["project_id"] == pid.as_str()).unwrap();
        let sessions = proj["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1, "A at the top of the project: {tree}");
        assert_eq!(sessions[0]["terminal_id"], atid);
        assert_eq!(sessions[0]["opened_by"], "han", "Han's session sits under the project, opener noted");
        assert_eq!(sessions[0]["children"][0]["terminal_id"], btid, "{tree}");
        assert_eq!(sessions[0]["children"][0]["children"][0]["terminal_id"], ctid, "three levels: {tree}");
        assert!(find(tree["unassigned"].as_array().unwrap(), ltid).is_some(), "session without a project: {tree}");
        assert!(find(sessions, ltid).is_none());

        // Sub agent reports: own terminal accepted, another session's terminal refused.
        let own = call_from(&r, &home, btid, "rep-own", "agent.child.report", json!({ "event": "started", "child_id": "x1", "name": "Explore" })).await;
        assert_eq!(own["ok"], true, "{own}");
        let other = call_from(&r, &home, ctid, "rep-other", "agent.child.report", json!({ "event": "started", "child_id": "x2", "terminal_id": btid })).await;
        assert_eq!(other["error"]["code"], "denied", "{other}");
        // A caller outside every terminal cannot report, whatever it declares.
        let (_, declared) = post(format!("127.0.0.1:{}", r.port), Some(format!("Bearer {}", r.token)), "agent.child.report", json!({ "event": "started", "child_id": "x3", "terminal_id": btid })).await;
        assert_eq!(declared["error"]["code"], "denied", "{declared}");
        let tree = user(&r, "tree.show", json!({})).await;
        let bn = find(tree["projects"].as_array().unwrap().iter().find(|x| x["project_id"] == pid.as_str()).unwrap()["sessions"].as_array().unwrap(), btid).unwrap();
        assert_eq!(bn["subagents"].as_array().unwrap().len(), 1, "{bn}");
        assert_eq!(bn["subagents"][0]["name"], "Explore");
        assert_eq!(bn["subagents_reported"], false, "the fake program binds no hooks");
        assert_eq!(tree["han"]["subagents_reported"], true, "claude stand-in binds the hooks");

        // Restart: same tree.
        let before = shape(&user(&r, "tree.show", json!({})).await);
        r.stop().await;
        let r = start(&home).await;
        let after = shape(&user(&r, "tree.show", json!({})).await);
        assert_eq!(before, after, "the tree is the same after a restart");

        // Han closed: the node stays and reads "closed".
        let h = user(&r, "han.show", json!({})).await;
        user(&r, "terminal.close", json!({ "terminal_id": h["terminal_id"], "confirm": true })).await;
        let h2 = user(&r, "han.show", json!({})).await;
        assert_eq!(h2["state"], "closed", "{h2}");
        let t = user(&r, "tree.show", json!({})).await;
        assert_eq!(t["han"]["state"], "closed");
        r.stop().await;
    });
}

/// Item 11 (karar 10): the sign-in record is written, read and removed on a test key; the
/// real Run record stays exactly as it was.
#[test]
fn autostart_uses_the_test_key_and_leaves_the_real_record() {
    with_home("telefon-autostart", |home| async move {
        let real_before = orkestra_daemon::netaddr::reg_read(orkestra_daemon::netaddr::RUN_KEY, orkestra_daemon::netaddr::RUN_VALUE);
        let r = start(&home).await;
        let root = format!("Software\\OrkestraTest-autostart-{}", std::process::id());
        *r.daemon.run_key.lock().unwrap() = format!("{root}\\Run");
        r.core.write_setting_as("autostart.enabled", "", Some(&json!(true)), "user:cli", None).unwrap();
        assert_eq!(user(&r, "app.autostart.status", json!({})).await["enabled"], false);
        let on = user(&r, "app.autostart.enable", json!({})).await;
        assert_eq!((on["enabled"].as_bool(), on["matches"].as_bool()), (Some(true), Some(true)), "{on}");
        let cmd = orkestra_daemon::netaddr::reg_read(&format!("{root}\\Run"), "Orkestra").unwrap();
        assert!(cmd.contains("--home") && cmd.contains(&home.display().to_string()), "{cmd}");
        let off = user(&r, "app.autostart.disable", json!({})).await;
        assert_eq!((off["enabled"].as_bool(), off["changed"].as_bool()), (Some(false), Some(true)), "{off}");
        assert_eq!(orkestra_daemon::netaddr::reg_read(&format!("{root}\\Run"), "Orkestra"), None);
        orkestra_daemon::netaddr::reg_delete_tree(&root).unwrap();
        let real_after = orkestra_daemon::netaddr::reg_read(orkestra_daemon::netaddr::RUN_KEY, orkestra_daemon::netaddr::RUN_VALUE);
        assert_eq!(real_before, real_after, "the real sign-in record must not change");
        r.stop().await;
    });
}

/// Item 11: the window is only a client. When its stream closes, the core and its terminals
/// keep running.
#[test]
fn core_and_terminals_outlive_the_window() {
    with_home("telefon-window", |home| async move {
        let r = start(&home).await;
        let url = format!("ws://127.0.0.1:{}/v1/ws?token={}&actor=user:desktop", r.port, r.token);
        let (mut window, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        ws_send(&mut window, 1, "events.subscribe", json!({})).await;
        let t = user(&r, "terminal.open", json!({ "shell": "cmd" })).await;
        let tid = t["terminal"]["id"].as_u64().unwrap();
        window.close(None).await.unwrap();
        drop(window);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let info = user(&r, "terminal.list", json!({})).await;
        let term = info["terminals"].as_array().unwrap().iter().find(|x| x["id"] == tid).cloned().unwrap();
        assert_eq!(term["running"], true, "the terminal runs after the window closed: {term}");
        assert_eq!(user(&r, "app.info", json!({})).await["version"].is_string(), true);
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
