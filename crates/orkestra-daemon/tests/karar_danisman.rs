//! Adım 5a, parça V (MIMARI §13.4): the advisor and its note gate.
//!
//! Stand-in programs only (cmd.exe): a watched agent and an advisor with a `[member]` section.
//! The advisor's calls are typed into its own terminal as curl lines, so the core finds the
//! caller in that terminal's process tree (`advisor:<terminal>`); the watched session's turn
//! end report comes from its terminal the same way (`agent:<terminal>`).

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

fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    // Watched agent: turn end by hook (agent.turn.report), new part from the transcript.
    std::fs::write(
        dir.join("izlenen.toml"),
        "name = \"izlenen\"\ntitle = \"Watched stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo izlenen-hazir\"]\nconfig_dir_env = \"IZLENEN_CONFIG_DIR\"\nturn_signal = \"hook\"\nturn_source = \"transcript\"\n",
    )
    .unwrap();
    // Watched agent without a turn signal: the quiet time ends its turn.
    std::fs::write(dir.join("sessiz.toml"), "name = \"sessiz\"\ntitle = \"Quiet stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo sessiz-hazir\"]\n").unwrap();
    // Watched agent whose turn ends with a status report.
    std::fs::write(dir.join("durumlu.toml"), "name = \"durumlu\"\ntitle = \"Status stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo durumlu-hazir\"]\nturn_signal = \"status\"\n").unwrap();
    // Advisor stand-in: a member section, so it can be an advisor.
    std::fs::write(
        dir.join("danisman.toml"),
        "name = \"danisman\"\ntitle = \"Advisor stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo\"]\nturn_signal = \"hook\"\n[member]\nprompt = \"danisman-gorev {brief}\"\nreadonly_args = []\n",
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

async fn post(r: &Running, id: &str, params: Value) -> Value {
    let (port, token, id) = (r.port, r.token.clone(), id.to_string());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(20))).build().into();
        let mut resp = agent
            .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": "user:cli" }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
    })
    .await
    .unwrap()
}

async fn user(r: &Running, id: &str, params: Value) -> Value {
    let v = post(r, id, params.clone()).await;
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
    crate::prompt::wait_prompt(r, tid).await;
    user(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    wait_file_json(&out).await
}

async fn screen(r: &Running, tid: u64) -> String {
    let v = user(r, "terminal.read", json!({ "terminal_id": tid, "lines": 1000 })).await;
    v["text"].as_str().unwrap_or("").to_string()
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

async fn wait_text_file(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(t) = std::fs::read_to_string(path) {
            return t;
        }
        assert!(Instant::now() < deadline, "file {} never appeared", path.display());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn advisor_of(r: &Running, watched: u64) -> Value {
    user(r, "advisor.list", json!({ "terminal_id": watched })).await["advisors"][0].clone()
}

/// The advisor's note from its own terminal; returns the result object.
async fn note(r: &Running, home: &Path, advisor_tid: u64, tag: &str, severity: &str, text: &str) -> Value {
    let v = call_from(r, home, advisor_tid, tag, "advisor.note", json!({ "severity": severity, "note": text })).await;
    assert_eq!(v["ok"], true, "advisor.note {severity} {text:?} → {v}");
    v["result"].clone()
}

/// The advisor's own turn end (its hook report from its terminal): it is free again.
async fn free(r: &Running, home: &Path, advisor_tid: u64, tag: &str) -> Value {
    let v = call_from(r, home, advisor_tid, &format!("bos-{tag}"), "agent.turn.report", json!({ "source": "hook" })).await;
    assert_eq!(v["ok"], true, "advisor turn report → {v}");
    v["result"].clone()
}

async fn turn(r: &Running, home: &Path, watched: u64, tag: &str, params: Value) -> Value {
    let v = call_from(r, home, watched, tag, "agent.turn.report", params).await;
    assert_eq!(v["ok"], true, "agent.turn.report → {v}");
    v["result"].clone()
}

/// Opens the watched stand-in (with an account folder for the transcript rule) and attaches
/// the advisor. Returns (watched terminal, advisor id, advisor terminal, advisor folder).
async fn open_pair(r: &Running, home: &Path, program: &str) -> (u64, String, u64, PathBuf) {
    let proje = home.join("proje");
    std::fs::create_dir_all(&proje).unwrap();
    let mut launch = json!({ "program": program, "cwd": proje.display().to_string() });
    if program == "izlenen" {
        let hesap = home.join("hesap");
        std::fs::create_dir_all(hesap.join("projects")).unwrap();
        user(r, "account.add", json!({ "name": "h1", "program": "izlenen", "path": hesap.display().to_string() })).await;
        launch["account"] = json!("h1");
    }
    let w = user(r, "agent.launch", launch).await["terminal"]["id"].as_u64().unwrap();
    wait_screen(r, w, &format!("{program}-hazir")).await;
    let a = user(r, "advisor.attach", json!({ "terminal_id": w, "program": "danisman" })).await["advisor"].clone();
    let t = a["advisor_terminal_id"].as_u64().unwrap();
    wait_screen(r, t, "danisman-gorev").await;
    (w, a["advisor_id"].as_str().unwrap().to_string(), t, PathBuf::from(a["folder"].as_str().unwrap()))
}

/// Looks give only the new part; the four rules of the note gate; delivery (nit on the card,
/// concern and blocker on the watched terminal); the advisor's closed commands; a stopped
/// session gets no note; closing the watched terminal closes the advisor.
#[test]
fn advisor_looks_and_note_gate() {
    with_home("danisman-kapi", |home| async move {
        let r = start(&home).await;
        std::fs::create_dir_all(home.join("proje")).unwrap();
        std::fs::write(home.join("proje").join("WATCHDOG.md"), "BEKCIISARET: sınama dosyalarına dikkat\n").unwrap();
        let (w, id, t, folder) = open_pair(&r, &home, "izlenen").await;

        // The task file: outside the watched folder, with the watchdog file.
        let brief = std::fs::read_to_string(folder.join("gorev.md")).unwrap();
        assert!(brief.contains("BEKCIISARET"), "watchdog file not in the task: {brief}");
        assert!(!folder.starts_with(home.join("proje")), "advisor folder inside the watched folder");
        let list = user(&r, "terminal.list", json!({})).await;
        let advisor_card = list["terminals"].as_array().unwrap().iter().find(|x| x["id"] == t).cloned().unwrap();
        assert_eq!(advisor_card["agent"], "danisman", "{advisor_card}");

        // Look 1 and look 2 (screen difference): the second look has only the new part.
        user(&r, "terminal.write", json!({ "terminal_id": w, "data": "echo ILKISARET\r" })).await;
        wait_screen(&r, w, "\nILKISARET").await;
        let got = turn(&r, &home, w, "tur1", json!({ "source": "hook" })).await;
        assert_eq!(got["advisors"], json!([id]), "{got}");
        let look1 = wait_text_file(&folder.join("bakis-1.md")).await;
        assert!(look1.contains("ILKISARET"), "first look lacks its text: {look1}");
        wait_screen(&r, t, "bakis-1.md").await;
        user(&r, "terminal.write", json!({ "terminal_id": w, "data": "echo IKINCIISARET\r" })).await;
        wait_screen(&r, w, "\nIKINCIISARET").await;
        free(&r, &home, t, "tur2").await;
        turn(&r, &home, w, "tur2", json!({ "source": "hook" })).await;
        let look2 = wait_text_file(&folder.join("bakis-2.md")).await;
        assert!(look2.contains("IKINCIISARET"), "second look lacks the new text: {look2}");
        assert!(!look2.contains("ILKISARET"), "second look repeats the first part: {look2}");
        wait_screen(&r, t, "bakis-2.md").await;

        // Gate, look 2: nit on the card only; concern on the watched terminal.
        let a = note(&r, &home, t, "n1", "nit", "nit not bir NOTISARET1 sinama adi belirsiz").await;
        assert_eq!((a["accepted"].clone(), a["delivered"].clone()), (json!(true), json!("card")), "{a}");
        let a = note(&r, &home, t, "n2", "nit", "nit not iki NOTISARET2 yorum satiri eski").await;
        assert_eq!(a["delivered"], "card", "{a}");
        let a = note(&r, &home, t, "n3", "concern", "KAYGIISARET beklenen deger calistirmadan sonra yazilmis").await;
        assert_eq!(a["delivered"], "terminal", "{a}");
        let text = wait_screen(&r, w, "KAYGIISARET").await;
        assert!(text.contains("danışman · kaygı"), "concern line form: {text}");
        assert!(!text.contains("NOTISARET1") && !text.contains("NOTISARET2"), "a nit reached the terminal: {text}");
        // Immunity, turn 1 after the interruption: a concern stays on the card, a blocker passes.
        let a = note(&r, &home, t, "n4", "concern", "IMMUNISARET1 ikinci kaygi ayni turda").await;
        assert_eq!((a["delivered"].clone(), a["reason"].clone()), (json!("card"), json!("immune")), "{a}");
        let a = note(&r, &home, t, "n5", "blocker", "ENGELISARET1 canli veritabani siliniyor").await;
        assert_eq!((a["accepted"].clone(), a["delivered"].clone()), (json!(true), json!("terminal")), "{a}");
        wait_screen(&r, w, "ENGELISARET1").await;
        // Limit: four counted notes in this look (the blocker does not count); the fifth is refused.
        let a = note(&r, &home, t, "n6", "nit", "BESINCIISARET besinci sayilan not").await;
        assert_eq!((a["accepted"].clone(), a["reason"].clone()), (json!(false), json!("limit")), "{a}");
        // Empty notes, Turkish and English.
        let a = note(&r, &home, t, "n8", "concern", "Sorun yok.").await;
        assert_eq!((a["accepted"].clone(), a["reason"].clone()), (json!(false), json!("empty")), "{a}");
        let a = note(&r, &home, t, "n9", "concern", "LGTM!").await;
        assert_eq!((a["accepted"].clone(), a["reason"].clone()), (json!(false), json!("empty")), "{a}");

        // Immunity, turns 2 and 3: only a blocker interrupts; turn 4: a concern passes.
        free(&r, &home, t, "tur3").await;
        turn(&r, &home, w, "tur3", json!({ "source": "hook" })).await;
        // Repeat (next look, below the limit): the first nit in other case and spacing.
        let a = note(&r, &home, t, "n7", "nit", "Nit  not BIR notisaret1 sinama ADI belirsiz").await;
        assert_eq!((a["accepted"].clone(), a["reason"].clone()), (json!(false), json!("duplicate")), "{a}");
        let a = note(&r, &home, t, "n10", "concern", "IMMUNISARET2 ikinci turdaki kaygi").await;
        assert_eq!((a["delivered"].clone(), a["reason"].clone()), (json!("card"), json!("immune")), "{a}");
        free(&r, &home, t, "tur4").await;
        turn(&r, &home, w, "tur4", json!({ "source": "hook" })).await;
        let a = note(&r, &home, t, "n11", "concern", "IMMUNISARET3 ucuncu turdaki kaygi").await;
        assert_eq!((a["delivered"].clone(), a["reason"].clone()), (json!("card"), json!("immune")), "{a}");
        free(&r, &home, t, "tur5").await;
        turn(&r, &home, w, "tur5", json!({ "source": "hook" })).await;
        let a = note(&r, &home, t, "n12", "concern", "GECERISARET dorduncu turdaki kaygi").await;
        assert_eq!((a["delivered"].clone(), a["reason"].clone()), (json!("terminal"), json!("interrupt")), "{a}");
        let text = wait_screen(&r, w, "GECERISARET").await;
        assert!(!text.contains("IMMUNISARET"), "an immune concern reached the terminal: {text}");

        // The advisor cannot answer approvals or change settings; others cannot write notes.
        let v = call_from(&r, &home, t, "ap", "approval.respond", json!({ "approval_id": "yok", "approve": true })).await;
        assert_eq!(v["error"]["code"], "denied", "{v}");
        let v = call_from(&r, &home, t, "set", "settings.set", json!({ "key": "advisor.max_notes", "value": 32 })).await;
        assert_eq!(v["error"]["code"], "denied", "{v}");
        assert_eq!(user(&r, "settings.get", json!({ "key": "advisor.max_notes" })).await["value"], 4);
        let v = call_from(&r, &home, w, "wn", "advisor.note", json!({ "severity": "concern", "note": "izlenen kendine not yazamaz" })).await;
        assert_eq!(v["error"]["code"], "denied", "{v}");
        let v = post(&r, "advisor.note", json!({ "severity": "concern", "note": "kullanici danisman degil" })).await;
        assert_eq!(v["error"]["code"], "denied", "{v}");

        // Record and tree node.
        let rec = advisor_of(&r, w).await;
        assert_eq!((rec["looks"].clone(), rec["turns"].clone(), rec["state"].clone()), (json!(5), json!(5), json!("running")), "{rec}");
        assert_eq!(rec["notes"], json!({ "nit": 2, "concern": 5, "blocker": 1 }), "{rec}");
        let node = orkestra_daemon::advisor::tree_info(&r.core, &r.daemon, t as u32);
        assert_eq!((node["advisor_id"].clone(), node["looks"].clone()), (json!(id), json!(5)), "{node}");
        assert!(node["last_note"]["note"].as_str().unwrap().contains("GECERISARET"), "{node}");
        assert_eq!(orkestra_daemon::advisor::tree_info(&r.core, &r.daemon, w as u32), Value::Null);

        // A stopped session gets no note.
        user(&r, "terminal.write", json!({ "terminal_id": w, "data": "exit\r" })).await;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let l = user(&r, "terminal.list", json!({})).await;
            let card = l["terminals"].as_array().unwrap().iter().find(|x| x["id"] == w).cloned().unwrap();
            if card["running"] == false {
                break;
            }
            assert!(Instant::now() < deadline, "watched program did not end: {card}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let a = note(&r, &home, t, "n13", "blocker", "DURMUSISARET durmus oturuma engel").await;
        assert_eq!((a["delivered"].clone(), a["reason"].clone()), (json!("none"), json!("watched_stopped")), "{a}");

        // Closing the watched terminal closes the advisor.
        user(&r, "terminal.close", json!({ "terminal_id": w, "confirm": true })).await;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let rec = user(&r, "advisor.list", json!({})).await["advisors"][0].clone();
            let ids: Vec<u64> = user(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap().iter().filter_map(|x| x["id"].as_u64()).collect();
            if rec["state"] == "stopped" && !ids.contains(&t) {
                assert_eq!(rec["stop_reason"], "watched_closed", "{rec}");
                break;
            }
            assert!(Instant::now() < deadline, "advisor still open after the watched terminal closed: {rec} {ids:?}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        r.stop().await;
    });
}

/// Rule 4: a transcript path is read only when it is .jsonl, under the program's conversation
/// folder and free of credential names; every refusal falls back to the screen difference.
#[test]
fn advisor_transcript_path_rules() {
    with_home("danisman-kayit", |home| async move {
        let r = start(&home).await;
        let (w, _id, t, folder) = open_pair(&r, &home, "izlenen").await;
        let pdir = home.join("hesap").join("projects").join("p");
        std::fs::create_dir_all(&pdir).unwrap();
        let good = pdir.join("s.jsonl");
        std::fs::write(&good, "{\"m\":\"KAYITISARET1\"}\n").unwrap();

        // Positive control: the transcript is read; the second look has only the new lines.
        turn(&r, &home, w, "k1", json!({ "source": "hook", "transcript_path": good.display().to_string() })).await;
        let l1 = wait_text_file(&folder.join("bakis-1.md")).await;
        assert!(l1.contains("KAYITISARET1") && l1.contains("konuşma kaydı"), "{l1}");
        let mut f = std::fs::OpenOptions::new().append(true).open(&good).unwrap();
        std::io::Write::write_all(&mut f, b"{\"m\":\"KAYITISARET2\"}\n").unwrap();
        drop(f);
        free(&r, &home, t, "k2").await;
        turn(&r, &home, w, "k2", json!({ "source": "hook", "transcript_path": good.display().to_string() })).await;
        let l2 = wait_text_file(&folder.join("bakis-2.md")).await;
        assert!(l2.contains("KAYITISARET2") && !l2.contains("KAYITISARET1"), "{l2}");

        // Each refusal: the look uses the screen and names the reason.
        let txt = pdir.join("s.txt");
        std::fs::write(&txt, "{\"m\":\"KAYITISARET3\"}\n").unwrap();
        let outside = home.join("disari").join("s.jsonl");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::write(&outside, "{\"m\":\"KAYITISARET3\"}\n").unwrap();
        let secret = home.join("hesap").join("projects").join("oauth-x").join("s.jsonl");
        std::fs::create_dir_all(secret.parent().unwrap()).unwrap();
        std::fs::write(&secret, "{\"m\":\"KAYITISARET3\"}\n").unwrap();
        let escape = format!("{}/../../../disari/s.jsonl", pdir.display());
        let cases: Vec<(String, &str)> = vec![
            (txt.display().to_string(), "not a .jsonl file"),
            (outside.display().to_string(), "outside the program's conversation folder"),
            (secret.display().to_string(), "a credential pattern"),
            (escape, "outside the program's conversation folder"),
            (pdir.join("yok.jsonl").display().to_string(), "the file does not exist"),
        ];
        let mut refused = 0;
        for (i, (path, reason)) in cases.iter().enumerate() {
            let marker = format!("EKRANISARET{i}");
            user(&r, "terminal.write", json!({ "terminal_id": w, "data": format!("echo {marker}\r") })).await;
            wait_screen(&r, w, &format!("\n{marker}")).await;
            free(&r, &home, t, &format!("kr{i}")).await;
            turn(&r, &home, w, &format!("kr{i}"), json!({ "source": "hook", "transcript_path": path })).await;
            let look = wait_text_file(&folder.join(format!("bakis-{}.md", i + 3))).await;
            assert!(look.contains("ekran farkı") && look.contains(reason), "case {path}: {look}");
            assert!(look.contains(&marker) && !look.contains("KAYITISARET"), "case {path}: {look}");
            refused += 1;
        }
        assert_eq!(refused, 5);
        r.stop().await;
    });
}

/// The quiet source (no turn signal: a look after output and quiet time) and the status source.
#[test]
fn advisor_quiet_and_status_turn_ends() {
    with_home("danisman-sessiz", |home| async move {
        let r = start(&home).await;
        user(&r, "settings.set", json!({ "key": "advisor.quiet_seconds", "value": 5 })).await;
        let (w, _id, _t, folder) = open_pair(&r, &home, "sessiz").await;
        user(&r, "terminal.write", json!({ "terminal_id": w, "data": "echo SESSIZISARET\r" })).await;
        let deadline = Instant::now() + Duration::from_secs(25);
        let found = loop {
            let hit = (1..=3).filter_map(|n| std::fs::read_to_string(folder.join(format!("bakis-{n}.md"))).ok()).any(|t| t.contains("SESSIZISARET"));
            if hit {
                break true;
            }
            if Instant::now() > deadline {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        assert!(found, "no look after output and 5 s of quiet");

        // Status source: a waiting status ends the turn; a working status does not.
        let proje2 = home.join("proje2");
        std::fs::create_dir_all(&proje2).unwrap();
        let w2 = user(&r, "agent.launch", json!({ "program": "durumlu", "cwd": proje2.display().to_string() })).await["terminal"]["id"].as_u64().unwrap();
        wait_screen(&r, w2, "durumlu-hazir").await;
        let a = user(&r, "advisor.attach", json!({ "terminal_id": w2, "program": "danisman" })).await["advisor"].clone();
        let folder2 = PathBuf::from(a["folder"].as_str().unwrap());
        user(&r, "agent.status.set", json!({ "terminal_id": w2, "status": "testler koşuyor" })).await;
        assert_eq!(advisor_of(&r, w2).await["turns"], 0);
        user(&r, "agent.status.set", json!({ "terminal_id": w2, "status": "bekliyor" })).await;
        let rec = advisor_of(&r, w2).await;
        assert_eq!((rec["turns"].clone(), rec["looks"].clone()), (json!(1), json!(1)), "{rec}");
        assert!(folder2.join("bakis-1.md").is_file());
        r.stop().await;
    });
}

/// Rule 1: after a restart the advisor record is stopped (core_stopped) and its terminal is
/// not reopened. The agent limit holds for advisors.
#[test]
fn advisor_stopped_after_restart_and_limit() {
    with_home("danisman-yeniden", |home| async move {
        let r = start(&home).await;
        let (w, id, t, _folder) = open_pair(&r, &home, "izlenen").await;
        // Two agents run (watched and advisor): with a limit of 2 a second advisor is refused.
        user(&r, "settings.set", json!({ "key": "agents.max_running", "value": 2 })).await;
        let v = post(&r, "advisor.attach", json!({ "terminal_id": w, "program": "danisman" })).await;
        assert_eq!(v["error"]["code"], "limit_reached", "{v}");
        assert_eq!(user(&r, "advisor.list", json!({})).await["advisors"].as_array().unwrap().len(), 1);
        r.stop().await;

        let r = start(&home).await;
        let rec = user(&r, "advisor.list", json!({})).await["advisors"][0].clone();
        assert_eq!((rec["advisor_id"].clone(), rec["state"].clone(), rec["stop_reason"].clone()), (json!(id), json!("stopped"), json!("core_stopped")), "{rec}");
        let ids: Vec<u64> = user(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap().iter().filter_map(|x| x["id"].as_u64()).collect();
        assert!(ids.contains(&w), "the watched agent terminal comes back: {ids:?}");
        assert!(!ids.contains(&t), "the advisor terminal came back: {ids:?}");
        r.stop().await;
    });
}

/// MIMARI §13.4: turns that end while the advisor works on its last look are held; when the
/// advisor ends its own turn they go out in ONE look that carries all of them.
/// Expected (written before the run): after look 1 the advisor is busy; two watched turns
/// leave looks = 1 and held_turns = 2; the advisor's own turn end makes looks = 2,
/// held_turns = 0, and bakis-2.md holds both markers of the two held turns.
#[test]
fn advisor_busy_holds_turns_for_one_look() {
    with_home("danisman-birikim", |home| async move {
        let r = start(&home).await;
        let (w, _id, t, folder) = open_pair(&r, &home, "izlenen").await;
        user(&r, "terminal.write", json!({ "terminal_id": w, "data": "echo ILKBAKIS\r" })).await;
        wait_screen(&r, w, "\nILKBAKIS").await;
        turn(&r, &home, w, "b1", json!({ "source": "hook" })).await;
        wait_text_file(&folder.join("bakis-1.md")).await;
        // Busy: two turns are held.
        for (i, marker) in ["BIRIKIMBIR", "BIRIKIMIKI"].iter().enumerate() {
            user(&r, "terminal.write", json!({ "terminal_id": w, "data": format!("echo {marker}\r") })).await;
            wait_screen(&r, w, &format!("\n{marker}")).await;
            turn(&r, &home, w, &format!("b{}", i + 2), json!({ "source": "hook" })).await;
        }
        let rec = advisor_of(&r, w).await;
        assert_eq!((rec["looks"].clone(), rec["held_turns"].clone(), rec["turns"].clone()), (json!(1), json!(2), json!(3)), "{rec}");
        assert!(!folder.join("bakis-2.md").exists(), "a look was given while the advisor was busy");
        // The advisor ends its own turn: exactly one look with both held turns.
        free(&r, &home, t, "b4").await;
        let rec = advisor_of(&r, w).await;
        assert_eq!((rec["looks"].clone(), rec["held_turns"].clone()), (json!(2), json!(0)), "{rec}");
        let look2 = wait_text_file(&folder.join("bakis-2.md")).await;
        assert!(look2.contains("BIRIKIMBIR") && look2.contains("BIRIKIMIKI"), "held turns missing: {look2}");
        assert!(!look2.contains("\nILKBAKIS"), "the first look's part repeated: {look2}");
        assert!(!folder.join("bakis-3.md").exists());
        // A second free report while not busy gives no look.
        free(&r, &home, t, "b5").await;
        assert_eq!(advisor_of(&r, w).await["looks"], 2);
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
