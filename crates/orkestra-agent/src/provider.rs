//! OpenAI compatible chat endpoint: `POST {base_url}/chat/completions` with `stream: true`.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: String,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
}

impl Reply {
    /// The assistant message as it enters the context.
    pub fn message(&self) -> Value {
        let mut m = json!({ "role": "assistant", "content": self.content });
        if !self.tool_calls.is_empty() {
            m["tool_calls"] = Value::Array(
                self.tool_calls
                    .iter()
                    .map(|c| json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.arguments } }))
                    .collect(),
            );
        }
        m
    }
}

/// Merge one streamed chunk into the reply; text deltas go to `on_text`.
pub fn merge_chunk(reply: &mut Reply, v: &Value, on_text: &mut dyn FnMut(&str)) {
    if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
        if let Some(p) = u["prompt_tokens"].as_u64() {
            reply.prompt_tokens = Some(p);
        }
        if let Some(c) = u["completion_tokens"].as_u64() {
            reply.completion_tokens = Some(c);
        }
    }
    let Some(choices) = v["choices"].as_array() else { return };
    for ch in choices {
        let delta = if ch.get("delta").is_some() { &ch["delta"] } else { &ch["message"] };
        if let Some(t) = delta["content"].as_str() {
            if !t.is_empty() {
                reply.content.push_str(t);
                on_text(t);
            }
        }
        if let Some(t) = delta["reasoning_content"].as_str() {
            reply.reasoning.push_str(t);
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            for (pos, c) in calls.iter().enumerate() {
                let idx = c["index"].as_u64().map(|i| i as usize).unwrap_or(pos);
                while reply.tool_calls.len() <= idx {
                    reply.tool_calls.push(ToolCall::default());
                }
                let slot = &mut reply.tool_calls[idx];
                if let Some(id) = c["id"].as_str().filter(|s| !s.is_empty()) {
                    slot.id = id.to_string();
                }
                if let Some(n) = c["function"]["name"].as_str() {
                    slot.name.push_str(n);
                }
                match &c["function"]["arguments"] {
                    Value::String(a) => slot.arguments.push_str(a),
                    Value::Null => {}
                    other => slot.arguments.push_str(&other.to_string()),
                }
            }
        }
        if let Some(f) = ch["finish_reason"].as_str() {
            reply.finish_reason = f.to_string();
        }
    }
}

fn finish(mut reply: Reply) -> Reply {
    reply.tool_calls.retain(|c| !c.name.is_empty());
    for (i, c) in reply.tool_calls.iter_mut().enumerate() {
        if c.id.is_empty() {
            c.id = format!("call_{}_{}", i, uuid::Uuid::new_v4().simple());
        }
        if c.arguments.trim().is_empty() {
            c.arguments = "{}".into();
        }
    }
    if reply.finish_reason.is_empty() {
        reply.finish_reason = if reply.tool_calls.is_empty() { "stop".into() } else { "tool_calls".into() };
    }
    reply
}

/// Send one chat request and stream the answer.
pub fn chat(base_url: &str, model: &str, messages: &[Value], tools: Option<&Value>, on_text: &mut dyn FnMut(&str)) -> Result<Reply, String> {
    let mut body = json!({ "model": model, "messages": messages, "stream": true, "stream_options": { "include_usage": true } });
    if let Some(t) = tools {
        body["tools"] = t.clone();
        body["parallel_tool_calls"] = json!(true);
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .build()
        .into();
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let resp = agent.post(&url).header("Content-Type", "application/json").send(body.to_string()).map_err(|e| format!("model sunucusuna ulaşılamadı ({url}): {e}"))?;
    let status = resp.status().as_u16();
    let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let (_, body) = resp.into_parts();
    if status >= 400 {
        let mut b = body;
        let text = b.read_to_string().unwrap_or_default();
        return Err(format!("model sunucusu HTTP {status}: {}", crate::util::cut_line(&text, 2000)));
    }
    let mut reply = Reply::default();
    if ctype.contains("application/json") {
        let mut b = body;
        let text = b.with_config().limit(64 * 1024 * 1024).read_to_string().map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("model cevabı JSON değil: {e}"))?;
        // A server that ignores `stream`: one whole message (tool calls merge by position).
        merge_chunk(&mut reply, &v, on_text);
        return Ok(finish(reply));
    }
    let reader = BufReader::new(body.into_reader());
    for line in reader.lines() {
        let line = line.map_err(|e| format!("model akışı kesildi: {e}"))?;
        let line = line.trim_end_matches('\r');
        let Some(data) = line.strip_prefix("data:") else { continue };
        let data = data.trim();
        if data == "[DONE]" {
            break;
        }
        if data.is_empty() {
            continue;
        }
        let v: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
            return Err(format!("model sunucusu hata verdi: {err}"));
        }
        merge_chunk(&mut reply, &v, on_text);
    }
    Ok(finish(reply))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tool_call_parts_merge_by_index() {
        let mut r = Reply::default();
        let mut sink = |_: &str| {};
        let chunks = [
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"read","arguments":"{\"pa"}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"search","arguments":""}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"x\"}"}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"{}"}}]},"finish_reason":"tool_calls"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":3}}),
        ];
        for c in &chunks {
            merge_chunk(&mut r, c, &mut sink);
        }
        let r = finish(r);
        assert_eq!(r.tool_calls.len(), 2);
        assert_eq!(r.tool_calls[0].arguments, "{\"path\":\"x\"}");
        assert_eq!(r.tool_calls[1].name, "search");
        assert_eq!(r.finish_reason, "tool_calls");
        assert_eq!(r.prompt_tokens, Some(12));
    }
}
