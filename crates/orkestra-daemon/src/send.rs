//! The one place that sends a line of text to a terminal's input (gerçek-1, MIMARI §14a).
//!
//! A program like claude counts a long single write as a paste and turns the Enter at its end
//! into a line break: the message stays in the input box (seen with the real program, 170 and
//! 150 characters). So the text goes first; after the program's wait (definition
//! `send_delay_ms`, default 400 ms) the Enter goes in a second write. A text with line breaks
//! is wrapped in bracketed paste marks when the program turned that mode on; otherwise its line
//! breaks become spaces (the earlier behaviour).
//!
//! Callers: room messages (`room::write_line`, also debate and review), advisor notes and look
//! lines (advisor.rs), `terminal.write` with `submit` (the Telegram message to Han).

use crate::agents::DEFAULT_SEND_DELAY_MS;
use crate::commands::Daemon;
use orkestra_core::Core;
use orkestra_pty::{PtyError, TerminalId};
use std::time::{Duration, Instant};

/// Bracketed paste marks.
const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

/// The bytes of the first write: the text, never an Enter. Escape characters are dropped (an
/// escape in an agent's text must not end a paste early or move the program's cursor).
pub(crate) fn text_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let clean: String = text.chars().filter(|c| *c != '\x1b').collect();
    let multi = clean.contains(['\r', '\n']);
    if !multi {
        return clean.into_bytes();
    }
    if bracketed {
        let body = clean.replace("\r\n", "\n").replace('\r', "\n");
        let mut out = PASTE_START.to_vec();
        out.extend_from_slice(body.trim_end_matches('\n').as_bytes());
        out.extend_from_slice(PASTE_END);
        out
    } else {
        clean.replace(['\r', '\n'], " ").into_bytes()
    }
}

/// Pause after an Enter before the next line's text may be written to the same terminal.
const GAP_MS: u64 = 100;

/// Send `text` to the terminal as one submitted line: the text now, its Enter after the wait of
/// the terminal's program. Lines to one terminal never overlap: a line that comes while the
/// previous one waits for its Enter is written only after that Enter (two room messages at
/// once would otherwise become one message). The result is that of the first write; a failing
/// Enter (the terminal closed in the wait) is ignored. A line that had to wait returns Ok.
pub(crate) fn send_line(core: &Core, d: &Daemon, tid: TerminalId, text: &str) -> Result<(), PtyError> {
    let delay = d.meta_of(tid).send_delay_ms.unwrap_or(DEFAULT_SEND_DELAY_MS);
    let now = Instant::now();
    let start = {
        let mut m = d.send_free.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, t| *t > now);
        let start = m.get(&tid).copied().unwrap_or(now).max(now);
        m.insert(tid, start + Duration::from_millis(delay + GAP_MS));
        start
    };
    // The status source "new input" is told now: the line is on its way.
    crate::commands::on_input(core, d, tid, format!("{}\r", text.replace(['\r', '\n'], " ")).as_bytes());
    let pty = d.pty.clone();
    let text = text.to_string();
    let write_text = move |pty: &orkestra_pty::TerminalManager, text: &str| {
        let bracketed = pty.bracketed_paste(tid).unwrap_or(false);
        pty.write(tid, &text_bytes(text, bracketed))
    };
    if start <= now {
        write_text(&d.pty, &text)?;
        let spawned = std::thread::Builder::new().name("orkestra-enter".into()).spawn(move || {
            std::thread::sleep(Duration::from_millis(delay));
            let _ = pty.write(tid, b"\r");
        });
        if spawned.is_err() {
            // No thread: send the Enter now rather than lose the line.
            d.pty.write(tid, b"\r")?;
        }
        return Ok(());
    }
    // The terminal is busy with an earlier line: a thread waits for its turn.
    let queued = std::thread::Builder::new().name("orkestra-enter".into()).spawn(move || {
        std::thread::sleep(start.saturating_duration_since(Instant::now()));
        if write_text(&pty, &text).is_ok() {
            std::thread::sleep(Duration::from_millis(delay));
            let _ = pty.write(tid, b"\r");
        }
    });
    queued.map(|_| ()).map_err(|e| PtyError::Io(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::text_bytes;

    #[test]
    fn single_line_is_sent_as_it_is_without_escapes() {
        assert_eq!(text_bytes("merhaba", false), b"merhaba");
        assert_eq!(text_bytes("a\x1b[201~b", true), b"a[201~b", "an escape in the text cannot end a paste early");
    }

    #[test]
    fn line_breaks_are_wrapped_or_become_spaces() {
        assert_eq!(text_bytes("bir\r\niki\n", true), b"\x1b[200~bir\niki\x1b[201~");
        assert_eq!(text_bytes("bir\r\niki\n", false), b"bir  iki ");
    }
}
