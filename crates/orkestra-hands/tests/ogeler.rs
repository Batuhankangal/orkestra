//! Öğe komutlarının sınamaları (`pc.tree`, `pc.element.*`): sahte arka uçla işleyici mantığı,
//! gerçek masaüstünde yalnız salt okur ağaç okuma, gerçek öğe eylemi `#[ignore]` (Han koşar).

use orkestra_hands::backend::*;
use orkestra_hands::engine::Engine;
use orkestra_hands::mock::{Fixture, MockBackend};
use orkestra_hands::protocol::{Settings, Takeover};
use serde_json::{Value, json};
use std::sync::Arc;

fn node(index: u32, key: &str, name: &str, role: &str, value: Option<&str>, states: &[&str], rect: Rect) -> ElementNode {
    ElementNode {
        index,
        key: key.into(),
        parent: if index == 0 { None } else { Some(0) },
        depth: if index == 0 { 0 } else { 1 },
        name: name.into(),
        role: role.into(),
        automation_id: String::new(),
        class: String::new(),
        value: value.map(str::to_string),
        states: states.iter().map(|s| s.to_string()).collect(),
        actions: vec![],
        rect,
    }
}

fn setup(fx: Fixture) -> (Arc<Engine>, Arc<MockBackend>) {
    let mock = Arc::new(MockBackend::with_fixture(fx));
    let backend: Arc<dyn Backend> = mock.clone();
    (Engine::new(backend, Arc::new(|_| {})), mock)
}

fn settings(t: Takeover) -> Settings {
    Settings { takeover: t, indicator: false, ..Settings::default() }
}

fn run(e: &Engine, cmd: &str, p: Value, s: &Settings) -> Result<Value, orkestra_hands::protocol::HandsError> {
    e.run(cmd, &p, s)
}

fn input_lines(m: &MockBackend) -> Vec<String> {
    m.log().into_iter().filter(|l| l.starts_with("mouse_") || l.starts_with("key_") || l.starts_with("window_op")).collect()
}

#[test]
fn tree_okur_onbellekler_ve_metin_verir() {
    let (e, _m) = setup(Fixture::default());
    let r = run(&e, "pc.tree", json!({ "window": "w:1001" }), &settings(Takeover::Fallback)).unwrap();
    assert_eq!(r["window"], "w:1001");
    assert_eq!(r["elements"].as_array().unwrap().len(), 5, "fixture'da 5 öğe var");
    assert_eq!(r["truncated"], false);
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("[1] Button \"Tamam\""), "{text}");
    assert!(text.contains("  [2] Edit \"Ad\""), "girinti: {text}");
    assert!(e.session.trees.lock().unwrap().contains_key("w:1001"));
    // pencere verilmezse ön plandaki pencere (fixture'da w:1001) okunur
    let r2 = run(&e, "pc.tree", json!({}), &settings(Takeover::Fallback)).unwrap();
    assert_eq!(r2["window"], "w:1001");
    assert_eq!(r2["title"], "Sınama Penceresi");
}

#[test]
fn tree_sorgu_ve_sinir() {
    let (e, _m) = setup(Fixture::default());
    let s = settings(Takeover::Fallback);
    let r = run(&e, "pc.tree", json!({ "window": "w:1001", "query": "kabul" }), &s).unwrap();
    let els = r["elements"].as_array().unwrap();
    assert_eq!(els.len(), 1, "yalnız 'Kabul ediyorum' uyar");
    assert_eq!(els[0]["n"], 3);
    let r = run(&e, "pc.tree", json!({ "window": "w:1001", "max_elements": 2 }), &s).unwrap();
    assert_eq!(r["elements"].as_array().unwrap().len(), 2);
    assert_eq!(r["truncated"], true);
    let r = run(&e, "pc.tree", json!({ "window": "w:1001", "query": "yokböylebiröğe" }), &s).unwrap();
    assert_eq!(r["elements"].as_array().unwrap().len(), 0);
    assert_ne!(r["empty"], true, "sorgu eşleşmemesi boş ağaç değildir");
}

#[test]
fn bos_agac_goruntu_yoluna_yonlendirir() {
    let mut fx = Fixture::default();
    fx.trees.insert("w:1001".into(), vec![]);
    let (e, _m) = setup(fx);
    let r = run(&e, "pc.tree", json!({ "window": "w:1001" }), &settings(Takeover::Fallback)).unwrap();
    assert_eq!(r["empty"], true);
    assert_eq!(r["text"], "öğe ağacı boş: yalnız görüntü yolu çalışır (pc.screenshot)");
}

#[test]
fn onbellek_pencere_degisince_duser() {
    let mut fx = Fixture::default();
    fx.trees.insert("w:1002".into(), vec![node(0, "y0", "Yönetici", "Window", None, &["enabled"], Rect::new(1000, 100, 600, 400))]);
    let (e, _m) = setup(fx);
    let s = settings(Takeover::Fallback);
    run(&e, "pc.tree", json!({ "window": "w:1001" }), &s).unwrap();
    run(&e, "pc.tree", json!({ "window": "w:1002" }), &s).unwrap();
    let keys: Vec<String> = e.session.trees.lock().unwrap().keys().cloned().collect();
    assert_eq!(keys, vec!["w:1002".to_string()], "yalnız son okunan pencere kalır");
    let err = run(&e, "pc.element.invoke", json!({ "window": "w:1001", "element": 1 }), &s).unwrap_err();
    assert_eq!(err.code, "no_tree");
}

#[test]
fn agac_okunmadan_eylem_no_tree_verir_ve_olmayan_numara_no_element() {
    let (e, m) = setup(Fixture::default());
    let s = settings(Takeover::Fallback);
    let err = run(&e, "pc.element.invoke", json!({ "element": 1 }), &s).unwrap_err();
    assert_eq!(err.code, "no_tree");
    assert!(err.message.contains("pc.tree"));
    run(&e, "pc.tree", json!({ "window": "w:1001" }), &s).unwrap();
    let err = run(&e, "pc.element.invoke", json!({ "element": 99 }), &s).unwrap_err();
    assert_eq!(err.code, "no_element");
    assert!(m.log().iter().all(|l| !l.starts_with("element ")), "hatalı çağrı arka uca eylem göndermemeli");
}

#[test]
fn ada_gore_bulma_ve_belirsizlik() {
    let mut fx = Fixture::default();
    let r = Rect::new(200, 200, 80, 30);
    fx.trees.insert(
        "w:1001".into(),
        vec![
            node(0, "p", "Pencere", "Window", None, &["enabled"], Rect::new(100, 100, 800, 600)),
            node(1, "a", "Tamam", "Button", None, &["enabled"], r),
            node(2, "b", "Tamam", "Button", None, &["enabled"], r),
            node(3, "c", "Tamam", "Text", None, &["enabled"], r),
            node(4, "d", "Kabul ediyorum", "CheckBox", None, &["enabled", "unchecked"], r),
        ],
    );
    let (e, m) = setup(fx);
    let s = settings(Takeover::Fallback);
    run(&e, "pc.tree", json!({ "window": "w:1001" }), &s).unwrap();
    let err = run(&e, "pc.element.invoke", json!({ "name": "Tamam", "settle_ms": 0 }), &s).unwrap_err();
    assert_eq!(err.code, "ambiguous");
    assert!(err.message.contains("[1]") && err.message.contains("[2]") && err.message.contains("[3]"), "aday listesi: {}", err.message);
    assert!(m.log().iter().all(|l| !l.starts_with("element ")), "belirsiz çağrı eylem göndermemeli");
    let err = run(&e, "pc.element.invoke", json!({ "name": "Tamam", "role": "Radio" }), &s).unwrap_err();
    assert_eq!(err.code, "no_element");
    // role belirsizliği çözmez (iki Button): yine ambiguous
    let err = run(&e, "pc.element.invoke", json!({ "name": "tamam", "role": "button" }), &s).unwrap_err();
    assert_eq!(err.code, "ambiguous");
    // yalnız bir Text var: role ile çözülür
    let ok = run(&e, "pc.element.invoke", json!({ "name": "Tamam", "role": "Text", "settle_ms": 0 }), &s).unwrap();
    assert_eq!(ok["element"]["n"], 3);
    // tam eşleşme yoksa içerir
    let ok = run(&e, "pc.element.toggle", json!({ "name": "kabul", "settle_ms": 0 }), &s).unwrap();
    assert_eq!(ok["element"]["name"], "Kabul ediyorum");
    assert!(m.log().iter().any(|l| l.starts_with("element w:1001 d Toggle")));
}

#[test]
fn set_value_sonrasi_fark_degeri_gosterir() {
    let (e, _m) = setup(Fixture::default());
    let s = settings(Takeover::Fallback);
    run(&e, "pc.tree", json!({ "window": "w:1001" }), &s).unwrap();
    let r = run(&e, "pc.element.set_value", json!({ "element": 2, "value": "Ali", "settle_ms": 0 }), &s).unwrap();
    assert_eq!(r["delivery"], "background");
    assert_eq!(r["element"], json!({ "n": 2, "name": "Ad", "role": "Edit" }));
    let ch = r["diff"]["changed"].as_array().unwrap();
    assert_eq!(ch.len(), 1, "yalnız Ad kutusu değişti: {r}");
    assert_eq!(ch[0]["before"]["value"], "");
    assert_eq!(ch[0]["after"]["value"], "Ali");
    assert!(r["diff"]["added"].as_array().unwrap().is_empty() && r["diff"]["removed"].as_array().unwrap().is_empty());
    assert!(r.get("tree").is_none(), "full_tree verilmedi");
    // önbellek yenilendi: ikinci çağrıda fark boş (aynı değer yeniden yazıldı)
    let r = run(&e, "pc.element.set_value", json!({ "element": 2, "value": "Ali", "settle_ms": 0, "full_tree": true }), &s).unwrap();
    assert!(r["diff"]["changed"].as_array().unwrap().is_empty());
    assert!(r["tree"]["elements"].as_array().unwrap().len() == 5);
}

#[test]
fn toggle_ve_expand_durum_degisimi() {
    let (e, _m) = setup(Fixture::default());
    let s = settings(Takeover::Fallback);
    run(&e, "pc.tree", json!({ "window": "w:1001" }), &s).unwrap();
    let r = run(&e, "pc.element.toggle", json!({ "element": 3, "settle_ms": 0 }), &s).unwrap();
    let c = &r["diff"]["changed"][0];
    assert!(c["before"]["states"].as_array().unwrap().contains(&json!("unchecked")));
    assert!(c["after"]["states"].as_array().unwrap().contains(&json!("checked")));
    let r = run(&e, "pc.element.expand", json!({ "element": 4, "settle_ms": 0 }), &s).unwrap();
    assert!(r["diff"]["changed"][0]["after"]["states"].as_array().unwrap().contains(&json!("expanded")));
}

#[test]
fn no_pattern_fallback_on_plana_dusup_girer() {
    let mut fx = Fixture::default();
    fx.no_pattern_keys = vec!["k1".into(), "k2".into()];
    let (e, m) = setup(fx);
    let s = settings(Takeover::Fallback);
    run(&e, "pc.tree", json!({ "window": "w:1001" }), &s).unwrap();
    m.clear_log();
    // invoke: Tamam düğmesi merkezi (700+40, 600+15) = (740, 615)
    let r = run(&e, "pc.element.invoke", json!({ "element": 1, "settle_ms": 0 }), &s).unwrap();
    assert_eq!(r["delivery"], "foreground");
    let log = m.log();
    let pos = |needle: &str| log.iter().position(|l| l == needle).unwrap_or_else(|| panic!("{needle} yok: {log:?}"));
    let (a, b, c, d) = (pos("window_op w:1001 Focus"), pos("mouse_move 740 615"), pos("mouse_down left"), pos("mouse_up left"));
    assert!(a < b && b < c && c < d, "sıra: {log:?}");
    m.clear_log();
    // set_value: odak, Ctrl+A (scan 29, 30), sonra Unicode olayları "Aç"
    let r = run(&e, "pc.element.set_value", json!({ "element": 2, "value": "Aç", "settle_ms": 0 }), &s).unwrap();
    assert_eq!(r["delivery"], "foreground");
    let log = m.log();
    let keys: Vec<&str> = log.iter().filter(|l| l.starts_with("key_")).map(String::as_str).collect();
    assert_eq!(
        keys,
        vec![
            "key_down scan:29", "key_down scan:30", "key_up scan:30", "key_up scan:29",
            "key_down u:0041", "key_up u:0041", "key_down u:00e7", "key_up u:00e7",
        ],
        "{log:?}"
    );
    assert!(log.iter().any(|l| l == "mouse_move 350 214"), "edit merkezi (200+150, 200+14): {log:?}");
}

#[test]
fn takeover_refuse_hata_verir_ve_girdi_gondermez() {
    let mut fx = Fixture::default();
    fx.no_pattern_keys = vec!["k1".into()];
    let (e, m) = setup(fx);
    let s = settings(Takeover::Refuse);
    run(&e, "pc.tree", json!({ "window": "w:1001" }), &s).unwrap();
    m.clear_log();
    let err = run(&e, "pc.element.invoke", json!({ "element": 1, "settle_ms": 0 }), &s).unwrap_err();
    assert_eq!(err.code, "no_background");
    assert!(err.message.contains("refuse"), "{}", err.message);
    assert!(input_lines(&m).is_empty(), "refuse: giriş ya da pencere işlemi olmamalı: {:?}", m.log());
    assert!(m.log().iter().any(|l| l.starts_with("element ")), "arka plan denendi");
}

#[test]
fn takeover_foreground_arka_plani_hic_denemez() {
    let (e, m) = setup(Fixture::default());
    let s = settings(Takeover::Foreground);
    run(&e, "pc.tree", json!({ "window": "w:1001" }), &s).unwrap();
    m.clear_log();
    let r = run(&e, "pc.element.invoke", json!({ "element": 1, "settle_ms": 0 }), &s).unwrap();
    assert_eq!(r["delivery"], "foreground");
    let log = m.log();
    assert!(log.iter().all(|l| !l.starts_with("element ")), "arka plan denenmemeli: {log:?}");
    assert!(log.iter().any(|l| l == "mouse_down left"));
}

#[test]
fn yonetici_penceresine_on_plan_reddedilir() {
    let mut fx = Fixture::default();
    fx.trees.insert("w:1002".into(), vec![node(0, "y0", "Yönetici", "Window", None, &["enabled"], Rect::new(1000, 100, 600, 400)), node(1, "y1", "Sil", "Button", None, &["enabled"], Rect::new(1100, 200, 80, 30))]);
    fx.no_pattern_keys = vec!["y1".into()];
    let (e, m) = setup(fx);
    let s = settings(Takeover::Fallback);
    run(&e, "pc.tree", json!({ "window": "w:1002" }), &s).unwrap();
    m.clear_log();
    let err = run(&e, "pc.element.invoke", json!({ "element": 1, "settle_ms": 0 }), &s).unwrap_err();
    assert_eq!(err.code, "elevated_window");
    assert!(err.message.contains("yönetici penceresi: giriş ulaşmaz"));
    assert!(input_lines(&m).is_empty(), "yönetici penceresine giriş gönderilmemeli: {:?}", m.log());
    // foreground ayarında da aynı red
    let err = run(&e, "pc.element.invoke", json!({ "element": 1, "settle_ms": 0 }), &settings(Takeover::Foreground)).unwrap_err();
    assert_eq!(err.code, "elevated_window");
    assert!(input_lines(&m).is_empty());
}

#[test]
fn parametre_hatalari() {
    let (e, _m) = setup(Fixture::default());
    let s = settings(Takeover::Fallback);
    run(&e, "pc.tree", json!({ "window": "w:1001" }), &s).unwrap();
    assert_eq!(run(&e, "pc.element.set_value", json!({ "element": 2 }), &s).unwrap_err().code, "bad_params");
    assert_eq!(run(&e, "pc.element.scroll", json!({ "element": 2 }), &s).unwrap_err().code, "bad_params");
    assert_eq!(run(&e, "pc.element.invoke", json!({}), &s).unwrap_err().code, "bad_params");
}

// --- Gerçek masaüstü: yalnız salt okur ---------------------------------------------------------

#[cfg(windows)]
mod gercek {
    use super::*;
    use orkestra_hands::win::WindowsBackend;
    use std::collections::HashSet;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetDesktopWindow, GetWindowTextLengthW, IsIconic, IsWindowVisible};

    fn id_of(h: HWND) -> String {
        format!("w:{:x}", h.0 as usize)
    }

    unsafe extern "system" fn collect(h: HWND, l: LPARAM) -> windows::core::BOOL {
        unsafe {
            let v = &mut *(l.0 as *mut Vec<HWND>);
            if IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && GetWindowTextLengthW(h) > 0 {
                v.push(h);
            }
        }
        true.into()
    }

    fn visible_windows() -> Vec<HWND> {
        let mut v: Vec<HWND> = vec![];
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&mut v as *mut Vec<HWND> as isize));
        }
        v
    }

    /// Her öğede tür dolu; sayım ve key tekilliği.
    fn check_tree(t: &Tree, what: &str) {
        assert!(!t.nodes.is_empty(), "{what}: sıfır öğe okundu (FAIL)");
        assert!(t.nodes.iter().all(|n| !n.role.is_empty()), "{what}: türü boş öğe var");
        let keys: HashSet<&str> = t.nodes.iter().map(|n| n.key.as_str()).collect();
        assert_eq!(keys.len(), t.nodes.len(), "{what}: key'ler tekil değil");
        assert!(t.nodes.iter().all(|n| !n.key.is_empty()));
        for n in t.nodes.iter() {
            if let Some(p) = n.parent {
                assert!(p < n.index, "{what}: üst öğe önce gelir");
            }
        }
    }

    fn stable(b: &WindowsBackend, id: &str, opts: &TreeOpts, what: &str) {
        let t1 = b.tree(id, opts).unwrap();
        check_tree(&t1, what);
        assert!(t1.nodes.iter().any(|n| !n.name.is_empty()), "{what}: hiçbir öğenin adı dolu değil");
        let t2 = b.tree(id, opts).unwrap();
        check_tree(&t2, what);
        let k2: HashSet<&str> = t2.nodes.iter().map(|n| n.key.as_str()).collect();
        let same = t1.nodes.iter().filter(|n| k2.contains(n.key.as_str())).count();
        assert!(same * 10 >= t1.nodes.len() * 8, "{what}: ardışık okumada key'lerin %80'i tutmadı ({same}/{})", t1.nodes.len());
    }

    /// Beklenen (kusur 4): aynı ekranın 5 yakalaması masaüstü kopyalama oturumunu (DXGI) BİR kez açar (önce her yakalamada
    /// açılıyordu: 5). Her görüntü ekran boyutundadır ve bütünüyle siyah değildir. Ölçüm (mutlak süre iddiası yok, `--release` değil):
    /// ilk yakalama ve sonraki 4 yakalamanın ortanca süresi ile oranı yazılır.
    #[test]
    fn ekran_yakalama_kopyalama_oturumunu_bir_kez_acar() {
        // Program gibi DPI bilinçli: ekran boyutu fiziksel pikseldir.
        orkestra_hands::win::init_process();
        let b = WindowsBackend::new();
        let sc = b.screens().unwrap().into_iter().find(|s| s.id == "screen:0").unwrap();
        let before = orkestra_hands::win::duplicate_calls();
        let mut ms = Vec::new();
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let r = b.capture(&CaptureTarget::Screen("screen:0".into())).unwrap();
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
            assert_eq!((r.width as i32, r.height as i32), (sc.rect.w, sc.rect.h));
            assert!(r.rgba.chunks_exact(4).any(|p| p[0] != 0 || p[1] != 0 || p[2] != 0), "siyah görüntü");
        }
        let n = orkestra_hands::win::duplicate_calls() - before;
        let mut rest = ms[1..].to_vec();
        rest.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!("ÖLÇÜM yakalama ms (ilk, sonrakiler): {ms:.1?}; sonraki ortanca / ilk = {:.2}", rest[rest.len() / 2] / ms[0]);
        assert_eq!(n, 1, "DuplicateOutput çağrısı");
    }

    /// Ölçüm (kusur 4; mutlak süre iddiası yok, `--release` değil): gerçek arka uçla `pc.bench` 5 tur; ekran görüntüsü
    /// aşamalarının toplamdaki payı yazılır. Denetim: süre ve yakalama aşaması dolu (sıfır değil).
    #[test]
    fn pc_bench_asama_oranlari() {
        orkestra_hands::win::init_process();
        let dir = std::env::temp_dir().join(format!("orkestra-hands-bench-{}", std::process::id()));
        let backend: Arc<dyn Backend> = Arc::new(WindowsBackend::new());
        let e = Engine::new(backend, Arc::new(|_| {}));
        let s = Settings { indicator: false, image_dir: dir.to_string_lossy().to_string(), ..Settings::default() };
        let b = e.run("pc.bench", &json!({ "rounds": 5, "target": "screen:0" }), &s).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let total = b["screenshot_ms"].as_f64().unwrap();
        let st = &b["screenshot_stages_ms"];
        let share = |k: &str| st[k].as_f64().unwrap_or(0.0) / total;
        eprintln!(
            "ÖLÇÜM pc.bench ekran görüntüsü payları: yakalama {:.2}, özet {:.2}, küçültme {:.2}, kodlama {:.2}, yazma {:.2} (ham: {b})",
            share("capture"), share("digest"), share("downscale"), share("encode"), share("write")
        );
        assert!(total > 0.0 && st["capture"].as_f64().unwrap() > 0.0, "{b}");
    }

    #[test]
    fn masaustu_agaci_okunur_ve_key_kararli() {
        let b = WindowsBackend::new();
        let desk = id_of(unsafe { GetDesktopWindow() });
        stable(&b, &desk, &TreeOpts { max_elements: 60, depth: 2, query: None }, "masaüstü");
    }

    #[test]
    fn ust_duzey_pencere_agaci_okunur() {
        let b = WindowsBackend::new();
        let mut best = 0usize;
        let mut tried = 0;
        for h in visible_windows().into_iter().take(8) {
            let id = id_of(h);
            let Ok(t) = b.tree(&id, &TreeOpts { max_elements: 100, depth: 4, query: None }) else { continue };
            tried += 1;
            if t.nodes.len() >= 1 {
                check_tree(&t, &id);
                if t.nodes.iter().any(|n| !n.name.is_empty()) {
                    best = best.max(t.nodes.len());
                }
            }
        }
        assert!(tried > 0 && best > 0, "hiçbir üst düzey pencerenin ağacı okunamadı (okunan pencere: {tried})");
    }

    #[test]
    fn sorgu_suzer_ve_ata_zincirini_korur() {
        let b = WindowsBackend::new();
        let desk = id_of(unsafe { GetDesktopWindow() });
        let all = b.tree(&desk, &TreeOpts { max_elements: 200, depth: 2, query: None }).unwrap();
        let named = all.nodes.iter().find(|n| n.index > 0 && !n.name.is_empty()).expect("adlı öğe yok").name.clone();
        let q = b.tree(&desk, &TreeOpts { max_elements: 200, depth: 2, query: Some(named.to_uppercase()) }).unwrap();
        assert!(q.nodes.iter().any(|n| n.name == named), "büyük harfli sorgu adı bulmalı");
        assert!(q.nodes.len() <= all.nodes.len());
        let idx: HashSet<u32> = q.nodes.iter().map(|n| n.index).collect();
        for n in &q.nodes {
            if let Some(p) = n.parent {
                assert!(idx.contains(&p), "süzülmüş listede üst öğe ({p}) eksik");
            }
        }
    }
}

// --- Gerçek öğe eylemi (Han koşar) ---------------------------------------------------------------

#[cfg(windows)]
mod gercek_eylem {
    use super::*;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    struct Win {
        top: HWND,
        edit: HWND,
        check: HWND,
        done: std::sync::mpsc::Sender<()>,
        join: Option<std::thread::JoinHandle<()>>,
    }

    fn open() -> Win {
        let (tx, rx) = std::sync::mpsc::channel::<(isize, isize, isize)>();
        let (dtx, drx) = std::sync::mpsc::channel::<()>();
        let join = std::thread::spawn(move || unsafe {
            let top = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("Orkestra öğe sınaması"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 300, 300, 400, 200, None, None, None, None).unwrap();
            let edit = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), w!(""), WS_CHILD | WS_VISIBLE | WS_BORDER, 10, 10, 250, 24, Some(top), None, None, None).unwrap();
            let check = CreateWindowExW(WINDOW_EX_STYLE(0), w!("BUTTON"), w!("Kabul ediyorum"), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_AUTOCHECKBOX as u32), 10, 50, 200, 24, Some(top), None, None, None).unwrap();
            tx.send((top.0 as isize, edit.0 as isize, check.0 as isize)).unwrap();
            let mut msg = MSG::default();
            loop {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if drx.try_recv().is_ok() || !IsWindow(Some(top)).as_bool() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let _ = DestroyWindow(top);
        });
        let (t, ed, ch) = rx.recv().unwrap();
        Win { top: HWND(t as *mut _), edit: HWND(ed as *mut _), check: HWND(ch as *mut _), done: dtx, join: Some(join) }
    }

    impl Drop for Win {
        fn drop(&mut self) {
            let _ = self.done.send(());
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    fn text_of(h: HWND) -> String {
        unsafe {
            let n = GetWindowTextLengthW(h);
            let mut buf = vec![0u16; n as usize + 1];
            let got = GetWindowTextW(h, &mut buf);
            String::from_utf16_lossy(&buf[..got as usize])
        }
    }

    #[test]
    #[ignore = "gerçek masaüstü: Han koşar"]
    fn gercek_set_value_toggle_ve_refuse() {
        let w = open();
        let backend: Arc<dyn Backend> = Arc::new(orkestra_hands::win::WindowsBackend::new());
        let e = Engine::new(backend, Arc::new(|_| {}));
        // refuse: arka plan kalıbıyla çalışmalı, fare ve klavye kullanılmamalı
        let s = settings(Takeover::Refuse);
        let id = format!("w:{:x}", w.top.0 as usize);
        let t = run(&e, "pc.tree", json!({ "window": id }), &s).unwrap();
        assert!(t["elements"].as_array().unwrap().len() >= 3, "{t}");
        let r = run(&e, "pc.element.set_value", json!({ "role": "Edit", "name": "", "value": "Merhaba" }), &s);
        // Edit'in adı boş olabilir: ad yerine numarayla bul
        let r = match r {
            Ok(v) => v,
            Err(_) => {
                let n = t["elements"].as_array().unwrap().iter().find(|x| x["role"] == "Edit").expect("Edit öğesi yok")["n"].clone();
                run(&e, "pc.element.set_value", json!({ "element": n, "value": "Merhaba" }), &s).unwrap()
            }
        };
        assert_eq!(r["delivery"], "background");
        assert_eq!(text_of(w.edit), "Merhaba");
        let r = run(&e, "pc.element.toggle", json!({ "name": "Kabul ediyorum", "state": true }), &s).unwrap();
        assert_eq!(r["delivery"], "background");
        let st = unsafe { SendMessageW(w.check, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert_eq!(st.0, 1isize /* BST_CHECKED */, "onay kutusu işaretli olmalı");
    }
}
