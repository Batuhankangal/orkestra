//! Koordinat çevirisi (saf fonksiyonlar; Windows'a ya da arka uca dokunmaz).
//!
//! Üç koordinat uzayı vardır:
//! - görüntü pikseli: modele verilen (küçültülmüş) görüntünün pikseli; sol üst (0,0);
//! - ekran pikseli: bir ekranın kendi fiziksel pikseli (`screen:N`, dönük ekranda dik boyutla);
//! - fiziksel sanal masaüstü pikseli: arka ucun kullandığı tek uzay (birincil ekranın sol üstü (0,0),
//!   soldaki ve üstteki ekranlarda negatif olabilir).
//!
//! Yuvarlama kuralı (görüntü → fiziksel): görüntü pikselinin MERKEZİ (`ix + 0.5`) fiziksel boyuta
//! oranlanır ve aşağı yuvarlanır: `px = floor((2*ix + 1) * phys_w / (2 * img_w))`. Küçültme yoksa sonuç `ix`'e
//! eşittir; küçültme varsa tıklama, görüntü pikselinin kapladığı fiziksel alanın ortasına düşer. Görüntü
//! sınırının dışındaki koordinat hatadır (`out_of_image`); sessizce kenara çekilmez.

use crate::backend::{Rect, ScreenInfo};
use crate::engine::ImageMeta;
use crate::protocol::{HResult, HandsError};

fn bad_image() -> HandsError {
    HandsError::new("bad_image", "Görüntü kaydında boyut sıfır; bu görüntüden koordinat çevrilemez.")
}

/// Bir eksendeki merkez yuvarlamalı oran. `i` görüntü pikseli, `img` görüntü boyutu, `phys` fiziksel boyut.
fn scale_center(i: i64, img: u32, phys: u32) -> i64 {
    (2 * i + 1) * phys as i64 / (2 * img as i64)
}

/// Görüntü pikselini (modelin gördüğü) fiziksel sanal masaüstü pikseline çevirir.
pub fn image_to_physical(m: &ImageMeta, ix: i64, iy: i64) -> HResult<(i32, i32)> {
    if m.img_w == 0 || m.img_h == 0 || m.phys_w == 0 || m.phys_h == 0 {
        return Err(bad_image());
    }
    if ix < 0 || iy < 0 || ix >= m.img_w as i64 || iy >= m.img_h as i64 {
        return Err(HandsError::new(
            "out_of_image",
            format!("({ix}, {iy}) noktası {} görüntüsünün dışında; görüntü {}x{} pikseldir.", m.id, m.img_w, m.img_h),
        ));
    }
    let px = scale_center(ix, m.img_w, m.phys_w);
    let py = scale_center(iy, m.img_h, m.phys_h);
    Ok((m.origin.0 + px as i32, m.origin.1 + py as i32))
}

/// Ekranın kendi fiziksel pikselini (`screen:N`) sanal masaüstü pikseline çevirir.
pub fn screen_to_physical(s: &ScreenInfo, x: i64, y: i64) -> HResult<(i32, i32)> {
    if x < 0 || y < 0 || x >= s.rect.w as i64 || y >= s.rect.h as i64 {
        return Err(HandsError::new(
            "out_of_screen",
            format!("({x}, {y}) noktası {} ekranının dışında; ekran {}x{} pikseldir.", s.id, s.rect.w, s.rect.h),
        ));
    }
    Ok((s.rect.x + x as i32, s.rect.y + y as i32))
}

/// Ters yön: fiziksel nokta görüntünün içindeyse görüntü pikseli (aşağı yuvarlanır), değilse `None`.
pub fn physical_to_image(m: &ImageMeta, px: i32, py: i32) -> Option<(i64, i64)> {
    if m.img_w == 0 || m.img_h == 0 || m.phys_w == 0 || m.phys_h == 0 {
        return None;
    }
    let (dx, dy) = ((px - m.origin.0) as i64, (py - m.origin.1) as i64);
    if dx < 0 || dy < 0 || dx >= m.phys_w as i64 || dy >= m.phys_h as i64 {
        return None;
    }
    Some((dx * m.img_w as i64 / m.phys_w as i64, dy * m.img_h as i64 / m.phys_h as i64))
}

/// Görüntü dikdörtgenini (x, y, w, h görüntü pikseli) kapsayan fiziksel dikdörtgen: sol üst aşağı, sağ alt
/// yukarı yuvarlanır, yani bölge hiç küçülmez. Görüntü dışına taşan ya da boyutu sıfır olan bölge hatadır.
pub fn image_rect_to_physical(m: &ImageMeta, x: i64, y: i64, w: i64, h: i64) -> HResult<Rect> {
    if m.img_w == 0 || m.img_h == 0 || m.phys_w == 0 || m.phys_h == 0 {
        return Err(bad_image());
    }
    if w <= 0 || h <= 0 {
        return Err(HandsError::bad_params("Bölgenin genişliği ve yüksekliği sıfırdan büyük olmalı."));
    }
    if x < 0 || y < 0 || x + w > m.img_w as i64 || y + h > m.img_h as i64 {
        return Err(HandsError::new(
            "out_of_image",
            format!("Bölge ({x}, {y}, {w}x{h}) {} görüntüsünün dışına taşıyor; görüntü {}x{} pikseldir.", m.id, m.img_w, m.img_h),
        ));
    }
    let (iw, ih, pw, ph) = (m.img_w as i64, m.img_h as i64, m.phys_w as i64, m.phys_h as i64);
    let x0 = x * pw / iw;
    let y0 = y * ph / ih;
    let x1 = (((x + w) * pw + iw - 1) / iw).min(pw);
    let y1 = (((y + h) * ph + ih - 1) / ih).min(ph);
    Ok(Rect::new(m.origin.0 + x0 as i32, m.origin.1 + y0 as i32, (x1 - x0) as i32, (y1 - y0) as i32))
}

/// Fiziksel noktayı içeren ekran (yoksa `None`).
pub fn screen_of_point(screens: &[ScreenInfo], x: i32, y: i32) -> Option<&ScreenInfo> {
    screens.iter().find(|s| s.rect.contains(x, y))
}

/// Ekran listesinin sanal masaüstü sınırı (en küçük kapsayan dikdörtgen).
pub fn virtual_bounds(screens: &[ScreenInfo]) -> Rect {
    if screens.is_empty() {
        return Rect::default();
    }
    let l = screens.iter().map(|s| s.rect.x).min().unwrap_or(0);
    let t = screens.iter().map(|s| s.rect.y).min().unwrap_or(0);
    let r = screens.iter().map(|s| s.rect.right()).max().unwrap_or(0);
    let b = screens.iter().map(|s| s.rect.bottom()).max().unwrap_or(0);
    Rect::new(l, t, r - l, b - t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(origin: (i32, i32), phys: (u32, u32), img: (u32, u32)) -> ImageMeta {
        ImageMeta { id: "img-1".into(), path: String::new(), origin, phys_w: phys.0, phys_h: phys.1, img_w: img.0, img_h: img.1, target: "desktop".into(), mime: "image/png" }
    }

    struct Row {
        name: &'static str,
        origin: (i32, i32),
        phys: (u32, u32),
        img: (u32, u32),
        p: (i64, i64),
        want: Result<(i32, i32), &'static str>,
    }

    /// Beklenen değerler kod yazılmadan önce elle hesaplandı (formül: floor((2i+1)*phys/(2*img)) + origin).
    #[test]
    fn image_to_physical_table() {
        let rows = [
            Row { name: "tek ekran sol üst", origin: (0, 0), phys: (1920, 1080), img: (1920, 1080), p: (0, 0), want: Ok((0, 0)) },
            Row { name: "tek ekran orta", origin: (0, 0), phys: (1920, 1080), img: (1920, 1080), p: (960, 540), want: Ok((960, 540)) },
            Row { name: "tek ekran son piksel", origin: (0, 0), phys: (1920, 1080), img: (1920, 1080), p: (1919, 1079), want: Ok((1919, 1079)) },
            Row { name: "sağ kenar dışı", origin: (0, 0), phys: (1920, 1080), img: (1920, 1080), p: (1920, 0), want: Err("out_of_image") },
            Row { name: "alt kenar dışı", origin: (0, 0), phys: (1920, 1080), img: (1920, 1080), p: (0, 1080), want: Err("out_of_image") },
            Row { name: "negatif görüntü koordinatı", origin: (0, 0), phys: (1920, 1080), img: (1920, 1080), p: (-1, 5), want: Err("out_of_image") },
            Row { name: "ikinci ekran sağda", origin: (1920, 0), phys: (1280, 1024), img: (1280, 1024), p: (10, 20), want: Ok((1930, 20)) },
            Row { name: "sol ekran negatif sol üst", origin: (-1280, 0), phys: (1280, 1024), img: (1280, 1024), p: (0, 0), want: Ok((-1280, 0)) },
            Row { name: "sol ekran son piksel", origin: (-1280, 0), phys: (1280, 1024), img: (1280, 1024), p: (1279, 1023), want: Ok((-1, 1023)) },
            Row { name: "sol üst ekran negatif y", origin: (-1280, -300), phys: (1280, 1024), img: (1280, 1024), p: (5, 0), want: Ok((-1275, -300)) },
            Row { name: "%150 ölçek 2560x1440, küçültülmüş orta", origin: (0, 0), phys: (2560, 1440), img: (1568, 882), p: (784, 441), want: Ok((1280, 720)) },
            Row { name: "küçültülmüş sol üst", origin: (0, 0), phys: (1920, 1080), img: (1568, 882), p: (0, 0), want: Ok((0, 0)) },
            Row { name: "küçültülmüş son piksel", origin: (0, 0), phys: (1920, 1080), img: (1568, 882), p: (1567, 881), want: Ok((1919, 1079)) },
            Row { name: "yarı küçültme merkezi", origin: (0, 0), phys: (1920, 1080), img: (960, 540), p: (100, 50), want: Ok((201, 101)) },
            Row { name: "dönük ekran (dik 1080x1920)", origin: (1920, -420), phys: (1080, 1920), img: (1080, 1920), p: (540, 960), want: Ok((2460, 540)) },
            Row { name: "dönük ekran küçültülmüş son piksel", origin: (0, 0), phys: (1080, 1920), img: (540, 960), p: (539, 959), want: Ok((1079, 1919)) },
            Row { name: "bölge yakalama son piksel", origin: (500, 300), phys: (400, 300), img: (400, 300), p: (399, 299), want: Ok((899, 599)) },
            Row { name: "iki ekranlı masaüstü, yarı küçültme sol üst", origin: (-1280, 0), phys: (3200, 1080), img: (1600, 540), p: (0, 0), want: Ok((-1279, 1)) },
            Row { name: "iki ekranlı masaüstü son piksel", origin: (-1280, 0), phys: (3200, 1080), img: (1600, 540), p: (1599, 539), want: Ok((1919, 1079)) },
            Row { name: "sıfır boyutlu görüntü", origin: (0, 0), phys: (1920, 1080), img: (0, 0), p: (0, 0), want: Err("bad_image") },
        ];
        assert!(rows.len() >= 12);
        for r in &rows {
            let got = image_to_physical(&meta(r.origin, r.phys, r.img), r.p.0, r.p.1);
            match (&got, &r.want) {
                (Ok(g), Ok(w)) => assert_eq!(g, w, "satır: {}", r.name),
                (Err(g), Err(w)) => assert_eq!(&g.code, w, "satır: {}", r.name),
                _ => panic!("satır: {}: beklenen {:?}, gelen {:?}", r.name, r.want, got),
            }
        }
    }

    fn screen(id: &str, rect: Rect) -> ScreenInfo {
        ScreenInfo { id: id.into(), name: id.into(), rect, scale: 1.0, rotation: 0, primary: id == "screen:0" }
    }

    #[test]
    fn screen_to_physical_table() {
        let s1 = screen("screen:1", Rect::new(-1280, 0, 1280, 1024));
        assert_eq!(screen_to_physical(&s1, 0, 0).unwrap(), (-1280, 0));
        assert_eq!(screen_to_physical(&s1, 1279, 1023).unwrap(), (-1, 1023));
        assert_eq!(screen_to_physical(&s1, 1280, 0).unwrap_err().code, "out_of_screen");
        assert_eq!(screen_to_physical(&s1, 0, -1).unwrap_err().code, "out_of_screen");
        let dik = screen("screen:2", Rect::new(1920, -420, 1080, 1920));
        assert_eq!(screen_to_physical(&dik, 540, 960).unwrap(), (2460, 540));
    }

    #[test]
    fn physical_to_image_table() {
        let m = meta((0, 0), (1920, 1080), (960, 540));
        assert_eq!(physical_to_image(&m, 201, 101), Some((100, 50)));
        assert_eq!(physical_to_image(&m, 1919, 1079), Some((959, 539)));
        assert_eq!(physical_to_image(&m, 1920, 0), None);
        let sol = meta((-1280, 0), (1280, 1024), (1280, 1024));
        assert_eq!(physical_to_image(&sol, -1, 1023), Some((1279, 1023)));
        assert_eq!(physical_to_image(&sol, 0, 0), None);
    }

    #[test]
    fn rect_to_physical_rounds_outward() {
        let m = meta((10, 20), (1920, 1080), (960, 540));
        // 100,50 200x100 görüntü pikseli; oran 2: fiziksel 200,100 400x200 (+ başlangıç).
        assert_eq!(image_rect_to_physical(&m, 100, 50, 200, 100).unwrap(), Rect::new(210, 120, 400, 200));
        // Küçültme 1568'e: 1 piksellik bölge en az 1 piksel fiziksel alan kaplar ve aşağı/yukarı yuvarlanır.
        let k = meta((0, 0), (1920, 1080), (1568, 882));
        let r = image_rect_to_physical(&k, 1, 1, 1, 1).unwrap();
        assert_eq!(r, Rect::new(1, 1, 2, 2)); // x0=floor(1920/1568)=1, x1=ceil(2*1920/1568)=3
        assert_eq!(image_rect_to_physical(&k, 0, 0, 1568, 882).unwrap(), Rect::new(0, 0, 1920, 1080));
        assert_eq!(image_rect_to_physical(&k, 1500, 0, 100, 10).unwrap_err().code, "out_of_image");
        assert_eq!(image_rect_to_physical(&k, 0, 0, 0, 10).unwrap_err().code, "bad_params");
    }

    #[test]
    fn virtual_bounds_unions_screens() {
        let a = screen("screen:0", Rect::new(0, 0, 1920, 1080));
        let b = screen("screen:1", Rect::new(-1280, -100, 1280, 1024));
        assert_eq!(virtual_bounds(&[a.clone(), b.clone()]), Rect::new(-1280, -100, 3200, 1180));
        assert_eq!(screen_of_point(&[a.clone(), b.clone()], -5, 0).map(|s| s.id.as_str()), Some("screen:1"));
        assert!(screen_of_point(&[a, b], 5000, 0).is_none());
    }
}
