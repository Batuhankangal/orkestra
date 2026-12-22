//! Ürün yolu, hiçbir ayar ve ortam değişkeni olmadan (brif orkestra-medya-2, madde 5 ve 6): boş ev →
//! `feature.enable media` → `image.models.pull` (OCR, silme, Pdfium) → `image.text.find` → `image.text.replace` →
//! taranmış sayfada `pdf.ocr` ve `pdf.text`. Gerçek çekirdek, gerçek `orkestra-media`, gerçek modeller ve Windows'un
//! kendi ONNX Runtime kopyası.
//!
//! Ağ: varsayılan koşuda YOK. Model dosyaları `%TEMP%/orkestra-test-media` önbelleğinden (kanit/medya-vision.md)
//! model klasörüne bağlanır ve `image.models.pull` onları "kurulu" bulur. `ORKESTRA_MEDIA_PULL=1` ile OCR dosyaları
//! ve Pdfium Orkestra'nın indiricisiyle gerçekten indirilir (LaMa önbellekten; yeniden indirilmez).

use orkestra_daemon::Running;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const OCR_FILES: [&str; 3] = ["PP-OCRv5_mobile_det_infer.onnx", "latin_PP-OCRv5_mobile_rec_infer.onnx", "ppocrv5_latin_dict.txt"];

fn cache() -> PathBuf {
    std::env::temp_dir().join("orkestra-test-media")
}

fn seed(src: &Path, dst: &Path) {
    assert!(src.is_file(), "önbellekte dosya yok: {} (kanit/medya-vision.md indirme satırları)", src.display());
    std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
    if std::fs::hard_link(src, dst).is_err() {
        std::fs::copy(src, dst).unwrap();
    }
}

async fn call(r: &Running, id: &str, params: Value) -> Value {
    let (port, token, idc, p) = (r.port, r.token.clone(), id.to_string(), params.clone());
    let v = tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(180))).build().into();
        let mut resp = agent
            .post(&format!("http://127.0.0.1:{port}/v1/invoke"))
            .header("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "id": idc, "params": p, "actor": "user:cli" }))
            .unwrap();
        serde_json::from_str::<Value>(&resp.body_mut().read_to_string().unwrap_or_default()).unwrap_or(Value::Null)
    })
    .await
    .unwrap();
    assert_eq!(v["ok"], true, "{id} {params} → {v}");
    v["result"].clone()
}

async fn pull(r: &Running, model: &str) -> Value {
    let p = call(r, "image.models.pull", json!({ "model": model })).await;
    let deadline = Instant::now() + Duration::from_secs(600);
    loop {
        let v = call(r, "image.job.status", json!({ "job_id": p["job_id"] })).await;
        if v["state"] != "running" {
            assert_eq!(v["state"], "done", "{model}: {v}");
            return v;
        }
        assert!(Instant::now() < deadline, "{model} still downloading: {v}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Tek boş A4 sayfalı PDF.
fn blank_pdf(path: &Path) {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << >> >>",
    ];
    let mut out = String::from("%PDF-1.7\n");
    let mut at = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        at.push(out.len());
        out.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for a in at {
        out.push_str(&format!("{a:010} 00000 n \n"));
    }
    out.push_str(&format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1));
    std::fs::write(path, out).unwrap();
}

fn texts(found: &Value) -> Vec<String> {
    found["boxes"].as_array().unwrap().iter().filter_map(|b| b["text"].as_str().map(str::to_string)).collect()
}

/// Beklenen: hiçbir ayar yazılmadan (yalnız özellik açılır) görselde "Kampanya sonu: Pazar" okunur, "Pazar" →
/// "Çarşamba" değişir ve OCR ile geri okunur, özgün görsel değişmez; taranmış sayfada önce "Kampanya" yoktur,
/// `pdf.ocr` sonrasında `pdf.text` onu bulur.
#[test]
fn a_fresh_home_finds_replaces_and_reads_a_scanned_page() {
    let live = std::env::var("ORKESTRA_MEDIA_PULL").is_ok_and(|v| v == "1");
    let home = cache().join(format!("urun-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&home).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(async {
        let models = home.join("media-models");
        seed(&cache().join("lama/lama.onnx"), &models.join("lama-onnx/lama.onnx"));
        if !live {
            for f in OCR_FILES {
                seed(&cache().join("ocr").join(f), &models.join("pp-ocrv5-latin").join(f));
            }
            seed(&cache().join("pdfium/lib/bin/pdfium.dll"), &models.join("pdfium-win-x64/pdfium-win-x64/bin/pdfium.dll"));
        }
        let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
        let agents = home.join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        let r = orkestra_daemon::start_with(&home, 0, agents, Some(cli)).await.unwrap();
        let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug");
        for exe in ["orkestra-fetch.exe", "orkestra-media.exe"] {
            assert!(bin.join(exe).is_file(), "önce derleyin: cargo build -p orkestra-fetch -p orkestra-media ({exe})");
        }
        *r.daemon.local.test_bin_dir.lock().unwrap() = Some(bin);
        // Makinede bu değişkenler olsa da sınama ürünün kendi arama sırasını ölçer (boş değer = yok sayılır).
        for k in ["ORKESTRA_ONNXRUNTIME", "ORKESTRA_MEDIA_MODELS"] {
            r.daemon.media.test_env.lock().unwrap().push((k.into(), String::new()));
        }
        call(&r, "feature.enable", json!({ "name": "media" })).await;
        for model in ["pp-ocrv5-latin", "lama-onnx", "pdfium-win-x64"] {
            let done = pull(&r, model).await;
            println!("PULL {model} {}", done["files"]);
            if live && model != "lama-onnx" {
                let files = done["files"].as_array().unwrap();
                assert!(!files.is_empty() && files.iter().all(|f| f["state"] == "done" && f["digest_verified"] == true), "{done}");
            }
        }
        assert!(!models.join("onnxruntime-win-x64").exists(), "katalog kopyası olmadan");

        // Görsel: boş PDF sayfasına iki satır yaz, görüntüye çevir.
        let blank = home.join("bos.pdf");
        blank_pdf(&blank);
        let one = call(&r, "pdf.add_text", json!({ "input": blank, "text": "Yeni sezon indirimi", "x": 60, "y": 120, "size": 30 })).await;
        let two = call(&r, "pdf.add_text", json!({ "input": one["output"], "text": "Kampanya sonu: Pazar", "x": 60, "y": 220, "size": 30 })).await;
        let shot = call(&r, "pdf.render", json!({ "input": two["output"], "page": 1, "dpi": 150 })).await;
        let shot = shot["image"]["path"].as_str().unwrap_or_else(|| panic!("render: {shot}")).to_string();
        let poster = home.join("afis.png");
        std::fs::copy(&shot, &poster).unwrap();
        let before = std::fs::read(&poster).unwrap();

        let found = call(&r, "image.text.find", json!({ "input": poster })).await;
        assert!(texts(&found).iter().any(|t| t == "Kampanya sonu: Pazar"), "{found}");
        let rep = call(&r, "image.text.replace", json!({ "input": poster, "replacements": [{ "from": "Pazar", "to": "Çarşamba" }] })).await;
        let back = call(&r, "image.text.find", json!({ "input": rep["output"] })).await;
        assert!(texts(&back).iter().any(|t| t == "Kampanya sonu: Çarşamba"), "{back}");
        assert_eq!(std::fs::read(&poster).unwrap(), before, "özgün görsel değişmez");

        // Taranmış sayfa: yalnız görüntü taşıyan PDF.
        let blank2 = home.join("bos2.pdf");
        blank_pdf(&blank2);
        let scan = call(&r, "pdf.add_image", json!({ "input": blank2, "image": poster, "x": 0, "y": 0, "width": 595 })).await;
        let plain = call(&r, "pdf.text", json!({ "input": scan["output"] })).await;
        assert!(!plain.to_string().contains("Kampanya"), "taranmış sayfada metin katmanı olmamalı: {plain}");
        let ocr = call(&r, "pdf.ocr", json!({ "input": scan["output"] })).await;
        let after = call(&r, "pdf.text", json!({ "input": ocr["output"] })).await;
        assert!(after.to_string().contains("Kampanya"), "{ocr} / {after}");
        r.stop().await;
    });
    rt.shutdown_timeout(Duration::from_secs(15));
    let _ = std::fs::remove_dir_all(&home);
}

/// Elle koşulur (gerçek ağ, 53 MB): `image.engine.update` ile `vulkan` ve `cpu` paketleri kaynağın en son sürümünden
/// Orkestra indiricisiyle iner, özet tutar. Klasör `%TEMP%/orkestra-test-media/motor` altında KALIR.
#[test]
#[ignore = "gerçek ağ: ORKESTRA_MEDIA_PULL=1 ile elle"]
fn real_engine_packages_download_with_their_digests() {
    assert!(std::env::var("ORKESTRA_MEDIA_PULL").is_ok_and(|v| v == "1"));
    let home = cache().join("motor");
    std::fs::create_dir_all(&home).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(async {
        let cli = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "C:/Windows/System32/cmd.exe".into()));
        let agents = home.join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        let r = orkestra_daemon::start_with(&home, 0, agents, Some(cli)).await.unwrap();
        *r.daemon.local.test_bin_dir.lock().unwrap() = Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug"));
        call(&r, "feature.enable", json!({ "name": "media" })).await;
        for package in ["vulkan", "cpu"] {
            let u = call(&r, "image.engine.update", json!({ "package": package })).await;
            println!("MOTOR {u}");
            if !u["job_id"].is_null() {
                let deadline = Instant::now() + Duration::from_secs(600);
                loop {
                    let v = call(&r, "image.job.status", json!({ "job_id": u["job_id"] })).await;
                    if v["state"] != "running" {
                        assert_eq!(v["state"], "done", "{v}");
                        break;
                    }
                    assert!(Instant::now() < deadline, "{v}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
        println!("MOTOR {}", call(&r, "image.engine.status", json!({})).await["active"]);
        r.stop().await;
    });
    rt.shutdown_timeout(Duration::from_secs(15));
}
