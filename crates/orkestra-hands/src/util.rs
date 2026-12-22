//! Komut parametresi okuyucuları (bütün işleyiciler ortak kullanır).

use crate::protocol::{HResult, HandsError};
use serde_json::Value;

pub fn p_str<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

pub fn need_str<'a>(p: &'a Value, k: &str) -> HResult<&'a str> {
    p_str(p, k).ok_or_else(|| HandsError::bad_params(format!("`{k}` alanı gerekli.")))
}

pub fn p_i64(p: &Value, k: &str) -> Option<i64> {
    p.get(k).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f.round() as i64)))
}

pub fn need_i64(p: &Value, k: &str) -> HResult<i64> {
    p_i64(p, k).ok_or_else(|| HandsError::bad_params(format!("`{k}` alanı (sayı) gerekli.")))
}

pub fn p_u64(p: &Value, k: &str) -> Option<u64> {
    p.get(k).and_then(Value::as_u64)
}

pub fn p_bool(p: &Value, k: &str) -> Option<bool> {
    p.get(k).and_then(Value::as_bool)
}

pub fn p_f64(p: &Value, k: &str) -> Option<f64> {
    p.get(k).and_then(Value::as_f64)
}

/// FNV-1a 64 bit: ekran görüntüsü "değişmedi" denetimi için hızlı özet.
pub fn fnv64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub fn sleep_ms(ms: u64) {
    if ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}
