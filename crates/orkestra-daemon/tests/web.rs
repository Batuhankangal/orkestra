//! INT-008 (web özelliği): `web.fetch` ve `web.search` çekirdek tarafı. Gerçek siteye bağlanılmaz: sayfalar yerel sınama
//! sunucusundadır (orkestra-fetch/tests/support/web_server.rs). `render: true` ve tarayıcıyla arama için gerçek tarayıcı yoktur:
//! yerine küçük bir PowerShell yardımcısı koşar (`BrowserHub.test_command`); `FAKE_HTML` dosyasını sayfa olarak verir.
//! İndirici `target/debug/orkestra-fetch.exe` önceden derlenmiş olmalıdır (cargo build -p orkestra-fetch).
//! Beklenen değerler çalıştırmadan önce yazılıdır.

#[path = "../../orkestra-fetch/tests/support/web_server.rs"]
mod web_server;

use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use web_server::WebServer;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// İndirici çekirdeğin yanında derlenmiş olmalı; eski ikili eski kodu sınar: reddedilir.
fn check_fetch_built() {
    let exe = root().join("target/debug/orkestra-fetch.exe");
    assert!(exe.is_file(), "build the downloader first: cargo build -p orkestra-fetch ({})", exe.display());
    let built = std::fs::metadata(&exe).unwrap().modified().unwrap();
    for f in ["main.rs", "page.rs"] {
        let src = std::fs::metadata(root().join("crates/orkestra-fetch/src").join(f)).unwrap().modified().unwrap();
        assert!(built >= src, "target/debug/orkestra-fetch.exe is older than {f}: cargo build -p orkestra-fetch");
    }
}

fn run<F, Fut>(tag: &str, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    check_fetch_built();
    let p = std::env::temp_dir().join(format!("orkestra-web-{tag}-{}", uuid::Uuid::new_v4().simple()));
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

fn log_lines(home: &Path) -> Vec<String> {
    std::fs::read_to_string(home.join("fake-requests.log")).unwrap_or_default().lines().map(str::to_string).collect()
}

/// Sahte tarayıcı: gerçek program gibi `browser.open` gelene dek sayfa komutları `not_open` verir; `browser.status` `open`
/// alanını, `browser.close` kapanışı bildirir. `browser.tab.new` → sekme, `browser.eval` → `FAKE_HTML` dosyasının içeriği
/// (`FAKE_TRUNC` varsa `truncated: true`), öbürleri `{}`.
fn fake_browser(home: &Path) -> (PathBuf, Vec<String>) {
    let script = home.join("fake-browser.ps1");
    std::fs::write(
        &script,
        r#"$o = [Console]::Out
$opened = $false
$o.WriteLine('{"event":"browser.ready","data":{"pid":1}}')
while ($true) {
  $l = [Console]::In.ReadLine()
  if ($l -eq $null) { break }
  if ($env:FAKE_LOG) { Add-Content -Path $env:FAKE_LOG -Value $l }
  $id = 0
  if ($l -match '"id":(\d+)') { $id = $Matches[1] }
  $cmd = ''
  if ($l -match '"cmd":"([^"]+)"') { $cmd = $Matches[1] }
  if ($cmd -eq 'browser.open') { $opened = $true; $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"open":true,"launched":true}}') }
  elseif ($cmd -eq 'browser.status') { $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"open":' + $(if ($opened) { 'true' } else { 'false' }) + '}}') }
  elseif ($cmd -eq 'browser.close') { $opened = $false; $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"closed":true}}') }
  elseif (-not $opened) { $o.WriteLine('{"id":' + $id + ',"ok":false,"error":{"code":"not_open","message":"Tarayici acik degil."}}') }
  elseif ($cmd -eq 'browser.tab.new') { $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"tab":{"id":"t1","url":"x"}}}') }
  elseif ($cmd -eq 'browser.eval') {
    if ($env:FAKE_SLOW) { Start-Sleep -Milliseconds 3000 }
    $html = ''
    if ($env:FAKE_HTML) { $html = [IO.File]::ReadAllText($env:FAKE_HTML) }
    $j = ($html | ConvertTo-Json -Compress)
    $j = [regex]::Replace($j, '[^\u0000-\u007F]', { param($m) '\u{0:x4}' -f [int][char]$m.Value.ToString()[0] })
    $cut = ''
    if ($env:FAKE_TRUNC) { $cut = ',"truncated":true,"full_length":99999999' }
    $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"value":' + $j + $cut + '}}')
  }
  else { $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{}}') }
}
"#,
    )
    .unwrap();
    (PathBuf::from("powershell.exe"), vec!["-NoProfile".into(), "-NonInteractive".into(), "-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), script.display().to_string()])
}

async fn start(home: &Path) -> Running {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    *r.daemon.browser.test_command.lock().unwrap() = Some(fake_browser(home));
    // Test ikilisi `target/debug/build/.../out` altında koşar: indirici `target/debug` içinden verilir.
    *r.daemon.local.test_bin_dir.lock().unwrap() = Some(root().join("target/debug"));
    let mut env = r.daemon.browser.test_env.lock().unwrap();
    env.push(("FAKE_LOG".into(), home.join("fake-requests.log").display().to_string()));
    drop(env);
    r
}

fn set_html(r: &Running, home: &Path, html: &str) {
    let f = home.join("fake-page.html");
    std::fs::write(&f, html).unwrap();
    let mut env = r.daemon.browser.test_env.lock().unwrap();
    env.retain(|(k, _)| k != "FAKE_HTML");
    env.push(("FAKE_HTML".into(), f.display().to_string()));
}

fn set(r: &Running, key: &str, v: Value) {
    r.core.write_setting_as(key, "", Some(&v), "user:cli", None).unwrap();
}

async fn post(r: &Running, id: &str, params: Value, actor: &str) -> Value {
    let (port, token, id, actor) = (r.port, r.token.clone(), id.to_string(), actor.to_string());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(90))).build().into();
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

async fn launch(r: &Running) -> u64 {
    ok(r, "agent.launch", json!({ "program": "fake" })).await["terminal"]["id"].as_u64().unwrap()
}

/// Özellik açık, yerel sunucuya bağlı ayarlar.
async fn ready(home: &Path) -> (Running, WebServer) {
    let r = start(home).await;
    let s = WebServer::start();
    set(&r, "web.enabled", json!(true));
    set(&r, "web.search_url", json!(format!("{}/html/?q={{query}}", s.base())));
    set(&r, "web.searxng_url", json!(s.base()));
    set(&r, "web.download_dir", json!(home.join("dl").display().to_string()));
    (r, s)
}

/// Paralel koşan başka sınamaların kısa ömürlü indiricileri sayımı bozmasın: 0 olana dek en çok 15 sn beklenir.
fn fetch_processes() -> usize {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let n = fetch_processes_now();
        if n == 0 || Instant::now() > deadline {
            return n;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn fetch_processes_now() -> usize {
    let out = std::process::Command::new("tasklist").args(["/FI", "IMAGENAME eq orkestra-fetch.exe", "/NH"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).matches("orkestra-fetch.exe").count()
}

// ---------------------------------------------------------------------------------------------

/// Beklenen: kapalıyken `web.fetch` ve `web.search` `feature_off` (açma komutu `web` adını taşır), arama sonucunda `web.*` yok,
/// `feature.list` özelliği `enabled: false` ve `web.*` deseniyle gösterir; hiçbir ağ isteği gitmedi. Açınca komutlar aranır olur.
#[test]
fn off_shows_nothing_and_on_shows_the_commands() {
    run("kapali", |home| async move {
        let r = start(&home).await;
        let s = WebServer::start();
        for id in ["web.fetch", "web.search"] {
            let e = err(&r, id, json!({ "url": s.url("/"), "query": "x" })).await;
            assert_eq!(e["code"], "feature_off", "{id}: {e}");
            assert!(e["enable"].as_str().unwrap_or("").contains("web"), "{id}: {e}");
        }
        assert!(s.requests().is_empty(), "the server saw a request while the feature was off");
        // Arayüz paleti kapalı özelliğin komutunu gizler (ui/src/web.test.ts); MCP araç listesi önce `feature.list`e bakar (orkestra-cli sınaması).
        let list = ok(&r, "feature.list", json!({})).await;
        let f = list["features"].as_array().unwrap().iter().find(|f| f["name"] == "web").expect("web is in feature.list").clone();
        assert_eq!((f["enabled"].clone(), f["commands"].clone()), (json!(false), json!(["web.*"])), "{f}");
        ok(&r, "feature.enable", json!({ "name": "web" })).await;
        let g = ok(&r, "guide.render", json!({ "topic": "web" })).await;
        assert!(g["markdown"].as_str().unwrap().contains("`web.search`"), "{g}");
        r.stop().await;
    });
}

/// Beklenen: markdown varsayılan (başlık `# Merhaba Dünya ğüşiöç`, betik yok), text ve html biçimleri, `selector`,
/// kesme (`truncated` true, 500 karakter), yönlendirme (son adres `/`, 2 yönlendirme), PDF indirme klasörüne yazılır
/// (`dl/rapor.pdf`, 2009 bayt), hatalar adlı (`http_404`, `selector_no_match`, `invalid_url`); süreç artığı yok.
#[test]
fn fetch_formats_cut_redirect_binary_and_errors() {
    run("cek", |home| async move {
        let (r, s) = ready(&home).await;
        let v = ok(&r, "web.fetch", json!({ "url": s.url("/") })).await;
        let text = v["text"].as_str().unwrap();
        assert!(text.contains("# Merhaba Dünya ğüşiöç") && !text.contains("gizli-betik"), "{v}");
        assert_eq!((v["format"].clone(), v["truncated"].clone(), v["untrusted_content"].clone(), v["rendered"].clone()), (json!("markdown"), json!(false), json!(true), json!(false)));
        let t = ok(&r, "web.fetch", json!({ "url": s.url("/"), "format": "text" })).await;
        assert!(t["text"].as_str().unwrap().contains("Makale gövdesi") && !t["text"].as_str().unwrap().contains('<'));
        let h = ok(&r, "web.fetch", json!({ "url": s.url("/"), "format": "html" })).await;
        assert!(h["text"].as_str().unwrap().contains("<article id=\"a\">"));
        let sel = ok(&r, "web.fetch", json!({ "url": s.url("/"), "selector": "#a" })).await;
        assert!(sel["text"].as_str().unwrap().contains("Makale gövdesi") && !sel["text"].as_str().unwrap().contains("Merhaba"), "{sel}");
        let cut = ok(&r, "web.fetch", json!({ "url": s.url("/long"), "format": "text", "max_chars": 500 })).await;
        assert_eq!((cut["truncated"].clone(), cut["returned_chars"].clone()), (json!(true), json!(500)), "{cut}");
        assert!(cut["text_note"].as_str().unwrap().contains("500"), "{cut}");
        // Ayar `web.max_chars` çağrıda `max_chars` yokken uygulanır.
        set(&r, "web.max_chars", json!(300));
        let cut = ok(&r, "web.fetch", json!({ "url": s.url("/long"), "format": "text" })).await;
        assert_eq!(cut["returned_chars"], 300, "{cut}");
        let red = ok(&r, "web.fetch", json!({ "url": s.url("/redir1") })).await;
        assert_eq!((red["url"].clone(), red["redirects"].clone()), (json!(s.url("/")), json!(2)), "{red}");
        let pdf = ok(&r, "web.fetch", json!({ "url": s.url("/pdf") })).await;
        assert_eq!((pdf["binary"].clone(), pdf["bytes"].clone()), (json!(true), json!(2009)), "{pdf}");
        let path = PathBuf::from(pdf["path"].as_str().unwrap());
        assert!(path.starts_with(home.join("dl")) && path.file_name().unwrap() == "rapor.pdf", "{pdf}");
        assert_eq!(std::fs::read(&path).unwrap().len(), 2009);
        assert_eq!(err(&r, "web.fetch", json!({ "url": s.url("/gone") })).await["code"], "http_404");
        assert_eq!(err(&r, "web.fetch", json!({ "url": s.url("/"), "selector": "#yok" })).await["code"], "selector_no_match");
        assert_eq!(err(&r, "web.fetch", json!({ "url": "ftp://x/y" })).await["code"], "invalid_url");
        let e = err(&r, "web.fetch", json!({ "url": s.url("/"), "format": "pdf" })).await;
        assert_eq!(e["code"], "bad_params", "the registry checks the enum: {e}");
        assert_eq!(fetch_processes(), 0, "a fetch process was left behind");
        r.stop().await;
    });
}

/// Beklenen: `render: true` özellik `browser` kapalıyken `browser_off` ve mesajda `feature.enable browser`; ağ isteği gitmez.
/// Açıkken sahte tarayıcının sayfası markdown olur (`# Sayfa basligi`), `selector` çalışır, sekme açılır ve KAPANIR
/// (`browser.tab.close` günlükte), geçici dosya klasörü boş kalır.
#[test]
fn render_needs_the_browser_feature_and_closes_its_tab() {
    run("render", |home| async move {
        let (r, s) = ready(&home).await;
        let e = err(&r, "web.fetch", json!({ "url": s.url("/"), "render": true })).await;
        assert_eq!(e["code"], "browser_off", "{e}");
        assert!(e["message"].as_str().unwrap().contains("feature.enable {\"name\": \"browser\"}"), "{e}");
        assert!(s.requests().is_empty());
        set(&r, "browser.enabled", json!(true));
        set_html(&r, &home, "<html><head><title>Cizim</title></head><body><h1>Sayfa basligi</h1><div id=\"x\"><p>Betikle dolan metin.</p></div></body></html>");
        let v = ok(&r, "web.fetch", json!({ "url": "https://ornek.example/js", "render": true })).await;
        assert!(v["text"].as_str().unwrap().contains("# Sayfa basligi"), "{v}");
        assert_eq!((v["rendered"].clone(), v["url"].clone(), v["title"].clone()), (json!(true), json!("https://ornek.example/js"), json!("Cizim")));
        let sel = ok(&r, "web.fetch", json!({ "url": "https://ornek.example/js", "render": true, "selector": "#x", "format": "text" })).await;
        assert_eq!(sel["text"], "Betikle dolan metin.", "{sel}");
        let log = log_lines(&home);
        let n = |c: &str| log.iter().filter(|l| l.contains(&format!("\"cmd\":\"{c}\""))).count();
        assert_eq!((n("browser.tab.new"), n("browser.eval"), n("browser.tab.close")), (2, 2, 2), "{log:?}");
        assert!(s.requests().is_empty(), "render must not fetch by itself");
        let left = std::fs::read_dir(home.join("web-tmp")).map(|d| d.count()).unwrap_or(0);
        assert_eq!(left, 0, "temporary html files left");
        r.stop().await;
    });
}

/// Beklenen (kusur 3): `render: true` sayfanın HTML'ini `browser.eval` ile büyük sınırla ister (`max_length` 20.000.000 bayt; varsayılan
/// 100.000 Vikipedi sayfasını kesiyordu). 250.000 karakterlik sayfa (Vikipedi 244.582) bütün gelir: markdown son paragrafı (`SON-PARAGRAF`)
/// taşır, kaçışlı metin (`\"`) yoktur. Tarayıcı yine de keserse (`truncated: true`) yarım sayfa çevrilmez: `page_too_big`.
#[test]
fn render_reads_a_big_page_whole() {
    run("buyuk", |home| async move {
        let (r, _s) = ready(&home).await;
        set(&r, "browser.enabled", json!(true));
        let para = "<p class=\"m\">Uzun makale satırı ğüşiöç, \"tırnaklı\" söz.</p>\n";
        let mut html = String::from("<html><head><title>Buyuk</title></head><body><h1>Baslik</h1>");
        while html.chars().count() < 250_000 {
            html.push_str(para);
        }
        html.push_str("<p>SON-PARAGRAF</p></body></html>");
        set_html(&r, &home, &html);
        let v = ok(&r, "web.fetch", json!({ "url": "https://ornek.example/buyuk", "render": true, "max_chars": 1_000_000 })).await;
        let text = v["text"].as_str().unwrap();
        assert!(text.starts_with("# Baslik") && text.contains("SON-PARAGRAF"), "head {:?} … tail {:?}", &text.chars().take(60).collect::<String>(), text.chars().rev().take(60).collect::<String>());
        assert!(!text.contains("\\\""), "escaped text");
        let log = log_lines(&home);
        let ev = log.iter().find(|l| l.contains("\"cmd\":\"browser.eval\"")).expect("eval line");
        assert!(ev.contains("\"max_length\":20000000"), "{ev}");
        // Tarayıcı keserse: açık hata, sekme yine kapanır.
        r.daemon.browser.test_env.lock().unwrap().push(("FAKE_TRUNC".into(), "1".into()));
        ok(&r, "browser.close", json!({})).await;
        let e = err(&r, "web.fetch", json!({ "url": "https://ornek.example/buyuk", "render": true })).await;
        assert_eq!(e["code"], "page_too_big", "{e}");
        r.stop().await;
    });
}

/// Beklenen (kusur 2, iptal): çağrı tarayıcıyı açtıktan sonra yarıda bırakılırsa (gelecek düşer; istemci koptu ya da süre
/// doldu) kendi açtığı tarayıcı yine kapanır: 3 sn içinde süreç yoktur. Sonraki normal çağrı başarılıdır.
#[test]
fn a_dropped_call_still_closes_the_browser_it_opened() {
    run("iptal", |home| async move {
        let (r, _s) = ready(&home).await;
        set(&r, "browser.enabled", json!(true));
        set_html(&r, &home, "<html><body><h1>Yavas</h1></body></html>");
        r.daemon.browser.test_env.lock().unwrap().push(("FAKE_SLOW".into(), "1".into()));
        let actor = orkestra_core::Actor::parse("user:cli").unwrap();
        let call = r.core.invoke("web.fetch", json!({ "url": "https://ornek.example/yavas", "render": true }), &actor, orkestra_core::Door::Internal);
        let cut = tokio::time::timeout(Duration::from_millis(2000), call).await;
        assert!(cut.is_err(), "the call ended before the cut: {cut:?}");
        assert!(r.daemon.browser.pid().is_some(), "control: the browser was open while the call ran");
        let deadline = Instant::now() + Duration::from_secs(6);
        while r.daemon.browser.pid().is_some() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(r.daemon.browser.pid(), None, "the browser opened by a dropped call stayed open");
        r.daemon.browser.test_env.lock().unwrap().retain(|(k, _)| k != "FAKE_SLOW");
        let v = ok(&r, "web.fetch", json!({ "url": "https://ornek.example/yavas", "render": true })).await;
        assert!(v["text"].as_str().unwrap().contains("# Yavas"), "{v}");
        assert_eq!(r.daemon.browser.pid(), None);
        r.stop().await;
    });
}

fn cmds(home: &Path, from: usize) -> Vec<String> {
    log_lines(home)[from..].iter().filter_map(|l| serde_json::from_str::<Value>(l).ok()).map(|v| v["cmd"].as_str().unwrap_or("").to_string()).collect()
}

/// Beklenen (kusur 2): tarayıcı kapalıyken `web.fetch render` ve `tarayici` araması `not_open` vermez. Sıra:
/// `browser.open` (`headless: true`, penceresiz), `browser.tab.new`, `browser.eval`, `browser.tab.close`, `browser.close`; sonra
/// tarayıcı süreci yoktur. Aynı anda iki çağrı: ikisi de başarılı, açma sayısı kapama sayısına eşit. Kullanıcının açtığı tarayıcı (denetim):
/// `web.*` onu yeniden açmaz ve KAPATMAZ, süreç yaşar.
#[test]
fn a_closed_browser_is_opened_without_a_window_and_closed_again() {
    run("gizli", |home| async move {
        let (r, s) = ready(&home).await;
        set(&r, "browser.enabled", json!(true));
        set_html(&r, &home, &web_server::ddg_like_page());
        let v = ok(&r, "web.fetch", json!({ "url": "https://ornek.example/js", "render": true, "format": "text" })).await;
        assert!(v["text"].as_str().unwrap().contains("Rust Programlama Dili"), "{v}");
        // Süreç yokken `browser.status` süreci başlatmaz (sahte programa gitmez): günlük `browser.open` ile başlar.
        assert_eq!(cmds(&home, 0), ["browser.open", "browser.tab.new", "browser.eval", "browser.tab.close", "browser.close"]);
        let open_line = log_lines(&home).into_iter().find(|l| l.contains("\"cmd\":\"browser.open\"")).unwrap();
        assert!(open_line.contains("\"headless\":true"), "{open_line}");
        assert_eq!(r.daemon.browser.pid(), None, "the browser process it opened is still running");

        set(&r, "web.search_provider", json!("tarayici"));
        let n0 = log_lines(&home).len();
        let v = ok(&r, "web.search", json!({ "query": "rust dili" })).await;
        assert_eq!(v["count"], 3, "{v}");
        let c = cmds(&home, n0);
        assert_eq!((c.iter().filter(|x| *x == "browser.open").count(), c.last().cloned()), (1, Some("browser.close".to_string())), "{c:?}");
        assert_eq!(r.daemon.browser.pid(), None);

        // Aynı anda iki çağrı.
        let n0 = log_lines(&home).len();
        let a = agent_post(&r, "user:cli", "web.fetch", json!({ "url": "https://ornek.example/a", "render": true })).await;
        let b = agent_post(&r, "user:cli", "web.fetch", json!({ "url": "https://ornek.example/b", "render": true })).await;
        let (a, b) = (a.await.unwrap(), b.await.unwrap());
        assert_eq!((a["ok"].clone(), b["ok"].clone()), (json!(true), json!(true)), "{a}\n{b}");
        let c = cmds(&home, n0);
        let n = |x: &str| c.iter().filter(|y| *y == x).count();
        // Sayaç: biri öbürünün altından tarayıcıyı kapatmaz (ikisi de başarılı); açma sayısı kapama sayısına eşit.
        assert_eq!((n("browser.open") >= 1, n("browser.open") == n("browser.close"), n("browser.tab.new")), (true, true, 2), "{c:?}");
        eprintln!("ÖLÇÜM iki eş zamanlı çağrıda açma sayısı: {}", n("browser.open"));
        assert_eq!(r.daemon.browser.pid(), None);

        // Denetim: kullanıcı açtı.
        ok(&r, "browser.open", json!({})).await;
        let n0 = log_lines(&home).len();
        ok(&r, "web.fetch", json!({ "url": "https://ornek.example/js", "render": true })).await;
        assert_eq!(cmds(&home, n0), ["browser.status", "browser.tab.new", "browser.eval", "browser.tab.close"]);
        assert!(r.daemon.browser.pid().is_some(), "the user's browser was closed");
        assert!(s.requests().is_empty());
        r.stop().await;
    });
}

/// Beklenen: üç sağlayıcı. `sablon` (varsayılan): 3 sonuç, ilk adres yönlendirmeden çıkarılmış `https://example.org/rust?a=1&b=2`.
/// `searxng`: 3 sonuç, ilk başlık `SearX bir`; adres boşken `search_not_configured`. `tarayici`: özellik `browser` kapalıyken `browser_off`;
/// açıkken sahte tarayıcının arama sayfasından 3 sonuç. `count` 2 → 2 sonuç. Şablonda `{query}` yoksa `search_not_configured`.
#[test]
fn search_three_providers() {
    run("ara", |home| async move {
        let (r, s) = ready(&home).await;
        let v = ok(&r, "web.search", json!({ "query": "rust dili" })).await;
        assert_eq!((v["provider"].clone(), v["count"].clone()), (json!("sablon"), json!(3)), "{v}");
        assert_eq!(v["results"][0]["url"], "https://example.org/rust?a=1&b=2");
        assert!(v["text"].as_str().unwrap().starts_with("1. Rust Programlama Dili"), "{v}");
        assert!(s.requests().iter().any(|p| p == "/html/?q=rust+dili"), "{:?}", s.requests());
        let two = ok(&r, "web.search", json!({ "query": "x", "count": 2 })).await;
        assert_eq!(two["results"].as_array().unwrap().len(), 2);

        set(&r, "web.search_provider", json!("searxng"));
        let v = ok(&r, "web.search", json!({ "query": "orkestra" })).await;
        assert_eq!((v["provider"].clone(), v["count"].clone(), v["results"][0]["title"].clone()), (json!("searxng"), json!(3), json!("SearX bir")), "{v}");
        set(&r, "web.searxng_url", json!(""));
        assert_eq!(err(&r, "web.search", json!({ "query": "x" })).await["code"], "search_not_configured");

        set(&r, "web.search_provider", json!("tarayici"));
        let e = err(&r, "web.search", json!({ "query": "x" })).await;
        assert_eq!(e["code"], "browser_off", "{e}");
        set(&r, "browser.enabled", json!(true));
        set_html(&r, &home, &web_server::ddg_like_page());
        let v = ok(&r, "web.search", json!({ "query": "rust dili" })).await;
        assert_eq!((v["provider"].clone(), v["count"].clone(), v["results"][1]["url"].clone()), (json!("tarayici"), json!(3), json!("https://example.net/ureq")), "{v}");
        let log = log_lines(&home);
        assert!(log.iter().any(|l| l.contains("\"cmd\":\"browser.tab.new\"") && l.contains("html/?q=rust+dili")), "{log:?}");
        assert!(log.iter().any(|l| l.contains("\"cmd\":\"browser.tab.close\"")));

        set(&r, "web.search_provider", json!("sablon"));
        set(&r, "web.search_url", json!("https://x.example/ara"));
        assert_eq!(err(&r, "web.search", json!({ "query": "x" })).await["code"], "search_not_configured");
        assert_eq!(fetch_processes(), 0);
        r.stop().await;
    });
}

/// Beklenen (kusur 1): `sablon` sağlayıcısı 0 sonuç verirse ve `browser` açıksa aynı adres tarayıcıyla yinelenir: 3 sonuç,
/// `provider` `sablon`, `fallback` `tarayici`; sahte tarayıcı `bos/?q=rust+dili` adresini açar. `browser` kapalıyken 0 sonuç
/// cevabının metni tek adımı söyler (`feature.enable browser`) ve tarayıcıya hiçbir istek gitmez. Sonuç veren şablon (denetim)
/// tarayıcıya gitmez.
#[test]
fn template_with_no_results_tries_the_browser() {
    run("yedek", |home| async move {
        let (r, s) = ready(&home).await;
        set(&r, "web.search_url", json!(format!("{}/bos/?q={{query}}", s.base())));
        let v = ok(&r, "web.search", json!({ "query": "rust dili" })).await;
        assert_eq!((v["provider"].clone(), v["count"].clone()), (json!("sablon"), json!(0)), "{v}");
        assert!(v["text"].as_str().unwrap().contains("feature.enable {\"name\": \"browser\"}"), "{v}");
        assert!(log_lines(&home).is_empty(), "the browser was used while its feature is off");
        set(&r, "browser.enabled", json!(true));
        set_html(&r, &home, &web_server::ddg_like_page());
        let v = ok(&r, "web.search", json!({ "query": "rust dili" })).await;
        assert_eq!((v["provider"].clone(), v["fallback"].clone(), v["count"].clone()), (json!("sablon"), json!("tarayici"), json!(3)), "{v}");
        assert_eq!(v["results"][1]["url"], "https://example.net/ureq", "{v}");
        let log = log_lines(&home);
        assert!(log.iter().any(|l| l.contains("\"cmd\":\"browser.tab.new\"") && l.contains("bos/?q=rust+dili")), "{log:?}");
        // Denetim: sonuç veren şablon.
        let n0 = log_lines(&home).len();
        set(&r, "web.search_url", json!(format!("{}/html/?q={{query}}", s.base())));
        let v = ok(&r, "web.search", json!({ "query": "rust dili" })).await;
        assert_eq!((v["count"].clone(), v.get("fallback").is_none()), (json!(3), true), "{v}");
        assert_eq!(log_lines(&home).len(), n0, "a template with results went to the browser");
        assert_eq!(fetch_processes(), 0);
        r.stop().await;
    });
}

async fn agent_post(r: &Running, actor: &str, id: &str, params: Value) -> tokio::task::JoinHandle<Value> {
    let (port, token, id, actor) = (r.port, r.token.clone(), id.to_string(), actor.to_string());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
        let mut resp = agent.post(&format!("http://127.0.0.1:{port}/v1/invoke")).header("Authorization", &format!("Bearer {token}")).send_json(json!({ "id": id, "params": params, "actor": actor })).unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
    })
}

/// Bekleyen kartı `approve` ile cevaplar; `wait` süresince kart düşmezse 0 döner, düşerse kart sayısını.
async fn answer_card(r: &Running, wait: Duration, approve: bool, call: &tokio::task::JoinHandle<Value>) -> usize {
    let deadline = Instant::now() + wait;
    while !call.is_finished() && Instant::now() < deadline {
        let list = ok(r, "approval.list", json!({})).await["approvals"].as_array().cloned().unwrap_or_default();
        if let Some(c) = list.first() {
            ok(r, "approval.respond", json!({ "approval_id": c["approval_id"], "approve": approve })).await;
            return list.len();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    0
}

/// Beklenen (karar 7, adım 6): yerel adres çekilir (sunucu 127.0.0.1'dedir ve `localhost` adıyla da). İzin yalnız kontrol seviyesidir:
/// kullanıcı çağrısı hiçbir seviyede kart düşürmez; ajan çağrısı yalnız `sorar` seviyesinde 1 kart düşürür
/// (program, kritik, tam: kart yok). Kart reddedilince çağrı başarısız olur ve sunucuya istek gitmez.
#[test]
fn permission_is_the_control_level_only() {
    run("izin", |home| async move {
        let (r, s) = ready(&home).await;
        let tid = launch(&r).await;
        let actor = format!("agent:{tid}");
        let by_name = format!("http://localhost:{}/", s.addr.port());
        assert_eq!(ok(&r, "web.fetch", json!({ "url": by_name })).await["status"], 200);
        for level in ["program", "sorar", "kritik", "tam"] {
            ok(&r, "control.level.set", json!({ "level": level, "scope": "global" })).await;
            for (id, params) in [("web.fetch", json!({ "url": s.url("/") })), ("web.search", json!({ "query": "x" }))] {
                let u = post(&r, id, params.clone(), "user:cli").await;
                assert_eq!(u["ok"], true, "{level} {id} user: {u}");
                let call = agent_post(&r, &actor, id, params).await;
                let asks = level == "sorar";
                let seen = answer_card(&r, Duration::from_secs(if asks { 20 } else { 2 }), true, &call).await;
                let v = call.await.unwrap();
                assert_eq!((seen > 0, v["ok"].clone()), (asks, json!(true)), "{level} {id} agent: {v}");
            }
        }
        ok(&r, "control.level.set", json!({ "level": "sorar", "scope": "global" })).await;
        let before = s.requests().len();
        let call = agent_post(&r, &actor, "web.fetch", json!({ "url": s.url("/") })).await;
        assert!(answer_card(&r, Duration::from_secs(20), false, &call).await > 0, "no card");
        let v = call.await.unwrap();
        assert_eq!(v["ok"], false, "{v}");
        assert_eq!(s.requests().len(), before, "a denied call reached the server");
        r.stop().await;
    });
}

/// Ölçüm (kanıt dosyasına yazılır): yerel sayfada `web.fetch` süresi, komut kapısından (süreç başlatma dahil). Üst sınır gevşek: yalnız takılmayı yakalar.
#[test]
fn local_fetch_time_is_measured() {
    run("olcum", |home| async move {
        let (r, s) = ready(&home).await;
        let mut ms = Vec::new();
        for _ in 0..7 {
            let t = Instant::now();
            let v = ok(&r, "web.fetch", json!({ "url": s.url("/") })).await;
            ms.push((t.elapsed().as_millis() as u64, v["elapsed_ms"].as_u64().unwrap()));
        }
        eprintln!("ÖLÇÜM web.fetch yerel sayfa, komut kapısından (toplam ms, indirici içi ms): {ms:?}");
        assert!(ms.iter().all(|(total, _)| *total < 3000), "{ms:?}");
        r.stop().await;
    });
}
