//! Small helpers: Orkestra home, time stamps, UTF-8 safe cuts, hashes, base64.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// `ORKESTRA_HOME`, else the config folder + `Orkestra` (same rule as the command line).
pub fn home() -> PathBuf {
    if let Some(h) = std::env::var_os("ORKESTRA_HOME") {
        return PathBuf::from(h);
    }
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("Orkestra")
}

/// The user's home folder (for `~` in rule file links and `{home}` in the kit file).
pub fn user_home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(std::env::temp_dir)
}

fn civil(days: i64) -> (i64, u32, u32) {
    // Howard Hinnant's days-from-civil inverse.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn parts() -> (i64, u32, u32, u64, u64, u64, u32) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs() as i64;
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400) as u64;
    (y, m, d, rem / 3600, (rem / 60) % 60, rem % 60, now.subsec_millis())
}

/// ISO 8601 UTC time stamp, e.g. `2026-12-20T10:11:12.345Z`.
pub fn now_iso() -> String {
    let (y, m, d, hh, mm, ss, ms) = parts();
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{ms:03}Z")
}

/// File-name safe time stamp, e.g. `2026-12-20T10-11-12-345Z`.
pub fn now_file() -> String {
    let (y, m, d, hh, mm, ss, ms) = parts();
    format!("{y:04}-{m:02}-{d:02}T{hh:02}-{mm:02}-{ss:02}-{ms:03}Z")
}

/// Largest index <= `i` that is a char boundary.
pub fn floor_boundary(s: &str, i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    let mut i = i;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Smallest index >= `i` that is a char boundary.
pub fn ceil_boundary(s: &str, i: usize) -> usize {
    if i >= s.len() {
        return s.len();
    }
    let mut i = i;
    while !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Cut a line at `max` bytes (UTF-8 safe) and mark the cut.
pub fn cut_line(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let end = floor_boundary(s, max);
    format!("{}… [satır {} bayt; kesildi]", &s[..end], s.len())
}

/// FNV-1a 64 bit.
pub fn fnv64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Standard base64 (for OSC 7501 title and msg fields).
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Standard base64 decode (padding and line breaks allowed); None on a bad character.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// What an image file is, from its first bytes: (extension, (width, height) when the header says so).
/// png, jpeg, gif and webp; None for anything else.
pub fn image_info(b: &[u8]) -> Option<(&'static str, Option<(u32, u32)>)> {
    if b.len() >= 24 && b.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        let w = u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
        let h = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
        return Some(("png", (w > 0 && h > 0).then_some((w, h))));
    }
    if b.starts_with(&[0xff, 0xd8]) {
        // Walk the segments to the first start-of-frame marker.
        let mut i = 2;
        while i + 9 < b.len() {
            if b[i] != 0xff {
                i += 1;
                continue;
            }
            let m = b[i + 1];
            if m == 0xff {
                i += 1;
                continue;
            }
            if (0xc0..=0xcf).contains(&m) && !matches!(m, 0xc4 | 0xc8 | 0xcc) {
                let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
                let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
                return Some(("jpg", (w > 0 && h > 0).then_some((w, h))));
            }
            let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
            i += 2 + len.max(2);
        }
        return Some(("jpg", None));
    }
    if b.len() >= 10 && (b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a")) {
        return Some(("gif", Some((u16::from_le_bytes([b[6], b[7]]) as u32, u16::from_le_bytes([b[8], b[9]]) as u32))));
    }
    if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return Some(("webp", None));
    }
    None
}

/// Resolve `p` against `cwd` (absolute stays absolute; `~` is the user's home).
pub fn resolve(cwd: &Path, p: &str) -> PathBuf {
    let p = p.trim();
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        return user_home().join(rest);
    }
    let pb = PathBuf::from(p);
    if pb.is_absolute() { pb } else { cwd.join(pb) }
}

/// Display form of a path: forward slashes.
pub fn show(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// Small deterministic random generator (splitmix64), for the bench.
pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next() % n as u64) as usize }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
    #[test]
    fn base64_round_trips() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foobar", &[0u8, 255, 128, 7, 9, 250]] {
            assert_eq!(base64_decode(&base64(data)).unwrap(), data);
        }
        assert!(base64_decode("a$b").is_none());
    }
    #[test]
    fn image_header_sizes() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        assert_eq!(image_info(&png), Some(("png", Some((640, 480)))));
        // JPEG: SOI, an APP0 segment of 4 bytes, then SOF0 (height 300, width 700).
        let jpg = [0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x01, 0x2c, 0x02, 0xbc, 0x03];
        assert_eq!(image_info(&jpg), Some(("jpg", Some((700, 300)))));
        assert_eq!(image_info(b"GIF89a\x0a\x00\x14\x00xxxx"), Some(("gif", Some((10, 20)))));
        assert_eq!(image_info(b"hello world, not an image"), None);
    }
    #[test]
    fn civil_known_day() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_807), (2026, 12, 20));
    }
    #[test]
    fn cut_is_utf8_safe() {
        let s = "ğğğğ"; // 2 bytes each
        assert!(cut_line(s, 3).starts_with("ğ…"));
    }
}
