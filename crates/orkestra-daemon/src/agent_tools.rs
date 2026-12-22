//! Ajan araçları (INT-008, üçüncü yapım işi): kullanıcıya soru (`ask.*`) ve oturum görev listesi
//! (`task.*`). Özellik `agent_tools`; kapalıyken defter zaten `feature_off` verir ve ağaçta hiçbir
//! alan yazılmaz.
//!
//! Bağlayıcı kurallar:
//! - Soru kartı onay listesinin gittiği her yere gider: `ask.requested` olayı panele, uzak kapıdaki
//!   telefona (aynı arayüz) ve Telegram bağlayıcısına ulaşır; cevap `ask.answer` komutuyladır. İlk cevap
//!   geçerlidir. Süre dolarsa `timeout` hatası döner; uydurma cevap dönmez.
//! - Soru bekleyen oturumun ağaç durumu `asking` (soru bekliyor) olur.
//! - Görev listesi oturuma (terminal) bağlıdır; ağaçta düğümde `tasks` alanı (done, total, current)
//!   görünür. Oturum kapanınca liste geçmişe kalır (`task.keep_closed`, son 50 oturum).
//! - Ajan yalnız kendi oturumunun listesini yazar; cevabı yalnız kullanıcı ya da `onayla` kapsamlı
//!   eşleşmiş cihaz verir.

use crate::commands::Daemon;
use orkestra_core::{CmdError, Core, CoreBuilder, RemoteScope, now_ms};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_QUESTION: usize = 2000;
const MAX_OPTIONS: usize = 20;
const MAX_OPTION_LEN: usize = 200;
const MAX_ITEMS: usize = 100;
const MAX_ITEM_TEXT: usize = 300;
const KEEP_CLOSED: usize = 50;
const STATUSES: &[&str] = &["bekliyor", "suruyor", "bitti"];

/// Bir sorunun sonu: cevap (cevap, cevaplayan) ya da iptal (neden).
enum AskEnd {
    Answer(Value, String),
    Cancelled(String),
}

struct PendingAsk {
    info: Value,
    options: Vec<String>,
    multi: bool,
    terminal: Option<u32>,
    tx: tokio::sync::oneshot::Sender<AskEnd>,
}

#[derive(Clone, Debug)]
struct Item {
    id: String,
    text: String,
    status: String,
}

impl Item {
    fn json(&self) -> Value {
        json!({ "id": self.id, "text": self.text, "status": self.status })
    }
}

struct ClosedList {
    terminal: u32,
    title: String,
    items: Vec<Item>,
    closed_ms: u64,
}

#[derive(Default)]
struct TState {
    asks: HashMap<String, PendingAsk>,
    lists: HashMap<u32, Vec<Item>>,
    closed: VecDeque<ClosedList>,
}

/// Çekirdek tarafı: bekleyen sorular ve görev listeleri (bellekte; çekirdek kapanınca biter).
#[derive(Default)]
pub struct ToolsHub {
    st: Mutex<TState>,
    /// Sınama: `timeout_minutes` yerine milisaniye.
    pub test_timeout_ms: Mutex<Option<u64>>,
}

impl ToolsHub {
    fn st(&self) -> std::sync::MutexGuard<'_, TState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Bekleyen soru sayısı (sınama için).
    pub fn pending_asks(&self) -> usize {
        self.st().asks.len()
    }
}

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str)
}

fn clean(t: &str, n: usize) -> String {
    t.replace(['\r', '\n'], " ").trim().chars().take(n).collect()
}

// ---------------------------------------------------------------------------------------------
// Ağaç
// ---------------------------------------------------------------------------------------------

fn counts(items: &[Item]) -> (usize, usize, String) {
    let done = items.iter().filter(|i| i.status == "bitti").count();
    let current = items.iter().find(|i| i.status == "suruyor").map(|i| i.text.clone()).unwrap_or_default();
    (done, items.len(), current)
}

/// Düğüme `tasks` (biten/toplam ve süren görev) ve bekleyen soru varsa `ask` yazar, durumu `asking` yapar.
/// Özellik kapalıyken ve veri yokken hiçbir alan yazılmaz.
pub fn tree_mark(core: &Core, d: &Daemon, node: &mut Value, terminal: u32) {
    if !core.feature_on("agent_tools") {
        return;
    }
    let st = d.tools.st();
    if let Some(items) = st.lists.get(&terminal).filter(|l| !l.is_empty()) {
        let (done, total, current) = counts(items);
        node["tasks"] = json!({ "done": done, "total": total, "current": current });
    }
    let mut asks: Vec<&PendingAsk> = st.asks.values().filter(|a| a.terminal == Some(terminal)).collect();
    asks.sort_by_key(|a| a.info["at_ms"].as_u64().unwrap_or(0));
    if let Some(first) = asks.first() {
        node["ask"] = json!({ "ask_id": first.info["ask_id"], "question": first.info["question"], "count": asks.len() });
        if !matches!(node["state"].as_str(), Some("done" | "closed" | "error")) {
            node["state"] = json!("asking");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Soru
// ---------------------------------------------------------------------------------------------

/// Soru kartı kapanırken (cevap, süre, iptal, istemci düşmesi) kaydı siler ve `ask.resolved` yollar.
struct AskGuard {
    core: Arc<Core>,
    d: Arc<Daemon>,
    id: String,
    reason: &'static str,
}

impl Drop for AskGuard {
    fn drop(&mut self) {
        let removed = self.d.tools.st().asks.remove(&self.id).is_some();
        if removed {
            self.core.emit("ask.resolved", json!({ "ask_id": self.id, "answered": false, "reason": "cancelled" }));
        } else {
            // Cevaplanmış ya da süre dolmuş: olay zaten yollandı (`reason` yalnız hata ayıklama için).
            let _ = self.reason;
        }
    }
}

async fn ask_user(ctx: &orkestra_core::Ctx, d: &Arc<Daemon>, p: Value) -> Result<Value, CmdError> {
    let core = ctx.core.clone();
    let question = clean(s(&p, "question").unwrap_or(""), MAX_QUESTION);
    if question.is_empty() {
        return Err(CmdError::bad_params("question is required"));
    }
    let mut options: Vec<String> = Vec::new();
    if let Some(a) = p.get("options") {
        let arr = a.as_array().ok_or_else(|| CmdError::bad_params("options must be a list of texts"))?;
        if arr.len() > MAX_OPTIONS {
            return Err(CmdError::bad_params(format!("at most {MAX_OPTIONS} options")));
        }
        for o in arr {
            let t = clean(o.as_str().ok_or_else(|| CmdError::bad_params("options must be a list of texts"))?, MAX_OPTION_LEN);
            if t.is_empty() || t.contains(';') {
                return Err(CmdError::bad_params("an option must be non-empty text without ';'"));
            }
            if options.contains(&t) {
                return Err(CmdError::bad_params(format!("option '{t}' is given twice")));
            }
            options.push(t);
        }
    }
    let multi = p.get("multi").and_then(Value::as_bool).unwrap_or(false) && !options.is_empty();
    let terminal = session_of(ctx, &p)?;
    let default_min = core.setting("ask.timeout_minutes", None).as_u64().unwrap_or(30).max(1);
    let minutes = p.get("timeout_minutes").and_then(Value::as_u64).unwrap_or(default_min).clamp(1, 1440);
    let wait = match *d.tools.test_timeout_ms.lock().unwrap_or_else(|e| e.into_inner()) {
        Some(ms) => Duration::from_millis(ms),
        None => Duration::from_secs(minutes * 60),
    };
    let ask_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let at_ms = now_ms();
    let session = terminal.and_then(|t| d.pty.get(t).ok()).map(|i| i.title).unwrap_or_default();
    let info = json!({
        "ask_id": ask_id,
        "question": question,
        "options": options,
        "multi": multi,
        "terminal_id": terminal,
        "session": session,
        "actor": ctx.actor.as_str(),
        "at": orkestra_core::now_rfc3339(),
        "at_ms": at_ms,
        "expires_ms": at_ms + wait.as_millis() as u64,
    });
    let (tx, rx) = tokio::sync::oneshot::channel();
    d.tools.st().asks.insert(ask_id.clone(), PendingAsk { info: info.clone(), options, multi, terminal, tx });
    let _guard = AskGuard { core: core.clone(), d: d.clone(), id: ask_id.clone(), reason: "end" };
    core.emit("ask.requested", info.clone());
    let res = tokio::time::timeout(wait, rx).await;
    match res {
        Ok(Ok(AskEnd::Answer(answer, by))) => Ok(json!({ "ask_id": ask_id, "answer": answer, "answered_by": by, "asked_at": info["at"] })),
        Ok(Ok(AskEnd::Cancelled(why))) => Err(CmdError::new("cancelled", why)),
        Ok(Err(_)) => Err(CmdError::new("cancelled", "the question was cancelled")),
        Err(_) => {
            // Süre doldu: kayıt silinir, olay bir kez yollanır; uydurma cevap dönmez.
            let removed = d.tools.st().asks.remove(&ask_id).is_some();
            if removed {
                core.emit("ask.resolved", json!({ "ask_id": ask_id, "answered": false, "reason": "timeout" }));
            }
            Err(CmdError::new("timeout", format!("the user did not answer within {} s", wait.as_secs().max(1))))
        }
    }
}

/// `answer` değeri seçeneklere göre denetlenir ve kaydedilecek biçime çevrilir.
fn check_answer(options: &[String], multi: bool, answer: &Value) -> Result<Value, CmdError> {
    if options.is_empty() {
        let t = answer.as_str().ok_or_else(|| CmdError::bad_params("answer must be text for a question without options"))?;
        let t = t.trim();
        if t.is_empty() {
            return Err(CmdError::bad_params("answer is empty"));
        }
        return Ok(json!(t.chars().take(MAX_QUESTION * 2).collect::<String>()));
    }
    let picked: Vec<String> = match answer {
        Value::String(t) if multi => t.split(';').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
        Value::String(t) => vec![t.trim().to_string()],
        Value::Array(a) => a.iter().filter_map(Value::as_str).map(|x| x.trim().to_string()).collect(),
        _ => return Err(CmdError::bad_params("answer must be one of the options")),
    };
    if picked.is_empty() {
        return Err(CmdError::bad_params("answer is empty"));
    }
    if !multi && picked.len() != 1 {
        return Err(CmdError::bad_params("choose exactly one option"));
    }
    for x in &picked {
        if !options.contains(x) {
            return Err(CmdError::bad_params(format!("'{x}' is not one of the options: {}", options.join("; "))));
        }
    }
    Ok(if multi { json!(picked) } else { json!(picked[0]) })
}

fn ask_answer(ctx: &orkestra_core::Ctx, d: &Daemon, p: Value) -> Result<Value, CmdError> {
    if !ctx.actor.is_person_with(RemoteScope::Onayla) {
        return Err(CmdError::new("denied", "only the user or the user's paired device can answer a question"));
    }
    let id = s(&p, "ask_id").unwrap_or("");
    let raw = p.get("answer").cloned().unwrap_or(Value::Null);
    // Denetim kayıt silinmeden önce: yanlış cevap soruyu kapatmaz.
    let (options, multi) = {
        let st = d.tools.st();
        let a = st.asks.get(id).ok_or_else(|| CmdError::not_found(format!("question {id} is not pending")))?;
        (a.options.clone(), a.multi)
    };
    let answer = check_answer(&options, multi, &raw)?;
    let pending = d.tools.st().asks.remove(id).ok_or_else(|| CmdError::not_found(format!("question {id} is not pending")))?;
    let by = ctx.actor.device_name().map(str::to_string).unwrap_or_else(|| ctx.actor.as_str().to_string());
    let _ = pending.tx.send(AskEnd::Answer(answer.clone(), by));
    // Cevabın kendisi olay kaydına yazılmaz.
    ctx.core.emit("ask.resolved", json!({ "ask_id": id, "answered": true }));
    Ok(json!({ "ask_id": id, "answer": answer }))
}

fn ask_list(d: &Daemon) -> Value {
    let mut asks: Vec<Value> = d.tools.st().asks.values().map(|a| a.info.clone()).collect();
    asks.sort_by_key(|a| a["at_ms"].as_u64().unwrap_or(0));
    json!({ "asks": asks })
}

/// Soru ve görev komutlarının oturumu: ajan yalnız kendi oturumunu verebilir; kullanıcı `terminal_id` verir.
fn session_of(ctx: &orkestra_core::Ctx, p: &Value) -> Result<Option<u32>, CmdError> {
    let asked = p.get("terminal_id").and_then(Value::as_u64).map(|t| t as u32);
    match (ctx.actor.terminal(), asked) {
        (Some(own), Some(t)) if own != t => Err(CmdError::new("denied", format!("a session uses only its own terminal: you are terminal {own}, not {t}"))),
        (Some(own), _) => Ok(Some(own)),
        (None, t) => Ok(t),
    }
}

// ---------------------------------------------------------------------------------------------
// Görev listesi
// ---------------------------------------------------------------------------------------------

fn need_session(ctx: &orkestra_core::Ctx, d: &Daemon, p: &Value) -> Result<u32, CmdError> {
    let t = session_of(ctx, p)?.ok_or_else(|| CmdError::bad_params("terminal_id is required (the caller is not an agent session)"))?;
    if d.pty.get(t).is_err() {
        return Err(CmdError::not_found(format!("terminal {t} is not open")));
    }
    Ok(t)
}

fn list_json(terminal: u32, items: &[Item], closed: bool) -> Value {
    let (done, total, current) = counts(items);
    json!({ "terminal_id": terminal, "items": items.iter().map(Item::json).collect::<Vec<_>>(), "done": done, "total": total, "current": current, "closed": closed })
}

/// Aynı anda tek `suruyor`: ilk kalır, ötekiler `bekliyor` olur. Düzeltilen sayısını verir.
fn single_running(items: &mut [Item]) -> usize {
    let mut seen = false;
    let mut fixed = 0;
    for i in items.iter_mut() {
        if i.status == "suruyor" {
            if seen {
                i.status = "bekliyor".into();
                fixed += 1;
            }
            seen = true;
        }
    }
    fixed
}

fn task_set(ctx: &orkestra_core::Ctx, d: &Daemon, p: Value) -> Result<Value, CmdError> {
    let t = need_session(ctx, d, &p)?;
    let arr = p.get("items").and_then(Value::as_array).ok_or_else(|| CmdError::bad_params("items must be a list"))?;
    if arr.len() > MAX_ITEMS {
        return Err(CmdError::bad_params(format!("at most {MAX_ITEMS} items")));
    }
    let mut items: Vec<Item> = Vec::new();
    for (n, raw) in arr.iter().enumerate() {
        let o = raw.as_object().ok_or_else(|| CmdError::bad_params(format!("item {} must be an object", n + 1)))?;
        let text = clean(o.get("text").and_then(Value::as_str).unwrap_or(""), MAX_ITEM_TEXT);
        if text.is_empty() {
            return Err(CmdError::bad_params(format!("item {} has no text", n + 1)));
        }
        let status = o.get("status").and_then(Value::as_str).unwrap_or("bekliyor");
        if !STATUSES.contains(&status) {
            return Err(CmdError::bad_params(format!("item {}: status must be one of {}", n + 1, STATUSES.join(", "))));
        }
        let id = match o.get("id") {
            Some(Value::String(x)) if !x.trim().is_empty() => clean(x, 40),
            Some(Value::Number(x)) => x.to_string(),
            _ => (n + 1).to_string(),
        };
        if items.iter().any(|i| i.id == id) {
            return Err(CmdError::bad_params(format!("item id '{id}' is given twice")));
        }
        items.push(Item { id, text, status: status.to_string() });
    }
    let fixed = single_running(&mut items);
    let mut out = list_json(t, &items, false);
    out["warnings"] = if fixed > 0 { json!([format!("{fixed} item(s) were `suruyor` besides the first; they were set to `bekliyor`")]) } else { json!([]) };
    d.tools.st().lists.insert(t, items);
    ctx.core.signal("task.changed", json!({ "terminal_id": t }));
    Ok(out)
}

fn task_update(ctx: &orkestra_core::Ctx, d: &Daemon, p: Value) -> Result<Value, CmdError> {
    let t = need_session(ctx, d, &p)?;
    let id = s(&p, "id").unwrap_or("").to_string();
    let status = s(&p, "status");
    let text = s(&p, "text").map(|x| clean(x, MAX_ITEM_TEXT));
    if status.is_none() && text.is_none() {
        return Err(CmdError::bad_params("status or text is required"));
    }
    if let Some(st) = status.filter(|x| !STATUSES.contains(x)) {
        return Err(CmdError::bad_params(format!("status '{st}' must be one of {}", STATUSES.join(", "))));
    }
    if text.as_deref() == Some("") {
        return Err(CmdError::bad_params("text is empty"));
    }
    let out = {
        let mut st = d.tools.st();
        let items = st.lists.get_mut(&t).ok_or_else(|| CmdError::not_found(format!("terminal {t} has no task list")))?;
        let pos = items.iter().position(|i| i.id == id).ok_or_else(|| CmdError::not_found(format!("task {id} is not in the list")))?;
        if status == Some("suruyor") {
            for other in items.iter_mut().filter(|i| i.status == "suruyor") {
                other.status = "bekliyor".into();
            }
        }
        if let Some(sv) = status {
            items[pos].status = sv.to_string();
        }
        if let Some(tx) = text {
            items[pos].text = tx;
        }
        let (done, total, current) = counts(items);
        json!({ "terminal_id": t, "item": items[pos].json(), "done": done, "total": total, "current": current })
    };
    ctx.core.signal("task.changed", json!({ "terminal_id": t }));
    Ok(out)
}

fn task_clear(ctx: &orkestra_core::Ctx, d: &Daemon, p: Value) -> Result<Value, CmdError> {
    let t = need_session(ctx, d, &p)?;
    let n = d.tools.st().lists.remove(&t).map(|l| l.len()).unwrap_or(0);
    ctx.core.signal("task.changed", json!({ "terminal_id": t }));
    Ok(json!({ "terminal_id": t, "cleared": n }))
}

fn task_list(ctx: &orkestra_core::Ctx, d: &Daemon, p: Value) -> Result<Value, CmdError> {
    let t = match (p.get("terminal_id").and_then(Value::as_u64), ctx.actor.terminal()) {
        (Some(t), _) => t as u32,
        (None, Some(own)) => own,
        // Kusur 6: oturumu olmayan çağıran (kullanıcı) bütün oturumların listelerini görür.
        (None, None) => return Ok(all_lists(d)),
    };
    let st = d.tools.st();
    if let Some(items) = st.lists.get(&t) {
        return Ok(list_json(t, items, false));
    }
    // Kapanmış oturumun geçmişte kalan listesi (en yenisi).
    if let Some(c) = st.closed.iter().rev().find(|c| c.terminal == t) {
        let mut v = list_json(t, &c.items, true);
        v["session"] = json!(c.title);
        v["closed_ms"] = json!(c.closed_ms);
        return Ok(v);
    }
    Ok(list_json(t, &[], false))
}

/// Bütün oturumların görev listeleri, terminal sırasıyla: açık oturumların listeleri ve kapanmış oturumların geçmişte
/// kalan son listesi (`closed: true`). Listesi olmayan oturum yazılmaz.
fn all_lists(d: &Daemon) -> Value {
    let st = d.tools.st();
    let mut out: Vec<(u32, Value)> = st.lists.iter().map(|(t, items)| (*t, list_json(*t, items, false))).collect();
    for c in st.closed.iter().rev() {
        if out.iter().any(|(t, _)| *t == c.terminal) {
            continue;
        }
        let mut v = list_json(c.terminal, &c.items, true);
        v["session"] = json!(c.title);
        v["closed_ms"] = json!(c.closed_ms);
        out.push((c.terminal, v));
    }
    out.sort_by_key(|(t, _)| *t);
    let lists: Vec<Value> = out.into_iter().map(|(_, v)| v).collect();
    json!({ "count": lists.len(), "lists": lists })
}

/// Bir oturum kapandı ya da bitti: listesi geçmişe kalır (ayar açıksa), bekleyen soruları iptal olur.
fn on_terminal_gone(core: &Core, d: &Daemon, terminal: u32) {
    let keep = core.setting("task.keep_closed", None).as_bool().unwrap_or(true);
    let title = d.pty.get(terminal).map(|i| i.title).unwrap_or_default();
    let cancelled: Vec<(String, PendingAsk)> = {
        let mut st = d.tools.st();
        if let Some(items) = st.lists.remove(&terminal) {
            if keep && !items.is_empty() {
                st.closed.push_back(ClosedList { terminal, title, items, closed_ms: now_ms() });
                while st.closed.len() > KEEP_CLOSED {
                    st.closed.pop_front();
                }
            }
        }
        let ids: Vec<String> = st.asks.iter().filter(|(_, a)| a.terminal == Some(terminal)).map(|(k, _)| k.clone()).collect();
        ids.into_iter().filter_map(|k| st.asks.remove(&k).map(|a| (k, a))).collect()
    };
    for (id, a) in cancelled {
        let _ = a.tx.send(AskEnd::Cancelled("the session closed".into()));
        core.emit("ask.resolved", json!({ "ask_id": id, "answered": false, "reason": "cancelled" }));
    }
    core.signal("task.changed", json!({ "terminal_id": terminal }));
}

/// Özellik kapandı: bekleyen sorular iptal olur, listeler silinir (geçmiş kalır).
fn on_feature_off(core: &Core, d: &Daemon) {
    let cancelled: Vec<(String, PendingAsk)> = {
        let mut st = d.tools.st();
        st.lists.clear();
        st.asks.drain().collect()
    };
    for (id, a) in cancelled {
        let _ = a.tx.send(AskEnd::Cancelled("the feature was turned off".into()));
        core.emit("ask.resolved", json!({ "ask_id": id, "answered": false, "reason": "cancelled" }));
    }
}

/// Çekirdek olay akışını dinler: oturum kapanışı ve özellik kapanışı. Uyur; zamanlayıcı yoktur.
pub fn spawn_watcher(core: Arc<Core>, d: Arc<Daemon>) {
    let mut rx = core.subscribe();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => match ev.kind.as_str() {
                    "terminal.closed" | "terminal.exited" => {
                        if let Some(t) = ev.data["terminal_id"].as_u64() {
                            on_terminal_gone(&core, &d, t as u32);
                        }
                    }
                    "feature.changed" if ev.data["name"] == "agent_tools" && ev.data["enabled"] == false => on_feature_off(&core, &d),
                    _ => {}
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
    });
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    let dd = d.clone();
    b.handler("ask.user", move |ctx, p| {
        let d = dd.clone();
        async move { ask_user(&ctx, &d, p).await }
    });
    let dd = d.clone();
    b.sync_handler("ask.list", move |_ctx, _p| Ok(ask_list(&dd)));
    let dd = d.clone();
    b.sync_handler("ask.answer", move |ctx, p| ask_answer(ctx, &dd, p));
    let dd = d.clone();
    b.sync_handler("task.list", move |ctx, p| task_list(ctx, &dd, p));
    let dd = d.clone();
    b.sync_handler("task.set", move |ctx, p| task_set(ctx, &dd, p));
    let dd = d.clone();
    b.sync_handler("task.update", move |ctx, p| task_update(ctx, &dd, p));
    let dd = d.clone();
    b.sync_handler("task.clear", move |ctx, p| task_clear(ctx, &dd, p));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn answer_is_checked_against_the_options() {
        let o = opts(&["a", "b", "c"]);
        assert_eq!(check_answer(&o, false, &json!("b")).unwrap(), json!("b"));
        assert!(check_answer(&o, false, &json!("z")).is_err());
        assert!(check_answer(&o, false, &json!(["a", "b"])).is_err(), "one option only");
        assert_eq!(check_answer(&o, true, &json!("a; c")).unwrap(), json!(["a", "c"]));
        assert_eq!(check_answer(&o, true, &json!(["b"])).unwrap(), json!(["b"]));
        assert!(check_answer(&o, true, &json!(["b", "q"])).is_err());
        assert_eq!(check_answer(&[], false, &json!("  serbest ")).unwrap(), json!("serbest"));
        assert!(check_answer(&[], false, &json!("  ")).is_err());
    }

    #[test]
    fn only_one_running_item() {
        let mk = |st: &str| Item { id: "x".into(), text: "t".into(), status: st.into() };
        let mut v = vec![mk("suruyor"), mk("suruyor"), mk("bitti"), mk("suruyor")];
        assert_eq!(single_running(&mut v), 2);
        assert_eq!(v.iter().filter(|i| i.status == "suruyor").count(), 1);
        assert_eq!(v[0].status, "suruyor");
        let (done, total, current) = counts(&v);
        assert_eq!((done, total, current.as_str()), (1, 4, "t"));
    }
}
