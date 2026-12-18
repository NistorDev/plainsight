//! The background process: the notification area icon, the history and the alerts.
//! It has no window; it starts separately, to use little while it stays hidden.
use crate::{
    history,
    sampler::Engine,
    watch::{self, Alert, Config},
};
use std::{
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{Receiver, channel},
};

pub const FLAG: &str = "--fundal";
/// A file through which the background process asks an open window to come to the front.
pub const SHOW: &str = "arata";
/// A file through which a new version asks the background process to close.
pub const LEAVE: &str = "opreste-fundalul";

fn launch(args: &[&str]) {
    if let Ok(exe) = crate::sys::launch_exe() {
        launch_at(&exe, args);
    }
}

/// Asks the background process to close and waits for it briefly.
pub fn stop(dir: &Path) {
    let file = dir.join(LEAVE);
    if std::fs::write(&file, "").is_ok() {
        for _ in 0..60 {
            if !watch::held(dir, watch::AGENT) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        let _ = std::fs::remove_file(file);
    }
}

pub fn launch_at(exe: &Path, args: &[&str]) {
    let mut c = Command::new(exe);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    if let Ok(mut child) = c.spawn() {
        // On Linux a zombie process would be left otherwise.
        std::thread::spawn(move || child.wait());
    }
}

/// Starts the background process if the settings want it and it is not already running.
pub fn ensure(dir: &Path) {
    if Config::load(dir).background && !watch::held(dir, watch::AGENT) {
        launch(&[FLAG]);
    }
}

pub fn open_window(dir: &Path) {
    if watch::held(dir, watch::WINDOW) {
        let _ = std::fs::write(dir.join(SHOW), "");
    } else {
        launch(&[]);
    }
}

/// Watches closely for the next `hours` hours.
fn start_watch(dir: &Path, hours: i64) {
    let now = chrono::Utc::now().timestamp();
    let mut c = Config::load(dir);
    c.watch = (now, now + hours * 3600);
    let _ = c.save(dir);
}

pub fn run() {
    let dir = history::data_dir();
    // A single background process per data folder.
    let Some(_lock) = watch::lock(&dir, watch::AGENT) else { return };
    let _ = std::fs::remove_file(dir.join(LEAVE));
    let (tx, rx) = channel();
    let engine = Engine::start(
        dir.clone(),
        true,
        || {},
        move |a| {
            let _ = tx.send(a);
        },
    );
    platform::run(&dir, &engine, rx);
}

fn tip(e: &Engine) -> String {
    let s = e.shared.snap.lock().unwrap_or_else(|p| p.into_inner()).sys;
    let mem = s.mem_used as f32 / s.mem_total.max(1) as f32 * 100.0;
    format!("Plainsight\nProcessor {:.0}%, memory {mem:.0}%", s.cpu)
}

fn title(a: &Alert) -> String {
    match (a.kind.as_str(), a.name.as_str()) {
        ("report" | "raport", _) => "Watch report".into(),
        (_, "") => "Plainsight".into(),
        (_, n) => n.to_owned(),
    }
}

pub use crate::logo::logo;

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        cell::RefCell,
        mem::{size_of, zeroed},
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    };

    const CALLBACK: u32 = WM_APP + 1;
    const OPEN: usize = 1;
    const WATCH1: usize = 2;
    const WATCH8: usize = 3;
    const QUIT: usize = 4;

    struct State<'a> {
        dir: &'a Path,
        engine: &'a Engine,
        alerts: Receiver<Alert>,
        icon: NOTIFYICONDATAW,
        added: bool,
        /// Sent by Explorer after it restarts and forgets the icons.
        restarted: u32,
    }

    thread_local! {
        static STATE: RefCell<Option<State<'static>>> = const { RefCell::new(None) };
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn put(to: &mut [u16], s: &str) {
        let w: Vec<u16> = s.encode_utf16().take(to.len() - 1).collect();
        to.fill(0);
        to[..w.len()].copy_from_slice(&w);
    }

    /// Runs `f` on the state if it is not already in use (Windows messages can arrive nested).
    fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
        STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
    }

    impl State<'_> {
        fn tick(&mut self, hwnd: HWND) {
            if !Config::load(self.dir).background || self.dir.join(LEAVE).exists() {
                unsafe { DestroyWindow(hwnd) };
                return;
            }
            put(&mut self.icon.szTip, &tip(self.engine));
            self.icon.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            // When the computer starts, the taskbar may appear after us.
            if !self.added || unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.icon) } == 0 {
                self.added = unsafe { Shell_NotifyIconW(NIM_ADD, &self.icon) } != 0;
            }
            if let Ok(a) = self.alerts.try_recv() {
                let mut n = self.icon;
                n.uFlags = NIF_INFO;
                n.dwInfoFlags = if matches!(a.kind.as_str(), "report" | "raport") {
                    NIIF_INFO
                } else {
                    NIIF_WARNING
                };
                put(&mut n.szInfoTitle, &title(&a));
                put(&mut n.szInfo, &a.text);
                unsafe { Shell_NotifyIconW(NIM_MODIFY, &n) };
            }
        }
    }

    fn menu(hwnd: HWND) {
        unsafe {
            let m = CreatePopupMenu();
            let item = |id: usize, text: &str| {
                AppendMenuW(m, MF_STRING, id, wide(text).as_ptr());
            };
            item(OPEN, "Open");
            AppendMenuW(m, MF_SEPARATOR, 0, null());
            item(WATCH1, "Watch closely for 1 hour");
            item(WATCH8, "Watch closely for 8 hours");
            AppendMenuW(m, MF_SEPARATOR, 0, null());
            item(QUIT, "Stop monitoring");
            SetMenuDefaultItem(m, OPEN as u32, 0);
            let mut p = zeroed();
            GetCursorPos(&mut p);
            // Without this the menu does not close when you click elsewhere.
            SetForegroundWindow(hwnd);
            let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
            let cmd = TrackPopupMenu(m, flags, p.x, p.y, 0, hwnd, null());
            DestroyMenu(m);
            match cmd as usize {
                OPEN => drop(with(|s| open_window(s.dir))),
                WATCH1 => drop(with(|s| start_watch(s.dir, 1))),
                WATCH8 => drop(with(|s| start_watch(s.dir, 8))),
                QUIT => drop(DestroyWindow(hwnd)),
                _ => {}
            }
        }
    }

    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match msg {
            WM_TIMER => drop(with(|s| s.tick(h))),
            CALLBACK => match l as u32 {
                WM_LBUTTONUP | NIN_BALLOONUSERCLICK => drop(with(|s| open_window(s.dir))),
                WM_RBUTTONUP => menu(h),
                _ => {}
            },
            WM_DESTROY => {
                with(|s| unsafe { Shell_NotifyIconW(NIM_DELETE, &s.icon) });
                unsafe { PostQuitMessage(0) };
            }
            // Windows is shutting down: clean up the tray icon and leave the loop so the engine flushes.
            WM_ENDSESSION if w != 0 => unsafe {
                with(|s| Shell_NotifyIconW(NIM_DELETE, &s.icon));
                DestroyWindow(h);
                PostQuitMessage(0);
            },
            _ => {
                if with(|s| msg == s.restarted) == Some(true) {
                    with(|s| s.added = false);
                }
                return unsafe { DefWindowProcW(h, msg, w, l) };
            }
        }
        0
    }

    fn icon() -> HICON {
        const N: usize = 32;
        let mut px = logo(N);
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        let mask = [0u8; N * N / 8];
        unsafe { CreateIcon(null_mut(), N as i32, N as i32, 1, 32, mask.as_ptr(), px.as_ptr()) }
    }

    struct Cleanup {
        hwnd: HWND,
        icon: HICON,
        inst: HMODULE,
        class: Vec<u16>,
    }

    impl Drop for Cleanup {
        fn drop(&mut self) {
            unsafe {
                let _ = KillTimer(self.hwnd, 1);
                STATE.with(|s| *s.borrow_mut() = None);
                if !self.icon.is_null() {
                    let _ = DestroyIcon(self.icon);
                }
                let _ = UnregisterClassW(self.class.as_ptr(), self.inst);
            }
        }
    }

    pub fn run(dir: &Path, engine: &Engine, alerts: Receiver<Alert>) {
        unsafe {
            let class = wide("PlainsightBackground");
            let inst = GetModuleHandleW(null());
            let mut wc: WNDCLASSW = zeroed();
            wc.lpfnWndProc = Some(proc);
            wc.hInstance = inst;
            wc.lpszClassName = class.as_ptr();
            RegisterClassW(&wc);
            // An ordinary window, never shown: "message only" ones do not learn about the shutdown.
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                wide("Plainsight").as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                inst,
                null(),
            );
            let hicon = icon();
            let _guard = Cleanup { hwnd, icon: hicon, inst, class };
            let mut n: NOTIFYICONDATAW = zeroed();
            n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            n.hWnd = hwnd;
            n.uID = 1;
            n.uCallbackMessage = CALLBACK;
            n.hIcon = hicon;
            // The references live as long as this function, and `_guard` always clears `STATE`.
            let (dir, engine): (&'static Path, &'static Engine) =
                (&*(dir as *const Path), &*(engine as *const Engine));
            let restarted = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
            let state = State { dir, engine, alerts, icon: n, added: false, restarted };
            STATE.with(|s| *s.borrow_mut() = Some(state));
            with(|s| s.tick(hwnd));
            SetTimer(hwnd, 1, 3000, None);
            let mut m: MSG = zeroed();
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use ksni::{blocking::TrayMethods, menu::StandardItem};
    use std::{
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering::Relaxed},
        },
        time::{Duration, Instant},
    };

    struct Icon {
        dir: PathBuf,
        tip: String,
        quit: Arc<AtomicBool>,
    }

    impl ksni::Tray for Icon {
        fn id(&self) -> String {
            "plainsight".into()
        }
        fn title(&self) -> String {
            "Plainsight".into()
        }
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            let mut data = logo(32);
            // RGBA -> ARGB
            data.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.rotate_right(1));
            vec![ksni::Icon { width: 32, height: 32, data }]
        }
        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip { title: self.tip.clone(), ..Default::default() }
        }
        fn activate(&mut self, _: i32, _: i32) {
            open_window(&self.dir);
        }
        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            let item = |label: &str, f: fn(&mut Self)| -> ksni::MenuItem<Self> {
                StandardItem { label: label.into(), activate: Box::new(f), ..Default::default() }
                    .into()
            };
            vec![
                item("Open", |s| open_window(&s.dir)),
                ksni::MenuItem::Separator,
                item("Watch closely for 1 hour", |s| start_watch(&s.dir, 1)),
                item("Watch closely for 8 hours", |s| start_watch(&s.dir, 8)),
                ksni::MenuItem::Separator,
                item("Stop monitoring", |s| s.quit.store(true, Relaxed)),
            ]
        }
    }

    /// A stop request from the system (signing out, `kill`).
    static STOP: AtomicBool = AtomicBool::new(false);
    extern "C" fn stop(_: i32) {
        STOP.store(true, Relaxed);
    }

    pub fn run(dir: &Path, engine: &Engine, alerts: Receiver<Alert>) {
        let handler = stop as extern "C" fn(i32) as libc::sighandler_t;
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            unsafe { libc::signal(s, handler) };
        }
        let quit = Arc::new(AtomicBool::new(false));
        let mut icon = None;
        let mut tried: Option<Instant> = None;
        while !quit.load(Relaxed)
            && !STOP.load(Relaxed)
            && !dir.join(LEAVE).exists()
            && Config::load(dir).background
        {
            // Without a notification area (e.g. plain GNOME) monitoring still works.
            if icon.is_none() && tried.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
                tried = Some(Instant::now());
                let i = Icon { dir: dir.to_owned(), tip: String::new(), quit: quit.clone() };
                icon = i.spawn().ok();
            }
            if let Some(i) = &icon {
                let t = tip(engine);
                if i.update(|i| i.tip = t).is_none() {
                    icon = None;
                }
            }
            if let Ok(a) = alerts.recv_timeout(Duration::from_secs(1)) {
                let mut c = Command::new("notify-send");
                c.args(["-a", "Plainsight", "--", &title(&a), &a.text]);
                let _ = c.stdout(Stdio::null()).stderr(Stdio::null()).status();
            }
        }
        if let Some(i) = icon {
            i.shutdown().wait();
        }
    }
}
