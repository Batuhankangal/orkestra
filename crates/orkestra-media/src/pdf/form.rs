//! Form alanları (`pdf.form.fields`, `pdf.form.fill`) `lopdf` ile: AcroForm alan ağacı doğrudan okunur ve
//! yazılır (Pdfium form ortamına gerek yok).
//!
//! Okuma: alanın tam adı üst alanların `/T` değerleri noktayla birleşerek kurulur; tür `/FT` (+ `/Ff` bayrakları):
//! `text`, `checkbox`, `radio`, `button`, `choice`, `signature`. Değer: metin alanında metin, onay kutusunda
//! true/false, radyo düğmesinde seçili durumun adı. Metin dizgesi UTF-16BE (FE FF ile başlar) ya da tek baytlık
//! kodlamadır; tek baytlık dizge Latin-1 sayılır (PDFDocEncoding'in 0x80-0x9F bölümü okunmaz: sınır).
//!
//! Yazma: metin ve seçim alanında `/V` yazılır, eski görünüm (`/AP`) atılır ve `/NeedAppearances true` konur
//! (gösterici görünümü yeniden kurar). Onay kutusu ve radyo düğmesinde `/V` ile her parçanın `/AS` değeri açık
//! durumun adına (görünümde yazan ad, ör. `/Yes`) ya da `/Off`'a çekilir. Bilinmeyen alan adı, salt okunur alan
//! ve türüne uymayan değer reddedilir; o zaman hiçbir dosya yazılmaz.

use super::{input, output, written};
use crate::error::MediaError;
use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    pub id: ObjectId,
    pub kind: &'static str,
    pub widgets: Vec<ObjectId>,
    pub value: Value,
    pub options: Vec<String>,
    pub on_states: Vec<String>,
    pub page: Option<u32>,
    pub read_only: bool,
}

pub fn decode_text(b: &[u8]) -> String {
    if b.len() >= 2 && b[0] == 0xFE && b[1] == 0xFF {
        let u: Vec<u16> = b[2..].chunks(2).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect();
        String::from_utf16_lossy(&u)
    } else if b.len() >= 3 && b[0] == 0xEF && b[1] == 0xBB && b[2] == 0xBF {
        String::from_utf8_lossy(&b[3..]).to_string()
    } else {
        b.iter().map(|&c| c as char).collect()
    }
}

fn encode_text(s: &str) -> Object {
    if s.is_ascii() {
        Object::String(s.as_bytes().to_vec(), StringFormat::Literal)
    } else {
        let mut b = vec![0xFE, 0xFF];
        for u in s.encode_utf16() {
            b.extend_from_slice(&u.to_be_bytes());
        }
        Object::String(b, StringFormat::Hexadecimal)
    }
}

fn deref<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Object> {
    doc.dereference(o).ok().map(|(_, o)| o)
}

fn dict_of<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Dictionary> {
    match deref(doc, o)? {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

fn array_of<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Vec<Object>> {
    match deref(doc, o)? {
        Object::Array(a) => Some(a),
        _ => None,
    }
}

fn name_of(o: &Object) -> Option<String> {
    match o {
        Object::Name(n) => Some(String::from_utf8_lossy(n).to_string()),
        _ => None,
    }
}

fn string_of(doc: &Document, o: &Object) -> Option<String> {
    match deref(doc, o)? {
        Object::String(b, _) => Some(decode_text(b)),
        Object::Name(n) => Some(String::from_utf8_lossy(n).to_string()),
        _ => None,
    }
}

fn int_of(doc: &Document, o: &Object) -> Option<i64> {
    match deref(doc, o)? {
        Object::Integer(i) => Some(*i),
        Object::Real(r) => Some(*r as i64),
        _ => None,
    }
}

fn acro_fields(doc: &Document) -> Option<Vec<ObjectId>> {
    let cat = doc.catalog().ok()?;
    let acro = dict_of(doc, cat.get(b"AcroForm").ok()?)?;
    let arr = array_of(doc, acro.get(b"Fields").ok()?)?;
    Some(arr.iter().filter_map(|o| if let Object::Reference(r) = o { Some(*r) } else { None }).collect())
}

/// Parça (widget) → sayfa numarası.
fn widget_pages(doc: &Document) -> HashMap<ObjectId, u32> {
    let mut m = HashMap::new();
    for (n, pid) in doc.get_pages() {
        let Ok(page) = doc.get_dictionary(pid) else { continue };
        let Some(annots) = page.get(b"Annots").ok().and_then(|a| array_of(doc, a)) else { continue };
        for a in annots {
            if let Object::Reference(r) = a {
                m.entry(*r).or_insert(n);
            }
        }
    }
    m
}

#[derive(Clone, Default)]
struct Inherit {
    name: String,
    ft: Option<String>,
    ff: i64,
    v: Option<Object>,
    opt: Option<Object>,
}

fn walk(doc: &Document, id: ObjectId, inh: &Inherit, seen: &mut HashSet<ObjectId>, pages: &HashMap<ObjectId, u32>, out: &mut Vec<Field>) {
    if !seen.insert(id) {
        return;
    }
    let Ok(d) = doc.get_dictionary(id) else { return };
    let mut me = inh.clone();
    if let Some(t) = d.get(b"T").ok().and_then(|t| string_of(doc, t)) {
        me.name = if inh.name.is_empty() { t } else { format!("{}.{t}", inh.name) };
    }
    if let Some(ft) = d.get(b"FT").ok().and_then(name_of) {
        me.ft = Some(ft);
    }
    if let Some(ff) = d.get(b"Ff").ok().and_then(|o| int_of(doc, o)) {
        me.ff = ff;
    }
    if let Ok(v) = d.get(b"V") {
        me.v = deref(doc, v).cloned();
    }
    if let Ok(o) = d.get(b"Opt") {
        me.opt = deref(doc, o).cloned();
    }
    let kids: Vec<ObjectId> = d.get(b"Kids").ok().and_then(|k| array_of(doc, k)).map(|a| a.iter().filter_map(|o| if let Object::Reference(r) = o { Some(*r) } else { None }).collect()).unwrap_or_default();
    let field_kids: Vec<ObjectId> = kids.iter().copied().filter(|k| doc.get_dictionary(*k).map(|kd| kd.has(b"T")).unwrap_or(false)).collect();
    if !field_kids.is_empty() {
        for k in field_kids {
            walk(doc, k, &me, seen, pages, out);
        }
        return;
    }
    let widgets = if kids.is_empty() { vec![id] } else { kids };
    let ft = me.ft.clone().unwrap_or_default();
    let kind: &'static str = match ft.as_str() {
        "Tx" => "text",
        "Ch" => "choice",
        "Sig" => "signature",
        "Btn" if me.ff & (1 << 16) != 0 => "button",
        "Btn" if me.ff & (1 << 15) != 0 => "radio",
        "Btn" => "checkbox",
        _ => "unknown",
    };
    let mut on_states: Vec<String> = Vec::new();
    for w in &widgets {
        let Ok(wd) = doc.get_dictionary(*w) else { continue };
        let Some(ap) = wd.get(b"AP").ok().and_then(|a| dict_of(doc, a)) else { continue };
        let Some(n) = ap.get(b"N").ok().and_then(|n| dict_of(doc, n)) else { continue };
        for (k, _) in n.iter() {
            let k = String::from_utf8_lossy(k).to_string();
            if k != "Off" && !on_states.contains(&k) {
                on_states.push(k);
            }
        }
    }
    let raw = me.v.as_ref().and_then(|v| string_of(doc, v));
    let value = match kind {
        "checkbox" => json!(raw.as_deref().map(|v| v != "Off" && !v.is_empty()).unwrap_or(false)),
        "radio" => raw.filter(|v| v != "Off").map(Value::String).unwrap_or(Value::Null),
        _ => raw.map(Value::String).unwrap_or(Value::Null),
    };
    let options: Vec<String> = match &me.opt {
        Some(Object::Array(a)) => a
            .iter()
            .filter_map(|o| match deref(doc, o)? {
                Object::Array(pair) => pair.get(1).and_then(|x| string_of(doc, x)),
                x => string_of(doc, x),
            })
            .collect(),
        _ => Vec::new(),
    };
    let page = widgets.iter().find_map(|w| pages.get(w).copied());
    out.push(Field { name: me.name, id, kind, widgets, value, options, on_states, page, read_only: me.ff & 1 != 0 });
}

pub fn collect(doc: &Document) -> Vec<Field> {
    let pages = widget_pages(doc);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for id in acro_fields(doc).unwrap_or_default() {
        walk(doc, id, &Inherit::default(), &mut seen, &pages, &mut out);
    }
    out
}

fn load(path: &Path) -> Result<Document, MediaError> {
    Document::load(path).map_err(|e| MediaError::new("bad_pdf", format!("PDF açılamadı ({}): {e}", path.display())))
}

/// `pdf.info` için: form alanı sayısı (PDF okunamazsa `None`).
pub fn field_count(path: &Path) -> Option<usize> {
    Document::load(path).ok().map(|d| collect(&d).len())
}

fn field_json(f: &Field) -> Value {
    let mut v = json!({"name": f.name, "kind": f.kind, "page": f.page, "value": f.value, "options": f.options});
    if matches!(f.kind, "checkbox" | "radio") {
        v["states"] = json!(f.on_states);
    }
    if f.read_only {
        v["read_only"] = json!(true);
    }
    v
}

pub fn fields(params: &Value) -> Result<Value, MediaError> {
    let path = input(params)?;
    let doc = load(&path)?;
    let list = collect(&doc);
    let count = list.len();
    Ok(json!({"fields": list.iter().map(field_json).collect::<Vec<_>>(), "count": count}))
}

enum Set {
    Text(String),
    State(Option<String>),
}

fn want(f: &Field, v: &Value) -> Result<Set, MediaError> {
    let bad = |m: &str| MediaError::new("bad_value", format!("{}: {m}", f.name));
    match f.kind {
        "text" | "choice" => {
            let s = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                Value::Null => String::new(),
                _ => return Err(bad("metin değeri bekleniyor")),
            };
            if f.kind == "choice" && !f.options.is_empty() && !s.is_empty() && !f.options.contains(&s) {
                return Err(bad(&format!("seçeneklerden biri olmalı: {}", f.options.join(", "))));
            }
            Ok(Set::Text(s))
        }
        "checkbox" => {
            let on = f.on_states.iter().find(|s| *s == "Yes").or(f.on_states.first()).cloned().unwrap_or_else(|| "Yes".into());
            let b = match v {
                Value::Bool(b) => *b,
                Value::String(s) => match s.trim().to_lowercase().as_str() {
                    "true" | "yes" | "evet" | "1" | "on" => true,
                    "false" | "no" | "hayır" | "hayir" | "0" | "off" | "" => false,
                    o if f.on_states.iter().any(|x| x.to_lowercase() == o) => true,
                    _ => return Err(bad("onay kutusu için true ya da false")),
                },
                Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                Value::Null => false,
                _ => return Err(bad("onay kutusu için true ya da false")),
            };
            Ok(Set::State(if b { Some(on) } else { None }))
        }
        "radio" => match v {
            Value::Null => Ok(Set::State(None)),
            Value::String(s) if s == "Off" || s.is_empty() => Ok(Set::State(None)),
            Value::String(s) if f.on_states.contains(s) => Ok(Set::State(Some(s.clone()))),
            _ => Err(bad(&format!("radyo düğmesi için şu adlardan biri: {}", f.on_states.join(", ")))),
        },
        k => Err(bad(&format!("{k} türündeki alan doldurulamaz"))),
    }
}

fn widget_has_state(doc: &Document, w: ObjectId, state: &str) -> bool {
    doc.get_dictionary(w)
        .ok()
        .and_then(|wd| wd.get(b"AP").ok().and_then(|a| dict_of(doc, a)))
        .and_then(|ap| ap.get(b"N").ok().and_then(|n| dict_of(doc, n)))
        .map(|n| n.has(state.as_bytes()))
        .unwrap_or(false)
}

pub fn fill(params: &Value) -> Result<Value, MediaError> {
    let path = input(params)?;
    let out = output(params)?;
    let values = params.get("values").and_then(Value::as_object).ok_or_else(|| MediaError::bad_params("values gerekli: alan adı → değer"))?;
    let mut doc = load(&path)?;
    if doc.is_encrypted() || doc.trailer.has(b"Encrypt") {
        return Err(MediaError::new("encrypted", "şifreli PDF'in formu doldurulmaz"));
    }
    let list = collect(&doc);
    let unknown: Vec<&String> = values.keys().filter(|k| !list.iter().any(|f| &f.name == *k)).collect();
    if !unknown.is_empty() {
        let known: Vec<&str> = list.iter().map(|f| f.name.as_str()).collect();
        return Err(MediaError::new("unknown_field", format!("bilinmeyen alan: {}; formdaki alanlar: {}", unknown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "), known.join(", "))));
    }
    // Önce bütün değerler denetlenir: biri yanlışsa hiçbir şey yazılmaz.
    let mut plan: Vec<(&Field, Set)> = Vec::new();
    for (k, v) in values {
        let f = list.iter().find(|f| &f.name == k).expect("denetlendi");
        if f.read_only {
            return Err(MediaError::new("read_only_field", format!("{}: salt okunur alan", f.name)));
        }
        plan.push((f, want(f, v)?));
    }
    let mut filled = Vec::new();
    let mut need_ap = false;
    for (f, s) in plan {
        match s {
            Set::Text(t) => {
                doc.get_dictionary_mut(f.id).map_err(|e| MediaError::new("pdf_error", e.to_string()))?.set("V", encode_text(&t));
                for w in &f.widgets {
                    if let Ok(wd) = doc.get_dictionary_mut(*w) {
                        wd.remove(b"AP");
                    }
                }
                need_ap = true;
            }
            Set::State(state) => {
                let v = state.clone().unwrap_or_else(|| "Off".into());
                doc.get_dictionary_mut(f.id).map_err(|e| MediaError::new("pdf_error", e.to_string()))?.set("V", Object::Name(v.clone().into_bytes()));
                for w in &f.widgets {
                    let on = state.as_deref().filter(|s| widget_has_state(&doc, *w, s)).map(str::to_string);
                    if let Ok(wd) = doc.get_dictionary_mut(*w) {
                        wd.set("AS", Object::Name(on.unwrap_or_else(|| "Off".into()).into_bytes()));
                    }
                }
            }
        }
        filled.push(f.name.clone());
    }
    if need_ap {
        let acro_ref = doc.catalog().ok().and_then(|c| c.get(b"AcroForm").ok().cloned());
        match acro_ref {
            Some(Object::Reference(r)) => {
                if let Ok(a) = doc.get_dictionary_mut(r) {
                    a.set("NeedAppearances", Object::Boolean(true));
                }
            }
            Some(Object::Dictionary(_)) => {
                if let Ok(Object::Dictionary(a)) = doc.catalog_mut().and_then(|c| c.get_mut(b"AcroForm")) {
                    a.set("NeedAppearances", Object::Boolean(true));
                }
            }
            _ => {}
        }
    }
    super::guard_output(&out, params)?;
    let part = super::part_of(&out);
    let _ = std::fs::remove_file(&part);
    doc.save(&part).map_err(|e| MediaError::new("io", format!("PDF yazılamadı: {e}")))?;
    let sha = super::finish(&part, &out)?;
    Ok(written(&out, sha, json!({"filled": filled})))
}
