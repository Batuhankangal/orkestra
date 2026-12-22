//! Test stand-in for an agent program (INT-006, MIMARI §14.4). It is not an agent: it writes
//! what it received and prints what it is told, so the tests can read what a real program
//! would get from Orkestra's terminal.
//!
//! - `ORKESTRA_VEKIL_DIR` (default `vekil-out` in the working folder): folder for `argv.json` (its arguments), `env.json` (TERM,
//!   TERM_PROGRAM, TERM_PROGRAM_VERSION, COLORTERM, ORKESTRA_AGENT) and `input.bin` (every
//!   input byte, appended as it arrives).
//! - `ORKESTRA_VEKIL_PRINT` (default `vekil-print.bin` in the working folder): a file whose bytes go to the terminal once at start (escape
//!   sequences to test; a NUL byte is an 80 ms pause), after which it prints `vekil-hazir`.
//! - `vekil-paste-min.txt` in the working folder (a number N; gerçek-1): the stand-in then behaves like the
//!   real program that counts a long single write as a paste. Reads less than 40 ms apart are one burst; a burst of N bytes or more is a paste;
//!   an Enter that ends such a read becomes a line break inside the paste. `events.log` (in the
//!   `ORKESTRA_VEKIL_DIR` folder) gets one word per read: `PASTE` (a long read), `PASTE-NEWLINE` (a long
//!   read ending with Enter: the message was NOT sent), `SUBMIT` (an Enter alone: sent), `SUBMIT-INLINE`
//!   (a short read ending with Enter) or `TEXT`.
//! - Input is read in the console's virtual terminal input mode (no line editing, no echo),
//!   the mode a full screen program like Claude Code or Codex uses.
use std::io::{Read, Write};
use std::path::PathBuf;

fn main() {
    // A plain launch carries no environment from the definition: then the folder is
    // `vekil-out` in the working folder, and the print file `vekil-print.bin` there.
    let cwd = std::env::current_dir().unwrap_or_default();
    let dir = Some(std::env::var_os("ORKESTRA_VEKIL_DIR").map(PathBuf::from).unwrap_or_else(|| cwd.join("vekil-out")));
    if let Some(d) = &dir {
        let _ = std::fs::create_dir_all(d);
        let args: Vec<String> = std::env::args().skip(1).collect();
        let _ = std::fs::write(d.join("argv.json"), json_array(&args));
        let keys = ["TERM", "TERM_PROGRAM", "TERM_PROGRAM_VERSION", "COLORTERM", "ORKESTRA_AGENT"];
        let pairs: Vec<String> = keys
            .iter()
            .map(|k| format!("{}:{}", quote(k), std::env::var(k).map(|v| quote(&v)).unwrap_or_else(|_| "null".into())))
            .collect();
        let _ = std::fs::write(d.join("env.json"), format!("{{{}}}", pairs.join(",")));
    }
    raw_input();
    let mut out = std::io::stdout();
    if let Some(p) = std::env::var_os("ORKESTRA_VEKIL_PRINT").map(PathBuf::from).or_else(|| Some(cwd.join("vekil-print.bin"))) {
        if let Ok(b) = std::fs::read(p) {
            // A NUL byte in the file is a pause: the part before it is written and flushed, then
            // the stand-in waits 80 ms (the console merges what comes in one write, so a
            // title that changes many times needs these pauses to be seen change).
            for (i, part) in b.split(|c| *c == 0).enumerate() {
                if i > 0 {
                    let _ = out.flush();
                    std::thread::sleep(std::time::Duration::from_millis(80));
                }
                let _ = out.write_all(part);
            }
        }
    }
    let _ = out.write_all(b"vekil-hazir\r\n");
    let _ = out.flush();
    let paste_min: Option<usize> = std::fs::read_to_string(cwd.join("vekil-paste-min.txt")).ok().and_then(|t| t.trim().parse().ok());
    // The console may hand one write over in several reads, and the real program judges what
    // arrives close together as one burst: reads less than 40 ms apart are one burst.
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut stdin = std::io::stdin();
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    while let Ok(first) = rx.recv() {
        let mut burst = first;
        if let Some(d) = &dir {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(d.join("input.bin")) {
                let _ = f.write_all(&burst);
            }
        }
        while let Ok(more) = rx.recv_timeout(std::time::Duration::from_millis(40)) {
            if let Some(d) = &dir {
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(d.join("input.bin")) {
                    let _ = f.write_all(&more);
                }
            }
            burst.extend_from_slice(&more);
        }
        if let (Some(min), Some(d)) = (paste_min, &dir) {
            let n = burst.len();
            let word = if n >= min && burst.ends_with(b"\r") {
                "PASTE-NEWLINE"
            } else if n >= min {
                "PASTE"
            } else if burst == b"\r" {
                "SUBMIT"
            } else if burst.ends_with(b"\r") {
                "SUBMIT-INLINE"
            } else {
                "TEXT"
            };
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(d.join("events.log")) {
                let _ = writeln!(f, "{word}");
            }
        }
        // `q` alone (one byte) ends the stand-in.
        if burst == b"q" {
            break;
        }
    }
}

fn quote(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn json_array(v: &[String]) -> String {
    format!("[{}]", v.iter().map(|s| quote(s)).collect::<Vec<_>>().join(","))
}

#[cfg(windows)]
fn raw_input() {
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, ENABLE_VIRTUAL_TERMINAL_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
        SetConsoleMode,
    };
    // SAFETY: plain console calls on this process's own standard input handle.
    unsafe {
        let h = GetStdHandle(STD_INPUT_HANDLE);
        let mut mode = 0u32;
        if GetConsoleMode(h, &mut mode) != 0 {
            let m = (mode | ENABLE_VIRTUAL_TERMINAL_INPUT) & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT);
            SetConsoleMode(h, m);
        }
    }
}

#[cfg(not(windows))]
fn raw_input() {}
