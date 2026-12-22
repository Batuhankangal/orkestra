//! gerçek-1 (20.12.2026): five faults found with the real Claude Code, each here with a stand-in:
//!
//! 1. a message typed into a terminal goes as text first and Enter second (the stand-in counts a
//!    long single read as a paste and turns the Enter at its end into a line break);
//! 2. a change of the title sign (◐ ◑ ✳) is no `terminal.title` event; a change of the text is;
//! 3. every status source of the card on its own, named in `agent_status_source`;
//! 4. the status event goes out only when the status changes.
//!
//! The stand-in is `orkestra-vekil` (src/bin); no real agent program is started.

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

/// `claude`: the stand-in with title signs, a 400 ms wait and the program's own command
/// prefixes; `turncmd`: an interactive cmd that reports its turn ends (turn source, `hook`).
fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("claude.toml"),
        format!(
            "name = \"claude\"\ntitle = \"Stand-in\"\nprogram = \"{}\"\nsend_delay_ms = 400\ncommand_prefixes = [\"/\"]\n[title_marks]\nworking = [\"◐\", \"◑\"]\nidle = [\"✳\"]\n[status_markers]\nwaiting = [\"izin-bekle\"]\n",
            vekil()
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("turncmd.toml"),
        "name = \"turncmd\"\ntitle = \"Turn\"\nprogram = \"cmd.exe\"\nargs = [\"/k\"]\nchild_hooks_arg = \"--settings\"\nturn_signal = \"hook\"\ncommand_prefixes = [\"/\"]\n",
    )
    .unwrap();
    dir
}

async fn start(home: &Path) -> Running {
    start_with_features(home, true).await
}

/// `all_features` false: a new installation, every feature switch off.
async fn start_with_features(home: &Path, all_features: bool) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    for f in r.core.features.features.iter().filter(|_| all_features) {
        if f.name != "remote" && f.name != "telegram" && f.name != "autostart" {
            r.core.write_setting_as(&f.switch, "", Some(&json!(true)), "user:cli", None).unwrap();
        }
    }
    r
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

async fn wait_screen(r: &Running, tid: u64, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let v = ok(r, "terminal.read", json!({ "terminal_id": tid, "lines": 50 })).await;
        let text = v["text"].as_str().unwrap_or("").to_string();
        if text.contains(needle) {
            return text;
        }
        assert!(Instant::now() < deadline, "screen of {tid} never showed {needle:?}: {v}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_file(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(b) = std::fs::read_to_string(path) {
            if !b.is_empty() {
                return b;
            }
        }
        assert!(Instant::now() < deadline, "no file {}", path.display());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Launches the stand-in (`claude`) in its own folder; `print` is what it prints at start;
/// `paste_min` turns on its paste counting.
async fn launch_vekil(r: &Running, home: &Path, tag: &str, print: &[u8], paste_min: Option<usize>) -> (u64, PathBuf) {
    let cwd = home.join(tag);
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("vekil-print.bin"), print).unwrap();
    if let Some(n) = paste_min {
        std::fs::write(cwd.join("vekil-paste-min.txt"), n.to_string()).unwrap();
    }
    let out = ok(r, "agent.launch", json!({ "program": "claude", "plain": true, "cwd": cwd.display().to_string() })).await;
    let tid = out["terminal"]["id"].as_u64().unwrap();
    wait_file(&cwd.join("vekil-out/argv.json")).await;
    wait_screen(r, tid, "vekil-hazir").await;
    (tid, cwd.join("vekil-out"))
}

async fn card(r: &Running, tid: u64) -> Value {
    let list = ok(r, "terminal.list", json!({})).await;
    list["terminals"].as_array().unwrap().iter().find(|t| t["id"] == tid).cloned().unwrap()
}

async fn wait_card<F: Fn(&Value) -> bool>(r: &Running, tid: u64, what: &str, f: F) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let c = card(r, tid).await;
        if f(&c) {
            return c;
        }
        assert!(Instant::now() < deadline, "card of {tid} never got {what}: {c}");
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn events(r: &Running, kind: &str) -> Vec<Value> {
    ok(r, "events.list", json!({ "kind": kind, "limit": 500 })).await["events"].as_array().cloned().unwrap_or_default()
}

/// Kusur 1: a room message of 170 characters reaches a program that counts a long single read
/// as a paste. Sent in one write with its Enter, the stand-in logs `PASTE-NEWLINE` (the message
/// stays in the input box); sent as text and then Enter, it logs `PASTE` then `SUBMIT`.
#[test]
fn room_message_is_text_first_and_enter_second() {
    with_home("oda-gonder", |home| async move {
        let r = start(&home).await;
        let (a, dir_a) = launch_vekil(&r, &home, "a", b"", Some(64)).await;
        let (b, dir_b) = launch_vekil(&r, &home, "b", b"", Some(64)).await;
        let room = ok(&r, "room.open", json!({ "title": "ortak", "members": [a, b] })).await["room"].clone();
        let text = format!("uzun-mesaj-{}", "m".repeat(159));
        assert_eq!(text.len(), 170);
        let posted = ok(&r, "room.post", json!({ "room_id": room["room_id"], "text": text })).await;
        assert_eq!(posted["delivered"].as_array().map(|d| d.len()), Some(2), "{posted}");
        for dir in [&dir_a, &dir_b] {
            let deadline = Instant::now() + Duration::from_secs(20);
            let log = loop {
                let l = std::fs::read_to_string(dir.join("events.log")).unwrap_or_default();
                if l.lines().any(|w| w == "SUBMIT") || l.contains("PASTE-NEWLINE") {
                    break l;
                }
                assert!(Instant::now() < deadline, "no Enter seen in {}: {l:?}", dir.display());
                tokio::time::sleep(Duration::from_millis(100)).await;
            };
            let words: Vec<&str> = log.lines().collect();
            assert_eq!(words, vec!["PASTE", "SUBMIT"], "text first, Enter alone second: {words:?}");
        }
        ok(&r, "terminal.write", json!({ "terminal_id": a, "data": "q" })).await;
        ok(&r, "terminal.write", json!({ "terminal_id": b, "data": "q" })).await;
        r.stop().await;
    });
}

/// `terminal.write` with `submit` (the Telegram message to Han) goes the same way; without
/// `submit` the data is written as given. A text with line breaks goes inside the bracketed
/// paste marks when the program turned that mode on, otherwise the line breaks become spaces.
#[test]
fn terminal_write_submit_and_multi_line_text() {
    with_home("submit", |home| async move {
        let r = start(&home).await;
        let (t, dir) = launch_vekil(&r, &home, "s", b"\x1b[?2004h", Some(64)).await;
        let long = format!("telegram-{}", "t".repeat(120));
        ok(&r, "terminal.write", json!({ "terminal_id": t, "data": long, "submit": true })).await;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let l = std::fs::read_to_string(dir.join("events.log")).unwrap_or_default();
            if l.lines().any(|w| w == "SUBMIT") {
                assert_eq!(l.lines().collect::<Vec<_>>(), vec!["PASTE", "SUBMIT"]);
                break;
            }
            assert!(Instant::now() < deadline, "no Enter: {l:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Bracketed paste is on (the stand-in printed ESC[?2004h): two lines arrive wrapped.
        ok(&r, "terminal.write", json!({ "terminal_id": t, "data": "iki\nsatir", "submit": true })).await;
        let deadline = Instant::now() + Duration::from_secs(20);
        let input = loop {
            let b = std::fs::read(dir.join("input.bin")).unwrap_or_default();
            let s = String::from_utf8_lossy(&b).to_string();
            if s.ends_with("\x1b[201~\r") {
                break s;
            }
            assert!(Instant::now() < deadline, "no wrapped paste: {s:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert!(input.contains("\x1b[200~iki\nsatir\x1b[201~"), "{input:?}");
        ok(&r, "terminal.write", json!({ "terminal_id": t, "data": "q" })).await;
        // Paste mode off: the line break becomes a space.
        let (t2, dir2) = launch_vekil(&r, &home, "s2", b"", None).await;
        ok(&r, "terminal.write", json!({ "terminal_id": t2, "data": "iki\nsatir", "submit": true })).await;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let b = std::fs::read(dir2.join("input.bin")).unwrap_or_default();
            if String::from_utf8_lossy(&b).ends_with("iki satir\r") || String::from_utf8_lossy(&b).ends_with("\r") && b.len() > 5 {
                assert_eq!(String::from_utf8_lossy(&b), "iki satir\r");
                break;
            }
            assert!(Instant::now() < deadline, "no line: {b:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        ok(&r, "terminal.write", json!({ "terminal_id": t2, "data": "q" })).await;
        r.stop().await;
    });
}

/// Kusur 2: 20 changes of the sign are 0 title events; one change of the text is 1 event, and
/// the card's `osc_title` is the text without the sign.
#[test]
fn title_sign_change_is_no_title_event() {
    with_home("baslik", |home| async move {
        let r = start(&home).await;
        let mut print = String::from("\x1b]0;◐ görev\x07\0");
        for i in 0..20 {
            print.push_str(&format!("\x1b]0;{} görev\x07\0", if i % 2 == 0 { "◑" } else { "◐" }));
        }
        print.push_str("\x1b]0;◑ yeni metin\x07");
        let (t, _) = launch_vekil(&r, &home, "b", print.as_bytes(), None).await;
        let c = wait_card(&r, t, "the new title", |c| c["osc_title"] == "yeni metin").await;
        assert_eq!(c["osc_title"], "yeni metin", "{c}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let titles: Vec<Value> = events(&r, "terminal.title").await.iter().filter(|e| e["data"]["terminal_id"] == t).map(|e| e["data"]["title"].clone()).filter(|t| !t.as_str().unwrap_or("").contains("vekil")).collect();
        // The first title of the program (no title before it) is one event; then 20 sign changes
        // give none; the text change gives one.
        assert_eq!(titles.len(), 2, "events: {titles:?}");
        assert!(titles.contains(&json!("görev")) && titles.contains(&json!("yeni metin")), "{titles:?}");
        ok(&r, "terminal.write", json!({ "terminal_id": t, "data": "q" })).await;
        r.stop().await;
    });
}

/// Karar 6: the card's status source. Each source on its own, then the order.
#[test]
fn card_status_sources_one_by_one_and_in_order() {
    with_home("kaynaklar", |home| async move {
        let r = start(&home).await;
        // No source: nothing is made up.
        let (none, _) = launch_vekil(&r, &home, "yok", b"", None).await;
        let c = card(&r, none).await;
        assert!(c["agent_status"].is_null() && c["agent_status_source"].is_null(), "no source, no status: {c}");

        // Title sign: a spinning sign is "working", the idle sign "waiting".
        let (title, _) = launch_vekil(&r, &home, "baslik", "\x1b]0;◐ is\x07".as_bytes(), None).await;
        let c = wait_card(&r, title, "title source", |c| c["agent_status_source"] == "title").await;
        assert_eq!(c["agent_status"], "çalışıyor", "{c}");
        let n_before = events(&r, "agent.status").await.iter().filter(|e| e["data"]["terminal_id"] == title).count();
        assert_eq!(n_before, 1, "one status change, one event");
        ok(&r, "terminal.write", json!({ "terminal_id": title, "data": "q" })).await;

        let (idle, _) = launch_vekil(&r, &home, "bosta", "\x1b]0;✳ is\x07\0\x1b]0;◑ is\x07\0\x1b]0;◐ is\x07\0\x1b]0;✳ is\x07".as_bytes(), None).await;
        let c = wait_card(&r, idle, "idle sign", |c| c["agent_status"] == "bekliyor").await;
        assert_eq!(c["agent_status_source"], "title", "{c}");
        // 4 titles: ✳ ◑ ◐ ✳ → 3 status changes (◑ and ◐ are the same state).
        tokio::time::sleep(Duration::from_millis(300)).await;
        let n = events(&r, "agent.status").await.iter().filter(|e| e["data"]["terminal_id"] == idle).count();
        assert_eq!(n, 3, "state changes only: ✳ ◑ ◐ ✳ → bekliyor, çalışıyor, bekliyor");
        ok(&r, "terminal.write", json!({ "terminal_id": idle, "data": "q" })).await;

        // OSC 7501 comes before the title sign.
        let (osc, _) = launch_vekil(&r, &home, "osc", "\x1b]0;◐ is\x07\0\x1b]7501;state=idle\x1b\\\0\x1b]0;◑ is\x07".as_bytes(), None).await;
        let c = wait_card(&r, osc, "osc source", |c| c["agent_status_source"] == "osc7501").await;
        assert_eq!(c["agent_status"], "idle", "{c}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let c = card(&r, osc).await;
        assert_eq!(c["agent_status_source"], "osc7501", "the title sign does not overwrite the program's status sequence: {c}");
        assert_eq!(c["agent_status"], "idle", "{c}");
        ok(&r, "terminal.write", json!({ "terminal_id": osc, "data": "q" })).await;

        // The screen's waiting text is the last source; any other source comes before it.
        let (scr, _) = launch_vekil(&r, &home, "ekran", b"izin-bekle", None).await;
        let c = wait_card(&r, scr, "screen source", |c| c["agent_status_source"] == "screen").await;
        assert_eq!((c["agent_status"].clone(), c["state"].clone()), (json!("bekliyor"), json!("waiting")), "{c}");
        let (both, _) = launch_vekil(&r, &home, "ikisi", "\x1b]0;◐ is\x07izin-bekle".as_bytes(), None).await;
        let c = wait_card(&r, both, "title source", |c| c["agent_status_source"] == "title").await;
        assert_eq!(c["agent_status"], "çalışıyor", "the title sign comes before the screen text: {c}");
        // The tree's session node shows what the card shows.
        let tree = ok(&r, "tree.show", json!({})).await;
        let text = tree.to_string();
        assert!(text.contains("\"doing\":\"bekliyor\""), "a session node takes its status from the card, also the screen source: {text}");
        for t in [none, title, idle, osc, scr, both] {
            let _ = call(&r, "terminal.close", json!({ "terminal_id": t, "confirm": true })).await;
        }
        r.stop().await;
    });
}

/// Karar 6, the turn source, in a core where every feature switch is off (a new installation):
/// the turn report command is part of the core, so the card still gets its status.
#[test]
fn turn_source_works_with_every_feature_off() {
    with_home("tur", |home| async move {
        let r = start_with_features(&home, false).await;
        // A program that reports its turn ends: report → "bekliyor"; new input
        // → "çalışıyor"; a command of the program itself starts no turn.
        let out = ok(&r, "agent.launch", json!({ "program": "turncmd", "cwd": home.display().to_string() })).await;
        let tc = out["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, tc, ">").await;
        let c = card(&r, tc).await;
        assert!(c["agent_status_source"].is_null(), "before any report: {c}");
        let report = |tag: &'static str| {
            let (r, home) = (&r, &home);
            async move {
                let body = home.join(format!("body-{tag}.json"));
                std::fs::write(&body, json!({ "id": "agent.turn.report", "params": { "source": "hook" }, "actor": "user:cli" }).to_string()).unwrap();
                let outf = home.join(format!("out-{tag}.json"));
                let line = format!(
                    "C:\\Windows\\System32\\curl.exe -s -o \"{}\" -H \"Authorization: Bearer {}\" -H \"Content-Type: application/json\" --data-binary \"@{}\" http://127.0.0.1:{}/v1/invoke\r",
                    outf.display(),
                    r.token,
                    body.display(),
                    r.port
                );
                ok(r, "terminal.write", json!({ "terminal_id": tc, "data": line })).await;
                let reply = wait_file(&outf).await;
                assert!(reply.contains("\"ok\":true"), "{reply}");
            }
        };
        report("t1").await;
        let c = wait_card(&r, tc, "turn source", |c| c["agent_status_source"] == "turn").await;
        assert_eq!(c["agent_status"], "bekliyor", "{c}");
        // The typed line above (the curl command) was new input before the report; the report
        // came after it, so it is "bekliyor".
        let n1 = events(&r, "agent.status").await.iter().filter(|e| e["data"]["terminal_id"] == tc).count();
        ok(&r, "terminal.write", json!({ "terminal_id": tc, "data": "/komut\r" })).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(card(&r, tc).await["agent_status"], "bekliyor", "a program command is no new turn");
        ok(&r, "terminal.write", json!({ "terminal_id": tc, "data": "echo yeni-girdi\r" })).await;
        let c = wait_card(&r, tc, "working", |c| c["agent_status"] == "çalışıyor").await;
        assert_eq!(c["agent_status_source"], "turn", "{c}");
        let n2 = events(&r, "agent.status").await.iter().filter(|e| e["data"]["terminal_id"] == tc).count();
        assert_eq!(n2, n1 + 1, "one change, one event");
        // A second line while it works changes nothing.
        ok(&r, "terminal.write", json!({ "terminal_id": tc, "data": "echo daha\r" })).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let n3 = events(&r, "agent.status").await.iter().filter(|e| e["data"]["terminal_id"] == tc).count();
        assert_eq!(n3, n2, "no change, no event");
        ok(&r, "terminal.close", json!({ "terminal_id": tc, "confirm": true })).await;
        r.stop().await;
    });
}


/// Two lines sent to one terminal at once do not run together: the second text waits for the
/// first line's Enter. The stand-in sees PASTE, SUBMIT, PASTE, SUBMIT (sent at once, the old way
/// gave one long paste and one Enter).
#[test]
fn two_lines_at_once_stay_two_messages() {
    with_home("sira", |home| async move {
        let r = start(&home).await;
        let (t, dir) = launch_vekil(&r, &home, "q", b"", Some(64)).await;
        let one = format!("birinci-{}", "a".repeat(100));
        let two = format!("ikinci-{}", "b".repeat(100));
        let (x, y) = tokio::join!(
            ok(&r, "terminal.write", json!({ "terminal_id": t, "data": one, "submit": true })),
            ok(&r, "terminal.write", json!({ "terminal_id": t, "data": two, "submit": true })),
        );
        assert_eq!((x["submit"].clone(), y["submit"].clone()), (json!(true), json!(true)));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let l = std::fs::read_to_string(dir.join("events.log")).unwrap_or_default();
            let words: Vec<&str> = l.lines().collect();
            if words.len() >= 4 {
                assert_eq!(words, vec!["PASTE", "SUBMIT", "PASTE", "SUBMIT"], "{words:?}");
                break;
            }
            assert!(Instant::now() < deadline, "not four events: {words:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let input = String::from_utf8_lossy(&std::fs::read(dir.join("input.bin")).unwrap()).to_string();
        assert!(input.find("birinci-").unwrap() < input.find("ikinci-").unwrap() || input.find("ikinci-").unwrap() < input.find("birinci-").unwrap());
        assert_eq!(input.matches('\r').count(), 2, "{input:?}");
        ok(&r, "terminal.write", json!({ "terminal_id": t, "data": "q" })).await;
        r.stop().await;
    });
}
