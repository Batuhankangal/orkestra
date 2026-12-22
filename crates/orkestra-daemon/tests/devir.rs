//! Adım 3 (devir ve ortak donanım) over the real doors with real ConPTY terminals and
//! stand-in agent programs (PowerShell scripts); no real agent program, no network beyond
//! 127.0.0.1, each test in its own temporary data folder.
//!
//! Two stand-in agents: `ana` (falls to the threshold; its definition watches the limit text
//! `LIMIT-VEKIL-123`) and `yedek` (takes over). As a helper (`--task <brief>;<result>`) the
//! script follows the task file: line 1 is the exit code, `sleep N` waits, `write X` writes X
//! to the result file, `print X` prints X. Without a task it stays alive for 120 s.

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

const SCRIPT: &str = r#"Write-Output ("fake-args: " + ($args -join ' '))
$i = [array]::IndexOf($args, '--task')
if ($i -ge 0) {
  $parts = $args[$i + 1] -split ';'
  $res = ($parts[1] -split ' ')[0]
  $lines = @(Get-Content -LiteralPath $parts[0])
  foreach ($l in $lines) {
    if ($l -like 'sleep *') { Start-Sleep -Seconds ([int]$l.Substring(6)) }
    if ($l -like 'write *') { Set-Content -LiteralPath $res -Value $l.Substring(6) }
    if ($l -like 'print *') { Write-Output $l.Substring(6) }
  }
  exit [int]$lines[0]
}
Start-Sleep -Seconds 120
"#;

fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents3");
    std::fs::create_dir_all(&dir).unwrap();
    let script = home.join("vekil.ps1");
    std::fs::write(&script, SCRIPT).unwrap();
    let s = script.display().to_string().replace('\\', "/");
    for (name, extra) in [("ana", "\n[status_markers]\nlimit = [\"LIMIT-VEKIL-123\"]\n"), ("yedek", ""), ("uc", "")] {
        std::fs::write(
            dir.join(format!("{name}.toml")),
            format!(
                "name = \"{name}\"\ntitle = \"{name} vekil\"\nprogram = \"powershell.exe\"\nargs = [\"-NoProfile\", \"-ExecutionPolicy\", \"Bypass\", \"-File\", \"{s}\"]\nmodel_arg = \"--model\"\n[helper]\nargs = [\"--task\"]\nprompt = \"{{brief}};{{result}}\"\nadd_dir_arg = \"--add-dir\"\n{extra}"
            ),
        )
        .unwrap();
    }
    // A plain stand-in agent that stays open as a cmd prompt (to type commands into).
    std::fs::write(dir.join("kabuk.toml"), "name = \"kabuk\"\ntitle = \"Kabuk vekil\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo kabuk-ok\"]\n").unwrap();
    dir
}

async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    features_on(&r);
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

fn agent_call(r: &Running, id: &str, params: Value) -> tokio::task::JoinHandle<Value> {
    let (port, token, id) = (r.port, r.token.clone(), id.to_string());
    tokio::task::spawn_blocking(move || {
        let mut resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": "agent:devir-test" }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap()).unwrap()
    })
}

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

async fn card(r: &Running, helper_id: &str) -> Value {
    let l = ok(r, "helper.list", json!({})).await;
    l["helpers"].as_array().unwrap().iter().find(|h| h["helper_id"] == helper_id).cloned().unwrap_or(Value::Null)
}

/// Polls the helper card until `pred` holds.
async fn wait_card(r: &Running, helper_id: &str, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let c = card(r, helper_id).await;
        if pred(&c) {
            return c;
        }
        assert!(Instant::now() < deadline, "helper {helper_id} never became {what}: {c}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn notices(r: &Running, kind: &str) -> Vec<Value> {
    ok(r, "notice.list", json!({ "kind": kind, "include_closed": true })).await["notices"].as_array().cloned().unwrap_or_default()
}

async fn wait_notices(r: &Running, kind: &str, n: usize) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let l = notices(r, kind).await;
        if l.len() >= n {
            return l;
        }
        assert!(Instant::now() < deadline, "never {n} {kind} records: {l:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn now_s() -> u64 {
    orkestra_core::now_ms() / 1000
}

/// A quota report of `program` from the user's status line (no account).
async fn report(r: &Running, program: &str, used: f64, resets_in_s: i64) -> Value {
    let resets = (now_s() as i64 + resets_in_s).max(0);
    report_at(r, program, used, resets).await
}

/// Same as [`report`] with a fixed reset time: a status line repeats the SAME reset epoch, while
/// `report` reads the clock on every call and moves it by 1 s when a call crosses a second.
async fn report_at(r: &Running, program: &str, used: f64, resets: i64) -> Value {
    ok(r, "usage.report", json!({ "program": program, "rate_limits": { "five_hour": { "used_percentage": used, "resets_at": resets } } })).await
}

fn brief(home: &Path, name: &str, text: &str) -> String {
    let p = home.join(format!("{name}.md"));
    std::fs::write(&p, text).unwrap();
    p.display().to_string()
}

async fn close_all(r: &Running) {
    for t in ok(r, "terminal.list", json!({})).await["terminals"].as_array().unwrap() {
        ok(r, "terminal.close", json!({ "terminal_id": t["id"], "confirm": true })).await;
    }
}

/// Karar 4 and 5a/5b: the threshold fires only on a report of a window whose reset time is in
/// the future and whose remaining share is at or below the setting (8 → 92 % used fires, 91.9 %
/// does not); no report, a passed reset time or a missing reset time fire nothing. At the
/// threshold with no backup the helper stops, new launches are refused with the reason and the
/// reset time; with a backup they are redirected; with the switch off they are refused again.
#[test]
fn threshold_fires_only_on_a_live_report_below_it() {
    with_home("esik", |home| async move {
        let r = start(&home).await;
        // No report at all: nothing is refused.
        let h = ok(&r, "helper.start", json!({ "name": "uzun", "brief": brief(&home, "uzun", "0\nsleep 60\n"), "program": "ana" })).await;
        let hid = h["helper"]["helper_id"].as_str().unwrap().to_string();
        assert_eq!(h["redirected"], Value::Null, "{h}");

        // Expected before running: 8.1 % left (91.9 used) is above the threshold 8 → no limit.
        assert_eq!(report(&r, "ana", 91.9, 3600).await["limit"], Value::Null);
        // A passed reset time does not count, however low.
        assert_eq!(report(&r, "ana", 99.0, -10).await["limit"], Value::Null);
        // No reset time: does not count.
        let v = ok(&r, "usage.report", json!({ "program": "ana", "rate_limits": { "five_hour": { "used_percentage": 99.0 } } })).await;
        assert_eq!(v["limit"], Value::Null, "{v}");
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(card(&r, &hid).await["state"], "running");
        assert_eq!(notices(&r, "threshold").await.len(), 0);

        // 92 % used = exactly 8 % left: at the threshold.
        let v = report(&r, "ana", 92.0, 3600).await;
        let limit = v["limit"].clone();
        assert_eq!((limit["window"].clone(), limit["remaining_percentage"].clone(), limit["threshold"].clone()), (json!("five_hour"), json!(8.0), json!(8)), "{v}");
        // No backup (empty chain): the helper stops.
        let c = wait_card(&r, &hid, "stopped", |c| c["state"] == "stopped").await;
        assert!(c["note"].as_str().unwrap().starts_with("threshold:"), "{c}");
        let failed = wait_notices(&r, "handover_failed", 1).await;
        assert_eq!(failed[0]["data"]["stopped"], true, "{failed:?}");
        let th = wait_notices(&r, "threshold", 1).await;
        assert_eq!(th[0]["program"], "ana");
        assert_eq!(th[0]["data"]["helpers"][0]["action"], "stopped", "{th:?}");
        // Han kararı (tur 2): the record names the reporter.
        assert_eq!((th[0]["data"]["reported_by"]["actor"].clone(), th[0]["data"]["reported_by"]["terminal_id"].clone()), (json!("user:cli"), Value::Null), "{th:?}");
        assert!(th[0]["body"].as_str().unwrap().contains("user:cli"), "{th:?}");

        // New helper and new agent of `ana`: refused with the reason and the reset time.
        let e = call(&r, "helper.start", json!({ "name": "yeni", "brief": brief(&home, "yeni", "0\n"), "program": "ana" }), "user:cli").await;
        assert_eq!(e["error"]["code"], "usage_limit", "{e}");
        let msg = e["error"]["message"].as_str().unwrap();
        assert!(msg.contains(limit["resets_at_local"].as_str().unwrap()), "reset time in the message: {msg}");
        assert!(msg.contains("handover.chain"), "says why there is no handover: {msg}");
        let e = call(&r, "agent.launch", json!({ "program": "ana" }), "user:cli").await;
        assert_eq!(e["error"]["code"], "usage_limit", "{e}");
        // Another program is not touched.
        ok(&r, "agent.launch", json!({ "program": "yedek" })).await;

        // With a backup target the start goes there and the answer says so.
        ok(&r, "settings.set", json!({ "key": "handover.chain", "value": "yedek" })).await;
        let h2 = ok(&r, "helper.start", json!({ "name": "yonlu", "brief": brief(&home, "yonlu", "0\nwrite TAMAM\n"), "program": "ana" })).await;
        assert_eq!((h2["redirected"]["from"].clone(), h2["redirected"]["to"].clone()), (json!("ana"), json!("yedek")), "{h2}");
        assert_eq!(h2["helper"]["program"], "yedek", "{h2}");
        let a2 = ok(&r, "agent.launch", json!({ "program": "ana" })).await;
        assert_eq!((a2["redirected"]["to"].clone(), a2["terminal"]["agent"].clone()), (json!("yedek"), json!("yedek")), "{a2}");

        // Switch off: no handover, refused again.
        ok(&r, "settings.set", json!({ "key": "handover.enabled", "value": false })).await;
        let e = call(&r, "helper.start", json!({ "name": "kapali", "brief": brief(&home, "kapali", "0\n"), "program": "ana" }), "user:cli").await;
        assert_eq!(e["error"]["code"], "usage_limit", "{e}");
        assert!(e["error"]["message"].as_str().unwrap().contains("handover.enabled"), "{e}");

        // A newer report above the threshold lifts it.
        assert_eq!(report(&r, "ana", 20.0, 3600).await["limit"], Value::Null);
        ok(&r, "helper.start", json!({ "name": "sonra", "brief": brief(&home, "sonra", "0\n"), "program": "ana" })).await;
        close_all(&r).await;
        r.stop().await;
    });
}

/// Karar 5c and 8: the user's own agent terminal is not closed at the threshold; its card
/// warns; one threshold event writes one record (the status line repeats the report).
#[test]
fn own_agent_stays_open_and_warns() {
    with_home("kendi", |home| async move {
        let r = start(&home).await;
        let a = ok(&r, "agent.launch", json!({ "program": "ana" })).await;
        let tid = a["terminal"]["id"].clone();
        let resets = now_s() as i64 + 1800;
        report_at(&r, "ana", 95.0, resets).await;
        let th = wait_notices(&r, "threshold", 1).await;
        assert_eq!(th[0]["data"]["agents_kept"][0]["terminal_id"], tid, "{th:?}");
        report_at(&r, "ana", 95.0, resets).await;
        report_at(&r, "ana", 96.0, resets).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(notices(&r, "threshold").await.len(), 1, "same window and reset time: one record");
        let tl = ok(&r, "terminal.list", json!({})).await;
        let t = tl["terminals"].as_array().unwrap().iter().find(|t| t["id"] == tid).cloned().unwrap();
        assert_eq!(t["running"], true, "{t}");
        assert_eq!(t["limit"]["source"], "status_line", "{t}");
        assert!(t["limit"]["message"].as_str().unwrap().contains("five_hour"), "{t}");
        // Closing the record does not lift the threshold; a new reset time is a new event.
        ok(&r, "notice.close", json!({ "notice_id": th[0]["notice_id"] })).await;
        assert_eq!(ok(&r, "notice.list", json!({})).await["open"], 0);
        report(&r, "ana", 95.0, 1900).await;
        wait_notices(&r, "threshold", 2).await;
        let closed = ok(&r, "notice.close", json!({ "all": true })).await;
        assert_eq!(closed["closed"], 1, "{closed}");
        let ev = ok(&r, "events.list", json!({ "kind": "notice.created", "limit": 10 })).await;
        assert_eq!(ev["events"].as_array().unwrap().len(), 2, "{ev}");
        close_all(&r).await;
        r.stop().await;
    });
}

fn git(dir: &Path, args: &[&str]) {
    let st = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(st.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&st.stderr));
}

/// Karar 6: at the threshold the helper is handed over: process tree closed, note written (task
/// file, elapsed time, terminal dump, result state, git status and diff --stat), the same task
/// opens on the target with the note's folder allowed and the note in the prompt, the cards
/// link both ways, the new helper takes the old one's place under agents.max_running (= 1).
/// No ping-pong: when the target falls too, the task does not go back; it stops. The handed
/// over card warns when the target's shared kit is not equal (karar 9).
#[test]
fn handover_moves_the_task_once() {
    with_home("devir", |home| async move {
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "bir\n").unwrap();
        git(&repo, &["add", "a.txt"]);
        git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "init"]);
        std::fs::write(repo.join("a.txt"), "bir\niki\n").unwrap();
        std::fs::write(repo.join("yeni.txt"), "x\n").unwrap();
        // Kit file: yedek lacks one item → its card warns after the handover.
        let src = home.join("kaynak.md");
        std::fs::write(&src, "kural\n").unwrap();
        std::fs::write(
            home.join("donanim.toml"),
            format!("[[item]]\nid = \"kural\"\nkind = \"rule\"\nsource = \"{}\"\ncompare = \"file\"\n[item.targets]\nyedek = \"{}\"\n", src.display().to_string().replace('\\', "/"), home.join("yok/AGENTS.md").display().to_string().replace('\\', "/")),
        )
        .unwrap();

        let r = start(&home).await;
        ok(&r, "settings.set", json!({ "key": "agents.max_running", "value": 1 })).await;
        ok(&r, "settings.set", json!({ "key": "handover.chain", "value": "yedek, ana" })).await;
        let b = brief(&home, "is", "0\nprint is-basladi\nsleep 60\n");
        let h = ok(&r, "helper.start", json!({ "name": "is", "brief": b, "program": "ana", "cwd": repo.display().to_string() })).await;
        let old = h["helper"]["helper_id"].as_str().unwrap().to_string();
        let deadline = Instant::now() + Duration::from_secs(15);
        while !ok(&r, "terminal.read", json!({ "terminal_id": h["helper"]["terminal_id"], "lines": 50 })).await["text"].as_str().unwrap().contains("is-basladi") {
            assert!(Instant::now() < deadline, "helper never printed");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        // Taşınan gözlem (a): a database trigger records every moment a card is handed_over
        // without its target; the handover must leave no such moment.
        r.core
            .store
            .with_conn(|c| {
                c.execute_batch(
                    "CREATE TABLE IF NOT EXISTS probe_targetless(helper_id TEXT);
                     CREATE TRIGGER IF NOT EXISTS probe_targetless_t AFTER UPDATE ON helpers
                     WHEN NEW.state = 'handed_over' AND NEW.handed_over_to IS NULL
                     BEGIN INSERT INTO probe_targetless VALUES (NEW.helper_id); END;",
                )
            })
            .unwrap();
        report(&r, "ana", 93.0, 3600).await;
        let oc = wait_card(&r, &old, "handed_over", |c| c["state"] == "handed_over" && !c["handed_over_to"].is_null() && !c["handover_note"].is_null()).await;
        let targetless: i64 = r.core.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM probe_targetless", [], |x| x.get(0))).unwrap();
        assert_eq!(targetless, 0, "a card was handed_over without its target");
        let new = oc["handed_over_to"]["helper_id"].as_str().unwrap().to_string();
        assert_eq!(oc["handed_over_to"]["name"], "is-d1", "{oc}");
        let nc = card(&r, &new).await;
        assert_eq!((nc["program"].clone(), nc["state"].clone(), nc["handed_over_from"]["name"].clone(), nc["target"].clone()), (json!("yedek"), json!("running"), json!("is"), json!("yedek")), "{nc}");
        assert_eq!(nc["brief"], oc["brief"]);
        assert_eq!(nc["cwd"], oc["cwd"]);
        assert_eq!(nc["kit"]["missing"], 1, "kit warning on the new card: {nc}");
        // The note: written before the new helper, in the old helper's folder.
        let note = oc["handover_note"].as_str().unwrap().to_string();
        let text = std::fs::read_to_string(&note).unwrap();
        for want in [oc["brief"].as_str().unwrap(), "is-basladi", "fake-args:", "git status --short", "a.txt", "yeni.txt", "1 file changed", "yok"] {
            assert!(text.contains(want), "note lacks {want:?}:\n{text}");
        }
        // The new helper got the note in its prompt and the note's folder as an extra folder.
        let tl = ok(&r, "terminal.list", json!({})).await;
        let nt = tl["terminals"].as_array().unwrap().iter().find(|t| t["id"] == nc["terminal_id"]).cloned().unwrap();
        let args: Vec<String> = nt["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect();
        let note_dir = Path::new(&note).parent().unwrap().display().to_string().replace('\\', "/");
        assert!(args.iter().any(|a| a.contains(&note)), "prompt carries the note: {args:?}");
        let i = args.iter().position(|a| a == "--add-dir").expect("--add-dir");
        assert!(args[i + 1..].iter().any(|a| a.eq_ignore_ascii_case(&note_dir)), "note folder allowed: {args:?}");
        // Exactly one agent runs (the limit 1 was not exceeded; the new one took the place).
        assert_eq!(ok(&r, "helper.list", json!({})).await["running"], 1);
        let hn = wait_notices(&r, "handover", 1).await;
        assert_eq!((hn[0]["data"]["from"].clone(), hn[0]["data"]["to"].clone()), (json!(old), json!(new)), "{hn:?}");

        // ana recovers, yedek falls: the task must not go back to ana.
        report(&r, "ana", 10.0, 3600).await;
        report(&r, "yedek", 97.0, 3600).await;
        let nc = wait_card(&r, &new, "stopped", |c| c["state"] == "stopped").await;
        assert!(nc["handed_over_to"].is_null(), "{nc}");
        let all = ok(&r, "helper.list", json!({})).await["helpers"].as_array().unwrap().len();
        assert_eq!(all, 2, "no third helper (no ping-pong)");
        let failed = wait_notices(&r, "handover_failed", 1).await;
        let skipped = failed[0]["data"]["skipped"].to_string();
        assert!(skipped.contains("already on ana"), "{skipped}");
        close_all(&r).await;
        r.stop().await;
    });
}

/// Trigger (b): the definition's limit text on the helper's screen hands it over, also when
/// the program exits right after printing it; a later report above the threshold lifts the
/// marker.
#[test]
fn limit_marker_triggers_the_handover() {
    with_home("isaret", |home| async move {
        let r = start(&home).await;
        ok(&r, "settings.set", json!({ "key": "handover.chain", "value": "yedek" })).await;
        // Han kararı (tur 2): the limit text is looked for only in the program's own helper
        // terminals. The user's own ana agent prints it (its arguments) and nothing happens.
        let own = ok(&r, "agent.launch", json!({ "program": "ana", "model": "LIMIT-VEKIL-123" })).await;
        let own_tid = own["terminal"]["id"].clone();
        let deadline = Instant::now() + Duration::from_secs(15);
        while !ok(&r, "terminal.read", json!({ "terminal_id": own_tid, "lines": 20 })).await["text"].as_str().unwrap().contains("LIMIT-VEKIL-123") {
            assert!(Instant::now() < deadline, "the own agent never printed the text");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
        let ev = ok(&r, "events.list", json!({ "kind": "usage.limit_marker", "limit": 5 })).await;
        assert_eq!(ev["events"].as_array().unwrap().len(), 0, "the user's own agent is not watched: {ev}");
        ok(&r, "terminal.close", json!({ "terminal_id": own_tid, "confirm": true })).await;
        // Control: a helper of ana that prints something else is not touched.
        let k = ok(&r, "helper.start", json!({ "name": "kontrol", "brief": brief(&home, "k", "0\nprint baska-yazi\nsleep 30\n"), "program": "ana" })).await;
        let kid = k["helper"]["helper_id"].as_str().unwrap().to_string();
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert_eq!(card(&r, &kid).await["state"], "running");
        // The limit text, then exit code 1 at once.
        let h = ok(&r, "helper.start", json!({ "name": "isaret", "brief": brief(&home, "i", "1\nprint LIMIT-VEKIL-123\n"), "program": "ana" })).await;
        let hid = h["helper"]["helper_id"].as_str().unwrap().to_string();
        let c = wait_card(&r, &hid, "handed_over", |c| c["state"] == "handed_over" && !c["handed_over_to"].is_null()).await;
        assert!(c["note"].as_str().unwrap().contains("LIMIT-VEKIL-123"), "{c}");
        // The marker counts for every ana helper: the control one is handed over too.
        // Taşınan gözlem (a): the first time the card shows handed_over, its target is there.
        let kc = wait_card(&r, &kid, "handed_over", |c| c["state"] == "handed_over").await;
        assert!(kc["handed_over_to"]["helper_id"].is_string(), "handed_over without its target: {kc}");
        let ev = ok(&r, "events.list", json!({ "kind": "usage.limit_marker", "limit": 5 })).await;
        assert_eq!(ev["events"].as_array().unwrap().len(), 1, "{ev}");
        // ana is refused-or-redirected while the marker stands; a report above lifts it.
        let s = ok(&r, "helper.start", json!({ "name": "sonra", "brief": brief(&home, "s", "0\n"), "program": "ana" })).await;
        assert_eq!(s["redirected"]["to"], "yedek", "{s}");
        report(&r, "ana", 30.0, 3600).await;
        let s = ok(&r, "helper.start", json!({ "name": "sonra2", "brief": brief(&home, "s2", "0\n"), "program": "ana" })).await;
        assert_eq!((s["redirected"].clone(), s["helper"]["program"].clone()), (Value::Null, json!("ana")), "{s}");
        close_all(&r).await;
        r.stop().await;
    });
}

/// Karar 7: manual handover is a registry command; a user needs confirm, an agent waits for
/// the approval (destructive rule) and a denial leaves the helper running.
#[test]
fn manual_handover_command() {
    with_home("elle", |home| async move {
        let r = start(&home).await;
        let h = ok(&r, "helper.start", json!({ "name": "elle", "brief": brief(&home, "e", "0\nsleep 60\n"), "program": "ana" })).await;
        let hid = h["helper"]["helper_id"].as_str().unwrap().to_string();
        let e = call(&r, "helper.handover", json!({ "helper_id": hid, "target": "yedek" }), "user:cli").await;
        assert_eq!(e["error"]["code"], "approval_required", "{e}");
        let e = call(&r, "helper.handover", json!({ "helper_id": hid, "target": "yok-program", "confirm": true }), "user:cli").await;
        assert_eq!(e["error"]["code"], "conflict", "unknown target: {e}");
        assert_eq!(card(&r, &hid).await["state"], "running", "a refused target changes nothing");
        // An agent: waits for approval; denied → nothing happens.
        let ac = agent_call(&r, "helper.handover", json!({ "helper_id": hid, "target": "yedek", "confirm": true }));
        let list = wait_approvals(&r, 1).await;
        assert_eq!(list[0]["command_id"], "helper.handover");
        ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": false })).await;
        assert_eq!(ac.await.unwrap()["error"]["code"], "denied");
        assert_eq!(card(&r, &hid).await["state"], "running");
        // Han kararı (tur 2, karar 7): handover.enabled governs only the automatic handover;
        // the manual one works with the switch off.
        ok(&r, "settings.set", json!({ "key": "handover.enabled", "value": false })).await;
        let v = ok(&r, "helper.handover", json!({ "helper_id": hid, "target": "uc", "reason": "elle deneme", "confirm": true })).await;
        assert_eq!((v["from"]["state"].clone(), v["helper"]["program"].clone()), (json!("handed_over"), json!("uc")), "{v}");
        assert!(std::fs::read_to_string(v["note"].as_str().unwrap()).unwrap().contains("elle deneme"));
        // The same task does not go back to a target it was on.
        let e = call(&r, "helper.handover", json!({ "helper_id": v["helper"]["helper_id"], "target": "ana", "confirm": true }), "user:cli").await;
        assert!(e["error"]["message"].as_str().unwrap().contains("already on ana"), "{e}");
        close_all(&r).await;
        r.stop().await;
    });
}

/// Item 12 (adım 2 carry-over): the card's live branch (process ended, `on_exit` not yet
/// recorded) follows the same end rule: exit 0 without the helper's own result file is
/// `done_no_result`, with it `done`. `on_exit` is held back by marking the core as stopping
/// (the event watcher then skips exits), so only the live branch decides.
#[test]
fn card_live_branch_uses_the_end_rule() {
    with_home("canli-dal", |home| async move {
        let r = start(&home).await;
        r.daemon.shutting_down.store(true, std::sync::atomic::Ordering::SeqCst);
        let a = ok(&r, "helper.start", json!({ "name": "yazmayan", "brief": brief(&home, "y", "0\n"), "program": "ana" })).await;
        let b = ok(&r, "helper.start", json!({ "name": "yazan", "brief": brief(&home, "z", "0\nwrite SONUC\n"), "program": "ana" })).await;
        let c = ok(&r, "helper.start", json!({ "name": "hatali", "brief": brief(&home, "h", "3\n"), "program": "ana" })).await;
        for (h, want) in [(&a, "done_no_result"), (&b, "done"), (&c, "error")] {
            let id = h["helper"]["helper_id"].as_str().unwrap();
            let got = wait_card(&r, id, want, |x| x["state"] != "running").await;
            assert_eq!(got["state"], want, "{got}");
            assert!(got["result_source"].is_null(), "on_exit did not run, the live branch decided: {got}");
        }
        r.daemon.shutting_down.store(false, std::sync::atomic::Ordering::SeqCst);
        close_all(&r).await;
        r.stop().await;
    });
}

/// Karar 12 and 13: a status line inside an agent terminal reports its context percent; the
/// core binds it to that terminal from the process tree (the card shows it). In `sorar`
/// usage.report does not wait for approval; another write from the same terminal does.
#[test]
fn context_report_binds_to_the_terminal_and_never_waits() {
    with_home("baglam", |home| async move {
        let r = start(&home).await;
        let a = ok(&r, "agent.launch", json!({ "program": "kabuk" })).await;
        let tid = a["terminal"]["id"].as_u64().unwrap();
        let t0 = ok(&r, "terminal.list", json!({})).await["terminals"][0].clone();
        assert_eq!((t0["context"]["readable"].clone(), t0["context"]["reason"].is_string()), (json!(false), true), "{t0}");
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "sorar" })).await;
        let body = json!({ "id": "usage.report", "params": { "context": { "used_percentage": 42.5 } }, "actor": "user:cli" });
        let body_file = home.join("body.json");
        std::fs::write(&body_file, body.to_string()).unwrap();
        let out = home.join("out.json");
        let line = format!(
            "C:\\Windows\\System32\\curl.exe -s -o \"{}\" -H \"Authorization: Bearer {}\" -H \"Content-Type: application/json\" --data-binary \"@{}\" http://127.0.0.1:{}/v1/invoke\r",
            out.display(), r.token, body_file.display(), r.port
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        while !ok(&r, "terminal.read", json!({ "terminal_id": tid, "lines": 20 })).await["text"].as_str().unwrap().contains("kabuk-ok") {
            assert!(Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        ok(&r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
        let deadline = Instant::now() + Duration::from_secs(20);
        let answer: Value = loop {
            if let Ok(t) = std::fs::read_to_string(&out) {
                if !t.trim().is_empty() {
                    break serde_json::from_str(&t).unwrap();
                }
            }
            assert!(Instant::now() < deadline, "the report never came back (it must not wait for approval)");
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!((answer["ok"].clone(), answer["result"]["context_terminal_id"].clone()), (json!(true), json!(tid)), "{answer}");
        assert_eq!(ok(&r, "approval.list", json!({})).await["approvals"].as_array().unwrap().len(), 0);
        let t = ok(&r, "terminal.list", json!({})).await["terminals"][0].clone();
        assert_eq!((t["context"]["readable"].clone(), t["context"]["used_percentage"].clone()), (json!(true), json!(42.5)), "{t}");
        // The other direction: a settings write from the same agent terminal waits.
        let body = json!({ "id": "settings.set", "params": { "key": "terminal.font_size", "value": 19 }, "actor": "user:cli" });
        std::fs::write(&body_file, body.to_string()).unwrap();
        let _ = std::fs::remove_file(&out);
        ok(&r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
        let list = wait_approvals(&r, 1).await;
        assert_eq!((list[0]["command_id"].clone(), list[0]["actor"].clone()), (json!("settings.set"), json!(format!("agent:{tid}"))), "{list:?}");
        ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": false })).await;
        // A user call without a terminal: no card gets the context.
        let v = ok(&r, "usage.report", json!({ "context": { "used_percentage": 10 } })).await;
        assert_eq!(v["context_terminal_id"], Value::Null, "{v}");
        let e = call(&r, "usage.report", json!({ "context": { "used_percentage": 140 } }), "user:cli").await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "program" })).await;
        close_all(&r).await;
        r.stop().await;
    });
}

/// Runs `usage.report` (or another command) with curl inside terminal `tid`, so the core finds
/// the caller in that terminal's process tree. Returns the whole answer.
async fn curl_in(r: &Running, home: &Path, tid: &Value, tag: &str, id: &str, params: Value) -> Value {
    let body_file = home.join(format!("body-{tag}.json"));
    std::fs::write(&body_file, json!({ "id": id, "params": params, "actor": "user:cli" }).to_string()).unwrap();
    let out = home.join(format!("out-{tag}.json"));
    let line = format!(
        "C:\\Windows\\System32\\curl.exe -s -o \"{}\" -H \"Authorization: Bearer {}\" -H \"Content-Type: application/json\" --data-binary \"@{}\" http://127.0.0.1:{}/v1/invoke\r",
        out.display(), r.token, body_file.display(), r.port
    );
    ok(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(t) = std::fs::read_to_string(&out) {
            if !t.trim().is_empty() {
                return serde_json::from_str(&t).unwrap();
            }
        }
        assert!(Instant::now() < deadline, "curl in terminal {tid} never answered ({tag})");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_text(r: &Running, tid: &Value, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ok(r, "terminal.read", json!({ "terminal_id": tid, "lines": 30 })).await["text"].as_str().unwrap().contains(text) {
        assert!(Instant::now() < deadline, "terminal {tid} never showed {text:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Han kararı (tur 2, karar 2): a quota report is taken from the user, or from the agent
/// terminal that runs the reported program. A plain terminal an agent opened or wrote into, an
/// agent terminal of another program and an agent the core finds in no terminal are refused
/// with `report_source`; the helpers keep running and no threshold record is written. The
/// threshold record names the reporting terminal.
#[test]
fn quota_report_only_from_the_user_or_the_programs_own_agent() {
    with_home("kaynak", |home| async move {
        let r = start(&home).await;
        let h = ok(&r, "helper.start", json!({ "name": "calisan", "brief": brief(&home, "c", "0\nsleep 60\n"), "program": "ana" })).await;
        let hid = h["helper"]["helper_id"].as_str().unwrap().to_string();
        let low = json!({ "program": "ana", "rate_limits": { "five_hour": { "used_percentage": 99.0, "resets_at": now_s() + 3600 } } });

        // 1. A plain terminal an agent opened.
        let opened = agent_call(&r, "terminal.open", json!({ "shell": "cmd", "title": "ajanin-actigi" })).await.unwrap();
        assert_eq!(opened["ok"], true, "{opened}");
        let t1 = opened["result"]["terminal"]["id"].clone();
        wait_text(&r, &t1, ">").await;
        let a = curl_in(&r, &home, &t1, "acilan", "usage.report", low.clone()).await;
        assert_eq!(a["error"]["code"], "report_source", "{a}");
        assert!(a["error"]["message"].as_str().unwrap().contains(&t1.to_string()), "names the terminal: {a}");

        // 2. A plain terminal the user opened and an agent wrote into.
        let t2 = ok(&r, "terminal.open", json!({ "shell": "cmd", "title": "kullanicinin" })).await["terminal"]["id"].clone();
        wait_text(&r, &t2, ">").await;
        let w = agent_call(&r, "terminal.write", json!({ "terminal_id": t2, "data": "echo ajan-yazdi\r" })).await.unwrap();
        assert_eq!(w["ok"], true, "{w}");
        wait_text(&r, &t2, "ajan-yazdi").await;
        let b = curl_in(&r, &home, &t2, "yazilan", "usage.report", low.clone()).await;
        assert_eq!(b["error"]["code"], "report_source", "{b}");

        // 3. An agent the core finds in no terminal.
        let c = call(&r, "usage.report", low.clone(), "agent:sahte-ajan").await;
        assert_eq!(c["error"]["code"], "report_source", "{c}");

        // 4. The agent terminal of another program (kabuk) reporting for ana.
        let k = ok(&r, "agent.launch", json!({ "program": "kabuk" })).await["terminal"]["id"].clone();
        wait_text(&r, &k, "kabuk-ok").await;
        let d = curl_in(&r, &home, &k, "baska", "usage.report", low.clone()).await;
        assert_eq!(d["error"]["code"], "report_source", "{d}");
        assert!(d["error"]["message"].as_str().unwrap().contains("kabuk"), "{d}");

        // None of the four touched ana.
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(card(&r, &hid).await["state"], "running");
        assert_eq!(notices(&r, "threshold").await.len(), 0);
        assert_eq!(ok(&r, "usage.read", json!({ "program": "ana" })).await["readable"], false, "no ana report was stored");

        // 5. The program's own agent terminal reporting for itself: taken (no approval in
        // denetimli), and the threshold record names the terminal.
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "sorar" })).await;
        let own = json!({ "rate_limits": { "five_hour": { "used_percentage": 97.0, "resets_at": now_s() + 3600 } } });
        let e = curl_in(&r, &home, &k, "kendi", "usage.report", own).await;
        assert_eq!((e["ok"].clone(), e["result"]["program"].clone()), (json!(true), json!("kabuk")), "{e}");
        assert!(e["result"]["limit"].is_object(), "{e}");
        let th = wait_notices(&r, "threshold", 1).await;
        assert_eq!((th[0]["program"].clone(), th[0]["data"]["reported_by"]["terminal_id"].clone()), (json!("kabuk"), k.clone()), "{th:?}");
        assert!(th[0]["body"].as_str().unwrap().contains(&k.to_string()), "{th:?}");

        // 6. The user: taken; ana's helper stops (empty chain).
        ok(&r, "usage.report", low).await;
        wait_card(&r, &hid, "stopped", |c| c["state"] == "stopped").await;
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "program" })).await;
        close_all(&r).await;
        r.stop().await;
    });
}

/// Han kararı (tur 2, karar 6): usage.limit_clear lifts the limit state by hand (a user call
/// passes without a question, an agent call waits for the approval); a new report below the
/// threshold sets it again; a limit text lapses when the reset time of the window running at
/// that moment passes.
#[test]
fn limit_state_lifts_by_hand_and_by_reset_time() {
    with_home("kaldir", |home| async move {
        let r = start(&home).await;
        let start_ana = |name: &'static str| {
            let b = brief(&home, name, "0\n");
            let r = &r;
            async move { call(r, "helper.start", json!({ "name": name, "brief": b, "program": "ana" }), "user:cli").await }
        };
        report(&r, "ana", 95.0, 3600).await;
        assert_eq!(start_ana("bir").await["error"]["code"], "usage_limit");
        // An agent: waits; denied → the state stays.
        let ac = agent_call(&r, "usage.limit_clear", json!({ "program": "ana" }));
        let list = wait_approvals(&r, 1).await;
        assert_eq!(list[0]["command_id"], "usage.limit_clear");
        ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": false })).await;
        assert_eq!(ac.await.unwrap()["error"]["code"], "denied");
        assert_eq!(start_ana("iki").await["error"]["code"], "usage_limit");
        // The user: no confirm needed.
        let v = ok(&r, "usage.limit_clear", json!({ "program": "ana" })).await;
        assert_eq!((v["cleared"]["report"].clone(), v["before"].is_object(), v["limit"].clone()), (json!(true), true, Value::Null), "{v}");
        assert_eq!(start_ana("uc").await["ok"], true);
        // A new report below sets it again.
        assert!(report(&r, "ana", 96.0, 3600).await["limit"].is_object());
        assert_eq!(start_ana("dort").await["error"]["code"], "usage_limit");

        // A limit text with a running window that resets in 12 s.
        ok(&r, "usage.limit_clear", json!({ "program": "ana" })).await;
        let resets = now_s() + 12;
        ok(&r, "usage.report", json!({ "program": "ana", "rate_limits": { "five_hour": { "used_percentage": 30.0, "resets_at": resets } } })).await;
        ok(&r, "helper.start", json!({ "name": "isaret", "brief": brief(&home, "i", "1\nprint LIMIT-VEKIL-123\n"), "program": "ana" })).await;
        let deadline = Instant::now() + Duration::from_secs(10);
        while ok(&r, "events.list", json!({ "kind": "usage.limit_marker", "limit": 5 })).await["events"].as_array().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "the marker never fired");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let e = start_ana("bes").await;
        assert!(now_s() < resets, "the check ran before the reset time");
        assert_eq!(e["error"]["code"], "usage_limit", "{e}");
        while now_s() <= resets {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        assert_eq!(start_ana("alti").await["ok"], true, "the marker lapsed with the window's reset time");

        // A marker with no later reset time stays until it is lifted by hand.
        ok(&r, "helper.start", json!({ "name": "isaret2", "brief": brief(&home, "i2", "1\nprint LIMIT-VEKIL-123\n"), "program": "ana" })).await;
        let deadline = Instant::now() + Duration::from_secs(10);
        while ok(&r, "events.list", json!({ "kind": "usage.limit_marker", "limit": 5 })).await["events"].as_array().unwrap().len() < 2 {
            assert!(Instant::now() < deadline, "the second marker never fired");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(start_ana("yedi").await["error"]["code"], "usage_limit");
        let v = ok(&r, "usage.limit_clear", json!({ "program": "ana" })).await;
        assert_eq!(v["cleared"]["marker"], true, "{v}");
        assert_eq!(start_ana("sekiz").await["ok"], true);
        close_all(&r).await;
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// Shared kit (karar 9, 10)
// ---------------------------------------------------------------------------------------------

fn fwd(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// Everything under `dir` as (relative path, bytes) — to prove kit.status writes nothing.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>, Option<std::time::SystemTime>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            let m = std::fs::symlink_metadata(&p).unwrap();
            if m.is_dir() && !m.file_type().is_symlink() {
                stack.push(p);
            } else if m.is_file() {
                out.push((fwd(&p), std::fs::read(&p).unwrap(), m.modified().ok()));
            } else {
                out.push((fwd(&p), vec![], m.modified().ok()));
            }
        }
    }
    out.sort();
    out
}

fn mklink_j(link: &Path, to: &Path) {
    let st = std::process::Command::new("cmd.exe").args(["/d", "/c", "mklink", "/J"]).arg(link).arg(to).output().unwrap();
    assert!(st.status.success(), "mklink: {}", String::from_utf8_lossy(&st.stderr));
}

/// Builds a source package and two program homes: `alfa` equal to the source, `beta` with a
/// different file, a missing file, a different tree, a non-link and a missing line.
fn kit_fixture(home: &Path) -> (PathBuf, PathBuf) {
    let pk = home.join("paket");
    let (a, b) = (home.join("ev-alfa"), home.join("ev-beta"));
    for d in [&pk, &a, &b] {
        std::fs::create_dir_all(d.join("skills/bir")).unwrap();
        std::fs::create_dir_all(d.join("skills/iki")).unwrap();
    }
    std::fs::write(pk.join("AGENTS.md"), "ortak kural\n").unwrap();
    std::fs::write(pk.join("RECIPES.md"), "reçete\n").unwrap();
    std::fs::write(pk.join("skills/bir/SKILL.md"), "bir\n").unwrap();
    std::fs::write(pk.join("skills/iki/SKILL.md"), "iki\n").unwrap();
    std::fs::create_dir_all(pk.join("hooks")).unwrap();
    std::fs::write(pk.join("hooks/kanca.mjs"), "kanca\n").unwrap();
    std::fs::write(pk.join("settings.json"), r#"{"hooks":{"Stop":[{"command":"paket-kanca"}]},"statusLine":{"command":"durum"},"env":{"PAKET":"1"}}"#).unwrap();
    // alfa: equal.
    std::fs::write(a.join("AGENTS.md"), "ortak kural\n").unwrap();
    std::fs::write(a.join("RECIPES.md"), "reçete\n").unwrap();
    std::fs::write(a.join("skills/bir/SKILL.md"), "bir\n").unwrap();
    std::fs::write(a.join("skills/iki/SKILL.md"), "iki\n").unwrap();
    // A credential file inside the tree: never listed or read (and skipped by the comparison).
    std::fs::write(a.join("skills/.credentials.json"), "GIZLI-DEGER\n").unwrap();
    // A file outside the include patterns: never read, so alfa stays "same".
    std::fs::write(a.join("skills/config.json"), "KISISEL-ALFA\n").unwrap();
    std::fs::write(a.join("settings.json"), r#"{"kisisel":"ALFA-KISISEL","statusLine":{"command":"durum"},"hooks":{"Stop":[{"command":"paket-kanca"}]}}"#).unwrap();
    mklink_j(&a.join("hooks"), &pk.join("hooks"));
    std::fs::write(a.join("CLAUDE.md"), "# ince bağ\n@~/.agents/AGENTS.md\n").unwrap();
    // beta: different.
    std::fs::write(b.join("AGENTS.md"), "eski kural\n").unwrap();
    std::fs::write(b.join("skills/bir/SKILL.md"), "bir ESKI\n").unwrap();
    std::fs::create_dir_all(b.join("hooks")).unwrap();
    std::fs::write(b.join("hooks/kanca.mjs"), "kopya\n").unwrap();
    std::fs::write(b.join("CLAUDE.md"), "# satır yok\n").unwrap();
    std::fs::write(b.join("auth.json"), "GIZLI-KIMLIK\n").unwrap();
    // Outside the include patterns: sync, backup and restore leave it where it is.
    std::fs::write(b.join("skills/bir/config.json"), "KISISEL-BETA\n").unwrap();
    std::fs::write(b.join("settings.json"), r#"{"kisisel":"BETA-KISISEL-DEGER","hooks":{"Stop":[{"command":"ESKI-KANCA-DEGERI"}]}}"#).unwrap();
    let kit = format!(
        r#"[vars]
paket = "{pk}"
alfa = "{a}"
beta = "{b}"

[[item]]
id = "kural"
kind = "rule"
source = "{{paket}}/AGENTS.md"
compare = "file"
[item.targets]
alfa = "{{alfa}}/AGENTS.md"
beta = "{{beta}}/AGENTS.md"

[[item]]
id = "recete"
kind = "recipe"
source = "{{paket}}/RECIPES.md"
compare = "file"
[item.targets]
alfa = "{{alfa}}/RECIPES.md"
beta = "{{beta}}/RECIPES.md"

[[item]]
id = "beceriler"
kind = "skill"
source = "{{paket}}/skills"
compare = "tree"
include = ["*.md"]
[item.targets]
alfa = "{{alfa}}/skills"
beta = "{{beta}}/skills"

[[item]]
id = "kancalar"
kind = "hook"
source = "{{paket}}/hooks"
compare = "link"
[item.targets]
alfa = "{{alfa}}/hooks"
beta = "{{beta}}/hooks"

[[item]]
id = "ince-bag"
kind = "rule"
source = "{{paket}}/AGENTS.md"
compare = "line"
line = "@~/.agents/AGENTS.md"
[item.targets]
alfa = "{{alfa}}/CLAUDE.md"
beta = "{{beta}}/CLAUDE.md"

[[item]]
id = "hafiza"
kind = "memory"
source = "{{paket}}/memory"
compare = "tree"
include = ["*.md"]
[item.targets]
alfa = "{{alfa}}/memory"

[[item]]
id = "eksik-desen"
kind = "skill"
source = "{{paket}}/skills"
compare = "tree"
[item.targets]
alfa = "{{alfa}}/skills"

[[item]]
id = "ayarlar"
kind = "hook"
source = "{{paket}}/settings.json"
compare = "json_keys"
keys = ["/hooks", "/statusLine"]
[item.targets]
alfa = "{{alfa}}/settings.json"
beta = "{{beta}}/settings.json"

[[item]]
id = "kimlik"
kind = "tool_link"
source = "{{paket}}/AGENTS.md"
compare = "file"
[item.targets]
beta = "{{beta}}/auth.json"
"#,
        pk = fwd(&pk),
        a = fwd(&a),
        b = fwd(&b)
    );
    std::fs::write(home.join("donanim.toml"), kit).unwrap();
    (a, b)
}

fn item_state(st: &Value, program: &str, id: &str) -> String {
    st["programs"][program]["items"].as_array().unwrap().iter().find(|i| i["id"] == id).map(|i| i["state"].as_str().unwrap().to_string()).unwrap_or_default()
}

/// Karar 9: the status per program and item (same, different, missing, source missing) from
/// the data file; the command writes nothing and never reads or lists a credential file.
#[test]
fn kit_status_reads_only() {
    with_home("kit-durum", |home| async move {
        let r = start(&home).await;
        // No kit file: readable false and why.
        let st = ok(&r, "kit.status", json!({})).await;
        assert_eq!((st["exists"].clone(), st["readable"].clone()), (json!(false), json!(false)), "{st}");
        let (a, b) = kit_fixture(&home);
        let before = (snapshot(&a), snapshot(&b), snapshot(&home.join("paket")));
        let st = ok(&r, "kit.status", json!({})).await;
        let after = (snapshot(&a), snapshot(&b), snapshot(&home.join("paket")));
        assert!(before == after, "kit.status changed a file");
        assert_eq!(st["programs"]["alfa"]["state"], "different", "alfa has a source-missing item: {st}");
        for (id, want) in [("kural", "same"), ("recete", "same"), ("beceriler", "same"), ("kancalar", "same"), ("ince-bag", "same"), ("hafiza", "source_missing"), ("ayarlar", "same"), ("eksik-desen", "incomplete")] {
            assert_eq!(item_state(&st, "alfa", id), want, "alfa {id}: {st}");
        }
        for (id, want) in [("kural", "different"), ("recete", "missing"), ("beceriler", "different"), ("kancalar", "different"), ("ince-bag", "different"), ("kimlik", "refused"), ("ayarlar", "different")] {
            assert_eq!(item_state(&st, "beta", id), want, "beta {id}: {st}");
        }
        let text = st.to_string();
        assert!(!text.contains("GIZLI") && !text.contains(".credentials"), "a credential was read or listed: {text}");
        // Han kararları (tur 2): a file outside the include patterns is not listed; a tree
        // without patterns says why; json_keys names the paths, never the values.
        assert!(!text.contains("config.json") && !text.contains("KISISEL"), "a file outside include was read: {text}");
        let eksik = st["programs"]["alfa"]["items"].as_array().unwrap().iter().find(|i| i["id"] == "eksik-desen").unwrap().clone();
        assert!(eksik["detail"].as_str().unwrap().contains("include"), "{eksik}");
        assert_eq!(st["programs"]["alfa"]["incomplete"], 1, "{st}");
        let ayar = st["programs"]["beta"]["items"].as_array().unwrap().iter().find(|i| i["id"] == "ayarlar").unwrap().clone();
        assert_eq!(ayar["detail"]["first"], json!(["/hooks", "/statusLine"]), "{ayar}");
        assert!(!text.contains("ESKI-KANCA") && !text.contains("paket-kanca"), "a JSON value was written out: {text}");
        let only = ok(&r, "kit.status", json!({ "program": "beta" })).await;
        assert_eq!(only["programs"].as_object().unwrap().len(), 1);
        r.stop().await;
    });
}

/// Karar 10 and AC-014: sync backs the targets up first and returns the path; afterwards the
/// program is "same" (except the refused credential item); restore brings the old content
/// back (and removes what did not exist); an agent's call waits for approval even in `tam`;
/// an installer command, when defined, runs instead of the copy.
#[test]
fn kit_sync_backs_up_and_restores() {
    with_home("kit-esitle", |home| async move {
        let r = start(&home).await;
        let (_a, b) = kit_fixture(&home);
        // Agent in "tam": still waits; denied → nothing written.
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "tam" })).await;
        let ac = agent_call(&r, "kit.sync", json!({ "program": "beta", "confirm": true }));
        let list = wait_approvals(&r, 1).await;
        assert_eq!(list[0]["command_id"], "kit.sync");
        ok(&r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": false })).await;
        assert_eq!(ac.await.unwrap()["error"]["code"], "denied");
        assert_eq!(std::fs::read_to_string(b.join("AGENTS.md")).unwrap(), "eski kural\n");
        ok(&r, "settings.set", json!({ "key": "permissions.mode", "value": "program" })).await;
        // User without confirm: refused.
        assert_eq!(call(&r, "kit.sync", json!({ "program": "beta" }), "user:cli").await["error"]["code"], "approval_required");

        let s = ok(&r, "kit.sync", json!({ "program": "beta", "confirm": true })).await;
        let backup = s["backup"].as_str().unwrap().to_string();
        assert!(Path::new(&backup).join("manifest.json").is_file(), "{s}");
        assert!(backup.contains("kit-backups"), "{backup}");
        for id in ["kural", "recete", "beceriler", "kancalar", "ince-bag", "ayarlar"] {
            assert_eq!(s["status"]["items"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap()["state"], "same", "{id}: {s}");
        }
        // Outside the include patterns: untouched by the sync, and not in the backup.
        assert_eq!(std::fs::read_to_string(b.join("skills/bir/config.json")).unwrap(), "KISISEL-BETA\n");
        for (path, bytes, _) in snapshot(Path::new(&backup)) {
            let t = String::from_utf8_lossy(&bytes);
            assert!(!t.contains("KISISEL-BETA") && !t.contains("BETA-KISISEL"), "{path} holds a file or key outside the item");
        }
        // json_keys: only the listed keys were written; the rest of the file stays.
        let set: Value = serde_json::from_str(&std::fs::read_to_string(b.join("settings.json")).unwrap()).unwrap();
        assert_eq!((set["kisisel"].clone(), set["env"].clone(), set["statusLine"]["command"].clone()), (json!("BETA-KISISEL-DEGER"), Value::Null, json!("durum")), "{set}");
        assert_eq!(item_state(&ok(&r, "kit.status", json!({})).await, "beta", "kimlik"), "refused");
        assert_eq!(std::fs::read_to_string(b.join("auth.json")).unwrap(), "GIZLI-KIMLIK\n", "the credential file is untouched");
        assert!(!s.to_string().contains("GIZLI"), "{s}");

        let st = ok(&r, "kit.status", json!({})).await;
        assert_eq!(st["backups"].as_array().unwrap().len(), 1, "{st}");
        let rs = ok(&r, "kit.restore", json!({ "backup": st["backups"][0]["name"], "confirm": true })).await;
        assert!(rs["items"].as_array().unwrap().iter().all(|i| i["error"].is_null()), "{rs}");
        assert_eq!(std::fs::read_to_string(b.join("AGENTS.md")).unwrap(), "eski kural\n");
        assert_eq!(std::fs::read_to_string(b.join("skills/bir/SKILL.md")).unwrap(), "bir ESKI\n");
        assert_eq!(std::fs::read_to_string(b.join("hooks/kanca.mjs")).unwrap(), "kopya\n");
        assert!(!b.join("RECIPES.md").exists(), "a target missing before the sync is removed again");
        assert_eq!(std::fs::read_to_string(b.join("CLAUDE.md")).unwrap(), "# satır yok\n");
        assert_eq!(std::fs::read_to_string(b.join("skills/bir/config.json")).unwrap(), "KISISEL-BETA\n", "restore leaves files outside include");
        let set: Value = serde_json::from_str(&std::fs::read_to_string(b.join("settings.json")).unwrap()).unwrap();
        assert_eq!(set, json!({ "kisisel": "BETA-KISISEL-DEGER", "hooks": { "Stop": [{ "command": "ESKI-KANCA-DEGERI" }] } }), "only the keys went back");
        let st = ok(&r, "kit.status", json!({ "program": "beta" })).await;
        assert_eq!(item_state(&st, "beta", "kural"), "different");
        // A backup outside kit-backups is refused.
        let e = call(&r, "kit.restore", json!({ "backup": fwd(&home), "confirm": true }), "user:cli").await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");

        // Han kararı (tur 2, karar 4): one installer for every program. A {program} argument
        // makes the file invalid.
        let kit = std::fs::read_to_string(home.join("donanim.toml")).unwrap();
        let mark = home.join("kurucu.txt");
        std::fs::write(
            home.join("donanim.toml"),
            format!("[install]\nprogram = \"cmd.exe\"\nargs = [\"/d\", \"/c\", \"echo kur {{program}}> {}\"]\ntimeout_s = 30\n\n{kit}", fwd(&mark)),
        )
        .unwrap();
        let st = ok(&r, "kit.status", json!({})).await;
        assert!(st["readable"] == false && st["reason"].as_str().unwrap().contains("{program}"), "{st}");
        assert_eq!(call(&r, "kit.sync", json!({ "program": "beta", "confirm": true }), "user:cli").await["error"]["code"], "not_found");
        assert!(!mark.exists());
        std::fs::write(
            home.join("donanim.toml"),
            format!("[install]\nprogram = \"cmd.exe\"\nargs = [\"/d\", \"/c\", \"echo kur> {}\"]\ntimeout_s = 30\n\n{kit}", fwd(&mark)),
        )
        .unwrap();
        // Asked for beta: every program is backed up, the installer runs once, the answer says
        // it synced every program.
        let s = ok(&r, "kit.sync", json!({ "program": "beta", "confirm": true })).await;
        assert_eq!(s["installer"]["ok"], true, "{s}");
        assert_eq!(std::fs::read_to_string(&mark).unwrap().trim(), "kur");
        assert_eq!(s["programs"], json!(["alfa", "beta"]), "{s}");
        let note = s["installer_note"].as_str().unwrap();
        assert!(note.contains("beta") && note.contains("alfa, beta"), "{note}");
        let progs: std::collections::BTreeSet<String> = s["backed_up"].as_array().unwrap().iter().map(|e| e["program"].as_str().unwrap().to_string()).collect();
        assert_eq!(progs.len(), 2, "every program's targets are backed up: {s}");
        assert_eq!(std::fs::read_to_string(b.join("AGENTS.md")).unwrap(), "eski kural\n", "no copy when an installer runs");
        // Without a program: the same single run.
        std::fs::remove_file(&mark).unwrap();
        let s = ok(&r, "kit.sync", json!({ "confirm": true })).await;
        assert_eq!((s["installer"]["ok"].clone(), s["program"].clone()), (json!(true), Value::Null), "{s}");
        assert!(mark.exists());
        // The backup of every program goes back in one restore.
        let rs = ok(&r, "kit.restore", json!({ "backup": s["backup"], "confirm": true })).await;
        assert!(rs["items"].as_array().unwrap().iter().all(|i| i["error"].is_null()), "{rs}");
        assert_eq!(rs["programs"], json!(["alfa", "beta"]), "{rs}");
        r.stop().await;
    });
}

/// Karar 9: an agent opened in a program whose kit is not equal shows the warning on its card;
/// one open kit_drift record per program.
#[test]
fn kit_warning_on_launch() {
    with_home("kit-uyari", |home| async move {
        kit_fixture(&home);
        let kit = std::fs::read_to_string(home.join("donanim.toml")).unwrap();
        std::fs::write(home.join("donanim.toml"), kit.replace("beta = \"{beta}/AGENTS.md\"", "beta = \"{beta}/AGENTS.md\"\nkabuk = \"{beta}/AGENTS.md\"")).unwrap();
        let r = start(&home).await;
        let a = ok(&r, "agent.launch", json!({ "program": "kabuk" })).await;
        assert_eq!(a["kit"]["different"], 1, "{a}");
        let t = ok(&r, "terminal.list", json!({})).await["terminals"][0].clone();
        assert!(t["kit"]["message"].as_str().unwrap().contains("kabuk"), "{t}");
        ok(&r, "agent.launch", json!({ "program": "kabuk" })).await;
        assert_eq!(notices(&r, "kit_drift").await.len(), 1, "one open record per program");
        // A program the kit does not list: no warning.
        let y = ok(&r, "agent.launch", json!({ "program": "yedek" })).await;
        assert_eq!(y["kit"], Value::Null, "{y}");
        close_all(&r).await;
        r.stop().await;
    });
}

/// Adım 4, karar 12a, 12b, 12d: a placeholder the installer opens does not make a false
/// difference; a status-only item is never written or backed up; the card warning counts
/// incomplete items apart from real differences.
#[test]
fn kit_placeholder_status_only_and_incomplete_count() {
    with_home("kit-acilim", |home| async move {
        let pk = home.join("paket4");
        let ev = home.join("ev4");
        for d in [&pk, &ev] {
            std::fs::create_dir_all(d.join("skills/mail")).unwrap();
        }
        let user = std::env::var("USERPROFILE").unwrap();
        // The package keeps the placeholder; the live copy has it opened with backslashes.
        std::fs::write(pk.join("skills/mail/SKILL.md"), "yol: {{USERPROFILE}}/x\n").unwrap();
        std::fs::write(ev.join("skills/mail/SKILL.md"), format!("yol: {}/x\n", user.replace('/', "\\"))).unwrap();
        std::fs::write(pk.join("RECIPES.md"), "paket reçete\n").unwrap();
        std::fs::write(ev.join("RECIPES.md"), "canlı reçete daha yeni\n").unwrap();
        let p = fwd(&pk);
        let e = fwd(&ev);
        let toml = format!(
            "[[item]]\nid = \"beceriler\"\nkind = \"skill\"\nsource = \"{p}/skills\"\ncompare = \"tree\"\ninclude = [\"*.md\"]\nexpand = [{{ placeholder = \"{{{{USERPROFILE}}}}\", values = [\"{{home}}\", \"{{home_win}}\"] }}]\ntargets = {{ kabuk = \"{e}/skills\" }}\n\n\
             [[item]]\nid = \"acilimsiz\"\nkind = \"skill\"\nsource = \"{p}/skills\"\ncompare = \"tree\"\ninclude = [\"*.md\"]\nstatus_only = true\ntargets = {{ kabuk = \"{e}/skills\" }}\n\n\
             [[item]]\nid = \"receteler\"\nkind = \"recipe\"\nsource = \"{p}/RECIPES.md\"\ncompare = \"file\"\nstatus_only = true\ntargets = {{ kabuk = \"{e}/RECIPES.md\" }}\n\n\
             [[item]]\nid = \"desensiz\"\nkind = \"skill\"\nsource = \"{p}/skills\"\ncompare = \"tree\"\ntargets = {{ kabuk = \"{e}/skills\" }}\n"
        );
        std::fs::write(home.join("donanim.toml"), toml).unwrap();
        let r = start(&home).await;
        let st = ok(&r, "kit.status", json!({ "program": "kabuk" })).await;
        // Expected before running: opened placeholder = same; the same tree without expand =
        // different (the control; status only so the sync below does not write it raw); the
        // recipe book differs; the item without include = incomplete.
        assert_eq!(item_state(&st, "kabuk", "beceriler"), "same", "{st}");
        assert_eq!(item_state(&st, "kabuk", "acilimsiz"), "different", "{st}");
        assert_eq!(item_state(&st, "kabuk", "receteler"), "different", "{st}");
        assert_eq!(item_state(&st, "kabuk", "desensiz"), "incomplete", "{st}");
        // 12d + adım 5a (§13.8): the two unequal items are status only, so the card warning
        // counts 0 unequal items (and does not say "0 ... aynı değil") and, apart, 1 incomplete item.
        let a = ok(&r, "agent.launch", json!({ "program": "kabuk" })).await;
        assert_eq!((a["kit"]["unequal"].clone(), a["kit"]["incomplete"].clone()), (json!(0), json!(1)), "{a}");
        assert_eq!(a["kit"]["status_only_left_out"], json!(2), "{a}");
        let msg = a["kit"]["message"].as_str().unwrap();
        assert!(!msg.contains("aynı değil") && msg.contains("1 kalemin tanımı eksik"), "{msg}");
        // 12b: sync leaves the status-only item alone (not written, not backed up).
        let s = ok(&r, "kit.sync", json!({ "program": "kabuk", "confirm": true })).await;
        let rec = s["items"].as_array().unwrap().iter().find(|i| i["id"] == "receteler").unwrap().clone();
        assert!(rec["done"].as_str().unwrap().starts_with("status only"), "{s}");
        assert_eq!(std::fs::read_to_string(ev.join("RECIPES.md")).unwrap(), "canlı reçete daha yeni\n");
        assert!(!s["backed_up"].as_array().unwrap().iter().any(|b| b["id"] == "receteler"), "{s}");
        // 12a: the synced copy is opened (first form, forward slashes), not the raw placeholder.
        let synced = std::fs::read_to_string(ev.join("skills/mail/SKILL.md")).unwrap();
        assert_eq!(synced, format!("yol: {}/x\n", user.replace('\\', "/")));
        let st = ok(&r, "kit.status", json!({ "program": "kabuk" })).await;
        assert_eq!(item_state(&st, "kabuk", "beceriler"), "same", "{st}");
        close_all(&r).await;
        r.stop().await;
    });
}

/// Adım 4, karar 12e: the limit watch list (layer 1 of the rule) is given only to a program's
/// own helper terminals; the user's own agent terminal gets none.
#[test]
fn limit_watch_only_on_helpers() {
    with_home("izleme", |home| async move {
        let r = start(&home).await;
        let own = ok(&r, "agent.launch", json!({ "program": "ana" })).await;
        assert_eq!(own["terminal"]["limit_watch"], json!([]), "{own}");
        let h = ok(&r, "helper.start", json!({ "name": "izle", "brief": brief(&home, "iz", "0\nsleep 20\n"), "program": "ana" })).await;
        let tid = h["helper"]["terminal_id"].as_u64().unwrap();
        let list = ok(&r, "terminal.list", json!({})).await;
        let t = list["terminals"].as_array().unwrap().iter().find(|t| t["id"].as_u64() == Some(tid)).unwrap().clone();
        assert_eq!(t["limit_watch"], json!(["LIMIT-VEKIL-123"]), "{t}");
        // A program without a limit text: even its helper watches nothing.
        let y = ok(&r, "helper.start", json!({ "name": "izle2", "brief": brief(&home, "iz2", "0\nsleep 20\n"), "program": "yedek" })).await;
        let ytid = y["helper"]["terminal_id"].as_u64().unwrap();
        let list = ok(&r, "terminal.list", json!({})).await;
        let t = list["terminals"].as_array().unwrap().iter().find(|t| t["id"].as_u64() == Some(ytid)).unwrap().clone();
        assert_eq!(t["limit_watch"], json!([]), "{t}");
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
