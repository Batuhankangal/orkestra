//! orkestra-browser: kurulu Chromium tabanlı tarayıcıyı CDP ile süren program (MIMARI §16.1b).
//! Çekirdek bu programa bağlanmaz; ilk `browser.*` isteğinde başlatır, satır satır JSON ile konuşur.
//!
//! Modüller: `protocol` (satır protokolü), `cdp` (ince CDP istemcisi), `launch` (tarayıcıyı bulma ve açma),
//! `engine` (komut dağıtımı, sekme ve gezinme), `snapshot` (erişilebilirlik görüntüsü), `target`
//! (ref/seçici/koordinat çözümleme: eylem komutlarının temeli), `capture` (ekran görüntüsü, PDF).
pub mod actions;
pub mod capture;
pub mod cdp;
pub mod engine;
pub mod launch;
pub mod monitor;
pub mod protocol;
pub mod snapshot;
pub mod state;
pub mod target;
