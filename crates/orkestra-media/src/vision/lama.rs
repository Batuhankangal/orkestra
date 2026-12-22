//! LaMa (Carve/LaMa-ONNX `lama.onnx`) ile zemini silme.
//!
//! Model biçimi `ort` ile okundu (kanit/medya-vision.md): girdi `l_image_` [1,3,512,512] f32 ve `l_mask_`
//! [1,1,512,512] f32; çıktı `clamp` [1,3,512,512]. Görüntü ölçeği, çıktı ölçeği ve maske yönü ÖLÇÜLDÜ (bkz.
//! `IMAGE_SCALE`, `OUTPUT_SCALE`, `MASK_HOLE`).
//!
//! Karo düzeni: silinecek dikdörtgenler en çok `TILE` piksellik parçalara bölünür; her parça için parçayı
//! ortalayan 512×512 pencere kesilir (görüntü kenarında pencere içeri kaydırılır, görüntü 512'den küçükse kenar
//! pikseli uzatılarak doldurulur). Pencere içindeki HENÜZ DOLMAMIŞ bütün maske pikselleri birlikte maskelenir,
//! model çıktısı yalnız maske piksellerine yazılır, sonra bu pikseller dolu sayılır. Maske dışı piksel hiç
//! değişmez. Kenar kaynaşması: maskenin en dış `FEATHER` piksellik halkasında model çıktısı ile özgün piksel
//! yarı yarıya karışır (halka genişletilmiş maskenin içindedir; özgün piksel orada zemindir).

use super::runtime::{self, LAMA_FILE, LAMA_MODEL_ID};
use super::{Inpainter, Rect};
use crate::error::MediaError;
use crate::protocol::Settings;
use image::RgbaImage;
use ort::session::Session;
use ort::value::Tensor;
use std::sync::Mutex;

pub const SIZE: u32 = 512;
pub const TILE: u32 = 384;
pub const FEATHER: u32 = 1;
/// Girdi görüntüsü 0..1 (ölçüldü).
pub const IMAGE_SCALE: f32 = 1.0 / 255.0;
/// Çıktı 0..255 (ölçüldü).
pub const OUTPUT_SCALE: f32 = 1.0;
/// Maskede silinecek yer 1, kalacak yer 0 (ölçüldü).
pub const MASK_HOLE: f32 = 1.0;

pub struct LamaInpainter {
    session: Mutex<Session>,
}

impl LamaInpainter {
    pub fn open(settings: &Settings) -> Result<LamaInpainter, MediaError> {
        let p = runtime::model_file(settings, LAMA_MODEL_ID, LAMA_FILE)?;
        let s = runtime::open_session(settings, &p)?;
        Ok(LamaInpainter { session: Mutex::new(s) })
    }

    /// Bir 512×512 karo: görüntü (RGB, satır sırası) ve maske (1 = sil) verilir, model çıktısı (RGB 0..255) döner.
    pub fn run_tile(&self, rgb: &[f32], mask: &[f32]) -> Result<Vec<f32>, MediaError> {
        let n = (SIZE * SIZE) as usize;
        let mut img = vec![0f32; 3 * n];
        for i in 0..n {
            for c in 0..3 {
                img[c * n + i] = rgb[i * 3 + c] * IMAGE_SCALE;
            }
        }
        let m: Vec<f32> = mask.iter().map(|&v| if v > 0.5 { MASK_HOLE } else { 1.0 - MASK_HOLE }).collect();
        let ti = Tensor::from_array((vec![1usize, 3, SIZE as usize, SIZE as usize], img)).map_err(runtime::onnx_err)?;
        let tm = Tensor::from_array((vec![1usize, 1, SIZE as usize, SIZE as usize], m)).map_err(runtime::onnx_err)?;
        let mut s = self.session.lock().unwrap_or_else(|e| e.into_inner());
        let out = s.run(ort::inputs!["l_image_" => ti, "l_mask_" => tm]).map_err(runtime::onnx_err)?;
        let (_, data) = out[0].try_extract_tensor::<f32>().map_err(runtime::onnx_err)?;
        let mut rgb_out = vec![0f32; 3 * n];
        for i in 0..n {
            for c in 0..3 {
                rgb_out[i * 3 + c] = data[c * n + i] * OUTPUT_SCALE;
            }
        }
        Ok(rgb_out)
    }
}

/// Karo düzeni (modelden bağımsız; sınamada taklit karo işleviyle de koşar).
pub fn erase_tiled(image: &mut RgbaImage, rects: &[Rect], mut tile_fn: impl FnMut(&[f32], &[f32]) -> Result<Vec<f32>, MediaError>) -> Result<(), MediaError> {
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 {
        return Ok(());
    }
    // Silinecek pikseller.
    let mut todo = vec![false; (w * h) as usize];
    let mut parts: Vec<Rect> = Vec::new();
    for r in rects {
        let r = clip(*r, w, h);
        if r.w == 0 || r.h == 0 {
            continue;
        }
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                todo[(y * w + x) as usize] = true;
            }
        }
        let mut ty = r.y;
        while ty < r.y + r.h {
            let th = TILE.min(r.y + r.h - ty);
            let mut tx = r.x;
            while tx < r.x + r.w {
                let tw = TILE.min(r.x + r.w - tx);
                parts.push(Rect { x: tx, y: ty, w: tw, h: th });
                tx += tw;
            }
            ty += th;
        }
    }
    let ring = ring_of(&todo, w, h, FEATHER);
    let orig = image.clone();
    for part in parts {
        let any = (part.y..part.y + part.h).any(|y| (part.x..part.x + part.w).any(|x| todo[(y * w + x) as usize]));
        if !any {
            continue;
        }
        let cx = part.x as i64 + part.w as i64 / 2;
        let cy = part.y as i64 + part.h as i64 / 2;
        let ox = window_origin(cx, w);
        let oy = window_origin(cy, h);
        let n = (SIZE * SIZE) as usize;
        let mut rgb = vec![0f32; 3 * n];
        let mut mask = vec![0f32; n];
        for wy in 0..SIZE {
            for wx in 0..SIZE {
                let ix = (ox + wx as i64).clamp(0, w as i64 - 1) as u32;
                let iy = (oy + wy as i64).clamp(0, h as i64 - 1) as u32;
                let p = image.get_pixel(ix, iy);
                let i = (wy * SIZE + wx) as usize;
                rgb[i * 3] = p[0] as f32;
                rgb[i * 3 + 1] = p[1] as f32;
                rgb[i * 3 + 2] = p[2] as f32;
                let inside = ox + wx as i64 == ix as i64 && oy + wy as i64 == iy as i64;
                if inside && todo[(iy * w + ix) as usize] {
                    mask[i] = 1.0;
                }
            }
        }
        let out = tile_fn(&rgb, &mask)?;
        for wy in 0..SIZE {
            for wx in 0..SIZE {
                let i = (wy * SIZE + wx) as usize;
                if mask[i] < 0.5 {
                    continue;
                }
                let ix = (ox + wx as i64) as u32;
                let iy = (oy + wy as i64) as u32;
                let k = (iy * w + ix) as usize;
                let o = orig.get_pixel(ix, iy);
                let mut px = *image.get_pixel(ix, iy);
                for c in 0..3 {
                    let v = out[i * 3 + c].clamp(0.0, 255.0);
                    px[c] = if ring[k] { ((v + o[c] as f32) / 2.0).round() as u8 } else { v.round() as u8 };
                }
                image.put_pixel(ix, iy, px);
                todo[k] = false;
            }
        }
    }
    Ok(())
}

fn window_origin(center: i64, len: u32) -> i64 {
    let s = SIZE as i64;
    if len as i64 <= s {
        // Görüntü pencereden küçük: pencere görüntünün başından başlar, taşan kısım kenar pikseliyle dolar.
        return 0;
    }
    (center - s / 2).clamp(0, len as i64 - s)
}

fn clip(r: Rect, w: u32, h: u32) -> Rect {
    let x = r.x.min(w);
    let y = r.y.min(h);
    Rect { x, y, w: r.w.min(w - x), h: r.h.min(h - y) }
}

/// Maskenin dış halkası: maske içinde olup `d` piksel içinde maske dışı komşusu olan pikseller.
fn ring_of(mask: &[bool], w: u32, h: u32, d: u32) -> Vec<bool> {
    let mut out = vec![false; mask.len()];
    if d == 0 {
        return out;
    }
    let d = d as i64;
    for y in 0..h as i64 {
        for x in 0..w as i64 {
            if !mask[(y * w as i64 + x) as usize] {
                continue;
            }
            'n: for dy in -d..=d {
                for dx in -d..=d {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    if !mask[(ny * w as i64 + nx) as usize] {
                        out[(y * w as i64 + x) as usize] = true;
                        break 'n;
                    }
                }
            }
        }
    }
    out
}

impl Inpainter for LamaInpainter {
    fn erase(&self, image: &mut RgbaImage, rects: &[Rect]) -> Result<(), MediaError> {
        erase_tiled(image, rects, |rgb, mask| self.run_tile(rgb, mask))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn tiling_writes_only_inside_the_rects_and_covers_them() {
        let mut img = RgbaImage::from_pixel(900, 300, Rgba([10, 20, 30, 255]));
        let rects = [Rect { x: 100, y: 50, w: 700, h: 40 }, Rect { x: 880, y: 280, w: 50, h: 50 }];
        let before = img.clone();
        let mut calls = 0;
        // Taklit karo: her yeri 200 yapar; yalnız maske pikselleri yazılmalı.
        erase_tiled(&mut img, &rects, |_, _| {
            calls += 1;
            Ok(vec![200.0; (SIZE * SIZE * 3) as usize])
        })
        .unwrap();
        assert!(calls >= 2, "700 genişlik iki karo ister: {calls}");
        for (x, y, p) in img.enumerate_pixels() {
            let inside = rects.iter().any(|r| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h);
            if inside {
                assert_ne!(p, before.get_pixel(x, y), "({x},{y}) dolmadı");
            } else {
                assert_eq!(p, before.get_pixel(x, y), "({x},{y}) maske dışı değişti");
            }
        }
        // İç piksel tam 200, halka pikseli yarı karışık.
        assert_eq!(img.get_pixel(400, 70)[0], 200);
        assert_eq!(img.get_pixel(100, 70)[0], 105);
    }
}
