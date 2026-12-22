//! Command registry (komut defteri). Every feature of Orkestra is a command recorded here.
//!
//! The records live in data files under `registry/commands/*.toml` and are compiled into the
//! binary. A handler can only be registered for an id that exists in these files
//! (see `CoreBuilder::handler`), so a feature outside the registry cannot exist.

use crate::text::{Lang, Text};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const COMMAND_FILES: &[(&str, &str)] = &[
    ("app.toml", include_str!("../registry/commands/app.toml")),
    ("settings.toml", include_str!("../registry/commands/settings.toml")),
    ("terminal.toml", include_str!("../registry/commands/terminal.toml")),
    ("project.toml", include_str!("../registry/commands/project.toml")),
    ("agent.toml", include_str!("../registry/commands/agent.toml")),
    ("account.toml", include_str!("../registry/commands/account.toml")),
    ("helper.toml", include_str!("../registry/commands/helper.toml")),
    ("notice.toml", include_str!("../registry/commands/notice.toml")),
    ("kit.toml", include_str!("../registry/commands/kit.toml")),
    ("device.toml", include_str!("../registry/commands/device.toml")),
    ("tree.toml", include_str!("../registry/commands/tree.toml")),
    ("service.toml", include_str!("../registry/commands/service.toml")),
    // Adım 5a (MIMARI §13): room, debate, review, advisor, restricted folder guard.
    ("room.toml", include_str!("../registry/commands/room.toml")),
    ("debate.toml", include_str!("../registry/commands/debate.toml")),
    ("review.toml", include_str!("../registry/commands/review.toml")),
    ("advisor.toml", include_str!("../registry/commands/advisor.toml")),
    ("guard.toml", include_str!("../registry/commands/guard.toml")),
    // INT-006 (MIMARI §14): feature switches, presets, installed programs, upload, open link;
    // the program feature lists (agent.features).
    ("feature.toml", include_str!("../registry/commands/feature.toml")),
    ("program.toml", include_str!("../registry/commands/program.toml")),
    // Adım 5b (MIMARI §15): local models and Orkestra's own agent.
    ("local.toml", include_str!("../registry/commands/local.toml")),
    // INT-007 (MIMARI §5a): control level.
    ("control.toml", include_str!("../registry/commands/control.toml")),
    // INT-008 (MIMARI §16.1): hands, computer control (`pc.*`).
    ("pc.toml", include_str!("../registry/commands/pc.toml")),
    // INT-008: browser (`browser.*`).
    ("browser.toml", include_str!("../registry/commands/browser.toml")),
    // INT-008: agent tools, questions and task lists (`ask.*`, `task.*`).
    ("ask.toml", include_str!("../registry/commands/ask.toml")),
    ("task.toml", include_str!("../registry/commands/task.toml")),
    // INT-008: zamanlanmış iş (`schedule.*`).
    ("schedule.toml", include_str!("../registry/commands/schedule.toml")),
    ("update.toml", include_str!("../registry/commands/update.toml")),
    // INT-008 (üçüncü yapım işi): web (`web.*`).
    ("web.toml", include_str!("../registry/commands/web.toml")),
    // Adım 6 (MIMARI §16.2): görsel ve PDF (`image.*`, `pdf.*`), özellik `media`.
    ("image.toml", include_str!("../registry/commands/image.toml")),
    ("pdf.toml", include_str!("../registry/commands/pdf.toml")),
];

/// Adım 6 (MIMARI §16.2): the image and PDF model catalog (data; the daemon reads it, a
/// `media/image-models.toml` in the data folder replaces it).
pub const IMAGE_MODELS: &str = include_str!("../registry/image-models.toml");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Read,
    Write,
    Destructive,
}

impl Permission {
    pub fn as_str(self) -> &'static str {
        match self {
            Permission::Read => "read",
            Permission::Write => "write",
            Permission::Destructive => "destructive",
        }
    }
}

/// The narrowest remote scope that may call a command (adım 4, MIMARI §11). Ordered:
/// `none` < `gor` < `onayla` < `tam`. A paired device with scope S calls a command whose
/// `remote_scope` is R when S covers R. `none` means even the unpaired caller on the remote
/// listener may call it (only `device.pair.claim`). A device paired with full rights (`tam`,
/// the default) calls every command, like the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteScope {
    None,
    Gor,
    Onayla,
    Tam,
}

impl RemoteScope {
    pub fn as_str(self) -> &'static str {
        match self {
            RemoteScope::None => "none",
            RemoteScope::Gor => "gor",
            RemoteScope::Onayla => "onayla",
            RemoteScope::Tam => "tam",
        }
    }
    pub fn parse(s: &str) -> Option<RemoteScope> {
        match s {
            "gor" => Some(RemoteScope::Gor),
            "onayla" => Some(RemoteScope::Onayla),
            "tam" => Some(RemoteScope::Tam),
            _ => None,
        }
    }
    /// True when a device with this scope may call a command marked `needed`.
    pub fn covers(self, needed: RemoteScope) -> bool {
        self >= needed
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Example {
    pub params: Value,
    pub note: Text,
}

/// One registry record. All fields are required in the data file (no serde defaults):
/// a missing field fails to load, an empty text fails `validate` (registry test a).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandSpec {
    pub id: String,
    pub title: Text,
    pub summary: Text,
    pub when_to_use: Text,
    /// Extra search words (synonyms) in both languages.
    pub keywords: Text,
    /// JSON Schema of the params object. `description` fields are `{tr, en}` objects.
    pub params: Value,
    /// What the command returns (prose, both languages).
    pub returns: Text,
    /// Setting keys this command reads.
    pub settings: Vec<String>,
    pub examples: Vec<Example>,
    pub permission: Permission,
    /// Id of the command that undoes this one, or "none" for read commands, or "irreversible".
    pub undo: String,
    pub since: String,
    /// `ws` = only over the WebSocket (stream commands); `any` = every door.
    pub transport: Transport,
    /// Narrowest remote scope that may call this command (adım 4, karar 6): `gor` for read
    /// commands, `onayla` for answering approvals and closing news, `tam` for the rest,
    /// `none` only for `device.pair.claim`.
    pub remote_scope: RemoteScope,
    /// True when an agent's call waits for the user's approval in every permission mode,
    /// even `tam` (adım 3 K9, adım 4 karar 12c). Read by the core's permission check.
    pub agent_always_asks: bool,
    /// True when an advisor session (caller kind `advisor`, adım 5a karar 9) may call this
    /// command. An advisor reviews and writes notes: read commands and its own reports only;
    /// never `approval.respond`, never a settings or permission change. Checked in the core.
    pub advisor_allowed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Any,
    Ws,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandFile {
    /// A file may be empty while its feature is being written.
    #[serde(default)]
    command: Vec<CommandSpec>,
}

#[derive(Clone, Debug)]
pub struct Registry {
    pub commands: BTreeMap<String, CommandSpec>,
}

impl Registry {
    /// Load the compiled-in registry files.
    pub fn load() -> anyhow::Result<Registry> {
        Self::load_from(COMMAND_FILES.iter().map(|(n, s)| (n.to_string(), s.to_string())))
    }

    pub fn load_from(files: impl Iterator<Item = (String, String)>) -> anyhow::Result<Registry> {
        let mut commands = BTreeMap::new();
        for (name, src) in files {
            let file: CommandFile =
                toml::from_str(&src).map_err(|e| anyhow::anyhow!("registry file {name}: {e}"))?;
            for spec in file.command {
                if commands.contains_key(&spec.id) {
                    anyhow::bail!("registry file {name}: duplicate command id {}", spec.id);
                }
                commands.insert(spec.id.clone(), spec);
            }
        }
        Ok(Registry { commands })
    }

    pub fn get(&self, id: &str) -> Option<&CommandSpec> {
        self.commands.get(id)
    }

    pub fn ids(&self) -> impl Iterator<Item = &String> {
        self.commands.keys()
    }

    /// Registry test (a): every record has every field filled. Returns a list of problems.
    pub fn validate(&self, setting_keys: &[String]) -> Vec<String> {
        let mut problems = Vec::new();
        for (id, c) in &self.commands {
            let mut p = |msg: String| problems.push(format!("{id}: {msg}"));
            if !is_valid_id(id) {
                p("id must be lower-case words joined by '.'".into());
            }
            for (name, t) in [
                ("title", &c.title),
                ("summary", &c.summary),
                ("when_to_use", &c.when_to_use),
                ("keywords", &c.keywords),
                ("returns", &c.returns),
            ] {
                if !t.is_complete() {
                    p(format!("field {name} needs non-empty tr and en text"));
                }
            }
            if c.params.get("type").and_then(Value::as_str) != Some("object") {
                p("params must be a JSON Schema with type = \"object\"".into());
            }
            if let Some(props) = c.params.get("properties").and_then(Value::as_object) {
                for (pname, pschema) in props {
                    match pschema.get("description") {
                        Some(d) => match serde_json::from_value::<Text>(d.clone()) {
                            Ok(t) if t.is_complete() => {}
                            _ => p(format!("param {pname}: description needs tr and en")),
                        },
                        None => p(format!("param {pname}: description missing")),
                    }
                }
            } else {
                p("params.properties missing (use an empty table for no params)".into());
            }
            if c.examples.is_empty() {
                p("at least one example is required".into());
            }
            for (i, ex) in c.examples.iter().enumerate() {
                if !ex.note.is_complete() {
                    p(format!("example {i}: note needs tr and en"));
                }
                if !ex.params.is_object() {
                    p(format!("example {i}: params must be an object"));
                } else if let Err(e) = crate::schema::validate(&c.params, &ex.params) {
                    p(format!("example {i}: params do not match the schema: {e}"));
                }
            }
            for key in &c.settings {
                if !setting_keys.contains(key) {
                    p(format!("reads unknown setting {key}"));
                }
            }
            match c.permission {
                Permission::Read => {
                    if c.undo != "none" {
                        p("read command must have undo = \"none\"".into());
                    }
                }
                Permission::Write | Permission::Destructive => {
                    if c.undo == "none" || c.undo.is_empty() {
                        p("write/destructive command needs an undo command id or \"irreversible\"".into());
                    } else if c.undo != "irreversible" && !self.commands.contains_key(&c.undo) {
                        p(format!("undo command {} is not in the registry", c.undo));
                    }
                }
            }
            if c.permission == Permission::Destructive {
                let has_confirm = c
                    .params
                    .get("properties")
                    .and_then(|p| p.get("confirm"))
                    .is_some();
                if !has_confirm {
                    p("destructive command must declare a `confirm` param".into());
                }
            }
            if c.since.trim().is_empty() {
                p("since is empty".into());
            }
            // Adım 4, karar 6: `gor` = read commands; `onayla` = read + answering approvals and
            // news; `none` = only the pairing claim.
            match c.remote_scope {
                RemoteScope::Gor if c.permission != Permission::Read => p("remote_scope gor is only for read commands".into()),
                RemoteScope::Onayla if c.permission == Permission::Read || !ONAYLA_COMMANDS.contains(&id.as_str()) => {
                    p(format!("remote_scope onayla is only for {}", ONAYLA_COMMANDS.join(", ")))
                }
                RemoteScope::None if id != PAIR_CLAIM_COMMAND => p(format!("remote_scope none is only for {PAIR_CLAIM_COMMAND}")),
                RemoteScope::Tam if c.permission == Permission::Read => p("a read command has remote_scope gor (gör = read commands)".into()),
                _ => {}
            }
            if c.agent_always_asks && c.permission == Permission::Read {
                p("agent_always_asks is for write or destructive commands".into());
            }
            // Adım 5a, karar 9: an advisor never answers approvals, never changes settings or
            // the permission mode, never runs a destructive command.
            if c.advisor_allowed && (ADVISOR_CLOSED.contains(&id.as_str()) || c.permission == Permission::Destructive) {
                p("advisor_allowed must be false for approvals, settings and destructive commands".into());
            }
        }
        problems
    }
}

/// The write commands of the `onayla` scope: answer an approval, close news.
pub const ONAYLA_COMMANDS: &[&str] = &["approval.respond", "notice.close", "ask.answer"];

/// Commands an advisor session may never call (adım 5a, karar 9); the registry test checks
/// that their `advisor_allowed` field is false.
pub const ADVISOR_CLOSED: &[&str] = &["approval.respond", "settings.set", "settings.reset", "settings.undo", "device.pair.start", "device.revoke"];

/// The only command an unpaired caller on the remote listener may call.
pub const PAIR_CLAIM_COMMAND: &str = "device.pair.claim";

fn is_valid_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|p| {
            !p.is_empty() && p.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit())
        })
}

/// Replace `{tr, en}` description objects in a schema with the text in `lang`.
pub fn localize_schema(schema: &Value, lang: Lang) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if k == "description" {
                    if let Ok(t) = serde_json::from_value::<Text>(v.clone()) {
                        out.insert(k.clone(), Value::String(t.get(lang).to_string()));
                        continue;
                    }
                }
                out.insert(k.clone(), localize_schema(v, lang));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|v| localize_schema(v, lang)).collect()),
        other => other.clone(),
    }
}

impl CommandSpec {
    /// The record as an agent or the UI reads it, in one language.
    pub fn describe(&self, lang: Lang) -> Value {
        serde_json::json!({
            "kind": "command",
            "id": self.id,
            "title": self.title.get(lang),
            "summary": self.summary.get(lang),
            "when_to_use": self.when_to_use.get(lang),
            "params": localize_schema(&self.params, lang),
            "returns": self.returns.get(lang),
            "settings": self.settings,
            "examples": self.examples.iter().map(|e| serde_json::json!({
                "params": e.params, "note": e.note.get(lang)
            })).collect::<Vec<_>>(),
            "permission": self.permission.as_str(),
            "undo": self.undo,
            "since": self.since,
            "transport": match self.transport { Transport::Any => "any", Transport::Ws => "ws" },
            "remote_scope": self.remote_scope.as_str(),
            "agent_always_asks": self.agent_always_asks,
            "advisor_allowed": self.advisor_allowed,
        })
    }
}
