//! Cevaba gömülü önizleme (`inline`): arayüzün görüntü baytı okuyacak başka yolu yoktur (sunucuda yalnız
//! `/v1/invoke` ve `/v1/ws` var). `inline: true` iken cevaba küçültülmüş PNG `data_url` eklenir.
//!
//! - `inline_max_edge` (16..=1600, varsayılan 512): uzun kenar bundan büyükse oranla küçültülür, büyütülmez.
//! - Tavan [`MAX_DATA_URL`]: aşarsa `data_url` yok, `inline_skipped: "too_big"`.
//! - Önizleme her zaman PNG'dir. `inline` yoksa cevaba hiçbir anahtar eklenmez.
//!
//! base64 burada std ile yazılır: paketin bağımlılık kuralı yeni bağımlılığı yasaklar (Cargo.toml).

use crate::error::MediaError;
use image::RgbaImage;
use serde_json::{Map, Value, json};

/// `data_url` yazısının en çok uzunluğu (karakter = bayt): 2 MB.
pub const MAX_DATA_URL: usize = 2 * 1024 * 1024;
pub const DEFAULT_EDGE: u32 = 512;
pub const MIN_EDGE: u32 = 16;
pub const MAX_EDGE: u32 = 1600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inline {
    pub max_edge: u32,
}

/// Parametrelerden: `inline` true değilse None. Defter şeması da denetler; burası ikinci denetimdir.
pub fn from_params(params: &Value) -> Result<Option<Inline>, MediaError> {
    let on = match params.get("inline") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(MediaError::bad_params("inline true ya da false olmalı")),
    };
    let edge = match params.get("inline_max_edge") {
        None | Some(Value::Null) => DEFAULT_EDGE,
        Some(v) => match v.as_u64() {
            Some(n) if (MIN_EDGE as u64..=MAX_EDGE as u64).contains(&n) => n as u32,
            _ => return Err(MediaError::bad_params(format!("inline_max_edge {MIN_EDGE} ile {MAX_EDGE} arasında tam sayı olmalı ({v} verildi)"))),
        },
    };
    Ok(on.then_some(Inline { max_edge: edge }))
}

/// Küçültülmüş boy: uzun kenar `max_edge`'i geçiyorsa oran korunur, yuvarlanır, en az 1.
pub fn fit(w: u32, h: u32, max_edge: u32) -> (u32, u32) {
    let long = w.max(h);
    if long <= max_edge || long == 0 {
        return (w.max(1), h.max(1));
    }
    let s = max_edge as f64 / long as f64;
    (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1))
}

/// Standart base64 (RFC 4648, dolgu `=` ile).
pub fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Görüntünün önizlemesi: `Ok(data_url)` ya da `Err("too_big")`. `cap` sınamada küçük verilebilir.
pub fn data_url(img: &RgbaImage, max_edge: u32, cap: usize) -> Result<Result<String, &'static str>, MediaError> {
    let (w, h) = fit(img.width(), img.height(), max_edge);
    let small;
    let src = if (w, h) == img.dimensions() {
        img
    } else {
        small = image::imageops::resize(img, w, h, image::imageops::FilterType::Triangle);
        &small
    };
    let mut buf = std::io::Cursor::new(Vec::new());
    src.write_to(&mut buf, image::ImageFormat::Png).map_err(|e| MediaError::new("image_write", format!("önizleme kodlanamadı: {e}")))?;
    let bytes = buf.into_inner();
    let len = "data:image/png;base64,".len() + bytes.len().div_ceil(3) * 4;
    if len > cap {
        return Ok(Err("too_big"));
    }
    Ok(Ok(format!("data:image/png;base64,{}", base64(&bytes))))
}

/// Cevap nesnesine `data_url` ya da `inline_skipped` ekler.
pub fn attach(obj: &mut Map<String, Value>, img: &RgbaImage, opt: Inline) -> Result<(), MediaError> {
    match data_url(img, opt.max_edge, MAX_DATA_URL)? {
        Ok(u) => obj.insert("data_url".into(), json!(u)),
        Err(why) => obj.insert("inline_skipped".into(), json!(why)),
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_rfc_vectors() {
        // RFC 4648 §10.
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o, "{i}");
        }
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn fit_keeps_the_ratio_and_never_grows() {
        assert_eq!(fit(1275, 1650, 512), (396, 512));
        assert_eq!(fit(298, 421, 160), (113, 160));
        assert_eq!(fit(100, 50, 512), (100, 50));
        assert_eq!(fit(4000, 1, 16), (16, 1));
    }

    #[test]
    fn params_default_off_edge_512_and_bounds() {
        assert_eq!(from_params(&json!({})).unwrap(), None);
        assert_eq!(from_params(&json!({"inline": false, "inline_max_edge": 100})).unwrap(), None);
        assert_eq!(from_params(&json!({"inline": true})).unwrap(), Some(Inline { max_edge: 512 }));
        assert_eq!(from_params(&json!({"inline": true, "inline_max_edge": 1600})).unwrap(), Some(Inline { max_edge: 1600 }));
        for bad in [json!({"inline": true, "inline_max_edge": 1601}), json!({"inline": true, "inline_max_edge": 8}), json!({"inline": "yes"})] {
            assert_eq!(from_params(&bad).unwrap_err().code, "bad_params", "{bad}");
        }
    }

    #[test]
    fn a_small_cap_skips_and_a_normal_one_gives_a_png() {
        let img = RgbaImage::from_pixel(40, 20, image::Rgba([10, 20, 30, 255]));
        let u = data_url(&img, 512, MAX_DATA_URL).unwrap().unwrap();
        assert!(u.starts_with("data:image/png;base64,iVBORw0KGgo"), "{u}");
        assert_eq!(data_url(&img, 512, 30).unwrap(), Err("too_big"));
    }
}
