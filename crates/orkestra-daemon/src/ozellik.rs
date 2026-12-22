//! INT-006 (MIMARI §14): feature switches, presets, installed programs and the program
//! resolver. A feature is on when its switch setting is true (registry/features.toml); the core
//! refuses the commands of a feature that is off (`Core::check_feature`). This module turns
//! features on and off (stopping their running work first), applies and undoes presets and
//! finds the agent programs installed on this computer.

use crate::agents::AgentDef;
use crate::commands::Daemon;
use orkestra_core::{Actor, CmdError, Core, CoreBuilder, Door, FeatureSpec, PresetSpec, Text};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str)
}

/// (definition, resolved path) of every valid definition whose program is found on this
/// computer, in definition-name order.
pub fn installed_programs(d: &Daemon) -> Vec<(AgentDef, String)> {
    d.agent_defs()
        .into_iter()
        .filter(|(_, err)| err.is_none())
        .filter_map(|(def, _)| {
            let opts = orkestra_pty::OpenOptions { program: Some(def.program.clone()), ..Default::default() };
            orkestra_pty::resolve_program(&opts).ok().map(|(path, _)| (def, path))
        })
        .collect()
}

/// The program a launch uses (INT-006, karar 5, 6): the given name, else the setting `key`
/// (scope value, then global), else the first program installed on this computer. No program
/// installed → `no_program` with the install addresses from the definitions.
pub fn resolve_program(core: &Core, d: &Daemon, given: Option<&str>, key: &str, scope: Option<&str>) -> Result<String, CmdError> {
    if let Some(g) = given.map(str::trim).filter(|g| !g.is_empty()) {
        return Ok(g.to_string());
    }
    if let Some(v) = core.setting(key, scope).as_str().map(str::trim).filter(|v| !v.is_empty()) {
        return Ok(v.to_string());
    }
    if let Some((def, _)) = installed_programs(d).into_iter().next() {
        return Ok(def.name);
    }
    Err(no_program(core, d))
}

/// `no_program`: no agent program is installed; the message lists the install addresses.
pub fn no_program(core: &Core, d: &Daemon) -> CmdError {
    let urls: Vec<String> = d.agent_defs()
        .into_iter()
        .filter_map(|(def, _)| def.install_url.map(|u| format!("{} ({})", def.title, u)))
        .collect();
    let list = if urls.is_empty() { "-".to_string() } else { urls.join("; ") };
    CmdError::new("no_program", core.text("program.none").replace("{urls}", &list).replace("{folder}", &d.agents_dir.display().to_string()))
}

/// Reads `<program> <version_args>` with a short time limit; None when it cannot be read.
fn read_version(path: &str, args: &[String]) -> Option<String> {
    let opts = orkestra_pty::OpenOptions { program: Some(path.to_string()), args: args.to_vec(), ..Default::default() };
    let (exe, full) = orkestra_pty::resolve_program(&opts).ok()?;
    let out = crate::commands::run_with_timeout(&exe, &full, std::time::Duration::from_secs(5)).ok()?;
    out.lines().map(str::trim).find(|l| !l.is_empty()).map(|l| l.chars().take(120).collect())
}

/// Why handover cannot turn on (INT-006, karar 6): it needs a second program or a second
/// account. None when it can.
pub fn handover_blocked(core: &Core, d: &Daemon) -> Option<String> {
    let installed = installed_programs(d).len();
    let accounts: i64 = core.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM accounts", [], |r| r.get(0))).unwrap_or(0);
    if installed >= 2 || accounts >= 1 {
        return None;
    }
    Some(core.text("feature.needs_second_program").replace("{n}", &installed.to_string()))
}

fn availability(core: &Core, d: &Daemon, f: &FeatureSpec) -> Option<String> {
    if f.needs_second_program { handover_blocked(core, d) } else { None }
}

fn feature_json(core: &Core, d: &Daemon, f: &FeatureSpec, lang: orkestra_core::Lang) -> Value {
    let mut v = f.describe(lang, core.feature_on(&f.name));
    let why = availability(core, d, f);
    v["available"] = json!(why.is_none());
    v["unavailable_reason"] = json!(why);
    v
}

fn find_feature<'a>(core: &'a Core, name: &str) -> Result<&'a FeatureSpec, CmdError> {
    core.features.get(name).ok_or_else(|| {
        let names: Vec<&str> = core.features.features.iter().map(|f| f.name.as_str()).collect();
        CmdError::not_found(format!("no feature named {name}; features: {}", names.join(", ")))
    })
}

/// Stops the running work of feature `name` before it turns off. Returns what was stopped.
pub(crate) async fn stop_work(core: &Arc<Core>, name: &str) -> Value {
    let sys = Actor::system();
    let mut stopped: Vec<Value> = Vec::new();
    let stop_each = |list: Value, key: &str, field: &str, cmd: &str| -> Vec<(String, Value)> {
        let mut out = Vec::new();
        for item in list[key].as_array().cloned().unwrap_or_default() {
            if let Some(id) = item[field].as_str() {
                out.push((cmd.to_string(), json!({ field: id })));
            }
        }
        out
    };
    let mut calls: Vec<(String, Value)> = Vec::new();
    match name {
        "debate" => {
            if let Ok(l) = core.invoke("debate.list", json!({}), &sys, Door::Http).await {
                calls.extend(stop_each(l, "debates", "debate_id", "debate.stop"));
            }
        }
        "review" => {
            if let Ok(l) = core.invoke("review.list", json!({}), &sys, Door::Http).await {
                calls.extend(stop_each(l, "reviews", "review_id", "review.stop"));
            }
        }
        "advisor" => {
            if let Ok(l) = core.invoke("advisor.list", json!({}), &sys, Door::Http).await {
                calls.extend(stop_each(l, "advisors", "advisor_id", "advisor.detach"));
            }
        }
        "autostart" => calls.push(("app.autostart.disable".into(), json!({}))),
        // Adım 5b: the engine process stops, every running download stops ('.part' stays).
        "local_models" => {
            calls.push(("local.stop".into(), json!({})));
            if let Ok(st) = core.invoke("local.status", json!({}), &sys, Door::Http).await {
                for p in st["pulls"].as_array().cloned().unwrap_or_default() {
                    if p["state"] == "running" {
                        if let Some(id) = p["pull_id"].as_str() {
                            calls.push(("local.pull.cancel".into(), json!({ "pull_id": id })));
                        }
                    }
                }
            }
        }
        // Adım 6: önce kontrol bırakılır (basılı düğme ve tuş, gösterge), sonra süreç durur.
        "hands" => {
            if core.feature_on("hands") {
                let _ = core.invoke("pc.release", json!({}), &sys, Door::Http).await;
            }
            if crate::eller::stop_for(core).await {
                stopped.push(json!({ "command": "hands.stop", "params": {} }));
            }
        }
        // INT-008: tarayıcı programı ve açtığı tarayıcı kapanır (kullanıcının tarayıcısına dokunulmaz).
        "browser" => {
            if crate::browser::stop_for(core).await {
                stopped.push(json!({ "command": "browser.stop", "params": {} }));
            }
        }
        // Adım 6 (MIMARI §16.2): `orkestra-media` süreci, görsel motor (`sd-server`) ve süren indirmeler durur.
        "media" => {
            if crate::media::stop_for(core).await {
                stopped.push(json!({ "command": "media.stop", "params": {} }));
            }
        }
        // INT-008: zamanlayıcı görev durur, onay bekleyen koşuların kartları iptal edilir.
        "schedule" => {
            if crate::zamanlama::stop_for(core).await {
                stopped.push(json!({ "command": "schedule.stop", "params": {} }));
            }
        }
        _ => {}
    }
    for (cmd, p) in calls {
        if core.invoke(&cmd, p.clone(), &sys, Door::Http).await.is_ok() {
            stopped.push(json!({ "command": cmd, "params": p }));
        }
    }
    json!(stopped)
}

/// Writes the switch of `f` to `on` unless it already has that value. Returns whether the
/// setting was written.
fn write_switch(core: &Core, f: &FeatureSpec, on: bool, actor: &str) -> Result<bool, CmdError> {
    if core.feature_on(&f.name) == on {
        return Ok(false);
    }
    // feature.changed comes from the settings watcher (lib.rs), once per switch write.
    core.write_setting_as(&f.switch, "", Some(&json!(on)), actor, None)?;
    Ok(true)
}

async fn enable(core: &Arc<Core>, d: &Daemon, name: &str, actor: &str) -> Result<Value, CmdError> {
    let f = find_feature(core, name)?.clone();
    if let Some(why) = availability(core, d, &f) {
        if !core.feature_on(&f.name) {
            return Err(CmdError::new("needs_second_program", why));
        }
    }
    let changed = write_switch(core, &f, true, actor)?;
    let mut note = Value::Null;
    if f.name == "autostart" {
        match core.invoke("app.autostart.enable", json!({}), &Actor::system(), Door::Http).await {
            Ok(_) => {}
            Err(e) => note = json!(e.message),
        }
    }
    Ok(json!({ "name": f.name, "enabled": true, "changed": changed, "switch": f.switch, "note": note }))
}

async fn disable(core: &Arc<Core>, name: &str, actor: &str) -> Result<Value, CmdError> {
    let f = find_feature(core, name)?.clone();
    // Work runs only while the feature is on; stop it first, then close the gate.
    let stopped = if core.feature_on(&f.name) { stop_work(core, &f.name).await } else { json!([]) };
    let changed = write_switch(core, &f, false, actor)?;
    Ok(json!({ "name": f.name, "enabled": false, "changed": changed, "switch": f.switch, "stopped": stopped }))
}

// --- presets --------------------------------------------------------------------------------

fn user_presets_dir(core: &Core) -> std::path::PathBuf {
    core.home.join("presets")
}

#[derive(serde::Deserialize, serde::Serialize)]
struct UserPreset {
    name: String,
    title: Option<String>,
    features: Vec<String>,
    #[serde(default)]
    settings: BTreeMap<String, Value>,
}

fn user_presets(core: &Core) -> Vec<PresetSpec> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(user_presets_dir(core)) else { return out };
    let mut files: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|e| e.to_str()) == Some("toml")).collect();
    files.sort();
    for f in files {
        if let Ok(p) = std::fs::read_to_string(&f).map_err(|e| e.to_string()).and_then(|t| toml::from_str::<UserPreset>(&t).map_err(|e| e.to_string())) {
            let title = p.title.clone().unwrap_or_else(|| p.name.clone());
            out.push(PresetSpec {
                name: p.name,
                title: Text { tr: title.clone(), en: title },
                summary: Text { tr: core.texts.get("preset.user_summary", orkestra_core::Lang::Tr).to_string(), en: core.texts.get("preset.user_summary", orkestra_core::Lang::En).to_string() },
                features: p.features,
                settings: p.settings,
            });
        }
    }
    out
}

fn find_preset(core: &Core, name: &str) -> Result<(PresetSpec, bool), CmdError> {
    if let Some(p) = core.features.preset(name) {
        return Ok((p.clone(), true));
    }
    user_presets(core).into_iter().find(|p| p.name == name).map(|p| (p, false)).ok_or_else(|| CmdError::not_found(format!("no preset named {name} (preset.list)")))
}

/// The writes a preset makes now: (key, to, feature) for every value that differs, and the
/// features it cannot turn on here (blocked, with the reason).
fn preset_plan(core: &Core, d: &Daemon, p: &PresetSpec) -> (Vec<(String, Value, Option<String>)>, Vec<Value>) {
    let mut writes = Vec::new();
    let mut blocked = Vec::new();
    for f in &core.features.features {
        let want = p.features.contains(&f.name);
        if want && !core.feature_on(&f.name) {
            if let Some(why) = availability(core, d, f) {
                blocked.push(json!({ "feature": f.name, "reason": why }));
                continue;
            }
        }
        if core.feature_on(&f.name) != want {
            writes.push((f.switch.clone(), json!(want), Some(f.name.clone())));
        }
    }
    for (k, v) in &p.settings {
        if &core.setting(k, None) != v {
            writes.push((k.clone(), v.clone(), None));
        }
    }
    (writes, blocked)
}

fn plan_json(core: &Core, writes: &[(String, Value, Option<String>)]) -> Vec<Value> {
    writes.iter().map(|(k, to, f)| json!({ "key": k, "from": core.setting(k, None), "to": to, "feature": f })).collect()
}

fn undo_rows(core: &Core) -> Vec<(i64, String, bool)> {
    core.store
        .with_conn(|c| {
            let mut st = c.prepare("SELECT undo_id, name, undone FROM preset_undo ORDER BY undo_id DESC LIMIT 20")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)))?;
            rows.collect()
        })
        .unwrap_or_default()
}

fn ensure_tables(core: &Core) {
    let _ = core.store.with_conn(|c| {
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS preset_undo (
                undo_id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                -- JSON object: key -> stored global value before the apply (null = no record).
                before TEXT NOT NULL,
                at TEXT NOT NULL,
                undone INTEGER NOT NULL DEFAULT 0
            );",
        )
    });
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    // INT-006, karar 6: handover needs a second program or account, by every path that turns
    // it on (feature.enable, settings.set, settings.undo, preset.apply).
    let dg = d.clone();
    b.setting_guard("handover.enabled", move |core, v| {
        if v.as_bool() == Some(true) && !core.feature_on("handover") {
            if let Some(why) = handover_blocked(core, &dg) {
                return Err(CmdError::new("needs_second_program", why));
            }
        }
        Ok(())
    });

    let dd = d.clone();
    b.sync_handler("feature.list", move |ctx, p| {
        let core = &ctx.core;
        let lang = core.lang_param(&p);
        let list: Vec<Value> = core.features.features.iter().map(|f| feature_json(core, &dd, f, lang)).collect();
        Ok(json!({ "features": list, "core": core.registry.ids().filter(|id| core.features.is_core(id)).count() }))
    });

    let dd = d.clone();
    b.handler("feature.enable", move |ctx, p| {
        let dd = dd.clone();
        async move {
            let name = s(&p, "name").unwrap_or("").to_string();
            enable(&ctx.core, &dd, &name, ctx.actor.as_str()).await
        }
    });

    b.handler("feature.disable", move |ctx, p| async move {
        let name = s(&p, "name").unwrap_or("").to_string();
        disable(&ctx.core, &name, ctx.actor.as_str()).await
    });

    b.sync_handler("preset.list", move |ctx, p| {
        let core = &ctx.core;
        ensure_tables(core);
        let lang = core.lang_param(&p);
        let mut list: Vec<Value> = core
            .features
            .presets
            .iter()
            .map(|x| json!({ "name": x.name, "title": x.title.get(lang), "summary": x.summary.get(lang), "builtin": true, "features": x.features, "settings": x.settings }))
            .collect();
        for x in user_presets(core) {
            list.push(json!({ "name": x.name, "title": x.title.get(lang), "summary": x.summary.get(lang), "builtin": false, "features": x.features, "settings": x.settings }));
        }
        let last = undo_rows(core).into_iter().find(|r| !r.2).map(|(id, name, _)| json!({ "undo_id": id, "name": name }));
        Ok(json!({ "presets": list, "last_undo": last }))
    });

    let dd = d.clone();
    b.sync_handler("preset.show", move |ctx, p| {
        let core = &ctx.core;
        let (preset, _) = find_preset(core, s(&p, "name").unwrap_or(""))?;
        let (writes, blocked) = preset_plan(core, &dd, &preset);
        Ok(json!({ "name": preset.name, "changes": plan_json(core, &writes), "blocked": blocked }))
    });

    let dd = d.clone();
    b.handler("preset.apply", move |ctx, p| {
        let dd = dd.clone();
        async move {
            let core = ctx.core.clone();
            ensure_tables(&core);
            let (preset, _) = find_preset(&core, s(&p, "name").unwrap_or(""))?;
            let (writes, blocked) = preset_plan(&core, &dd, &preset);
            let changes = plan_json(&core, &writes);
            // The stored global values before the apply, byte for byte (null = no record).
            let mut before = serde_json::Map::new();
            for (k, _, _) in &writes {
                before.insert(k.clone(), core.store.setting_value(k, "")?.unwrap_or(Value::Null));
            }
            let at = orkestra_core::now_rfc3339();
            let before_text = Value::Object(before).to_string();
            let undo_id: i64 = core.store.with_conn(|c| {
                c.execute("INSERT INTO preset_undo(name, before, at) VALUES (?1, ?2, ?3)", params![preset.name, before_text, at])?;
                Ok(c.last_insert_rowid())
            })?;
            let actor = ctx.actor.as_str().to_string();
            // Features turned off stop their work first; switches go through the feature path.
            for (k, to, feature) in &writes {
                match feature {
                    Some(f) if to == &json!(false) => {
                        disable(&core, f, &actor).await?;
                    }
                    Some(f) => {
                        enable(&core, &dd, f, &actor).await?;
                    }
                    None => {
                        core.write_setting_as(k, "", Some(to), &actor, None)?;
                    }
                }
            }
            core.emit("preset.applied", json!({ "name": preset.name, "undo_id": undo_id }));
            Ok(json!({ "name": preset.name, "changes": changes, "skipped": blocked, "undo_id": undo_id }))
        }
    });

    let dd = d.clone();
    b.handler("preset.undo", move |ctx, p| {
        let _ = &dd;
        async move {
            let core = ctx.core.clone();
            ensure_tables(&core);
            let row: Option<(i64, String, String)> = core.store.with_conn(|c| {
                let q = match p.get("undo_id").and_then(Value::as_i64) {
                    Some(id) => c.query_row("SELECT undo_id, name, before FROM preset_undo WHERE undo_id = ?1 AND undone = 0", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))),
                    None => c.query_row("SELECT undo_id, name, before FROM preset_undo WHERE undone = 0 ORDER BY undo_id DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))),
                };
                match q {
                    Ok(v) => Ok(Some(v)),
                    Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                    Err(e) => Err(e),
                }
            })?;
            let (undo_id, name, before) = row.ok_or_else(|| CmdError::not_found("there is no preset apply to undo (preset.list last_undo)"))?;
            let before: serde_json::Map<String, Value> = serde_json::from_str(&before).map_err(CmdError::internal)?;
            let actor = ctx.actor.as_str().to_string();
            let mut restored = Vec::new();
            // Turning features off first stops their work; then every key gets its old record.
            for (k, old) in &before {
                let feature = core.features.by_switch(k).cloned();
                let target_on = match old {
                    Value::Null => core.settings_schema.get(k).map(|sp| sp.default.as_bool() == Some(true)).unwrap_or(false),
                    v => v.as_bool() == Some(true),
                };
                if let Some(f) = &feature {
                    if core.feature_on(&f.name) && !target_on {
                        let _ = stop_work(&core, &f.name).await;
                    }
                }
                let new = if old.is_null() { None } else { Some(old) };
                core.write_setting_as(k, "", new, &actor, None)?;
                let _ = feature;
                restored.push(k.clone());
            }
            core.store.with_conn(|c| c.execute("UPDATE preset_undo SET undone = 1 WHERE undo_id = ?1", params![undo_id]))?;
            Ok(json!({ "undo_id": undo_id, "name": name, "restored": restored }))
        }
    });

    b.sync_handler("preset.save", move |ctx, p| {
        let core = &ctx.core;
        let name = s(&p, "name").unwrap_or("").to_string();
        if name.is_empty() || name.len() > 40 || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
            return Err(CmdError::bad_params("name must be 1-40 lower-case letters, digits or hyphens"));
        }
        if core.features.preset(&name).is_some() {
            return Err(CmdError::conflict(format!("{name} is a built-in preset; choose another name")));
        }
        let features: Vec<String> = core.features.features.iter().filter(|f| core.feature_on(&f.name)).map(|f| f.name.clone()).collect();
        let mut settings = BTreeMap::new();
        for f in core.features.features.iter().filter(|f| core.feature_on(&f.name)) {
            for k in &f.settings {
                if let Ok(Some(v)) = core.store.setting_value(k, "") {
                    settings.insert(k.clone(), v);
                }
            }
        }
        let up = UserPreset { name: name.clone(), title: s(&p, "title").map(str::to_string), features: features.clone(), settings: settings.clone() };
        let dir = user_presets_dir(core);
        std::fs::create_dir_all(&dir).map_err(CmdError::internal)?;
        let path = dir.join(format!("{name}.toml"));
        let text = toml::to_string(&up).map_err(CmdError::internal)?;
        crate::home::write_atomic(&path, text.as_bytes()).map_err(CmdError::internal)?;
        Ok(json!({ "name": name, "path": path.display().to_string().replace('\\', "/"), "features": features, "settings": settings }))
    });

    let dd = d.clone();
    b.sync_handler("agent.programs", move |ctx, p| {
        let core = &ctx.core;
        let with_version = p.get("version").and_then(Value::as_bool).unwrap_or(true);
        // Kurulumdan sonra: Windows'un kayıtlı PATH'i yeniden okunur, çekirdek yeniden başlatılmadan program bulunur.
        if p.get("refresh_path").and_then(Value::as_bool) == Some(true) {
            orkestra_pty::add_path_dirs(crate::netaddr::registry_path_dirs());
        }
        let list: Vec<Value> = dd.agent_defs()
            .into_iter()
            .map(|(def, err)| {
                let path = if err.is_none() {
                    orkestra_pty::resolve_program(&orkestra_pty::OpenOptions { program: Some(def.program.clone()), ..Default::default() }).ok().map(|r| r.0)
                } else {
                    None
                };
                let version = match (&path, &def.version_args, with_version) {
                    (Some(pth), Some(args), true) => read_version(pth, args),
                    _ => None,
                };
                // INT-007 (karar 9): the program's permission flags per control level. An empty or
                // missing table says "permission flag undefined": at the program the level then
                // holds only for Orkestra's tool check and commands.
                let flags: BTreeMap<String, Vec<String>> = def.launch.as_ref().map(|l| l.permission_args.clone()).unwrap_or_default();
                let defined = !flags.is_empty();
                json!({
                    "name": def.name, "title": def.title, "installed": path.is_some(),
                    "path": path.map(|x| x.replace('\\', "/")), "version": version, "install_url": def.install_url, "install_command": def.install_command, "error": err,
                    "permission_flag": if defined { "defined" } else { "undefined" },
                    "permission_flag_note": if defined { Value::Null } else { json!(core.text("programs.permission_undefined")) },
                    "permission_args": flags,
                    "own_ask_tool": def.own_ask_tool, "own_task_tool": def.own_task_tool,
                })
            })
            .collect();
        let installed = list.iter().filter(|x| x["installed"] == json!(true)).count();
        let default_program = resolve_program(core, &dd, None, "agent.default_program", None).ok();
        let han_program = resolve_program(core, &dd, None, "han.program", None).ok();
        Ok(json!({ "programs": list, "default_program": default_program, "han_program": han_program, "installed_count": installed }))
    });
}

/// Path helper for tests and other modules.
pub fn presets_dir(home: &Path) -> std::path::PathBuf {
    home.join("presets")
}

// --- program feature lists, upload, open link -----------------------------------------------

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FeatureRow {
    id: String,
    feature: String,
    doc: String,
    needs_from_terminal: String,
    orkestra_place: String,
    status: String,
    test: String,
    /// Repository path of the evidence file of a hand trial with the real program (gerçek-1):
    /// the file exists and names the row's id. A `calisiyor` row needs a real test or this.
    #[serde(default)]
    trial: String,
    tried_at: String,
    note: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FeatureFile {
    program: String,
    title: String,
    source: String,
    row: Vec<FeatureRow>,
}

pub const ROW_STATES: &[&str] = &["calisiyor", "calismiyor", "denenmedi"];

/// Every `agents/<program>.features.toml` (INT-006, MIMARI §14.3): (program, file json) or
/// (file name, error).
pub fn feature_files(dir: &Path) -> Vec<Result<Value, (String, String)>> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    let mut files: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".features.toml"))).collect();
    files.sort();
    for f in files {
        let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string();
        let parsed = std::fs::read_to_string(&f).map_err(|e| e.to_string()).and_then(|t| toml::from_str::<FeatureFile>(&t).map_err(|e| e.to_string()));
        match parsed {
            Err(e) => out.push(Err((name, e))),
            Ok(ff) => {
                if let Some(bad) = ff.row.iter().find(|r| !ROW_STATES.contains(&r.status.as_str())) {
                    out.push(Err((name, format!("row {}: status {} is not one of {}", bad.id, bad.status, ROW_STATES.join(", ")))));
                    continue;
                }
                let rows: Vec<Value> = ff
                    .row
                    .iter()
                    .map(|r| json!({ "id": r.id, "feature": r.feature, "doc": r.doc, "needs_from_terminal": r.needs_from_terminal, "orkestra_place": r.orkestra_place, "status": r.status, "test": r.test, "trial": r.trial, "tried_at": r.tried_at, "note": r.note }))
                    .collect();
                out.push(Ok(json!({ "program": ff.program, "title": ff.title, "source": ff.source, "rows": rows })));
            }
        }
    }
    out
}

/// Quotes a path for typing into a terminal when it has a space (Windows style).
pub fn quote_path(p: &str) -> String {
    if p.contains(' ') { format!("\"{p}\"") } else { p.to_string() }
}

pub fn register_more(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.sync_handler("agent.features", move |_ctx, p| {
        let program = s(&p, "program");
        let status = s(&p, "status");
        let mut programs = Vec::new();
        let mut errors = Vec::new();
        let mut open = 0usize;
        for f in feature_files(&dd.agents_dir) {
            match f {
                Err((name, e)) => errors.push(json!({ "file": name, "error": e })),
                Ok(mut v) => {
                    if program.is_some_and(|pr| v["program"] != json!(pr)) {
                        continue;
                    }
                    let rows = v["rows"].as_array().cloned().unwrap_or_default();
                    let count = |st: &str| rows.iter().filter(|r| r["status"] == json!(st)).count();
                    let counts = json!({ "calisiyor": count("calisiyor"), "calismiyor": count("calismiyor"), "denenmedi": count("denenmedi") });
                    open += count("calismiyor");
                    let kept: Vec<Value> = rows.into_iter().filter(|r| status.is_none_or(|st| r["status"] == json!(st))).collect();
                    v["rows"] = json!(kept);
                    v["counts"] = counts;
                    programs.push(v);
                }
            }
        }
        Ok(json!({ "programs": programs, "open_issues": open, "errors": errors }))
    });

    let dd = d.clone();
    b.sync_handler("terminal.upload", move |ctx, p| {
        use base64::Engine as _;
        let core = &ctx.core;
        let tid = p.get("terminal_id").and_then(Value::as_u64).ok_or_else(|| CmdError::bad_params("terminal_id is required"))? as u32;
        let raw = s(&p, "name").unwrap_or("");
        let name: String = Path::new(&raw.replace('\\', "/")).file_name().and_then(|n| n.to_str()).unwrap_or("").chars().filter(|c| !"<>:\"|?*".contains(*c) && !c.is_control()).collect();
        if name.is_empty() || name == "." || name == ".." {
            return Err(CmdError::bad_params("name must be a file name"));
        }
        let data = base64::engine::general_purpose::STANDARD.decode(s(&p, "data_base64").unwrap_or("").trim()).map_err(|e| CmdError::bad_params(format!("data_base64 is not base64: {e}")))?;
        if data.len() > 6_000_000 {
            return Err(CmdError::bad_params("the file is larger than 6 MB (6,000,000 bytes; base64 of it fits the 8 MiB message limit of the socket)"));
        }
        dd.pty.get(tid).map_err(|e| CmdError::not_found(e.to_string()))?;
        let dir = core.home.join("uploads").join(format!("{}-{}", orkestra_core::now_ms(), &uuid::Uuid::new_v4().simple().to_string()[..6]));
        std::fs::create_dir_all(&dir).map_err(CmdError::internal)?;
        let path = dir.join(&name);
        std::fs::write(&path, &data).map_err(CmdError::internal)?;
        let shown = path.display().to_string();
        let typed = p.get("type_path").and_then(Value::as_bool).unwrap_or(true);
        if typed {
            dd.mark_written(core, tid, &ctx.actor);
            dd.pty.write(tid, quote_path(&shown).as_bytes()).map_err(|e| CmdError::internal(e.to_string()))?;
        }
        Ok(json!({ "path": shown.replace('\\', "/"), "typed": typed, "bytes": data.len() }))
    });

    b.sync_handler("app.open_url", move |_ctx, p| {
        let url = s(&p, "url").unwrap_or("").trim().to_string();
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) || url.chars().any(|c| c.is_control() || c == '"') {
            return Err(CmdError::bad_params("only http:// and https:// addresses are opened"));
        }
        if std::env::var_os("ORKESTRA_TEST_NO_BROWSER").is_none() {
            open_in_browser(&url).map_err(CmdError::internal)?;
        }
        Ok(json!({ "opened": true, "url": url }))
    });
}

/// Opens `url` with the default browser (Windows: the URL protocol handler; no shell parses it).
fn open_in_browser(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .creation_flags(0x0800_0000)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}
