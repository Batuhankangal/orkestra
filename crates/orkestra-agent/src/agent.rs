//! The agent loop: inner loop (tool calls or waiting steering messages), outer loop (follow-up
//! queue), context compaction before each model request, session record of every message.

use crate::config::Model;
use crate::core::{Core, START_TIMEOUT_S};
use crate::provider::{self, Reply};
use crate::session::{self, Session};
use crate::tools::{self, ToolCtx};
use serde_json::{Value, json};
use std::io::{IsTerminal, Write};
use std::sync::mpsc::Receiver;
use std::time::Instant;

pub const TRUNCATED_ARGS: &str = "araç çalıştırılmadı: model cevabı çıktı sınırına çarptı (finish_reason: length), argümanlar kesilmiş olabilir; çağrıyı yeniden gönder";
const STUB_OVER: usize = 2048;

const SUMMARY_PROMPT: &str = "You compress a coding agent's conversation so that the agent can continue without it.
Write a summary for the agent itself, in the language of the conversation, with these parts:
1. Goal: what the user asked for, in their own words where it matters.
2. Constraints: rules, preferences and refusals the user or the tools stated.
3. Done: changes already made (files, functions, commands) and their results.
4. Open: what is in progress and what is still to do, in order.
5. Facts to keep: file paths, names, numbers, error messages and decisions needed later.
If the user asked a question that is not answered yet, copy it word for word.
Write only the summary, no preface.";

#[derive(Debug)]
pub enum RunEnd {
    Done,
    Limit(String),
    Failed(String),
}

pub struct Agent {
    pub core: Core,
    pub model: Model,
    /// Ask `local.start` before every model request (false with --base-url).
    pub from_core: bool,
    pub session: Session,
    pub system: String,
    pub msgs: Vec<Value>,
    pub ids: Vec<Option<String>>,
    pub tools: ToolCtx,
    /// (prompt_tokens reported, number of messages in that request)
    usage: Option<(u64, usize)>,
    pub input: Option<Receiver<String>>,
}

pub fn osc_status(state: &str, msg: &str) {
    let mut out = std::io::stdout();
    if out.is_terminal() {
        let _ = write!(out, "\x1b]7501;state={state}:app=orkestra-agent:msg={}\x1b\\", crate::util::base64(msg.as_bytes()));
        let _ = out.flush();
    }
}

/// Title signs (`[title_marks]` of `agents/orkestra.toml` must list them: working, idle).
pub const TITLE_WORKING: &str = "◐";
pub const TITLE_IDLE: &str = "✳";

/// The window title: "Orkestra ajanı · <model>" (gerçek-1 kusuru 3: it was the path of the exe).
pub fn title_text(model: &str) -> String {
    let m = model.trim();
    if m.is_empty() { "Orkestra ajanı".to_string() } else { format!("Orkestra ajanı · {m}") }
}

/// OSC 0 sequence for a state: `working` leads with the working sign, `idle` and `done` with the
/// idle sign, None (start-up) with no sign.
pub fn title_seq(state: Option<&str>, model: &str) -> String {
    let mark = match state {
        Some("working") => format!("{TITLE_WORKING} "),
        Some("idle") | Some("done") => format!("{TITLE_IDLE} "),
        _ => String::new(),
    };
    format!("\x1b]0;{mark}{}\x1b\\", title_text(model))
}

pub fn osc_title(state: Option<&str>, model: &str) {
    let mut out = std::io::stdout();
    if out.is_terminal() {
        let _ = write!(out, "{}", title_seq(state, model));
        let _ = out.flush();
    }
}

fn short(s: &str, n: usize) -> String {
    let one: String = s.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
    if one.chars().count() > n { one.chars().take(n).collect::<String>() + "…" } else { one }
}

fn bytes_of(m: &[Value]) -> u64 {
    m.iter().map(|v| v.to_string().len() as u64).sum()
}

impl Agent {
    pub fn new(core: Core, model: Model, from_core: bool, session: Session, system: String, tools: ToolCtx) -> Agent {
        let path = session.path_to(None);
        let (msgs, ids) = session::context_of(&path);
        let mut a = Agent { core, model, from_core, session, system, msgs, ids, tools, usage: None, input: None };
        // Tool calls left without results by a crash or exit get an explicit result.
        for r in session::unpaired_tail(&a.msgs) {
            let _ = a.push(r);
        }
        a
    }

    fn push(&mut self, m: Value) -> Result<(), String> {
        let id = self.session.add_message(&m)?;
        self.msgs.push(m);
        self.ids.push(Some(id));
        Ok(())
    }

    pub fn status(&self, state: &str, line: &str) {
        osc_title(Some(state), &self.model.model);
        osc_status(state, line);
        self.core.status(line);
    }

    /// Token estimate of the next request.
    pub fn estimate(&self) -> u64 {
        if let Some((pt, n)) = self.usage {
            if n <= self.msgs.len() {
                return pt + bytes_of(&self.msgs[n..]) / 4;
            }
        }
        (self.system.len() as u64 + bytes_of(&self.msgs)) / 4
    }

    /// Refresh the model numbers from the core (starts the engine; resets its idle timer).
    fn refresh(&mut self) -> Result<(), String> {
        if !self.from_core {
            return Ok(());
        }
        let r = self.core.invoke("local.start", json!({}), START_TIMEOUT_S).map_err(|e| format!("yerel model başlatılamadı: {e}"))?;
        let m = Model::from_start(&r)?;
        self.tools.model = m.clone();
        self.model = m;
        Ok(())
    }

    fn request(&mut self, with_tools: bool) -> Result<Reply, String> {
        // `mcp.json` and the core's `mcp-state.json` may have changed since the last request.
        self.tools.mcp.sync();
        let mut all = Vec::with_capacity(self.msgs.len() + 1);
        all.push(json!({ "role": "system", "content": self.system }));
        // Screen images: only the newest two go out in full (hands.rs).
        all.extend(crate::hands::expand_images(&self.msgs, self.model.vision));
        let tools = if with_tools && !self.model.chat_only {
            let mut t = tools::schemas(self.model.edit_format);
            if let Some(list) = t.as_array_mut() {
                list.extend(crate::hands::pc_schemas(&self.tools));
                list.extend(self.tools.mcp.schemas());
            }
            Some(t)
        } else {
            None
        };
        let mut out = std::io::stdout();
        let mut printed = false;
        let mut on_text = |t: &str| {
            printed = true;
            let _ = out.write_all(t.as_bytes());
            let _ = out.flush();
        };
        let r = provider::chat(&self.model.base_url, &self.model.model, &all, tools.as_ref(), &mut on_text)?;
        if printed {
            println!();
        }
        self.usage = r.prompt_tokens.map(|p| (p, self.msgs.len()));
        Ok(r)
    }

    /// Index where the kept recent part starts; never between a tool call and its result.
    pub fn cut_index(msgs: &[Value], keep_tokens: u64) -> usize {
        let mut acc = 0u64;
        let mut cut = msgs.len();
        for i in (0..msgs.len()).rev() {
            acc += msgs[i].to_string().len() as u64 / 4;
            cut = i;
            if acc >= keep_tokens {
                break;
            }
        }
        while cut > 0 && cut < msgs.len() && msgs[cut]["role"] == "tool" {
            cut -= 1;
        }
        cut
    }

    /// Compaction before a model request: (1) stub big old tool results; (2) summarize.
    pub fn compact_if_needed(&mut self) {
        let threshold = self.model.threshold();
        let before = self.estimate();
        if before <= threshold {
            return;
        }
        let cut = Self::cut_index(&self.msgs, self.model.limits.keep_recent_tokens);
        let mut stubbed = 0;
        for m in self.msgs[..cut].iter_mut() {
            if m["role"] == "tool" {
                let len = m["content"].as_str().map(str::len).unwrap_or(0);
                if len > STUB_OVER {
                    m["content"] = json!(format!("[araç sonucu bağlamdan çıkarıldı ({len} bayt); gerekirse aracı yeniden çağır]"));
                    stubbed += 1;
                }
            }
        }
        self.usage = None;
        let after = self.estimate();
        if stubbed > 0 {
            eprintln!("[bağlam] {stubbed} eski araç sonucu kısaltıldı: ~{before} → ~{after} token (eşik {threshold})");
        }
        if after <= threshold || cut == 0 {
            return;
        }
        let Some(first_kept) = self.ids[cut].clone() else { return };
        eprintln!("[bağlam] ~{after} token, eşik {threshold}: eski bölüm özetleniyor…");
        let summary = match self.summarize(cut) {
            Ok(s) if !s.trim().is_empty() => s,
            Ok(_) => {
                eprintln!("[bağlam] özet boş geldi; sıkıştırma yapılmadı");
                return;
            }
            Err(e) => {
                eprintln!("[bağlam] özet alınamadı: {e}");
                return;
            }
        };
        if let Err(e) = self.session.add_compaction(&summary, &first_kept, before) {
            eprintln!("[bağlam] sıkıştırma kaydı yazılamadı: {e}");
            return;
        }
        let mut msgs = vec![session::summary_message(&summary)];
        msgs.extend(self.msgs.drain(cut..));
        let mut ids = vec![None];
        ids.extend(self.ids.drain(cut..));
        self.msgs = msgs;
        self.ids = ids;
        self.usage = None;
        eprintln!("[bağlam] sıkıştırıldı: ~{before} → ~{} token", self.estimate());
    }

    fn summarize(&mut self, cut: usize) -> Result<String, String> {
        let mut text = String::new();
        for m in &self.msgs[..cut] {
            let role = m["role"].as_str().unwrap_or("?");
            let mut body = m["content"].as_str().unwrap_or("").to_string();
            if let Some(calls) = m["tool_calls"].as_array() {
                for c in calls {
                    body.push_str(&format!("\n[araç çağrısı {} {}]", c["function"]["name"].as_str().unwrap_or(""), c["function"]["arguments"].as_str().unwrap_or("")));
                }
            }
            if body.len() > 8192 {
                let h = crate::util::floor_boundary(&body, 4096);
                let t = crate::util::ceil_boundary(&body, body.len() - 4096);
                body = format!("{}\n[…]\n{}", &body[..h], &body[t..]);
            }
            text.push_str(&format!("[{role}]\n{body}\n\n"));
        }
        let cap = (self.model.threshold() as usize * 3).max(8192);
        if text.len() > cap {
            let h = crate::util::floor_boundary(&text, cap / 2);
            let t = crate::util::ceil_boundary(&text, text.len() - cap / 2);
            text = format!("{}\n[… kısaltıldı …]\n{}", &text[..h], &text[t..]);
        }
        self.refresh()?;
        let msgs = vec![json!({ "role": "system", "content": SUMMARY_PROMPT }), json!({ "role": "user", "content": format!("Conversation to summarize:\n\n{text}") })];
        let r = provider::chat(&self.model.base_url, &self.model.model, &msgs, None, &mut |_| {})?;
        Ok(r.content)
    }

    fn take_input(&mut self) -> Vec<String> {
        let mut v = Vec::new();
        if let Some(rx) = &self.input {
            while let Ok(l) = rx.try_recv() {
                if !l.trim().is_empty() {
                    v.push(l);
                }
            }
        }
        v
    }

    fn run_tools(&mut self, reply: &Reply) -> Result<(), String> {
        let calls = &reply.tool_calls;
        for c in calls {
            println!("· {} {}", c.name, short(&c.arguments, 160));
        }
        let ctx = &self.tools;
        let results: Vec<String> = if ctx.model.limits.parallel_tools && calls.len() > 1 {
            std::thread::scope(|s| {
                let hs: Vec<_> = calls.iter().map(|c| s.spawn(move || tools::run(ctx, &c.id, &c.name, &c.arguments))).collect();
                hs.into_iter().map(|h| h.join().unwrap_or_else(|_| "hata: araç çöktü".into())).collect()
            })
        } else {
            calls.iter().map(|c| tools::run(ctx, &c.id, &c.name, &c.arguments)).collect()
        };
        for (c, r) in calls.iter().zip(results) {
            println!("  {} → {}", c.name, short(&r, 160));
            self.push(json!({ "role": "tool", "tool_call_id": c.id, "name": c.name, "content": r }))?;
        }
        // A tool result cannot carry an image (OpenAI chat): the screen images of this turn follow
        // the tool messages as one user message.
        if let Some(m) = crate::hands::image_message(&self.tools, calls.iter().map(|c| c.id.as_str())) {
            self.push(m)?;
        }
        Ok(())
    }

    /// Run one user prompt to the end (inner + outer loop).
    pub fn run(&mut self, prompt: &str) -> RunEnd {
        let started = Instant::now();
        let limits = self.model.limits.clone();
        if let Err(e) = self.push(json!({ "role": "user", "content": prompt })) {
            return RunEnd::Failed(e);
        }
        self.status("working", "çalışıyor");
        let mut turns = 0u64;
        loop {
            // Inner loop: while the model calls tools or steering messages wait.
            loop {
                for m in self.take_input() {
                    println!("[araya giren ileti alındı]");
                    if let Err(e) = self.push(json!({ "role": "user", "content": m })) {
                        return RunEnd::Failed(e);
                    }
                }
                if limits.max_turns > 0 && turns >= limits.max_turns {
                    return RunEnd::Limit(format!("tur sınırı ({}) doldu", limits.max_turns));
                }
                if limits.max_minutes > 0 && started.elapsed().as_secs() >= limits.max_minutes * 60 {
                    return RunEnd::Limit(format!("süre sınırı ({} dk) doldu", limits.max_minutes));
                }
                if let Err(e) = self.refresh() {
                    return RunEnd::Failed(e);
                }
                self.compact_if_needed();
                turns += 1;
                let reply = match self.request(true) {
                    Ok(r) => r,
                    Err(e) => return RunEnd::Failed(e),
                };
                if let Err(e) = self.push(reply.message()) {
                    return RunEnd::Failed(e);
                }
                if reply.tool_calls.is_empty() {
                    if reply.finish_reason == "length" {
                        eprintln!("[model] cevap çıktı sınırına çarptı (finish_reason: length)");
                    }
                    break;
                }
                if reply.finish_reason == "length" {
                    for c in &reply.tool_calls {
                        println!("· {} çalıştırılmadı (argümanlar kesilmiş olabilir)", c.name);
                        if let Err(e) = self.push(json!({ "role": "tool", "tool_call_id": c.id, "name": c.name, "content": TRUNCATED_ARGS })) {
                            return RunEnd::Failed(e);
                        }
                    }
                    continue;
                }
                if let Err(e) = self.run_tools(&reply) {
                    return RunEnd::Failed(e);
                }
            }
            // Outer loop: follow-up messages that arrived while the agent was about to stop.
            let follow = self.take_input();
            if follow.is_empty() {
                return RunEnd::Done;
            }
            for m in follow {
                if let Err(e) = self.push(json!({ "role": "user", "content": m })) {
                    return RunEnd::Failed(e);
                }
            }
        }
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn title_names_the_agent_and_the_model_and_marks_the_state() {
        assert_eq!(title_seq(None, "gpt-oss-20b"), "\x1b]0;Orkestra ajanı · gpt-oss-20b\x1b\\");
        assert_eq!(title_seq(Some("working"), "m"), "\x1b]0;◐ Orkestra ajanı · m\x1b\\");
        assert_eq!(title_seq(Some("idle"), "m"), "\x1b]0;✳ Orkestra ajanı · m\x1b\\");
        assert_eq!(title_seq(Some("done"), "m"), "\x1b]0;✳ Orkestra ajanı · m\x1b\\");
        assert_eq!(title_text("  "), "Orkestra ajanı");
    }
}
