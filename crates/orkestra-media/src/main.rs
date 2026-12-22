//! `orkestra-media`: stdin'den satır satır istek okur, stdout'a satır satır cevap ve olay yazar (kalıp:
//! `orkestra-hands`). İlk satır `media.ready` olayıdır. İstekler sırayla yürür (Pdfium iş parçacığı güvenli değil).
//! Boşta kapanma: son isteğin `settings.idle_seconds` değeri kadar (ilk istekten önce `ORKESTRA_MEDIA_IDLE_S`
//! ya da 120 sn) istek gelmezse program çıkar. `shutdown` cevaplanır ve program çıkar; stdin kapanınca da çıkar.

use orkestra_media::protocol::{Request, Response};
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn main() {
    // Sürüm sorusu (kurulum denetimi) hiçbir şey başlatmadan cevaplanır.
    if std::env::args().nth(1).is_some_and(|a| a == "--version" || a == "-V") {
        println!("orkestra-media {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let write_line = {
        let out = out.clone();
        move |line: String| {
            let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(o, "{line}");
            let _ = o.flush();
        }
    };
    write_line(serde_json::json!({"event": "media.ready", "data": {"pid": std::process::id(), "version": env!("CARGO_PKG_VERSION")}}).to_string());

    let start = Instant::now();
    let idle_s = Arc::new(AtomicU64::new(std::env::var("ORKESTRA_MEDIA_IDLE_S").ok().and_then(|v| v.parse().ok()).unwrap_or(120)));
    // Son etkinlik anı (başlangıçtan milisaniye); iş sürerken 0 değil, u64::MAX yazılır.
    let last = Arc::new(AtomicU64::new(0));
    {
        let (idle_s, last) = (idle_s.clone(), last.clone());
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(250));
            let idle = idle_s.load(Ordering::SeqCst);
            let l = last.load(Ordering::SeqCst);
            if idle == 0 || l == u64::MAX {
                continue;
            }
            let now = start.elapsed().as_millis() as u64;
            if now.saturating_sub(l) >= idle * 1000 {
                std::process::exit(0);
            }
        });
    }

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        last.store(u64::MAX, Ordering::SeqCst);
        match serde_json::from_str::<Request>(&line) {
            Ok(req) => {
                idle_s.store(req.settings.idle_seconds, Ordering::SeqCst);
                if req.cmd == "shutdown" {
                    write_line(serde_json::to_string(&Response::ok(req.id, serde_json::json!({"stopping": true}))).unwrap_or_default());
                    return;
                }
                let resp = match orkestra_media::handle(&req.cmd, &req.params, &req.settings) {
                    Ok(v) => Response::ok(req.id, v),
                    Err(e) => Response::err(req.id, &e),
                };
                write_line(serde_json::to_string(&resp).unwrap_or_default());
            }
            Err(e) => write_line(serde_json::json!({"id": 0, "ok": false, "error": {"code": "bad_request", "message": e.to_string()}}).to_string()),
        }
        last.store(start.elapsed().as_millis() as u64, Ordering::SeqCst);
    }
}
