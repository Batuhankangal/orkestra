//! Adım 6 (MIMARI §16.2, AC-039): `image.edit` ve `image.generate` gerçek çekirdekte, `sd-server` yerine
//! `orkestra-sahte-sd` ile (src/bin/orkestra-sahte-sd.rs). Sahte motorun "düzenlemesi" RGB değerini 255 − değer
//! yapar (maske varsa yalnız beyaz yerde); her başlatmayı ve isteği programın yanındaki `sd-record.jsonl`'e yazar.
//! Dil modeli motoru yerine `orkestra-sahte-motor` (llama-server sahtesi) koşar. Gerçek motor, model ya da kart YOK.
//! Kart belleği `gpu.json` sınama dosyasından okunur (`LocalHub.test_gpu_file`).
//! Beklenen değerler çalıştırmadan önce yazılıdır.

use orkestra_daemon::Running;
use orkestra_daemon::media_engine::png_rgba;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn run<F, Fut>(tag: &str, body: F)
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let p = std::env::temp_dir().join(format!("orkestra-motor-{tag}-{}", uuid::Uuid::new_v4().simple()));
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

fn agents(home: &Path) -> PathBuf {
    let dir = home.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fake.toml"), "name = \"fake\"\ntitle = \"Fake agent\"\nprogram = \"cmd.exe\"\nargs = [\"/k\", \"echo agent-ok\"]\n").unwrap();
    dir
}

fn set(r: &Running, key: &str, v: Value) {
    r.core.write_setting_as(key, "", Some(&v), "user:cli", None).unwrap();
}

fn gpu(home: &Path, free_mb: u64) {
    std::fs::write(home.join("gpu.json"), json!({"name": "Sahte Kart", "total_mb": 16303, "free_mb": free_mb}).to_string()).unwrap();
}

const KIB: usize = 1024;

/// Sınama kataloğu ve kurulu dosyaları. `duz`: gövde + vae (küçük). `kod`: gövde 600 KiB + yazı kodlayıcı 600 KiB.
/// `buyuk`: gövde 2 MiB. `uret`: üretim modeli.
fn catalog(home: &Path) {
    let models: &[(&str, &str, &[(&str, &str, usize)])] = &[
        ("duz", "edit", &[("body", "duz.gguf", 3), ("vae", "duz-vae.safetensors", 2)]),
        ("kod", "edit", &[("body", "kod.gguf", 600 * KIB), ("text_encoder", "kod-llm.gguf", 600 * KIB)]),
        ("buyuk", "edit", &[("body", "buyuk.gguf", 2048 * KIB), ("vae", "buyuk-vae.safetensors", 4)]),
        ("uret", "generate", &[("body", "uret.gguf", 5)]),
    ];
    let mut toml = String::from("hf_base = \"\"\n");
    for (id, kind, files) in models {
        toml.push_str(&format!("[[model]]\nid = \"{id}\"\nkind = \"{kind}\"\nlicense = \"Apache-2.0\"\nsteps = 4\n"));
        if *id == "duz" {
            toml.push_str("args = [\"--model-args\", \"qwen_image_zero_cond_t=true\"]\n");
        }
        let dir = home.join("media-models").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        for (role, name, bytes) in *files {
            toml.push_str(&format!("[[model.files]]\nrole = \"{role}\"\nname = \"{name}\"\nbytes = {bytes}\nurl = \"http://127.0.0.1:1/{name}\"\n"));
            std::fs::write(dir.join(name), vec![7u8; *bytes]).unwrap();
        }
    }
    std::fs::create_dir_all(home.join("media")).unwrap();
    std::fs::write(home.join("media/image-models.toml"), toml).unwrap();
}

/// Sahte motoru kurulu motorun yerine koyar: engines/sd-server/<sürüm>/<paket>/sd-server.exe. Klasörü döner.
fn install_sd(home: &Path) -> PathBuf {
    let dir = home.join("engines/sd-server/t1/cpu");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_orkestra-sahte-sd"), dir.join("sd-server.exe")).unwrap();
    dir
}

fn record(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("sd-record.jsonl")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn events<'a>(rec: &'a [Value], ev: &str) -> Vec<&'a Value> {
    rec.iter().filter(|v| v["event"] == ev).collect()
}

fn args_of(start: &Value) -> Vec<String> {
    start["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect()
}

fn flag(args: &[String], f: &str) -> Option<String> {
    args.iter().position(|a| a == f).and_then(|i| args.get(i + 1).cloned())
}

fn alive(pid: u64) -> bool {
    let out = std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
}

async fn start(home: &Path) -> (Running, PathBuf) {
    let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
    let r = orkestra_daemon::start_with(home, 0, agents(home), Some(cli)).await.unwrap();
    set(&r, "local.lmstudio_dir", json!("-"));
    *r.daemon.local.test_gpu_file.lock().unwrap() = Some(home.join("gpu.json"));
    gpu(home, 15000);
    *r.daemon.media.engine.test_poll_ms.lock().unwrap() = Some(30);
    set(&r, "media.enabled", json!(true));
    catalog(home);
    let dir = install_sd(home);
    (r, dir)
}

async fn post(r: &Running, id: &str, params: Value) -> Value {
    let (port, token, id) = (r.port, r.token.clone(), id.to_string());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(60))).build().into();
        let mut resp = agent.post(&format!("http://127.0.0.1:{port}/v1/invoke")).header("Authorization", &format!("Bearer {token}")).send_json(json!({ "id": id, "params": params, "actor": "user:cli" })).unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
    })
    .await
    .unwrap()
}

async fn ok(r: &Running, id: &str, params: Value) -> Value {
    let v = post(r, id, params.clone()).await;
    assert_eq!(v["ok"], true, "{id} {params} → {v}");
    v["result"].clone()
}

async fn err(r: &Running, id: &str, params: Value) -> Value {
    let v = post(r, id, params.clone()).await;
    assert_eq!(v["ok"], false, "{id} {params} must fail → {v}");
    v["error"].clone()
}

async fn wait_job(r: &Running, job: &str, secs: u64) -> Value {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let v = ok(r, "image.job.status", json!({ "job_id": job })).await;
        if v["state"] != "running" {
            return v;
        }
        assert!(Instant::now() < deadline, "job {job} still running: {v}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Girdi boyu: kenarlar 16'nın katı ve sınır içinde, motora aynı boyda gider (ölçekleme olmaz).
const W: u32 = 128;
const H: u32 = 96;
const N: usize = (W * H) as usize;

/// 128x96 görsel, 16 piksellik bloklar: blok (x, y) = (x*30, y*40, 100, 255).
fn input_png(path: &Path) -> Vec<u8> {
    let (w, h) = (W, H);
    let px: Vec<u8> = (0..h).flat_map(|y| (0..w).flat_map(move |x| [(x / 16 * 30) as u8, (y / 16 * 40) as u8, 100, 255])).collect();
    std::fs::write(path, png_rgba::encode(w, h, &px).unwrap()).unwrap();
    px
}

/// Sol yarı beyaz (değişir), sağ yarı siyah (korunur).
fn mask_png(path: &Path) -> Vec<u8> {
    let px: Vec<u8> = (0..H).flat_map(|_| (0..W).flat_map(|x| if x < W / 2 { [255u8, 255, 255, 255] } else { [0, 0, 0, 255] })).collect();
    let b = png_rgba::encode(W, H, &px).unwrap();
    std::fs::write(path, &b).unwrap();
    b
}

fn inverted(px: &[u8]) -> Vec<u8> {
    px.chunks_exact(4).flat_map(|c| [255 - c[0], 255 - c[1], 255 - c[2], c[3]]).collect()
}

/// Beklenen: `image.edit` iş kimliğiyle hemen döner; iş biter (done, 3/3 adım, yüzde 100). Sonuç girdinin yanında
/// `foto.duzenlendi.png` olur, pikselleri girdinin tersidir, sha256'sı işte yazılıdır; girdinin sha256'sı değişmez.
/// Motor `--listen-ip 127.0.0.1`, boş port, `--diffusion-model` ve `--vae` ile başlar; kodlayıcı yok, kart boş
/// (15000 MB) → `--offload-to-cpu` YOK. İş bitince motor süreci yaşamaz ve `image.engine.status` `running: false`.
/// İkinci çağrı yeni ad (`foto.duzenlendi-2.png`) alır; çıktı girdinin kendisi verilirse `would_overwrite_input`.
#[test]
fn edit_end_to_end_keeps_the_original_and_writes_the_changed_pixels() {
    run("uctan", |home| async move {
        let (r, dir) = start(&home).await;
        let input = home.join("foto.png");
        let px = input_png(&input);
        let before = file_sha(&input);
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "duvarı maviye boya", "model": "duz", "steps": 3 })).await;
        assert_eq!(a["state"], "running", "{a}");
        let out = home.join("foto.duzenlendi.png");
        assert_eq!(PathBuf::from(a["output"].as_str().unwrap()), out);
        let j = wait_job(&r, a["job_id"].as_str().unwrap(), 30).await;
        assert_eq!((j["state"].clone(), j["step"].clone(), j["steps"].clone(), j["percent"].clone()), (json!("done"), json!(3), json!(3), json!(100)), "{j}");
        assert_eq!(file_sha(&input), before, "the original changed");
        assert_eq!(j["sha256"], json!(file_sha(&out)));
        let (w, h, got) = png_rgba::decode(&std::fs::read(&out).unwrap()).unwrap();
        assert_eq!((w, h), (W, H));
        assert_eq!(got, inverted(&px), "output pixels");
        let rec = record(&dir);
        let starts = events(&rec, "start");
        assert_eq!(starts.len(), 1, "{rec:?}");
        let args = args_of(starts[0]);
        assert_eq!(flag(&args, "--listen-ip").as_deref(), Some("127.0.0.1"), "{args:?}");
        assert_eq!(flag(&args, "--model-args").as_deref(), Some("qwen_image_zero_cond_t=true"), "model's catalog args: {args:?}");
        assert!(flag(&args, "--listen-port").unwrap().parse::<u16>().unwrap() > 0);
        assert_eq!(PathBuf::from(flag(&args, "--diffusion-model").unwrap()), home.join("media-models/duz/duz.gguf"));
        assert_eq!(PathBuf::from(flag(&args, "--vae").unwrap()), home.join("media-models/duz/duz-vae.safetensors"));
        assert!(!args.contains(&"--offload-to-cpu".to_string()), "{args:?}");
        let g = events(&rec, "img_gen");
        assert_eq!((g[0]["prompt"].clone(), g[0]["steps"].clone(), g[0]["mask_image"].clone(), g[0]["ref_images"].clone()), (json!("duvarı maviye boya"), json!(3), json!(false), json!(1)));
        assert_eq!((g[0]["width"].clone(), g[0]["height"].clone(), g[0]["strength"].clone()), (json!(W), json!(H), Value::Null), "{g:?}");
        let pid = j["engine_pid"].as_u64().unwrap();
        assert!(!alive(pid), "the engine still runs after the job");
        let st = ok(&r, "image.engine.status", json!({})).await;
        assert_eq!(st["running"], false, "{st}");
        let a2 = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "yine", "model": "duz" })).await;
        assert_eq!(PathBuf::from(a2["output"].as_str().unwrap()), home.join("foto.duzenlendi-2.png"));
        wait_job(&r, a2["job_id"].as_str().unwrap(), 30).await;
        let e = err(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz", "output": input.display().to_string() })).await;
        assert_eq!(e["code"], "would_overwrite_input", "{e}");
        assert_eq!(file_sha(&input), before);
        r.stop().await;
    });
}

/// Beklenen: maske (dosya ya da veri adresi) motora `mask_image` olarak ulaşır, `init_image` da gider; motordaki
/// maskenin sha256'sı gönderilen dosyanınkine eşittir. Gövdede `strength: 1.0` vardır. Sonuçta yalnız beyaz yarı (x < 64) ters, siyah yarı aynıdır.
/// Boyu farklı maske girdinin boyuna en yakın komşuyla ölçeklenir; PNG olmayan maske `bad_params`.
#[test]
fn mask_reaches_the_engine_and_only_white_changes() {
    run("maske", |home| async move {
        let (r, dir) = start(&home).await;
        let input = home.join("kedi.png");
        let px = input_png(&input);
        let mask = home.join("maske.png");
        let mb = mask_png(&mask);
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "kediyi kaldır", "model": "duz", "mask": mask.display().to_string() })).await;
        let j = wait_job(&r, a["job_id"].as_str().unwrap(), 30).await;
        assert_eq!(j["state"], "done", "{j}");
        let g = events(&record(&dir), "img_gen").into_iter().cloned().collect::<Vec<_>>();
        assert_eq!((g[0]["mask_image"].clone(), g[0]["init_image"].clone(), g[0]["mask_sha"].clone()), (json!(true), json!(true), json!(hex(&mb))), "{g:?}");
        assert_eq!(g[0]["strength"], json!(1.0), "{g:?}");
        let (_, _, got) = png_rgba::decode(&std::fs::read(a["output"].as_str().unwrap()).unwrap()).unwrap();
        let inv = inverted(&px);
        for i in 0..N {
            let want = if i % 128 < 64 { &inv[i * 4..i * 4 + 4] } else { &px[i * 4..i * 4 + 4] };
            assert_eq!(&got[i * 4..i * 4 + 4], want, "pixel {i}");
        }
        // Veri adresi (arayüzün fırçası).
        use base64::Engine as _;
        let url = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&mb));
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "yine", "model": "duz", "mask": url })).await;
        assert_eq!(wait_job(&r, a["job_id"].as_str().unwrap(), 30).await["state"], "done");
        let g = events(&record(&dir), "img_gen").into_iter().cloned().collect::<Vec<_>>();
        assert_eq!(g[1]["mask_sha"], json!(hex(&mb)));
        // Başka boyda maske (arayüzün 512x512 fırçası gibi): 2x2, sol sütun beyaz → 128x96'ya en yakın komşuyla ölçeklenir,
        // yine yalnız sol yarı değişir.
        let small = home.join("kucuk-maske.png");
        std::fs::write(&small, png_rgba::encode(2, 2, &[255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255]).unwrap()).unwrap();
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz", "mask": small.display().to_string() })).await;
        assert_eq!(wait_job(&r, a["job_id"].as_str().unwrap(), 30).await["state"], "done");
        let (_, _, got) = png_rgba::decode(&std::fs::read(a["output"].as_str().unwrap()).unwrap()).unwrap();
        for i in 0..N {
            let want = if i % 128 < 64 { &inv[i * 4..i * 4 + 4] } else { &px[i * 4..i * 4 + 4] };
            assert_eq!(&got[i * 4..i * 4 + 4], want, "scaled mask pixel {i}");
        }
        // PNG olmayan maske reddedilir.
        let bad = home.join("maske.txt");
        std::fs::write(&bad, b"degil").unwrap();
        let e = err(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz", "mask": bad.display().to_string() })).await;
        assert_eq!(e["code"], "bad_params", "{e}");
        r.stop().await;
    });
}

/// Girdi: piksel (x, y) = (x % 251, y % 241, 100, 255). Maske: sol yarı beyaz, sağ yarı siyah.
fn gradient(w: u32, h: u32) -> Vec<u8> {
    (0..h).flat_map(|y| (0..w).flat_map(move |x| [(x % 251) as u8, (y % 241) as u8, 100, 255])).collect()
}

fn halves(path: &Path, w: u32, h: u32) {
    let px: Vec<u8> = (0..h).flat_map(|_| (0..w).flat_map(move |x| if x < w / 2 { [255u8, 255, 255, 255] } else { [0, 0, 0, 255] })).collect();
    std::fs::write(path, png_rgba::encode(w, h, &px).unwrap()).unwrap();
}

/// JPEG baytları; `orientation` verilirse SOI'den sonra yalnız o etiketi taşıyan EXIF bölümü eklenir.
fn jpeg_of(w: u32, h: u32, rgb: &[u8], orientation: Option<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95).encode(rgb, w, h, image::ExtendedColorType::Rgb8).unwrap();
    if let Some(o) = orientation {
        let mut app1 = vec![0xFF, 0xE1, 0, 34];
        app1.extend_from_slice(b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0");
        app1.extend_from_slice(&[o, 0, 0, 0, 0, 0, 0, 0]);
        out.splice(2..2, app1);
    }
    out
}

/// Beklenen (koşudan önce): 16'nın katı olmayan (100x70 → motora 96x64) ve alan sınırını aşan (1400x1000 →
/// 1200x864) PNG girdide sonuç girdinin boyundadır; maskenin siyah yarısı özgünle birebir aynıdır, beyaz yarı
/// değişmiştir. Maskesiz işte sonuç yine girdinin boyundadır ve `strength` gitmez. Her iki yol da aynıdır.
#[test]
fn the_result_has_the_input_size_and_black_keeps_the_exact_pixels() {
    run("boyut", |home| async move {
        let (r, dir) = start(&home).await;
        for (route, no_img_gen) in [("img_gen", false), ("edits", true)] {
            if no_img_gen {
                r.daemon.media.test_env.lock().unwrap().push(("SAHTE_SD_NO_IMG_GEN".into(), "1".into()));
            }
            for (w, h, ew, eh) in [(100u32, 70u32, 96u32, 64u32), (1400, 1000, 1200, 864)] {
                let input = home.join(format!("{route}-{w}.png"));
                let px = gradient(w, h);
                std::fs::write(&input, png_rgba::encode(w, h, &px).unwrap()).unwrap();
                let mask = home.join(format!("{route}-{w}-maske.png"));
                halves(&mask, w, h);
                for masked in [true, false] {
                    let mut p = json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz", "steps": 1 });
                    if masked {
                        p["mask"] = json!(mask.display().to_string());
                    }
                    let a = ok(&r, "image.edit", p).await;
                    let j = wait_job(&r, a["job_id"].as_str().unwrap(), 90).await;
                    assert_eq!(j["state"], "done", "{j}");
                    let rec = record(&dir);
                    let sent = events(&rec, route).last().cloned().cloned().unwrap();
                    let strength = if masked { json!(1.0) } else { Value::Null };
                    if no_img_gen {
                        assert_eq!((sent["size"].clone(), sent["strength"].clone()), (json!(format!("{ew}x{eh}")), strength), "{sent}");
                    } else {
                        assert_eq!((sent["width"].clone(), sent["height"].clone(), sent["strength"].clone()), (json!(ew), json!(eh), strength), "{sent}");
                    }
                    let (gw, gh, got) = png_rgba::decode(&std::fs::read(a["output"].as_str().unwrap()).unwrap()).unwrap();
                    assert_eq!((gw, gh), (w, h), "{route} masked={masked}");
                    // Beyaz yarının ortasındaki piksel tersine dönmüştür (ölçekleme payı ±12).
                    let i = ((h / 2 * w + w / 4) * 4) as usize;
                    assert!((got[i + 2] as i32 - 155).abs() <= 12, "not edited: {:?}", &got[i..i + 4]);
                    if masked {
                        let changed = (0..(w * h) as usize).filter(|i| i % w as usize >= w as usize / 2 && got[i * 4..i * 4 + 4] != px[i * 4..i * 4 + 4]).count();
                        assert_eq!(changed, 0, "{route} {w}x{h}: pixels changed outside the mask");
                    }
                }
            }
        }
        r.stop().await;
    });
}

/// Beklenen (koşudan önce): 128 gri maske iki resmi doğrusal karıştırır: (o*127 + (255-o)*128 + 127) / 255.
#[test]
fn a_grey_mask_mixes_the_two_pictures() {
    run("gri", |home| async move {
        let (r, _dir) = start(&home).await;
        let input = home.join("g.png");
        let px = input_png(&input);
        let mask = home.join("gm.png");
        std::fs::write(&mask, png_rgba::encode(W, H, &[128u8, 128, 128, 255].repeat(N)).unwrap()).unwrap();
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz", "mask": mask.display().to_string() })).await;
        assert_eq!(wait_job(&r, a["job_id"].as_str().unwrap(), 30).await["state"], "done");
        let (_, _, got) = png_rgba::decode(&std::fs::read(a["output"].as_str().unwrap()).unwrap()).unwrap();
        let want: Vec<u8> = px.chunks_exact(4).flat_map(|c| {
            let mix = |o: u8| ((o as u32 * 127 + (255 - o as u32) * 128 + 127) / 255) as u8;
            [mix(c[0]), mix(c[1]), mix(c[2]), 255]
        }).collect();
        assert_eq!(got, want);
        r.stop().await;
    });
}

/// Beklenen (koşudan önce): 200x120 JPEG girdi motora 208x128 boyla gider (200/16 = 12,5 yukarı yuvarlanır); sonuç 200x120 JPEG'dir. Maskeli işte
/// siyah yarı özgüne yakındır (JPEG kayıplı: ortalama fark 3'ten az) ve iş `mask_exact: false` der. Sonuç PNG
/// istenirse siyah yarı özgün JPEG'in çözülmüş pikselleriyle birebir aynıdır. EXIF dönüklüğü 6 olan 200x120
/// JPEG dik okunur: motora 128x208 boyla ve PNG olarak gider, sonuç 120x200'dür.
#[test]
fn a_jpeg_input_keeps_its_size_and_its_exif_turn() {
    run("jpeg", |home| async move {
        let (r, dir) = start(&home).await;
        let rgb: Vec<u8> = gradient(200, 120).chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect();
        let input = home.join("j.jpg");
        std::fs::write(&input, jpeg_of(200, 120, &rgb, None)).unwrap();
        let original = image::open(&input).unwrap().into_rgba8();
        let mask = home.join("jm.png");
        halves(&mask, 200, 120);
        let p = json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz", "mask": mask.display().to_string() });
        let a = ok(&r, "image.edit", p.clone()).await;
        let j = wait_job(&r, a["job_id"].as_str().unwrap(), 30).await;
        assert_eq!((j["state"].clone(), j["mask_exact"].clone()), (json!("done"), json!(false)), "{j}");
        let out = std::fs::read(a["output"].as_str().unwrap()).unwrap();
        assert!(out.starts_with(&[0xFF, 0xD8, 0xFF]), "not a JPEG");
        let got = image::load_from_memory(&out).unwrap().into_rgba8();
        assert_eq!(got.dimensions(), (200, 120));
        let diffs: Vec<u32> = original.enumerate_pixels().filter(|(x, _, _)| *x >= 108).flat_map(|(x, y, p)| (0..3).map(|c| p.0[c].abs_diff(got.get_pixel(x, y).0[c]) as u32).collect::<Vec<_>>()).collect();
        let mean = diffs.iter().sum::<u32>() as f64 / diffs.len() as f64;
        println!("jpeg outside the mask: mean {mean:.2}, max {}", diffs.iter().max().unwrap());
        assert!(mean < 3.0, "{mean}");
        let sent = events(&record(&dir), "img_gen").last().cloned().cloned().unwrap();
        assert_eq!((sent["width"].clone(), sent["height"].clone(), sent["ref_type"].clone(), sent["output_format"].clone()), (json!(208), json!(128), json!("data:image/jpeg"), json!("png")), "{sent}");
        // JPEG girdi, PNG sonuç: birebirlik kurulur.
        let mut q = p.clone();
        q["output"] = json!(home.join("j-sonuc.png").display().to_string());
        let a = ok(&r, "image.edit", q).await;
        assert_eq!(wait_job(&r, a["job_id"].as_str().unwrap(), 30).await["state"], "done");
        let got = image::open(a["output"].as_str().unwrap()).unwrap().into_rgba8();
        assert_eq!(original.enumerate_pixels().filter(|(x, y, p)| *x >= 100 && got.get_pixel(*x, *y) != *p).count(), 0);
        // EXIF dönüklüğü 6 (90° sağa).
        let turned = home.join("t.jpg");
        std::fs::write(&turned, jpeg_of(200, 120, &rgb, Some(6))).unwrap();
        let a = ok(&r, "image.edit", json!({ "input": turned.display().to_string(), "prompt": "x", "model": "duz" })).await;
        assert_eq!(wait_job(&r, a["job_id"].as_str().unwrap(), 30).await["state"], "done");
        let got = image::open(a["output"].as_str().unwrap()).unwrap().into_rgba8();
        assert_eq!(got.dimensions(), (120, 200));
        let sent = events(&record(&dir), "img_gen").last().cloned().cloned().unwrap();
        assert_eq!((sent["width"].clone(), sent["height"].clone(), sent["ref_type"].clone()), (json!(128), json!(208), json!("data:image/png")), "{sent}");
        r.stop().await;
    });
}

/// Beklenen: uzun iş (200 adım × 50 ms) ilk adımdan sonra `image.job.cancel` ile durur: cevap `cancelled: true`;
/// motor iptal ucunu (`/sdcpp/v1/jobs/{id}/cancel`) alır; iş `cancelled` olur, sonuç dosyası yazılmaz, motor süreci kapanır.
#[test]
fn cancel_reaches_the_engine_and_the_process_closes() {
    run("iptal", |home| async move {
        let (r, dir) = start(&home).await;
        r.daemon.media.test_env.lock().unwrap().push(("SAHTE_SD_STEP_MS".into(), "50".into()));
        let input = home.join("uzun.png");
        input_png(&input);
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "uzun iş", "model": "duz", "steps": 200 })).await;
        let job = a["job_id"].as_str().unwrap().to_string();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let v = ok(&r, "image.job.status", json!({ "job_id": job })).await;
            if v["step"].as_u64().unwrap_or(0) >= 1 {
                break;
            }
            assert!(Instant::now() < deadline, "no progress: {v}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let c = ok(&r, "image.job.cancel", json!({ "job_id": job })).await;
        assert_eq!(c["cancelled"], true, "{c}");
        let deadline = Instant::now() + Duration::from_secs(20);
        let pid = loop {
            let v = ok(&r, "image.job.status", json!({ "job_id": job })).await;
            if v["ended_ms"].is_u64() {
                assert_eq!(v["state"], "cancelled", "{v}");
                assert!(v["step"].as_u64().unwrap() < 200, "{v}");
                break v["engine_pid"].as_u64().unwrap();
            }
            assert!(Instant::now() < deadline, "the job never ended: {v}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(events(&record(&dir), "cancel").len(), 1, "the engine got no cancel");
        assert!(!Path::new(a["output"].as_str().unwrap()).exists(), "a cancelled job wrote a file");
        assert!(!alive(pid), "the engine still runs");
        assert!(r.daemon.media.engine.starts.load(std::sync::atomic::Ordering::SeqCst) == 1);
        r.stop().await;
    });
}

/// Beklenen: dil modeli motoru (sahte llama-server) `local.start` ile çalışırken `image.edit` önce onu durdurur:
/// görsel motor başladığında llama portunu dinleyen yoktur (`llama_alive: false`), `local.status` durmuş der ve
/// `stop_llama_for_image` en az bir kez çağrılmıştır; çekirdeğin sıra kaydında `llama_stopped` `engine_started`'dan öncedir.
#[test]
fn the_language_model_engine_stops_before_the_image_engine_starts() {
    run("kart", |home| async move {
        let (r, dir) = start(&home).await;
        set(&r, "local_models.enabled", json!(true));
        let ldir = home.join("engines/t0/cpu");
        std::fs::create_dir_all(&ldir).unwrap();
        std::fs::copy(env!("CARGO_BIN_EXE_orkestra-sahte-motor"), ldir.join("llama-server.exe")).unwrap();
        let model = home.join("dil.gguf");
        std::fs::write(&model, json!({"load_ms": 50}).to_string()).unwrap();
        ok(&r, "local.use", json!({ "path": model.display().to_string() })).await;
        let s = ok(&r, "local.start", json!({})).await;
        let port: u16 = s["base_url"].as_str().unwrap().trim_start_matches("http://127.0.0.1:").trim_end_matches("/v1").parse().unwrap();
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok(), "the language engine does not listen");
        r.daemon.media.test_env.lock().unwrap().push(("SAHTE_SD_PROBE_PORT".into(), port.to_string()));
        let input = home.join("p.png");
        input_png(&input);
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz" })).await;
        assert_eq!(wait_job(&r, a["job_id"].as_str().unwrap(), 30).await["state"], "done");
        let rec = record(&dir);
        assert_eq!(events(&rec, "start")[0]["llama_alive"], json!(false), "the language engine was alive when the image engine started: {rec:?}");
        let st = ok(&r, "local.status", json!({})).await;
        assert_ne!(st["engine"]["state"], "running", "{st}");
        assert!(r.daemon.media.llama_stops.load(std::sync::atomic::Ordering::SeqCst) >= 1);
        let order: Vec<String> = r.daemon.media.engine.order.lock().unwrap().iter().cloned().collect();
        let started = order.iter().position(|o| o == "engine_started").expect("no engine start");
        assert!(order[..started].iter().any(|o| o == "llama_stopped"), "the image engine started before the language engine stopped: {order:?}");
        r.stop().await;
    });
}

/// Beklenen: kart 1 MB boşken `kod` (gövde 600 KiB + kodlayıcı 600 KiB) toplamda sığmaz ama kodlayıcısız sığar →
/// iş `--offload-to-cpu` ile başlar ve `--llm` kodlayıcı dosyasını alır. `buyuk` (gövde 2 MiB) sığmaz → `does_not_fit`,
/// ileti en yakın küçük model `kod`'u önerir ve motor başlamaz. Bütçe `media.max_vram_gb` ile de sınırlanır: kart
/// 15000 MB boşken ayar 1 GB → bütçe 1 GB (küçüğü geçer).
#[test]
fn a_model_that_does_not_fit_is_refused_and_the_encoder_goes_to_ram() {
    run("sigma", |home| async move {
        let (r, dir) = start(&home).await;
        gpu(&home, 1);
        let input = home.join("s.png");
        input_png(&input);
        let e = err(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "buyuk" })).await;
        assert_eq!(e["code"], "does_not_fit", "{e}");
        assert!(e["message"].as_str().unwrap().contains("kod"), "{e}");
        assert!(events(&record(&dir), "start").is_empty(), "the engine started for a model that does not fit");
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "kod" })).await;
        assert_eq!(a["offload_to_cpu"], true, "{a}");
        assert_eq!(wait_job(&r, a["job_id"].as_str().unwrap(), 30).await["state"], "done");
        let args = args_of(events(&record(&dir), "start")[0]);
        assert!(args.contains(&"--offload-to-cpu".to_string()), "{args:?}");
        assert_eq!(PathBuf::from(flag(&args, "--llm").unwrap()), home.join("media-models/kod/kod-llm.gguf"));
        gpu(&home, 15000);
        set(&r, "media.max_vram_gb", json!(1));
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz" })).await;
        assert_eq!(a["fit"]["source"], "media.max_vram_gb", "{a}");
        assert_eq!(a["fit"]["budget_bytes"], json!(1u64 << 30));
        wait_job(&r, a["job_id"].as_str().unwrap(), 30).await;
        r.stop().await;
    });
}

/// Beklenen: gövde kıl payı sığmıyorsa (2 MiB + 4 bayt, boş kart 2 MiB) ve motor `--max-vram` veriyorsa iş reddedilmez,
/// motor parça parça çalışır; yarısına bile yer yoksa yine `does_not_fit`; ayardaki sınır motora aynen geçer.
#[test]
fn a_model_that_nearly_fits_runs_in_parts() {
    run("parcali", |home| async move {
        let (r, dir) = start(&home).await;
        std::fs::write(dir.join("help.txt"), "  --listen-ip <ip>\n  --listen-port <p>\n  --diffusion-model <p>\n  --vae <p>\n  --llm <p>\n  --offload-to-cpu\n  --model-args <a>\n  --max-vram <g>\n  --mmap\n").unwrap();
        let input = home.join("p.png");
        input_png(&input);
        let p = |m: &str| json!({ "input": input.display().to_string(), "prompt": "x", "model": m });
        gpu(&home, 1);
        assert_eq!(err(&r, "image.edit", p("buyuk")).await["code"], "does_not_fit");
        gpu(&home, 2);
        let a = ok(&r, "image.edit", p("buyuk")).await;
        assert_eq!(a["fit"]["split"], true, "{a}");
        assert_eq!(wait_job(&r, a["job_id"].as_str().unwrap(), 30).await["state"], "done");
        let args = args_of(events(&record(&dir), "start")[0]);
        assert_eq!(flag(&args, "--max-vram").as_deref(), Some("-1"), "{args:?}");
        assert!(args.contains(&"--offload-to-cpu".to_string()) && args.contains(&"--mmap".to_string()), "{args:?}");
        gpu(&home, 15000);
        set(&r, "media.max_vram_gb", json!(6));
        let a = ok(&r, "image.edit", p("kod")).await;
        assert_eq!(a["fit"]["split"], false, "{a}");
        wait_job(&r, a["job_id"].as_str().unwrap(), 30).await;
        let rec = record(&dir);
        let args = args_of(events(&rec, "start").last().unwrap());
        assert_eq!(flag(&args, "--max-vram").as_deref(), Some("6"), "{args:?}");
        r.stop().await;
    });
}

/// Beklenen: sessiz kip açık ve listedeki program (bu sınama programı) çalışırken `image.edit` ve `image.generate`
/// `quiet_mode` verir; görsel motor hiç başlamaz ve dil modeli motoru durdurulmaz.
#[test]
fn quiet_mode_keeps_the_image_engine_from_loading() {
    run("sessiz", |home| async move {
        let (r, dir) = start(&home).await;
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
        set(&r, "quiet.enabled", json!(true));
        set(&r, "agents.quiet_programs", json!(me));
        let input = home.join("q.png");
        input_png(&input);
        let e = err(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz" })).await;
        assert_eq!(e["code"], "quiet_mode", "{e}");
        let e = err(&r, "image.generate", json!({ "prompt": "x", "model": "uret" })).await;
        assert_eq!(e["code"], "quiet_mode", "{e}");
        assert!(record(&dir).is_empty(), "the engine ran");
        assert_eq!(r.daemon.media.llama_stops.load(std::sync::atomic::Ordering::SeqCst), 0);
        r.stop().await;
    });
}

/// Beklenen: kitaplıkları `<paket>.runtime` klasöründe duran motor (cuda12) hem bayrak okumada hem işte o klasörle
/// başlar; klasör yoksa ileti programın başlamadığını söyler ("sürüm bayrak vermiyor" demekle kalmaz).
#[test]
fn an_engine_with_a_runtime_folder_starts_and_without_it_says_so() {
    run("calisma-zamani", |home| async move {
        let (r, dir) = start(&home).await;
        std::fs::write(dir.join("needs-runtime.txt"), "").unwrap();
        let input = home.join("z.png");
        input_png(&input);
        let p = json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz" });
        let e = err(&r, "image.edit", p.clone()).await;
        assert!(e["message"].as_str().unwrap().contains("did not start"), "{e}");
        let pkg = dir.file_name().unwrap().to_string_lossy().to_string();
        std::fs::create_dir_all(dir.with_file_name(format!("{pkg}.runtime"))).unwrap();
        let a = ok(&r, "image.edit", p).await;
        let j = wait_job(&r, a["job_id"].as_str().unwrap(), 30).await;
        assert_eq!(j["state"], "done", "{j}");
        r.stop().await;
    });
}

/// Beklenen: motorun `--help` çıktısında `--listen-port` yoksa `engine_flags_unknown` döner, ileti eksik bayrağı
/// adıyla söyler ve motor başlatılmaz.
#[test]
fn an_engine_without_the_port_flag_gives_a_clear_error() {
    run("bayrak", |home| async move {
        let (r, dir) = start(&home).await;
        std::fs::write(dir.join("help.txt"), "usage: sd-server\n  --listen-ip <ip>\n  --diffusion-model <p>\n  --vae <p>\n").unwrap();
        let input = home.join("b.png");
        input_png(&input);
        let e = err(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz" })).await;
        assert_eq!(e["code"], "engine_flags_unknown", "{e}");
        assert!(e["message"].as_str().unwrap().contains("--listen-port"), "{e}");
        assert!(events(&record(&dir), "start").is_empty());
        r.stop().await;
    });
}

/// Beklenen: motor ilk `img_gen`'de çökerse bir kez yeniden başlatılır ve iş biter (2 başlatma, `restarts: 1`).
#[test]
fn a_crash_restarts_the_engine_once() {
    run("cokme", |home| async move {
        let (r, dir) = start(&home).await;
        r.daemon.media.test_env.lock().unwrap().push(("SAHTE_SD_CRASH_ONCE".into(), home.join("cokme.isaret").display().to_string()));
        let input = home.join("c.png");
        input_png(&input);
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz" })).await;
        let j = wait_job(&r, a["job_id"].as_str().unwrap(), 30).await;
        assert_eq!((j["state"].clone(), j["restarts"].clone()), (json!("done"), json!(1)), "{j}");
        let rec = record(&dir);
        assert_eq!((events(&rec, "start").len(), events(&rec, "crash").len()), (2, 1), "{rec:?}");
        r.stop().await;
    });
}

/// Beklenen: iş sırasında özgün dosya değişirse (sahte motor girdiye `BOZUK` ekler) iş `error` ile biter ve hata
/// `input_changed` adını ve dosyanın yolunu taşır (sonuç kullanılmaz).
#[test]
fn a_changed_original_turns_the_job_into_an_error() {
    run("bozuk", |home| async move {
        let (r, _dir) = start(&home).await;
        let input = home.join("o.png");
        input_png(&input);
        r.daemon.media.test_env.lock().unwrap().push(("SAHTE_SD_TAMPER".into(), input.display().to_string()));
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz" })).await;
        let j = wait_job(&r, a["job_id"].as_str().unwrap(), 30).await;
        assert_eq!(j["state"], "error", "{j}");
        let e = j["error"].as_str().unwrap();
        assert!(e.starts_with("input_changed") && e.contains("o.png"), "{e}");
        r.stop().await;
    });
}

/// Beklenen: aynı girdiye art arda iki düzenleme komut anında aynı adı alır (`r.duzenlendi.png`); ikisi de biter,
/// ikinci iş yanına yeni ad seçer (`r.duzenlendi-2.png`) ve `output` alanı bunu söyler; hiçbir dosyanın üstüne yazılmaz.
/// JPEG girdi motora `data:image/jpeg` olarak gider (sahte motor JPEG çözemez: iş `error` olur, tür kaydı denetlenir).
#[test]
fn two_quick_edits_get_two_files_and_jpeg_goes_with_its_type() {
    run("iki", |home| async move {
        let (r, dir) = start(&home).await;
        r.daemon.media.test_env.lock().unwrap().push(("SAHTE_SD_STEP_MS".into(), "40".into()));
        let input = home.join("r.png");
        input_png(&input);
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "bir", "model": "duz" })).await;
        let b = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "iki", "model": "duz" })).await;
        assert_eq!(a["output"], b["output"], "both got the same name at command time");
        let ja = wait_job(&r, a["job_id"].as_str().unwrap(), 30).await;
        let jb = wait_job(&r, b["job_id"].as_str().unwrap(), 30).await;
        assert_eq!((ja["state"].clone(), jb["state"].clone()), (json!("done"), json!("done")), "{ja} {jb}");
        assert_eq!(PathBuf::from(ja["output"].as_str().unwrap()), home.join("r.duzenlendi.png"));
        assert_eq!(PathBuf::from(jb["output"].as_str().unwrap()), home.join("r.duzenlendi-2.png"));
        assert_eq!(ja["sha256"], json!(file_sha(&home.join("r.duzenlendi.png"))));
        assert_eq!(jb["sha256"], json!(file_sha(&home.join("r.duzenlendi-2.png"))));
        let jpg = home.join("foto.jpg");
        std::fs::write(&jpg, [0xFFu8, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F']).unwrap();
        let c = ok(&r, "image.edit", json!({ "input": jpg.display().to_string(), "prompt": "x", "model": "duz" })).await;
        assert_eq!(PathBuf::from(c["output"].as_str().unwrap()), home.join("foto.duzenlendi.jpg"));
        wait_job(&r, c["job_id"].as_str().unwrap(), 30).await;
        let g = events(&record(&dir), "img_gen").into_iter().cloned().collect::<Vec<_>>();
        assert_eq!(g.last().unwrap()["ref_type"], json!("data:image/jpeg"), "{g:?}");
        r.stop().await;
    });
}

/// Beklenen: `image.generate` sonucu veri klasöründe `media-output/gorsel.png`'ye yazar (64x80, düz renk); ikinci
/// çağrı `gorsel-2.png`; var olan bir `output` `output_exists` ile reddedilir ve dosya değişmez.
#[test]
fn generate_writes_a_new_file_and_never_over_an_existing_one() {
    run("uret", |home| async move {
        let (r, _dir) = start(&home).await;
        let a = ok(&r, "image.generate", json!({ "prompt": "deniz feneri", "model": "uret", "width": 64, "height": 80 })).await;
        assert_eq!(PathBuf::from(a["output"].as_str().unwrap()), home.join("media-output/gorsel.png"));
        assert_eq!(wait_job(&r, a["job_id"].as_str().unwrap(), 30).await["state"], "done");
        let (w, h, px) = png_rgba::decode(&std::fs::read(home.join("media-output/gorsel.png")).unwrap()).unwrap();
        assert_eq!((w, h, &px[..4]), (64, 80, &[10u8, 200, 30, 255][..]));
        let a2 = ok(&r, "image.generate", json!({ "prompt": "yine", "model": "uret" })).await;
        assert_eq!(PathBuf::from(a2["output"].as_str().unwrap()), home.join("media-output/gorsel-2.png"));
        wait_job(&r, a2["job_id"].as_str().unwrap(), 30).await;
        let keep = home.join("var.png");
        std::fs::write(&keep, b"eski").unwrap();
        let e = err(&r, "image.generate", json!({ "prompt": "x", "model": "uret", "output": keep.display().to_string() })).await;
        assert_eq!(e["code"], "output_exists", "{e}");
        assert_eq!(std::fs::read(&keep).unwrap(), b"eski");
        r.stop().await;
    });
}

/// Beklenen (koşudan önce): `inline: true` ile düzenleme bitince `image.job.status {job_id}` `data_url` verir;
/// sonuç 128x96, kenar 16 → 16x12 ve her piksel sonucun 8x8'lik tek renkli parçasıdır (girdinin tersi). Üretim
/// 64x80, kenar 16 → 13x16, tek renk (10, 200, 30). `media.job.done` olayında ve iş listesinde `data_url` YOK.
/// `inline` yokken `image.job.status` cevabında `data_url` ve `inline_skipped` anahtarı YOK. Özgün dosya değişmez.
/// Kenar 1601 ve 8 defter şemasında reddedilir. PNG olmayan sonuç `not_png`, küçük tavan `too_big`.
#[test]
fn inline_gives_the_result_preview_only_in_the_job_status() {
    run("inline", |home| async move {
        let (r, _dir) = start(&home).await;
        let input = home.join("foto.png");
        let px = input_png(&input);
        let before = file_sha(&input);
        let unpng = |url: &str| png_rgba::decode(&base64_decode(url.strip_prefix("data:image/png;base64,").unwrap_or_else(|| panic!("not a PNG data url: {}", &url[..url.len().min(40)])))).unwrap();
        // inline yok: anahtar yok.
        let a0 = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "p", "model": "duz", "steps": 1 })).await;
        let j0 = wait_job(&r, a0["job_id"].as_str().unwrap(), 30).await;
        assert_eq!(j0["state"], "done", "{j0}");
        assert!(j0.get("data_url").is_none() && j0.get("inline_skipped").is_none(), "{j0}");
        // inline: olay ve liste hafif, iş durumu önizlemeli.
        let mut rx = r.core.subscribe();
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "p", "model": "duz", "steps": 1, "inline": true, "inline_max_edge": 16 })).await;
        assert!(a.get("data_url").is_none(), "the start answer has no image yet: {a}");
        let id = a["job_id"].as_str().unwrap().to_string();
        let j = wait_job(&r, &id, 30).await;
        assert_eq!(j["state"], "done", "{j}");
        let (w, h, got) = unpng(j["data_url"].as_str().unwrap_or_else(|| panic!("no data_url: {j}")));
        assert_eq!((w, h), (16, 12));
        let inv = inverted(&px);
        let small: Vec<u8> = (0..12usize).flat_map(|y| (0..16usize).map(move |x| (y * 8 * W as usize + x * 8) * 4)).flat_map(|i| inv[i..i + 4].to_vec()).collect();
        assert_eq!(got, small, "the preview is not the result");
        let mut done_seen = false;
        while let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            if ev.kind == "media.job.done" && ev.data["job_id"] == json!(id) {
                assert!(ev.data.get("data_url").is_none(), "the done event carries the image: {}", ev.data);
                done_seen = true;
            }
        }
        assert!(done_seen, "no media.job.done for {id}");
        let list = ok(&r, "image.job.status", json!({})).await;
        assert!(list["jobs"].as_array().unwrap().iter().all(|x| x.get("data_url").is_none()), "the job list carries images");
        assert_eq!(file_sha(&input), before, "the original changed");
        // Üretim: 64x80 → 13x16, tek renk.
        let g = ok(&r, "image.generate", json!({ "prompt": "fener", "model": "uret", "width": 64, "height": 80, "inline": true, "inline_max_edge": 16 })).await;
        let gj = wait_job(&r, g["job_id"].as_str().unwrap(), 30).await;
        let (gw, gh, gpx) = unpng(gj["data_url"].as_str().unwrap_or_else(|| panic!("no data_url: {gj}")));
        assert_eq!((gw, gh, &gpx[..4]), (13, 16, &[10u8, 200, 30, 255][..]));
        // Şema: sınır dışı kenar.
        for edge in [1601, 8] {
            let e = err(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "p", "model": "duz", "inline": true, "inline_max_edge": edge })).await;
            assert_eq!(e["code"], "bad_params", "{edge}: {e}");
        }
        r.stop().await;
        // Doğrudan: PNG olmayan dosya ve küçük tavan.
        let jpg = home.join("x.jpg");
        std::fs::write(&jpg, [0xFF, 0xD8, 0xFF, 0xE0, 0, 0]).unwrap();
        assert_eq!(orkestra_daemon::media_engine::inline_preview(&jpg, 512, 1 << 20)["inline_skipped"], json!("not_png"));
        let small = orkestra_daemon::media_engine::inline_preview(&input, 512, 30);
        assert_eq!((small.get("inline_skipped"), small.get("data_url")), (Some(&json!("too_big")), None));
    });
}

/// Bağımsız base64 çözücü.
fn base64_decode(s: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(s).expect("bad base64")
}

/// Beklenen: motorda `img_gen` yoksa (404) düzenleme `/v1/images/edits` (multipart) ile yapılır: motor maskeyi ve
/// görseli alır, sonuç aynı dönüşümü taşır, iş `route: /v1/images/edits` yazar.
#[test]
fn without_img_gen_the_edit_goes_through_images_edits() {
    run("yedek", |home| async move {
        let (r, dir) = start(&home).await;
        r.daemon.media.test_env.lock().unwrap().push(("SAHTE_SD_NO_IMG_GEN".into(), "1".into()));
        let input = home.join("y.png");
        let px = input_png(&input);
        let mask = home.join("ym.png");
        let mb = mask_png(&mask);
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz", "mask": mask.display().to_string() })).await;
        let j = wait_job(&r, a["job_id"].as_str().unwrap(), 30).await;
        assert_eq!((j["state"].clone(), j["route"].clone()), (json!("done"), json!("/v1/images/edits")), "{j}");
        let e = events(&record(&dir), "edits").into_iter().cloned().collect::<Vec<_>>();
        assert_eq!((e[0]["image"].clone(), e[0]["mask_sha"].clone()), (json!(true), json!(hex(&mb))), "{e:?}");
        let (_, _, got) = png_rgba::decode(&std::fs::read(a["output"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(&got[..4], &inverted(&px)[..4]);
        // İlk siyah piksel: motor onu 1 oynatır, birleştirme özgüne döndürür.
        assert_eq!(&got[64 * 4..64 * 4 + 4], &px[64 * 4..64 * 4 + 4]);
        assert_eq!((e[0]["size"].clone(), e[0]["strength"].clone()), (json!("128x96"), json!(1.0)), "{e:?}");
        r.stop().await;
    });
}

/// Beklenen: `feature.disable media` süren görsel işi `cancelled` yapar ve motor sürecini kapatır.
#[test]
fn disabling_the_feature_stops_a_running_image_job() {
    run("kapat", |home| async move {
        let (r, _dir) = start(&home).await;
        r.daemon.media.test_env.lock().unwrap().push(("SAHTE_SD_STEP_MS".into(), "50".into()));
        let input = home.join("k.png");
        input_png(&input);
        let a = ok(&r, "image.edit", json!({ "input": input.display().to_string(), "prompt": "x", "model": "duz", "steps": 200 })).await;
        let job = a["job_id"].as_str().unwrap().to_string();
        let deadline = Instant::now() + Duration::from_secs(20);
        let pid = loop {
            let v = ok(&r, "image.job.status", json!({ "job_id": job })).await;
            if let (Some(p), true) = (v["engine_pid"].as_u64(), v["step"].as_u64().unwrap_or(0) >= 1) {
                break p;
            }
            assert!(Instant::now() < deadline, "{v}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        };
        ok(&r, "feature.disable", json!({ "name": "media" })).await;
        let deadline = Instant::now() + Duration::from_secs(20);
        while alive(pid) {
            assert!(Instant::now() < deadline, "the engine still runs after feature.disable");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(r.daemon.media.job_view(&job).unwrap()["state"], "cancelled");
        r.stop().await;
    });
}

/// Gerçek `sd-server` ve gerçek model ile düzenleme: süre, kart belleği. Han ölçer (`ORKESTRA_REAL_HOME` içinde
/// kurulu motor ve seçili model, `ORKESTRA_REAL_IMAGE` görseli).
#[test]
#[ignore = "gerçek sd-server ve model gerekir: Han ölçer"]
fn real_engine_edits_an_image() {
    let home = PathBuf::from(std::env::var("ORKESTRA_REAL_HOME").expect("ORKESTRA_REAL_HOME"));
    let image = std::env::var("ORKESTRA_REAL_IMAGE").expect("ORKESTRA_REAL_IMAGE");
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(async move {
        let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
        let r = orkestra_daemon::start_with(&home, 0, agents(&home), Some(cli)).await.unwrap();
        set(&r, "media.enabled", json!(true));
        let before = file_sha(Path::new(&image));
        let t0 = Instant::now();
        let a = ok(&r, "image.edit", json!({ "input": image, "prompt": "Arka planı maviye boya" })).await;
        let j = wait_job(&r, a["job_id"].as_str().unwrap(), 3600).await;
        println!("{j}\nseconds: {:.1}", t0.elapsed().as_secs_f64());
        assert_eq!(j["state"], "done", "{j}");
        assert_eq!(file_sha(Path::new(&image)), before);
        r.stop().await;
    });
}
