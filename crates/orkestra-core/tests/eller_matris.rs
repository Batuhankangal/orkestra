//! INT-008 (eller): the permission matrix of the `pc.*` commands. Four control levels times six
//! actions, for an agent call; the table below was written before the first run (D ajanı).
//! No real hands process: the handlers are fakes. Expected (A = approval card, `-` = no card):
//!
//! | level  | screenshot | click | kill | registry.set | batch[click] | batch[click, registry.delete] |
//! |--------|------------|-------|------|--------------|--------------|-------------------------------|
//! | program| -          | -     | A    | A            | -            | A (one card)                  |
//! | sorar  | -          | A     | A    | A            | A (one card) | A (one card)                  |
//! | kritik | -          | -     | A    | A            | -            | A (one card)                  |
//! | tam    | -          | -     | -    | -            | -            | -                             |

use orkestra_core::{Actor, CoreBuilder, Door};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

fn core() -> Arc<orkestra_core::Core> {
    let mut b = CoreBuilder::in_memory().unwrap();
    for id in ["pc.screenshot", "pc.click", "pc.process.kill", "pc.registry.set", "pc.batch"] {
        let id_owned = id.to_string();
        b.handler(id, move |_c, _p| {
            let id = id_owned.clone();
            async move { Ok(json!({"ran": id})) }
        });
    }
    b.build()
}

fn user() -> Actor {
    Actor::parse("user:cli").unwrap()
}

fn agent() -> Actor {
    Actor::parse("agent:eller-test").unwrap()
}

async fn set(c: &Arc<orkestra_core::Core>, key: &str, value: Value) {
    c.invoke("settings.set", json!({"key": key, "value": value}), &user(), Door::Http).await.unwrap();
}

/// Runs a call and answers every approval card with "approve". Returns the cards that fell
/// (each is the `approval.requested` data) and the call's result.
async fn run(c: &Arc<orkestra_core::Core>, actor: &Actor, id: &str, params: Value) -> (Vec<Value>, Result<Value, orkestra_core::CmdError>) {
    let mut events = c.subscribe();
    let (c2, a2, id2) = (c.clone(), actor.clone(), id.to_string());
    let task = tokio::spawn(async move { c2.invoke(&id2, params, &a2, Door::Http).await });
    let mut cards = Vec::new();
    let res = loop {
        tokio::select! {
            ev = events.recv() => {
                let ev = ev.unwrap();
                if ev.kind == "approval.requested" {
                    let aid = ev.data["approval_id"].as_str().unwrap().to_string();
                    cards.push(ev.data.clone());
                    c.invoke("approval.respond", json!({"approval_id": aid, "approve": true}), &user(), Door::Http).await.unwrap();
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(5)) => { if task.is_finished() { break task.await.unwrap(); } }
        }
    };
    // Drain the events that came while the call finished: a second card would be a bug.
    while let Ok(ev) = events.try_recv() {
        if ev.kind == "approval.requested" {
            cards.push(ev.data.clone());
        }
    }
    (cards, res)
}

fn actions() -> Vec<(&'static str, &'static str, Value)> {
    vec![
        ("screenshot", "pc.screenshot", json!({})),
        ("click", "pc.click", json!({"x": 10, "y": 20})),
        ("kill", "pc.process.kill", json!({"pid": 1234})),
        ("registry.set", "pc.registry.set", json!({"key": "HKCU\\Software\\X", "name": "a", "kind": "string", "value": "b"})),
        ("batch[click]", "pc.batch", json!({"actions": [{"cmd": "pc.click", "x": 1, "y": 2}]})),
        ("batch[click, registry.delete]", "pc.batch", json!({"actions": [{"cmd": "pc.click", "x": 1, "y": 2}, {"action": "registry.delete", "key": "HKCU\\Software\\X"}]})),
    ]
}

/// Expected number of cards per level, in the order of `actions()`.
fn expected(level: &str) -> [usize; 6] {
    match level {
        "program" => [0, 0, 1, 1, 0, 1],
        "sorar" => [0, 1, 1, 1, 1, 1],
        "kritik" => [0, 0, 1, 1, 0, 1],
        "tam" => [0, 0, 0, 0, 0, 0],
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn matrix_of_levels_and_actions_for_an_agent() {
    let c = core();
    set(&c, "hands.enabled", json!(true)).await;
    let mut compared = 0;
    for level in ["program", "sorar", "kritik", "tam"] {
        set(&c, "permissions.mode", json!(level)).await;
        let want = expected(level);
        for (i, (name, id, params)) in actions().into_iter().enumerate() {
            let (cards, res) = run(&c, &agent(), id, params).await;
            assert!(res.is_ok(), "{level} / {name}: the approved call must succeed, got {res:?}");
            assert_eq!(cards.len(), want[i], "{level} / {name}: expected {} card(s), got {}: {cards:?}", want[i], cards.len());
            compared += 1;
        }
    }
    assert_eq!(compared, 24, "every cell of the matrix was compared");
}

#[tokio::test]
async fn the_card_names_the_rule_that_caught_the_action() {
    let c = core();
    set(&c, "hands.enabled", json!(true)).await;
    set(&c, "permissions.mode", json!("kritik")).await;
    let (cards, _) = run(&c, &agent(), "pc.process.kill", json!({"pid": 7})).await;
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["params"]["_critical"]["rule"], "ekran.surec-sonlandir", "{cards:?}");
    assert_eq!(cards[0]["params"]["_critical"]["category"], "ekran");
    // The batch card names the rule of the action inside the batch.
    let (_, params) = (0, actions()[5].2.clone());
    let (cards, _) = run(&c, &agent(), "pc.batch", params).await;
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["params"]["_critical"]["rule"], "ekran.kayit-defteri-yaz", "{cards:?}");
}

#[tokio::test]
async fn the_user_own_call_never_asks() {
    let c = core();
    set(&c, "hands.enabled", json!(true)).await;
    let mut compared = 0;
    for level in ["program", "sorar", "kritik", "tam"] {
        set(&c, "permissions.mode", json!(level)).await;
        for (name, id, params) in actions() {
            let (cards, res) = run(&c, &user(), id, params).await;
            assert!(res.is_ok(), "{level} / {name}: {res:?}");
            assert!(cards.is_empty(), "{level} / {name}: the user's own call asked: {cards:?}");
            compared += 1;
        }
    }
    assert_eq!(compared, 24);
}

#[tokio::test]
async fn a_category_turned_off_does_not_ask() {
    let c = core();
    set(&c, "hands.enabled", json!(true)).await;
    set(&c, "permissions.mode", json!("kritik")).await;
    let (cards, _) = run(&c, &agent(), "pc.process.kill", json!({"pid": 7})).await;
    assert_eq!(cards.len(), 1, "control: with the category on, kill asks");
    set(&c, "permissions.critical.ekran", json!(false)).await;
    let (cards, res) = run(&c, &agent(), "pc.process.kill", json!({"pid": 7})).await;
    assert!(res.is_ok());
    assert!(cards.is_empty(), "the category is off: {cards:?}");
    let (cards, _) = run(&c, &agent(), "pc.batch", actions()[5].2.clone()).await;
    assert!(cards.is_empty(), "the category is off, the batch passes: {cards:?}");
}

#[tokio::test]
async fn a_user_screen_rule_makes_click_ask_at_kritik() {
    let c = core();
    set(&c, "hands.enabled", json!(true)).await;
    set(&c, "permissions.mode", json!("kritik")).await;
    let (cards, _) = run(&c, &agent(), "pc.click", json!({"x": 1, "y": 2})).await;
    assert!(cards.is_empty(), "control: click does not ask without the rule");
    set(&c, "permissions.critical.extra", json!("screen: ^pc\\.click")).await;
    let (cards, res) = run(&c, &agent(), "pc.click", json!({"x": 1, "y": 2})).await;
    assert!(res.is_ok());
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(cards[0]["params"]["_critical"]["rule"], "kullanici.kural");
    // The same rule inside a batch asks once.
    let (cards, _) = run(&c, &agent(), "pc.batch", actions()[4].2.clone()).await;
    assert_eq!(cards.len(), 1, "{cards:?}");
}

#[tokio::test]
async fn the_commands_answer_feature_off_while_hands_is_off() {
    // Hiding from the search, the guide and the MCP list is done by the daemon for every
    // feature by its `commands` patterns (orkestra-daemon/tests/ozellik.rs walks them all).
    let c = core();
    let f = c.features.feature_of("pc.screenshot").expect("pc.* is bound to a feature");
    assert_eq!(f.name, "hands");
    assert_eq!(f.switch, "hands.enabled");
    assert_eq!(c.setting("hands.enabled", None), json!(false), "hands comes off");
    for (_, id, params) in actions() {
        let e = c.invoke(id, params, &user(), Door::Http).await.unwrap_err();
        assert_eq!(e.code, "feature_off", "{id}: {e:?}");
    }
    set(&c, "hands.enabled", json!(true)).await;
    assert!(c.invoke("pc.screenshot", json!({}), &user(), Door::Http).await.is_ok(), "control: on, it runs");
}
