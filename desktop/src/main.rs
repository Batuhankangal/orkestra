//! Orkestra masaüstü penceresi.
//!
//! Çekirdeği bulur ya da başlatır (`core_link.rs`), sonra tek pencerede arayüzü
//! `http://127.0.0.1:<port>/#token=<token>` adresinden açar (PROTOKOL §6).
//! Pencereye hiçbir Tauri izni verilmez; arayüz çekirdekle WebSocket üstünden konuşur.
//! Pencere kapanınca bu süreç biter; çekirdek çalışmayı ve tepsi simgesini sürdürür.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod core_link;

use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

const WINDOW_LABEL: &str = "main";

/// Kullanıcıya görünen metinler `texts.json` içindedir; seçili dil `tr`, eksik anahtar `en`'den gelir.
struct Texts {
    all: serde_json::Value,
}

impl Texts {
    const LANG: &'static str = "tr";
    const FALLBACK: &'static str = "en";

    fn load() -> Self {
        let all = serde_json::from_str(include_str!("../texts.json")).unwrap_or(serde_json::Value::Null);
        Texts { all }
    }

    fn get(&self, key: &str) -> String {
        [Self::LANG, Self::FALLBACK]
            .iter()
            .find_map(|lang| self.all.get(lang)?.get(key)?.as_str())
            .unwrap_or(key)
            .to_string()
    }

    fn fill(&self, key: &str, detail: &str) -> String {
        self.get(key).replace("{detail}", detail)
    }
}

fn main() {
    // Sürüm sorusu (kurulum denetimi) hiçbir şey başlatmadan cevaplanır.
    if std::env::args().nth(1).is_some_and(|a| a == "--version" || a == "-V") {
        println!("orkestra-desktop {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let texts = Texts::load();
    let title = texts.get("window_title");

    let result = tauri::Builder::default()
        // İkinci açılış: var olan pencereyi öne getirir; ikinci süreç eklenti içinde kapanır.
        // Eklentiler `setup` kancasından önce kurulur, böylece ikinci açılış çekirdek aramaz.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .setup(move |app| {
            let addr = match core_link::find_or_start() {
                Ok(addr) => addr,
                Err(err) => fail(&texts, err.text_key(), &err.detail()),
            };
            let url = tauri::Url::parse(&format!("http://127.0.0.1:{}/#token={}", addr.port, addr.token))?;
            let built = WebviewWindowBuilder::new(app, WINDOW_LABEL, WebviewUrl::External(url))
                .title(title)
                .inner_size(1280.0, 800.0)
                .min_inner_size(800.0, 500.0)
                .build();
            match built {
                Ok(window) => forward_file_drops(&window),
                Err(err) => fail(&texts, "error_window", &err.to_string()),
            }
            Ok(())
        })
        .run(tauri::generate_context!());

    if let Err(err) = result {
        let texts = Texts::load();
        fail(&texts, "error_window", &err.to_string());
    }
}

/// Pencereye bırakılan dosyaların gerçek yollarını sayfaya verir (MIMARI §14.4 dosya sürükleme).
/// Tauri, WebView2'nin bırakma işleyicisini kendi işleyicisiyle değiştirir; sayfada HTML5 bırakma
/// olayı gelmez ve sayfanın Tauri izni yoktur. Yollar JSON olarak `window.__orkestraDrop(yollar, x, y)`
/// çağrısına verilir (konum fiziksel piksel); sayfa bırakılan noktadaki terminale yazar.
fn forward_file_drops(window: &tauri::WebviewWindow) {
    let target = window.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, position }) = event {
            let paths: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            let Ok(paths) = serde_json::to_string(&paths) else { return };
            let script = format!(
                "window.__orkestraDrop && window.__orkestraDrop({paths}, {}, {})",
                position.x, position.y
            );
            let _ = target.eval(script);
        }
    });
}

/// Kısa bir yerel ileti kutusu gösterir ve çıkış 1 ile kapanır.
fn fail(texts: &Texts, key: &str, detail: &str) -> ! {
    show_error(&texts.get("error_title"), &texts.fill(key, detail));
    std::process::exit(1);
}

#[cfg(windows)]
fn show_error(title: &str, body: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (title, body) = (wide(title), wide(body));
    // SAFETY: iki dizi de sıfırla biten UTF-16 metindir ve çağrı boyunca yaşar; sahip pencere yok.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), body.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

#[cfg(not(windows))]
fn show_error(title: &str, body: &str) {
    eprintln!("{title}: {body}");
}
