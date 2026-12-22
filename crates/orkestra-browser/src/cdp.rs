//! İnce CDP istemcisi: tek WebSocket (tarayıcı düzeyi), `flatten` oturumlarıyla sayfalar.
//!
//! Yapı:
//! - Okuyucu iş parçacığı soketi bloklayarak okur; cevapları `id` ile bekleyen çağrıya, olayları halka
//!   tampona ve abonelere dağıtır. Yazma ayrı bir kopya soketten (`try_clone`) ve ayrı kilitle yapılır:
//!   okuma yazmayı hiç bloklamaz.
//! - Kilitler üçtür ve birbirinin içinde alınmaz: `pending` (cevap bekleyenler), `log` (olay halkası),
//!   `writer` (yazma). Abone işlevleri hiçbir kilit tutulmadan çağrılır.
//! - Olay beklemede yoklama yoktur: `Condvar`. Yarış kapanışı: eylemden ÖNCE `mark()` alınır, eylem
//!   gönderilir, sonra `wait_event(.., since = mark, ..)` çağrılır; yerel bir sayfa yükleme olayını
//!   beklemeye başlamadan önce de üretebilir, halka tampon bunu tutar.
//! - Bağlantı kopunca bekleyen bütün çağrılar hemen hata alır (zaman aşımını beklemez).

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Message, WebSocket};

use crate::protocol::BrowserError;

/// Halka tamponda tutulan en çok olay sayısı (hepsi oturumlar arası ortak).
const LOG_CAP: usize = 8192;

#[derive(Clone, Debug)]
pub struct CdpEvent {
    /// Artan sıra numarası (1'den başlar).
    pub seq: u64,
    /// Sayfa oturumu kimliği; tarayıcı düzeyi olayda `None`.
    pub session: Option<String>,
    pub method: String,
    pub params: Value,
}

#[derive(Clone, Debug)]
pub struct CdpError {
    pub code: i64,
    pub message: String,
    /// Bağlantı koptu.
    pub closed: bool,
    /// Süre doldu.
    pub timeout: bool,
}

impl CdpError {
    fn closed() -> Self {
        CdpError { code: 0, message: "Tarayıcı bağlantısı koptu.".into(), closed: true, timeout: false }
    }
    fn timeout(what: &str) -> Self {
        CdpError { code: 0, message: format!("{what}: süre doldu."), closed: false, timeout: true }
    }
    /// Çağrı adıyla birlikte komut hatasına çevirir.
    pub fn into_browser(self, method: &str) -> BrowserError {
        if self.closed {
            BrowserError::new("not_open", "Tarayıcı bağlantısı koptu. Önce browser.open komutunu çalıştır.")
        } else if self.timeout {
            BrowserError::new("timeout", format!("{method}: süre doldu."))
        } else {
            BrowserError::new("cdp_error", format!("{method}: {}", self.message))
        }
    }
}

type Reply = Result<Value, CdpError>;
pub type Subscriber = Arc<dyn Fn(&CdpEvent) + Send + Sync>;

struct Log {
    events: VecDeque<Arc<CdpEvent>>,
    seq: u64,
}

struct Sh {
    writer: Mutex<WebSocket<TcpStream>>,
    raw: TcpStream,
    pending: Mutex<HashMap<u64, Sender<Reply>>>,
    log: Mutex<Log>,
    cond: Condvar,
    closed: AtomicBool,
    next_id: AtomicU64,
    subs: Mutex<Vec<Subscriber>>,
}

#[derive(Clone)]
pub struct Cdp {
    sh: Arc<Sh>,
}

/// Bekleyen bir CDP çağrısı (`send` ile gönderilir, `wait` ile beklenir): çok çağrıyı art arda gönderip
/// sonra toplamak için.
pub struct Pending {
    method: String,
    id: u64,
    rx: Receiver<Reply>,
    sh: Arc<Sh>,
}

impl Pending {
    pub fn wait(self, timeout: Duration) -> Result<Value, CdpError> {
        match self.rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => {
                self.sh.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
                Err(CdpError::timeout(&self.method))
            }
            Err(RecvTimeoutError::Disconnected) => Err(CdpError::closed()),
        }
    }
}

impl Cdp {
    /// `ws://127.0.0.1:<port>/devtools/browser/<kimlik>` adresine bağlanır.
    pub fn connect(ws_url: &str) -> Result<Cdp, BrowserError> {
        use tungstenite::client::IntoClientRequest;
        let fail = |m: String| BrowserError::new("cdp_error", format!("Tarayıcıya bağlanılamadı: {m}"));
        let rest = ws_url.strip_prefix("ws://").ok_or_else(|| fail(format!("adres ws:// ile başlamıyor ({ws_url})")))?;
        let host = rest.split('/').next().unwrap_or("");
        let addr = host.to_string();
        let stream = {
            use std::net::ToSocketAddrs;
            let sa = addr.to_socket_addrs().map_err(|e| fail(e.to_string()))?.next().ok_or_else(|| fail("adres çözülemedi".into()))?;
            TcpStream::connect_timeout(&sa, Duration::from_secs(5)).map_err(|e| fail(e.to_string()))?
        };
        let _ = stream.set_nodelay(true);
        let cfg = WebSocketConfig::default().max_message_size(None).max_frame_size(None);
        let wclone = stream.try_clone().map_err(|e| fail(e.to_string()))?;
        let raw = stream.try_clone().map_err(|e| fail(e.to_string()))?;
        let req = ws_url.into_client_request().map_err(|e| fail(e.to_string()))?;
        let (reader, _resp) = tungstenite::client::client_with_config(req, stream, Some(cfg)).map_err(|e| fail(e.to_string()))?;
        let writer = WebSocket::from_raw_socket(wclone, Role::Client, Some(cfg));
        let sh = Arc::new(Sh {
            writer: Mutex::new(writer),
            raw,
            pending: Mutex::new(HashMap::new()),
            log: Mutex::new(Log { events: VecDeque::new(), seq: 0 }),
            cond: Condvar::new(),
            closed: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            subs: Mutex::new(Vec::new()),
        });
        let sh2 = sh.clone();
        std::thread::Builder::new().name("cdp-reader".into()).spawn(move || read_loop(reader, sh2)).map_err(|e| fail(e.to_string()))?;
        Ok(Cdp { sh })
    }

    pub fn is_closed(&self) -> bool {
        self.sh.closed.load(Ordering::SeqCst)
    }

    /// Soketi kapatır; okuyucu iş parçacığı biter, bekleyen çağrılar hata alır.
    pub fn close(&self) {
        let _ = self.sh.raw.shutdown(std::net::Shutdown::Both);
    }

    /// Olay abonesi ekler (okuyucu iş parçacığında, kilitsiz çağrılır; kısa tutulmalı).
    pub fn subscribe(&self, f: Subscriber) {
        self.sh.subs.lock().unwrap_or_else(|e| e.into_inner()).push(f);
    }

    /// Şu ana kadarki son olay sıra numarası. Eylemden ÖNCE alınır.
    pub fn mark(&self) -> u64 {
        self.sh.log.lock().unwrap_or_else(|e| e.into_inner()).seq
    }

    /// Çağrıyı gönderir, cevabı `Pending::wait` ile beklenir.
    pub fn send(&self, session: Option<&str>, method: &str, params: Value) -> Result<Pending, CdpError> {
        if self.is_closed() {
            return Err(CdpError::closed());
        }
        let id = self.sh.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = channel();
        self.sh.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = Value::String(s.to_string());
        }
        let text = msg.to_string();
        let res = {
            let mut w = self.sh.writer.lock().unwrap_or_else(|e| e.into_inner());
            w.send(Message::text(text))
        };
        if res.is_err() {
            self.sh.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(CdpError::closed());
        }
        Ok(Pending { method: method.to_string(), id, rx, sh: self.sh.clone() })
    }

    pub fn call(&self, session: Option<&str>, method: &str, params: Value, timeout: Duration) -> Result<Value, CdpError> {
        self.send(session, method, params)?.wait(timeout)
    }

    /// `since` sıra numarasından sonra gelen, `session` oturumuna ait ilk olayı bekler; `pred` doğru
    /// dönünce olay verilir. `pred` olayları sırayla görür (durum tutabilir). Yoklama yok.
    pub fn wait_event<F: FnMut(&CdpEvent) -> bool>(&self, session: Option<&str>, since: u64, timeout: Duration, mut pred: F) -> Result<CdpEvent, CdpError> {
        let deadline = Instant::now() + timeout;
        let mut cursor = since;
        loop {
            let fresh: Vec<Arc<CdpEvent>> = {
                let mut g = self.sh.log.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    let v: Vec<Arc<CdpEvent>> = g.events.iter().filter(|e| e.seq > cursor).cloned().collect();
                    if !v.is_empty() {
                        break v;
                    }
                    if self.is_closed() {
                        return Err(CdpError::closed());
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(CdpError::timeout("olay bekleme"));
                    }
                    let (ng, _) = self.sh.cond.wait_timeout(g, deadline - now).unwrap_or_else(|e| e.into_inner());
                    g = ng;
                }
            };
            for e in fresh {
                cursor = e.seq;
                if e.session.as_deref() == session && pred(&e) {
                    return Ok((*e).clone());
                }
            }
        }
    }

    /// Halka tampondaki olaylardan `since` sonrası olanlar (sınama ve hata ayıklama için).
    pub fn events_since(&self, since: u64) -> Vec<CdpEvent> {
        let g = self.sh.log.lock().unwrap_or_else(|e| e.into_inner());
        g.events.iter().filter(|e| e.seq > since).map(|e| (**e).clone()).collect()
    }
}

fn read_loop(mut ws: WebSocket<TcpStream>, sh: Arc<Sh>) {
    loop {
        let msg = match ws.read() {
            Ok(m) => m,
            Err(_) => break,
        };
        let text = match msg {
            Message::Text(t) => t,
            Message::Close(_) => break,
            _ => continue,
        };
        let Ok(v) = serde_json::from_str::<Value>(text.as_str()) else { continue };
        if let Some(id) = v.get("id").and_then(|x| x.as_u64()) {
            let tx = sh.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            if let Some(tx) = tx {
                let reply = match v.get("error") {
                    Some(e) => Err(CdpError {
                        code: e.get("code").and_then(|c| c.as_i64()).unwrap_or(0),
                        message: e.get("message").and_then(|m| m.as_str()).unwrap_or("").to_string(),
                        closed: false,
                        timeout: false,
                    }),
                    None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = tx.send(reply);
            }
        } else if let Some(method) = v.get("method").and_then(|m| m.as_str()) {
            let ev = {
                let mut g = sh.log.lock().unwrap_or_else(|e| e.into_inner());
                g.seq += 1;
                let ev = Arc::new(CdpEvent {
                    seq: g.seq,
                    session: v.get("sessionId").and_then(|s| s.as_str()).map(|s| s.to_string()),
                    method: method.to_string(),
                    params: v.get("params").cloned().unwrap_or(Value::Null),
                });
                // Ekran yayını kareleri büyüktür (yüzlerce KB): halka tampona yalnız üst verisi girer, tam olay abonelere gider.
                if ev.method == "Page.screencastFrame" {
                    let light = CdpEvent { seq: ev.seq, session: ev.session.clone(), method: ev.method.clone(), params: ev.params.get("metadata").cloned().unwrap_or(Value::Null) };
                    g.events.push_back(Arc::new(light));
                } else {
                    g.events.push_back(ev.clone());
                }
                while g.events.len() > LOG_CAP {
                    g.events.pop_front();
                }
                ev
            };
            // Önce aboneler (durum güncellemesi: gezinme sayacı vb.), sonra bekleyenler uyanır.
            let subs: Vec<Subscriber> = sh.subs.lock().unwrap_or_else(|e| e.into_inner()).clone();
            for s in subs {
                s(&ev);
            }
            sh.cond.notify_all();
        }
    }
    sh.closed.store(true, Ordering::SeqCst);
    // Bekleyen çağrıların göndericileri düşer: `recv_timeout` hemen `Disconnected` verir.
    sh.pending.lock().unwrap_or_else(|e| e.into_inner()).clear();
    // `log` kilidi alınıp bırakılır: bekleyen `wait_event` çağrısı uyanmadan önce `closed` görünür olsun.
    drop(sh.log.lock().unwrap_or_else(|e| e.into_inner()));
    sh.cond.notify_all();
}
