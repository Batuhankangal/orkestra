//! Shell tool and background jobs. The shell comes from the `terminal.default_shell` setting.
//! A command that is not done in `background_s` keeps running as a job; at `shell_timeout_s`
//! the whole process tree is killed.

use crate::tools::ToolCtx;
use crate::util::show;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct JobState {
    /// Some(code) once the process ended (code None = killed by a signal).
    exit: Option<Option<i32>>,
    killed: bool,
}

pub struct Job {
    pub id: String,
    pub command: String,
    pub pid: u32,
    started: Instant,
    output: Mutex<Vec<u8>>,
    state: Mutex<JobState>,
    cv: Condvar,
}

impl Job {
    fn done(&self) -> bool {
        self.state.lock().unwrap().exit.is_some()
    }
    fn output_text(&self) -> String {
        clean_output(&String::from_utf8_lossy(&self.output.lock().unwrap()))
    }
    fn status_line(&self) -> String {
        let st = self.state.lock().unwrap();
        let secs = self.started.elapsed().as_secs();
        match st.exit {
            None => format!("{}: sürüyor ({secs} sn) — {}", self.id, self.command),
            Some(code) => {
                let c = code.map(|c| c.to_string()).unwrap_or_else(|| "yok".into());
                let k = if st.killed { " (süre sınırında durduruldu)" } else { "" };
                format!("{}: bitti, çıkış kodu {c}{k} — {}", self.id, self.command)
            }
        }
    }
    /// Wait until done or `d` passes. True when done.
    fn wait(&self, d: Option<Duration>) -> bool {
        let st = self.state.lock().unwrap();
        match d {
            None => {
                let _st = self.cv.wait_while(st, |s| s.exit.is_none()).unwrap();
                true
            }
            Some(d) => {
                let (st, _) = self.cv.wait_timeout_while(st, d, |s| s.exit.is_none()).unwrap();
                st.exit.is_some()
            }
        }
    }
}

#[derive(Default)]
pub struct Jobs {
    map: Mutex<HashMap<String, Arc<Job>>>,
    seq: AtomicU64,
}

impl Jobs {
    pub fn get(&self, id: &str) -> Option<Arc<Job>> {
        self.map.lock().unwrap().get(id.trim()).cloned()
    }
    /// Kill every job still running (agent exit).
    pub fn kill_all(&self) {
        for j in self.map.lock().unwrap().values() {
            if !j.done() {
                kill_tree(j.pid);
            }
        }
    }
}

pub fn kill_tree(pid: u32) {
    #[cfg(windows)]
    let mut c = {
        let mut c = Command::new("taskkill");
        c.args(["/T", "/F", "/PID", &pid.to_string()]);
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = Command::new("kill");
        c.args(["-9", &pid.to_string()]);
        c
    };
    let _ = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

/// PowerShell wraps its progress and error streams in CLIXML when its error output is a pipe:
/// a line `#< CLIXML` and a line `<Objs …>…</Objs>`. Both go; the text of the error records
/// inside stays (gerçek-1 kusuru 1). Progress records carry no error text and vanish with it.
pub fn clean_output(text: &str) -> String {
    if !text.contains("#< CLIXML") && !text.contains("<Objs") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let t = line.trim();
        if t == "#< CLIXML" {
            continue;
        }
        if t.starts_with("<Objs") && t.ends_with("</Objs>") {
            let e = clixml_text(t);
            if !e.is_empty() {
                out.push_str(&e);
                if !e.ends_with('\n') {
                    out.push('\n');
                }
            }
            continue;
        }
        out.push_str(line);
    }
    out
}

/// The error and warning text of one CLIXML blob. The chunks (`<S S="Error">…</S>`) are cut where
/// PowerShell wrapped its console lines, so they are joined as they come.
fn clixml_text(blob: &str) -> String {
    let mut out = String::new();
    let mut rest = blob;
    while let Some(i) = rest.find("<S S=\"") {
        rest = &rest[i + 6..];
        let Some(q) = rest.find("\">") else { break };
        let kind = rest[..q].to_ascii_lowercase();
        rest = &rest[q + 2..];
        let Some(end) = rest.find("</S>") else { break };
        if kind == "error" || kind == "warning" {
            out.push_str(&xml_decode(&rest[..end]));
        }
        rest = &rest[end + 4..];
    }
    out
}

/// XML entities and CLIXML's `_xHHHH_` escapes (a UTF-16 unit); `\r` is dropped.
fn xml_decode(s: &str) -> String {
    let s = s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&");
    let b: Vec<char> = s.chars().collect();
    let mut units: Vec<u16> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '_' && i + 6 < b.len() && b[i + 1] == 'x' && b[i + 6] == '_' {
            let hex: String = b[i + 2..i + 6].iter().collect();
            if let Ok(u) = u16::from_str_radix(&hex, 16) {
                units.push(u);
                i += 7;
                continue;
            }
        }
        let mut buf = [0u16; 2];
        units.extend_from_slice(b[i].encode_utf16(&mut buf));
        i += 1;
    }
    String::from_utf16_lossy(&units).replace('\r', "")
}

/// The shell's version asked of the shell itself, now (None when it does not answer in 8 s).
pub fn shell_version(shell: &str) -> Option<String> {
    let mut c = match shell {
        "powershell" | "pwsh" => {
            let mut c = Command::new(if shell == "pwsh" { "pwsh" } else { "powershell" });
            c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "$PSVersionTable.PSVersion.ToString()"]);
            c
        }
        "cmd" => {
            let mut c = Command::new("cmd");
            c.args(["/C", "ver"]);
            c
        }
        _ => shell_command(shell, "echo \"${BASH_VERSION}\""),
    };
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let child = c.spawn().ok()?;
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(o)) => o,
        _ => {
            kill_tree(pid);
            return None;
        }
    };
    parse_version(shell, &String::from_utf8_lossy(&out.stdout))
}

/// The version number inside a shell's answer; None when it holds none.
pub fn parse_version(shell: &str, answer: &str) -> Option<String> {
    let text = answer.trim();
    let start = if shell == "cmd" { text.find("Version ").map(|i| i + 8)? } else { 0 };
    let v: String = text[start..].chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let v = v.trim_end_matches('.').to_string();
    if v.is_empty() { None } else { Some(v) }
}

/// The line of the agent's instructions about its shell. `version` is what the shell answered;
/// None writes "bilinmiyor" instead of a guess.
pub fn shell_line(shell: &str, version: Option<&str>) -> String {
    let major = version.and_then(|v| v.split('.').next()).and_then(|m| m.parse::<u32>().ok());
    let name = match shell {
        "powershell" if major.is_some_and(|m| m >= 6) => "PowerShell",
        "powershell" => "Windows PowerShell",
        "pwsh" => "PowerShell",
        "cmd" => "cmd.exe",
        _ => "bash",
    };
    let mut l = format!("Shell: {name}, version {}. The shell tool runs every command in it.", version.unwrap_or("bilinmiyor"));
    if matches!(shell, "powershell" | "pwsh") && !major.is_some_and(|m| m >= 7) {
        l.push_str(" In this shell `&&` and `||` are not valid: chain commands with `;` or `if ($?) { ... }`, and use PowerShell syntax, not bash.");
    } else if shell == "cmd" {
        l.push_str(" This is cmd syntax, not bash: chain commands with `&` or `&&`.");
    }
    l
}

fn utf16_b64(s: &str) -> String {
    let bytes: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    crate::util::base64(&bytes)
}

/// Build the shell command for the configured shell.
pub fn shell_command(shell: &str, command: &str) -> Command {
    match shell {
        "powershell" | "pwsh" => {
            let exe = if shell == "pwsh" { "pwsh" } else { "powershell" };
            let mut c = Command::new(exe);
            // The command goes base64 encoded: no quoting rules between Rust and PowerShell.
            let full = format!("[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; {command}");
            c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", &utf16_b64(&full)]);
            c
        }
        "cmd" => {
            let mut c = Command::new("cmd");
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.raw_arg(format!("/D /S /C \"{command}\""));
            }
            #[cfg(not(windows))]
            c.args(["/C", command]);
            c
        }
        _ => {
            let git_bash = std::path::Path::new("C:/Program Files/Git/bin/bash.exe");
            let exe = if cfg!(windows) && git_bash.exists() { git_bash.to_path_buf() } else { "bash".into() };
            let mut c = Command::new(exe);
            c.args(["-lc", command]);
            c
        }
    }
}

pub fn shell_tool(ctx: &ToolCtx, a: &Value) -> Result<String, String> {
    let command = a.get("command").and_then(Value::as_str).ok_or("'command' argümanı eksik")?;
    let cwd = show(&ctx.cwd);
    ctx.core.gate("shell", "shell", &[cwd.clone()], &cwd, Some(command), Some(&ctx.shell))?;
    let limits = &ctx.model.limits;
    let timeout_s = a.get("timeout_s").and_then(Value::as_u64).unwrap_or(limits.shell_timeout_s);
    let mut cmd = shell_command(&ctx.shell, command);
    cmd.current_dir(&ctx.cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("kabuk ({}) başlatılamadı: {e}", ctx.shell))?;
    let id = format!("job-{}", ctx.jobs.seq.fetch_add(1, Ordering::SeqCst) + 1);
    let job = Arc::new(Job {
        id: id.clone(),
        command: command.to_string(),
        pid: child.id(),
        started: Instant::now(),
        output: Mutex::new(Vec::new()),
        state: Mutex::new(JobState::default()),
        cv: Condvar::new(),
    });
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let pipes: Vec<Box<dyn Read + Send>> = vec![Box::new(child.stdout.take().unwrap()), Box::new(child.stderr.take().unwrap())];
    for mut p in pipes {
        let j = job.clone();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = p.read(&mut buf) {
                if n == 0 {
                    break;
                }
                j.output.lock().unwrap().extend_from_slice(&buf[..n]);
            }
            let _ = tx.send(());
        });
    }
    drop(tx);
    {
        let j = job.clone();
        std::thread::spawn(move || {
            let code = child.wait().ok().and_then(|s| s.code());
            // Let the readers drain; a grandchild holding the pipe must not block us forever.
            for _ in 0..2 {
                if rx.recv_timeout(Duration::from_secs(2)).is_err() {
                    break;
                }
            }
            j.state.lock().unwrap().exit = Some(code);
            j.cv.notify_all();
        });
    }
    if timeout_s > 0 {
        let j = job.clone();
        std::thread::spawn(move || {
            if !j.wait(Some(Duration::from_secs(timeout_s))) {
                j.state.lock().unwrap().killed = true;
                kill_tree(j.pid);
            }
        });
    }
    ctx.jobs.map.lock().unwrap().insert(id.clone(), job.clone());
    let bg = limits.background_s;
    let finished = if bg == 0 { job.wait(None) } else { job.wait(Some(Duration::from_secs(bg))) };
    if finished {
        let st = job.status_line();
        return Ok(format!("{}\n{}", st, job.output_text()));
    }
    Ok(format!(
        "komut {bg} sn içinde bitmedi; arka planda sürüyor. İş kimliği: {id}. Durum ve çıktı için job aracını kullan (action: status, output, kill).\nŞimdiye kadarki çıktı:\n{}",
        job.output_text()
    ))
}

pub fn job_tool(ctx: &ToolCtx, a: &Value) -> Result<String, String> {
    let id = a.get("job_id").and_then(Value::as_str).ok_or("'job_id' argümanı eksik")?;
    let action = a.get("action").and_then(Value::as_str).unwrap_or("status");
    let cwd = show(&ctx.cwd);
    // Looking at a job reads; stopping it acts like a shell command.
    let kind = if action == "kill" { "shell" } else { "read" };
    ctx.core.gate("job", kind, &[cwd.clone()], &cwd, Some(&format!("job {action} {id}")), None)?;
    let job = ctx.jobs.get(id).ok_or_else(|| format!("{id} adında iş yok"))?;
    match action {
        "status" => Ok(job.status_line()),
        "output" => Ok(format!("{}\n{}", job.status_line(), job.output_text())),
        "kill" => {
            if !job.done() {
                kill_tree(job.pid);
                job.wait(Some(Duration::from_secs(5)));
            }
            Ok(job.status_line())
        }
        other => Err(format!("bilinmeyen action: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The sample is what a real PowerShell 5.1 wrote (gerçek-1 denemesi, sınamada yakalandı):
    // the marker line, the stdout line, the CLIXML line with a progress record and error chunks
    // cut mid-line by the console width.
    const SAMPLE: &str = "job-1: bitti, çıkış kodu 0 — x\n#< CLIXML\nsonuc-ok-7\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><Obj S=\"progress\" RefId=\"0\"><TN RefId=\"0\"><T>System.Management.Automation.PSCustomObject</T></TN><MS><AV>Preparing modules for first use.</AV></MS></Obj><S S=\"Error\">x : GERCE_x000D__x000A_</S><S S=\"Error\">K-HATA &lt;42&gt;_x000D__x000A_</S><S S=\"Error\">    + CategoryInfo : NotSpecified_x000D__x000A_</S></Objs>\n";

    #[test]
    fn clixml_goes_and_the_real_error_stays() {
        let out = clean_output(SAMPLE);
        assert_eq!(out, "job-1: bitti, çıkış kodu 0 — x\nsonuc-ok-7\nx : GERCE\nK-HATA <42>\n    + CategoryInfo : NotSpecified\n");
    }

    #[test]
    fn progress_only_blob_leaves_nothing() {
        let s = "a\n#< CLIXML\n<Objs Version=\"1.1.0.1\"><Obj S=\"progress\" RefId=\"0\"><MS><AV>x</AV></MS></Obj></Objs>\nb\n";
        assert_eq!(clean_output(s), "a\nb\n");
    }

    #[test]
    fn text_without_the_wrapper_is_untouched() {
        let s = "satır <Objs> değil\r\n#< başka\nson";
        assert_eq!(clean_output(s), s);
    }

    #[test]
    fn version_parsing_and_the_unknown_line() {
        assert_eq!(parse_version("powershell", "5.1.26100.10248\r\n").as_deref(), Some("5.1.26100.10248"));
        assert_eq!(parse_version("cmd", "\r\nMicrosoft Windows [Version 10.0.26300.1]\r\n").as_deref(), Some("10.0.26300.1"));
        assert_eq!(parse_version("git-bash", "5.2.37(1)-release\n").as_deref(), Some("5.2.37"));
        assert_eq!(parse_version("git-bash", "\n"), None);
        let unknown = shell_line("powershell", None);
        assert!(unknown.contains("bilinmiyor") && unknown.contains("&&"), "{unknown}");
        assert!(shell_line("pwsh", Some("7.4.1")).contains("PowerShell, version 7.4.1") && !shell_line("pwsh", Some("7.4.1")).contains("not valid"));
    }

    #[test]
    fn a_shell_that_does_not_exist_gives_no_version() {
        // A program name nobody has: spawn fails, so the answer is None (the prompt writes "bilinmiyor").
        let mut c = Command::new("orkestra-yok-kabuk-xyz");
        assert!(c.spawn().is_err());
        assert_eq!(parse_version("powershell", ""), None);
    }
}
