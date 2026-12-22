//! Orkestra core library: command registry, settings store, permissions, storage, events.
//!
//! Single entry point: [`Core::invoke`]. Every door (UI over WebSocket, command line over HTTP,
//! agent over MCP) calls it with the same command ids.

pub mod critical;
pub mod features;
pub mod guide;
pub mod paket;
pub mod registry;
pub mod schema;
pub mod search;
pub mod settings;
pub mod store;
pub mod text;

pub use features::{FeatureSpec, Features, PresetSpec};
pub use registry::{CommandSpec, Permission, Registry, RemoteScope, Transport};
pub use settings::{Scope, SettingSpec, SettingsSchema};
pub use store::Store;
pub use text::{Lang, Text, Texts};

use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, oneshot};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------------------------------------
// Basic types
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CmdError {
    pub code: String,
    pub message: String,
    /// `feature_off` (INT-006): the command line that turns the feature on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable: Option<String>,
}

impl CmdError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        CmdError { code: code.to_string(), message: message.into(), enable: None }
    }
    pub fn bad_params(m: impl Into<String>) -> Self {
        Self::new("bad_params", m)
    }
    pub fn not_found(m: impl Into<String>) -> Self {
        Self::new("not_found", m)
    }
    pub fn conflict(m: impl Into<String>) -> Self {
        Self::new("conflict", m)
    }
    pub fn internal(m: impl std::fmt::Display) -> Self {
        Self::new("internal", m.to_string())
    }
}

impl std::fmt::Display for CmdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl From<rusqlite::Error> for CmdError {
    fn from(e: rusqlite::Error) -> Self {
        CmdError::internal(e)
    }
}

/// Who calls: `user:desktop`, `user:phone`, `user:cli`, `agent:<session>`, `remote:<device>`.
/// `unverified` is true when the core could not find the connecting process (no peer
/// process id): the declared identity stands for ordinary commands, but a command that needs
/// an agent's approval waits for one (Han kararı 3, MIMARI §5). It is not serialized: logs and
/// approvals show the declared name.
///
/// A third kind (adım 4, MIMARI §11): `remote:<device>`, a paired device that proved its
/// device key. Only the core makes it (`Actor::remote`, after the key check); a declared
/// string never parses into it. A device with scope `tam` has the user's rights; a narrower
/// scope (`gor`, `onayla`) calls only the commands whose `remote_scope` it covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Actor {
    name: String,
    unverified: bool,
    remote: Option<RemoteScope>,
    /// Device name of a `remote:<device>` actor (written next to the call in the log).
    label: Option<String>,
}

impl Serialize for Actor {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.name)
    }
}

impl Actor {
    pub fn parse(s: &str) -> Result<Actor, CmdError> {
        let ok = matches!(s, "user:desktop" | "user:phone" | "user:cli" | "system:core")
            || (s.starts_with("agent:")
                && s.len() > 6
                && s.len() <= 128
                && s[6..].chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c)));
        if ok {
            Ok(Actor { name: s.to_string(), unverified: false, remote: None, label: None })
        } else {
            Err(CmdError::new(
                "bad_actor",
                format!("actor {s:?} is invalid; use user:desktop, user:phone, user:cli or agent:<session>"),
            ))
        }
    }
    pub fn system() -> Actor {
        Actor { name: SYSTEM_ACTOR.into(), unverified: false, remote: None, label: None }
    }
    /// A paired device whose key the core checked: `remote:<device id>` with its scope.
    pub fn remote(device_id: &str, device_name: &str, scope: RemoteScope) -> Actor {
        Actor { name: format!("remote:{device_id}"), unverified: false, remote: Some(scope), label: Some(device_name.to_string()) }
    }
    /// The unpaired caller on the remote listener: it may only claim a pairing code.
    pub fn remote_unpaired() -> Actor {
        Actor { name: "remote:unpaired".into(), unverified: false, remote: Some(RemoteScope::None), label: None }
    }
    pub fn as_str(&self) -> &str {
        &self.name
    }
    /// An agent: `agent:<terminal>` or an advisor session `advisor:<terminal>` (an advisor
    /// follows every agent rule and more, adım 5a karar 9).
    pub fn is_agent(&self) -> bool {
        self.name.starts_with("agent:") || self.name.starts_with("advisor:")
    }
    /// An advisor session (adım 5a, karar 9): calls only commands whose registry record has
    /// `advisor_allowed = true`.
    pub fn is_advisor(&self) -> bool {
        self.name.starts_with("advisor:")
    }
    pub fn is_user(&self) -> bool {
        self.name.starts_with("user:")
    }
    /// A paired device (any scope) or the unpaired caller on the remote listener.
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }
    /// The device id of a `remote:<device>` actor.
    pub fn device(&self) -> Option<&str> {
        self.remote.and(self.name.strip_prefix("remote:"))
    }
    pub fn remote_scope(&self) -> Option<RemoteScope> {
        self.remote
    }
    /// Device name of a paired device.
    pub fn device_name(&self) -> Option<&str> {
        self.label.as_deref()
    }
    /// The person: the user on this computer or a paired device with full rights (product
    /// decision 19.12.2026: the phone has the user's rights). Gates that say "only the user"
    /// use this.
    pub fn is_person(&self) -> bool {
        self.is_user() || self.remote == Some(RemoteScope::Tam)
    }
    /// The user or a paired device whose scope covers `needed` (e.g. answering an approval
    /// needs `onayla`).
    pub fn is_person_with(&self, needed: RemoteScope) -> bool {
        self.is_user() || self.remote.is_some_and(|s| s.covers(needed))
    }
    /// `agent:<terminal id>`: the identity the core gives a caller found in an agent
    /// terminal's process tree.
    pub fn agent_terminal(id: u32) -> Actor {
        Actor { name: format!("agent:{id}"), unverified: false, remote: None, label: None }
    }
    /// `advisor:<terminal id>`: a caller found in the process tree of an advisor session's
    /// terminal (adım 5a, karar 9). Only the core makes it; a declared string never parses
    /// into it.
    pub fn advisor_terminal(id: u32) -> Actor {
        Actor { name: format!("advisor:{id}"), unverified: false, remote: None, label: None }
    }
    /// The same caller, marked as not found in the process table (Han kararı 3). Only a
    /// non-agent, non-remote caller is marked: an agent already follows the agent rules and a
    /// remote device proved its key.
    pub fn unverified(self) -> Actor {
        let mark = !self.is_agent() && !self.is_remote();
        Actor { unverified: mark, ..self }
    }
    /// True when the core could not find the caller's process (see `unverified`).
    pub fn is_unverified(&self) -> bool {
        self.unverified
    }
    /// The terminal id of an `agent:<terminal id>` actor.
    pub fn terminal(&self) -> Option<u32> {
        self.name.strip_prefix("agent:").or_else(|| self.name.strip_prefix("advisor:")).and_then(|s| s.parse().ok())
    }
}

/// Which door the call came through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Door {
    Http,
    Ws,
    Internal,
}

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub kind: String,
    pub at: String,
    pub data: Value,
}

pub type HandlerFuture = Pin<Box<dyn Future<Output = Result<Value, CmdError>> + Send>>;
pub type Handler = Arc<dyn Fn(Ctx, Value) -> HandlerFuture + Send + Sync>;

#[derive(Clone)]
pub struct Ctx {
    pub core: Arc<Core>,
    pub actor: Actor,
    pub door: Door,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RuntimeInfo {
    pub pid: u32,
    pub port: u16,
    pub started_at: String,
}

struct PendingApproval {
    info: Value,
    tx: oneshot::Sender<bool>,
}

// ---------------------------------------------------------------------------------------------
// Time helpers (no extra crate)
// ---------------------------------------------------------------------------------------------

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// UTC RFC 3339 time with milliseconds, e.g. `2026-12-19T07:05:00.123Z`.
pub fn rfc3339(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60,
        ms % 1000
    )
}

pub fn now_rfc3339() -> String {
    rfc3339(now_ms())
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Milliseconds since 1970 for the UTC time `2026-12-19T07:05:00.123Z` (as written by [`rfc3339`]).
pub fn parse_rfc3339_utc(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || !s.ends_with('Z') {
        return None;
    }
    let n = |a: usize, z: usize| s.get(a..z)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?, n(17, 19)?);
    let ms = if b.get(19) == Some(&b'.') { n(20, 23).unwrap_or(0) } else { 0 };
    let secs = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se;
    u64::try_from(secs * 1000 + ms).ok()
}

/// Local time with its offset, e.g. `2026-12-19T10:05:00.123+03:00` for `offset_min` = 180.
pub fn rfc3339_offset(ms: u64, offset_min: i32) -> String {
    let local = (ms as i64 + offset_min as i64 * 60_000).max(0) as u64;
    let base = rfc3339(local);
    let sign = if offset_min < 0 { '-' } else { '+' };
    let abs = offset_min.unsigned_abs();
    format!("{}{sign}{:02}:{:02}", &base[..base.len() - 1], abs / 60, abs % 60)
}

/// Offset of this computer's time zone from UTC, in minutes, at the moment `ms`
/// (the zone's daylight saving rule for that date applies). 0 when it cannot be read.
pub fn local_offset_minutes(ms: u64) -> i32 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
        let utc_str = rfc3339(ms);
        let f = |a: usize, z: usize| utc_str[a..z].parse::<u16>().unwrap_or(0);
        let utc = SYSTEMTIME {
            wYear: f(0, 4),
            wMonth: f(5, 7),
            wDayOfWeek: 0,
            wDay: f(8, 10),
            wHour: f(11, 13),
            wMinute: f(14, 16),
            wSecond: f(17, 19),
            wMilliseconds: 0,
        };
        let mut local: SYSTEMTIME = unsafe { std::mem::zeroed() };
        // SAFETY: both pointers point to valid SYSTEMTIME values; a null zone means "current zone".
        let ok = unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) };
        if ok == 0 {
            return 0;
        }
        let secs = |t: &SYSTEMTIME| {
            days_from_civil(t.wYear as i64, t.wMonth as i64, t.wDay as i64) * 86_400
                + t.wHour as i64 * 3600
                + t.wMinute as i64 * 60
                + t.wSecond as i64
        };
        ((secs(&local) - secs(&utc)) / 60) as i32
    }
    #[cfg(not(windows))]
    {
        let _ = ms;
        0
    }
}

/// `at_local` for a stored UTC time: this computer's local time with its offset.
pub fn local_time_of(utc: &str) -> Option<String> {
    let ms = parse_rfc3339_utc(utc)?;
    Some(rfc3339_offset(ms, local_offset_minutes(ms)))
}

/// Adds `at_local` next to `at` in every object of a list.
fn with_local_times<T: Serialize>(items: &[T]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|it| {
                let mut v = serde_json::to_value(it).unwrap_or(Value::Null);
                if let Some(local) = v.get("at").and_then(Value::as_str).and_then(local_time_of) {
                    v["at_local"] = json!(local);
                }
                v
            })
            .collect(),
    )
}

/// Data folder: `ORKESTRA_HOME` or `%APPDATA%/Orkestra`.
pub fn default_home() -> PathBuf {
    if let Some(h) = std::env::var_os("ORKESTRA_HOME") {
        return PathBuf::from(h);
    }
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("Orkestra")
}

// ---------------------------------------------------------------------------------------------
// Builder
// ---------------------------------------------------------------------------------------------

pub struct CoreBuilder {
    home: PathBuf,
    registry: Registry,
    settings_schema: SettingsSchema,
    texts: Texts,
    store: Store,
    handlers: HashMap<String, Handler>,
    features: Features,
    setting_guards: HashMap<String, SettingGuard>,
}

/// A check that runs before a setting is written (INT-006: `handover.enabled` needs a second
/// program). It gets the value the setting will have after the write.
pub type SettingGuard = Arc<dyn Fn(&Core, &Value) -> Result<(), CmdError> + Send + Sync>;

impl CoreBuilder {
    /// Core with its database in `home/orkestra.db`.
    pub fn new(home: &Path) -> anyhow::Result<CoreBuilder> {
        std::fs::create_dir_all(home)?;
        let store = Store::open(&home.join("orkestra.db"))?;
        Self::with_store(home, store)
    }

    /// Core with an in-memory database (tests).
    pub fn in_memory() -> anyhow::Result<CoreBuilder> {
        Self::with_store(&std::env::temp_dir(), Store::open_in_memory()?)
    }

    fn with_store(home: &Path, store: Store) -> anyhow::Result<CoreBuilder> {
        let mut b = CoreBuilder {
            home: home.to_path_buf(),
            registry: Registry::load()?,
            settings_schema: SettingsSchema::load()?,
            texts: Texts::load()?,
            store,
            handlers: HashMap::new(),
            features: Features::load()?,
            setting_guards: HashMap::new(),
        };
        b.migrate_control_level();
        builtin::register(&mut b);
        Ok(b)
    }

    /// INT-007 migration (once): the four old `permissions.mode` values become the new ones in
    /// every scope that has a stored value; each change is written to the change history. A
    /// second run finds no old value and changes nothing.
    fn migrate_control_level(&mut self) {
        let rows: Vec<(String, String)> = self
            .store
            .with_conn(|c| {
                let mut st = c.prepare("SELECT scope_id, value FROM settings_values WHERE key = ?1")?;
                let v = st.query_map([PERMISSION_MODE], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.filter_map(Result::ok).collect();
                Ok(v)
            })
            .unwrap_or_default();
        for (scope, raw) in rows {
            let Some(old) = serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.as_str().map(str::to_string)) else { continue };
            let Some(new) = migrated_mode(&old) else { continue };
            let _ = self.store.setting_write(PERMISSION_MODE, &scope, Some(&json!(new)), "system:migration", &now_rfc3339(), None);
        }
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// Register the handler of a registry command. Panics if `id` is not in the registry:
    /// a feature outside the registry cannot be added (defter dışı özellik derlenmez).
    pub fn handler<F, Fut>(&mut self, id: &str, f: F) -> &mut Self
    where
        F: Fn(Ctx, Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, CmdError>> + Send + 'static,
    {
        assert!(
            self.registry.get(id).is_some(),
            "command {id} is not in the registry (registry/commands/*.toml); add its record first"
        );
        let h: Handler = Arc::new(move |c: Ctx, p: Value| -> HandlerFuture { Box::pin(f(c, p)) });
        let prev = self.handlers.insert(id.to_string(), h);
        assert!(prev.is_none(), "command {id} has two handlers");
        self
    }

    /// Same as [`handler`](Self::handler) for a synchronous function.
    pub fn sync_handler<F>(&mut self, id: &str, f: F) -> &mut Self
    where
        F: Fn(&Ctx, Value) -> Result<Value, CmdError> + Send + Sync + 'static,
    {
        let f = Arc::new(f);
        // Synchronous handlers may block (terminal close waits for threads, SQLite, git):
        // they run on the blocking pool so the async workers stay free.
        self.handler(id, move |ctx, p| {
            let f = f.clone();
            async move {
                tokio::task::spawn_blocking(move || f(&ctx, p))
                    .await
                    .unwrap_or_else(|e| Err(CmdError::internal(format!("handler failed: {e}"))))
            }
        })
    }

    /// Keep only `available` values of an enum setting (e.g. the shells found on this
    /// computer). The default stays even when missing from `available`.
    pub fn restrict_setting_choices(&mut self, key: &str, available: &[String]) -> &mut Self {
        if let Some(spec) = self.settings_schema.settings.get_mut(key) {
            let default = spec.default.as_str().map(str::to_string);
            spec.allowed.retain(|a| available.contains(&a.value) || Some(&a.value) == default.as_ref());
        }
        self
    }

    /// Keep only `available` values in the `enum` of a command param.
    pub fn restrict_param_choices(&mut self, command: &str, param: &str, available: &[String]) -> &mut Self {
        if let Some(spec) = self.registry.commands.get_mut(command) {
            if let Some(list) = spec.params.pointer_mut(&format!("/properties/{param}/enum")).and_then(Value::as_array_mut) {
                list.retain(|v| v.as_str().map(|s| available.iter().any(|a| a == s)).unwrap_or(false));
            }
        }
        self
    }

    /// A check that runs before `key` is written by any path (settings.set, reset, undo, feature
    /// and preset commands).
    pub fn setting_guard<F>(&mut self, key: &str, f: F) -> &mut Self
    where
        F: Fn(&Core, &Value) -> Result<(), CmdError> + Send + Sync + 'static,
    {
        self.setting_guards.insert(key.to_string(), Arc::new(f));
        self
    }

    /// Registry ids that have no handler yet.
    pub fn missing_handlers(&self) -> Vec<String> {
        self.registry.ids().filter(|id| !self.handlers.contains_key(*id)).cloned().collect()
    }

    pub fn build(self) -> Arc<Core> {
        let (events_tx, _) = broadcast::channel(1024);
        Arc::new(Core {
            home: self.home,
            registry: self.registry,
            settings_schema: self.settings_schema,
            texts: self.texts,
            store: self.store,
            handlers: self.handlers,
            features: self.features,
            critical: critical::CriticalList::load().expect("registry/critical.toml loads"),
            setting_guards: self.setting_guards,
            events_tx,
            approvals: Mutex::new(HashMap::new()),
            runtime: Mutex::new(RuntimeInfo { pid: std::process::id(), port: 0, started_at: now_rfc3339() }),
            info_extra: std::sync::OnceLock::new(),
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Core
// ---------------------------------------------------------------------------------------------

type InfoExtra = Box<dyn Fn() -> Value + Send + Sync>;

pub struct Core {
    pub home: PathBuf,
    pub registry: Registry,
    pub settings_schema: SettingsSchema,
    pub texts: Texts,
    pub store: Store,
    handlers: HashMap<String, Handler>,
    pub features: Features,
    /// The critical work list (INT-007, registry/critical.toml).
    pub critical: critical::CriticalList,
    setting_guards: HashMap<String, SettingGuard>,
    events_tx: broadcast::Sender<Event>,
    approvals: Mutex<HashMap<String, PendingApproval>>,
    runtime: Mutex<RuntimeInfo>,
    /// Çekirdek programının `app.info` cevabına eklediği kurulum bilgisi (bir kez verilir).
    info_extra: std::sync::OnceLock<InfoExtra>,
}

impl Core {
    pub fn set_info_extra(&self, f: impl Fn() -> Value + Send + Sync + 'static) {
        let _ = self.info_extra.set(Box::new(f));
    }

    pub fn set_port(&self, port: u16) {
        self.runtime.lock().unwrap_or_else(|e| e.into_inner()).port = port;
    }

    pub fn runtime(&self) -> RuntimeInfo {
        self.runtime.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events_tx.subscribe()
    }

    /// Broadcast an event to subscribers and store it in the event log.
    pub fn emit(&self, kind: &str, data: Value) {
        let at = now_rfc3339();
        if kind != "command.invoked" {
            let _ = self.store.event_insert(&at, kind, None, None, None, &data);
        }
        let _ = self.events_tx.send(Event { kind: kind.to_string(), at, data });
    }

    /// Send an event to the open streams without writing it to the event log: for a pure
    /// "look again" signal such as `tree.changed` (INT-004), whose causes are logged already.
    pub fn signal(&self, kind: &str, data: Value) {
        let _ = self.events_tx.send(Event { kind: kind.to_string(), at: now_rfc3339(), data });
    }

    /// Current value of a setting (scope value, else global value, else default).
    /// A stored value that the schema no longer allows (e.g. a shell that is not on this
    /// computer) is skipped, so the next level or the default applies.
    pub fn setting(&self, key: &str, scope_id: Option<&str>) -> Value {
        let spec = self.settings_schema.get(key);
        let valid = |v: &Value| spec.map(|s| s.check_value(v).is_ok()).unwrap_or(true);
        if let Some(sid) = scope_id.filter(|s| !s.is_empty()) {
            if let Ok(Some(v)) = self.store.setting_value(key, sid) {
                if valid(&v) {
                    return v;
                }
            }
        }
        if let Ok(Some(v)) = self.store.setting_value(key, "") {
            if valid(&v) {
                return v;
            }
        }
        spec.map(|s| s.default.clone()).unwrap_or(Value::Null)
    }

    /// Approvals that wait for the user now.
    pub fn pending_approvals(&self) -> Vec<Value> {
        self.approvals_list()
    }

    pub fn lang(&self) -> Lang {
        self.setting("ui.language", None).as_str().and_then(Lang::parse).unwrap_or(Lang::Tr)
    }

    /// Language from an optional `lang` param, else the `ui.language` setting.
    pub fn lang_param(&self, params: &Value) -> Lang {
        params.get("lang").and_then(Value::as_str).and_then(Lang::parse).unwrap_or_else(|| self.lang())
    }

    pub fn text(&self, key: &str) -> String {
        self.texts.get(key, self.lang()).to_string()
    }

    /// The single entry point. Validates the actor, the params and the permission, runs the
    /// handler and records the call in the event log.
    pub async fn invoke(self: &Arc<Self>, id: &str, params: Value, actor: &Actor, door: Door) -> Result<Value, CmdError> {
        let params = if params.is_null() { json!({}) } else { params };
        let result = self.invoke_inner(id, &params, actor, door).await;
        let ok = result.is_ok();
        let mut data = json!({ "params": log_params(id, &params) });
        // Adım 4, madde 5: a remote call is logged with the device's name.
        if let Some(name) = actor.device_name() {
            data["device_name"] = json!(name);
        }
        if let Err(e) = &result {
            data["error"] = json!(e);
        }
        let at = now_rfc3339();
        let _ = self.store.event_insert(&at, "command.invoked", Some(actor.as_str()), Some(id), Some(ok), &data);
        let _ = self.events_tx.send(Event {
            kind: "command.invoked".into(),
            at,
            data: json!({ "id": id, "actor": actor.as_str(), "ok": ok }),
        });
        result
    }

    async fn invoke_inner(self: &Arc<Self>, id: &str, params: &Value, actor: &Actor, door: Door) -> Result<Value, CmdError> {
        let spec = match self.registry.get(id) {
            Some(s) => s,
            None => {
                let hints: Vec<Value> = search::search(&self.registry, &self.settings_schema, id, Lang::En, "command", 3)
                    .into_iter()
                    .map(|r| r["id"].clone())
                    .collect();
                return Err(CmdError::new(
                    "unknown_command",
                    format!("{id} is not in the registry; similar: {}", Value::Array(hints)),
                ));
            }
        };
        if spec.transport == Transport::Ws && door == Door::Http {
            return Err(CmdError::bad_params(format!("{id} works only over the WebSocket connection")));
        }
        // Adım 4, karar 6: a device paired with a narrow scope calls only what its scope
        // covers; the check is here in the core, not in the interface. The caller checks run
        // before the params check (adım 5a gözlem 3): a closed command answers `denied` (or
        // `scope_denied`, `feature_off`) whatever the params are.
        check_remote_scope(spec, actor)?;
        check_advisor(spec, actor)?;
        // INT-006: a command of a feature that is off does nothing and says how to turn it on.
        // The core's own calls (system:core) pass: they stop the work of a feature that was
        // just turned off by a settings write (the settings watcher in orkestra-daemon).
        if actor.as_str() != SYSTEM_ACTOR {
            self.check_feature(spec)?;
        }
        schema::validate(&spec.params, params).map_err(CmdError::bad_params)?;
        self.check_permission(spec, params, actor).await?;
        let handler = self
            .handlers
            .get(id)
            .cloned()
            .ok_or_else(|| CmdError::internal(format!("{id} has no handler in this build")))?;
        handler(Ctx { core: self.clone(), actor: actor.clone(), door }, params.clone()).await
    }

    /// The access check of [`invoke`](Self::invoke) without running the command: params,
    /// remote scope and permission. Used by the registry test that compares a full-rights
    /// device with the user over the whole registry (adım 4, karar 5). For an agent it may wait
    /// for an approval like a real call.
    pub async fn check_access(&self, id: &str, params: &Value, actor: &Actor) -> Result<(), CmdError> {
        let spec = self.registry.get(id).ok_or_else(|| CmdError::new("unknown_command", format!("{id} is not in the registry")))?;
        check_remote_scope(spec, actor)?;
        check_advisor(spec, actor)?;
        self.check_feature(spec)?;
        schema::validate(&spec.params, params).map_err(CmdError::bad_params)?;
        self.check_permission(spec, params, actor).await
    }

    /// The `permissions.mode` value a settings command would write, or None when the command
    /// does not touch `permissions.mode`.
    fn mode_target(&self, spec: &CommandSpec, params: &Value) -> Option<Value> {
        let key_of = |p: &Value| p.get("key").and_then(Value::as_str).map(str::to_string);
        match spec.id.as_str() {
            "settings.set" if key_of(params).as_deref() == Some(PERMISSION_MODE) => {
                Some(params.get("value").cloned().unwrap_or(Value::Null))
            }
            "control.level.set" => params.get("level").cloned(),
            // A built-in preset names its level; a preset of the user's own is read as the freest
            // (so an agent that applies it needs the user's approval).
            "preset.apply" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                match self.features.preset(name) {
                    Some(p) => p.settings.get(PERMISSION_MODE).cloned(),
                    None => Some(json!("tam")),
                }
            }
            "settings.reset" if key_of(params).as_deref() == Some(PERMISSION_MODE) => {
                self.settings_schema.get(PERMISSION_MODE).map(|s| s.default.clone())
            }
            "settings.undo" => {
                let change = match params.get("change_id").and_then(Value::as_i64) {
                    Some(id) => self.store.setting_change(id).ok().flatten(),
                    None => self.store.last_undoable_change().ok().flatten(),
                }?;
                if change.key != PERMISSION_MODE {
                    return None;
                }
                // Undo writes the old value; no old value means the default.
                Some(change.old.unwrap_or_else(|| {
                    self.settings_schema.get(PERMISSION_MODE).map(|s| s.default.clone()).unwrap_or(Value::Null)
                }))
            }
            _ => None,
        }
    }

    /// True when a settings command writes a `permissions.critical.*` key (category switch or
    /// the user's own rules).
    fn touches_critical_setting(&self, spec: &CommandSpec, params: &Value) -> bool {
        let is_critical = |k: &str| k.starts_with("permissions.critical.");
        match spec.id.as_str() {
            "settings.set" | "settings.reset" => params.get("key").and_then(Value::as_str).is_some_and(is_critical),
            "settings.undo" => {
                let change = match params.get("change_id").and_then(Value::as_i64) {
                    Some(id) => self.store.setting_change(id).ok().flatten(),
                    None => self.store.last_undoable_change().ok().flatten(),
                };
                change.is_some_and(|c| is_critical(&c.key))
            }
            _ => false,
        }
    }

    /// The level in force in the scope a control-level write names (None when the call names no
    /// scope: the caller's own level is used).
    fn mode_scope_current(&self, spec: &CommandSpec, params: &Value) -> Option<String> {
        match spec.id.as_str() {
            "control.level.set" => {
                let project = params.get("project_id").and_then(Value::as_str);
                let terminal = params.get("terminal_id").and_then(Value::as_u64).map(|t| t as u32);
                Some(match params.get("scope").and_then(Value::as_str).unwrap_or("global") {
                    "project" => self.control_level_with_source(project, None).0,
                    "session" => self.control_level(None, terminal),
                    _ => self.setting(PERMISSION_MODE, None).as_str().unwrap_or("program").to_string(),
                })
            }
            "settings.set" | "settings.reset" => {
                let sid = params.get("scope_id").and_then(Value::as_str).filter(|s| !s.is_empty());
                Some(self.control_level_with_source(sid, None).0)
            }
            _ => None,
        }
    }

    /// True when feature `name` is on (its switch setting is true). An unknown name is off.
    pub fn feature_on(&self, name: &str) -> bool {
        self.features.get(name).is_some_and(|f| self.setting(&f.switch, None).as_bool() == Some(true))
    }

    /// `feature_off` when `spec` belongs to a feature that is off (INT-006, MIMARI §14.1).
    pub fn check_feature(&self, spec: &CommandSpec) -> Result<(), CmdError> {
        let Some(f) = self.features.feature_of(&spec.id) else { return Ok(()) };
        if self.setting(&f.switch, None).as_bool() == Some(true) {
            return Ok(());
        }
        let enable = features::enable_command(&f.name);
        let msg = self
            .text("feature.off")
            .replace("{id}", &spec.id)
            .replace("{title}", f.title.get(self.lang()))
            .replace("{name}", &f.name)
            .replace("{enable}", &enable);
        Err(CmdError { code: "feature_off".into(), message: msg, enable: Some(enable) })
    }

    /// Runs the guard of `key` (if any) for the value the setting will have.
    pub fn guard_setting(&self, key: &str, value: &Value) -> Result<(), CmdError> {
        match self.setting_guards.get(key) {
            Some(g) => g(self, value),
            None => Ok(()),
        }
    }

    /// Writes a setting (None = back to default, the stored record is removed), records the
    /// change with `actor` and sends `settings.changed`: the path of settings.set, reset and
    /// undo, also used by the feature and preset commands.
    pub fn write_setting_as(&self, key: &str, scope_id: &str, new: Option<&Value>, actor: &str, undo_of: Option<i64>) -> Result<Value, CmdError> {
        let spec = self.settings_schema.get(key).ok_or_else(|| CmdError::not_found(format!("setting {key} is not in the schema")))?;
        let after = new.cloned().unwrap_or_else(|| spec.default.clone());
        self.guard_setting(key, &after)?;
        let (old, change_id) = self.store.setting_write(key, scope_id, new, actor, &now_rfc3339(), undo_of)?;
        let effective = self.setting(key, Some(scope_id));
        let ev = json!({
            "key": key, "scope_id": scope_id, "old": old, "new": new, "value": effective,
            "actor": actor, "change_id": change_id,
        });
        self.emit("settings.changed", ev);
        Ok(json!({"key": key, "scope_id": scope_id, "old": old, "new": new, "value": effective, "change_id": change_id}))
    }

    /// The rules of `permission.restricted_folders` (adım 5a, MIMARI §13.7); empty by default
    /// and empty while the restricted_folders feature is off (INT-006).
    pub fn restricted_rules(&self) -> Vec<String> {
        if !self.feature_on("restricted_folders") {
            return Vec::new();
        }
        settings::parse_folder_list(self.setting(RESTRICTED_FOLDERS, None).as_str().unwrap_or("")).unwrap_or_default()
    }

    /// The restricted folder rules that the path params of a call touch (params whose schema
    /// says `format = "path"`, array items included). A relative path is read against the
    /// call's own `cwd` (or `path`) param when that is absolute, else against the core's folder.
    pub fn restricted_hits_of_call(&self, spec: &CommandSpec, params: &Value) -> Vec<String> {
        let rules = self.restricted_rules();
        if rules.is_empty() {
            return Vec::new();
        }
        let mut paths = Vec::new();
        path_params(&spec.params, params, &mut paths);
        if paths.is_empty() {
            return Vec::new();
        }
        let base = ["cwd", "path"]
            .iter()
            .filter_map(|k| params.get(*k).and_then(Value::as_str))
            .map(PathBuf::from)
            .find(|p| p.is_absolute())
            .or_else(|| std::env::current_dir().ok());
        restricted_hits(&rules, &paths, base.as_deref())
    }

    /// The project of a terminal (None when it has none or is gone).
    pub fn terminal_project(&self, terminal_id: u32) -> Option<String> {
        self.store
            .with_conn(|c| {
                use rusqlite::OptionalExtension;
                c.query_row("SELECT project_id FROM terminals WHERE terminal_id = ?1", [terminal_id], |r| r.get::<_, Option<String>>(0)).optional()
            })
            .ok()
            .flatten()
            .flatten()
    }

    /// The control level in force (INT-007): the session value of the terminal, else the value of
    /// its project, else the global value, else the default. Read on every call, so a change takes
    /// effect at once. Also returns where the value came from.
    pub fn control_level_with_source(&self, project_id: Option<&str>, terminal_id: Option<u32>) -> (String, &'static str) {
        let valid = |v: &Value| self.settings_schema.get(PERMISSION_MODE).map(|s| s.check_value(v).is_ok()).unwrap_or(true);
        if let Some(t) = terminal_id {
            if let Ok(Some(v)) = self.store.setting_value(PERMISSION_MODE, &session_scope(t)) {
                if let (true, Some(s)) = (valid(&v), v.as_str()) {
                    return (s.to_string(), "session");
                }
            }
        }
        let project = project_id.map(str::to_string).or_else(|| terminal_id.and_then(|t| self.terminal_project(t)));
        if let Some(p) = project.filter(|p| !p.is_empty()) {
            if let Ok(Some(v)) = self.store.setting_value(PERMISSION_MODE, &p) {
                if let (true, Some(s)) = (valid(&v), v.as_str()) {
                    return (s.to_string(), "project");
                }
            }
        }
        let v = self.setting(PERMISSION_MODE, None);
        let is_default = self.store.setting_value(PERMISSION_MODE, "").ok().flatten().is_none();
        (v.as_str().unwrap_or("program").to_string(), if is_default { "default" } else { "global" })
    }

    pub fn control_level(&self, project_id: Option<&str>, terminal_id: Option<u32>) -> String {
        self.control_level_with_source(project_id, terminal_id).0
    }

    /// Categories of the critical list the user turned off.
    pub fn critical_disabled(&self) -> Vec<String> {
        self.critical.category_ids().into_iter().filter(|c| self.setting(&format!("permissions.critical.{c}"), None).as_bool() == Some(false)).collect()
    }

    /// The user's own critical rules (`permissions.critical.extra`).
    pub fn critical_user_rules(&self) -> Vec<critical::UserRule> {
        critical::parse_user_rules(self.setting("permissions.critical.extra", None).as_str().unwrap_or("")).unwrap_or_default()
    }

    /// Does a tool call fall on the critical list? `kind` = shell (`text` is the command), file
    /// (the path), connector (the tool name) or any other kind the list knows.
    pub fn critical_check(&self, kind: &str, text: &str) -> Option<critical::CriticalHit> {
        self.critical.check_kind(kind, text, &self.critical_disabled(), &self.critical_user_rules())
    }

    /// The mark a card of a critical-list hit carries (`_critical`): rule and category with their titles in the interface language
    /// (INT-008 küçük kusur (a): the card shows the rule's own title, not only an id).
    pub fn critical_mark(&self, hit: &critical::CriticalHit) -> Value {
        let lang = self.lang();
        let cat_title = self.critical.categories.iter().find(|c| c.id == hit.category).map(|c| c.title.get(lang).to_string()).unwrap_or_else(|| hit.category.clone());
        json!({ "rule": hit.rule_id, "category": hit.category, "rule_title": hit.title.get(lang), "category_title": cat_title })
    }

    async fn check_permission(&self, spec: &CommandSpec, params: &Value, actor: &Actor) -> Result<(), CmdError> {
        // Adım 5a (MIMARI §13.7, karar 11): an agent's (or advisor's) call whose path params touch
        // a restricted folder waits for the user in every permission mode, before every other
        // rule; the answer is not remembered. The user's own call is not affected.
        // agent.tool.check asks itself (its handler reads `cwd` and answers deny, not an error).
        if actor.is_agent() && spec.id != TOOL_CHECK_COMMAND && !self.restricted_hits_of_call(spec, params).is_empty() {
            return self.await_approval(spec, params, actor).await;
        }
        // INT-008: a scheduled run goes with the level recorded in its job (RUN_SCOPE), not the level of today.
        let mode_owned = RUN_SCOPE.try_with(|r| r.level.clone()).unwrap_or_else(|_| self.control_level(None, actor.terminal()));
        let mode = mode_owned.as_str();
        // Han kararı 3: when the core could not find the caller's process, the declared user
        // identity is not trusted for what an agent needs approval for: a destructive command
        // (even with confirm) and loosening `permissions.mode`. Every other command passes
        // on the declaration.
        if actor.is_unverified() {
            let loosens = self.mode_target(spec, params).is_some_and(|t| t.as_str().map(mode_rank).unwrap_or(0) > mode_rank(mode));
            if spec.permission == Permission::Destructive || loosens {
                return self.await_approval(spec, params, actor).await;
            }
        }
        // An agent may not loosen its own permission mode without the user, in any mode
        // (even "tam"). Tightening needs no approval. Users change it directly.
        if actor.is_agent() {
            if let Some(target) = self.mode_target(spec, params) {
                // Loosening is measured against the value of the scope the call writes to (a
                // session at `tam` may not loosen another session's level without the user).
                let now = self.mode_scope_current(spec, params).map(|m| mode_rank(&m)).unwrap_or_else(|| mode_rank(mode));
                let to = target.as_str().map(mode_rank).unwrap_or(0);
                if to > now {
                    return self.await_approval(spec, params, actor).await;
                }
            }
        }
        // INT-007: the critical list is the guard of `kritik`; an agent that switches a category
        // off or adds a rule of its own would loosen its own guard, so it asks at every level.
        if actor.is_agent() && self.touches_critical_setting(spec, params) {
            return self.await_approval(spec, params, actor).await;
        }
        // Han kararı 5: a program's permission question (agent.permission.ask, called by
        // Orkestra's approval tool on the agent door) always waits for the user's answer, in
        // every permission mode and for every caller.
        if spec.id == PERMISSION_ASK_COMMAND {
            return self.await_approval(spec, params, actor).await;
        }
        // Han kararı (19.12.2026): an agent's own status line never waits for an approval,
        // in any permission mode. Every other write keeps the mode's rule below.
        // Han kararı 13 (adım 3): a quota and context report only writes the indicator in
        // memory; it never waits for an approval either.
        if spec.id == STATUS_COMMAND || spec.id == USAGE_REPORT_COMMAND || spec.id == CHILD_REPORT_COMMAND {
            return Ok(());
        }
        // Adım 5b: Orkestra's own agent calls local.start before every model request (the
        // engine starts on the first request). It writes no file and no setting; the chosen
        // model is the user's setting. It never waits for an approval; the agent's file and
        // shell work goes through local.tool.gate.
        if spec.id == LOCAL_START_COMMAND {
            return Ok(());
        }
        // Adım 5a: a member's, reviewer's or advisor's own report (opinion, rebuttal, finding,
        // note, turn end, tool check) only writes its own record; it never waits for an
        // approval (an approval card would also show a phase 1 opinion to the other members).
        if OWN_REPORT_COMMANDS.contains(&spec.id.as_str()) {
            return Ok(());
        }
        // AC-014: an agent never changes the shared kit (or restores it) without the user's
        // approval, in any permission mode (even "tam").
        if actor.is_agent() && spec.agent_always_asks {
            return self.await_approval(spec, params, actor).await;
        }
        // INT-008 (MIMARI §16.1 İzin): an agent's writing `pc.*` call at `kritik` and `program`
        // waits only when its action text falls on the `screen` rules of the critical list; at
        // `sorar` the rule below already asks, at `tam` nothing asks. A batch is checked action by
        // action and asks once. A category the user turned off does not ask (critical_check).
        if actor.is_agent() && spec.permission == Permission::Write && screen_family(&spec.id) && matches!(mode, "kritik" | "program") {
            if let Some(hit) = self.screen_hit(spec, params) {
                let mut card = params.clone();
                if let Some(o) = card.as_object_mut() {
                    o.insert("_critical".into(), self.critical_mark(&hit));
                }
                return self.await_approval(spec, &card, actor).await;
            }
        }
        // INT-008 (web özelliği, karar 7): `web.fetch` and `web.search` read; the only guard is the control
        // level: an agent's call asks at `sorar`, never at the other levels.
        if actor.is_agent() && mode == "sorar" && matches!(spec.id.as_str(), "web.fetch" | "web.search") {
            return self.await_approval(spec, params, actor).await;
        }
        let needs_approval = match (spec.permission, actor.is_agent()) {
            (Permission::Read, _) => false,
            (Permission::Destructive, false) => {
                if params.get("confirm").and_then(Value::as_bool) == Some(true) {
                    return Ok(());
                }
                return Err(CmdError::new("approval_required", self.text("approval.confirm_needed")));
            }
            (Permission::Destructive, true) => mode != "tam",
            (Permission::Write, false) => false,
            (Permission::Write, true) => match mode {
                "sorar" => true,
                _ => false,
            },
        };
        if !needs_approval {
            return Ok(());
        }
        self.await_approval(spec, params, actor).await
    }

    /// INT-008: the first critical `screen` rule that catches a `pc.*` call. The text of a call
    /// is `<command id> <short JSON of the params>`; for `pc.batch` every action of
    /// `params.actions` (field `cmd` or `action`, the `pc.` prefix added when missing) is its own text.
    fn screen_hit(&self, spec: &CommandSpec, params: &Value) -> Option<critical::CriticalHit> {
        let short = |v: &Value| serde_json::to_string(v).unwrap_or_default();
        if let Some(hit) = self.critical_check("screen", &format!("{} {}", spec.id, short(params))) {
            return Some(hit);
        }
        // A batch (`pc.batch`, `browser.batch`): every action is its own text, in the family of the batch.
        let family = spec.id.strip_suffix(".batch").filter(|f| *f == "pc" || *f == "browser")?;
        for action in params.get("actions").and_then(Value::as_array).into_iter().flatten() {
            let Some(obj) = action.as_object() else { continue };
            let Some(name) = obj.get("cmd").or_else(|| obj.get("action")).and_then(Value::as_str) else { continue };
            let id = if name.starts_with(&format!("{family}.")) { name.to_string() } else { format!("{family}.{name}") };
            let rest: serde_json::Map<String, Value> = obj.iter().filter(|(k, _)| k.as_str() != "cmd" && k.as_str() != "action").map(|(k, v)| (k.clone(), v.clone())).collect();
            if let Some(hit) = self.critical_check("screen", &format!("{id} {}", short(&Value::Object(rest)))) {
                return Some(hit);
            }
        }
        None
    }

    /// INT-008: would an unattended call of command `id` fall on the critical list: a destructive
    /// command, or a writing `pc.*` / `browser.*` call whose text falls on a `screen` rule. A scheduled
    /// run made by the user asks for such a call (the user's own live call never asks).
    pub fn is_critical_call(&self, id: &str, params: &Value) -> bool {
        let Some(spec) = self.registry.get(id) else { return false };
        spec.permission == Permission::Destructive
            || (spec.permission == Permission::Write && screen_family(id) && self.screen_hit(spec, params).is_some())
    }

    /// INT-008: deny a pending approval card without the user (a stop of the scheduled feature).
    pub fn cancel_approval(&self, approval_id: &str) -> bool {
        self.approval_respond(approval_id, false).is_ok()
    }

    /// Ask the user's approval for a call of command `id` from a handler (adım 5a: the
    /// restricted folder check of agent.tool.check). Same card, same wait and same answer as
    /// the permission check; nothing is remembered, so the next call asks again.
    pub async fn request_approval(&self, id: &str, params: &Value, actor: &Actor) -> Result<(), CmdError> {
        let spec = self.registry.get(id).ok_or_else(|| CmdError::internal(format!("{id} is not in the registry")))?;
        self.await_approval(spec, params, actor).await
    }

    async fn await_approval(&self, spec: &CommandSpec, params: &Value, actor: &Actor) -> Result<(), CmdError> {
        let approval_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let (tx, rx) = oneshot::channel();
        let info = json!({
            "approval_id": approval_id,
            "command_id": spec.id,
            "title": spec.title.get(self.lang()),
            "permission": spec.permission.as_str(),
            "actor": actor.as_str(),
            "identity": if actor.is_unverified() { "unverified" } else { "checked" },
            "params": log_params(&spec.id, params),
            "at": now_rfc3339(),
        });
        self.approvals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(approval_id.clone(), PendingApproval { info: info.clone(), tx });
        self.emit("approval.requested", info);
        // INT-008: a scheduled run waits as long as `schedule.approval_timeout_minutes` and ends
        // with its own code; its card ids are noted so a stop of the feature can cancel them.
        let scope = RUN_SCOPE.try_with(|r| r.clone()).ok();
        if let Some(r) = &scope {
            r.cards.lock().unwrap_or_else(|e| e.into_inner()).push(approval_id.clone());
        }
        let secs = match &scope {
            Some(r) => r.approval_secs,
            None => self.setting("permissions.approval_timeout_s", None).as_u64().unwrap_or(300),
        };
        let res = tokio::time::timeout(std::time::Duration::from_secs(secs), rx).await;
        self.approvals.lock().unwrap_or_else(|e| e.into_inner()).remove(&approval_id);
        match res {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err(CmdError::new("denied", self.text("approval.denied"))),
            other => {
                self.emit("approval.resolved", json!({"approval_id": approval_id, "approved": false, "reason": "timeout"}));
                if scope.is_some() && other.is_err() {
                    return Err(CmdError::new("approval_timeout", "approval wait ended / onay beklerken süre doldu"));
                }
                Err(CmdError::new("denied", self.text("approval.denied")))
            }
        }
    }

    fn approvals_list(&self) -> Vec<Value> {
        self.approvals.lock().unwrap_or_else(|e| e.into_inner()).values().map(|p| p.info.clone()).collect()
    }

    fn approval_respond(&self, approval_id: &str, approve: bool) -> Result<(), CmdError> {
        let p = self
            .approvals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(approval_id)
            .ok_or_else(|| CmdError::not_found(format!("approval {approval_id} is not pending")))?;
        let _ = p.tx.send(approve);
        self.emit("approval.resolved", json!({"approval_id": approval_id, "approved": approve}));
        Ok(())
    }

    /// Every setting value currently stored in the global scope.
    pub fn global_values(&self) -> BTreeMap<String, Value> {
        self.settings_schema.keys().into_iter().map(|k| (k.clone(), self.setting(&k, None))).collect()
    }
}

/// INT-008: the scope of a scheduled run. Inside `RUN_SCOPE.scope(..)` the permission check uses the
/// level recorded in the job, and an approval wait lasts `approval_secs`; card ids are noted in `cards`.
#[derive(Clone)]
pub struct RunScope {
    pub level: String,
    pub approval_secs: u64,
    pub cards: Arc<Mutex<Vec<String>>>,
}

tokio::task_local! {
    pub static RUN_SCOPE: RunScope;
}

pub const PERMISSION_MODE: &str = "permissions.mode";

/// The agent's own status report (`agent.status.set`): never waits for an approval.
pub const STATUS_COMMAND: &str = "agent.status.set";
/// Starts (or keeps) the chosen local model; asked by Orkestra's own agent (adım 5b).
pub const LOCAL_START_COMMAND: &str = "local.start";

/// A session's sub agent report (`agent.child.report`, INT-004): only marks the tree; never
/// waits for an approval.
pub const CHILD_REPORT_COMMAND: &str = "agent.child.report";

/// A program's permission question (`agent.permission.ask`): always waits for an approval.
pub const PERMISSION_ASK_COMMAND: &str = "agent.permission.ask";

/// Adım 5a: a session's own reports that never wait for an approval in any permission mode.
/// Each handler accepts the call only from the right session (member, reviewer, advisor or
/// the terminal itself), so the exemption gives no one else a write.
pub const OWN_REPORT_COMMANDS: &[&str] = &["debate.opinion", "debate.rebuttal", "review.finding", "advisor.note", "agent.turn.report", "agent.tool.check", "agent.notify.report", "task.set", "task.update", "task.clear"];

/// Setting of the restricted folders (adım 5a, MIMARI §13.7).
pub const RESTRICTED_FOLDERS: &str = "permission.restricted_folders";

/// A session's tool check (claude PreToolUse hook): it asks about restricted folders itself.
pub const TOOL_CHECK_COMMAND: &str = "agent.tool.check";

/// Command families whose writing calls are checked against the `screen` rules of the critical
/// list (INT-008: `pc.*`, `browser.*`; adım 6: `image.*`, `pdf.*`).
pub fn screen_family(id: &str) -> bool {
    ["pc.", "browser.", "image.", "pdf."].iter().any(|p| id.starts_with(p))
}

/// Collects the values of the params whose schema says `format = "path"` (a string, or each
/// string of an array), walking nested objects and array items.
pub fn path_params(schema: &Value, v: &Value, out: &mut Vec<String>) {
    let push = |x: &Value, out: &mut Vec<String>| {
        if let Some(s) = x.as_str().filter(|s| !s.trim().is_empty()) {
            out.push(s.to_string());
        }
    };
    if schema.get("format").and_then(Value::as_str) == Some("path") {
        match v.as_array() {
            Some(a) => a.iter().for_each(|x| push(x, out)),
            None => push(v, out),
        }
        return;
    }
    if let (Some(props), Some(obj)) = (schema.get("properties").and_then(Value::as_object), v.as_object()) {
        for (k, ps) in props {
            if let Some(x) = obj.get(k) {
                path_params(ps, x, out);
            }
        }
    }
    if let (Some(items), Some(arr)) = (schema.get("items"), v.as_array()) {
        for x in arr {
            path_params(items, x, out);
        }
    }
}

/// The comparable form of a path (adım 5a, MIMARI §13.7): made absolute (a relative path
/// against `base`), `.` and `..` removed, symbolic links and junctions resolved (a path that
/// does not exist yet: its nearest existing folder is resolved and the rest appended), the
/// `\\?\` prefix dropped, `/` as the only separator, no trailing separator, and on Windows
/// lower case (Windows paths ignore letter case).
pub fn path_key(p: &Path, base: Option<&Path>) -> String {
    let joined = match base {
        Some(b) if !p.is_absolute() && !p.has_root() => b.join(p),
        _ => p.to_path_buf(),
    };
    let abs = std::path::absolute(&joined).unwrap_or(joined);
    let mut cur = abs.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let full = loop {
        if let Ok(c) = std::fs::canonicalize(&cur) {
            let mut c = c;
            for n in rest.iter().rev() {
                c.push(n);
            }
            break c;
        }
        match (cur.file_name().map(|n| n.to_os_string()), cur.parent().map(Path::to_path_buf)) {
            (Some(n), Some(up)) => {
                rest.push(n);
                cur = up;
            }
            _ => break abs,
        }
    };
    let s = full.to_string_lossy().to_string();
    let s = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
    };
    let s = s.replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) { s.to_lowercase() } else { s }
}

/// True when `path_key` lies in the folder `rule_key` or is that folder: the match ends at a
/// folder boundary (`c:/a/foo` holds `c:/a/foo/x` but not `c:/a/foobar`).
pub fn key_inside(path_key: &str, rule_key: &str) -> bool {
    !rule_key.is_empty() && (path_key == rule_key || path_key.strip_prefix(rule_key).is_some_and(|rest| rest.starts_with('/')))
}

/// The rules (as written in the setting) that any of `paths` touches.
pub fn restricted_hits(rules: &[String], paths: &[String], base: Option<&Path>) -> Vec<String> {
    let keys: Vec<String> = paths.iter().map(|p| path_key(Path::new(p), base)).collect();
    rules
        .iter()
        .filter(|r| {
            let rk = path_key(Path::new(r.as_str()), None);
            keys.iter().any(|k| key_inside(k, &rk))
        })
        .cloned()
        .collect()
}

/// The quota and context report of a status line (`usage.report`): never waits for an
/// approval (Han kararı 13, adım 3).
pub const USAGE_REPORT_COMMAND: &str = "usage.report";

/// Commands that wait for the user's approval whenever an agent calls them, in every
/// permission mode, are marked in their registry record (`agent_always_asks = true`; adım 4,
/// karar 12c, formerly a constant here): the shared kit commands and `usage.limit_clear`.
/// A user call follows the command's own permission.
pub fn agent_always_asks(registry: &Registry) -> Vec<String> {
    registry.commands.values().filter(|c| c.agent_always_asks).map(|c| c.id.clone()).collect()
}

/// Adım 4, karar 6: a remote caller whose scope does not cover the command's `remote_scope`
/// is refused with the reason. A device with full rights (`tam`) passes every command.
pub fn check_remote_scope(spec: &CommandSpec, actor: &Actor) -> Result<(), CmdError> {
    let Some(scope) = actor.remote_scope() else { return Ok(()) };
    if scope.covers(spec.remote_scope) {
        return Ok(());
    }
    let msg = if scope == RemoteScope::None {
        format!("{} needs a paired device: pair this device first (device.pair.claim with the code shown on the computer)", spec.id)
    } else {
        format!(
            "{} needs remote scope {}; this device was paired with scope {}. A device cannot raise its own scope: pair it again from the computer or a device with full rights",
            spec.id,
            spec.remote_scope.as_str(),
            scope.as_str()
        )
    };
    Err(CmdError::new("scope_denied", msg))
}

/// Adım 5a, karar 9: an advisor session calls only the commands whose registry record says
/// `advisor_allowed = true`; every other command is refused with the reason (`denied`).
/// Name of the core's own actor ([`Actor::system`]).
pub const SYSTEM_ACTOR: &str = "system:core";

pub fn check_advisor(spec: &CommandSpec, actor: &Actor) -> Result<(), CmdError> {
    if !actor.is_advisor() || spec.advisor_allowed {
        return Ok(());
    }
    Err(CmdError::new(
        "denied",
        format!("{} is closed to an advisor session (registry field advisor_allowed = false): an advisor reads and writes notes (advisor.note); it cannot answer approvals or change settings", spec.id),
    ))
}

/// Order of the control levels from the strictest (0) to the freest (3). `program` leaves the
/// program's own asking as it is and Orkestra commands ask only for a destructive command, which
/// is the first step above `sorar`. Unknown values count as the strictest, so an unknown target
/// never looks like a loosening.
pub fn mode_rank(mode: &str) -> u8 {
    match mode {
        "program" => 1,
        "kritik" => 2,
        "tam" => 3,
        _ => 0,
    }
}

/// The control levels (`permissions.mode` values), strictest first.
pub const CONTROL_LEVELS: &[&str] = &["sorar", "program", "kritik", "tam"];

/// INT-007 migration: new value of an old `permissions.mode` value; None when the value is not
/// an old one.
pub fn migrated_mode(old: &str) -> Option<&'static str> {
    match old {
        "denetimli" | "duzenleme-serbest" => Some("sorar"),
        "otomatik" => Some("kritik"),
        _ => None,
    }
}

/// Session scope id of a terminal (`permissions.mode` per single session).
pub fn session_scope(terminal_id: u32) -> String {
    format!("t:{terminal_id}")
}

/// Commands whose content must not enter the event log (adım 5a, karar 6): a debate member's
/// opinion and rebuttal stay invisible to the other members in phase 1, and `events.list` is a
/// read command every agent may call. Only the listed id fields are logged.
pub const PRIVATE_PARAM_COMMANDS: &[(&str, &[&str])] = &[("debate.opinion", &["debate_id"]), ("debate.rebuttal", &["debate_id"]), ("room.post", &["room_id"])];

/// The params as the event log keeps them: private commands keep only their id fields,
/// every other command its params with long strings shortened.
pub fn log_params(id: &str, params: &Value) -> Value {
    if let Some((_, keep)) = PRIVATE_PARAM_COMMANDS.iter().find(|(c, _)| *c == id) {
        let mut out = serde_json::Map::new();
        for k in keep.iter() {
            if let Some(v) = params.get(*k) {
                out.insert(k.to_string(), v.clone());
            }
        }
        out.insert("content".into(), json!("private (adım 5a, karar 6)"));
        return Value::Object(out);
    }
    if let Some(mut masked) = browser_masked(id, params) {
        // The card keeps the critical-list mark of the call (rule and category), never a value.
        for k in ["_critical", "_page"] {
            if let (Some(v), Some(o)) = (params.get(k), masked.as_object_mut()) {
                o.insert(k.into(), v.clone());
            }
        }
        return masked;
    }
    redact(params)
}

/// Browser commands that carry cookie or storage values or raw CDP parameters: the log, the event
/// record and the approval card get names and counts only, never a value (tarayıcı kararı 5).
fn browser_masked(id: &str, params: &Value) -> Option<Value> {
    let s = |k: &str| params.get(k).and_then(Value::as_str).map(|v| v.chars().take(80).collect::<String>());
    match id {
        "browser.cookies.set" => Some(json!({ "name": s("name"), "domain": s("domain"), "url": s("url"), "value": "(not logged)" })),
        "browser.storage.set" => {
            let keys: Vec<&String> = params.get("items").and_then(Value::as_object).map(|m| m.keys().collect()).unwrap_or_default();
            let remove = params.get("remove").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
            Some(json!({ "kind": s("kind"), "keys": keys, "count": keys.len(), "remove": remove, "clear": params.get("clear").cloned().unwrap_or(json!(false)), "values": "(not logged)" }))
        }
        "browser.cdp" => Some(json!({ "method": s("method"), "params": "(not logged)" })),
        // A batch: the actions of those three commands are masked one by one.
        "browser.batch" => {
            let mut out = redact(params);
            if let Some(list) = out.get_mut("actions").and_then(Value::as_array_mut) {
                for a in list.iter_mut() {
                    let name = a.get("cmd").or_else(|| a.get("action")).and_then(Value::as_str).unwrap_or("").to_string();
                    let full = if name.starts_with("browser.") { name } else { format!("browser.{name}") };
                    if matches!(full.as_str(), "browser.cookies.set" | "browser.storage.set" | "browser.cdp") {
                        let inner = a.get("params").cloned().unwrap_or_else(|| a.clone());
                        if let Some(m) = browser_masked(&full, &inner) {
                            *a = json!({ "cmd": full, "params": m });
                        }
                    }
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// Shorten long string params (terminal input, file contents) before they enter the log.
fn redact(v: &Value) -> Value {
    match v {
        Value::String(s) if s.chars().count() > 200 => {
            Value::String(format!("{}… ({} chars)", s.chars().take(200).collect::<String>(), s.chars().count()))
        }
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), redact(v))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(redact).collect()),
        other => other.clone(),
    }
}

// ---------------------------------------------------------------------------------------------
// Built-in commands (registry, guide, settings, events, approvals, app)
// ---------------------------------------------------------------------------------------------

mod builtin {
    use super::*;

    fn str_param<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
        p.get(k).and_then(Value::as_str)
    }

    fn scope_id_for(spec: &SettingSpec, p: &Value) -> Result<String, CmdError> {
        let sid = str_param(p, "scope_id").unwrap_or("").to_string();
        if spec.scope == Scope::Global && !sid.is_empty() {
            return Err(CmdError::bad_params(format!("{} is a global setting; do not pass scope_id", spec.key)));
        }
        Ok(sid)
    }

    fn setting_spec<'a>(core: &'a Core, key: &str) -> Result<&'a SettingSpec, CmdError> {
        core.settings_schema.get(key).ok_or_else(|| {
            let hints: Vec<Value> = search::search(&core.registry, &core.settings_schema, key, Lang::En, "setting", 3)
                .into_iter()
                .map(|r| r["id"].clone())
                .collect();
            CmdError::not_found(format!("setting {key} is not in the schema; similar: {}", Value::Array(hints)))
        })
    }

    fn write_setting(ctx: &Ctx, spec: &SettingSpec, scope_id: &str, new: Option<&Value>, undo_of: Option<i64>) -> Result<Value, CmdError> {
        ctx.core.write_setting_as(&spec.key, scope_id, new, ctx.actor.as_str(), undo_of)
    }

    pub fn register(b: &mut CoreBuilder) {
        b.sync_handler("app.info", |ctx, _p| {
            let rt = ctx.core.runtime();
            Ok(json!({
                "name": "Orkestra",
                "version": VERSION,
                "pid": rt.pid,
                "port": rt.port,
                "started_at": rt.started_at,
                "home": ctx.core.home.display().to_string(),
                "language": ctx.core.lang().code(),
                "commands": ctx.core.registry.commands.len(),
                "settings": ctx.core.settings_schema.settings.len(),
            }))
            // Kurulum bilgisi (çalışır dosyaların sürümleri) çekirdek programından gelir.
            .map(|mut info: Value| {
                if let (Some(extra), Some(obj)) = (ctx.core.info_extra.get(), info.as_object_mut()) {
                    if let Value::Object(more) = extra() {
                        obj.extend(more);
                    }
                }
                info
            })
        });

        b.sync_handler("command.search", |ctx, p| {
            let core = &ctx.core;
            let q = str_param(&p, "query").unwrap_or("");
            let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
            let kind = str_param(&p, "kind").unwrap_or("all");
            let results = search::search(&core.registry, &core.settings_schema, q, core.lang_param(&p), kind, limit);
            Ok(json!({ "query": q, "results": results }))
        });

        b.sync_handler("command.describe", |ctx, p| {
            let core = &ctx.core;
            let id = str_param(&p, "id").unwrap_or("");
            let lang = core.lang_param(&p);
            if let Some(c) = core.registry.get(id) {
                return Ok(c.describe(lang));
            }
            if let Some(s) = core.settings_schema.get(id) {
                let mut d = s.describe(lang, Some(&core.setting(id, str_param(&p, "scope_id"))));
                d["change_with"] = json!("settings.set");
                d["undo_with"] = json!("settings.undo");
                return Ok(d);
            }
            let hints: Vec<Value> = search::search(&core.registry, &core.settings_schema, id, lang, "all", 5)
                .into_iter()
                .map(|r| r["id"].clone())
                .collect();
            Err(CmdError::not_found(format!("{id} is neither a command nor a setting; similar: {}", Value::Array(hints))))
        });

        b.sync_handler("guide.render", |ctx, p| {
            let core = &ctx.core;
            let values = core.global_values();
            let input = guide::GuideInput {
                registry: &core.registry,
                settings: &core.settings_schema,
                texts: &core.texts,
                values: &values,
                version: VERSION,
                lang: core.lang_param(&p),
            };
            let md = guide::render(&input, str_param(&p, "topic")).map_err(CmdError::not_found)?;
            Ok(json!({ "markdown": md, "topics": guide::topics(&core.registry) }))
        });

        b.sync_handler("settings.list", |ctx, p| {
            let core = &ctx.core;
            let prefix = str_param(&p, "prefix").unwrap_or("");
            let sid = str_param(&p, "scope_id");
            let lang = core.lang_param(&p);
            let list: Vec<Value> = core
                .settings_schema
                .settings
                .values()
                .filter(|s| s.key.starts_with(prefix))
                .map(|s| s.describe(lang, Some(&core.setting(&s.key, sid))))
                .collect();
            Ok(json!({ "settings": list }))
        });

        b.sync_handler("settings.get", |ctx, p| {
            let core = &ctx.core;
            let key = str_param(&p, "key").unwrap_or("");
            let spec = setting_spec(core, key)?;
            let sid = str_param(&p, "scope_id");
            let value = core.setting(key, sid);
            Ok(json!({ "key": key, "value": value, "default": spec.default, "is_default": value == spec.default }))
        });

        b.sync_handler("settings.set", |ctx, p| {
            let key = str_param(&p, "key").unwrap_or("");
            let spec = setting_spec(&ctx.core, key)?;
            let value = p.get("value").cloned().unwrap_or(Value::Null);
            spec.check_value(&value).map_err(|e| CmdError::bad_params(format!("{key}: {e}")))?;
            let sid = scope_id_for(spec, &p)?;
            write_setting(ctx, spec, &sid, Some(&value), None)
        });

        b.sync_handler("settings.reset", |ctx, p| {
            let key = str_param(&p, "key").unwrap_or("");
            let spec = setting_spec(&ctx.core, key)?;
            let sid = scope_id_for(spec, &p)?;
            write_setting(ctx, spec, &sid, None, None)
        });

        b.sync_handler("settings.history", |ctx, p| {
            let limit = p.get("limit").and_then(Value::as_i64).unwrap_or(20);
            let changes = ctx.core.store.setting_history(str_param(&p, "key"), limit)?;
            Ok(json!({ "changes": with_local_times(&changes) }))
        });

        b.sync_handler("settings.undo", |ctx, p| {
            let core = &ctx.core;
            let change = match p.get("change_id").and_then(Value::as_i64) {
                Some(id) => core.store.setting_change(id)?.ok_or_else(|| CmdError::not_found(format!("change {id} not found")))?,
                None => core.store.last_undoable_change()?.ok_or_else(|| CmdError::not_found("there is no change to undo"))?,
            };
            if change.undone {
                return Err(CmdError::conflict(format!("change {} is already undone", change.change_id)));
            }
            let spec = setting_spec(core, &change.key)?;
            let current = core.store.setting_value(&change.key, &change.scope_id)?;
            if current != change.new {
                return Err(CmdError::conflict(format!(
                    "{} changed again after change {}; undo the newer change first (settings.history)",
                    change.key, change.change_id
                )));
            }
            let mut r = write_setting(ctx, spec, &change.scope_id, change.old.as_ref(), Some(change.change_id))?;
            r["undid_change_id"] = json!(change.change_id);
            Ok(r)
        });

        b.sync_handler("events.list", |ctx, p| {
            let limit = p.get("limit").and_then(Value::as_i64).unwrap_or(50);
            let ev = ctx.core.store.events_list(str_param(&p, "kind"), str_param(&p, "command_id"), limit)?;
            Ok(json!({ "events": with_local_times(&ev) }))
        });

        // The WebSocket layer attaches the event stream after this succeeds.
        b.sync_handler("events.subscribe", |_ctx, _p| Ok(json!({ "subscribed": true })));

        b.sync_handler("approval.list", |ctx, _p| Ok(json!({ "approvals": ctx.core.approvals_list() })));

        b.sync_handler("approval.respond", |ctx, p| {
            // The user, or a paired device whose scope covers answering (onayla or tam).
            if !ctx.actor.is_person_with(RemoteScope::Onayla) {
                return Err(CmdError::new("denied", "only the user or the user's paired device can answer an approval"));
            }
            let id = str_param(&p, "approval_id").unwrap_or("");
            let approve = p.get("approve").and_then(Value::as_bool).unwrap_or(false);
            // Han kararı 3: a caller the core could not find may deny but not approve; else a
            // process outside every known tree could answer its own approval.
            if approve && ctx.actor.is_unverified() {
                return Err(CmdError::new(
                    "denied",
                    "the core could not find the calling process, so it cannot approve; approve from the Orkestra window or a terminal",
                ));
            }
            ctx.core.approval_respond(id, approve)?;
            Ok(json!({ "approval_id": id, "approved": approve }))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rfc3339_known_date() {
        // 2026-12-19T07:05:00Z = 1797663900 s
        assert_eq!(rfc3339(1_797_663_900_000), "2026-12-19T07:05:00.000Z");
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00.000Z");
    }

    /// Adım 5a (MIMARI §13.7): the restricted folder match ends at a folder boundary, ignores
    /// letter case and the separator, and resolves junctions, also for a file not written yet.
    #[test]
    fn restricted_folder_match_rules() {
        let root = std::env::temp_dir().join(format!("orkestra-kisit-{}", uuid::Uuid::new_v4().simple()));
        let foo = root.join("Foo");
        std::fs::create_dir_all(&foo).unwrap();
        std::fs::create_dir_all(root.join("foobar")).unwrap();
        let rule = vec![foo.display().to_string()];
        let hit = |p: &str| !restricted_hits(&rule, &[p.to_string()], None).is_empty();
        let r = root.display().to_string();
        // Expected before running: inside and the folder itself match; the neighbour does not.
        assert!(hit(&format!("{r}\\Foo\\yeni.txt")), "file not written yet inside the rule");
        assert!(hit(&format!("{r}\\Foo")), "the folder itself");
        assert!(hit(&format!("{r}\\Foo\\")), "trailing separator");
        assert!(!hit(&format!("{r}\\foobar\\x.txt")), "neighbour foobar is not inside foo");
        assert!(!hit(&format!("{r}\\foobar")), "neighbour foobar itself");
        assert!(!hit(&r), "the parent folder");
        // Separator and letter case (Windows).
        assert!(hit(&format!("{}/FOO/a/b.txt", r.replace('\\', "/"))));
        assert!(hit(&format!("{r}\\x\\..\\Foo\\a.txt")), "dot-dot is resolved");
        // A relative path is read against the base folder.
        assert!(!restricted_hits(&rule, &["Foo\\a.txt".into()], Some(&root)).is_empty());
        assert!(restricted_hits(&rule, &["foobar\\a.txt".into()], Some(&root)).is_empty());
        // A junction that points into the rule: resolved.
        #[cfg(windows)]
        {
            let link = root.join("baglanti");
            let st = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&foo).output().unwrap();
            assert!(st.status.success(), "mklink /J: {}", String::from_utf8_lossy(&st.stderr));
            assert!(hit(&format!("{}\\henuz-yok.txt", link.display())), "a new file under a junction into the rule");
            assert!(hit(&link.display().to_string()), "the junction itself");
            let _ = std::fs::remove_dir(&link);
        }
        // An empty rule list never matches.
        assert!(restricted_hits(&[], &[format!("{r}\\Foo")], None).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn path_params_walks_nested_and_array_items() {
        let schema = json!({"type": "object", "properties": {
            "cwd": {"type": "string", "format": "path"},
            "name": {"type": "string"},
            "files": {"type": "array", "items": {"type": "string", "format": "path"}},
            "list": {"type": "array", "format": "path"},
            "member": {"type": "object", "properties": {"dir": {"type": "string", "format": "path"}}}
        }});
        let mut out = Vec::new();
        path_params(&schema, &json!({"cwd": "C:/a", "name": "C:/not", "files": ["C:/b", "C:/c"], "list": ["C:/d"], "member": {"dir": "C:/e"}}), &mut out);
        out.sort();
        assert_eq!(out, vec!["C:/a", "C:/b", "C:/c", "C:/d", "C:/e"]);
    }

    #[test]
    fn local_time_formatting_and_parsing() {
        assert_eq!(rfc3339_offset(1_797_663_900_123, 180), "2026-12-19T10:05:00.123+03:00");
        assert_eq!(rfc3339_offset(1_797_663_900_000, -300), "2026-12-19T02:05:00.000-05:00");
        assert_eq!(rfc3339_offset(1_797_663_900_000, 330), "2026-12-19T12:35:00.000+05:30");
        assert_eq!(parse_rfc3339_utc("2026-12-19T07:05:00.123Z"), Some(1_797_663_900_123));
        assert_eq!(parse_rfc3339_utc(&rfc3339(1_234_567_890_987)), Some(1_234_567_890_987));
        assert_eq!(parse_rfc3339_utc("2026-12-19 07:05"), None);
        // The local offset is whole minutes within ±14 hours.
        let off = local_offset_minutes(1_797_663_900_000);
        assert!((-14 * 60..=14 * 60).contains(&off), "{off}");
        let local = local_time_of("2026-12-19T07:05:00.000Z").unwrap();
        assert_eq!(local, rfc3339_offset(1_797_663_900_000, off));
    }
}
