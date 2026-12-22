//! Görüntü işleme: küçültme (alan ortalaması), PNG kodlama, dosyaya yazma, eski dosyayı silme, özet.
//! Saf Rust; yalnız `png` paketini kullanır.

use crate::protocol::{HResult, HandsError};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Küçültülmüş boyut: uzun kenar `long_edge`'e iner, oran korunur, en küçük kenar en az 1. `long_edge` 0
/// ya da kaynak zaten küçükse boyut değişmez (büyütme yok).
pub fn target_size(w: u32, h: u32, long_edge: u32) -> (u32, u32) {
    let long = w.max(h);
    if long_edge == 0 || long <= long_edge || w == 0 || h == 0 {
        return (w, h);
    }
    let scale = long_edge as f64 / long as f64;
    let nw = ((w as f64 * scale).round() as u32).clamp(1, long_edge);
    let nh = ((h as f64 * scale).round() as u32).clamp(1, long_edge);
    (nw, nh)
}

/// Bir eksen için ağırlıklar: hedef pikselin kapladığı kaynak aralığındaki piksellerin kapsama oranları.
fn axis_weights(src: u32, dst: u32) -> Vec<(usize, Vec<f32>)> {
    let ratio = src as f64 / dst as f64;
    (0..dst)
        .map(|d| {
            let a = d as f64 * ratio;
            let b = ((d + 1) as f64 * ratio).min(src as f64);
            let first = a.floor() as usize;
            let last = (b.ceil() as usize).max(first + 1).min(src as usize);
            let mut w = Vec::with_capacity(last - first);
            let mut sum = 0.0f64;
            for s in first..last {
                let lo = (s as f64).max(a);
                let hi = ((s + 1) as f64).min(b);
                let c = (hi - lo).max(0.0);
                sum += c;
                w.push(c as f32);
            }
            if sum <= 0.0 {
                w = vec![1.0];
            } else {
                let inv = (1.0 / sum) as f32;
                for x in w.iter_mut() {
                    *x *= inv;
                }
            }
            (first, w)
        })
        .collect()
}

/// RGBA8 görüntüyü alan ortalamasıyla `nw`x`nh` boyuna indirir (ayrılabilir iki geçiş).
pub fn resize_area(rgba: &[u8], w: u32, h: u32, nw: u32, nh: u32) -> Vec<u8> {
    if (w, h) == (nw, nh) || nw == 0 || nh == 0 {
        return rgba.to_vec();
    }
    let (w, h, nw, nh) = (w as usize, h as usize, nw as usize, nh as usize);
    let xw = axis_weights(w as u32, nw as u32);
    let yw = axis_weights(h as u32, nh as u32);
    // Yatay geçiş: h satır x nw sütun x 4 kanal (kayan noktalı).
    let mut mid = vec![0f32; h * nw * 4];
    for y in 0..h {
        let row = &rgba[y * w * 4..(y + 1) * w * 4];
        for (dx, (first, ws)) in xw.iter().enumerate() {
            let mut acc = [0f32; 4];
            for (i, wt) in ws.iter().enumerate() {
                let p = (first + i) * 4;
                for c in 0..4 {
                    acc[c] += row[p + c] as f32 * wt;
                }
            }
            let o = (y * nw + dx) * 4;
            mid[o..o + 4].copy_from_slice(&acc);
        }
    }
    // Dikey geçiş.
    let mut out = vec![0u8; nw * nh * 4];
    for (dy, (first, ws)) in yw.iter().enumerate() {
        for x in 0..nw {
            let mut acc = [0f32; 4];
            for (i, wt) in ws.iter().enumerate() {
                let p = ((first + i) * nw + x) * 4;
                for c in 0..4 {
                    acc[c] += mid[p + c] * wt;
                }
            }
            let o = (dy * nw + x) * 4;
            for c in 0..4 {
                out[o + c] = acc[c].round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Ham RGBA'yı `long_edge`'e küçültür (0 = küçültme yok; büyütme yok). Döner: (genişlik, yükseklik, RGBA).
pub fn downscale(rgba: &[u8], w: u32, h: u32, long_edge: u32) -> (u32, u32, Vec<u8>) {
    let (nw, nh) = target_size(w, h, long_edge);
    if (nw, nh) == (w, h) {
        return (w, h, rgba.to_vec());
    }
    (nw, nh, resize_area(rgba, w, h, nw, nh))
}

/// RGBA8 → PNG baytları. Ekran görüntüsü saydam olmadığından alfa atılır (RGB kodlanır): dosya küçülür.
pub fn encode_png(rgba: &[u8], w: u32, h: u32) -> HResult<Vec<u8>> {
    if w == 0 || h == 0 || rgba.len() != (w as usize) * (h as usize) * 4 {
        return Err(HandsError::new("bad_image", "Görüntü verisinin boyutu genişlik x yükseklik x 4 ile uyuşmuyor."));
    }
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for px in rgba.chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut wr = enc.write_header().map_err(|e| HandsError::new("png_failed", format!("PNG başlığı yazılamadı: {e}")))?;
        wr.write_image_data(&rgb).map_err(|e| HandsError::new("png_failed", format!("PNG kodlanamadı: {e}")))?;
    }
    Ok(out)
}

/// Çıktı biçimi (`pc.screenshot` `format`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
}

impl Format {
    pub fn mime(self) -> &'static str {
        match self {
            Format::Png => "image/png",
            Format::Jpeg => "image/jpeg",
        }
    }
    pub fn ext(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpeg => "jpg",
        }
    }
    /// `png`, `jpeg`, `jpg` (küçük büyük harf fark etmez).
    pub fn parse(s: &str) -> Option<Format> {
        match s.trim().to_ascii_lowercase().as_str() {
            "png" => Some(Format::Png),
            "jpeg" | "jpg" => Some(Format::Jpeg),
            _ => None,
        }
    }
}

/// JPEG `quality` varsayılanı (1-100).
pub const DEFAULT_JPEG_QUALITY: u8 = 80;

/// RGBA8 → JPEG baytları (alfa atılır). `quality` 1-100.
pub fn encode_jpeg(rgba: &[u8], w: u32, h: u32, quality: u8) -> HResult<Vec<u8>> {
    if w == 0 || h == 0 || rgba.len() != (w as usize) * (h as usize) * 4 {
        return Err(HandsError::new("bad_image", "Görüntü verisinin boyutu genişlik x yükseklik x 4 ile uyuşmuyor."));
    }
    if w > u16::MAX as u32 || h > u16::MAX as u32 {
        return Err(HandsError::new("bad_image", "JPEG en çok 65535 piksel genişlik ve yükseklik taşır; long_edge ile küçült."));
    }
    let mut out = Vec::with_capacity(rgba.len() / 8);
    let mut enc = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
    enc.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
    enc.encode(rgba, w as u16, h as u16, jpeg_encoder::ColorType::Rgba).map_err(|e| HandsError::new("jpeg_failed", format!("JPEG kodlanamadı: {e}")))?;
    Ok(out)
}

/// Seçilen biçimde kodlar (`quality` yalnız JPEG için).
pub fn encode(fmt: Format, rgba: &[u8], w: u32, h: u32, quality: u8) -> HResult<Vec<u8>> {
    match fmt {
        Format::Png => encode_png(rgba, w, h),
        Format::Jpeg => encode_jpeg(rgba, w, h, quality),
    }
}

/// Görüntü klasörü: ayar boşsa `<geçici klasör>/orkestra-hands`.
pub fn resolve_dir(setting: &str) -> PathBuf {
    if setting.trim().is_empty() {
        std::env::temp_dir().join("orkestra-hands")
    } else {
        PathBuf::from(setting)
    }
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// PNG baytlarını `img-<sayaç>-<ms>.png` adıyla klasöre yazar (klasör yoksa oluşturur).
pub fn write_png(dir: &Path, counter: u64, png: &[u8]) -> HResult<PathBuf> {
    write_image(dir, counter, Format::Png, png)
}

/// Kodlanmış görüntüyü `img-<sayaç>-<ms>.<png|jpg>` adıyla klasöre yazar (klasör yoksa oluşturur).
pub fn write_image(dir: &Path, counter: u64, fmt: Format, bytes: &[u8]) -> HResult<PathBuf> {
    std::fs::create_dir_all(dir).map_err(|e| HandsError::new("image_write_failed", format!("Görüntü klasörü açılamadı ({}): {e}", dir.display())))?;
    let path = dir.join(format!("img-{counter}-{}.{}", now_ms(), fmt.ext()));
    std::fs::write(&path, bytes).map_err(|e| HandsError::new("image_write_failed", format!("Görüntü dosyası yazılamadı ({}): {e}", path.display())))?;
    Ok(path)
}

/// `keep_s` saniyeden eski `img-*.png` ve `img-*.jpg` dosyalarını siler; yalnız bu klasörde, yalnız bu ada uyanlar.
/// `keep_s == 0`: silme yok. Döner: silinen dosya sayısı.
pub fn cleanup_old(dir: &Path, keep_s: u64) -> usize {
    if keep_s == 0 {
        return 0;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let limit = Duration::from_secs(keep_s);
    let mut n = 0;
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if !(name.starts_with("img-") && (name.ends_with(".png") || name.ends_with(".jpg"))) {
            continue;
        }
        let Ok(meta) = ent.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let age = meta.modified().ok().and_then(|m| SystemTime::now().duration_since(m).ok()).unwrap_or(Duration::ZERO);
        if age > limit && std::fs::remove_file(ent.path()).is_ok() {
            n += 1;
        }
    }
    n
}

/// Ekran özeti (içerik değişti mi denetimi): FNV-1a 64 bit, boyutla karıştırılır.
pub fn digest(rgba: &[u8], w: u32, h: u32) -> u64 {
    crate::util::fnv64(rgba) ^ ((w as u64) << 32 | h as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(target_size(1920, 1080, 1568), (1568, 882));
        assert_eq!(target_size(1080, 1920, 1568), (882, 1568));
        assert_eq!(target_size(3200, 1080, 1600), (1600, 540));
        assert_eq!(target_size(1920, 1080, 0), (1920, 1080), "0 = küçültme yok");
        assert_eq!(target_size(800, 600, 1568), (800, 600), "büyütme yok");
        assert_eq!(target_size(4000, 1, 100), (100, 1), "en küçük kenar en az 1");
    }

    #[test]
    fn area_average_is_exact_for_2x2_blocks() {
        // 4x2 → 2x1: her hedef piksel 2x2 bloğun ortalamasıdır.
        let mut src = vec![0u8; 4 * 2 * 4];
        let put = |v: &mut Vec<u8>, x: usize, y: usize, c: [u8; 4]| v[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4].copy_from_slice(&c);
        put(&mut src, 0, 0, [0, 0, 0, 255]);
        put(&mut src, 1, 0, [100, 0, 0, 255]);
        put(&mut src, 0, 1, [200, 0, 0, 255]);
        put(&mut src, 1, 1, [100, 40, 0, 255]);
        put(&mut src, 2, 0, [255, 255, 255, 255]);
        put(&mut src, 3, 0, [255, 255, 255, 255]);
        put(&mut src, 2, 1, [255, 255, 255, 255]);
        put(&mut src, 3, 1, [255, 255, 255, 255]);
        let out = resize_area(&src, 4, 2, 2, 1);
        assert_eq!(out.len(), 2 * 4);
        assert_eq!(&out[0..4], &[100, 10, 0, 255]); // (0+100+200+100)/4, 40/4
        assert_eq!(&out[4..8], &[255, 255, 255, 255]);
    }

    #[test]
    fn downscale_keeps_flat_color_and_size() {
        let (w, h) = (300u32, 200u32);
        let src: Vec<u8> = (0..w * h).flat_map(|_| [10u8, 20, 30, 255]).collect();
        let (nw, nh, out) = downscale(&src, w, h, 100);
        assert_eq!((nw, nh), (100, 67));
        assert_eq!(out.len(), (nw * nh * 4) as usize);
        assert!(out.chunks_exact(4).all(|p| p == [10, 20, 30, 255]), "düz renk korunmalı");
        let (a, b, same) = downscale(&src, w, h, 0);
        assert_eq!((a, b), (w, h));
        assert_eq!(same, src);
    }

    #[test]
    fn png_roundtrip() {
        let (w, h) = (3u32, 2u32);
        let src: Vec<u8> = (0..w * h).flat_map(|i| [i as u8 * 10, 50, 200, 255]).collect();
        let bytes = encode_png(&src, w, h).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let dec = png::Decoder::new(std::io::Cursor::new(&bytes));
        let mut rd = dec.read_info().unwrap();
        let mut buf = vec![0; rd.output_buffer_size().unwrap()];
        let info = rd.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (w, h));
        assert_eq!(&buf[..3], &[0, 50, 200]);
        assert_eq!(&buf[3..6], &[10, 50, 200]);
        assert!(encode_png(&src[..5], w, h).is_err());
    }

    #[test]
    fn jpeg_signature_size_and_quality() {
        let (w, h) = (64u32, 48u32);
        // Gürültülü ama belirli bir desen: kalite farkı boyuta yansır.
        let src: Vec<u8> = (0..w * h).flat_map(|i| [(i * 37 % 251) as u8, (i * 91 % 241) as u8, (i * 13 % 239) as u8, 255]).collect();
        let hi = encode_jpeg(&src, w, h, 95).unwrap();
        let lo = encode_jpeg(&src, w, h, 10).unwrap();
        assert_eq!(&hi[..2], &[0xFF, 0xD8]);
        assert_eq!(&hi[hi.len() - 2..], &[0xFF, 0xD9]);
        assert!(lo.len() < hi.len(), "düşük kalite daha küçük olmalı: {} < {}", lo.len(), hi.len());
        assert!(encode_jpeg(&src[..5], w, h, 80).is_err());
        assert_eq!(Format::parse("JPG"), Some(Format::Jpeg));
        assert_eq!(Format::parse("jpeg").unwrap().mime(), "image/jpeg");
        assert_eq!(Format::parse("png").unwrap().ext(), "png");
        assert_eq!(Format::parse("webp"), None);
    }

    #[test]
    fn cleanup_deletes_only_old_img_png() {
        let dir = std::env::temp_dir().join(format!("orkestra-hands-test-clean-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("img-1-1.png");
        let new = dir.join("img-2-2.png");
        let other = dir.join("notlar.txt");
        let other_png = dir.join("baska.png");
        for p in [&old, &new, &other, &other_png] {
            std::fs::write(p, b"x").unwrap();
        }
        let two_hours_ago = SystemTime::now() - Duration::from_secs(7200);
        for p in [&old, &other, &other_png] {
            std::fs::File::options().write(true).open(p).unwrap().set_modified(two_hours_ago).unwrap();
        }
        assert_eq!(cleanup_old(&dir, 0), 0, "0 = silme yok");
        assert!(old.exists());
        assert_eq!(cleanup_old(&dir, 3600), 1);
        assert!(!old.exists(), "eski img dosyası silinmeli");
        assert!(new.exists(), "yeni dosya kalmalı");
        assert!(other.exists() && other_png.exists(), "img-*.png dışındakilere dokunulmaz");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_png_names_file() {
        let dir = std::env::temp_dir().join(format!("orkestra-hands-test-write-{}", std::process::id()));
        let p = write_png(&dir, 7, b"abc").unwrap();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("img-7-") && name.ends_with(".png"), "{name}");
        assert_eq!(std::fs::read(&p).unwrap(), b"abc");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn digest_differs_on_content_and_size() {
        let a = vec![0u8; 16];
        let mut b = a.clone();
        b[3] = 1;
        assert_ne!(digest(&a, 2, 2), digest(&b, 2, 2));
        assert_ne!(digest(&a, 2, 2), digest(&a, 1, 4));
        assert_eq!(digest(&a, 2, 2), digest(&a, 2, 2));
    }
}
