//! Adım 6 (MIMARI §16.2, AC-039/AC-040): `media` özelliğinin iskeleti, gerçek çekirdekte yalnız yardımcılarla.
//! `orkestra-media` yerine küçük bir PowerShell yardımcısı koşar (`MediaHub.test_command`): her isteği
//! `FAKE_LOG`'a yazar, yazan komutta `params.output` yoluna `SONUC` yazar; `FAKE_TAMPER` doluysa girdiyi bozar
//! (özgün dosya korumasının kırmızı denetimi). İndirme `orkestra-fetch`'in kendi sınama sunucusuyla (127.0.0.1)
//! yapılır; gerçek bir model, motor ya da site yoktur.
//!
//! İndirici `target/debug/orkestra-fetch.exe` derlenmiş olmalıdır (cargo build -p orkestra-fetch).
//! Beklenen değerler çalıştırmadan önce yazılıdır.

#[path = "../../orkestra-fetch/tests/support/range_server.rs"]
mod range_server;

use orkestra_daemon::Running;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn run<F, Fut>(tag: &str, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let p = std::env::temp_dir().join(format!("orkestra-medya-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&p).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(body(p.clone()));
    rt.shutdown_timeout(Duration::from_secs(15));
    let _ = std::fs::remove_dir_all(&p);
}

fn hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn file_sha(p: &Path) -> String {
    hex(&std::fs::read(p).unwrap())
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fetch_exe() -> PathBuf {
    let exe = root().join("target/debug/orkestra-fetch.exe");
    assert!(exe.is_file(), "build the downloader first: cargo build -p orkestra-fetch ({})", exe.display());
    exe
}

fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fake.toml"), "name = \"fake\"\ntitle = \"Fake agent\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo agent-ok\"]\n").unwrap();
    dir
}

fn log_path(home: &Path) -> PathBuf {
    home.join("fake-media.log")
}

fn log_lines(home: &Path) -> Vec<String> {
    std::fs::read_to_string(log_path(home)).unwrap_or_default().lines().map(str::to_string).collect()
}

fn fake_media(home: &Path) -> (PathBuf, Vec<String>) {
    let script = home.join("fake-media.ps1");
    std::fs::write(
        &script,
        r#"$o = [Console]::Out
$o.WriteLine('{"event":"media.ready","data":{"pid":1}}')
while ($true) {
  $l = [Console]::In.ReadLine()
  if ($l -eq $null) { break }
  if ($env:FAKE_LOG) { Add-Content -Path $env:FAKE_LOG -Value $l }
  $r = $l | ConvertFrom-Json
  $id = $r.id
  if ($r.cmd -eq 'shutdown') { $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"stopping":true}}'); break }
  $out = $r.params.output
  if ($out) {
    Set-Content -Path $out -Value 'SONUC' -NoNewline
    if ($env:FAKE_TAMPER -and $r.params.input) { Add-Content -Path $r.params.input -Value 'BOZUK' }
  }
  $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"echo":"' + $r.cmd + '"}}')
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
    *r.daemon.media.test_command.lock().unwrap() = Some(fake_media(home));
    r.daemon.media.test_env.lock().unwrap().push(("FAKE_LOG".into(), log_path(home).display().to_string()));
    *r.daemon.local.test_bin_dir.lock().unwrap() = Some(fetch_exe().parent().unwrap().to_path_buf());
    r
}

fn set(r: &Running, key: &str, v: Value) {
    r.core.write_setting_as(key, "", Some(&v), "user:cli", None).unwrap();
}

fn on(r: &Running) {
    set(r, "media.enabled", json!(true));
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

async fn launch(r: &Running) -> u64 {
    ok(r, "agent.launch", json!({ "program": "fake" })).await["terminal"]["id"].as_u64().unwrap()
}

async fn cards(r: &Running) -> Vec<Value> {
    ok(r, "approval.list", json!({})).await["approvals"].as_array().cloned().unwrap_or_default()
}

/// Ajan çağrısı; `asks` kart düşmesi gerekip gerekmediğini söyler; kart onaylanır. (kart sayısı, ilk kart, cevap).
async fn agent_call(r: &Running, tid: u64, id: &str, params: Value, asks: bool) -> (usize, Value, Value) {
    let (port, token, idc, actor, pc) = (r.port, r.token.clone(), id.to_string(), format!("agent:{tid}"), params.clone());
    let pending = tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
        let mut resp = agent.post(&format!("http://127.0.0.1:{port}/v1/invoke")).header("Authorization", &format!("Bearer {token}")).send_json(json!({ "id": idc, "params": pc, "actor": actor })).unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
    });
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
        ok(r, "approval.respond", json!({ "approval_id": list[0]["approval_id"], "approve": true })).await;
        // A second card for the same call must never fall.
        let deadline = Instant::now() + Duration::from_millis(1500);
        while !pending.is_finished() && Instant::now() < deadline {
            let l = cards(r).await;
            assert!(l.is_empty(), "{id} {params}: a second card fell: {l:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    } else {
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

fn guide_ids(md: &str, prefix: &str) -> Vec<String> {
    md.lines().filter_map(|l| l.strip_prefix("## `")).filter_map(|l| l.split('`').next()).filter(|id| id.starts_with(prefix)).map(str::to_string).collect()
}

async fn wait_job(r: &Running, job: &str, secs: u64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let v = ok(r, "image.job.status", json!({ "job_id": job })).await;
        if v["state"] != "running" {
            return v;
        }
        assert!(Instant::now() < deadline, "job {job} still running: {v}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn until<F: Fn() -> bool>(what: &str, secs: u64, f: F) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < deadline, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

const IMAGE_IDS: [&str; 13] = [
    "image.edit", "image.engine.status", "image.engine.update", "image.generate", "image.job.cancel", "image.job.status",
    "image.models.list", "image.models.pull", "image.models.remove", "image.models.use", "image.preview", "image.text.find", "image.text.replace",
];
const PDF_IDS: [&str; 14] = [
    "pdf.add_image", "pdf.add_text", "pdf.form.fields", "pdf.form.fill", "pdf.info", "pdf.merge", "pdf.ocr",
    "pdf.pages.delete", "pdf.pages.reorder", "pdf.pages.rotate", "pdf.render", "pdf.split", "pdf.tables", "pdf.text",
];

/// Beklenen: kapalıyken her `image.*` ve `pdf.*` komutu `feature_off` verir (açma ipucu `media`), süreç yoktur, yardımcı hiç koşmamıştır; `feature.list`
/// özelliği `enabled: false` ve `["image.*", "pdf.*"]` deseniyle gösterir (MCP araç listesi buna bakar). Açınca rehber 13 + 14 = 27 komutu AYNEN bu
/// adlarla listeler ve açmak süreç başlatmaz.
#[test]
fn off_hides_every_command_and_on_shows_27() {
    run("kapali", |home| async move {
        let r = start(&home).await;
        for id in IMAGE_IDS.iter().chain(PDF_IDS.iter()) {
            let e = err(&r, id, json!({})).await;
            assert_eq!(e["code"], "feature_off", "{id}: {e}");
            assert!(e["enable"].as_str().unwrap_or("").contains("media"), "{id}: {e}");
        }
        // Defter kapalı özelliğin komutlarını rehberden gizlemez (çekirdek kuralı, browser ile aynı); ajanın araç listesi
        // `feature.list`'teki `enabled` ile süzülür (cli mcp.rs, sınama `media_tools_follow_the_media_switch_...`).
        assert_eq!(r.daemon.media.pid(), None);
        assert!(log_lines(&home).is_empty(), "the stand-in ran while the feature was off");
        let list = ok(&r, "feature.list", json!({})).await;
        let f = list["features"].as_array().unwrap().iter().find(|f| f["name"] == "media").expect("media is in feature.list").clone();
        assert_eq!((f["enabled"].clone(), f["commands"].clone()), (json!(false), json!(["image.*", "pdf.*"])), "{f}");
        on(&r);
        let mut all: Vec<String> = Vec::new();
        for topic in ["image", "pdf"] {
            let md = ok(&r, "guide.render", json!({ "topic": topic })).await["markdown"].as_str().unwrap_or("").to_string();
            all.extend(guide_ids(&md, &format!("{topic}.")));
        }
        all.sort();
        all.dedup();
        let mut want: Vec<String> = IMAGE_IDS.iter().chain(PDF_IDS.iter()).map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(all, want);
        assert_eq!(all.len(), 27);
        assert_eq!(r.daemon.media.pid(), None, "turning the feature on must not start the process");
        r.stop().await;
    });
}

/// Beklenen: okuyan komutların izni `read`, öbürleri `write`; `image.models.remove` kritik (`is_critical_call`),
/// `image.models.list` ve `pdf.pages.delete` kritik DEĞİL.
#[test]
fn permissions_of_the_registry_and_the_critical_remove() {
    run("izin", |home| async move {
        let r = start(&home).await;
        let reads = ["pdf.info", "pdf.text", "pdf.tables", "pdf.render", "image.preview", "image.text.find", "image.models.list", "image.engine.status", "image.job.status", "pdf.form.fields"];
        for id in IMAGE_IDS.iter().chain(PDF_IDS.iter()) {
            let spec = r.core.registry.get(id).unwrap_or_else(|| panic!("{id} not in the registry"));
            let want = if reads.contains(id) { orkestra_core::Permission::Read } else { orkestra_core::Permission::Write };
            assert_eq!(spec.permission, want, "{id}");
        }
        assert!(r.core.is_critical_call("image.models.remove", &json!({ "model": "lama-onnx", "confirm": true })));
        assert!(!r.core.is_critical_call("image.models.list", &json!({})));
        assert!(!r.core.is_critical_call("pdf.pages.delete", &json!({ "input": "C:/x.pdf", "pages": "1" })));
        r.stop().await;
    });
}

/// Beklenen (seviye × komut, bir ajan çağrısı; K = bir onay kartı):
///
/// | seviye  | pdf.info (okur) | pdf.pages.delete (yazar) | image.models.remove (kritik) |
/// |---------|-----------------|--------------------------|------------------------------|
/// | program | -               | -                        | K                            |
/// | sorar   | -               | K                        | K                            |
/// | kritik  | -               | -                        | K                            |
/// | tam     | -               | -                        | -                            |
///
/// Kritik kart kural kimliği `silme.gorsel-model-sil` taşır (`sorar` dışında).
#[test]
fn control_levels_with_read_write_and_critical_media_commands() {
    run("seviye", |home| async move {
        let r = start(&home).await;
        on(&r);
        let tid = launch(&r).await;
        let input = home.join("belge.pdf");
        std::fs::write(&input, b"%PDF-1.4 ozgun").unwrap();
        let table = [("program", false, true), ("sorar", true, true), ("kritik", false, true), ("tam", false, false)];
        for (level, write_asks, remove_asks) in table {
            ok(&r, "control.level.set", json!({ "level": level, "scope": "global" })).await;
            let (n, _, v) = agent_call(&r, tid, "pdf.info", json!({ "input": input.display().to_string() }), false).await;
            assert_eq!((n, v["ok"].clone()), (0, json!(true)), "{level} pdf.info: {v}");
            let (n, _, v) = agent_call(&r, tid, "pdf.pages.delete", json!({ "input": input.display().to_string(), "pages": "1" }), write_asks).await;
            assert_eq!((n > 0, v["ok"].clone()), (write_asks, json!(true)), "{level} pdf.pages.delete: {v}");
            let (n, card, v) = agent_call(&r, tid, "image.models.remove", json!({ "model": "lama-onnx", "confirm": true }), remove_asks).await;
            assert_eq!((n > 0, v["ok"].clone()), (remove_asks, json!(true)), "{level} image.models.remove: {v}");
            if remove_asks && level != "sorar" {
                assert_eq!(card["params"]["_critical"]["rule"], "silme.gorsel-model-sil", "{card}");
            }
        }
        r.stop().await;
    });
}

/// Beklenen: yazan komut (`pdf.pages.delete`) `output` verilmeden çağrılınca sonuç girdinin yanına
/// `belge.duzenlendi.pdf` adıyla yazılır, ikinci çağrı `belge.duzenlendi-2.pdf`; özgün dosyanın sha256'sı komuttan
/// önce ve sonra aynıdır ve cevapta `input_sha256` olarak döner. `output` girdinin kendisiyse `would_overwrite_input`
/// ve istek programa hiç gitmez. Yardımcı girdiyi bozunca (`FAKE_TAMPER`) komut `input_changed` verir.
#[test]
fn the_original_file_never_changes_and_the_result_gets_a_new_name() {
    run("ozgun", |home| async move {
        let r = start(&home).await;
        on(&r);
        let input = home.join("belge.pdf");
        std::fs::write(&input, b"%PDF-1.4 ozgun belge").unwrap();
        let before = file_sha(&input);
        let v = ok(&r, "pdf.pages.delete", json!({ "input": input.display().to_string(), "pages": "2" })).await;
        let out1 = home.join("belge.duzenlendi.pdf");
        assert_eq!(PathBuf::from(v["output"].as_str().unwrap()), out1, "{v}");
        assert_eq!(std::fs::read_to_string(&out1).unwrap(), "SONUC");
        assert_eq!(file_sha(&input), before, "the original changed");
        assert_eq!(v["input_sha256"][0], json!(before), "{v}");
        let v = ok(&r, "pdf.pages.rotate", json!({ "input": input.display().to_string(), "pages": "1", "degrees": 90 })).await;
        assert_eq!(PathBuf::from(v["output"].as_str().unwrap()), home.join("belge.duzenlendi-2.pdf"), "{v}");
        assert_eq!(file_sha(&input), before);
        let n = log_lines(&home).len();
        let e = err(&r, "pdf.add_text", json!({ "input": input.display().to_string(), "output": input.display().to_string(), "page": 1, "text": "x", "x": 1, "y": 1 })).await;
        assert_eq!(e["code"], "would_overwrite_input", "{e}");
        assert_eq!(log_lines(&home).len(), n, "a refused call reached the program");
        // Önizleme parametreleri (`inline`, `inline_max_edge`, `pdf.render pages`) defter şemasından geçip programa
        // aynen ulaşır; sınır dışı kenar şemada reddedilir ve programa gitmez.
        let img = home.join("afis.png");
        std::fs::write(&img, b"PNG").unwrap();
        ok(&r, "image.text.replace", json!({ "input": img.display().to_string(), "replacements": [{"from": "a", "to": "b"}], "inline": true, "inline_max_edge": 512 })).await;
        ok(&r, "pdf.render", json!({ "input": input.display().to_string(), "pages": "1-2", "inline": true, "inline_max_edge": 160 })).await;
        let sent: Vec<Value> = log_lines(&home)[n..].iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!((sent[0]["cmd"].clone(), sent[0]["params"]["inline"].clone(), sent[0]["params"]["inline_max_edge"].clone()), (json!("image.text.replace"), json!(true), json!(512)), "{sent:?}");
        assert_eq!((sent[1]["params"]["pages"].clone(), sent[1]["params"]["inline_max_edge"].clone()), (json!("1-2"), json!(160)), "{sent:?}");
        let n = log_lines(&home).len();
        let bad = [
            ("image.text.replace", json!({ "input": img.display().to_string(), "replacements": [{"from": "a", "to": "b"}], "inline": true, "inline_max_edge": 1601 })),
            ("pdf.render", json!({ "input": input.display().to_string(), "inline": true, "inline_max_edge": 8 })),
            ("pdf.render", json!({ "input": input.display().to_string(), "inline": "evet" })),
        ];
        for (id, p) in bad {
            let e = err(&r, id, p.clone()).await;
            assert_eq!(e["code"], "bad_params", "{id} {p}: {e}");
        }
        assert_eq!(log_lines(&home).len(), n, "a call with a bad edge reached the program");
        // Kırmızı denetim: yardımcı girdiyi bozar.
        ok(&r, "feature.disable", json!({ "name": "media" })).await;
        r.daemon.media.test_env.lock().unwrap().push(("FAKE_TAMPER".into(), "1".into()));
        on(&r);
        let e = err(&r, "pdf.pages.delete", json!({ "input": input.display().to_string(), "pages": "1" })).await;
        assert_eq!(e["code"], "input_changed", "{e}");
        r.stop().await;
    });
}

/// Beklenen: gömülü katalogda en az 9 satır, hiçbir lisans AGPL ya da GPL değil; FLUX.1 Kontext ve FLUX.2 klein 9B
/// `license_warning` taşır, Apache-2.0 olanlar taşımaz; pdfium satırı MIT ve 4 136 978 bayt. Dosya adı notta olmayan
/// model (Qwen-Image-Edit gövdesi) `file_unknown` ile indirilmez ve iş açılmaz.
#[test]
fn catalog_has_no_copyleft_and_unknown_files_are_not_downloaded() {
    run("katalog", |home| async move {
        let r = start(&home).await;
        on(&r);
        let l = ok(&r, "image.models.list", json!({})).await;
        let models = l["models"].as_array().unwrap();
        assert!(models.len() >= 9, "{l}");
        for m in models {
            let lic = m["license"].as_str().unwrap_or("").to_uppercase();
            assert!(!lic.contains("GPL"), "{m}");
        }
        let by = |id: &str| models.iter().find(|m| m["id"] == id).unwrap_or_else(|| panic!("{id} missing")).clone();
        assert_eq!(by("flux1-kontext-dev-q4km")["license_warning"], true);
        assert_eq!(by("flux2-klein-9b-q4")["license_warning"], true);
        assert_eq!(by("flux2-klein-4b-q4")["license_warning"], false);
        let pdfium = by("pdfium-win-x64");
        assert_eq!((pdfium["license"].clone(), pdfium["bytes"].clone()), (json!("MIT"), json!(4_136_978u64)), "{pdfium}");
        // VAE dosyası kaynak tabloda olmayan model ve özeti okunmamış yazı kodlayıcılı model indirilemez.
        for id in ["flux2-klein-4b-q4", "flux1-kontext-dev-q4km"] {
            let e = err(&r, "image.models.pull", json!({ "model": id })).await;
            assert_eq!(e["code"], "file_unknown", "{id}: {e}");
        }
        assert_eq!(ok(&r, "image.job.status", json!({})).await["jobs"], json!([]));
        let s = ok(&r, "image.engine.status", json!({})).await;
        assert_eq!((s["version"].clone(), s["download_ready"].clone(), s["active"].clone()), (json!("master-1270-ff73b3f"), json!(true), Value::Null), "{s}");
        assert!(!orkestra_daemon::media::stop_llama_for_image(&r.daemon).await, "no language model engine runs");
        r.stop().await;
    });
}

fn test_catalog(home: &Path, srv: &range_server::Server, files: &[(&str, &[u8], &str)]) {
    std::fs::create_dir_all(home.join("media")).unwrap();
    let mut t = String::from("hf_base = \"\"\n[[model]]\nid = \"deneme\"\ntitle = \"Deneme\"\nkind = \"edit\"\nlicense = \"Apache-2.0\"\n");
    for (name, body, sha) in files {
        t.push_str(&format!("[[model.files]]\nrole = \"body\"\nname = \"{name}\"\nbytes = {}\nsha256 = \"{sha}\"\nurl = \"{}\"\n", body.len(), srv.url(&format!("/m/{name}"))));
    }
    std::fs::write(home.join("media/image-models.toml"), t).unwrap();
}

/// Beklenen: ilk indirme 70 000 baytta kesilir ve iş `error` olur, `.part` 0 < k ≤ 70 000 bayttır; ikinci
/// `image.models.pull` `resumed_from = k` verir, sunucu `Range: bytes=k-` alır, iş `done` olur; özeti katalogda olan
/// dosya `digest_verified: true`, özeti boş olan `false` ve "özet doğrulanamadı" taşır. Model kurulu görünür,
/// `image.models.use` ayarı yazar; `confirm` olmadan silme `confirm_required`, onaylı silme klasörü siler ve etkin
/// model ayarı boşalır.
#[test]
fn pull_resumes_checks_the_digest_and_remove_needs_confirm() {
    run("indir", |home| async move {
        let srv = range_server::Server::start();
        let a: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let b: Vec<u8> = (0..5_000u32).map(|i| (i % 7) as u8).collect();
        srv.add_file("/m/a.bin", a.clone());
        srv.add_file("/m/b.bin", b.clone());
        srv.cut_after("/m/a.bin", 70_000);
        let r = start(&home).await;
        on(&r);
        test_catalog(&home, &srv, &[("a.bin", &a, &hex(&a)), ("b.bin", &b, "")]);
        let e = err(&r, "image.models.use", json!({ "model": "deneme" })).await;
        assert_eq!(e["code"], "model_not_installed", "{e}");
        let p1 = ok(&r, "image.models.pull", json!({ "model": "deneme" })).await;
        assert_eq!(p1["resumed_from"], 0, "{p1}");
        let d1 = wait_job(&r, p1["job_id"].as_str().unwrap(), 30).await;
        assert_eq!(d1["state"], "error", "first try is cut: {d1}");
        let dir = PathBuf::from(p1["path"].as_str().unwrap());
        let k = std::fs::metadata(dir.join("a.bin.part")).unwrap().len();
        assert!(k > 0 && k <= 70_000, "part file has {k} bytes");
        let p2 = ok(&r, "image.models.pull", json!({ "model": "deneme" })).await;
        assert_eq!(p2["resumed_from"], k, "{p2}");
        let d2 = wait_job(&r, p2["job_id"].as_str().unwrap(), 30).await;
        assert_eq!(d2["state"], "done", "{d2}");
        let want = format!("bytes={k}-");
        assert!(srv.requests_for("/m/a.bin").iter().any(|q| q.method == "GET" && q.range.as_deref() == Some(want.as_str())), "no resume request");
        let files = d2["files"].as_array().unwrap();
        assert_eq!((files[0]["name"].clone(), files[0]["digest_verified"].clone()), (json!("a.bin"), json!(true)), "{d2}");
        assert_eq!((files[1]["name"].clone(), files[1]["digest_verified"].clone(), files[1]["note"].clone()), (json!("b.bin"), json!(false), json!("özet doğrulanamadı")), "{d2}");
        assert_eq!(std::fs::read(dir.join("a.bin")).unwrap(), a);
        assert_eq!(std::fs::read(dir.join("b.bin")).unwrap(), b);
        let l = ok(&r, "image.models.list", json!({})).await;
        assert_eq!(l["models"][0]["installed"], true, "{l}");
        ok(&r, "image.models.use", json!({ "model": "deneme" })).await;
        assert_eq!(r.core.setting("media.active_image_model", None), json!("deneme"));
        let e = err(&r, "image.models.remove", json!({ "model": "deneme" })).await;
        assert_eq!(e["code"], "confirm_required", "{e}");
        assert!(dir.exists());
        let rm = ok(&r, "image.models.remove", json!({ "model": "deneme", "confirm": true })).await;
        assert_eq!((rm["removed"].clone(), rm["bytes"].clone()), (json!(true), json!(a.len() + b.len())), "{rm}");
        assert!(!dir.exists());
        assert_eq!(r.core.setting("media.active_image_model", None), json!(""));
        r.stop().await;
    });
}

/// Beklenen: katalog özetiyle uyuşmayan dosya hiç kurulmaz (iş `error`, son dosya yok); diskte yer yoksa
/// (`test_free_bytes` 10) `disk_full` ve iş açılmaz.
#[test]
fn wrong_digest_is_refused_and_a_full_disk_stops_the_pull() {
    run("ozet", |home| async move {
        let srv = range_server::Server::start();
        let a: Vec<u8> = (0..50_000u32).map(|i| (i % 13) as u8).collect();
        srv.add_file("/m/a.bin", a.clone());
        let r = start(&home).await;
        on(&r);
        test_catalog(&home, &srv, &[("a.bin", &a, &"0".repeat(64))]);
        let p = ok(&r, "image.models.pull", json!({ "model": "deneme" })).await;
        let d = wait_job(&r, p["job_id"].as_str().unwrap(), 30).await;
        assert_eq!(d["state"], "error", "{d}");
        let dir = PathBuf::from(p["path"].as_str().unwrap());
        assert!(!dir.join("a.bin").exists(), "a file with a wrong digest was kept");
        assert_eq!(ok(&r, "image.models.list", json!({})).await["models"][0]["installed"], false);
        *r.daemon.media.test_free_bytes.lock().unwrap() = Some(10);
        let jobs = ok(&r, "image.job.status", json!({})).await["jobs"].as_array().unwrap().len();
        let e = err(&r, "image.models.pull", json!({ "model": "deneme" })).await;
        assert_eq!(e["code"], "disk_full", "{e}");
        assert_eq!(ok(&r, "image.job.status", json!({})).await["jobs"].as_array().unwrap().len(), jobs, "a job opened on a full disk");
        r.stop().await;
    });
}

/// Beklenen: sessiz kip açık ve listedeki program çalışırken `pdf.info` `quiet_mode` verir ve yardımcı koşmaz; kapatınca
/// koşar. İlk istek süreci başlatır, isteğe `settings` eklenir (`output_name` varsayılan, `idle_seconds` 120,
/// `models_dir` `<home>/media-models`); `feature.disable media` süreci durdurur.
#[test]
fn quiet_mode_refuses_and_disabling_stops_the_process() {
    run("sessiz", |home| async move {
        let r = start(&home).await;
        on(&r);
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
        set(&r, "quiet.enabled", json!(true));
        set(&r, "agents.quiet_programs", json!(me));
        let e = err(&r, "pdf.info", json!({ "input": "C:/yok.pdf" })).await;
        assert_eq!(e["code"], "quiet_mode", "{e}");
        let e = err(&r, "image.edit", json!({ "input": "C:/yok.png", "prompt": "x" })).await;
        assert_eq!(e["code"], "quiet_mode", "{e}");
        assert!(log_lines(&home).is_empty());
        set(&r, "quiet.enabled", json!(false));
        ok(&r, "pdf.info", json!({ "input": "C:/yok.pdf" })).await;
        let pid = r.daemon.media.pid().expect("the first call starts the process");
        let line: Value = serde_json::from_str(log_lines(&home).last().unwrap()).unwrap();
        assert_eq!(line["cmd"], "pdf.info");
        let s = &line["settings"];
        assert_eq!((s["output_name"].clone(), s["idle_seconds"].clone()), (json!("{ad}.duzenlendi"), json!(120)), "{s}");
        assert_eq!(PathBuf::from(s["models_dir"].as_str().unwrap()), home.join("media-models"));
        ok(&r, "feature.disable", json!({ "name": "media" })).await;
        let d = r.daemon.clone();
        until("process stops", 10, || d.media.pid().is_none()).await;
        let out = std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
        assert!(!String::from_utf8_lossy(&out.stdout).contains(&pid.to_string()), "the process is still alive");
        r.stop().await;
    });
}

/// Beklenen: kısıtlı klasör açık ve girdi o klasördeyken ajanın `output` vermeden çağırdığı yazan komut (`tam`
/// seviyesinde) TEK kart düşürür (sonuç yolu girdinin klasöründedir; ikinci kart yok); onaylanınca komut koşar.
#[test]
fn restricted_folder_asks_once_for_a_write_without_output() {
    run("kisitli", |home| async move {
        let r = start(&home).await;
        on(&r);
        let tid = launch(&r).await;
        let work = home.join("gizli");
        std::fs::create_dir_all(&work).unwrap();
        let input = work.join("belge.pdf");
        std::fs::write(&input, b"%PDF-1.4 ozgun").unwrap();
        set(&r, "restricted_folders.enabled", json!(true));
        set(&r, "permission.restricted_folders", json!(work.display().to_string()));
        ok(&r, "control.level.set", json!({ "level": "tam", "scope": "global" })).await;
        let (n, _, v) = agent_call(&r, tid, "pdf.pages.delete", json!({ "input": input.display().to_string(), "pages": "1" }), true).await;
        assert_eq!((n, v["ok"].clone()), (1, json!(true)), "{v}");
        assert!(work.join("belge.duzenlendi.pdf").exists());
        r.stop().await;
    });
}

/// Beklenen: katalogdaki `.tgz` dosyası (Pdfium paketinin biçimi) indirilince açılır: `<model klasörü>/pk/bin/pdfium.dll`
/// dosyasının baytları paketteki baytlarla aynıdır, arşiv silinir, model "kurulu" görünür.
#[test]
fn a_tgz_package_is_unpacked_and_counts_as_installed() {
    run("tgz", |home| async move {
        use std::io::Write;
        let body = b"MZ-sahte-pdfium";
        let mut tar = vec![0u8; 512];
        let name = b"bin/pdfium.dll";
        tar[..name.len()].copy_from_slice(name);
        tar[100..107].copy_from_slice(b"0000644");
        tar[124..135].copy_from_slice(format!("{:011o}", body.len()).as_bytes());
        tar[156] = b'0';
        tar.extend_from_slice(body);
        tar.resize(tar.len().div_ceil(512) * 512, 0);
        tar.extend_from_slice(&[0u8; 1024]);
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(&tar).unwrap();
        let tgz = e.finish().unwrap();
        let srv = range_server::Server::start();
        srv.add_file("/m/pk.tgz", tgz.clone());
        let r = start(&home).await;
        on(&r);
        test_catalog(&home, &srv, &[("pk.tgz", &tgz, &hex(&tgz))]);
        let p = ok(&r, "image.models.pull", json!({ "model": "deneme" })).await;
        let d = wait_job(&r, p["job_id"].as_str().unwrap(), 30).await;
        assert_eq!(d["state"], "done", "{d}");
        let dir = PathBuf::from(p["path"].as_str().unwrap());
        assert_eq!(std::fs::read(dir.join("pk").join("bin").join("pdfium.dll")).unwrap(), body);
        assert!(!dir.join("pk.tgz").exists());
        let l = ok(&r, "image.models.list", json!({})).await;
        assert_eq!(l["models"][0]["installed"], true, "{l}");
        r.stop().await;
    });
}

fn engine_zip(marker: &str) -> Vec<u8> {
    use std::io::Write as _;
    let mut bytes = Vec::new();
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut bytes));
    let o: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
    z.start_file("sd-server.exe", o).unwrap();
    z.write_all(marker.as_bytes()).unwrap();
    z.finish().unwrap();
    bytes
}

fn release(srv: &range_server::Server, tag: &str, file: &str, body: &[u8], digest_of: &[u8]) -> Vec<u8> {
    srv.add_file(&format!("/dl/{tag}/{file}"), body.to_vec());
    json!({ "tag_name": tag, "assets": [
        { "name": "sd-master-zzz-bin-win-vulkan-x64.zip", "size": 1, "digest": "sha256:00", "browser_download_url": "http://127.0.0.1:1/x" },
        { "name": file, "size": body.len(), "digest": format!("sha256:{}", hex(digest_of)), "browser_download_url": srv.url(&format!("/dl/{tag}/{file}")) },
    ]})
    .to_string()
    .into_bytes()
}

/// Beklenen: `image.engine.update` sürümü, dosya adını, boyutu ve özeti kaynağın sürüm cevabından alır (katalogda
/// yazılı olmayan yeni etiket ve yeni dosya adı); özeti tutmayan paket `error` olur, klasörü kalmaz ve etkin sürüm
/// değişmez; sürüm cevabı okunamazsa katalogdaki sabit sürüm iner ve cevap nedeni taşır.
#[test]
fn engine_update_reads_the_release_refuses_a_wrong_digest_and_falls_back() {
    run("surum", |home| async move {
        let srv = range_server::Server::start();
        let (new, pinned) = (engine_zip("yeni"), engine_zip("sabit"));
        srv.add_file("/api/iyi", release(&srv, "master-9999-abc", "sd-master-abc-bin-win-cpu-x64.zip", &new, &new));
        srv.add_file("/api/bozuk", release(&srv, "master-10000-def", "sd-master-def-bin-win-cpu-x64.zip", &new, &pinned));
        srv.add_file("/rel/sabit.zip", pinned.clone());
        std::fs::create_dir_all(home.join("local")).unwrap();
        let catalog = |api: &str| {
            std::fs::write(
                home.join("local/engines.toml"),
                format!(
                    "version = \"x\"\nbase = \"\"\n[[engine]]\nname = \"sd-server\"\nversion = \"master-1-sabit\"\nbase = \"{}/rel\"\nreleases_url = \"{}\"\n[[engine.package]]\nname = \"cpu\"\nbackend = \"cpu\"\nfile = \"sabit.zip\"\nasset = \"sd-*-bin-win-cpu-x64.zip\"\nbytes = {}\nsha256 = \"{}\"\n",
                    srv.base(),
                    srv.url(api),
                    pinned.len(),
                    hex(&pinned)
                ),
            )
            .unwrap();
        };
        let r = start(&home).await;
        on(&r);
        catalog("/api/iyi");
        let u = ok(&r, "image.engine.update", json!({ "package": "cpu" })).await;
        assert_eq!((u["version"].clone(), u["release_source"].clone(), u["release_error"].clone()), (json!("master-9999-abc"), json!("release"), Value::Null), "{u}");
        let d = wait_job(&r, u["job_id"].as_str().unwrap(), 30).await;
        assert_eq!(d["state"], "done", "{d}");
        let root = home.join("engines/sd-server");
        assert_eq!(std::fs::read_to_string(root.join("master-9999-abc/cpu/sd-server.exe")).unwrap(), "yeni");
        let s = ok(&r, "image.engine.status", json!({})).await;
        assert_eq!(s["active"], json!({ "version": "master-9999-abc", "package": "cpu" }), "{s}");
        let again = ok(&r, "image.engine.update", json!({ "package": "cpu" })).await;
        assert_eq!((again["job_id"].clone(), again["switched"].clone()), (Value::Null, json!(true)), "{again}");

        catalog("/api/bozuk");
        let u = ok(&r, "image.engine.update", json!({ "package": "cpu" })).await;
        let d = wait_job(&r, u["job_id"].as_str().unwrap(), 30).await;
        assert_eq!(d["state"], "error", "{d}");
        assert!(d["error"].as_str().unwrap().contains("digest_mismatch"), "{d}");
        assert!(!root.join("master-10000-def/cpu").exists(), "a refused package leaves no folder");
        let s = ok(&r, "image.engine.status", json!({})).await;
        assert_eq!(s["active"]["version"], "master-9999-abc", "{s}");

        catalog("/api/yok");
        let u = ok(&r, "image.engine.update", json!({ "package": "cpu" })).await;
        assert_eq!((u["version"].clone(), u["release_source"].clone()), (json!("master-1-sabit"), json!("catalog")), "{u}");
        assert!(u["release_error"].as_str().is_some_and(|e| !e.is_empty()), "{u}");
        let d = wait_job(&r, u["job_id"].as_str().unwrap(), 30).await;
        assert_eq!(d["state"], "done", "{d}");
        assert_eq!(std::fs::read_to_string(root.join("master-1-sabit/cpu/sd-server.exe")).unwrap(), "sabit");
        r.stop().await;
    });
}

/// Beklenen (brif karar 2): gömülü katalogda adı dolu her dosyanın baytı, adresi ve 64 haneli özeti vardır; adı boş
/// dosyanın adresi ve özeti boştur (model `file_unknown` ile indirilmez). Motorun her paketinde bayt ve özet vardır.
#[test]
fn every_named_catalog_file_has_bytes_and_a_full_digest() {
    let cat: toml::Value = toml::from_str(orkestra_core::registry::IMAGE_MODELS).unwrap();
    let hexed = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    let mut named = 0;
    for m in cat["model"].as_array().unwrap() {
        for f in m.get("files").and_then(|f| f.as_array()).into_iter().flatten() {
            let text = |k: &str| f.get(k).and_then(|v| v.as_str()).unwrap_or("");
            let who = format!("{} {}", m["id"], text("role"));
            if text("name").is_empty() {
                assert_eq!((text("url"), text("sha256")), ("", ""), "{who}");
            } else {
                named += 1;
                assert!(f.get("bytes").and_then(|v| v.as_integer()).unwrap_or(0) > 0, "{who}: bytes");
                assert!(hexed(text("sha256")), "{who}: sha256 {}", text("sha256"));
                assert!(text("url").starts_with("https://") && text("url").ends_with(text("name").rsplit('/').next().unwrap()), "{who}: url");
            }
        }
    }
    // 4 Qwen + 2 FLUX klein 4B + 3 OCR + 1 LaMa + 1 Pdfium.
    assert_eq!(named, 11, "named files in the catalog");
    let engines: toml::Value = toml::from_str(include_str!("../../orkestra-core/registry/engines.toml")).unwrap();
    let sd = engines["engine"].as_array().unwrap().iter().find(|e| e["name"].as_str() == Some("sd-server")).unwrap();
    let packages = sd["package"].as_array().unwrap();
    assert_eq!(packages.len(), 4);
    for p in packages {
        assert!(hexed(p["sha256"].as_str().unwrap()) && p["bytes"].as_integer().unwrap() > 0, "{p}");
        if p.get("runtime").is_some() {
            assert!(hexed(p["runtime_sha256"].as_str().unwrap()) && p["runtime_bytes"].as_integer().unwrap() > 0, "{p}");
        }
    }
}
