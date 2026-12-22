//! Registry rule (c) for registry/commands/debate.toml (adım 5a).

use super::super::{curl_line, ok};
use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};

/// A stand-in member program (cmd.exe with a [member] section) in the coverage core's agent
/// folder: agent definitions are read at each launch.
fn member_def(r: &Running) {
    std::fs::write(
        r.daemon.agents_dir.join("uye.toml"),
        "name = \"uye\"\ntitle = \"Uye\"\nprogram = \"cmd.exe\"\nargs = [\"/k\"]\n[member]\nprompt = \"echo uye-hazir {brief}\"\nadd_dir_arg = \"--add-dir\"\n",
    )
    .unwrap();
}

async fn wait_screen(r: &Running, tid: &Value, needle: &str) {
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

/// Type the call into the member's terminal (the core finds the member) and wait its answer.
async fn from_member(r: &Running, home: &Path, tid: &Value, tag: &str, id: &str, params: Value) -> Value {
    let (line, out) = curl_line(r, home, tag, &json!({ "id": id, "params": params, "actor": "user:cli" }));
    crate::prompt::wait_prompt(r, tid).await;
    ok(r, "terminal.write", json!({ "terminal_id": tid, "data": line })).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(v) = serde_json::from_str::<Value>(&std::fs::read_to_string(&out).unwrap_or_default()) {
            assert_eq!(v["ok"], true, "{id} from terminal {tid}: {v}");
            return v["result"].clone();
        }
        assert!(Instant::now() < deadline, "{id} from terminal {tid}: no answer");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub async fn run(r: &Running, home: &Path) {
    member_def(r);
    ok(r, "settings.set", json!({ "key": "agents.max_running", "value": 16 })).await;
    let members = json!([{ "program": "uye", "name": "a" }, { "program": "uye", "name": "b" }]);
    let started = ok(r, "debate.start", json!({ "question": "kapsama sorusu", "members": members })).await;
    let deb = &started["debate"];
    let id = deb["debate_id"].clone();
    assert_eq!(deb["phase"], "opinion", "{deb}");
    let (ta, tb) = (deb["members"][0]["terminal_id"].clone(), deb["members"][1]["terminal_id"].clone());
    wait_screen(r, &ta, "uye-hazir").await;
    wait_screen(r, &tb, "uye-hazir").await;
    let op = |m: &str| json!({ "debate_id": id, "proposal": format!("öneri {m}"), "rationale": "gerekçe", "simplest_path": "en basit yol", "risk": "risk" });
    from_member(r, home, &ta, "deb-op-a", "debate.opinion", op("a")).await;
    let after = from_member(r, home, &tb, "deb-op-b", "debate.opinion", op("b")).await;
    assert_eq!(after["debate"]["phase"], "rebuttal", "{after}");
    let reb = |other: &str| json!({ "debate_id": id, "responses": [{ "member": other, "stance": "agree", "reason": "katılıyorum" }], "own": "keep" });
    from_member(r, home, &ta, "deb-reb-a", "debate.rebuttal", reb("b")).await;
    let after = from_member(r, home, &tb, "deb-reb-b", "debate.rebuttal", reb("a")).await;
    assert_eq!(after["debate"]["phase"], "decision", "{after}");
    let decided = ok(r, "debate.decide", json!({ "debate_id": id, "decision": "karar", "rationale": "gerekçe", "agreed": ["madde"] })).await;
    assert_eq!(decided["debate"]["phase"], "done", "{decided}");
    assert!(Path::new(decided["file"].as_str().unwrap()).is_file(), "{decided}");
    ok(r, "debate.show", json!({ "debate_id": id })).await;
    let list = ok(r, "debate.list", json!({ "include_done": true })).await;
    assert!(list["debates"].as_array().unwrap().iter().any(|x| x["debate_id"] == id), "{list}");
    let second = ok(r, "debate.start", json!({ "question": "durdurulacak", "members": members })).await;
    let stopped = ok(r, "debate.stop", json!({ "debate_id": second["debate"]["debate_id"] })).await;
    assert_eq!(stopped["debate"]["phase"], "stopped", "{stopped}");
    ok(r, "settings.reset", json!({ "key": "agents.max_running" })).await;
}
