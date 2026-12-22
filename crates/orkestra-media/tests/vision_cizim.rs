//! Çizim sınamaları (model gerekmez): Türkçe büyük-küçük harf, yazı tipi glif denetimi, yedi Türkçe harfin
//! çizilen piksel özellikleri. Yazı tipleri `C:/Windows/Fonts`'tan okunur (depoya yazı tipi konmaz).

use image::{Rgba, RgbaImage};
use orkestra_media::vision::{self, LoadedFont, draw, tr_lower, tr_upper};
use std::path::Path;

fn arial() -> LoadedFont {
    LoadedFont::load(Path::new("C:/Windows/Fonts/arial.ttf")).expect("C:/Windows/Fonts/arial.ttf")
}

fn render(f: &LoadedFont, text: &str, size: f32) -> RgbaImage {
    let mut img = RgbaImage::from_pixel(400, 140, Rgba([255, 255, 255, 255]));
    draw::draw_text(&mut img, &f.font, size, [0, 0, 0], 20.0, 100.0, text);
    img
}

/// Mürekkep satırları (koyu piksel taşıyan satır numaraları).
fn ink_rows(img: &RgbaImage) -> Vec<u32> {
    (0..img.height()).filter(|&y| (0..img.width()).any(|x| img.get_pixel(x, y)[0] < 128)).collect()
}

/// Mürekkep satırlarının kaç ayrı parçaya bölündüğü (nokta, şapka ve çengel ayrı parça verir).
fn row_groups(rows: &[u32]) -> usize {
    if rows.is_empty() {
        return 0;
    }
    1 + rows.windows(2).filter(|w| w[1] > w[0] + 1).count()
}

#[test]
fn turkish_case_is_by_hand() {
    assert_eq!(tr_upper("içli ığ"), "İÇLİ IĞ");
    assert_eq!(tr_lower("İI"), "iı");
    assert_eq!(tr_upper("çğıiöşü"), "ÇĞIİÖŞÜ");
    assert_eq!(tr_lower("ÇĞIİÖŞÜ"), "çğıiöşü");
    assert_eq!(tr_lower(&tr_upper("ılık şiş göğüs")), "ılık şiş göğüs");
    // Standart dönüşüm Türkçeyi bozar (tr_* bunu kullanmadığı için doğru).
    assert_eq!("i".to_uppercase(), "I");
    assert_ne!("i".to_uppercase(), tr_upper("i"));
}

#[test]
fn arial_has_every_turkish_letter_and_the_check_passes() {
    let f = arial();
    assert!(f.missing_chars("çğıİöşüÇĞIiÖŞÜ âÂ").is_empty());
    f.check(draw::TURKISH).unwrap();
    let face = ttf_parser::Face::parse(&f.data, 0).unwrap();
    for c in draw::TURKISH.chars() {
        assert!(face.glyph_index(c).is_some_and(|g| g.0 != 0), "{c}");
    }
}

#[test]
fn a_font_without_turkish_letters_gives_glyph_missing() {
    let p = Path::new("C:/Windows/Fonts/marlett.ttf");
    let data = std::fs::read(p).expect("marlett.ttf");
    let face = ttf_parser::Face::parse(&data, 0).unwrap();
    // Önce doğrula: marlett 'ı' için glif taşımıyor (yok ya da glif 0).
    assert!(face.glyph_index('ı').is_none_or(|g| g.0 == 0), "marlett 'ı' taşıyor; başka yazı tipi seçilmeli");
    let f = LoadedFont::load(p).unwrap();
    assert!(f.missing_chars("ı").contains(&'ı'));
    let e = f.check("kış").unwrap_err();
    assert_eq!(e.code, "glyph_missing");
    assert!(e.message.contains("'ı' (U+0131)"), "{}", e.message);
    // Seçim yolu: verilen yazı tipi harfi taşımıyorsa hata; kendiliğinden seçimde arial bulunur.
    assert_eq!(vision::choose_font(Some(p.to_str().unwrap()), "", "ışık").err().unwrap().code, "glyph_missing");
    assert!(vision::choose_font(None, "", "ışık").unwrap().path.ends_with("arial.ttf"));
    assert_eq!(vision::choose_font(None, p.to_str().unwrap(), "ı").err().unwrap().code, "glyph_missing", "media.font ayarı da denetlenir");
}

#[test]
fn the_seven_letters_draw_their_marks() {
    let f = arial();
    let size = 80.0;
    // (Türkçe harf, işaretsiz eşi): işaretli harfin mürekkebi farklı olmalı.
    for (tr, plain) in [('ç', 'c'), ('ş', 's'), ('Ç', 'C'), ('Ş', 'S')] {
        // Çengel taban çizgisinin altına iner.
        let a = draw::ink_box(&f.font, size, &tr.to_string()).unwrap();
        let b = draw::ink_box(&f.font, size, &plain.to_string()).unwrap();
        assert!(a.max_y > b.max_y + 5.0, "{tr}: çengel yok ({} vs {})", a.max_y, b.max_y);
    }
    for (tr, plain) in [('ğ', 'g'), ('ö', 'o'), ('ü', 'u'), ('Ğ', 'G'), ('Ö', 'O'), ('Ü', 'U'), ('İ', 'I')] {
        // Üst işaret: mürekkep daha yukarıdan başlar ve ayrı bir satır parçasıdır.
        let a = draw::ink_box(&f.font, size, &tr.to_string()).unwrap();
        let b = draw::ink_box(&f.font, size, &plain.to_string()).unwrap();
        assert!(a.min_y < b.min_y - 5.0, "{tr}: üst işaret yok");
        let ga = row_groups(&ink_rows(&render(&f, &tr.to_string(), size)));
        let gb = row_groups(&ink_rows(&render(&f, &plain.to_string(), size)));
        assert_eq!(ga, gb + 1, "{tr}: işaret ayrı parça değil ({ga} vs {gb})");
    }
    // Noktalı ve noktasız i: 'i' iki parça (nokta + gövde), 'ı' tek parça.
    assert_eq!(row_groups(&ink_rows(&render(&f, "i", size))), 2);
    assert_eq!(row_groups(&ink_rows(&render(&f, "ı", size))), 1);
    // Glif numaraları birbirinden ve 0'dan farklı.
    let mut ids: Vec<u16> = "çğıİöşüÇĞIiÖŞÜ".chars().map(|c| ab_glyph::Font::glyph_id(&f.font, c).0).collect();
    assert!(ids.iter().all(|&g| g != 0));
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 14);
}

#[test]
fn upper_lower_strings_draw_like_their_literals() {
    let f = arial();
    for (src, lit) in [("içli ığ", "İÇLİ IĞ"), ("şükrü öğün", "ŞÜKRÜ ÖĞÜN")] {
        let a = render(&f, &tr_upper(src), 40.0);
        let b = render(&f, lit, 40.0);
        assert!(a.pixels().eq(b.pixels()), "{src}");
        // std `to_uppercase` yalnız i/ı taşıyan dizgede farklı çizer.
        let c = render(&f, &src.to_uppercase(), 40.0);
        assert_eq!(!a.pixels().eq(c.pixels()), src.contains(['i', 'ı']), "{src}");
    }
    let low = render(&f, &tr_lower("İI"), 40.0);
    assert!(low.pixels().eq(render(&f, "iı", 40.0).pixels()));
    // Çizim kutusu boş değil ve yazının ilerleme genişliğiyle uyumlu.
    let mut img = RgbaImage::from_pixel(600, 120, Rgba([255, 255, 255, 255]));
    let r = draw::draw_text(&mut img, &f.font, 40.0, [10, 20, 30], 10.0, 80.0, "Çğıİöşü ÇĞIÖŞÜ").unwrap();
    let adv = draw::ink_box(&f.font, 40.0, "Çğıİöşü ÇĞIÖŞÜ").unwrap();
    assert!((r.w as f32 - (adv.max_x - adv.min_x)).abs() <= 2.0, "{r:?} {adv:?}");
    // Tam örtülen piksel tam yazı rengidir.
    assert!(img.pixels().any(|p| p[0] == 10 && p[1] == 20 && p[2] == 30));
}

#[test]
fn measured_size_and_color_round_trip() {
    let f = arial();
    let mut img = RgbaImage::from_pixel(500, 120, Rgba([250, 240, 200, 255]));
    let r = draw::draw_text(&mut img, &f.font, 48.0, [180, 20, 40], 30.0, 80.0, "ÇIKIŞ").unwrap();
    let st = draw::measure_style(&img, r.grow(8, 500, 120));
    assert!(st.ink_found);
    assert_eq!(st.background, [250, 240, 200]);
    assert!((0..3).all(|k| st.color[k].abs_diff([180, 20, 40][k]) <= 6), "{:?}", st.color);
    assert!(st.ink.x.abs_diff(r.x) <= 1 && st.ink.w.abs_diff(r.w) <= 2, "{:?} {:?}", st.ink, r);
    let size = draw::size_for_ink(&f.font, "ÇIKIŞ", st.ink.h);
    assert!((size - 48.0).abs() <= 2.5, "ölçülen boyut {size}");
}
