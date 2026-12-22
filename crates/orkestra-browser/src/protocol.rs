//! Çekirdek ile `orkestra-browser` arasındaki satır satır JSON protokolü (`orkestra-hands` ile aynı kalıp).
//!
//! İstek:  `{"id":7,"cmd":"browser.click","params":{...},"settings":{...}}`
//! Cevap:  `{"id":7,"ok":true,"result":{...}}` ya da `{"id":7,"ok":false,"error":{"code":"...","message":"..."}}`
//! Olay:   `{"event":"browser.xxx","data":{...}}`; ilk satır `browser.ready`.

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

/// Hata: `code` makineye, `message` kullanıcıya gider.
/// Kodlar: `bad_params`, `not_found`, `stale_ref`, `browser_not_found`, `not_open`, `timeout`, `cdp_error`,
/// `user_browser_unreachable`, `launch_failed`, `unsupported`.
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserError {
    pub code: String,
    pub message: String,
}

impl BrowserError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        BrowserError { code: code.into(), message: message.into() }
    }
    pub fn bad_params(message: impl Into<String>) -> Self {
        Self::new("bad_params", message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }
    pub fn not_open() -> Self {
        Self::new("not_open", "Tarayıcı açık değil. Önce browser.open komutunu çalıştır.")
    }
    pub fn stale_ref() -> Self {
        Self::new("stale_ref", "Sayfa değişti, yeniden görüntü al (browser.snapshot).")
    }
    pub fn body(&self) -> ErrorBody {
        ErrorBody { code: self.code.clone(), message: self.message.clone() }
    }
}

impl std::fmt::Display for BrowserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for BrowserError {}

pub type BResult<T> = Result<T, BrowserError>;

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Response { id, ok: true, result: Some(result), error: None }
    }
    pub fn err(id: u64, e: &BrowserError) -> Self {
        Response { id, ok: false, result: None, error: Some(e.body()) }
    }
}

/// Çekirdeğin her isteğe eklediği canlı ayarlar. Eksik alan varsayılanı alır.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `auto` | `brave` | `chrome` | `edge` | tam yol.
    pub program: String,
    /// `orkestra` | `kullanici`.
    pub profile: String,
    pub headless: bool,
    /// İndirme klasörü; boşsa `<orkestra_home>/downloads`.
    pub download_dir: String,
    /// Modele verilen görüntünün uzun kenarı (piksel). 0 = küçültme yok.
    pub image_long_edge: u32,
    pub image_keep_s: u64,
    /// Çekirdek kullanır; bu program boşta kapanma zamanlayıcısı kurmaz.
    pub idle_minutes: u32,
    pub image_dir: String,
    /// `orkestra` kipinin profil klasörü; boşsa `<orkestra_home>/browser-profile`.
    pub profile_dir: String,
    pub orkestra_home: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            program: "auto".into(),
            profile: "orkestra".into(),
            headless: false,
            download_dir: String::new(),
            image_long_edge: 1568,
            image_keep_s: 3600,
            idle_minutes: 10,
            image_dir: String::new(),
            profile_dir: String::new(),
            orkestra_home: String::new(),
        }
    }
}
