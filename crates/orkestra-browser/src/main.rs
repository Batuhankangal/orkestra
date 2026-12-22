//! `orkestra-browser`: stdin'den satır satır istek okur, stdout'a satır satır cevap ve olay yazar.
//! İstekler ayrı iş parçacığında sırayla yürür; `browser.status` ve `browser._page_url` uzun bir işin
//! (örn. 30 sn'lik gezinme) arkasında beklemesin diye doğrudan cevaplanır.
//! stdin kapanınca (çekirdek çıktı ya da öldü) orkestra kipindeki tarayıcı kapatılır, program çıkar.

use orkestra_browser::engine::Engine;
use orkestra_browser::protocol::{Request, Response};
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};

fn main() {
    // Sürüm sorusu (kurulum denetimi) hiçbir şey başlatmadan cevaplanır.
    if std::env::args().nth(1).is_some_and(|a| a == "--version" || a == "-V") {
        println!("orkestra-browser {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    // Çökme katmanı: program ölürse işletim sistemi tarayıcı süreç ağacını da kapatır.
    let job = orkestra_browser::launch::init_job_object();
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let write_line = {
        let out = out.clone();
        move |line: String| {
            let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(o, "{line}");
            let _ = o.flush();
        }
    };
    let engine = Arc::new(Engine::new());
    write_line(serde_json::json!({"event": "browser.ready", "data": {"pid": std::process::id(), "job_object": job}}).to_string());
    let (tx, rx) = std::sync::mpsc::channel::<Request>();
    let worker = {
        let engine = engine.clone();
        let write_line = write_line.clone();
        std::thread::spawn(move || {
            while let Ok(req) = rx.recv() {
                write_line(respond(&engine, &req));
            }
        })
    };
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Request>(&line) {
            Ok(req) => {
                if req.cmd == "browser.status" || req.cmd == "browser._page_url" {
                    let engine = engine.clone();
                    let write_line = write_line.clone();
                    std::thread::spawn(move || write_line(respond(&engine, &req)));
                } else {
                    let _ = tx.send(req);
                }
            }
            Err(e) => write_line(serde_json::json!({"id": 0, "ok": false, "error": {"code": "bad_request", "message": e.to_string()}}).to_string()),
        }
    }
    drop(tx);
    let _ = worker.join();
    engine.shutdown();
}

fn respond(engine: &Engine, req: &Request) -> String {
    let resp = match engine.handle(req) {
        Ok(v) => Response::ok(req.id, v),
        Err(e) => Response::err(req.id, &e),
    };
    serde_json::to_string(&resp).unwrap_or_default()
}
