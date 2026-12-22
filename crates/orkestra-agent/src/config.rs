//! Numbers the agent runs with: from `local.start` or, without the core, defaults.

use serde_json::Value;

#[derive(Clone, Debug)]
pub struct Limits {
    pub spill_kb: u64,
    pub head_kb: u64,
    pub tail_kb: u64,
    pub reserve_percent: u64,
    pub reserve_min_tokens: u64,
    pub keep_recent_tokens: u64,
    pub background_s: u64,
    pub shell_timeout_s: u64,
    pub max_turns: u64,
    pub max_minutes: u64,
    pub parallel_tools: bool,
    /// Long edge limit of an image the model gets (`hands.image_long_edge`; 0 = none). `image_read` refuses larger.
    pub image_long_edge: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            spill_kb: 50,
            head_kb: 20,
            tail_kb: 20,
            reserve_percent: 15,
            reserve_min_tokens: 4096,
            keep_recent_tokens: 20_000,
            background_s: 60,
            shell_timeout_s: 300,
            max_turns: 0,
            max_minutes: 0,
            parallel_tools: true,
            image_long_edge: 0,
        }
    }
}

impl Limits {
    pub fn from_json(v: &Value) -> Limits {
        let d = Limits::default();
        let n = |k: &str, def: u64| v.get(k).and_then(Value::as_u64).unwrap_or(def);
        // The core sends 0 for a setting it does not know; 0 has no meaning for these numbers.
        let p = |k: &str, def: u64| Some(n(k, def)).filter(|x| *x > 0).unwrap_or(def);
        Limits {
            spill_kb: p("spill_kb", d.spill_kb),
            head_kb: p("head_kb", d.head_kb),
            tail_kb: p("tail_kb", d.tail_kb),
            reserve_percent: n("reserve_percent", d.reserve_percent).min(90),
            reserve_min_tokens: p("reserve_min_tokens", d.reserve_min_tokens),
            keep_recent_tokens: p("keep_recent_tokens", d.keep_recent_tokens),
            background_s: p("background_s", d.background_s),
            shell_timeout_s: n("shell_timeout_s", d.shell_timeout_s),
            max_turns: n("max_turns", d.max_turns),
            max_minutes: n("max_minutes", d.max_minutes),
            parallel_tools: v.get("parallel_tools").and_then(Value::as_bool).unwrap_or(d.parallel_tools),
            image_long_edge: n("image_long_edge", d.image_long_edge),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditFormat {
    Replace,
    Hashline,
}

#[derive(Clone, Debug)]
pub struct Model {
    pub base_url: String,
    pub model: String,
    pub context: u64,
    pub chat_only: bool,
    pub chat_only_reason: String,
    pub edit_format: EditFormat,
    /// The model takes images (OpenAI `image_url` parts). Read from the `local.start` answer (`vision`, else
    /// `image_input`, else `multimodal`); the core does not send such a field yet, so today this is false.
    pub vision: bool,
    pub limits: Limits,
    /// Where the numbers came from ("local.start" or "komut satırı").
    pub source: String,
}

impl Model {
    pub fn from_start(v: &Value) -> Result<Model, String> {
        let base_url = v["base_url"].as_str().filter(|s| !s.is_empty()).ok_or("local.start cevabında base_url yok")?;
        let model = v["model"].as_str().unwrap_or("").to_string();
        Ok(Model {
            base_url: base_url.trim_end_matches('/').to_string(),
            model,
            context: v["context"].as_u64().unwrap_or(8192),
            chat_only: v["chat_only"].as_bool().unwrap_or(false),
            chat_only_reason: v["chat_only_reason"].as_str().unwrap_or("").to_string(),
            edit_format: if v["edit_format"].as_str() == Some("hashline") { EditFormat::Hashline } else { EditFormat::Replace },
            vision: ["vision", "image_input", "multimodal"].iter().find_map(|k| v[*k].as_bool()).unwrap_or(false),
            limits: Limits::from_json(&v["agent"]),
            source: "local.start".into(),
        })
    }

    /// Token count at which the context is compacted.
    pub fn threshold(&self) -> u64 {
        let reserve = (self.context * self.limits.reserve_percent / 100).max(self.limits.reserve_min_tokens);
        self.context.saturating_sub(reserve).max(self.context / 4)
    }
}
