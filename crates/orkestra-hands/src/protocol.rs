//! Çekirdek ile `orkestra-hands` arasındaki satır satır JSON protokolü (MIMARI §16.1).
//!
//! Çekirdek stdin'e bir satır yazar, program stdout'tan bir satır cevap verir; cevap `id` ile eşlenir.
//! Olaylar (`event` alanlı satırlar) kimliksizdir ve istek sırasının dışında gelebilir.
//!
//! İstek:  `{"id":7,"cmd":"pc.click","params":{...},"settings":{...}}`
//! Cevap:  `{"id":7,"ok":true,"result":{...}}` ya da `{"id":7,"ok":false,"error":{"code":"...","message":"..."}}`
//! Olay:   `{"event":"hands.user_took_over","data":{...}}`
//!
//! `settings` her isteğe çekirdek tarafından eklenir (ayarlar canlıdır); bkz. `Settings`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
pub struct Request {
    pub id: u64,
    pub cmd: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub settings: Settings,
}

#[derive(Clone, Debug, Serialize)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub event: String,
    pub data: Value,
}

/// Hata: `code` makine okur, `message` kullanıcıya gider.
#[derive(Clone, Debug, PartialEq)]
pub struct HandsError {
    pub code: String,
    pub message: String,
}

impl HandsError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        HandsError { code: code.into(), message: message.into() }
    }
    pub fn bad_params(message: impl Into<String>) -> Self {
        Self::new("bad_params", message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }
    pub fn unsupported(what: &str) -> Self {
        Self::new("unsupported_os", format!("{what}: bu işletim sisteminde yok."))
    }
    pub fn body(&self) -> ErrorBody {
        ErrorBody { code: self.code.clone(), message: self.message.clone() }
    }
}

impl std::fmt::Display for HandsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for HandsError {}

pub type HResult<T> = Result<T, HandsError>;

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Response { id, ok: true, result: Some(result), error: None }
    }
    pub fn err(id: u64, e: &HandsError) -> Self {
        Response { id, ok: false, result: None, error: Some(e.body()) }
    }
}

/// Ön plana düşme ayarı (`hands.takeover`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Takeover {
    /// Önce arka plan (fareyi oynatmadan); olmazsa ön plana düş.
    #[default]
    Fallback,
    /// Doğrudan ön plan.
    Foreground,
    /// Yalnız arka plan; olmazsa hata.
    Refuse,
}

/// Çekirdeğin her isteğe eklediği canlı ayarlar. Eksik alan varsayılanı alır; varsayılan değerlerin
/// kaynağı çekirdeğin ayar defteridir (burada yalnız güvenli yedek var).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Modele verilen görüntünün uzun kenarı (piksel). 0 = küçültme yok.
    pub image_long_edge: u32,
    pub takeover: Takeover,
    pub indicator: bool,
    /// Durdurma tuşu bileşimi (`ctrl+alt+pause` gibi; `keys::parse_combo` biçimi).
    pub stop_key: String,
    /// Kullanıcı fareyi bu kadar piksel oynatırsa kontrol kullanıcıya geçer.
    pub user_move_px: u32,
    /// Görüntü dosyalarının tutulacağı klasör (çekirdek verir).
    pub image_dir: String,
    /// Eski görüntü dosyaları bu kadar saniyeden sonra silinir.
    pub image_keep_s: u64,
    /// `quiet` kuralı: çekirdek doğrudan "sessiz kip" hatası döner; hands'e gelmez.
    pub idle_minutes: u32,
    /// Eylemler arası kısa bekleme (ms); 0 = bekleme yok.
    pub action_delay_ms: u32,
    /// `pc.type`: karakterler arası bekleme (ms); 0 = bekleme yok. `delay_ms` parametresi bunun önüne geçer.
    pub type_delay_ms: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            image_long_edge: 1568,
            takeover: Takeover::Fallback,
            indicator: true,
            stop_key: "ctrl+alt+pause".into(),
            user_move_px: 40,
            image_dir: String::new(),
            image_keep_s: 3600,
            idle_minutes: 5,
            action_delay_ms: 0,
            type_delay_ms: 12,
        }
    }
}
