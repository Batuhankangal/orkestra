//! Hata: `code` makine okur, `message` kullanıcıya gider (protokolde `{"code","message"}`).

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct MediaError {
    pub code: String,
    pub message: String,
}

impl MediaError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        MediaError { code: code.into(), message: message.into() }
    }
    pub fn bad_params(message: impl Into<String>) -> Self {
        Self::new("bad_params", message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }
    pub fn io(e: impl std::fmt::Display) -> Self {
        Self::new("io", e.to_string())
    }
    /// İskelet: komut defterde ve tabloda var, işleyicisi henüz yazılmadı.
    pub fn not_implemented(cmd: &str) -> Self {
        Self::new("not_implemented", format!("{cmd} henüz yazılmadı (orkestra-media iskeleti)."))
    }
}

impl From<std::io::Error> for MediaError {
    fn from(e: std::io::Error) -> Self {
        MediaError::io(e)
    }
}
