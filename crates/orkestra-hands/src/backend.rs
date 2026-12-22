//! Arka uç arayüzü (MIMARI §16.1, karar 15). İki uygulaması var: `win::WindowsBackend` (gerçek
//! masaüstü) ve `mock::MockBackend` (kayıt tutan sahte). Komut mantığı (`handlers/`) yalnız bu arayüzü
//! bilir; Windows'a özgü hiçbir şey arayüzün dışına çıkmaz.
//!
//! Koordinatlar bu dosyada her zaman FİZİKSEL sanal masaüstü pikselidir (program her ekran için
//! DPI bilinçlidir; birincil ekranın sol üstü (0,0), başka ekranlar negatif olabilir). Modelin
//! görüntü koordinatı `coords` modülünde fiziksele çevrilir.

use crate::protocol::HResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
}

/// Bir ekran (`pc.screens`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScreenInfo {
    /// `screen:<sıra>`; sıra birincil ekranda 0, sonra soldan sağa.
    pub id: String,
    pub name: String,
    /// Sanal masaüstündeki fiziksel konum ve boyut (dönüklük uygulanmış, yani dik görünen boyut).
    pub rect: Rect,
    /// Ölçek (1.0, 1.5, 2.0 ...).
    pub scale: f64,
    /// Dönüklük derecesi: 0, 90, 180, 270.
    pub rotation: u32,
    pub primary: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum CaptureTarget {
    /// Bütün sanal masaüstü (bütün ekranlar tek yüzeyde).
    Desktop,
    /// `screen:<n>`.
    Screen(String),
    /// `w:<hwnd hex>` pencere kimliği.
    Window(String),
    /// Fiziksel sanal masaüstü bölgesi.
    Region(Rect),
}

/// Yakalanan ham görüntü: sol üstten, satır satır, RGBA8. Boyut yakalanan alanın fiziksel boyutudur
/// (dik; dönük ekran arka uçta döndürülmüş gelir). `origin` yakalanan alanın sanal masaüstündeki sol üstüdür.
#[derive(Clone, Debug)]
pub struct RawImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub origin: (i32, i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// Klavye olayı kaynağı: tarama kodu (tuş bileşimleri) ya da UTF-16 birimi (yazma).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyCode {
    Scan { scan: u16, extended: bool },
    Unicode(u16),
}

/// Pencere (`pc.windows`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    /// `w:<hwnd onaltılı>`.
    pub id: String,
    pub title: String,
    pub class: String,
    pub pid: u32,
    /// Süreç dosya adı (`notepad.exe`).
    pub process: String,
    pub rect: Rect,
    pub visible: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub foreground: bool,
    /// Pencerenin süreci yönetici yetkisiyle çalışıyor (UIPI: giriş ulaşmaz).
    pub elevated: bool,
    /// Pencerenin çoğunlukla bulunduğu ekran (`screen:<n>`).
    pub screen: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum WindowOp {
    Focus,
    Move { x: i32, y: i32 },
    Resize { w: i32, h: i32 },
    Minimize,
    Maximize,
    Restore,
    Close,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppInfo {
    /// Görünen ad ya da süreç adı.
    pub name: String,
    pub pid: u32,
    pub path: Option<String>,
    pub windows: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct LaunchSpec {
    /// Dosya yolu, program adı ya da `shell:` / URL adresi.
    pub target: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    /// Pencere görünene dek en çok bu kadar ms bekle (0 = bekleme).
    pub wait_window_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    pub path: Option<String>,
    pub threads: u32,
    pub memory_bytes: Option<u64>,
}

/// UI Automation öğesi. `index` bu ağaç çağrısındaki numaradır (modele verilen numara); `key` arka ucun
/// öğeyi yeniden bulmak için kullandığı kalıcı anahtardır (aynı öğe iki ağaç çağrısında aynı key'i alır).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ElementNode {
    pub index: u32,
    pub key: String,
    pub parent: Option<u32>,
    pub depth: u32,
    pub name: String,
    /// Denetim türü (`Button`, `Edit`, `ListItem`, ...).
    pub role: String,
    pub automation_id: String,
    pub class: String,
    pub value: Option<String>,
    /// `enabled`, `focused`, `checked`, `unchecked`, `expanded`, `collapsed`, `selected`, `offscreen`, `readonly`, `password` ...
    pub states: Vec<String>,
    /// Yapılabilen eylemler: `invoke`, `set_value`, `toggle`, `expand`, `collapse`, `select`, `scroll`, `focus`.
    pub actions: Vec<String>,
    pub rect: Rect,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct TreeOpts {
    pub max_elements: u32,
    pub depth: u32,
    /// Ad, tür ya da değerde geçen sözcük (küçük büyük harf fark etmez); boşsa hepsi.
    pub query: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tree {
    pub window: String,
    pub nodes: Vec<ElementNode>,
    /// `max_elements` yüzünden kesildi.
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ElementAction {
    Invoke,
    SetValue(String),
    /// `Some(true)` işaretle, `Some(false)` kaldır, `None` çevir.
    Toggle(Option<bool>),
    /// `true` aç, `false` kapat.
    Expand(bool),
    Select,
    /// Tekerlek adımı (+ aşağı/sağ).
    Scroll { dx: i32, dy: i32 },
    Focus,
}

/// Öğe eylemi arka planda (fareyi ve ön planı oynatmadan) yapıldı mı, ön planda mı.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    Background,
    Foreground,
}

/// Kullanıcı girişi olayları (karar 11). Arka uç kendi gönderdiği girişi enjekte bayrağıyla ayırır
/// ve burada YALNIZ gerçek kullanıcı girişini bildirir.
#[derive(Clone, Debug, PartialEq)]
pub enum UserEvent {
    /// Fare, son kendi eyleminden sonra beklenen konumdan `distance` piksel uzaklaştı.
    MouseMoved { distance: u32 },
    /// Durdurma tuşu bileşimine basıldı.
    StopKey,
}

pub type UserSink = std::sync::Arc<dyn Fn(UserEvent) + Send + Sync>;

pub trait Backend: Send + Sync {
    fn name(&self) -> &'static str;

    // --- Ekran ---------------------------------------------------------------------------
    fn screens(&self) -> HResult<Vec<ScreenInfo>>;
    fn capture(&self, target: &CaptureTarget) -> HResult<RawImage>;
    fn cursor_pos(&self) -> HResult<(i32, i32)>;

    // --- Giriş (fiziksel sanal masaüstü pikseli) --------------------------------------------
    /// Fareyi mutlak konuma taşır (sanal masaüstü bayraklarıyla; çok ekranda tek yüzey).
    fn mouse_move(&self, x: i32, y: i32) -> HResult<()>;
    fn mouse_button(&self, button: Button, down: bool) -> HResult<()>;
    /// Tekerlek: `dy` > 0 aşağı, `dx` > 0 sağa; birim tekerlek adımı.
    fn mouse_wheel(&self, dx: i32, dy: i32) -> HResult<()>;
    fn key_event(&self, key: KeyCode, down: bool) -> HResult<()>;
    /// Giriş göndermeden önce hedefin yönetici yetkisiyle çalışıp çalışmadığına bakmak için:
    /// verilen noktadaki üst pencere (yoksa None).
    fn window_at(&self, x: i32, y: i32) -> HResult<Option<WindowInfo>>;
    fn foreground_window(&self) -> HResult<Option<WindowInfo>>;

    // --- Pencere ve uygulama ---------------------------------------------------------------
    fn windows(&self) -> HResult<Vec<WindowInfo>>;
    fn window_op(&self, id: &str, op: &WindowOp) -> HResult<WindowInfo>;
    fn apps(&self) -> HResult<Vec<AppInfo>>;
    fn launch(&self, spec: &LaunchSpec) -> HResult<AppInfo>;

    // --- Uygulama öğeleri (UI Automation) ---------------------------------------------------
    fn tree(&self, window: &str, opts: &TreeOpts) -> HResult<Tree>;
    /// Arka plan yolu: UI Automation kalıbıyla, fareyi ve ön planı oynatmadan. Kalıp yoksa
    /// `HandsError{code:"no_pattern"}` döner (ön plana düşmeyi motor ayara göre yapar).
    fn element_action(&self, window: &str, key: &str, action: &ElementAction) -> HResult<Delivery>;

    // --- Sistem ------------------------------------------------------------------------------
    fn processes(&self) -> HResult<Vec<ProcessInfo>>;
    fn kill_process(&self, pid: u32) -> HResult<()>;
    fn clipboard_get(&self) -> HResult<Option<String>>;
    fn clipboard_set(&self, text: &str) -> HResult<()>;
    fn notify(&self, title: &str, body: &str) -> HResult<()>;
    /// `key` = `HKCU\Software\X`; `name` boşsa varsayılan değer. Döner: {kind, value} ya da hata.
    fn registry_get(&self, key: &str, name: &str) -> HResult<Value>;
    fn registry_set(&self, key: &str, name: &str, kind: &str, value: &Value) -> HResult<()>;
    /// `name` None ise anahtarın kendisi silinir.
    fn registry_delete(&self, key: &str, name: Option<&str>) -> HResult<()>;

    // --- Kullanıcıyla aynı masaüstü ----------------------------------------------------------
    /// Kullanıcı girişi izlemesini başlatır (bir kez). `stop_key` bileşimi ve fare eşiği `sink`'e gider.
    fn start_user_monitor(&self, sink: UserSink, stop_key: &str, move_px: u32) -> HResult<()>;
    /// Eller kendi fare eylemini bitirdi: beklenen imleç konumu (kullanıcı hareketi ölçümünün çıpası).
    fn note_own_cursor(&self, x: i32, y: i32);
    /// Ekranda küçük gösterge (açık/kapalı). Kapalıyken pencere kapatılır.
    fn indicator(&self, on: bool, text: &str) -> HResult<()>;
}
