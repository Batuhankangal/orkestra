//! Tuş bileşimi çözümleyici: `"ctrl+shift+t"` → tarama kodlu tuş listesi.
//!
//! Tarama kodları PC/AT takımı 1'dir (`KEYEVENTF_SCANCODE`). Tarama kodu klavyenin FİZİKSEL konumudur:
//! `;` tuşu ABD düzeninde noktalı virgüldür, Türkçe Q düzeninde `ş` harfini yazar. Harf yazmak için
//! `pc.type` kullanılır; bileşim yalnız kısayol içindir.
//!
//! Kurallar:
//! - Tuş adları küçük büyük harf fark etmez; `+` ile ayrılır. Artı tuşunun kendisi `plus` ya da dizinin sonunda `++` ile verilir.
//! - `ctrl`, `shift`, `alt`, `win` sol tuşları verir; sağ tuşlar `rctrl`, `rshift`, `ralt`, `rwin`.
//! - ASCII olmayan TEK karakter (ç ö ş ı ğ ü İ, emoji) tarama koduyla değil Unicode olarak ele alınır.
//! - Bilinmeyen ad açık hata verir (`bad_key`); sessizce atlanmaz.

use crate::backend::KeyCode;
use crate::protocol::{HResult, HandsError};

const fn k(scan: u16) -> KeyCode {
    KeyCode::Scan { scan, extended: false }
}
const fn ke(scan: u16) -> KeyCode {
    KeyCode::Scan { scan, extended: true }
}

pub const LCTRL: KeyCode = k(0x1D);
pub const RCTRL: KeyCode = ke(0x1D);
pub const LSHIFT: KeyCode = k(0x2A);
pub const RSHIFT: KeyCode = k(0x36);
pub const LALT: KeyCode = k(0x38);
pub const RALT: KeyCode = ke(0x38);
pub const LWIN: KeyCode = ke(0x5B);
pub const RWIN: KeyCode = ke(0x5C);
pub const ENTER: KeyCode = k(0x1C);
pub const TAB: KeyCode = k(0x0F);
/// Pause/Break tuşu (tarama kodu 0x45, genişletilmemiş; NumLock genişletilmiş 0x45'tir).
pub const PAUSE: KeyCode = k(0x45);

/// Ad → tuş. Tek karakterli harf, rakam ve noktalama adları ayrıca `lookup` içinde çözülür.
fn named(name: &str) -> Option<KeyCode> {
    Some(match name {
        "ctrl" | "control" | "lctrl" | "lcontrol" => LCTRL,
        "rctrl" | "rcontrol" => RCTRL,
        "shift" | "lshift" => LSHIFT,
        "rshift" => RSHIFT,
        "alt" | "lalt" | "option" => LALT,
        "ralt" | "altgr" => RALT,
        "win" | "windows" | "lwin" | "meta" | "super" | "cmd" => LWIN,
        "rwin" => RWIN,
        "enter" | "return" => ENTER,
        "esc" | "escape" => k(0x01),
        "tab" => TAB,
        "space" | "spacebar" => k(0x39),
        "backspace" | "bksp" => k(0x0E),
        "delete" | "del" => ke(0x53),
        "insert" | "ins" => ke(0x52),
        "home" => ke(0x47),
        "end" => ke(0x4F),
        "pageup" | "pgup" => ke(0x49),
        "pagedown" | "pgdn" | "pgdown" => ke(0x51),
        "up" | "uparrow" => ke(0x48),
        "down" | "downarrow" => ke(0x50),
        "left" | "leftarrow" => ke(0x4B),
        "right" | "rightarrow" => ke(0x4D),
        "capslock" | "caps" => k(0x3A),
        "numlock" => ke(0x45),
        "scrolllock" => k(0x46),
        "pause" | "break" => PAUSE,
        "printscreen" | "prtsc" | "prtscn" | "snapshot" => ke(0x37),
        "menu" | "apps" | "contextmenu" => ke(0x5D),
        // Noktalama (ABD düzenindeki konumlar).
        "minus" | "hyphen" | "-" => k(0x0C),
        "equals" | "equal" | "=" => k(0x0D),
        "lbracket" | "[" => k(0x1A),
        "rbracket" | "]" => k(0x1B),
        "semicolon" | ";" => k(0x27),
        "quote" | "apostrophe" | "'" => k(0x28),
        "backtick" | "grave" | "`" => k(0x29),
        "backslash" | "\\" => k(0x2B),
        "comma" | "," => k(0x33),
        "period" | "dot" | "." => k(0x34),
        "slash" | "/" => k(0x35),
        // `plus` sayı takımındaki artı tuşudur (düzenden bağımsız).
        "plus" => k(0x4E),
        // Sayı takımı.
        "numpad0" | "num0" => k(0x52),
        "numpad1" | "num1" => k(0x4F),
        "numpad2" | "num2" => k(0x50),
        "numpad3" | "num3" => k(0x51),
        "numpad4" | "num4" => k(0x4B),
        "numpad5" | "num5" => k(0x4C),
        "numpad6" | "num6" => k(0x4D),
        "numpad7" | "num7" => k(0x47),
        "numpad8" | "num8" => k(0x48),
        "numpad9" | "num9" => k(0x49),
        "numpadadd" | "numadd" => k(0x4E),
        "numpadsubtract" | "numsubtract" | "numpadminus" => k(0x4A),
        "numpadmultiply" | "nummultiply" => k(0x37),
        "numpaddivide" | "numdivide" => ke(0x35),
        "numpaddecimal" | "numdecimal" | "numpaddot" => k(0x53),
        "numpadenter" | "numenter" => ke(0x1C),
        _ => return None,
    })
}

fn letter_or_digit(c: char) -> Option<KeyCode> {
    // Üst satır: a-z için QWERTY tarama kodları; rakamlar 1..9 → 0x02..0x0A, 0 → 0x0B.
    let scan = match c {
        'q' => 0x10,
        'w' => 0x11,
        'e' => 0x12,
        'r' => 0x13,
        't' => 0x14,
        'y' => 0x15,
        'u' => 0x16,
        'i' => 0x17,
        'o' => 0x18,
        'p' => 0x19,
        'a' => 0x1E,
        's' => 0x1F,
        'd' => 0x20,
        'f' => 0x21,
        'g' => 0x22,
        'h' => 0x23,
        'j' => 0x24,
        'k' => 0x25,
        'l' => 0x26,
        'z' => 0x2C,
        'x' => 0x2D,
        'c' => 0x2E,
        'v' => 0x2F,
        'b' => 0x30,
        'n' => 0x31,
        'm' => 0x32,
        '1'..='9' => 0x02 + (c as u16 - '1' as u16),
        '0' => 0x0B,
        _ => return None,
    };
    Some(k(scan))
}

fn function_key(name: &str) -> Option<KeyCode> {
    let n: u16 = name.strip_prefix('f')?.parse().ok()?;
    let scan = match n {
        1..=10 => 0x3B + (n - 1),
        11 => 0x57,
        12 => 0x58,
        13..=23 => 0x64 + (n - 13),
        24 => 0x76,
        _ => return None,
    };
    Some(k(scan))
}

fn lookup(token: &str) -> HResult<Vec<KeyCode>> {
    let t = token.trim();
    if t.is_empty() {
        return Err(HandsError::new("bad_key", "Tuş bileşiminde boş tuş adı var (ör. `ctrl++`). Artı tuşu için `plus` yaz."));
    }
    let chars: Vec<char> = t.chars().collect();
    // ASCII olmayan tek karakter: Unicode (UTF-16 birimleriyle).
    if chars.len() == 1 && !chars[0].is_ascii() {
        let mut buf = [0u16; 2];
        return Ok(chars[0].encode_utf16(&mut buf).iter().map(|u| KeyCode::Unicode(*u)).collect());
    }
    let lower = t.to_lowercase();
    if chars.len() == 1 {
        if let Some(code) = letter_or_digit(lower.chars().next().unwrap_or(' ')) {
            return Ok(vec![code]);
        }
    }
    if let Some(code) = named(&lower).or_else(|| function_key(&lower)) {
        return Ok(vec![code]);
    }
    Err(HandsError::new("bad_key", format!("Bilinmeyen tuş adı: `{t}`. Örnek adlar: ctrl, shift, alt, win, enter, esc, tab, f1-f24, up, pageup, a-z, 0-9.")))
}

/// `"ctrl+shift+t"` → tuşlar, basılma sırasıyla. Boş dizi hatadır.
pub fn parse_combo(s: &str) -> HResult<Vec<KeyCode>> {
    let s = s.trim();
    if s.is_empty() {
        return Err(HandsError::new("bad_key", "Tuş bileşimi boş."));
    }
    // Sondaki `++` ya da tek `+`: artı tuşu.
    let (body, plus_last) = if s == "+" {
        ("", true)
    } else if let Some(b) = s.strip_suffix("++") {
        (b, true)
    } else {
        (s, false)
    };
    let mut out = Vec::new();
    if !body.is_empty() {
        for tok in body.split('+') {
            out.extend(lookup(tok)?);
        }
    }
    if plus_last {
        out.push(named("plus").unwrap_or(k(0x4E)));
    }
    if out.is_empty() {
        return Err(HandsError::new("bad_key", "Tuş bileşimi boş."));
    }
    Ok(out)
}

/// Sol ve sağ değiştirici tuşları aynı kimliğe indirir (durdurma tuşu karşılaştırması için).
pub fn canon(key: KeyCode) -> KeyCode {
    match key {
        k if k == RCTRL => LCTRL,
        k if k == RSHIFT => LSHIFT,
        k if k == RALT => LALT,
        k if k == RWIN => LWIN,
        other => other,
    }
}

/// Tuş değiştirici mi (ctrl, shift, alt, win)?
pub fn is_modifier(key: KeyCode) -> bool {
    matches!(canon(key), x if x == LCTRL || x == LSHIFT || x == LALT || x == LWIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(scan: u16, extended: bool) -> KeyCode {
        KeyCode::Scan { scan, extended }
    }

    /// Beklenen tarama kodları PC/AT takımı 1 tablosundan elle yazıldı.
    #[test]
    fn combos_table() {
        let ok: &[(&str, &[KeyCode])] = &[
            ("a", &[s(0x1E, false)]),
            ("ctrl+shift+t", &[s(0x1D, false), s(0x2A, false), s(0x14, false)]),
            ("Ctrl+C", &[s(0x1D, false), s(0x2E, false)]),
            ("alt+f4", &[s(0x38, false), s(0x3E, false)]),
            ("win+d", &[s(0x5B, true), s(0x20, false)]),
            ("rctrl+rshift+ralt+rwin", &[s(0x1D, true), s(0x36, false), s(0x38, true), s(0x5C, true)]),
            ("ctrl+alt+pause", &[s(0x1D, false), s(0x38, false), s(0x45, false)]),
            ("ctrl+alt+delete", &[s(0x1D, false), s(0x38, false), s(0x53, true)]),
            ("enter", &[s(0x1C, false)]),
            ("return", &[s(0x1C, false)]),
            ("esc", &[s(0x01, false)]),
            ("shift+tab", &[s(0x2A, false), s(0x0F, false)]),
            ("f1", &[s(0x3B, false)]),
            ("f10", &[s(0x44, false)]),
            ("f11", &[s(0x57, false)]),
            ("f12", &[s(0x58, false)]),
            ("f13", &[s(0x64, false)]),
            ("f24", &[s(0x76, false)]),
            ("pageup", &[s(0x49, true)]),
            ("ctrl+end", &[s(0x1D, false), s(0x4F, true)]),
            ("up", &[s(0x48, true)]),
            ("left+right", &[s(0x4B, true), s(0x4D, true)]),
            ("1", &[s(0x02, false)]),
            ("0", &[s(0x0B, false)]),
            ("capslock", &[s(0x3A, false)]),
            ("numlock", &[s(0x45, true)]),
            ("printscreen", &[s(0x37, true)]),
            ("ctrl+;", &[s(0x1D, false), s(0x27, false)]),
            ("ctrl+minus", &[s(0x1D, false), s(0x0C, false)]),
            ("numpad5", &[s(0x4C, false)]),
            ("numpadenter", &[s(0x1C, true)]),
            ("ctrl++", &[s(0x1D, false), s(0x4E, false)]),
            ("  Ctrl + Shift + T  ", &[s(0x1D, false), s(0x2A, false), s(0x14, false)]),
        ];
        assert!(ok.len() >= 15);
        for (input, want) in ok {
            assert_eq!(&parse_combo(input).unwrap_or_else(|e| panic!("{input}: {e}")), want, "bileşim: {input}");
        }
    }

    #[test]
    fn unicode_single_char() {
        assert_eq!(parse_combo("ctrl+ç").unwrap(), vec![LCTRL, KeyCode::Unicode(0x00E7)]);
        assert_eq!(parse_combo("İ").unwrap(), vec![KeyCode::Unicode(0x0130)]);
        assert_eq!(parse_combo("ğ").unwrap(), vec![KeyCode::Unicode(0x011F)]);
        // Emoji vekil çift: iki UTF-16 birimi.
        assert_eq!(parse_combo("😀").unwrap(), vec![KeyCode::Unicode(0xD83D), KeyCode::Unicode(0xDE00)]);
    }

    #[test]
    fn bad_combos_are_errors() {
        for bad in ["", "   ", "ctrl+", "ctrl++x", "foo", "ctrl+foo", "f25", "f0", "ctrl+shift+bilinmeyen", "+x+", "çç"] {
            let e = parse_combo(bad).expect_err(bad);
            assert_eq!(e.code, "bad_key", "bileşim: {bad:?}");
        }
        // Hata iletisi kötü adı gösterir.
        assert!(parse_combo("ctrl+zzz").unwrap_err().message.contains("zzz"));
    }

    #[test]
    fn canon_and_modifier() {
        assert_eq!(canon(RCTRL), LCTRL);
        assert_eq!(canon(RWIN), LWIN);
        assert_eq!(canon(PAUSE), PAUSE);
        assert!(is_modifier(RSHIFT));
        assert!(!is_modifier(PAUSE));
    }
}
