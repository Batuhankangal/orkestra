//! Gerçek `orkestra-media` programının satır satır JSON sözleşmesi (çekirdeğin `media.rs`'i bu sözleşmeye göre konuşur):
//! ilk satır `media.ready`; `media.ping` aynı kimlikle cevaplanır; çekirdeğin `settings_json` biçimindeki ayarla gelen
//! `pdf.info` Pdfium kitaplığı kurulu değilken aynı kimlikle `pdfium_missing` ve tek adımı verir; `shutdown` cevaplanır ve program 0 ile çıkar;
//! `ORKESTRA_MEDIA_IDLE_S=1` ile istek gelmezse program ~1 sn sonra kendisi çıkar.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn spawn(idle: &str) -> (Child, std::sync::mpsc::Receiver<Value>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_orkestra-media")).env("ORKESTRA_MEDIA_IDLE_S", idle).env_remove("ORKESTRA_PDFIUM").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let out = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                let _ = tx.send(v);
            }
        }
    });
    (child, rx)
}

fn next(rx: &std::sync::mpsc::Receiver<Value>) -> Value {
    rx.recv_timeout(Duration::from_secs(10)).expect("no line from orkestra-media in 10 s")
}

fn send(child: &mut Child, v: Value) {
    let w = child.stdin.as_mut().unwrap();
    writeln!(w, "{v}").unwrap();
    w.flush().unwrap();
}

fn wait_exit(child: &mut Child, secs: u64) -> Option<i32> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if let Some(s) = child.try_wait().unwrap() {
            return s.code();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    None
}

/// Çekirdeğin `media.rs::settings_json` ile aynı biçim (sayı olarak `idle_seconds`).
fn settings(home: &std::path::Path) -> Value {
    json!({
        "output_name": "{ad}.duzenlendi", "models_dir": home.join("media-models").display().to_string(), "idle_seconds": 120,
        "onnxruntime_path": "", "font": "", "pdfium_dir": home.join("media-models/pdfium-win-x64").display().to_string(),
        "image_dir": home.join("media-images").display().to_string(), "home": home.display().to_string(),
    })
}

#[test]
fn ready_ping_not_implemented_and_shutdown() {
    let home = std::env::temp_dir().join(format!("orkestra-media-protokol-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let pdf = home.join("belge.pdf");
    std::fs::write(&pdf, b"%PDF-1.4 x").unwrap();
    let (mut child, rx) = spawn("120");
    let ready = next(&rx);
    assert_eq!(ready["event"], "media.ready", "{ready}");
    send(&mut child, json!({"id": 7, "cmd": "media.ping", "params": {}, "settings": settings(&home)}));
    let pong = next(&rx);
    assert_eq!((pong["id"].clone(), pong["ok"].clone(), pong["result"]["pong"].clone()), (json!(7), json!(true), json!(true)), "{pong}");
    send(&mut child, json!({"id": 8, "cmd": "pdf.info", "params": {"input": pdf.display().to_string()}, "settings": settings(&home)}));
    let r = next(&rx);
    assert_eq!((r["id"].clone(), r["ok"].clone(), r["error"]["code"].clone()), (json!(8), json!(false), json!("pdfium_missing")), "{r}");
    assert!(r["error"]["message"].as_str().unwrap().contains("image.models.pull {\"model\": \"pdfium-win-x64\"}"), "{r}");
    send(&mut child, json!({"id": 9, "cmd": "shutdown", "params": {}, "settings": {}}));
    let s = next(&rx);
    assert_eq!((s["id"].clone(), s["ok"].clone()), (json!(9), json!(true)), "{s}");
    assert_eq!(wait_exit(&mut child, 5), Some(0), "shutdown must end the program with 0");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn idle_program_exits_by_itself() {
    let (mut child, rx) = spawn("1");
    assert_eq!(next(&rx)["event"], "media.ready");
    let t = Instant::now();
    assert_eq!(wait_exit(&mut child, 4), Some(0), "an idle program must exit in about 1 s");
    assert!(t.elapsed() >= Duration::from_millis(700), "exited too early: {:?}", t.elapsed());
}
