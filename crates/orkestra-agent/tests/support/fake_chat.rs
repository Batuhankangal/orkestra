//! Stand-in OpenAI compatible chat server (SSE). Answers each request with the next scripted
//! step; requests without `tools` (summary requests) get the summary text and use no step.
//! Every request body is kept with its arrival time.

use super::{read_request, write_response};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Step {
    pub text: String,
    /// (id, name, arguments)
    pub calls: Vec<(String, String, Value)>,
    pub finish: String,
    pub delay_ms: u64,
    pub before: Option<Box<dyn FnOnce() + Send>>,
}

impl Step {
    pub fn text(t: &str) -> Step {
        Step { text: t.into(), calls: vec![], finish: "stop".into(), delay_ms: 0, before: None }
    }
    pub fn call(id: &str, name: &str, args: Value) -> Step {
        Step { text: String::new(), calls: vec![(id.into(), name.into(), args)], finish: "tool_calls".into(), delay_ms: 0, before: None }
    }
    pub fn calls(calls: Vec<(&str, &str, Value)>) -> Step {
        Step { text: String::new(), calls: calls.into_iter().map(|(a, b, c)| (a.into(), b.into(), c)).collect(), finish: "tool_calls".into(), delay_ms: 0, before: None }
    }
    pub fn finish(mut self, f: &str) -> Step {
        self.finish = f.into();
        self
    }
    pub fn delay(mut self, ms: u64) -> Step {
        self.delay_ms = ms;
        self
    }
    pub fn before(mut self, f: impl FnOnce() + Send + 'static) -> Step {
        self.before = Some(Box::new(f));
        self
    }
}

pub struct FakeChat {
    pub url: String,
    /// Main requests (with tools), in order, with arrival time.
    pub requests: Arc<Mutex<Vec<(Instant, Value)>>>,
    /// Summary requests (no tools).
    pub summaries: Arc<Mutex<Vec<Value>>>,
}

fn sse(step: &Step) -> String {
    let mut out = String::new();
    let mut push = |v: Value| out.push_str(&format!("data: {v}\n\n"));
    push(json!({"choices":[{"index":0,"delta":{"role":"assistant"}}]}));
    if !step.text.is_empty() {
        let mid = step.text.char_indices().nth(step.text.chars().count() / 2).map(|(i, _)| i).unwrap_or(0);
        push(json!({"choices":[{"index":0,"delta":{"content": &step.text[..mid]}}]}));
        push(json!({"choices":[{"index":0,"delta":{"content": &step.text[mid..]}}]}));
    }
    for (i, (id, name, args)) in step.calls.iter().enumerate() {
        let a = args.to_string();
        let mid = a.char_indices().nth(a.chars().count() / 2).map(|(i, _)| i).unwrap_or(0);
        push(json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"id":id,"type":"function","function":{"name":name,"arguments":&a[..mid]}}]}}]}));
        push(json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"function":{"arguments":&a[mid..]}}]}}]}));
    }
    push(json!({"choices":[{"index":0,"delta":{},"finish_reason": step.finish}]}));
    out.push_str("data: [DONE]\n\n");
    out
}

impl FakeChat {
    pub fn start(steps: Vec<Step>, summary: &str) -> FakeChat {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/v1", l.local_addr().unwrap().port());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let summaries = Arc::new(Mutex::new(Vec::new()));
        let script = Arc::new(Mutex::new(steps.into_iter().collect::<VecDeque<Step>>()));
        let (rq, sm, summary) = (requests.clone(), summaries.clone(), summary.to_string());
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (rq, sm, script, summary) = (rq.clone(), sm.clone(), script.clone(), summary.clone());
                std::thread::spawn(move || {
                    let Some((_, path, _, body)) = read_request(&s) else { return };
                    let at = Instant::now();
                    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    if !path.ends_with("/chat/completions") {
                        write_response(&s, 404, "text/plain", b"not found");
                        return;
                    }
                    let step = if v.get("tools").is_none() {
                        sm.lock().unwrap().push(v);
                        Step::text(&summary)
                    } else {
                        rq.lock().unwrap().push((at, v));
                        script.lock().unwrap().pop_front().unwrap_or_else(|| Step::text("betik bitti"))
                    };
                    let mut step = step;
                    if let Some(f) = step.before.take() {
                        f();
                    }
                    if step.delay_ms > 0 {
                        std::thread::sleep(Duration::from_millis(step.delay_ms));
                    }
                    write_response(&s, 200, "text/event-stream", sse(&step).as_bytes());
                });
            }
        });
        FakeChat { url, requests, summaries }
    }

    pub fn reqs(&self) -> Vec<Value> {
        self.requests.lock().unwrap().iter().map(|(_, v)| v.clone()).collect()
    }
    pub fn times(&self) -> Vec<Instant> {
        self.requests.lock().unwrap().iter().map(|(t, _)| *t).collect()
    }
}
