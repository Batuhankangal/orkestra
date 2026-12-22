//! Yazı tipi seçimi (`pdf.add_text`, `pdf.ocr` katmanı). Sıra: komutun `font` parametresi, ayar `media.font`,
//! yoksa Windows yazı tipi klasöründen (`%WINDIR%/Fonts`) çalışma anında ilk uygun dosya. Yazı tipi PDF'e
//! gömülür (Pdfium, CID TrueType: Türkçe harfler Unicode eşlemesiyle yazılır).
//!
//! Glif denetimi `ttf-parser` ile yazmadan ÖNCE yapılır: verilen yazı tipinde metnin bir harfi yoksa
//! `glyph_missing` döner ve PDF yazılmaz (eksik harf kutu ya da boşluk olarak çıkmaz).

use crate::error::MediaError;
use std::path::{Path, PathBuf};

/// Otomatik seçimde sırayla denenen Windows yazı tipleri.
pub const AUTO_FONTS: &[&str] = &["arial.ttf", "segoeui.ttf", "calibri.ttf", "tahoma.ttf", "verdana.ttf", "times.ttf"];

pub fn fonts_dir() -> PathBuf {
    let win = std::env::var("WINDIR").or_else(|_| std::env::var("SystemRoot")).unwrap_or_else(|_| "C:/Windows".into());
    PathBuf::from(win).join("Fonts")
}

/// Yazı tipinde bulunmayan harfler (boşluk ve denetim karakterleri sayılmaz).
pub fn missing_glyphs(data: &[u8], text: &str) -> Result<Vec<char>, MediaError> {
    let face = ttf_parser::Face::parse(data, 0).map_err(|e| MediaError::new("bad_font", format!("yazı tipi okunamadı: {e}")))?;
    let mut miss: Vec<char> = Vec::new();
    for c in text.chars().filter(|c| !c.is_whitespace() && !c.is_control()) {
        if face.glyph_index(c).is_none() && !miss.contains(&c) {
            miss.push(c);
        }
    }
    Ok(miss)
}

/// Seçilen yazı tipi: yol ve baytlar.
pub struct Chosen {
    pub path: PathBuf,
    pub data: Vec<u8>,
}

fn load(p: &Path) -> Result<Vec<u8>, MediaError> {
    std::fs::read(p).map_err(|e| MediaError::new("font_missing", format!("yazı tipi dosyası okunamadı ({}): {e}", p.display())))
}

/// `explicit` (komut parametresi ya da `media.font`) verilmişse yalnız o denenir; yoksa Windows klasörü.
pub fn choose(text: &str, explicit: Option<&str>) -> Result<Chosen, MediaError> {
    if let Some(e) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let path = PathBuf::from(e);
        let path = if path.is_file() { path } else { fonts_dir().join(e) };
        let data = load(&path)?;
        let miss = missing_glyphs(&data, text)?;
        if !miss.is_empty() {
            return Err(glyph_missing(&path, &miss));
        }
        return Ok(Chosen { path, data });
    }
    let dir = fonts_dir();
    let mut last: Option<(PathBuf, Vec<char>)> = None;
    for name in AUTO_FONTS {
        let path = dir.join(name);
        let Ok(data) = std::fs::read(&path) else { continue };
        match missing_glyphs(&data, text) {
            Ok(m) if m.is_empty() => return Ok(Chosen { path, data }),
            Ok(m) => last = Some((path, m)),
            Err(_) => continue,
        }
    }
    match last {
        Some((p, m)) => Err(glyph_missing(&p, &m)),
        None => Err(MediaError::new("font_missing", format!("{} içinde kullanılabilir yazı tipi bulunamadı ({}); media.font ayarına yazı tipi dosyası yazın", dir.display(), AUTO_FONTS.join(", ")))),
    }
}

// ---------------------------------------------------------------------------------------------
// ToUnicode düzeltmesi
// ---------------------------------------------------------------------------------------------
//
// Pdfium gömdüğü yazı tipine bütün yazı tipinin eşlemesini yazar; birden çok harfin paylaştığı glif iki kez
// eşlenir. Ölçülen kusur (chromium/8206, arial.ttf): `<0003> <0020>` (bfchar) ve ardından `<0003> ... [<00A0> ...]`
// (bfrange); okuyucular sonrakini alır, metindeki boşluk U+00A0 (bölünmez boşluk) olarak okunur ve "Çağrı şığ"
// araması tutmaz. Düzeltme: kaydedilen dosyada bu yazı tipinin ToUnicode akışı okunur, sonra yazılan metnin her
// harfi kendi glifine yeniden eşlenir (yazılan harf kazanır) ve akış tek bfchar listesi olarak yeniden yazılır.
// Yazı tipi nesnesi gömülü dosyanın baytlarından (FontFile2 = `data`) tanınır.

fn hex_units(h: &str) -> Vec<u16> {
    let b: Vec<u8> = (0..h.len() / 2).filter_map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).ok()).collect();
    b.chunks(2).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect()
}

fn hex_code(h: &str) -> u32 {
    u32::from_str_radix(h, 16).unwrap_or(0)
}

/// CMap metnindeki bfchar ve bfrange eşlemeleri (sonraki öncekinin üstüne yazar).
pub fn parse_cmap(text: &str) -> std::collections::BTreeMap<u32, String> {
    #[derive(Debug)]
    enum T {
        Hex(String),
        Open,
        Close,
        Word(String),
    }
    let mut toks: Vec<T> = Vec::new();
    let cs: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '<' {
            let j = (i + 1..cs.len()).find(|&j| cs[j] == '>').unwrap_or(cs.len());
            toks.push(T::Hex(cs[i + 1..j].iter().filter(|c| c.is_ascii_hexdigit()).collect()));
            i = j + 1;
        } else if c == '[' {
            toks.push(T::Open);
            i += 1;
        } else if c == ']' {
            toks.push(T::Close);
            i += 1;
        } else if c.is_alphanumeric() {
            let j = (i..cs.len()).find(|&j| !cs[j].is_alphanumeric()).unwrap_or(cs.len());
            toks.push(T::Word(cs[i..j].iter().collect()));
            i = j;
        } else {
            i += 1;
        }
    }
    let mut map = std::collections::BTreeMap::new();
    let mut k = 0;
    while k < toks.len() {
        match &toks[k] {
            T::Word(w) if w == "beginbfchar" => {
                k += 1;
                while k + 1 < toks.len() {
                    match (&toks[k], &toks[k + 1]) {
                        (T::Hex(a), T::Hex(b)) => {
                            map.insert(hex_code(a), String::from_utf16_lossy(&hex_units(b)));
                            k += 2;
                        }
                        _ => break,
                    }
                }
            }
            T::Word(w) if w == "beginbfrange" => {
                k += 1;
                while k + 2 < toks.len() {
                    let (T::Hex(lo), T::Hex(hi)) = (&toks[k], &toks[k + 1]) else { break };
                    let (lo, hi) = (hex_code(lo), hex_code(hi));
                    match &toks[k + 2] {
                        T::Hex(d) => {
                            let mut u = hex_units(d);
                            for code in lo..=hi.min(lo + 0xFFFF) {
                                map.insert(code, String::from_utf16_lossy(&u));
                                if let Some(last) = u.last_mut() {
                                    *last = last.wrapping_add(1);
                                }
                            }
                            k += 3;
                        }
                        T::Open => {
                            k += 3;
                            let mut code = lo;
                            while k < toks.len() {
                                match &toks[k] {
                                    T::Hex(d) => {
                                        if code <= hi {
                                            map.insert(code, String::from_utf16_lossy(&hex_units(d)));
                                        }
                                        code += 1;
                                        k += 1;
                                    }
                                    T::Close => {
                                        k += 1;
                                        break;
                                    }
                                    _ => break,
                                }
                            }
                        }
                        _ => break,
                    }
                }
            }
            _ => k += 1,
        }
    }
    map
}

/// Eşlemeden 2 baytlık kodlu ToUnicode CMap'i.
pub fn write_cmap(map: &std::collections::BTreeMap<u32, String>) -> Vec<u8> {
    let mut s = String::from("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
    let items: Vec<(&u32, &String)> = map.iter().filter(|(c, _)| **c <= 0xFFFF).collect();
    for chunk in items.chunks(100) {
        s.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (c, u) in chunk {
            let hex: String = u.encode_utf16().map(|x| format!("{x:04X}")).collect();
            s.push_str(&format!("<{:04X}> <{hex}>\n", c));
        }
        s.push_str("endbfchar\n");
    }
    s.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s.into_bytes()
}

fn plain(s: &lopdf::Stream) -> Vec<u8> {
    if s.dict.has(b"Filter") { s.decompressed_content().unwrap_or_default() } else { s.content.clone() }
}

/// Kaydedilmiş PDF'te (`path`, sonucun `.part` kopyası) `data` yazı tipinin ToUnicode eşlemesini düzeltir.
/// Kaç yazı tipi nesnesinin düzeltildiğini döner.
pub fn fix_to_unicode(path: &Path, data: &[u8], text: &str) -> Result<usize, MediaError> {
    use lopdf::{Object, ObjectId, Stream};
    use std::collections::HashSet;
    let face = ttf_parser::Face::parse(data, 0).map_err(|e| MediaError::new("bad_font", format!("yazı tipi okunamadı: {e}")))?;
    let mut ours: Vec<(u32, char)> = Vec::new();
    for c in text.chars().filter(|c| !c.is_control()) {
        if let Some(g) = face.glyph_index(c) {
            if !ours.iter().any(|(gg, _)| *gg == g.0 as u32) {
                ours.push((g.0 as u32, c));
            }
        }
    }
    let err = |e: lopdf::Error| MediaError::new("pdf_error", format!("ToUnicode düzeltmesi: {e}"));
    let mut doc = lopdf::Document::load(path).map_err(err)?;
    let refs = |o: &Object| -> Vec<ObjectId> {
        match o {
            Object::Reference(r) => vec![*r],
            Object::Array(a) => a.iter().filter_map(|x| if let Object::Reference(r) = x { Some(*r) } else { None }).collect(),
            _ => vec![],
        }
    };
    let files: HashSet<ObjectId> = doc.objects.iter().filter_map(|(id, o)| if let Object::Stream(s) = o { (s.dict.has(b"Length1") && plain(s) == data).then_some(*id) } else { None }).collect();
    let dict_refs = |key: &[u8], set: &HashSet<ObjectId>| -> HashSet<ObjectId> {
        doc.objects
            .iter()
            .filter_map(|(id, o)| if let Object::Dictionary(d) = o { d.get(key).ok().map(|v| refs(v).iter().any(|r| set.contains(r))).filter(|b| *b).map(|_| *id) } else { None })
            .collect()
    };
    let descs = dict_refs(b"FontFile2", &files);
    let cids = dict_refs(b"FontDescriptor", &descs);
    let mut type0: HashSet<ObjectId> = HashSet::new();
    for (id, o) in &doc.objects {
        if let Object::Dictionary(d) = o {
            let Ok(df) = d.get(b"DescendantFonts") else { continue };
            let list = match df {
                Object::Reference(r) => match doc.objects.get(r) {
                    Some(Object::Array(a)) => refs(&Object::Array(a.clone())),
                    _ => vec![*r],
                },
                other => refs(other),
            };
            if list.iter().any(|r| cids.contains(r)) {
                type0.insert(*id);
            }
        }
    }
    let mut fixed = 0;
    for f in type0 {
        let tu = match doc.get_dictionary(f).ok().and_then(|d| d.get(b"ToUnicode").ok().cloned()) {
            Some(Object::Reference(r)) => Some(r),
            _ => None,
        };
        let mut map = match tu.and_then(|r| doc.objects.get(&r)) {
            Some(Object::Stream(s)) => parse_cmap(&String::from_utf8_lossy(&plain(s))),
            _ => Default::default(),
        };
        for (g, c) in &ours {
            map.insert(*g, c.to_string());
        }
        let mut st = Stream::new(lopdf::Dictionary::new(), write_cmap(&map));
        let _ = st.compress();
        match tu {
            Some(r) => {
                doc.objects.insert(r, Object::Stream(st));
            }
            None => {
                let r = doc.add_object(st);
                if let Ok(d) = doc.get_dictionary_mut(f) {
                    d.set("ToUnicode", Object::Reference(r));
                }
            }
        }
        fixed += 1;
    }
    if fixed > 0 {
        let mut tmp = path.as_os_str().to_os_string();
        tmp.push(".tu");
        let tmp = std::path::PathBuf::from(tmp);
        doc.save(&tmp).map_err(|e| MediaError::new("io", format!("PDF yazılamadı: {e}")))?;
        std::fs::rename(&tmp, path)?;
    }
    Ok(fixed)
}

fn glyph_missing(path: &Path, miss: &[char]) -> MediaError {
    let list: Vec<String> = miss.iter().map(|c| format!("'{c}' (U+{:04X})", *c as u32)).collect();
    MediaError::new("glyph_missing", format!("{} yazı tipinde şu harfler yok: {}. Başka yazı tipi verin (font ya da media.font).", path.display(), list.join(", ")))
}
