//! INT-008 (ajan araçları): `ask.*` (soru kartı) ve `task.*` (görev listesi). Hiçbir gerçek ajan programı, site ya da
//! ağ yoktur: "ajan" çağrısı, açılmış sahte ajan terminalinin kimliğiyle (`agent:<terminal>`) yapılır.
//! Her sınamanın kendi veri klasörü ve çekirdeği vardır. Beklenen değerler çalıştırmadan önce yazılıdır.

use futures_util::{SinkExt, StreamExt};
use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

fn run<F, Fut>(tag: &str, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let p = std::env::temp_dir().join(format!("orkestra-ajanarac-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&p).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(body(p.clone()));
    rt.shutdown_timeout(Duration::from_secs(15));
    let _ = std::fs::remove_dir_all(&p);
}

fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fake.toml"), "name = \"fake\"\ntitle = \"Fake agent\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo agent-ok\"]\n").unwrap();
    dir
}

async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap()
}

fn on(r: &Running) {
    r.core.write_setting_as("agent_tools.enabled", "", Some(&json!(true)), "user:cli", None).unwrap();
}

async fn post(r: &Running, id: &str, params: Value, actor: &str) -> Value {
    let (port, token, id, actor) = (r.port, r.token.clone(), id.to_string(), actor.to_string());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
        let mut resp = agent
            .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": actor }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
    })
    .await
    .unwrap()
}

async fn ok(r: &Running, id: &str, params: Value) -> Value {
    let v = post(r, id, params.clone(), "user:cli").await;
    assert_eq!(v["ok"], true, "{id} {params} → {v}");
    v["result"].clone()
}

async fn err(r: &Running, id: &str, params: Value) -> Value {
    let v = post(r, id, params.clone(), "user:cli").await;
    assert_eq!(v["ok"], false, "{id} {params} must fail → {v}");
    v["error"].clone()
}

async fn as_agent_ok(r: &Running, tid: u64, id: &str, params: Value) -> Value {
    let v = post(r, id, params.clone(), &format!("agent:{tid}")).await;
    assert_eq!(v["ok"], true, "agent {tid} {id} {params} → {v}");
    v["result"].clone()
}

async fn as_agent_err(r: &Running, tid: u64, id: &str, params: Value) -> Value {
    let v = post(r, id, params.clone(), &format!("agent:{tid}")).await;
    assert_eq!(v["ok"], false, "agent {tid} {id} {params} must fail → {v}");
    v["error"].clone()
}

async fn launch(r: &Running) -> u64 {
    ok(r, "agent.launch", json!({ "program": "fake" })).await["terminal"]["id"].as_u64().unwrap()
}

/// Bir ajan çağrısı arka planda koşar (soru cevap bekler).
fn spawn_agent_call(r: &Running, tid: u64, id: &str, params: Value) -> tokio::task::JoinHandle<Value> {
    let (port, token, id, actor) = (r.port, r.token.clone(), id.to_string(), format!("agent:{tid}"));
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
        let mut resp = agent
            .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": id, "params": params, "actor": actor }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
    })
}

async fn until<F: Fn() -> bool>(what: &str, secs: u64, f: F) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn first_ask(r: &Running) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let l = ok(r, "ask.list", json!({})).await;
        if let Some(a) = l["asks"].as_array().and_then(|a| a.first()) {
            return a.clone();
        }
        assert!(Instant::now() < deadline, "no pending question appeared");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn tree_node(r: &Running, tid: u64) -> Value {
    let t = ok(r, "tree.show", json!({})).await;
    let mut all = vec![];
    fn walk(v: &Value, out: &mut Vec<Value>) {
        match v {
            Value::Object(m) => {
                if m.get("kind").is_some() && m.get("terminal_id").is_some() {
                    out.push(v.clone());
                }
                m.values().for_each(|x| walk(x, out));
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    walk(&t, &mut all);
    all.into_iter().find(|n| n["terminal_id"].as_u64() == Some(tid) && n["kind"] != "advisor").unwrap_or_else(|| panic!("terminal {tid} not in the tree: {t}"))
}

const ALL: &[&str] = &["ask.user", "ask.list", "ask.answer", "task.list", "task.set", "task.update", "task.clear"];

// ---------------------------------------------------------------------------------------------

/// Beklenen: kapalıyken yedi komutun hepsi `feature_off` (açma komutu `agent_tools` adını taşır); ağaçta `tasks` ve `ask`
/// alanı yok; `feature.list` `agent_tools` satırını `enabled: false` ve `["ask.*","task.*"]` ile gösterir; açınca komutlar çalışır.
#[test]
fn off_answers_feature_off_and_shows_nothing() {
    run("kapali", |home| async move {
        let r = start(&home).await;
        let a = launch(&r).await;
        for id in ALL {
            let e = err(&r, id, json!({ "question": "x", "ask_id": "x", "answer": "x", "items": [], "id": "1" })).await;
            assert_eq!(e["code"], "feature_off", "{id}: {e}");
            assert!(e["enable"].as_str().unwrap_or("").contains("agent_tools"), "{id}: {e}");
        }
        let n = tree_node(&r, a).await;
        assert!(n.get("tasks").is_none() && n.get("ask").is_none(), "{n}");
        let list = ok(&r, "feature.list", json!({})).await;
        let f = list["features"].as_array().unwrap().iter().find(|f| f["name"] == "agent_tools").expect("agent_tools is in feature.list").clone();
        assert_eq!((f["enabled"].clone(), f["commands"].clone()), (json!(false), json!(["ask.*", "task.*"])), "{f}");
        // Yeni kurulumda kapalı gelir: ayarın varsayılanı false.
        assert_eq!(ok(&r, "settings.get", json!({ "key": "agent_tools.enabled" })).await["value"], json!(false));
        on(&r);
        assert_eq!(ok(&r, "ask.list", json!({})).await["asks"], json!([]));
        let g = ok(&r, "guide.render", json!({ "topic": "ask" })).await;
        assert!(g["markdown"].as_str().unwrap().contains("`ask.user`"), "{g}");
        r.stop().await;
    });
}

/// Beklenen: ajan `ask.user` ile iki seçenekli soru açar; `ask.requested` olayı gelir; `ask.list` kartı gösterir; ağaçta
/// düğüm durumu `asking` ve `ask.question` dolu; yanlış cevap `bad_params` verir ve soru açık kalır; ajan kendi sorusunu
/// cevaplayamaz (`denied`); kullanıcı doğru cevabı verince ajanın çağrısı `answer: "b"` ile döner; ikinci cevap `not_found`;
/// ağaç eski durumuna döner; `ask.resolved` olayı cevap metnini taşımaz.
#[test]
fn ask_flow_card_tree_answer_and_second_answer() {
    run("soru", |home| async move {
        let r = start(&home).await;
        on(&r);
        let a = launch(&r).await;
        let mut rx = r.core.subscribe();
        let call = spawn_agent_call(&r, a, "ask.user", json!({ "question": "Hangi dal?", "options": ["a", "b"] }));
        let card = first_ask(&r).await;
        let id = card["ask_id"].as_str().unwrap().to_string();
        assert_eq!((card["question"].clone(), card["options"].clone(), card["multi"].clone(), card["terminal_id"].clone()), (json!("Hangi dal?"), json!(["a", "b"]), json!(false), json!(a)), "{card}");
        let mut requested = false;
        while let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            if ev.kind == "ask.requested" && ev.data["ask_id"] == json!(id) {
                requested = true;
                break;
            }
        }
        assert!(requested, "no ask.requested event");
        let n = tree_node(&r, a).await;
        assert_eq!((n["state"].clone(), n["ask"]["question"].clone()), (json!("asking"), json!("Hangi dal?")), "{n}");
        let tree = ok(&r, "tree.show", json!({})).await;
        assert!(tree["counts"]["waiting"].as_u64().unwrap() >= 1, "an asking node counts as waiting: {}", tree["counts"]);
        // Yanlış cevap soruyu kapatmaz.
        let e = err(&r, "ask.answer", json!({ "ask_id": id, "answer": "z" })).await;
        assert_eq!(e["code"], "bad_params", "{e}");
        assert_eq!(ok(&r, "ask.list", json!({})).await["asks"].as_array().unwrap().len(), 1);
        // Ajan kendi sorusunu cevaplayamaz.
        let e = as_agent_err(&r, a, "ask.answer", json!({ "ask_id": id, "answer": "b" })).await;
        assert_eq!(e["code"], "denied", "{e}");
        assert_eq!(ok(&r, "ask.list", json!({})).await["asks"].as_array().unwrap().len(), 1, "an agent answer must not close the card");
        ok(&r, "ask.answer", json!({ "ask_id": id, "answer": "b" })).await;
        let v = call.await.unwrap();
        assert_eq!((v["ok"].clone(), v["result"]["answer"].clone()), (json!(true), json!("b")), "{v}");
        assert_eq!(err(&r, "ask.answer", json!({ "ask_id": id, "answer": "a" })).await["code"], "not_found");
        let n = tree_node(&r, a).await;
        assert!(n.get("ask").is_none() && n["state"] != "asking", "{n}");
        let mut resolved = None;
        while let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
            if ev.kind == "ask.resolved" {
                resolved = Some(ev.data.clone());
            }
        }
        let resolved = resolved.expect("no ask.resolved event");
        assert_eq!(resolved["answered"], json!(true), "{resolved}");
        assert!(!resolved.to_string().contains("\"b\""), "the answer text must not enter the event: {resolved}");
        r.stop().await;
    });
}

/// Beklenen: seçeneksiz soru serbest metinle cevaplanır (metin kırpılır, boş cevap `bad_params`); `multi` açık soru
/// listeyle ya da `;` ayrılmış metinle cevaplanır ve cevap bir liste olarak döner; `multi` seçeneksizken sessizce kapanır.
#[test]
fn free_text_and_multi_answers() {
    run("serbest", |home| async move {
        let r = start(&home).await;
        on(&r);
        let a = launch(&r).await;
        let call = spawn_agent_call(&r, a, "ask.user", json!({ "question": "Ad ne olsun?" }));
        let card = first_ask(&r).await;
        assert_eq!(card["options"], json!([]));
        let id = card["ask_id"].as_str().unwrap();
        assert_eq!(err(&r, "ask.answer", json!({ "ask_id": id, "answer": "   " })).await["code"], "bad_params");
        ok(&r, "ask.answer", json!({ "ask_id": id, "answer": "  rapor-1  " })).await;
        assert_eq!(call.await.unwrap()["result"]["answer"], json!("rapor-1"));

        let call = spawn_agent_call(&r, a, "ask.user", json!({ "question": "Hangileri?", "options": ["x", "y", "z"], "multi": true }));
        let card = first_ask(&r).await;
        assert_eq!(card["multi"], json!(true));
        let id = card["ask_id"].as_str().unwrap();
        assert_eq!(err(&r, "ask.answer", json!({ "ask_id": id, "answer": ["x", "q"] })).await["code"], "bad_params");
        ok(&r, "ask.answer", json!({ "ask_id": id, "answer": "x; z" })).await;
        assert_eq!(call.await.unwrap()["result"]["answer"], json!(["x", "z"]));

        // Kötü girdiler.
        assert_eq!(as_agent_err(&r, a, "ask.user", json!({ "question": "  " })).await["code"], "bad_params");
        assert_eq!(as_agent_err(&r, a, "ask.user", json!({ "question": "q", "options": ["a", "a"] })).await["code"], "bad_params");
        assert_eq!(as_agent_err(&r, a, "ask.user", json!({ "question": "q", "options": ["a;b"] })).await["code"], "bad_params");
        let b = launch(&r).await;
        assert_eq!(as_agent_err(&r, a, "ask.user", json!({ "question": "q", "terminal_id": b })).await["code"], "denied", "an agent asks only for its own session");
        r.stop().await;
    });
}

/// Beklenen: süre dolunca `ask.user` `timeout` hatası verir (cevap alanı yok), bekleyen liste boşalır, `ask.resolved`
/// olayı `reason: "timeout"` taşır ve ağaç durumu eski haline döner. Süre sahte: 300 ms.
#[test]
fn timeout_is_an_error_not_an_invented_answer() {
    run("sure", |home| async move {
        let r = start(&home).await;
        on(&r);
        let a = launch(&r).await;
        *r.daemon.tools.test_timeout_ms.lock().unwrap() = Some(300);
        let mut rx = r.core.subscribe();
        let t0 = Instant::now();
        let v = post(&r, "ask.user", json!({ "question": "Var mısın?" }), &format!("agent:{a}")).await;
        assert!(t0.elapsed() < Duration::from_secs(5), "the wait must end with the test timeout");
        assert_eq!((v["ok"].clone(), v["error"]["code"].clone()), (json!(false), json!("timeout")), "{v}");
        assert!(v.get("result").map(|x| x.is_null()).unwrap_or(true), "no invented answer: {v}");
        assert_eq!(r.daemon.tools.pending_asks(), 0);
        assert_eq!(ok(&r, "ask.list", json!({})).await["asks"], json!([]));
        let mut reason = None;
        while let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
            if ev.kind == "ask.resolved" {
                reason = ev.data["reason"].as_str().map(str::to_string);
            }
        }
        assert_eq!(reason.as_deref(), Some("timeout"));
        assert!(tree_node(&r, a).await.get("ask").is_none());
        r.stop().await;
    });
}

/// Beklenen: oturum kapanınca bekleyen sorusu `cancelled` hatasıyla biter; özellik kapanınca bekleyen soru da öyle.
#[test]
fn closing_the_session_or_the_feature_cancels_the_question() {
    run("iptal", |home| async move {
        let r = start(&home).await;
        on(&r);
        let a = launch(&r).await;
        let call = spawn_agent_call(&r, a, "ask.user", json!({ "question": "Sürsün mü?" }));
        first_ask(&r).await;
        ok(&r, "terminal.close", json!({ "terminal_id": a, "confirm": true })).await;
        let v = call.await.unwrap();
        assert_eq!(v["error"]["code"], json!("cancelled"), "{v}");
        until("list empty after close", 5, || r.daemon.tools.pending_asks() == 0).await;

        let b = launch(&r).await;
        let call = spawn_agent_call(&r, b, "ask.user", json!({ "question": "Sürsün mü?" }));
        first_ask(&r).await;
        ok(&r, "feature.disable", json!({ "name": "agent_tools" })).await;
        let v = call.await.unwrap();
        assert_eq!(v["error"]["code"], json!("cancelled"), "{v}");
        assert_eq!(r.daemon.tools.pending_asks(), 0);
        r.stop().await;
    });
}

/// Beklenen (görev listesi): `task.set` üç öğe (ikisi `suruyor`) yazar → cevapta `warnings` boş değil, ikinci `suruyor`
/// `bekliyor` olur; ağaç `tasks: {done:1,total:3,current:"…"}`; `task.update` bitti/sürüyor geçişinde tek süren kalır;
/// olmayan öğe `not_found`; ajan başka oturumun listesini yazamaz (`denied`) ama kullanıcı `terminal_id` ile yazar; `task.clear`
/// listeyi ve ağaç alanını siler.
#[test]
fn task_list_set_update_tree_and_clear() {
    run("gorev", |home| async move {
        let r = start(&home).await;
        on(&r);
        let a = launch(&r).await;
        let b = launch(&r).await;
        let set = as_agent_ok(
            &r,
            a,
            "task.set",
            json!({ "items": [{ "text": "Oku", "status": "bitti" }, { "id": "x2", "text": "Yaz", "status": "suruyor" }, { "text": "Sına", "status": "suruyor" }] }),
        )
        .await;
        assert_eq!((set["done"].clone(), set["total"].clone(), set["current"].clone()), (json!(1), json!(3), json!("Yaz")), "{set}");
        assert_eq!(set["items"][2]["status"], json!("bekliyor"), "{set}");
        assert!(!set["warnings"].as_array().unwrap().is_empty(), "{set}");
        assert_eq!(set["items"][1]["id"], json!("x2"));
        assert_eq!(set["items"][2]["id"], json!("3"), "an empty id is the position");
        let n = tree_node(&r, a).await;
        assert_eq!(n["tasks"], json!({ "done": 1, "total": 3, "current": "Yaz" }), "{n}");
        assert!(tree_node(&r, b).await.get("tasks").is_none(), "another session shows nothing");
        // Güncelleme: `3` sürüyor olunca `x2` bekliyor olur; sonra `3` biter.
        let u = as_agent_ok(&r, a, "task.update", json!({ "id": "3", "status": "suruyor" })).await;
        assert_eq!((u["item"]["status"].clone(), u["current"].clone(), u["done"].clone()), (json!("suruyor"), json!("Sına"), json!(1)), "{u}");
        let l = as_agent_ok(&r, a, "task.list", json!({})).await;
        assert_eq!(l["items"][1]["status"], json!("bekliyor"), "{l}");
        as_agent_ok(&r, a, "task.update", json!({ "id": "3", "status": "bitti", "text": "Sına (bitti)" })).await;
        assert_eq!(tree_node(&r, a).await["tasks"], json!({ "done": 2, "total": 3, "current": "" }));
        assert_eq!(as_agent_err(&r, a, "task.update", json!({ "id": "nope", "status": "bitti" })).await["code"], "not_found");
        assert_eq!(as_agent_err(&r, a, "task.update", json!({ "id": "3", "status": "bozuk" })).await["code"], "bad_params");
        assert_eq!(as_agent_err(&r, a, "task.set", json!({ "items": [{ "text": "" }] })).await["code"], "bad_params");
        assert_eq!(as_agent_err(&r, a, "task.set", json!({ "items": [{ "id": "1", "text": "a" }, { "id": "1", "text": "b" }] })).await["code"], "bad_params");
        // Başka oturum: ajan yazamaz, kullanıcı yazar.
        assert_eq!(as_agent_err(&r, a, "task.set", json!({ "terminal_id": b, "items": [{ "text": "x" }] })).await["code"], "denied");
        ok(&r, "task.set", json!({ "terminal_id": b, "items": [{ "text": "kullanıcı yazdı" }] })).await;
        assert_eq!(tree_node(&r, b).await["tasks"]["total"], json!(1));
        // Ajan başkasının listesini okuyabilir (salt okuma).
        assert_eq!(as_agent_ok(&r, a, "task.list", json!({ "terminal_id": b })).await["items"][0]["text"], json!("kullanıcı yazdı"));
        let c = as_agent_ok(&r, a, "task.clear", json!({})).await;
        assert_eq!(c["cleared"], json!(3));
        assert!(tree_node(&r, a).await.get("tasks").is_none());
        assert_eq!(as_agent_ok(&r, a, "task.list", json!({})).await["total"], json!(0));
        r.stop().await;
    });
}

/// Beklenen: oturum kapanınca listesi geçmişe kalır (`task.list` `closed: true`, öğeler aynı); `task.keep_closed` kapalıyken
/// geçmişe kalmaz (liste boş, `closed: false`).
#[test]
fn closed_session_list_goes_to_history_by_setting() {
    run("gecmis", |home| async move {
        let r = start(&home).await;
        on(&r);
        let a = launch(&r).await;
        as_agent_ok(&r, a, "task.set", json!({ "items": [{ "text": "bir", "status": "bitti" }, { "text": "iki" }] })).await;
        ok(&r, "terminal.close", json!({ "terminal_id": a, "confirm": true })).await;
        let mut l = Value::Null;
        for _ in 0..100 {
            l = ok(&r, "task.list", json!({ "terminal_id": a })).await;
            if l["closed"] == json!(true) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!((l["closed"].clone(), l["done"].clone(), l["total"].clone()), (json!(true), json!(1), json!(2)), "{l}");
        assert_eq!(l["items"][1]["text"], json!("iki"));

        r.core.write_setting_as("task.keep_closed", "", Some(&json!(false)), "user:cli", None).unwrap();
        let b = launch(&r).await;
        as_agent_ok(&r, b, "task.set", json!({ "items": [{ "text": "x" }] })).await;
        ok(&r, "terminal.close", json!({ "terminal_id": b, "confirm": true })).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let l = ok(&r, "task.list", json!({ "terminal_id": b })).await;
        assert_eq!((l["closed"].clone(), l["total"].clone()), (json!(false), json!(0)), "{l}");
        r.stop().await;
    });
}

/// Beklenen (kusur 6): kullanıcı `terminal_id` vermeden `task.list` çağırınca `bad_params` değil, bütün oturumların listeleri:
/// `lists` dizisinde terminal sırasıyla açık iki oturum (a: 2 öğe, b: 1 öğe) ve kapanmış oturumun geçmişte kalan listesi
/// (c: `closed: true`, 1 öğe); listesi olmayan açık oturum (d) yoktur; `count` 3. Ajan kimliğiyle `terminal_id` olmadan
/// eskisi gibi kendi listesi gelir (`terminal_id` = a, `lists` yok).
#[test]
fn task_list_without_a_terminal_gives_every_session_to_the_user() {
    run("hepsi", |home| async move {
        let r = start(&home).await;
        on(&r);
        let (a, b, c, d) = (launch(&r).await, launch(&r).await, launch(&r).await, launch(&r).await);
        as_agent_ok(&r, a, "task.set", json!({ "items": [{ "text": "a1", "status": "bitti" }, { "text": "a2" }] })).await;
        as_agent_ok(&r, b, "task.set", json!({ "items": [{ "text": "b1", "status": "suruyor" }] })).await;
        as_agent_ok(&r, c, "task.set", json!({ "items": [{ "text": "c1" }] })).await;
        ok(&r, "terminal.close", json!({ "terminal_id": c, "confirm": true })).await;
        for _ in 0..100 {
            if ok(&r, "task.list", json!({ "terminal_id": c })).await["closed"] == json!(true) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let all = ok(&r, "task.list", json!({})).await;
        let lists = all["lists"].as_array().unwrap_or_else(|| panic!("no lists: {all}"));
        let got: Vec<(Value, Value, Value)> = lists.iter().map(|l| (l["terminal_id"].clone(), l["total"].clone(), l["closed"].clone())).collect();
        assert_eq!(got, vec![(json!(a), json!(2), json!(false)), (json!(b), json!(1), json!(false)), (json!(c), json!(1), json!(true))], "{all}");
        assert_eq!(all["count"], json!(3), "{all}");
        assert!(!lists.iter().any(|l| l["terminal_id"] == json!(d)), "{all}");
        let own = as_agent_ok(&r, a, "task.list", json!({})).await;
        assert_eq!((own["terminal_id"].clone(), own.get("lists").is_none()), (json!(a), true), "{own}");
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// Telefon (uzak kapı)
// ---------------------------------------------------------------------------------------------

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn remote_post(addr: &str, auth: Option<String>, id: &str, params: Value) -> Value {
    let (addr, id) = (addr.to_string(), id.to_string());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(10))).build().into();
        let mut req = agent.post(&format!("http://{addr}/v1/invoke"));
        if let Some(a) = auth {
            req = req.header("Authorization", &a);
        }
        let mut resp = req.send_json(json!({ "id": id, "params": params, "actor": "user:cli" })).unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
    })
    .await
    .unwrap()
}

async fn pair(addr: &str, full_auth: &Option<String>, scope: &str, name: &str) -> String {
    let p = remote_post(addr, full_auth.clone(), "device.pair.start", json!({ "scope": scope })).await;
    assert_eq!(p["ok"], true, "{p}");
    let c = remote_post(addr, None, "device.pair.claim", json!({ "code": p["result"]["code"], "name": name })).await;
    assert_eq!(c["ok"], true, "{c}");
    c["result"]["key"].as_str().unwrap().to_string()
}

/// Beklenen (telefon): soru kartı olayı (`ask.requested`) uzak kapıdaki eşleşmiş cihazın olay akışına da gelir; `gor`
/// kapsamlı cihaz `ask.answer` çağıramaz (`scope_denied`) ama `ask.list` okur; `onayla` kapsamlı cihaz cevaplar ve ajanın
/// çağrısı o cevapla döner; kayıtta cevaplayan cihazın adı (`answered_by`) yazar.
#[test]
fn phone_sees_the_card_and_only_an_onayla_device_answers() {
    run("telefon", |home| async move {
        let r = start(&home).await;
        on(&r);
        let port = std::net::TcpListener::bind("127.0.0.2:0").unwrap().local_addr().unwrap().port();
        ok(&r, "settings.set", json!({ "key": "remote.port", "value": port })).await;
        let remote = format!("127.0.0.2:{port}");
        let p = ok(&r, "device.pair.start", json!({ "address": "127.0.0.2" })).await;
        let c = remote_post(&remote, None, "device.pair.claim", json!({ "code": p["code"], "name": "Telefon" })).await;
        let full = Some(format!("Device {}", c["result"]["key"].as_str().unwrap()));
        let gor = pair(&remote, &full, "gor", "Tablet").await;
        let onayla = pair(&remote, &full, "onayla", "Saat").await;

        let mut req = format!("ws://{remote}/v1/ws").into_client_request().unwrap();
        req.headers_mut().insert("Sec-WebSocket-Protocol", format!("orkestra.v1, orkestra.device.{onayla}").parse().unwrap());
        let mut ws: Ws = tokio_tungstenite::connect_async(req).await.unwrap().0;
        ws.send(Message::Text(json!({ "type": "invoke", "req": 1, "id": "events.subscribe", "params": {} }).to_string().into())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;

        let a = launch(&r).await;
        let call = spawn_agent_call(&r, a, "ask.user", json!({ "question": "Telefondan cevapla", "options": ["evet", "hayır"] }));
        let card = first_ask(&r).await;
        let id = card["ask_id"].as_str().unwrap().to_string();
        let mut seen = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !seen {
            let Ok(Some(Ok(m))) = tokio::time::timeout_at(deadline.into(), ws.next()).await else { break };
            if let Message::Text(t) = m {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                seen = v["type"] == "event" && v["event"]["kind"] == "ask.requested" && v["event"]["data"]["ask_id"] == json!(id);
            }
        }
        assert!(seen, "the phone's event stream never got the card");

        let gor_auth = Some(format!("Device {gor}"));
        assert_eq!(remote_post(&remote, gor_auth.clone(), "ask.list", json!({})).await["ok"], true, "a gor device reads the list");
        let denied = remote_post(&remote, gor_auth, "ask.answer", json!({ "ask_id": id, "answer": "evet" })).await;
        assert_eq!(denied["error"]["code"], "scope_denied", "{denied}");
        assert_eq!(ok(&r, "ask.list", json!({})).await["asks"].as_array().unwrap().len(), 1);
        let good = remote_post(&remote, Some(format!("Device {onayla}")), "ask.answer", json!({ "ask_id": id, "answer": "evet" })).await;
        assert_eq!(good["ok"], true, "{good}");
        let v = call.await.unwrap();
        assert_eq!((v["result"]["answer"].clone(), v["result"]["answered_by"].clone()), (json!("evet"), json!("Saat")), "{v}");
        r.stop().await;
    });
}
