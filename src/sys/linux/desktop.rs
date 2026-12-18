//! Names, icons and categories from .desktop files; packages, priorities, autostart.
use super::*;

struct Entry {
    name: String,
    icon: String,
}

fn data_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".local/share")))
        .into_iter()
        .collect();
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    v.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    for d in [
        "/usr/local/share",
        "/usr/share",
        "/run/current-system/sw/share",
        "/var/lib/flatpak/exports/share",
        "/var/lib/snapd/desktop",
    ] {
        if !v.contains(&PathBuf::from(d)) {
            v.push(d.into());
        }
    }
    v
}

/// The name of the program started by the `Exec` line, without `env` and variables.
fn exec_name(exec: &str) -> Option<String> {
    crate::roles::split(exec)
        .into_iter()
        .find(|a| a != "env" && !a.contains('=') && !a.starts_with('-'))
        .and_then(|a| a.rsplit('/').next().map(str::to_lowercase))
}

/// The installed apps, by program name.
fn entries() -> &'static HashMap<String, Entry> {
    static ALL: OnceLock<HashMap<String, Entry>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut out = HashMap::new();
        for d in data_dirs() {
            for e in fs::read_dir(d.join("applications")).into_iter().flatten().flatten() {
                let t = read(e.path()).unwrap_or_default();
                // Only the first section: actions have Name and Exec too.
                let main = t.split("\n[Desktop Action").next().unwrap_or_default();
                let get = |k: &str| {
                    main.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::trim)
                };
                if get("NoDisplay") == Some("true") || get("Terminal") == Some("true") {
                    continue;
                }
                if let (Some(name), Some(exe)) = (get("Name"), get("Exec").and_then(exec_name)) {
                    let icon = get("Icon").unwrap_or_default().to_owned();
                    out.entry(exe).or_insert(Entry { name: name.to_owned(), icon });
                }
            }
        }
        out
    })
}

fn entry(exe: &str) -> Option<&'static Entry> {
    let b = exe.trim_end_matches(" (deleted)").rsplit('/').next()?.to_lowercase();
    let b = unwrap_nix_name(&b);
    // `brave` is started by brave-browser, `chrome` by google-chrome-stable.
    let tries =
        [b.to_owned(), format!("{b}-browser"), format!("google-{b}-stable"), format!("google-{b}")];
    tries.iter().find_map(|t| entries().get(t))
}

/// On Linux there is no common list of windows (Wayland hides it on purpose).
pub fn windows() -> Vec<Win> {
    vec![]
}

pub fn focus_window(_: u64) {}

pub fn close_window(_: u64) {}

/// When the process started, in Unix seconds.
pub fn unix_start(key: Key) -> f64 {
    static BOOT: OnceLock<f64> = OnceLock::new();
    let boot = *BOOT.get_or_init(|| {
        let t = read("/proc/stat").unwrap_or_default();
        t.lines().find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok()).unwrap_or(0.0)
    });
    boot + key.start as f64 / conf(libc::_SC_CLK_TCK) as f64
}

pub fn description(exe: &str) -> String {
    entry(exe).map(|e| e.name.clone()).unwrap_or_default()
}

pub fn icon(exe: &str) -> Option<Image> {
    let name = &entry(exe)?.icon;
    let file = if name.starts_with('/') {
        Some(PathBuf::from(name)).filter(|p| p.is_file())
    } else {
        let mut tries = Vec::new();
        for d in data_dirs() {
            for s in ["48x48", "64x64", "32x32", "128x128", "256x256", "512x512"] {
                tries.push(d.join(format!("icons/hicolor/{s}/apps/{name}.png")));
            }
            tries.push(d.join(format!("pixmaps/{name}.png")));
        }
        tries.into_iter().find(|p| p.is_file())
    }?;
    let mut d = png::Decoder::new(std::io::BufReader::new(fs::File::open(file).ok()?));
    d.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut r = d.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let size = [info.width as usize, info.height as usize];
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::GrayscaleAlpha => {
            buf.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]).collect()
        }
        _ => return None,
    };
    (rgba.len() == size[0] * size[1] * 4).then_some(Image { size, rgba })
}

pub fn cwd(pid: u32) -> Option<String> {
    fs::read_link(format!("/proc/{pid}/cwd")).ok().map(|p| p.display().to_string())
}

pub fn group(p: &RawProc, id: &Identity) -> Group {
    let uid = fs::metadata(format!("/proc/{}", p.key.pid)).map_or(0, |m| m.uid());
    if p.kernel || uid < 1000 || uid == 65534 {
        Group::System
    } else if !id.app.is_empty() {
        Group::App
    } else {
        Group::Background
    }
}

/// On Linux the service of each process is read from its cgroup, in `identity`.
pub fn service_names() -> HashMap<u32, String> {
    HashMap::new()
}

/// `.../system.slice/cups.service` -> `cups`
pub(super) fn service_of(pid: u32) -> Option<String> {
    let t = read(format!("/proc/{pid}/cgroup"))?;
    let s = t.lines().last()?.rsplit('/').next()?.strip_suffix(".service")?;
    (!s.starts_with("user@")).then(|| s.to_owned())
}

/// Starts something without leaving a zombie process behind.
fn launch(mut c: Command) {
    c.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    if let Ok(mut child) = c.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

/// On Linux the terminal stays open or not depending on how the user starts it.
pub fn own_console() -> bool {
    false
}

pub fn open_url(url: &str) {
    let mut c = Command::new("xdg-open");
    c.arg(url);
    launch(c);
}

/// Reads a file path or text from the Linux clipboard (Wayland or X11).
pub fn clipboard_path() -> Option<String> {
    let cmds: [(&str, &[&str]); 4] = [
        ("wl-paste", &["--no-newline", "--type", "text/uri-list"]),
        ("wl-paste", &["--no-newline"]),
        ("xclip", &["-o", "-selection", "clipboard"]),
        ("xsel", &["-ob"]),
    ];
    for (bin, args) in cmds {
        let Ok(o) = Command::new(super::hw::find_bin(bin)).args(args).output() else { continue };
        if !o.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&o.stdout);
        let first = text.lines().find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
        if let Some(line) = first {
            return Some(line.trim().to_owned());
        }
    }
    None
}

/// On Linux the "signature" is membership in a package installed by the administrator.
pub fn signatures(files: &[String]) -> HashMap<String, Signature> {
    let mut out = HashMap::new();
    let mut rest = Vec::new();
    for f in files {
        if let Some(p) = f.strip_prefix("/nix/store/") {
            // /nix/store/<32 characters>-name-version/...
            let name = p.split('/').next().and_then(|d| d.get(33..)).unwrap_or_default();
            out.insert(f.clone(), Signature { trust: Trust::Good, signer: format!("nix: {name}") });
        } else if f.starts_with("/snap/") || f.starts_with("/app/") {
            out.insert(
                f.clone(),
                Signature { trust: Trust::Good, signer: "isolated package".into() },
            );
        } else {
            rest.push(f.clone());
        }
    }
    let managers: [(&str, &[&str]); 3] =
        [("dpkg-query", &["-S"]), ("rpm", &["-qf"]), ("pacman", &["-Qoq"])];
    let has = |p: &str| {
        std::env::var_os("PATH")
            .is_some_and(|v| std::env::split_paths(&v).any(|d| d.join(p).is_file()))
    };
    let Some((tool, args)) = managers.into_iter().find(|m| has(m.0)) else {
        // We do not know how to ask: better "unknown" than "unsigned".
        out.extend(rest.into_iter().map(|f| (f, Signature::default())));
        return out;
    };
    for f in rest {
        // On distributions with a merged /usr, dpkg may remember the old path.
        let old = f
            .strip_prefix("/usr")
            .filter(|p| p.starts_with("/bin") || p.starts_with("/lib") || p.starts_with("/sbin"));
        let owner = [Some(f.as_str()), old].into_iter().flatten().find_map(|p| {
            let o = Command::new(tool).args(args).arg(p).env("LC_ALL", "C").output().ok()?;
            let t = String::from_utf8_lossy(&o.stdout).trim().to_owned();
            (o.status.success() && !t.is_empty()).then_some(t)
        });
        let sig = match owner {
            Some(t) => Signature {
                trust: Trust::Good,
                signer: format!("package {}", t.split([':', '\n']).next().unwrap_or_default()),
            },
            None => Signature { trust: Trust::None, signer: String::new() },
        };
        out.insert(f, sig);
    }
    out
}

/// The processes that read the keyboard or mouse directly (`/dev/input/event*`).
pub fn keyboard_readers() -> Vec<u32> {
    pids()
        .into_iter()
        .filter(|pid| {
            fs::read_dir(format!("/proc/{pid}/fd")).into_iter().flatten().flatten().any(|f| {
                fs::read_link(f.path()).is_ok_and(|t| {
                    let t = t.to_string_lossy();
                    t.starts_with("/dev/input/event") || t == "/dev/uinput"
                })
            })
        })
        .collect()
}

pub fn antivirus(path: &str) -> Result<String, String> {
    let o = Command::new("clamscan")
        .args(["--no-summary", path])
        .output()
        .map_err(|_| "To scan, install ClamAV (the clamscan command).".to_owned())?;
    let text = String::from_utf8_lossy(&o.stdout).trim().to_owned();
    match o.status.code() {
        Some(0) => Ok("ClamAV found nothing.".into()),
        Some(1) => Err(format!("ClamAV found a threat:\n{text}")),
        _ => Err(format!("The scan failed: {}", String::from_utf8_lossy(&o.stderr).trim())),
    }
}

pub fn open_items(pids: &[u32]) -> (Vec<OpenItem>, usize) {
    let (mut out, mut hidden) = (Vec::new(), 0);
    for &pid in pids {
        let base = PathBuf::from(format!("/proc/{pid}"));
        let mut add = |kind, p: PathBuf| {
            let path = p.display().to_string();
            if path.starts_with('/') && !path.starts_with("/dev/null") {
                out.push(OpenItem { pid, kind, path });
            }
        };
        match fs::read_dir(base.join("fd")) {
            Ok(fds) => {
                for t in fds.flatten().filter_map(|f| fs::read_link(f.path()).ok()) {
                    add(if t.is_dir() { "folder" } else { "file" }, t);
                }
            }
            Err(_) => hidden += 1,
        }
        if let Ok(d) = fs::read_link(base.join("cwd")) {
            add("folder", d);
        }
        for l in read(base.join("maps")).unwrap_or_default().lines() {
            if let Some(i) = l.find('/') {
                add("library", PathBuf::from(&l[i..]));
            }
        }
    }
    out.sort();
    out.dedup();
    (out, hidden)
}

pub const HELPER: &str = "--handles";
pub fn helper(_: &[String]) {}

pub fn set_gentle(key: Key, on: bool) -> Result<(), String> {
    let same = read(format!("/proc/{}/stat", key.pid))
        .and_then(|s| parse_stat(&s).map(|s| s.start))
        == Some(key.start);
    if !same {
        return Err("the process has already closed".into());
    }
    let nice = if on { 10 } else { 0 };
    // On Linux the priority belongs to each thread.
    let mut result = Ok(());
    for t in fs::read_dir(format!("/proc/{}/task", key.pid)).into_iter().flatten().flatten() {
        let Some(tid) = t.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if unsafe { libc::setpriority(libc::PRIO_PROCESS, tid, nice) } != 0 {
            let e = std::io::Error::last_os_error();
            result = Err(if on {
                e.to_string()
            } else {
                format!("{e}: on Linux only root can raise the priority back")
            });
        }
    }
    result
}

pub fn is_gentle(pid: u32) -> bool {
    unsafe { libc::getpriority(libc::PRIO_PROCESS, pid) > 0 }
}

fn autostart_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".config")))
        .map(|d| d.join("autostart"))
}

pub fn set_startup(s: &Startup, on: bool) -> Result<(), String> {
    if let Some(u) = s.id.strip_prefix("systemd:") {
        return systemctl(&["--user", if on { "enable" } else { "disable" }, u]).map(drop);
    }
    // System files are not touched: a copy in the user's folder replaces them.
    let src = Path::new(&s.id);
    let dir = autostart_dir().ok_or("I do not know the configuration folder")?;
    let dst = dir.join(src.file_name().ok_or("unknown entry")?);
    let text = read(src).ok_or("cannot read the entry")?;
    fs::create_dir_all(&dir)
        .and_then(|_| fs::write(dst, with_hidden(&text, !on)))
        .map_err(|e| e.to_string())
}

/// Puts `Hidden=` in the main section, keeping the rest of the file.
fn with_hidden(text: &str, hidden: bool) -> String {
    let mut out = String::new();
    for l in text.lines() {
        if l.starts_with("Hidden=") || l.starts_with("X-GNOME-Autostart-enabled=") {
            continue;
        }
        out.push_str(l);
        out.push('\n');
        if l.trim() == "[Desktop Entry]" {
            out.push_str(if hidden { "Hidden=true\n" } else { "Hidden=false\n" });
        }
    }
    out
}

fn own_entry() -> Option<PathBuf> {
    Some(autostart_dir()?.join("plainsight.desktop"))
}

/// On NixOS `wrapProgram` moves the binary to `.NAME-wrapped`; prefer the sibling
/// wrapper script so `LD_LIBRARY_PATH` and `PATH` are preserved on login autostart.
fn unwrap_nix_exe(exe: PathBuf) -> PathBuf {
    let Some(name) = exe.file_name().and_then(|n| n.to_str()) else { return exe };
    let base = unwrap_nix_name(name);
    if base == name {
        return exe;
    }
    if let Some(wrapper) = exe.parent().map(|p| p.join(base))
        && wrapper.is_file()
    {
        return wrapper;
    }
    exe
}

/// Executable path to re-launch this program (e.g. autostart, tray, pkexec).
pub fn launch_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map(unwrap_nix_exe).map_err(|e| e.to_string())
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    let f = own_entry().ok_or("I do not know the configuration folder")?;
    if !on {
        return match fs::remove_file(f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    let exe = launch_exe()?;
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=Plainsight\nExec=\"{}\" --fundal\n",
        exe.display()
    );
    fs::create_dir_all(f.parent().unwrap())
        .and_then(|_| fs::write(&f, text))
        .map_err(|e| e.to_string())
}

pub fn autostart() -> bool {
    let Ok(me) = launch_exe() else { return false };
    let exe = me.display().to_string();
    let quoted = format!("\"{exe}\"");
    own_entry().and_then(read).is_some_and(|t| {
        !t.lines().any(|l| l.trim() == "Hidden=true")
            && t.lines().any(|l| {
                l.trim().strip_prefix("Exec=").is_some_and(|e| {
                    let e = e.trim();
                    e == exe || e.starts_with(&format!("{exe} ")) || e.starts_with(&quoted)
                })
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostart_is_reversible() {
        let t = "[Desktop Entry]\nName=A\nHidden=false\nExec=a\n[Desktop Action x]\nName=B\n";
        let off = with_hidden(t, true);
        assert_eq!(off.matches("Hidden=true").count(), 1);
        assert!(off.contains("Exec=a") && off.contains("Name=B") && !off.contains("Hidden=false"));
        assert!(with_hidden(&off, false).contains("Hidden=false"));
    }

    #[test]
    fn program_from_exec() {
        assert_eq!(
            exec_name("env A=1 /usr/bin/Brave-Browser %U").as_deref(),
            Some("brave-browser")
        );
    }

    #[test]
    fn nix_wrapper_is_preferred_for_autostart() {
        let dir = std::env::temp_dir().join(format!("plainsight-nix-wrap-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let wrapper = dir.join("plainsight");
        let wrapped = dir.join(".plainsight-wrapped");
        fs::write(&wrapper, "#!/bin/sh\n").unwrap();
        fs::write(&wrapped, "").unwrap();
        assert_eq!(unwrap_nix_exe(wrapped.clone()), wrapper);
        fs::remove_file(&wrapper).unwrap();
        assert_eq!(unwrap_nix_exe(wrapped.clone()), wrapped);
        fs::remove_dir_all(&dir).unwrap();
    }
}
