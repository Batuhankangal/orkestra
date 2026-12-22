//! Hat sınamaları taklit motorlarla (model gerekmez): bul → sil → çiz dosyadan dosyaya, özgün dosya koruması,
//! hata yolları. Taklit OCR bilinen kutuları verir; taklit silici dikdörtgeni zemin rengiyle doldurur.

use image::{Rgba, RgbaImage};
use orkestra_media::vision::{self, Inpainter, LoadedFont, OcrEngine, Rect, TextBox, TextLine, draw};
use orkestra_media::{MediaError, Settings, outpath};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

const BG: [u8; 3] = [245, 245, 240];
const INK: [u8; 3] = [30, 30, 30];

struct MockOcr {
    lines: Vec<TextLine>,
}
impl OcrEngine for MockOcr {
    fn recognize(&self, _: &RgbaImage) -> Result<Vec<TextBox>, MediaError> {
        Ok(self.lines.iter().cloned().map(TextLine::into_box).collect())
    }
    fn recognize_lines(&self, _: &RgbaImage) -> Result<Vec<TextLine>, MediaError> {
        Ok(self.lines.clone())
    }
}

/// Dikdörtgenleri zemin rengiyle doldurur ve çağrıları kaydeder.
struct MockErase {
    calls: RefCell<Vec<Vec<Rect>>>,
}
impl Inpainter for MockErase {
    fn erase(&self, img: &mut RgbaImage, rects: &[Rect]) -> Result<(), MediaError> {
        self.calls.borrow_mut().push(rects.to_vec());
        for r in rects {
            for y in r.y..r.bottom().min(img.height()) {
                for x in r.x..r.right().min(img.width()) {
                    img.put_pixel(x, y, Rgba([BG[0], BG[1], BG[2], 255]));
                }
            }
        }
        Ok(())
    }
}

fn erase() -> MockErase {
    MockErase { calls: RefCell::new(Vec::new()) }
}

fn arial() -> LoadedFont {
    LoadedFont::load(Path::new("C:/Windows/Fonts/arial.ttf")).unwrap()
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("orkestra-vision-hat-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// "Fiyat: 100 TL  INDIRIM" iki parça olarak çizilir; taklit OCR'a satır kutuları ve karakter yerleri verilir.
fn scene(d: &Path) -> (PathBuf, MockOcr, RgbaImage) {
    let f = arial();
    let mut img = RgbaImage::from_pixel(640, 160, Rgba([BG[0], BG[1], BG[2], 255]));
    let mut lines = Vec::new();
    for (text, x, base) in [("Fiyat: 100 TL", 30.0, 60.0), ("Büyük INDIRIM", 30.0, 130.0)] {
        let r = draw::draw_text(&mut img, &f.font, 36.0, INK, x, base, text).unwrap();
        let rect = r.grow(6, 640, 160);
        // Karakter yerleri: her karakterin ilerleme aralığı (kutu soluna göre).
        let mut chars = Vec::new();
        let mut prev = 0f32;
        for (i, c) in text.chars().enumerate() {
            let sub: String = text.chars().take(i + 1).collect();
            let adv = draw::ink_box(&f.font, 36.0, &sub).map(|b| b.advance).unwrap_or(prev);
            let x0 = (x + prev) as u32 - rect.x.min((x + prev) as u32);
            let x1 = ((x + adv) as u32).saturating_sub(rect.x);
            chars.push((c, x0, x1.max(x0 + 1)));
            prev = adv;
        }
        lines.push(TextLine { text: text.into(), rect, confidence: 0.95, chars });
    }
    let input = d.join("etiket.png");
    img.save(&input).unwrap();
    (input, MockOcr { lines }, img)
}

fn params(input: &Path, output: &Path, reps: Value) -> Value {
    json!({"input": input.display().to_string(), "output": output.display().to_string(), "replacements": reps})
}

#[test]
fn find_lists_boxes_with_filters() {
    let d = tmp("find");
    let (input, ocr, _) = scene(&d);
    let all = vision::find_with(&json!({"input": input.display().to_string()}), &ocr).unwrap();
    assert_eq!(all["boxes"].as_array().unwrap().len(), 2);
    assert_eq!(all["boxes"][1]["text"], "Büyük INDIRIM");
    assert_eq!((all["width"].as_u64(), all["height"].as_u64()), (Some(640), Some(160)));
    let f = vision::find_with(&json!({"input": input.display().to_string(), "contains": "İNDİRİM"}), &ocr).unwrap();
    assert_eq!(f["boxes"].as_array().unwrap().len(), 1, "katlanmış eşleşme (İ/I)");
    let none = vision::find_with(&json!({"input": input.display().to_string(), "min_confidence": 0.99}), &ocr).unwrap();
    assert_eq!(none["boxes"].as_array().unwrap().len(), 0);
    assert_eq!(vision::find_with(&json!({"input": input.display().to_string(), "min_confidence": 2}), &ocr).unwrap_err().code, "bad_params");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn replace_end_to_end_with_mocks_changes_only_the_word() {
    let d = tmp("uc");
    let (input, ocr, img) = scene(&d);
    let before = outpath::sha256_file(&input).unwrap();
    let out = outpath::next_path(&input, "{ad}.duzenlendi", "");
    let er = erase();
    let r = vision::replace_with(&params(&input, &out, json!([{"from": "INDIRIM", "to": "İNDİRİM"}])), &Settings::default(), &ocr, &er).unwrap();
    assert_eq!(outpath::sha256_file(&input).unwrap(), before, "özgün dosya değişmez");
    assert_eq!(r["output"], json!(out.display().to_string()));
    assert_eq!(r["sha256"], json!(outpath::sha256_file(&out).unwrap()));
    assert!(r["font"].as_str().unwrap().ends_with("arial.ttf"));
    let rep = &r["replaced"][0];
    assert_eq!((rep["from"].as_str(), rep["to"].as_str(), rep["found"].as_str()), (Some("INDIRIM"), Some("İNDİRİM"), Some("INDIRIM")));
    let rect: Rect = serde_json::from_value(rep["rect"].clone()).unwrap();
    let drawn: Rect = serde_json::from_value(rep["drawn"].clone()).unwrap();
    assert_eq!(er.calls.borrow().as_slice(), &[vec![rect]], "silici bir kez, o kutuyla çağrıldı");
    // Silinen kutu "Büyük" kelimesine taşmaz: "Büyük" kelimesinin mürekkebi sonuçta aynen durur.
    let buyuk = draw::measure_style(&img, Rect { x: 30, y: 95, w: 95, h: 45 }).ink;
    assert!(rect.x >= buyuk.right(), "silme kutusu {rect:?} Büyük'e ({buyuk:?}) taştı");
    let res = vision::load_image(&out).unwrap();
    let mut outside = 0;
    let mut inside_changed = 0;
    for (x, y, p) in res.enumerate_pixels() {
        let o = img.get_pixel(x, y);
        if rect.contains(x, y) || drawn.contains(x, y) {
            if p != o {
                inside_changed += 1;
            }
        } else if p != o {
            outside += 1;
        }
    }
    assert_eq!(outside, 0, "silinen/çizilen alanın dışı aynı kalmalı");
    assert!(inside_changed > 50, "silinen bölge değişmeli ({inside_changed})");
    // Ölçülen biçim: renk yazı rengi, boyut 36'ya yakın.
    assert_eq!(rep["color"], json!(format!("#{:02x}{:02x}{:02x}", INK[0], INK[1], INK[2])));
    let size = rep["size"].as_f64().unwrap();
    assert!((size - 36.0).abs() < 2.5, "boyut {size}");
    // İ'nin noktası çizildi: çizim kutusu silinen kutunun mürekkep üstünden yukarı uzanır.
    assert!(drawn.y < rect.y + 6, "{drawn:?} {rect:?}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Bağımsız base64 çözücü (ürünün kodlayıcısından ayrı).
fn unb64(s: &str) -> Vec<u8> {
    let val = |c: u8| -> u32 {
        match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("base64 dışı karakter {c}"),
        }
    };
    let mut out = Vec::new();
    for q in s.as_bytes().chunks(4) {
        let pad = q.iter().filter(|&&c| c == b'=').count();
        let n = q.iter().take(4 - pad).enumerate().fold(0u32, |n, (i, &c)| n | val(c) << (18 - 6 * i));
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    out
}

#[test]
fn replace_inline_previews_the_result_not_the_input() {
    let d = tmp("inline");
    let (input, ocr, img) = scene(&d);
    let before = outpath::sha256_file(&input).unwrap();
    // inline yokken cevapta data_url ve inline_skipped anahtarı yok.
    let out0 = d.join("a.png");
    let r0 = vision::replace_with(&params(&input, &out0, json!([{"from": "INDIRIM", "to": "İNDİRİM"}])), &Settings::default(), &ocr, &erase()).unwrap();
    assert!(r0.get("data_url").is_none() && r0.get("inline_skipped").is_none(), "{r0}");
    // Beklenen (koşudan önce): 640x160 sonuç, kenar 320 → 320x80 PNG; pikseller SONUCUN küçültülmüşü, girdininki değil.
    let out = d.join("b.png");
    let mut p = params(&input, &out, json!([{"from": "INDIRIM", "to": "İNDİRİM"}]));
    p["inline"] = json!(true);
    p["inline_max_edge"] = json!(320);
    let r = vision::replace_with(&p, &Settings::default(), &ocr, &erase()).unwrap();
    let url = r["data_url"].as_str().expect("data_url yok");
    let bytes = unb64(url.strip_prefix("data:image/png;base64,").expect("PNG veri adresi değil"));
    assert_eq!(&bytes[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let prev = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap().to_rgba8();
    assert_eq!(prev.dimensions(), (320, 80));
    let res = vision::load_image(&out).unwrap();
    let want = image::imageops::resize(&res, 320, 80, image::imageops::FilterType::Triangle);
    assert!(prev == want, "önizleme sonucun küçültülmüşü değil");
    let orig = image::imageops::resize(&img, 320, 80, image::imageops::FilterType::Triangle);
    assert!(prev != orig, "önizleme girdiyi gösteriyor");
    assert_eq!(outpath::sha256_file(&input).unwrap(), before, "özgün dosya değişmez");
    // Sınır dışı kenar: yazmadan önce reddedilir.
    let out2 = d.join("c.png");
    let mut bad = params(&input, &out2, json!([{"from": "TL", "to": "₺"}]));
    bad["inline"] = json!(true);
    bad["inline_max_edge"] = json!(1601);
    assert_eq!(vision::replace_with(&bad, &Settings::default(), &ocr, &erase()).unwrap_err().code, "bad_params");
    assert!(!out2.exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn params_change_size_color_and_font() {
    let d = tmp("param");
    let (input, ocr, _) = scene(&d);
    let out = d.join("sonuc.png");
    let mut p = params(&input, &out, json!([{"from": "100 TL", "to": "99 TL"}]));
    p["size"] = json!(20);
    p["color"] = json!("#ff0000");
    p["font"] = json!("C:/Windows/Fonts/tahoma.ttf");
    let r = vision::replace_with(&p, &Settings::default(), &ocr, &erase()).unwrap();
    assert_eq!(r["replaced"][0]["size"], json!(20.0));
    assert_eq!(r["replaced"][0]["color"], "#ff0000");
    assert!(r["font"].as_str().unwrap().ends_with("tahoma.ttf"));
    let res = vision::load_image(&out).unwrap();
    assert!(res.pixels().any(|q| q[0] == 255 && q[1] == 0 && q[2] == 0));
    // Ayar media.font parametre yokken kullanılır.
    let out2 = d.join("sonuc2.png");
    let s = Settings { font: "C:/Windows/Fonts/verdana.ttf".into(), ..Default::default() };
    let r2 = vision::replace_with(&params(&input, &out2, json!([{"from": "Fiyat", "to": "Ücret"}])), &s, &ocr, &erase()).unwrap();
    assert!(r2["font"].as_str().unwrap().ends_with("verdana.ttf"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_handler_itself_refuses_to_write_over_the_input() {
    let d = tmp("koru");
    let (input, ocr, _) = scene(&d);
    let before = outpath::sha256_file(&input).unwrap();
    // lib.rs prepare_output atlanır: işleyicinin kendi denetimi sınanır.
    let e = vision::replace_with(&params(&input, &input, json!([{"from": "TL", "to": "₺"}])), &Settings::default(), &ocr, &erase()).unwrap_err();
    assert_eq!(e.code, "would_overwrite_input", "{e:?}");
    if cfg!(windows) {
        let upper = d.join("ETIKET.PNG");
        let e = vision::replace_with(&params(&input, &upper, json!([{"from": "TL", "to": "₺"}])), &Settings::default(), &ocr, &erase()).unwrap_err();
        assert_eq!(e.code, "would_overwrite_input", "{e:?}");
    }
    let other = d.join("var.png");
    std::fs::write(&other, b"baska").unwrap();
    let e = vision::replace_with(&params(&input, &other, json!([{"from": "TL", "to": "TRY"}])), &Settings::default(), &ocr, &erase()).unwrap_err();
    assert_eq!(e.code, "output_exists");
    assert_eq!(std::fs::read(&other).unwrap(), b"baska");
    // Dosya oluşturma da create_new: denetimden sonra beliren dosyanın üstüne yazılmaz.
    let late = d.join("gec.png");
    std::fs::write(&late, b"gec").unwrap();
    let e = vision::write_new(&RgbaImage::new(2, 2), &late).unwrap_err();
    assert_eq!(e.code, "output_exists");
    assert_eq!(std::fs::read(&late).unwrap(), b"gec");
    assert_eq!(outpath::sha256_file(&input).unwrap(), before);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn errors_write_no_file() {
    let d = tmp("hata");
    let (input, ocr, _) = scene(&d);
    let out = d.join("yok.png");
    let s = Settings::default();
    let er = erase();
    let code = |p: Value| vision::replace_with(&p, &s, &ocr, &er).unwrap_err().code;
    assert_eq!(code(params(&input, &out, json!([{"from": "KAMPANYA", "to": "x"}]))), "text_not_found");
    let mut p = params(&input, &out, json!([{"from": "TL", "to": "ışık"}]));
    p["font"] = json!("C:/Windows/Fonts/marlett.ttf");
    assert_eq!(code(p), "glyph_missing");
    let mut p = params(&input, &out, json!([{"from": "TL", "to": "x"}]));
    p["method"] = json!("model");
    assert_eq!(code(p.clone()), "use_image_edit");
    p["method"] = json!("algorithmic");
    p["color"] = json!("kirmizi");
    assert_eq!(code(p), "bad_params");
    assert_eq!(code(params(&input, &out, json!([]))), "bad_params");
    assert_eq!(code(params(&input, &out, json!([{"from": " ", "to": "x"}]))), "bad_params");
    assert!(!out.exists(), "hatada dosya yazılmaz");
    assert!(er.calls.borrow().is_empty(), "hatada silici çağrılmaz (glif ve parametre denetimi silmeden önce)");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn span_x_follows_char_positions_or_proportion() {
    let l = TextLine { text: "ab cd".into(), rect: Rect { x: 100, y: 0, w: 50, h: 10 }, confidence: 1.0, chars: vec![('a', 0, 10), ('b', 10, 20), (' ', 20, 30), ('c', 30, 40), ('d', 40, 50)] };
    assert_eq!(l.span_x(3, 5), (130, 150), "boşluk ile c merkezlerinin ortası");
    assert_eq!(l.span_x(0, 2), (100, 120));
    let p = TextLine { chars: Vec::new(), ..l };
    assert_eq!(p.span_x(3, 5), (130, 150));
}

#[test]
fn several_replacements_and_repeats() {
    let d = tmp("cok");
    let (input, ocr, img) = scene(&d);
    let out = d.join("cok.png");
    let er = erase();
    let r = vision::replace_with(&params(&input, &out, json!([{"from": "Fiyat", "to": "Fiyatı"}, {"from": "Büyük", "to": "Küçük"}])), &Settings::default(), &ocr, &er).unwrap();
    assert_eq!(r["replaced"].as_array().unwrap().len(), 2);
    assert_eq!(er.calls.borrow().len(), 1, "bütün kutular tek silme çağrısında");
    assert_eq!(er.calls.borrow()[0].len(), 2);
    let res = vision::load_image(&out).unwrap();
    assert!(res.pixels().zip(img.pixels()).any(|(a, b)| a != b));
    let _ = std::fs::remove_dir_all(&d);
}

/// OCR bir satırı iki kutuya bölerse ("Büyük" + "INDIRIM") yazı yine tek parça bulunur; uzak kutular birleşmez.
#[test]
fn a_text_split_into_neighbour_boxes_is_replaced_as_one() {
    let d = tmp("bolunmus");
    let (input, full, _) = scene(&d);
    let line = &full.lines[1];
    let cut = |from: usize, to: usize, shift: u32| {
        let (x0, x1) = line.span_x(from, to);
        let rect = Rect { x: x0 + shift, y: line.rect.y, w: x1 - x0, h: line.rect.h };
        TextLine { text: line.text.chars().skip(from).take(to - from).collect(), rect, confidence: 0.9, chars: Vec::new() }
    };
    let reps = json!([{"from": "Büyük INDIRIM", "to": "Şişli Çığır"}]);
    let near = MockOcr { lines: vec![cut(6, 13, 0), full.lines[0].clone(), cut(0, 5, 0)] };
    let r = vision::replace_with(&params(&input, &d.join("bir.png"), reps.clone()), &Settings::default(), &near, &erase()).unwrap();
    assert_eq!(r["replaced"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["replaced"][0]["found"], "Büyük INDIRIM");
    assert!(r["replaced"][0]["rect"]["w"].as_u64().unwrap() as u32 + 16 >= line.rect.w, "iki parça birlikte silinir: {r}");
    let far = MockOcr { lines: vec![cut(0, 5, 0), cut(6, 13, 200)] };
    let e = vision::replace_with(&params(&input, &d.join("iki.png"), reps), &Settings::default(), &far, &erase()).unwrap_err();
    assert_eq!(e.code, "text_not_found");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn missing_models_and_runtime_tell_the_fix() {
    let d = tmp("model");
    let img = d.join("a.png");
    RgbaImage::from_pixel(10, 10, Rgba([255, 255, 255, 255])).save(&img).unwrap();
    let s = Settings { models_dir: d.join("modeller").display().to_string(), onnxruntime_path: d.join("yok.dll").display().to_string(), ..Default::default() };
    let e = vision::handle("image.text.find", &json!({"input": img.display().to_string()}), &s).unwrap_err();
    assert_eq!(e.code, "model_missing", "{e:?}");
    assert!(e.message.contains("image.models.pull") && e.message.contains("pp-ocrv5-latin"), "{}", e.message);
    // Model dosyaları var, kitaplık yok: onnxruntime_missing (kitaplık yüklenmeden).
    let m = d.join("modeller").join("pp-ocrv5-latin");
    std::fs::create_dir_all(&m).unwrap();
    for f in ["PP-OCRv5_mobile_det_infer.onnx", "latin_PP-OCRv5_mobile_rec_infer.onnx", "ppocrv5_latin_dict.txt"] {
        std::fs::write(m.join(f), b"").unwrap();
    }
    let e = vision::handle("image.text.find", &json!({"input": img.display().to_string()}), &s).unwrap_err();
    assert_eq!(e.code, "onnxruntime_missing", "{e:?}");
    // Değiştirmede parametre ve yazı tipi denetimi model açılmadan önce yapılır.
    let e = vision::handle("image.text.replace", &json!({"input": img.display().to_string(), "output": d.join("o.png").display().to_string(), "replacements": [{"from": "a", "to": "ı"}], "font": "C:/Windows/Fonts/marlett.ttf"}), &s).unwrap_err();
    assert_eq!(e.code, "glyph_missing");
    assert_eq!(vision::handle("image.text.nope", &json!({}), &s).unwrap_err().code, "unknown_command");
    let _ = std::fs::remove_dir_all(&d);
}

/// Beklenen: `image.preview` model ve ayar olmadan çalışır; 40x20 görselde gerçek boy 40x20, kenar 16 ile
/// önizleme 16x8 PNG'dir; JPEG de okunur; girdinin baytları değişmez.
#[test]
fn preview_gives_the_real_size_and_a_small_png_without_a_model() {
    let d = tmp("onizleme");
    for name in ["a.png", "a.jpg"] {
        let input = d.join(name);
        image::RgbImage::from_pixel(40, 20, image::Rgb([200, 10, 10])).save(&input).unwrap();
        let before = outpath::sha256_file(&input).unwrap();
        let r = orkestra_media::handle("image.preview", &json!({ "input": input.display().to_string(), "inline_max_edge": 16 }), &Settings::default()).unwrap();
        assert_eq!((r["width"].clone(), r["height"].clone()), (json!(40), json!(20)), "{name}");
        let url = r["data_url"].as_str().unwrap();
        // PNG IHDR: genişlik ve yükseklik; base64 başı "iVBORw0KGgo" PNG imzasıdır.
        assert!(url.starts_with("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABAAAAAI"), "{name}: {url}");
        assert_eq!(outpath::sha256_file(&input).unwrap(), before, "{name}");
    }
    let _ = std::fs::remove_dir_all(&d);
}
