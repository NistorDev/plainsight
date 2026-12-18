//! Linux: everything from /proc; services through systemctl.
use crate::model::*;
mod bloat;
mod desktop;
mod hw;
mod probe;
mod traffic;
pub use bloat::*;
pub use desktop::*;
pub use hw::*;
pub use probe::*;
pub use traffic::*;

use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

fn read(p: impl AsRef<Path>) -> Option<String> {
    fs::read(p).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

fn pids() -> Vec<u32> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect()
}

fn conf(name: i32) -> u64 {
    unsafe { libc::sysconf(name) }.max(1) as u64
}

/// Strips NixOS `wrapProgram` layers: `.NAME-wrapped`, `..NAME-wrapped-wrapped`, etc.
pub(super) fn unwrap_nix_name(mut s: &str) -> &str {
    while let Some(inner) = s.strip_prefix('.').and_then(|r| r.strip_suffix("-wrapped")) {
        s = inner;
    }
    s
}

/// The name in /proc is cut at 15 characters; we complete it from cmdline.
/// On NixOS wrapped programs are called `.firefox-wrapped` in comm while cmdline
/// may have `.firefox-wrapped`, `..NAME-wrapped-wrapped`, unwrapped `firefox`
/// (via `exec -a`), or an interpreter in argv[0] followed by the wrapped script path.
fn full_name(comm: &str, cmdline: Option<&str>) -> String {
    let matches_comm = |b: &str| {
        let u = unwrap_nix_name(b);
        !u.is_empty()
            && (b.starts_with(comm)
                || (comm.starts_with('.') && {
                    let c = comm.trim_start_matches('.');
                    !c.is_empty() && (u.starts_with(c) || format!("{u}-wrapped").starts_with(c))
                }))
    };
    let long = cmdline
        .filter(|_| comm.len() >= 15)
        .and_then(|c| {
            c.split('\0').take(3).filter_map(|a| a.rsplit('/').next()).find(|b| matches_comm(b))
        })
        .unwrap_or(comm);
    unwrap_nix_name(long).to_owned()
}

struct Stat<'a> {
    comm: &'a str,
    ppid: u32,
    cpu: u64,
    threads: u32,
    start: u64,
    frozen: bool,
}

/// The name can contain spaces and parentheses: it is cut at the LAST parenthesis.
fn parse_stat(s: &str) -> Option<Stat<'_>> {
    let (a, b) = (s.find('(')?, s.rfind(')')?);
    let f: Vec<&str> = s.get(b + 1..)?.split_whitespace().collect();
    let n = |i: usize| f.get(i)?.parse::<u64>().ok();
    Some(Stat {
        comm: s.get(a + 1..b)?,
        ppid: n(1)? as u32,
        cpu: n(11)? + n(12)?,
        threads: n(17)? as u32,
        start: n(19)?,
        frozen: matches!(f.first().copied(), Some("T" | "t")),
    })
}

pub fn processes() -> Vec<RawProc> {
    let tick = 10_000_000 / conf(libc::_SC_CLK_TCK);
    let page = conf(libc::_SC_PAGESIZE);
    let one = |pid: u32| {
        let dir = format!("/proc/{pid}");
        let stat = read(format!("{dir}/stat"))?;
        let s = parse_stat(&stat)?;
        let mem = read(format!("{dir}/statm"))
            .and_then(|m| {
                let v: Vec<u64> =
                    m.split_whitespace().take(3).filter_map(|x| x.parse().ok()).collect();
                Some(v.get(1)?.saturating_sub(*v.get(2)?) * page)
            })
            .unwrap_or(0);
        let io = read(format!("{dir}/io")).and_then(|t| {
            let get =
                |k: &str| t.lines().find_map(|l| l.strip_prefix(k))?.trim().parse::<u64>().ok();
            Some((get("read_bytes:")?, get("write_bytes:")?))
        });
        let cmdline = (s.comm.len() >= 15).then(|| read(format!("{dir}/cmdline"))).flatten();
        Some(RawProc {
            key: Key { pid, start: s.start },
            ppid: s.ppid,
            name: full_name(s.comm, cmdline.as_deref()).into(),
            cpu_time: s.cpu * tick,
            mem,
            threads: s.threads,
            io,
            kernel: (pid == 2 && s.comm == "kthreadd") || s.ppid == 2,
            frozen: s.frozen,
        })
    };
    pids().into_iter().filter_map(one).collect()
}

pub fn system() -> RawSystem {
    let cores = read("/proc/stat")
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with("cpu") && !l.starts_with("cpu "))
        .map(|l| {
            // user nice system idle iowait irq softirq steal
            let v: Vec<u64> =
                l.split_whitespace().skip(1).take(8).filter_map(|x| x.parse().ok()).collect();
            let total: u64 = v.iter().sum();
            let idle = v.get(3).unwrap_or(&0) + v.get(4).unwrap_or(&0);
            (total - idle, total)
        })
        .collect();
    let mem = read("/proc/meminfo").unwrap_or_default();
    let kb = |k: &str| {
        mem.lines()
            .find_map(|l| l.strip_prefix(k))
            .and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
            * 1024
    };
    let total = kb("MemTotal:");
    let mut net = (0, 0);
    for l in read("/proc/net/dev").unwrap_or_default().lines().skip(2) {
        let Some((name, rest)) = l.split_once(':') else { continue };
        // Only cards with a device behind them; bridges and VPNs would double the traffic.
        if !Path::new("/sys/class/net").join(name.trim()).join("device").exists() {
            continue;
        }
        let v: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        net.0 += v.first().unwrap_or(&0);
        net.1 += v.get(8).unwrap_or(&0);
    }
    RawSystem { cores, mem_used: total.saturating_sub(kb("MemAvailable:")), mem_total: total, net }
}

fn user_name(uid: u32) -> String {
    static USERS: OnceLock<HashMap<u32, String>> = OnceLock::new();
    USERS
        .get_or_init(|| {
            read("/etc/passwd")
                .unwrap_or_default()
                .lines()
                .filter_map(|l| {
                    let f: Vec<&str> = l.split(':').collect();
                    Some((f.get(2)?.parse().ok()?, f[0].to_owned()))
                })
                .collect()
        })
        .get(&uid)
        .cloned()
        .unwrap_or_else(|| uid.to_string())
}

pub fn identity(p: &RawProc) -> Identity {
    let dir = format!("/proc/{}", p.key.pid);
    let exe =
        fs::read_link(format!("{dir}/exe")).map(|p| p.display().to_string()).unwrap_or_default();
    let cmd = command_line(p.key.pid).unwrap_or_default();
    let mut role = crate::roles::describe(&p.name, &cmd);
    if role.is_empty()
        && let Some(s) = service_of(p.key.pid)
    {
        role = format!("Service {s}");
    }
    Identity {
        app: description(&exe).into(),
        role: role.into(),
        cmd: cmd.into(),
        exe: exe.into(),
        user: fs::metadata(&dir).map(|m| user_name(m.uid())).unwrap_or_default().into(),
    }
}

pub fn command_line(pid: u32) -> Option<String> {
    let s = read(format!("/proc/{pid}/cmdline"))?;
    // Arguments with spaces get quotes, as on Windows.
    let quote = |a: &str| if a.contains(' ') { format!("\"{a}\"") } else { a.to_owned() };
    let s = s.trim_end_matches('\0').split('\0').map(quote).collect::<Vec<_>>().join(" ");
    (!s.is_empty()).then_some(s)
}

pub fn is_critical(pid: u32, _name: &str) -> bool {
    pid <= 2
}

fn send_signal(key: Key, sig: i32) -> Result<(), String> {
    let pid = i32::try_from(key.pid).map_err(|e| e.to_string())?;
    if pid <= 2 {
        return Err("system process".into());
    }
    let same = || {
        read(format!("/proc/{pid}/stat")).and_then(|s| parse_stat(&s).map(|s| s.start))
            == Some(key.start)
    };
    let result =
        |r: i64| if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error().to_string()) };
    unsafe {
        // pidfd stays tied to the same process even if the PID gets reused.
        let fd = libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32;
        if !same() {
            if fd >= 0 {
                libc::close(fd);
            }
            return Err("the process has already closed".into());
        }
        if fd < 0 {
            return result(libc::kill(pid, sig) as i64); // kernel below 5.3
        }
        let null = std::ptr::null::<libc::siginfo_t>();
        let r = result(libc::syscall(libc::SYS_pidfd_send_signal, fd, sig, null, 0) as i64);
        libc::close(fd);
        r
    }
}

/// Without `force` it asks politely (SIGTERM); with `force`, SIGKILL.
pub fn kill(key: Key, force: bool) -> Result<(), String> {
    send_signal(key, if force { libc::SIGKILL } else { libc::SIGTERM })
}

/// Suspends (`SIGSTOP`) or resumes (`SIGCONT`) a process without losing its state.
pub fn set_frozen(key: Key, freeze: bool) -> Result<(), String> {
    if key.pid == std::process::id() {
        return Err("cannot freeze Plainsight itself".into());
    }
    send_signal(key, if freeze { libc::SIGSTOP } else { libc::SIGCONT })
}

pub fn disks() -> Vec<Disk> {
    let mut seen = HashSet::new();
    read("/proc/mounts")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (dev, at, kind) = (f.next()?, f.next()?, f.next()?);
            // ZFS does not appear as /dev/...
            if !(dev.starts_with("/dev/") || kind == "zfs")
                || matches!(kind, "squashfs" | "iso9660")
                || !seen.insert(dev.to_owned())
            {
                return None;
            }
            let name = at.replace("\\040", " ");
            let c = std::ffi::CString::new(name.as_str()).ok()?;
            let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 || s.f_blocks == 0 {
                return None;
            }
            let b = s.f_frsize;
            Some(Disk { name, total: s.f_blocks * b, free: s.f_bavail * b })
        })
        .collect()
}

/// An address from /proc/net: 32-bit words in machine order.
fn parse_addr(s: &str) -> Option<(String, u16)> {
    let (ip, port) = s.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let b = (0..ip.len() / 8)
        .map(|i| u32::from_str_radix(ip.get(i * 8..i * 8 + 8)?, 16).ok().map(u32::to_ne_bytes))
        .collect::<Option<Vec<_>>>()?
        .concat();
    let ip = match b.len() {
        4 => std::net::Ipv4Addr::new(b[0], b[1], b[2], b[3]).to_string(),
        16 => format!("[{}]", std::net::Ipv6Addr::from(<[u8; 16]>::try_from(b).ok()?)),
        _ => return None,
    };
    Some((ip, port))
}

fn tcp_state(s: &str) -> &'static str {
    match s {
        "01" => "connected",
        "02" => "SYN sent",
        "03" => "SYN received",
        "04" => "FIN-WAIT-1",
        "05" => "FIN-WAIT-2",
        "06" => "TIME-WAIT",
        "07" => "closed",
        "08" => "CLOSE-WAIT",
        "09" => "LAST-ACK",
        "0A" => "listening",
        "0B" => "CLOSING",
        _ => "",
    }
}

/// Who holds each connection: its kernel number -> PID.
fn socket_owners() -> HashMap<u64, u32> {
    let mut owner: HashMap<u64, u32> = HashMap::new();
    for pid in pids() {
        for fd in fs::read_dir(format!("/proc/{pid}/fd")).into_iter().flatten().flatten() {
            let Ok(t) = fs::read_link(fd.path()) else { continue };
            let inode = t
                .to_str()
                .and_then(|t| t.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok());
            if let Some(i) = inode {
                owner.entry(i).or_insert(pid);
            }
        }
    }
    owner
}

pub fn connections() -> Vec<Conn> {
    let owner = socket_owners();
    let mut out = Vec::new();
    for (file, proto) in [("tcp", "TCP"), ("tcp6", "TCP6"), ("udp", "UDP"), ("udp6", "UDP6")] {
        for l in read(format!("/proc/net/{file}")).unwrap_or_default().lines().skip(1) {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 10 {
                continue;
            }
            let (Some((local, local_port)), Some((rip, rport)), Ok(inode)) =
                (parse_addr(f[1]), parse_addr(f[2]), f[9].parse::<u64>())
            else {
                continue;
            };
            out.push(Conn {
                proto,
                local,
                local_port,
                remote: if rport == 0 { String::new() } else { format!("{rip}:{rport}") },
                state: if proto.starts_with("TCP") { tcp_state(f[3]) } else { "" },
                pid: owner.get(&inode).copied(),
            });
        }
    }
    out
}

fn systemctl(args: &[&str]) -> Result<String, String> {
    let o = Command::new("systemctl")
        .args(args)
        .args(["--no-pager", "--plain", "--no-legend", "--full"])
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("systemctl does not start: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_owned())
    }
}

pub fn services() -> Result<Vec<Service>, String> {
    let files: HashMap<String, String> = systemctl(&["list-unit-files", "--type=service"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            Some((f.next()?.to_owned(), f.next()?.to_owned()))
        })
        .collect();
    let parse = |l: &str| {
        let mut f = l.split_whitespace();
        let (unit, load, active, sub) = (f.next()?, f.next()?, f.next()?, f.next()?);
        if load == "not-found" {
            return None;
        }
        Some(Service {
            name: unit.trim_end_matches(".service").to_owned(),
            title: f.collect::<Vec<_>>().join(" "),
            state: match (active, sub) {
                ("active", "running") => "running".into(),
                ("active", _) => "active".into(),
                ("failed", _) => "failed".into(),
                ("inactive", _) => "stopped".into(),
                _ => format!("{active}/{sub}"),
            },
            start: match files.get(unit).map(String::as_str) {
                Some("enabled" | "enabled-runtime") => "automatic".into(),
                Some("disabled") => "manual".into(),
                Some("masked" | "masked-runtime") => "disabled".into(),
                Some("static" | "indirect") => "on demand".into(),
                Some(o) => o.to_owned(),
                None => String::new(),
            },
            pid: 0,
        })
    };
    Ok(systemctl(&["list-units", "--type=service", "--all"])?.lines().filter_map(parse).collect())
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

pub fn startup() -> Vec<Startup> {
    let user = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".config")));
    let system = std::env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".into());
    let dirs = user
        .into_iter()
        .map(|d| (d, "autostart, user"))
        .chain(system.split(':').map(|d| (PathBuf::from(d), "autostart, everyone")));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (d, source) in dirs {
        for e in fs::read_dir(d.join("autostart")).into_iter().flatten().flatten() {
            // The user's file replaces the system one with the same name.
            if e.path().extension().is_none_or(|x| x != "desktop") || !seen.insert(e.file_name()) {
                continue;
            }
            let text = read(e.path()).unwrap_or_default();
            let get = |k: &str| {
                text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::trim)
            };
            out.push(Startup {
                id: e.path().display().to_string(),
                name: get("Name")
                    .map_or_else(|| e.file_name().to_string_lossy().into_owned(), str::to_owned),
                command: get("Exec").unwrap_or_default().to_owned(),
                source: source.into(),
                enabled: get("Hidden") != Some("true")
                    && get("X-GNOME-Autostart-enabled") != Some("false"),
            });
        }
    }
    let units =
        systemctl(&["--user", "list-unit-files", "--type=service", "--state=enabled,disabled"]);
    for l in units.unwrap_or_default().lines() {
        let mut parts = l.split_whitespace();
        if let (Some(u), Some(st)) = (parts.next(), parts.next())
            && matches!(st, "enabled" | "disabled")
        {
            out.push(Startup {
                id: format!("systemd:{u}"),
                name: u.trim_end_matches(".service").to_owned(),
                command: u.to_owned(),
                source: "systemd, user".into(),
                enabled: st == "enabled",
            });
        }
    }
    out
}

pub fn lockers(path: &Path) -> Result<LockReport, String> {
    let target = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let dir = target.is_dir();
    let hit = |p: &Path| if dir { p.starts_with(&target) } else { p == target };
    let link = |p: PathBuf| fs::read_link(p).is_ok_and(|p| hit(&p));
    let mut lockers = Vec::new();
    let mut hidden = 0;
    for pid in pids() {
        let base = PathBuf::from(format!("/proc/{pid}"));
        let mut how = Vec::new();
        match fs::read_dir(base.join("fd")) {
            Ok(fds) => match fds.flatten().filter(|f| link(f.path())).count() {
                0 => {}
                1 => how.push("opened".to_owned()),
                n => how.push(format!("opened x{n}")),
            },
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => hidden += 1,
            Err(_) => {}
        }
        if link(base.join("exe")) {
            how.push("running program".into());
        }
        if link(base.join("cwd")) {
            how.push("current folder".into());
        }
        // Libraries and files mapped in memory, after the descriptor is closed.
        if how.is_empty()
            && read(base.join("maps")).is_some_and(|m| {
                m.lines().any(|l| l.find('/').is_some_and(|i| hit(Path::new(&l[i..]))))
            })
        {
            how.push("mapped in memory".into());
        }
        if !how.is_empty() {
            let name = read(base.join("comm")).unwrap_or_default().trim().to_owned();
            lockers.push(Locker { pid, name, how: how.join(", ") });
        }
    }
    let note = (hidden > 0)
        .then(|| format!("{hidden} processes of other users cannot be checked without root."));
    Ok(LockReport { lockers, note })
}

pub fn reveal(exe: &str) {
    let p = Path::new(exe);
    let dir = if p.is_dir() { p } else { p.parent().unwrap_or(p) };
    let mut c = Command::new("xdg-open");
    c.arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Ok(mut child) = c.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

pub fn fallback_data_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".local/share")))
        .map(|d| d.join("plainsight"))
}

pub fn elevated() -> bool {
    unsafe { libc::geteuid() == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_with_parentheses_in_name() {
        let s = "42 (a) b (c)) S 7 1 1 0 -1 0 0 0 0 0 100 50 0 0 20 0 3 0 999 0 0";
        let p = parse_stat(s).unwrap();
        assert_eq!((p.comm, p.ppid, p.cpu, p.threads, p.start), ("a) b (c)", 7, 150, 3, 999));
    }

    #[test]
    fn full_name_and_nix() {
        let journald = full_name("systemd-journal", Some("/usr/lib/systemd/systemd-journald"));
        assert_eq!(journald, "systemd-journald");
        let nix = full_name(".firefox-wrappe", Some("/nix/store/x/bin/.firefox-wrapped"));
        assert_eq!(nix, "firefox");
        let exec_a = full_name(".kwin_wayland-w", Some("/run/current-system/sw/bin/kwin_wayland"));
        assert_eq!(exec_a, "kwin_wayland");
        let long_wrap = full_name(".plasma-systemm", Some("/nix/store/x/bin/plasma-systemmonitor"));
        assert_eq!(long_wrap, "plasma-systemmonitor");
        let py_wrap = full_name(
            ".virt-manager-w",
            Some("/nix/store/p/bin/python3\0/nix/store/v/bin/.virt-manager-wrapped\0"),
        );
        assert_eq!(py_wrap, "virt-manager");
        let py_flag = full_name(
            ".blueman-applet",
            Some(
                "/nix/store/p/bin/python3\0-s\0/nix/store/b/bin/..blueman-applet-wrapped-wrapped\0",
            ),
        );
        assert_eq!(py_flag, "blueman-applet");
        let double_wrap = full_name(
            ".blueman-tray-w",
            Some("/nix/store/p/bin/python\0/nix/store/b/bin/..blueman-tray-wrapped-wrapped\0"),
        );
        assert_eq!(double_wrap, "blueman-tray");
        assert_eq!(full_name(".sh-wrapped", Some("/nix/store/x/bin/sh")), "sh");
        assert_eq!(full_name(".foo", Some("/usr/bin/foobar")), ".foo");
        assert_eq!(full_name("bash", Some("-bash")), "bash");
    }

    #[test]
    fn addresses_are_parsed() {
        assert_eq!(parse_addr("0100007F:1F90"), Some(("127.0.0.1".into(), 8080)));
        assert_eq!(parse_addr("00000000000000000000000001000000:0050"), Some(("[::1]".into(), 80)));
    }
}
