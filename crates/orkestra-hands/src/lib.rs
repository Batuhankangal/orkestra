//! `orkestra-hands`: Orkestra'nın elleri (MIMARI §16.1). Kitaplık olarak da kullanılır (sınamalar).

pub mod backend;
pub mod coords;
pub mod engine;
pub mod handlers;
pub mod image;
pub mod keys;
pub mod mock;
pub mod protocol;
pub mod tree_diff;
pub mod util;
pub mod win;

use std::sync::Arc;

/// Arka ucu seçer: `ORKESTRA_HANDS_BACKEND=mock` sahte arka ucu verir; yoksa gerçek (Windows) arka uç.
/// Windows dışında gerçek arka uç yoktur (komutlar "bu işletim sisteminde yok" döner).
pub fn make_backend() -> Arc<dyn backend::Backend> {
    if std::env::var("ORKESTRA_HANDS_BACKEND").map(|v| v == "mock").unwrap_or(false) {
        return Arc::new(mock::MockBackend::new());
    }
    Arc::new(win::WindowsBackend::new())
}
