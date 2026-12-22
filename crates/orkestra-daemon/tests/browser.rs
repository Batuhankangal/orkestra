//! INT-008 (tarayıcı kolu): `orkestra-browser` sürecinin çekirdek tarafı. Gerçek program yoktur: yerine
//! küçük bir PowerShell yardımcısı koşar (`BrowserHub.test_command`); hiçbir gerçek tarayıcıya ya da
//! siteye bağlanılmaz. Yardımcı her istek satırını `FAKE_LOG` dosyasına yazar; `browser._page_url`
//! `FAKE_URL` ortam değişkenini verir; `browser.cdp` isteğinde `CRASH` varsa stderr'e yazıp cevapsız
//! kapanır (istek ortasında çökme).
//!
//! Her sınamanın kendi veri klasörü ve kendi çekirdeği vardır. Beklenen değerler çalıştırmadan önce yazılıdır.

use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn run<F, Fut>(tag: &str, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let p = std::env::temp_dir().join(format!("orkestra-tarayici-{tag}-{}", uuid::Uuid::new_v4().simple()));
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

fn log_path(home: &Path) -> PathBuf {
    home.join("fake-requests.log")
}

fn log_lines(home: &Path) -> Vec<String> {
    std::fs::read_to_string(log_path(home)).unwrap_or_default().lines().map(str::to_string).collect()
}

/// Yardımcı program: PowerShell. Cevaplar komuta göre.
fn fake_browser(home: &Path) -> (PathBuf, Vec<String>) {
    let script = home.join("fake-browser.ps1");
    std::fs::write(
        &script,
        r#"$o = [Console]::Out
$o.WriteLine('{"event":"browser.ready","data":{"pid":1}}')
while ($true) {
  $l = [Console]::In.ReadLine()
  if ($l -eq $null) { break }
  if ($env:FAKE_LOG) { Add-Content -Path $env:FAKE_LOG -Value $l }
  $id = 0
  if ($l -match '"id":(\d+)') { $id = $Matches[1] }
  $cmd = ''
  if ($l -match '"cmd":"([^"]+)"') { $cmd = $Matches[1] }
  if ($cmd -eq 'browser.cdp' -and $l -match 'CRASH') { [Console]::Error.WriteLine('KAPANIS-NEDENI'); exit 3 }
  if ($cmd -eq 'browser.batch') { Start-Sleep -Seconds 3 }
  if ($cmd -eq 'browser._page_url') { $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"url":"' + $env:FAKE_URL + '"}}') }
  elseif ($cmd -eq 'browser.status') { $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"running":true,"tabs":1}}') }
  elseif ($cmd -eq 'browser.close') { $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"closed":true}}') }
  else { $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"echo":true}}') }
}
"#,
    )
    .unwrap();
    (PathBuf::from("powershell.exe"), vec!["-NoProfile".into(), "-NonInteractive".into(), "-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), script.display().to_string()])
}

/// Çekirdek + yardımcı program. Özellik hâlâ KAPALI.
async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    *r.daemon.browser.test_command.lock().unwrap() = Some(fake_browser(home));
    let mut env = r.daemon.browser.test_env.lock().unwrap();
    env.push(("FAKE_LOG".into(), log_path(home).display().to_string()));
    env.push(("FAKE_URL".into(), "https://example.com/anasayfa".into()));
    drop(env);
    r
}

fn set_url(r: &Running, url: &str) {
    let mut env = r.daemon.browser.test_env.lock().unwrap();
    env.retain(|(k, _)| k != "FAKE_URL");
    env.push(("FAKE_URL".into(), url.into()));
}

fn set(r: &Running, key: &str, v: Value) {
    r.core.write_setting_as(key, "", Some(&v), "user:cli", None).unwrap();
}

fn on(r: &Running) {
    set(r, "browser.enabled", json!(true));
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

fn alive(pid: u32) -> bool {
    let out = std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
}

fn kill(pid: u32) {
    let _ = std::process::Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).output();
}

async fn until<F: Fn() -> bool>(what: &str, secs: u64, f: F) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn pid_of(r: &Running) -> Option<u32> {
    r.daemon.browser.pid()
}

async fn launch(r: &Running) -> u64 {
    ok(r, "agent.launch", json!({ "program": "fake" })).await["terminal"]["id"].as_u64().unwrap()
}

// ---------------------------------------------------------------------------------------------

/// Beklenen: kapalıyken `browser.status` ve `browser.click` `feature_off` (açma komutu `browser` adını taşır),
/// süreç yok, yardımcı hiç koşmadı; `feature.list` özelliği `enabled: false` ve `browser.*` deseniyle gösterir (MCP ve ajan
/// araçları açılışı buradan sorar). Açınca `enabled: true` olur, açmak süreç başlatmaz, `guide.render browser` komutları sayar.
#[test]
fn off_answers_feature_off_and_shows_nothing() {
    run("kapali", |home| async move {
        let r = start(&home).await;
        for id in ["browser.status", "browser.click", "browser._page_url"] {
            let e = err(&r, id, json!({})).await;
            assert_eq!(e["code"], "feature_off", "{id}: {e}");
            assert!(e["enable"].as_str().unwrap_or("").contains("browser"), "{id}: {e}");
        }
        assert_eq!(pid_of(&r), None);
        assert!(log_lines(&home).is_empty(), "the stand-in ran while the feature was off");
        // MCP ve ajan araçları açılışı `feature.list` ile sorar: kapalıyken `enabled` false, komut deseni `browser.*`.
        let list = ok(&r, "feature.list", json!({})).await;
        let f = list["features"].as_array().unwrap().iter().find(|f| f["name"] == "browser").expect("browser is in feature.list").clone();
        assert_eq!((f["enabled"].clone(), f["commands"].clone()), (json!(false), json!(["browser.*"])), "{f}");
        on(&r);
        let list = ok(&r, "feature.list", json!({})).await;
        assert!(list["features"].as_array().unwrap().iter().any(|f| f["name"] == "browser" && f["enabled"] == true));
        assert_eq!(pid_of(&r), None, "turning the feature on must not start the process");
        let g = ok(&r, "guide.render", json!({ "topic": "browser" })).await;
        assert!(g["markdown"].as_str().unwrap().contains("`browser.click`"), "{g}");
        r.stop().await;
    });
}

/// Beklenen: `browser.status`, `browser.close` ve `browser._page_url` süreç yokken süreç BAŞLATMAZ ve pasif cevap verir
/// (`running` false, `closed` false, `url` boş). `browser.open` süreci başlatır ve isteğe `settings` eklenir:
/// profile orkestra, headless false, idle_minutes 10, payment_pattern varsayılan, download_dir `<home>/downloads`,
/// image_dir `<home>/browser-images`, profile_dir `<home>/browser-profile`, orkestra_home `<home>`.
#[test]
fn status_close_and_page_url_do_not_start_and_the_first_call_does() {
    run("baslat", |home| async move {
        let r = start(&home).await;
        on(&r);
        let v = ok(&r, "browser.status", json!({})).await;
        assert_eq!(v["running"], false, "{v}");
        assert_eq!(ok(&r, "browser.close", json!({})).await["closed"], false);
        assert_eq!(ok(&r, "browser._page_url", json!({})).await["url"], "");
        assert_eq!(pid_of(&r), None, "a passive command started the process");
        assert!(log_lines(&home).is_empty());
        ok(&r, "browser.open", json!({ "url": "https://example.com" })).await;
        assert!(pid_of(&r).is_some());
        let line: Value = serde_json::from_str(log_lines(&home).last().unwrap()).unwrap();
        assert_eq!(line["cmd"], "browser.open");
        let s = &line["settings"];
        let h = home.display().to_string();
        assert_eq!(s["profile"], "orkestra");
        assert_eq!(s["program"], "auto");
        assert_eq!(s["headless"], false);
        assert_eq!(s["idle_minutes"], 10);
        assert_eq!(s["payment_pattern"], "checkout|payment|odeme|billing|kasse|bezahlen");
        assert_eq!(s["image_long_edge"], 1568);
        assert_eq!(s["image_keep_s"], 3600);
        for (k, tail) in [("download_dir", "downloads"), ("image_dir", "browser-images"), ("profile_dir", "browser-profile")] {
            let d = s[k].as_str().unwrap().replace('\\', "/");
            assert!(d.starts_with(&h.replace('\\', "/")) && d.ends_with(tail), "{k} = {d}");
        }
        assert_eq!(s["orkestra_home"].as_str().unwrap().replace('\\', "/"), h.replace('\\', "/"));
        // Changed settings reach the process with the next request.
        set(&r, "browser.profile", json!("kullanici"));
        set(&r, "browser.headless", json!(true));
        set(&r, "browser.download_dir", json!("D:/indirilen"));
        set(&r, "browser.payment_pattern", json!("odeme"));
        ok(&r, "browser.tabs", json!({})).await;
        let line: Value = serde_json::from_str(log_lines(&home).last().unwrap()).unwrap();
        assert_eq!((line["settings"]["profile"].clone(), line["settings"]["headless"].clone(), line["settings"]["download_dir"].clone(), line["settings"]["payment_pattern"].clone()), (json!("kullanici"), json!(true), json!("D:/indirilen"), json!("odeme")));
        r.stop().await;
    });
}

/// Beklenen: boşta (test saati 600 ms) süreç kapanır, sonraki istek yeni süreç (başka pid) başlatır.
#[test]
fn idle_closes_the_process_and_the_next_request_starts_it_again() {
    run("bosta", |home| async move {
        let r = start(&home).await;
        on(&r);
        *r.daemon.browser.test_idle_ms.lock().unwrap() = Some(600);
        ok(&r, "browser.tabs", json!({})).await;
        let first = pid_of(&r).unwrap();
        until("idle close", 20, || pid_of(&r).is_none() && !alive(first)).await;
        // Boşta saati varsayılana döner: yük altında yeni süreç 600 ms içinde yeniden kapanıp denetimi yanıltmasın.
        *r.daemon.browser.test_idle_ms.lock().unwrap() = None;
        ok(&r, "browser.tabs", json!({})).await;
        let second = pid_of(&r).expect("restarted by the request");
        assert_ne!(first, second);
        r.stop().await;
    });
}

/// Beklenen (çökme payı): boşta süreç öldürülür → sonraki istek `browser_crashed` (süreç başlamaz); ondan sonraki istek
/// yeni süreç başlatır. 10 dakika içinde ikinci ölüm → sonraki iki istek `browser_unstable`, süreç yok. Saat 10 dk
/// ilerleyince istek yine süreç başlatır. `feature.disable` + `feature.enable` payı sıfırlar.
#[test]
fn crash_is_reported_then_restarted_then_unstable() {
    run("cokme", |home| async move {
        let r = start(&home).await;
        on(&r);
        ok(&r, "browser.tabs", json!({})).await;
        let p1 = pid_of(&r).unwrap();
        kill(p1);
        until("crash seen", 15, || pid_of(&r).is_none()).await;
        let e = err(&r, "browser.tabs", json!({})).await;
        assert_eq!(e["code"], "browser_crashed", "{e}");
        assert_eq!(pid_of(&r), None, "the notice must not start a process");
        ok(&r, "browser.tabs", json!({})).await;
        let p2 = pid_of(&r).unwrap();
        assert_ne!(p1, p2);
        kill(p2);
        until("second crash seen", 15, || pid_of(&r).is_none()).await;
        for _ in 0..2 {
            let e = err(&r, "browser.tabs", json!({})).await;
            assert_eq!(e["code"], "browser_unstable", "{e}");
            assert_eq!(pid_of(&r), None);
        }
        r.daemon.browser.test_clock_ms.fetch_add(10 * 60_000 + 1000, Ordering::SeqCst);
        ok(&r, "browser.tabs", json!({})).await;
        let p3 = pid_of(&r).unwrap();
        kill(p3);
        until("crash 3 seen", 15, || pid_of(&r).is_none()).await;
        assert_eq!(err(&r, "browser.tabs", json!({})).await["code"], "browser_crashed");
        ok(&r, "browser.tabs", json!({})).await;
        kill(pid_of(&r).unwrap());
        until("crash 4 seen", 15, || pid_of(&r).is_none()).await;
        assert_eq!(err(&r, "browser.tabs", json!({})).await["code"], "browser_unstable");
        ok(&r, "feature.disable", json!({ "name": "browser" })).await;
        ok(&r, "feature.enable", json!({ "name": "browser" })).await;
        ok(&r, "browser.tabs", json!({})).await;
        assert!(pid_of(&r).is_some());
        r.stop().await;
    });
}

/// Beklenen: süreç `browser.cdp` isteğinin ortasında ölür → o istek `browser_crashed` cevabı alır, mesajında
/// `stderr_tail: KAPANIS-NEDENI` vardır; yazan eylem tekrarlanmaz (yardımcının günlüğünde cdp satırı bir kez).
#[test]
fn crash_in_the_middle_of_a_request_does_not_repeat_the_action() {
    run("cokme-icinde", |home| async move {
        let r = start(&home).await;
        on(&r);
        let e = err(&r, "browser.cdp", json!({ "method": "CRASH.now" })).await;
        assert_eq!(e["code"], "browser_crashed", "{e}");
        assert!(e["message"].as_str().unwrap_or("").contains("stderr_tail: KAPANIS-NEDENI"), "{e}");
        until("process gone", 15, || pid_of(&r).is_none()).await;
        let v = ok(&r, "browser.tabs", json!({})).await;
        assert_eq!(v["echo"], true);
        let n = log_lines(&home).iter().filter(|l| l.contains("browser.cdp")).count();
        assert_eq!(n, 1, "the cdp request was repeated");
        r.stop().await;
    });
}

/// Beklenen: `browser.close` süreci de durdurur (pid gider); özellik kapatınca da süreç gider ve komutlar `feature_off` verir;
/// `settings.set browser.enabled false` aynı sonucu verir.
#[test]
fn close_and_turning_the_feature_off_leave_no_process() {
    run("kapat", |home| async move {
        let r = start(&home).await;
        on(&r);
        ok(&r, "browser.tabs", json!({})).await;
        let p1 = pid_of(&r).unwrap();
        assert_eq!(ok(&r, "browser.close", json!({})).await["closed"], true);
        until("process stopped by close", 15, || pid_of(&r).is_none() && !alive(p1)).await;
        ok(&r, "browser.tabs", json!({})).await;
        let p2 = pid_of(&r).unwrap();
        assert_ne!(p1, p2, "the next request starts a new process");
        ok(&r, "feature.disable", json!({ "name": "browser" })).await;
        assert!(!alive(p2), "feature.disable left process {p2}");
        assert_eq!(pid_of(&r), None);
        assert_eq!(err(&r, "browser.tabs", json!({})).await["code"], "feature_off");
        on(&r);
        ok(&r, "browser.tabs", json!({})).await;
        let p3 = pid_of(&r).unwrap();
        ok(&r, "settings.set", json!({ "key": "browser.enabled", "value": false })).await;
        until("process closed by the switch", 15, || !alive(p3)).await;
        r.stop().await;
    });
}

/// Beklenen: sessiz kip açık ve listedeki program çalışırken `browser.tabs` `quiet_mode` verir, süreç başlamaz;
/// `browser.status` yine cevap verir.
#[test]
fn quiet_mode_refuses_the_request() {
    run("sessiz", |home| async move {
        let r = start(&home).await;
        on(&r);
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
        set(&r, "quiet.enabled", json!(true));
        set(&r, "agents.quiet_programs", json!(me));
        assert_eq!(err(&r, "browser.tabs", json!({})).await["code"], "quiet_mode");
        assert_eq!(pid_of(&r), None);
        assert_eq!(ok(&r, "browser.status", json!({})).await["running"], false);
        set(&r, "quiet.enabled", json!(false));
        ok(&r, "browser.tabs", json!({})).await;
        assert!(pid_of(&r).is_some());
        r.stop().await;
    });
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

/// Beklenen (ağaç işareti): `browser.click` çağıran oturum düğümünde `browser: "using"` ve
/// `browser_last: "browser.click ref e12"`; yalnız okuyan komut (`browser.snapshot`) çağıran oturumda ve hiç çağırmayan
/// oturumda alan YOK; test saati 21 sn ilerleyince işaret kalkar; 100 sn ilerlemiş saatte bile süren `browser.batch`
/// işareti geri getirir; özellik kapanınca alan yok. `browser.type` son eylem satırına yazılan metni sızdırmaz
/// (`browser.type 12 karakter`), `browser.action` olayı aynı özeti taşır.
#[test]
fn tree_node_shows_browser_using_for_20_seconds_and_during_a_batch() {
    run("agac", |home| async move {
        let r = start(&home).await;
        on(&r);
        let a = launch(&r).await;
        let b = launch(&r).await;
        let mut rx = r.core.subscribe();
        let actor = format!("agent:{a}");
        let v = post(&r, "browser.snapshot", json!({}), &actor).await;
        assert_eq!(v["ok"], true, "{v}");
        assert!(tree_node(&r, a).await.get("browser").is_none(), "a reading command must not mark");
        let v = post(&r, "browser.click", json!({ "ref": "e12" }), &actor).await;
        assert_eq!(v["ok"], true, "{v}");
        let n = tree_node(&r, a).await;
        assert_eq!((n["browser"].clone(), n["browser_last"].clone()), (json!("using"), json!("browser.click ref e12")), "{n}");
        assert!(tree_node(&r, b).await.get("browser").is_none());
        post(&r, "browser.type", json!({ "text": "gizli parola" }), &actor).await;
        let n = tree_node(&r, a).await;
        assert_eq!(n["browser_last"], "browser.type 12 karakter", "{n}");
        let mut seen = false;
        while let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
            let s = ev.data.to_string();
            assert!(!s.contains("gizli parola") || ev.kind.starts_with("command"), "{} leaked the typed text: {s}", ev.kind);
            if ev.kind == "browser.action" && s.contains("karakter") {
                seen = true;
            }
        }
        assert!(seen, "no browser.action event with the summary");
        r.daemon.browser.test_clock_ms.fetch_add(21_000, Ordering::SeqCst);
        assert!(tree_node(&r, a).await.get("browser").is_none(), "the mark must end after 20 s");
        r.daemon.browser.test_clock_ms.fetch_add(100_000, Ordering::SeqCst);
        let pending = {
            let (port, token, actor) = (r.port, r.token.clone(), actor.clone());
            tokio::task::spawn_blocking(move || {
                let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
                let mut resp = agent
                    .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
                    .header("Authorization", &format!("Bearer {token}"))
                    .send_json(json!({ "id": "browser.batch", "params": { "actions": [{ "cmd": "browser.click", "params": { "ref": "e1" } }] }, "actor": actor }))
                    .unwrap();
                serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
            })
        };
        tokio::time::sleep(Duration::from_millis(1000)).await;
        r.daemon.browser.test_clock_ms.fetch_add(60_000, Ordering::SeqCst);
        assert_eq!(tree_node(&r, a).await["browser"], "using", "a running batch keeps the mark");
        assert_eq!(pending.await.unwrap()["ok"], true);
        assert!(tree_node(&r, a).await.get("browser").is_none(), "the batch is over and the clock is far on");
        r.daemon.browser.test_clock_ms.store(0, Ordering::SeqCst);
        post(&r, "browser.click", json!({ "ref": "e2" }), &actor).await;
        assert_eq!(tree_node(&r, a).await["browser"], "using");
        ok(&r, "feature.disable", json!({ "name": "browser" })).await;
        assert!(tree_node(&r, a).await.get("browser").is_none());
        r.stop().await;
    });
}

// ---------------------------------------------------------------------------------------------
// Kontrol seviyesi (ajan çağrısı)
// ---------------------------------------------------------------------------------------------

async fn agent_call(r: &Running, tid: u64, id: &str, params: Value) -> tokio::task::JoinHandle<Value> {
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

async fn cards(r: &Running) -> Vec<Value> {
    ok(r, "approval.list", json!({})).await["approvals"].as_array().cloned().unwrap_or_default()
}

/// Bir ajan çağrısı; `asks` kart düşmesi gerekip gerekmediğini söyler. (kart sayısı, ilk kart, cevap) döner.
/// Kart `approve` ile cevaplanır. İkinci bir kart düşmemelidir (batch: tek kart).
async fn call_with(r: &Running, tid: u64, id: &str, params: Value, asks: bool, approve: bool) -> (usize, Value, Value) {
    let pending = agent_call(r, tid, id, params.clone()).await;
    let (mut seen, mut first) = (0, Value::Null);
    if asks {
        let deadline = Instant::now() + Duration::from_secs(20);
        let list = loop {
            let l = cards(r).await;
            if !l.is_empty() {
                break l;
            }
            assert!(Instant::now() < deadline, "{id} {params}: no card fell");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        seen = list.len();
        first = list[0].clone();
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(cards(r).await.len(), 1, "{id} {params}: more than one card");
        ok(r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": approve })).await;
    } else {
        // No card must fall while the call runs.
        let deadline = Instant::now() + Duration::from_millis(1500);
        while !pending.is_finished() && Instant::now() < deadline {
            assert!(cards(r).await.is_empty(), "{id} {params}: an unexpected card fell");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let ans = pending.await.unwrap();
    assert!(cards(r).await.is_empty(), "{id} {params}: a card is left over");
    (seen, first, ans)
}

fn rule_of(card: &Value) -> String {
    card["params"]["_critical"]["rule"].as_str().unwrap_or("").to_string()
}

/// Beklenen (seviye × eylem, bir ajan çağrısı; K = bir onay kartı; sayfa ödeme sayfası DEĞİL):
///
/// | seviye  | snapshot (okur) | click (yazar) | upload (kritik) | cookies.delete {all} (kritik) | batch[click, click] |
/// |---------|-----------------|---------------|-----------------|-------------------------------|----------------------|
/// | program | -               | -             | K               | K                             | -                    |
/// | sorar   | -               | K             | K               | K                             | K (tek kart)         |
/// | kritik  | -               | -             | K               | K                             | -                    |
/// | tam     | -               | -             | -               | -                             | -                    |
///
/// Kritik kartlar kural kimliğini taşır: upload `gonderim.tarayici-dosya-yukleme`, çerez
/// `silme.tarayici-tum-cerez-depolama`. Tek çerezi silmek (`all` yok) kritik DEĞİL: `kritik`te kart yok.
/// Reddedilen yükleme yardımcıya gitmez (günlükte upload satırı olmaz).
#[test]
fn control_levels_with_critical_browser_actions() {
    run("seviye", |home| async move {
        let r = start(&home).await;
        on(&r);
        let tid = launch(&r).await;
        let table: [(&str, bool, bool, bool, bool); 4] = [
            // seviye, click, upload, cookies all, batch
            ("program", false, true, true, false),
            ("sorar", true, true, true, true),
            ("kritik", false, true, true, false),
            ("tam", false, false, false, false),
        ];
        let mut uploads = 0;
        for (level, click, upload, all_cookies, batch) in table {
            ok(&r, "control.level.set", json!({ "level": level, "scope": "global" })).await;
            let (n, _, v) = call_with(&r, tid, "browser.snapshot", json!({}), false, true).await;
            assert_eq!((n, v["ok"].clone()), (0, json!(true)), "{level} snapshot: {v}");
            let (n, _, v) = call_with(&r, tid, "browser.click", json!({ "ref": "e1" }), click, true).await;
            assert_eq!((n > 0, v["ok"].clone()), (click, json!(true)), "{level} click: {v}");
            let (n, card, v) = call_with(&r, tid, "browser.upload", json!({ "ref": "e8", "paths": ["C:/Temp/a.txt"] }), upload, true).await;
            assert_eq!((n > 0, v["ok"].clone()), (upload, json!(true)), "{level} upload: {v}");
            if upload && level != "sorar" {
                assert_eq!(rule_of(&card), "gonderim.tarayici-dosya-yukleme", "{card}");
            }
            uploads += 1;
            let (n, card, v) = call_with(&r, tid, "browser.cookies.delete", json!({ "all": true }), all_cookies, true).await;
            assert_eq!((n > 0, v["ok"].clone()), (all_cookies, json!(true)), "{level} cookies all: {v}");
            if all_cookies && level != "sorar" {
                assert_eq!(rule_of(&card), "silme.tarayici-tum-cerez-depolama", "{card}");
                // INT-008 küçük kusur (a): the card shows the rule's own title and category title, not only ids.
                let mark = &card["params"]["_critical"];
                assert_eq!((mark["category"].clone(), mark["rule_title"].clone(), mark["category_title"].clone()), (json!("silme"), json!("Bütün çerezleri ya da depolamayı silme"), json!("Kalıcı silme")), "{card}");
            }
            let (n, _, v) = call_with(&r, tid, "browser.batch", json!({ "actions": [{ "cmd": "browser.click", "params": { "ref": "e1" } }, { "cmd": "browser.click", "params": { "ref": "e2" } }] }), batch, true).await;
            assert_eq!((n > 0, v["ok"].clone()), (batch, json!(true)), "{level} batch: {v}");
            assert_eq!(v["result"]["echo"], true, "{level} batch: {v}");
        }
        let count = |what: &str| log_lines(&home).iter().filter(|l| l.contains(&format!("\"cmd\":\"{what}\""))).count();
        assert_eq!(count("browser.upload"), uploads, "every approved or free upload ran once");
        // Tek çerez: kritik değil, `kritik` seviyesinde kart yok.
        ok(&r, "control.level.set", json!({ "level": "kritik", "scope": "global" })).await;
        let (n, _, v) = call_with(&r, tid, "browser.cookies.delete", json!({ "name": "tema" }), false, true).await;
        assert_eq!((n, v["ok"].clone()), (0, json!(true)), "{v}");
        // `storage.set` ile `clear`: kritik.
        let (n, card, v) = call_with(&r, tid, "browser.storage.set", json!({ "clear": true }), true, true).await;
        assert_eq!((n > 0, v["ok"].clone()), (true, json!(true)), "{v}");
        assert_eq!(rule_of(&card), "silme.tarayici-tum-cerez-depolama");
        // Reddedilen yükleme yardımcıya gitmez.
        let before = count("browser.upload");
        let (_, _, v) = call_with(&r, tid, "browser.upload", json!({ "ref": "e8", "paths": ["C:/Temp/b.txt"] }), true, false).await;
        assert_eq!(v["ok"], false, "{v}");
        assert_eq!(count("browser.upload"), before, "a refused upload reached the program");
        // Kategori kapalıysa sorulmaz.
        set(&r, "permissions.critical.gonderim", json!(false));
        let (n, _, v) = call_with(&r, tid, "browser.upload", json!({ "ref": "e8", "paths": ["C:/Temp/c.txt"] }), false, true).await;
        assert_eq!((n, v["ok"].clone()), (0, json!(true)), "{v}");
        r.stop().await;
    });
}

/// Beklenen (ödeme sayfası; sayfa adresi `https://shop.example/Checkout/step2`, desen varsayılan, büyük küçük harf fark etmez;
/// K = bir kart): `program` ve `kritik` seviyesinde `click`, `fill`, `type`, `key`, `hover` ve içinde `click` olan
/// `browser.batch` tek kart düşürür ve kart `para-hesap.tarayici-odeme-sayfasi` kuralını taşır; `scroll` ve `snapshot` sormaz.
/// `sorar`da çekirdeğin genel kuralı sorar ve kart sayısı 1'dir (çift soru yok). `tam`da hiçbir şey sorulmaz.
/// Adres ödeme sayfası değilse (`https://example.com/anasayfa`) hiçbir seviyede kart yok. `permissions.critical.para-hesap`
/// kapalıysa kart yok. Desen ayardır: `browser.payment_pattern` = `alisveris` yapınca `/checkout/` artık eşleşmez,
/// `/alisveris/` eşleşir. Reddedilen tıklama yardımcıya gitmez.
#[test]
fn payment_page_asks_once_at_critical_levels() {
    run("odeme", |home| async move {
        let r = start(&home).await;
        on(&r);
        let tid = launch(&r).await;
        // Süreç ilk çağrıda başlar (ödeme denetimi için sayfa gerekir).
        ok(&r, "browser.open", json!({})).await;
        set_url(&r, "https://shop.example/Checkout/step2");
        // Sürecin ortamı başlarken alındığı için yeni adresi görmesi adına süreç yeniden başlar.
        ok(&r, "browser.close", json!({})).await;
        ok(&r, "browser.open", json!({})).await;
        let click = || json!({ "ref": "e1" });
        for (level, asks) in [("program", true), ("kritik", true), ("sorar", true), ("tam", false)] {
            ok(&r, "control.level.set", json!({ "level": level, "scope": "global" })).await;
            for (cmd, p) in [("browser.click", click()), ("browser.fill", json!({ "ref": "e2", "value": "x" })), ("browser.type", json!({ "text": "ab" })), ("browser.key", json!({ "key": "Enter" })), ("browser.hover", click())] {
                let (n, card, v) = call_with(&r, tid, cmd, p.clone(), asks, true).await;
                assert_eq!((n > 0, v["ok"].clone()), (asks, json!(true)), "{level} {cmd}: {v}");
                if asks && level != "sorar" {
                    assert_eq!(rule_of(&card), "para-hesap.tarayici-odeme-sayfasi", "{level} {cmd}: {card}");
                }
            }
            let (n, card, v) = call_with(&r, tid, "browser.batch", json!({ "actions": [{ "cmd": "browser.scroll", "params": { "dy": 10 } }, { "cmd": "browser.click", "params": { "ref": "e1" } }] }), asks, true).await;
            assert_eq!((n > 0, v["ok"].clone()), (asks, json!(true)), "{level} batch: {v}");
            if asks && level != "sorar" {
                assert_eq!(rule_of(&card), "para-hesap.tarayici-odeme-sayfasi", "{card}");
            }
            // Ne ödeme eylemidir ne de yazar: kart yok.
            let (n, _, v) = call_with(&r, tid, "browser.snapshot", json!({}), false, true).await;
            assert_eq!((n, v["ok"].clone()), (0, json!(true)), "{level} snapshot: {v}");
            if level != "sorar" {
                let (n, _, v) = call_with(&r, tid, "browser.scroll", json!({ "dy": 5 }), false, true).await;
                assert_eq!((n, v["ok"].clone()), (0, json!(true)), "{level} scroll: {v}");
            }
        }
        // Reddedilen tıklama yardımcıya gitmez.
        ok(&r, "control.level.set", json!({ "level": "kritik", "scope": "global" })).await;
        let count = || log_lines(&home).iter().filter(|l| l.contains("\"cmd\":\"browser.click\"") && l.contains("\"ref\":\"e77\"")).count();
        let (_, _, v) = call_with(&r, tid, "browser.click", json!({ "ref": "e77" }), true, false).await;
        assert_eq!(v["ok"], false, "{v}");
        assert_eq!(count(), 0, "a refused click reached the program");
        // Desen ayardır.
        set(&r, "browser.payment_pattern", json!("alisveris"));
        let (n, _, v) = call_with(&r, tid, "browser.click", click(), false, true).await;
        assert_eq!((n, v["ok"].clone()), (0, json!(true)), "{v}");
        set(&r, "browser.payment_pattern", json!("checkout"));
        // Kategori kapalı: sorulmaz.
        set(&r, "permissions.critical.para-hesap", json!(false));
        let (n, _, v) = call_with(&r, tid, "browser.click", click(), false, true).await;
        assert_eq!((n, v["ok"].clone()), (0, json!(true)), "{v}");
        set(&r, "permissions.critical.para-hesap", json!(true));
        // Ödeme sayfası değil: hiçbir seviyede kart yok.
        set_url(&r, "https://example.com/anasayfa");
        ok(&r, "browser.close", json!({})).await;
        ok(&r, "browser.open", json!({})).await;
        for level in ["program", "kritik"] {
            ok(&r, "control.level.set", json!({ "level": level, "scope": "global" })).await;
            let (n, _, v) = call_with(&r, tid, "browser.click", click(), false, true).await;
            assert_eq!((n, v["ok"].clone()), (0, json!(true)), "{level}: {v}");
        }
        // Kullanıcının kendi çağrısı sorulmaz.
        set_url(&r, "https://shop.example/payment");
        ok(&r, "browser.close", json!({})).await;
        ok(&r, "browser.open", json!({})).await;
        ok(&r, "browser.click", json!({ "ref": "e1" })).await;
        r.stop().await;
    });
}

/// Beklenen (sızıntı): `browser.cookies.set` değeri onay kartında, olay akışında ve günlükte YOKTUR (yalnız ad); yardımcı
/// programa ise tam değer gider. `browser.storage.set` ve `browser.cdp` için de aynı: parametre değerleri görünmez.
#[test]
fn cookie_and_storage_values_stay_out_of_cards_and_events() {
    run("sizinti", |home| async move {
        let r = start(&home).await;
        on(&r);
        let tid = launch(&r).await;
        let mut rx = r.core.subscribe();
        ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "global" })).await;
        let (n, card, v) = call_with(&r, tid, "browser.cookies.set", json!({ "name": "sid", "value": "GIZLI-CEREZ-123", "url": "https://example.com" }), true, true).await;
        assert_eq!((n > 0, v["ok"].clone()), (true, json!(true)), "{v}");
        assert!(!card.to_string().contains("GIZLI-CEREZ-123"), "the card shows the cookie value: {card}");
        assert!(card.to_string().contains("sid"), "the card keeps the name: {card}");
        let (_, card, _) = call_with(&r, tid, "browser.storage.set", json!({ "items": { "anahtar": "GIZLI-DEPO-456" } }), true, true).await;
        assert!(!card.to_string().contains("GIZLI-DEPO-456") && card.to_string().contains("anahtar"), "{card}");
        let (_, card, _) = call_with(&r, tid, "browser.cdp", json!({ "method": "Network.setCookie", "params": { "value": "GIZLI-CDP-789" } }), true, true).await;
        assert!(!card.to_string().contains("GIZLI-CDP-789") && card.to_string().contains("Network.setCookie"), "{card}");
        let (_, card, _) = call_with(&r, tid, "browser.batch", json!({ "actions": [{ "cmd": "browser.cookies.set", "params": { "name": "b", "value": "GIZLI-TOPLU-000" } }] }), true, true).await;
        assert!(!card.to_string().contains("GIZLI-TOPLU-000"), "{card}");
        while let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
            let s = serde_json::to_string(&ev.data).unwrap();
            for secret in ["GIZLI-CEREZ-123", "GIZLI-DEPO-456", "GIZLI-CDP-789", "GIZLI-TOPLU-000"] {
                assert!(!s.contains(secret), "event {} leaked {secret}: {s}", ev.kind);
            }
        }
        // Kayıtlı olay günlüğü (command.invoked, params dahil) de değer taşımaz.
        let stored = ok(&r, "events.list", json!({ "limit": 500 })).await.to_string();
        for secret in ["GIZLI-CEREZ-123", "GIZLI-DEPO-456", "GIZLI-CDP-789", "GIZLI-TOPLU-000"] {
            assert!(!stored.contains(secret), "the stored event log leaked {secret}");
        }
        assert!(stored.contains("browser.cookies.set"), "the call itself is logged");
        // Yardımcı programa tam değer gider (işi bu).
        assert!(log_lines(&home).iter().any(|l| l.contains("GIZLI-CEREZ-123")), "the program never got the cookie value");
        r.stop().await;
    });
}

/// Beklenen (kısıtlı klasör): `permission.restricted_folders` bir klasörü kapsıyorsa o klasördeki dosyayı yükleyen ajan
/// çağrısı (`browser.upload`) ve içinde aynı yolu taşıyan `browser.batch` her seviyede (`tam` dahil) TEK kart düşürür;
/// reddedilince yardımcıya gitmez. Başka klasördeki dosya sormaz.
#[test]
fn restricted_folder_covers_upload_and_the_paths_inside_a_batch() {
    run("kisitli", |home| async move {
        let r = start(&home).await;
        on(&r);
        set(&r, "restricted_folders.enabled", json!(true));
        let secret_dir = home.join("gizli-klasor");
        std::fs::create_dir_all(&secret_dir).unwrap();
        let file = secret_dir.join("a.txt").display().to_string().replace('\\', "/");
        set(&r, "permission.restricted_folders", json!(secret_dir.display().to_string().replace('\\', "/")));
        ok(&r, "control.level.set", json!({ "level": "tam", "scope": "global" })).await;
        let tid = launch(&r).await;
        let count = || log_lines(&home).iter().filter(|l| l.contains(&file)).count();
        let (n, _, v) = call_with(&r, tid, "browser.upload", json!({ "ref": "e1", "paths": [file.clone()] }), true, false).await;
        assert_eq!((n > 0, v["ok"].clone()), (true, json!(false)), "{v}");
        assert_eq!(count(), 0, "a refused upload reached the program");
        let (n, _, v) = call_with(&r, tid, "browser.batch", json!({ "actions": [{ "cmd": "browser.upload", "params": { "ref": "e1", "paths": [file.clone()] } }] }), true, false).await;
        assert_eq!((n > 0, v["ok"].clone()), (true, json!(false)), "{v}");
        assert_eq!(count(), 0, "a refused batch reached the program");
        let (n, _, v) = call_with(&r, tid, "browser.batch", json!({ "actions": [{ "cmd": "browser.upload", "params": { "ref": "e1", "paths": [file.clone()] } }] }), true, true).await;
        assert_eq!((n > 0, v["ok"].clone()), (true, json!(true)), "{v}");
        let other = home.join("serbest.txt").display().to_string().replace('\\', "/");
        let (n, _, v) = call_with(&r, tid, "browser.upload", json!({ "ref": "e1", "paths": [other] }), false, true).await;
        assert_eq!((n, v["ok"].clone()), (0, json!(true)), "{v}");
        r.stop().await;
    });
}
