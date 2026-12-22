//! Eylem komutlarının gerçek penceresiz tarayıcıyla sınamaları (yerel sunucudaki sayfalar, geçici profil).
mod support;

use serde_json::{json, Value};
use std::time::{Duration, Instant};
use support::*;

fn ev(c: &mut Client, expr: &str) -> Value {
    c.ok("browser._eval", json!({ "expression": expr }))["value"].clone()
}

fn log(c: &mut Client) -> Vec<String> {
    ev(c, "window.__log || []").as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default()
}

fn val(c: &mut Client, sel: &str) -> Value {
    ev(c, &format!("document.querySelector('{sel}').value"))
}

fn open(c: &mut Client, path: &str) {
    let u = c.url(path);
    c.ok("browser.open", json!({ "url": u }));
}

fn snap(c: &mut Client) -> Value {
    c.ok("browser.snapshot", json!({ "interactive_only": true }))
}

fn rf(s: &Value, role: &str, name: &str) -> String {
    Client::find_ref(s, role, name).unwrap_or_else(|| panic!("ref yok: {role} {name}\n{}", s["text"]))
}

#[test]
fn click_hover_variants_and_navigation() {
    let Some(mut c) = Client::start() else { return };
    open(&mut c, "/act-click");
    let s = snap(&mut c);
    // ref ile
    let r = c.ok("browser.click", json!({ "ref": rf(&s, "button", "Bir") }));
    assert!(r["text"].as_str().unwrap().contains("Bir"), "{r}");
    // seçici ile
    c.ok("browser.click", json!({ "selector": "#b1" }));
    // koordinat ile
    let t = c.ok("browser._resolve", json!({ "selector": "#b1" }));
    c.ok("browser.click", json!({ "x": t["x"], "y": t["y"] }));
    assert_eq!(log(&mut c).iter().filter(|l| *l == "click:b1").count(), 3, "{:?}", log(&mut c));
    // çift, sağ, orta, değiştirici
    c.ok("browser.click", json!({ "selector": "#bdbl", "double": true }));
    c.ok("browser.click", json!({ "selector": "#ctx", "button": "right" }));
    // Orta tuş: kaydırılabilir sayfada Chrome otomatik kaydırmayı başlatır ve auxclick üretmez (gerçek tarayıcı davranışı).
    ev(&mut c, "document.documentElement.style.overflow = 'hidden'; 1");
    c.ok("browser.click", json!({ "selector": "#aux", "button": "middle" }));
    ev(&mut c, "document.documentElement.style.overflow = ''; 1");
    c.ok("browser.click", json!({ "selector": "#mod", "modifiers": ["Control", "Shift"] }));
    c.ok("browser.hover", json!({ "selector": "#hov" }));
    let l = log(&mut c);
    for want in ["dblclick", "context", "aux:1", "mod:true:true", "hover"] {
        assert!(l.iter().any(|x| x == want), "{want} yok: {l:?}");
    }
    assert_eq!(c.err("browser.click", json!({ "selector": "#b1", "button": "sol" })).code, "bad_params");
    assert_eq!(c.err("browser.click", json!({})).code, "bad_params");
    assert_eq!(c.err("browser.click", json!({ "selector": "#yok" })).code, "not_found");
    // sayfanın altındaki öğe: görünür alana kaydırılır
    assert_eq!(ev(&mut c, "window.scrollY"), json!(0));
    c.ok("browser.click", json!({ "selector": "#alt" }));
    assert!(ev(&mut c, "window.scrollY").as_f64().unwrap() > 100.0);
    assert!(log(&mut c).contains(&"click:alt".to_string()));
    // bağlantı: gezinme, yeni adres sonuçta
    let n = c.ok("browser.click", json!({ "selector": "#lnk" }));
    assert_eq!(n["navigated"], true, "{n}");
    assert_eq!(n["url"], c.url("/b"), "{n}");
    assert_eq!(n["title"], "Sayfa B");
    assert!(n["text"].as_str().unwrap().contains("/b"));
    // gezinme olmayan tıklama gezinme bildirmez
    open(&mut c, "/act-click");
    let r = c.ok("browser.click", json!({ "selector": "#b1" }));
    assert!(r.get("navigated").is_none(), "{r}");
    // gezinme sonrası: wait: none beklemez; sonra wait_for url
    let n = c.ok("browser.click", json!({ "selector": "#lnk", "wait": "none" }));
    assert_eq!(n["navigated"], true);
    let w = c.ok("browser.wait_for", json!({ "url": "*/b", "timeout_ms": 5000 }));
    assert!(w["text"].as_str().unwrap().contains("sağlandı"), "{w}");
    // 5 kez tekrar: gezinme algısı kararlı mı
    for _ in 0..5 {
        open(&mut c, "/act-click");
        let n = c.ok("browser.click", json!({ "selector": "#lnk" }));
        assert_eq!(n["navigated"], true, "gezinme algılanmadı: {n}");
        assert_eq!(n["url"], c.url("/b"));
    }
}

#[test]
fn stale_ref_never_clicks_wrong_element() {
    let Some(mut c) = Client::start() else { return };
    open(&mut c, "/act-click");
    let s = snap(&mut c);
    let old_hedef = rf(&s, "button", "Hedef");
    let yenile = rf(&s, "button", "Yenile");
    // DOM'da öğe yenilenir: eski ref'in öğesi kalkar, aynı adlı yeni öğe gelir.
    c.ok("browser.click", json!({ "ref": yenile }));
    let e = c.err("browser.click", json!({ "ref": old_hedef }));
    assert_eq!(e.code, "stale_ref", "{e:?}");
    let l = log(&mut c);
    assert!(!l.iter().any(|x| x.contains("hedef")), "yanlış öğeye tıklandı: {l:?}");
    // yeni görüntü yeni ref verir; o ref yeni öğeye tıklar
    let s2 = snap(&mut c);
    let yeni = rf(&s2, "button", "Hedef");
    assert_ne!(yeni, old_hedef, "ref numarası yeniden kullanıldı");
    c.ok("browser.click", json!({ "ref": yeni }));
    assert_eq!(log(&mut c).last().unwrap(), "click:YENI-hedef");
    // diğer komutlar da aynı kuralı izler
    for (cmd, p) in [
        ("browser.hover", json!({ "ref": old_hedef })),
        ("browser.type", json!({ "ref": old_hedef, "text": "x" })),
        ("browser.fill", json!({ "fields": [{ "ref": old_hedef, "value": "x" }] })),
        ("browser.select", json!({ "ref": old_hedef, "values": ["x"] })),
        ("browser.upload", json!({ "ref": old_hedef, "paths": [std::env::current_exe().unwrap().display().to_string()] })),
        ("browser.key", json!({ "ref": old_hedef, "key": "Enter" })),
        ("browser.scroll", json!({ "ref": old_hedef })),
    ] {
        let e = c.err(cmd, p);
        assert_eq!(e.code, "stale_ref", "{cmd}: {e:?}");
    }
    // başka sayfaya gezinince eski ref başka sayfadaki aynı adlı öğeye denk gelmez
    let bir = rf(&s2, "button", "Bir");
    c.ok("browser.navigate", json!({ "url": c.url("/act-click2") }));
    let e = c.err("browser.click", json!({ "ref": bir }));
    assert_eq!(e.code, "stale_ref", "{e:?}");
    let e = c.err("browser.click", json!({ "ref": "e99999" }));
    assert_eq!(e.code, "stale_ref");
    assert!(log(&mut c).is_empty(), "ikinci sayfada tıklama oldu: {:?}", log(&mut c));
    // batch içinde: gezinmeden sonra eski ref ikinci eylemde durur
    let s3 = snap(&mut c);
    let b1 = rf(&s3, "button", "Bir");
    c.ok("browser.navigate", json!({ "url": c.url("/act-click") }));
    let r = c.ok("browser.batch", json!({ "actions": [{ "cmd": "browser.hover", "selector": "#b1" }, { "cmd": "browser.click", "ref": b1 }] }));
    assert_eq!(r["failed"]["index"], 1, "{r}");
    assert_eq!(r["failed"]["error"]["code"], "stale_ref");
    assert!(!log(&mut c).iter().any(|x| x.starts_with("click")), "yanlış tıklama: {:?}", log(&mut c));
}

#[test]
fn type_and_key() {
    let Some(mut c) = Client::start() else { return };
    open(&mut c, "/act-form");
    let tr = "ığüşöçİ çğıöşü 😀";
    let r = c.ok("browser.type", json!({ "selector": "#t1", "text": tr }));
    assert!(r["text"].as_str().unwrap().contains("karakter"), "{r}");
    assert_eq!(val(&mut c, "#t1"), json!(tr));
    // hedefsiz: odaktaki öğeye yazar
    c.ok("browser.type", json!({ "text": "+sonra" }));
    assert_eq!(val(&mut c, "#t1"), json!(format!("{tr}+sonra")));
    // clear
    c.ok("browser.type", json!({ "selector": "#t1", "text": "yeni", "clear": true }));
    assert_eq!(val(&mut c, "#t1"), json!("yeni"));
    // keys kipi (gerçek tuş olayları) ve Türkçe karakter
    let s = snap(&mut c);
    c.ok("browser.type", json!({ "ref": rf(&s, "textbox", "Metin 2"), "text": "ğüşİ Çö", "mode": "keys" }));
    assert_eq!(val(&mut c, "#t2"), json!("ğüşİ Çö"));
    let keys = ev(&mut c, "window.__keys");
    assert!(keys.as_array().unwrap().len() >= 7, "keydown olayı yok: {keys}");
    // key: Control+a, Backspace
    c.ok("browser.key", json!({ "selector": "#t2", "key": "Control+a" }));
    c.ok("browser.key", json!({ "key": "Backspace" }));
    assert_eq!(val(&mut c, "#t2"), json!(""));
    assert!(ev(&mut c, "window.__keys").as_array().unwrap().iter().any(|k| k == "a:C"), "Control+a olayı yok");
    // Tab / Shift+Tab odak taşır
    c.ok("browser.key", json!({ "selector": "#t1", "key": "Tab" }));
    assert_eq!(ev(&mut c, "document.activeElement.id"), json!("t2"));
    c.ok("browser.key", json!({ "key": "Shift+Tab" }));
    assert_eq!(ev(&mut c, "document.activeElement.id"), json!("t1"));
    // ArrowDown seçim kutusunda değeri değiştirir
    c.ok("browser.key", json!({ "selector": "#sehir", "key": "ArrowDown" }));
    assert_eq!(val(&mut c, "#sehir"), json!("izm"));
    // times
    c.ok("browser.key", json!({ "key": "ArrowDown", "times": 1 }));
    assert_eq!(val(&mut c, "#sehir"), json!("ist"));
    // Escape ve F-tuşu kabul edilir; bilinmeyen tuş bad_params
    c.ok("browser.key", json!({ "key": "Escape" }));
    assert_eq!(c.err("browser.key", json!({ "key": "Bilinmeyen" })).code, "bad_params");
    assert_eq!(c.err("browser.key", json!({ "key": "Foo+a" })).code, "bad_params");
    assert_eq!(c.err("browser.key", json!({})).code, "bad_params");
    // yazmaya uygun olmayan öğe
    let e = c.err("browser.type", json!({ "selector": "#gonder", "text": "x" }));
    assert_eq!(e.code, "bad_params", "{e:?}");
    assert_eq!(c.err("browser.type", json!({ "selector": "#t1", "text": "x", "mode": "hızlı" })).code, "bad_params");
    assert_eq!(c.err("browser.type", json!({ "selector": "#t1" })).code, "bad_params");
    // submit: Enter formu gönderir, sayfa gezinir
    let r = c.ok("browser.type", json!({ "selector": "#t3", "text": "ç=1&", "submit": true }));
    assert_eq!(r["navigated"], true, "{r}");
    let u = r["url"].as_str().unwrap();
    assert!(u.contains("/act-sonuc") && u.contains("t3=%C3%A7%3D1%26"), "{u}");
    // key Enter ile gönderme de gezinme bildirir
    open(&mut c, "/act-form");
    let r = c.ok("browser.key", json!({ "selector": "#t4", "key": "Enter" }));
    assert_eq!(r["navigated"], true, "{r}");
}

#[test]
fn fill_select_upload() {
    let Some(mut c) = Client::start() else { return };
    open(&mut c, "/act-form");
    let fields = json!([
        { "selector": "#t1", "value": "ığüşöçİ" }, { "selector": "#t2", "value": "İstanbul'da çok şükür" }, { "selector": "#t3", "value": "3" }, { "selector": "#t4", "value": "4" },
        { "selector": "#t5", "value": "5" }, { "selector": "#t6", "value": "6" }, { "selector": "#t7", "value": "7" }, { "selector": "#t8", "value": "8" },
        { "selector": "#ta", "value": "satır bir\nsatır iki ğ" }, { "selector": "#em", "value": "a@b.co" }, { "selector": "#num", "value": 42 }, { "selector": "#pw", "value": "gizli" },
        { "selector": "#dt", "value": "2026-12-20" }, { "selector": "#rg", "value": 70 }, { "selector": "#sehir", "value": "İzmir" }, { "selector": "#coklu", "value": ["Elma", "c"] },
        { "selector": "#c1", "value": true }, { "selector": "#c2", "value": false }, { "selector": "#r2", "value": true }, { "selector": "#ce", "value": "zengin ğ" }
    ]);
    assert_eq!(fields.as_array().unwrap().len(), 20);
    let (r, ms) = c.timed("browser.fill", json!({ "fields": fields.clone() }));
    assert_eq!(r["count"], 20, "{r}");
    println!("ÖLÇÜM 20 alanlı form doldurma (ilk çağrı)={ms}ms");
    assert_eq!(val(&mut c, "#t1"), json!("ığüşöçİ"));
    assert_eq!(val(&mut c, "#t2"), json!("İstanbul'da çok şükür"));
    assert_eq!(val(&mut c, "#ta"), json!("satır bir\nsatır iki ğ"));
    assert_eq!(val(&mut c, "#em"), json!("a@b.co"));
    assert_eq!(val(&mut c, "#num"), json!("42"));
    assert_eq!(val(&mut c, "#pw"), json!("gizli"));
    assert_eq!(val(&mut c, "#dt"), json!("2026-12-20"));
    assert_eq!(val(&mut c, "#rg"), json!("70"));
    assert_eq!(val(&mut c, "#sehir"), json!("izm"));
    assert_eq!(ev(&mut c, "Array.from(document.getElementById('coklu').selectedOptions).map(function(o){return o.value}).join()"), json!("a,c"));
    assert_eq!(ev(&mut c, "[c1.checked, c2.checked, r1.checked, r2.checked, r3.checked].join()"), json!("true,false,false,true,false"));
    assert_eq!(ev(&mut c, "document.getElementById('ce').textContent"), json!("zengin ğ"));
    // parola değeri sonuçta yok
    assert!(!r.to_string().contains("gizli"), "parola sonuca sızdı: {r}");
    // olaylar
    let evs = ev(&mut c, "window.__ev");
    let evs: Vec<String> = evs.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    for want in ["input:t1", "change:t1", "input:sehir", "change:sehir", "input:ta", "change:em", "input:ce"] {
        assert!(evs.iter().any(|e| e == want), "{want} olayı yok: {evs:?}");
    }
    assert!(evs.iter().any(|e| e == "input:c1" || e == "change:c1"), "onay kutusu olayı yok: {evs:?}");
    // süre: aynı formu tekrar doldur
    let mut times = vec![ms];
    for _ in 0..4 {
        let (_, m) = c.timed("browser.fill", json!({ "fields": fields.clone() }));
        times.push(m);
    }
    times.sort();
    println!("ÖLÇÜM 20 alanlı form doldurma 5 çağrı (ms, sıralı): {times:?}; ortanca {}ms", times[2]);
    assert!(times[2] < 1500, "20 alan çok yavaş: {times:?}");
    // ref ile
    let s = snap(&mut c);
    c.ok("browser.fill", json!({ "fields": [{ "ref": rf(&s, "textbox", "Metin 5"), "value": "ref-ile" }] }));
    assert_eq!(val(&mut c, "#t5"), json!("ref-ile"));
    // hata: hangi alanda olduğu söylenir; öncekiler uygulanmış kalır
    c.ok("browser.fill", json!({ "fields": [{ "selector": "#t1", "value": "" }] }));
    let e = c.err("browser.fill", json!({ "fields": [{ "selector": "#t1", "value": "a" }, { "selector": "#dosya", "value": "x" }] }));
    assert_eq!(e.code, "bad_params");
    assert!(e.message.contains("fields[1]") && e.message.contains("#dosya") && e.message.contains("1 alan dolduruldu"), "{e:?}");
    assert_eq!(val(&mut c, "#t1"), json!("a"));
    let e = c.err("browser.fill", json!({ "fields": [{ "selector": "#sehir", "value": "Mars" }] }));
    assert_eq!(e.code, "not_found", "{e:?}");
    assert!(e.message.contains("fields[0]") && e.message.contains("Ankara"), "{e:?}");
    let e = c.err("browser.fill", json!({ "fields": [{ "selector": "#yok-boyle", "value": "a" }] }));
    assert_eq!(e.code, "not_found");
    let e = c.err("browser.fill", json!({ "fields": [{ "selector": "#pasif", "value": "a" }] }));
    assert_eq!(e.code, "bad_params", "{e:?}");
    assert_eq!(c.err("browser.fill", json!({})).code, "bad_params");
    assert_eq!(c.err("browser.fill", json!({ "fields": [{ "selector": "#t1" }] })).code, "bad_params");
    // radyo grubunda başka düğme seçmek eskisini kapatır; radyo kapatılamaz
    c.ok("browser.fill", json!({ "fields": [{ "selector": "#r3", "value": true }] }));
    assert_eq!(ev(&mut c, "[r1.checked, r2.checked, r3.checked].join()"), json!("false,false,true"));
    assert_eq!(c.err("browser.fill", json!({ "fields": [{ "selector": "#r3", "value": false }] })).code, "bad_params");

    // select
    let r = c.ok("browser.select", json!({ "selector": "#sehir", "labels": ["İstanbul"] }));
    assert_eq!(r["values"], json!(["ist"]), "{r}");
    assert_eq!(val(&mut c, "#sehir"), json!("ist"));
    c.ok("browser.select", json!({ "selector": "#sehir", "values": ["ank"] }));
    assert_eq!(val(&mut c, "#sehir"), json!("ank"));
    c.ok("browser.select", json!({ "selector": "#coklu", "labels": ["Armut", "Çilek"] }));
    assert_eq!(ev(&mut c, "Array.from(document.getElementById('coklu').selectedOptions).map(function(o){return o.value}).join()"), json!("b,c"));
    let s = snap(&mut c);
    c.ok("browser.select", json!({ "ref": rf(&s, "combobox", "Şehir"), "values": ["izm"] }));
    assert_eq!(val(&mut c, "#sehir"), json!("izm"));
    assert!(ev(&mut c, "window.__ev").as_array().unwrap().iter().any(|e| e == "change:sehir"));
    assert_eq!(c.err("browser.select", json!({ "selector": "#sehir", "values": ["yok"] })).code, "not_found");
    assert_eq!(c.err("browser.select", json!({ "selector": "#sehir", "values": ["ank", "izm"] })).code, "bad_params");
    assert_eq!(c.err("browser.select", json!({ "selector": "#t1", "values": ["a"] })).code, "bad_params");
    assert_eq!(c.err("browser.select", json!({ "selector": "#sehir" })).code, "bad_params");

    // upload
    let f = c.root.join("dosya-ığü.txt");
    std::fs::write(&f, "merhaba dünya").unwrap();
    let r = c.ok("browser.upload", json!({ "selector": "#dosya", "paths": [f.display().to_string()] }));
    assert_eq!(r["count"], 1, "{r}");
    let shown = ev(&mut c, "document.getElementById('dosyalar').textContent");
    assert_eq!(shown, json!(format!("dosya-ığü.txt:{}", "merhaba dünya".len())), "değişim olayı tetiklenmedi ya da ad yanlış");
    let e = c.err("browser.upload", json!({ "selector": "#dosya", "paths": [c.root.join("yok.txt").display().to_string()] }));
    assert_eq!(e.code, "not_found", "{e:?}");
    assert!(e.message.contains("yok.txt"));
    assert_eq!(c.err("browser.upload", json!({ "selector": "#t1", "paths": [f.display().to_string()] })).code, "bad_params");
    assert_eq!(c.err("browser.upload", json!({ "selector": "#dosya", "paths": [f.display().to_string(), f.display().to_string()] })).code, "bad_params");
    let r = c.ok("browser.upload", json!({ "selector": "#coklud", "paths": [f.display().to_string(), f.display().to_string()] }));
    assert_eq!(r["count"], 2);
    assert_eq!(c.err("browser.upload", json!({ "selector": "#dosya" })).code, "bad_params");
}

#[test]
fn dialogs_do_not_lock_commands() {
    let Some(mut c) = Client::start() else { return };
    open(&mut c, "/act-dialog");
    // alert: tıklama kilitlenmeden döner
    let t = Instant::now();
    let r = c.ok("browser.click", json!({ "selector": "#al" }));
    assert!(t.elapsed() < Duration::from_secs(5), "tıklama kilitlendi: {:?}", t.elapsed());
    assert_eq!(r["dialog_opened"], true, "{r}");
    assert_eq!(r["dialog"]["type"], "alert");
    assert_eq!(r["dialog"]["message"], "Merhaba iletişim");
    // diğer komutlar hemen dialog_open verir
    let t = Instant::now();
    for cmd in ["browser.snapshot", "browser.click", "browser.eval", "browser.screenshot", "browser._eval"] {
        let p = if cmd == "browser.click" { json!({ "selector": "#cf" }) } else if cmd == "browser.eval" || cmd == "browser._eval" { json!({ "expression": "1" }) } else { json!({}) };
        assert_eq!(c.err(cmd, p).code, "dialog_open", "{cmd}");
    }
    assert!(t.elapsed() < Duration::from_secs(3), "dialog_open yavaş: {:?}", t.elapsed());
    let st = c.ok("browser.dialog", json!({ "action": "status" }));
    assert_eq!(st["open"], true);
    assert_eq!(st["dialog"]["message"], "Merhaba iletişim");
    assert_eq!(c.ok("browser.dialog", json!({}))["open"], true, "action varsayılanı status");
    let a = c.ok("browser.dialog", json!({ "action": "accept" }));
    assert_eq!(a["handled"], true, "{a}");
    assert_eq!(c.ok("browser.dialog", json!({ "action": "status" }))["open"], false);
    assert!(log(&mut c).contains(&"alert-sonrasi".to_string()), "alert sonrası betik koşmadı: {:?}", log(&mut c));
    assert_eq!(c.err("browser.dialog", json!({ "action": "accept" })).code, "not_found");
    assert_eq!(c.err("browser.dialog", json!({ "action": "belki" })).code, "bad_params");
    // confirm: kabul true, ret false
    let r = c.ok("browser.click", json!({ "selector": "#cf" }));
    assert_eq!(r["dialog"]["type"], "confirm");
    c.ok("browser.dialog", json!({ "action": "accept" }));
    c.ok("browser.click", json!({ "selector": "#cf" }));
    c.ok("browser.dialog", json!({ "action": "dismiss" }));
    let l = log(&mut c);
    assert!(l.contains(&"confirm:true".to_string()) && l.contains(&"confirm:false".to_string()), "{l:?}");
    // prompt: metin ve varsayılan
    let r = c.ok("browser.click", json!({ "selector": "#pr" }));
    assert_eq!(r["dialog"]["type"], "prompt");
    assert_eq!(r["dialog"]["default_prompt"], "varsayılan");
    c.ok("browser.dialog", json!({ "action": "accept", "text": "Çağrı ığ" }));
    c.ok("browser.click", json!({ "selector": "#pr" }));
    c.ok("browser.dialog", json!({ "action": "dismiss" }));
    let l = log(&mut c);
    assert!(l.contains(&"prompt:Çağrı ığ".to_string()) && l.contains(&"prompt:null".to_string()), "{l:?}");
    // eval içinde alert
    let t = Instant::now();
    let r = c.ok("browser.eval", json!({ "expression": "alert('eval-uyarı'); 5" }));
    assert!(t.elapsed() < Duration::from_secs(5));
    assert_eq!(r["dialog_opened"], true, "{r}");
    c.ok("browser.dialog", json!({ "action": "accept" }));
    // sonradan (zamanlayıcıyla) açılan kutu: sonraki komut kilitlenmez
    c.ok("browser.click", json!({ "selector": "#gec" }));
    std::thread::sleep(Duration::from_millis(500));
    let t = Instant::now();
    assert_eq!(c.err("browser.snapshot", json!({})).code, "dialog_open");
    assert!(t.elapsed() < Duration::from_secs(2));
    let st = c.ok("browser.dialog", json!({ "action": "status" }));
    assert_eq!(st["dialog"]["message"], "Gecikmeli");
    c.ok("browser.dialog", json!({ "action": "accept" }));
    assert!(log(&mut c).contains(&"gecikmeli-sonrasi".to_string()));
    // batch kutu açılınca durur
    let r = c.ok("browser.batch", json!({ "actions": [{ "cmd": "click", "selector": "#al" }, { "cmd": "click", "selector": "#b" }] }));
    assert_eq!(r["done"], 1, "{r}");
    assert_eq!(r["stopped"]["reason"], "dialog");
    c.ok("browser.dialog", json!({ "action": "accept" }));
    // beforeunload: çıkış engeli kutusu
    c.ok("browser.click", json!({ "selector": "#bu" }));
    let t = Instant::now();
    let r = c.ok("browser.click", json!({ "selector": "#cik", "timeout_ms": 20000 }));
    assert!(t.elapsed() < Duration::from_secs(8), "beforeunload tıklaması kilitlendi: {:?} {r}", t.elapsed());
    let st = c.ok("browser.dialog", json!({ "action": "status" }));
    assert_eq!(st["dialog"]["type"], "beforeunload", "{st} / {r}");
    c.ok("browser.dialog", json!({ "action": "accept" }));
    let w = c.ok("browser.wait_for", json!({ "url": "*/b", "timeout_ms": 8000 }));
    assert!(w["waited_ms"].as_u64().is_some(), "{w}");
}

#[test]
fn wait_for_is_event_driven() {
    let Some(mut c) = Client::start() else { return };
    open(&mut c, "/act-delay");
    let t = Instant::now();
    let w = c.ok("browser.wait_for", json!({ "text": "hazır-metin" }));
    let ms = t.elapsed().as_millis();
    assert!((300..3000).contains(&ms), "bekleme süresi beklenmedik: {ms} ms {w}");
    c.ok("browser.wait_for", json!({ "selector": "#gelen" })); // zaten var: hemen
    // text_gone
    open(&mut c, "/act-delay");
    let w = c.ok("browser.wait_for", json!({ "text_gone": "Geçici metin" }));
    assert!(w["waited_ms"].as_u64().unwrap() >= 500, "{w}");
    // selector durumları: attached önce, visible sonra
    open(&mut c, "/act-delay");
    let a = c.ok("browser.wait_for", json!({ "selector": "#gizli", "selector_state": "attached" }))["waited_ms"].as_u64().unwrap();
    let v = c.ok("browser.wait_for", json!({ "selector": "#gizli" }))["waited_ms"].as_u64().unwrap();
    println!("ÖLÇÜM wait_for attached={a}ms visible(ek)={v}ms");
    assert!(v >= 150, "visible beklemedi: {v}");
    // koşul zaten sağlanıyorsa hemen döner
    let t = Instant::now();
    c.ok("browser.wait_for", json!({ "text": "Gecikmeli" }));
    assert!(t.elapsed() < Duration::from_millis(1500), "{:?}", t.elapsed());
    // zaman aşımı
    let t = Instant::now();
    let e = c.err("browser.wait_for", json!({ "text": "asla-olmayacak", "timeout_ms": 700 }));
    let ms = t.elapsed().as_millis();
    assert_eq!(e.code, "timeout", "{e:?}");
    assert!(e.message.contains("asla-olmayacak") && e.message.contains("700"), "{e:?}");
    assert!((600..2500).contains(&ms), "zaman aşımı süresi: {ms}");
    let e = c.err("browser.wait_for", json!({ "selector": "#yok", "selector_state": "attached", "timeout_ms": 300 }));
    assert_eq!(e.code, "timeout");
    // load_state
    c.ok("browser.navigate", json!({ "url": c.url("/act-delay"), "wait": "none" }));
    c.ok("browser.wait_for", json!({ "load_state": "load" }));
    // ms
    let t = Instant::now();
    c.ok("browser.wait_for", json!({ "ms": 200 }));
    assert!(t.elapsed() >= Duration::from_millis(200));
    // url: gezinme sırasında (bağlam yok olur, yeni belgede sürer)
    open(&mut c, "/act-redirect");
    let w = c.ok("browser.wait_for", json!({ "url": "*act-sonuc*", "timeout_ms": 8000 }));
    assert!(w["url"].as_str().unwrap().contains("/act-sonuc?x=1"), "{w}");
    c.ok("browser.wait_for", json!({ "text": "Sonuç sayfası" }));
    // url: aynı belgede pushState
    open(&mut c, "/act-push");
    let w = c.ok("browser.wait_for", json!({ "url": "*/act-pushed", "timeout_ms": 5000 }));
    assert!(w["url"].as_str().unwrap().ends_with("/act-pushed"), "{w}");
    // düz alt metin eşleşmesi (yıldız yok)
    c.ok("browser.wait_for", json!({ "url": "act-pushed" }));
    // gezinme sırasında text
    open(&mut c, "/act-redirect");
    c.ok("browser.wait_for", json!({ "text": "Sonuç sayfası", "timeout_ms": 8000 }));
    // geçersiz parametreler
    assert_eq!(c.err("browser.wait_for", json!({})).code, "bad_params");
    assert_eq!(c.err("browser.wait_for", json!({ "load_state": "idle" })).code, "bad_params");
    assert_eq!(c.err("browser.wait_for", json!({ "selector": "###", "timeout_ms": 500 })).code, "bad_params");
    // iframe içindeki metin
    open(&mut c, "/act-frame");
    c.ok("browser.wait_for", json!({ "text": "İç Düğme", "timeout_ms": 3000 }));
}

#[test]
fn drag_and_drop() {
    let Some(mut c) = Client::start() else { return };
    open(&mut c, "/act-drag");
    // HTML5 sürükle-bırak
    let r = c.ok("browser.drag", json!({ "from": { "selector": "#src" }, "to": { "selector": "#zone" } }));
    println!("ÖLÇÜM sürükle (HTML5 sayfası) yöntem={}", r["method"]);
    assert_eq!(ev(&mut c, "document.getElementById('sonuc').textContent"), json!("birakildi:kutu-1"), "HTML5 bırakma olmadı: {r}");
    assert_eq!(r["method"], "html5", "{r}");
    // fare tabanlı sürükleme
    let r = c.ok("browser.drag", json!({ "from": "#knob", "to": { "x": 350, "y": 230 } }));
    println!("ÖLÇÜM sürükle (fare sayfası) yöntem={}", r["method"]);
    assert_eq!(r["method"], "mouse", "{r}");
    assert_eq!(ev(&mut c, "window.__mouse"), json!("up@350,230"), "{r}");
    assert_eq!(ev(&mut c, "document.getElementById('knob').style.left"), json!("330px"));
    // ref ile; bilinmeyen hedef
    let s = snap(&mut c);
    let _ = s;
    assert_eq!(c.err("browser.drag", json!({ "from": "#knob" })).code, "bad_params");
    assert_eq!(c.err("browser.drag", json!({ "from": "#yok", "to": "#zone" })).code, "not_found");
    // sürükleme izleyicisi kapanır: sonraki tıklama bozulmaz
    c.ok("browser.click", json!({ "selector": "#hedef2" }));
}

#[test]
fn eval_and_scroll() {
    let Some(mut c) = Client::start() else { return };
    open(&mut c, "/act-scroll");
    assert_eq!(c.ok("browser.eval", json!({ "expression": "1+1" }))["value"], 2);
    let r = c.ok("browser.eval", json!({ "function": "(a, b) => a + b + 'ğ'", "args": [2, 3] }));
    assert_eq!(r["value"], "5ğ", "{r}");
    let r = c.ok("browser.eval", json!({ "expression": "Promise.resolve({a: [1, 'ç']})" }));
    assert_eq!(r["value"], json!({ "a": [1, "ç"] }));
    let r = c.ok("browser.eval", json!({ "expression": "new Promise(function(res){ setTimeout(function(){ res('geç') }, 100) })" }));
    assert_eq!(r["value"], "geç");
    let r = c.ok("browser.eval", json!({ "expression": "undefined" }));
    assert_eq!(r["type"], "undefined", "{r}");
    let r = c.ok("browser.eval", json!({ "expression": "NaN" }));
    assert_eq!(r["value"], "NaN", "{r}");
    let r = c.ok("browser.eval", json!({ "expression": "document.body" }));
    assert_eq!(r["by_reference"], true, "{r}");
    let e = c.err("browser.eval", json!({ "expression": "throw new Error('patladı')" }));
    assert_eq!(e.code, "eval_error");
    assert!(e.message.contains("patladı"), "{e:?}");
    let e = c.err("browser.eval", json!({ "expression": "var = ;" }));
    assert_eq!(e.code, "eval_error", "{e:?}");
    assert_eq!(c.err("browser.eval", json!({})).code, "bad_params");
    // büyük sonuç kırpılır
    let r = c.ok("browser.eval", json!({ "expression": "'x'.repeat(200000)", "max_length": 1000 }));
    assert_eq!(r["truncated"], true);
    assert!(r["value"].as_str().unwrap().len() <= 1000);
    assert_eq!(r["full_length"], 200000, "metnin kendi uzunluğu (eskiden JSON metni: 200002)");
    let r = c.ok("browser.eval", json!({ "expression": "'x'.repeat(200000)" }));
    assert_eq!(r["truncated"], true, "varsayılan sınır uygulanmadı");
    // Kusur 3: metin, metnin kendisinden kesilir (tırnak ve kaçış yok); büyük sınırla bütün gelir.
    let r = c.ok("browser.eval", json!({ "expression": "'<p a=\"b\">\\n'.repeat(30000)", "max_length": 1000 }));
    let v = r["value"].as_str().unwrap();
    assert!(v.starts_with("<p a=\"b\">\n") && !v.contains("\\\""), "{}", &v[..40]);
    assert_eq!((v.len(), r["full_length"].as_u64()), (1000, Some(300_000)), "10 bayt × 30000");
    let r = c.ok("browser.eval", json!({ "expression": "'<p a=\"b\">\\n'.repeat(30000)", "max_length": 20_000_000 }));
    assert_eq!((r["value"].as_str().unwrap().len(), r.get("truncated").cloned()), (300_000, None));
    // öğe üzerinde işlev
    let s = snap(&mut c);
    let _ = s;
    let r = c.ok("browser.eval", json!({ "selector": "#alt", "function": "function(p){ return p + this.textContent }", "args": ["->"] }));
    assert_eq!(r["value"], "->Alt paragraf", "{r}");

    // kaydırma
    let r = c.ok("browser.scroll", json!({ "dy": 500 }));
    assert_eq!(r["scroll"]["y"], 500, "{r}");
    assert_eq!(ev(&mut c, "window.scrollY"), json!(500));
    let r = c.ok("browser.scroll", json!({ "to": "bottom" }));
    assert_eq!(r["scroll"]["y"], r["scroll"]["max_y"]);
    assert!(r["scroll"]["y"].as_f64().unwrap() > 2000.0);
    let r = c.ok("browser.scroll", json!({ "dy": 100 }));
    assert_eq!(r["scroll"]["moved"], false, "{r}");
    c.ok("browser.scroll", json!({ "to": "top" }));
    assert_eq!(ev(&mut c, "window.scrollY"), json!(0));
    // kaydırılabilir kutu
    let r = c.ok("browser.scroll", json!({ "selector": "#kutu", "dy": 200 }));
    assert_eq!(r["scroll"]["y"], 200, "{r}");
    assert_eq!(ev(&mut c, "document.getElementById('kutu').scrollTop"), json!(200));
    assert_eq!(ev(&mut c, "window.scrollY"), json!(0));
    // hedefe kaydır
    c.ok("browser.scroll", json!({ "selector": "#alt" }));
    assert!(ev(&mut c, "window.scrollY").as_f64().unwrap() > 1000.0);
    assert_eq!(c.err("browser.scroll", json!({})).code, "bad_params");
    assert_eq!(c.err("browser.scroll", json!({ "to": "orta" })).code, "bad_params");
}

#[test]
fn batch_runs_in_order_and_stops_on_first_error() {
    let Some(mut c) = Client::start() else { return };
    open(&mut c, "/act-form");
    // ilk hatada durur; sonrakiler çalışmaz
    let r = c.ok(
        "browser.batch",
        json!({ "actions": [
            { "cmd": "browser.fill", "fields": [{ "selector": "#t1", "value": "a" }] },
            { "action": "type", "selector": "#t2", "text": "b" },
            { "cmd": "click", "selector": "#c1" },
            { "cmd": "browser.click", "selector": "#yok-boyle" },
            { "cmd": "browser.type", "selector": "#t4", "text": "asla" }
        ] }),
    );
    assert_eq!(r["done"], 3, "{r}");
    assert_eq!(r["total"], 5);
    assert_eq!(r["ok"], false);
    assert_eq!(r["failed"]["index"], 3, "{r}");
    assert_eq!(r["failed"]["error"]["code"], "not_found");
    assert_eq!(r["results"].as_array().unwrap().len(), 3);
    assert_eq!(r["results"][0]["result"]["count"], 1);
    assert_eq!(val(&mut c, "#t1"), json!("a"));
    assert_eq!(val(&mut c, "#t2"), json!("b"));
    assert_eq!(ev(&mut c, "document.getElementById('c1').checked"), json!(true));
    assert_eq!(val(&mut c, "#t4"), json!(""), "hatadan sonraki eylem çalıştı");
    // batch içinde batch yok; hiçbir şey çalışmaz
    let e = c.err("browser.batch", json!({ "actions": [{ "cmd": "type", "selector": "#t5", "text": "x" }, { "cmd": "browser.batch", "actions": [] }] }));
    assert_eq!(e.code, "bad_params", "{e:?}");
    assert_eq!(val(&mut c, "#t5"), json!(""), "doğrulama öncesi eylem çalıştı");
    assert_eq!(c.err("browser.batch", json!({})).code, "bad_params");
    assert_eq!(c.err("browser.batch", json!({ "actions": [{ "selector": "#t1" }] })).code, "bad_params");
    assert_eq!(c.err("browser.batch", json!({ "actions": [{ "cmd": "click", "selector": "#t1" }], "snapshot_after": "bazen" })).code, "bad_params");
    // başarılı batch
    let r = c.ok("browser.batch", json!({ "actions": [{ "cmd": "type", "selector": "#t6", "text": "x" }] }));
    assert_eq!(r["ok"], true);
    assert!(r.get("failed").is_none());
    // ref'ler batch içinde korunur; snapshot_after each
    let s = snap(&mut c);
    let t7 = rf(&s, "textbox", "Metin 7");
    let t8 = rf(&s, "textbox", "Metin 8");
    let r = c.ok(
        "browser.batch",
        json!({ "snapshot_after": "each", "actions": [
            { "cmd": "browser.type", "ref": t7, "text": "yedi" },
            { "cmd": "browser.type", "ref": t8, "text": "sekiz" },
            { "cmd": "browser.click", "ref": rf(&s, "checkbox", "Bir") }
        ] }),
    );
    assert_eq!(r["done"], 3, "{r}");
    assert_eq!(val(&mut c, "#t7"), json!("yedi"));
    assert_eq!(val(&mut c, "#t8"), json!("sekiz"));
    for i in 0..3 {
        assert!(r["results"][i]["snapshot"]["text"].as_str().unwrap().contains("textbox"), "ara görüntü yok: {}", r["results"][i]);
    }
    // snapshot_after end
    let r = c.ok("browser.batch", json!({ "snapshot_after": "end", "actions": [{ "cmd": "hover", "selector": "#t1" }] }));
    assert!(r["snapshot"]["text"].as_str().unwrap().contains("Metin 1"), "{r}");
    assert!(r["results"][0].get("snapshot").is_none());
    // gezinme eylemi de batch içinde çalışır
    let r = c.ok("browser.batch", json!({ "actions": [{ "cmd": "browser.navigate", "url": c.url("/b") }, { "cmd": "wait_for", "text": "B" }] }));
    assert_eq!(r["done"], 2, "{r}");
}

#[test]
fn click_inside_iframe() {
    let Some(mut c) = Client::start() else { return };
    open(&mut c, "/act-frame");
    let read = |c: &mut Client| ev(c, "document.getElementById('cf').contentDocument.getElementById('n').textContent");
    assert_eq!(read(&mut c), json!("0"));
    c.ok("browser.click", json!({ "selector": "#ic" }));
    assert_eq!(read(&mut c), json!("1"), "seçiciyle iframe içi tıklama");
    let s = snap(&mut c);
    let el = s["elements"].as_array().unwrap().iter().find(|e| e["name"].as_str().is_some_and(|n| n.contains("İç Düğme"))).unwrap_or_else(|| panic!("iç düğme yok: {}", s["text"]));
    assert_eq!(el["frame"], "f1");
    c.ok("browser.click", json!({ "ref": el["ref"] }));
    assert_eq!(read(&mut c), json!("2"), "ref ile iframe içi tıklama");
    let t = c.ok("browser._resolve", json!({ "selector": "#ic" }));
    c.ok("browser.click", json!({ "x": t["x"], "y": t["y"] }));
    assert_eq!(read(&mut c), json!("3"), "koordinatla iframe içi tıklama");
    // dış düğme etkilenmez
    c.ok("browser.click", json!({ "selector": "#dis" }));
    assert_eq!(log(&mut c), vec!["dis".to_string()]);
    c.ok("browser.hover", json!({ "selector": "#ic" }));
}
