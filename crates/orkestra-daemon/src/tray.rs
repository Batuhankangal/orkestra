//! Sistem tepsisi simgesi (çekirdek süreci içinde).
//!
//! Windows'ta simge, menü ve Win32 ileti döngüsü tek bir ayrılmış iş parçacığında yaşar:
//! tray-icon gizli penceresini ve muda menü alt sınıflamasını onları oluşturan iş parçacığına
//! bağlar, `Menu` de `Send` değildir. tray-icon (0.28.0) ve muda olayları `DispatchMessageW`
//! içinde aynı iş parçacığında üretilip küresel kanallara yazılır; döngü her iletiden sonra
//! kanalları boşaltır. Boştayken `GetMessageW` bekler, işlemci yüzde 0'da kalır.
//! Küresel `set_event_handler` kullanılmaz (tray-icon'da bir kez kurulabilir).
//!
//! Kullanıcıya görünen metinler çağırandan `TrayLabels` ile gelir.

use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Tepsi simgesinin metinleri.
#[derive(Debug, Clone)]
pub struct TrayLabels {
    pub tooltip: String,
    pub open_window: String,
    pub quit: String,
}

/// Masaüstü penceresini (`orkestra-desktop`) ayrık süreç olarak açar.
/// Program `ORKESTRA_DESKTOP_EXE` ortam değişkeninden, yoksa çekirdek programının yanından alınır.
/// Pencere zaten açıksa yeni süreç tek kopya eklentisiyle var olan pencereyi öne getirip kapanır.
pub fn open_desktop_window() -> anyhow::Result<()> {
    let exe = desktop_exe()?;
    if !exe.is_file() {
        anyhow::bail!("desktop program not found: {}", exe.display());
    }
    let mut cmd = Command::new(&exe);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(parent) = exe.parent() {
        cmd.current_dir(parent);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS};
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    cmd.spawn()
        .map_err(|e| anyhow::anyhow!("desktop program could not start ({}): {e}", exe.display()))?;
    Ok(())
}

fn desktop_exe() -> anyhow::Result<PathBuf> {
    if let Some(p) = std::env::var_os("ORKESTRA_DESKTOP_EXE").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let me = std::env::current_exe()?;
    let dir = me
        .parent()
        .ok_or_else(|| anyhow::anyhow!("core program has no parent folder"))?;
    Ok(dir.join(if cfg!(windows) { "orkestra-desktop.exe" } else { "orkestra-desktop" }))
}

/// Simge pikselleri (RGBA, `size` x `size`). Uygulama simgesiyle aynı çizim:
/// koyu yuvarlak kare (köşe yarıçapı 0.22) üstünde açık renk halka (yarıçap 0.30, kalınlık 0.11).
/// Kaynak kural: `desktop/scripts/make-icon.mjs`.
pub(crate) fn icon_rgba(size: u32) -> Vec<u8> {
    const BG: [f32; 3] = [27.0, 31.0, 42.0];
    const RING: [f32; 3] = [232.0, 236.0, 244.0];
    let s = size as f32;
    let half = s / 2.0;
    let radius = 0.22 * s;
    let ring_r = 0.30 * s;
    let ring_half_w = 0.055 * s;
    let clamp01 = |v: f32| v.clamp(0.0, 1.0);
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5 - half;
            let py = y as f32 + 0.5 - half;
            let qx = px.abs() - (half - radius);
            let qy = py.abs() - (half - radius);
            let d_rect = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius;
            let a_rect = clamp01(0.5 - d_rect);
            let d_ring = (px.hypot(py) - ring_r).abs() - ring_half_w;
            let a_ring = clamp01(0.5 - d_ring);
            for c in 0..3 {
                out.push((BG[c] + (RING[c] - BG[c]) * a_ring).round() as u8);
            }
            out.push((255.0 * a_rect).round() as u8);
        }
    }
    out
}

#[cfg(windows)]
pub use imp::{TrayHandle, spawn};

#[cfg(windows)]
mod imp {
    use super::{TrayLabels, icon_rgba};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::ptr::null_mut;
    use std::sync::mpsc::sync_channel;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent, TrayIconId};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, TranslateMessage,
        WM_QUIT,
    };

    const ICON_SIZE: u32 = 32;
    /// Çift tıklama iki sol bırakma üretir; pencere bu süre içinde ikinci kez açılmaz.
    const OPEN_DEBOUNCE: Duration = Duration::from_millis(600);

    /// Tepsi iş parçacığının tutamağı. Bırakılınca ya da `shutdown()` ile simge kalkar ve iş parçacığı biter.
    pub struct TrayHandle {
        thread_id: u32,
        join: Option<JoinHandle<()>>,
    }

    impl TrayHandle {
        pub fn shutdown(self) {
            drop(self);
        }

        fn stop(&mut self) {
            let Some(join) = self.join.take() else { return };
            // SAFETY: düz Win32 çağrıları; iş parçacığı kimliği `spawn` içinde ileti kuyruğu kurulduktan sonra alındı.
            let same_thread = unsafe {
                PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
                GetCurrentThreadId() == self.thread_id
            };
            // `on_quit` içinden bırakılırsa döngü bu geri çağrı dönünce WM_QUIT'i alır; kendini beklemez.
            if !same_thread {
                let _ = join.join();
            }
        }
    }

    impl Drop for TrayHandle {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// Tepsi simgesini kendi Win32 ileti döngüsüyle ayrı iş parçacığında açar.
    /// `on_open` "pencereyi aç" seçilince ya da simgeye sol tıklanınca (çift tıklama dahil) çalışır;
    /// `on_quit` "çık" seçilince çalışır. İkisi de tepsi iş parçacığında çalışır; kısa tutulmalıdır.
    pub fn spawn(
        labels: TrayLabels,
        on_open: Box<dyn Fn() + Send + 'static>,
        on_quit: Box<dyn Fn() + Send + 'static>,
    ) -> anyhow::Result<TrayHandle> {
        let (tx, rx) = sync_channel::<Result<u32, String>>(1);
        let join = thread::Builder::new()
            .name("orkestra-tray".into())
            .spawn(move || run(labels, on_open, on_quit, tx))?;
        match rx.recv() {
            Ok(Ok(thread_id)) => Ok(TrayHandle { thread_id, join: Some(join) }),
            Ok(Err(msg)) => {
                let _ = join.join();
                Err(anyhow::anyhow!("tray icon could not be created: {msg}"))
            }
            Err(_) => {
                let _ = join.join();
                Err(anyhow::anyhow!("tray thread ended before the icon was created"))
            }
        }
    }

    struct Built {
        // Simge bu alan yaşadıkça görünür; bırakılınca kalkar.
        _tray: TrayIcon,
        tray_id: TrayIconId,
        open_id: MenuId,
        quit_id: MenuId,
        // Menü ögeleri simge yaşadıkça yaşar.
        _items: (MenuItem, PredefinedMenuItem, MenuItem),
    }

    fn build(labels: &TrayLabels) -> anyhow::Result<Built> {
        let open_item = MenuItem::new(&labels.open_window, true, None);
        let separator = PredefinedMenuItem::separator();
        let quit_item = MenuItem::new(&labels.quit, true, None);
        let menu = Menu::with_items(&[&open_item, &separator, &quit_item])?;
        let icon = Icon::from_rgba(icon_rgba(ICON_SIZE), ICON_SIZE, ICON_SIZE)?;
        let tray = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip(&labels.tooltip)
            .with_menu(Box::new(menu))
            // Sol tıklama pencereyi açar; menü yalnız sağ tıklamada.
            .with_menu_on_left_click(false)
            .with_menu_on_right_click(true)
            .build()?;
        Ok(Built {
            tray_id: tray.id().clone(),
            open_id: open_item.id().clone(),
            quit_id: quit_item.id().clone(),
            _tray: tray,
            _items: (open_item, separator, quit_item),
        })
    }

    fn run(
        labels: TrayLabels,
        on_open: Box<dyn Fn() + Send + 'static>,
        on_quit: Box<dyn Fn() + Send + 'static>,
        ready: std::sync::mpsc::SyncSender<Result<u32, String>>,
    ) {
        // SAFETY: MSG düz veridir; sıfır geçerli başlangıç değeridir.
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        // SAFETY: ileti kuyruğunu şimdi kurar; böylece `shutdown` içindeki PostThreadMessageW kaybolmaz.
        let thread_id = unsafe {
            PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
            GetCurrentThreadId()
        };

        let built = match build(&labels) {
            Ok(b) => b,
            Err(e) => {
                let _ = ready.send(Err(e.to_string()));
                return;
            }
        };

        // Önceki bir tepsiden kalmış olayları at.
        while MenuEvent::receiver().try_recv().is_ok() {}
        while TrayIconEvent::receiver().try_recv().is_ok() {}

        if ready.send(Ok(thread_id)).is_err() {
            return;
        }

        let call = |f: &(dyn Fn() + Send)| {
            let _ = catch_unwind(AssertUnwindSafe(f));
        };
        let mut last_open: Option<Instant> = None;
        let mut open = || {
            let now = Instant::now();
            if last_open.is_some_and(|t| now.duration_since(t) < OPEN_DEBOUNCE) {
                return;
            }
            last_open = Some(now);
            call(&*on_open);
        };

        loop {
            // SAFETY: `msg` bu iş parçacığına ait geçerli bir MSG yapısıdır.
            let got = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
            if got <= 0 {
                break; // 0 = WM_QUIT, -1 = hata
            }
            // SAFETY: `msg` GetMessageW tarafından dolduruldu.
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == built.open_id {
                    open();
                } else if event.id == built.quit_id {
                    call(&*on_quit);
                }
            }
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if event.id() != &built.tray_id {
                    continue;
                }
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    open();
                }
            }
        }

        // Simge aynı iş parçacığında kaldırılır (gizli pencere bu iş parçacığına aittir).
        drop(built);
    }
}

#[cfg(not(windows))]
pub use stub::{TrayHandle, spawn};

#[cfg(not(windows))]
mod stub {
    use super::TrayLabels;

    /// Windows dışında tepsi yoktur; tutamak hiçbir şey yapmaz.
    pub struct TrayHandle {
        _private: (),
    }

    impl TrayHandle {
        pub fn shutdown(self) {}
    }

    pub fn spawn(
        _labels: TrayLabels,
        _on_open: Box<dyn Fn() + Send + 'static>,
        _on_quit: Box<dyn Fn() + Send + 'static>,
    ) -> anyhow::Result<TrayHandle> {
        Ok(TrayHandle { _private: () })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(buf: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn icon_has_transparent_corner_dark_center_and_light_ring() {
        let size = 32;
        let buf = icon_rgba(size);
        assert_eq!(buf.len(), (size * size * 4) as usize);
        assert_eq!(px(&buf, size, 0, 0)[3], 0, "corner is outside the rounded square");
        assert_eq!(px(&buf, size, 16, 16), [27, 31, 42, 255], "center is background");
        // Halka orta yarıçapı 0.30 * 32 = 9.6: (16 + 9, 16) halkanın üstündedir.
        let ring = px(&buf, size, 25, 15);
        assert!(ring[0] > 200 && ring[3] == 255, "ring pixel {ring:?}");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "shows a real tray icon for a moment"]
    fn spawn_and_shutdown_ends_thread() {
        let labels = TrayLabels { tooltip: "t".into(), open_window: "o".into(), quit: "q".into() };
        let handle = spawn(labels, Box::new(|| {}), Box::new(|| {})).unwrap();
        handle.shutdown();
    }
}
