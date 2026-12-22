//! Settings schema (ayar şeması). Every setting is data: key, texts, type, allowed values,
//! default and scope. A key outside the schema cannot be written.

use crate::text::{Lang, Text};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const SETTINGS_FILE: &str = include_str!("../registry/settings.toml");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingType {
    Bool,
    Int,
    String,
    Enum,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Global,
    Project,
    Session,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Project => "project",
            Scope::Session => "session",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowedValue {
    pub value: String,
    pub label: Text,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingSpec {
    pub key: String,
    pub title: Text,
    pub description: Text,
    pub keywords: Text,
    #[serde(rename = "type")]
    pub kind: SettingType,
    #[serde(default)]
    pub allowed: Vec<AllowedValue>,
    #[serde(default)]
    pub min: Option<i64>,
    #[serde(default)]
    pub max: Option<i64>,
    pub default: Value,
    pub scope: Scope,
    pub since: String,
    /// Extra check of a string value: `tiers` = a tier table (`parse_tiers`).
    #[serde(default)]
    pub format: Option<String>,
}

/// Effort levels an agent program accepts in a tier table.
pub const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// One row of a tier table: work type → model and optional effort.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Tier {
    pub tier: String,
    pub model: String,
    pub effort: Option<String>,
}

/// Parses a tier table: `arama=haiku/low; orta=sonnet/medium; …` (rows split by `;` or new
/// lines; `tier=model` or `tier=model/effort`).
pub fn parse_tiers(s: &str) -> Result<Vec<Tier>, String> {
    let mut out: Vec<Tier> = Vec::new();
    for row in s.split([';', '\n']).map(str::trim).filter(|r| !r.is_empty()) {
        let (tier, rest) = row.split_once('=').ok_or_else(|| format!("row {row:?} needs the form tier=model/effort"))?;
        let (tier, rest) = (tier.trim(), rest.trim());
        let (model, effort) = match rest.split_once('/') {
            Some((m, e)) => (m.trim(), Some(e.trim().to_string())),
            None => (rest, None),
        };
        let name_ok = |x: &str| !x.is_empty() && x.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:[]".contains(c));
        if !name_ok(tier) || !name_ok(model) {
            return Err(format!("row {row:?}: tier and model are words of letters, digits, - _ . : [ ]"));
        }
        if let Some(e) = &effort {
            if !EFFORTS.contains(&e.as_str()) {
                return Err(format!("row {row:?}: effort must be one of {}", EFFORTS.join(", ")));
            }
        }
        if out.iter().any(|t| t.tier == tier) {
            return Err(format!("tier {tier} is written twice"));
        }
        out.push(Tier { tier: tier.to_string(), model: model.to_string(), effort });
    }
    Ok(out)
}

/// One target of the handover chain (`handover.chain`): a program, optionally with a model
/// (`program/model`) and an account (`program@account`, an account.add name).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Target {
    pub program: String,
    pub model: Option<String>,
    pub account: Option<String>,
}

impl Target {
    /// The written form, e.g. `claude/opus@is2`.
    pub fn label(&self) -> String {
        let mut s = self.program.clone();
        if let Some(m) = &self.model {
            s.push('/');
            s.push_str(m);
        }
        if let Some(a) = &self.account {
            s.push('@');
            s.push_str(a);
        }
        s
    }
}

/// Parses one handover target: `program`, `program/model`, `program@account` or
/// `program/model@account`.
pub fn parse_target(item: &str) -> Result<Target, String> {
    let item = item.trim();
    let (head, account) = match item.split_once('@') {
        Some((h, a)) => (h.trim(), Some(a.trim().to_string())),
        None => (item, None),
    };
    let (program, model) = match head.split_once('/') {
        Some((p, m)) => (p.trim(), Some(m.trim().to_string())),
        None => (head, None),
    };
    let name_ok = |x: &str| !x.is_empty() && x.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:[]".contains(c));
    if !name_ok(program) || !model.as_deref().is_none_or(name_ok) || !account.as_deref().is_none_or(name_ok) {
        return Err(format!(
            "target {item:?} needs the form program, program/model, program@account or program/model@account (letters, digits, - _ . : [ ])"
        ));
    }
    Ok(Target { program: program.to_string(), model, account })
}

/// Parses a handover chain: targets in order, split by `,`, `;` or new lines. Empty = no
/// handover.
pub fn parse_chain(s: &str) -> Result<Vec<Target>, String> {
    let mut out: Vec<Target> = Vec::new();
    for item in s.split([',', ';', '\n']).map(str::trim).filter(|r| !r.is_empty()) {
        let t = parse_target(item)?;
        if out.contains(&t) {
            return Err(format!("target {} is written twice", t.label()));
        }
        out.push(t);
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile {
    setting: Vec<SettingSpec>,
}

#[derive(Clone, Debug)]
pub struct SettingsSchema {
    pub settings: BTreeMap<String, SettingSpec>,
}

impl SettingsSchema {
    pub fn load() -> anyhow::Result<Self> {
        Self::load_str(SETTINGS_FILE)
    }

    pub fn load_str(src: &str) -> anyhow::Result<Self> {
        let file: SettingsFile = toml::from_str(src).map_err(|e| anyhow::anyhow!("settings.toml: {e}"))?;
        let mut settings = BTreeMap::new();
        for s in file.setting {
            if settings.contains_key(&s.key) {
                anyhow::bail!("settings.toml: duplicate key {}", s.key);
            }
            settings.insert(s.key.clone(), s);
        }
        Ok(SettingsSchema { settings })
    }

    pub fn get(&self, key: &str) -> Option<&SettingSpec> {
        self.settings.get(key)
    }

    pub fn keys(&self) -> Vec<String> {
        self.settings.keys().cloned().collect()
    }

    /// Schema completeness (part of registry test a).
    pub fn validate(&self) -> Vec<String> {
        let mut problems = Vec::new();
        for (key, s) in &self.settings {
            let mut p = |m: String| problems.push(format!("setting {key}: {m}"));
            for (n, t) in [("title", &s.title), ("description", &s.description), ("keywords", &s.keywords)] {
                if !t.is_complete() {
                    p(format!("{n} needs tr and en"));
                }
            }
            if s.kind == SettingType::Enum {
                if s.allowed.is_empty() {
                    p("enum needs allowed values".into());
                }
                for a in &s.allowed {
                    if !a.label.is_complete() {
                        p(format!("allowed value {} needs tr and en label", a.value));
                    }
                }
            }
            if s.kind == SettingType::Int && (s.min.is_none() || s.max.is_none()) {
                p("int needs min and max".into());
            }
            if let Err(e) = s.check_value(&s.default) {
                p(format!("default is invalid: {e}"));
            }
            if s.since.trim().is_empty() {
                p("since is empty".into());
            }
        }
        problems
    }
}

impl SettingSpec {
    pub fn check_value(&self, v: &Value) -> Result<(), String> {
        match self.kind {
            SettingType::Bool => v.as_bool().map(|_| ()).ok_or_else(|| "value must be true or false".to_string()),
            SettingType::Int => {
                let n = v.as_i64().ok_or_else(|| "value must be an integer".to_string())?;
                if let Some(min) = self.min {
                    if n < min {
                        return Err(format!("value must be >= {min}"));
                    }
                }
                if let Some(max) = self.max {
                    if n > max {
                        return Err(format!("value must be <= {max}"));
                    }
                }
                Ok(())
            }
            SettingType::String => {
                let s = v.as_str().ok_or_else(|| "value must be a string".to_string())?;
                if s.len() > 4096 {
                    return Err("value is longer than 4096 bytes".into());
                }
                if self.format.as_deref() == Some("tiers") {
                    parse_tiers(s)?;
                }
                if self.format.as_deref() == Some("listen_address") {
                    check_listen_address(v.as_str().unwrap_or(""))?;
                }
                if self.format.as_deref() == Some("handover_chain") {
                    parse_chain(s)?;
                }
                if self.format.as_deref() == Some("folder_list") {
                    parse_folder_list(s)?;
                }
                if self.format.as_deref() == Some("critical_rules") {
                    crate::critical::parse_user_rules(s)?;
                }
                Ok(())
            }
            SettingType::Enum => {
                let s = v.as_str().ok_or_else(|| "value must be a string".to_string())?;
                if self.allowed.iter().any(|a| a.value == s) {
                    Ok(())
                } else {
                    let list: Vec<&str> = self.allowed.iter().map(|a| a.value.as_str()).collect();
                    Err(format!("value must be one of {}", list.join(", ")))
                }
            }
        }
    }

    pub fn describe(&self, lang: Lang, value: Option<&Value>) -> Value {
        let mut v = serde_json::json!({
            "kind": "setting",
            "key": self.key,
            "title": self.title.get(lang),
            "description": self.description.get(lang),
            "type": self.kind,
            "default": self.default,
            "scope": self.scope.as_str(),
            "since": self.since,
            "how_to_change": format!("settings.set {{\"key\": \"{}\", \"value\": ...}}", self.key),
        });
        if !self.allowed.is_empty() {
            v["allowed"] = Value::Array(
                self.allowed
                    .iter()
                    .map(|a| serde_json::json!({"value": a.value, "label": a.label.get(lang)}))
                    .collect(),
            );
        }
        if let Some(min) = self.min {
            v["min"] = min.into();
        }
        if let Some(max) = self.max {
            v["max"] = max.into();
        }
        if let Some(val) = value {
            v["value"] = val.clone();
        }
        v
    }
}

/// Adım 4 (MIMARI §11): the remote listener takes one address of this computer. Empty = not
/// chosen yet. All interfaces (0.0.0.0, ::), multicast and broadcast are refused: the core never
/// listens on every interface. Whether the address belongs to this computer is checked when the
/// listener binds.
pub fn check_listen_address(s: &str) -> Result<(), String> {
    if s.trim().is_empty() {
        return Ok(());
    }
    let ip: std::net::IpAddr = s.trim().parse().map_err(|_| format!("{s:?} is not an IP address (e.g. 192.168.1.20); a host name is not accepted"))?;
    if ip.is_unspecified() {
        return Err(format!("{s} means every network interface; choose one address of this computer (remote.status lists them)"));
    }
    if ip.is_multicast() || ip == std::net::IpAddr::V4(std::net::Ipv4Addr::BROADCAST) {
        return Err(format!("{s} is not a single address of this computer"));
    }
    Ok(())
}

/// A `folder_list` setting (adım 5a, `permission.restricted_folders`): absolute folder paths
/// separated by `;` or new lines; empty items are skipped. Each item must be absolute
/// (`C:/...`, `C:\\...` or `\\\\server\\share`); `~` is not expanded.
pub fn parse_folder_list(s: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for item in s.split([';', '\n']).map(str::trim).filter(|x| !x.is_empty()) {
        let p = std::path::Path::new(item);
        let unc = item.starts_with("\\\\") || item.starts_with("//");
        if !p.is_absolute() && !unc {
            return Err(format!("{item:?} is not an absolute folder path (e.g. C:/Users/me/gizli)"));
        }
        out.push(item.to_string());
    }
    Ok(out)
}
