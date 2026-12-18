//! Windows, icons, program descriptions and the current folder.
use super::*;
use windows_sys::{
    Win32::{
        Graphics::{Dwm::*, Gdi::*},
        System::{Console::GetConsoleProcessList, Diagnostics::Debug::ReadProcessMemory},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::BOOL,
};

/// The visible windows, the most recently used first.
pub fn windows() -> Vec<Win> {
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> BOOL {
        unsafe {
            let out = &mut *(out as *mut Vec<Win>);
            let tool = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0;
            if IsWindowVisible(h) == 0 || !GetWindow(h, GW_OWNER).is_null() || tool {
                return 1;
            }
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, (&raw mut cloaked).cast(), 4);
            let mut buf = [0u16; 512];
            GetClassNameW(h, buf.as_mut_ptr(), 512);
            let class = from_buf(&buf);
            buf = [0; 512];
            GetWindowTextW(h, buf.as_mut_ptr(), 512);
            let title = from_buf(&buf);
            // Progman is the desktop, not a window of the user.
            if cloaked != 0 || title.is_empty() || class == "Progman" {
                return 1;
            }
            let mut owner = h;
            if class == "ApplicationFrameWindow" {
                // Store apps sit in a frame that belongs to another process.
                let core = wide("Windows.UI.Core.CoreWindow");
                let inner = FindWindowExW(h, null_mut(), core.as_ptr(), null());
                if !inner.is_null() {
                    owner = inner;
                }
            }
            let mut pid = 0;
            GetWindowThreadProcessId(owner, &mut pid);
            let title: std::sync::Arc<str> = title.into();
            out.push(Win {
                id: h as usize as u64,
                host: pid,
                name: title.clone(),
                title,
                real: true,
                members: vec![],
            });
            1
        }
    }
    let mut out: Vec<Win> = Vec::new();
    unsafe { EnumWindows(Some(each), &raw mut out as LPARAM) };
    out
}

pub fn focus_window(id: u64) {
    let h = id as usize as HWND;
    unsafe {
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        SetForegroundWindow(h);
    }
}

/// Like the X button: the program can ask whether to save.
pub fn close_window(id: u64) {
    unsafe { PostMessageW(id as usize as HWND, WM_CLOSE, 0, 0) };
}

/// When the process started, in Unix seconds.
pub fn unix_start(key: Key) -> f64 {
    key.start as f64 / 1e7 - 11_644_473_600.0
}

/// `FileDescription` from the program's resources.
pub fn description(exe: &str) -> String {
    if exe.is_empty() {
        return String::new();
    }
    let path = wide(exe);
    unsafe {
        let len = GetFileVersionInfoSizeW(path.as_ptr(), null_mut());
        if len == 0 {
            return String::new();
        }
        let mut buf = vec![0u64; len as usize / 8 + 1];
        if GetFileVersionInfoW(path.as_ptr(), 0, len, buf.as_mut_ptr().cast()) == 0 {
            return String::new();
        }
        let ask = |key: &str| {
            let (mut p, mut n) = (null_mut(), 0);
            let ok = VerQueryValueW(buf.as_ptr().cast(), wide(key).as_ptr(), &mut p, &mut n);
            (ok != 0 && n > 0 && !p.is_null()).then_some((p, n as usize))
        };
        let lang = ask(r"\VarFileInfo\Translation")
            .filter(|v| v.1 >= 4)
            .map_or([0x409, 0x4b0], |(p, _)| p.cast::<[u16; 2]>().read_unaligned());
        let key = format!(r"\StringFileInfo\{:04x}{:04x}\FileDescription", lang[0], lang[1]);
        ask(&key)
            .map(|(p, n)| from_buf(std::slice::from_raw_parts(p.cast::<u16>(), n)))
            .unwrap_or_default()
            .trim()
            .to_owned()
    }
}

/// The program icon, 32 x 32.
pub fn icon(exe: &str) -> Option<Image> {
    const N: i32 = 32;
    unsafe {
        let mut h: HICON = null_mut();
        ExtractIconExW(wide(exe).as_ptr(), 0, &mut h, null_mut(), 1);
        if h.is_null() {
            return None;
        }
        let dc = CreateCompatibleDC(null_mut());
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        (info.bmiHeader.biWidth, info.bmiHeader.biHeight) = (N, -N);
        (info.bmiHeader.biPlanes, info.bmiHeader.biBitCount) = (1, 32);
        let mut bits = null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let mut out = None;
        if !bmp.is_null() && !bits.is_null() {
            let old = SelectObject(dc, bmp);
            let draw = |flags| {
                bits.cast::<u8>().write_bytes(0, (N * N * 4) as usize);
                DrawIconEx(dc, 0, 0, h, N, N, 0, null_mut(), flags);
                GdiFlush();
                std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), (N * N) as usize).to_vec()
            };
            let mask = draw(DI_MASK);
            let mut px = draw(DI_NORMAL);
            // Old icons have no transparency of their own: the mask gives it.
            if px.iter().all(|p| p[3] == 0) {
                for (p, m) in px.iter_mut().zip(&mask) {
                    p[3] = if m[0] == 0 { 255 } else { 0 };
                }
            }
            SelectObject(dc, old);
            let rgba = px.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
            out = Some(Image { size: [N as usize; 2], rgba });
        }
        DeleteObject(bmp);
        DeleteDC(dc);
        DestroyIcon(h);
        out
    }
}

/// The folder the process works from, read from its memory.
pub fn cwd(pid: u32) -> Option<String> {
    let h = Owned::process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ)?;
    let read = |at: usize, buf: &mut [u8]| unsafe {
        let mut n = 0;
        let p = buf.as_mut_ptr().cast();
        ReadProcessMemory(h.0, at as *const c_void, p, buf.len(), &mut n) != 0 && n == buf.len()
    };
    let ptr = |at: usize| {
        let mut b = [0; 8];
        read(at, &mut b).then(|| usize::from_le_bytes(b)).filter(|p| *p != 0)
    };
    let mut pbi = [0usize; 6];
    let mut n = 0;
    let st = unsafe { NtQueryInformationProcess(h.0, 0, pbi.as_mut_ptr().cast(), 48, &mut n) };
    if st < 0 || pbi[1] == 0 {
        return None;
    }
    // PEB + 0x20 = the parameters; + 0x38 = the current folder (UNICODE_STRING).
    let params = ptr(pbi[1] + 0x20)?;
    let mut len = [0; 2];
    if !read(params + 0x38, &mut len) {
        return None;
    }
    let mut text = vec![0; u16::from_le_bytes(len) as usize];
    if text.is_empty() || !read(ptr(params + 0x40)?, &mut text) {
        return None;
    }
    let s = reg_text(&text);
    Some(if s.len() > 3 { s.trim_end_matches('\\').to_owned() } else { s })
}

pub fn group(_: &RawProc, id: &Identity) -> Group {
    let root = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into()).to_lowercase();
    // Windows programs started by the user (e.g. Notepad) become apps through their window.
    if id.exe.is_empty() || id.exe.to_lowercase().starts_with(&(root + "\\")) {
        Group::System
    } else {
        Group::Background
    }
}

/// PID -> the services it hosts.
pub fn service_names() -> HashMap<u32, String> {
    let mut out: HashMap<u32, String> = HashMap::new();
    for s in services().unwrap_or_default() {
        if s.pid != 0 {
            out.entry(s.pid).and_modify(|v| *v = format!("{v}, {}", s.title)).or_insert(s.title);
        }
    }
    out
}

/// Was the terminal window made just for us (double click), and does it vanish with us?
pub fn own_console() -> bool {
    let mut pids = [0u32; 4];
    unsafe { GetConsoleProcessList(pids.as_mut_ptr(), 4) == 1 }
}

pub fn open_url(url: &str) {
    let (op, url) = (wide("open"), wide(url));
    unsafe { ShellExecuteW(null_mut(), op.as_ptr(), url.as_ptr(), null(), null(), SW_SHOWNORMAL) };
}

/// Reads either a copied Explorer file (`CF_HDROP`) or copied text (`CF_UNICODETEXT`).
pub fn clipboard_path() -> Option<String> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd: HWND) -> i32;
        fn CloseClipboard() -> i32;
        fn GetClipboardData(format: u32) -> HANDLE;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalLock(h: HANDLE) -> *mut c_void;
        fn GlobalUnlock(h: HANDLE) -> i32;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn DragQueryFileW(hdrop: HANDLE, index: u32, file: *mut u16, cch: u32) -> u32;
    }
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let mut out = None;
        let hdrop = GetClipboardData(CF_HDROP);
        if !hdrop.is_null() {
            let len = DragQueryFileW(hdrop, 0, null_mut(), 0);
            if len > 0 && len < 32_768 {
                let mut buf = vec![0u16; len as usize + 1];
                if DragQueryFileW(hdrop, 0, buf.as_mut_ptr(), buf.len() as u32) > 0 {
                    out = Some(from_buf(&buf));
                }
            }
        }
        if out.is_none() {
            let htext = GetClipboardData(CF_UNICODETEXT);
            if !htext.is_null() {
                let p = GlobalLock(htext).cast::<u16>();
                if !p.is_null() {
                    let text = from_ptr(p);
                    GlobalUnlock(htext);
                    if let Some(first) = text.lines().find(|l| !l.trim().is_empty()) {
                        out = Some(first.trim().to_owned());
                    }
                }
            }
        }
        CloseClipboard();
        out
    }
}
