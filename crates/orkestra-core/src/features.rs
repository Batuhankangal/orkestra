//! Feature switches (özellik anahtarları, INT-006, MIMARI §14.1) and presets (hazır düzenler).
//!
//! The list is data (`registry/features.toml`, `registry/presets.toml`), compiled into the binary.
//! The core work (projects, terminals, agent launch, approvals, tree, registry, settings) cannot
//! be turned off; every other command belongs to exactly one feature. A feature is on when its
//! switch setting (a bool) is true. `Core::invoke` refuses a command of a feature that is off
//! with `feature_off` and the command that turns it on.

use crate::registry::Registry;
use crate::settings::{SettingType, SettingsSchema};
use crate::text::{Lang, Text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const FEATURES_FILE: &str = include_str!("../registry/features.toml");
pub const PRESETS_FILE: &str = include_str!("../registry/presets.toml");

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeatureSpec {
    pub name: String,
    pub title: Text,
    pub summary: Text,
    pub needs: Text,
    /// The bool setting that turns the feature on and off.
    pub switch: String,
    /// Commands of the feature; an entry ending in `.*` is a prefix.
    pub commands: Vec<String>,
    pub settings: Vec<String>,
    pub events: Vec<String>,
    pub panels: Vec<String>,
    /// The feature needs a second agent program or account (only handover).
    pub needs_second_program: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CoreSection {
    commands: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FeaturesFile {
    core: CoreSection,
    feature: Vec<FeatureSpec>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetSpec {
    pub name: String,
    pub title: Text,
    pub summary: Text,
    /// Features this preset leaves on; every other feature is turned off.
    pub features: Vec<String>,
    /// Extra settings the preset writes (key → value).
    #[serde(default)]
    pub settings: std::collections::BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetsFile {
    preset: Vec<PresetSpec>,
}

#[derive(Clone, Debug)]
pub struct Features {
    pub core: Vec<String>,
    pub features: Vec<FeatureSpec>,
    pub presets: Vec<PresetSpec>,
}

/// `pattern` matches `id` exactly, or as a prefix when it ends with `.*`.
pub fn pattern_matches(pattern: &str, id: &str) -> bool {
    match pattern.strip_suffix(".*") {
        Some(prefix) => id.len() > prefix.len() && id.starts_with(prefix) && id.as_bytes()[prefix.len()] == b'.',
        None => pattern == id,
    }
}

impl Features {
    pub fn load() -> anyhow::Result<Features> {
        Self::load_from(FEATURES_FILE, PRESETS_FILE)
    }

    pub fn load_from(features: &str, presets: &str) -> anyhow::Result<Features> {
        let f: FeaturesFile = toml::from_str(features).map_err(|e| anyhow::anyhow!("features.toml: {e}"))?;
        let p: PresetsFile = toml::from_str(presets).map_err(|e| anyhow::anyhow!("presets.toml: {e}"))?;
        Ok(Features { core: f.core.commands, features: f.feature, presets: p.preset })
    }

    pub fn get(&self, name: &str) -> Option<&FeatureSpec> {
        self.features.iter().find(|f| f.name == name)
    }

    /// The feature a command belongs to (None for a core command).
    pub fn feature_of(&self, id: &str) -> Option<&FeatureSpec> {
        self.features.iter().find(|f| f.commands.iter().any(|p| pattern_matches(p, id)))
    }

    pub fn is_core(&self, id: &str) -> bool {
        self.core.iter().any(|p| pattern_matches(p, id))
    }

    pub fn preset(&self, name: &str) -> Option<&PresetSpec> {
        self.presets.iter().find(|p| p.name == name)
    }

    /// The feature whose switch is `key`, if any.
    pub fn by_switch(&self, key: &str) -> Option<&FeatureSpec> {
        self.features.iter().find(|f| f.switch == key)
    }

    /// Checks: every registry command is core or belongs to exactly one feature (never both);
    /// every pattern matches at least one command; switches are bool settings; listed settings
    /// exist; names are unique; presets name known features.
    pub fn validate(&self, registry: &Registry, settings: &SettingsSchema) -> Vec<String> {
        let mut problems = Vec::new();
        for id in registry.ids() {
            let owners: Vec<&str> = self.features.iter().filter(|f| f.commands.iter().any(|p| pattern_matches(p, id))).map(|f| f.name.as_str()).collect();
            let core = self.is_core(id);
            match (core, owners.len()) {
                (true, 0) | (false, 1) => {}
                (false, 0) => problems.push(format!("command {id} is neither core nor bound to a feature (registry/features.toml)")),
                (true, _) => problems.push(format!("command {id} is core and also bound to {}", owners.join(", "))),
                (false, _) => problems.push(format!("command {id} is bound to more than one feature: {}", owners.join(", "))),
            }
        }
        let patterns = self.core.iter().chain(self.features.iter().flat_map(|f| f.commands.iter()));
        for p in patterns {
            if !registry.ids().any(|id| pattern_matches(p, id)) {
                problems.push(format!("pattern {p} matches no registry command"));
            }
        }
        let mut names = std::collections::BTreeSet::new();
        for f in &self.features {
            if !names.insert(f.name.clone()) {
                problems.push(format!("feature {} is written twice", f.name));
            }
            if !(f.title.is_complete() && f.summary.is_complete() && f.needs.is_complete()) {
                problems.push(format!("feature {}: title, summary and needs need tr and en", f.name));
            }
            match settings.get(&f.switch) {
                Some(s) if s.kind == SettingType::Bool => {}
                Some(_) => problems.push(format!("feature {}: switch {} is not a bool setting", f.name, f.switch)),
                None => problems.push(format!("feature {}: switch {} is not in settings.toml", f.name, f.switch)),
            }
            for k in &f.settings {
                if settings.get(k).is_none() {
                    problems.push(format!("feature {}: setting {k} is not in settings.toml", f.name));
                }
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for p in &self.presets {
            if !seen.insert(p.name.clone()) {
                problems.push(format!("preset {} is written twice", p.name));
            }
            for n in &p.features {
                if self.get(n).is_none() {
                    problems.push(format!("preset {}: unknown feature {n}", p.name));
                }
            }
            for k in p.settings.keys() {
                if settings.get(k).is_none() {
                    problems.push(format!("preset {}: unknown setting {k}", p.name));
                }
            }
        }
        problems
    }
}

/// The command line that turns feature `name` on (written in the `feature_off` error).
pub fn enable_command(name: &str) -> String {
    format!("orkestra run feature.enable --json '{{\"name\":\"{name}\"}}'")
}

impl FeatureSpec {
    pub fn describe(&self, lang: Lang, enabled: bool) -> Value {
        json!({
            "name": self.name,
            "title": self.title.get(lang),
            "summary": self.summary.get(lang),
            "needs": self.needs.get(lang),
            "enabled": enabled,
            "switch": self.switch,
            "commands": self.commands,
            "settings": self.settings,
            "events": self.events,
            "panels": self.panels,
            "needs_second_program": self.needs_second_program,
            "enable_command": enable_command(&self.name),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_pattern_stops_at_a_word() {
        assert!(pattern_matches("room.*", "room.open"));
        assert!(!pattern_matches("room.*", "roomy.open"));
        assert!(!pattern_matches("room.*", "room"));
        assert!(pattern_matches("agent.list", "agent.list"));
        assert!(!pattern_matches("agent.list", "agent.launch"));
        assert!(pattern_matches("app.autostart.*", "app.autostart.enable"));
        assert!(!pattern_matches("app.autostart.*", "app.info"));
    }
}
