//! Core behavior: search, describe, guide, settings change → history → undo, permissions.

use orkestra_core::{Actor, CoreBuilder, Door};
use serde_json::{Value, json};
use std::sync::Arc;

fn core() -> Arc<orkestra_core::Core> {
    CoreBuilder::in_memory().unwrap().build()
}

fn user() -> Actor {
    Actor::parse("user:cli").unwrap()
}

#[tokio::test]
async fn search_finds_font_size_in_turkish_and_english() {
    let c = core();
    for q in ["yazı boyutu", "terminal yazı boyutunu büyüt", "make the terminal font bigger", "YAZI BOYUTU"] {
        let r = c.invoke("command.search", json!({"query": q}), &user(), Door::Http).await.unwrap();
        let first = &r["results"][0];
        assert_eq!(first["id"], "terminal.font_size", "query {q:?} → {r}");
        assert_eq!(first["kind"], "setting");
    }
    let r = c.invoke("command.search", json!({"query": "zzqqxx"}), &user(), Door::Http).await.unwrap();
    assert_eq!(r["results"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn describe_and_guide_come_from_the_registry() {
    let c = core();
    let d = c.invoke("command.describe", json!({"id": "terminal.font_size"}), &user(), Door::Http).await.unwrap();
    assert_eq!(d["kind"], "setting");
    assert_eq!(d["value"], 14);
    let d = c.invoke("command.describe", json!({"id": "settings.set", "lang": "en"}), &user(), Door::Http).await.unwrap();
    assert_eq!(d["title"], "Change a setting");
    assert_eq!(d["undo"], "settings.undo");
    let e = c.invoke("command.describe", json!({"id": "font.bigger"}), &user(), Door::Http).await.unwrap_err();
    assert_eq!(e.code, "not_found");

    let g = c.invoke("guide.render", json!({}), &user(), Door::Http).await.unwrap();
    let md = g["markdown"].as_str().unwrap();
    // Every command id appears in the overview: the guide cannot drift from the registry.
    for id in c.registry.ids() {
        assert!(md.contains(&format!("`{id}`")), "guide misses {id}");
    }
    let g = c.invoke("guide.render", json!({"topic": "terminal.font_size"}), &user(), Door::Http).await.unwrap();
    assert!(g["markdown"].as_str().unwrap().contains("8–32"));
    let e = c.invoke("guide.render", json!({"topic": "nope"}), &user(), Door::Http).await.unwrap_err();
    assert_eq!(e.code, "not_found");
}

#[tokio::test]
async fn setting_change_history_undo() {
    let c = core();
    let agent = Actor::parse("agent:test-1").unwrap();
    let r = c
        .invoke("settings.set", json!({"key": "terminal.font_size", "value": 18}), &agent, Door::Http)
        .await
        .unwrap();
    assert_eq!(r["old"], Value::Null);
    assert_eq!(r["value"], 18);
    let change_id = r["change_id"].as_i64().unwrap();

    let g = c.invoke("settings.get", json!({"key": "terminal.font_size"}), &user(), Door::Http).await.unwrap();
    assert_eq!(g["value"], 18);
    assert_eq!(g["is_default"], false);

    let h = c.invoke("settings.history", json!({"key": "terminal.font_size"}), &user(), Door::Http).await.unwrap();
    let ch = &h["changes"][0];
    assert_eq!(ch["change_id"], change_id);
    assert_eq!(ch["actor"], "agent:test-1");
    assert_eq!(ch["new"], 18);
    // Karar 7: the local time is given next to the UTC time.
    let at = ch["at"].as_str().unwrap();
    assert_eq!(ch["at_local"].as_str(), orkestra_core::local_time_of(at).as_deref(), "{ch}");
    assert!(ch["at_local"].as_str().unwrap().len() == "2026-12-19T10:05:00.123+03:00".len(), "{ch}");

    let u = c.invoke("settings.undo", json!({}), &user(), Door::Http).await.unwrap();
    assert_eq!(u["undid_change_id"], change_id);
    assert_eq!(u["value"], 14);
    let e = c.invoke("settings.undo", json!({"change_id": change_id}), &user(), Door::Http).await.unwrap_err();
    assert_eq!(e.code, "conflict");

    // Schema enforcement.
    for bad in [
        json!({"key": "terminal.font_size", "value": 99}),
        json!({"key": "terminal.font_size", "value": "big"}),
        json!({"key": "ui.theme", "value": "pink"}),
    ] {
        let e = c.invoke("settings.set", bad.clone(), &user(), Door::Http).await.unwrap_err();
        assert_eq!(e.code, "bad_params", "{bad}");
    }
    let e = c.invoke("settings.set", json!({"key": "no.such", "value": 1}), &user(), Door::Http).await.unwrap_err();
    assert_eq!(e.code, "not_found");

    // Reset records a change too and can be undone.
    c.invoke("settings.set", json!({"key": "ui.theme", "value": "light"}), &user(), Door::Http).await.unwrap();
    let r = c.invoke("settings.reset", json!({"key": "ui.theme"}), &user(), Door::Http).await.unwrap();
    assert_eq!(r["value"], "dark");
    let u = c.invoke("settings.undo", json!({}), &user(), Door::Http).await.unwrap();
    assert_eq!(u["value"], "light");

    // Every invoke is in the event log with its actor.
    let ev = c.invoke("events.list", json!({"command_id": "settings.set", "limit": 10}), &user(), Door::Http).await.unwrap();
    assert!(ev["events"].as_array().unwrap().iter().any(|e| e["actor"] == "agent:test-1"));
    assert!(ev["events"].as_array().unwrap().iter().all(|e| e["at_local"].is_string()), "{ev}");
}

#[tokio::test]
async fn params_are_validated_and_unknown_commands_rejected() {
    let c = core();
    let e = c.invoke("command.search", json!({}), &user(), Door::Http).await.unwrap_err();
    assert_eq!(e.code, "bad_params");
    let e = c.invoke("command.search", json!({"query": "x", "colour": 1}), &user(), Door::Http).await.unwrap_err();
    assert_eq!(e.code, "bad_params");
    let e = c.invoke("terminal.fly", json!({}), &user(), Door::Http).await.unwrap_err();
    assert_eq!(e.code, "unknown_command");
    let e = c.invoke("events.subscribe", json!({}), &user(), Door::Http).await.unwrap_err();
    assert_eq!(e.code, "bad_params", "ws-only command over HTTP");
    assert!(Actor::parse("root").is_err());
}

#[tokio::test]
async fn destructive_needs_confirm_from_user_and_approval_from_agent() {
    let mut b = CoreBuilder::in_memory().unwrap();
    b.sync_handler("terminal.close", |_c, p| Ok(json!({"closed": p["terminal_id"]})));
    let c = b.build();

    let e = c.invoke("terminal.close", json!({"terminal_id": 1}), &user(), Door::Http).await.unwrap_err();
    assert_eq!(e.code, "approval_required");
    c.invoke("terminal.close", json!({"terminal_id": 1, "confirm": true}), &user(), Door::Http).await.unwrap();

    // Agent: approval requested, user approves through approval.respond.
    let agent = Actor::parse("agent:t").unwrap();
    let mut events = c.subscribe();
    let c2 = c.clone();
    let task = tokio::spawn(async move {
        c2.invoke("terminal.close", json!({"terminal_id": 2, "confirm": true}), &agent, Door::Http).await
    });
    let approval_id = loop {
        let ev = events.recv().await.unwrap();
        if ev.kind == "approval.requested" {
            break ev.data["approval_id"].as_str().unwrap().to_string();
        }
    };
    let list = c.invoke("approval.list", json!({}), &user(), Door::Http).await.unwrap();
    assert_eq!(list["approvals"].as_array().unwrap().len(), 1);
    // An agent cannot approve.
    let e = c
        .invoke("approval.respond", json!({"approval_id": approval_id, "approve": true}), &Actor::parse("agent:t").unwrap(), Door::Http)
        .await
        .unwrap_err();
    assert_eq!(e.code, "denied");
    c.invoke("approval.respond", json!({"approval_id": approval_id, "approve": true}), &user(), Door::Http).await.unwrap();
    assert_eq!(task.await.unwrap().unwrap()["closed"], 2);

    // Denied path.
    let agent = Actor::parse("agent:t").unwrap();
    let c3 = c.clone();
    let mut events = c.subscribe();
    let task = tokio::spawn(async move { c3.invoke("terminal.close", json!({"terminal_id": 3}), &agent, Door::Http).await });
    let approval_id = loop {
        let ev = events.recv().await.unwrap();
        if ev.kind == "approval.requested" {
            break ev.data["approval_id"].as_str().unwrap().to_string();
        }
    };
    c.invoke("approval.respond", json!({"approval_id": approval_id, "approve": false}), &user(), Door::Http).await.unwrap();
    assert_eq!(task.await.unwrap().unwrap_err().code, "denied");

    // Mode "tam": no approval.
    c.invoke("settings.set", json!({"key": "permissions.mode", "value": "tam"}), &user(), Door::Http).await.unwrap();
    let r = c.invoke("terminal.close", json!({"terminal_id": 4}), &Actor::parse("agent:t").unwrap(), Door::Http).await.unwrap();
    assert_eq!(r["closed"], 4);
}

#[test]
#[should_panic(expected = "not in the registry")]
fn handler_outside_the_registry_cannot_be_added() {
    let mut b = CoreBuilder::in_memory().unwrap();
    b.sync_handler("secret.feature", |_c, _p| Ok(json!({})));
}

/// Waits for the next `approval.requested` event and returns its approval id.
async fn next_approval(events: &mut tokio::sync::broadcast::Receiver<orkestra_core::Event>) -> String {
    loop {
        let ev = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
            .await
            .expect("an approval request within 5 s")
            .unwrap();
        if ev.kind == "approval.requested" {
            return ev.data["approval_id"].as_str().unwrap().to_string();
        }
    }
}

async fn mode(c: &Arc<orkestra_core::Core>) -> Value {
    c.invoke("settings.get", json!({"key": "permissions.mode"}), &user(), Door::Http).await.unwrap()["value"].clone()
}

/// Karar 5: an agent that loosens permissions.mode waits for the user in every mode; tightening
/// and user changes pass directly; reset and undo cannot be used to go around the gate.
#[tokio::test]
async fn agent_cannot_loosen_permission_mode_without_user() {
    let c = core();
    let agent = Actor::parse("agent:gate").unwrap();
    assert_eq!(mode(&c).await, "program");

    // program → tam by an agent: approval requested, listed, denied; the value stays.
    let mut events = c.subscribe();
    let (c2, a2) = (c.clone(), agent.clone());
    let task = tokio::spawn(async move {
        c2.invoke("settings.set", json!({"key": "permissions.mode", "value": "tam"}), &a2, Door::Http).await
    });
    let id = next_approval(&mut events).await;
    let list = c.invoke("approval.list", json!({}), &user(), Door::Http).await.unwrap();
    assert_eq!(list["approvals"].as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list["approvals"][0]["command_id"], "settings.set");
    c.invoke("approval.respond", json!({"approval_id": id, "approve": false}), &user(), Door::Http).await.unwrap();
    assert_eq!(task.await.unwrap().unwrap_err().code, "denied");
    assert_eq!(mode(&c).await, "program", "a denied loosening must not change the mode");

    // Tightening by an agent passes without approval (program → sorar).
    let r = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        c.invoke("settings.set", json!({"key": "permissions.mode", "value": "sorar"}), &agent, Door::Http),
    )
    .await
    .expect("tightening must not wait for approval");
    r.unwrap();
    assert_eq!(mode(&c).await, "sorar");

    // settings.reset from sorar goes to the default (program): a loosening, so it asks.
    let (c2, a2) = (c.clone(), agent.clone());
    let task = tokio::spawn(async move {
        c2.invoke("settings.reset", json!({"key": "permissions.mode"}), &a2, Door::Http).await
    });
    let id = next_approval(&mut events).await;
    c.invoke("approval.respond", json!({"approval_id": id, "approve": false}), &user(), Door::Http).await.unwrap();
    assert_eq!(task.await.unwrap().unwrap_err().code, "denied");
    assert_eq!(mode(&c).await, "sorar");

    // settings.undo of the tightening would loosen: it asks too; approved, it runs.
    let (c2, a2) = (c.clone(), agent.clone());
    let task = tokio::spawn(async move { c2.invoke("settings.undo", json!({}), &a2, Door::Http).await });
    let id = next_approval(&mut events).await;
    c.invoke("approval.respond", json!({"approval_id": id, "approve": true}), &user(), Door::Http).await.unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(mode(&c).await, "program");

    // From duzenleme-serbest (where settings writes are free) an agent going to tam still asks.
    c.invoke("settings.set", json!({"key": "permissions.mode", "value": "program"}), &user(), Door::Http).await.unwrap();
    let (c2, a2) = (c.clone(), agent.clone());
    let task = tokio::spawn(async move {
        c2.invoke("settings.set", json!({"key": "permissions.mode", "value": "tam"}), &a2, Door::Http).await
    });
    let id = next_approval(&mut events).await;
    c.invoke("approval.respond", json!({"approval_id": id, "approve": false}), &user(), Door::Http).await.unwrap();
    assert_eq!(task.await.unwrap().unwrap_err().code, "denied");
    assert_eq!(mode(&c).await, "program");

    // The user loosens directly.
    c.invoke("settings.set", json!({"key": "permissions.mode", "value": "tam"}), &user(), Door::Http).await.unwrap();
    assert_eq!(mode(&c).await, "tam");
}

/// Karar 8: size words ("boyut", "büyüt", "küçük", "size", "bigger", "small") put
/// terminal.font_size first; without them the font family query keeps terminal.font_family first.
#[tokio::test]
async fn search_ranks_the_expected_record_first() {
    let c = core();
    let cases = [
        // Turkish
        ("terminal yazı tipi boyutu", "terminal.font_size"),
        ("yazıları büyüt", "terminal.font_size"),
        ("terminaldeki yazı çok küçük", "terminal.font_size"),
        ("yazı boyutunu küçült", "terminal.font_size"),
        ("koyu temaya geç", "ui.theme"),
        ("projede yeni terminal aç", "terminal.open"),
        // English
        ("terminal font size", "terminal.font_size"),
        ("make the text bigger", "terminal.font_size"),
        ("the font is too small", "terminal.font_size"),
        ("switch to dark theme", "ui.theme"),
        ("open a new terminal", "terminal.open"),
        ("undo the last setting change", "settings.undo"),
        // Adım 2 (şef ve ajanlar): expected first results written before the run.
        ("yardımcı aç", "helper.start"),
        ("hangi model", "agents.claude.tiers"),
        ("kaç ajan açabilirim", "agents.max_running"),
        ("kotam ne", "usage.read"),
        ("open a helper", "helper.start"),
        ("which model does a helper get", "agents.claude.tiers"),
        ("how many agents can I run", "agents.max_running"),
        ("how much quota is left", "usage.read"),
        ("yardımcıyı durdur", "helper.stop"),
        // Adım 5a (ortak karar ve denetim): expected first results written before the run.
        ("iki modele sor", "debate.start"),
        ("bu işi incelet", "review.start"),
        ("şu oturumu izlet", "advisor.attach"),
        ("ask two models and let them debate", "debate.start"),
        ("review this change with several models", "review.start"),
        ("let a second model watch this session", "advisor.attach"),
        // Controls: no size word, the font family stays first.
        ("terminal yazı tipi", "terminal.font_family"),
        ("change the terminal font family", "terminal.font_family"),
    ];
    let mut wrong = Vec::new();
    for (q, expected) in cases {
        let r = c.invoke("command.search", json!({"query": q, "limit": 3}), &user(), Door::Http).await.unwrap();
        let got: Vec<&str> = r["results"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()).collect();
        if got.first() != Some(&expected) {
            wrong.push(format!("{q:?}: expected {expected}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} queries ranked wrong:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

/// Karar 10: the shell choices come from the shells found on this computer (the daemon
/// passes them in; here a fixed list stands in for the probe).
#[tokio::test]
async fn shell_choices_follow_the_found_shells() {
    let found = vec!["powershell".to_string(), "cmd".to_string()];
    let mut b = CoreBuilder::in_memory().unwrap();
    b.restrict_setting_choices("terminal.default_shell", &found);
    b.restrict_param_choices("terminal.open", "shell", &found);
    let c = b.build();

    let d = c.invoke("command.describe", json!({"id": "terminal.default_shell"}), &user(), Door::Http).await.unwrap();
    let allowed: Vec<&str> = d["allowed"].as_array().unwrap().iter().map(|a| a["value"].as_str().unwrap()).collect();
    assert_eq!(allowed, ["powershell", "cmd"], "{d}");
    let e = c
        .invoke("settings.set", json!({"key": "terminal.default_shell", "value": "pwsh"}), &user(), Door::Http)
        .await
        .unwrap_err();
    assert_eq!(e.code, "bad_params");
    c.invoke("settings.set", json!({"key": "terminal.default_shell", "value": "cmd"}), &user(), Door::Http).await.unwrap();
    assert_eq!(c.setting("terminal.default_shell", None), "cmd");

    // A value stored before the shell disappeared falls back to the default.
    c.store
        .setting_write("terminal.default_shell", "", Some(&json!("git-bash")), "user:cli", &orkestra_core::now_rfc3339(), None)
        .unwrap();
    assert_eq!(c.setting("terminal.default_shell", None), "powershell");

    let d = c.invoke("command.describe", json!({"id": "terminal.open"}), &user(), Door::Http).await.unwrap();
    assert_eq!(d["params"]["properties"]["shell"]["enum"], json!(["powershell", "cmd"]), "{d}");
}

/// Han kararı 3: when the core cannot find the calling process (no peer process id), the
/// declared user identity passes ordinary commands, but loosening `permissions.mode` and a
/// destructive command (even with confirm) wait for approval; tightening passes; such a caller
/// cannot approve. A found user (verified) keeps the old rules.
#[tokio::test]
async fn unverified_caller_waits_for_what_an_agent_waits_for() {
    let mut b = CoreBuilder::in_memory().unwrap();
    b.sync_handler("terminal.close", |_c, p| Ok(json!({"closed": p["terminal_id"]})));
    let c = b.build();
    let ghost = user().unverified();
    assert!(ghost.is_unverified() && ghost.is_user() && ghost.as_str() == "user:cli");
    assert!(!Actor::parse("agent:x").unwrap().unverified().is_unverified(), "an agent keeps the agent rules");
    assert!(!user().is_unverified());

    // Ordinary write passes on the declaration.
    c.invoke("settings.set", json!({"key": "terminal.font_size", "value": 17}), &ghost, Door::Http).await.unwrap();
    // Tightening passes.
    c.invoke("settings.set", json!({"key": "permissions.mode", "value": "sorar"}), &ghost, Door::Http).await.unwrap();

    // Loosening waits; the ghost cannot approve it; the user denies; the value stays.
    let mut events = c.subscribe();
    let (c2, g2) = (c.clone(), ghost.clone());
    let task = tokio::spawn(async move {
        c2.invoke("settings.set", json!({"key": "permissions.mode", "value": "tam"}), &g2, Door::Http).await
    });
    let id = next_approval(&mut events).await;
    let list = c.invoke("approval.list", json!({}), &user(), Door::Http).await.unwrap();
    assert_eq!(list["approvals"][0]["identity"], "unverified", "{list}");
    assert_eq!(list["approvals"][0]["actor"], "user:cli", "{list}");
    let e = c.invoke("approval.respond", json!({"approval_id": id, "approve": true}), &ghost, Door::Http).await.unwrap_err();
    assert_eq!(e.code, "denied");
    c.invoke("approval.respond", json!({"approval_id": id, "approve": false}), &user(), Door::Http).await.unwrap();
    assert_eq!(task.await.unwrap().unwrap_err().code, "denied");
    let v = c.invoke("settings.get", json!({"key": "permissions.mode"}), &user(), Door::Http).await.unwrap();
    assert_eq!(v["value"], "sorar");

    // Destructive with confirm still waits; approved by the user it runs.
    let (c3, g3) = (c.clone(), ghost.clone());
    let task = tokio::spawn(async move {
        c3.invoke("terminal.close", json!({"terminal_id": 7, "confirm": true}), &g3, Door::Http).await
    });
    let id = next_approval(&mut events).await;
    c.invoke("approval.respond", json!({"approval_id": id, "approve": true}), &user(), Door::Http).await.unwrap();
    assert_eq!(task.await.unwrap().unwrap()["closed"], 7);
    // Even in "tam" a destructive command from an unknown process waits.
    c.invoke("settings.set", json!({"key": "permissions.mode", "value": "tam"}), &user(), Door::Http).await.unwrap();
    let (c4, g4) = (c.clone(), ghost.clone());
    let task = tokio::spawn(async move { c4.invoke("terminal.close", json!({"terminal_id": 8, "confirm": true}), &g4, Door::Http).await });
    let id = next_approval(&mut events).await;
    c.invoke("approval.respond", json!({"approval_id": id, "approve": false}), &user(), Door::Http).await.unwrap();
    assert_eq!(task.await.unwrap().unwrap_err().code, "denied");

    // A found user: confirm is enough, loosening passes directly.
    c.invoke("terminal.close", json!({"terminal_id": 9, "confirm": true}), &user(), Door::Http).await.unwrap();
}
