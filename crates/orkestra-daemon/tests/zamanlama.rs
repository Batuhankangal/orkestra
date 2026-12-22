//! INT-008 (zamanlanmış iş): `schedule.*` komutları, tek uyuyan görev, sahte saat, üst üste binmeme, kaçan koşu,
//! sessiz kip, izin matrisi, onay süresi, ağaç işareti. Gerçek ajan programı, gerçek site ya da gerçek bekleme yoktur:
//! saat `ManualClock` ile ilerletilir; gerçek bekleme en çok 2 saniyedir (ajan görevi sınaması hariç: program ekranının
//! oturmasını bekler). Beklenen değerler çalıştırmadan önce yazılıdır.

use orkestra_daemon::Running;
use orkestra_daemon::zamanlama::ManualClock;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const MIN: u64 = 60_000;

fn run<F, Fut>(tag: &str, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let p = std::env::temp_dir().join(format!("orkestra-zaman-{tag}-{}", uuid::Uuid::new_v4().simple()));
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

/// Çekirdek; özellik KAPALI; sahte saat takılı.
async fn start(home: &Path) -> (Running, Arc<ManualClock>) {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    let clk = Arc::new(ManualClock::default());
    r.daemon.schedule.set_clock(clk.clone());
    (r, clk)
}

fn set(r: &Running, key: &str, v: Value) {
    r.core.write_setting_as(key, "", Some(&v), "user:cli", None).unwrap();
}

async fn on(r: &Running) {
    set(r, "schedule.enabled", json!(true));
    until("the sleeping task starts", 3, || r.daemon.schedule.running()).await;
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

fn agent_call(r: &Running, tid: u64, id: &str, params: Value) -> tokio::task::JoinHandle<Value> {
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
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn cards(r: &Running) -> Vec<Value> {
    ok(r, "approval.list", json!({})).await["approvals"].as_array().cloned().unwrap_or_default()
}

async fn wait_card(r: &Running) -> Value {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let l = cards(r).await;
        if let Some(c) = l.first() {
            return c.clone();
        }
        assert!(Instant::now() < deadline, "no approval card fell");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn answer(r: &Running, card: &Value, approve: bool) {
    ok(r, "approval.respond", json!({ "approval_id": card["approval_id"], "approve": approve })).await;
}

/// Ajan olarak iş ekler; `ask` doğruysa (yalnız `sorar` seviyesi) kullanıcı onay kartını onaylar, değilse kart düşmez.
async fn agent_add(r: &Running, tid: u64, params: Value, ask: bool) -> Value {
    let h = agent_call(r, tid, "schedule.add", params);
    if ask {
        let card = wait_card(r).await;
        assert_eq!(card["command_id"], "schedule.add", "{card}");
        assert_eq!(card["actor"], format!("agent:{tid}"), "{card}");
        answer(r, &card, true).await;
    }
    let v = h.await.unwrap();
    assert_eq!(v["ok"], true, "{v}");
    assert!(cards(r).await.is_empty());
    v["result"].clone()
}

async fn history(r: &Running, job: &str) -> Vec<Value> {
    ok(r, "schedule.history", json!({ "job_id": job })).await["runs"].as_array().cloned().unwrap_or_default()
}

/// `job` için en az `n` koşu `state` durumunda olana dek bekler; sayıyı döner.
async fn wait_state(r: &Running, job: &str, state: &str, n: usize) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let h = history(r, job).await;
        let c: Vec<Value> = h.iter().filter(|x| x["state"] == state).cloned().collect();
        if c.len() >= n {
            return h;
        }
        assert!(Instant::now() < deadline, "job {job}: wanted {n} runs in state {state}, history: {h:?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn count(h: &[Value], state: &str) -> usize {
    h.iter().filter(|x| x["state"] == state).count()
}

fn tick(r: &Running, clk: &ManualClock, ms: u64) {
    clk.advance(ms);
    r.daemon.schedule.wake();
}

fn local_at(ms: u64) -> String {
    let l = orkestra_core::rfc3339_offset(ms, orkestra_core::local_offset_minutes(ms));
    format!("{} {}", &l[..10], &l[11..16])
}

// ---------------------------------------------------------------------------------------------

/// Yeni kurulumda kapalı: komutlar `feature_off` söyler, görev yok, ağaçta alan yok; tek komutla açılır ve kapanır.
#[test]
fn closed_by_default_and_one_switch_runs_and_stops_the_task() {
    run("kapali", |home| async move {
        let (r, _clk) = start(&home).await;
        assert!(!r.daemon.schedule.running(), "no task while off");
        for id in ["schedule.list", "schedule.add", "schedule.update", "schedule.remove", "schedule.enable", "schedule.disable", "schedule.run_now", "schedule.history"] {
            let e = err(&r, id, json!({})).await;
            assert_eq!(e["code"], "feature_off", "{id}: {e}");
            assert!(e["enable"].as_str().unwrap().contains("feature.enable") && e["enable"].as_str().unwrap().contains("\"schedule\""), "{e}");
        }
        assert_eq!(r.core.setting("schedule.missed", None), json!("atla"));
        assert_eq!(r.core.setting("schedule.respect_quiet", None), json!(true));
        assert_eq!(r.core.setting("schedule.approval_timeout_minutes", None), json!(60));
        assert_eq!(r.core.setting("schedule.enabled", None), json!(false));
        // Hazır düzen cok-model özelliği açar.
        assert!(r.core.features.preset("cok-model").unwrap().features.iter().any(|f| f == "schedule"));
        // Açma: görev başlar; kapama: görev biter.
        ok(&r, "feature.enable", json!({ "name": "schedule" })).await;
        until("the task starts", 3, || r.daemon.schedule.running()).await;
        ok(&r, "schedule.list", json!({})).await;
        ok(&r, "feature.disable", json!({ "name": "schedule" })).await;
        until("the task stops", 3, || !r.daemon.schedule.running()).await;
        assert_eq!(err(&r, "schedule.list", json!({})).await["code"], "feature_off");
        r.stop().await;
    });
}

/// Üç zaman biçimi sahte saatle koşar; boşta uyanma yoktur (yoklama yok); bir koşu saati bir uyanmadır.
#[test]
fn three_time_forms_run_with_the_fake_clock_and_nothing_polls() {
    run("zaman", |home| async move {
        let (r, clk) = start(&home).await;
        on(&r).await;
        // Boşta: hiç iş yok, hiç uyanma yok.
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(r.daemon.schedule.wakeups.load(Ordering::SeqCst), 0, "an idle scheduler must not wake");
        let now = r.daemon.schedule.now();
        let a = ok(&r, "schedule.add", json!({ "name": "aralık", "command": "app.info", "every_minutes": 10 })).await;
        let b = ok(&r, "schedule.add", json!({ "name": "tek", "command": "app.info", "at": local_at(now + 120 * MIN) })).await;
        let c = ok(&r, "schedule.add", json!({ "name": "cron", "command": "app.info", "cron": "*/1 * * * *" })).await;
        let (a, b, c) = (a["job_id"].as_str().unwrap().to_string(), b["job_id"].as_str().unwrap().to_string(), c["job_id"].as_str().unwrap().to_string());
        assert_eq!(ok(&r, "schedule.list", json!({})).await["count"], 3);
        // İş eklemek görevi yeniden kurar ama sonra yeniden uyur: 600 ms içinde uyanma sayısı artmaz.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let w0 = r.daemon.schedule.wakeups.load(Ordering::SeqCst);
        assert!(w0 >= 1, "adding a job wakes the task so it re-arms its timer");
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(r.daemon.schedule.wakeups.load(Ordering::SeqCst), w0, "no wake while nothing is due");
        assert!(history(&r, &a).await.is_empty() && history(&r, &c).await.is_empty() && history(&r, &b).await.is_empty());
        // 10 dk + 1 sn: aralık işi 1, cron işi 1 koşu; tek sefer işi hâlâ yok.
        tick(&r, &clk, 10 * MIN + 1000);
        wait_state(&r, &a, "tamam", 1).await;
        wait_state(&r, &c, "tamam", 1).await;
        assert_eq!(count(&history(&r, &a).await, "tamam"), 1);
        assert_eq!(count(&history(&r, &c).await, "tamam"), 1, "the cron job missed 10 minutes but runs once: steps coalesce");
        assert!(history(&r, &b).await.is_empty());
        // 1 saat 50 dk daha: aralık işi bir koşu daha (adımlar birleşir), tek sefer işi 1 koşu ve kapanır.
        tick(&r, &clk, 110 * MIN);
        wait_state(&r, &b, "tamam", 1).await;
        wait_state(&r, &a, "tamam", 2).await;
        assert_eq!(count(&history(&r, &a).await, "tamam"), 2);
        assert_eq!(count(&history(&r, &b).await, "tamam"), 1);
        let list = ok(&r, "schedule.list", json!({})).await;
        let jb = list["jobs"].as_array().unwrap().iter().find(|j| j["job_id"] == json!(b)).unwrap().clone();
        assert_eq!(jb["enabled"], false, "a once-job closes after its run: {jb}");
        assert_eq!(jb["next_run"], Value::Null);
        // Hata alanları: kuran kimlik ve seviye kayıtlı.
        assert_eq!(jb["creator_kind"], "user");
        assert_eq!(jb["level"], "program", "the default level is recorded: {jb}");
        // Aynı saatte bir daha uyanma: koşu saati dolmadan sayı artmaz.
        let w1 = r.daemon.schedule.wakeups.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(500)).await;
        // cron işi dakikada bir: gerçek 500 ms içinde saat ilerlemedi → uyanma yok.
        assert_eq!(r.daemon.schedule.wakeups.load(Ordering::SeqCst), w1);
        // schedule.disable koşuyu durdurur, enable geri getirir.
        ok(&r, "schedule.disable", json!({ "job_id": a })).await;
        let n = count(&history(&r, &a).await, "tamam");
        tick(&r, &clk, 30 * MIN);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(count(&history(&r, &a).await, "tamam"), n, "a disabled job does not run");
        ok(&r, "schedule.enable", json!({ "job_id": a })).await;
        tick(&r, &clk, 11 * MIN);
        wait_state(&r, &a, "tamam", n + 1).await;
        r.stop().await;
    });
}

/// Kaçan koşu: çekirdek kapalıyken saati geçen iş `atla` ile "atlandı" yazar, `bir-kez-kos` ile bir kez koşar.
#[test]
fn missed_run_follows_the_setting_after_a_restart() {
    for (policy, want_state, want_runs) in [("atla", "atlandı", 0usize), ("bir-kez-kos", "tamam", 1usize)] {
        run(&format!("kacan-{policy}"), |home| async move {
            let (r, _clk) = start(&home).await;
            on(&r).await;
            set(&r, "schedule.missed", json!(policy));
            let a = ok(&r, "schedule.add", json!({ "name": "aralık", "command": "app.info", "every_minutes": 10 })).await["job_id"].as_str().unwrap().to_string();
            let b = ok(&r, "schedule.add", json!({ "name": "tek", "command": "app.info", "at": local_at(orkestra_core::now_ms() + 120 * MIN) })).await["job_id"].as_str().unwrap().to_string();
            r.stop().await;
            // Çekirdek kapalıyken 30 dakika geçti: kayıtlı koşu saatleri geride.
            let conn = rusqlite::Connection::open(home.join("orkestra.db")).unwrap();
            let past = orkestra_core::now_ms() as i64 - 30 * MIN as i64;
            assert_eq!(conn.execute("UPDATE schedule_jobs SET next_due_ms = ?1", [past]).unwrap(), 2);
            drop(conn);
            let (r, _clk) = start(&home).await;
            // Özellik kalıcıdır: görev kendiliğinden başlar ve kaçan koşuyu işler.
            until("the task restarts with the persisted switch", 3, || r.daemon.schedule.running()).await;
            for (job, kind) in [(&a, "every"), (&b, "once")] {
                let h = wait_state(&r, job, want_state, 1).await;
                assert_eq!(h.len(), 1, "{kind}: exactly one history row: {h:?}");
                assert_eq!(h[0]["trigger"], "kaçan", "{h:?}");
                assert_eq!(count(&h, "tamam"), want_runs, "{policy} {kind}: {h:?}");
                if want_state == "atlandı" {
                    assert!(h[0]["error"].as_str().unwrap().contains("saati geçti"), "{h:?}");
                }
            }
            let list = ok(&r, "schedule.list", json!({})).await;
            for j in list["jobs"].as_array().unwrap() {
                if j["job_id"] == json!(a) {
                    assert_eq!(j["enabled"], true);
                    assert!(j["next_run"].is_string(), "an interval job gets its next run: {j}");
                } else {
                    assert_eq!(j["enabled"], false, "a missed once-job is closed: {j}");
                }
            }
            r.stop().await;
        });
    }
}

/// Üst üste binmeme: önceki koşu sürerken yeni koşu başlamaz, geçmişe "atlandı" yazılır (elle ve zamanla).
/// Süren koşu: ajanın kurduğu iş `sorar` seviyesinde onay kartında bekler.
#[test]
fn a_run_never_overlaps_itself_and_the_skip_is_recorded() {
    run("binme", |home| async move {
        let (r, clk) = start(&home).await;
        on(&r).await;
        set(&r, "permissions.mode", json!("sorar"));
        let job = agent_add(&r, 41, json!({ "name": "yavaş", "command": "settings.set", "params": { "key": "terminal.font_size", "value": 15 }, "every_minutes": 10 }), true).await;
        assert_eq!(job["level"], "sorar");
        assert_eq!(job["creator_kind"], "agent");
        let id = job["job_id"].as_str().unwrap().to_string();
        let first = ok(&r, "schedule.run_now", json!({ "job_id": id })).await;
        assert_eq!(first["started"], true, "{first}");
        let card = wait_card(&r).await;
        assert_eq!(card["command_id"], "settings.set", "{card}");
        assert_eq!(card["actor"], "agent:41");
        // İkinci koşu (elle): atlanır.
        let second = ok(&r, "schedule.run_now", json!({ "job_id": id })).await;
        assert_eq!(second["skipped"], true, "{second}");
        assert_eq!(second["started"], false);
        assert_eq!(second["run"]["state"], "atlandı");
        // Üçüncü koşu (saat): atlanır.
        tick(&r, &clk, 10 * MIN + 1000);
        let h = wait_state(&r, &id, "atlandı", 2).await;
        assert_eq!(count(&h, "atlandı"), 2, "{h:?}");
        assert_eq!(count(&h, "koşuyor"), 1, "{h:?}");
        let triggers: Vec<&str> = h.iter().filter(|x| x["state"] == "atlandı").map(|x| x["trigger"].as_str().unwrap()).collect();
        assert!(triggers.contains(&"elle") && triggers.contains(&"zaman"), "{triggers:?}");
        assert!(h.iter().any(|x| x["error"].as_str().is_some_and(|e| e.contains("önceki koşu sürüyor"))), "{h:?}");
        // Tek kart: ikinci ve üçüncü koşu hiçbir şey çalıştırmadı.
        assert_eq!(cards(&r).await.len(), 1);
        // Kart onaylanınca ilk koşu biter; yeni koşu artık başlayabilir.
        answer(&r, &card, true).await;
        let h = wait_state(&r, &id, "tamam", 1).await;
        assert_eq!(count(&h, "tamam"), 1, "{h:?}");
        let third = ok(&r, "schedule.run_now", json!({ "job_id": id })).await;
        assert_eq!(third["started"], true, "after the first run ended a new run starts: {third}");
        let card2 = wait_card(&r).await;
        answer(&r, &card2, false).await;
        wait_state(&r, &id, "reddedildi", 1).await;
        r.stop().await;
    });
}

/// Onay süresi dolunca koşu "onay-süresi-doldu" ile kapanır ve kart listeden kalkar.
#[test]
fn approval_wait_ends_the_run_with_its_own_state() {
    run("onay-suresi", |home| async move {
        let (r, _clk) = start(&home).await;
        on(&r).await;
        *r.daemon.schedule.test_approval_secs.lock().unwrap() = Some(1);
        set(&r, "permissions.mode", json!("sorar"));
        let id = agent_add(&r, 42, json!({ "name": "bekler", "command": "settings.set", "params": { "key": "terminal.font_size", "value": 16 }, "every_minutes": 60 }), true).await["job_id"].as_str().unwrap().to_string();
        let t0 = Instant::now();
        let run = ok(&r, "schedule.run_now", json!({ "job_id": id, "wait": true, "timeout_s": 10 })).await;
        assert_eq!(run["run"]["state"], "onay-süresi-doldu", "{run}");
        assert!(run["run"]["error"].as_str().unwrap().contains("onay beklerken süre doldu"), "{run}");
        assert!(t0.elapsed() < Duration::from_secs(5), "the wait follows the shortened deadline");
        assert!(cards(&r).await.is_empty(), "the card leaves the list when the wait ends");
        // Ayar gerçek yoldur: dakika cinsinden, varsayılan 60.
        assert_eq!(r.core.setting("schedule.approval_timeout_minutes", None), json!(60));
        // Ayar kuralı: ayar yazılır, sınama kancası kalkınca saniye = dakika × 60.
        *r.daemon.schedule.test_approval_secs.lock().unwrap() = None;
        set(&r, "schedule.approval_timeout_minutes", json!(2));
        assert_eq!(r.core.setting("schedule.approval_timeout_minutes", None), json!(2));
        r.stop().await;
    });
}

/// İzin matrisi: 4 seviye × (kullanıcı kurdu, ajan kurdu) × (okuyan, yazan, kritik eylem) = 24 hücre.
/// Beklenen kart tablosu `check_permission` kurallarından önceden yazıldı:
/// - okuyan: hiçbir hücrede sormaz.
/// - yazan: kullanıcı kurduysa hiç sormaz; ajan kurduysa yalnız `sorar`.
/// - kritik (yıkıcı komut): `tam` dışındaki her seviyede sorar (kullanıcı kurduysa koşu denetimi, ajan kurduysa çekirdek).
/// İş, kuruluşta kaydedilen seviyeyle koşar: koşular başlarken genel seviye `sorar`dır.
#[test]
fn permission_matrix_four_levels_by_two_creators_by_three_actions() {
    run("matris", |home| async move {
        let (r, _clk) = start(&home).await;
        on(&r).await;
        let actions: [(&str, &str, Value); 3] = [
            ("okuyan", "app.info", json!({})),
            ("yazan", "settings.set", json!({ "key": "terminal.font_size", "value": 15 })),
            ("kritik", "terminal.close", json!({ "terminal_id": 9999, "confirm": true })),
        ];
        let expect_ask = |level: &str, creator: &str, class: &str| -> bool {
            match (class, creator) {
                ("okuyan", _) => false,
                ("yazan", "user") => false,
                ("yazan", _) => level == "sorar",
                _ => level != "tam",
            }
        };
        let mut cells: Vec<(String, &str, &str, String, bool, String)> = Vec::new(); // (level, creator, class, job, ask, command)
        for level in ["sorar", "program", "kritik", "tam"] {
            set(&r, "permissions.mode", json!(level));
            for creator in ["user", "agent"] {
                for (class, cmd, params) in &actions {
                    let body = json!({ "name": format!("{level}-{creator}-{class}"), "command": cmd, "params": params, "every_minutes": 600 });
                    let job = if creator == "user" { ok(&r, "schedule.add", body).await } else { agent_add(&r, 43, body, level == "sorar").await };
                    assert_eq!(job["level"], level, "the level is written in the job record: {job}");
                    assert_eq!(job["creator_kind"], creator);
                    cells.push((level.to_string(), creator, class, job["job_id"].as_str().unwrap().to_string(), expect_ask(level, creator, class), cmd.to_string()));
                }
            }
        }
        assert_eq!(cells.len(), 24);
        let asks = cells.iter().filter(|c| c.4).count();
        assert_eq!(asks, 7, "expected table: 3 user-critical + 3 agent-critical + 1 agent-write at sorar");
        // Koşular başlarken genel seviye en sıkı: kayıtlı seviye yine de geçerlidir.
        set(&r, "permissions.mode", json!("sorar"));
        let mut observed = 0;
        for (level, creator, class, job, ask, cmd) in &cells {
            let started = ok(&r, "schedule.run_now", json!({ "job_id": job })).await;
            assert_eq!(started["started"], true, "{level} {creator} {class}: {started}");
            if *ask {
                let card = wait_card(&r).await;
                assert_eq!(card["command_id"], json!(cmd), "{level} {creator} {class}: {card}");
                let want_actor = if *creator == "agent" { "agent:43" } else { "user:desktop" };
                assert_eq!(card["actor"], want_actor, "{level} {creator} {class}: {card}");
                assert_eq!(cards(&r).await.len(), 1, "{level} {creator} {class}: one card");
                answer(&r, &card, false).await;
                let h = wait_state(&r, job, "reddedildi", 1).await;
                assert_eq!(h[0]["level"], json!(level));
                observed += 1;
            } else {
                let deadline = Instant::now() + Duration::from_secs(3);
                let state = loop {
                    let h = history(&r, job).await;
                    if let Some(row) = h.first().filter(|x| x["state"] != "koşuyor") {
                        break row["state"].as_str().unwrap().to_string();
                    }
                    assert!(Instant::now() < deadline, "{level} {creator} {class}: run did not end without a card; cards={:?}", cards(&r).await);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                };
                assert!(cards(&r).await.is_empty(), "{level} {creator} {class}: no card expected");
                // Okuyan ve yazan başarır; tam seviyedeki kritik komut sorulmadan çalışır ve var olmayan terminalde hata verir.
                let want = if *class == "kritik" { "hata" } else { "tamam" };
                assert_eq!(state, want, "{level} {creator} {class}");
            }
        }
        assert_eq!(observed, 7, "all seven asking cells were seen as cards");
        r.stop().await;
    });
}

/// Sessiz kip: `schedule.respect_quiet` açıkken listedeki program çalışırsa koşu ertelenir; program kapanınca (liste
/// boşalınca) koşar; ayar kapalıyken program çalışsa da koşar.
#[test]
fn quiet_mode_postpones_a_run_while_the_listed_program_runs() {
    run("sessiz", |home| async move {
        let (r, clk) = start(&home).await;
        on(&r).await;
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
        set(&r, "quiet.enabled", json!(true));
        set(&r, "agents.quiet_programs", json!(me));
        let id = ok(&r, "schedule.add", json!({ "name": "oyun", "command": "app.info", "every_minutes": 10 })).await["job_id"].as_str().unwrap().to_string();
        tick(&r, &clk, 10 * MIN + 1000);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(history(&r, &id).await.is_empty(), "postponed: no run and no history row while the program runs");
        let j = ok(&r, "schedule.list", json!({})).await["jobs"][0].clone();
        assert_eq!(j["enabled"], true);
        // Ertelenen koşu yaklaşık 60 sn sonraya kurulur.
        let next = orkestra_core::parse_rfc3339_utc(j["next_run"].as_str().unwrap()).unwrap();
        let now = r.daemon.schedule.now();
        assert!(next > now && next <= now + orkestra_daemon::zamanlama::QUIET_RETRY_MS + 1000, "next={next} now={now}");
        // Program "kapandı" (liste boş): sonraki deneme koşar.
        set(&r, "agents.quiet_programs", json!(""));
        tick(&r, &clk, 61_000);
        wait_state(&r, &id, "tamam", 1).await;
        // Ayar kapalıyken program çalışsa da koşar.
        set(&r, "agents.quiet_programs", json!(me));
        set(&r, "schedule.respect_quiet", json!(false));
        tick(&r, &clk, 11 * MIN);
        wait_state(&r, &id, "tamam", 2).await;
        r.stop().await;
    });
}

/// Ajan görevi: ajan oturumu açılır, istem gönderilir, ağaçta "zamanlanmış" işareti görünür; oturum kapanınca koşu biter;
/// özellik kapanınca işaret ve görev yoktur.
#[test]
fn agent_job_opens_a_session_with_the_prompt_and_the_tree_marks_it() {
    run("ajan", |home| async move {
        let (r, _clk) = start(&home).await;
        on(&r).await;
        let id = ok(&r, "schedule.add", json!({ "name": "sabah", "program": "fake", "prompt": "merhabazamanlanmis", "cron": "30 8 * * 1-5" })).await["job_id"].as_str().unwrap().to_string();
        let started = ok(&r, "schedule.run_now", json!({ "job_id": id })).await;
        assert_eq!(started["started"], true, "{started}");
        let deadline = Instant::now() + Duration::from_secs(6);
        let tid = loop {
            if let Some(t) = history(&r, &id).await.first().and_then(|x| x["terminal_id"].as_u64()) {
                break t;
            }
            assert!(Instant::now() < deadline, "no terminal was opened");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        // İstem terminale yazıldı.
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let screen = ok(&r, "terminal.read", json!({ "terminal_id": tid, "lines": 40 })).await.to_string();
            if screen.contains("merhabazamanlanmis") {
                break;
            }
            assert!(Instant::now() < deadline, "the prompt never reached the terminal: {screen}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Ağaç: düğümde zamanlanmış işareti.
        let tree = ok(&r, "tree.show", json!({})).await.to_string();
        assert!(tree.contains("\"scheduled\":{\"job_id\":\"") && tree.contains(&id), "tree has no scheduled mark: {tree}");
        // İşin kayıtlı seviyesi oturumun seviyesidir.
        let lvl = ok(&r, "control.level.get", json!({ "terminal_id": tid })).await;
        assert_eq!(lvl["level"], "program", "{lvl}");
        assert_eq!(ok(&r, "schedule.list", json!({})).await["jobs"][0]["running"], true);
        // Oturum kapanınca koşu biter.
        ok(&r, "terminal.close", json!({ "terminal_id": tid, "confirm": true })).await;
        wait_state(&r, &id, "tamam", 1).await;
        // Özellik kapalıyken işaret yoktur.
        ok(&r, "feature.disable", json!({ "name": "schedule" })).await;
        let tree = ok(&r, "tree.show", json!({})).await.to_string();
        assert!(!tree.contains("\"scheduled\""), "{tree}");
        r.stop().await;
    });
}

/// Ajan çağırırsa `schedule.add` ve `schedule.update` her seviyede kullanıcı onayı bekler; ret iş kaydetmez.
/// Doğrulama: komut, kip, zaman biçimi.
#[test]
fn agent_saving_a_job_always_asks_and_bad_input_is_refused() {
    run("dogrulama", |home| async move {
        let (r, _clk) = start(&home).await;
        on(&r).await;
        set(&r, "permissions.mode", json!("sorar"));
        let h = agent_call(&r, 44, "schedule.add", json!({ "name": "x", "command": "app.info", "every_minutes": 5 }));
        let card = wait_card(&r).await;
        assert_eq!(card["command_id"], "schedule.add");
        answer(&r, &card, false).await;
        let v = h.await.unwrap();
        assert_eq!(v["ok"], false, "{v}");
        assert_eq!(v["error"]["code"], "denied", "{v}");
        assert_eq!(ok(&r, "schedule.list", json!({})).await["count"], 0, "a refused job is not saved");
        // update: ajan için kart, kullanıcı için kart yok.
        let id = ok(&r, "schedule.add", json!({ "name": "y", "command": "app.info", "every_minutes": 5 })).await["job_id"].as_str().unwrap().to_string();
        let h = agent_call(&r, 44, "schedule.update", json!({ "job_id": id, "every_minutes": 7 }));
        let card = wait_card(&r).await;
        assert_eq!(card["command_id"], "schedule.update");
        answer(&r, &card, true).await;
        assert_eq!(h.await.unwrap()["ok"], true);
        assert_eq!(ok(&r, "schedule.list", json!({})).await["jobs"][0]["time"]["value"], "7");
        // Kullanıcı sorusuz günceller; ajan okuyan komutlarda sormaz.
        ok(&r, "schedule.update", json!({ "job_id": id, "name": "yeni ad" })).await;
        let v = agent_call(&r, 44, "schedule.list", json!({})).await.unwrap();
        assert_eq!(v["ok"], true, "{v}");
        assert!(cards(&r).await.is_empty());
        // Brif: ajan kaydı yalnız `sorar` seviyesinde sorar; `tam` seviyesinde sormaz.
        set(&r, "permissions.mode", json!("tam"));
        let v = agent_call(&r, 44, "schedule.add", json!({ "name": "z", "command": "app.info", "every_minutes": 9 })).await.unwrap();
        assert_eq!(v["ok"], true, "{v}");
        assert!(cards(&r).await.is_empty(), "tam seviyesinde kart yok");
        let zid = v["result"]["job_id"].as_str().unwrap().to_string();
        ok(&r, "schedule.remove", json!({ "job_id": zid })).await;
        // Geçersiz girdiler.
        let bad = [
            (json!({ "name": "a", "command": "app.info" }), "exactly one"),
            (json!({ "name": "a", "command": "app.info", "every_minutes": 5, "cron": "* * * * *" }), "exactly one"),
            (json!({ "name": "a", "command": "app.info", "cron": "* * * *" }), "5 fields"),
            (json!({ "name": "a", "command": "app.info", "at": "2020-01-01 10:00" }), "past"),
            (json!({ "name": "a", "command": "schedule.list", "every_minutes": 5 }), "cannot be scheduled"),
            (json!({ "name": "a", "command": "yok.komut", "every_minutes": 5 }), "not in the registry"),
            (json!({ "name": "a", "command": "settings.set", "params": { "key": 5 }, "every_minutes": 5 }), "params of settings.set"),
            (json!({ "name": "a", "command": "terminal.close", "params": { "terminal_id": 1 }, "every_minutes": 5 }), "confirm: true"),
            (json!({ "name": "a", "prompt": "", "program": "fake", "every_minutes": 5 }), "prompt"),
            (json!({ "name": "a", "prompt": "x", "program": "yokprogram", "every_minutes": 5 }), "program yokprogram"),
        ];
        for (p, needle) in bad {
            let e = err(&r, "schedule.add", p.clone()).await;
            assert_eq!(e["code"], "bad_params", "{p} → {e}");
            assert!(e["message"].as_str().unwrap().contains(needle), "{p}: wanted {needle:?} in {e}");
        }
        assert_eq!(ok(&r, "schedule.list", json!({})).await["count"], 1);
        // Silme geçmişi de siler.
        ok(&r, "schedule.run_now", json!({ "job_id": id, "wait": true })).await;
        ok(&r, "schedule.remove", json!({ "job_id": id })).await;
        assert_eq!(ok(&r, "schedule.history", json!({})).await["count"], 0);
        assert_eq!(err(&r, "schedule.remove", json!({ "job_id": id })).await["code"], "not_found");
        r.stop().await;
    });
}

/// Özellik kapanınca onay bekleyen koşu "iptal" olur ve kartı listeden kalkar; geçmiş sınırı ayardır.
#[test]
fn turning_the_feature_off_cancels_a_waiting_run_and_history_is_capped() {
    run("kapanis", |home| async move {
        let (r, _clk) = start(&home).await;
        on(&r).await;
        set(&r, "permissions.mode", json!("sorar"));
        let id = agent_add(&r, 45, json!({ "name": "bekler", "command": "settings.set", "params": { "key": "terminal.font_size", "value": 15 }, "every_minutes": 60 }), true).await["job_id"].as_str().unwrap().to_string();
        ok(&r, "schedule.run_now", json!({ "job_id": id })).await;
        wait_card(&r).await;
        ok(&r, "feature.disable", json!({ "name": "schedule" })).await;
        until("the task stops", 3, || !r.daemon.schedule.running()).await;
        until("the card is cancelled", 3, || r.core.pending_approvals().is_empty()).await;
        // Kapalıyken komut yok; açılınca geçmiş durur ve koşu "iptal" yazılıdır.
        ok(&r, "feature.enable", json!({ "name": "schedule" })).await;
        until("the task starts", 3, || r.daemon.schedule.running()).await;
        let h = wait_state(&r, &id, "iptal", 1).await;
        assert!(h[0]["error"].as_str().unwrap().contains("özellik kapandı"), "{h:?}");
        // Saklanan koşu sayısı ayardır.
        set(&r, "agents.quiet_programs", json!(""));
        set(&r, "permissions.mode", json!("tam"));
        set(&r, "schedule.history_keep", json!(3));
        let u = ok(&r, "schedule.add", json!({ "name": "çok", "command": "app.info", "every_minutes": 60 })).await["job_id"].as_str().unwrap().to_string();
        for _ in 0..6 {
            ok(&r, "schedule.run_now", json!({ "job_id": u, "wait": true })).await;
        }
        let h = history(&r, &u).await;
        assert_eq!(h.len(), 3, "history_keep=3 keeps 3 runs: {h:?}");
        let d = r.daemon.clone();
        r.stop().await;
        assert!(!d.schedule.running(), "no task after the core stops");
    });
}

/// Depo geçişi: eski bir veritabanı (zamanlama tabloları yok) açılışta tabloları kazanır, var olan satırlar durur.
#[test]
fn an_old_database_gains_the_schedule_tables_and_keeps_its_rows() {
    run("gecis", |home| async move {
        let path = home.join("eski.db");
        {
            let c = rusqlite::Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE settings_values (key TEXT NOT NULL, scope_id TEXT NOT NULL DEFAULT '', value TEXT NOT NULL, PRIMARY KEY (key, scope_id)); INSERT INTO settings_values VALUES ('terminal.font_size', '', '17');").unwrap();
        }
        let store = orkestra_core::Store::open(&path).unwrap();
        let tables: Vec<String> = store
            .with_conn(|c| {
                let mut st = c.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'schedule_%' ORDER BY name")?;
                let it = st.query_map([], |r| r.get::<_, String>(0))?;
                it.collect()
            })
            .unwrap();
        assert_eq!(tables, vec!["schedule_jobs".to_string(), "schedule_runs".to_string()]);
        assert_eq!(store.setting_value("terminal.font_size", "").unwrap(), Some(json!(17)), "an existing row survives the migration");
        drop(store);
        // İkinci açılış zararsız (IF NOT EXISTS).
        orkestra_core::Store::open(&path).unwrap();
    });
}
