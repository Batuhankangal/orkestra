//! Adım 4 (MIMARI §11): remote scopes and the agent-always-asks field are registry data, and
//! the core's behavior follows the data.
//! - karar 5: a device paired with full rights (`tam`) passes the access check of EVERY
//!   registry command exactly where the user passes it (no closed list for remote devices).
//! - karar 6: `gor` passes only read commands; `onayla` passes read + answering approvals and
//!   closing news; the refusal is an error with the reason.
//! - karar 12c: every command marked `agent_always_asks` waits for the user's approval when an
//!   agent calls it in the `tam` mode; an unmarked write command does not.

use orkestra_core::{Actor, CoreBuilder, Door, Permission, RemoteScope};
use serde_json::{Value, json};
use std::sync::Arc;

fn core() -> Arc<orkestra_core::Core> {
    let c = CoreBuilder::in_memory().unwrap().build();
    // INT-006: a new install has every feature off (feature_off before the scope rules); this
    // test compares the scope and permission rules over the whole registry, so it turns every
    // feature on first.
    for f in c.features.features.clone() {
        c.write_setting_as(&f.switch, "", Some(&serde_json::json!(true)), "user:cli", None).unwrap();
    }
    c
}

/// The first example's params, with `confirm` for a destructive command (as the user sends it).
fn params_of(spec: &orkestra_core::CommandSpec) -> Value {
    let mut p = spec.examples[0].params.clone();
    if spec.permission == Permission::Destructive {
        p["confirm"] = json!(true);
    }
    p
}

/// Outcome of an access check: passes, refused (error code) or waits for an approval (it has
/// not answered within 300 ms; such a check is left waiting and never approved).
async fn outcome(c: &Arc<orkestra_core::Core>, id: &str, p: &Value, actor: &Actor) -> String {
    match tokio::time::timeout(std::time::Duration::from_millis(300), c.check_access(id, p, actor)).await {
        Ok(Ok(())) => "passes".into(),
        Ok(Err(e)) => format!("refused:{}", e.code),
        Err(_) => "waits".into(),
    }
}

#[tokio::test]
async fn full_device_passes_every_command_like_the_user() {
    let c = core();
    let user = Actor::parse("user:cli").unwrap();
    let phone = Actor::remote("telefon-1a2b", "Telefon", RemoteScope::Tam);
    let mut compared = 0;
    let mut passes = 0;
    let mut problems = Vec::new();
    for spec in c.registry.commands.values() {
        let p = params_of(spec);
        let u = outcome(&c, &spec.id, &p, &user).await;
        let r = outcome(&c, &spec.id, &p, &phone).await;
        compared += 1;
        if u != r || r.contains("scope_denied") {
            problems.push(format!("{}: user {u}, full device {r}", spec.id));
        }
        if r == "passes" {
            passes += 1;
        }
    }
    // Expected before running: every record compared (at least the 57 of adım 3), 0 problems;
    // only agent.permission.ask waits (it waits for every caller, MIMARI §3 rule 4).
    assert!(compared >= 57, "compared {compared}");
    assert_eq!(passes, compared - 1, "every command but agent.permission.ask passes");
    assert!(problems.is_empty(), "the full device differs from the user:\n{}", problems.join("\n"));
}

#[tokio::test]
async fn narrow_scopes_follow_the_registry_field() {
    let c = core();
    let gor = Actor::remote("ekran-1", "Ekran", RemoteScope::Gor);
    let onayla = Actor::remote("onay-1", "Onay", RemoteScope::Onayla);
    let (mut gor_ok, mut gor_no, mut on_ok) = (0, 0, 0);
    for spec in c.registry.commands.values() {
        let p = params_of(spec);
        if spec.id == "agent.permission.ask" {
            // Waits for every caller; its scope (tam) is checked first, so gor is refused at once.
            assert_eq!(c.check_access(&spec.id, &p, &gor).await.unwrap_err().code, "scope_denied");
            gor_no += 1;
            continue;
        }
        let g = c.check_access(&spec.id, &p, &gor).await;
        let o = c.check_access(&spec.id, &p, &onayla).await;
        if spec.remote_scope == RemoteScope::None {
            // device.pair.claim: the one command a not yet paired caller may call.
            assert_eq!(spec.id, "device.pair.claim");
            assert!(g.is_ok() && o.is_ok(), "{}: open to every caller", spec.id);
            let unpaired = c.check_access(&spec.id, &p, &Actor::remote_unpaired()).await;
            assert!(unpaired.is_ok(), "{unpaired:?}");
            continue;
        }
        let is_read = spec.permission == Permission::Read;
        // The field and the definition agree (gör = read commands).
        assert_eq!(spec.remote_scope == RemoteScope::Gor, is_read, "{}", spec.id);
        if is_read {
            assert!(g.is_ok(), "{}: gor must pass a read command: {g:?}", spec.id);
            gor_ok += 1;
        } else {
            let e = g.expect_err(&format!("{}: gor must not pass a {} command", spec.id, spec.permission.as_str()));
            assert_eq!(e.code, "scope_denied", "{}", spec.id);
            assert!(e.message.contains("cannot raise its own scope"), "the reason is written: {}", e.message);
            gor_no += 1;
        }
        if spec.remote_scope <= RemoteScope::Onayla && spec.remote_scope != RemoteScope::None {
            assert!(o.is_ok(), "{}: onayla must pass: {o:?}", spec.id);
            on_ok += 1;
        } else if spec.remote_scope == RemoteScope::Tam {
            assert_eq!(o.unwrap_err().code, "scope_denied", "{}", spec.id);
        }
    }
    assert!(gor_ok > 10 && gor_no > 10, "gor passed {gor_ok}, refused {gor_no}");
    // onayla passes the read commands and the three answer commands (approval.respond, question.answer, ask.answer).
    assert_eq!(on_ok, gor_ok + 3, "onayla passed {on_ok}");
    // Raising one's own scope: a narrow device cannot pair a new (full) device or loosen a setting.
    for actor in [&gor, &onayla] {
        for (id, p) in [("settings.set", json!({"key": "permissions.mode", "value": "tam"})), ("settings.set", json!({"key": "ui.theme", "value": "light"}))] {
            let e = c.invoke(id, p, actor, Door::Http).await.unwrap_err();
            assert_eq!(e.code, "scope_denied", "{e:?}");
        }
    }
    // A declared string never becomes a remote device.
    assert!(Actor::parse("remote:telefon").is_err());
}

#[tokio::test]
async fn onayla_device_answers_an_approval_and_gor_cannot() {
    let c = core();
    let mut events = c.subscribe();
    let agent = Actor::parse("agent:42").unwrap();
    // app.shutdown is destructive: an agent waits for the user's approval.
    let c2 = c.clone();
    let wait = tokio::spawn(async move { c2.invoke("settings.set", json!({"key": "permissions.mode", "value": "tam"}), &agent, Door::Http).await });
    let id = loop {
        let ev = events.recv().await.unwrap();
        if ev.kind == "approval.requested" {
            break ev.data["approval_id"].as_str().unwrap().to_string();
        }
    };
    let gor = Actor::remote("ekran-1", "Ekran", RemoteScope::Gor);
    let e = c.invoke("approval.respond", json!({"approval_id": id, "approve": true}), &gor, Door::Http).await.unwrap_err();
    assert_eq!(e.code, "scope_denied");
    let onayla = Actor::remote("onay-1", "Onay", RemoteScope::Onayla);
    c.invoke("approval.respond", json!({"approval_id": id, "approve": true}), &onayla, Door::Http).await.unwrap();
    assert!(wait.await.unwrap().is_ok(), "the agent's change went through after the device approved");
    // The second answer to the same approval is refused.
    let e = c.invoke("approval.respond", json!({"approval_id": id, "approve": false}), &onayla, Door::Http).await.unwrap_err();
    assert_eq!(e.code, "not_found");
    // The log names the device.
    let ev = c.invoke("events.list", json!({"command_id": "approval.respond", "limit": 5}), &Actor::parse("user:cli").unwrap(), Door::Http).await.unwrap();
    let rows = ev["events"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["actor"] == "remote:onay-1" && r["data"]["device_name"] == "Onay"), "{ev}");
}

#[tokio::test]
async fn agent_always_asks_field_matches_the_behavior() {
    let c = core();
    let user = Actor::parse("user:cli").unwrap();
    c.invoke("settings.set", json!({"key": "permissions.mode", "value": "tam"}), &user, Door::Http).await.unwrap();
    c.invoke("settings.set", json!({"key": "permissions.approval_timeout_s", "value": 1}), &user, Door::Http).await.unwrap_or_default();
    let marked = orkestra_core::agent_always_asks(&c.registry);
    // Expected before running: the three of adım 3.
    assert_eq!(marked, vec!["kit.restore".to_string(), "kit.sync".to_string(), "usage.limit_clear".to_string()]);
    let agent = Actor::parse("agent:7").unwrap();
    for spec in c.registry.commands.values().filter(|s| s.permission != Permission::Read) {
        let mut events = c.subscribe();
        let p = params_of(spec);
        let c2 = c.clone();
        let (id, a) = (spec.id.clone(), agent.clone());
        let task = tokio::spawn(async move { c2.check_access(&id, &p, &a).await });
        // An approval request appears within 300 ms or not at all.
        let asked = tokio::time::timeout(std::time::Duration::from_millis(300), async {
            loop {
                let ev = events.recv().await.unwrap();
                if ev.kind == "approval.requested" && ev.data["command_id"] == spec.id.as_str() {
                    return ev.data["approval_id"].as_str().unwrap().to_string();
                }
            }
        })
        .await;
        let waited = match asked {
            Ok(aid) => {
                c.invoke("approval.respond", json!({"approval_id": aid, "approve": false}), &user, Door::Http).await.unwrap();
                true
            }
            Err(_) => false,
        };
        let _ = task.await;
        // In `tam`, only agent.permission.ask and the marked commands wait for an agent.
        let expected = spec.agent_always_asks || spec.id == "agent.permission.ask";
        assert_eq!(waited, expected, "{}: field agent_always_asks = {}, waited = {waited}", spec.id, spec.agent_always_asks);
    }
}

/// INT-006, taşınan gözlem (c): for an advisor session the access rules come before the
/// parameter check: a closed command with wrong parameters is `denied`, not `bad_params`
/// (the order in `invoke_inner`: scope, advisor, feature, schema, permission).
#[tokio::test]
async fn advisor_is_denied_before_its_params_are_checked() {
    let c = core();
    let advisor = Actor::advisor_terminal(7);
    let user = Actor::parse("user:cli").unwrap();
    let mut compared = 0;
    for spec in c.registry.commands.values().filter(|s| !s.advisor_allowed) {
        let bad = json!({ "zz_bilinmeyen": [1, 2, 3] });
        let a = outcome(&c, &spec.id, &bad, &advisor).await;
        assert_eq!(a, "refused:denied", "{}: advisor with wrong params", spec.id);
        compared += 1;
    }
    assert!(compared >= 20, "compared {compared}");
    // The same wrong params from the user reach the schema check (positive control).
    assert_eq!(outcome(&c, "settings.set", &json!({ "zz_bilinmeyen": 1 }), &user).await, "refused:bad_params");
}

/// INT-006 (§14.1): a closed feature's command answers `feature_off` before its parameters are
/// checked, with the command that turns the feature on; a core command is never `feature_off`.
#[tokio::test]
async fn closed_feature_answers_before_params() {
    let c = CoreBuilder::in_memory().unwrap().build();
    let user = Actor::parse("user:cli").unwrap();
    let mut closed = 0;
    for spec in c.registry.commands.values() {
        let r = c.check_access(&spec.id, &json!({ "zz_bilinmeyen": 1 }), &user).await;
        match c.features.feature_of(&spec.id) {
            Some(f) => {
                let e = r.expect_err(&spec.id);
                assert_eq!(e.code, "feature_off", "{}", spec.id);
                assert_eq!(e.enable.as_deref(), Some(orkestra_core::features::enable_command(&f.name).as_str()), "{}", spec.id);
                closed += 1;
            }
            None => assert!(r.as_ref().err().is_none_or(|e| e.code != "feature_off"), "{} is core: {r:?}", spec.id),
        }
    }
    assert!(closed >= 30, "compared {closed}");
}
