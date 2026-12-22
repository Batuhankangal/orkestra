//! Yazıyı yazı tipiyle çizme ve bulunan yazının biçimini ölçme.
//!
//! Yazı tipi seçimi: parametre `font` → ayar `media.font` → `C:/Windows/Fonts` içinden çizilecek bütün harfleri
//! taşıyan ilk aday (`AUTO_FONTS`). Depoya yazı tipi konmaz. Harf denetimi `ttf-parser` ile yapılır: cmap'te
//! karşılığı yoksa ya da glif numarası 0 ise `glyph_missing`.
//!
//! Biçim ölçümü (`measure_style`): kutu kenarındaki piksellerin ortancası zemin rengidir; zeminden en uzak
//! pikselin uzaklığının yarısını geçenler mürekkeptir; yazı rengi mürekkebin koyu çekirdeğinin (uzaklık ≥ %75)
//! ortancasıdır; mürekkep kutusu yazı boyutunu ve yerini verir. Yazı rengi zemine çok yakınsa (uzaklık < 64)
//! siyah ya da beyazdan zemine daha uzak olanı alınır.

use super::Rect;
use crate::error::MediaError;
use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
use image::{Rgba, RgbaImage};
use std::path::{Path, PathBuf};

pub const FONT_DIR: &str = "C:/Windows/Fonts";
pub const AUTO_FONTS: &[&str] = &["arial.ttf", "segoeui.ttf", "calibri.ttf", "tahoma.ttf", "verdana.ttf"];
/// Ölçüm sözleşmesinin yedi Türkçe harfi (büyükleriyle).
pub const TURKISH: &str = "çğıİöşüÇĞIiÖŞÜ";

/// Yüklü yazı tipi.
pub struct LoadedFont {
    pub path: PathBuf,
    pub data: Vec<u8>,
    pub font: FontVec,
}

impl LoadedFont {
    pub fn load(path: &Path) -> Result<LoadedFont, MediaError> {
        let data = std::fs::read(path).map_err(|e| MediaError::new("font_missing", format!("yazı tipi okunamadı: {} ({e})", path.display())))?;
        let font = FontVec::try_from_vec_and_index(data.clone(), 0).map_err(|e| MediaError::new("font_invalid", format!("{}: {e}", path.display())))?;
        ttf_parser::Face::parse(&data, 0).map_err(|e| MediaError::new("font_invalid", format!("{}: {e}", path.display())))?;
        Ok(LoadedFont { path: path.to_path_buf(), data, font })
    }

    /// Yazı tipinde karşılığı olmayan harfler (boşluk ve denetim karakterleri sayılmaz).
    pub fn missing_chars(&self, text: &str) -> Vec<char> {
        let face = ttf_parser::Face::parse(&self.data, 0).expect("parsed in load");
        let mut out: Vec<char> = Vec::new();
        for c in text.chars() {
            if c.is_whitespace() || c.is_control() {
                continue;
            }
            let ok = face.glyph_index(c).is_some_and(|g| g.0 != 0) && self.font.glyph_id(c).0 != 0;
            if !ok && !out.contains(&c) {
                out.push(c);
            }
        }
        out
    }

    /// Bütün harfler var mı; yoksa `glyph_missing`.
    pub fn check(&self, text: &str) -> Result<(), MediaError> {
        let m = self.missing_chars(text);
        if m.is_empty() {
            Ok(())
        } else {
            let list: String = m.iter().map(|c| format!("'{c}' (U+{:04X}) ", *c as u32)).collect();
            Err(MediaError::new("glyph_missing", format!("{} yazı tipinde şu harfler yok: {}— Türkçe harfleri taşıyan bir yazı tipi verin (font parametresi ya da media.font; örnek C:/Windows/Fonts/arial.ttf)", self.path.display(), list.trim_end())))
        }
    }
}

/// Yazı tipini seçer ve `text`'in bütün harflerini taşıdığını denetler.
pub fn choose_font(param: Option<&str>, setting: &str, text: &str) -> Result<LoadedFont, MediaError> {
    let given = param.map(str::trim).filter(|s| !s.is_empty()).or_else(|| Some(setting.trim()).filter(|s| !s.is_empty()));
    if let Some(p) = given {
        let f = LoadedFont::load(Path::new(p))?;
        f.check(text)?;
        return Ok(f);
    }
    let mut last = None;
    for name in AUTO_FONTS {
        let p = Path::new(FONT_DIR).join(name);
        if !p.is_file() {
            continue;
        }
        match LoadedFont::load(&p) {
            Ok(f) => match f.check(text) {
                Ok(()) => return Ok(f),
                Err(e) => last = Some(e),
            },
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| MediaError::new("font_missing", format!("{FONT_DIR} içinde aday yazı tipi yok ({}); font parametresi ya da media.font verin", AUTO_FONTS.join(", ")))))
}

/// Bulunan yazının ölçülen biçimi.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub color: [u8; 3],
    pub background: [u8; 3],
    /// Mürekkep kutusu (görüntü pikseli); mürekkep bulunamazsa ölçülen kutunun kendisi.
    pub ink: Rect,
    pub ink_found: bool,
}

fn dist(a: [u8; 3], b: [u8; 3]) -> u32 {
    (0..3).map(|c| a[c].abs_diff(b[c]) as u32).max().unwrap_or(0)
}

fn median(v: &mut [u8]) -> u8 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

fn rgb(p: &Rgba<u8>) -> [u8; 3] {
    [p[0], p[1], p[2]]
}

/// Kutudaki yazının rengi, zemini ve mürekkep kutusu.
pub fn measure_style(img: &RgbaImage, r: Rect) -> Style {
    let (w, h) = img.dimensions();
    let x0 = r.x.min(w.saturating_sub(1));
    let y0 = r.y.min(h.saturating_sub(1));
    let x1 = (r.x + r.w).min(w).max(x0 + 1);
    let y1 = (r.y + r.h).min(h).max(y0 + 1);
    let mut ch: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for y in y0..y1 {
        for x in x0..x1 {
            if x == x0 || y == y0 || x + 1 == x1 || y + 1 == y1 {
                let p = img.get_pixel(x, y);
                for c in 0..3 {
                    ch[c].push(p[c]);
                }
            }
        }
    }
    let bg = [median(&mut ch[0]), median(&mut ch[1]), median(&mut ch[2])];
    let mut maxd = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            maxd = maxd.max(dist(rgb(img.get_pixel(x, y)), bg));
        }
    }
    let rect = Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
    if maxd < 32 {
        return Style { color: contrast(bg), background: bg, ink: rect, ink_found: false };
    }
    let (mut ix0, mut iy0, mut ix1, mut iy1) = (u32::MAX, u32::MAX, 0, 0);
    let mut core: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for y in y0..y1 {
        for x in x0..x1 {
            let p = rgb(img.get_pixel(x, y));
            let d = dist(p, bg);
            if d * 2 > maxd {
                ix0 = ix0.min(x);
                iy0 = iy0.min(y);
                ix1 = ix1.max(x);
                iy1 = iy1.max(y);
            }
            if d * 4 >= maxd * 3 {
                for c in 0..3 {
                    core[c].push(p[c]);
                }
            }
        }
    }
    let mut color = [median(&mut core[0]), median(&mut core[1]), median(&mut core[2])];
    if dist(color, bg) < 64 {
        color = contrast(bg);
    }
    Style { color, background: bg, ink: Rect { x: ix0, y: iy0, w: ix1 - ix0 + 1, h: iy1 - iy0 + 1 }, ink_found: true }
}

/// Zemine en uzak olan siyah ya da beyaz.
pub fn contrast(bg: [u8; 3]) -> [u8; 3] {
    let lum = 0.299 * bg[0] as f32 + 0.587 * bg[1] as f32 + 0.114 * bg[2] as f32;
    if lum > 127.0 { [0, 0, 0] } else { [255, 255, 255] }
}

/// `#rrggbb` → renk.
pub fn parse_color(s: &str) -> Result<[u8; 3], MediaError> {
    let t = s.trim().trim_start_matches('#');
    if t.len() != 6 || !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(MediaError::bad_params(format!("color #rrggbb biçiminde olmalı: {s}")));
    }
    let v = |i: usize| u8::from_str_radix(&t[i..i + 2], 16).unwrap_or(0);
    Ok([v(0), v(2), v(4)])
}

/// Bir yazının mürekkep kutusu (taban çizgisi 0, başlangıç x 0'a göre; piksel) ve ilerleme genişliği.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkBox {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
    pub advance: f32,
}

fn layout(font: &FontVec, size: f32, text: &str) -> (Vec<ab_glyph::Glyph>, f32) {
    let sf = font.as_scaled(PxScale::from(size));
    let mut x = 0f32;
    let mut prev: Option<ab_glyph::GlyphId> = None;
    let mut out = Vec::new();
    for c in text.chars() {
        let id = font.glyph_id(c);
        if let Some(p) = prev {
            x += sf.kern(p, id);
        }
        out.push(id.with_scale_and_position(PxScale::from(size), point(x, 0.0)));
        x += sf.h_advance(id);
        prev = Some(id);
    }
    (out, x)
}

/// Yazının mürekkep kutusu (boş yazıda ya da mürekkepsiz yazıda `None`).
pub fn ink_box(font: &FontVec, size: f32, text: &str) -> Option<InkBox> {
    let (glyphs, adv) = layout(font, size, text);
    let mut b: Option<InkBox> = None;
    for g in glyphs {
        if let Some(o) = font.outline_glyph(g) {
            let r = o.px_bounds();
            b = Some(match b {
                None => InkBox { min_x: r.min.x, min_y: r.min.y, max_x: r.max.x, max_y: r.max.y, advance: adv },
                Some(k) => InkBox { min_x: k.min_x.min(r.min.x), min_y: k.min_y.min(r.min.y), max_x: k.max_x.max(r.max.x), max_y: k.max_y.max(r.max.y), advance: adv },
            });
        }
    }
    b
}

/// Ölçülen mürekkep yüksekliğine (`ink_h`) göre yazı boyutu: `reference` yazısının (bulunan yazı) bu yazı
/// tipindeki mürekkep yüksekliği `ink_h` olacak boyut.
pub fn size_for_ink(font: &FontVec, reference: &str, ink_h: u32) -> f32 {
    let probe = 100.0;
    match ink_box(font, probe, reference) {
        Some(b) if b.max_y - b.min_y > 0.5 => (probe * ink_h as f32 / (b.max_y - b.min_y)).max(1.0),
        _ => (ink_h as f32 * 1.35).max(1.0),
    }
}

/// `text`'i taban çizgisi (`x`, `baseline`) noktasından çizer; çizilen piksellerin kutusunu döner.
pub fn draw_text(img: &mut RgbaImage, font: &FontVec, size: f32, color: [u8; 3], x: f32, baseline: f32, text: &str) -> Option<Rect> {
    let (glyphs, _) = layout(font, size, text);
    let (w, h) = img.dimensions();
    let (mut bx0, mut by0, mut bx1, mut by1) = (u32::MAX, u32::MAX, 0u32, 0u32);
    for mut g in glyphs {
        g.position = point(g.position.x + x, g.position.y + baseline);
        let Some(o) = font.outline_glyph(g) else { continue };
        let r = o.px_bounds();
        o.draw(|gx, gy, cov| {
            let px = r.min.x as i64 + gx as i64;
            let py = r.min.y as i64 + gy as i64;
            if px < 0 || py < 0 || px >= w as i64 || py >= h as i64 || cov <= 0.0 {
                return;
            }
            let (px, py) = (px as u32, py as u32);
            let p = img.get_pixel_mut(px, py);
            let a = cov.min(1.0);
            for c in 0..3 {
                p[c] = (color[c] as f32 * a + p[c] as f32 * (1.0 - a)).round() as u8;
            }
            bx0 = bx0.min(px);
            by0 = by0.min(py);
            bx1 = bx1.max(px);
            by1 = by1.max(py);
        });
    }
    (bx0 != u32::MAX).then(|| Rect { x: bx0, y: by0, w: bx1 - bx0 + 1, h: by1 - by0 + 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_parse_and_contrast() {
        assert_eq!(parse_color("#ff8000").unwrap(), [255, 128, 0]);
        assert_eq!(parse_color("zz").unwrap_err().code, "bad_params");
        assert_eq!(contrast([250, 250, 250]), [0, 0, 0]);
        assert_eq!(contrast([10, 10, 40]), [255, 255, 255]);
    }

    #[test]
    fn style_of_a_dark_bar_on_white() {
        let mut img = RgbaImage::from_pixel(60, 30, Rgba([255, 255, 255, 255]));
        for y in 10..20 {
            for x in 15..45 {
                img.put_pixel(x, y, Rgba([200, 0, 0, 255]));
            }
        }
        let s = measure_style(&img, Rect { x: 5, y: 5, w: 50, h: 20 });
        assert!(s.ink_found);
        assert_eq!(s.background, [255, 255, 255]);
        assert_eq!(s.color, [200, 0, 0]);
        assert_eq!(s.ink, Rect { x: 15, y: 10, w: 30, h: 10 });
    }
}
