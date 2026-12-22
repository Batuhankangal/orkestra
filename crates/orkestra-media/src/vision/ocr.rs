//! PP-OCRv5 ile yazı bulma: algılama (DB) + tanıma (CTC, latin sözlüğü).
//!
//! Algılama: görüntü 32'nin katına yeniden boyutlanır (kısa kenar < 64 ise büyütülür, uzun kenar > 2560 ise
//! küçültülür), BGR sırasıyla `(x/255 - ortalama) / sapma` (ImageNet değerleri), çıktı olasılık haritası
//! 0,3 eşikle ikilenir, bağlı bölgeler kutu olur, kutu puanı (bölgedeki ortalama olasılık) 0,6 altıysa atılır,
//! kutu DB `unclip` oranı 1,5 ile genişletilir (dikdörtgende kenar başına `w·h·1,5 / (2(w+h))`).
//! Tanıma: kutu kesilir, yükseklik 48'e ölçeklenir, genişlik en az 320 (eksik kısım 0 ile doldurulur),
//! `(x/255 - 0,5) / 0,5`; çıktı her zaman adımında sözlük olasılığıdır, en büyükler birleştirilir (CTC: tekrar
//! ve boş atılır). Sözlük eşlemesi ÖLÇÜLDÜ (kanit/medya-vision.md): bkz. `Charset::load`.

use super::runtime::{self, OCR_DET, OCR_DICT, OCR_MODEL_ID, OCR_REC};
use super::{OcrEngine, Rect, TextBox, TextLine};
use crate::error::MediaError;
use crate::protocol::Settings;
use image::RgbaImage;
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;
use std::sync::Mutex;

pub const DET_THRESH: f32 = 0.3;
pub const BOX_THRESH: f32 = 0.6;
pub const UNCLIP: f32 = 1.5;
pub const REC_H: u32 = 48;
pub const REC_MIN_W: u32 = 320;
pub const REC_MAX_W: u32 = 3840;

/// Sözlük: dizin 0 CTC boşluğudur.
#[derive(Debug)]
pub struct Charset {
    pub chars: Vec<String>,
}

impl Charset {
    /// Sözlük dosyası satır satır (`\r` atılır); BOŞ SATIRLAR ATILIR (boş dizge karakter olamaz). Model sınıf
    /// sayısı `classes`:
    /// - `classes == satır + 1`: [boş] + satırlar;
    /// - `classes == satır + 2`: [boş] + satırlar + " " (PaddleOCR `use_space_char`).
    ///
    /// Başka sayıda `dict_mismatch`. Ölçüm (20.12.2026): `ppocrv5_latin_dict.txt` 837 satırdır, ilki boştur;
    /// model 838 sınıf verir. Boş satır sayılınca "Hello 2026" → "Gdkkn☺115" okundu (bir kayık); boş satır atılıp
    /// sona boşluk eklenince birebir okundu (`tests/vision_gercek.rs` olumlu denetim).
    pub fn load(path: &Path, classes: usize) -> Result<Charset, MediaError> {
        let text = std::fs::read_to_string(path)?;
        let mut lines: Vec<String> = text.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect();
        lines.retain(|l| !l.is_empty());
        Self::from_lines(lines, classes)
    }

    pub fn from_lines(lines: Vec<String>, classes: usize) -> Result<Charset, MediaError> {
        let mut chars = vec![String::new()];
        let n = lines.len();
        chars.extend(lines);
        if classes == n + 2 {
            chars.push(" ".into());
        } else if classes != n + 1 {
            return Err(MediaError::new("dict_mismatch", format!("sözlük {n} satır, model {classes} sınıf")));
        }
        Ok(Charset { chars })
    }
}

/// PP-OCRv5 ONNX motoru. Oturumlar `Mutex` içindedir (`Session::run` `&mut` ister).
pub struct PaddleOnnxOcr {
    det: Mutex<Session>,
    rec: Mutex<Session>,
    charset: Charset,
}

impl PaddleOnnxOcr {
    /// Ayardaki model klasöründen açar (`<models_dir>/pp-ocrv5-latin/`).
    pub fn open(settings: &Settings) -> Result<PaddleOnnxOcr, MediaError> {
        let det = runtime::model_file(settings, OCR_MODEL_ID, OCR_DET)?;
        let rec = runtime::model_file(settings, OCR_MODEL_ID, OCR_REC)?;
        let dict = runtime::model_file(settings, OCR_MODEL_ID, OCR_DICT)?;
        let det = runtime::open_session(settings, &det)?;
        let rec = runtime::open_session(settings, &rec)?;
        let classes = rec
            .outputs()
            .first()
            .and_then(|o| match o.dtype() {
                ort::value::ValueType::Tensor { shape, .. } => shape.last().copied(),
                _ => None,
            })
            .filter(|c| *c > 0)
            .ok_or_else(|| MediaError::new("model_load", "tanıma modelinin sınıf sayısı okunamadı"))? as usize;
        let charset = Charset::load(&dict, classes)?;
        Ok(PaddleOnnxOcr { det: Mutex::new(det), rec: Mutex::new(rec), charset })
    }

    /// Algılama: kutular (görüntü pikseli).
    pub fn detect(&self, img: &RgbaImage) -> Result<Vec<Rect>, MediaError> {
        let (w, h) = img.dimensions();
        if w == 0 || h == 0 {
            return Ok(Vec::new());
        }
        let mut scale = 1.0f32;
        let short = w.min(h) as f32;
        let long = w.max(h) as f32;
        if short < 64.0 {
            scale = 64.0 / short;
        }
        if long * scale > 2560.0 {
            scale = 2560.0 / long;
        }
        let r32 = |v: f32| (((v / 32.0).round() as u32).max(1)) * 32;
        let (rw, rh) = (r32(w as f32 * scale), r32(h as f32 * scale));
        let resized = image::imageops::resize(img, rw, rh, image::imageops::FilterType::Triangle);
        let mean = [0.485f32, 0.456, 0.406];
        let std = [0.229f32, 0.224, 0.225];
        let plane = (rw * rh) as usize;
        let mut data = vec![0f32; 3 * plane];
        for (i, p) in resized.pixels().enumerate() {
            // BGR sırası (PaddleOCR görüntüyü OpenCV ile BGR okur).
            let bgr = [p[2], p[1], p[0]];
            for c in 0..3 {
                data[c * plane + i] = (bgr[c] as f32 / 255.0 - mean[c]) / std[c];
            }
        }
        let x = Tensor::from_array((vec![1usize, 3, rh as usize, rw as usize], data)).map_err(runtime::onnx_err)?;
        let mut det = self.det.lock().unwrap_or_else(|e| e.into_inner());
        let out = det.run(ort::inputs![x]).map_err(runtime::onnx_err)?;
        let (shape, prob) = out[0].try_extract_tensor::<f32>().map_err(runtime::onnx_err)?;
        let (ph, pw) = (shape[2] as usize, shape[3] as usize);
        let sx = w as f32 / pw as f32;
        let sy = h as f32 / ph as f32;
        let mut boxes = Vec::new();
        for comp in components(prob, pw, ph, DET_THRESH) {
            if comp.score < BOX_THRESH {
                continue;
            }
            let (bw, bh) = ((comp.x1 - comp.x0 + 1) as f32, (comp.y1 - comp.y0 + 1) as f32);
            if bw.min(bh) < 3.0 {
                continue;
            }
            let d = bw * bh * UNCLIP / (2.0 * (bw + bh));
            let x0 = ((comp.x0 as f32 - d) * sx).floor().max(0.0);
            let y0 = ((comp.y0 as f32 - d) * sy).floor().max(0.0);
            let x1 = (((comp.x1 + 1) as f32 + d) * sx).ceil().min(w as f32);
            let y1 = (((comp.y1 + 1) as f32 + d) * sy).ceil().min(h as f32);
            if x1 - x0 < 2.0 || y1 - y0 < 2.0 {
                continue;
            }
            boxes.push(Rect { x: x0 as u32, y: y0 as u32, w: (x1 - x0) as u32, h: (y1 - y0) as u32 });
        }
        // Okuma sırası: satır (y merkezi) sonra x.
        boxes.sort_by(|a, b| {
            let (ay, by) = (a.y + a.h / 2, b.y + b.h / 2);
            if ay.abs_diff(by) < a.h.min(b.h) / 2 { a.x.cmp(&b.x) } else { ay.cmp(&by) }
        });
        Ok(boxes)
    }

    /// Tanıma: bir kutunun metni, güveni ve karakterlerin kutu içindeki x aralıkları.
    pub fn recognize_rect(&self, img: &RgbaImage, r: Rect) -> Result<TextLine, MediaError> {
        let crop = image::imageops::crop_imm(img, r.x, r.y, r.w.max(1), r.h.max(1)).to_image();
        let (cw, ch) = crop.dimensions();
        let tw = (((REC_H as f32) * cw as f32 / ch.max(1) as f32).ceil() as u32).clamp(1, REC_MAX_W);
        let resized = image::imageops::resize(&crop, tw, REC_H, image::imageops::FilterType::Triangle);
        let pw = tw.max(REC_MIN_W);
        let plane = (pw * REC_H) as usize;
        let mut data = vec![0f32; 3 * plane];
        for (x, y, p) in resized.enumerate_pixels() {
            let i = (y * pw + x) as usize;
            let bgr = [p[2], p[1], p[0]];
            for c in 0..3 {
                data[c * plane + i] = (bgr[c] as f32 / 255.0 - 0.5) / 0.5;
            }
        }
        let x = Tensor::from_array((vec![1usize, 3, REC_H as usize, pw as usize], data)).map_err(runtime::onnx_err)?;
        let mut rec = self.rec.lock().unwrap_or_else(|e| e.into_inner());
        let out = rec.run(ort::inputs![x]).map_err(runtime::onnx_err)?;
        let (shape, probs) = out[0].try_extract_tensor::<f32>().map_err(runtime::onnx_err)?;
        let (t, c) = (shape[1] as usize, shape[2] as usize);
        // Zaman adımının kutu içindeki x'i: adım genişliği = dolgulu genişlik / t, kesit ölçeği cw / tw.
        let step = pw as f32 / t as f32 * (cw as f32 / tw as f32);
        let mut text = String::new();
        let mut chars: Vec<(char, u32, u32)> = Vec::new();
        let mut confs = Vec::new();
        let mut prev = 0usize;
        for ti in 0..t {
            let row = &probs[ti * c..(ti + 1) * c];
            let (mut best, mut bp) = (0usize, f32::MIN);
            for (k, &v) in row.iter().enumerate() {
                if v > bp {
                    bp = v;
                    best = k;
                }
            }
            let x0 = (ti as f32 * step) as u32;
            let x1 = (((ti + 1) as f32 * step).ceil() as u32).min(cw);
            if best != 0 && best != prev {
                let s = self.charset.chars.get(best).cloned().unwrap_or_default();
                for ch in s.chars() {
                    text.push(ch);
                    chars.push((ch, x0, x1.max(x0 + 1)));
                }
                confs.push(bp);
            } else if best != 0 && best == prev {
                // Aynı karakterin süren adımı: aralığı uzat.
                if let Some(last) = chars.last_mut() {
                    last.2 = x1.max(last.2);
                }
            }
            prev = best;
        }
        let confidence = if confs.is_empty() { 0.0 } else { confs.iter().sum::<f32>() / confs.len() as f32 };
        let text_trim = text.trim().to_string();
        // Baştaki boşluklar atıldıysa karakter listesini de hizala.
        let lead = text.chars().take_while(|c| c.is_whitespace()).count();
        let chars: Vec<(char, u32, u32)> = chars.into_iter().skip(lead).take(text_trim.chars().count()).collect();
        Ok(TextLine { text: text_trim, rect: r, confidence, chars })
    }
}

impl OcrEngine for PaddleOnnxOcr {
    fn recognize(&self, image: &RgbaImage) -> Result<Vec<TextBox>, MediaError> {
        Ok(self.recognize_lines(image)?.into_iter().map(TextLine::into_box).collect())
    }

    fn recognize_lines(&self, image: &RgbaImage) -> Result<Vec<TextLine>, MediaError> {
        let mut out = Vec::new();
        for r in self.detect(image)? {
            let line = self.recognize_rect(image, r)?;
            if !line.text.is_empty() {
                out.push(line);
            }
        }
        Ok(out)
    }
}

struct Comp {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    score: f32,
}

/// Olasılık haritasında eşik üstü bağlı bölgeler (8 komşu).
fn components(prob: &[f32], w: usize, h: usize, thresh: f32) -> Vec<Comp> {
    let mut seen = vec![false; w * h];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if seen[start] || prob[start] <= thresh {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        let (mut sum, mut n) = (0f32, 0usize);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
            sum += prob[i];
            n += 1;
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                    if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    if !seen[j] && prob[j] > thresh {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        out.push(Comp { x0, y0, x1, y1, score: sum / n as f32 });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charset_layouts_follow_the_class_count() {
        let lines = vec!["0".to_string(), "a".into()];
        let a = Charset::from_lines(lines.clone(), 3).unwrap();
        assert_eq!(a.chars, vec!["", "0", "a"]);
        let b = Charset::from_lines(lines.clone(), 4).unwrap();
        assert_eq!(b.chars.last().unwrap(), " ");
        assert_eq!(Charset::from_lines(lines, 9).unwrap_err().code, "dict_mismatch");
    }

    #[test]
    fn components_find_two_blobs() {
        let (w, h) = (10, 4);
        let mut p = vec![0f32; w * h];
        for x in 1..3 {
            p[w + x] = 0.9;
        }
        p[2 * w + 7] = 0.8;
        let c = components(&p, w, h, 0.3);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].x0, c[0].x1, c[0].y0), (1, 2, 1));
    }
}
