//! Ekran ve giriş komutlarının işleyici sınamaları (ajan A): `MockBackend` ile; gerçek masaüstüne dokunmaz.
//! Mock düzeni: screen:0 = (0,0) 1920x1080 ölçek 1.0; screen:1 = (-1280,0) 1280x1024 ölçek 1.25.
//! Pencereler: w:1001 (100,100 800x600, ön planda, normal), w:1002 (1000,100 600x400, YÖNETİCİ).
//! Beklenen sayılar kodu yazmadan önce elle hesaplandı; hesap yanında yazılıdır.

use orkestra_hands::backend::*;
use orkestra_hands::engine::{Emit, Engine};
use orkestra_hands::mock::MockBackend;
use orkestra_hands::protocol::{HResult, Settings};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

struct Rig {
    mock: Arc<MockBackend>,
    e: Arc<Engine>,
    s: Settings,
    dir: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn rig(name: &str) -> Rig {
    let mock = Arc::new(MockBackend::new());
    let emit: Emit = Arc::new(|_| {});
    let e = Engine::new(mock.clone(), emit);
    let dir = std::env::temp_dir().join(format!("orkestra-hands-it-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let s = Settings { image_dir: dir.to_string_lossy().to_string(), indicator: false, ..Settings::default() };
    Rig { mock, e, s, dir }
}

impl Rig {
    fn run(&self, cmd: &str, p: Value) -> HResult<Value> {
        self.e.run(cmd, &p, &self.s)
    }
    fn ok(&self, cmd: &str, p: Value) -> Value {
        self.run(cmd, p).unwrap_or_else(|e| panic!("{cmd} hata verdi: {e}"))
    }
    /// Yalnız giriş satırları (fare, tuş, imleç çıpası).
    fn input_log(&self) -> Vec<String> {
        self.mock.log().into_iter().filter(|l| l.starts_with("mouse_") || l.starts_with("key_") || l.starts_with("note_own_cursor")).collect()
    }
    fn png_count(&self) -> usize {
        std::fs::read_dir(&self.dir).map(|r| r.flatten().filter(|f| f.file_name().to_string_lossy().starts_with("img-")).count()).unwrap_or(0)
    }
}

fn sv(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

// --- pc.screens / pc.screenshot / pc.zoom / pc.cursor -----------------------------------------------

#[test]
fn screens_inventory_has_virtual_bounds() {
    let r = rig("screens");
    let v = r.ok("pc.screens", json!({}));
    assert_eq!(v["count"], 2);
    let s1 = &v["screens"][1];
    assert_eq!((s1["id"].as_str().unwrap(), s1["x"].as_i64().unwrap(), s1["w"].as_i64().unwrap(), s1["scale"].as_f64().unwrap()), ("screen:1", -1280, 1280, 1.25));
    assert_eq!(v["screens"][0]["primary"], true);
    // Sanal masaüstü: x -1280..1920 (3200 geniş), y 0..1080.
    assert_eq!(v["virtual"], json!({"x": -1280, "y": 0, "w": 3200, "h": 1080}));
    assert!(v["text"].as_str().unwrap().contains("2 ekran"));
}

#[test]
fn screenshot_desktop_downscaled_and_file_written() {
    let r = rig("shot");
    let v = r.ok("pc.screenshot", json!({}));
    // 3200x1080, uzun kenar 1568: ölçek 0.49; yükseklik 1080*0.49 = 529.2 → 529.
    let img = &v["image"];
    assert_eq!((img["width"].as_u64(), img["height"].as_u64()), (Some(1568), Some(529)));
    assert_eq!(img["physical"], json!({"x": -1280, "y": 0, "w": 3200, "h": 1080}));
    assert_eq!(img["mime"], "image/png");
    assert_eq!(img["target"], "desktop");
    assert_eq!(v["unchanged"], false);
    let path = img["path"].as_str().unwrap();
    let bytes = std::fs::read(path).expect("dosya yazılmış olmalı");
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(img["bytes"].as_u64().unwrap() as usize, bytes.len());
    assert!(v["text"].as_str().unwrap().contains(path), "özet dosya yolunu içermeli");
    assert!((img["scale"]["x"].as_f64().unwrap() - 0.49).abs() < 1e-9);
    assert!(path.contains("img-1-"), "{path}");
}

#[test]
fn screenshot_long_edge_and_targets() {
    let r = rig("targets");
    let full = r.ok("pc.screenshot", json!({"long_edge": 0}));
    assert_eq!((full["image"]["width"].as_u64(), full["image"]["height"].as_u64()), (Some(3200), Some(1080)), "0 = küçültme yok");
    let small = r.ok("pc.screenshot", json!({"long_edge": 800}));
    assert_eq!((small["image"]["width"].as_u64(), small["image"]["height"].as_u64()), (Some(800), Some(270)), "1080*0.25 = 270");
    let s1 = r.ok("pc.screenshot", json!({"target": "screen:1", "long_edge": 0}));
    assert_eq!(s1["image"]["physical"], json!({"x": -1280, "y": 0, "w": 1280, "h": 1024}));
    assert_eq!(s1["image"]["target"], "screen:1");
    let w = r.ok("pc.screenshot", json!({"target": "w:1001"}));
    assert_eq!(w["image"]["physical"], json!({"x": 100, "y": 100, "w": 800, "h": 600}));
    assert_eq!(w["image"]["width"], 800, "küçük görüntü büyütülmez");
    let reg = r.ok("pc.screenshot", json!({"region": {"x": 10, "y": 20, "w": 30, "h": 40}}));
    assert_eq!(reg["image"]["target"], "region");
    assert_eq!((reg["image"]["width"].as_u64(), reg["image"]["height"].as_u64()), (Some(30), Some(40)));
    assert_eq!(r.run("pc.screenshot", json!({"target": "bilinmeyen"})).unwrap_err().code, "bad_params");
    assert_eq!(r.run("pc.screenshot", json!({"target": "screen:7"})).unwrap_err().code, "not_found");
    assert_eq!(r.run("pc.screenshot", json!({"target": "region"})).unwrap_err().code, "bad_params");
    assert_eq!(r.run("pc.screenshot", json!({"format": "gif"})).unwrap_err().code, "bad_params");
}

#[test]
fn screenshot_jpeg_option() {
    let r = rig("jpeg");
    // Varsayılan değişmez: png.
    let png = r.ok("pc.screenshot", json!({"force": true}));
    assert_eq!(png["image"]["mime"], "image/png");
    assert!(png["image"]["path"].as_str().unwrap().ends_with(".png"));
    // JPEG: mime, uzantı ve dosya imzası (FF D8 ... FF D9); kimlik oturum listesine girer, zoom bunu kullanır.
    let j = r.ok("pc.screenshot", json!({"format": "jpeg", "quality": 60, "force": true}));
    assert_eq!(j["image"]["mime"], "image/jpeg");
    let path = j["image"]["path"].as_str().unwrap();
    assert!(path.ends_with(".jpg"), "{path}");
    let bytes = std::fs::read(path).unwrap();
    assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
    assert_eq!(&bytes[bytes.len() - 2..], &[0xFF, 0xD9]);
    assert_eq!(j["image"]["bytes"].as_u64().unwrap() as usize, bytes.len());
    assert!(j["image"]["id"].as_str().unwrap().starts_with("img-"));
    // "jpg" ve büyük harf de kabul edilir; kalite aralığı dışı hata verir ve hiçbir dosya yazılmaz.
    assert_eq!(r.ok("pc.screenshot", json!({"format": "JPG", "force": true}))["image"]["mime"], "image/jpeg");
    let before = r.png_count();
    for q in [json!(0), json!(101), json!("yüksek"), json!(50.5)] {
        assert_eq!(r.run("pc.screenshot", json!({"format": "jpeg", "quality": q, "force": true})).unwrap_err().code, "bad_params");
    }
    assert_eq!(r.png_count(), before);
    // "Değişmedi" kısayolu biçim ve kaliteye göre ayrı tutulur: jpeg kaydı png isteğine karşılık verilmez.
    let again = r.ok("pc.screenshot", json!({"format": "jpeg", "quality": 60}));
    assert_eq!(again["unchanged"], true, "aynı biçim ve kalite ile değişmeyen ekran");
    let other = r.ok("pc.screenshot", json!({"format": "png", "force": true}));
    assert_eq!(other["image"]["mime"], "image/png");
    let q = r.ok("pc.screenshot", json!({"format": "jpeg", "quality": 30}));
    assert_eq!(q["unchanged"], false, "kalite farklıysa yeni görüntü yazılır");
    // pc.bench ölçüm biçimini geçirir ve aşama sürelerini verir.
    let b = r.ok("pc.bench", json!({"rounds": 2, "format": "jpeg", "target": "screen:0"}));
    assert_eq!(b["screenshot_mime"], "image/jpeg", "{b}");
    for k in ["capture", "digest", "downscale", "encode", "write"] {
        assert!(b["screenshot_stages_ms"][k].is_number(), "{k}");
    }
}

#[test]
fn screenshot_unchanged_then_changed_after_bump() {
    let r = rig("unchanged");
    let a = r.ok("pc.screenshot", json!({}));
    let id1 = a["image"]["id"].as_str().unwrap().to_string();
    assert_eq!(r.png_count(), 1);
    // İkinci çağrı: ekran aynı → unchanged, dosya yazılmaz.
    let b = r.ok("pc.screenshot", json!({}));
    assert_eq!(b["unchanged"], true);
    assert_eq!(b["image_id"], id1.as_str());
    assert!(b.get("image").is_none(), "unchanged cevabında görüntü olmaz");
    assert_eq!(r.png_count(), 1, "yeni dosya yazılmamalı");
    // force: yine de yeni görüntü.
    let f = r.ok("pc.screenshot", json!({"force": true}));
    assert_eq!(f["unchanged"], false);
    assert_eq!(r.png_count(), 2);
    // Ekran değişti.
    r.mock.bump_frame();
    let c = r.ok("pc.screenshot", json!({}));
    assert_eq!(c["unchanged"], false, "bump_frame sonrası değişmiş olmalı");
    assert_ne!(c["image"]["id"], id1.as_str());
    assert_eq!(r.png_count(), 3);
    // Aynı ekran başka hedef ya da başka küçültmeyle "değişmedi" sayılmaz.
    let d = r.ok("pc.screenshot", json!({"long_edge": 1000}));
    assert_eq!(d["unchanged"], false);
    let e2 = r.ok("pc.screenshot", json!({"target": "screen:0"}));
    assert_eq!(e2["unchanged"], false);
}

#[test]
fn old_image_files_are_cleaned_only_img_png() {
    let mut r = rig("clean");
    std::fs::create_dir_all(&r.dir).unwrap();
    let old = r.dir.join("img-0-1.png");
    let other = r.dir.join("baska.png");
    let note = r.dir.join("not.txt");
    for p in [&old, &other, &note] {
        std::fs::write(p, b"x").unwrap();
        std::fs::File::options().write(true).open(p).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(7200)).unwrap();
    }
    r.s.image_keep_s = 0;
    r.ok("pc.screenshot", json!({}));
    assert!(old.exists(), "image_keep_s=0: silme yok");
    r.s.image_keep_s = 3600;
    r.ok("pc.screenshot", json!({"force": true}));
    assert!(!old.exists(), "2 saatlik img-*.png silinmeli");
    assert!(other.exists() && note.exists(), "başka dosyalara dokunulmaz");
    assert_eq!(r.png_count(), 2, "yeni iki görüntü kalmalı");
}

#[test]
fn session_keeps_at_most_32_images() {
    let r = rig("limit");
    for _ in 0..40 {
        r.ok("pc.screenshot", json!({"force": true, "region": {"x": 0, "y": 0, "w": 64, "h": 48}}));
    }
    let list = r.e.session.images.lock().unwrap().clone();
    assert_eq!(list.len(), 32);
    assert_eq!(list.first().unwrap().id, "img-9");
    assert_eq!(list.last().unwrap().id, "img-40");
    let err = r.run("pc.click", json!({"image": "img-1", "x": 1, "y": 1})).unwrap_err();
    assert_eq!(err.code, "unknown_image");
}

#[test]
fn zoom_recaptures_region_at_full_resolution() {
    let r = rig("zoom");
    let first = r.ok("pc.screenshot", json!({}));
    let id1 = first["image"]["id"].as_str().unwrap().to_string();
    r.mock.clear_log();
    // Görüntü 1568x529; bölge (0,0,100,50) → fiziksel x: ceil(100*3200/1568) = ceil(204.08) = 205; y: ceil(50*1080/529) = ceil(102.08) = 103.
    let z = r.ok("pc.zoom", json!({"x": 0, "y": 0, "w": 100, "h": 50}));
    assert_eq!(z["image"]["physical"], json!({"x": -1280, "y": 0, "w": 205, "h": 103}));
    assert_eq!((z["image"]["width"].as_u64(), z["image"]["height"].as_u64()), (Some(205), Some(103)), "bölge yeniden yakalandı: büyütme değil, tam çözünürlük");
    assert_eq!(z["from_image"], id1.as_str());
    assert_ne!(z["image"]["id"], id1.as_str(), "kendi görüntü kimliğini almalı");
    assert!(r.mock.log().iter().any(|l| l == "capture Region(Rect { x: -1280, y: 0, w: 205, h: 103 })"), "{:?}", r.mock.log());
    // Zoom görüntüsüyle tıklama: ölçek 1, (0,0) → (-1280,0).
    let zid = z["image"]["id"].as_str().unwrap();
    r.mock.clear_log();
    r.ok("pc.click", json!({"image": zid, "x": 0, "y": 0}));
    assert!(r.input_log().contains(&"mouse_move -1280 0".to_string()), "{:?}", r.input_log());
    // Fiziksel bölge.
    let z2 = r.ok("pc.zoom", json!({"region": {"x": 10, "y": 20, "w": 30, "h": 40}}));
    assert_eq!(z2["image"]["physical"], json!({"x": 10, "y": 20, "w": 30, "h": 40}));
    assert!(z2["from_image"].is_null());
    // Görüntü dışına taşan bölge hata.
    assert_eq!(r.run("pc.zoom", json!({"x": 1500, "y": 0, "w": 100, "h": 50})).unwrap_err().code, "out_of_image");
}

#[test]
fn zoom_without_image_is_no_image() {
    let r = rig("zoomnoimg");
    let e = r.run("pc.zoom", json!({"x": 0, "y": 0, "w": 10, "h": 10})).unwrap_err();
    assert_eq!(e.code, "no_image");
}

#[test]
fn cursor_reports_screen_and_image_pixel() {
    let r = rig("cursor");
    // Mock imleci (10, 10): screen:0, ekran pikseli (10,10).
    let c = r.ok("pc.cursor", json!({}));
    assert_eq!((c["x"].as_i64(), c["y"].as_i64()), (Some(10), Some(10)));
    assert_eq!(c["screen"], "screen:0");
    assert_eq!((c["screen_x"].as_i64(), c["screen_y"].as_i64()), (Some(10), Some(10)));
    assert!(c["image_id"].is_null(), "görüntü yokken görüntü koordinatı null");
    // Masaüstü görüntüsü: image_x = floor((10+1280)*1568/3200) = floor(632.1) = 632; image_y = floor(10*529/1080) = floor(4.89) = 4.
    r.ok("pc.screenshot", json!({}));
    let c2 = r.ok("pc.cursor", json!({}));
    assert_eq!((c2["image_x"].as_i64(), c2["image_y"].as_i64()), (Some(632), Some(4)));
    assert_eq!(c2["image_id"], "img-1");
    // İmleç görüntünün dışındaysa (w:1001 görüntüsü 100,100'den başlar) null.
    let w = r.ok("pc.screenshot", json!({"target": "w:1001"}));
    let c3 = r.ok("pc.cursor", json!({"image": w["image"]["id"]}));
    assert!(c3["image_x"].is_null());
}

// --- Fare ----------------------------------------------------------------------------------------------

#[test]
fn click_on_second_screen_negative_coordinates() {
    let r = rig("clickneg");
    // screen:1 sol üstü (-1280,0): ekran pikseli (100,50) → fiziksel (-1180,50).
    let v = r.ok("pc.click", json!({"screen": "screen:1", "x": 100, "y": 50}));
    assert_eq!((v["x"].as_i64(), v["y"].as_i64()), (Some(-1180), Some(50)));
    assert_eq!(r.input_log(), sv(&["mouse_move -1180 50", "note_own_cursor -1180 50", "mouse_down left", "mouse_up left", "note_own_cursor -1180 50"]));
    // Birincil ekran, sayı olarak da verilebilir.
    r.mock.clear_log();
    r.ok("pc.click", json!({"screen": 0, "x": 5, "y": 6, "button": "right"}));
    assert_eq!(r.input_log()[0], "mouse_move 5 6");
    assert!(r.input_log().contains(&"mouse_down right".to_string()));
    // Ekran dışı piksel: hata, giriş yok.
    r.mock.clear_log();
    let e = r.run("pc.click", json!({"screen": "screen:1", "x": 1280, "y": 0})).unwrap_err();
    assert_eq!(e.code, "out_of_screen");
    assert!(r.input_log().is_empty());
    assert_eq!(r.run("pc.click", json!({"screen": "screen:9", "x": 1, "y": 1})).unwrap_err().code, "not_found");
}

#[test]
fn click_from_downscaled_image_hits_physical_pixel() {
    let r = rig("clickimg");
    r.ok("pc.screenshot", json!({})); // 1568x529; fiziksel 3200x1080, başlangıç (-1280,0)
    // Elle: (0,0) → x = floor(1*3200/3136) = 1 → -1279; y = floor(1*1080/1058) = 1.
    // (784,264) → x = floor(1569*3200/3136) = 1601 → 321; y = floor(529*1080/1058) = 540.
    // (1567,528) → x = floor(3135*3200/3136) = 3198 → 1918; y = floor(1057*1080/1058) = 1078.
    for ((ix, iy), (px, py)) in [((0, 0), (-1279, 1)), ((784, 264), (321, 540)), ((1567, 528), (1918, 1078))] {
        r.mock.clear_log();
        r.ok("pc.click", json!({"x": ix, "y": iy}));
        assert_eq!(r.input_log()[0], format!("mouse_move {px} {py}"), "görüntü ({ix},{iy})");
    }
    r.mock.clear_log();
    let e = r.run("pc.click", json!({"x": 1568, "y": 0})).unwrap_err();
    assert_eq!(e.code, "out_of_image");
    assert!(r.input_log().is_empty(), "sınır dışı tıklamada hiç giriş gitmemeli");
}

#[test]
fn click_modifiers_and_count() {
    let r = rig("clickmod");
    r.ok("pc.click", json!({"screen": "screen:0", "x": 300, "y": 700, "count": 2, "modifiers": ["ctrl", "shift"]}));
    // ctrl = tarama 0x1D = 29, shift = 0x2A = 42.
    assert_eq!(
        r.input_log(),
        sv(&["mouse_move 300 700", "note_own_cursor 300 700", "key_down scan:29", "key_down scan:42", "mouse_down left", "mouse_up left", "mouse_down left", "mouse_up left", "key_up scan:42", "key_up scan:29", "note_own_cursor 300 700"])
    );
    assert_eq!(r.run("pc.click", json!({"screen": 0, "x": 1, "y": 1, "count": 4})).unwrap_err().code, "bad_params");
    assert_eq!(r.run("pc.click", json!({"screen": 0, "x": 1, "y": 1, "modifiers": ["a"]})).unwrap_err().code, "bad_params");
    assert_eq!(r.run("pc.click", json!({"screen": 0, "x": 1, "y": 1, "button": "yan"})).unwrap_err().code, "bad_params");
}

#[test]
fn no_image_error_names_screenshot_and_sends_nothing() {
    let r = rig("noimg");
    let e = r.run("pc.click", json!({"x": 10, "y": 10})).unwrap_err();
    assert_eq!(e.code, "no_image");
    assert!(e.message.contains("pc.screenshot"), "{}", e.message);
    for (cmd, p) in [("pc.move", json!({"x": 1, "y": 1})), ("pc.drag", json!({"from_x": 1, "from_y": 1, "to_x": 2, "to_y": 2})), ("pc.scroll", json!({"x": 5, "y": 5, "dy": 1}))] {
        assert_eq!(r.run(cmd, p).unwrap_err().code, "no_image", "{cmd}");
    }
    assert!(r.input_log().is_empty());
}

#[test]
fn elevated_window_blocks_all_mouse_input() {
    let r = rig("elev-mouse");
    // w:1002 yönetici penceresi: (1000,100) 600x400; (1100,200) içinde.
    let calls = [
        ("pc.click", json!({"screen": 0, "x": 1100, "y": 200})),
        ("pc.mouse_down", json!({"screen": 0, "x": 1100, "y": 200})),
        ("pc.mouse_up", json!({"screen": 0, "x": 1100, "y": 200})),
        ("pc.move", json!({"screen": 0, "x": 1100, "y": 200})),
        ("pc.scroll", json!({"screen": 0, "x": 1100, "y": 200, "dy": 2})),
        ("pc.drag", json!({"screen": 0, "from_x": 100, "from_y": 100, "to_x": 1100, "to_y": 200})),
        ("pc.drag", json!({"screen": 0, "from_x": 1100, "from_y": 200, "to_x": 100, "to_y": 100})),
    ];
    for (cmd, p) in calls {
        let e = r.run(cmd, p).unwrap_err();
        assert_eq!(e.code, "elevated_window", "{cmd}");
        assert_eq!(e.message, "yönetici penceresi: giriş ulaşmaz", "{cmd}");
    }
    assert!(r.input_log().is_empty(), "yönetici penceresine HİÇ giriş satırı gitmemeli: {:?}", r.input_log());
    // Normal pencerede (w:1001: 100..900 x 100..700) tıklama geçer.
    r.ok("pc.click", json!({"screen": 0, "x": 300, "y": 300}));
    assert!(r.input_log().contains(&"mouse_down left".to_string()));
}

#[test]
fn elevated_foreground_blocks_all_key_input() {
    let r = rig("elev-key");
    r.mock.window_op("w:1002", &WindowOp::Focus).unwrap(); // ön plan: yönetici penceresi
    for (cmd, p) in [
        ("pc.key", json!({"keys": "ctrl+c"})),
        ("pc.type", json!({"text": "merhaba"})),
        ("pc.hold_key", json!({"keys": "shift", "duration_ms": 50})),
    ] {
        let e = r.run(cmd, p).unwrap_err();
        assert_eq!(e.code, "elevated_window", "{cmd}");
        assert_eq!(e.message, "yönetici penceresi: giriş ulaşmaz");
    }
    assert!(r.input_log().is_empty(), "{:?}", r.input_log());
    // Ön plan normal pencereye dönünce tuş gider.
    r.mock.window_op("w:1001", &WindowOp::Focus).unwrap();
    r.ok("pc.key", json!({"keys": "ctrl+c"}));
    assert_eq!(r.input_log(), sv(&["key_down scan:29", "key_down scan:46", "key_up scan:46", "key_up scan:29"]));
}

#[test]
fn move_and_scroll_log() {
    let r = rig("scroll");
    r.ok("pc.move", json!({"screen": "screen:0", "x": 640, "y": 360}));
    assert_eq!(r.input_log(), sv(&["mouse_move 640 360", "note_own_cursor 640 360"]));
    r.mock.clear_log();
    r.ok("pc.scroll", json!({"screen": 0, "x": 640, "y": 360, "dy": 3, "dx": -1}));
    let log = r.input_log();
    assert_eq!(&log[..3], &sv(&["mouse_move 640 360", "note_own_cursor 640 360", "mouse_wheel -1 3"])[..]);
    // x,y yoksa imleç oynamaz.
    r.mock.clear_log();
    r.ok("pc.scroll", json!({"dy": -2}));
    assert_eq!(r.input_log().iter().filter(|l| l.starts_with("mouse_move")).count(), 0);
    assert!(r.input_log().contains(&"mouse_wheel 0 -2".to_string()));
    assert_eq!(r.run("pc.scroll", json!({"x": 1, "y": 1})).unwrap_err().code, "bad_params");
    assert_eq!(r.run("pc.scroll", json!({"dy": 5000})).unwrap_err().code, "bad_params");
    assert_eq!(r.run("pc.scroll", json!({"screen": 0, "x": 5, "dy": 1})).unwrap_err().code, "bad_params");
}

#[test]
fn mouse_down_up_track_held_buttons() {
    let r = rig("held");
    r.ok("pc.mouse_down", json!({"screen": 0, "x": 50, "y": 60, "button": "middle"}));
    assert_eq!(*r.e.session.held_buttons.lock().unwrap(), vec![Button::Middle]);
    r.ok("pc.mouse_up", json!({"button": "middle"}));
    assert!(r.e.session.held_buttons.lock().unwrap().is_empty());
    assert_eq!(r.input_log().iter().filter(|l| l.starts_with("mouse_down") || l.starts_with("mouse_up")).cloned().collect::<Vec<_>>(), sv(&["mouse_down middle", "mouse_up middle"]));
}

#[test]
fn drag_interpolates_steps_and_releases() {
    let r = rig("drag");
    r.ok("pc.drag", json!({"screen": 0, "from_x": 100, "from_y": 100, "to_x": 200, "to_y": 300, "steps": 4}));
    // 4 adım: (125,150) (150,200) (175,250) (200,300).
    let moves_downs: Vec<String> = r.input_log().into_iter().filter(|l| !l.starts_with("note_own_cursor")).collect();
    assert_eq!(moves_downs, sv(&["mouse_move 100 100", "mouse_down left", "mouse_move 125 150", "mouse_move 150 200", "mouse_move 175 250", "mouse_move 200 300", "mouse_up left"]));
    assert!(r.e.session.held_buttons.lock().unwrap().is_empty());
}

// --- Klavye --------------------------------------------------------------------------------------------

#[test]
fn type_turkish_and_emoji_as_utf16_units() {
    let r = rig("type");
    let v = r.ok("pc.type", json!({"text": "çğıİöşü😀\n"}));
    // ç 00e7, ğ 011f, ı 0131, İ 0130, ö 00f6, ş 015f, ü 00fc; 😀 U+1F600 = d83d de00; \n = Enter tarama kodu 0x1C = 28.
    let units = ["00e7", "011f", "0131", "0130", "00f6", "015f", "00fc", "d83d", "de00"];
    let mut want: Vec<String> = units.iter().flat_map(|u| [format!("key_down u:{u}"), format!("key_up u:{u}")]).collect();
    want.push("key_down scan:28".into());
    want.push("key_up scan:28".into());
    assert_eq!(r.input_log(), want);
    assert_eq!(v["typed"], 9, "9 karakter");
    assert_eq!(v["units"], 10, "10 giriş birimi (emoji iki UTF-16 birimi)");
    // Hatalı parametre.
    assert_eq!(r.run("pc.type", json!({})).unwrap_err().code, "bad_params");
}

#[test]
fn key_combos_press_in_order_release_in_reverse() {
    let r = rig("keys");
    r.ok("pc.key", json!({"keys": "ctrl+shift+t"}));
    // ctrl 29, shift 42, t = 0x14 = 20.
    assert_eq!(r.input_log(), sv(&["key_down scan:29", "key_down scan:42", "key_down scan:20", "key_up scan:20", "key_up scan:42", "key_up scan:29"]));
    r.mock.clear_log();
    r.ok("pc.key", json!({"keys": "left", "repeat": 2}));
    // left = 0x4B = 75, genişletilmiş.
    assert_eq!(r.input_log(), sv(&["key_down scan:75e", "key_up scan:75e", "key_down scan:75e", "key_up scan:75e"]));
    r.mock.clear_log();
    // Unicode tuş bas-bırak, basılı tutulmaz.
    r.ok("pc.key", json!({"keys": "ctrl+ç"}));
    assert_eq!(r.input_log(), sv(&["key_down scan:29", "key_down u:00e7", "key_up u:00e7", "key_up scan:29"]));
    r.mock.clear_log();
    for bad in [json!({"keys": "ctrl+yok"}), json!({"keys": ""}), json!({}), json!({"keys": "a", "repeat": 0}), json!({"keys": "a", "repeat": 101})] {
        assert!(r.run("pc.key", bad.clone()).is_err(), "{bad}");
    }
    assert_eq!(r.run("pc.key", json!({"keys": "ctrl+yok"})).unwrap_err().code, "bad_key");
    assert!(r.input_log().is_empty(), "hatalı bileşimde hiç tuş gitmemeli");
}

#[test]
fn hold_key_presses_holds_then_releases() {
    let r = rig("hold");
    let e = r.e.clone();
    let s = r.s.clone();
    let t = std::thread::spawn(move || e.run("pc.hold_key", &json!({"keys": "shift", "duration_ms": 300}), &s));
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(r.e.session.held_keys.lock().unwrap().len(), 1, "tutulurken held_keys dolu olmalı");
    let v = t.join().unwrap().unwrap();
    assert!(r.e.session.held_keys.lock().unwrap().is_empty());
    assert!(v["held_ms"].as_u64().unwrap() >= 280, "{v}");
    assert_eq!(r.input_log(), sv(&["key_down scan:42", "key_up scan:42"]));
    assert_eq!(r.run("pc.hold_key", json!({"keys": "a", "duration_ms": 0})).unwrap_err().code, "bad_params");
    assert_eq!(r.run("pc.hold_key", json!({"keys": "ç", "duration_ms": 10})).unwrap_err().code, "bad_params");
}

#[test]
fn wait_limits_and_cancel() {
    let r = rig("wait");
    let v = r.ok("pc.wait", json!({"ms": 40}));
    assert!(v["waited_ms"].as_u64().unwrap() >= 40);
    assert_eq!(r.run("pc.wait", json!({"ms": 60001})).unwrap_err().code, "bad_params");
    assert_eq!(r.run("pc.wait", json!({"ms": -1})).unwrap_err().code, "bad_params");
    assert_eq!(r.run("pc.wait", json!({})).unwrap_err().code, "bad_params");
    // İptal: bekleme erken biter.
    r.e.session.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    let t = std::time::Instant::now();
    let c = r.ok("pc.wait", json!({"ms": 5000}));
    assert_eq!(c["cancelled"], true);
    assert!(t.elapsed() < Duration::from_millis(1000));
}

// --- İptal ------------------------------------------------------------------------------------------------

#[test]
fn cancel_before_start_does_nothing() {
    let r = rig("cancel0");
    r.e.session.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    for (cmd, p) in [("pc.type", json!({"text": "abc"})), ("pc.click", json!({"screen": 0, "x": 1, "y": 1})), ("pc.key", json!({"keys": "a"})), ("pc.drag", json!({"screen": 0, "from_x": 1, "from_y": 1, "to_x": 5, "to_y": 5}))] {
        let v = r.ok(cmd, p);
        assert_eq!((v["cancelled"].clone(), v["done"].clone()), (json!(true), json!(0)), "{cmd}");
    }
    assert!(r.input_log().is_empty());
}

#[test]
fn cancel_during_type_stops_between_chars() {
    let r = rig("cancel-type");
    let e = r.e.clone();
    let s = r.s.clone();
    let text = "a".repeat(200);
    let t = std::thread::spawn(move || e.run("pc.type", &json!({"text": text, "delay_ms": 5}), &s));
    std::thread::sleep(Duration::from_millis(80));
    r.e.session.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    let v = t.join().unwrap().unwrap();
    assert_eq!(v["cancelled"], true);
    let done = v["done"].as_u64().unwrap() as usize;
    assert!(done > 0 && done < 200, "yarıda kesilmeli: {done}");
    let log = r.input_log();
    assert_eq!(log.iter().filter(|l| l.starts_with("key_down")).count(), done);
    assert_eq!(log.iter().filter(|l| l.starts_with("key_up")).count(), done, "her basılan bırakılmış olmalı");
}

#[test]
fn cancel_during_drag_releases_button() {
    let r = rig("cancel-drag");
    let e = r.e.clone();
    let s = r.s.clone();
    let t = std::thread::spawn(move || e.run("pc.drag", &json!({"screen": 0, "from_x": 0, "from_y": 0, "to_x": 1000, "to_y": 500, "steps": 200}), &s));
    std::thread::sleep(Duration::from_millis(120));
    r.e.session.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    let v = t.join().unwrap().unwrap();
    assert_eq!(v["cancelled"], true);
    let log = r.input_log();
    assert_eq!(log.last().unwrap(), "mouse_up left", "iptalde düğme bırakılmalı: {:?}", &log[log.len().saturating_sub(3)..]);
    assert_eq!(log.iter().filter(|l| l.starts_with("mouse_down")).count(), log.iter().filter(|l| l.starts_with("mouse_up")).count());
    assert!(r.e.session.held_buttons.lock().unwrap().is_empty());
}

#[test]
fn user_takeover_blocks_writes_but_not_reads() {
    let r = rig("takeover");
    r.e.take_over("sınama");
    let e = r.run("pc.click", json!({"screen": 0, "x": 1, "y": 1})).unwrap_err();
    assert_eq!(e.code, "user_has_control");
    assert!(r.input_log().is_empty());
    assert!(r.run("pc.screenshot", json!({})).is_ok(), "okuma çalışmaya devam eder");
}

// --- pc.type ayarı ve yapıştırma ---------------------------------------------------------------------

fn clip_log(r: &Rig) -> Vec<String> {
    r.mock.log().into_iter().filter(|l| l.starts_with("clipboard_set") || l.starts_with("key_")).collect()
}

#[test]
fn type_delay_setting_is_read_and_param_overrides() {
    let mut r = rig("typedelay");
    assert_eq!(r.s.type_delay_ms, 12, "varsayılan ayar 12 ms");
    // Ayar 40 ms: 5 karakter en az 200 ms sürer (her karakterden sonra bekleme).
    r.s.type_delay_ms = 40;
    let t = std::time::Instant::now();
    r.ok("pc.type", json!({"text": "abcde"}));
    assert!(t.elapsed() >= Duration::from_millis(190), "ayar okunmadı: {:?}", t.elapsed());
    // delay_ms parametresi ayarın önüne geçer (0 = bekleme yok).
    let t = std::time::Instant::now();
    r.ok("pc.type", json!({"text": "abcde", "delay_ms": 0}));
    assert!(t.elapsed() < Duration::from_millis(100), "parametre ayarı ezmedi: {:?}", t.elapsed());
}

#[test]
fn type_delay_zero_means_no_wait() {
    let mut r = rig("typedelay0");
    r.s.type_delay_ms = 0;
    let text = "x".repeat(2000);
    let t = std::time::Instant::now();
    let v = r.ok("pc.type", json!({"text": text}));
    // 2000 karakter x 12 ms = 24 sn olurdu; bekleme yoksa saniyenin küçük bir kesri.
    assert!(t.elapsed() < Duration::from_secs(3), "bekleme var: {:?}", t.elapsed());
    assert_eq!(v["typed"], 2000);
}

#[test]
fn type_paste_saves_sets_pastes_restores_in_order() {
    let r = rig("paste");
    r.mock.clipboard_set("eski metin").unwrap();
    r.mock.clear_log();
    let v = r.ok("pc.type", json!({"text": "Yapıştırılan çğış\nikinci satır", "paste": true, "paste_wait_ms": 0}));
    // Sıra: pano yaz (yeni metin) → ctrl(29) + v(47) bas → bırak → pano yaz (eski metin). Tek tek karakter girişi yok.
    assert_eq!(
        clip_log(&r),
        sv(&["clipboard_set Yapıştırılan çğış\nikinci satır", "key_down scan:29", "key_down scan:47", "key_up scan:47", "key_up scan:29", "clipboard_set eski metin"])
    );
    assert_eq!(v["pasted"], true);
    assert_eq!(v["clipboard_restored"], true);
    assert_eq!(v["typed"], 30);
    assert_eq!(r.mock.clipboard_get().unwrap().as_deref(), Some("eski metin"));
}

#[test]
fn type_paste_with_empty_or_non_text_clipboard_leaves_pasted_text() {
    let r = rig("paste-empty");
    assert_eq!(r.mock.clipboard_get().unwrap(), None);
    r.mock.clear_log();
    let v = r.ok("pc.type", json!({"text": "merhaba", "paste": true, "paste_wait_ms": 0}));
    assert_eq!(v["clipboard_restored"], false);
    assert!(v["text"].as_str().unwrap().contains("panoda kaldı"));
    // Geri yükleme çağrısı yok: yalnız bir pano yazması.
    assert_eq!(clip_log(&r).iter().filter(|l| l.starts_with("clipboard_set")).count(), 1);
    // Boş metin ve yönetici pencere yapıştırmayı da engeller; pano dokunulmaz.
    r.mock.clear_log();
    assert_eq!(r.run("pc.type", json!({"text": "", "paste": true})).unwrap_err().code, "bad_params");
    assert!(clip_log(&r).is_empty());
}

#[test]
fn type_paste_blocked_by_elevated_window_does_not_touch_clipboard() {
    let r = rig("paste-elev");
    r.mock.clipboard_set("sakla").unwrap();
    r.mock.clear_log();
    // Mock'ta w:1002 yönetici pencere; ön plana al.
    r.mock.window_op("w:1002", &WindowOp::Focus).unwrap();
    r.mock.clear_log();
    let e = r.run("pc.type", json!({"text": "x", "paste": true, "paste_wait_ms": 0})).unwrap_err();
    assert_eq!(e.code, "elevated_window");
    assert!(clip_log(&r).is_empty(), "pano dokunulmamalı: {:?}", clip_log(&r));
    assert_eq!(r.mock.clipboard_get().unwrap().as_deref(), Some("sakla"));
}
