//! Registry rule (c) for registry/commands/review.toml (adım 5a): every command once, successfully.
//! The shared test agents have no `[member]` section, so this file writes its own stand-in.

use super::super::{curl_line, ok};
use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};

fn git(dir: &Path, args: &[&str]) {
    let st = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(st.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&st.stderr));
}

pub async fn run(r: &Running, home: &Path) {
    // A program that can review: interactive stand-in with a [member] section.
    std::fs::write(
        home.join("agents").join("revcov.toml"),
        "name = \"revcov\"\ntitle = \"Review stand-in\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo revcov\"]\n[member]\nprompt = \"{brief}\"\nreadonly_args = [\"--ro\"]\nadd_dir_arg = \"--add-dir\"\n",
    )
    .unwrap();
    let repo = home.join("repo-review");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "bir\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "ilk"]);
    std::fs::write(repo.join("a.txt"), "bir\niki\nuc\n").unwrap();
    std::fs::write(repo.join("b.txt"), "x\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "ikinci"]);

    // Room for two reviewers whatever else the coverage run has open.
    ok(r, "settings.set", json!({ "key": "agents.max_running", "value": 16 })).await;
    let started = ok(
        r,
        "review.start",
        json!({ "path": repo.display().to_string(), "reviewers": [{ "program": "revcov" }, { "program": "revcov" }], "focus": "kapsam" }),
    )
    .await;
    let id = started["review"]["review_id"].as_str().unwrap().to_string();
    let tid = started["review"]["reviewers"][0]["terminal_id"].as_u64().unwrap();
    assert_eq!(started["review"]["reviewers"].as_array().unwrap().len(), 2, "{started}");

    // review.finding: typed into the reviewer's own terminal (the call comes from its process tree).
    let body = json!({ "id": "review.finding", "params": { "review_id": id, "severity": "P2", "file": "a.txt", "line": 2, "finding": "kapsam bulgusu" }, "actor": "user:cli" });
    let (line, out) = curl_line(r, home, "cov-review-finding", &body);
    crate::prompt::wait_prompt(r, tid).await;
    ok(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    let answer: Value = loop {
        if let Ok(t) = std::fs::read_to_string(&out) {
            if let Ok(v) = serde_json::from_str::<Value>(&t) {
                break v;
            }
        }
        assert!(Instant::now() < deadline, "no finding answer in {}", out.display());
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(answer["ok"], true, "{answer}");

    let show = ok(r, "review.show", json!({ "review_id": id })).await;
    assert_eq!(show["groups"].as_array().unwrap().len(), 1, "{show}");
    let list = ok(r, "review.list", json!({})).await;
    assert!(list["reviews"].as_array().unwrap().iter().any(|x| x["review_id"] == json!(id)), "{list}");
    let stopped = ok(r, "review.stop", json!({ "review_id": id })).await;
    assert_eq!(stopped["review"]["state"], "stopped", "{stopped}");
    ok(r, "settings.reset", json!({ "key": "agents.max_running" })).await;
}
