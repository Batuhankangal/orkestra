//! Adım 5a (MIMARI §13.1): room. Handlers of registry/commands/room.toml.
//!
//! A room is a shared message stream of several sessions. Records live in SQLite (`rooms`,
//! `room_members`, `room_messages`; created here). The caller's member name comes from its
//! terminal (the core's identity, karar 5); the user is an implicit member (`user`). A new
//! message goes to the members' terminal input as one line; a long one is written to a file in
//! the room folder. The `room.message` event carries no text (karar 6): the interface reads
//! the room with `room.read`.

use crate::commands::Daemon;
use orkestra_core::{Actor, CmdError, Core, CoreBuilder};
use orkestra_pty::TerminalId;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

/// The implicit member name of the user (and a device with full rights).
pub const USER: &str = "user";

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS rooms (
    room_id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    kind TEXT NOT NULL,
    state TEXT NOT NULL,
    created_at TEXT NOT NULL,
    created_by TEXT NOT NULL,
    debate_id TEXT,
    review_id TEXT,
    folder TEXT NOT NULL,
    closed_at TEXT
);
CREATE TABLE IF NOT EXISTS room_members (
    room_id TEXT NOT NULL,
    member TEXT NOT NULL,
    terminal_id INTEGER,
    program TEXT,
    role TEXT NOT NULL,
    PRIMARY KEY (room_id, member)
);
CREATE TABLE IF NOT EXISTS room_messages (
    room_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    sender TEXT NOT NULL,
    sender_terminal INTEGER,
    recipients TEXT NOT NULL,
    text TEXT NOT NULL,
    file TEXT,
    at TEXT NOT NULL,
    PRIMARY KEY (room_id, seq)
);
";

pub(crate) fn ensure_tables(core: &Core) {
    let _ = core.store.with_conn(|c| c.execute_batch(TABLES));
}

/// A member to add to a room.
pub(crate) struct NewMember {
    pub member: String,
    pub terminal_id: Option<TerminalId>,
    pub program: Option<String>,
    pub role: String,
}

#[derive(Clone, Debug)]
pub(crate) struct Room {
    pub room_id: String,
    pub title: String,
    pub kind: String,
    pub state: String,
    pub created_at: String,
    pub created_by: String,
    pub debate_id: Option<String>,
    pub review_id: Option<String>,
    pub folder: String,
}

#[derive(Clone, Debug)]
pub(crate) struct Member {
    pub member: String,
    pub terminal_id: Option<TerminalId>,
    pub program: Option<String>,
    pub role: String,
}

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn slash(p: &std::path::Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// Write `text` as one submitted line to a terminal's input: the text, then its Enter in a
/// second write after the program's wait (`send::send_line`). Errors (closed terminal) are
/// ignored; true when the text was written.
pub(crate) fn write_line(core: &Core, d: &Daemon, tid: TerminalId, text: &str) -> bool {
    d.pty.get(tid).is_ok_and(|i| i.running) && crate::send::send_line(core, d, tid, text).is_ok()
}

/// Create a room with its members. Returns the room id.
pub(crate) fn create(core: &Core, title: &str, kind: &str, created_by: &str, debate_id: Option<&str>, review_id: Option<&str>, members: &[NewMember]) -> Result<String, CmdError> {
    let room_id = format!("r-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let folder = core.home.join("rooms").join(&room_id);
    std::fs::create_dir_all(&folder).map_err(|e| CmdError::internal(format!("cannot create {}: {e}", folder.display())))?;
    let now = orkestra_core::now_rfc3339();
    core.store.with_conn(|c| {
        let tx = c.transaction()?;
        tx.execute(
            "INSERT INTO rooms(room_id, title, kind, state, created_at, created_by, debate_id, review_id, folder) VALUES (?1, ?2, ?3, 'open', ?4, ?5, ?6, ?7, ?8)",
            params![room_id, title, kind, now, created_by, debate_id, review_id, slash(&folder)],
        )?;
        for m in members {
            tx.execute(
                "INSERT OR REPLACE INTO room_members(room_id, member, terminal_id, program, role) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![room_id, m.member, m.terminal_id, m.program, m.role],
            )?;
        }
        tx.commit()
    })?;
    core.emit("room.changed", json!({ "room_id": room_id, "change": "opened" }));
    Ok(room_id)
}

pub(crate) fn add_member(core: &Core, room_id: &str, m: &NewMember) -> Result<(), CmdError> {
    core.store.with_conn(|c| {
        c.execute(
            "INSERT OR REPLACE INTO room_members(room_id, member, terminal_id, program, role) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![room_id, m.member, m.terminal_id, m.program, m.role],
        )
    })?;
    Ok(())
}

/// Close a room (no new messages). True when it was open.
pub(crate) fn close(core: &Core, room_id: &str) -> bool {
    let n = core
        .store
        .with_conn(|c| {
            c.execute(
                "UPDATE rooms SET state = 'closed', closed_at = ?1 WHERE room_id = ?2 AND state = 'open'",
                params![orkestra_core::now_rfc3339(), room_id],
            )
        })
        .unwrap_or(0);
    if n > 0 {
        core.emit("room.changed", json!({ "room_id": room_id, "change": "closed" }));
    }
    n > 0
}

/// Remove a room and its records (a debate that failed to start).
pub(crate) fn remove(core: &Core, room_id: &str) {
    let _ = core.store.with_conn(|c| {
        c.execute("DELETE FROM room_messages WHERE room_id = ?1", params![room_id])?;
        c.execute("DELETE FROM room_members WHERE room_id = ?1", params![room_id])?;
        c.execute("DELETE FROM rooms WHERE room_id = ?1", params![room_id])
    });
    let _ = std::fs::remove_dir_all(core.home.join("rooms").join(room_id));
}

pub(crate) fn find(core: &Core, room_id: &str) -> Result<Room, CmdError> {
    core.store
        .with_conn(|c| {
            c.query_row(
                "SELECT room_id, title, kind, state, created_at, created_by, debate_id, review_id, folder FROM rooms WHERE room_id = ?1",
                params![room_id],
                |r| {
                    Ok(Room {
                        room_id: r.get(0)?,
                        title: r.get(1)?,
                        kind: r.get(2)?,
                        state: r.get(3)?,
                        created_at: r.get(4)?,
                        created_by: r.get(5)?,
                        debate_id: r.get(6)?,
                        review_id: r.get(7)?,
                        folder: r.get(8)?,
                    })
                },
            )
            .optional()
        })?
        .ok_or_else(|| CmdError::not_found(format!("room {room_id} not found (room.list)")))
}

pub(crate) fn members(core: &Core, room_id: &str) -> Vec<Member> {
    core.store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT member, terminal_id, program, role FROM room_members WHERE room_id = ?1 ORDER BY rowid")?;
            let rows = st.query_map(params![room_id], |r| Ok(Member { member: r.get(0)?, terminal_id: r.get(1)?, program: r.get(2)?, role: r.get(3)? }))?;
            rows.collect()
        })
        .unwrap_or_default()
}

/// The caller's member name in a room: `user` for the user and a device with full rights,
/// else the member whose terminal is the caller's terminal (found by the core). None: the
/// caller is not a member.
pub(crate) fn caller_member(core: &Core, room_id: &str, actor: &Actor) -> Option<String> {
    if actor.is_person() || actor.as_str() == "system:core" {
        return Some(USER.to_string());
    }
    let t = actor.terminal()?;
    core.store
        .with_conn(|c| c.query_row("SELECT member FROM room_members WHERE room_id = ?1 AND terminal_id = ?2", params![room_id, t], |r| r.get(0)).optional())
        .ok()
        .flatten()
}

fn not_member(room_id: &str) -> CmdError {
    CmdError::new(
        "denied",
        format!("you are not a member of room {room_id}: an agent reads and writes only the rooms it is a member of (room.list shows them); the user or a member can add you with room.open"),
    )
}

pub(crate) fn room_json(core: &Core, r: &Room) -> Value {
    let members: Vec<Value> = std::iter::once(json!({ "member": USER, "terminal_id": Value::Null, "program": Value::Null, "role": "user" }))
        .chain(members(core, &r.room_id).into_iter().map(|m| json!({ "member": m.member, "terminal_id": m.terminal_id, "program": m.program, "role": m.role })))
        .collect();
    json!({
        "room_id": r.room_id, "title": r.title, "kind": r.kind, "state": r.state,
        "members": members, "created_at": r.created_at, "created_by": r.created_by,
        "debate_id": r.debate_id, "review_id": r.review_id, "folder": r.folder,
    })
}

/// Messages of a room visible to `viewer` (`user` sees all): to everyone, to the viewer, or
/// from the viewer. `after` = sequence number; newest `limit` when `tail`, else oldest.
fn messages(core: &Core, room_id: &str, viewer: &str, after: i64, limit: usize, tail: bool) -> Vec<Value> {
    let rows: Vec<(i64, String, Option<i64>, String, String, Option<String>, String)> = core
        .store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT seq, sender, sender_terminal, recipients, text, file, at FROM room_messages WHERE room_id = ?1 AND seq > ?2 ORDER BY seq")?;
            let rows = st.query_map(params![room_id, after], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?;
            rows.collect()
        })
        .unwrap_or_default();
    let mut out: Vec<Value> = rows
        .into_iter()
        .filter_map(|(seq, from, from_t, to, text, file, at)| {
            let to: Vec<String> = serde_json::from_str(&to).unwrap_or_default();
            let visible = viewer == USER || to.is_empty() || from == viewer || to.iter().any(|t| t == viewer);
            visible.then(|| json!({ "seq": seq, "room_id": room_id, "from": from, "from_terminal": from_t, "to": to, "text": text, "file": file, "at": at }))
        })
        .collect();
    if tail && out.len() > limit {
        out = out.split_off(out.len() - limit);
    } else {
        out.truncate(limit);
    }
    out
}

/// Member name for a terminal in a free room: `<program>-<terminal>` (program `terminal` for
/// a plain terminal).
fn member_name(d: &Daemon, tid: TerminalId) -> (String, Option<String>) {
    let program = d.meta_of(tid).agent;
    (format!("{}-{tid}", program.as_deref().unwrap_or("terminal")), program)
}

/// Post a message: store it (long text to a file), deliver one line to the targets' terminals
/// and send the content-free `room.message` signal. `sender_actor` marks plain target terminals
/// as agent lineage when an agent wrote (karar 2).
pub(crate) fn post(core: &Core, d: &Daemon, r: &Room, from: &str, from_terminal: Option<TerminalId>, to: &[String], text: &str, sender_actor: &Actor) -> Result<Value, CmdError> {
    let limit = core.setting("room.inline_limit", None).as_u64().unwrap_or(2000) as usize;
    let long = text.chars().count() > limit;
    let first_line: String = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(200).collect();
    let stored_text = if long { first_line.clone() } else { text.to_string() };
    let folder = PathBuf::from(&r.folder);
    let at = orkestra_core::now_rfc3339();
    let recipients = serde_json::to_string(to).unwrap_or_else(|_| "[]".into());
    let room_id = r.room_id.clone();
    let (seq, file) = core.store.with_conn(|c| {
        let tx = c.transaction()?;
        let seq: i64 = tx.query_row("SELECT COALESCE(MAX(seq), 0) + 1 FROM room_messages WHERE room_id = ?1", params![room_id], |row| row.get(0))?;
        let file = if long {
            let path = folder.join(format!("mesaj-{seq}.md"));
            std::fs::create_dir_all(&folder).and_then(|_| std::fs::write(&path, text)).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
            Some(slash(&path))
        } else {
            None
        };
        tx.execute(
            "INSERT INTO room_messages(room_id, seq, sender, sender_terminal, recipients, text, file, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![room_id, seq, from, from_terminal, recipients, stored_text, file, at],
        )?;
        tx.commit()?;
        Ok((seq, file))
    })?;
    let line = match &file {
        Some(f) => core.text("room.line_long").replace("{title}", &r.title).replace("{from}", from).replace("{text}", &first_line).replace("{file}", f),
        None => core.text("room.line").replace("{title}", &r.title).replace("{from}", from).replace("{text}", text),
    };
    let mut delivered = Vec::new();
    for m in members(core, &r.room_id) {
        let Some(tid) = m.terminal_id else { continue };
        let target = if to.is_empty() { m.member != from } else { to.contains(&m.member) };
        if !target || Some(tid) == from_terminal {
            continue;
        }
        // Karar 2: an agent's text typed into a plain terminal makes it agent lineage first.
        d.mark_written(core, tid, sender_actor);
        if write_line(core, d, tid, &line) {
            delivered.push(tid);
        }
    }
    core.signal("room.message", json!({ "room_id": r.room_id, "seq": seq, "from": from, "to": to, "at": at }));
    Ok(json!({
        "message": { "seq": seq, "room_id": r.room_id, "from": from, "from_terminal": from_terminal, "to": to, "text": stored_text, "file": file, "at": at },
        "delivered": delivered,
    }))
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.sync_handler("room.open", move |ctx, p| {
        let core = &ctx.core;
        let title = s(&p, "title").map(str::trim).unwrap_or("").to_string();
        if title.is_empty() {
            return Err(CmdError::bad_params("title is empty"));
        }
        let mut ids: Vec<TerminalId> = p
            .get("members")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_u64).map(|v| v as TerminalId).collect())
            .unwrap_or_default();
        // An agent that opens a room is a member of it.
        if let Some(own) = ctx.actor.terminal() {
            if !ids.contains(&own) {
                ids.insert(0, own);
            }
        }
        let mut list = Vec::new();
        for tid in ids {
            dd.pty.get(tid).map_err(|_| CmdError::not_found(format!("terminal {tid} not found (terminal.list)")))?;
            let (member, program) = member_name(&dd, tid);
            if !list.iter().any(|m: &NewMember| m.member == member) {
                list.push(NewMember { member, terminal_id: Some(tid), program, role: "member".into() });
            }
        }
        let room_id = create(core, &title, "free", ctx.actor.as_str(), None, None, &list)?;
        Ok(json!({ "room": room_json(core, &find(core, &room_id)?) }))
    });

    b.sync_handler("room.list", move |ctx, p| {
        let core = &ctx.core;
        let closed = p.get("include_closed").and_then(Value::as_bool) == Some(true);
        let ids: Vec<String> = core.store.with_conn(|c| {
            let mut st = c.prepare("SELECT room_id FROM rooms WHERE (?1 OR state = 'open') ORDER BY created_at")?;
            let rows = st.query_map(params![closed], |r| r.get(0))?;
            rows.collect()
        })?;
        let mut rooms = Vec::new();
        for id in ids {
            if caller_member(core, &id, &ctx.actor).is_none() {
                continue;
            }
            rooms.push(room_json(core, &find(core, &id)?));
        }
        Ok(json!({ "rooms": rooms }))
    });

    b.sync_handler("room.show", move |ctx, p| {
        let core = &ctx.core;
        let r = find(core, s(&p, "room_id").unwrap_or(""))?;
        let me = caller_member(core, &r.room_id, &ctx.actor).ok_or_else(|| not_member(&r.room_id))?;
        Ok(json!({ "room": room_json(core, &r), "messages": messages(core, &r.room_id, &me, 0, 50, true) }))
    });

    let dd = d.clone();
    b.sync_handler("room.post", move |ctx, p| {
        let core = &ctx.core;
        let r = find(core, s(&p, "room_id").unwrap_or(""))?;
        let me = caller_member(core, &r.room_id, &ctx.actor).ok_or_else(|| not_member(&r.room_id))?;
        // Karar 5: the sender is who the core found; another member's name is refused.
        if let Some(from) = p.get("from").and_then(Value::as_str) {
            if from != me {
                return Err(CmdError::new("denied", format!("you write as {me}; you cannot write as {from} (another member's name is refused)")));
            }
        }
        if r.state != "open" {
            return Err(CmdError::conflict(format!("room {} is closed; a closed room takes no new messages", r.room_id)));
        }
        // Karar 6: in phase 1 of a debate a member cannot write to the debate room.
        if me != USER {
            if let Some(did) = &r.debate_id {
                if crate::debate::phase_of(core, did).as_deref() == Some("opinion") {
                    return Err(CmdError::new(
                        "phase_closed",
                        format!("debate {did} is in phase 1 (independent first opinion): members cannot write to the debate room yet; give your opinion with debate.opinion, the room opens in phase 2"),
                    ));
                }
            }
        }
        let text = p.get("text").and_then(Value::as_str).unwrap_or("");
        if text.trim().is_empty() {
            return Err(CmdError::bad_params("text is empty"));
        }
        let to: Vec<String> = p
            .get("to")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let names: Vec<String> = std::iter::once(USER.to_string()).chain(members(core, &r.room_id).into_iter().map(|m| m.member)).collect();
        if let Some(bad) = to.iter().find(|t| !names.contains(t)) {
            return Err(CmdError::bad_params(format!("{bad} is not a member of room {}; members: {}", r.room_id, names.join(", "))));
        }
        let from_terminal = if me == USER { None } else { ctx.actor.terminal() };
        post(core, &dd, &r, &me, from_terminal, &to, text, &ctx.actor)
    });

    b.sync_handler("room.read", move |ctx, p| {
        let core = &ctx.core;
        let r = find(core, s(&p, "room_id").unwrap_or(""))?;
        let me = caller_member(core, &r.room_id, &ctx.actor).ok_or_else(|| not_member(&r.room_id))?;
        let after = p.get("after").and_then(Value::as_i64).unwrap_or(0);
        let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(100) as usize;
        let phase = r.debate_id.as_deref().and_then(|did| crate::debate::phase_of(core, did));
        Ok(json!({ "messages": messages(core, &r.room_id, &me, after, limit, false), "phase": phase }))
    });

    b.sync_handler("room.close", move |ctx, p| {
        let core = &ctx.core;
        let r = find(core, s(&p, "room_id").unwrap_or(""))?;
        caller_member(core, &r.room_id, &ctx.actor).ok_or_else(|| not_member(&r.room_id))?;
        if let Some(did) = &r.debate_id {
            if crate::debate::phase_of(core, did).is_some_and(|ph| matches!(ph.as_str(), "opinion" | "rebuttal" | "decision")) {
                return Err(CmdError::conflict(format!("room {} belongs to debate {did}, which is still running; stop the debate with debate.stop", r.room_id)));
            }
        }
        if r.state != "open" {
            return Err(CmdError::conflict(format!("room {} is already closed", r.room_id)));
        }
        close(core, &r.room_id);
        Ok(json!({ "room": room_json(core, &find(core, &r.room_id)?) }))
    });
}

/// At core start, before terminals are restored: the room tables exist; terminal ids of room
/// members are not given out again (a member is found by its terminal id).
pub fn settle_on_start(core: &Core, d: &Daemon) {
    ensure_tables(core);
    let max: Option<i64> = core.store.with_conn(|c| c.query_row("SELECT MAX(terminal_id) FROM room_members", [], |r| r.get(0))).ok().flatten();
    if let Some(m) = max {
        d.set_min_next_id(m as TerminalId + 1);
    }
}
