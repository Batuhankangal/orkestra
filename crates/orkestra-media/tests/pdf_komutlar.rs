//! `pdf.*` komutlarının veri odaklı sınamaları (AC-040). Girdi: `tests/data/*.pdf` (üretici
//! `tests/data/uret/uret.py`, elle yazılmış PDF'ler: Türkçe metinli, 12 sayfalı, tablolu, formlu, taranmış).
//! Her sınamada beklenen değer çağrıdan ÖNCE yazılıdır. Her yazan komutta: özgün dosyanın sha256'sı önce = sonra,
//! cevaptaki `sha256` sonuç dosyasının gerçek özeti. Her okuyan komutta: klasörün dosya listesi önce = sonra.
//! Bağımsız denetim (`py`): sonuç PDF'i pdfplumber/pdfminer ile açılır (Pdfium değil).

mod pdf_ortak;

use orkestra_media::outpath::sha256_file;
use orkestra_media::vision::{OcrEngine, Rect, TextBox};
use orkestra_media::{MediaError, Settings, handle};
use pdf_ortak::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn run(cmd: &str, params: Value, s: &Settings) -> Value {
    handle(cmd, &params, s).unwrap_or_else(|e| panic!("{cmd} hata verdi: {e:?}"))
}

fn run_err(cmd: &str, params: Value, s: &Settings) -> MediaError {
    match handle(cmd, &params, s) {
        Ok(v) => panic!("{cmd} hata vermeliydi, verdi: {v}"),
        Err(e) => e,
    }
}

fn p(path: &Path) -> String {
    path.display().to_string()
}

/// Okuyan komut: klasör önce = sonra.
fn read_cmd(dir: &Path, cmd: &str, params: Value, s: &Settings) -> Value {
    let before = listing(dir);
    let v = run(cmd, params, s);
    assert_eq!(listing(dir), before, "{cmd} klasöre bir şey yazdı ya da bir dosyayı değiştirdi");
    v
}

/// Yazan komut: özgün dosya(lar) önce = sonra, cevap özeti doğru.
fn write_cmd(cmd: &str, params: Value, s: &Settings) -> (Value, PathBuf) {
    let inputs = orkestra_media::inputs_of(&params);
    let before: Vec<String> = inputs.iter().map(|i| sha256_file(i).unwrap()).collect();
    let v = run(cmd, params, s);
    let after: Vec<String> = inputs.iter().map(|i| sha256_file(i).unwrap()).collect();
    assert_eq!(before, after, "{cmd}: özgün dosya değişti");
    let out = if cmd == "pdf.split" { PathBuf::from(v["output"].as_str().unwrap()) } else { check_written(&v) };
    (v, out)
}

fn page_texts(pdf: &Path, s: &Settings) -> Vec<String> {
    let v = run("pdf.text", json!({"input": p(pdf)}), s);
    v["pages"].as_array().unwrap().iter().map(|x| x["text"].as_str().unwrap().to_string()).collect()
}

fn page_count(pdf: &Path, s: &Settings) -> u64 {
    run("pdf.info", json!({"input": p(pdf)}), s)["pages"].as_u64().unwrap()
}

// ---------------------------------------------------------------------------------------------
// Okuyanlar
// ---------------------------------------------------------------------------------------------

#[test]
fn info_gives_pages_sizes_title_and_flags() {
    let d = work("info");
    let s = settings(&d);
    let multi = copy(&d, "cok-sayfa.pdf");
    let form = copy(&d, "form.pdf");
    let scan = copy(&d, "taranmis.pdf");
    // Beklenen: 12 sayfa, A4 595x842, başlık ve yazar Türkçe, şifresiz, form yok, metin var.
    let v = read_cmd(&d, "pdf.info", json!({"input": p(&multi)}), &s);
    assert_eq!(v["pages"], json!(12), "{v}");
    assert_eq!(v["page_sizes"].as_array().unwrap().len(), 12);
    assert_eq!(v["page_sizes"][0], json!({"width": 595.0, "height": 842.0}), "{v}");
    assert_eq!(v["title"], json!("Çok sayfalı sınama"));
    assert_eq!(v["author"], json!("Orkestra sınama"));
    assert_eq!((v["encrypted"].clone(), v["has_form"].clone(), v["has_text"].clone()), (json!(false), json!(false), json!(true)));
    assert_eq!(v["bytes"], json!(std::fs::metadata(&multi).unwrap().len()));
    // Formlu: has_form true. Taranmış: has_text false.
    assert_eq!(read_cmd(&d, "pdf.info", json!({"input": p(&form)}), &s)["has_form"], json!(true));
    let sc = read_cmd(&d, "pdf.info", json!({"input": p(&scan)}), &s);
    assert_eq!((sc["has_text"].clone(), sc["pages"].clone()), (json!(false), json!(1)), "{sc}");
}

#[test]
fn text_reads_turkish_letters_ranges_and_marks_a_scanned_page() {
    let d = work("text");
    let s = settings(&d);
    let tr = copy(&d, "turkce.pdf");
    let multi = copy(&d, "cok-sayfa.pdf");
    let scan = copy(&d, "taranmis.pdf");
    // Beklenen: ç ğ ı İ ö ş ü harfleri olduğu gibi.
    let v = read_cmd(&d, "pdf.text", json!({"input": p(&tr)}), &s);
    let t = v["pages"][0]["text"].as_str().unwrap();
    assert!(t.contains("Çağrı şığ ÜĞİ"), "{t}");
    assert!(t.contains("Işık ılık; öğün çörek şeker."), "{t}");
    assert!(t.contains("Güneşli İstanbul"), "{t}");
    assert_eq!(v["pages"][0]["no_text_layer"], json!(false));
    // Beklenen: "2-3,12" → 3 sayfa, sırasıyla 2, 3, 12.
    let v = read_cmd(&d, "pdf.text", json!({"input": p(&multi), "pages": "2-3,12"}), &s);
    let pages: Vec<u64> = v["pages"].as_array().unwrap().iter().map(|x| x["page"].as_u64().unwrap()).collect();
    assert_eq!(pages, vec![2, 3, 12]);
    assert!(v["pages"][0]["text"].as_str().unwrap().starts_with("Sayfa 2"), "{v}");
    assert!(v["pages"][2]["text"].as_str().unwrap().starts_with("Sayfa 12"), "{v}");
    // Beklenen: taranmış sayfa boş dönmez: no_text_layer true ve pdf.ocr önerisi.
    let v = read_cmd(&d, "pdf.text", json!({"input": p(&scan)}), &s);
    assert_eq!(v["pages"][0]["no_text_layer"], json!(true), "{v}");
    assert_eq!(v["suggest"], json!("pdf.ocr"));
    // Yanlış aralık: açık hata.
    assert_eq!(run_err("pdf.text", json!({"input": p(&multi), "pages": "11-13"}), &s).code, "bad_pages");
}

/// Taklit okuma motoru: görüntüdeki koyu piksellerin kutusunu bulur ve bilinen metni o kutuyla döndürür
/// (taranmış sınama sayfasında yazılı olan metin `SCAN_TEXT`, üretici `uret.py`).
struct Fake;
const SCAN_TEXT: &str = "Çağrı şığ ÜĞİ";

impl OcrEngine for Fake {
    fn recognize(&self, img: &image::RgbaImage) -> Result<Vec<TextBox>, MediaError> {
        let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
        for (x, y, px) in img.enumerate_pixels() {
            let l = (px[0] as u32 + px[1] as u32 + px[2] as u32) / 3;
            if l < 100 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
        if x0 == u32::MAX {
            return Ok(vec![]);
        }
        Ok(vec![TextBox { text: SCAN_TEXT.into(), rect: Rect { x: x0, y: y0, w: x1 - x0 + 1, h: y1 - y0 + 1 }, confidence: 0.99 }])
    }
}

fn handle_fake(cmd: &str, params: Value, s: &Settings) -> Result<Value, MediaError> {
    let prepared = orkestra_media::prepare_output(cmd, &params, s)?;
    orkestra_media::pdf::handle_with(cmd, &prepared, s, &Fake)
}

#[test]
fn text_with_ocr_auto_reads_the_scanned_page() {
    let d = work("text-ocr");
    let s = settings(&d);
    let scan = copy(&d, "taranmis.pdf");
    let before = listing(&d);
    // Beklenen: metin katmanı yok, okuma motoru "Çağrı şığ ÜĞİ" verir; ocr true.
    let v = handle_fake("pdf.text", json!({"input": p(&scan), "ocr": "auto"}), &s).unwrap();
    assert_eq!(listing(&d), before);
    assert_eq!(v["pages"][0]["text"], json!(SCAN_TEXT), "{v}");
    assert_eq!((v["pages"][0]["ocr"].clone(), v["pages"][0]["no_text_layer"].clone()), (json!(true), json!(true)));
    assert!(v.get("suggest").is_none(), "{v}");
    // Gerçek motor şimdilik yoksa sayfa boş ve hata kayıtlı döner, komut düşmez.
    let v = run("pdf.text", json!({"input": p(&scan), "ocr": "auto"}), &s);
    if v["pages"][0]["ocr"] == json!(false) {
        assert!(v["pages"][0]["ocr_error"]["code"].is_string(), "{v}");
        assert_eq!(v["suggest"], json!("pdf.ocr"));
    }
    assert_eq!(run_err("pdf.text", json!({"input": p(&scan), "ocr": "belki"}), &s).code, "bad_params");
}

#[test]
fn tables_gives_the_rows_and_cells() {
    let d = work("tables");
    let s = settings(&d);
    let t = copy(&d, "tablo.pdf");
    // Beklenen: 1 tablo, 4 satır x 3 hücre; başlık ve alt satır tabloya girmez.
    let want = json!([["Ürün", "Adet", "Fiyat"], ["Çay", "3", "45,00"], ["Şeker", "12", "8,50"], ["Kağıt", "100", "1,25"]]);
    let v = read_cmd(&d, "pdf.tables", json!({"input": p(&t)}), &s);
    assert_eq!(v["count"], json!(1), "{v}");
    assert_eq!(v["tables"][0]["rows"], want, "{v}");
    assert_eq!((v["tables"][0]["page"].clone(), v["tables"][0]["columns"].clone()), (json!(1), json!(3)));
    // Tablosuz sayfa: 0 tablo.
    let tr = copy(&d, "turkce.pdf");
    assert_eq!(read_cmd(&d, "pdf.tables", json!({"input": p(&tr)}), &s)["count"], json!(0));
}

#[test]
fn render_size_is_page_size_times_dpi() {
    let d = work("render");
    let s = settings(&d);
    let tr = copy(&d, "turkce.pdf");
    let multi = copy(&d, "cok-sayfa.pdf");
    let before = listing(&d);
    // Beklenen: 612x792 pt, 150 dpi → 1275x1650 piksel PNG.
    let v = run("pdf.render", json!({"input": p(&tr), "page": 1, "dpi": 150}), &s);
    let img = &v["image"];
    assert_eq!((img["width"].clone(), img["height"].clone(), img["mime"].clone()), (json!(1275), json!(1650), json!("image/png")), "{v}");
    let path = PathBuf::from(img["path"].as_str().unwrap());
    assert!(path.starts_with(d.join("goruntuler")), "{}", path.display());
    assert_eq!(img["bytes"], json!(std::fs::metadata(&path).unwrap().len()));
    let decoded = image::open(&path).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (1275, 1650));
    // Sayfada yazı var: görüntü yalnız beyaz değil.
    assert!(decoded.to_luma8().pixels().any(|p| p[0] < 100), "görüntüde koyu piksel yok");
    // Beklenen: A4 595x842 pt, 72 dpi → 595x842; jpeg.
    let v = run("pdf.render", json!({"input": p(&multi), "page": 12, "dpi": 72, "format": "jpeg"}), &s);
    assert_eq!((v["image"]["width"].clone(), v["image"]["height"].clone(), v["image"]["mime"].clone()), (json!(595), json!(842), json!("image/jpeg")), "{v}");
    // PDF'lerin klasörü değişmedi (görüntüler alt klasörde).
    let mut now = listing(&d);
    now.retain(|(n, _)| n != "goruntuler");
    assert_eq!(now, before);
    assert_eq!(run_err("pdf.render", json!({"input": p(&multi), "page": 13}), &s).code, "bad_pages");
    assert_eq!(run_err("pdf.render", json!({"input": p(&multi), "dpi": 700}), &s).code, "bad_params");
}

/// Bağımsız base64 çözücü (ürünün kodlayıcısını sınamak için ayrı yazıldı).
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
    let b = s.as_bytes();
    assert_eq!(b.len() % 4, 0, "base64 uzunluğu 4'ün katı değil");
    let mut out = Vec::new();
    for q in b.chunks(4) {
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

/// `data_url` → (genişlik, yükseklik) PNG imzası ve IHDR'den; görüntü ayrıca `image` ile çözülür.
fn png_of(url: &str) -> (u32, u32) {
    let b64 = url.strip_prefix("data:image/png;base64,").unwrap_or_else(|| panic!("PNG veri adresi değil: {}", &url[..url.len().min(40)]));
    let bytes = unb64(b64);
    assert_eq!(&bytes[..8], &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A], "PNG imzası yok");
    assert_eq!(&bytes[12..16], b"IHDR");
    let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).expect("PNG çözülemedi");
    assert_eq!((img.width(), img.height()), (w, h));
    (w, h)
}

#[test]
fn render_inline_gives_png_previews_per_page_and_skips_a_too_big_one() {
    let d = work("render-inline");
    let s = settings(&d);
    let tr = copy(&d, "turkce.pdf");
    let multi = copy(&d, "cok-sayfa.pdf");
    let (tr_sha, multi_sha) = (sha256_file(&tr).unwrap(), sha256_file(&multi).unwrap());
    // Beklenen (koşudan önce): inline yokken anahtarlar bugünkü beş anahtar; data_url, inline_skipped, pages yok.
    let plain = run("pdf.render", json!({"input": p(&tr), "page": 1}), &s);
    let mut keys: Vec<&str> = plain.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, ["dpi", "image", "page", "page_size", "sha256"], "{plain}");
    // Beklenen: 150 dpi dosya 1275x1650; önizleme uzun kenar 512 → 396x512 PNG; dosya yine yazılır.
    let v = run("pdf.render", json!({"input": p(&tr), "page": 1, "inline": true, "inline_max_edge": 512}), &s);
    assert_eq!((v["image"]["width"].clone(), v["image"]["height"].clone()), (json!(1275), json!(1650)));
    assert!(PathBuf::from(v["image"]["path"].as_str().unwrap()).is_file());
    assert_eq!(png_of(v["data_url"].as_str().expect("data_url yok")), (396, 512));
    assert!(v.get("inline_skipped").is_none());
    // Beklenen: jpeg biçiminde de önizleme PNG; varsayılan kenar 512.
    let j = run("pdf.render", json!({"input": p(&tr), "format": "jpeg", "inline": true}), &s);
    assert_eq!(j["image"]["mime"], json!("image/jpeg"));
    assert_eq!(png_of(j["data_url"].as_str().unwrap()), (396, 512));
    // Beklenen: 12 sayfa, dpi 36 → dosya 298x421, önizleme 160 kenar → 113x160; sayfa numaraları 1..12.
    let many = run("pdf.render", json!({"input": p(&multi), "pages": "1-12", "dpi": 36, "inline": true, "inline_max_edge": 160}), &s);
    let list = many["pages"].as_array().expect("pages yok");
    assert_eq!(list.len(), 12);
    for (i, it) in list.iter().enumerate() {
        assert_eq!(it["page"], json!(i + 1));
        assert_eq!((it["image"]["width"].clone(), it["image"]["height"].clone()), (json!(298), json!(421)));
        assert_eq!(png_of(it["data_url"].as_str().unwrap()), (113, 160), "sayfa {}", i + 1);
    }
    // inline yokken pages öğelerinde de data_url yok.
    let bare = run("pdf.render", json!({"input": p(&multi), "pages": "2,4", "dpi": 36}), &s);
    assert_eq!(bare["pages"].as_array().unwrap().iter().map(|x| x["page"].as_u64().unwrap()).collect::<Vec<_>>(), [2, 4]);
    assert!(bare["pages"].as_array().unwrap().iter().all(|x| x.get("data_url").is_none() && x.get("inline_skipped").is_none()));
    // Sınır: tavanı aşan sayfa. Beklenen: sıkışmayan gürültü görseli tüm sayfaya → 1600 kenarlı PNG > 2 MB → too_big.
    let noise_png = d.join("gurultu.png");
    let mut seed: u32 = 0x1234_5678;
    let noise = image::RgbImage::from_fn(1600, 1600, |_, _| {
        let mut c = [0u8; 3];
        for x in &mut c {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *x = seed as u8;
        }
        image::Rgb(c)
    });
    noise.save(&noise_png).unwrap();
    let (added, noisy) = write_cmd("pdf.add_image", json!({"input": p(&tr), "image": p(&noise_png), "x": 0, "y": 0, "width": 612, "height": 792}), &s);
    assert!(added["sha256"].is_string());
    let big = run("pdf.render", json!({"input": p(&noisy), "inline": true, "inline_max_edge": 1600}), &s);
    assert_eq!(big["inline_skipped"], json!("too_big"), "{}", big.to_string().chars().take(300).collect::<String>());
    assert!(big.get("data_url").is_none());
    assert!(PathBuf::from(big["image"]["path"].as_str().unwrap()).is_file(), "tavan aşılınca da dosya yazılır");
    // Hatalar: page + pages birlikte, kenar sınır dışı.
    assert_eq!(run_err("pdf.render", json!({"input": p(&multi), "page": 1, "pages": "1-2"}), &s).code, "bad_params");
    assert_eq!(run_err("pdf.render", json!({"input": p(&multi), "inline": true, "inline_max_edge": 1601}), &s).code, "bad_params");
    assert_eq!(run_err("pdf.render", json!({"input": p(&multi), "pages": "13"}), &s).code, "bad_pages");
    // Özgün dosyalar değişmedi.
    assert_eq!((sha256_file(&tr).unwrap(), sha256_file(&multi).unwrap()), (tr_sha, multi_sha));
}

// ---------------------------------------------------------------------------------------------
// Yazanlar
// ---------------------------------------------------------------------------------------------

#[test]
fn merge_puts_the_pages_one_after_the_other() {
    let d = work("merge");
    let s = settings(&d);
    let multi = copy(&d, "cok-sayfa.pdf");
    let tr = copy(&d, "turkce.pdf");
    // Beklenen: 12 + 1 = 13 sayfa; 13. sayfa Türkçe metin; sonuç ilk dosyanın yanında kalıp adıyla.
    let (v, out) = write_cmd("pdf.merge", json!({"inputs": [p(&multi), p(&tr)]}), &s);
    assert_eq!(out, d.join("cok-sayfa.duzenlendi.pdf"));
    assert_eq!(v["pages"], json!(13), "{v}");
    assert_eq!(page_count(&out, &s), 13);
    let ind = py("pages", &out);
    assert_eq!(ind["pages"], json!(13), "pdfplumber: {ind}");
    assert!(ind["texts"][12].as_str().unwrap().contains("Çağrı şığ ÜĞİ"), "pdfplumber: {ind}");
    assert!(ind["texts"][0].as_str().unwrap().starts_with("Sayfa 1"), "pdfplumber: {ind}");
    assert_eq!(run_err("pdf.merge", json!({"inputs": [p(&multi)]}), &s).code, "bad_params");
}

#[test]
fn split_writes_one_file_per_range_into_a_new_folder() {
    let d = work("split");
    let s = settings(&d);
    let multi = copy(&d, "cok-sayfa.pdf");
    // Beklenen: ["1-3","4-12"] → 2 dosya, 3 ve 9 sayfa; ikincinin ilk sayfası "Sayfa 4".
    let (v, folder) = write_cmd("pdf.split", json!({"input": p(&multi), "ranges": ["1-3", "4-12"]}), &s);
    assert_eq!(folder, d.join("cok-sayfa.duzenlendi"));
    assert!(folder.is_dir());
    let files = v["files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{v}");
    let counts: Vec<u64> = files.iter().map(|f| page_count(Path::new(f["path"].as_str().unwrap()), &s)).collect();
    assert_eq!(counts, vec![3, 9]);
    for f in files {
        assert_eq!(f["sha256"].as_str().unwrap(), sha256_file(Path::new(f["path"].as_str().unwrap())).unwrap());
    }
    assert!(page_texts(Path::new(files[1]["path"].as_str().unwrap()), &s)[0].starts_with("Sayfa 4"));
    // Beklenen: aralık yoksa her sayfa ayrı: 12 dosya, her biri 1 sayfa; klasör adı -2.
    let (v, folder2) = write_cmd("pdf.split", json!({"input": p(&multi)}), &s);
    assert_eq!(folder2, d.join("cok-sayfa.duzenlendi-2"));
    assert_eq!(v["count"], json!(12));
    assert_eq!(std::fs::read_dir(&folder2).unwrap().count(), 12);
    // Yanlış aralıkta hiçbir klasör açılmaz.
    let e = run_err("pdf.split", json!({"input": p(&multi), "ranges": ["1-3", "10-14"]}), &s);
    assert_eq!(e.code, "bad_pages");
    assert!(!d.join("cok-sayfa.duzenlendi-3").exists());
}

#[test]
fn delete_two_of_twelve_pages_leaves_ten() {
    let d = work("delete");
    let s = settings(&d);
    let multi = copy(&d, "cok-sayfa.pdf");
    // Beklenen: 2. ve 5. sayfa silinince 10 sayfa; yeni 2. sayfa "Sayfa 3", yeni 4. sayfa "Sayfa 6".
    let (v, out) = write_cmd("pdf.pages.delete", json!({"input": p(&multi), "pages": "2,5"}), &s);
    assert_eq!(v["pages"], json!(10), "{v}");
    let texts = page_texts(&out, &s);
    assert_eq!(texts.len(), 10);
    assert!(texts[1].starts_with("Sayfa 3") && texts[3].starts_with("Sayfa 6"), "{texts:?}");
    let ind = py("pages", &out);
    assert_eq!(ind["pages"], json!(10), "pdfplumber: {ind}");
    assert!(ind["texts"][1].as_str().unwrap().starts_with("Sayfa 3"), "pdfplumber: {ind}");
    // Girdiyle aynı yol ve bütün sayfaları silme reddedilir.
    assert_eq!(run_err("pdf.pages.delete", json!({"input": p(&multi), "pages": "1", "output": p(&multi)}), &s).code, "would_overwrite_input");
    assert_eq!(run_err("pdf.pages.delete", json!({"input": p(&multi), "pages": "1-12"}), &s).code, "no_pages_left");
    assert_eq!(page_count(&multi, &s), 12);
}

#[test]
fn rotate_adds_degrees_to_the_given_pages() {
    let d = work("rotate");
    let s = settings(&d);
    let multi = copy(&d, "cok-sayfa.pdf");
    // Beklenen: 1 ve 3. sayfa 90; öbürleri 0.
    let (v, out) = write_cmd("pdf.pages.rotate", json!({"input": p(&multi), "pages": "1,3", "degrees": 90}), &s);
    assert_eq!(v["rotated"], json!([{"page": 1, "rotation": 90}, {"page": 3, "rotation": 90}]), "{v}");
    let ind = py("pages", &out);
    let mut want = vec![0u64; 12];
    want[0] = 90;
    want[2] = 90;
    assert_eq!(ind["rotations"], json!(want), "pdfplumber: {ind}");
    // Beklenen: döndürülmüş dosyada 1. sayfa +270 → 0 (360).
    let (v, out2) = write_cmd("pdf.pages.rotate", json!({"input": p(&out), "pages": "1", "degrees": 270}), &s);
    assert_eq!(v["rotated"], json!([{"page": 1, "rotation": 0}]));
    assert_eq!(py("pages", &out2)["rotations"][0], json!(0));
    assert_eq!(run_err("pdf.pages.rotate", json!({"input": p(&multi), "degrees": 45}), &s).code, "bad_params");
}

#[test]
fn reorder_moves_the_last_page_to_the_front() {
    let d = work("reorder");
    let s = settings(&d);
    let multi = copy(&d, "cok-sayfa.pdf");
    // Beklenen: [12,1..11] → ilk sayfa "Sayfa 12", ikinci "Sayfa 1", 12 sayfa.
    let mut order = vec![12u32];
    order.extend(1..=11);
    let (v, out) = write_cmd("pdf.pages.reorder", json!({"input": p(&multi), "order": order}), &s);
    assert_eq!(v["pages"], json!(12));
    let texts = page_texts(&out, &s);
    assert!(texts[0].starts_with("Sayfa 12") && texts[1].starts_with("Sayfa 1\n"), "{texts:?}");
    let ind = py("pages", &out);
    assert!(ind["texts"][0].as_str().unwrap().starts_with("Sayfa 12"), "pdfplumber: {ind}");
    assert_eq!(ind["pages"], json!(12));
    // Eksik ya da tekrarlı sıra reddedilir.
    assert_eq!(run_err("pdf.pages.reorder", json!({"input": p(&multi), "order": [1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]}), &s).code, "bad_order");
    assert_eq!(run_err("pdf.pages.reorder", json!({"input": p(&multi), "order": [2, 1]}), &s).code, "bad_order");
}

#[test]
fn add_text_writes_turkish_letters_with_an_embedded_font() {
    let d = work("add-text");
    let s = settings(&d);
    let multi = copy(&d, "cok-sayfa.pdf");
    // Beklenen: 1. sayfada "Çağrı şığ ÜĞİ" okunur (Pdfium ve pdfplumber); öbür sayfalar aynı.
    let (v, out) = write_cmd("pdf.add_text", json!({"input": p(&multi), "text": "Çağrı şığ ÜĞİ", "page": 1, "x": 72, "y": 500, "size": 14, "color": "#203040"}), &s);
    assert_eq!(v["page"], json!(1));
    assert!(v["font"].as_str().unwrap().to_lowercase().contains("fonts"), "{v}");
    let texts = page_texts(&out, &s);
    assert!(texts[0].contains("Çağrı şığ ÜĞİ"), "{texts:?}");
    assert!(!texts[1].contains("Çağrı"));
    let ind = py("pages", &out);
    assert!(ind["texts"][0].as_str().unwrap().contains("Çağrı şığ ÜĞİ"), "pdfplumber: {ind}");
    // Yazı tipi gömülü: sonuçta FontFile2 var.
    let bytes = std::fs::read(&out).unwrap();
    assert!(bytes.windows(9).any(|w| w == b"FontFile2"), "yazı tipi gömülmemiş");
    // Glifi olmayan harf: glyph_missing ve dosya yazılmaz.
    let n = listing(&d).len();
    let e = run_err("pdf.add_text", json!({"input": p(&multi), "text": "Çağrı 日本", "font": "C:/Windows/Fonts/arial.ttf"}), &s);
    assert_eq!(e.code, "glyph_missing", "{e:?}");
    assert!(e.message.contains("U+65E5"), "{e:?}");
    assert_eq!(listing(&d).len(), n, "glyph_missing'de dosya yazıldı");
}

#[test]
fn add_image_places_the_image_at_the_given_rect() {
    let d = work("add-image");
    let s = settings(&d);
    let tr = copy(&d, "turkce.pdf");
    let png = d.join("logo.png");
    image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 20, 20, 255])).save(&png).unwrap();
    // Beklenen: x=100, y=100, genişlik 120 → yükseklik 60 (oran 2:1); pdfplumber 1 görsel görür.
    let (v, out) = write_cmd("pdf.add_image", json!({"input": p(&tr), "image": p(&png), "x": 100, "y": 100, "width": 120}), &s);
    assert_eq!(v["rect"], json!({"x": 100.0, "y": 100.0, "width": 120.0, "height": 60.0}), "{v}");
    let ind = py("images", &out);
    let ims = ind["images"].as_array().unwrap();
    assert_eq!(ims.len(), 1, "pdfplumber: {ind}");
    let near = |a: &Value, b: f64| (a.as_f64().unwrap() - b).abs() < 0.5;
    assert!(near(&ims[0]["x0"], 100.0) && near(&ims[0]["y0"], 100.0) && near(&ims[0]["width"], 120.0) && near(&ims[0]["height"], 60.0), "pdfplumber: {ind}");
    // Sayfa görüntüsünde o yer kırmızı: 72 dpi'da (160, 792-130) civarı.
    let r = run("pdf.render", json!({"input": p(&out), "dpi": 72}), &s);
    let img = image::open(r["image"]["path"].as_str().unwrap()).unwrap().to_rgb8();
    let px = img.get_pixel(160, 792 - 130);
    assert!(px[0] > 150 && px[1] < 80, "{px:?}");
    assert_eq!(run_err("pdf.add_image", json!({"input": p(&tr), "image": p(&d.join("yok.png"))}), &s).code, "input_missing");
}

#[test]
fn form_fields_lists_names_kinds_and_values() {
    let d = work("form-fields");
    let s = settings(&d);
    let f = copy(&d, "form.pdf");
    // Beklenen: 3 alan: ad (metin, boş), sehir (metin, "Ankara"), onay (onay kutusu, false, durum "Yes"); hepsi 1. sayfada.
    let v = read_cmd(&d, "pdf.form.fields", json!({"input": p(&f)}), &s);
    assert_eq!(v["count"], json!(3), "{v}");
    let by = |n: &str| v["fields"].as_array().unwrap().iter().find(|x| x["name"] == json!(n)).cloned().unwrap_or_else(|| panic!("{n} yok: {v}"));
    assert_eq!((by("ad")["kind"].clone(), by("ad")["value"].clone(), by("ad")["page"].clone()), (json!("text"), json!(""), json!(1)));
    assert_eq!(by("sehir")["value"], json!("Ankara"));
    assert_eq!((by("onay")["kind"].clone(), by("onay")["value"].clone(), by("onay")["states"].clone()), (json!("checkbox"), json!(false), json!(["Yes"])));
    // Formsuz PDF: 0 alan.
    let tr = copy(&d, "turkce.pdf");
    assert_eq!(read_cmd(&d, "pdf.form.fields", json!({"input": p(&tr)}), &s)["count"], json!(0));
}

#[test]
fn form_fill_sets_text_and_check_box_and_refuses_unknown_names() {
    let d = work("form-fill");
    let s = settings(&d);
    let f = copy(&d, "form.pdf");
    // Beklenen: ad "Ayşe Yılmaz", onay true; sehir değişmez ("Ankara").
    let (v, out) = write_cmd("pdf.form.fill", json!({"input": p(&f), "values": {"ad": "Ayşe Yılmaz", "onay": true}}), &s);
    let mut filled: Vec<String> = v["filled"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    filled.sort();
    assert_eq!(filled, vec!["ad", "onay"]);
    let after = run("pdf.form.fields", json!({"input": p(&out)}), &s);
    let val = |n: &str| after["fields"].as_array().unwrap().iter().find(|x| x["name"] == json!(n)).unwrap()["value"].clone();
    assert_eq!((val("ad"), val("sehir"), val("onay")), (json!("Ayşe Yılmaz"), json!("Ankara"), json!(true)), "{after}");
    let ind = py("fields", &out);
    assert_eq!(ind["fields"], json!({"ad": "Ayşe Yılmaz", "sehir": "Ankara", "onay": "/Yes"}), "pdfminer: {ind}");
    // Bilinmeyen alan: unknown_field, dosya yazılmaz.
    let n = listing(&d).len();
    let e = run_err("pdf.form.fill", json!({"input": p(&f), "values": {"soyad": "x"}}), &s);
    assert_eq!(e.code, "unknown_field");
    assert!(e.message.contains("soyad") && e.message.contains("sehir"), "{e:?}");
    assert_eq!(run_err("pdf.form.fill", json!({"input": p(&f), "values": {"onay": [1]}}), &s).code, "bad_value");
    assert_eq!(listing(&d).len(), n);
}

#[test]
fn ocr_adds_an_invisible_searchable_text_layer() {
    let d = work("ocr");
    let s = settings(&d);
    let scan = copy(&d, "taranmis.pdf");
    let before = sha256_file(&scan).unwrap();
    // Beklenen: sonuçta pdf.text 1. sayfada "Çağrı şığ ÜĞİ" bulur (önce metin yoktu); metin görünmez (3 Tr).
    let v = handle_fake("pdf.ocr", json!({"input": p(&scan)}), &s).unwrap();
    assert_eq!(sha256_file(&scan).unwrap(), before, "özgün dosya değişti");
    let out = check_written(&v);
    assert_eq!(v["pages"][0]["text"], json!(SCAN_TEXT), "{v}");
    assert_eq!(v["pages"][0]["boxes"].as_array().unwrap().len(), 1);
    let t = run("pdf.text", json!({"input": p(&out)}), &s);
    assert_eq!(t["pages"][0]["no_text_layer"], json!(false), "{t}");
    assert!(t["pages"][0]["text"].as_str().unwrap().contains("Çağrı şığ ÜĞİ"), "{t}");
    let ind = py("pages", &out);
    assert!(ind["texts"][0].as_str().unwrap().contains("Çağrı"), "pdfplumber: {ind}");
    // Metin katmanı görünmez: lopdf ile sayfa içeriğinde "3 Tr".
    let doc = lopdf::Document::load(&out).unwrap();
    let pid = *doc.get_pages().get(&1).unwrap();
    let content = doc.get_page_content(pid);
    assert!(content.windows(4).any(|w| w == b"3 Tr"), "görünmez metin kipi yok");
    // Görünüm aynı kalır: OCR'lı sayfanın görüntüsü özgününkiyle aynı (görünmez metin çizilmez).
    let a = run("pdf.render", json!({"input": p(&scan), "dpi": 50}), &s);
    let b = run("pdf.render", json!({"input": p(&out), "dpi": 50}), &s);
    let ia = image::open(a["image"]["path"].as_str().unwrap()).unwrap().to_luma8();
    let ib = image::open(b["image"]["path"].as_str().unwrap()).unwrap().to_luma8();
    assert_eq!(ia.as_raw(), ib.as_raw(), "görünmez katman görüntüyü değiştirdi");
    // Metni olan sayfa yeniden okunmaz.
    let v2 = handle_fake("pdf.ocr", json!({"input": p(&out)}), &s).unwrap();
    assert_eq!(v2["skipped"], json!([{"page": 1, "reason": "has_text_layer"}]), "{v2}");
}

/// Gerçek okuma motoruyla (vision işinin `ocr_image`'i, PP-OCRv5 latin ONNX) taranmış sayfa. Modeller vision
/// sınamasının kurduğu yerden okunur (`%TEMP%/orkestra-test-media/models/pp-ocrv5-latin`, tests/vision_gercek.rs);
/// ONNX Runtime `ORKESTRA_ONNXRUNTIME` ya da `C:/Windows/System32/onnxruntime.dll`.
#[test]
#[ignore = "gerçek OCR: vision işinin OCR modeli ve ONNX Runtime gerekir (bu sınamanın kurulumu indirmez; tests/vision_gercek.rs kurar) ve vision kodu bugün aynı anda yazılıyor; `cargo test -p orkestra-media --test pdf_komutlar -- --ignored` ile koşar"]
fn ocr_with_the_real_engine_finds_a_turkish_word() {
    let d = work("ocr-gercek");
    let mut s = settings(&d);
    let models = cache_root().join("models");
    assert!(models.join("pp-ocrv5-latin").join("PP-OCRv5_mobile_det_infer.onnx").is_file(), "OCR modeli yok: {} (önce tests/vision_gercek.rs)", models.display());
    s.models_dir = models.display().to_string();
    s.onnxruntime_path = std::env::var("ORKESTRA_ONNXRUNTIME").unwrap_or_else(|_| "C:/Windows/System32/onnxruntime.dll".into());
    let scan = copy(&d, "taranmis.pdf");
    // Beklenen: OCR'lı sonuçta pdf.text "Çağrı" sözcüğünü bulur.
    let v = run("pdf.ocr", json!({"input": p(&scan)}), &s);
    let out = check_written(&v);
    let t = run("pdf.text", json!({"input": p(&out)}), &s);
    assert!(t["pages"][0]["text"].as_str().unwrap().contains("Çağrı"), "okunan: {v} / metin: {t}");
}

#[test]
fn every_writer_gives_output_and_the_real_sha256() {
    let d = work("sha");
    let s = settings(&d);
    let multi = copy(&d, "cok-sayfa.pdf");
    let tr = copy(&d, "turkce.pdf");
    let f = copy(&d, "form.pdf");
    let png = d.join("k.png");
    image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 255])).save(&png).unwrap();
    let calls = [
        ("pdf.merge", json!({"inputs": [p(&multi), p(&tr)]})),
        ("pdf.pages.delete", json!({"input": p(&multi), "pages": "1"})),
        ("pdf.pages.rotate", json!({"input": p(&multi), "degrees": 180})),
        ("pdf.pages.reorder", json!({"input": p(&tr), "order": [1]})),
        ("pdf.add_text", json!({"input": p(&tr), "text": "ş"})),
        ("pdf.add_image", json!({"input": p(&tr), "image": p(&png)})),
        ("pdf.form.fill", json!({"input": p(&f), "values": {"sehir": "İzmir"}})),
    ];
    let mut outs = Vec::new();
    for (cmd, params) in calls {
        let (_, out) = write_cmd(cmd, params, &s);
        assert_ne!(sha256_file(&out).unwrap(), sha256_file(&tr).unwrap());
        outs.push(out);
    }
    outs.sort();
    outs.dedup();
    assert_eq!(outs.len(), 7, "her sonuç ayrı dosya: {outs:?}");
}

#[test]
fn add_text_twice_keeps_the_first_text_readable() {
    let d = work("add-text-2");
    let s = settings(&d);
    let tr = copy(&d, "turkce.pdf");
    // Beklenen: aynı yazı tipiyle iki kez yazınca iki metin de okunur (ikinci düzeltme ilkini bozmaz).
    let (_, a) = write_cmd("pdf.add_text", json!({"input": p(&tr), "text": "Birinci satır: Iğdır", "y": 300}), &s);
    let (_, b) = write_cmd("pdf.add_text", json!({"input": p(&a), "text": "İkinci şöyle: Ölçü", "y": 200}), &s);
    let t = &page_texts(&b, &s)[0];
    assert!(t.contains("Birinci satır: Iğdır") && t.contains("İkinci şöyle: Ölçü") && t.contains("Çağrı şığ ÜĞİ"), "{t:?}");
    let ind = py("pages", &b);
    let it = ind["texts"][0].as_str().unwrap();
    assert!(it.contains("Birinci satır: Iğdır") && it.contains("İkinci şöyle: Ölçü"), "pdfplumber: {it:?}");
}

/// Programın kendisi (satır satır JSON): kitaplık yokken `pdfium_missing` ve tek adım; aynı süreçte doğru
/// klasörle sonraki istek çalışır (başarısız bağlama önbelleğe alınmaz).
#[test]
fn the_program_says_pdfium_missing_then_works_with_the_library() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    let d = work("program");
    let multi = copy(&d, "cok-sayfa.pdf");
    let lib = pdfium_dir().clone();
    let mut child = Command::new(env!("CARGO_BIN_EXE_orkestra-media")).env_remove("ORKESTRA_PDFIUM").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(next()["event"], json!("media.ready"));
    let stdin = child.stdin.as_mut().unwrap();
    let req = |id: u64, dir: &Path| json!({"id": id, "cmd": "pdf.info", "params": {"input": p(&multi)}, "settings": {"pdfium_dir": p(dir), "idle_seconds": 0}});
    writeln!(stdin, "{}", req(1, &d.join("yok"))).unwrap();
    stdin.flush().unwrap();
    let r = next();
    assert_eq!((r["ok"].clone(), r["error"]["code"].clone()), (json!(false), json!("pdfium_missing")), "{r}");
    assert!(r["error"]["message"].as_str().unwrap().contains("image.models.pull {\"model\": \"pdfium-win-x64\"}"), "{r}");
    writeln!(stdin, "{}", req(2, &lib)).unwrap();
    stdin.flush().unwrap();
    let r = next();
    assert_eq!((r["id"].clone(), r["ok"].clone(), r["result"]["pages"].clone()), (json!(2), json!(true), json!(12)), "{r}");
    writeln!(stdin, "{}", json!({"id": 3, "cmd": "shutdown"})).unwrap();
    stdin.flush().unwrap();
    let _ = next();
    let _ = child.wait();
}
