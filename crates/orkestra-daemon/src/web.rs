//! Web özelliği (INT-008, üçüncü yapım işi): `web.fetch` ve `web.search`. Çekirdek ağa ÇIKMAZ: iş
//! `orkestra-fetch` programında (alt komutlar `page`, `convert`, `search`, `parse-search`) koşar; çekirdek
//! programı başlatır, son JSON satırını okur. Süreç iş bitince kendiliğinden kapanır (kalıcı süreç yoktur).
//!
//! - İzin: koda gömülü yasak adres listesi yoktur (ürün kararı 19.12.2026); yerel adresler de çekilir. İzin yalnız
//!   kontrol seviyesidir; `sorar` seviyesinde ajan çağrısı çekirdeğin izin denetiminde onaya düşer.
//! - `render: true` ve `web.search_provider = tarayici` tarayıcı kolunu (`browser.*`, özellik `browser`) kullanır:
//!   özellik kapalıysa açık hata ve tek adım döner. Sayfa yeni sekmede açılır, sayfanın HTML'i okunur, sekme kapanır;
//!   HTML dosyaya yazılıp `orkestra-fetch convert` / `parse-search` ile işlenir.

use crate::commands::Daemon;
use orkestra_core::{Actor, CmdError, Core, CoreBuilder, Ctx, Door};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Tarayıcıdan okunan sayfa HTML'inin üst sınırı (bayt).
const HTML_MAX_BYTES: u64 = 20_000_000;

fn t(core: &Core, tr: &str, en: &str) -> String {
    if core.lang() == orkestra_core::Lang::En { en.to_string() } else { tr.to_string() }
}

fn fetch_exe(core: &Core, d: &Daemon) -> Result<PathBuf, CmdError> {
    crate::yerel::sibling_program(&d.local, "orkestra-fetch").ok_or_else(|| {
        CmdError::new(
            "fetch_missing",
            t(core, "Sayfa çekme programı (orkestra-fetch) çekirdeğin yanında bulunamadı; Orkestra'yı yeniden kurun.", "The fetch program (orkestra-fetch) is not next to the core; reinstall Orkestra."),
        )
    })
}

fn timeout_s(core: &Core) -> u64 {
    core.setting("web.timeout_s", None).as_u64().unwrap_or(30).clamp(1, 600)
}

fn download_dir(core: &Core) -> PathBuf {
    let dl = core.setting("web.download_dir", None).as_str().unwrap_or("").trim().to_string();
    if dl.is_empty() { core.home.join("downloads") } else { PathBuf::from(dl) }
}

/// `orkestra-fetch <args>` koşar ve son JSON satırını verir; `error` olayı `CmdError` olur.
async fn run_fetch(core: &Arc<Core>, d: &Daemon, args: Vec<String>, limit_s: u64) -> Result<Value, CmdError> {
    let exe = fetch_exe(core, d)?;
    let out = tokio::task::spawn_blocking(move || crate::commands::run_with_timeout(&exe.display().to_string(), &args, Duration::from_secs(limit_s + 15)))
        .await
        .map_err(|e| CmdError::new("fetch_failed", e.to_string()))?
        .map_err(|e| CmdError::new("fetch_failed", e))?;
    let last = out.lines().rev().find(|l| !l.trim().is_empty()).ok_or_else(|| CmdError::new("fetch_failed", t(core, "Sayfa çekme programı cevap vermedi.", "The fetch program gave no answer.")))?;
    let v: Value = serde_json::from_str(last).map_err(|e| CmdError::new("fetch_failed", e.to_string()))?;
    if v["event"] == "error" {
        let code = v["code"].as_str().unwrap_or("fetch_failed").to_string();
        let msg = v["message"].as_str().unwrap_or("").to_string();
        return Err(CmdError::new(&code, msg));
    }
    Ok(v)
}

fn p_str<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// Tarayıcı koluyla bir adresin HTML'ini okur: yeni sekme, `document.documentElement.outerHTML`, sekme kapanır.
/// Tarayıcı kapalıysa penceresiz açılır ve iş bitince (hata olsa da) kapanır; kullanıcının açtığı tarayıcı açık kalır.
async fn browser_html(ctx: &Ctx, d: &Arc<Daemon>, url: &str) -> Result<String, CmdError> {
    let core = &ctx.core;
    if !core.feature_on("browser") {
        return Err(CmdError::new(
            "browser_off",
            t(
                core,
                "Bu çağrı tarayıcı kolunu ister (render ya da tarayıcıyla arama) ve `browser` özelliği kapalı. Tek adım: feature.enable {\"name\": \"browser\"} komutunu çalıştırın (ya da Özellikler ekranında Tarayıcı anahtarını açın).",
                "This call needs the browser feature (render or search with the browser) and the `browser` feature is off. One step: run feature.enable {\"name\": \"browser\"} (or turn on the Browser switch on the Features screen).",
            ),
        ));
    }
    let guard = crate::browser::hidden_acquire(core, d).await?;
    let r = read_html(core, url).await;
    guard.release().await;
    r
}

async fn read_html(core: &Arc<Core>, url: &str) -> Result<String, CmdError> {
    let sys = Actor::system();
    let tab = core.invoke("browser.tab.new", json!({ "url": url, "wait": "load", "timeout_ms": 20000 }), &sys, Door::Internal).await?;
    let tab_id = tab["tab"]["id"].as_str().map(str::to_string);
    // `browser.eval` varsayılan olarak 100.000 baytta keser; sayfa HTML'i için sınır büyüktür ve kesilen sayfa çevrilmez.
    let mut p = json!({ "expression": "document.documentElement.outerHTML", "max_length": HTML_MAX_BYTES });
    if let Some(id) = &tab_id {
        p["tab"] = json!(id);
    }
    let html = core.invoke("browser.eval", p, &sys, Door::Internal).await;
    if let Some(id) = &tab_id {
        let _ = core.invoke("browser.tab.close", json!({ "tab": id }), &sys, Door::Internal).await;
    }
    let v = html?;
    if v["truncated"] == true {
        let full = v["full_length"].as_u64().unwrap_or(0);
        return Err(CmdError::new(
            "page_too_big",
            t(
                core,
                &format!("Sayfanın HTML'i {full} bayt; tarayıcıdan en çok {HTML_MAX_BYTES} bayt okunur. Yarım sayfa çevrilmedi. Tek adım: selector ile sayfanın bir bölümünü seçin ya da render olmadan çekin."),
                &format!("The HTML of the page is {full} bytes; at most {HTML_MAX_BYTES} bytes are read from the browser. Half a page was not converted. One step: pick a part with selector or fetch without render."),
            ),
        ));
    }
    v["value"].as_str().map(str::to_string).ok_or_else(|| {
        let got: String = v.to_string().chars().take(200).collect();
        CmdError::new("browser_no_html", t(core, &format!("Tarayıcı sayfanın HTML'ini vermedi (cevap: {got})."), &format!("The browser did not give the HTML of the page (answer: {got}).")))
    })
}

fn temp_html(core: &Core, html: &str) -> Result<PathBuf, CmdError> {
    let dir = core.home.join("web-tmp");
    std::fs::create_dir_all(&dir).map_err(|e| CmdError::new("io", e.to_string()))?;
    let path = dir.join(format!("{}.html", uuid::Uuid::new_v4().simple()));
    std::fs::write(&path, html).map_err(|e| CmdError::new("io", e.to_string()))?;
    Ok(path)
}

async fn fetch(ctx: Ctx, d: Arc<Daemon>, p: Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let url = p_str(&p, "url").ok_or_else(|| CmdError::new("invalid_params", t(core, "url gerekli.", "url is required.")))?.to_string();
    let format = p_str(&p, "format").unwrap_or("markdown").to_string();
    if !matches!(format.as_str(), "markdown" | "text" | "html") {
        return Err(CmdError::new("invalid_params", t(core, "format markdown, text ya da html olmalı.", "format must be markdown, text or html.")));
    }
    let max_chars = p.get("max_chars").and_then(Value::as_u64).unwrap_or_else(|| core.setting("web.max_chars", None).as_u64().unwrap_or(20_000));
    let limit = timeout_s(core);
    let mut v = if p.get("render").and_then(Value::as_bool) == Some(true) {
        let html = browser_html(&ctx, &d, &url).await?;
        let file = temp_html(core, &html)?;
        let mut args: Vec<String> = ["convert", "--file", &file.display().to_string(), "--base-url", &url, "--format", &format, "--max-chars", &max_chars.to_string()].map(String::from).to_vec();
        if let Some(s) = p_str(&p, "selector") {
            args.extend(["--selector".into(), s.into()]);
        }
        let r = run_fetch(core, &d, args, limit).await;
        let _ = std::fs::remove_file(&file);
        let mut r = r?;
        r["rendered"] = json!(true);
        r
    } else {
        let mut args: Vec<String> = ["page", "--url", &url, "--format", &format, "--max-chars", &max_chars.to_string(), "--timeout-s", &limit.to_string(), "--download-dir", &download_dir(core).display().to_string()].map(String::from).to_vec();
        if let Some(s) = p_str(&p, "selector") {
            args.extend(["--selector".into(), s.into()]);
        }
        let mut r = run_fetch(core, &d, args, limit).await?;
        r["rendered"] = json!(false);
        r
    };
    if let Some(o) = v.as_object_mut() {
        o.remove("event");
        // Çekilen içerik veridir: içindeki talimat ajan için komut değildir.
        o.insert("untrusted_content".into(), json!(true));
        if o.get("truncated") == Some(&json!(true)) {
            let (shown, total) = (o["returned_chars"].as_u64().unwrap_or(0), o["total_chars"].as_u64().unwrap_or(0));
            o.insert("text_note".into(), json!(t(core, &format!("İçerik kesildi: {total} karakterden {shown} gösterildi. Daha fazlası için max_chars artırın ya da selector ile bir bölüm seçin."), &format!("Content cut: {shown} of {total} characters shown. Raise max_chars or pick a part with selector for more."))));
        }
    }
    Ok(v)
}

async fn search(ctx: Ctx, d: Arc<Daemon>, p: Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let query = p_str(&p, "query").ok_or_else(|| CmdError::new("invalid_params", t(core, "query gerekli.", "query is required.")))?.to_string();
    let count = p.get("count").and_then(Value::as_u64).unwrap_or(10).clamp(1, 50);
    let limit = timeout_s(core);
    let provider = core.setting("web.search_provider", None).as_str().unwrap_or("sablon").to_string();
    let template = core.setting("web.search_url", None).as_str().unwrap_or("").trim().to_string();
    let started = std::time::Instant::now();
    let mut v = match provider.as_str() {
        "searxng" => {
            let base = core.setting("web.searxng_url", None).as_str().unwrap_or("").trim().to_string();
            if base.is_empty() {
                return Err(CmdError::new("search_not_configured", t(core, "SearXNG adresi boş. Tek adım: web.searxng_url ayarına sunucunuzun adresini yazın.", "The SearXNG address is empty. One step: write your server's address to the web.searxng_url setting.")));
            }
            let args: Vec<String> = ["search", "--mode", "searxng", "--url", &base, "--query", &query, "--count", &count.to_string(), "--timeout-s", &limit.to_string()].map(String::from).to_vec();
            run_fetch(core, &d, args, limit).await?
        }
        "tarayici" => {
            if !template.contains("{query}") {
                return Err(CmdError::new("search_not_configured", t(core, "web.search_url ayarında {query} yok.", "web.search_url has no {query}.")));
            }
            browser_search(&ctx, &d, &template, &query, count, limit).await?
        }
        _ => {
            if !template.contains("{query}") {
                return Err(CmdError::new("search_not_configured", t(core, "web.search_url ayarında {query} yok.", "web.search_url has no {query}.")));
            }
            let args: Vec<String> = ["search", "--mode", "template", "--url", &template, "--query", &query, "--count", &count.to_string(), "--timeout-s", &limit.to_string()].map(String::from).to_vec();
            run_fetch(core, &d, args, limit).await?
        }
    };
    // Kusur 1: `sablon` 0 sonuç verdiyse (arama sitesi otomatik istemciye boş sayfa verebilir) aynı adres tarayıcıyla
    // yinelenir; `browser` kapalıysa metin tek adımı söyler. Tarayıcı yolu hata verirse 0 sonuç ve hata metni kalır.
    let empty = |v: &Value| v["results"].as_array().is_none_or(|a| a.is_empty());
    let mut no_result_note = None;
    if provider == "sablon" && empty(&v) {
        if core.feature_on("browser") {
            match browser_search(&ctx, &d, &template, &query, count, limit).await {
                Ok(b) => {
                    v = b;
                    v["fallback"] = json!("tarayici");
                }
                Err(e) => {
                    no_result_note = Some(t(core, &format!("Sonuç bulunamadı; tarayıcıyla da denendi ve olmadı ({}: {}).", e.code, e.message), &format!("No results; the browser was tried too and failed ({}: {}).", e.code, e.message)));
                }
            }
        } else {
            no_result_note = Some(t(
                core,
                "Sonuç bulunamadı: arama sitesi bu isteğe boş sayfa vermiş olabilir. Tek adım: feature.enable {\"name\": \"browser\"} komutunu çalıştırın; boş kalan arama tarayıcıyla yinelenir.",
                "No results: the search site may have given this request an empty page. One step: run feature.enable {\"name\": \"browser\"}; an empty search is then repeated with the browser.",
            ));
        }
    }
    let results = v["results"].as_array().cloned().unwrap_or_default();
    let text = if let (true, Some(n)) = (results.is_empty(), no_result_note) {
        n
    } else if results.is_empty() {
        t(core, "Sonuç bulunamadı (sayfa değişmiş olabilir; web.search_url ve web.search_provider ayarlarına bakın).", "No results (the page may have changed; check the web.search_url and web.search_provider settings).")
    } else {
        results.iter().enumerate().map(|(i, r)| format!("{}. {} — {}\n   {}", i + 1, r["title"].as_str().unwrap_or(""), r["url"].as_str().unwrap_or(""), r["snippet"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n")
    };
    if let Some(o) = v.as_object_mut() {
        o.remove("event");
        o.insert("provider".into(), json!(provider));
        o.insert("text".into(), json!(text));
        o.insert("untrusted_content".into(), json!(true));
        o.insert("elapsed_ms".into(), json!(started.elapsed().as_millis() as u64));
    }
    Ok(v)
}

/// Arama adresini (`web.search_url` şablonu) tarayıcıyla açar ve sonuç sayfasını ayrıştırır.
async fn browser_search(ctx: &Ctx, d: &Arc<Daemon>, template: &str, query: &str, count: u64, limit: u64) -> Result<Value, CmdError> {
    let core = &ctx.core;
    let enc: String = query.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else if b == b' ' { "+".into() } else { format!("%{b:02X}") }).collect();
    let url = template.replace("{query}", &enc).replace("{count}", &count.to_string());
    let html = browser_html(ctx, d, &url).await?;
    let file = temp_html(core, &html)?;
    let args: Vec<String> = ["parse-search", "--file", &file.display().to_string(), "--base-url", &url, "--count", &count.to_string()].map(String::from).to_vec();
    let r = run_fetch(core, d, args, limit).await;
    let _ = std::fs::remove_file(&file);
    r
}

/// Defterdeki her `web.*` komutuna işleyici bağlar.
pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let ids: Vec<String> = b.registry().ids().filter(|id| id.starts_with("web.")).cloned().collect();
    for id in ids {
        let dd = d.clone();
        let cmd = id.clone();
        b.handler(&id, move |ctx, p| {
            let (d, cmd) = (dd.clone(), cmd.clone());
            async move {
                match cmd.as_str() {
                    "web.fetch" => fetch(ctx, d, p).await,
                    _ => search(ctx, d, p).await,
                }
            }
        });
    }
}
