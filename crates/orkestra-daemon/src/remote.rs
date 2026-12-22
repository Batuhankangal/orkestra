//! Adım 4 (MIMARI §11): remote access, pairing and paired devices.
//!
//! - The core listens on 127.0.0.1 by default. Remote access adds a second listener on ONE
//!   chosen address (`remote.address`, `remote.port`); every interface (0.0.0.0, ::) is refused.
//! - A device proves itself with its device key: 256 random bits, shown once at pairing, kept
//!   in the core only as a SHA-256 digest, compared in constant time, carried in a header
//!   (`Authorization: Device <key>`, or the WebSocket subprotocol `orkestra.device.<key>`).
//! - On the remote listener the local token is never accepted; without a key only
//!   `device.pair.claim` may be called. On the local listener a device key is accepted too
//!   (the message connector pairs that way); a caller found in an agent terminal's process
//!   tree stays an agent whatever it carries.
//! - A paired device has full rights by default (product decision 19.12.2026); a narrower scope
//!   is data on the device and is applied in `Core::invoke` (`check_remote_scope`).
//! - The pairing code lives only in memory: one code at a time, valid 5 minutes, 5 wrong tries
//!   cancel it. Expiry is checked when the code is used; no timer runs.

use crate::commands::Daemon;
use orkestra_core::{Actor, CmdError, Core, CoreBuilder, RemoteScope};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};

pub const CODE_TTL_MS: u64 = 5 * 60 * 1000;
pub const CODE_TRIES: u32 = 5;
/// The subprotocol the server answers; the key travels in `orkestra.device.<key>`.
pub const WS_PROTOCOL: &str = "orkestra.v1";
pub const WS_KEY_PREFIX: &str = "orkestra.device.";
/// Event that carries a pairing code: only the user and full-rights devices receive it.
pub const PAIR_CODE_EVENT: &str = "device.pair.code";

struct Pairing {
    code: String,
    expires_ms: u64,
    tries_left: u32,
    scope: RemoteScope,
    created_by: String,
}

struct Listener {
    addr: SocketAddr,
    stop: tokio::sync::watch::Sender<bool>,
}

/// State of remote access, held by the daemon.
pub struct RemoteHub {
    /// Router state for the remote listener (set once the server starts).
    pub app: OnceLock<crate::server::AppState>,
    listener: Mutex<Option<Listener>>,
    error: Mutex<Option<String>>,
    pairing: Mutex<Option<Pairing>>,
    /// One reconcile at a time (a setting change and device.pair.start may both ask).
    busy: Mutex<()>,
    /// Revocations: every open connection of a device listens and closes.
    pub revoked: tokio::sync::broadcast::Sender<String>,
}

impl Default for RemoteHub {
    fn default() -> Self {
        RemoteHub {
            app: OnceLock::new(),
            listener: Mutex::new(None),
            error: Mutex::new(None),
            pairing: Mutex::new(None),
            busy: Mutex::new(()),
            revoked: tokio::sync::broadcast::channel(16).0,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 32 random bytes from the operating system as 64 hex characters.
pub fn new_key() -> Result<String, CmdError> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| CmdError::internal(format!("no random bytes from the system: {e}")))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

pub fn digest(key: &str) -> String {
    Sha256::digest(key.as_bytes()).iter().map(|x| format!("{x:02x}")).collect()
}

/// Constant-time equality of two strings of the same length.
pub fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A pairing code: 8 characters from an alphabet without look-alikes, shown as XXXX-XXXX.
fn new_code() -> Result<String, CmdError> {
    const ALPHA: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| CmdError::internal(format!("no random bytes from the system: {e}")))?;
    let s: String = b.iter().map(|x| ALPHA[(*x as usize) % ALPHA.len()] as char).collect();
    Ok(format!("{}-{}", &s[..4], &s[4..]))
}

fn norm_code(c: &str) -> String {
    c.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

/// A device id from its name: a short slug and 4 random hex characters.
fn device_id_for(name: &str) -> Result<String, CmdError> {
    let mut slug: String = name
        .chars()
        .map(|c| match c {
            'ı' | 'İ' => 'i',
            'ş' | 'Ş' => 's',
            'ğ' | 'Ğ' => 'g',
            'ü' | 'Ü' => 'u',
            'ö' | 'Ö' => 'o',
            'ç' | 'Ç' => 'c',
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            _ => '-',
        })
        .collect();
    slug = slug.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    slug.truncate(24);
    if slug.is_empty() {
        slug = "cihaz".into();
    }
    Ok(format!("{slug}-{}", &new_key()?[..4]))
}

/// The device a key belongs to (not revoked): (device_id, name, scope). Every stored digest is
/// compared in constant time.
pub fn device_of_key(core: &Core, key: &str) -> Option<(String, String, RemoteScope)> {
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let want = digest(key);
    let rows: Vec<(String, String, String, String)> = core
        .store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT device_id, name, scope, key_hash FROM devices WHERE revoked_at IS NULL")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            rows.collect()
        })
        .unwrap_or_default();
    let mut found = None;
    for (id, name, scope, hash) in rows {
        if same(&hash, &want) && found.is_none() {
            found = Some((id, name, RemoteScope::parse(&scope).unwrap_or(RemoteScope::Gor)));
        }
    }
    if let Some((id, _, _)) = &found {
        let _ = core.store.with_conn(|c| c.execute("UPDATE devices SET last_seen_at = ?1 WHERE device_id = ?2", params![orkestra_core::now_rfc3339(), id]));
    }
    found
}

/// The device key in a request: `Authorization: Device <key>` or the WebSocket subprotocol.
pub fn key_from_headers(h: &axum::http::HeaderMap) -> Option<String> {
    if let Some(k) = h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Device ")) {
        return Some(k.trim().to_string());
    }
    h.get_all("sec-websocket-protocol")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .find_map(|p| p.strip_prefix(WS_KEY_PREFIX).map(str::to_string))
}

/// True when an event may go to a caller (adım 4, madde 6): a pairing code only to the user
/// and full-rights devices; every other event to every scope (gor covers every read command).
pub fn event_allowed(kind: &str, actor: &Actor) -> bool {
    match actor.remote_scope() {
        None => true,
        Some(scope) => kind != PAIR_CODE_EVENT || scope == RemoteScope::Tam,
    }
}

impl RemoteHub {
    /// Start, move or stop the remote listener to match the settings. Called at start, after
    /// a `remote.*` setting changed and by `device.pair.start`. Returns the listening address.
    pub fn reconcile(&self, core: &Core) -> Result<Option<SocketAddr>, String> {
        let _one = lock(&self.busy);
        let enabled = core.setting("remote.enabled", None).as_bool() == Some(true);
        let address = core.setting("remote.address", None).as_str().unwrap_or("").trim().to_string();
        let port = core.setting("remote.port", None).as_u64().unwrap_or(47318) as u16;
        let want: Option<SocketAddr> = if enabled && !address.is_empty() {
            match orkestra_core::settings::check_listen_address(&address).and_then(|_| address.parse::<IpAddr>().map_err(|e| e.to_string())) {
                Ok(ip) => Some(SocketAddr::new(ip, port)),
                Err(e) => {
                    self.stop();
                    *lock(&self.error) = Some(e.clone());
                    return Err(e);
                }
            }
        } else {
            None
        };
        if enabled && address.is_empty() {
            self.stop();
            let e = "remote.enabled is on but remote.address is empty; choose an address (remote.status candidates)".to_string();
            *lock(&self.error) = Some(e.clone());
            return Err(e);
        }
        {
            let cur = lock(&self.listener);
            if cur.as_ref().map(|l| l.addr) == want {
                return Ok(want);
            }
        }
        self.stop();
        let Some(addr) = want else {
            *lock(&self.error) = None;
            return Ok(None);
        };
        let Some(app) = self.app.get().cloned() else {
            return Err("the server is not started yet".into());
        };
        let std_listener = match std::net::TcpListener::bind(addr) {
            Ok(l) => l,
            Err(e) => {
                let msg = format!("cannot listen on {addr}: {e} (is it an address of this computer? remote.status lists them)");
                *lock(&self.error) = Some(msg.clone());
                core.emit("remote.changed", json!({ "listening": false, "address": addr.to_string(), "error": msg }));
                return Err(msg);
            }
        };
        let _ = std_listener.set_nonblocking(true);
        let handle = match tokio::runtime::Handle::try_current() {
            Ok(h) => h,
            Err(_) => return Err("no runtime".into()),
        };
        let listener = {
            let _g = handle.enter();
            match tokio::net::TcpListener::from_std(std_listener) {
                Ok(l) => l,
                Err(e) => return Err(format!("cannot listen on {addr}: {e}")),
            }
        };
        let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
        let mut remote_app = app.clone();
        remote_app.remote = true;
        let router = crate::server::router(remote_app);
        handle.spawn(async move {
            let _ = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
                .with_graceful_shutdown(async move {
                    let _ = stop_rx.wait_for(|v| *v).await;
                })
                .await;
        });
        *lock(&self.listener) = Some(Listener { addr, stop: stop_tx });
        *lock(&self.error) = None;
        core.emit("remote.changed", json!({ "listening": true, "address": addr.to_string() }));
        Ok(Some(addr))
    }

    pub fn stop(&self) {
        if let Some(l) = lock(&self.listener).take() {
            let _ = l.stop.send(true);
        }
    }

    /// Move the waiting code's expiry `ms` into the past (tests: a 5-minute wait is not run).
    #[doc(hidden)]
    pub fn age_pairing(&self, ms: u64) {
        if let Some(p) = lock(&self.pairing).as_mut() {
            p.expires_ms = p.expires_ms.saturating_sub(ms);
        }
    }

    pub fn listening(&self) -> Option<SocketAddr> {
        lock(&self.listener).as_ref().map(|l| l.addr)
    }
}

fn url_of(addr: Option<SocketAddr>) -> Value {
    match addr {
        Some(SocketAddr::V6(a)) => json!(format!("http://[{}]:{}/", a.ip(), a.port())),
        Some(a) => json!(format!("http://{}/", a)),
        None => Value::Null,
    }
}

fn device_row(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let created: String = r.get(3)?;
    Ok(json!({
        "device_id": r.get::<_, String>(0)?,
        "name": r.get::<_, String>(1)?,
        "scope": r.get::<_, String>(2)?,
        "created_at_local": orkestra_core::local_time_of(&created),
        "created_at": created,
        "created_by": r.get::<_, String>(4)?,
        "last_seen_at": r.get::<_, Option<String>>(5)?,
        "revoked_at": r.get::<_, Option<String>>(6)?,
    }))
}

fn devices(core: &Core, include_revoked: bool) -> Result<Vec<Value>, CmdError> {
    let sql = if include_revoked {
        "SELECT device_id, name, scope, created_at, created_by, last_seen_at, revoked_at FROM devices ORDER BY created_at"
    } else {
        "SELECT device_id, name, scope, created_at, created_by, last_seen_at, revoked_at FROM devices WHERE revoked_at IS NULL ORDER BY created_at"
    };
    Ok(core.store.with_conn(|c| {
        let mut st = c.prepare(sql)?;
        let rows = st.query_map([], device_row)?;
        rows.collect()
    })?)
}

/// This computer's network addresses (up, not loopback): candidates for `remote.address`.
pub fn candidates() -> Vec<Value> {
    crate::netaddr::local_addresses().into_iter().map(|(addr, name)| json!({ "address": addr.to_string(), "name": name })).collect()
}

fn pairing_json(p: &Option<Pairing>) -> Value {
    match p {
        Some(p) if p.expires_ms > orkestra_core::now_ms() && p.tries_left > 0 => {
            let at = orkestra_core::rfc3339(p.expires_ms);
            json!({ "active": true, "expires_at_local": orkestra_core::local_time_of(&at), "expires_at": at, "scope": p.scope.as_str() })
        }
        _ => Value::Null,
    }
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.sync_handler("remote.status", move |ctx, _p| {
        let core = &ctx.core;
        let hub = &dd.remote;
        let listening = hub.listening();
        let n = devices(core, false)?.len();
        Ok(json!({
            "enabled": core.setting("remote.enabled", None),
            "address": core.setting("remote.address", None),
            "port": core.setting("remote.port", None),
            "listening": listening.is_some(),
            "error": lock(&hub.error).clone(),
            "url": url_of(listening),
            "candidates": candidates(),
            "devices": n,
            "pairing": pairing_json(&lock(&hub.pairing)),
        }))
    });

    let dd = d.clone();
    b.sync_handler("device.pair.start", move |ctx, p| {
        let core = &ctx.core;
        let scope = p.get("scope").and_then(Value::as_str).and_then(RemoteScope::parse).unwrap_or(RemoteScope::Tam);
        // A device cannot hand out more than it has (also a full device: tam = everything).
        if let Some(own) = ctx.actor.remote_scope() {
            if !own.covers(scope) {
                return Err(CmdError::new("scope_denied", format!("this device has scope {} and cannot pair a device with scope {}", own.as_str(), scope.as_str())));
            }
        }
        let mut listen_error: Option<String> = None;
        if let Some(addr) = p.get("address").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            orkestra_core::settings::check_listen_address(addr).map_err(|e| CmdError::bad_params(format!("address: {e}")))?;
            // Karar 3: the first pairing opens remote access in the same step (logged as
            // setting changes of this caller).
            for (key, value) in [("remote.address", json!(addr)), ("remote.enabled", json!(true))] {
                if core.setting(key, None) != value {
                    let (old, change_id) = core.store.setting_write(key, "", Some(&value), ctx.actor.as_str(), &orkestra_core::now_rfc3339(), None)?;
                    core.emit("settings.changed", json!({ "key": key, "scope_id": "", "old": old, "new": value, "value": value, "actor": ctx.actor.as_str(), "change_id": change_id }));
                }
            }
            if let Err(e) = dd.remote.reconcile(core) {
                listen_error = Some(e);
            }
        }
        let code = new_code()?;
        let expires_ms = orkestra_core::now_ms() + CODE_TTL_MS;
        *lock(&dd.remote.pairing) = Some(Pairing { code: norm_code(&code), expires_ms, tries_left: CODE_TRIES, scope, created_by: ctx.actor.as_str().to_string() });
        let listening = dd.remote.listening();
        let at = orkestra_core::rfc3339(expires_ms);
        let out = json!({
            "code": code, "expires_at_local": orkestra_core::local_time_of(&at), "expires_at": at,
            "attempts_left": CODE_TRIES, "scope": scope.as_str(), "listening": listening.is_some(),
            "address": listening.map(|a| a.ip().to_string()), "port": listening.map(|a| a.port()),
            "url": url_of(listening), "error": listen_error,
        });
        // The code goes to the screen and, through the connector, to the registered chat.
        // Only the user and full-rights devices receive this event (event_allowed).
        core.emit(PAIR_CODE_EVENT, out.clone());
        Ok(out)
    });

    let dd = d.clone();
    b.sync_handler("device.pair.cancel", move |ctx, _p| {
        let had = lock(&dd.remote.pairing).take().is_some();
        if had {
            ctx.core.emit("device.pair.cancelled", json!({ "by": ctx.actor.as_str() }));
        }
        Ok(json!({ "cancelled": had }))
    });

    let dd = d.clone();
    b.sync_handler("device.pair.claim", move |ctx, p| {
        let core = &ctx.core;
        let given = norm_code(p.get("code").and_then(Value::as_str).unwrap_or(""));
        let name: String = p.get("name").and_then(Value::as_str).unwrap_or("").trim().chars().take(60).collect();
        if name.is_empty() {
            return Err(CmdError::bad_params("name is required (e.g. iPhone)"));
        }
        let (scope, created_by) = {
            let mut slot = lock(&dd.remote.pairing);
            let Some(pr) = slot.as_mut() else {
                return Err(CmdError::new("pair_refused", "there is no pairing code waiting; make a new one on the computer (device.pair.start)"));
            };
            if pr.expires_ms <= orkestra_core::now_ms() {
                *slot = None;
                return Err(CmdError::new("pair_refused", "the pairing code expired (5 minutes); make a new one"));
            }
            if given.len() != pr.code.len() || !same(&given, &pr.code) {
                pr.tries_left = pr.tries_left.saturating_sub(1);
                let left = pr.tries_left;
                if left == 0 {
                    *slot = None;
                    core.emit("device.pair.cancelled", json!({ "reason": "tries" }));
                    return Err(CmdError::new("pair_refused", "wrong code; 5 wrong tries cancelled the code; make a new one"));
                }
                return Err(CmdError::new("pair_refused", format!("wrong code; {left} tries left")));
            }
            let taken = slot.take().unwrap_or_else(|| unreachable!());
            (taken.scope, taken.created_by)
        };
        let key = new_key()?;
        let device_id = device_id_for(&name)?;
        let now = orkestra_core::now_rfc3339();
        core.store.with_conn(|c| {
            c.execute(
                "INSERT INTO devices(device_id, name, scope, key_hash, created_at, created_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![device_id, name, scope.as_str(), digest(&key), now, created_by],
            )
        })?;
        core.emit("device.paired", json!({ "device_id": device_id, "name": name, "scope": scope.as_str() }));
        Ok(json!({ "device_id": device_id, "name": name, "scope": scope.as_str(), "key": key }))
    });

    b.sync_handler("device.list", move |ctx, p| {
        let include = p.get("include_revoked").and_then(Value::as_bool).unwrap_or(false);
        Ok(json!({ "devices": devices(&ctx.core, include)?, "caller_device": ctx.actor.device() }))
    });

    b.sync_handler("device.rename", move |ctx, p| {
        let id = p.get("device_id").and_then(Value::as_str).unwrap_or("");
        let name: String = p.get("name").and_then(Value::as_str).unwrap_or("").trim().chars().take(60).collect();
        if name.is_empty() {
            return Err(CmdError::bad_params("name is empty"));
        }
        let old: Option<String> = ctx.core.store.with_conn(|c| c.query_row("SELECT name FROM devices WHERE device_id = ?1", params![id], |r| r.get(0)).optional())?;
        let old = old.ok_or_else(|| CmdError::not_found(format!("device {id} not found (device.list)")))?;
        ctx.core.store.with_conn(|c| c.execute("UPDATE devices SET name = ?1 WHERE device_id = ?2", params![name, id]))?;
        ctx.core.emit("device.renamed", json!({ "device_id": id, "name": name, "old_name": old }));
        Ok(json!({ "device_id": id, "name": name, "old_name": old }))
    });

    let dd = d.clone();
    b.sync_handler("device.revoke", move |ctx, p| {
        let id = p.get("device_id").and_then(Value::as_str).unwrap_or("").to_string();
        let row: Option<(String, Option<String>)> =
            ctx.core.store.with_conn(|c| c.query_row("SELECT name, revoked_at FROM devices WHERE device_id = ?1", params![id], |r| Ok((r.get(0)?, r.get(1)?))).optional())?;
        let (name, revoked) = row.ok_or_else(|| CmdError::not_found(format!("device {id} not found (device.list)")))?;
        if revoked.is_some() {
            return Err(CmdError::conflict(format!("device {id} is already revoked")));
        }
        let now = orkestra_core::now_rfc3339();
        ctx.core.store.with_conn(|c| c.execute("UPDATE devices SET revoked_at = ?1, revoked_by = ?2 WHERE device_id = ?3", params![now, ctx.actor.as_str(), id]))?;
        // Every open connection of the device closes now.
        let closed = dd.remote.revoked.send(id.clone()).unwrap_or(0);
        ctx.core.emit("device.revoked", json!({ "device_id": id, "name": name }));
        Ok(json!({ "device_id": id, "name": name, "revoked_at": now, "closed_connections": closed }))
    });
}
