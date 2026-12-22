//! HTTP + WebSocket server (docs/PROTOKOL.md §2, §3).

use crate::commands::Daemon;
use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use orkestra_core::{Actor, CmdError, Core, Door};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tower_http::services::{ServeDir, ServeFile};

#[derive(Clone)]
pub struct AppState {
    pub core: Arc<Core>,
    pub daemon: Arc<Daemon>,
    pub token: Arc<String>,
    /// True on the remote listener (adım 4): the local token is not valid here.
    pub remote: bool,
}

/// Folder of the built UI (PROTOKOL §2).
pub fn ui_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("ORKESTRA_UI_DIR") {
        return PathBuf::from(d);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // Kurulu Orkestra yalnız kendi `ui` klasörünü sunar (depodaki derlemeye düşmez).
            if crate::kurulum::is_installed_folder(dir) {
                return dir.join("ui");
            }
            for cand in [dir.join("ui"), dir.join("../../ui/dist")] {
                if cand.join("index.html").is_file() {
                    return cand;
                }
            }
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/dist")
}

pub fn router(state: AppState) -> Router {
    let ui = ui_dir();
    let serve = ServeDir::new(&ui).fallback(ServeFile::new(ui.join("index.html")));
    Router::new()
        .route("/v1/invoke", post(invoke_http))
        .route("/v1/ws", get(ws_upgrade))
        .fallback_service(serve)
        .with_state(state)
}

fn token_ok(expected: &str, given: &str) -> bool {
    // Constant-time comparison.
    let (a, b) = (expected.as_bytes(), given.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Deserialize)]
struct InvokeBody {
    id: String,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    actor: Option<String>,
}

fn reply(result: Result<Value, CmdError>) -> Value {
    match result {
        Ok(v) => json!({ "ok": true, "result": v }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

/// The caller as the core sees it (MIMARI §5): the declared actor, replaced by
/// `agent:<terminal>` when the connecting process runs inside an agent terminal.
fn caller(st: &AppState, declared: Actor, peer: SocketAddr) -> Actor {
    let peer_pid = orkestra_pty::procs::peer_pid(peer.port(), st.core.runtime().port);
    st.daemon.resolve_actor(declared, peer_pid)
}

fn unauthorized(message: &str) -> Response {
    (StatusCode::UNAUTHORIZED, axum::Json(json!({"ok": false, "error": {"code": "unauthorized", "message": message}}))).into_response()
}

/// Who is calling (adım 4, MIMARI §11):
/// - a device key (header or WebSocket subprotocol) names a paired device; an unknown or
///   revoked key is refused. On the local listener a caller inside an agent terminal's process
///   tree stays an agent whatever key it carries.
/// - on the remote listener the local token is refused; without a key the caller is
///   `remote:unpaired`, which may call only `device.pair.claim`.
/// - on the local listener without a key the local token is required, as before.
fn authenticate(st: &AppState, headers: &HeaderMap, token: Option<&str>, declared: Option<&str>, default_actor: &str, peer: SocketAddr) -> Result<Actor, Response> {
    if let Some(key) = crate::remote::key_from_headers(headers) {
        let Some((id, name, scope)) = crate::remote::device_of_key(&st.core, &key) else {
            return Err(unauthorized("unknown or revoked device key"));
        };
        let actor = Actor::remote(&id, &name, scope);
        return Ok(if st.remote { actor } else { caller(st, actor, peer) });
    }
    if st.remote {
        if token.is_some_and(|t| !t.is_empty()) {
            return Err(unauthorized("the local token is not valid on the remote address; pair this device (device.pair.claim) and send its device key"));
        }
        return Ok(Actor::remote_unpaired());
    }
    if !token_ok(&st.token, token.unwrap_or("")) {
        return Err(unauthorized("missing or wrong token"));
    }
    match Actor::parse(declared.unwrap_or(default_actor)) {
        Ok(a) => Ok(caller(st, a, peer)),
        Err(e) => Err(axum::Json(reply(Err(e))).into_response()),
    }
}

async fn invoke_http(State(st): State<AppState>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    let bearer = headers.get("authorization").and_then(|h| h.to_str().ok()).and_then(|h| h.strip_prefix("Bearer "));
    let body: InvokeBody = match serde_json::from_slice(&body) {
        Ok(b) => b,
        Err(e) => {
            // Bad JSON from an unknown caller gets the same answer as before: refused first.
            if crate::remote::key_from_headers(&headers).is_none() && !st.remote && !token_ok(&st.token, bearer.unwrap_or("")) {
                return unauthorized("missing or wrong token");
            }
            return axum::Json(reply(Err(CmdError::bad_params(format!("body is not valid JSON: {e}"))))).into_response();
        }
    };
    let actor = match authenticate(&st, &headers, bearer, body.actor.as_deref(), "user:cli", peer) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let r = st.core.invoke(&body.id, body.params, &actor, Door::Http).await;
    axum::Json(reply(r)).into_response()
}

#[derive(Deserialize)]
struct WsQuery {
    token: Option<String>,
    actor: Option<String>,
}

async fn ws_upgrade(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Query(q): Query<WsQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let actor = match authenticate(&st, &headers, q.token.as_deref(), q.actor.as_deref(), "user:desktop", peer) {
        Ok(a) => a,
        Err(r) => return r,
    };
    // The stream needs a paired device on the remote address (madde 6).
    if actor.remote_scope() == Some(orkestra_core::RemoteScope::None) {
        return unauthorized("the event stream needs a device key");
    }
    ws.protocols([crate::remote::WS_PROTOCOL]).max_message_size(8 * 1024 * 1024).on_upgrade(move |socket| handle_socket(socket, st, actor))
}

#[derive(Default)]
struct Conn {
    attached: HashMap<u32, JoinHandle<()>>,
    events: Option<JoinHandle<()>>,
}

#[derive(Deserialize)]
struct WsInvoke {
    #[serde(rename = "type")]
    kind: String,
    req: Value,
    id: String,
    #[serde(default)]
    params: Value,
}

async fn handle_socket(socket: WebSocket, st: AppState, actor: Actor) {
    let (mut sink, mut stream) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(512);
    let writer = tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            if sink.send(m).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let conn = Arc::new(Mutex::new(Conn::default()));
    // A revoked device loses its open connections at once (device.revoke).
    let mut revoked = st.daemon.remote.revoked.subscribe();
    let device = actor.device().map(str::to_string);
    let may_write = actor.remote_scope().is_none_or(|s| s == orkestra_core::RemoteScope::Tam);

    loop {
        let msg = tokio::select! {
            m = stream.next() => match m { Some(Ok(m)) => m, _ => break },
            r = revoked.recv(), if device.is_some() => match r {
                Ok(id) if Some(&id) == device.as_ref() => break,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                _ => continue,
            },
        };
        match msg {
            Message::Text(t) => {
                let parsed: Result<WsInvoke, _> = serde_json::from_str(t.as_str());
                let Ok(inv) = parsed else {
                    let _ = out_tx
                        .send(Message::Text(json!({"type": "error", "message": "frame is not an invoke"}).to_string().into()))
                        .await;
                    continue;
                };
                if inv.kind != "invoke" {
                    continue;
                }
                // Each call runs on its own task: an approval wait must not block the connection.
                let (st, actor, out_tx, conn) = (st.clone(), actor.clone(), out_tx.clone(), conn.clone());
                tokio::spawn(async move {
                    let r = st.core.invoke(&inv.id, inv.params.clone(), &actor, Door::Ws).await;
                    let ok = r.is_ok();
                    let mut frame = reply(r);
                    frame["type"] = json!("result");
                    frame["req"] = inv.req.clone();
                    let _ = out_tx.send(Message::Text(frame.to_string().into())).await;
                    if ok {
                        after_ws_command(&st, &actor, &inv.id, &inv.params, &out_tx, &conn).await;
                    }
                });
            }
            Message::Binary(b) => {
                if b.len() < 4 {
                    continue;
                }
                let id = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                let attached = conn.lock().unwrap_or_else(|e| e.into_inner()).attached.contains_key(&id);
                // A narrow-scope device does not type into terminals (terminal.write is tam).
                if attached && may_write {
                    // Karar 2b: an agent typing through the stream marks the terminal first.
                    st.daemon.mark_written(&st.core, id, &actor);
                    if st.daemon.pty.write(id, &b[4..]).is_ok() {
                        crate::commands::on_input(&st.core, &st.daemon, id, &b[4..]);
                    }
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    {
        let mut c = conn.lock().unwrap_or_else(|e| e.into_inner());
        for (_, h) in c.attached.drain() {
            h.abort();
        }
        if let Some(h) = c.events.take() {
            h.abort();
        }
    }
    drop(out_tx);
    let _ = writer.await;
}

fn frame(id: u32, data: &[u8]) -> Message {
    let mut v = Vec::with_capacity(4 + data.len());
    v.extend_from_slice(&id.to_le_bytes());
    v.extend_from_slice(data);
    Message::Binary(Bytes::from(v))
}

/// Connection-local effects of the stream commands (terminal.attach/detach, events.subscribe).
async fn after_ws_command(st: &AppState, actor: &Actor, id: &str, params: &Value, out: &mpsc::Sender<Message>, conn: &Arc<Mutex<Conn>>) {
    match id {
        "terminal.attach" => {
            let tid = params["terminal_id"].as_u64().unwrap_or(0) as u32;
            let Ok((replay, mut rx)) = st.daemon.pty.subscribe(tid) else { return };
            let _ = out.send(frame(tid, &replay)).await;
            let out2 = out.clone();
            let task = tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(chunk) => {
                            if out2.send(frame(tid, &chunk)).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
            if let Some(old) = conn.lock().unwrap_or_else(|e| e.into_inner()).attached.insert(tid, task) {
                old.abort();
            }
        }
        "terminal.detach" => {
            let tid = params["terminal_id"].as_u64().unwrap_or(0) as u32;
            if let Some(h) = conn.lock().unwrap_or_else(|e| e.into_inner()).attached.remove(&tid) {
                h.abort();
            }
        }
        "events.subscribe" => {
            let mut rx = st.core.subscribe();
            let out2 = out.clone();
            let actor = actor.clone();
            let task = tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(ev) => {
                            if !crate::remote::event_allowed(&ev.kind, &actor) {
                                continue;
                            }
                            let f = json!({ "type": "event", "event": ev });
                            if out2.send(Message::Text(f.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
            if let Some(old) = conn.lock().unwrap_or_else(|e| e.into_inner()).events.replace(task) {
                old.abort();
            }
        }
        _ => {}
    }
}
