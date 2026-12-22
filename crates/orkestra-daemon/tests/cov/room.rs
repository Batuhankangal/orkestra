//! Registry rule (c) for registry/commands/room.toml (adım 5a).

use super::super::ok;
use orkestra_daemon::Running;
use serde_json::json;
use std::path::Path;

pub async fn run(r: &Running, _home: &Path) {
    let room = ok(r, "room.open", json!({ "title": "kapsama-oda" })).await;
    let id = room["room"]["room_id"].clone();
    assert_eq!(room["room"]["kind"], "free", "{room}");
    let list = ok(r, "room.list", json!({})).await;
    assert!(list["rooms"].as_array().unwrap().iter().any(|x| x["room_id"] == id), "{list}");
    let posted = ok(r, "room.post", json!({ "room_id": id, "text": "kapsama mesajı" })).await;
    assert_eq!(posted["message"]["from"], "user", "{posted}");
    let read = ok(r, "room.read", json!({ "room_id": id, "after": 0 })).await;
    assert_eq!(read["messages"].as_array().unwrap().len(), 1, "{read}");
    let shown = ok(r, "room.show", json!({ "room_id": id })).await;
    assert_eq!(shown["messages"][0]["text"], "kapsama mesajı", "{shown}");
    let closed = ok(r, "room.close", json!({ "room_id": id })).await;
    assert_eq!(closed["room"]["state"], "closed", "{closed}");
}
