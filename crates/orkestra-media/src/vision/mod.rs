//! Görseldeki yazı (MIMARI §16.2): yazıyı bul (OCR, ONNX `ort` ile), sil (LaMa ONNX; 512 sabit girdi, karo karo),
//! yazı tipiyle çiz (`ab_glyph`, `ttf-parser`; ç, ğ, ı, İ, ö, ş, ü kesin). Komutlar `image.text.find`,
//! `image.text.replace`; `pdf.ocr`'nin okuma kısmı `ocr_image` ile buradadır.
//!
//! Sözleşme (`registry/commands/image.toml`):
//! - `image.text.find {input, min_confidence?}` → `{boxes:[{text, rect{x,y,w,h}, confidence}], width, height, model}`.
//!   Defter dışı isteğe bağlı `contains` süzgeci de okunur (görev metni istedi; defterde yok, Han kararı).
//! - `image.text.replace {input, replacements:[{from,to}], font?, size?, color?, output}` →
//!   `{output, sha256, replaced:[{from, to, found, rect, drawn, size, color}], font, width, height}`.
//!   Defter dışı `method` okunur: `"algorithmic"` (varsayılan) ya da `"model"` (açık hata `use_image_edit`).
//! - Girdi dosyası yazılmaz: `lib.rs` `prepare_output` `output`'u doldurur; işleyici ayrıca kendisi de denetler
//!   (`output` girdinin kendisi olamaz, var olan dosyanın üstüne yazılmaz: dosya `create_new` ile açılır).
//! - Bir `from` hiçbir yerde bulunamazsa `text_not_found` ve dosya yazılmaz; yazı tipi bir harfi taşımıyorsa
//!   `glyph_missing` ve dosya yazılmaz (denetim silmeden önce yapılır).

pub mod draw;
pub mod lama;
pub mod ocr;
pub mod runtime;
pub mod text;

use crate::error::MediaError;
use crate::outpath;
use crate::protocol::Settings;
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use draw::{LoadedFont, choose_font};
pub use lama::LamaInpainter;
pub use ocr::PaddleOnnxOcr;
pub use text::{tr_lower, tr_upper};

/// Bu modülün komutları (lib.rs tablosu bunu kullanır).
pub const COMMANDS: &[&str] = &["image.preview", "image.text.find", "image.text.replace"];

/// Görüntü pikseli cinsinden dikdörtgen (sol üst köşe ve boyut).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub fn right(&self) -> u32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> u32 {
        self.y + self.h
    }
    pub fn contains(&self, x: u32, y: u32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    /// Her yönde `d` piksel genişletir, `w`×`h` görüntüye kırpar.
    pub fn grow(&self, d: u32, w: u32, h: u32) -> Rect {
        let x0 = self.x.saturating_sub(d);
        let y0 = self.y.saturating_sub(d);
        let x1 = (self.right() + d).min(w);
        let y1 = (self.bottom() + d).min(h);
        Rect { x: x0, y: y0, w: x1.saturating_sub(x0), h: y1.saturating_sub(y0) }
    }
}

/// Bulunan bir yazı: metin, kutu ve güven (0..1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextBox {
    pub text: String,
    pub rect: Rect,
    pub confidence: f32,
}

/// Bir yazı satırı ve karakterlerinin satır kutusu içindeki x aralıkları (kutu soluna göre). `chars` boşsa ya da
/// metinle aynı uzunlukta değilse karakter yerleri orantıyla tahmin edilir.
#[derive(Clone, Debug, PartialEq)]
pub struct TextLine {
    pub text: String,
    pub rect: Rect,
    pub confidence: f32,
    pub chars: Vec<(char, u32, u32)>,
}

impl TextLine {
    pub fn into_box(self) -> TextBox {
        TextBox { text: self.text, rect: self.rect, confidence: self.confidence }
    }

    /// `[start, end)` karakter aralığının satır içindeki x aralığı (görüntü pikseli). Komşu karakterlerin
    /// merkezleri arasındaki orta nokta sınırdır; satır başı ve sonu kutunun kenarıdır.
    pub fn span_x(&self, start: usize, end: usize) -> (u32, u32) {
        let n = self.text.chars().count();
        let r = self.rect;
        if n == 0 || start >= end {
            return (r.x, r.right());
        }
        if self.chars.len() != n {
            let a = r.x + (r.w as u64 * start as u64 / n as u64) as u32;
            let b = r.x + (r.w as u64 * end as u64 / n as u64) as u32;
            return (a, b.max(a + 1));
        }
        let center = |k: usize| (self.chars[k].1 + self.chars[k].2) as f32 / 2.0;
        let a = if start == 0 { 0.0 } else { (center(start - 1) + center(start)) / 2.0 };
        let b = if end >= n { r.w as f32 } else { (center(end - 1) + center(end)) / 2.0 };
        let a = r.x + a.floor().max(0.0) as u32;
        let b = r.x + (b.ceil() as u32).min(r.w);
        (a, b.max(a + 1))
    }
}

/// Yazı bulma motoru (OCR).
pub trait OcrEngine {
    fn recognize(&self, image: &RgbaImage) -> Result<Vec<TextBox>, MediaError>;
    /// Karakter yerleriyle satırlar (varsayılan: `recognize`, yerler orantıyla).
    fn recognize_lines(&self, image: &RgbaImage) -> Result<Vec<TextLine>, MediaError> {
        Ok(self.recognize(image)?.into_iter().map(|b| TextLine { text: b.text, rect: b.rect, confidence: b.confidence, chars: Vec::new() }).collect())
    }
}

/// Zemini silme motoru: verilen dikdörtgenleri çevresine uygun doldurur (görüntü yerinde değişir; bu görüntü
/// bellekteki kopyadır, girdi dosyası değil).
pub trait Inpainter {
    fn erase(&self, image: &mut RgbaImage, rects: &[Rect]) -> Result<(), MediaError>;
}

// ---------------------------------------------------------------- motorların süreç içi saklanması

type Cache<T> = Mutex<Option<(PathBuf, Arc<T>)>>;
static OCR: Cache<PaddleOnnxOcr> = Mutex::new(None);
static LAMA: Cache<LamaInpainter> = Mutex::new(None);

fn cached<T>(cache: &Cache<T>, settings: &Settings, open: impl FnOnce(&Settings) -> Result<T, MediaError>) -> Result<Arc<T>, MediaError> {
    let key = runtime::models_dir(settings).unwrap_or_default();
    let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((k, v)) = g.as_ref() {
        if *k == key {
            return Ok(v.clone());
        }
    }
    let v = Arc::new(open(settings)?);
    *g = Some((key, v.clone()));
    Ok(v)
}

/// Ayardaki modelle OCR motoru (ilk çağrıda açılır, sonra saklanır).
pub fn ocr_engine(settings: &Settings) -> Result<Arc<PaddleOnnxOcr>, MediaError> {
    cached(&OCR, settings, PaddleOnnxOcr::open)
}

/// Ayardaki modelle LaMa motoru.
pub fn lama_engine(settings: &Settings) -> Result<Arc<LamaInpainter>, MediaError> {
    cached(&LAMA, settings, LamaInpainter::open)
}

/// `pdf.ocr` için: bir sayfa görüntüsündeki yazılar.
pub fn ocr_image(image: &RgbaImage, settings: &Settings) -> Result<Vec<TextBox>, MediaError> {
    ocr_engine(settings)?.recognize(image)
}

// ---------------------------------------------------------------- komutlar

pub fn handle(cmd: &str, params: &Value, settings: &Settings) -> Result<Value, MediaError> {
    match cmd {
        "image.preview" => preview(params),
        "image.text.find" => {
            let ocr = ocr_engine(settings)?;
            find_with(params, ocr.as_ref())
        }
        "image.text.replace" => {
            // Önce parametre ve yazı tipi denetimi (model açmadan): hatalı istek model yüklemesine değmez.
            let plan = ReplacePlan::from_params(params, settings)?;
            let ocr = ocr_engine(settings)?;
            let lama = lama_engine(settings)?;
            replace_planned(&plan, ocr.as_ref(), lama.as_ref())
        }
        _ => Err(MediaError::new("unknown_command", format!("vision modülü {cmd} komutunu bilmiyor"))),
    }
}

fn input_path(params: &Value) -> Result<PathBuf, MediaError> {
    params
        .get("input")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| MediaError::bad_params("input gerekli"))
}

/// Görseli okur (PNG, JPEG).
pub fn load_image(path: &Path) -> Result<RgbaImage, MediaError> {
    let img = image::open(path).map_err(|e| MediaError::new("image_read", format!("{}: {e}", path.display())))?;
    Ok(img.to_rgba8())
}

/// `image.preview`: gerçek boy ve küçültülmüş PNG (model açılmaz).
pub fn preview(params: &Value) -> Result<Value, MediaError> {
    let mut p = params.clone();
    if let Some(o) = p.as_object_mut() {
        o.insert("inline".into(), json!(true));
    }
    let opt = crate::inline::from_params(&p)?.ok_or_else(|| MediaError::bad_params("inline"))?;
    let img = load_image(&input_path(params)?)?;
    let mut out = serde_json::Map::new();
    out.insert("width".into(), json!(img.width()));
    out.insert("height".into(), json!(img.height()));
    crate::inline::attach(&mut out, &img, opt)?;
    Ok(Value::Object(out))
}

/// `image.text.find` (motor verilir).
pub fn find_with(params: &Value, ocr: &dyn OcrEngine) -> Result<Value, MediaError> {
    let input = input_path(params)?;
    let min_conf = params.get("min_confidence").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    if !(0.0..=1.0).contains(&min_conf) {
        return Err(MediaError::bad_params("min_confidence 0 ile 1 arasında olmalı"));
    }
    let contains = params.get("contains").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let img = load_image(&input)?;
    let boxes: Vec<TextBox> = ocr
        .recognize(&img)?
        .into_iter()
        .filter(|b| b.confidence >= min_conf)
        .filter(|b| contains.is_none_or(|c| !text::find_all(&b.text, c).is_empty()))
        .collect();
    Ok(json!({
        "boxes": boxes,
        "count": boxes.len(),
        "width": img.width(),
        "height": img.height(),
        "model": runtime::OCR_MODEL_ID,
    }))
}

/// Değiştirme isteği (parametreler okunmuş ve yazı tipi denetlenmiş).
pub struct ReplacePlan {
    pub input: PathBuf,
    pub output: PathBuf,
    pub replacements: Vec<(String, String)>,
    pub font: LoadedFont,
    pub size: Option<f32>,
    pub color: Option<[u8; 3]>,
    /// `inline: true` ise cevaba sonucun önizlemesi (`data_url`) eklenir.
    pub inline: Option<crate::inline::Inline>,
}

impl ReplacePlan {
    pub fn from_params(params: &Value, settings: &Settings) -> Result<ReplacePlan, MediaError> {
        match params.get("method").and_then(Value::as_str).map(str::trim) {
            None | Some("") | Some("algorithmic") => {}
            Some("model") => {
                return Err(MediaError::new("use_image_edit", "Model yolu image.edit komutundadır: yazı görselin dokusuna gömülüyse image.edit ile cümleyle düzenleyin. image.text.replace yazıyı bulur, siler ve yazı tipiyle çizer."));
            }
            Some(m) => return Err(MediaError::bad_params(format!("method \"algorithmic\" ya da \"model\" olmalı: {m}"))),
        }
        let input = input_path(params)?;
        let output = params
            .get("output")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| MediaError::bad_params("output gerekli (lib.rs prepare_output doldurur)"))?;
        // Özgün dosyayı koruyan ikinci denetim (lib.rs'dekinden bağımsız).
        if outpath::same_file(&input, &output) {
            return Err(MediaError::new("would_overwrite_input", format!("sonuç yolu girdi dosyasının kendisi: {} (özgün dosya değişmez)", output.display())));
        }
        if output.exists() {
            return Err(MediaError::new("output_exists", format!("sonuç yolu zaten var: {} (üstüne yazılmaz)", output.display())));
        }
        let mut replacements = Vec::new();
        for r in params.get("replacements").and_then(Value::as_array).ok_or_else(|| MediaError::bad_params("replacements gerekli: [{from, to}]"))? {
            let from = r.get("from").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let to = r.get("to").and_then(Value::as_str).ok_or_else(|| MediaError::bad_params("her öğede to gerekli"))?.to_string();
            if from.is_empty() {
                return Err(MediaError::bad_params("from boş olamaz"));
            }
            replacements.push((from, to));
        }
        if replacements.is_empty() {
            return Err(MediaError::bad_params("replacements boş"));
        }
        let size = match params.get("size") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.as_f64().filter(|s| *s >= 1.0).ok_or_else(|| MediaError::bad_params("size en az 1 olan sayı"))? as f32),
        };
        let color = match params.get("color").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some(c) => Some(draw::parse_color(c)?),
        };
        let all_to: String = replacements.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("");
        let font = choose_font(params.get("font").and_then(Value::as_str), &settings.font, &all_to)?;
        let inline = crate::inline::from_params(params)?;
        Ok(ReplacePlan { input, output, replacements, font, size, color, inline })
    }
}

/// Bir değişikliğin kaydı.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Replaced {
    pub from: String,
    pub to: String,
    /// OCR'ın okuduğu biçim (büyük-küçük ya da Türkçe harf farkı olabilir).
    pub found: String,
    /// Silinen dikdörtgen.
    pub rect: Rect,
    /// Çizilen yazının kutusu (boş yazıda yok).
    pub drawn: Option<Rect>,
    /// Çizimin başlangıç noktası: [x, taban çizgisi y] (yeniden çizip karşılaştırmak için).
    pub origin: [f32; 2],
    pub size: f32,
    pub color: String,
}

/// Aynı satırda yan yana duran parçaları tek satır yapar (OCR iki sözcüğü ayrı kutu verebilir): dikeyde en az
/// yarı yarıya örtüşen ve arası satır yüksekliğinden dar olan parçalar boşlukla birleşir, karakter yerleri korunur.
fn join_rows(mut lines: Vec<TextLine>) -> Vec<TextLine> {
    lines.sort_by_key(|l| l.rect.x);
    let mut rows: Vec<TextLine> = Vec::new();
    for l in lines {
        let near = rows.iter_mut().find(|r| {
            let (a, b, h) = (r.rect, l.rect, r.rect.h.min(l.rect.h));
            let overlap = (a.y + a.h).min(b.y + b.h).saturating_sub(a.y.max(b.y));
            overlap * 2 >= h && b.x + h / 2 >= a.x + a.w && b.x < a.x + a.w + h
        });
        let Some(r) = near else {
            rows.push(l);
            continue;
        };
        let left = r.rect.x;
        let spans = |t: &TextLine| -> Vec<(char, u32, u32)> {
            t.text.chars().enumerate().map(|(i, c)| { let (a, b) = t.span_x(i, i + 1); (c, a - left, b - left) }).collect()
        };
        let mut chars = spans(r);
        chars.push((' ', r.rect.w, l.rect.x.max(left + r.rect.w) - left));
        chars.extend(spans(&l));
        let (y, bottom) = (r.rect.y.min(l.rect.y), (r.rect.y + r.rect.h).max(l.rect.y + l.rect.h));
        r.rect = Rect { x: left, y, w: (l.rect.x + l.rect.w).max(left + r.rect.w) - left, h: bottom - y };
        r.text = format!("{} {}", r.text, l.text);
        r.confidence = r.confidence.min(l.confidence);
        r.chars = chars;
    }
    rows
}

/// Bellekte değiştirme: bul → sil → çiz. Görüntü kopyası döner; girdi değişmez.
pub fn replace_in_image(img: &RgbaImage, plan: &ReplacePlan, ocr: &dyn OcrEngine, inp: &dyn Inpainter) -> Result<(RgbaImage, Vec<Replaced>), MediaError> {
    let (w, h) = img.dimensions();
    let lines = join_rows(ocr.recognize_lines(img)?);
    struct Job {
        from: String,
        to: String,
        found: String,
        erase: Rect,
        style: draw::Style,
    }
    let mut jobs: Vec<Job> = Vec::new();
    for (from, to) in &plan.replacements {
        let mut n = 0;
        for line in &lines {
            for f in text::find_all(&line.text, from) {
                let (x0, x1) = line.span_x(f.start, f.end);
                let sub = Rect { x: x0, y: line.rect.y, w: x1 - x0, h: line.rect.h };
                let style = draw::measure_style(img, sub);
                let pad = ((style.ink.h as f32) * 0.2).ceil().max(2.0) as u32;
                let erase = if style.ink_found { style.ink.grow(pad, w, h) } else { sub };
                let found: String = line.text.chars().skip(f.start).take(f.end - f.start).collect();
                jobs.push(Job { from: from.clone(), to: to.clone(), found, erase, style });
                n += 1;
            }
        }
        if n == 0 {
            let seen: Vec<&str> = lines.iter().take(12).map(|l| l.text.as_str()).collect();
            return Err(MediaError::new("text_not_found", format!("\"{from}\" görselde bulunamadı; okunan yazılar: {seen:?}")));
        }
    }
    let mut out = img.clone();
    let rects: Vec<Rect> = jobs.iter().map(|j| j.erase).collect();
    inp.erase(&mut out, &rects)?;
    let mut done = Vec::new();
    for j in jobs {
        let color = plan.color.unwrap_or(j.style.color);
        let size = plan.size.unwrap_or_else(|| draw::size_for_ink(&plan.font.font, &j.found, j.style.ink.h));
        let (x, baseline) = match draw::ink_box(&plan.font.font, size, &j.found) {
            Some(b) if j.style.ink_found => (j.style.ink.x as f32 - b.min_x, j.style.ink.y as f32 - b.min_y),
            _ => (j.erase.x as f32, j.erase.y as f32 + j.erase.h as f32 * 0.8),
        };
        let drawn = draw::draw_text(&mut out, &plan.font.font, size, color, x, baseline, &j.to);
        done.push(Replaced {
            from: j.from,
            to: j.to,
            found: j.found,
            rect: j.erase,
            drawn,
            origin: [x, baseline],
            size,
            color: format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2]),
        });
    }
    Ok((out, done))
}

/// Görüntüyü yeni dosyaya yazar (`create_new`: var olan dosyanın üstüne asla yazmaz).
pub fn write_new(img: &RgbaImage, path: &Path) -> Result<(), MediaError> {
    use std::io::Write;
    let fmt = image::ImageFormat::from_path(path).map_err(|_| MediaError::bad_params(format!("sonuç uzantısı tanınmadı (png, jpg): {}", path.display())))?;
    let mut buf = std::io::Cursor::new(Vec::new());
    match fmt {
        image::ImageFormat::Jpeg => image::DynamicImage::ImageRgba8(img.clone()).to_rgb8().write_to(&mut buf, fmt),
        _ => img.write_to(&mut buf, fmt),
    }
    .map_err(|e| MediaError::new("image_write", e.to_string()))?;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            MediaError::new("output_exists", format!("sonuç yolu zaten var: {} (üstüne yazılmaz)", path.display()))
        } else {
            MediaError::io(e)
        }
    })?;
    f.write_all(buf.get_ref())?;
    f.flush()?;
    Ok(())
}

/// `image.text.replace` (motorlar verilir): dosyadan okur, yeni dosyaya yazar.
pub fn replace_with(params: &Value, settings: &Settings, ocr: &dyn OcrEngine, inp: &dyn Inpainter) -> Result<Value, MediaError> {
    let plan = ReplacePlan::from_params(params, settings)?;
    replace_planned(&plan, ocr, inp)
}

fn replace_planned(plan: &ReplacePlan, ocr: &dyn OcrEngine, inp: &dyn Inpainter) -> Result<Value, MediaError> {
    let img = load_image(&plan.input)?;
    let (out, replaced) = replace_in_image(&img, plan, ocr, inp)?;
    write_new(&out, &plan.output)?;
    let sha = outpath::sha256_file(&plan.output)?;
    let mut v = json!({
        "output": plan.output.display().to_string(),
        "sha256": sha,
        "replaced": replaced,
        "font": plan.font.path.display().to_string(),
        "width": out.width(),
        "height": out.height(),
    });
    // Önizleme yazılan dosyadan kurulur (JPEG kaybı dahil, kullanıcının göreceği sonuç budur).
    if let (Some(opt), Some(o)) = (plan.inline, v.as_object_mut()) {
        crate::inline::attach(o, &load_image(&plan.output)?, opt)?;
    }
    Ok(v)
}
