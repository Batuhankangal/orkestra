//! Hands (`pc.*` commands) and browser (`browser.*` commands) as tools of Orkestra's own agent (MIMARI §15.4, §16.1).
//! The browser follows the same way: while the `browser` feature is on, every `browser.<name>` command is a
//! tool `browser_<name>` (the internal `browser._page_url` is not).
//!
//! The tool list comes from the core's registry, like the MCP door does it (the code is written here
//! again on purpose: the two crates share nothing): while the `hands` feature is on, every `pc.<name>`
//! command becomes a tool `pc_<name>` with the command's own JSON Schema. The agent adds no permission
//! question of its own: the core decides for the caller `agent:orkestra-<session>`.
//!
//! Images: a chat tool result cannot carry an image (OpenAI chat format: the `tool` role takes text only).
//! So a screen image goes into the user message that follows the tool messages, as a `image_url` part with
//! a `data:image/png;base64,...` address, and only when the active model takes images. Else the tool result
//! is text only and begins with `NO_VISION_NOTE`. To keep the context small the session file stores a
//! reference part (`orkestra_image`, a path to a PNG copy in the session folder); the request builder turns
//! the newest `KEEP_IMAGES` references into `image_url` parts and every older one into a short text.

use crate::core::{Core, GATE_TIMEOUT_S, SMALL_TIMEOUT_S};
use crate::tools::ToolCtx;
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};

pub const PC_PREFIX: &str = "pc_";
pub const BROWSER_PREFIX: &str = "browser_";
/// Claude API tool names (and most OpenAI compatible servers): `^[a-zA-Z0-9_-]{1,64}$`.
const TOOL_NAME_MAX: usize = 64;
pub const NO_VISION_NOTE: &str = "Bu modelde görsel girdi yok; ekranı okumak için pc_tree (öğe ağacı) kullan.";
pub const NO_VISION_NOTE_BROWSER: &str = "Bu modelde görsel girdi yok; sayfayı okumak için browser_snapshot (öğe listesi) kullan.";
pub const NO_VISION_NOTE_MCP: &str = "Bu modelde görsel girdi yok; dış araç bir görüntü döndürdü, metin kısmı kullanılabilir.";
/// `image_read` on a model without image input (karar 11): an error, not a note.
pub const NO_VISION_ERROR: &str = "bu model görüntü göremiyor; görsel girdili model seç";
pub const OLD_IMAGE: &str = "[eski ekran görüntüsü kaldırıldı]";
/// A conversation sends at most this many screen images in full.
pub const KEEP_IMAGES: usize = 2;
/// Part type of the reference in the session record (never sent to a server as it is).
pub const IMAGE_PART: &str = "orkestra_image";
const IMAGE_MAX_BYTES: u64 = 20 * 1024 * 1024;
/// The tool list is read again after this time (the feature switch itself is asked on every request).
const CACHE_TTL: Duration = Duration::from_secs(30);

/// Registry id -> tool name: every character outside `[A-Za-z0-9_-]` (the dots) becomes `_`.
pub fn tool_name_of(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).take(TOOL_NAME_MAX).collect()
}

/// Tool name -> registry id, looked up in the core's `pc.` ids (an underscore can be a dot or part of a word).
/// A command id that becomes a tool: `pc.*` and `browser.*`, never an internal one (`browser._page_url`).
fn is_tool_id(id: &str) -> bool {
    match id.split_once('.') {
        Some(("pc", _)) => true,
        Some(("browser", rest)) => !rest.starts_with('_'),
        _ => false,
    }
}

pub fn resolve_tool_name(name: &str, ids: &[String]) -> Option<String> {
    ids.iter().find(|id| is_tool_id(id) && tool_name_of(id) == name).cloned()
}

/// Session id from the session folder (`<time>_<id>`), cleaned; `oturum` when there is none.
pub fn session_id_of(session_dir: &Path) -> String {
    let stem = session_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let id = stem.rsplit_once('_').map(|(_, i)| i).unwrap_or(&stem);
    let clean: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || "-_.:".contains(*c)).take(60).collect();
    if clean.is_empty() { "oturum".to_string() } else { clean }
}

/// Caller name from the session folder (`<time>_<id>`): `agent:orkestra-<id>`.
pub fn actor_of(session_dir: &Path) -> String {
    format!("agent:orkestra-{}", session_id_of(session_dir))
}

#[derive(Default)]
pub struct PcCache {
    at: Option<Instant>,
    /// (hands on, browser on) when the list was read.
    on: (bool, bool),
    /// (command id, tool definition in OpenAI function format)
    tools: Vec<(String, Value)>,
}

/// (hands on, browser on). Any failure counts as off.
fn features_on(core: &Core) -> (bool, bool) {
    match core.invoke("feature.list", json!({}), SMALL_TIMEOUT_S) {
        Ok(v) => {
            let on = |n: &str| v["features"].as_array().is_some_and(|l| l.iter().any(|f| f["name"] == n && f["enabled"] == true));
            (on("hands"), on("browser"))
        }
        Err(_) => (false, false),
    }
}

/// `pc.` command ids. `feature.list` has only the pattern `pc.*` and `command.search` is a fuzzy search with a
/// limit; `guide.render` with topic `pc` lists exactly the commands of that domain (hidden while the feature is off).
fn list_ids(core: &Core, topic: &str) -> Vec<String> {
    let Ok(g) = core.invoke("guide.render", json!({ "topic": topic, "lang": "en" }), SMALL_TIMEOUT_S) else { return Vec::new() };
    let mut ids: Vec<String> = g["markdown"]
        .as_str()
        .unwrap_or("")
        .lines()
        .filter_map(|l| l.strip_prefix("## `"))
        .filter_map(|l| l.split('`').next())
        .filter(|id| is_tool_id(id) && id.starts_with(&format!("{topic}.")))
        .map(str::to_string)
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

fn build_tools(core: &Core, hands: bool, browser: bool) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = Vec::new();
    let mut ids = Vec::new();
    if hands {
        ids.extend(list_ids(core, "pc"));
    }
    if browser {
        ids.extend(list_ids(core, "browser"));
    }
    for id in ids {
        let Ok(d) = core.invoke("command.describe", json!({ "id": id, "lang": "en" }), SMALL_TIMEOUT_S) else { continue };
        let mut schema = d["params"].clone();
        if !schema.is_object() {
            schema = json!({ "type": "object" });
        }
        if schema.get("type").is_none() {
            schema["type"] = json!("object");
        }
        let description = [d["summary"].as_str(), d["when_to_use"].as_str()].iter().flatten().map(|t| t.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
        let name = tool_name_of(&id);
        if out.iter().any(|(_, t)| t["function"]["name"] == name) {
            continue;
        }
        out.push((id.clone(), json!({ "type": "function", "function": { "name": name, "description": format!("{description} (Orkestra command {id}.)"), "parameters": schema } })));
    }
    out
}

/// Tool list of the current state: empty while both the `hands` and the `browser` feature are off or the core is out of reach.
fn current(ctx: &ToolCtx) -> Vec<(String, Value)> {
    if ctx.core.port.is_none() {
        *ctx.pc.lock().unwrap() = PcCache::default();
        return Vec::new();
    }
    let on = features_on(&ctx.core);
    if !on.0 && !on.1 {
        *ctx.pc.lock().unwrap() = PcCache::default();
        return Vec::new();
    }
    {
        let c = ctx.pc.lock().unwrap();
        if c.on == on && c.at.is_some_and(|t| t.elapsed() < CACHE_TTL) && !c.tools.is_empty() {
            return c.tools.clone();
        }
    }
    let tools = build_tools(&ctx.core, on.0, on.1);
    *ctx.pc.lock().unwrap() = PcCache { at: Some(Instant::now()), on, tools: tools.clone() };
    tools
}

/// The `pc_*` and `browser_*` function schemas to add to the agent's own tools (empty while the features are off).
pub fn pc_schemas(ctx: &ToolCtx) -> Vec<Value> {
    current(ctx).into_iter().map(|(_, t)| t).collect()
}

/// The `image` object of a command answer: at the top, or under `screenshot` (`pc.batch`, `browser.batch`).
fn find_image(v: &Value) -> Option<&Value> {
    [&v["image"], &v["screenshot"]["image"]].into_iter().find(|i| i.is_object() && i["path"].as_str().is_some_and(|p| !p.is_empty()))
}

/// Image file extension of a MIME type (png, jpg, gif, webp; unknown types are png).
pub fn ext_of_mime(mime: &str) -> &'static str {
    match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    }
}

/// MIME type of an image file extension (the reverse of `ext_of_mime`).
pub fn mime_of_ext(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "image/png",
    }
}

/// A fresh path in the session's `images` folder.
fn next_image_path(ctx: &ToolCtx, call_id: &str, ext: &str) -> Result<std::path::PathBuf, String> {
    let dir = ctx.session_dir.join("images");
    std::fs::create_dir_all(&dir).map_err(|e| format!("klasör açılamadı: {e}"))?;
    let n = ctx.spill_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let safe: String = call_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(40).collect();
    Ok(dir.join(format!("{n:03}-{safe}.{ext}")))
}

/// Queue an image of this turn's tool call for the user message that follows the tool messages.
fn queue_image(ctx: &ToolCtx, call_id: &str, path: std::path::PathBuf) {
    ctx.images.lock().unwrap().entry(call_id.to_string()).or_default().push(path);
}

/// Copy the core's PNG into the session folder (the core deletes its files after `hands.image_keep_s`).
fn keep_image(ctx: &ToolCtx, call_id: &str, path: &str) -> Result<std::path::PathBuf, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("dosya okunamadı: {e}"))?;
    if meta.len() > IMAGE_MAX_BYTES {
        return Err(format!("dosya {} MB; sınır {} MB", meta.len() / (1024 * 1024), IMAGE_MAX_BYTES / (1024 * 1024)));
    }
    let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp")).unwrap_or_else(|| "png".into());
    let dest = next_image_path(ctx, call_id, &ext)?;
    std::fs::copy(path, &dest).map_err(|e| format!("dosya kopyalanamadı: {e}"))?;
    Ok(dest)
}

/// Image bytes (an external tool's image item) -> the session folder and the turn's image queue.
pub fn keep_bytes(ctx: &ToolCtx, call_id: &str, bytes: &[u8], ext: &str) -> Result<(), String> {
    let dest = next_image_path(ctx, call_id, ext)?;
    std::fs::write(&dest, bytes).map_err(|e| format!("dosya yazılamadı: {e}"))?;
    queue_image(ctx, call_id, dest);
    Ok(())
}

/// `image_read {path}` (karar 11): the file goes to the model as an image part of the next user message. A model
/// without image input gets an error (the text path of the other tools keeps working). The agent has no image
/// decoder, so it cannot shrink: a file over the long edge limit (`limit_edge`, from the core's
/// `hands.image_long_edge`; 0 or unknown = none) is REFUSED with the sizes, not passed on.
pub fn image_read(ctx: &ToolCtx, call_id: &str, path: &Path, limit_edge: u64) -> Result<String, String> {
    if !ctx.model.vision {
        return Err(NO_VISION_ERROR.into());
    }
    let meta = std::fs::metadata(path).map_err(|e| format!("{} okunamadı: {e}", crate::util::show(path)))?;
    if !meta.is_file() {
        return Err(format!("{} bir dosya değil", crate::util::show(path)));
    }
    if meta.len() > IMAGE_MAX_BYTES {
        return Err(format!("dosya {} MB; sınır {} MB", meta.len() / (1024 * 1024), IMAGE_MAX_BYTES / (1024 * 1024)));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{} okunamadı: {e}", crate::util::show(path)))?;
    let Some((kind, dims)) = crate::util::image_info(&bytes) else {
        return Err("dosya png, jpeg, gif ya da webp görüntüsü değil".into());
    };
    if let Some((w, h)) = dims {
        if limit_edge > 0 && u64::from(w.max(h)) > limit_edge {
            return Err(format!("görüntü {w}x{h} piksel; uzun kenar sınırı {limit_edge} (ayar hands.image_long_edge). Ajan görüntüyü küçültemez: küçültülmüş bir dosya ver"));
        }
    }
    keep_bytes(ctx, call_id, &bytes, kind)?;
    let size = dims.map(|(w, h)| format!("{w}x{h} piksel, ")).unwrap_or_default();
    Ok(format!("görüntü eklendi: {} ({size}{} bayt); bir sonraki iletide gelir", crate::util::show(path), bytes.len()))
}

/// One `pc_*` or `browser_*` call: runs the command in the core as this agent (no question of its own here).
pub fn run_pc(ctx: &ToolCtx, call_id: &str, name: &str, args: &Value) -> Result<String, String> {
    let tools = current(ctx);
    let ids: Vec<String> = tools.iter().map(|(id, _)| id.clone()).collect();
    let Some(id) = resolve_tool_name(name, &ids) else { return Err(format!("bilinmeyen araç: {name}")) };
    let r = ctx.core.invoke_as(&id, args.clone(), GATE_TIMEOUT_S, &ctx.actor)?;
    let mut text = serde_json::to_string(&r).unwrap_or_default();
    if let Some(img) = find_image(&r) {
        let path = img["path"].as_str().unwrap_or("");
        if ctx.model.vision {
            match keep_image(ctx, call_id, path) {
                Ok(copy) => queue_image(ctx, call_id, copy),
                Err(why) => text = format!("Görüntü eklenemedi: {why}.\n{text}"),
            }
        } else {
            let note = if name.starts_with(BROWSER_PREFIX) { NO_VISION_NOTE_BROWSER } else { NO_VISION_NOTE };
            text = format!("{note}\n{text}");
        }
    }
    Ok(text)
}

/// The user message that carries this turn's images (in tool call order), or None.
pub fn image_message<'a>(ctx: &ToolCtx, call_ids: impl Iterator<Item = &'a str>) -> Option<Value> {
    let mut map = ctx.images.lock().unwrap();
    let mut parts: Vec<Value> = Vec::new();
    for id in call_ids {
        for p in map.remove(id).into_iter().flatten() {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("png");
            parts.push(json!({ "type": IMAGE_PART, "path": p.display().to_string(), "mime": mime_of_ext(ext) }));
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut content = vec![json!({ "type": "text", "text": "Görüntü (az önceki pc_*, browser_*, image_read ya da dış araç çağrısının sonucu):" })];
    content.extend(parts);
    Some(json!({ "role": "user", "content": content }))
}

/// The messages as they go to the model: the newest `KEEP_IMAGES` image references become `image_url`
/// parts (data address), every older one the text `OLD_IMAGE`; without vision all become text. A message
/// whose parts are all text goes as one plain string.
pub fn expand_images(msgs: &[Value], vision: bool) -> Vec<Value> {
    let mut out = msgs.to_vec();
    let mut seen = 0usize;
    for m in out.iter_mut().rev() {
        let Some(parts) = m["content"].as_array_mut() else { continue };
        let mut touched = false;
        for p in parts.iter_mut().rev() {
            if p["type"] != IMAGE_PART {
                continue;
            }
            touched = true;
            seen += 1;
            *p = if vision && seen <= KEEP_IMAGES {
                match std::fs::read(p["path"].as_str().unwrap_or("")) {
                    Ok(bytes) => {
                        let mime = p["mime"].as_str().filter(|m| m.starts_with("image/")).unwrap_or("image/png");
                        json!({ "type": "image_url", "image_url": { "url": format!("data:{mime};base64,{}", crate::util::base64(&bytes)) } })
                    },
                    Err(_) => json!({ "type": "text", "text": "[ekran görüntüsü dosyası okunamadı]" }),
                }
            } else {
                json!({ "type": "text", "text": OLD_IMAGE })
            };
        }
        if touched && m["content"].as_array().is_some_and(|a| a.iter().all(|p| p["type"] == "text")) {
            let joined: Vec<&str> = m["content"].as_array().unwrap().iter().filter_map(|p| p["text"].as_str()).collect();
            m["content"] = json!(joined.join("\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        // (command id, tool name): written before running.
        let table = [
            ("pc.screenshot", "pc_screenshot"),
            ("pc.zoom", "pc_zoom"),
            ("pc.tree", "pc_tree"),
            ("pc.element.set_value", "pc_element_set_value"),
            ("pc.element.invoke", "pc_element_invoke"),
            ("pc.window.move", "pc_window_move"),
            ("pc.registry.read", "pc_registry_read"),
            ("pc.clipboard.get_text", "pc_clipboard_get_text"),
            ("pc.batch", "pc_batch"),
        ];
        let ids: Vec<String> = table.iter().map(|(i, _)| i.to_string()).collect();
        for (id, name) in table {
            assert_eq!(tool_name_of(id), name);
            assert_eq!(resolve_tool_name(name, &ids).as_deref(), Some(id));
        }
        assert_eq!(resolve_tool_name("read", &["pc.read".to_string()]), None);
        assert_eq!(resolve_tool_name("pc_nope", &ids), None);
    }

    #[test]
    fn browser_names_round_trip_and_the_internal_command_is_no_tool() {
        let table = [("browser.click", "browser_click"), ("browser.tab.new", "browser_tab_new"), ("browser.network.body", "browser_network_body"), ("browser.cookies.get", "browser_cookies_get"), ("browser.screenshot", "browser_screenshot")];
        let ids: Vec<String> = table.iter().map(|(i, _)| i.to_string()).collect();
        for (id, name) in table {
            assert_eq!(tool_name_of(id), name);
            assert_eq!(resolve_tool_name(name, &ids).as_deref(), Some(id));
        }
        assert!(!is_tool_id("browser._page_url"));
        assert_eq!(resolve_tool_name("browser__page_url", &["browser._page_url".to_string()]), None);
        assert_eq!(resolve_tool_name("browser_nope", &ids), None);
    }

    #[test]
    fn actor_comes_from_the_session_folder() {
        assert_eq!(actor_of(Path::new("C:/x/2026-12-20T10-11-12-345Z_abc123def456")), "agent:orkestra-abc123def456");
        assert_eq!(actor_of(Path::new("")), "agent:orkestra-oturum");
    }

    #[test]
    fn a_jpeg_goes_out_as_image_jpeg() {
        let dir = std::env::temp_dir().join(format!("oa-hands-jpg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.jpg");
        std::fs::write(&p, [0xff, 0xd8, 0xff, 0xe0, 1, 2, 3]).unwrap();
        let msgs = vec![json!({ "role": "user", "content": [ { "type": "text", "text": "g" }, { "type": IMAGE_PART, "path": p.display().to_string(), "mime": mime_of_ext("jpg") } ] })];
        let out = expand_images(&msgs, true);
        assert!(out[0]["content"][1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/jpeg;base64,/9j/"), "{}", out[0]);
        assert_eq!((ext_of_mime("image/jpeg"), ext_of_mime("image/webp"), ext_of_mime("x/y"), mime_of_ext("JPEG")), ("jpg", "webp", "png", "image/jpeg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_newest_two_images_stay_whole() {
        let dir = std::env::temp_dir().join(format!("oa-hands-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut msgs = vec![json!({ "role": "user", "content": "başla" })];
        for i in 0..3 {
            let p = dir.join(format!("{i}.png"));
            std::fs::write(&p, [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, i as u8]).unwrap();
            msgs.push(json!({ "role": "user", "content": [ { "type": "text", "text": "görüntü" }, { "type": IMAGE_PART, "path": p.display().to_string() } ] }));
        }
        let out = expand_images(&msgs, true);
        // Oldest (index 1) is text only, so its content became one string.
        assert_eq!(out[1]["content"], format!("görüntü\n{OLD_IMAGE}"));
        for k in [2, 3] {
            let url = out[k]["content"][1]["image_url"]["url"].as_str().unwrap();
            assert!(url.starts_with("data:image/png;base64,iVBORw0KGgo"), "{url}");
        }
        // Without vision every image is text.
        let none = expand_images(&msgs, false);
        assert!(none.iter().all(|m| !m.to_string().contains("image_url")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
