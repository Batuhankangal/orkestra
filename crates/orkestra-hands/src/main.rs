//! `orkestra-hands`: stdin'den satır satır istek okur, stdout'a satır satır cevap ve olay yazar.
//! `pc.release` ve `pc.status` ana iş sürerken de cevap versin diye istekler ayrı iş parçacığında yürür.

use orkestra_hands::engine::{Emit, Engine};
use orkestra_hands::protocol::{Event, Request, Response};
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};

fn main() {
    // Sürüm sorusu (kurulum denetimi) hiçbir şey başlatmadan cevaplanır.
    if std::env::args().nth(1).is_some_and(|a| a == "--version" || a == "-V") {
        println!("orkestra-hands {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    #[cfg(windows)]
    orkestra_hands::win::init_process();
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let write_line = {
        let out = out.clone();
        move |line: String| {
            let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(o, "{line}");
            let _ = o.flush();
        }
    };
    let w2 = write_line.clone();
    let emit: Emit = Arc::new(move |e: Event| {
        if let Ok(s) = serde_json::to_string(&e) {
            w2(s);
        }
    });
    let engine = Engine::new(orkestra_hands::make_backend(), emit);
    // Kendini tanıt: çekirdek ilk satırı bekler.
    write_line(serde_json::json!({"event": "hands.ready", "data": {"backend": engine.backend.name(), "pid": std::process::id()}}).to_string());
    // Sırayla yürüyen iş kuyruğu; `pc.status` ve `pc.release` hemen cevaplanır.
    let (tx, rx) = std::sync::mpsc::channel::<Request>();
    let worker = {
        let engine = engine.clone();
        let write_line = write_line.clone();
        std::thread::spawn(move || {
            while let Ok(req) = rx.recv() {
                let resp = match engine.handle(&req) {
                    Ok(v) => Response::ok(req.id, v),
                    Err(e) => Response::err(req.id, &e),
                };
                if let Ok(s) = serde_json::to_string(&resp) {
                    write_line(s);
                }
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
                if req.cmd == "pc.status" || req.cmd == "pc.release" {
                    let resp = match engine.handle(&req) {
                        Ok(v) => Response::ok(req.id, v),
                        Err(e) => Response::err(req.id, &e),
                    };
                    if let Ok(s) = serde_json::to_string(&resp) {
                        write_line(s);
                    }
                } else {
                    let _ = tx.send(req);
                }
            }
            Err(e) => write_line(serde_json::json!({"id": 0, "ok": false, "error": {"code": "bad_request", "message": e.to_string()}}).to_string()),
        }
    }
    drop(tx);
    let _ = worker.join();
    let _ = engine.backend.indicator(false, "");
}
