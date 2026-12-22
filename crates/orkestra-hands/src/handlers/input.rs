//! Giriş komutları: `pc.click`, `pc.mouse_down`, `pc.mouse_up`, `pc.move`, `pc.drag`, `pc.scroll`, `pc.type`,
//! `pc.key`, `pc.hold_key`, `pc.wait` (MIMARI §16.1).
//!
//! Koordinat uzayı: `screen` verilirse x,y o ekranın kendi fiziksel pikselidir; verilmezse x,y `image` görüntüsünün
//! (verilmezse en son görüntünün) pikselidir. Her fare eyleminden önce hedef noktadaki pencere, her tuş eyleminden
//! önce ön plandaki pencere denetlenir: yönetici penceresine giriş ulaşmaz, bu yüzden hiçbir giriş gönderilmez.
//! Her uzun işte `session.stop_requested()` adımlar arasında denetlenir; iptalde `{"cancelled":true,"done":n}` döner.

use super::screen::{find_image, image_param};
use crate::backend::*;
use crate::coords;
use crate::engine::{Engine, ImageMeta};
use crate::keys;
use crate::protocol::{HResult, HandsError, Settings};
use crate::util::*;
use serde_json::{Value, json};
use std::time::Instant;

/// `pc.wait` üst sınırı (ms).
pub const MAX_WAIT_MS: u64 = 60_000;
/// Bir `pc.type` çağrısında en çok karakter.
pub const MAX_TYPE_CHARS: usize = 10_000;

pub fn handle(e: &Engine, cmd: &str, p: &Value, s: &Settings) -> Option<HResult<Value>> {
    Some(match cmd {
        "pc.click" => click(e, p, s),
        "pc.mouse_down" => mouse_down(e, p, s),
        "pc.mouse_up" => mouse_up(e, p, s),
        "pc.move" => move_cmd(e, p, s),
        "pc.drag" => drag(e, p, s),
        "pc.scroll" => scroll(e, p, s),
        "pc.type" => type_text(e, p, s),
        "pc.key" => key(e, p, s),
        "pc.hold_key" => hold_key(e, p, s),
        "pc.wait" => wait(e, p),
        _ => return None,
    })
}

// --- Ortak yardımcılar -------------------------------------------------------------------------

enum Space {
    Screen(ScreenInfo),
    Image(ImageMeta),
}

impl Space {
    fn to_physical(&self, x: i64, y: i64) -> HResult<(i32, i32)> {
        match self {
            Space::Screen(s) => coords::screen_to_physical(s, x, y),
            Space::Image(m) => coords::image_to_physical(m, x, y),
        }
    }
}

fn space(e: &Engine, p: &Value) -> HResult<Space> {
    if let Some(sv) = p.get("screen").filter(|v| !v.is_null()) {
        let id = match sv {
            Value::String(s) if s.chars().all(|c| c.is_ascii_digit()) && !s.is_empty() => format!("screen:{s}"),
            Value::String(s) => s.clone(),
            Value::Number(n) => format!("screen:{n}"),
            _ => return Err(HandsError::bad_params("`screen` değeri screen:N biçiminde olmalı.")),
        };
        let list = e.backend.screens()?;
        let sc = list.into_iter().find(|s| s.id == id).ok_or_else(|| HandsError::not_found(format!("{id} adlı ekran yok. Ekranları pc.screens ile gör.")))?;
        return Ok(Space::Screen(sc));
    }
    Ok(Space::Image(find_image(e, image_param(p).as_deref())?))
}

fn elevated_error() -> HandsError {
    HandsError::new("elevated_window", "yönetici penceresi: giriş ulaşmaz")
}

/// Fare girişinden önce: hedef noktadaki pencere yönetici yetkisindeyse hiçbir şey gönderilmez.
fn guard_mouse(e: &Engine, x: i32, y: i32) -> HResult<()> {
    if let Some(w) = e.backend.window_at(x, y).ok().flatten() {
        if w.elevated {
            return Err(elevated_error());
        }
    }
    Ok(())
}

/// Tuş girişinden önce: ön plandaki pencere yönetici yetkisindeyse hiçbir şey gönderilmez.
fn guard_keys(e: &Engine) -> HResult<()> {
    if let Some(w) = e.backend.foreground_window().ok().flatten() {
        if w.elevated {
            return Err(elevated_error());
        }
    }
    Ok(())
}

fn pause(s: &Settings) {
    sleep_ms(s.action_delay_ms as u64);
}

fn cancelled(done: usize) -> Value {
    json!({ "cancelled": true, "done": done, "text": format!("İptal edildi; {done} adım yapıldı.") })
}

fn button_param(p: &Value) -> HResult<Button> {
    match p_str(p, "button").unwrap_or("left").to_lowercase().as_str() {
        "left" => Ok(Button::Left),
        "right" => Ok(Button::Right),
        "middle" => Ok(Button::Middle),
        other => Err(HandsError::bad_params(format!("`button` left, right ya da middle olmalı; gelen: `{other}`."))),
    }
}

fn button_name(b: Button) -> &'static str {
    match b {
        Button::Left => "left",
        Button::Right => "right",
        Button::Middle => "middle",
    }
}

fn modifiers_param(p: &Value) -> HResult<Vec<KeyCode>> {
    let Some(arr) = p.get("modifiers").filter(|v| !v.is_null()) else { return Ok(vec![]) };
    let arr = arr.as_array().ok_or_else(|| HandsError::bad_params("`modifiers` bir dizi olmalı: [\"ctrl\", \"shift\", \"alt\", \"win\"]."))?;
    let mut out = Vec::new();
    for v in arr {
        let name = v.as_str().ok_or_else(|| HandsError::bad_params("`modifiers` içinde yalnız metin olur."))?;
        let ks = keys::parse_combo(name)?;
        if ks.len() != 1 || !keys::is_modifier(ks[0]) {
            return Err(HandsError::bad_params(format!("`{name}` bir değiştirici tuş değil; ctrl, shift, alt ya da win ver.")));
        }
        out.push(ks[0]);
    }
    Ok(out)
}

fn move_to(e: &Engine, x: i32, y: i32) -> HResult<()> {
    e.backend.mouse_move(x, y)?;
    e.backend.note_own_cursor(x, y);
    Ok(())
}

fn track_button(e: &Engine, b: Button, down: bool) {
    let mut held = e.session.held_buttons.lock().unwrap_or_else(|x| x.into_inner());
    if down {
        held.push(b);
    } else if let Some(i) = held.iter().position(|x| *x == b) {
        held.remove(i);
    }
}

fn track_key(e: &Engine, k: KeyCode, down: bool) {
    let mut held = e.session.held_keys.lock().unwrap_or_else(|x| x.into_inner());
    if down {
        held.push(k);
    } else if let Some(i) = held.iter().position(|x| *x == k) {
        held.remove(i);
    }
}

/// İsteğe bağlı x,y verilmişse çevirir; yoksa `None`.
fn optional_point(e: &Engine, p: &Value) -> HResult<Option<(i32, i32)>> {
    match (p_i64(p, "x"), p_i64(p, "y")) {
        (Some(x), Some(y)) => Ok(Some(space(e, p)?.to_physical(x, y)?)),
        (None, None) => Ok(None),
        _ => Err(HandsError::bad_params("`x` ve `y` birlikte verilmeli.")),
    }
}

fn required_point(e: &Engine, p: &Value) -> HResult<(i32, i32)> {
    let sp = space(e, p)?;
    let (x, y) = (need_i64(p, "x")?, need_i64(p, "y")?);
    sp.to_physical(x, y)
}

// --- Fare --------------------------------------------------------------------------------------

fn click(e: &Engine, p: &Value, s: &Settings) -> HResult<Value> {
    let (x, y) = required_point(e, p)?;
    let button = button_param(p)?;
    let count = p_u64(p, "count").unwrap_or(1);
    if !(1..=3).contains(&count) {
        return Err(HandsError::bad_params("`count` 1, 2 ya da 3 olmalı."));
    }
    let mods = modifiers_param(p)?;
    guard_mouse(e, x, y)?;
    if e.session.stop_requested() {
        return Ok(cancelled(0));
    }
    let mut downs: Vec<KeyCode> = Vec::new();
    let r = (|| -> HResult<()> {
        move_to(e, x, y)?;
        pause(s);
        for m in &mods {
            e.backend.key_event(*m, true)?;
            downs.push(*m);
        }
        for _ in 0..count {
            e.backend.mouse_button(button, true)?;
            let up = e.backend.mouse_button(button, false);
            up?;
        }
        Ok(())
    })();
    for m in downs.iter().rev() {
        let _ = e.backend.key_event(*m, false);
    }
    r?;
    e.backend.note_own_cursor(x, y);
    Ok(json!({ "x": x, "y": y, "button": button_name(button), "count": count, "text": format!("Tıklandı: {} düğmesi, {count} kez, fiziksel konum {x},{y}.", button_name(button)) }))
}

fn mouse_down(e: &Engine, p: &Value, s: &Settings) -> HResult<Value> {
    let button = button_param(p)?;
    let pt = optional_point(e, p)?;
    let (gx, gy) = match pt {
        Some(pt) => pt,
        None => e.backend.cursor_pos()?,
    };
    guard_mouse(e, gx, gy)?;
    if let Some((x, y)) = pt {
        move_to(e, x, y)?;
        pause(s);
    }
    e.backend.mouse_button(button, true)?;
    track_button(e, button, true);
    Ok(json!({ "x": gx, "y": gy, "button": button_name(button), "text": format!("{} düğmesi basılı tutuluyor (fiziksel konum {gx},{gy}). Bırakmak için pc.mouse_up ya da pc.release çağır.", button_name(button)) }))
}

fn mouse_up(e: &Engine, p: &Value, s: &Settings) -> HResult<Value> {
    let button = button_param(p)?;
    let pt = optional_point(e, p)?;
    let (gx, gy) = match pt {
        Some(pt) => pt,
        None => e.backend.cursor_pos()?,
    };
    guard_mouse(e, gx, gy)?;
    if let Some((x, y)) = pt {
        move_to(e, x, y)?;
        pause(s);
    }
    e.backend.mouse_button(button, false)?;
    track_button(e, button, false);
    e.backend.note_own_cursor(gx, gy);
    Ok(json!({ "x": gx, "y": gy, "button": button_name(button), "text": format!("{} düğmesi bırakıldı (fiziksel konum {gx},{gy}).", button_name(button)) }))
}

fn move_cmd(e: &Engine, p: &Value, _s: &Settings) -> HResult<Value> {
    let (x, y) = required_point(e, p)?;
    guard_mouse(e, x, y)?;
    if e.session.stop_requested() {
        return Ok(cancelled(0));
    }
    move_to(e, x, y)?;
    Ok(json!({ "x": x, "y": y, "text": format!("İmleç fiziksel {x},{y} konumuna taşındı.") }))
}

fn drag(e: &Engine, p: &Value, s: &Settings) -> HResult<Value> {
    let sp = space(e, p)?;
    let (fx, fy) = sp.to_physical(need_i64(p, "from_x")?, need_i64(p, "from_y")?)?;
    let (tx, ty) = sp.to_physical(need_i64(p, "to_x")?, need_i64(p, "to_y")?)?;
    let button = button_param(p)?;
    let steps = p_u64(p, "steps").unwrap_or(10).clamp(1, 200) as i64;
    guard_mouse(e, fx, fy)?;
    guard_mouse(e, tx, ty)?;
    if e.session.stop_requested() {
        return Ok(cancelled(0));
    }
    move_to(e, fx, fy)?;
    pause(s);
    e.backend.mouse_button(button, true)?;
    track_button(e, button, true);
    let mut done = 0usize;
    let mut was_cancelled = false;
    let mut failure: Option<HandsError> = None;
    for i in 1..=steps {
        if e.session.stop_requested() {
            was_cancelled = true;
            break;
        }
        let (x, y) = (fx as i64 + (tx as i64 - fx as i64) * i / steps, fy as i64 + (ty as i64 - fy as i64) * i / steps);
        if let Err(err) = move_to(e, x as i32, y as i32) {
            failure = Some(err);
            break;
        }
        done += 1;
        sleep_ms((s.action_delay_ms as u64).max(8));
    }
    // Düğme her durumda bırakılır.
    let up = e.backend.mouse_button(button, false);
    track_button(e, button, false);
    if let Some(err) = failure {
        return Err(err);
    }
    up?;
    if was_cancelled {
        return Ok(cancelled(done));
    }
    Ok(json!({ "from": { "x": fx, "y": fy }, "to": { "x": tx, "y": ty }, "steps": steps, "button": button_name(button), "text": format!("Sürüklendi: {fx},{fy} konumundan {tx},{ty} konumuna ({steps} adım).") }))
}

fn scroll(e: &Engine, p: &Value, s: &Settings) -> HResult<Value> {
    let dx = p_i64(p, "dx").unwrap_or(0);
    let dy = p_i64(p, "dy").unwrap_or(0);
    if dx == 0 && dy == 0 {
        return Err(HandsError::bad_params("`dx` ya da `dy` sıfırdan farklı olmalı (tekerlek adımı; dy>0 aşağı, dx>0 sağa)."));
    }
    if dx.abs() > 1000 || dy.abs() > 1000 {
        return Err(HandsError::bad_params("Tekerlek adımı en çok 1000 olabilir."));
    }
    let pt = optional_point(e, p)?;
    let (gx, gy) = match pt {
        Some(pt) => pt,
        None => e.backend.cursor_pos()?,
    };
    guard_mouse(e, gx, gy)?;
    if e.session.stop_requested() {
        return Ok(cancelled(0));
    }
    if let Some((x, y)) = pt {
        move_to(e, x, y)?;
        pause(s);
    }
    e.backend.mouse_wheel(dx as i32, dy as i32)?;
    e.backend.note_own_cursor(gx, gy);
    Ok(json!({ "x": gx, "y": gy, "dx": dx, "dy": dy, "text": format!("Tekerlek çevrildi: yatay {dx}, dikey {dy} adım (fiziksel konum {gx},{gy}).") }))
}

// --- Klavye ------------------------------------------------------------------------------------

/// Yapıştırma yolunda Ctrl+V'den sonra pano eski içeriğine döndürülmeden önce beklenen süre varsayılanı (ms).
/// Hedef uygulama panoyu Ctrl+V'yi aldıktan sonra okur; hemen geri yüklemek eski metni yapıştırtabilir.
const DEFAULT_PASTE_WAIT_MS: u64 = 250;

fn tap(e: &Engine, k: KeyCode) -> HResult<()> {
    e.backend.key_event(k, true)?;
    e.backend.key_event(k, false)
}

fn type_text(e: &Engine, p: &Value, s: &Settings) -> HResult<Value> {
    let text = p.get("text").and_then(Value::as_str).ok_or_else(|| HandsError::bad_params("`text` alanı (metin) gerekli."))?;
    if p_bool(p, "paste").unwrap_or(false) {
        return paste_text(e, p, text);
    }
    // Han ölçümü 20.12.2026 (Windows 11 Not Defteri, 74 karakter): 0, 1 ve 3 ms beklemede karakter düştü ya da yinelendi; 8 ms'de eksiksiz.
    // Varsayılan hands.type_delay_ms ayarıdır (12 ms); `delay_ms` parametresi o çağrı için ayarın önüne geçer.
    let delay = p_u64(p, "delay_ms").unwrap_or(s.type_delay_ms as u64).min(2000);
    let total = text.chars().count();
    if total > MAX_TYPE_CHARS {
        return Err(HandsError::bad_params(format!("Tek çağrıda en çok {MAX_TYPE_CHARS} karakter yazılır; metni parçala.")));
    }
    guard_keys(e)?;
    let mut done = 0usize;
    let mut units = 0usize;
    for ch in text.chars() {
        if e.session.stop_requested() {
            return Ok(cancelled(done));
        }
        match ch {
            '\r' => {}
            '\n' => {
                tap(e, keys::ENTER)?;
                units += 1;
            }
            '\t' => {
                tap(e, keys::TAB)?;
                units += 1;
            }
            c => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    tap(e, KeyCode::Unicode(*u))?;
                    units += 1;
                }
            }
        }
        done += 1;
        sleep_ms(delay);
    }
    Ok(json!({ "typed": done, "units": units, "text": format!("{done} karakter yazıldı.") }))
}

/// `pc.type` + `paste: true`: metni panoya koyar, Ctrl+V gönderir, panonun önceki METİN içeriğini geri yükler.
/// Pano sırası: oku (önceki) → yaz (metin) → Ctrl+V → bekle (`paste_wait_ms`) → önceki metni geri yaz.
/// Önceki pano içeriği metin değilse (görüntü, dosya) ya da boşsa okunamaz (`clipboard_get` None); o zaman geri
/// yükleme yapılmaz, yapıştırılan metin panoda kalır ve cevapta `clipboard_restored: false` yazar.
/// Satır sonları olduğu gibi yapıştırılır (Enter tuşu basılmaz); çok satırlı olmayan alanlarda satır sonu davranışı uygulamaya bağlıdır.
fn paste_text(e: &Engine, p: &Value, text: &str) -> HResult<Value> {
    let total = text.chars().count();
    if total > MAX_TYPE_CHARS {
        return Err(HandsError::bad_params(format!("Tek çağrıda en çok {MAX_TYPE_CHARS} karakter yazılır; metni parçala.")));
    }
    if text.is_empty() {
        return Err(HandsError::bad_params("`text` boş olamaz."));
    }
    let wait = p_u64(p, "paste_wait_ms").unwrap_or(DEFAULT_PASTE_WAIT_MS).min(5000);
    guard_keys(e)?;
    if e.session.stop_requested() {
        return Ok(cancelled(0));
    }
    let previous = e.backend.clipboard_get().unwrap_or(None);
    e.backend.clipboard_set(text)?;
    let combo = keys::parse_combo("ctrl+v")?;
    let sent = press_combo(e, &combo);
    sleep_ms(wait);
    let restored = match &previous {
        Some(prev) => e.backend.clipboard_set(prev).is_ok(),
        None => false,
    };
    sent?;
    let note = if restored { "Pano eski metnine döndürüldü." } else { "Panonun önceki içeriği metin değildi ya da boştu; yapıştırılan metin panoda kaldı." };
    Ok(json!({ "typed": total, "pasted": true, "clipboard_restored": restored, "text": format!("{total} karakter yapıştırıldı. {note}") }))
}

/// Tuşları sırayla basar, ters sırayla bırakır. Unicode tuşlar basılı tutulmaz (bas-bırak).
fn press_combo(e: &Engine, ks: &[KeyCode]) -> HResult<()> {
    let mut downs: Vec<KeyCode> = Vec::new();
    let r = (|| -> HResult<()> {
        for k in ks {
            match k {
                KeyCode::Unicode(_) => tap(e, *k)?,
                KeyCode::Scan { .. } => {
                    e.backend.key_event(*k, true)?;
                    downs.push(*k);
                }
            }
        }
        Ok(())
    })();
    for k in downs.iter().rev() {
        let _ = e.backend.key_event(*k, false);
    }
    r
}

fn key(e: &Engine, p: &Value, s: &Settings) -> HResult<Value> {
    let spec = need_str(p, "keys")?;
    let ks = keys::parse_combo(spec)?;
    let repeat = p_u64(p, "repeat").unwrap_or(1);
    if !(1..=100).contains(&repeat) {
        return Err(HandsError::bad_params("`repeat` 1 ile 100 arasında olmalı."));
    }
    guard_keys(e)?;
    for i in 0..repeat {
        if e.session.stop_requested() {
            return Ok(cancelled(i as usize));
        }
        press_combo(e, &ks)?;
        if i + 1 < repeat {
            pause(s);
        }
    }
    Ok(json!({ "keys": spec, "repeat": repeat, "text": format!("`{spec}` tuş bileşimi {repeat} kez basıldı.") }))
}

fn hold_key(e: &Engine, p: &Value, _s: &Settings) -> HResult<Value> {
    let spec = need_str(p, "keys")?;
    let ks = keys::parse_combo(spec)?;
    let dur = need_i64(p, "duration_ms")?;
    if dur <= 0 || dur as u64 > MAX_WAIT_MS {
        return Err(HandsError::bad_params(format!("`duration_ms` 1 ile {MAX_WAIT_MS} arasında olmalı.")));
    }
    if ks.iter().any(|k| matches!(k, KeyCode::Unicode(_))) {
        return Err(HandsError::bad_params("pc.hold_key yalnız tarama kodlu tuşları basılı tutar; metin için pc.type kullan."));
    }
    guard_keys(e)?;
    if e.session.stop_requested() {
        return Ok(cancelled(0));
    }
    let mut downs: Vec<KeyCode> = Vec::new();
    let mut failure: Option<HandsError> = None;
    for k in &ks {
        match e.backend.key_event(*k, true) {
            Ok(()) => {
                track_key(e, *k, true);
                downs.push(*k);
            }
            Err(err) => {
                failure = Some(err);
                break;
            }
        }
    }
    let start = Instant::now();
    let mut was_cancelled = false;
    if failure.is_none() {
        while (start.elapsed().as_millis() as i64) < dur {
            if e.session.stop_requested() {
                was_cancelled = true;
                break;
            }
            let left = (dur - start.elapsed().as_millis() as i64).max(0) as u64;
            sleep_ms(left.min(25));
        }
    }
    for k in downs.iter().rev() {
        let _ = e.backend.key_event(*k, false);
        track_key(e, *k, false);
    }
    if let Some(err) = failure {
        return Err(err);
    }
    let held = start.elapsed().as_millis() as u64;
    if was_cancelled {
        return Ok(json!({ "cancelled": true, "done": 0, "held_ms": held, "text": format!("İptal edildi; `{spec}` bırakıldı ({held} ms basılı kaldı).") }));
    }
    Ok(json!({ "keys": spec, "held_ms": held, "text": format!("`{spec}` {held} ms basılı tutuldu ve bırakıldı.") }))
}

fn wait(e: &Engine, p: &Value) -> HResult<Value> {
    let ms = need_i64(p, "ms")?;
    if ms < 0 || ms as u64 > MAX_WAIT_MS {
        return Err(HandsError::bad_params(format!("`ms` 0 ile {MAX_WAIT_MS} arasında olmalı.")));
    }
    let start = Instant::now();
    while (start.elapsed().as_millis() as i64) < ms {
        if e.session.stop_requested() {
            let w = start.elapsed().as_millis() as u64;
            return Ok(json!({ "cancelled": true, "done": 0, "waited_ms": w, "text": format!("Bekleme iptal edildi ({w} ms).") }));
        }
        let left = (ms - start.elapsed().as_millis() as i64).max(0) as u64;
        sleep_ms(left.min(20));
    }
    let w = start.elapsed().as_millis() as u64;
    Ok(json!({ "waited_ms": w, "text": format!("{w} ms beklendi.") }))
}
