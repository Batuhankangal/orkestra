//! Adım 5a (MIMARI §13.7, karar 11): restricted folders. Handlers of registry/commands/guard.toml.
//!
//! `agent.tool.check` is what a session's tool hook calls before every tool (claude PreToolUse
//! → `orkestra tool-check`). Decision order (INT-007, karar 6): restricted folder (when the
//! feature is on) → control level. At level `kritik` a tool call on the critical list
//! (`registry/critical.toml`) waits for the user's approval; at every other level the list is
//! not read. The level is read on every call, so a switch between `kritik` and `tam` is live.
//! The restricted folder list is `permission.restricted_folders` (empty by default). The match itself (`orkestra_core::restricted_hits`) is shared with the core's own
//! check of path params (`Core::check_permission`), so a hook and a registry command follow one
//! rule. The answer is never remembered and never an error (bağlayıcı kural 3): approval →
//! `allow`, refusal or timeout → `deny`.

use crate::commands::Daemon;
use orkestra_core::{CoreBuilder, TOOL_CHECK_COMMAND};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    b.handler(TOOL_CHECK_COMMAND, move |ctx, p| {
        let d = d.clone();
        async move {
            let core = ctx.core.clone();
            let tool: String = p.get("tool").and_then(Value::as_str).unwrap_or("").chars().take(120).collect();
            let mut paths: Vec<String> = p
                .get("paths")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_string).collect())
                .unwrap_or_default();
            let cwd = p.get("cwd").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_string);
            let answer = |decision: &str, restricted: &[String], reason: String, paths: &[String]| {
                json!({ "decision": decision, "restricted": restricted, "reason": reason, "tool": tool, "paths": paths })
            };
            // A relative path is read against cwd, else against the caller's terminal folder.
            let base: Option<PathBuf> = cwd
                .as_deref()
                .map(PathBuf::from)
                .filter(|c| c.is_absolute())
                .or_else(|| ctx.actor.terminal().and_then(|t| d.pty.get(t).ok()).map(|i| PathBuf::from(i.cwd)));
            if paths.is_empty() {
                if let Some(c) = cwd.clone().or_else(|| base.as_ref().map(|b| b.display().to_string())) {
                    paths.push(c);
                }
            }
            // Karar 6 (phase 1 invisibility) on disk: a debate member, reviewer or advisor never
            // touches Orkestra's data folder (the database holds the hidden opinions) except its
            // own task folder. No approval is asked; this holds with an empty restricted list.
            if let Some(meta) = ctx.actor.terminal().map(|t| d.meta_of(t)).filter(|m| m.role.is_some()) {
                let home = vec![core.home.display().to_string()];
                let mut own: Vec<String> = meta.own_dir.clone().into_iter().collect();
                // A debate opened without a folder works in `debate-work/<id>` under the data
                // folder: that working folder is the member's own too (it holds no opinion).
                if let Some(c) = base.as_ref().map(|b| b.display().to_string()) {
                    let work = vec![core.home.join("debate-work").display().to_string()];
                    if !orkestra_core::restricted_hits(&work, &[c.clone()], None).is_empty() {
                        own.push(c);
                    }
                }
                let (p3, b3) = (paths.clone(), base.clone());
                let outside_own = tokio::task::spawn_blocking(move || {
                    p3.iter().any(|p| {
                        let one = [p.clone()];
                        !orkestra_core::restricted_hits(&home, &one, b3.as_deref()).is_empty()
                            && orkestra_core::restricted_hits(&own, &one, b3.as_deref()).is_empty()
                    })
                })
                .await
                .unwrap_or(true);
                if outside_own {
                    let rule = vec![core.home.display().to_string()];
                    return Ok(answer("deny", &rule, core.text("guard.role_home_denied"), &paths));
                }
            }
            let rules = core.restricted_rules();
            let is_agent = ctx.actor.is_agent();
            // The user's own call is not affected (karar 11).
            let hits = if rules.is_empty() || !is_agent {
                Vec::new()
            } else {
                let (r2, p2, b2) = (rules.clone(), paths.clone(), base.clone());
                // Path resolution touches the disk (links): off the async workers.
                tokio::task::spawn_blocking(move || orkestra_core::restricted_hits(&r2, &p2, b2.as_deref())).await.unwrap_or_default()
            };
            if !hits.is_empty() {
                // Every time, in every control level; nothing is remembered.
                return match core.request_approval(TOOL_CHECK_COMMAND, &p, &ctx.actor).await {
                    Ok(()) => Ok(answer("allow", &hits, core.text("guard.allowed").replace("{rules}", &hits.join("; ")), &paths)),
                    Err(e) => {
                        let why = if e.code == "denied" { core.text("guard.denied") } else { format!("{} ({})", core.text("guard.denied"), e.message) };
                        Ok(answer("deny", &hits, why.replace("{rules}", &hits.join("; ")), &paths))
                    }
                };
            }
            // INT-007: the control level. Only an agent's call is looked at, and only at `kritik`.
            if is_agent {
                let terminal = ctx.actor.terminal();
                let level = core.control_level(None, terminal);
                if level == "kritik" {
                    let command: Option<String> = p.get("command").and_then(Value::as_str).filter(|c| !c.trim().is_empty()).map(str::to_string);
                    let program = terminal.and_then(|t| d.meta_of(t).agent).and_then(|a| d.find_agent(&a).ok());
                    let launch = program.and_then(|def| def.launch);
                    let resolved: Vec<String> = paths
                        .iter()
                        .map(|x| {
                            let pb = PathBuf::from(x);
                            let full = if pb.is_absolute() { pb } else { base.clone().map(|b| b.join(&pb)).unwrap_or(pb) };
                            full.display().to_string().replace('\\', "/")
                        })
                        .collect();
                    let hit = classify(&core, launch.as_ref(), &tool, command.as_deref(), &p, &resolved);
                    return match hit {
                        None => Ok(answer("none", &[], core.text("guard.critical_none"), &paths)),
                        Some(h) => {
                            let lang = core.lang();
                            let cat_title = core.critical.categories.iter().find(|c| c.id == h.category).map(|c| c.title.get(lang).to_string()).unwrap_or_else(|| h.category.clone());
                            let card = json!({
                                "tool": tool, "command": command, "paths": resolved, "cwd": cwd,
                                "rule": h.rule_id, "rule_title": h.title.get(lang), "category": h.category, "category_title": cat_title,
                                "matched": h.matched,
                            });
                            let fill = |t: String| t.replace("{category}", &cat_title).replace("{rule}", &h.rule_id);
                            let mut r = match core.request_approval(TOOL_CHECK_COMMAND, &card, &ctx.actor).await {
                                Ok(()) => answer("allow", &[], fill(core.text("guard.critical_asked")), &paths),
                                Err(_) => answer("deny", &[], fill(core.text("guard.critical_denied")), &paths),
                            };
                            r["critical"] = json!({ "rule": h.rule_id, "category": h.category, "matched": h.matched });
                            Ok(r)
                        }
                    };
                }
            }
            let why = if rules.is_empty() { "guard.none_empty" } else if !is_agent { "guard.none_user" } else { "guard.none_outside" };
            Ok(answer("none", &[], core.text(why), &paths))
        }
    });
}

/// Which part of a tool call the critical list looks at (INT-007, karar 5). A tool that carries a
/// command is a shell tool (`shell_tools` of the definition names them; without the list any
/// tool with a command is one); a file writing tool (`file_write_tools`) is looked at by its
/// paths; every other tool is looked at by its name (a connector tool, or the user's own `tool:`
/// rule). Tool names are data of the program definition, not code.
fn classify(core: &orkestra_core::Core, launch: Option<&crate::agents::LaunchDef>, tool: &str, command: Option<&str>, _p: &Value, paths: &[String]) -> Option<orkestra_core::critical::CriticalHit> {
    let shell_names: &[String] = launch.map(|l| l.shell_tools.as_slice()).unwrap_or(&[]);
    let file_names: &[String] = launch.map(|l| l.file_write_tools.as_slice()).unwrap_or(&[]);
    if let Some(c) = command {
        if shell_names.is_empty() || shell_names.iter().any(|n| n == tool) {
            return core.critical_check("shell", c);
        }
    }
    if file_names.iter().any(|n| n == tool) {
        return paths.iter().find_map(|x| core.critical_check("file", x));
    }
    // INT-008 küçük kusur (a): Orkestra'nın kendi MCP araçları (`mcp__orkestra__pc_*`, `browser_*`, `ask_*`, `task_*`) bağlantı aracı DEĞİLDİR.
    // Genel bağlantı kuralı (`gonderim.baglanti-sil` ve ailesi) bu adlara "delete/clear/send" sözcüğüyle takılıp kullanıcıya yanlış başlık
    // gösteriyordu. Aracın komutu çekirdekte kendi kuralıyla denetlenir (ekran kuralları: `silme.tarayici-tum-cerez-depolama` gibi).
    if is_own_tool(tool) {
        return None;
    }
    core.critical_check("connector", tool)
}

/// `mcp__orkestra__<ad>`: Orkestra'nın kendi ajan kapısının `pc_*`, `browser_*`, `image_*`, `pdf_*`, `ask_*` ve `task_*` araçları. Kapının sabit araçları
/// (`orkestra_invoke` ...) bu listede değildir; onların komutu da çekirdekte denetlenir ama adları bağlantı kuralına zaten takılmaz.
pub fn is_own_tool(tool: &str) -> bool {
    let Some(rest) = tool.strip_prefix("mcp__orkestra__") else { return false };
    ["pc_", "browser_", "image_", "pdf_", "ask_", "task_"].iter().any(|p| rest.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::is_own_tool;

    #[test]
    fn only_orkestras_own_families_are_own_tools() {
        for t in ["mcp__orkestra__browser_cookies_delete", "mcp__orkestra__pc_clipboard_clear", "mcp__orkestra__ask_user", "mcp__orkestra__task_clear", "mcp__orkestra__browser_upload", "mcp__orkestra__image_models_remove", "mcp__orkestra__pdf_pages_delete"] {
            assert!(is_own_tool(t), "{t}");
        }
        // The fixed tools of the door, other servers and look-alikes are not.
        for t in ["mcp__orkestra__orkestra_invoke", "mcp__orkestrax__browser_cookies_delete", "mcp__other__browser_cookies_delete", "mcp__claude_ai_Google_Drive__trash_file", "browser_cookies_delete", "mcp__orkestra__"] {
            assert!(!is_own_tool(t), "{t}");
        }
    }
}
