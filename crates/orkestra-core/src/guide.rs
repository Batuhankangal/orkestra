//! Guide (rehber) generated from the running registry and settings schema.
//! No hand-written feature document exists; this text always matches the running version.

use crate::registry::{CommandSpec, Registry};
use crate::settings::SettingsSchema;
use crate::text::{Lang, Texts};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write;

pub struct GuideInput<'a> {
    pub registry: &'a Registry,
    pub settings: &'a SettingsSchema,
    pub texts: &'a Texts,
    pub values: &'a BTreeMap<String, Value>,
    pub version: &'a str,
    pub lang: Lang,
}

fn domain_of(id: &str) -> &str {
    id.split('.').next().unwrap_or(id)
}

pub fn topics(registry: &Registry) -> Vec<String> {
    let mut d: Vec<String> = registry.ids().map(|id| domain_of(id).to_string()).collect();
    d.dedup();
    d.push("settings".into());
    d.sort();
    d.dedup();
    d
}

pub fn render(input: &GuideInput, topic: Option<&str>) -> Result<String, String> {
    let l = input.lang;
    let t = |k: &str| input.texts.get(k, l);
    let mut out = String::new();
    match topic.map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            let _ = writeln!(out, "# {} ({} {})\n", t("guide.title"), t("guide.version"), input.version);
            let _ = writeln!(out, "{}\n", t("guide.intro"));
            let _ = writeln!(out, "## {}\n", t("guide.how_heading"));
            let _ = writeln!(out, "{}\n", t("guide.how_body"));
            let _ = writeln!(out, "## {}\n", t("guide.topics_heading"));
            for topic in topics(input.registry) {
                let count = if topic == "settings" {
                    input.settings.settings.len()
                } else {
                    input.registry.ids().filter(|id| domain_of(id) == topic).count()
                };
                let _ = writeln!(out, "- `{topic}` ({count})");
            }
            let _ = writeln!(out, "\n## {}\n", t("guide.index_heading"));
            for c in input.registry.commands.values() {
                let _ = writeln!(out, "- `{}` — {} [{}]", c.id, c.summary.get(l), c.permission.as_str());
            }
            let _ = writeln!(out, "\n## {}\n", t("guide.settings_heading"));
            for s in input.settings.settings.values() {
                let _ = writeln!(out, "- `{}` — {}", s.key, s.title.get(l));
            }
        }
        Some("settings") => render_settings(input, &mut out, None),
        Some(topic) => {
            if let Some(c) = input.registry.get(topic) {
                render_command(input, &mut out, c);
            } else if input.settings.get(topic).is_some() {
                render_settings(input, &mut out, Some(topic));
            } else {
                let cmds: Vec<&CommandSpec> =
                    input.registry.commands.values().filter(|c| domain_of(&c.id) == topic).collect();
                let prefixed: Vec<String> =
                    input.settings.keys().into_iter().filter(|k| domain_of(k) == topic).collect();
                if cmds.is_empty() && prefixed.is_empty() {
                    return Err(format!(
                        "unknown topic {topic}; topics: {}",
                        topics(input.registry).join(", ")
                    ));
                }
                let _ = writeln!(out, "# {} `{topic}`\n", t("guide.topic"));
                for c in cmds {
                    render_command(input, &mut out, c);
                }
                for k in prefixed {
                    render_settings(input, &mut out, Some(&k));
                }
            }
        }
    }
    Ok(out)
}

fn render_command(input: &GuideInput, out: &mut String, c: &CommandSpec) {
    let l = input.lang;
    let t = |k: &str| input.texts.get(k, l);
    let _ = writeln!(out, "## `{}` — {}\n", c.id, c.title.get(l));
    let _ = writeln!(out, "{}\n", c.summary.get(l));
    let _ = writeln!(out, "- {}: {}", t("guide.when"), c.when_to_use.get(l));
    let _ = writeln!(out, "- {}: {}", t("guide.permission"), c.permission.as_str());
    let _ = writeln!(out, "- {}: {}", t("guide.undo"), c.undo);
    let _ = writeln!(out, "- {}: {}", t("guide.returns"), c.returns.get(l));
    if !c.settings.is_empty() {
        let _ = writeln!(out, "- {}: {}", t("guide.reads_settings"), c.settings.join(", "));
    }
    let required: Vec<&str> = c
        .params
        .get("required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if let Some(props) = c.params.get("properties").and_then(Value::as_object) {
        if !props.is_empty() {
            let _ = writeln!(out, "- {}:", t("guide.params"));
            for (name, schema) in props {
                let ty = schema.get("type").and_then(Value::as_str).unwrap_or("any");
                let desc = schema
                    .get("description")
                    .and_then(|d| d.get(l.code()))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let req = if required.contains(&name.as_str()) { t("guide.required") } else { t("guide.optional") };
                let mut extra = String::new();
                if let Some(e) = schema.get("enum") {
                    extra = format!(" {e}");
                }
                let _ = writeln!(out, "  - `{name}` ({ty}, {req}{extra}): {desc}");
            }
        }
    }
    for ex in &c.examples {
        let _ = writeln!(
            out,
            "- {}: `orkestra run {} --json '{}'` — {}",
            t("guide.example"),
            c.id,
            ex.params,
            ex.note.get(l)
        );
    }
    let _ = writeln!(out);
}

fn render_settings(input: &GuideInput, out: &mut String, only: Option<&str>) {
    let l = input.lang;
    let t = |k: &str| input.texts.get(k, l);
    if only.is_none() {
        let _ = writeln!(out, "# {}\n", t("guide.settings_heading"));
        let _ = writeln!(out, "{}\n", t("guide.settings_body"));
    }
    for s in input.settings.settings.values() {
        if let Some(k) = only {
            if s.key != k {
                continue;
            }
        }
        let current = input.values.get(&s.key).cloned().unwrap_or_else(|| s.default.clone());
        let _ = writeln!(out, "## `{}` — {}\n", s.key, s.title.get(l));
        let _ = writeln!(out, "{}\n", s.description.get(l));
        let _ = writeln!(out, "- {}: {:?}", t("guide.type"), s.kind);
        if !s.allowed.is_empty() {
            let vals: Vec<String> =
                s.allowed.iter().map(|a| format!("`{}` ({})", a.value, a.label.get(l))).collect();
            let _ = writeln!(out, "- {}: {}", t("guide.allowed"), vals.join(", "));
        }
        if let (Some(min), Some(max)) = (s.min, s.max) {
            let _ = writeln!(out, "- {}: {min}–{max}", t("guide.range"));
        }
        let _ = writeln!(out, "- {}: {}", t("guide.default"), s.default);
        let _ = writeln!(out, "- {}: {}", t("guide.current"), current);
        let _ = writeln!(out, "- {}: {}", t("guide.scope"), s.scope.as_str());
        let _ = writeln!(
            out,
            "- {}: `orkestra run settings.set --json '{{\"key\":\"{}\",\"value\":{}}}'`\n",
            t("guide.change"),
            s.key,
            s.default
        );
    }
}
