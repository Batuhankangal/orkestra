//! Hands (`pc_*` tools) of the agent against the two stand-in servers (127.0.0.1 only; no real model, no real screen).

mod support;

use serde_json::{Value, json};
use support::fake_chat::{FakeChat, Step};
use support::fake_core::{CoreSetup, FakeCore, HandsSetup, start_result};
use support::{Env, read_jsonl, tool_text};

const IMG_NEEDLE: &str = "\"type\":\"image_url\"";
const OLD_NEEDLE: &str = "[eski ekran görüntüsü kaldırıldı]";

/// A small PNG-looking file (the PNG signature + filler) in the environment's working folder.
fn png_file(env: &Env, name: &str) -> String {
    let p = env.work.join(name);
    let mut b = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    b.extend((0u8..30).map(|i| i.wrapping_mul(11)));
    std::fs::write(&p, b).unwrap();
    p.display().to_string()
}

/// Chat + core with the hands feature `enabled`; the model takes images when `vision` is true.
/// `shot` is the PNG path that `pc.screenshot` answers with (None: no image in the answer).
fn setup_hands(name: &str, steps: Vec<Step>, enabled: bool, vision: bool, shot: impl FnOnce(&Env) -> Option<String>) -> (FakeChat, FakeCore, Env) {
    let env = Env::new(name, 1);
    let shot = shot(&env);
    let chat = FakeChat::start(steps, "");
    let mut start = start_result(&chat.url, 64_000, "replace", json!({}));
    start["vision"] = json!(vision);
    let screenshot = match shot {
        Some(p) => json!({ "image": { "id": "i", "path": p, "mime": "image/png", "width": 4, "height": 3, "bytes": 38 }, "text": "4x3 piksel" }),
        None => json!({ "ok": true }),
    };
    let results = vec![("pc.screenshot".to_string(), screenshot), ("pc.tree".to_string(), json!({ "tree": "Pencere > Düğme" }))];
    let core = FakeCore::start_hands(CoreSetup { start, deny: vec![], shell: "cmd".into() }, Some(HandsSetup { enabled, results }));
    env.set_port(core.port);
    (chat, core, env)
}

fn tool_names(req: &Value) -> Vec<String> {
    req["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap().to_string()).collect()
}

// Hands on: the pc tools are in the list with the command's own schema; the call runs in the core as the agent
// and the agent asks no question of its own (no local.tool.gate).
#[test]
fn h01_hands_on_lists_pc_tools_and_runs_them_as_the_agent() {
    let (chat, core, env) = setup_hands("el-acik", vec![Step::call("c1", "pc_tree", json!({"x": "1"})), Step::text("tamam")], true, false, |_| None);
    let (code, out, err) = env.run(&["--prompt", "ekranı oku"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    let names = tool_names(&reqs[0]);
    assert!(names.contains(&"pc_screenshot".to_string()) && names.contains(&"pc_tree".to_string()), "{names:?}");
    assert!(names.contains(&"read".to_string()), "own tools stay");
    let t = reqs[0]["tools"].as_array().unwrap().iter().find(|t| t["function"]["name"] == "pc_tree").unwrap();
    assert_eq!(t["function"]["parameters"]["properties"]["x"]["type"], "string");
    assert!(t["function"]["description"].as_str().unwrap().contains("özet of pc.tree."));
    let calls = core.calls_of("pc.tree");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["params"], json!({"x": "1"}));
    assert!(calls[0]["actor"].as_str().unwrap().starts_with("agent:orkestra-"), "{}", calls[0]["actor"]);
    assert!(tool_text(&reqs[1], "c1").contains("Pencere > Düğme"));
    assert!(core.calls_of("local.tool.gate").is_empty(), "no question of the agent's own for pc tools");
}

// Hands off: no pc_ tool in the list, and a pc_ call is refused as unknown (the core never sees it).
#[test]
fn h02_hands_off_has_no_pc_tools() {
    let (chat, core, env) = setup_hands("el-kapali", vec![Step::call("c1", "pc_tree", json!({})), Step::text("tamam")], false, true, |_| None);
    let (code, out, err) = env.run(&["--prompt", "ekranı oku"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    let names = tool_names(&reqs[0]);
    assert!(!names.iter().any(|n| n.starts_with("pc_")), "{names:?}");
    assert!(names.contains(&"read".to_string()));
    assert!(tool_text(&reqs[1], "c1").contains("bilinmeyen araç"));
    assert!(core.calls_of("pc.tree").is_empty());
}

// Vision model: the screen image goes in the user message after the tool message, as an image_url part.
#[test]
fn h03_vision_model_gets_image_url_after_the_tool_message() {
    let (chat, _core, env) = setup_hands("el-goruntu", vec![Step::call("c1", "pc_screenshot", json!({})), Step::text("gördüm")], true, true, |e| Some(png_file(e, "a.png")));
    let (code, out, err) = env.run(&["--prompt", "ekrana bak"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let second = chat.reqs()[1]["messages"].as_array().unwrap().clone();
    let ti = second.iter().position(|m| m["role"] == "tool").unwrap();
    assert!(!second[ti]["content"].as_str().unwrap().contains("görsel girdi yok"));
    let img = &second[ti + 1];
    assert_eq!(img["role"], "user");
    let parts = img["content"].as_array().unwrap();
    let url = parts.iter().find(|p| p["type"] == "image_url").expect("image_url part")["image_url"]["url"].as_str().unwrap();
    assert!(url.starts_with("data:image/png;base64,iVBORw0KGgo"), "{url}");
    // The session file keeps a reference, not the bytes.
    let lines = read_jsonl(&env.sessions()[0]);
    let rec = lines.iter().find(|l| l["message"]["role"] == "user" && l["message"]["content"].is_array()).unwrap().to_string();
    assert!(rec.contains("orkestra_image") && !rec.contains("iVBORw0KGgo"), "{rec}");
}

// A model without vision: text only, and the result begins with the note.
#[test]
fn h04_model_without_vision_gets_text_and_the_note() {
    let (chat, _core, env) = setup_hands("el-gorsuz", vec![Step::call("c1", "pc_screenshot", json!({})), Step::text("tamam")], true, false, |e| Some(png_file(e, "b.png")));
    let (code, out, err) = env.run(&["--prompt", "ekrana bak"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    assert!(!reqs[1].to_string().contains("image_url"), "no image part for a model without vision");
    let t = tool_text(&reqs[1], "c1");
    assert!(t.starts_with("Bu modelde görsel girdi yok; ekranı okumak için pc_tree (öğe ağacı) kullan."), "{t}");
    assert!(t.contains("4x3 piksel"));
}

// Third image: the oldest is replaced by the placeholder text; the newest two stay whole.
#[test]
fn h05_third_image_replaces_the_oldest_with_a_placeholder() {
    let steps = vec![
        Step::call("c1", "pc_screenshot", json!({})),
        Step::call("c2", "pc_screenshot", json!({})),
        Step::call("c3", "pc_screenshot", json!({})),
        Step::text("bitti"),
    ];
    let (chat, _core, env) = setup_hands("el-uc", steps, true, true, |e| Some(png_file(e, "c.png")));
    let (code, out, err) = env.run(&["--prompt", "üç kez bak"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    assert_eq!(reqs.len(), 4);
    let count = |r: &Value, needle: &str| r["messages"].to_string().matches(needle).count();
    assert_eq!(count(&reqs[2], IMG_NEEDLE), 2, "request 3 holds two images: both whole");
    assert_eq!(count(&reqs[2], OLD_NEEDLE), 0);
    assert_eq!(count(&reqs[3], IMG_NEEDLE), 2, "request 4 holds three images: only the newest two whole");
    assert_eq!(count(&reqs[3], OLD_NEEDLE), 1, "the oldest is a placeholder");
}

// ---------------------------------------------------------------------------------------------
// Browser (`browser_*` tools): the same way as the hands, with the feature `browser`.
// ---------------------------------------------------------------------------------------------

fn setup_browser(name: &str, steps: Vec<Step>, enabled: bool, vision: bool, shot: impl FnOnce(&Env) -> Option<String>) -> (FakeChat, FakeCore, Env) {
    let env = Env::new(name, 1);
    let shot = shot(&env);
    let chat = FakeChat::start(steps, "");
    let mut start = start_result(&chat.url, 64_000, "replace", json!({}));
    start["vision"] = json!(vision);
    let screenshot = match shot {
        Some(p) => json!({ "image": { "id": "i", "path": p, "mime": "image/png", "width": 4, "height": 3, "bytes": 38 }, "text": "4x3 piksel" }),
        None => json!({ "ok": true }),
    };
    // `browser._page_url` is in the guide of the real core too: it must never become a tool.
    let results = vec![
        ("browser._page_url".to_string(), json!({ "url": "" })),
        ("browser.screenshot".to_string(), screenshot),
        ("browser.snapshot".to_string(), json!({ "snapshot": "[e1] button \"Tamam\"" })),
        ("browser.tab.new".to_string(), json!({ "tab": { "id": "t2" } })),
    ];
    let core = FakeCore::start_hands(CoreSetup { start, deny: vec![], shell: "cmd".into() }, Some(HandsSetup { enabled, results }));
    env.set_port(core.port);
    (chat, core, env)
}

// Browser on: the browser tools are listed (the dotted command name becomes underscores), the internal command is not,
// the call runs in the core as the agent and asks no question of its own.
#[test]
fn b01_browser_on_lists_browser_tools_and_runs_them_as_the_agent() {
    let (chat, core, env) = setup_browser("tar-acik", vec![Step::call("c1", "browser_tab_new", json!({"x": "1"})), Step::text("tamam")], true, false, |_| None);
    let (code, out, err) = env.run(&["--prompt", "sayfa aç"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    let names = tool_names(&reqs[0]);
    for want in ["browser_screenshot", "browser_snapshot", "browser_tab_new", "read"] {
        assert!(names.contains(&want.to_string()), "{want} in {names:?}");
    }
    assert!(!names.iter().any(|n| n.contains("page_url")), "the internal command is no tool: {names:?}");
    assert!(!names.iter().any(|n| n.starts_with("pc_")), "no pc tool without pc commands: {names:?}");
    let calls = core.calls_of("browser.tab.new");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["params"], json!({"x": "1"}));
    assert!(calls[0]["actor"].as_str().unwrap().starts_with("agent:orkestra-"), "{}", calls[0]["actor"]);
    assert!(core.calls_of("local.tool.gate").is_empty());
}

// Browser off: no browser_ tool, and a browser_ call is refused as unknown (the core never sees it).
#[test]
fn b02_browser_off_has_no_browser_tools() {
    let (chat, core, env) = setup_browser("tar-kapali", vec![Step::call("c1", "browser_snapshot", json!({})), Step::text("tamam")], false, true, |_| None);
    let (code, out, err) = env.run(&["--prompt", "sayfayı oku"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    let names = tool_names(&reqs[0]);
    assert!(!names.iter().any(|n| n.starts_with("browser_")), "{names:?}");
    assert!(names.contains(&"read".to_string()));
    assert!(tool_text(&reqs[1], "c1").contains("bilinmeyen araç"));
    assert!(core.calls_of("browser.snapshot").is_empty());
}

// The page image of `browser_screenshot` goes to a vision model as an image_url part; without vision it is text with the browser note.
#[test]
fn b03_browser_screenshot_image_follows_the_hands_route() {
    let (chat, _core, env) = setup_browser("tar-goruntu", vec![Step::call("c1", "browser_screenshot", json!({})), Step::text("gördüm")], true, true, |e| Some(png_file(e, "p.png")));
    let (code, out, err) = env.run(&["--prompt", "sayfaya bak"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let second = chat.reqs()[1]["messages"].as_array().unwrap().clone();
    let ti = second.iter().position(|m| m["role"] == "tool").unwrap();
    let parts = second[ti + 1]["content"].as_array().unwrap();
    let url = parts.iter().find(|p| p["type"] == "image_url").expect("image_url part")["image_url"]["url"].as_str().unwrap();
    assert!(url.starts_with("data:image/png;base64,iVBORw0KGgo"), "{url}");

    let (chat, _core, env) = setup_browser("tar-gorsuz", vec![Step::call("c1", "browser_screenshot", json!({})), Step::text("tamam")], true, false, |e| Some(png_file(e, "q.png")));
    let (code, out, err) = env.run(&["--prompt", "sayfaya bak"]);
    assert_eq!(code, 0, "{out}\n{err}");
    let reqs = chat.reqs();
    assert!(!reqs[1].to_string().contains("image_url"));
    let t = tool_text(&reqs[1], "c1");
    assert!(t.starts_with("Bu modelde görsel girdi yok; sayfayı okumak için browser_snapshot"), "{t}");
}
