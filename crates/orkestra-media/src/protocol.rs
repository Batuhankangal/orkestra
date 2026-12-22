//! Çekirdek ile `orkestra-media` arasındaki satır satır JSON protokolü (kalıp: `orkestra-hands`).
//!
//! İstek:  `{"id":7,"cmd":"pdf.info","params":{...},"settings":{...}}`
//! Cevap:  `{"id":7,"ok":true,"result":{...}}` ya da `{"id":7,"ok":false,"error":{"code":"...","message":"..."}}`
//! Olay:   `{"event":"media.ready","data":{"pid":123}}` (kimliksiz; ilk satır her zaman `media.ready`)
//! Özel komutlar: `media.ping` (cevap `{"pong":true}`), `shutdown` (cevap verir ve program çıkar).
//!
//! `settings` her isteğe çekirdek tarafından eklenir (ayarlar canlıdır); bkz. `Settings`.

use crate::error::MediaError;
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

/// Çekirdeğin her isteğe eklediği ayarlar (`media.*` ve çekirdeğin bildiği yollar). Bilinmeyen alan
/// `extra` içinde kalır; eksik alan varsayılanını alır.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `media.output_name` (boşsa `outpath::DEFAULT_PATTERN`).
    pub output_name: String,
    /// Model klasörü (çekirdek boş ayarı veri klasöründeki `media-models` ile doldurur).
    pub models_dir: String,
    /// `media.idle_seconds`: bu kadar saniye istek gelmezse program çıkar (0 = çıkmaz).
    pub idle_seconds: u64,
    /// `media.onnxruntime_path` (boşsa model klasöründe aranır).
    pub onnxruntime_path: String,
    /// `media.font` (boşsa C:/Windows/Fonts içinden otomatik).
    pub font: String,
    /// Pdfium kitaplığının klasörü (çekirdek kurulu katalog dosyasından bulur; boş = kurulu değil).
    pub pdfium_dir: String,
    /// Görüntü çıktılarının klasörü (`pdf.render`): veri klasöründe `media-images`.
    pub image_dir: String,
    /// Orkestra veri klasörü.
    pub home: String,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<MediaError>,
}

impl Response {
    pub fn ok(id: u64, v: Value) -> Response {
        Response { id, ok: true, result: Some(v), error: None }
    }
    pub fn err(id: u64, e: &MediaError) -> Response {
        Response { id, ok: false, result: None, error: Some(e.clone()) }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub event: String,
    pub data: Value,
}
