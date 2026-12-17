//! Question marks about running programs. Not an antivirus: it gathers clues and explains them.
use crate::{model::*, roles, sys};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Attention,
    Check,
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub exe: String,
    pub name: String,
    pub pids: Vec<u32>,
    pub sig: Signature,
    pub level: Level,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub list: Vec<Finding>,
    /// Processes whose path cannot be read without higher rights.
    pub hidden: usize,
}

/// The Windows programs imitated most often.
const IMITATED: [&str; 14] = [
    "svchost",
    "lsass",
    "csrss",
    "winlogon",
    "services",
    "smss",
    "wininit",
    "explorer",
    "dwm",
    "taskhostw",
    "spoolsv",
    "conhost",
    "rundll32",
    "runtimebroker",
];

/// Who is allowed to read the keyboard directly on Linux.
const INPUT_OK: [&str; 14] = [
    "systemd-logind",
    "xorg",
    "gnome-shell",
    "kwin_wayland",
    "kwin_x11",
    "sway",
    "hyprland",
    "acpid",
    "upowerd",
    "weston",
    "niri",
    "cosmic-comp",
    "keyd",
    "systemd",
];

/// What is known about a program before judging it.
#[derive(Default)]
pub struct Facts<'a> {
    pub name: &'a str,
    pub exe: &'a str,
    pub trust: Trust,
    pub window: bool,
    pub startup: bool,
    pub listens: bool,
    /// The file contains functions that can be used to track keystrokes.
    pub key_functions: bool,
    /// It is reading the keyboard device right now (Linux only).
    pub reads_input: bool,
}

pub fn judge(f: &Facts) -> (Level, Vec<String>) {
    let mut score = 0;
    let mut why: Vec<String> = Vec::new();
    let mut add = |points: i32, text: &str| {
        score += points;
        why.push(text.to_owned());
    };
    let exe = f.exe.to_lowercase().replace('\\', "/");
    let good = f.trust == Trust::Good;
    if cfg!(windows) {
        let root = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let root = root.to_lowercase().replace('\\', "/") + "/";
        if IMITATED.contains(&roles::stem(f.name).as_str()) && !exe.starts_with(&root) {
            add(5, "has the name of a Windows program but is not in the Windows folder");
        }
        if f.trust == Trust::None {
            add(1, "no digital signature");
        }
    } else if f.trust == Trust::None {
        add(1, "does not come from an installed package");
    }
    if f.trust == Trust::Bad {
        add(4, "the signature does not verify (modified file or untrusted certificate)");
    }
    if exe.ends_with(" (deleted)") {
        add(1, "the file was deleted or replaced after it started");
    }
    if !good {
        let temp = ["/temp/", "/tmp/", "/dev/shm/", "/users/public/"];
        if temp.iter().any(|t| exe.contains(t)) {
            add(2, "runs from a temporary or public folder");
        } else if exe.contains("/downloads/") {
            add(1, "runs from Downloads");
        }
        if f.startup {
            add(1, "starts by itself with the computer");
        }
        if f.listens {
            add(1, "waits for connections from the network");
        }
        if f.key_functions && !f.window {
            add(2, "no window, but contains functions that can be used to track keystrokes");
        }
    }
    if f.reads_input && !INPUT_OK.contains(&roles::stem(f.name).as_str()) {
        add(4, "reads the keyboard or mouse directly");
    }
    let level = match score {
        ..=1 => Level::Ok,
        2..=3 => Level::Attention,
        _ => Level::Check,
    };
    (level, why)
}

/// Looks in the file for the names of the Windows functions through which a program sees others' keys.
fn key_functions(exe: &str) -> bool {
    const MAX: u64 = 80 << 20;
    if !cfg!(windows) || std::fs::metadata(exe).map_or(true, |m| m.len() > MAX) {
        return false;
    }
    let data = std::fs::read(exe).unwrap_or_default();
    let has = |s: &[u8]| data.windows(s.len()).any(|w| w == s);
    has(b"SetWindowsHookEx") || has(b"GetAsyncKeyState") || has(b"GetRawInputData")
}

fn loopback(addr: &str) -> bool {
    addr.starts_with("127.") || addr == "[::1]"
}

/// The first file in a startup command.
pub fn startup_exe(command: &str) -> String {
    let mut c = command.trim();
    // Skip leading `env` and `KEY=VAL` assignments common in Linux .desktop Exec= lines.
    loop {
        if let Some(rest) = c.strip_prefix("env").filter(|r| r.starts_with(char::is_whitespace)) {
            c = rest.trim_start();
            continue;
        }
        let first = c.split_whitespace().next().unwrap_or_default();
        if !first.starts_with('"') && first.contains('=') && !first.contains(['/', '\\']) {
            c = c[first.len()..].trim_start();
            continue;
        }
        break;
    }
    if let Some(r) = c.strip_prefix('"') {
        return r.split('"').next().unwrap_or_default().to_owned();
    }
    // Paths without quotes can have spaces: cut after `.exe` without mixing byte indices.
    let bytes = c.as_bytes();
    if let Some(i) = bytes.windows(4).position(|w| w.eq_ignore_ascii_case(b".exe")) {
        return c[..i + 4].to_owned();
    }
    c.split_whitespace().next().unwrap_or_default().to_owned()
}

pub fn scan(snap: &Snapshot) -> Report {
    let mut by_exe: HashMap<Arc<str>, Vec<&Proc>> = HashMap::new();
    let mut hidden = 0;
    for p in &snap.procs {
        if p.id.exe.is_empty() {
            hidden += !p.kernel as usize;
        } else {
            by_exe.entry(p.id.exe.clone()).or_default().push(p);
        }
    }
    let files: Vec<String> =
        by_exe.keys().map(|e| e.trim_end_matches(" (deleted)").into()).collect();
    let sigs = sys::signatures(&files);
    let startup: HashSet<String> = sys::startup()
        .iter()
        .filter(|s| s.enabled)
        .map(|s| startup_exe(&s.command).to_lowercase())
        .collect();
    let listens: HashSet<u32> = sys::connections()
        .iter()
        .filter(|c| c.state == "listening" && !loopback(&c.local))
        .filter_map(|c| c.pid)
        .collect();
    let input: HashSet<u32> = sys::keyboard_readers().into_iter().collect();
    let me = std::env::current_exe().unwrap_or_default().display().to_string();
    let mut list: Vec<Finding> = by_exe
        .into_iter()
        .map(|(exe, ps)| {
            let path = exe.trim_end_matches(" (deleted)");
            let sig = sigs.get(path).cloned().unwrap_or_default();
            let any = |f: &dyn Fn(&Proc) -> bool| ps.iter().any(|p| f(p));
            let is_me = if cfg!(windows) { path.eq_ignore_ascii_case(&me) } else { path == me };
            let path_low = path.to_lowercase();
            let base_low = std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let in_startup = startup.contains(&path_low)
                || (!cfg!(windows) && !base_low.is_empty() && startup.contains(&base_low));
            let (level, reasons) = if is_me {
                (Level::Ok, vec!["this very program".into()])
            } else {
                judge(&Facts {
                    name: &ps[0].name,
                    exe: &exe,
                    trust: sig.trust,
                    window: any(&|p| p.title.is_some()),
                    startup: in_startup,
                    listens: any(&|p| listens.contains(&p.key.pid)),
                    key_functions: sig.trust != Trust::Good && key_functions(path),
                    reads_input: any(&|p| input.contains(&p.key.pid)),
                })
            };
            let app = &ps[0].id.app;
            Finding {
                name: if app.is_empty() { ps[0].name.to_string() } else { app.to_string() },
                pids: ps.iter().map(|p| p.key.pid).collect(),
                exe: path.to_owned(),
                sig,
                level,
                reasons,
            }
        })
        .collect();
    list.sort_by(|a, b| {
        b.level.cmp(&a.level).then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Report { list, hidden }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_programs_are_not_accused() {
        let good = Facts { trust: Trust::Good, startup: true, listens: true, ..Default::default() };
        assert_eq!(judge(&good).0, Level::Ok);
        // A program of one's own, unsigned, with a window.
        let own =
            Facts { trust: Trust::None, window: true, key_functions: true, ..Default::default() };
        assert_eq!(judge(&own).0, Level::Ok);
    }

    #[test]
    fn keylogger_pattern_stands_out() {
        let f = Facts {
            name: "update.exe",
            exe: r"C:\Users\x\AppData\Local\Temp\update.exe",
            trust: Trust::None,
            startup: true,
            key_functions: true,
            ..Default::default()
        };
        assert_eq!(judge(&f).0, Level::Check);
        let l = Facts { name: "x", trust: Trust::Good, reads_input: true, ..Default::default() };
        assert_eq!(judge(&l).0, Level::Check);
    }

    #[test]
    fn path_from_startup_command() {
        assert_eq!(startup_exe(r#""C:\A b\c.exe" -x"#), r"C:\A b\c.exe");
        assert_eq!(startup_exe(r"C:\A b\c.exe -x"), r"C:\A b\c.exe");
        assert_eq!(startup_exe("/usr/bin/x --y"), "/usr/bin/x");
        assert_eq!(startup_exe("env FOO=1 /usr/bin/app %U"), "/usr/bin/app");
        assert_eq!(startup_exe("FOO=bar baz --flag"), "baz");
        assert_eq!(startup_exe(r"C:\İ\app.exe /q"), r"C:\İ\app.exe");
    }
}
