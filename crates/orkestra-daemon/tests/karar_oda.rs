//! Adım 5a tests: room (MIMARI §13.1) and debate (§13.2, karar 5-8). Members are stand-in
//! programs (cmd.exe with a `[member]` section); their calls are typed into their own terminal
//! (`call_from`), so the core finds the caller from the process tree.
//!
//! `ORKESTRA_TEST_DEBATE_SECONDS=1` (set once for this test binary) makes one minute of
//! `timeout_minutes` last one second; each test picks its phase length with `timeout_minutes`.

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
    static UNIT: std::sync::Once = std::sync::Once::new();
    // SAFETY: set once, before any core of this binary reads it; every test sets the same value.
    UNIT.call_once(|| unsafe { std::env::set_var("ORKESTRA_TEST_DEBATE_SECONDS", "1") });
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
    // Stand-in member: an interactive cmd that prints its first prompt (the task file path).
    std::fs::write(
        dir.join("uye.toml"),
        "name = \"uye\"\ntitle = \"Uye\"\nprogram = \"cmd.exe\"\nargs = [\"/k\"]\n[member]\nprompt = \"echo uye-hazir {brief}\"\nadd_dir_arg = \"--add-dir\"\n",
    )
    .unwrap();
    dir
}

async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    features_on(&r);
    r
}

/// A user call over HTTP; returns the whole answer ({ok, result | error}).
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

async fn user(r: &Running, id: &str, params: Value) -> Value {
    let v = call(r, id, params.clone()).await;
    assert_eq!(v["ok"], true, "{id} {params} → {v}");
    v["result"].clone()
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

/// Type a curl call into terminal `tid` (the call comes from that terminal's process tree);
/// returns the whole answer.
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
    crate::prompt::wait_prompt(r, tid).await;
    user(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    wait_file_json(&out).await
}

async fn screen(r: &Running, tid: u64) -> String {
    user(r, "terminal.read", json!({ "terminal_id": tid, "lines": 200 })).await["text"].as_str().unwrap_or("").to_string()
}

async fn wait_screen(r: &Running, tid: u64, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let text = screen(r, tid).await;
        if text.contains(needle) {
            return text;
        }
        assert!(Instant::now() < deadline, "screen of terminal {tid} never showed {needle:?}: {text:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn wait_phase(r: &Running, id: &Value, phase: &str, secs: u64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let d = user(r, "debate.show", json!({ "debate_id": id })).await["debate"].clone();
        if d["phase"] == phase {
            return d;
        }
        assert!(Instant::now() < deadline, "debate never reached phase {phase}: {d}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn tid_of(v: &Value) -> u64 {
    v["terminal"]["id"].as_u64().unwrap()
}

/// Room (§13.1): two members write at the same time and each gets the other's message on its
/// terminal; a member cannot write as another member; an agent that is not a member cannot
/// read, show or write; a long message goes to a file.
#[test]
fn room_members_talk_at_once_and_identity_is_the_core_s() {
    with_home("oda", |home| async move {
        let r = start(&home).await;
        let a = tid_of(&user(&r, "agent.launch", json!({ "program": "fake", "title": "a" })).await);
        let b = tid_of(&user(&r, "agent.launch", json!({ "program": "fake", "title": "b" })).await);
        let c = tid_of(&user(&r, "agent.launch", json!({ "program": "fake", "title": "c" })).await);
        for t in [a, b, c] {
            wait_screen(&r, t, "agent-ok").await;
        }
        let room = user(&r, "room.open", json!({ "title": "ortak", "members": [a, b] })).await["room"].clone();
        let rid = room["room_id"].clone();
        let (na, nb) = (format!("fake-{a}"), format!("fake-{b}"));
        let names: Vec<&str> = room["members"].as_array().unwrap().iter().map(|m| m["member"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["user", na.as_str(), nb.as_str()], "{room}");

        // Both members write at the same time.
        let (pa, pb) = tokio::join!(
            call_from(&r, &home, a, "post-a", "room.post", json!({ "room_id": rid, "text": "selam-a-1q2w" })),
            call_from(&r, &home, b, "post-b", "room.post", json!({ "room_id": rid, "text": "selam-b-3e4r" })),
        );
        assert_eq!((pa["ok"].clone(), pa["result"]["message"]["from"].clone()), (json!(true), json!(na)), "{pa}");
        assert_eq!((pb["ok"].clone(), pb["result"]["message"]["from"].clone()), (json!(true), json!(nb)), "{pb}");
        assert_eq!(pa["result"]["delivered"], json!([b]), "{pa}");
        assert_eq!(pb["result"]["delivered"], json!([a]), "{pb}");
        wait_screen(&r, b, "selam-a-1q2w").await;
        wait_screen(&r, a, "selam-b-3e4r").await;
        assert!(!screen(&r, c).await.contains("selam-a-1q2w"), "the non-member got no line");

        // A member cannot write as another member.
        let forged = call_from(&r, &home, a, "forge", "room.post", json!({ "room_id": rid, "text": "sahte", "from": nb })).await;
        assert_eq!(forged["error"]["code"], "denied", "{forged}");

        // An agent that is not a member: no read, no show, no write, not in its list.
        let mut refused = 0;
        for (tag, id, params) in [
            ("c-read", "room.read", json!({ "room_id": rid })),
            ("c-show", "room.show", json!({ "room_id": rid })),
            ("c-post", "room.post", json!({ "room_id": rid, "text": "giremem" })),
        ] {
            let v = call_from(&r, &home, c, tag, id, params).await;
            assert_eq!(v["error"]["code"], "denied", "{id}: {v}");
            refused += 1;
        }
        assert_eq!(refused, 3);
        let cl = call_from(&r, &home, c, "c-list", "room.list", json!({})).await;
        assert_eq!(cl["result"]["rooms"], json!([]), "{cl}");
        // Positive control: a member reads the room.
        let ar = call_from(&r, &home, a, "a-read", "room.read", json!({ "room_id": rid })).await;
        assert_eq!(ar["result"]["messages"].as_array().map(|m| m.len()), Some(2), "{ar}");

        // A long message (over room.inline_limit) goes to a file; the line has the first line
        // and the path.
        user(&r, "settings.set", json!({ "key": "room.inline_limit", "value": 200 })).await;
        let long = format!("uzun-ilk-satir-5t6y\n{}", "x".repeat(400));
        let m = user(&r, "room.post", json!({ "room_id": rid, "text": long })).await["message"].clone();
        let file = m["file"].as_str().expect("long message has a file").to_string();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), long);
        assert_eq!(m["text"], "uzun-ilk-satir-5t6y", "{m}");
        let fname = Path::new(&file).file_name().unwrap().to_str().unwrap().to_string();
        let sa = wait_screen(&r, a, "uzun-ilk-satir-5t6y").await;
        assert!(sa.replace(['\n', '\r'], "").contains(&fname), "the line names the file: {sa}");
        assert!(!sa.contains(&"x".repeat(300)), "the long text itself is not typed");

        // The room.message event carries no text and is not stored in the event log.
        let ev = user(&r, "events.list", json!({ "kind": "room.message", "limit": 50 })).await;
        assert_eq!(ev["events"], json!([]), "{ev}");
        r.stop().await;
    });
}

/// Debate (§13.2): members start together; phase 1 is invisible on every path (karar 6);
/// simplest_path empty is refused; a member cannot write to the debate room in phase 1;
/// phase 2 shows the opinions (positive control); a decision with objections and no divergent
/// items is refused (karar 7).
#[test]
fn debate_phase1_invisible_then_open_and_divergence_required() {
    with_home("tartisma", |home| async move {
        let r = start(&home).await;
        let han = tid_of(&user(&r, "han.open", json!({ "program": "fake" })).await);
        let started = user(
            &r,
            "debate.start",
            json!({ "question": "Kayıt nerede tutulsun?", "members": [{ "program": "uye", "name": "ali" }, { "program": "uye", "name": "veli" }], "timeout_minutes": 240 }),
        )
        .await["debate"]
            .clone();
        let id = started["debate_id"].clone();
        let rid = started["room_id"].clone();
        assert_eq!(started["phase"], "opinion");
        assert_eq!(started["decider"], "han", "Han runs, so Han decides: {started}");
        let ms = started["members"].as_array().unwrap();
        assert_eq!(ms.len(), 2, "{started}");
        let times: Vec<u64> = ms.iter().map(|m| orkestra_core::parse_rfc3339_utc(m["started_at"].as_str().unwrap()).unwrap()).collect();
        let spread = times.iter().max().unwrap() - times.iter().min().unwrap();
        assert!(spread < 5000, "members start together: {spread} ms apart");
        let (ali, veli) = (ms[0]["terminal_id"].as_u64().unwrap(), ms[1]["terminal_id"].as_u64().unwrap());
        wait_screen(&r, ali, "uye-hazir").await;
        wait_screen(&r, veli, "uye-hazir").await;
        let folder = PathBuf::from(user(&r, "debate.show", json!({ "debate_id": id })).await["debate"]["folder"].as_str().unwrap());

        // simplest_path empty: refused.
        let empty = call_from(&r, &home, veli, "bos", "debate.opinion", json!({ "debate_id": id, "proposal": "p", "rationale": "g", "simplest_path": "   ", "risk": "r" })).await;
        assert_eq!(empty["error"]["code"], "bad_params", "{empty}");

        // Ali gives an opinion with a unique marker word.
        const MARK: &str = "ISARET-ALI-7f3k9q";
        let op = call_from(&r, &home, ali, "op-ali", "debate.opinion", json!({ "debate_id": id, "proposal": format!("öneri {MARK}"), "rationale": MARK, "simplest_path": format!("yol {MARK}"), "risk": MARK })).await;
        assert_eq!(op["ok"], true, "{op}");
        assert!(op.to_string().contains(MARK), "the member sees its own opinion: {op}");
        assert_eq!(op["result"]["debate"]["folder"], Value::Null, "the folder never goes to an agent");
        // Positive control: the marker is findable (the user sees it).
        assert!(user(&r, "debate.show", json!({ "debate_id": id })).await.to_string().contains(MARK));

        // Ali also tries to post the marker to the room in phase 1: refused, and the refused
        // call's text must not reach the call log (room.post is a private-param command).
        let a_post = call_from(&r, &home, ali, "a-post", "room.post", json!({ "room_id": rid, "text": format!("erken {MARK}") })).await;
        assert_eq!(a_post["error"]["code"], "phase_closed", "{a_post}");

        // Every path from Veli in phase 1: the marker is nowhere.
        let mut paths = 0;
        for (tag, cmd, params) in [
            ("v-room-read", "room.read", json!({ "room_id": rid })),
            ("v-room-show", "room.show", json!({ "room_id": rid })),
            ("v-room-list", "room.list", json!({})),
            ("v-deb-show", "debate.show", json!({ "debate_id": id })),
            ("v-deb-list", "debate.list", json!({})),
            ("v-events", "events.list", json!({ "limit": 1000 })),
            ("v-tree", "tree.show", json!({})),
            ("v-approvals", "approval.list", json!({})),
        ] {
            let v = call_from(&r, &home, veli, tag, cmd, params).await;
            assert_eq!(v["ok"], true, "{cmd}: {v}");
            assert!(!v.to_string().contains(MARK), "{cmd} shows Ali's opinion in phase 1: {v}");
            paths += 1;
        }
        let peek = call_from(&r, &home, veli, "v-peek", "terminal.read", json!({ "terminal_id": ali, "lines": 200 })).await;
        assert_eq!(peek["error"]["code"], "denied", "{peek}");
        assert!(!peek.to_string().contains(MARK));
        paths += 1;
        assert!(!screen(&r, veli).await.contains(MARK), "Veli's own screen");
        paths += 1;
        // Disk (karar 6): Veli's own tools (claude PreToolUse → agent.tool.check) may not touch
        // the data folder — the database holds Ali's opinion — nor Ali's task folder, even with
        // an empty restricted list; Veli's own task folder stays open.
        // Expected before running: db → deny, Ali's folder → deny, Veli's folder → none.
        let briefs = r.core.home.join("debate-briefs").join(id.as_str().unwrap());
        for (tag, target, want) in [
            ("t-db", r.core.home.join("orkestra.db"), "deny"),
            ("t-ali", briefs.join("ali").join("x.md"), "deny"),
            ("t-own", briefs.join("veli").join("x.md"), "none"),
        ] {
            let v = call_from(&r, &home, veli, tag, "agent.tool.check", json!({ "tool": "Read", "paths": [target.display().to_string()] })).await;
            assert_eq!(v["result"]["decision"], want, "{tag}: {v}");
        }
        paths += 1;
        assert_eq!(paths, 11, "compared paths");
        assert!(!folder.join("gorus-ali.md").exists(), "no opinion file in phase 1");
        let v_post = call_from(&r, &home, veli, "v-post", "room.post", json!({ "room_id": rid, "text": "erken" })).await;
        assert_eq!(v_post["error"]["code"], "phase_closed", "{v_post}");

        // Veli's opinion: every member answered → phase 2 opens; opinions become visible.
        let op2 = call_from(&r, &home, veli, "op-veli", "debate.opinion", json!({ "debate_id": id, "proposal": "dosyada", "rationale": "basit", "simplest_path": "tek dosya", "risk": "kilit" })).await;
        assert_eq!(op2["result"]["debate"]["phase"], "rebuttal", "{op2}");
        let shown = call_from(&r, &home, veli, "v-show-2", "debate.show", json!({ "debate_id": id })).await;
        assert!(shown.to_string().contains(MARK), "phase 2: debate.show gives Ali's opinion: {shown}");
        assert!(folder.join("gorus-ali.md").is_file() && folder.join("gorus-veli.md").is_file());
        wait_screen(&r, veli, "debate.rebuttal").await;
        let peek2 = call_from(&r, &home, veli, "v-peek-2", "terminal.read", json!({ "terminal_id": ali })).await;
        assert_eq!(peek2["ok"], true, "phase 2: reading is open again: {peek2}");
        // Phase 2: members write to the debate room freely (the phase 1 gate passes now).
        let free = call_from(&r, &home, veli, "v-post-2", "room.post", json!({ "room_id": rid, "text": "serbest-yazi-8u9i" })).await;
        assert_eq!(free["ok"], true, "{free}");
        assert_eq!(free["result"]["delivered"], json!([ali]), "{free}");
        wait_screen(&r, ali, "serbest-yazi-8u9i").await;

        // A rebuttal must answer every other opinion once.
        let short = call_from(&r, &home, ali, "reb-bad", "debate.rebuttal", json!({ "debate_id": id, "responses": [], "own": "keep" })).await;
        assert_eq!(short["error"]["code"], "bad_params", "{short}");
        let ra = call_from(&r, &home, ali, "reb-ali", "debate.rebuttal", json!({ "debate_id": id, "responses": [{ "member": "veli", "stance": "object", "reason": "kilit sorunu" }], "own": "keep" })).await;
        assert_eq!(ra["ok"], true, "{ra}");
        let rv = call_from(&r, &home, veli, "reb-veli", "debate.rebuttal", json!({ "debate_id": id, "responses": [{ "member": "ali", "stance": "agree", "reason": "olur" }], "own": "change", "change_note": "SQLite" })).await;
        assert_eq!(rv["result"]["debate"]["phase"], "decision", "{rv}");
        assert_eq!(rv["result"]["debate"]["objections"], 1);
        // Han gets the decision line (it is the decider).
        wait_screen(&r, han, "debate.decide").await;

        // Karar 7: an objection is recorded, divergent is empty → refused.
        let bare = call(&r, "debate.decide", json!({ "debate_id": id, "decision": "SQLite", "rationale": "ikisi de", "divergent": [] })).await;
        assert_eq!(bare["error"]["code"], "divergence_required", "{bare}");
        // A member cannot decide.
        let by_member = call_from(&r, &home, ali, "m-decide", "debate.decide", json!({ "debate_id": id, "decision": "x", "rationale": "y" })).await;
        assert_eq!(by_member["error"]["code"], "denied", "{by_member}");
        let done = user(
            &r,
            "debate.decide",
            json!({ "debate_id": id, "decision": "SQLite", "rationale": "ikisi de", "divergent": [{ "item": "kilit", "positions": [{ "member": "ali", "says": "sorun" }, { "member": "veli", "says": "sorun değil" }] }] }),
        )
        .await;
        assert_eq!(done["debate"]["phase"], "done", "{done}");
        let doc = std::fs::read_to_string(done["file"].as_str().unwrap()).unwrap();
        // The debate folder never goes to an agent, not even after the decision.
        let han_view = call_from(&r, &home, han, "han-show", "debate.show", json!({ "debate_id": id })).await;
        assert_eq!((han_view["result"]["debate"]["folder"].clone(), han_view["result"]["debate"]["decision_file"].clone()), (Value::Null, Value::Null), "{han_view}");
        assert!(done["debate"]["decision_file"].is_string(), "the user sees the decision file");
        assert!(doc.contains("kilit") && doc.contains("sorun değil"), "{doc}");
        // Members close (debate.keep_members is off).
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let list = user(&r, "terminal.list", json!({})).await;
            let open: Vec<u64> = list["terminals"].as_array().unwrap().iter().filter_map(|t| t["id"].as_u64()).filter(|t| *t == ali || *t == veli).collect();
            if open.is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "members still open: {open:?}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        r.stop().await;
    });
}

/// Phase time (timeout / (1 + rounds)): a member that gives no opinion is recorded as
/// missing; when the rebuttal phase also times out the debate moves to the decision phase.
#[test]
fn debate_timeout_records_missing_member_and_moves_to_decision() {
    with_home("tartisma-sure", |home| async move {
        let r = start(&home).await;
        // 16 "minutes" × 1 s, one round → 8 s per phase.
        let started = user(
            &r,
            "debate.start",
            json!({ "question": "Süre?", "members": [{ "program": "uye", "name": "a" }, { "program": "uye", "name": "b" }, { "program": "uye", "name": "c" }], "timeout_minutes": 16, "rounds": 1 }),
        )
        .await["debate"]
            .clone();
        let id = started["debate_id"].clone();
        assert_eq!(started["decider"], "user", "Han does not run: {started}");
        let t: Vec<u64> = started["members"].as_array().unwrap().iter().map(|m| m["terminal_id"].as_u64().unwrap()).collect();
        for (i, name) in ["a", "b"].iter().enumerate() {
            wait_screen(&r, t[i], "uye-hazir").await;
            let v = call_from(&r, &home, t[i], &format!("op-{name}"), "debate.opinion", json!({ "debate_id": id, "proposal": "p", "rationale": "g", "simplest_path": "s", "risk": "r" })).await;
            assert_eq!(v["result"]["debate"]["phase"], "opinion", "c has not answered yet: {v}");
        }
        let d = wait_phase(&r, &id, "rebuttal", 20).await;
        let missing: Vec<&Value> = d["opinions"].as_array().unwrap().iter().filter(|o| o["missing"] == true).collect();
        assert_eq!(missing.len(), 1, "{d}");
        assert_eq!(missing[0]["member"], "c");
        assert_eq!(missing[0]["opinion"], "none");
        let c = d["members"].as_array().unwrap().iter().find(|m| m["name"] == "c").unwrap().clone();
        assert_eq!(c["opinion"], "none", "{c}");
        // Nobody writes a rebuttal: the phase times out → decision.
        let d = wait_phase(&r, &id, "decision", 20).await;
        assert_eq!(d["rebuttals"], json!([]), "{d}");
        // Without objections an empty divergent list is accepted.
        let done = user(&r, "debate.decide", json!({ "debate_id": id, "decision": "k", "rationale": "g" })).await;
        assert_eq!(done["debate"]["phase"], "done");
        r.stop().await;
    });
}

/// Karar 8: when agents.max_running cannot hold every member, debate.start fails with the
/// reason and opens no member (no terminal, no debate, no room).
#[test]
fn debate_over_the_agent_limit_opens_nobody() {
    with_home("tartisma-sinir", |home| async move {
        let r = start(&home).await;
        user(&r, "settings.set", json!({ "key": "agents.max_running", "value": 2 })).await;
        user(&r, "agent.launch", json!({ "program": "fake" })).await;
        let before = user(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap().len();
        assert_eq!(before, 1);
        let v = call(&r, "debate.start", json!({ "question": "Sınır?", "members": [{ "program": "uye" }, { "program": "uye" }] })).await;
        assert_eq!(v["error"]["code"], "limit_reached", "{v}");
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.contains("agents.max_running") && msg.contains('2'), "{msg}");
        assert_eq!(user(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap().len(), before, "no member opened");
        assert_eq!(user(&r, "debate.list", json!({ "include_done": true })).await["debates"], json!([]));
        assert_eq!(user(&r, "room.list", json!({ "include_closed": true })).await["rooms"], json!([]));
        // Positive control: with room for both, the same call opens two members.
        user(&r, "settings.set", json!({ "key": "agents.max_running", "value": 3 })).await;
        let ok = user(&r, "debate.start", json!({ "question": "Sınır?", "members": [{ "program": "uye" }, { "program": "uye" }] })).await;
        let names: Vec<&str> = ok["debate"]["members"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["uye", "uye-2"]);
        user(&r, "debate.stop", json!({ "debate_id": ok["debate"]["debate_id"] })).await;
        r.stop().await;
    });
}

/// Karar 1: after a core restart a running debate is `stopped` (note `core_stopped`), its
/// room is closed and its member terminals are not reopened.
#[test]
fn debate_stops_on_restart_and_members_are_not_reopened() {
    with_home("tartisma-yeniden", |home| async move {
        let r = start(&home).await;
        let started = user(&r, "debate.start", json!({ "question": "Yeniden?", "members": [{ "program": "uye" }, { "program": "uye" }], "timeout_minutes": 240 })).await["debate"].clone();
        let id = started["debate_id"].clone();
        let before = user(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap().len();
        assert_eq!(before, 2, "two member terminals run");
        r.stop().await;
        let r = start(&home).await;
        let d = user(&r, "debate.show", json!({ "debate_id": id })).await["debate"].clone();
        assert_eq!((d["phase"].clone(), d["note"].clone()), (json!("stopped"), json!("core_stopped")), "{d}");
        assert!(d["members"].as_array().unwrap().iter().all(|m| m["state"] == "stopped"), "{d}");
        assert_eq!(user(&r, "terminal.list", json!({})).await["terminals"], json!([]), "member terminals are not reopened");
        let room = user(&r, "room.show", json!({ "room_id": d["room_id"] })).await;
        assert_eq!(room["room"]["state"], "closed", "{room}");
        // A new terminal does not take an old member's id.
        let t = user(&r, "terminal.open", json!({ "shell": "cmd" })).await["terminal"]["id"].as_u64().unwrap();
        let old: Vec<u64> = d["members"].as_array().unwrap().iter().filter_map(|m| m["terminal_id"].as_u64()).collect();
        assert!(!old.contains(&t), "new terminal {t} reuses a member id {old:?}");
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
