//! Zamanlanmış iş (INT-008, `schedule.*`). Bir iş iki türden biridir: ajan görevi (koşu anında
//! `agent.launch` ile ajan oturumu açılır, istem gönderilir) ya da defter komutu. Zaman: tek sefer
//! (`at`, yerel saat), aralık (`every_minutes`) ya da cron ifadesi (5 alan, yerel saat).
//!
//! Bağlayıcı kurallar:
//! - Özellik kapalıyken görev, komut ve arayüz parçası yoktur. Özellik açılınca (`reconcile`) TEK
//!   uyuyan görev başlar; kapanınca durur ve onay bekleyen koşuların kartları iptal edilir.
//! - Zamanlayıcı bir sonraki koşu saatine dek uyur (`Notify` + `sleep`); iş listesi değişince
//!   komutlar `wake` çağırır ve görev saati yeniden kurar. Yoklama döngüsü yoktur. Uyanma sayısı
//!   `wakeups` alanında sayılır (sınama: boşta 0, bir koşu saatinde 1).
//! - Saat `Clock` soyutlamasıdır: sınamada `ManualClock` ileri alınır, gerçek bekleme gerekmez.
//! - İşler `schedule_jobs` tablosunda kalıcıdır (`next_due_ms` dahil). Görev başlarken saati
//!   geçmiş koşular "kaçan koşu"dur: `schedule.missed` = `atla` (geçmişe "atlandı") ya da
//!   `bir-kez-kos`.
//! - Aynı iş üst üste binmez: önceki koşu sürerken yeni koşu başlamaz, geçmişe "atlandı" yazılır.
//! - `schedule.respect_quiet` açıksa ve `quiet` özelliği listedeki bir programı görüyorsa koşu
//!   `QUIET_RETRY_MS` sonrasına ertelenir (yalnız o program çalışırken; başka zaman uyku sürer).
//! - İzin: iş, kuran kimliğin kuruluş anındaki kontrol seviyesiyle koşar (`RunScope`); seviye işin
//!   ve her koşunun kaydındadır. Kullanıcının kurduğu işte kritik çağrı (yıkıcı komut ya da kritik
//!   ekran kuralı) seviye `tam` değilse onay listesine düşer; ajanın kurduğu işte çekirdeğin
//!   olağan denetimi çalışır. Cevap `schedule.approval_timeout_minutes` içinde gelmezse koşu
//!   "onay-süresi-doldu" ile kapanır.
//! - İşletim sisteminin zamanlayıcısına kayıt yoktur; çekirdek kapalıyken iş koşmaz.

use crate::commands::Daemon;
use orkestra_core::{Actor, CmdError, Core, CoreBuilder, Door, PERMISSION_MODE, RUN_SCOPE, RunScope, local_offset_minutes, now_ms, rfc3339, rfc3339_offset, session_scope};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::Notify;

/// Sessiz kip yüzünden ertelenen koşunun yeniden denenmesi (yalnız listedeki program çalışırken).
pub const QUIET_RETRY_MS: u64 = 60_000;
const READY_STEP_MS: u64 = 150;
const READY_STEPS: usize = 130;

// ---------------------------------------------------------------------------------------------
// Saat
// ---------------------------------------------------------------------------------------------

/// Zamanlayıcının saati. Gerçek saat ya da sınamada elle ilerletilen saat.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        now_ms()
    }
}

/// Sahte saat: gerçek saat artı elle eklenen milisaniye. `advance` sonrası `ScheduleHub::wake` çağrılır.
#[derive(Default)]
pub struct ManualClock {
    added: AtomicU64,
}

impl ManualClock {
    pub fn advance(&self, ms: u64) {
        self.added.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        now_ms() + self.added.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------------------------------
// Takvim ve cron
// ---------------------------------------------------------------------------------------------

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// Yerel dakika sayısından (1970'ten beri, yerel) UTC milisaniyeye. DST için önce yaklaşık UTC bulunur.
fn local_min_to_utc(local_min: i64, off: &dyn Fn(u64) -> i32) -> u64 {
    let local_ms = local_min * 60_000;
    let guess = (local_ms - off(local_ms.max(0) as u64) as i64 * 60_000).max(0) as u64;
    (local_ms - off(guess) as i64 * 60_000).max(0) as u64
}

/// `YYYY-MM-DD HH:MM` (ya da `T` ayraçlı) yerel saat → UTC milisaniye.
pub fn parse_at(s: &str, off: &dyn Fn(u64) -> i32) -> Result<u64, String> {
    let s = s.trim();
    let bad = || format!("`at` must look like 2026-12-21 09:30 (local time); got {s:?}");
    let b = s.as_bytes();
    if b.len() < 16 || b[4] != b'-' || b[7] != b'-' || !(b[10] == b' ' || b[10] == b'T') || b[13] != b':' {
        return Err(bad());
    }
    let n = |a: usize, z: usize| s.get(a..z).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d, h, mi) = (n(0, 4).ok_or_else(bad)?, n(5, 7).ok_or_else(bad)?, n(8, 10).ok_or_else(bad)?, n(11, 13).ok_or_else(bad)?, n(14, 16).ok_or_else(bad)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || y < 1970 {
        return Err(bad());
    }
    let days = days_from_civil(y, mo, d);
    // 31 Şubat gibi tarihler başka aya taşar: geri çevirip karşılaştır.
    if civil_from_days(days) != (y, mo as u32, d as u32) {
        return Err(bad());
    }
    Ok(local_min_to_utc(days * 1440 + h * 60 + mi, off))
}

/// Normalleşmiş `at` metni.
pub fn normalize_at(s: &str) -> String {
    let s = s.trim();
    format!("{} {}", &s[..10], &s[11..16])
}

/// Çözülmüş 5 alanlı cron ifadesi.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u32,
    dom: u32,
    months: u16,
    dow: u8,
    dom_star: bool,
    dow_star: bool,
}

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

fn field_value(tok: &str, names: &[&str], name_base: u32) -> Result<u32, String> {
    if let Ok(n) = tok.parse::<u32>() {
        return Ok(n);
    }
    let low = tok.to_lowercase();
    names.iter().position(|n| *n == low).map(|i| i as u32 + name_base).ok_or_else(|| format!("{tok:?} is not a number or a name"))
}

/// Bir alanı bit kümesine çevirir. `star`: alan `*` ile başlıyor.
fn parse_field(text: &str, lo: u32, hi: u32, names: &[&str], name_base: u32) -> Result<(u64, bool), String> {
    let mut mask = 0u64;
    for item in text.split(',') {
        if item.is_empty() {
            return Err(format!("empty item in field {text:?}"));
        }
        let (range, step) = match item.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().map_err(|_| format!("step {s:?} is not a number"))?),
            None => (item, 1),
        };
        if step == 0 {
            return Err("step must be 1 or more".into());
        }
        let (a, b) = if range == "*" {
            (lo, hi)
        } else if let Some((x, y)) = range.split_once('-') {
            (field_value(x, names, name_base)?, field_value(y, names, name_base)?)
        } else {
            let v = field_value(range, names, name_base)?;
            (v, if item.contains('/') { hi } else { v })
        };
        if a < lo || b > hi || a > b {
            return Err(format!("{item:?} is outside {lo}-{hi}"));
        }
        let mut v = a;
        while v <= b {
            mask |= 1u64 << v;
            v += step;
        }
    }
    Ok((mask, text.starts_with('*')))
}

impl Cron {
    pub fn parse(expr: &str) -> Result<Cron, String> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(format!("a cron expression has 5 fields (minute hour day month weekday); got {}", parts.len()));
        }
        let (minutes, _) = parse_field(parts[0], 0, 59, &[], 0).map_err(|e| format!("minute: {e}"))?;
        let (hours, _) = parse_field(parts[1], 0, 23, &[], 0).map_err(|e| format!("hour: {e}"))?;
        let (dom, dom_star) = parse_field(parts[2], 1, 31, &[], 0).map_err(|e| format!("day of month: {e}"))?;
        let (months, _) = parse_field(parts[3], 1, 12, &MONTHS, 1).map_err(|e| format!("month: {e}"))?;
        let (dow7, dow_star) = parse_field(parts[4], 0, 7, &DAYS, 0).map_err(|e| format!("weekday: {e}"))?;
        // 7 de pazardır.
        let dow = ((dow7 & 0x7f) | ((dow7 >> 7) & 1)) as u8;
        Ok(Cron { minutes, hours: hours as u32, dom: dom as u32, months: months as u16, dow, dom_star, dow_star })
    }

    /// `after_ms`'ten SONRAKİ ilk eşleşen dakika (UTC ms); yerel takvimle. Gün ve hafta günü ikisi de
    /// kısıtlıysa biri uyunca eşleşir (standart kural). Sekiz yıl içinde yoksa None (ör. 31 Şubat).
    pub fn next_after(&self, after_ms: u64, off: &dyn Fn(u64) -> i32) -> Option<u64> {
        let local_ms = after_ms as i64 + off(after_ms) as i64 * 60_000;
        let start_min = local_ms.div_euclid(60_000) + 1;
        let start_day = start_min.div_euclid(1440);
        let start_tod = start_min.rem_euclid(1440) as u32;
        for day in start_day..start_day + 366 * 8 {
            let (_, month, dom) = civil_from_days(day);
            if self.months & (1 << month) == 0 {
                continue;
            }
            let dow = (day + 4).rem_euclid(7) as u32;
            let dom_ok = self.dom & (1 << dom) != 0;
            let dow_ok = self.dow & (1 << dow) != 0;
            let day_ok = match (self.dom_star, self.dow_star) {
                (true, true) => true,
                (true, false) => dow_ok,
                (false, true) => dom_ok,
                (false, false) => dom_ok || dow_ok,
            };
            if !day_ok {
                continue;
            }
            let mut from = if day == start_day { start_tod } else { 0 };
            while from < 1440 {
                let (h, m) = (from / 60, from % 60);
                if self.hours & (1 << h) == 0 {
                    from = (h + 1) * 60;
                    continue;
                }
                if self.minutes & (1u64 << m) == 0 {
                    from += 1;
                    continue;
                }
                let utc = local_min_to_utc(day * 1440 + from as i64, off);
                if utc > after_ms {
                    return Some(utc);
                }
                from += 1;
            }
        }
        None
    }
}

/// Zaman biçimini doğrular ve normalleştirir: (tür, değer).
fn check_time(p: &Value, off: &dyn Fn(u64) -> i32, now: u64) -> Result<(String, String), CmdError> {
    let at = p.get("at").and_then(Value::as_str);
    let every = p.get("every_minutes").and_then(Value::as_u64);
    let cron = p.get("cron").and_then(Value::as_str);
    let given = [at.is_some(), every.is_some(), cron.is_some()].iter().filter(|b| **b).count();
    if given != 1 {
        return Err(CmdError::bad_params("give exactly one of `at`, `every_minutes` or `cron` / `at`, `every_minutes` ya da `cron` alanlarından tam birini ver"));
    }
    if let Some(a) = at {
        let ms = parse_at(a, off).map_err(CmdError::bad_params)?;
        if ms <= now {
            return Err(CmdError::bad_params(format!("`at` {a:?} is in the past / `at` geçmişte")));
        }
        return Ok(("at".into(), normalize_at(a)));
    }
    if let Some(n) = every {
        return Ok(("every_minutes".into(), n.to_string()));
    }
    let expr = cron.unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    let c = Cron::parse(&expr).map_err(|e| CmdError::bad_params(format!("cron: {e}")))?;
    if c.next_after(now, off).is_none() {
        return Err(CmdError::bad_params("cron: this expression never matches / bu ifade hiçbir zaman eşleşmez"));
    }
    Ok(("cron".into(), expr))
}

/// Kayıttan ya da açmadan sonraki ilk koşu.
fn first_due(kind: &str, value: &str, now: u64, off: &dyn Fn(u64) -> i32) -> Option<u64> {
    match kind {
        "at" => parse_at(value, off).ok(),
        "every_minutes" => value.parse::<u64>().ok().map(|n| now + n * 60_000),
        _ => Cron::parse(value).ok()?.next_after(now, off),
    }
}

/// Bir koşu başlayınca sonraki saat (`at` için yok).
fn after_fire(kind: &str, value: &str, due: u64, now: u64, off: &dyn Fn(u64) -> i32) -> Option<u64> {
    match kind {
        "at" => None,
        "every_minutes" => {
            let step = value.parse::<u64>().ok()?.max(1) * 60_000;
            Some(due + (now.saturating_sub(due) / step + 1) * step)
        }
        _ => Cron::parse(value).ok()?.next_after(now.max(due), off),
    }
}

// ---------------------------------------------------------------------------------------------
// Merkez
// ---------------------------------------------------------------------------------------------

struct RunInfo {
    cards: Arc<Mutex<Vec<String>>>,
    cancelled: Arc<AtomicBool>,
    cancel: Arc<Notify>,
}

#[derive(Default)]
struct HState {
    task: Option<tokio::task::JoinHandle<()>>,
    running: HashMap<String, RunInfo>,
}

/// Zamanlayıcının çekirdek tarafı.
pub struct ScheduleHub {
    st: Mutex<HState>,
    clock: Mutex<Arc<dyn Clock>>,
    wake: Notify,
    /// Uyuyan görevin kaç kez uyandığı (yoklama olmadığının sınaması).
    pub wakeups: AtomicU64,
    /// Sınama: `schedule.approval_timeout_minutes` yerine saniye.
    pub test_approval_secs: Mutex<Option<u64>>,
}

impl Default for ScheduleHub {
    fn default() -> Self {
        ScheduleHub { st: Mutex::new(HState::default()), clock: Mutex::new(Arc::new(SystemClock)), wake: Notify::new(), wakeups: AtomicU64::new(0), test_approval_secs: Mutex::new(None) }
    }
}

impl ScheduleHub {
    fn st(&self) -> std::sync::MutexGuard<'_, HState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn now(&self) -> u64 {
        self.clock.lock().unwrap_or_else(|e| e.into_inner()).now_ms()
    }
    /// Sınama: saati değiştirir (özellik açılmadan önce).
    pub fn set_clock(&self, c: Arc<dyn Clock>) {
        *self.clock.lock().unwrap_or_else(|e| e.into_inner()) = c;
    }
    /// Uyuyan görevi uyandırır; görev saati yeniden kurar.
    pub fn wake(&self) {
        self.wake.notify_one();
    }
    /// Uyuyan görev çalışıyor mu.
    pub fn running(&self) -> bool {
        self.st().task.as_ref().is_some_and(|t| !t.is_finished())
    }
    /// Süren koşusu olan işler.
    pub fn running_jobs(&self) -> Vec<String> {
        self.st().running.keys().cloned().collect()
    }
}

fn off_fn(ms: u64) -> i32 {
    local_offset_minutes(ms)
}

fn t(core: &Core, tr: &str, en: &str) -> String {
    if core.lang() == orkestra_core::Lang::En { en.to_string() } else { tr.to_string() }
}

fn short_id(prefix: &str) -> String {
    format!("{prefix}-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

// ---------------------------------------------------------------------------------------------
// Depo
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Job {
    job_id: String,
    name: String,
    kind: String,
    spec: Value,
    time_kind: String,
    time_value: String,
    enabled: bool,
    next_due: Option<u64>,
    created_by: String,
    creator_kind: String,
    creator_terminal: Option<u32>,
    level: String,
    created_at: String,
    last_status: Option<String>,
}

const JOB_COLS: &str = "job_id, name, kind, spec, time_kind, time_value, enabled, next_due_ms, created_by, creator_kind, creator_terminal, level, created_at, last_status";

fn row_job(r: &rusqlite::Row) -> rusqlite::Result<Job> {
    Ok(Job {
        job_id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        spec: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or(Value::Null),
        time_kind: r.get(4)?,
        time_value: r.get(5)?,
        enabled: r.get::<_, i64>(6)? != 0,
        next_due: r.get::<_, Option<i64>>(7)?.map(|v| v.max(0) as u64),
        created_by: r.get(8)?,
        creator_kind: r.get(9)?,
        creator_terminal: r.get::<_, Option<i64>>(10)?.map(|v| v as u32),
        level: r.get(11)?,
        created_at: r.get(12)?,
        last_status: r.get(13)?,
    })
}

fn load_job(core: &Core, id: &str) -> Option<Job> {
    core.store.with_conn(|c| c.query_row(&format!("SELECT {JOB_COLS} FROM schedule_jobs WHERE job_id = ?1"), params![id], row_job).optional()).ok().flatten()
}

fn load_jobs(core: &Core) -> Vec<Job> {
    core.store
        .with_conn(|c| {
            let mut st = c.prepare(&format!("SELECT {JOB_COLS} FROM schedule_jobs ORDER BY created_at, job_id"))?;
            let it = st.query_map([], row_job)?;
            it.collect()
        })
        .unwrap_or_default()
}

fn job_or_404(core: &Core, p: &Value) -> Result<Job, CmdError> {
    let id = p.get("job_id").and_then(Value::as_str).unwrap_or("");
    load_job(core, id).ok_or_else(|| CmdError::not_found(format!("job {id} does not exist (schedule.list)")))
}

fn local_text(ms: u64) -> String {
    rfc3339_offset(ms, local_offset_minutes(ms))
}

fn job_json(d: &Daemon, j: &Job) -> Value {
    json!({
        "job_id": j.job_id, "name": j.name, "kind": j.kind, "spec": j.spec,
        "time": { "kind": j.time_kind, "value": j.time_value },
        "enabled": j.enabled,
        "next_run": j.next_due.map(rfc3339), "next_run_local": j.next_due.map(local_text),
        "last_status": j.last_status,
        "running": d.schedule.st().running.contains_key(&j.job_id),
        "created_by": j.created_by, "creator_kind": j.creator_kind, "level": j.level, "created_at": j.created_at,
    })
}

fn set_next(core: &Core, id: &str, next: Option<u64>, enabled: Option<bool>) {
    let _ = core.store.with_conn(|c| match enabled {
        Some(e) => c.execute("UPDATE schedule_jobs SET next_due_ms = ?1, enabled = ?2 WHERE job_id = ?3", params![next.map(|v| v as i64), e as i64, id]),
        None => c.execute("UPDATE schedule_jobs SET next_due_ms = ?1 WHERE job_id = ?2", params![next.map(|v| v as i64), id]),
    });
}

fn changed(core: &Core, d: &Daemon, id: &str, what: &str) {
    core.emit("schedule.changed", json!({ "job_id": id, "change": what }));
    d.schedule.wake();
}

fn insert_run(core: &Core, run_id: &str, j: &Job, started: u64, state: &str, error: Option<&str>, trigger: &str, finished: Option<u64>) {
    let _ = core.store.with_conn(|c| {
        c.execute(
            "INSERT INTO schedule_runs(run_id, job_id, job_name, started_ms, finished_ms, state, error, level, terminal_id, trigger) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9)",
            params![run_id, j.job_id, j.name, started as i64, finished.map(|v| v as i64), state, error, j.level, trigger],
        )
    });
}

fn prune(core: &Core, job_id: &str) {
    let keep = core.setting("schedule.history_keep", None).as_i64().unwrap_or(100).max(1);
    let _ = core.store.with_conn(|c| {
        c.execute(
            "DELETE FROM schedule_runs WHERE job_id = ?1 AND run_id NOT IN (SELECT run_id FROM schedule_runs WHERE job_id = ?1 ORDER BY started_ms DESC, rowid DESC LIMIT ?2)",
            params![job_id, keep],
        )
    });
}

fn run_json(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let ms = |i: usize| -> rusqlite::Result<Option<u64>> { Ok(r.get::<_, Option<i64>>(i)?.map(|v| v.max(0) as u64)) };
    let (started, finished) = (ms(3)?, ms(4)?);
    Ok(json!({
        "run_id": r.get::<_, String>(0)?, "job_id": r.get::<_, String>(1)?, "job_name": r.get::<_, String>(2)?,
        "started_at": started.map(rfc3339), "started_at_local": started.map(local_text),
        "finished_at": finished.map(rfc3339), "finished_at_local": finished.map(local_text),
        "state": r.get::<_, String>(5)?, "error": r.get::<_, Option<String>>(6)?, "level": r.get::<_, String>(7)?,
        "terminal_id": r.get::<_, Option<i64>>(8)?, "trigger": r.get::<_, String>(9)?,
    }))
}

const RUN_COLS: &str = "run_id, job_id, job_name, started_ms, finished_ms, state, error, level, terminal_id, trigger";

fn load_run(core: &Core, run_id: &str) -> Option<Value> {
    core.store.with_conn(|c| c.query_row(&format!("SELECT {RUN_COLS} FROM schedule_runs WHERE run_id = ?1"), params![run_id], run_json).optional()).ok().flatten()
}

// ---------------------------------------------------------------------------------------------
// Koşu
// ---------------------------------------------------------------------------------------------

/// Bir koşuyu başlatır. Önceki koşu sürüyorsa geçmişe "atlandı" yazar ve `Err(run_id)` döner.
fn begin_run(core: &Arc<Core>, d: &Arc<Daemon>, job: &Job, trigger: &str) -> Result<(String, tokio::task::JoinHandle<()>), String> {
    let run_id = short_id("r");
    let started = d.schedule.now();
    let info = RunInfo { cards: Arc::new(Mutex::new(Vec::new())), cancelled: Arc::new(AtomicBool::new(false)), cancel: Arc::new(Notify::new()) };
    let (cards, cancelled, cancel) = (info.cards.clone(), info.cancelled.clone(), info.cancel.clone());
    {
        let mut st = d.schedule.st();
        if st.running.contains_key(&job.job_id) {
            drop(st);
            insert_run(core, &run_id, job, started, "atlandı", Some(&t(core, "önceki koşu sürüyor", "the previous run is still going")), trigger, Some(started));
            core.emit("schedule.run_finished", json!({ "job_id": job.job_id, "run_id": run_id, "state": "atlandı" }));
            return Err(run_id);
        }
        st.running.insert(job.job_id.clone(), info);
    }
    insert_run(core, &run_id, job, started, "koşuyor", None, trigger, None);
    core.emit("schedule.run_started", json!({ "job_id": job.job_id, "run_id": run_id }));
    let (c, dd, j, rid) = (core.clone(), d.clone(), job.clone(), run_id.clone());
    let handle = tokio::spawn(async move {
        let secs = dd.schedule.test_approval_secs.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(|| c.setting("schedule.approval_timeout_minutes", None).as_u64().unwrap_or(60) * 60);
        let scope = RunScope { level: j.level.clone(), approval_secs: secs, cards };
        let (state, error, terminal) = exec(&c, &dd, &j, &rid, scope, &cancelled, &cancel).await;
        let finished = dd.schedule.now();
        let _ = c.store.with_conn(|x| {
            x.execute("UPDATE schedule_runs SET finished_ms = ?1, state = ?2, error = ?3, terminal_id = COALESCE(?4, terminal_id) WHERE run_id = ?5", params![finished as i64, state, error, terminal.map(|v| v as i64), rid])
        });
        let _ = c.store.with_conn(|x| x.execute("UPDATE schedule_jobs SET last_status = ?1 WHERE job_id = ?2", params![state, j.job_id]));
        prune(&c, &j.job_id);
        dd.schedule.st().running.remove(&j.job_id);
        c.emit("schedule.run_finished", json!({ "job_id": j.job_id, "run_id": rid, "state": state }));
    });
    Ok((run_id, handle))
}

fn error_state(core: &Core, e: &CmdError, cancelled: bool) -> (String, Option<String>) {
    if cancelled {
        return ("iptal".into(), Some(t(core, "özellik kapandı", "the feature was turned off")));
    }
    match e.code.as_str() {
        "approval_timeout" => ("onay-süresi-doldu".into(), Some(t(core, "onay beklerken süre doldu", "approval wait ended"))),
        "denied" => ("reddedildi".into(), Some(e.message.chars().take(500).collect())),
        _ => ("hata".into(), Some(format!("{}: {}", e.code, e.message).chars().take(500).collect())),
    }
}

type RunEnd = (String, Option<String>, Option<u32>);

async fn exec(core: &Arc<Core>, d: &Arc<Daemon>, job: &Job, run_id: &str, scope: RunScope, cancelled: &Arc<AtomicBool>, cancel: &Arc<Notify>) -> RunEnd {
    // İş, kuran kimlikle koşar: ajan kurduysa ajan, aksi halde kullanıcı.
    let actor = if job.creator_kind == "agent" {
        Actor::parse(&job.created_by).unwrap_or_else(|_| Actor::agent_terminal(job.creator_terminal.unwrap_or(0)))
    } else {
        Actor::parse("user:desktop").expect("user actor")
    };
    let is_cancelled = || cancelled.load(Ordering::SeqCst);
    if job.kind == "command" {
        let cmd = job.spec["command"].as_str().unwrap_or("").to_string();
        let p = job.spec.get("params").cloned().filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
        let c = core.clone();
        let user_critical = job.creator_kind != "agent" && job.level != "tam" && core.is_critical_call(&cmd, &p);
        let fut = RUN_SCOPE.scope(scope, async move {
            if user_critical {
                c.request_approval(&cmd, &p, &actor).await?;
            }
            c.invoke(&cmd, p, &actor, Door::Internal).await
        });
        let res = tokio::select! { r = fut => r, _ = cancel.notified() => Err(CmdError::new("cancelled", "cancelled")) };
        return match res {
            Ok(_) => ("tamam".into(), None, None),
            Err(e) => {
                let (s, m) = error_state(core, &e, is_cancelled());
                (s, m, None)
            }
        };
    }
    exec_agent(core, d, job, run_id, scope, actor, cancelled, cancel).await
}

#[allow(clippy::too_many_arguments)]
async fn exec_agent(core: &Arc<Core>, d: &Arc<Daemon>, job: &Job, run_id: &str, scope: RunScope, actor: Actor, cancelled: &Arc<AtomicBool>, cancel: &Arc<Notify>) -> RunEnd {
    let spec = &job.spec;
    let mut p = serde_json::Map::new();
    for k in ["program", "model", "effort", "project_id", "cwd"] {
        if let Some(v) = spec.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            p.insert(k.into(), json!(v));
        }
    }
    p.insert("title".into(), json!(format!("⏱ {}", job.name)));
    let global_before = core.control_level(spec["project_id"].as_str(), None);
    let launched = RUN_SCOPE.scope(scope, core.invoke("agent.launch", Value::Object(p), &actor, Door::Internal)).await;
    let out = match launched {
        Ok(v) => v,
        Err(e) => {
            let (s, m) = error_state(core, &e, cancelled.load(Ordering::SeqCst));
            return (s, m, None);
        }
    };
    let Some(tid) = out["terminal"]["id"].as_u64().map(|v| v as u32) else {
        return ("hata".into(), Some("agent.launch returned no terminal".into()), None);
    };
    let mut rx = core.subscribe();
    // Ağaçta "zamanlanmış" işareti: açan kimlik olarak işin kimliği yazılır.
    crate::tree::note_opener(core, tid, &format!("schedule:{}", job.job_id));
    let _ = core.store.with_conn(|c| c.execute("UPDATE schedule_runs SET terminal_id = ?1 WHERE run_id = ?2", params![tid as i64, run_id]));
    // İşin kayıtlı seviyesi bu oturumun seviyesidir; programın izin bayrağı başka sınıftaysa yeniden açılır.
    let _ = core.write_setting_as(PERMISSION_MODE, &session_scope(tid), Some(&json!(job.level)), orkestra_core::SYSTEM_ACTOR, None);
    if crate::control::level_class(&job.level) != crate::control::level_class(&global_before) {
        let _ = core.invoke("agent.relaunch", json!({ "terminal_id": tid }), &Actor::system(), Door::Internal).await;
    }
    // Program ekranı oturdu mu: iki ardışık okuma aynı ve boş değil.
    let (mut last, mut stable) = (String::new(), 0);
    for _ in 0..READY_STEPS {
        tokio::time::sleep(Duration::from_millis(READY_STEP_MS)).await;
        let text = d.pty.read_screen(tid, 0).map(|s| s.text).unwrap_or_default();
        if !text.is_empty() && text == last {
            stable += 1;
            if stable >= 2 {
                break;
            }
        } else {
            stable = 0;
        }
        last = text;
    }
    let prompt = job.spec["prompt"].as_str().unwrap_or("").to_string();
    if let Err(e) = crate::send::send_line(core, d, tid, &prompt) {
        return ("hata".into(), Some(format!("prompt could not be sent: {e}")), Some(tid));
    }
    // Koşu: terminal kapanana ya da bir tur (çalışıyor → boşta) bitene dek. Olay akışı; yoklama yok.
    let mut seen_working = false;
    loop {
        if d.pty.get(tid).map(|i| !i.running).unwrap_or(true) {
            break;
        }
        tokio::select! {
            _ = cancel.notified() => return ("iptal".into(), Some(t(core, "özellik kapandı", "the feature was turned off")), Some(tid)),
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    let same = ev.data["terminal_id"].as_u64() == Some(tid as u64);
                    match ev.kind.as_str() {
                        "terminal.exited" | "terminal.closed" if same => break,
                        "agent.status" if same => match ev.data["state"].as_str() {
                            Some("working") => seen_working = true,
                            Some("idle") | Some("done") if seen_working => break,
                            _ => {}
                        },
                        _ => {}
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    }
    ("tamam".into(), None, Some(tid))
}

// ---------------------------------------------------------------------------------------------
// Uyuyan görev
// ---------------------------------------------------------------------------------------------

/// Görev başlarken saati geçmiş koşular: `schedule.missed` kuralı.
fn handle_missed(core: &Arc<Core>, d: &Arc<Daemon>, now: u64) {
    let policy = core.setting("schedule.missed", None).as_str().unwrap_or("atla").to_string();
    for job in load_jobs(core).into_iter().filter(|j| j.enabled && j.next_due.is_some_and(|due| due < now)) {
        let due = job.next_due.unwrap_or(now);
        let next = after_fire(&job.time_kind, &job.time_value, due, now, &off_fn);
        set_next(core, &job.job_id, next, if job.time_kind == "at" { Some(false) } else { None });
        if policy == "bir-kez-kos" {
            let _ = begin_run(core, d, &job, "kaçan");
        } else {
            let id = short_id("r");
            insert_run(core, &id, &job, now, "atlandı", Some(&t(core, "çekirdek kapalıyken saati geçti", "its time passed while the core was closed")), "kaçan", Some(now));
            let _ = core.store.with_conn(|c| c.execute("UPDATE schedule_jobs SET last_status = 'atlandı' WHERE job_id = ?1", params![job.job_id]));
            prune(core, &job.job_id);
            core.emit("schedule.run_finished", json!({ "job_id": job.job_id, "run_id": id, "state": "atlandı" }));
        }
    }
}

fn fire_due(core: &Arc<Core>, d: &Arc<Daemon>, now: u64) {
    let quiet_on = core.setting("schedule.respect_quiet", None).as_bool() != Some(false);
    for job in load_jobs(core).into_iter().filter(|j| j.enabled && j.next_due.is_some_and(|due| due <= now)) {
        let due = job.next_due.unwrap_or(now);
        if quiet_on {
            let because = crate::commands::quiet_programs_running(core);
            if !because.is_empty() {
                set_next(core, &job.job_id, Some(now + QUIET_RETRY_MS), None);
                core.emit("schedule.deferred", json!({ "job_id": job.job_id, "because": because }));
                continue;
            }
        }
        let next = after_fire(&job.time_kind, &job.time_value, due, now, &off_fn);
        set_next(core, &job.job_id, next, if job.time_kind == "at" { Some(false) } else { None });
        let _ = begin_run(core, d, &job, "zaman");
    }
}

async fn scheduler(core: Arc<Core>, d: Arc<Daemon>) {
    handle_missed(&core, &d, d.schedule.now());
    loop {
        let now = d.schedule.now();
        fire_due(&core, &d, now);
        let next = load_jobs(&core).into_iter().filter(|j| j.enabled).filter_map(|j| j.next_due).min();
        match next {
            None => d.schedule.wake.notified().await,
            Some(due) => {
                let wait = due.saturating_sub(d.schedule.now());
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(wait)) => {}
                    _ = d.schedule.wake.notified() => {}
                }
            }
        }
        d.schedule.wakeups.fetch_add(1, Ordering::SeqCst);
    }
}

/// Özellik anahtarına uyar: açıksa tek uyuyan görevi başlatır, kapalıysa durdurur.
pub fn reconcile(core: &Arc<Core>, d: &Arc<Daemon>) {
    if core.feature_on("schedule") {
        let mut st = d.schedule.st();
        if st.task.as_ref().is_none_or(|t| t.is_finished()) {
            st.task = Some(tokio::spawn(scheduler(core.clone(), d.clone())));
        }
    } else {
        stop_sync(d);
    }
}

/// Görevi durdurur; onay bekleyen koşuların kartlarını iptal eder. Durdurulacak bir şey vardıysa true.
fn stop_sync(d: &Daemon) -> bool {
    let (task, runs) = {
        let mut st = d.schedule.st();
        let runs: Vec<(Arc<Mutex<Vec<String>>>, Arc<AtomicBool>, Arc<Notify>)> = st.running.values().map(|r| (r.cards.clone(), r.cancelled.clone(), r.cancel.clone())).collect();
        (st.task.take(), runs)
    };
    let core = d.core.get().and_then(Weak::upgrade);
    let had = task.is_some() || !runs.is_empty();
    if let Some(t) = task {
        t.abort();
    }
    for (cards, cancelled, cancel) in runs {
        cancelled.store(true, Ordering::SeqCst);
        if let Some(c) = &core {
            for id in cards.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                c.cancel_approval(id);
            }
        }
        cancel.notify_one();
    }
    had
}

pub async fn shutdown(d: &Daemon) {
    stop_sync(d);
}

static HUBS: Mutex<Vec<Weak<Daemon>>> = Mutex::new(Vec::new());

/// `ozellik::stop_work` yalnız çekirdeği bilir: ona ait Daemon kayıttan bulunur.
pub async fn stop_for(core: &Arc<Core>) -> bool {
    let found = {
        let mut hubs = HUBS.lock().unwrap_or_else(|e| e.into_inner());
        hubs.retain(|w| w.strong_count() > 0);
        hubs.iter().filter_map(Weak::upgrade).find(|d| d.core.get().and_then(Weak::upgrade).is_some_and(|c| Arc::ptr_eq(&c, core)))
    };
    match found {
        Some(d) => stop_sync(&d),
        None => false,
    }
}

/// Ağaç işareti (yalnız özellik açıkken): oturumu bir zamanlanmış iş açtıysa işin kimliği ve adı.
pub fn tree_mark(core: &Core, opened_by: Option<&str>) -> Option<Value> {
    if !core.feature_on("schedule") {
        return None;
    }
    let id = opened_by?.strip_prefix("schedule:")?;
    let name = load_job(core, id).map(|j| j.name).unwrap_or_default();
    Some(json!({ "job_id": id, "name": name }))
}

// ---------------------------------------------------------------------------------------------
// Komutlar
// ---------------------------------------------------------------------------------------------

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty())
}

/// Tür ve iş gövdesi: `add` ya da `update` alanlarından (var olan işin gövdesiyle birleşir).
fn build_spec(core: &Core, d: &Daemon, p: &Value, old: Option<&Job>) -> Result<(String, Value), CmdError> {
    let has_cmd_fields = p.get("command").is_some() || p.get("params").is_some();
    let has_agent_fields = ["program", "model", "effort", "project_id", "cwd", "prompt"].iter().any(|k| p.get(k).is_some());
    let kind = match s(p, "kind") {
        Some(k) => k.to_string(),
        None => match old {
            Some(o) if !(has_cmd_fields && o.kind != "command") && !(has_agent_fields && o.kind != "agent") => o.kind.clone(),
            _ => (if has_cmd_fields && !has_agent_fields { "command" } else { "agent" }).to_string(),
        },
    };
    let base = old.filter(|o| o.kind == kind).map(|o| o.spec.clone()).unwrap_or_else(|| json!({}));
    let mut spec = base.as_object().cloned().unwrap_or_default();
    if kind == "command" {
        for k in ["command", "params"] {
            if let Some(v) = p.get(k) {
                spec.insert(k.into(), v.clone());
            }
        }
        let cmd = spec.get("command").and_then(Value::as_str).unwrap_or("").to_string();
        if cmd.is_empty() {
            return Err(CmdError::bad_params("a command job needs `command` / komut işi için `command` gerekir"));
        }
        if cmd.starts_with("schedule.") {
            return Err(CmdError::bad_params("a schedule.* command cannot be scheduled / schedule.* komutları zamanlanamaz"));
        }
        let rspec = core.registry.get(&cmd).ok_or_else(|| CmdError::bad_params(format!("{cmd} is not in the registry (command.search)")))?;
        if rspec.transport == orkestra_core::Transport::Ws {
            return Err(CmdError::bad_params(format!("{cmd} works only over the WebSocket; it cannot be scheduled")));
        }
        let params = spec.get("params").cloned().unwrap_or_else(|| json!({}));
        orkestra_core::schema::validate(&rspec.params, &params).map_err(|e| CmdError::bad_params(format!("params of {cmd}: {e}")))?;
        if rspec.permission == orkestra_core::Permission::Destructive && params.get("confirm").and_then(Value::as_bool) != Some(true) {
            return Err(CmdError::bad_params(format!("{cmd} is destructive: write `confirm: true` in params when saving the job / {cmd} yıkıcıdır: işi kaydederken params içine `confirm: true` yaz")));
        }
        spec.insert("params".into(), params);
        for k in ["program", "model", "effort", "project_id", "cwd", "prompt"] {
            spec.remove(k);
        }
    } else if kind == "agent" {
        for k in ["program", "model", "effort", "project_id", "cwd", "prompt"] {
            if let Some(v) = p.get(k).and_then(Value::as_str) {
                spec.insert(k.into(), json!(v));
            }
        }
        if spec.get("prompt").and_then(Value::as_str).is_none_or(|v| v.trim().is_empty()) {
            return Err(CmdError::bad_params("an agent job needs `prompt` / ajan görevi için `prompt` gerekir"));
        }
        if let Some(prog) = spec.get("program").and_then(Value::as_str).filter(|v| !v.is_empty()) {
            d.find_agent(prog).map_err(|e| CmdError::bad_params(format!("program {prog}: {e}")))?;
        }
        spec.remove("command");
        spec.remove("params");
    } else {
        return Err(CmdError::bad_params("kind must be agent or command"));
    }
    Ok((kind, Value::Object(spec)))
}

fn time_given(p: &Value) -> bool {
    ["at", "every_minutes", "cron"].iter().any(|k| p.get(k).is_some())
}

async fn call(ctx: &orkestra_core::Ctx, d: &Arc<Daemon>, cmd: &str, p: Value) -> Result<Value, CmdError> {
    let core = &ctx.core;
    match cmd {
        "schedule.list" => {
            let jobs: Vec<Value> = load_jobs(core).iter().map(|j| job_json(d, j)).collect();
            Ok(json!({ "count": jobs.len(), "jobs": jobs }))
        }
        "schedule.add" => {
            let name = s(&p, "name").ok_or_else(|| CmdError::bad_params("name is required"))?;
            if name.chars().count() > 120 {
                return Err(CmdError::bad_params("name is longer than 120 characters"));
            }
            let (kind, spec) = build_spec(core, d, &p, None)?;
            let now = d.schedule.now();
            let (time_kind, time_value) = check_time(&p, &off_fn, now)?;
            let next = first_due(&time_kind, &time_value, now, &off_fn);
            let (creator_kind, created_by) = if ctx.actor.is_agent() { ("agent", ctx.actor.as_str().to_string()) } else { ("user", "user:desktop".to_string()) };
            let level = core.control_level(None, ctx.actor.terminal());
            let enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            let id = short_id("s");
            core.store.with_conn(|c| {
                c.execute(
                    "INSERT INTO schedule_jobs(job_id, name, kind, spec, time_kind, time_value, enabled, next_due_ms, created_by, creator_kind, creator_terminal, level, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
                    params![id, name, kind, spec.to_string(), time_kind, time_value, enabled as i64, if enabled { next.map(|v| v as i64) } else { None }, created_by, creator_kind, ctx.actor.terminal().map(|v| v as i64), level, orkestra_core::now_rfc3339()],
                )
            })?;
            changed(core, d, &id, "added");
            Ok(job_json(d, &load_job(core, &id).ok_or_else(|| CmdError::internal("job vanished"))?))
        }
        "schedule.update" => {
            let old = job_or_404(core, &p)?;
            let touches_body = ["kind", "program", "model", "effort", "project_id", "cwd", "prompt", "command", "params"].iter().any(|k| p.get(k).is_some());
            let (kind, spec) = if touches_body { build_spec(core, d, &p, Some(&old))? } else { (old.kind.clone(), old.spec.clone()) };
            let name = match s(&p, "name") {
                Some(n) if n.chars().count() <= 120 => n.to_string(),
                Some(_) => return Err(CmdError::bad_params("name is longer than 120 characters")),
                None => old.name.clone(),
            };
            let now = d.schedule.now();
            let enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(old.enabled);
            let (time_kind, time_value, mut next) = if time_given(&p) {
                let (k, v) = check_time(&p, &off_fn, now)?;
                let n = first_due(&k, &v, now, &off_fn);
                (k, v, n)
            } else {
                (old.time_kind.clone(), old.time_value.clone(), old.next_due)
            };
            if enabled && !old.enabled && !time_given(&p) {
                next = first_due(&time_kind, &time_value, now, &off_fn);
            }
            if !enabled {
                next = None;
            }
            core.store.with_conn(|c| {
                c.execute(
                    "UPDATE schedule_jobs SET name = ?1, kind = ?2, spec = ?3, time_kind = ?4, time_value = ?5, enabled = ?6, next_due_ms = ?7 WHERE job_id = ?8",
                    params![name, kind, spec.to_string(), time_kind, time_value, enabled as i64, next.map(|v| v as i64), old.job_id],
                )
            })?;
            changed(core, d, &old.job_id, "updated");
            Ok(job_json(d, &load_job(core, &old.job_id).ok_or_else(|| CmdError::internal("job vanished"))?))
        }
        "schedule.remove" => {
            let job = job_or_404(core, &p)?;
            core.store.with_conn(|c| {
                c.execute("DELETE FROM schedule_runs WHERE job_id = ?1", params![job.job_id])?;
                c.execute("DELETE FROM schedule_jobs WHERE job_id = ?1", params![job.job_id])
            })?;
            changed(core, d, &job.job_id, "removed");
            Ok(json!({ "job_id": job.job_id, "removed": true }))
        }
        "schedule.enable" | "schedule.disable" => {
            let job = job_or_404(core, &p)?;
            let on = cmd == "schedule.enable";
            let next = if on {
                let n = first_due(&job.time_kind, &job.time_value, d.schedule.now(), &off_fn);
                if job.time_kind == "at" && n.is_none_or(|v| v <= d.schedule.now()) {
                    return Err(CmdError::conflict("the time of this once-job is past; change it with schedule.update / tek seferlik işin saati geçti: schedule.update ile değiştir"));
                }
                n
            } else {
                None
            };
            set_next(core, &job.job_id, next, Some(on));
            changed(core, d, &job.job_id, if on { "enabled" } else { "disabled" });
            Ok(json!({ "job_id": job.job_id, "enabled": on, "next_run": next.map(rfc3339), "next_run_local": next.map(local_text) }))
        }
        "schedule.run_now" => {
            let job = job_or_404(core, &p)?;
            let wait = p.get("wait").and_then(Value::as_bool).unwrap_or(false);
            let limit = p.get("timeout_s").and_then(Value::as_u64).unwrap_or(30);
            match begin_run(core, d, &job, "elle") {
                Err(run_id) => Ok(json!({ "job_id": job.job_id, "run_id": run_id, "started": false, "skipped": true, "run": load_run(core, &run_id) })),
                Ok((run_id, mut handle)) => {
                    if wait {
                        let _ = tokio::time::timeout(Duration::from_secs(limit), &mut handle).await;
                    }
                    Ok(json!({ "job_id": job.job_id, "run_id": run_id, "started": true, "skipped": false, "run": load_run(core, &run_id) }))
                }
            }
        }
        "schedule.history" => {
            let limit = p.get("limit").and_then(Value::as_i64).unwrap_or(50);
            let job = s(&p, "job_id").map(str::to_string);
            let runs: Vec<Value> = core.store.with_conn(|c| {
                let mut st = c.prepare(&format!("SELECT {RUN_COLS} FROM schedule_runs WHERE (?1 IS NULL OR job_id = ?1) ORDER BY started_ms DESC, rowid DESC LIMIT ?2"))?;
                let it = st.query_map(params![job, limit], run_json)?;
                it.collect()
            })?;
            Ok(json!({ "count": runs.len(), "runs": runs }))
        }
        other => Err(CmdError::internal(format!("{other} has no handler"))),
    }
}

pub fn register(b: &mut CoreBuilder, d: Arc<Daemon>) {
    HUBS.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(&d));
    let ids: Vec<String> = b.registry().ids().filter(|id| id.starts_with("schedule.")).cloned().collect();
    for id in ids {
        let dd = d.clone();
        let cmd = id.clone();
        b.handler(&id, move |ctx, p| {
            let (d, cmd) = (dd.clone(), cmd.clone());
            async move { call(&ctx, &d, &cmd, p).await }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(_: u64) -> i32 {
        0
    }
    fn plus3(_: u64) -> i32 {
        180
    }
    fn at(s: &str) -> u64 {
        parse_at(s, &utc).unwrap()
    }

    #[test]
    fn cron_next_matches_known_times() {
        // 2026-12-21 is a Monday. Beklenen değerler çalıştırmadan önce elle yazıldı.
        let c = Cron::parse("30 8 * * 1-5").unwrap();
        assert_eq!(c.next_after(at("2026-12-21 08:29"), &utc), Some(at("2026-12-21 08:30")));
        assert_eq!(c.next_after(at("2026-12-21 08:30"), &utc), Some(at("2026-12-22 08:30")), "strictly after");
        assert_eq!(c.next_after(at("2026-12-25 09:00"), &utc), Some(at("2026-12-28 08:30")), "Friday → Monday");
        let every15 = Cron::parse("*/15 * * * *").unwrap();
        assert_eq!(every15.next_after(at("2026-12-21 10:07"), &utc), Some(at("2026-12-21 10:15")));
        let range = Cron::parse("0 9-17/4 * * *").unwrap();
        assert_eq!(range.next_after(at("2026-12-21 10:00"), &utc), Some(at("2026-12-21 13:00")));
        let names = Cron::parse("0 0 1 jan mon").unwrap();
        // dom (1) ve dow (Mon) ikisi kısıtlı: biri uyunca. 2027-01-01 Cuma (dom uyar); ondan önce Pazartesi 2026-12-28 değil (ay ocak değil).
        assert_eq!(names.next_after(at("2026-12-21 00:00"), &utc), Some(at("2027-01-01 00:00")));
        assert_eq!(names.next_after(at("2027-01-01 00:00"), &utc), Some(at("2027-01-04 00:00")), "Monday 4 Jan");
        // 7 = pazar.
        assert_eq!(Cron::parse("0 12 * * 7").unwrap().next_after(at("2026-12-21 00:00"), &utc), Some(at("2026-12-27 12:00")));
        // 29 Şubat: bir sonraki artık yıl.
        assert_eq!(Cron::parse("0 0 29 2 *").unwrap().next_after(at("2026-12-21 00:00"), &utc), Some(at("2028-02-29 00:00")));
    }

    #[test]
    fn cron_uses_local_time() {
        // UTC+3: yerel 08:30 = UTC 05:30.
        let c = Cron::parse("30 8 * * *").unwrap();
        let from = parse_at("2026-12-21 00:00", &plus3).unwrap();
        assert_eq!(c.next_after(from, &plus3), Some(parse_at("2026-12-21 08:30", &plus3).unwrap()));
        assert_eq!(parse_at("2026-12-21 08:30", &plus3).unwrap(), at("2026-12-21 05:30"));
    }

    #[test]
    fn cron_rejects_bad_expressions() {
        for bad in ["", "* * * *", "* * * * * *", "60 * * * *", "* 24 * * *", "* * 0 * *", "* * 32 * *", "* * * 13 *", "* * * * 8", "*/0 * * * *", "5-1 * * * *", "a * * * *", "1,,2 * * * *"] {
            assert!(Cron::parse(bad).is_err(), "{bad:?} must fail");
        }
        assert!(Cron::parse("0 0 31 2 *").unwrap().next_after(at("2026-12-21 00:00"), &utc).is_none(), "31 Şubat hiç eşleşmez");
    }

    #[test]
    fn at_parses_and_refuses_impossible_dates() {
        assert_eq!(at("2026-12-21T09:30"), at("2026-12-21 09:30"));
        for bad in ["2026-02-30 10:00", "2026-13-01 10:00", "2026-12-21 24:00", "2026-12-21", "yarın"] {
            assert!(parse_at(bad, &utc).is_err(), "{bad:?} must fail");
        }
    }

    #[test]
    fn interval_after_fire_skips_past_steps() {
        let due = 1_000_000;
        // 10 dakikalık adım, 25 dakika gecikme: sonraki due + 30 dk.
        assert_eq!(after_fire("every_minutes", "10", due, due + 25 * 60_000, &utc), Some(due + 30 * 60_000));
        assert_eq!(after_fire("every_minutes", "10", due, due, &utc), Some(due + 10 * 60_000));
        assert_eq!(after_fire("at", "2026-12-21 09:30", due, due, &utc), None);
    }
}
