//! SQLite storage (single file). Every write runs inside a transaction.

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use std::sync::Mutex;

pub struct Store {
    conn: Mutex<Connection>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SettingChange {
    pub change_id: i64,
    pub key: String,
    pub scope_id: String,
    pub old: Option<Value>,
    pub new: Option<Value>,
    pub actor: String,
    pub at: String,
    pub undone: bool,
    pub undo_of: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StoredEvent {
    pub event_id: i64,
    pub at: String,
    pub kind: String,
    pub actor: Option<String>,
    pub command_id: Option<String>,
    pub ok: Option<bool>,
    pub data: Value,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS settings_values (
    key TEXT NOT NULL,
    scope_id TEXT NOT NULL DEFAULT '',
    value TEXT NOT NULL,
    PRIMARY KEY (key, scope_id)
);
CREATE TABLE IF NOT EXISTS settings_changes (
    change_id INTEGER PRIMARY KEY AUTOINCREMENT,
    key TEXT NOT NULL,
    scope_id TEXT NOT NULL DEFAULT '',
    old TEXT,
    new TEXT,
    actor TEXT NOT NULL,
    at TEXT NOT NULL,
    undone INTEGER NOT NULL DEFAULT 0,
    undo_of INTEGER
);
CREATE TABLE IF NOT EXISTS events (
    event_id INTEGER PRIMARY KEY AUTOINCREMENT,
    at TEXT NOT NULL,
    kind TEXT NOT NULL,
    actor TEXT,
    command_id TEXT,
    ok INTEGER,
    data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS events_command ON events(command_id);
CREATE TABLE IF NOT EXISTS projects (
    project_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    added_at TEXT NOT NULL,
    last_opened TEXT
);
CREATE TABLE IF NOT EXISTS terminals (
    terminal_id INTEGER PRIMARY KEY,
    project_id TEXT,
    title TEXT NOT NULL,
    program TEXT NOT NULL,
    args TEXT NOT NULL,
    cwd TEXT NOT NULL,
    shell TEXT,
    agent TEXT,
    agent_session TEXT,
    agent_status TEXT,
    agent_model TEXT,
    agent_effort TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS helpers (
    helper_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    terminal_id INTEGER NOT NULL,
    parent_terminal_id INTEGER,
    started_by TEXT NOT NULL,
    program TEXT NOT NULL,
    model TEXT,
    effort TEXT,
    tier TEXT,
    brief_path TEXT NOT NULL,
    result_path TEXT NOT NULL,
    eta_min INTEGER,
    cwd TEXT NOT NULL,
    project_id TEXT,
    state TEXT NOT NULL,
    exit_code INTEGER,
    result_source TEXT,
    note TEXT,
    started_at TEXT NOT NULL,
    ended_at TEXT
);
CREATE TABLE IF NOT EXISTS notices (
    notice_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    program TEXT,
    account TEXT,
    dedupe TEXT,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    data TEXT NOT NULL,
    created_at TEXT NOT NULL,
    closed_at TEXT,
    closed_by TEXT
);
CREATE TABLE IF NOT EXISTS devices (
    device_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    scope TEXT NOT NULL,
    key_hash TEXT NOT NULL,
    created_at TEXT NOT NULL,
    created_by TEXT NOT NULL,
    last_seen_at TEXT,
    revoked_at TEXT,
    revoked_by TEXT
);
CREATE TABLE IF NOT EXISTS han (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    terminal_id INTEGER,
    program TEXT,
    model TEXT,
    effort TEXT,
    cwd TEXT,
    session TEXT,
    opened_at TEXT,
    closed_at TEXT
);
CREATE TABLE IF NOT EXISTS subagents (
    terminal_id INTEGER NOT NULL,
    child_id TEXT NOT NULL,
    name TEXT,
    task TEXT,
    state TEXT NOT NULL,
    started_at TEXT NOT NULL,
    ended_at TEXT,
    PRIMARY KEY (terminal_id, child_id)
);
CREATE TABLE IF NOT EXISTS accounts (
    program TEXT NOT NULL,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    added_at TEXT NOT NULL,
    selected INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (program, name)
);
"#;

/// Columns added after 0.1.0: (table, column, type). Added to an older database on open.
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[("terminals", "account", "TEXT"), ("terminals", "agent_tier", "TEXT"), ("terminals", "agent_lineage", "TEXT"), ("helpers", "permission_mode", "TEXT"), ("helpers", "account", "TEXT"), ("helpers", "handed_over_to", "TEXT"), ("helpers", "handed_over_from", "TEXT"), ("helpers", "chain_root", "TEXT"), ("helpers", "target", "TEXT"), ("helpers", "handover_note", "TEXT"), ("terminals", "opened_by", "TEXT"), ("terminals", "role", "TEXT"), ("terminals", "launch", "TEXT")];

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Store> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> anyhow::Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> anyhow::Result<Store> {
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        // INT-008: zamanlanmış iş tabloları (kendi bloğu; eski veritabanına açılışta eklenir).
        conn.execute_batch(SCHEDULE_SCHEMA)?;
        for (table, column, kind) in ADDED_COLUMNS {
            let has: bool = conn
                .prepare(&format!("SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"))?
                .exists([column])?;
            if !has {
                conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind};"))?;
            }
        }
        Ok(Store { conn: Mutex::new(conn) })
    }

    /// Run `f` with the connection (used by the daemon for project and terminal tables).
    pub fn with_conn<R>(&self, f: impl FnOnce(&mut Connection) -> rusqlite::Result<R>) -> rusqlite::Result<R> {
        let mut c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut c)
    }

    pub fn setting_value(&self, key: &str, scope_id: &str) -> rusqlite::Result<Option<Value>> {
        self.with_conn(|c| {
            let s: Option<String> = c
                .query_row(
                    "SELECT value FROM settings_values WHERE key = ?1 AND scope_id = ?2",
                    params![key, scope_id],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(s.and_then(|s| serde_json::from_str(&s).ok()))
        })
    }

    /// Write (or clear, when `new` is None) a setting value and record the change.
    /// Returns (old value, change id).
    pub fn setting_write(
        &self,
        key: &str,
        scope_id: &str,
        new: Option<&Value>,
        actor: &str,
        at: &str,
        undo_of: Option<i64>,
    ) -> rusqlite::Result<(Option<Value>, i64)> {
        self.with_conn(|c| {
            let tx = c.transaction()?;
            let old: Option<String> = tx
                .query_row(
                    "SELECT value FROM settings_values WHERE key = ?1 AND scope_id = ?2",
                    params![key, scope_id],
                    |r| r.get(0),
                )
                .optional()?;
            let new_s = new.map(|v| v.to_string());
            match &new_s {
                Some(v) => tx.execute(
                    "INSERT INTO settings_values(key, scope_id, value) VALUES (?1, ?2, ?3)
                     ON CONFLICT(key, scope_id) DO UPDATE SET value = excluded.value",
                    params![key, scope_id, v],
                )?,
                None => tx.execute(
                    "DELETE FROM settings_values WHERE key = ?1 AND scope_id = ?2",
                    params![key, scope_id],
                )?,
            };
            tx.execute(
                "INSERT INTO settings_changes(key, scope_id, old, new, actor, at, undo_of) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![key, scope_id, old, new_s, actor, at, undo_of],
            )?;
            let id = tx.last_insert_rowid();
            if let Some(orig) = undo_of {
                tx.execute("UPDATE settings_changes SET undone = 1 WHERE change_id = ?1", params![orig])?;
            }
            tx.commit()?;
            Ok((old.and_then(|s| serde_json::from_str(&s).ok()), id))
        })
    }

    fn row_to_change(r: &rusqlite::Row) -> rusqlite::Result<SettingChange> {
        let old: Option<String> = r.get(3)?;
        let new: Option<String> = r.get(4)?;
        Ok(SettingChange {
            change_id: r.get(0)?,
            key: r.get(1)?,
            scope_id: r.get(2)?,
            old: old.and_then(|s| serde_json::from_str(&s).ok()),
            new: new.and_then(|s| serde_json::from_str(&s).ok()),
            actor: r.get(5)?,
            at: r.get(6)?,
            undone: r.get::<_, i64>(7)? != 0,
            undo_of: r.get(8)?,
        })
    }

    pub fn setting_history(&self, key: Option<&str>, limit: i64) -> rusqlite::Result<Vec<SettingChange>> {
        self.with_conn(|c| {
            let sql = "SELECT change_id, key, scope_id, old, new, actor, at, undone, undo_of FROM settings_changes
                       WHERE (?1 IS NULL OR key = ?1) ORDER BY change_id DESC LIMIT ?2";
            let mut st = c.prepare(sql)?;
            let rows = st.query_map(params![key, limit], Self::row_to_change)?;
            rows.collect()
        })
    }

    pub fn setting_change(&self, change_id: i64) -> rusqlite::Result<Option<SettingChange>> {
        self.with_conn(|c| {
            c.query_row(
                "SELECT change_id, key, scope_id, old, new, actor, at, undone, undo_of FROM settings_changes WHERE change_id = ?1",
                params![change_id],
                Self::row_to_change,
            )
            .optional()
        })
    }

    /// The newest change that is not undone and is not itself an undo.
    pub fn last_undoable_change(&self) -> rusqlite::Result<Option<SettingChange>> {
        self.with_conn(|c| {
            c.query_row(
                "SELECT change_id, key, scope_id, old, new, actor, at, undone, undo_of FROM settings_changes
                 WHERE undone = 0 AND undo_of IS NULL ORDER BY change_id DESC LIMIT 1",
                [],
                Self::row_to_change,
            )
            .optional()
        })
    }

    pub fn event_insert(
        &self,
        at: &str,
        kind: &str,
        actor: Option<&str>,
        command_id: Option<&str>,
        ok: Option<bool>,
        data: &Value,
    ) -> rusqlite::Result<i64> {
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO events(at, kind, actor, command_id, ok, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![at, kind, actor, command_id, ok, data.to_string()],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    pub fn events_list(&self, kind: Option<&str>, command_id: Option<&str>, limit: i64) -> rusqlite::Result<Vec<StoredEvent>> {
        self.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT event_id, at, kind, actor, command_id, ok, data FROM events
                 WHERE (?1 IS NULL OR kind = ?1) AND (?2 IS NULL OR command_id = ?2)
                 ORDER BY event_id DESC LIMIT ?3",
            )?;
            let rows = st.query_map(params![kind, command_id, limit], |r| {
                let data: String = r.get(6)?;
                Ok(StoredEvent {
                    event_id: r.get(0)?,
                    at: r.get(1)?,
                    kind: r.get(2)?,
                    actor: r.get(3)?,
                    command_id: r.get(4)?,
                    ok: r.get::<_, Option<i64>>(5)?.map(|v| v != 0),
                    data: serde_json::from_str(&data).unwrap_or(Value::Null),
                })
            })?;
            rows.collect()
        })
    }

    /// Distinct command ids that were invoked (used by registry test c).
    pub fn invoked_command_ids(&self) -> rusqlite::Result<Vec<String>> {
        self.with_conn(|c| {
            let mut st = c.prepare(
                "SELECT DISTINCT command_id FROM events WHERE kind = 'command.invoked' AND command_id IS NOT NULL",
            )?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect()
        })
    }
}

/// INT-008: zamanlanmış iş (`schedule.*`). `CREATE ... IF NOT EXISTS`: eski bir veritabanı açılışta
/// tabloları kazanır (geçiş); var olan satırlara dokunulmaz. `next_due_ms` kalıcıdır: çekirdek
/// yeniden açılınca kaçan koşu bu alandan bulunur.
const SCHEDULE_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS schedule_jobs (
    job_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    spec TEXT NOT NULL,
    time_kind TEXT NOT NULL,
    time_value TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    next_due_ms INTEGER,
    created_by TEXT NOT NULL,
    creator_kind TEXT NOT NULL,
    creator_terminal INTEGER,
    level TEXT NOT NULL,
    created_at TEXT NOT NULL,
    last_status TEXT
);
CREATE TABLE IF NOT EXISTS schedule_runs (
    run_id TEXT PRIMARY KEY,
    job_id TEXT NOT NULL,
    job_name TEXT NOT NULL,
    started_ms INTEGER NOT NULL,
    finished_ms INTEGER,
    state TEXT NOT NULL,
    error TEXT,
    level TEXT NOT NULL,
    terminal_id INTEGER,
    trigger TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS schedule_runs_job ON schedule_runs(job_id, started_ms);
"#;
