//! Adım 5a, parça I: multi-model review (MIMARI §13.3). Reviewers are stand-in programs
//! (`cmd.exe /k rec.cmd`) that write the arguments they got to a file; findings are written
//! by typing a curl call into the reviewer's terminal, so the call comes from its process
//! tree (`agent:<terminal>`). No real agent program is opened.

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

/// Stand-in agents. `alfa` and `beta` have a `[member]` section and record their arguments
/// (the file name carries the terminal id); `plain` has none.
fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    let rec = home.join("rec.cmd");
    std::fs::write(&rec, "@echo off\r\necho %* > \"%ORKESTRA_HOME%\\args-%ORKESTRA_TERMINAL_ID%.txt\"\r\n").unwrap();
    for name in ["alfa", "beta"] {
        let text = format!(
            "name = \"{name}\"\ntitle = \"{name} stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", '{rec}']\n[member]\nprompt = \"{{brief}}\"\nargs = [\"MEMBERARG\"]\nreadonly_args = [\"--readonly-marker\", \"SALTOKUR\"]\nadd_dir_arg = \"--add-dir\"\n",
            rec = rec.display()
        );
        std::fs::write(dir.join(format!("{name}.toml")), text).unwrap();
    }
    std::fs::write(dir.join("plain.toml"), "name = \"plain\"\ntitle = \"No member\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo plain\"]\n").unwrap();
    dir
}

async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    features_on(&r);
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

async fn user(r: &Running, id: &str, params: Value) -> Value {
    let v = call(r, id, params.clone()).await;
    assert_eq!(v["ok"], true, "{id} {params} → {v}");
    v["result"].clone()
}

async fn wait_file(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(t) = std::fs::read_to_string(path) {
            if !t.trim().is_empty() {
                return t;
            }
        }
        assert!(Instant::now() < deadline, "file {} never appeared", path.display());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_json(path: &Path) -> Value {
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

/// Type a curl call into terminal `tid`; returns the whole answer (`ok`, `result` or `error`).
async fn call_from(r: &Running, home: &Path, tid: u64, tag: &str, id: &str, params: Value) -> Value {
    let body_file = home.join(format!("body-{tag}.json"));
    std::fs::write(&body_file, json!({ "id": id, "params": params, "actor": "user:cli" }).to_string()).unwrap();
    let out = home.join(format!("out-{tag}.json"));
    let _ = std::fs::remove_file(&out);
    let line = format!(
        "C:\\Windows\\System32\\curl.exe -s -o \"{}\" -H \"Authorization: Bearer {}\" -H \"Content-Type: application/json\" --data-binary \"@{}\" http://127.0.0.1:{}/v1/invoke\r",
        out.display(),
        r.token,
        body_file.display(),
        r.port
    );
    crate::prompt::wait_prompt(r, tid).await;
    user(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    wait_json(&out).await
}

fn git(dir: &Path, args: &[&str]) {
    let st = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(st.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&st.stderr));
}

fn commit(dir: &Path, msg: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", msg]);
}

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// Two commits: the second changes five files (and leaves `old.txt` alone).
fn make_repo(home: &Path) -> PathBuf {
    let repo = home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    for f in ["a/x.rs", "a/y.rs", "b/z.rs", "c.rs", "d.md"] {
        write(&repo, f, "bir\n");
    }
    write(&repo, "old.txt", "eski\n");
    commit(&repo, "ilk");
    for f in ["a/x.rs", "a/y.rs", "b/z.rs", "c.rs", "d.md"] {
        write(&repo, f, "bir\niki\nuc\n");
    }
    commit(&repo, "ikinci");
    repo
}

/// Start a review with the two member stand-ins; returns (review_id, alfa terminal, beta terminal).
async fn start_review(r: &Running, home: &Path, repo: &Path, extra: Value) -> (String, u64, u64) {
    let mut p = json!({ "path": repo.display().to_string(), "reviewers": [{ "program": "alfa" }, { "program": "beta" }] });
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    let v = user(r, "review.start", p).await;
    let id = v["review"]["review_id"].as_str().unwrap().to_string();
    let list = v["review"]["reviewers"].as_array().unwrap();
    let t = |n: &str| list.iter().find(|x| x["program"] == n).unwrap()["terminal_id"].as_u64().unwrap();
    let (a, b) = (t("alfa"), t("beta"));
    wait_file(&home.join(format!("args-{a}.txt"))).await;
    wait_file(&home.join(format!("args-{b}.txt"))).await;
    (id, a, b)
}

async fn finding(r: &Running, home: &Path, tid: u64, tag: &str, id: &str, file: &str, line: u64, sev: &str) -> Value {
    call_from(r, home, tid, tag, "review.finding", json!({ "review_id": id, "severity": sev, "file": file, "line": line, "finding": format!("bulgu {tag}"), "evidence": "kanit" })).await
}

fn state_of(show: &Value, program: &str) -> String {
    show["reviewers"].as_array().unwrap().iter().find(|x| x["program"] == program).unwrap()["state"].as_str().unwrap().to_string()
}

// ---------------------------------------------------------------- tests

/// E1: parts obey `review.max_parts`; every part has two reviewers; reviewers open read only
/// with their task file; the default base is HEAD~1.
#[test]
fn parts_follow_max_parts_and_reviewers_open_read_only() {
    with_home("karar-ins-parts", |home| async move {
        let r = start(&home).await;
        let repo = make_repo(&home);
        // Expected before running: 5 changed files, max_parts 2 → exactly 2 parts of 3 and 2 files.
        user(&r, "settings.set", json!({ "key": "review.max_parts", "value": 2 })).await;
        let (id, a, b) = start_review(&r, &home, &repo, json!({ "focus": "hata yolları" })).await;
        let show = user(&r, "review.show", json!({ "review_id": id })).await;
        let parts = show["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 2, "{show}");
        let sizes: Vec<usize> = parts.iter().map(|p| p["files"].as_array().unwrap().len()).collect();
        assert_eq!(sizes, vec![3, 2], "{show}");
        let all: Vec<String> = parts.iter().flat_map(|p| p["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().to_string())).collect();
        assert_eq!(all.len(), 5);
        assert!(!all.iter().any(|f| f == "old.txt"), "old.txt did not change after HEAD~1: {all:?}");
        // Two reviewers, each part to both of them.
        let rv = show["reviewers"].as_array().unwrap();
        assert_eq!(rv.len(), 2);
        for x in rv {
            assert_eq!(x["parts"], json!([1, 2]), "{show}");
            assert_eq!(x["state"], "running");
        }
        // The argument file of each reviewer: read-only marker, member arguments, the task file.
        for (tid, name) in [(a, "alfa"), (b, "beta")] {
            let args = std::fs::read_to_string(home.join(format!("args-{tid}.txt"))).unwrap();
            assert!(args.contains("SALTOKUR") && args.contains("--readonly-marker"), "{name}: {args}");
            assert!(args.contains("MEMBERARG") && args.contains("--add-dir"), "{name}: {args}");
            assert!(args.contains(&format!("gorev-{name}-")), "{name}: {args}");
        }
        // The task file names the review, the parts, the finding command and the "no findings" call.
        let folder = show["review"]["folder"].as_str().unwrap();
        let brief = std::fs::read_to_string(Path::new(folder).join("gorev-alfa-1.md")).unwrap();
        for needle in [id.as_str(), "review.finding", "no_findings", "a/x.rs", "parca-1.diff", "hata yolları"] {
            assert!(brief.contains(needle), "task file lacks {needle:?}: {brief}");
        }
        assert!(std::fs::read_to_string(Path::new(folder).join("parca-1.diff")).unwrap().contains("+iki"));
        let t = user(&r, "terminal.list", json!({})).await;
        assert!(t.to_string().contains("inceleme alfa-1"), "{t}");
        // One part when the limit is 1; never more parts than files.
        user(&r, "review.stop", json!({ "review_id": id })).await;
        user(&r, "settings.set", json!({ "key": "review.max_parts", "value": 1 })).await;
        let (id1, _, _) = start_review(&r, &home, &repo, json!({})).await;
        assert_eq!(user(&r, "review.show", json!({ "review_id": id1 })).await["parts"].as_array().unwrap().len(), 1);
        user(&r, "review.stop", json!({ "review_id": id1 })).await;
        user(&r, "settings.set", json!({ "key": "review.max_parts", "value": 16 })).await;
        let (id16, _, _) = start_review(&r, &home, &repo, json!({})).await;
        assert_eq!(user(&r, "review.show", json!({ "review_id": id16 })).await["parts"].as_array().unwrap().len(), 5);
        user(&r, "review.stop", json!({ "review_id": id16 })).await;
        // A base that does not exist, and a folder without changes, are refused.
        let e = call(&r, "review.start", json!({ "path": repo.display().to_string(), "base": "yok-dal", "reviewers": [{ "program": "alfa" }] })).await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");
        let e = call(&r, "review.start", json!({ "path": repo.display().to_string(), "base": "HEAD", "reviewers": [{ "program": "alfa" }] })).await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");
        r.stop().await;
    });
}

/// E1: the ±3 line merge from both sides, divergence, the ready debate.start input.
#[test]
fn findings_merge_within_three_lines_and_divergent_groups_prefill_a_debate() {
    with_home("karar-ins-merge", |home| async move {
        let r = start(&home).await;
        let repo = make_repo(&home);
        let (id, a, b) = start_review(&r, &home, &repo, json!({})).await;
        // Expected before running: 8 groups; divergent: a/x.rs (P1 against P3) and c.rs (ok against P3).
        // d.md: alfa 30, beta 27 (3 apart: one group); alfa 40, beta 36 (4 apart: two groups).
        let w = |tid: u64, tag: &'static str, file: &'static str, line: u64, sev: &'static str| {
            let (r, home, id) = (&r, &home, id.clone());
            async move {
                let v = finding(r, home, tid, tag, &id, file, line, sev).await;
                assert_eq!(v["ok"], true, "{tag}: {v}");
            }
        };
        w(a, "x-a", "a/x.rs", 10, "P1").await;
        w(b, "x-b", "a/x.rs", 13, "P3").await;
        w(a, "y-a", "a/y.rs", 5, "P1").await;
        w(b, "y-b", "a/y.rs", 8, "P2").await;
        w(a, "z-a", "b/z.rs", 20, "P2").await;
        w(b, "z-b", "b/z.rs", 24, "P2").await;
        let v = call_from(&r, &home, a, "c-a", "review.finding", json!({ "review_id": id, "verdict": "ok", "file": "c.rs", "line": 1, "finding": "bu yer temiz" })).await;
        assert_eq!(v["ok"], true, "{v}");
        w(b, "c-b", "c.rs", 2, "P3").await;
        w(a, "d-a1", "d.md", 30, "P2").await;
        w(b, "d-b1", "d.md", 27, "P2").await;
        w(a, "d-a2", "d.md", 40, "P2").await;
        w(b, "d-b2", "d.md", 36, "P2").await;

        let show = user(&r, "review.show", json!({ "review_id": id })).await;
        let groups = show["groups"].as_array().unwrap();
        let of = |file: &str| groups.iter().filter(|g| g["file"] == file).collect::<Vec<_>>();
        assert_eq!(groups.len(), 8, "{show}");
        assert_eq!(of("a/x.rs").len(), 1, "3 apart merges: {show}");
        assert_eq!((of("a/x.rs")[0]["line_from"].clone(), of("a/x.rs")[0]["line_to"].clone()), (json!(10), json!(13)));
        assert_eq!(of("b/z.rs").len(), 2, "4 apart does not merge: {show}");
        let d = of("d.md");
        assert_eq!(d.len(), 3, "{show}");
        assert_eq!((d[0]["line_from"].clone(), d[0]["line_to"].clone()), (json!(27), json!(30)), "backwards 3 merges");
        assert_eq!((d[1]["line_from"].clone(), d[2]["line_from"].clone()), (json!(36), json!(40)), "backwards 4 does not merge");
        assert_eq!(show["counts"], json!({ "P0": 0, "P1": 2, "P2": 5, "P3": 1 }), "{show}");

        // Divergent: P1 against P3 (gap 2) and ok against issue; P1 against P2 (gap 1) is not.
        let div: Vec<&str> = show["divergent"].as_array().unwrap().iter().map(|g| g.as_str().unwrap()).collect();
        assert_eq!(div.len(), 2, "{show}");
        let flagged = |file: &str| of(file)[0]["divergent"].clone();
        assert_eq!((flagged("a/x.rs"), flagged("c.rs"), flagged("a/y.rs")), (json!(true), json!(true), json!(false)), "{show}");
        assert!(of("b/z.rs").iter().all(|g| g["divergent"] == false));

        // debate_prefill: one valid debate.start input per divergent group, same as prefill().
        let pre = show["debate_prefill"].as_object().unwrap();
        assert_eq!(pre.len(), 2, "{show}");
        for gid in &div {
            let p = &pre[*gid];
            assert!(p["question"].as_str().unwrap().len() > 20, "{p}");
            let ctxf = p["context_files"].as_array().unwrap();
            assert_eq!(ctxf.len(), 1);
            let g = groups.iter().find(|g| g["group_id"] == *gid).unwrap();
            assert!(ctxf[0].as_str().unwrap().ends_with(g["file"].as_str().unwrap()), "{p}");
            assert!(p["question"].as_str().unwrap().contains(g["file"].as_str().unwrap()));
            let m = p["members"].as_array().unwrap();
            assert!((2..=8).contains(&m.len()), "debate.start wants 2-8 members: {p}");
            let progs: Vec<&str> = m.iter().map(|x| x["program"].as_str().unwrap()).collect();
            assert_eq!(progs, vec!["alfa", "beta"], "{p}");
            assert_eq!(p["from_review"], json!({ "review_id": id, "group_id": gid }));
            // Only keys the debate.start contract names.
            for k in p.as_object().unwrap().keys() {
                assert!(["question", "context_files", "members", "from_review", "cwd", "project_id"].contains(&k.as_str()), "unexpected key {k}");
            }
            let direct = orkestra_daemon::review::prefill(&r.core, &id, gid).unwrap();
            assert_eq!(&direct, p, "review.show and prefill give the same value");
        }
        // A group that does not diverge: bad_params. A group that does not exist: not_found.
        let calm = of("a/y.rs")[0]["group_id"].as_str().unwrap().to_string();
        assert_eq!(orkestra_daemon::review::prefill(&r.core, &id, &calm).unwrap_err().code, "bad_params");
        assert_eq!(orkestra_daemon::review::prefill(&r.core, &id, "g99999").unwrap_err().code, "not_found");
        // Birleşik akış (Han): "tartışmaya aç" = debate.start {from_review}; the debate takes the
        // prefill's question and members. Expected before running: same question, programs alfa+beta.
        user(&r, "settings.set", json!({ "key": "agents.max_running", "value": 8 })).await;
        let gid = div[0];
        let db = user(&r, "debate.start", json!({ "from_review": { "review_id": id, "group_id": gid } })).await;
        assert_eq!(db["debate"]["question"], pre[gid]["question"], "{db}");
        let progs: Vec<&str> = db["debate"]["members"].as_array().unwrap().iter().map(|m| m["program"].as_str().unwrap()).collect();
        assert_eq!(progs, vec!["alfa", "beta"], "{db}");
        assert_eq!(db["debate"]["phase"], "opinion", "{db}");
        let did = db["debate"]["debate_id"].as_str().unwrap().to_string();
        user(&r, "debate.stop", json!({ "debate_id": did })).await;
        r.stop().await;
    });
}

/// E1: "no findings" and "no answer" are different states; the review ends when all ended.
#[test]
fn no_findings_and_no_answer_are_different_states() {
    with_home("karar-ins-states", |home| async move {
        let r = start(&home).await;
        let repo = make_repo(&home);
        let (id, a, b) = start_review(&r, &home, &repo, json!({})).await;
        // alfa says "no findings"; the review still runs (beta is open).
        let v = call_from(&r, &home, a, "nf", "review.finding", json!({ "review_id": id, "no_findings": true })).await;
        assert_eq!((v["ok"].clone(), v["result"]["reviewer"]["state"].clone()), (json!(true), json!("no_findings")), "{v}");
        let show = user(&r, "review.show", json!({ "review_id": id })).await;
        assert_eq!((state_of(&show, "alfa"), state_of(&show, "beta"), show["review"]["state"].clone()), ("no_findings".into(), "running".into(), json!("running")), "{show}");
        // A finished reviewer cannot write more.
        let v = finding(&r, &home, a, "late", &id, "c.rs", 1, "P2").await;
        assert_eq!(v["error"]["code"], "conflict", "{v}");
        // beta's terminal closes without any answer.
        user(&r, "terminal.write", json!({ "terminal_id": b, "data": "exit\r" })).await;
        let deadline = Instant::now() + Duration::from_secs(20);
        let show = loop {
            let s = user(&r, "review.show", json!({ "review_id": id })).await;
            if s["review"]["state"] == "done" {
                break s;
            }
            assert!(Instant::now() < deadline, "review never ended: {s}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        assert_eq!((state_of(&show, "alfa"), state_of(&show, "beta")), ("no_findings".into(), "no_answer".into()), "{show}");
        // The reviewer sessions close after the review ended.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let t = user(&r, "terminal.list", json!({})).await.to_string();
            if !t.contains("inceleme alfa-1") && !t.contains("inceleme beta-2") {
                break;
            }
            assert!(Instant::now() < deadline, "reviewer terminals stayed open: {t}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        // Second review: alfa writes a finding then says "no more" (found); beta never answers
        // and the review is stopped (no_answer, state stopped, the finding stays).
        let (id2, a2, _b2) = start_review(&r, &home, &repo, json!({})).await;
        let v = finding(&r, &home, a2, "f2", &id2, "c.rs", 3, "P2").await;
        assert_eq!(v["result"]["reviewer"]["state"], "found", "{v}");
        // "no_findings" together with a finding is refused.
        let v = call_from(&r, &home, a2, "mix", "review.finding", json!({ "review_id": id2, "no_findings": true, "file": "c.rs" })).await;
        assert_eq!(v["error"]["code"], "bad_params", "{v}");
        let stopped = user(&r, "review.stop", json!({ "review_id": id2 })).await;
        assert_eq!(stopped["review"]["state"], "stopped");
        let show = user(&r, "review.show", json!({ "review_id": id2 })).await;
        assert_eq!((state_of(&show, "alfa"), state_of(&show, "beta")), ("found".into(), "no_answer".into()), "{show}");
        assert_eq!(show["groups"].as_array().unwrap().len(), 1);
        let again = call(&r, "review.stop", json!({ "review_id": id2 })).await;
        assert_eq!(again["error"]["code"], "conflict", "{again}");
        let list = user(&r, "review.list", json!({})).await;
        assert_eq!(list["reviews"].as_array().unwrap().len(), 2, "{list}");
        r.stop().await;
    });
}

/// E1: the author cannot review; only a reviewer of that review writes findings.
#[test]
fn author_is_no_reviewer_and_only_reviewers_write_findings() {
    with_home("karar-ins-author", |home| async move {
        let r = start(&home).await;
        let repo = make_repo(&home);
        // The author named in the request is among the reviewers → bad_params; nothing opened.
        let e = call(&r, "review.start", json!({ "path": repo.display().to_string(), "author_terminal_id": 77, "reviewers": [{ "program": "alfa", "terminal_id": 77 }, { "program": "beta" }] })).await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");
        assert!(user(&r, "review.list", json!({})).await["reviews"].as_array().unwrap().is_empty());
        // The author defaults to the calling agent's own terminal.
        let agent = user(&r, "agent.launch", json!({ "program": "plain", "cwd": repo.display().to_string() })).await;
        let atid = agent["terminal"]["id"].as_u64().unwrap();
        let e = call_from(&r, &home, atid, "own", "review.start", json!({ "path": repo.display().to_string(), "reviewers": [{ "program": "alfa", "terminal_id": atid }, { "program": "beta" }] })).await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");
        assert!(e["error"]["message"].as_str().unwrap().contains("cannot review"), "{e}");
        // The same agent may start a review with other reviewers.
        let ok = call_from(&r, &home, atid, "own2", "review.start", json!({ "path": repo.display().to_string(), "reviewers": [{ "program": "alfa" }, { "program": "beta" }] })).await;
        assert_eq!(ok["ok"], true, "{ok}");
        let id = ok["result"]["review"]["review_id"].as_str().unwrap().to_string();
        assert_eq!(ok["result"]["review"]["author_terminal_id"], atid);
        // An agent that is not a reviewer, and the user, cannot write a finding.
        let v = finding(&r, &home, atid, "intruder", &id, "c.rs", 1, "P1").await;
        assert_eq!(v["error"]["code"], "denied", "{v}");
        let v = call(&r, "review.finding", json!({ "review_id": id, "severity": "P1", "file": "c.rs", "line": 1, "finding": "x" })).await;
        assert_eq!(v["error"]["code"], "denied", "{v}");
        assert!(user(&r, "review.show", json!({ "review_id": id })).await["groups"].as_array().unwrap().is_empty());
        // Unknown review.
        let v = call(&r, "review.show", json!({ "review_id": "r-yok" })).await;
        assert_eq!(v["error"]["code"], "not_found", "{v}");
        user(&r, "review.stop", json!({ "review_id": id })).await;
        r.stop().await;
    });
}

/// E1: when the agent limit is too small, nothing opens and the error says why.
#[test]
fn a_small_agent_limit_opens_nobody_and_says_why() {
    with_home("karar-ins-limit", |home| async move {
        let r = start(&home).await;
        let repo = make_repo(&home);
        user(&r, "settings.set", json!({ "key": "agents.max_running", "value": 2 })).await;
        user(&r, "agent.launch", json!({ "program": "plain", "cwd": repo.display().to_string() })).await;
        // Need 2, free 1 → refused; the one running agent is the only one left.
        let e = call(&r, "review.start", json!({ "path": repo.display().to_string(), "reviewers": [{ "program": "alfa" }, { "program": "beta" }] })).await;
        assert_eq!(e["error"]["code"], "limit_reached", "{e}");
        let msg = e["error"]["message"].as_str().unwrap();
        assert!(msg.contains("agents.max_running") && msg.contains('2') && msg.contains('1'), "{msg}");
        let t = user(&r, "terminal.list", json!({})).await.to_string();
        assert!(!t.contains("inceleme"), "no reviewer may open: {t}");
        assert!(user(&r, "review.list", json!({})).await["reviews"].as_array().unwrap().is_empty());
        // With room for both it starts (the limit counts the review's sessions).
        user(&r, "settings.set", json!({ "key": "agents.max_running", "value": 3 })).await;
        let (id, _, _) = start_review(&r, &home, &repo, json!({})).await;
        user(&r, "review.stop", json!({ "review_id": id })).await;
        // A program without a [member] section cannot review.
        let e = call(&r, "review.start", json!({ "path": repo.display().to_string(), "reviewers": [{ "program": "plain" }] })).await;
        assert_eq!(e["error"]["code"], "bad_params", "{e}");
        r.stop().await;
    });
}

/// Default reviewers: the first two programs with a `[member]` section, by name.
#[test]
fn default_reviewers_are_the_first_two_member_programs() {
    with_home("karar-ins-default", |home| async move {
        let r = start(&home).await;
        let repo = make_repo(&home);
        let v = user(&r, "review.start", json!({ "path": repo.display().to_string() })).await;
        let names: Vec<&str> = v["review"]["reviewers"].as_array().unwrap().iter().map(|x| x["program"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["alfa", "beta"], "{v}");
        let id = v["review"]["review_id"].as_str().unwrap();
        user(&r, "review.stop", json!({ "review_id": id })).await;
        // A restart stops a running review and its reviewers answer nothing (settle_on_start).
        let (id2, _, _) = start_review(&r, &home, &repo, json!({})).await;
        let port_home = home.clone();
        r.stop().await;
        let r2 = start(&port_home).await;
        let show = user(&r2, "review.show", json!({ "review_id": id2 })).await;
        assert_eq!(show["review"]["state"], "stopped", "{show}");
        assert_eq!((state_of(&show, "alfa"), state_of(&show, "beta")), ("no_answer".into(), "no_answer".into()), "{show}");
        r2.stop().await;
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
