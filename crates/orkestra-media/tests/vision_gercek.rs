//! Gerçek modellerle sınama (PP-OCRv5 latin + LaMa ONNX). Canlıya bağlanmaz; modeller ve ONNX Runtime yerelde.
//!
//! Modeller `%TEMP%/orkestra-test-media/{ocr,lama}/` içindedir (orkestra-fetch ile özet denetimli indirildi,
//! kanit/medya-vision.md). Sınama ürünün yerleşimini kurar: `<models>/pp-ocrv5-latin/` ve `<models>/lama-onnx/`
//! (dosyalara sabit bağ; olmazsa kopya, yalnız TEMP içinde). Model dosyası yoksa sınama KIRMIZI olur (atlama yok).
//!
//! ONNX Runtime: `ORKESTRA_ONNXRUNTIME` ortam değişkeni (okunur, yazılmaz), boşsa `C:/Windows/System32/onnxruntime.dll`
//! (1.17; LaMa yalnız bu sürümde açıldı, 1.32'de `DFT` şekil hatası — kanit/medya-vision.md). Kitaplık yoksa
//! sınama nedeniyle KIRMIZI olur.

use image::{Rgba, RgbaImage};
use orkestra_media::Settings;
use orkestra_media::vision::{self, OcrEngine, draw};
use std::path::{Path, PathBuf};

pub fn media_root() -> PathBuf {
    std::env::temp_dir().join("orkestra-test-media")
}

fn dll() -> PathBuf {
    let p = std::env::var("ORKESTRA_ONNXRUNTIME").ok().filter(|v| !v.trim().is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:/Windows/System32/onnxruntime.dll"));
    assert!(p.is_file(), "ONNX Runtime kitaplığı yok: {} (ORKESTRA_ONNXRUNTIME ile verin)", p.display());
    p
}

fn link(src: &Path, dst: &Path) {
    assert!(src.is_file(), "model dosyası yok: {} (kanit/medya-vision.md indirme satırları)", src.display());
    if dst.is_file() && std::fs::metadata(dst).unwrap().len() == std::fs::metadata(src).unwrap().len() {
        return;
    }
    let _ = std::fs::remove_file(dst);
    if std::fs::hard_link(src, dst).is_err() {
        std::fs::copy(src, dst).unwrap();
    }
}

pub fn settings() -> Settings {
    let root = media_root();
    let models = root.join("models");
    let ocr = models.join("pp-ocrv5-latin");
    let lama = models.join("lama-onnx");
    std::fs::create_dir_all(&ocr).unwrap();
    std::fs::create_dir_all(&lama).unwrap();
    for f in ["PP-OCRv5_mobile_det_infer.onnx", "latin_PP-OCRv5_mobile_rec_infer.onnx", "ppocrv5_latin_dict.txt"] {
        link(&root.join("ocr").join(f), &ocr.join(f));
    }
    link(&root.join("lama").join("lama.onnx"), &lama.join("lama.onnx"));
    Settings { models_dir: models.display().to_string(), onnxruntime_path: dll().display().to_string(), ..Default::default() }
}

fn arial() -> vision::LoadedFont {
    vision::LoadedFont::load(Path::new("C:/Windows/Fonts/arial.ttf")).expect("arial")
}

/// Beyaz zemine siyah satırlar.
pub fn render_lines(font: &vision::LoadedFont, lines: &[&str], size: f32) -> RgbaImage {
    let line_h = (size * 1.8) as u32;
    let width = lines.iter().map(|l| draw::ink_box(&font.font, size, l).map(|b| b.advance).unwrap_or(0.0)).fold(0f32, f32::max) as u32 + 80;
    let mut img = RgbaImage::from_pixel(width, line_h * lines.len() as u32 + 40, Rgba([255, 255, 255, 255]));
    for (i, l) in lines.iter().enumerate() {
        draw::draw_text(&mut img, &font.font, size, [0, 0, 0], 40.0, 20.0 + line_h as f32 * i as f32 + size, l);
    }
    img
}

#[test]
fn positive_control_reads_drawn_ascii_and_turkish() {
    let s = settings();
    let ocr = vision::ocr_engine(&s).expect("ocr");
    let f = arial();
    let img = render_lines(&f, &["Hello 2026", "ığüşöç İ"], 32.0);
    let lines = ocr.recognize_lines(&img).unwrap();
    for l in &lines {
        println!("OKUNAN {:?} {:?} {:.3}", l.text, l.rect, l.confidence);
    }
    let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, vec!["Hello 2026", "ığüşöç İ"]);
}

// ---------------------------------------------------------------- puanlama (eski `app/scripts/ocr-score.ts`)

#[derive(Clone, Copy, Debug)]
struct B {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn words(t: &str) -> Vec<String> {
    t.split_whitespace().map(str::to_string).collect()
}
fn area(b: B) -> f64 {
    b.w * b.h
}
fn overlap(a: B, b: B) -> f64 {
    ((a.x + a.w).min(b.x + b.w) - a.x.max(b.x)).max(0.0) * ((a.y + a.h).min(b.y + b.h) - a.y.max(b.y)).max(0.0)
}
fn iou(a: B, b: B) -> f64 {
    let o = overlap(a, b);
    o / (area(a) + area(b) - o)
}
fn union(v: &[B]) -> B {
    let x = v.iter().map(|b| b.x).fold(f64::MAX, f64::min);
    let y = v.iter().map(|b| b.y).fold(f64::MAX, f64::min);
    let r = v.iter().map(|b| b.x + b.w).fold(f64::MIN, f64::max);
    let d = v.iter().map(|b| b.y + b.h).fold(f64::MIN, f64::max);
    B { x, y, w: r - x, h: d - y }
}
/// En uzun ortak alt dizi uzunluğu.
pub fn lcs(a: &[String], b: &[String]) -> usize {
    let mut t = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            t[i][j] = if a[i - 1] == b[j - 1] { t[i - 1][j - 1] + 1 } else { t[i - 1][j].max(t[i][j - 1]) };
        }
    }
    t[a.len()][b.len()]
}
fn bx(r: vision::Rect) -> B {
    B { x: r.x as f64, y: r.y as f64, w: r.w as f64, h: r.h as f64 }
}

struct Region {
    id: String,
    text: String,
    b: B,
}

/// (doğru kelime, beklenen kelime, bölge satırları "id: beklenen | okunan | doğru/beklenen").
fn score_gold(regions: &[Region], items: &[vision::TextBox]) -> (usize, usize, Vec<String>) {
    let expected: usize = regions.iter().map(|r| words(&r.text).len()).sum();
    let mut groups: Vec<Vec<&vision::TextBox>> = vec![Vec::new(); regions.len()];
    for it in items {
        let b = bx(it.rect);
        let (cx, cy) = (b.x + b.w / 2.0, b.y + b.h / 2.0);
        let mut cands: Vec<usize> = (0..regions.len())
            .filter(|&k| {
                let g = regions[k].b;
                cx >= g.x && cx <= g.x + g.w && cy >= g.y && cy <= g.y + g.h && overlap(b, g) / area(b) >= 0.5
            })
            .collect();
        cands.sort_by(|&a, &c| (overlap(b, regions[c].b) / area(regions[c].b)).partial_cmp(&(overlap(b, regions[a].b) / area(regions[a].b))).unwrap());
        let Some(&k) = cands.first() else { continue };
        if (0..regions.len()).any(|o| o != k && overlap(b, regions[o].b) / area(regions[o].b) >= 0.25) {
            continue;
        }
        groups[k].push(it);
    }
    let mut correct = 0;
    let mut rows = Vec::new();
    for (k, r) in regions.iter().enumerate() {
        let mut cand = groups[k].clone();
        cand.sort_by(|a, b| b.confidence.partial_cmp(&a.confidence).unwrap());
        let mut kept: Vec<&vision::TextBox> = Vec::new();
        for it in cand {
            if !kept.iter().any(|p| iou(bx(p.rect), bx(it.rect)) > 0.5) {
                kept.push(it);
            }
        }
        kept.sort_by_key(|i| i.rect.x);
        let exp = words(&r.text);
        let act: Vec<String> = kept.iter().flat_map(|i| words(&i.text)).collect();
        let c = if kept.is_empty() {
            0
        } else {
            let u = union(&kept.iter().map(|i| bx(i.rect)).collect::<Vec<_>>());
            if iou(r.b, u) >= 0.5 { lcs(&exp, &act) } else { 0 }
        };
        correct += c;
        rows.push(format!("{}: {:?} | {:?} | {c}/{}", r.id, r.text, act.join(" "), exp.len()));
    }
    (correct, expected, rows)
}

fn data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data")
}

/// Set E: eski ölçüm seti (89 kelime, eşik 85). Eşik altı sonuç RAPORDUR (sınama düşmez); karşılaştırılan kelime
/// sayısı 89 değilse ya da hiç kutu yoksa KIRMIZI.
#[test]
fn measure_set_e_old_screenshot() {
    let s = settings();
    let ocr = vision::ocr_engine(&s).expect("ocr");
    let gold: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(data_dir().join("ocr-eski/gorsel-ekran-2026-04-29.gold.json")).unwrap()).unwrap();
    let regions: Vec<Region> = gold["regions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| Region {
            id: r["id"].as_str().unwrap().into(),
            text: r["text"].as_str().unwrap().into(),
            b: B { x: r["box"]["x"].as_f64().unwrap(), y: r["box"]["y"].as_f64().unwrap(), w: r["box"]["w"].as_f64().unwrap(), h: r["box"]["h"].as_f64().unwrap() },
        })
        .collect();
    let img = vision::load_image(&data_dir().join("ocr-eski/gorsel-ekran-2026-04-29.png")).unwrap();
    assert_eq!((img.width(), img.height()), (1121, 727));
    let t0 = std::time::Instant::now();
    let items = ocr.recognize(&img).unwrap();
    let ms = t0.elapsed().as_millis();
    let (correct, expected, rows) = score_gold(&regions, &items);
    for r in &rows {
        println!("SET-E {r}");
    }
    println!("SET-E SONUC dogru={correct}/{expected} esik=85 gecti={} kutu={} ms={ms}", correct >= 85, items.len());
    assert_eq!(expected, 89, "ölçüm seti 89 kelime olmalı");
    assert!(!items.is_empty(), "OCR hiç kutu vermedi");
}

pub const SET_T_SIZE: f32 = 28.0;

/// Set T: 20 Türkçe satır, arial 28 px. Eşik altı sonuç RAPORDUR.
#[test]
fn measure_set_t_turkish_lines() {
    let s = settings();
    let ocr = vision::ocr_engine(&s).expect("ocr");
    let text = std::fs::read_to_string(data_dir().join("ocr-seti/satirlar.txt")).unwrap();
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    assert_eq!(lines.len(), 20);
    for l in &lines {
        assert!(l.chars().any(|c| "çğıİöşüÇĞÖŞÜ".contains(c)), "özel harf yok: {l}");
    }
    let f = arial();
    let img = render_lines(&f, &lines, SET_T_SIZE);
    let png = data_dir().join("ocr-seti/set-t.png");
    if !png.exists() {
        img.save(&png).unwrap();
    }
    let read = ocr.recognize_lines(&img).unwrap();
    let line_h = (SET_T_SIZE * 1.8) as f32;
    let mut by_line: Vec<Vec<&vision::TextLine>> = vec![Vec::new(); lines.len()];
    for r in &read {
        let cy = r.rect.y as f32 + r.rect.h as f32 / 2.0;
        // Satır i'nin taban çizgisi 20 + line_h*i + size; şerit [taban - size, taban + 0.8 size).
        let k = ((cy - 20.0 - SET_T_SIZE * 0.6) / line_h).round();
        if k >= 0.0 && (k as usize) < lines.len() {
            by_line[k as usize].push(r);
        }
    }
    let (mut correct, mut total, mut exact) = (0, 0, 0);
    let special = ['ç', 'ğ', 'ı', 'İ', 'ö', 'ş', 'ü', 'Ç', 'Ğ', 'I', 'Ö', 'Ş', 'Ü', 'i'];
    let mut want_sp = std::collections::BTreeMap::<char, (usize, usize)>::new();
    for (i, l) in lines.iter().enumerate() {
        let mut got = by_line[i].clone();
        got.sort_by_key(|r| r.rect.x);
        let got_text = got.iter().map(|r| r.text.as_str()).collect::<Vec<_>>().join(" ");
        let (e, a) = (words(l), words(&got_text));
        let c = lcs(&e, &a);
        correct += c;
        total += e.len();
        if e == a {
            exact += 1;
        }
        // Özel harf sayımı: beklenen sayı ve aynı harfin okunan satırdaki sayısı (en çok beklenen kadar).
        for ch in special {
            let n_e = l.chars().filter(|&x| x == ch).count();
            if n_e == 0 {
                continue;
            }
            let n_a = got_text.chars().filter(|&x| x == ch).count().min(n_e);
            let ent = want_sp.entry(ch).or_insert((0, 0));
            ent.0 += n_e;
            ent.1 += n_a;
        }
        println!("SET-T {:02}: {:?} | {:?} | {c}/{}", i + 1, l, got_text, e.len());
    }
    let pct = 100.0 * correct as f64 / total as f64;
    println!("SET-T SONUC dogru_kelime={correct}/{total} ({pct:.1}%) esik=85% gecti={} satir_birebir={exact}/20", pct >= 85.0);
    for (ch, (e, a)) in &want_sp {
        println!("SET-T HARF {ch}: beklenen {e}, okunan {a}");
    }
    assert!(total > 0 && !read.is_empty(), "karşılaştırılan kelime 0");
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("orkestra-vision-gercek-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn rect_of(v: &serde_json::Value) -> vision::Rect {
    serde_json::from_value(v.clone()).unwrap()
}

/// Uçtan uca gerçek hat: bul (PP-OCRv5) → sil (LaMa) → çiz (arial), `orkestra_media::handle` üzerinden.
#[test]
fn real_replace_end_to_end_keeps_the_input_and_reads_back_turkish() {
    let s = settings();
    let d = tmp("uc");
    let f = arial();
    let bg = [240u8, 230, 210];
    let ink = [20u8, 40, 120];
    let mut img = RgbaImage::from_pixel(720, 200, Rgba([bg[0], bg[1], bg[2], 255]));
    draw::draw_text(&mut img, &f.font, 36.0, ink, 40.0, 70.0, "Büyük INDIRIM başladı");
    draw::draw_text(&mut img, &f.font, 36.0, ink, 40.0, 150.0, "Kampanya sonu: Pazar");
    let input = d.join("afis.png");
    img.save(&input).unwrap();
    let before = orkestra_media::outpath::sha256_file(&input).unwrap();

    let t0 = std::time::Instant::now();
    let r = orkestra_media::handle(
        "image.text.replace",
        &serde_json::json!({"input": input.display().to_string(), "replacements": [{"from": "INDIRIM", "to": "İNDİRİM"}, {"from": "Pazar", "to": "Çarşamba"}]}),
        &s,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    println!("UC sonuc {r} ms={}", t0.elapsed().as_millis());
    assert_eq!(orkestra_media::outpath::sha256_file(&input).unwrap(), before, "girdi değişmemeli");
    let out = PathBuf::from(r["output"].as_str().unwrap());
    assert_eq!(out, d.join("afis.duzenlendi.png"));
    assert_eq!(orkestra_media::outpath::sha256_file(&out).unwrap(), r["sha256"].as_str().unwrap());
    let res = vision::load_image(&out).unwrap();
    let reps = r["replaced"].as_array().unwrap();
    assert_eq!(reps.len(), 2);
    let mut changed: Vec<vision::Rect> = Vec::new();
    for rep in reps {
        changed.push(rect_of(&rep["rect"]));
        changed.push(rect_of(&rep["drawn"]));
        // Ölçülen renk yazının rengine yakın.
        let c = draw::parse_color(rep["color"].as_str().unwrap()).unwrap();
        assert!((0..3).all(|k| c[k].abs_diff(ink[k]) <= 40), "ölçülen renk {c:?}");
    }
    // Değişen alanın dışı birebir aynı.
    let mut diff_out = 0;
    for (x, y, p) in res.enumerate_pixels() {
        if !changed.iter().any(|r| r.contains(x, y)) && p != img.get_pixel(x, y) {
            diff_out += 1;
        }
    }
    assert_eq!(diff_out, 0, "silinen/çizilen alan dışında değişen piksel");
    // Silinip çizilmeyen yer zemine döndü (LaMa doldurdu): ilk değişikliğin silme kutusunda, çizim kutusu dışında.
    let er = rect_of(&reps[0]["rect"]);
    let dr = rect_of(&reps[0]["drawn"]);
    let (mut n, mut far) = (0, 0);
    for y in er.y..er.bottom() {
        for x in er.x..er.right() {
            if dr.grow(2, 720, 200).contains(x, y) {
                continue;
            }
            n += 1;
            let p = res.get_pixel(x, y);
            if (0..3).any(|k| p[k].abs_diff(bg[k]) > 30) {
                far += 1;
            }
        }
    }
    println!("UC zemin: {far}/{n} piksel zeminden uzak");
    assert!(n > 0 && far * 50 <= n, "silinen yer zemine dönmedi: {far}/{n}");
    // Geri okuma: gerçek OCR yeni yazıyı Türkçe harfleriyle okumalı.
    let found = orkestra_media::handle("image.text.find", &serde_json::json!({"input": out.display().to_string()}), &s).unwrap();
    let texts: Vec<&str> = found["boxes"].as_array().unwrap().iter().map(|b| b["text"].as_str().unwrap()).collect();
    println!("UC geri okuma {texts:?}");
    // Çizim denetimi (OCR'dan bağımsız): her yeni yazı aynı yazı tipi, boyut, renk ve başlangıçla düz zemine
    // yeniden çizilir; başvurunun koyu mürekkep pikselleri (zeminden uzaklık > 100) sonuçta da yazı rengindedir.
    for rep in reps {
        let o = rep["origin"].as_array().unwrap();
        let (ox, oy) = (o[0].as_f64().unwrap() as f32, o[1].as_f64().unwrap() as f32);
        let c = draw::parse_color(rep["color"].as_str().unwrap()).unwrap();
        let mut refimg = RgbaImage::from_pixel(720, 200, Rgba([bg[0], bg[1], bg[2], 255]));
        let rr = draw::draw_text(&mut refimg, &f.font, rep["size"].as_f64().unwrap() as f32, c, ox, oy, rep["to"].as_str().unwrap()).unwrap();
        assert_eq!(rr, rect_of(&rep["drawn"]), "aynı çizim aynı kutuyu verir");
        let (mut core, mut bad) = (0, 0);
        for (x, y, p) in refimg.enumerate_pixels() {
            if (0..3).any(|k| p[k].abs_diff(bg[k]) > 100) {
                core += 1;
                let q = res.get_pixel(x, y);
                if (0..3).any(|k| q[k].abs_diff(p[k]) > 8) {
                    bad += 1;
                }
            }
        }
        println!("UC cizim {}: {bad}/{core} cekirdek piksel farkli", rep["to"]);
        assert!(core > 100 && bad == 0, "çizim başvuruyla aynı değil: {bad}/{core}");
    }
    // OCR geri okuma: ikinci satır birebir; birinci satırda model büyük harf İ'yi i okuyabiliyor (ölçüm kaydı),
    // bu yüzden birebir değilse katlanmış eşitlik aranır ve fark yazılır.
    assert!(texts.contains(&"Kampanya sonu: Çarşamba"), "{texts:?}");
    let first = texts.iter().find(|t| t.starts_with("Büyük")).expect("birinci satır okunmadı");
    if *first != "Büyük İNDİRİM başladı" {
        println!("UC NOT: birinci satır birebir okunmadı: {first:?}");
        let fold = |s: &str| s.chars().map(vision::text::fold_char).collect::<String>();
        assert_eq!(fold(first), fold("Büyük İNDİRİM başladı"), "katlanmış biçim de tutmuyor");
    }
    // contains süzgeci ve min_confidence.
    let only = orkestra_media::handle("image.text.find", &serde_json::json!({"input": out.display().to_string(), "contains": "indirim", "min_confidence": 0.5}), &s).unwrap();
    assert_eq!(only["boxes"].as_array().unwrap().len(), 1, "{only}");
    assert_eq!(only["model"], "pp-ocrv5-latin");
    assert_eq!((only["width"].as_u64(), only["height"].as_u64()), (Some(720), Some(200)));
    let _ = std::fs::remove_dir_all(&d);
}

/// Bulunamayan yazı: `text_not_found`, dosya yazılmaz.
#[test]
fn real_replace_of_absent_text_writes_nothing() {
    let s = settings();
    let d = tmp("yok");
    let f = arial();
    let img = render_lines(&f, &["Merhaba dünya"], 32.0);
    let input = d.join("a.png");
    img.save(&input).unwrap();
    let e = orkestra_media::handle("image.text.replace", &serde_json::json!({"input": input.display().to_string(), "replacements": [{"from": "Güle güle", "to": "x"}]}), &s).unwrap_err();
    assert_eq!(e.code, "text_not_found", "{e:?}");
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "yalnız girdi kalmalı");
    let _ = std::fs::remove_dir_all(&d);
}
