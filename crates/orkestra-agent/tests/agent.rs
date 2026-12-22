//! End-to-end tests of the agent binary against the two stand-in servers (127.0.0.1 only).

mod support;

use serde_json::{Value, json};
use support::fake_chat::{FakeChat, Step};
use support::fake_core::{CoreSetup, FakeCore, start_result};
use support::{Env, closed_port, read_jsonl, tool_messages, tool_text};

/// Chat + core stand-ins and a fresh environment. `agent` is the local.start `agent` block.
fn setup(name: &str, steps: impl FnOnce(&Env) -> Vec<Step>, context: u64, edit_format: &str, agent: Value, deny: &[&str]) -> (FakeChat, FakeCore, Env) {
    let env = Env::new(name, 1);
    let chat = FakeChat::start(steps(&env), "ÖZET-METNİ: kullanıcı dosya okuttu");
    let core = FakeCore::start(CoreSetup {
        start: start_result(&chat.url, context, edit_format, agent),
        deny: deny.iter().map(|s| s.to_string()).collect(),
        shell: "cmd".into(),
    });
    env.set_port(core.port);
    (chat, core, env)
}

fn gate_kinds(core: &FakeCore) -> Vec<(String, String)> {
    core.calls_of("local.tool.gate").iter().map(|c| (c["params"]["tool"].as_str().unwrap().to_string(), c["params"]["kind"].as_str().unwrap().to_string())).collect()
}

// 1. Tool loop: read → result in the second request → stop → exit 0.
#[test]
fn t01_tool_loop_reads_file() {
    let (chat, core, env) = setup("dongu", |_| vec![Step::call("c1", "read", json!({"path": "a.txt"})), Step::text("tamam")], 32_000, "replace", json!({}), &[]);
    std::fs::write(env.work.join("a.txt"), "merhaba dünya\nikinci satır\n").unwrap();
    let (code, out, err) = env.run(&["--prompt", "a.txt dosyasını oku"]);
    assert_eq!(code, 0, "stdout: {out}\nstderr: {err}");
    let reqs = chat.reqs();
    assert_eq!(reqs.len(), 2);
    assert!(reqs[0]["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "read"));
    let second = &reqs[1]["messages"];
    let asst = second.as_array().unwrap().iter().find(|m| m["role"] == "assistant").unwrap();
    assert_eq!(asst["tool_calls"][0]["id"], "c1");
    assert_eq!(asst["tool_calls"][0]["function"]["arguments"], json!({"path": "a.txt"}).to_string());
    let t = tool_text(&reqs[1], "c1");
    assert!(t.contains("merhaba dünya") && t.contains("ikinci satır"), "{t}");
    assert_eq!(gate_kinds(&core), vec![("read".to_string(), "read".to_string())]);
    assert_eq!(core.calls_of("local.start").len(), 3, "start-up + before each of 2 requests");
    assert!(out.contains("tamam"));
}

// 1b. `search` finds the text in a file (birleşim tablosu satır 4).
#[test]
fn t01b_search_tool_finds_the_text() {
    let (chat, _core, env) = setup("ara", |_| vec![Step::call("c1", "search", json!({"pattern": "ikinci", "path": "."})), Step::text("tamam")], 32_000, "replace", json!({}), &[]);
    std::fs::write(env.work.join("a.txt"), "merhaba dünya\nikinci satır\n").unwrap();
    let (code, out, err) = env.run(&["--prompt", "ikinci kelimesini ara"]);
    assert_eq!(code, 0, "stdout: {out}\nstderr: {err}");
    let t = tool_text(&chat.reqs()[1], "c1");
    assert!(t.contains("a.txt") && t.contains("ikinci satır"), "{t}");
}

// 1c. `read` on a folder lists its entries; a sub-folder ends with a slash (birleşim tablosu satır 5).
#[test]
fn t01c_read_tool_lists_a_folder() {
    let (chat, _core, env) = setup("klasor", |_| vec![Step::call("c1", "read", json!({"path": "."})), Step::text("tamam")], 32_000, "replace", json!({}), &[]);
    std::fs::write(env.work.join("a.txt"), "x").unwrap();
    std::fs::create_dir_all(env.work.join("alt")).unwrap();
    let (code, out, err) = env.run(&["--prompt", "klasörü listele"]);
    assert_eq!(code, 0, "stdout: {out}\nstderr: {err}");
    let t = tool_text(&chat.reqs()[1], "c1");
    assert!(t.contains("a.txt") && t.contains("alt/"), "{t}");
}

fn three_writes() -> Step {
    Step::calls(vec![
        ("w1", "write", json!({"path": "yeni.txt", "content": "x"})),
        ("e1", "edit", json!({"path": "e.txt", "old_text": "eski", "new_text": "yeni"})),
        ("s1", "shell", json!({"command": "echo x> s.txt"})),
    ])
}

// 2a. Gate says deny: nothing is written, the results say refused; kinds are write/edit/shell.
#[test]
fn t02a_gate_deny_blocks_tools() {
    let (chat, core, env) = setup("ret", |_| vec![three_writes(), Step::text("bitti")], 32_000, "replace", json!({}), &["write", "edit", "shell"]);
    std::fs::write(env.work.join("e.txt"), "eski\n").unwrap();
    let (code, out, err) = env.run(&["--prompt", "yaz"]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(!env.work.join("yeni.txt").exists());
    assert!(!env.work.join("s.txt").exists());
    assert_eq!(std::fs::read_to_string(env.work.join("e.txt")).unwrap(), "eski\n");
    let reqs = chat.reqs();
    for id in ["w1", "e1", "s1"] {
        let t = tool_text(&reqs[1], id);
        assert!(t.contains("reddedildi"), "{id}: {t}");
    }
    let mut kinds = gate_kinds(&core);
    kinds.sort();
    assert_eq!(kinds, vec![("edit".into(), "edit".into()), ("shell".into(), "shell".into()), ("write".into(), "write".into())]);
}

// 2b. No core (wrong port): write, edit, shell do nothing.
#[test]
fn t02b_no_core_no_tools() {
    let env = Env::new("cekirdeksiz", closed_port());
    let chat = FakeChat::start(vec![three_writes(), Step::text("bitti")], "");
    std::fs::write(env.work.join("e.txt"), "eski\n").unwrap();
    let (code, out, err) = env.run(&["--base-url", &chat.url, "--model", "m", "--context", "32000", "--prompt", "yaz"]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(!env.work.join("yeni.txt").exists());
    assert!(!env.work.join("s.txt").exists());
    assert_eq!(std::fs::read_to_string(env.work.join("e.txt")).unwrap(), "eski\n");
    let reqs = chat.reqs();
    for id in ["w1", "e1", "s1"] {
        let t = tool_text(&reqs[1], id);
        assert!(t.contains("onay kapısına ulaşılamadı"), "{id}: {t}");
    }
}

// 3. Output over 50 KB: full text in artifacts/, the model gets head + marker + tail (<= 41 KB + marker).
#[test]
fn t03_big_output_spills_to_file() {
    let (chat, _core, env) = setup("tasma", |_| vec![Step::call("r1", "read", json!({"path": "buyuk.txt", "offset": 1, "limit": 2000})), Step::text("tamam")], 64_000, "replace", json!({}), &[]);
    let body: String = (1..=1500).map(|i| format!("satir-{i:04} {}\n", "x".repeat(90))).collect();
    std::fs::write(env.work.join("buyuk.txt"), &body).unwrap();
    let (code, out, err) = env.run(&["--prompt", "oku"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let t = tool_text(&chat.reqs()[1], "r1");
    let marker_start = t.find("\n[… ").expect("marker line");
    let marker_end = marker_start + 1 + t[marker_start + 1..].find('\n').unwrap();
    let marker = &t[marker_start + 1..marker_end];
    assert!(marker.contains("bayt atlandı; tam çıktı: "), "{marker}");
    assert!(t.len() - marker.len() <= 41 * 1024, "model text {} bytes", t.len());
    assert!(t.contains("satir-0001") && t.contains("satir-1500"));
    let path = marker.split("tam çıktı: ").nth(1).unwrap().trim_end_matches(']');
    let full = std::fs::read_to_string(path).expect("artifact file exists");
    assert!(full.contains("satir-0001") && full.contains("satir-0750") && full.contains("satir-1500"));
    assert!(path.replace('\\', "/").contains("/artifacts/"));
    assert!(!t.contains("satir-0750"), "middle is cut");
}

// 4a. Stale edit (replace format): file read, changed outside, edit refused, file untouched, result
// carries the new content; a second edit after that works.
#[test]
fn t04a_stale_edit_refused_replace() {
    let (chat, _core, env) = setup(
        "bayat-r",
        |env| {
            let f = env.work.join("f.txt");
            vec![
                Step::call("r1", "read", json!({"path": "f.txt"})),
                Step::call("e1", "edit", json!({"path": "f.txt", "old_text": "b = 2", "new_text": "b = 5"})).before(move || std::fs::write(&f, "a = 9\nb = 2\n").unwrap()),
                Step::call("e2", "edit", json!({"path": "f.txt", "old_text": "b = 2", "new_text": "b = 5"})),
                Step::text("tamam"),
            ]
        },
        32_000,
        "replace",
        json!({}),
        &[],
    );
    std::fs::write(env.work.join("f.txt"), "a = 1\nb = 2\n").unwrap();
    let (code, out, err) = env.run(&["--prompt", "düzelt"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    let refused = tool_text(&reqs[2], "e1");
    assert!(refused.contains("reddedildi") && refused.contains("a = 9"), "{refused}");
    let ok = tool_text(&reqs[3], "e2");
    assert!(ok.starts_with("düzenlendi"), "{ok}");
    assert_eq!(std::fs::read_to_string(env.work.join("f.txt")).unwrap(), "a = 9\nb = 5\n");
}

// 4b. Same in the hashline format.
#[test]
fn t04b_stale_edit_refused_hashline() {
    let orig = "x\ny\nz\n";
    let changed = "x\ny\nZ\n";
    let tag0 = orkestra_agent::tools::hashline_tag(orig);
    let tag1 = orkestra_agent::tools::hashline_tag(changed);
    assert_ne!(tag0, tag1);
    let (chat, _core, env) = setup(
        "bayat-h",
        |env| {
            let f = env.work.join("f.txt");
            vec![
                Step::call("r1", "read", json!({"path": "f.txt"})),
                Step::call("e1", "edit", json!({"path": "f.txt", "tag": tag0, "edits": [{"op": "replace", "start": 1, "text": "X"}]}))
                    .before(move || std::fs::write(&f, changed).unwrap()),
                Step::call("e2", "edit", json!({"path": "f.txt", "tag": tag1, "edits": [{"op": "replace", "start": 1, "text": "X"}]})),
                Step::text("tamam"),
            ]
        },
        32_000,
        "hashline",
        json!({}),
        &[],
    );
    std::fs::write(env.work.join("f.txt"), orig).unwrap();
    let (code, out, err) = env.run(&["--prompt", "düzelt"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    let read = tool_text(&reqs[1], "r1");
    assert!(read.contains(&format!("#{tag0}]")) && read.contains("1:x"), "{read}");
    let refused = tool_text(&reqs[2], "e1");
    assert!(refused.contains("reddedildi") && refused.contains("3:Z") && refused.contains(&format!("#{tag1}]")), "{refused}");
    let ok = tool_text(&reqs[3], "e2");
    assert!(ok.starts_with("düzenlendi"), "{ok}");
    assert_eq!(std::fs::read_to_string(env.work.join("f.txt")).unwrap(), "X\ny\nZ\n");
}

// 5. Shell goes to the background after background_s; job gives the output later.
#[cfg(windows)]
#[test]
fn t05_shell_background_job() {
    let (chat, _core, env) = setup(
        "arka",
        |_| {
            vec![
                Step::call("s1", "shell", json!({"command": "ping -n 4 127.0.0.1 >nul & echo bitti-123"})),
                Step::call("j1", "job", json!({"job_id": "job-1", "action": "output"})).delay(4000),
                Step::text("tamam"),
            ]
        },
        32_000,
        "replace",
        json!({"background_s": 1}),
        &[],
    );
    let (code, out, err) = env.run(&["--prompt", "uzun komut"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    let first = tool_text(&reqs[1], "s1");
    assert!(first.contains("job-1") && !first.contains("bitti-123"), "{first}");
    let later = tool_text(&reqs[2], "j1");
    assert!(later.contains("bitti-123") && later.contains("çıkış kodu 0"), "{later}");
}

fn write_session(env: &Env, id: &str, torn: bool) -> std::path::PathBuf {
    let dir = env.home.join("agent-sessions").join("eski-klasor");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("2026-12-01T10-00-00-000Z_{id}.jsonl"));
    let mut s = String::new();
    s.push_str(&json!({"type":"session","version":1,"id":id,"timestamp":"2026-12-01T10:00:00.000Z","cwd":"C:/eski","parent_session":null}).to_string());
    s.push('\n');
    s.push_str(&json!({"type":"message","id":"e1","parent_id":null,"timestamp":"t","message":{"role":"user","content":"ilk soru ELMA"}}).to_string());
    s.push('\n');
    s.push_str(&json!({"type":"message","id":"e2","parent_id":"e1","timestamp":"t","message":{"role":"assistant","content":"ilk cevap ARMUT"}}).to_string());
    s.push('\n');
    if torn {
        s.push_str(r#"{"type":"message","id":"e3","parent_id":"e2","timestamp":"t","message":{"role":"user","con"#);
    }
    std::fs::write(&p, s).unwrap();
    p
}

// 6. Crash: torn last line dropped; new entry hangs off the last intact entry; old talk sent.
#[test]
fn t06_resume_after_crash() {
    let (chat, _core, env) = setup("cokme", |_| vec![Step::text("devam ediyorum")], 32_000, "replace", json!({}), &[]);
    let p = write_session(&env, "sid6", true);
    let (code, out, err) = env.run(&["--resume", "sid6", "--prompt", "devam"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let lines = read_jsonl(&p);
    assert_eq!(lines.len(), 5, "header, e1, e2, new user, new assistant");
    assert!(!std::fs::read_to_string(&p).unwrap().contains("\"e3\""));
    assert_eq!(lines[3]["parent_id"], "e2");
    assert_eq!(lines[3]["message"]["content"], "devam");
    assert_eq!(lines[4]["parent_id"], lines[3]["id"]);
    let req = chat.reqs()[0].to_string();
    assert!(req.contains("ilk soru ELMA") && req.contains("ilk cevap ARMUT"));
}

// 6b. A tool call left without a result at the tail gets the "yarıda kaldı" result on resume.
#[test]
fn t06b_resume_closes_unpaired_call() {
    let (chat, _core, env) = setup("yarim-cagri", |_| vec![Step::text("tamam")], 32_000, "replace", json!({}), &[]);
    let p = write_session(&env, "sid6b", false);
    let call = json!({"type":"message","id":"e3","parent_id":"e2","timestamp":"t","message":{"role":"assistant","content":"","tool_calls":[{"id":"k1","type":"function","function":{"name":"shell","arguments":"{}"}}]}});
    let mut text = std::fs::read_to_string(&p).unwrap();
    text.push_str(&format!("{call}\n"));
    std::fs::write(&p, text).unwrap();
    let (code, out, err) = env.run(&["--resume", "sid6b", "--prompt", "devam"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let t = tool_text(&chat.reqs()[0], "k1");
    assert_eq!(t, orkestra_agent::session::INTERRUPTED);
    let lines = read_jsonl(&p);
    assert_eq!(lines[4]["message"]["role"], "tool");
    assert_eq!(lines[4]["parent_id"], "e3");
    assert_eq!(lines[5]["parent_id"], lines[4]["id"]);
}

// 7. Fork: a new file, header has parent_session, the old file is unchanged.
#[test]
fn t07_fork_writes_new_file() {
    let (chat, _core, env) = setup("catal", |_| vec![Step::text("çataldayım")], 32_000, "replace", json!({}), &[]);
    // Torn last line on purpose: forking must not repair (change) the old file either.
    let p = write_session(&env, "sid7", true);
    let before = std::fs::read(&p).unwrap();
    let (code, out, err) = env.run(&["--fork", "sid7", "--at", "e1", "--prompt", "çatal"]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert_eq!(std::fs::read(&p).unwrap(), before, "old file unchanged");
    let all = env.sessions();
    assert_eq!(all.len(), 2);
    let newp = all.iter().find(|x| **x != p).unwrap();
    let lines = read_jsonl(newp);
    assert_eq!(lines[0]["type"], "session");
    assert_eq!(lines[0]["parent_session"].as_str().unwrap().replace('\\', "/"), p.display().to_string().replace('\\', "/"));
    assert_ne!(lines[0]["id"], "sid7");
    assert_eq!(lines[1]["id"], "e1");
    assert_eq!(lines[2]["parent_id"], "e1", "the new prompt hangs off the fork point");
    let req = chat.reqs()[0].to_string();
    assert!(req.contains("ELMA") && !req.contains("ARMUT"));
}

// 8. Compaction: small context, big tool results → compaction entry, summary request, and no tool
// message separated from its call afterwards.
#[test]
fn t08_compaction() {
    let (chat, _core, env) = setup(
        "sikistirma",
        |_| {
            vec![
                Step::call("r1", "read", json!({"path": "b.txt", "limit": 2000})),
                Step::call("r2", "read", json!({"path": "b.txt", "limit": 2000})),
                Step::call("r3", "read", json!({"path": "b.txt", "limit": 2000})),
                Step::text("tamam"),
            ]
        },
        12_000,
        "replace",
        json!({"reserve_percent": 0, "reserve_min_tokens": 1000, "keep_recent_tokens": 9000}),
        &[],
    );
    let body: String = (1..=300).map(|i| format!("{i:04} {}\n", "y".repeat(95))).collect();
    std::fs::write(env.work.join("b.txt"), &body).unwrap();
    let (code, out, err) = env.run(&["--prompt", "b.txt dosyasını üç kez oku"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let sessions = env.sessions();
    let lines = read_jsonl(&sessions[0]);
    let comps: Vec<&Value> = lines.iter().filter(|l| l["type"] == "compaction").collect();
    assert!(!comps.is_empty(), "a compaction entry is written; stderr: {err}");
    let c = &comps[0]["compaction"];
    assert!(c["summary"].as_str().unwrap().contains("ÖZET-METNİ"));
    assert!(c["tokens_before"].as_u64().unwrap() > 11_000);
    assert!(lines.iter().any(|l| l["id"] == c["first_kept_entry_id"]));
    let sums = chat.summaries.lock().unwrap().clone();
    assert!(!sums.is_empty());
    assert!(sums[0].get("tools").is_none());
    let reqs = chat.reqs();
    assert_eq!(reqs.len(), 4);
    let after: Vec<&Value> = reqs.iter().filter(|r| r.to_string().contains("bağlam sıkıştırıldı")).collect();
    assert!(!after.is_empty(), "a later request carries the summary");
    for r in &reqs {
        let msgs = r["messages"].as_array().unwrap();
        for (i, m) in msgs.iter().enumerate() {
            if m["role"] == "tool" {
                let id = &m["tool_call_id"];
                let paired = msgs[..i].iter().any(|a| a["role"] == "assistant" && a["tool_calls"].as_array().is_some_and(|cs| cs.iter().any(|c| c["id"] == *id)));
                assert!(paired, "tool result {id} without its call");
            }
        }
    }
    let _ = tool_messages;
}

// 9. finish_reason "length": the tool call is not run.
#[test]
fn t09_length_cut_calls_not_run() {
    let (chat, core, env) = setup("uzunluk", |_| vec![Step::call("w1", "write", json!({"path": "l.txt", "content": "x"})).finish("length"), Step::text("tamam")], 32_000, "replace", json!({}), &[]);
    let (code, out, err) = env.run(&["--prompt", "yaz"]);
    assert_eq!(code, 0, "{out}\n{err}");
    assert!(!env.work.join("l.txt").exists());
    let t = tool_text(&chat.reqs()[1], "w1");
    assert!(t.contains("kesilmiş"), "{t}");
    assert!(gate_kinds(&core).is_empty(), "not even the gate is asked");
}

// 10. Parallel tools: two 1 s shell calls in one turn take < 1.8 s together.
#[cfg(windows)]
#[test]
fn t10_parallel_tools() {
    let (chat, _core, env) = setup(
        "paralel",
        |_| {
            vec![
                Step::calls(vec![("p1", "shell", json!({"command": "ping -n 2 127.0.0.1 >nul & echo p1"})), ("p2", "shell", json!({"command": "ping -n 2 127.0.0.1 >nul & echo p2"}))]),
                Step::text("tamam"),
            ]
        },
        32_000,
        "replace",
        json!({}),
        &[],
    );
    let (code, out, err) = env.run(&["--prompt", "iki komut"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let times = chat.times();
    let gap = times[1].duration_since(times[0]).as_secs_f64();
    let reqs = chat.reqs();
    assert!(tool_text(&reqs[1], "p1").contains("çıkış kodu 0") && tool_text(&reqs[1], "p2").contains("çıkış kodu 0"));
    assert!(gap >= 0.9, "both commands ran (gap {gap:.2} s)");
    assert!(gap < 1.8, "parallel: gap {gap:.2} s");
}

// Task tool: the brief is written into the session folder and helper.start gets its path.
#[test]
fn t12_task_opens_helper() {
    let (chat, core, env) = setup("gorev", |_| vec![Step::call("t1", "task", json!({"prompt": "README dosyasını gözden geçir", "name": "inceleme", "tier": "arama"})), Step::text("tamam")], 32_000, "replace", json!({}), &[]);
    let (code, out, err) = env.run(&["--prompt", "yardımcı aç"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let h = core.calls_of("helper.start");
    assert_eq!(h.len(), 1);
    let brief = h[0]["params"]["brief"].as_str().unwrap();
    assert_eq!(std::fs::read_to_string(brief).unwrap(), "README dosyasını gözden geçir");
    assert_eq!(h[0]["params"]["tier"], "arama");
    assert!(tool_text(&chat.reqs()[1], "t1").contains("yardımcı açıldı"));
    assert!(gate_kinds(&core).contains(&("task".into(), "task".into())));
}

// Gerçek denemenin kusuru 1: PowerShell'in `#< CLIXML` sarmalayıcısı çıktıda kalıyordu.
// Beklenen: gerçek hata metni ve normal çıktı kalır; `CLIXML` ve `<Objs` hiç kalmaz.
#[cfg(windows)]
#[test]
fn t13_powershell_clixml_wrapper_is_stripped_real_error_kept() {
    let env = Env::new("clixml", 1);
    let chat = FakeChat::start(vec![Step::call("s1", "shell", json!({"command": "Write-Error 'HATA42'; Write-Output 'sonuc-ok-7'"})), Step::text("tamam")], "");
    let core = FakeCore::start(CoreSetup { start: start_result(&chat.url, 32_000, "replace", json!({})), deny: vec![], shell: "powershell".into() });
    env.set_port(core.port);
    let (code, out, err) = env.run(&["--prompt", "hata ver"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let t = tool_text(&chat.reqs()[1], "s1");
    assert!(t.contains("HATA42"), "gerçek hata metni korunmalı: {t}");
    assert!(t.contains("sonuc-ok-7"), "{t}");
    assert!(!t.contains("CLIXML") && !t.contains("<Objs") && !t.contains("_x000D_"), "sarmalayıcı kalmamalı: {t}");
}

/// What the machine's own PowerShell says its version is (the expected value, taken independently).
#[cfg(windows)]
fn ps_version() -> String {
    let o = std::process::Command::new("powershell").args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "$PSVersionTable.PSVersion.ToString()"]).output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

// Kusur 4: model PowerShell'de `&&` kullandı; yönergede kabuğun türü ve sürümü çalışma anında yazmalı.
#[cfg(windows)]
#[test]
fn t14_system_prompt_names_the_shell_and_its_runtime_version() {
    let expected = ps_version();
    assert!(expected.starts_with(|c: char| c.is_ascii_digit()), "beklenen sürüm okunamadı: {expected:?}");
    let env = Env::new("kabuk-yonerge", 1);
    let chat = FakeChat::start(vec![Step::text("tamam")], "");
    let core = FakeCore::start(CoreSetup { start: start_result(&chat.url, 32_000, "replace", json!({})), deny: vec![], shell: "powershell".into() });
    env.set_port(core.port);
    let (code, out, err) = env.run(&["--prompt", "selam"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let sys = chat.reqs()[0]["messages"][0]["content"].as_str().unwrap().to_string();
    assert!(sys.contains("PowerShell") && sys.contains(&expected), "yönerge kabuğu ve sürümü ({expected}) söylemeli: {sys}");
    if expected.starts_with("5.") {
        assert!(sys.contains("&&"), "5.x sürümünde `&&` uyarısı olmalı: {sys}");
    }
}
