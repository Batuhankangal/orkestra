//! INT-006 (MIMARI §14.1, §14.2): feature switches, presets and the single program.
//!
//! - a new install has only the core on; every command of a feature that is off answers
//!   `feature_off` with the command that turns it on;
//! - a feature turns on without a restart and turning it off keeps its data;
//! - preset apply then undo gives back the stored settings byte for byte;
//! - with one installed program: the default and Han's program resolve to it, debate, review
//!   and advisor run with separate sessions of it, only handover refuses (with the reason);
//! - with no installed program, an agent launch says where to get one.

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

const NOT_INSTALLED: &str = "name = \"yok\"\ntitle = \"Not installed\"\nprogram = \"orkestra-olmayan-program-7f3.exe\"\ninstall_url = \"https://ornek.invalid/kur\"\n[member]\nprompt = \"{brief}\"\n";

/// One installed program (cmd.exe stand-in with a [member] section) and one that is not
/// installed.
fn one_program(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("tek.toml"),
        "name = \"tek\"\ntitle = \"Only program\"\nprogram = \"cmd.exe\"\nargs = [\"/k\"]\n[member]\nprompt = \"echo tek-hazir {brief}\"\nadd_dir_arg = \"--add-dir\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("yok.toml"), NOT_INSTALLED).unwrap();
    dir
}

fn no_program(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("yok.toml"), NOT_INSTALLED).unwrap();
    dir
}

async fn start(home: &Path, agents: PathBuf) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    orkestra_daemon::start_with(home, 0, agents, Some(cli)).await.unwrap()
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

async fn err(r: &Running, id: &str, params: Value) -> Value {
    let v = call(r, id, params.clone()).await;
    assert_eq!(v["ok"], false, "{id} {params} should fail → {v}");
    v["error"].clone()
}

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

/// A call typed into terminal `tid` (the core finds the caller from the process tree).
async fn from_terminal(r: &Running, home: &Path, tid: u64, tag: &str, id: &str, params: Value) -> Value {
    let (line, out) = curl_line(r, home, tag, &json!({ "id": id, "params": params, "actor": "user:cli" }));
    crate::prompt::wait_prompt(r, tid).await;
    ok(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(t) = std::fs::read_to_string(&out) {
            if let Ok(v) = serde_json::from_str::<Value>(&t) {
                assert_eq!(v["ok"], true, "{id} from terminal {tid} → {v}");
                return v["result"].clone();
            }
        }
        assert!(Instant::now() < deadline, "no answer in {}", out.display());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_screen(r: &Running, tid: u64, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let v = ok(r, "terminal.read", json!({ "terminal_id": tid, "lines": 100 })).await;
        if v["text"].as_str().unwrap_or("").contains(needle) {
            return;
        }
        assert!(Instant::now() < deadline, "terminal {tid} never showed {needle:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn git(dir: &Path, args: &[&str]) {
    let st = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(st.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&st.stderr));
}

/// Stored settings rows, byte for byte (key, scope, value).
fn stored(r: &Running) -> Vec<(String, String, String)> {
    r.core
        .store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT key, scope_id, value FROM settings_values ORDER BY key, scope_id")?;
            let rows = st.query_map([], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))?;
            rows.collect()
        })
        .unwrap()
}

#[test]
fn new_install_is_core_only_and_closed_commands_say_how_to_open() {
    with_home("ozellik-kapali", |home| async move {
        let r = start(&home, one_program(&home)).await;
        let list = ok(&r, "feature.list", json!({})).await;
        let feats = list["features"].as_array().unwrap();
        assert_eq!(feats.len(), 19, "{list}"); // adım 5b: local_models; INT-008: hands, browser, agent_tools, schedule, web; adım 6: media, update
        assert!(feats.iter().all(|f| f["enabled"] == false), "a new install has only the core on: {list}");
        // Every command of every feature, with empty (often invalid) params: feature_off
        // first, with the exact command that turns the feature on.
        let mut compared = 0;
        for id in r.core.registry.ids().cloned().collect::<Vec<String>>() {
            let Some(f) = r.core.features.feature_of(&id).map(|f| f.name.clone()) else { continue };
            let e = err(&r, &id, json!({ "zz_bilinmeyen": 1 })).await;
            assert_eq!(e["code"], "feature_off", "{id}: {e}");
            assert_eq!(e["enable"], json!(orkestra_core::features::enable_command(&f)), "{id}: {e}");
            assert!(e["message"].as_str().unwrap().contains(&orkestra_core::features::enable_command(&f)), "{e}");
            compared += 1;
        }
        assert!(compared >= 30, "compared {compared} feature commands");
        // Off means no work: no running debate, review or advisor and no listener.
        assert_eq!(ok(&r, "remote.status", json!({})).await["listening"], false);
        r.stop().await;
    });
}

#[test]
fn a_feature_turns_on_without_restart_and_off_keeps_its_data() {
    with_home("ozellik-ac", |home| async move {
        let r = start(&home, one_program(&home)).await;
        assert_eq!(err(&r, "room.list", json!({})).await["code"], "feature_off");
        let on = ok(&r, "feature.enable", json!({ "name": "debate" })).await;
        assert_eq!((on["enabled"].clone(), on["changed"].clone()), (json!(true), json!(true)), "{on}");
        // Same core, no restart: the commands answer now.
        ok(&r, "settings.set", json!({ "key": "agents.max_running", "value": 16 })).await;
        let members = json!([{ "program": "tek", "name": "a" }, { "program": "tek", "name": "b" }]);
        let started = ok(&r, "debate.start", json!({ "question": "kalıcı mı", "members": members })).await;
        let id = started["debate"]["debate_id"].clone();
        // Turning off stops the running debate and keeps its record.
        let off = ok(&r, "feature.disable", json!({ "name": "debate" })).await;
        assert_eq!(off["enabled"], false, "{off}");
        assert!(off["stopped"].to_string().contains(id.as_str().unwrap()), "running debate stopped: {off}");
        assert_eq!(err(&r, "debate.list", json!({})).await["code"], "feature_off");
        ok(&r, "feature.enable", json!({ "name": "debate" })).await;
        let list = ok(&r, "debate.list", json!({ "include_done": true })).await;
        assert!(list["debates"].as_array().unwrap().iter().any(|d| d["debate_id"] == id), "data kept: {list}");
        let ev = ok(&r, "events.list", json!({ "kind": "feature.changed", "limit": 10 })).await;
        assert!(ev["events"].as_array().unwrap().len() >= 3, "{ev}");
        for t in ok(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap() {
            ok(&r, "terminal.close", json!({ "terminal_id": t["id"], "confirm": true })).await;
        }
        r.stop().await;
    });
}

#[test]
fn preset_shows_applies_and_undoes_byte_for_byte() {
    with_home("hazir-duzen", |home| async move {
        let r = start(&home, one_program(&home)).await;
        // A personal state first: one feature on by hand and one ordinary setting.
        ok(&r, "feature.enable", json!({ "name": "kit" })).await;
        ok(&r, "settings.set", json!({ "key": "terminal.font_size", "value": 17 })).await;
        let before = stored(&r);
        assert!(!before.is_empty());
        let show = ok(&r, "preset.show", json!({ "name": "tek-program" })).await;
        let changes = show["changes"].as_array().unwrap();
        assert!(!changes.is_empty(), "show lists what changes before the apply: {show}");
        assert_eq!(stored(&r), before, "show changes nothing");
        let applied = ok(&r, "preset.apply", json!({ "name": "tek-program" })).await;
        assert_ne!(stored(&r), before);
        for f in ["debate", "review", "advisor"] {
            assert!(r.core.feature_on(f), "{f} on after tek-program: {applied}");
        }
        assert!(!r.core.feature_on("kit"), "tek-program turns the others off: {applied}");
        ok(&r, "preset.undo", json!({ "undo_id": applied["undo_id"] })).await;
        assert_eq!(stored(&r), before, "undo gives back the stored settings byte for byte");
        // A user preset: saved from the current state, listed, applied.
        let saved = ok(&r, "preset.save", json!({ "name": "benim", "title": "Benim" })).await;
        assert!(Path::new(saved["path"].as_str().unwrap()).is_file(), "{saved}");
        let presets = ok(&r, "preset.list", json!({})).await;
        assert!(presets["presets"].as_array().unwrap().iter().any(|p| p["name"] == "benim"), "{presets}");
        ok(&r, "preset.apply", json!({ "name": "sade" })).await;
        assert!(!r.core.feature_on("kit"));
        ok(&r, "preset.apply", json!({ "name": "benim" })).await;
        assert!(r.core.feature_on("kit"), "the saved preset brings kit back");
        r.stop().await;
    });
}

#[test]
fn one_program_runs_everything_but_handover() {
    with_home("tek-program", |home| async move {
        let r = start(&home, one_program(&home)).await;
        let progs = ok(&r, "agent.programs", json!({})).await;
        assert_eq!(progs["installed_count"], 1, "{progs}");
        assert_eq!((progs["default_program"].clone(), progs["han_program"].clone()), (json!("tek"), json!("tek")), "{progs}");
        let yok = progs["programs"].as_array().unwrap().iter().find(|p| p["name"] == "yok").cloned().unwrap();
        assert_eq!((yok["installed"].clone(), yok["install_url"].clone()), (json!(false), json!("https://ornek.invalid/kur")), "{yok}");
        // An agent launch without a program opens the installed one.
        let a = ok(&r, "agent.launch", json!({})).await;
        assert_eq!(a["terminal"]["agent"], "tek", "{a}");
        let watched = a["terminal"]["id"].as_u64().unwrap();
        // Handover refuses with the reason, on every write path.
        let e = err(&r, "feature.enable", json!({ "name": "handover" })).await;
        assert_eq!(e["code"], "needs_second_program", "{e}");
        assert!(e["message"].as_str().unwrap().contains('1'), "says how many programs are installed: {e}");
        let e = err(&r, "settings.set", json!({ "key": "handover.enabled", "value": true })).await;
        assert_eq!(e["code"], "needs_second_program", "{e}");
        let plan = ok(&r, "preset.show", json!({ "name": "cok-model" })).await;
        assert!(plan["blocked"].to_string().contains("handover"), "cok-model shows handover as skipped: {plan}");
        // The single-program preset: debate, review and advisor on.
        ok(&r, "preset.apply", json!({ "name": "tek-program" })).await;
        ok(&r, "settings.set", json!({ "key": "agents.max_running", "value": 16 })).await;

        // Debate from start to decision: two sessions of the same program write their opinion
        // and rebuttal from their own terminals, then the decision is written.
        let members = json!([{ "program": "tek", "name": "a" }, { "program": "tek", "name": "b" }]);
        let d = ok(&r, "debate.start", json!({ "question": "tek programla tartışma", "members": members })).await;
        let ms = d["debate"]["members"].as_array().unwrap();
        assert_eq!(ms.len(), 2, "{d}");
        let (ta, tb) = (ms[0]["terminal_id"].as_u64().unwrap(), ms[1]["terminal_id"].as_u64().unwrap());
        assert_ne!(ta, tb, "separate sessions: {d}");
        let did = d["debate"]["debate_id"].clone();
        wait_screen(&r, ta, "tek-hazir").await;
        wait_screen(&r, tb, "tek-hazir").await;
        let op = |m: &str| json!({ "debate_id": did, "proposal": format!("öneri {m}"), "rationale": "gerekçe", "simplest_path": "en basit yol", "risk": "risk" });
        from_terminal(&r, &home, ta, "tek-op-a", "debate.opinion", op("a")).await;
        let after = from_terminal(&r, &home, tb, "tek-op-b", "debate.opinion", op("b")).await;
        assert_eq!(after["debate"]["phase"], "rebuttal", "{after}");
        let reb = |other: &str| json!({ "debate_id": did, "responses": [{ "member": other, "stance": "agree", "reason": "katılıyorum" }], "own": "keep" });
        from_terminal(&r, &home, ta, "tek-reb-a", "debate.rebuttal", reb("b")).await;
        let after = from_terminal(&r, &home, tb, "tek-reb-b", "debate.rebuttal", reb("a")).await;
        assert_eq!(after["debate"]["phase"], "decision", "{after}");
        let decided = ok(&r, "debate.decide", json!({ "debate_id": did, "decision": "tek programla karar", "rationale": "gerekçe", "agreed": ["madde"] })).await;
        assert_eq!(decided["debate"]["phase"], "done", "{decided}");
        assert!(Path::new(decided["file"].as_str().unwrap()).is_file(), "{decided}");

        // Review without reviewers: two sessions of the only installed program; a finding from
        // a reviewer's own terminal.
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "bir\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "ilk"]);
        std::fs::write(repo.join("a.txt"), "bir\niki\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "ikinci"]);
        let rv = ok(&r, "review.start", json!({ "path": repo.display().to_string() })).await;
        let revs = rv["review"]["reviewers"].as_array().unwrap();
        assert_eq!(revs.len(), 2, "{rv}");
        assert!(revs.iter().all(|x| x["program"] == "tek"), "only the installed program: {rv}");
        let rid = rv["review"]["review_id"].as_str().unwrap().to_string();
        let tid = revs[0]["terminal_id"].as_u64().unwrap();
        from_terminal(&r, &home, tid, "tek-bulgu", "review.finding", json!({ "review_id": rid, "severity": "P2", "file": "a.txt", "line": 2, "finding": "tek program bulgusu" })).await;
        let show = ok(&r, "review.show", json!({ "review_id": rid })).await;
        assert_eq!(show["groups"].as_array().unwrap().len(), 1, "{show}");
        ok(&r, "review.stop", json!({ "review_id": rid })).await;

        // Advisor without a program: a second session of the same program watches the first.
        let adv = ok(&r, "advisor.attach", json!({ "terminal_id": watched })).await["advisor"].clone();
        let at = adv["advisor_terminal_id"].as_u64().unwrap();
        let card = ok(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap().iter().find(|t| t["id"] == at).cloned().unwrap();
        assert_eq!(card["agent"], "tek", "{card}");
        let n = from_terminal(&r, &home, at, "tek-not", "advisor.note", json!({ "severity": "nit", "note": "tek program danisman notu" })).await;
        assert_eq!(n["delivered"], "card", "{n}");
        ok(&r, "advisor.detach", json!({ "advisor_id": adv["advisor_id"] })).await;

        for t in ok(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap() {
            let _ = call(&r, "terminal.close", json!({ "terminal_id": t["id"], "confirm": true })).await;
        }
        r.stop().await;
    });
}

#[test]
fn no_installed_program_says_where_to_get_one() {
    with_home("program-yok", |home| async move {
        let r = start(&home, no_program(&home)).await;
        let e = err(&r, "agent.launch", json!({})).await;
        assert_eq!(e["code"], "no_program", "{e}");
        assert!(e["message"].as_str().unwrap().contains("https://ornek.invalid/kur"), "the install address from the definition: {e}");
        let e = err(&r, "han.open", json!({})).await;
        assert_eq!(e["code"], "no_program", "{e}");
        let progs = ok(&r, "agent.programs", json!({ "version": false })).await;
        assert_eq!((progs["installed_count"].clone(), progs["default_program"].clone()), (json!(0), Value::Null), "{progs}");
        r.stop().await;
    });
}

/// The registry feature lists (agents/<program>.features.toml): every `calisiyor` row names a
/// test that exists in this repository; the counts add up; `calismiyor` rows are open issues.
#[test]
fn program_feature_rows_name_real_tests() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let files = orkestra_daemon::ozellik::feature_files(&root.join("agents"));
    assert!(files.len() >= 2, "claude and codex lists");
    // Every test function name in the Rust tests and the ui tests.
    let mut sources = String::new();
    for dir in ["crates/orkestra-daemon/tests", "crates/orkestra-daemon/tests/cov", "crates/orkestra-core/tests", "crates/orkestra-pty/src", "ui/src"] {
        for e in std::fs::read_dir(root.join(dir)).unwrap().flatten() {
            let p = e.path();
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            if name.ends_with(".rs") || name.ends_with(".test.ts") {
                sources.push_str(&std::fs::read_to_string(&p).unwrap());
            }
        }
    }
    // The check must be able to fail: a stand-in list with rows that name a real test, a missing
    // test, a real evidence file that names the row, an evidence file that does not name it, a
    // missing evidence file, and no proof at all (gerçek-1, karar 8).
    let proof = |file: &Value| -> Vec<(String, bool)> {
        file["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["status"] == "calisiyor")
            .map(|r| {
                let id = r["id"].as_str().unwrap_or("").to_string();
                let test = r["test"].as_str().unwrap_or("");
                let found = !test.is_empty()
                    && (sources.contains(&format!("fn {test}(")) || sources.contains(&format!("it(\"{test}\"")) || sources.contains(&format!("test(\"{test}\"")));
                let trial = r["trial"].as_str().unwrap_or("");
                let tried = !trial.is_empty() && std::fs::read_to_string(root.join(trial)).is_ok_and(|t| t.contains(&format!("| {id} |")));
                (id, found || tried)
            })
            .collect()
    };
    let tmp = std::env::temp_dir().join(format!("orkestra-features-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&tmp).unwrap();
    let row = |id: &str, test: &str, trial: &str| format!("[[row]]\nid = \"{id}\"\nfeature = \"f\"\ndoc = \"d\"\nneeds_from_terminal = \"n\"\norkestra_place = \"p\"\nstatus = \"calisiyor\"\ntest = \"{test}\"\ntrial = \"{trial}\"\ntried_at = \"\"\nnote = \"\"\n");
    std::fs::write(
        tmp.join("deneme.features.toml"),
        format!(
            "program = \"deneme\"\ntitle = \"t\"\nsource = \"s\"\n{}{}{}{}{}{}",
            row("V1", "keys_and_paste_reach_the_program", ""),
            row("V2", "boyle_bir_sinama_yok", ""),
            row("C1", "", "kanit/gercek-claude-2026-12-20.md"),
            row("V4", "", "kanit/gercek-claude-2026-12-20.md"),
            row("C1", "", "kanit/yok-boyle-bir-dosya.md"),
            row("V6", "", "")
        ),
    )
    .unwrap();
    let control = orkestra_daemon::ozellik::feature_files(&tmp).pop().unwrap().unwrap();
    let _ = std::fs::remove_dir_all(&tmp);
    assert_eq!(
        proof(&control),
        vec![("V1".to_string(), true), ("V2".to_string(), false), ("C1".to_string(), true), ("V4".to_string(), false), ("C1".to_string(), false), ("V6".to_string(), false)],
        "the check tells a real test or a real evidence file naming the row from a missing one"
    );

    let mut rows = 0;
    let mut working = 0;
    let mut tried_rows = 0;
    for f in files {
        let f = f.unwrap_or_else(|(n, e)| panic!("{n}: {e}"));
        for row in f["rows"].as_array().unwrap() {
            rows += 1;
            if row["status"] == "calisiyor" {
                working += 1;
                let test = row["test"].as_str().unwrap();
                let trial = row["trial"].as_str().unwrap_or("");
                let found = !test.is_empty() && (sources.contains(&format!("fn {test}(")) || sources.contains(&format!("it(\"{test}\"")) || sources.contains(&format!("test(\"{test}\"")));
                let id = row["id"].as_str().unwrap();
                let tried = !trial.is_empty() && std::fs::read_to_string(root.join(trial)).is_ok_and(|t| t.contains(&format!("| {id} |")));
                assert!(found || tried, "row {id} is `calisiyor` but names no real test ({test:?}) and no evidence file that names it ({trial:?})");
                if tried {
                    tried_rows += 1;
                    assert_eq!(row["tried_at"], "2026-12-20", "{row}");
                }
            }
            if !row["trial"].as_str().unwrap_or("").is_empty() {
                assert!(root.join(row["trial"].as_str().unwrap()).is_file(), "row {} names an evidence file that does not exist: {}", row["id"], row["trial"]);
            }
        }
    }
    assert!(rows >= 80, "{rows} rows");
    // Karar 9: a row whose feature lives in the real program stays `denenmedi` until it is
    // tried with the real program; today no row is `calisiyor` (the terminal side is proven
    // by the tests named in the rows' notes).
    // Gerçek-1, karar 9: the 15 rows Han tried with the real program are `calisiyor` by their
    // evidence file; today no other row is `calisiyor`.
    assert_eq!((working, tried_rows), (17, 17), "17 rows tried with the real program (15 on 20.12 + C22 notification hook + C4 permission modes), no other");
    eprintln!("feature rows: {rows}, calisiyor: {working}");
}

/// Karar 6: no command assumes a program by name. Every Rust source outside its test module
/// has zero quoted program names; the scan finds them in a test module (positive control).
#[test]
fn no_program_name_is_written_in_the_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let names = ["\"claude\"", "\"codex\"", "\"gemini\""];
    let mut files = Vec::new();
    let mut stack = vec![root.join("crates")];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n == "tests" || n == "target") {
                    continue;
                }
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") && p.components().any(|c| c.as_os_str() == "src") {
                files.push(p);
            }
        }
    }
    assert!(files.len() >= 20, "{} source files", files.len());
    let mut hits = Vec::new();
    let mut in_tests = 0;
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        let (code, tests) = text.split_once("#[cfg(test)]").unwrap_or((text.as_str(), ""));
        for (i, line) in code.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            if names.iter().any(|n| line.contains(n)) {
                hits.push(format!("{}:{}: {}", f.display(), i + 1, line.trim()));
            }
        }
        in_tests += tests.lines().filter(|l| names.iter().any(|n| l.contains(n))).count();
    }
    assert!(in_tests >= 1, "the scan finds a quoted program name in a test module");
    assert!(hits.is_empty(), "program names written in the code: {hits:#?}");
}

/// A feature switch turned off by settings.set (not feature.disable) also stops the running
/// work and is announced as feature.changed.
#[test]
fn a_switch_written_by_settings_set_stops_the_work_too() {
    with_home("ozellik-ayar", |home| async move {
        let r = start(&home, one_program(&home)).await;
        ok(&r, "settings.set", json!({ "key": "debate.enabled", "value": true })).await;
        ok(&r, "settings.set", json!({ "key": "agents.max_running", "value": 16 })).await;
        let members = json!([{ "program": "tek", "name": "a" }, { "program": "tek", "name": "b" }]);
        let id = ok(&r, "debate.start", json!({ "question": "ayarla kapanır mı", "members": members })).await["debate"]["debate_id"].clone();
        ok(&r, "settings.set", json!({ "key": "debate.enabled", "value": false })).await;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let state = r.core.store.with_conn(|c| c.query_row("SELECT phase FROM debates WHERE debate_id = ?1", [id.as_str().unwrap()], |x| x.get::<_, String>(0))).unwrap();
            if state == "stopped" {
                break;
            }
            assert!(Instant::now() < deadline, "debate still {state} after the switch went off");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let ev = ok(&r, "events.list", json!({ "kind": "feature.changed", "limit": 10 })).await;
        let offs = ev["events"].as_array().unwrap().iter().filter(|e| e["data"]["name"] == "debate" && e["data"]["enabled"] == false).count();
        assert_eq!(offs, 1, "announced once: {ev}");
        for t in ok(&r, "terminal.list", json!({})).await["terminals"].as_array().unwrap() {
            let _ = call(&r, "terminal.close", json!({ "terminal_id": t["id"], "confirm": true })).await;
        }
        r.stop().await;
    });
}

/// A `calismiyor` row is an open issue: agent.features counts it, filters by status and
/// program, and names a broken list file instead of hiding it.
#[test]
fn a_not_working_row_counts_as_an_open_issue() {
    with_home("ozellik-acik-is", |home| async move {
        let dir = one_program(&home);
        let row = |id: &str, status: &str| {
            format!("[[row]]\nid = \"{id}\"\nfeature = \"f {id}\"\ndoc = \"d\"\nneeds_from_terminal = \"n\"\norkestra_place = \"p\"\nstatus = \"{status}\"\ntest = \"\"\ntried_at = \"\"\nnote = \"\"\n")
        };
        std::fs::write(dir.join("tek.features.toml"), format!("program = \"tek\"\ntitle = \"t\"\nsource = \"s\"\n{}{}{}", row("T1", "calismiyor"), row("T2", "denenmedi"), row("T3", "denenmedi"))).unwrap();
        std::fs::write(dir.join("bozuk.features.toml"), "program = \"bozuk\"\n[[row]]\nid = 1\n").unwrap();
        let r = start(&home, dir).await;
        let all = ok(&r, "agent.features", json!({})).await;
        assert_eq!(all["open_issues"], 1, "{all}");
        assert_eq!(all["errors"].as_array().unwrap().len(), 1, "the broken file is named: {all}");
        let tek = all["programs"].as_array().unwrap().iter().find(|p| p["program"] == "tek").cloned().unwrap();
        assert_eq!(tek["counts"], json!({ "calisiyor": 0, "calismiyor": 1, "denenmedi": 2 }), "{tek}");
        let broken = ok(&r, "agent.features", json!({ "program": "tek", "status": "calismiyor" })).await;
        let rows = broken["programs"][0]["rows"].as_array().unwrap();
        assert_eq!((rows.len(), rows[0]["id"].clone()), (1, json!("T1")), "{broken}");
        let none = ok(&r, "agent.features", json!({ "program": "baska" })).await;
        assert_eq!(none["programs"], json!([]), "{none}");
        r.stop().await;
    });
}
