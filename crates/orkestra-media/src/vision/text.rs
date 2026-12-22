//! Türkçe büyük-küçük harf dönüşümü ve yazı eşleştirme (OCR metninde `from` arama).
//!
//! `char::to_uppercase` Türkçe `i`/`ı` ayrımını bilmez (`i` → `I`, `İ` → `i̇` iki karakter). Bu yüzden ASCII
//! harfler ve Türkçe harfler (şapkalı â î û dahil) ELLE eşlenir; tablo dışındaki harfler (é, ä ...) için standart dönüşüm yalnız tek
//! karaktere dönüyorsa kullanılır, yoksa harf olduğu gibi kalır. Dönüşüm karakter karakter yapılır: çıktının
//! karakter sayısı girdiyle aynıdır (eşleştirmede dizin kaymaz).

/// Bir harfin Türkçe büyüğü.
pub fn tr_upper_char(c: char) -> char {
    match c {
        'i' => 'İ',
        'ı' => 'I',
        'ç' => 'Ç',
        'ğ' => 'Ğ',
        'ö' => 'Ö',
        'ş' => 'Ş',
        'ü' => 'Ü',
        'â' => 'Â',
        'î' => 'Î',
        'û' => 'Û',
        'a'..='z' => ((c as u8) - b'a' + b'A') as char,
        c if c.is_ascii() => c,
        c => single(c.to_uppercase()).unwrap_or(c),
    }
}

/// Bir harfin Türkçe küçüğü.
pub fn tr_lower_char(c: char) -> char {
    match c {
        'I' => 'ı',
        'İ' => 'i',
        'Ç' => 'ç',
        'Ğ' => 'ğ',
        'Ö' => 'ö',
        'Ş' => 'ş',
        'Ü' => 'ü',
        'Â' => 'â',
        'Î' => 'î',
        'Û' => 'û',
        'A'..='Z' => ((c as u8) - b'A' + b'a') as char,
        c if c.is_ascii() => c,
        c => single(c.to_lowercase()).unwrap_or(c),
    }
}

fn single(mut it: impl Iterator<Item = char>) -> Option<char> {
    let a = it.next()?;
    if it.next().is_some() { None } else { Some(a) }
}

/// Türkçe büyük harf: `tr_upper("içli ığ") == "İÇLİ IĞ"`.
pub fn tr_upper(s: &str) -> String {
    s.chars().map(tr_upper_char).collect()
}

/// Türkçe küçük harf: `tr_lower("İI") == "iı"`.
pub fn tr_lower(s: &str) -> String {
    s.chars().map(tr_lower_char).collect()
}

/// Eşleştirme anahtarı (karakter başına tek karakter): Türkçe küçük harf, sonra Türkçe harfin ASCII karşılığı
/// (`ı`/`i` → `i`, `ş` → `s` ...). OCR'ın `INDIRIM` ile `İNDİRİM` farkı ya da büyük-küçük farkı eşleşmeyi bozmaz.
pub fn fold_char(c: char) -> char {
    match tr_lower_char(c) {
        'ı' => 'i',
        'ç' => 'c',
        'ğ' => 'g',
        'ö' => 'o',
        'ş' => 's',
        'ü' => 'u',
        x => x,
    }
}

/// Eşleşmenin karakter aralığı (başlangıç, bitiş hariç) ve türü.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub start: usize,
    pub end: usize,
    /// Birebir mi (true) yoksa katlanmış anahtarla mı (false) bulundu.
    pub exact: bool,
}

/// `hay` içinde `needle`'ın bütün yerleri (karakter dizini). Önce birebir aranır; birebir yoksa katlanmış
/// anahtarla. Boşluklar tek boşluğa indirgenmez: OCR satırı ile `from` aynı boşluk düzenini taşımalıdır, ama
/// baştaki ve sondaki boşluk `needle`'dan atılır.
pub fn find_all(hay: &str, needle: &str) -> Vec<Found> {
    let needle = needle.trim();
    if needle.is_empty() {
        return Vec::new();
    }
    let h: Vec<char> = hay.chars().collect();
    let n: Vec<char> = needle.chars().collect();
    let exact = scan(&h, &n, |a, b| a == b);
    if !exact.is_empty() {
        return exact.into_iter().map(|(s, e)| Found { start: s, end: e, exact: true }).collect();
    }
    scan(&h, &n, |a, b| fold_char(a) == fold_char(b)).into_iter().map(|(s, e)| Found { start: s, end: e, exact: false }).collect()
}

fn scan(h: &[char], n: &[char], eq: impl Fn(char, char) -> bool) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if n.len() > h.len() {
        return out;
    }
    let mut i = 0;
    while i + n.len() <= h.len() {
        if (0..n.len()).all(|k| eq(h[i + k], n[k])) {
            out.push((i, i + n.len()));
            i += n.len();
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turkish_case_by_hand() {
        assert_eq!(tr_upper("içli ığ"), "İÇLİ IĞ");
        assert_eq!(tr_lower("İI"), "iı");
        assert_eq!(tr_upper("çğıiöşü"), "ÇĞIİÖŞÜ");
        assert_eq!(tr_lower("ÇĞIİÖŞÜ"), "çğıiöşü");
        assert_eq!(tr_upper("istanbul"), "İSTANBUL");
        assert_eq!(tr_lower("ISPARTA"), "ısparta");
        // Tablo dışı harf: standart tek karakterlik dönüşüm.
        assert_eq!(tr_upper("é"), "É");
        assert_eq!(tr_upper("şikâyet"), "ŞİKÂYET");
        assert_eq!(tr_lower("ŞİKÂYET"), "şikâyet");
        // Karakter sayısı korunur (std `"İ".to_lowercase()` iki karakter verir).
        assert_eq!("İ".to_lowercase().chars().count(), 2);
        assert_eq!(tr_lower("İ").chars().count(), 1);
    }

    #[test]
    fn find_exact_then_folded() {
        assert_eq!(find_all("Büyük İNDİRİM başladı", "İNDİRİM"), vec![Found { start: 6, end: 13, exact: true }]);
        assert_eq!(find_all("Büyük INDIRIM başladı", "İNDİRİM"), vec![Found { start: 6, end: 13, exact: false }]);
        assert_eq!(find_all("kis indirimi", "KIŞ"), vec![Found { start: 0, end: 3, exact: false }]);
        assert_eq!(find_all("aa aa", "aa").len(), 2);
        assert!(find_all("merhaba", "dünya").is_empty());
        assert!(find_all("x", "  ").is_empty());
    }
}
