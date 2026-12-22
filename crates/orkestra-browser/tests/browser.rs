//! Gerçek penceresiz tarayıcıyla sınamalar (yerel sunucudaki sayfalar, geçici profil).
//! Gerçek siteye bağlanılmaz; kullanıcının tarayıcısına dokunulmaz.
mod support;

use serde_json::{json, Value};
use support::*;

fn text(v: &Value) -> String {
    v["text"].as_str().unwrap_or("").to_string()
}

#[test]
fn status_before_open_does_not_launch_browser() {
    let Some(mut c) = Client::start() else { return };
    let st = c.ok("browser.status", json!({}));
    assert_eq!(st["open"], false, "{st}");
    assert_eq!(st["available"], true, "kurulu tarayıcı bulunamadı: {st}");
    // `_page_url` açık değilken boş adres verir ve tarayıcıyı başlatmaz.
    let u = c.ok("browser._page_url", json!({}));
    assert_eq!(u["url"], "");
    assert_eq!(procs_with(&c.marker), 0, "status/_page_url tarayıcıyı başlattı");
    let e = c.err("browser.navigate", json!({ "url": c.url("/a") }));
    assert_eq!(e.code, "not_open");
    assert_eq!(procs_with(&c.marker), 0, "navigate tarayıcıyı başlattı");
    let e = c.err("browser.nope", json!({}));
    assert_eq!(e.code, "not_found");
}

#[test]
fn open_navigate_tabs_history_close() {
    let Some(mut c) = Client::start() else { return };
    let (open, open_ms) = c.timed("browser.open", json!({ "url": c.url("/a") }));
    assert_eq!(open["open"], true, "{open}");
    assert_eq!(open["launched"], true);
    assert_eq!(open["mode"], "orkestra");
    let pid = open["pid"].as_u64().expect("pid yok") as u32;
    assert!(pid_alive(pid));
    assert_eq!(open["selected"]["url"], c.url("/a"));
    assert_eq!(c.ok("browser._page_url", json!({}))["url"], c.url("/a"));

    let (n, nav_ms) = c.timed("browser.navigate", json!({ "url": c.url("/b") }));
    assert_eq!(n["url"], c.url("/b"));
    assert_eq!(n["title"], "Sayfa B");
    println!("ÖLÇÜM open+ilk gezinme={open_ms}ms navigate={nav_ms}ms");

    // geri, ileri, yenile
    let b = match c.call("browser.back", json!({ "timeout_ms": 4000 })) {
        Ok(b) => b,
        Err(e) => panic!("back: {e:?}; olaylar: {}", c.ok("browser._events", json!({ "last": 30 }))),
    };
    assert_eq!(b["url"], c.url("/a"), "{b}");
    let f = c.ok("browser.forward", json!({}));
    assert_eq!(f["url"], c.url("/b"), "{f}");
    let e = c.err("browser.forward", json!({}));
    assert_eq!(e.code, "not_found");
    let r = c.ok("browser.reload", json!({}));
    assert_eq!(r["url"], c.url("/b"));
    // başlık Türkçe karakter
    c.ok("browser.navigate", json!({ "url": c.url("/tr") }));
    assert_eq!(c.ok("browser.tabs", json!({}))["tabs"][0]["title"], "Türkçe: çğıöşü");
    // aynı belge içi gezinme (parça): yükleme olayı beklenmez, takılmaz
    c.ok("browser.navigate", json!({ "url": c.url("/hash") }));
    let h = c.ok("browser.navigate", json!({ "url": format!("{}#alt", c.url("/hash")), "timeout_ms": 5000 }));
    assert!(h["url"].as_str().unwrap().ends_with("#alt"), "{h}");
    // wait: none hemen döner; kötü wait değeri bad_params
    let _ = c.ok("browser.navigate", json!({ "url": c.url("/a"), "wait": "none" }));
    assert_eq!(c.err("browser.navigate", json!({ "url": c.url("/a"), "wait": "yarın" })).code, "bad_params");
    assert_eq!(c.err("browser.navigate", json!({})).code, "bad_params");
    // olmayan sunucu: gezinme hatası
    let e = c.err("browser.navigate", json!({ "url": "http://127.0.0.1:1/yok", "timeout_ms": 8000 }));
    assert_eq!(e.code, "cdp_error", "{e:?}");

    // sekmeler
    c.ok("browser.navigate", json!({ "url": c.url("/a") }));
    let t = c.ok("browser.tab.new", json!({ "url": c.url("/form") }));
    assert_eq!(t["count"], 2, "{t}");
    assert_eq!(t["selected"], 1);
    assert_eq!(c.ok("browser._page_url", json!({}))["url"], c.url("/form"));
    let t = c.ok("browser.tab.select", json!({ "index": 0 }));
    assert_eq!(t["selected"], 0);
    assert_eq!(c.ok("browser._page_url", json!({}))["url"], c.url("/a"));
    assert_eq!(c.err("browser.tab.select", json!({ "index": 9 })).code, "not_found");
    assert_eq!(c.err("browser.tab.select", json!({})).code, "bad_params");
    let t = c.ok("browser.tab.close", json!({ "index": 1 }));
    assert_eq!(t["count"], 1, "{t}");
    assert_eq!(t["selected"], 0);

    // kapat: tarayıcı süreci kalmaz
    let cl = c.ok("browser.close", json!({}));
    assert_eq!(cl["closed"], true);
    assert_eq!(cl["browser_closed"], true);
    assert!(!pid_alive(pid), "browser.close sonrası ana tarayıcı süreci yaşıyor");
    assert_eq!(procs_with(&c.marker), 0, "browser.close sonrası artık süreç var");
    let st = c.ok("browser.status", json!({}));
    assert_eq!(st["open"], false);
    assert_eq!(c.ok("browser.close", json!({}))["was_open"], false);
    // kapattıktan sonra yeniden açılır
    let o = c.ok("browser.open", json!({}));
    assert_eq!(o["launched"], true);
}

#[test]
fn stdin_close_leaves_no_process() {
    let Some(mut c) = Client::start() else { return };
    let o = c.ok("browser.open", json!({ "url": c.url("/a") }));
    let pid = o["pid"].as_u64().unwrap() as u32;
    assert!(procs_with(&c.marker) > 0, "tarayıcı süreci görünmüyor (işaret: {})", c.marker);
    assert!(c.close_stdin_and_wait(30), "stdin kapanınca program çıkmadı");
    assert!(!pid_alive(pid), "stdin kapanınca tarayıcı yaşıyor");
    assert_eq!(procs_with(&c.marker), 0, "stdin kapanışı sonrası artık süreç var");
}

#[test]
fn program_crash_leaves_no_browser_process() {
    let Some(mut c) = Client::start() else { return };
    let o = c.ok("browser.open", json!({ "url": c.url("/a") }));
    let pid = o["pid"].as_u64().unwrap() as u32;
    assert!(procs_with(&c.marker) > 1, "tarayıcının alt süreçleri görünmüyor");
    c.crash_program(); // temizlik kodu çalışmadan: yalnız iş nesnesi (KILL_ON_JOB_CLOSE) tarayıcıyı kapatabilir
    let t = std::time::Instant::now();
    while pid_alive(pid) && t.elapsed().as_secs() < 10 {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(!pid_alive(pid), "program çökünce tarayıcı yaşıyor");
    assert_eq!(procs_with(&c.marker), 0, "program çökünce artık süreç kaldı");
}

#[test]
fn snapshot_roles_turkish_and_interactive_only() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({ "url": c.url("/form") }));
    let (full, ms) = c.timed("browser.snapshot", json!({}));
    println!("ÖLÇÜM snapshot(form)={ms}ms");
    let t = text(&full);
    assert!(t.contains("heading \"Kayıt Formu\""), "{t}");
    assert!(t.contains("button \"Gönder\""), "{t}");
    assert!(t.contains("button \"Pasif Düğme\" disabled"), "{t}");
    assert!(t.contains("checkbox \"Onaylıyorum\" checked"), "{t}");
    assert!(t.contains("link \"İkinci sayfa\""), "{t}");
    assert!(Client::find_ref(&full, "button", "Gönder").is_some());
    let only = c.ok("browser.snapshot", json!({ "interactive_only": true }));
    let tt = text(&only);
    assert!(tt.contains("button \"Gönder\"") && !tt.contains("heading"), "{tt}");
    assert!(only["count"].as_u64().unwrap() < full["count"].as_u64().unwrap());
    for e in only["elements"].as_array().unwrap() {
        assert!(["button", "link", "textbox", "checkbox", "combobox", "listbox", "option", "menuitem"].contains(&e["role"].as_str().unwrap()), "{e}");
    }
    // Türkçe karakterler bozulmadan gelir.
    c.ok("browser.navigate", json!({ "url": c.url("/tr") }));
    let tr = c.ok("browser.snapshot", json!({}));
    let t = text(&tr);
    assert!(t.contains("Çiğdem Şükrü İığ ÖÜ"), "{t}");
    assert!(t.contains("button \"Şükrü'nün Düğmesi\""), "{t}");
    assert!(t.contains("ğüşiöçı ĞÜŞİÖÇ"), "{t}");
    assert_eq!(tr["title"], "Türkçe: çğıöşü");
}

#[test]
fn snapshot_iframe_and_shadow_root() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({ "url": c.url("/frame") }));
    let s = c.ok("browser.snapshot", json!({ "interactive_only": true, "boxes": true }));
    let t = text(&s);
    assert!(t.contains("button \"Dış Düğme\""), "{t}");
    assert!(t.contains("button \"İç Düğme\""), "iframe içeriği görünmüyor:\n{t}");
    let inner = s["elements"].as_array().unwrap().iter().find(|e| e["name"] == "İç Düğme").unwrap().clone();
    assert_eq!(inner["frame"], "f1");
    // Hedef çözümleme: iç düğmenin noktası iframe'in içinde ve o noktada iframe öğesi var.
    let r = c.ok("browser._resolve", json!({ "ref": inner["ref"] }));
    let (x, y) = (r["x"].as_f64().unwrap(), r["y"].as_f64().unwrap());
    let rect = c.ok("browser._eval", json!({ "expression": "(function(){var r=document.getElementById('cf').getBoundingClientRect();return [r.left,r.top,r.right,r.bottom,document.elementFromPoint(" .to_string() + &format!("{x},{y}") + ").id]})()" }));
    let v = rect["value"].as_array().unwrap().clone();
    assert!(x >= v[0].as_f64().unwrap() && x <= v[2].as_f64().unwrap() && y >= v[1].as_f64().unwrap() && y <= v[3].as_f64().unwrap(), "nokta iframe dışında: ({x},{y}) {v:?}");
    assert_eq!(v[4], "cf", "noktada iframe yok: {v:?}");
    // seçici de iframe içini bulur
    let r2 = c.ok("browser._resolve", json!({ "selector": "#ic" }));
    assert!((r2["x"].as_f64().unwrap() - x).abs() < 2.0 && (r2["y"].as_f64().unwrap() - y).abs() < 2.0, "{r2} {r}");

    c.ok("browser.navigate", json!({ "url": c.url("/shadow") }));
    let s = c.ok("browser.snapshot", json!({}));
    let t = text(&s);
    assert!(t.contains("button \"Gölge Düğme\""), "gölge kök içeriği görünmüyor:\n{t}");
    assert!(t.contains("\"Gölge Alan\""), "{t}");
    let g = Client::find_ref(&s, "button", "Gölge Düğme").unwrap();
    let r = c.ok("browser._resolve", json!({ "ref": g }));
    assert!(r["w"].as_f64().unwrap() > 5.0, "{r}");
    // CSS seçici gölge köke de iner
    let r = c.ok("browser._resolve", json!({ "selector": "#gb" }));
    assert_eq!(r["source"], "selector");
    assert_eq!(c.err("browser._resolve", json!({ "selector": "#yok-boyle-bir-sey" })).code, "not_found");
    assert_eq!(c.err("browser._resolve", json!({ "selector": "###" })).code, "bad_params");
    let p = c.ok("browser._resolve", json!({ "x": 10, "y": 12 }));
    assert_eq!(p["source"], "point");
    assert_eq!(c.err("browser._resolve", json!({})).code, "bad_params");
}

#[test]
fn snapshot_diff_and_stale_ref() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({ "url": c.url("/dyn") }));
    let s1 = c.ok("browser.snapshot", json!({}));
    let first = Client::find_ref(&s1, "button", "İlk Düğme").unwrap();
    assert!(!text(&s1).contains("Sonradan"), "{}", text(&s1));
    // Fark istenmişken önceki görüntü varsa yalnız değişenler gelir.
    std::thread::sleep(std::time::Duration::from_millis(3000));
    let d = c.ok("browser.snapshot", json!({ "diff": true }));
    let added = d["diff"]["added"].as_array().unwrap();
    assert_eq!(added.len(), 1, "{d}");
    assert!(text(&d).contains("hazır"), "metin değişimi farkta yok: {}", text(&d));
    assert!(text(&d).contains("+ ") && text(&d).contains("Sonradan Gelen"), "{}", text(&d));
    // Aynı öğe aynı ref'i korur; hedef çözümlenir.
    let first2 = Client::find_ref(&c.ok("browser.snapshot", json!({ "interactive_only": true })), "button", "İlk Düğme").unwrap();
    assert_eq!(first, first2);
    c.ok("browser._resolve", json!({ "ref": first2 }));
    // Aynı görüntüde yeniden diff: fark yok.
    c.ok("browser.snapshot", json!({}));
    let d2 = c.ok("browser.snapshot", json!({ "diff": true }));
    // Süzgeç farklıysa fark yapılmaz, tam görüntü verilir.
    let dx = c.ok("browser.snapshot", json!({ "diff": true, "interactive_only": true }));
    assert_eq!(dx["diff"]["full"], true, "{dx}");
    assert_eq!(d2["diff"]["added"].as_array().unwrap().len(), 0, "{d2}");
    assert!(text(&d2).contains("fark yok"), "{}", text(&d2));

    // Uydurma ref: stale_ref, tıklanacak yer verilmez.
    let e = c.err("browser._resolve", json!({ "ref": "e99999" }));
    assert_eq!(e.code, "stale_ref");
    assert!(e.message.contains("yeniden görüntü al"), "{}", e.message);
    // Gezinme sonrası eski ref: stale_ref.
    c.ok("browser.navigate", json!({ "url": c.url("/form") }));
    assert_eq!(c.err("browser._resolve", json!({ "ref": first2 })).code, "stale_ref");
    // Yeni görüntüden sonra eski sayfanın ref'i yine geçersiz; yeni ref çalışır.
    let s = c.ok("browser.snapshot", json!({}));
    assert_eq!(c.err("browser._resolve", json!({ "ref": first2 })).code, "stale_ref");
    let g = Client::find_ref(&s, "button", "Gönder").unwrap();
    assert_ne!(g, first2, "ref numarası yeniden kullanıldı");
    c.ok("browser._resolve", json!({ "ref": g }));
    // Öğe DOM'dan kalkarsa: stale_ref.
    c.ok("browser._eval", json!({ "expression": "document.getElementById('gonder').remove()" }));
    assert_eq!(c.err("browser._resolve", json!({ "ref": g })).code, "stale_ref");
}

#[test]
fn screenshot_modes_long_edge_and_pdf() {
    let Some(mut c) = Client::start() else { return };
    c.ok("browser.open", json!({ "url": c.url("/long") }));
    let (view, ms) = c.timed("browser.screenshot", json!({}));
    println!("ÖLÇÜM screenshot(görünen alan)={ms}ms");
    let img = &view["image"];
    let path = img["path"].as_str().unwrap();
    assert!(!path.is_empty() && std::path::Path::new(path).is_file(), "{view}");
    assert_eq!(img["mime"], "image/png");
    let bytes = std::fs::read(path).unwrap();
    assert_eq!(&bytes[1..4], b"PNG");
    assert_eq!(bytes.len() as u64, img["bytes"].as_u64().unwrap());
    let (vw, vh) = (img["width"].as_u64().unwrap(), img["height"].as_u64().unwrap());
    assert!(vw.max(vh) <= 1568);
    assert!(view["text"].as_str().unwrap().contains("görünen alan"));

    // tam sayfa: görünen alandan çok daha uzun
    let (full, ms) = c.timed("browser.screenshot", json!({ "full_page": true, "long_edge": 0 }));
    println!("ÖLÇÜM screenshot(tam sayfa)={ms}ms");
    assert!(full["image"]["height"].as_u64().unwrap() > 3000, "{full}");
    // uzun kenar sınırı: tam sayfa 3000+ piksel, sınır 800
    let small = c.ok("browser.screenshot", json!({ "full_page": true, "long_edge": 800 }));
    let (sw, sh) = (small["image"]["width"].as_u64().unwrap(), small["image"]["height"].as_u64().unwrap());
    assert!(sw.max(sh) <= 800 && sw.max(sh) >= 700, "uzun kenar {sw}x{sh}");
    // ayardaki sınır
    c.set_setting("image_long_edge", json!(500));
    let by_setting = c.ok("browser.screenshot", json!({}));
    assert!(by_setting["image"]["width"].as_u64().unwrap().max(by_setting["image"]["height"].as_u64().unwrap()) <= 500, "{by_setting}");
    c.set_setting("image_long_edge", json!(1568));
    // öğe
    let el = c.ok("browser.screenshot", json!({ "selector": "#son", "long_edge": 0 }));
    let (ew, eh) = (el["image"]["width"].as_u64().unwrap(), el["image"]["height"].as_u64().unwrap());
    assert!(ew < 300 && eh < 100 && ew > 10 && eh > 5, "öğe görüntüsü {ew}x{eh}: {el}");
    let s = c.ok("browser.snapshot", json!({ "interactive_only": true }));
    let r = Client::find_ref(&s, "button", "Sondaki").unwrap();
    let el2 = c.ok("browser.screenshot", json!({ "ref": r, "long_edge": 0 }));
    assert!((el2["image"]["width"].as_u64().unwrap() as i64 - ew as i64).abs() <= 2);
    assert_eq!(c.err("browser.screenshot", json!({ "ref": "e99999" })).code, "stale_ref");

    // pdf (başsız)
    c.ok("browser.navigate", json!({ "url": c.url("/print") }));
    let out = c.root.join("cikti.pdf");
    let pdf = c.ok("browser.pdf", json!({ "path": out.display().to_string() }));
    let b = std::fs::read(&out).unwrap();
    assert!(b.starts_with(b"%PDF"), "PDF başlığı yok");
    assert_eq!(pdf["bytes"].as_u64().unwrap() as usize, b.len());
    // yol verilmezse indirme klasörüne
    let pdf2 = c.ok("browser.pdf", json!({}));
    assert!(pdf2["path"].as_str().unwrap().contains("dl"), "{pdf2}");
    assert!(std::path::Path::new(pdf2["path"].as_str().unwrap()).is_file());
}

#[test]
fn user_mode_unreachable_gives_one_step_and_never_falls_back() {
    // Gerçek varsayılan profile ve 9222'ye BAKILMAZ: sınama ortam değişkenleri boş klasör ve kapalı port verir.
    let empty = std::env::temp_dir().join(format!("okb-bos-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    let Some(mut c) = Client::start_with(Opts {
        settings: json!({ "profile": "kullanici" }),
        env: vec![("ORKESTRA_BROWSER_USER_DATA_DIR".into(), empty.display().to_string()), ("ORKESTRA_BROWSER_USER_PORT".into(), "1".into())],
        ..Default::default()
    }) else {
        return;
    };
    let e = c.err("browser.open", json!({}));
    assert_eq!(e.code, "user_browser_unreachable", "{e:?}");
    assert!(e.message.contains("inspect/#remote-debugging"), "{}", e.message);
    assert_eq!(procs_with(&c.marker), 0, "kullanici kipi sessizce tarayıcı başlattı");
    assert_eq!(c.ok("browser.status", json!({}))["open"], false);
    drop(c);
    let _ = std::fs::remove_dir_all(&empty);
}

#[test]
fn user_mode_connects_and_close_only_drops_connection() {
    // Kullanıcı tarayıcısı yerine KENDİ başsız geçici tarayıcımızı başlatıp ona `kullanici` kipiyle bağlanılır.
    let Some(mut owner) = Client::start() else { return };
    let o = owner.ok("browser.open", json!({ "url": owner.url("/a") }));
    let pid = o["pid"].as_u64().unwrap() as u32;
    let ud = owner.profile.clone();
    let port_file = ud.join("DevToolsActivePort");
    assert!(port_file.is_file());
    // İkinci program (kullanici kipi) bu profili "varsayılan kullanıcı profili" diye görür.
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_orkestra-browser"))
        .env("ORKESTRA_BROWSER_USER_DATA_DIR", &ud)
        .env("ORKESTRA_BROWSER_USER_PORT", "0")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    use std::io::{BufRead, Write};
    let mut line = String::new();
    out.read_line(&mut line).unwrap(); // browser.ready
    let mut ask = |id: u64, cmd: &str| -> Value {
        writeln!(stdin, "{}", json!({ "id": id, "cmd": cmd, "params": {}, "settings": { "profile": "kullanici" } })).unwrap();
        stdin.flush().unwrap();
        let mut l = String::new();
        out.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap()
    };
    let r = ask(1, "browser.open");
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["result"]["mode"], "kullanici");
    assert!(r["result"]["pid"].is_null(), "kullanici kipinde süreç kimliği olmamalı");
    assert_eq!(r["result"]["tabs"], 1);
    let r = ask(2, "browser.close");
    assert_eq!(r["result"]["closed"], true);
    assert_eq!(r["result"]["browser_closed"], false);
    assert!(pid_alive(pid), "kullanici kipinde browser.close tarayıcıyı kapattı");
    // Program çıkarken de tarayıcıya dokunmaz.
    let r = ask(3, "browser.open");
    assert_eq!(r["ok"], true, "{r}");
    drop(stdin);
    let _ = child.wait();
    assert!(pid_alive(pid), "program çıkışı kullanıcı tarayıcısını kapattı");
    finish(owner, pid);
}

fn finish(mut owner: Client, pid: u32) {
    // Kendi başlattığımız tarayıcıyı kendimiz kapatırız.
    assert_eq!(owner.ok("browser.status", json!({}))["open"], true);
    owner.ok("browser.close", json!({}));
    assert!(!pid_alive(pid));
}

/// Gerçek kullanıcı tarayıcısına bağlanma (`kullanici` kipi). KOŞULMAZ: Han elle koşar (`cargo test -p orkestra-browser -- --ignored kullanici_gercek`).
/// Önkoşul: kullanıcı tarayıcıda `chrome://inspect/#remote-debugging` iznini açmış ya da tarayıcı `--remote-debugging-port=9222` ile açılmış olmalı (doğrulanamadı: izin kutusunun tam adı).
/// Beklenen: bağlanır, `browser.tabs` kullanıcının sekmelerini listeler, `browser.close` kullanıcının tarayıcısını KAPATMAZ.
#[test]
#[ignore = "gerçek kullanıcı tarayıcısı gerekir; Han koşar"]
fn kullanici_gercek_tarayiciya_baglanir_ve_kapatmaz() {
    let Some(mut c) = Client::start_with(Opts { settings: json!({ "profile": "kullanici" }), no_profile_env: true, ..Default::default() }) else { return };
    let tabs = c.ok("browser.tabs", json!({}));
    assert!(tabs["tabs"].as_array().is_some_and(|t| !t.is_empty()), "kullanıcının sekmeleri listelenmedi: {tabs}");
    c.ok("browser.close", json!({}));
    assert!(c.ok("browser.status", json!({}))["open"] == false);
}

/// Beklenen (orkestra-medya-2): penceresiz tarayıcıya farklı içerik veren sayfa, Orkestra'nın açtığı penceresiz
/// tarayıcıya da sonuç sayfasını verir: ilk sekmede ve sonradan açılan sekmede; sayfa içindeki
/// `navigator.userAgent` de `Headless` sözcüğünü taşımaz, tarayıcının kendi sürümü kalır.
#[test]
fn headless_browser_gets_the_same_page_as_a_windowed_one() {
    let Some(mut c) = Client::start() else { return };
    let open = c.ok("browser.open", json!({ "url": c.url("/arama") }));
    assert_eq!(open["selected"]["title"], "Sonuçlar", "{open}");
    c.ok("browser.tab.new", json!({ "url": c.url("/arama"), "wait": "load" }));
    let ua = c.ok("browser._eval", json!({ "expression": "document.title + '|' + navigator.userAgent" }))["value"].as_str().unwrap().to_string();
    assert!(ua.starts_with("Sonuçlar|") && ua.contains("Chrome/") && !ua.contains("Headless"), "{ua}");
}
