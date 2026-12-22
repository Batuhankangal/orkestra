//! UI Automation (MIMARI §16.1, karar 9, 10, 14): pencerenin öğe ağacını okur ve öğe eylemlerini
//! arka planda (kalıpla, fareyi ve ön planı oynatmadan) yapar.
//!
//! - Ağaç denetim görünümü (ControlView) ile derinlik öncelikli okunur; `index` ziyaret sırasıdır
//!   (sorgu verilse de verilmese de aynı pencere değişmedikçe aynı numara).
//! - `query`: ad, tür ya da değerde geçen sözcük (küçük büyük harf fark etmez). Uyan öğenin ata zinciri
//!   de listeye girer (`parent` numaraları listede geçerli kalır). `max_elements` uyan öğe sayısını sınırlar.
//! - `key`: UIA RuntimeId'den (`r:...`); RuntimeId yoksa üst zincir yolundan (`p:...`). Aynı öğe iki
//!   ağaç çağrısında aynı key'i verir.
//! - Öğe nesneleri pencere başına bir önbellekte `key → IUIAutomationElement` tutulur; yeni `tree`
//!   çağrısı o pencerenin kaydını yeniler.
//! - Her çağrı kendi iş parçacığında ve 5 saniye zaman aşımıyla koşar; yanıt vermeyen pencere
//!   `uia_timeout` verir. COM çok iş parçacıklı daireye (MTA) her iş parçacığında bir kez girer.
//! - Parola alanlarının değeri okunmaz.

use crate::backend::*;
use crate::protocol::{HResult, HandsError};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound};
use windows::Win32::UI::Accessibility::*;
use windows::core::{BSTR, Interface};

/// UIA çağrısının en çok bekleneceği süre.
const CALL_TIMEOUT: Duration = Duration::from_millis(5000);
/// Ağaç yürüyüşünün kendi süre sınırı (zaman aşımından önce kısmi sonuçla döner).
const WALK_BUDGET: Duration = Duration::from_millis(2500);
/// Tek bir UIA isteğinin (yanıt vermeyen uygulama) en çok bekleneceği süre, ms.
const PROVIDER_TIMEOUT_MS: u32 = 1500;
/// Bir okumada en çok bu kadar öğe ziyaret edilir (sorguda uymayanlar dahil).
const VISIT_CAP: usize = 8000;
/// Uzun ad ve değerler bu kadar karakterde kesilir.
const TEXT_CAP: usize = 300;
const RPC_DISCONNECTED: i32 = 0x80010108u32 as i32;
const RPC_UNAVAILABLE: i32 = 0x800706BAu32 as i32;
const RPC_FAILED: i32 = 0x800706BEu32 as i32;
const UIA_E_NOTENABLED: i32 = 0x80040200u32 as i32;
const UIA_E_UNAVAILABLE: i32 = 0x80040201u32 as i32;
const UIA_E_NOTSUPPORTED: i32 = 0x80040204u32 as i32;

/// UI Automation nesneleri çok iş parçacıklı dairede (MTA) her iş parçacığından çağrılabilir; sarmalayıcı
/// bunu derleyiciye bildirir. Nesneler yalnız MTA'ya girmiş iş parçacıklarında kullanılır (`with_timeout`).
struct Mta<T>(T);
unsafe impl<T> Send for Mta<T> {}
unsafe impl<T> Sync for Mta<T> {}

type ElemCache = HashMap<String, HashMap<String, Mta<IUIAutomationElement>>>;

fn cache() -> &'static Mutex<ElemCache> {
    static C: OnceLock<Mutex<ElemCache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// COM'un çok iş parçacıklı dairesini süreç boyunca açık tutan iş parçacığı (öğe nesneleri önbellekte,
/// onları yaratan geçici iş parçacıkları bitse de geçerli kalır).
fn keep_mta() {
    static K: OnceLock<()> = OnceLock::new();
    K.get_or_init(|| {
        let _ = std::thread::Builder::new().name("hands-com-mta".into()).spawn(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        });
    });
}

/// `f`'yi COM'a girmiş yeni bir iş parçacığında koşturur; `limit` içinde bitmezse `uia_timeout`.
fn with_timeout<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> HResult<T> + Send + 'static) -> Result<HResult<T>, HandsError> {
    keep_mta();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("hands-uia".into())
        .stack_size(8 << 20)
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let _ = tx.send(f());
        })
        .map_err(|e| HandsError::new("uia_error", format!("UI Automation iş parçacığı açılamadı: {e}")))?;
    rx.recv_timeout(limit).map_err(|_| {
        HandsError::new("uia_timeout", format!("Pencere {} saniyede yanıt vermedi (kilitlenmiş olabilir); öğe okuma ya da eylem iptal edildi.", limit.as_secs()))
    })
}

fn automation() -> HResult<IUIAutomation> {
    unsafe {
        let a = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
            .or_else(|_| CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
            .map_err(|e| HandsError::new("uia_error", format!("UI Automation başlatılamadı: {e}")))?;
        // Yanıt vermeyen uygulama tek tek çağrıları kilitlemesin (IUIAutomation6 yoksa dış zaman aşımı yeter).
        if let Ok(a6) = a.cast::<IUIAutomation6>() {
            let _ = a6.SetConnectionTimeout(PROVIDER_TIMEOUT_MS);
            let _ = a6.SetTransactionTimeout(PROVIDER_TIMEOUT_MS);
        }
        Ok(a)
    }
}

fn parse_hwnd(id: &str) -> HResult<HWND> {
    let hex = id.strip_prefix("w:").ok_or_else(|| HandsError::bad_params(format!("Pencere kimliği `w:<onaltılı>` biçiminde olmalı: {id}")))?;
    let v = usize::from_str_radix(hex, 16).map_err(|_| HandsError::bad_params(format!("Pencere kimliği çözülemedi: {id}")))?;
    Ok(HWND(v as *mut c_void))
}

fn is_gone(code: i32) -> bool {
    code == UIA_E_UNAVAILABLE || code == RPC_DISCONNECTED || code == RPC_UNAVAILABLE || code == RPC_FAILED
}

fn stale() -> HandsError {
    HandsError::new("stale_element", "Öğe artık yok (pencere ya da içerik değişti): önce pc.tree ile ağacı yenile.")
}

fn map_err(e: windows::core::Error, what: &str) -> HandsError {
    let c = e.code().0;
    if is_gone(c) {
        stale()
    } else if c == UIA_E_NOTENABLED {
        HandsError::new("disabled", format!("Öğe kapalı (enabled=false); {what} yapılamadı."))
    } else if c == UIA_E_NOTSUPPORTED {
        HandsError::new("no_pattern", format!("Öğe {what} eylemini desteklemiyor."))
    } else {
        HandsError::new("uia_error", format!("{what} başarısız: {e}"))
    }
}

fn role_name(id: i32) -> &'static str {
    match id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50017 => "StatusBar",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50022 => "ToolTip",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50027 => "Thumb",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50034 => "Header",
        50035 => "HeaderItem",
        50036 => "Table",
        50037 => "TitleBar",
        50038 => "Separator",
        50039 => "SemanticZoom",
        50040 => "AppBar",
        _ => "Control",
    }
}

fn cap_text(s: String) -> String {
    if s.chars().count() > TEXT_CAP {
        let mut t: String = s.chars().take(TEXT_CAP).collect();
        t.push('…');
        t
    } else {
        s
    }
}

unsafe fn runtime_id(el: &IUIAutomationElement) -> Option<String> {
    unsafe {
        let psa = el.GetRuntimeId().ok()?;
        if psa.is_null() {
            return None;
        }
        let mut parts: Vec<String> = vec![];
        let (lb, ub) = match (SafeArrayGetLBound(psa, 1), SafeArrayGetUBound(psa, 1)) {
            (Ok(l), Ok(u)) => (l, u),
            _ => {
                let _ = SafeArrayDestroy(psa);
                return None;
            }
        };
        for i in lb..=ub.min(lb + 16) {
            let mut v: i32 = 0;
            if SafeArrayGetElement(psa, &i, &mut v as *mut i32 as *mut c_void).is_err() {
                let _ = SafeArrayDestroy(psa);
                return None;
            }
            parts.push(format!("{:x}", v as u32));
        }
        let _ = SafeArrayDestroy(psa);
        if parts.is_empty() { None } else { Some(format!("r:{}", parts.join(".")) ) }
    }
}

/// Kalıbı ister: `Ok(None)` kalıp yok, `Err` öğe yok olmuş.
unsafe fn pattern<T: Interface>(el: &IUIAutomationElement, id: UIA_PATTERN_ID) -> HResult<Option<T>> {
    unsafe {
        match el.GetCurrentPattern(id) {
            Ok(u) => Ok(u.cast::<T>().ok()),
            Err(e) if is_gone(e.code().0) => Err(stale()),
            Err(_) => Ok(None),
        }
    }
}

struct Entry {
    node: ElementNode,
    el: IUIAutomationElement,
    matched: bool,
}

struct Walk {
    walker: IUIAutomationTreeWalker,
    max: usize,
    depth: u32,
    query: Option<String>,
    deadline: Instant,
    entries: Vec<Entry>,
    matched: usize,
    truncated: bool,
    seen_keys: HashMap<String, u32>,
}

unsafe fn read_node(el: &IUIAutomationElement, index: u32, parent: Option<u32>, depth: u32, parent_key: &str, seen: &mut HashMap<String, u32>) -> ElementNode {
    unsafe {
        let s = |r: windows::core::Result<BSTR>| r.map(|b| b.to_string()).unwrap_or_default();
        let name = cap_text(s(el.CurrentName()));
        let role = role_name(el.CurrentControlType().map(|c| c.0).unwrap_or(0)).to_string();
        let automation_id = s(el.CurrentAutomationId());
        let class = s(el.CurrentClassName());
        let rect = el.CurrentBoundingRectangle().map(|r| Rect::new(r.left, r.top, (r.right - r.left).max(0), (r.bottom - r.top).max(0))).unwrap_or_default();
        let b = |r: windows::core::Result<windows::core::BOOL>| r.map(|v| v.as_bool()).unwrap_or(false);
        let enabled = b(el.CurrentIsEnabled());
        let focused = b(el.CurrentHasKeyboardFocus());
        let offscreen = b(el.CurrentIsOffscreen());
        let password = b(el.CurrentIsPassword());
        let focusable = b(el.CurrentIsKeyboardFocusable());

        let mut states: Vec<String> = vec![];
        let mut actions: Vec<String> = vec![];
        let mut value: Option<String> = None;
        states.push(if enabled { "enabled" } else { "disabled" }.to_string());
        if focused {
            states.push("focused".into());
        }
        if offscreen {
            states.push("offscreen".into());
        }
        if password {
            states.push("password".into());
        }
        if let Ok(Some(p)) = pattern::<IUIAutomationInvokePattern>(el, UIA_InvokePatternId) {
            let _ = p;
            actions.push("invoke".into());
        }
        if let Ok(Some(p)) = pattern::<IUIAutomationValuePattern>(el, UIA_ValuePatternId) {
            let ro = b(p.CurrentIsReadOnly());
            if ro {
                states.push("readonly".into());
            } else {
                actions.push("set_value".into());
            }
            if !password {
                value = Some(cap_text(s(p.CurrentValue())));
            }
        }
        if let Ok(Some(p)) = pattern::<IUIAutomationTogglePattern>(el, UIA_TogglePatternId) {
            actions.push("toggle".into());
            if let Ok(st) = p.CurrentToggleState() {
                states.push(if st == ToggleState_On { "checked" } else if st == ToggleState_Off { "unchecked" } else { "indeterminate" }.into());
            }
        }
        if let Ok(Some(p)) = pattern::<IUIAutomationExpandCollapsePattern>(el, UIA_ExpandCollapsePatternId) {
            if let Ok(st) = p.CurrentExpandCollapseState() {
                if st != ExpandCollapseState_LeafNode {
                    states.push(if st == ExpandCollapseState_Collapsed { "collapsed" } else { "expanded" }.into());
                    actions.push("expand".into());
                    actions.push("collapse".into());
                }
            }
        }
        if let Ok(Some(p)) = pattern::<IUIAutomationSelectionItemPattern>(el, UIA_SelectionItemPatternId) {
            actions.push("select".into());
            if b(p.CurrentIsSelected()) {
                states.push("selected".into());
            }
        }
        if matches!(pattern::<IUIAutomationScrollPattern>(el, UIA_ScrollPatternId), Ok(Some(_))) || matches!(pattern::<IUIAutomationScrollItemPattern>(el, UIA_ScrollItemPatternId), Ok(Some(_))) {
            actions.push("scroll".into());
        }
        if focusable {
            actions.push("focus".into());
        }

        let base = match runtime_id(el) {
            Some(k) => k,
            None => format!("p:{parent_key}/{role}:{automation_id}:{name}"),
        };
        let n = seen.entry(base.clone()).or_insert(0);
        let key = if *n == 0 { base } else { format!("{base}~{n}") };
        *n += 1;
        ElementNode { index, key, parent, depth, name, role, automation_id, class, value, states, actions, rect }
    }
}

fn matches_query(n: &ElementNode, q: &str) -> bool {
    n.name.to_lowercase().contains(q) || n.role.to_lowercase().contains(q) || n.value.as_deref().unwrap_or("").to_lowercase().contains(q)
}

/// Öğeyi ve altını okur. `false` döner: yürüyüş durmalı.
unsafe fn visit(w: &mut Walk, el: IUIAutomationElement, depth: u32, parent: Option<u32>, parent_key: &str) -> bool {
    unsafe {
        if w.matched >= w.max {
            w.truncated = true;
            return false;
        }
        if w.entries.len() >= VISIT_CAP || Instant::now() >= w.deadline {
            w.truncated = true;
            return false;
        }
        let index = w.entries.len() as u32;
        let node = read_node(&el, index, parent, depth, parent_key, &mut w.seen_keys);
        let matched = w.query.as_deref().is_none_or(|q| matches_query(&node, q));
        if matched {
            w.matched += 1;
        }
        let key = node.key.clone();
        w.entries.push(Entry { node, el: el.clone(), matched });
        if w.depth > 0 && depth + 1 >= w.depth {
            return true;
        }
        let mut child = w.walker.GetFirstChildElement(&el).ok();
        while let Some(ch) = child {
            if !visit(w, ch.clone(), depth + 1, Some(index), &key) {
                return false;
            }
            child = w.walker.GetNextSiblingElement(&ch).ok();
        }
        true
    }
}

fn read_tree(window: String, opts: TreeOpts) -> HResult<Tree> {
    let hwnd = parse_hwnd(&window)?;
    unsafe {
        let auto = automation()?;
        // ElementFromHandle eşzamanlı çağrılarda ara sıra E_FAIL verir: kısa aralıkla 3 kez dene.
        let mut attempt = 0;
        let root = loop {
            match auto.ElementFromHandle(hwnd) {
                Err(e) if e.code().0 == 0x80004005u32 as i32 && attempt < 3 => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(60));
                }
                other => break other,
            }
        }
        .map_err(|e| {
            if is_gone(e.code().0) || e.code().0 == 0x80070578u32 as i32 {
                HandsError::not_found(format!("{window} adlı pencere yok ya da öğe ağacı alınamıyor."))
            } else {
                map_err(e, "pencere öğesini alma")
            }
        })?;
        let walker = auto.ControlViewWalker().map_err(|e| map_err(e, "ağaç yürüteci"))?;
        let query = opts.query.as_deref().filter(|q| !q.is_empty()).map(str::to_lowercase);
        let mut w = Walk {
            walker,
            max: if opts.max_elements == 0 { 300 } else { opts.max_elements as usize },
            depth: opts.depth,
            query,
            deadline: Instant::now() + WALK_BUDGET,
            entries: vec![],
            matched: 0,
            truncated: false,
            seen_keys: HashMap::new(),
        };
        visit(&mut w, root, 0, None, "");
        // Uyanlar ve ata zincirleri (sondan başa işaretle: ata her zaman önce gelir).
        let n = w.entries.len();
        let mut keep: Vec<bool> = w.entries.iter().map(|e| e.matched).collect();
        for i in (0..n).rev() {
            if keep[i] {
                if let Some(p) = w.entries[i].node.parent {
                    keep[p as usize] = true;
                }
            }
        }
        let mut nodes = vec![];
        let mut els: HashMap<String, Mta<IUIAutomationElement>> = HashMap::new();
        for (i, e) in w.entries.into_iter().enumerate() {
            if keep[i] {
                els.insert(e.node.key.clone(), Mta(e.el));
                nodes.push(e.node);
            }
        }
        cache().lock().unwrap_or_else(|e| e.into_inner()).insert(window.clone(), els);
        Ok(Tree { window, nodes, truncated: w.truncated })
    }
}

/// `window` = `w:<hwnd hex>`.
pub fn tree(window: &str, opts: &TreeOpts) -> HResult<Tree> {
    let (w, o) = (window.to_string(), opts.clone());
    with_timeout(CALL_TIMEOUT, move || read_tree(w, o))?
}

fn pat_missing(what: &str) -> HandsError {
    HandsError::new("no_pattern", format!("Öğede {what} kalıbı yok."))
}

unsafe fn perform(el: &IUIAutomationElement, action: &ElementAction) -> HResult<()> {
    unsafe {
        // Önce öğenin yaşadığını ve açık olduğunu doğrula (yok olmuş öğede kalıp hatası yanıltır).
        match el.CurrentIsEnabled() {
            Err(e) => return Err(map_err(e, "öğeyi okuma")),
            Ok(en) if !en.as_bool() => return Err(HandsError::new("disabled", "Öğe kapalı (enabled=false); eylem yapılamadı.")),
            Ok(_) => {}
        }
        match action {
            ElementAction::Invoke => {
                let p = pattern::<IUIAutomationInvokePattern>(el, UIA_InvokePatternId)?.ok_or_else(|| pat_missing("Invoke"))?;
                p.Invoke().map_err(|e| map_err(e, "Invoke"))
            }
            ElementAction::SetValue(text) => {
                let p = pattern::<IUIAutomationValuePattern>(el, UIA_ValuePatternId)?.ok_or_else(|| pat_missing("Value"))?;
                if p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(false) {
                    return Err(HandsError::new("readonly", "Öğe salt okunur; değer yazılamaz."));
                }
                p.SetValue(&BSTR::from(text.as_str())).map_err(|e| map_err(e, "SetValue"))
            }
            ElementAction::Toggle(want) => {
                let p = pattern::<IUIAutomationTogglePattern>(el, UIA_TogglePatternId)?.ok_or_else(|| pat_missing("Toggle"))?;
                if let Some(t) = want {
                    let now = p.CurrentToggleState().map_err(|e| map_err(e, "Toggle durumu"))?;
                    let target = if *t { ToggleState_On } else { ToggleState_Off };
                    if now == target {
                        return Ok(());
                    }
                }
                p.Toggle().map_err(|e| map_err(e, "Toggle"))
            }
            ElementAction::Expand(open) => {
                let p = pattern::<IUIAutomationExpandCollapsePattern>(el, UIA_ExpandCollapsePatternId)?.ok_or_else(|| pat_missing("ExpandCollapse"))?;
                if *open { p.Expand() } else { p.Collapse() }.map_err(|e| map_err(e, "Expand/Collapse"))
            }
            ElementAction::Select => {
                let p = pattern::<IUIAutomationSelectionItemPattern>(el, UIA_SelectionItemPatternId)?.ok_or_else(|| pat_missing("SelectionItem"))?;
                p.Select().map_err(|e| map_err(e, "Select"))
            }
            ElementAction::Scroll { dx, dy } => {
                if *dx == 0 && *dy == 0 {
                    let p = pattern::<IUIAutomationScrollItemPattern>(el, UIA_ScrollItemPatternId)?.ok_or_else(|| pat_missing("ScrollItem"))?;
                    return p.ScrollIntoView().map_err(|e| map_err(e, "ScrollIntoView"));
                }
                let p = pattern::<IUIAutomationScrollPattern>(el, UIA_ScrollPatternId)?.ok_or_else(|| pat_missing("Scroll"))?;
                let amount = |v: i32| if v > 0 { ScrollAmount_SmallIncrement } else if v < 0 { ScrollAmount_SmallDecrement } else { ScrollAmount_NoAmount };
                let steps = dx.unsigned_abs().max(dy.unsigned_abs()).min(50);
                for i in 0..steps {
                    let h = if i < dx.unsigned_abs() { amount(*dx) } else { ScrollAmount_NoAmount };
                    let v = if i < dy.unsigned_abs() { amount(*dy) } else { ScrollAmount_NoAmount };
                    p.Scroll(h, v).map_err(|e| map_err(e, "Scroll"))?;
                }
                Ok(())
            }
            ElementAction::Focus => el.SetFocus().map_err(|e| map_err(e, "SetFocus")),
        }
    }
}

/// Arka plan eylemi: kalıpla; fare ve ön plan oynamaz. Kalıp yoksa `no_pattern`, öğe yoksa `stale_element`.
pub fn element_action(window: &str, key: &str, action: &ElementAction) -> HResult<Delivery> {
    let el = cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(window)
        .and_then(|m| m.get(key))
        .map(|m| Mta(m.0.clone()))
        .ok_or_else(|| HandsError::new("stale_element", "Öğe önbellekte yok: önce pc.tree ile ağacı yenile."))?;
    let a = action.clone();
    // Invoke bazı uygulamalarda kalıcı pencere (iletişim kutusu) açıp dönmez: kısa sürede dönmezse
    // eylem verilmiş sayılır (bekleyen çağrı arka planda kalır).
    let limit = if matches!(action, ElementAction::Invoke) { Duration::from_millis(1500) } else { CALL_TIMEOUT };
    match with_timeout(limit, move || {
        let el = el;
        unsafe { perform(&el.0, &a) }
    }) {
        Ok(r) => r.map(|_| Delivery::Background),
        Err(t) if matches!(action, ElementAction::Invoke) && t.code == "uia_timeout" => Ok(Delivery::Background),
        Err(t) => Err(t),
    }
}
