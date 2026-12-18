//! Linux debloat: repo-installed packages, orphans, last-used signals, and safe removal.
use super::*;
use crate::history;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    Apt,
    Dnf,
    Pacman,
    Flatpak,
    Snap,
    NixProfile,
    NixSystem,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::Apt => "APT",
            Self::Dnf => "DNF",
            Self::Pacman => "Pacman",
            Self::Flatpak => "Flatpak",
            Self::Snap => "Snap",
            Self::NixProfile => "Nix profile",
            Self::NixSystem => "NixOS system",
        }
    }

    pub fn removable(self) -> bool {
        self != Self::NixSystem
    }

    pub fn needs_admin(self) -> bool {
        matches!(self, Self::Apt | Self::Dnf | Self::Pacman | Self::Snap)
    }

    pub fn supports_autoremove(self) -> bool {
        matches!(self, Self::Apt | Self::Dnf | Self::Pacman | Self::Flatpak)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UseKind {
    RunningNow,
    History,
    AccessTime,
    AppData,
    Never,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Package {
    /// Package identifier passed to the package manager (e.g. `gimp`, `com.rustdesk.RustDesk`).
    pub id: String,
    /// Display name (falls back to `id`).
    pub name: String,
    pub summary: String,
    pub source: Source,
    pub size: u64,
    /// Unix timestamp of install/update if known (0 = unknown).
    pub installed: i64,
    /// Unix timestamp of latest observed use (0 = unknown; for `Never`, install time if known).
    pub last_used: i64,
    pub use_kind: UseKind,
    /// True when the package ships an executable or desktop app (vs a library/data package).
    pub has_app: bool,
    /// True when the package manager considers it an unneeded orphan dependency.
    pub orphan: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PackageReport {
    pub packages: Vec<Package>,
    pub sources: Vec<Source>,
    pub access_times: bool,
    pub orphans: usize,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct RemovePlan {
    pub command: String,
    /// Additional packages that the package manager would also remove (reverse dependencies).
    pub extra: Vec<String>,
    pub warning: Option<String>,
}

/// Strict validation so package names can never be interpreted as flags or shell metacharacters.
pub fn valid_pkg_name(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id.len() <= 200
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '_' | ':' | '@'))
}

/// Core OS, boot, networking, display-server, and package-manager packages are never offered.
pub fn is_protected(id: &str) -> bool {
    let low = id.to_lowercase();
    let exact = [
        "apt",
        "apt-utils",
        "base",
        "base-files",
        "base-passwd",
        "bash",
        "ca-certificates",
        "coreutils",
        "cryptsetup",
        "dbus",
        "dbus-broker",
        "dbus-daemon",
        "dnf",
        "dnf5",
        "dpkg",
        "e2fsprogs",
        "filesystem",
        "flatpak",
        "gdm",
        "gdm3",
        "glibc",
        "gnome-session",
        "gnome-shell",
        "gnupg",
        "grub",
        "grub2",
        "init",
        "initramfs-tools",
        "iproute2",
        "kmod",
        "kwin",
        "kwin-wayland",
        "kwin-x11",
        "libc6",
        "lightdm",
        "linux",
        "linux-firmware",
        "login",
        "lvm2",
        "network-manager",
        "networkmanager",
        "nix",
        "openssh-client",
        "openssh-server",
        "openssl",
        "pacman",
        "passwd",
        "pipewire",
        "plainsight",
        "plasma-desktop",
        "plasma-workspace",
        "pmon",
        "polkit",
        "polkitd",
        "policykit-1",
        "procps",
        "pulseaudio",
        "rpm",
        "sddm",
        "shadow",
        "shim-signed",
        "snapd",
        "sudo",
        "systemd",
        "systemd-sysv",
        "ubuntu-desktop",
        "ubuntu-minimal",
        "ubuntu-standard",
        "udev",
        "util-linux",
        "wayland",
        "wireplumber",
        "wpa_supplicant",
        "wpasupplicant",
        "xorg",
        "xserver-xorg",
        "xwayland",
    ];
    if exact.contains(&low.as_str()) {
        return true;
    }
    let prefixes = [
        "linux-image-",
        "linux-headers-",
        "linux-modules-",
        "kernel-",
        "grub-",
        "grub2-",
        "systemd-",
        "libsystemd",
        "libc6-",
        "plasma-desktop-",
        "ubuntu-desktop-",
        "fedora-release",
        "nixos-",
    ];
    prefixes.iter().any(|p| low.starts_with(p))
}

fn has_tool(name: &str) -> bool {
    let resolved = super::hw::find_bin(name);
    if resolved.is_absolute() {
        return resolved.is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|v| std::env::split_paths(&v).any(|d| d.join(name).is_file()))
}

fn run_cmd(bin: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(super::hw::find_bin(bin)).args(args).env("LC_ALL", "C").output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Checks whether the filesystem backing `path` is mounted `rw` and without `noatime`.
fn mount_tracks_atime(path: &Path) -> bool {
    let t = read("/proc/mounts").unwrap_or_default();
    let best = t
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            Some((f.get(1)?.replace(r"\040", " "), *f.get(3)?))
        })
        .filter(|m| path.starts_with(&m.0))
        .max_by_key(|m| m.0.len());
    best.is_some_and(|m| {
        let opts: Vec<&str> = m.1.split(',').collect();
        opts.contains(&"rw") && !opts.contains(&"noatime") && !opts.contains(&"ro")
    })
}

struct Signals {
    now: i64,
    running: HashSet<String>,
    history: HashMap<String, i64>,
    root_atime: bool,
    home: Option<PathBuf>,
}

impl Signals {
    fn gather(data_dir: &Path) -> Self {
        let now = chrono::Utc::now().timestamp();
        let mut running = HashSet::new();
        for p in processes() {
            running.insert(p.name.to_lowercase());
            if let Ok(exe) = fs::read_link(format!("/proc/{}/exe", p.key.pid))
                && let Some(n) = exe.file_name().and_then(|n| n.to_str())
            {
                running.insert(unwrap_nix_name(n).to_lowercase());
            }
        }
        let history = history::last_seen(data_dir, now - history::KEEP_DAYS * 86_400, now);
        Self {
            now,
            running,
            history,
            root_atime: mount_tracks_atime(Path::new("/usr")),
            home: home(),
        }
    }

    fn evaluate(
        &self,
        names: &[String],
        bins: &[PathBuf],
        installed: i64,
        app_dirs: &[PathBuf],
        readonly_bins: bool,
    ) -> (i64, UseKind) {
        for n in names {
            let low = n.to_lowercase();
            if self.running.contains(&low) {
                return (self.now, UseKind::RunningNow);
            }
        }
        let mut hist_best = 0i64;
        for n in names {
            let low = n.to_lowercase();
            if let Some(&t) = self.history.get(&low) {
                hist_best = hist_best.max(t);
            }
        }
        if hist_best > 0 {
            return (hist_best, UseKind::History);
        }
        let mut best_atime = 0i64;
        let mut saw_bin = false;
        let mut any_real_atime = false;
        if !readonly_bins && self.root_atime {
            for b in bins {
                let Ok(m) = fs::metadata(b) else { continue };
                saw_bin = true;
                let a = m.atime();
                let baseline = m.ctime().max(m.mtime()).max(installed);
                if a > baseline + 60 {
                    any_real_atime = true;
                    best_atime = best_atime.max(a);
                }
            }
        }
        if any_real_atime && best_atime > 0 {
            return (best_atime, UseKind::AccessTime);
        }
        let mut best_data = 0i64;
        for d in app_dirs {
            if let Some(t) = newest_dir_mtime(d) {
                best_data = best_data.max(t);
            }
        }
        if best_data > 0 {
            return (best_data, UseKind::AppData);
        }
        if saw_bin && !readonly_bins && self.root_atime {
            return (installed, UseKind::Never);
        }
        (0, UseKind::Unknown)
    }

    fn user_dirs_for(&self, names: &[String]) -> Vec<PathBuf> {
        let Some(h) = &self.home else { return vec![] };
        let mut out = Vec::new();
        for n in names {
            let low = n.to_lowercase();
            if low.len() < 2 {
                continue;
            }
            for sub in [".config", ".cache", ".local/share"] {
                let p = h.join(sub).join(&low);
                if p.exists() {
                    out.push(p);
                }
            }
            if low == "firefox" {
                let p = h.join(".mozilla/firefox");
                if p.exists() {
                    out.push(p);
                }
            } else if low == "thunderbird" {
                let p = h.join(".thunderbird");
                if p.exists() {
                    out.push(p);
                }
            }
        }
        out
    }
}

fn newest_dir_mtime(dir: &Path) -> Option<i64> {
    let mut best = fs::metadata(dir).ok()?.mtime();
    for e in fs::read_dir(dir).into_iter().flatten().flatten().take(48) {
        if let Ok(m) = e.metadata() {
            best = best.max(m.mtime());
        }
    }
    (best > 86_400).then_some(best)
}

fn is_bin_path(p: &str) -> bool {
    ["/usr/bin/", "/bin/", "/usr/sbin/", "/sbin/", "/usr/games/", "/usr/local/bin/"]
        .iter()
        .any(|pre| p.starts_with(pre))
        && !p.ends_with('/')
}

fn parse_human_size(s: &str) -> u64 {
    let clean = s.replace('\u{a0}', " ").replace(',', ".");
    let mut parts = clean.split_whitespace();
    let Some(num) = parts.next().and_then(|v| v.parse::<f64>().ok()) else { return 0 };
    let unit = parts.next().unwrap_or_default().to_lowercase();
    let mult = match unit.as_str() {
        "b" | "bytes" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => (1u64 << 20) as f64,
        "g" | "gb" | "gib" => (1u64 << 30) as f64,
        "t" | "tb" | "tib" => (1u64 << 40) as f64,
        _ => 1.0,
    };
    (num * mult).max(0.0) as u64
}

/// Parses `apt-get --simulate remove` / `autoremove` output for `Remv <pkg>` entries.
fn parse_apt_remv(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for l in text.lines() {
        if let Some(rest) = l.strip_prefix("Remv ")
            && let Some(pkg) = rest.split_whitespace().next()
        {
            out.push(pkg.to_owned());
        }
    }
    out
}

fn collect_apt(sig: &Signals) -> Option<Vec<Package>> {
    if !has_tool("dpkg-query") || !has_tool("apt-mark") {
        return None;
    }
    let manual: HashSet<String> = run_cmd("apt-mark", &["showmanual"])
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let orphans: HashSet<String> = run_cmd("apt-get", &["--simulate", "autoremove"])
        .map(|t| parse_apt_remv(&t).into_iter().collect())
        .unwrap_or_default();
    let raw = run_cmd(
        "dpkg-query",
        &["-W", "-f=${Package}\t${Installed-Size}\t${Essential}\t${Priority}\t${binary:Summary}\n"],
    )?;
    // Index `/var/lib/dpkg/info/*.list` once so we handle `<pkg>.list` and `<pkg>:<arch>.list`.
    let mut list_files: HashMap<String, PathBuf> = HashMap::new();
    for e in fs::read_dir("/var/lib/dpkg/info").into_iter().flatten().flatten() {
        let fname = e.file_name().to_string_lossy().into_owned();
        if let Some(stem) = fname.strip_suffix(".list") {
            let pkg = stem.split(':').next().unwrap_or(stem).to_owned();
            list_files.entry(pkg).or_insert_with(|| e.path());
        }
    }
    Some(parse_dpkg_packages(&raw, &manual, &orphans, &list_files, sig))
}

fn parse_dpkg_packages(
    raw: &str,
    manual: &HashSet<String>,
    orphans: &HashSet<String>,
    list_files: &HashMap<String, PathBuf>,
    sig: &Signals,
) -> Vec<Package> {
    let mut out = Vec::new();
    for l in raw.lines() {
        let mut f = l.splitn(5, '\t');
        let (Some(pkg), Some(kb), Some(ess), Some(prio), Some(sum)) =
            (f.next(), f.next(), f.next(), f.next(), f.next())
        else {
            continue;
        };
        let is_orphan = orphans.contains(pkg);
        if (!manual.contains(pkg) && !is_orphan)
            || ess.eq_ignore_ascii_case("yes")
            || matches!(prio, "required" | "important")
            || is_protected(pkg)
            || !valid_pkg_name(pkg)
        {
            continue;
        }
        let size = kb.trim().parse::<u64>().unwrap_or(0) * 1024;
        let mut bins = Vec::new();
        let mut has_desktop = false;
        let mut installed = 0i64;
        if let Some(lf) = list_files.get(pkg) {
            installed = fs::metadata(lf).map_or(0, |m| m.mtime());
            if let Some(text) = read(lf) {
                for path in text.lines() {
                    if is_bin_path(path) {
                        bins.push(PathBuf::from(path));
                    } else if path.starts_with("/usr/share/applications/")
                        && path.ends_with(".desktop")
                    {
                        has_desktop = true;
                    }
                }
            }
        }
        let mut names = vec![pkg.to_owned()];
        for b in &bins {
            if let Some(n) = b.file_name().and_then(|n| n.to_str()) {
                names.push(n.to_owned());
            }
        }
        let app_dirs = sig.user_dirs_for(&names);
        let (last_used, use_kind) = sig.evaluate(&names, &bins, installed, &app_dirs, false);
        out.push(Package {
            id: pkg.to_owned(),
            name: pkg.to_owned(),
            summary: sum.trim().to_owned(),
            source: Source::Apt,
            size,
            installed,
            last_used,
            use_kind,
            has_app: !bins.is_empty() || has_desktop,
            orphan: is_orphan,
        });
    }
    out
}

fn collect_dnf(sig: &Signals) -> Option<Vec<Package>> {
    if !has_tool("rpm") || !has_tool("dnf") {
        return None;
    }
    let user: HashSet<String> =
        run_cmd("dnf", &["repoquery", "--userinstalled", "--qf", "%{name}\n"])
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
    let orphans: HashSet<String> =
        run_cmd("dnf", &["repoquery", "--unneeded", "--qf", "%{name}\n"])
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
    let meta = run_cmd("rpm", &["-qa", "--qf", "%{NAME}\t%{SIZE}\t%{INSTALLTIME}\t%{SUMMARY}\n"])?;
    let mut pkg_bins: HashMap<String, (Vec<PathBuf>, bool)> = HashMap::new();
    if let Some(files) = run_cmd("rpm", &["-qa", "--qf", "[%{NAME}\t%{FILENAMES}\n]"]) {
        for l in files.lines() {
            let Some((p, path)) = l.split_once('\t') else { continue };
            if !user.contains(p) && !orphans.contains(p) {
                continue;
            }
            if is_bin_path(path) {
                pkg_bins.entry(p.to_owned()).or_default().0.push(PathBuf::from(path));
            } else if path.starts_with("/usr/share/applications/") && path.ends_with(".desktop") {
                pkg_bins.entry(p.to_owned()).or_default().1 = true;
            }
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for l in meta.lines() {
        let mut f = l.splitn(4, '\t');
        let (Some(pkg), Some(sz), Some(inst), Some(sum)) = (f.next(), f.next(), f.next(), f.next())
        else {
            continue;
        };
        let is_orphan = orphans.contains(pkg);
        if (!user.contains(pkg) && !is_orphan)
            || !seen.insert(pkg.to_owned())
            || is_protected(pkg)
            || !valid_pkg_name(pkg)
        {
            continue;
        }
        let (bins, has_desktop) = pkg_bins.remove(pkg).unwrap_or_default();
        let installed = inst.trim().parse::<i64>().unwrap_or(0);
        let mut names = vec![pkg.to_owned()];
        for b in &bins {
            if let Some(n) = b.file_name().and_then(|n| n.to_str()) {
                names.push(n.to_owned());
            }
        }
        let app_dirs = sig.user_dirs_for(&names);
        let (last_used, use_kind) = sig.evaluate(&names, &bins, installed, &app_dirs, false);
        out.push(Package {
            id: pkg.to_owned(),
            name: pkg.to_owned(),
            summary: sum.trim().to_owned(),
            source: Source::Dnf,
            size: sz.trim().parse().unwrap_or(0),
            installed,
            last_used,
            use_kind,
            has_app: !bins.is_empty() || has_desktop,
            orphan: is_orphan,
        });
    }
    Some(out)
}

fn parse_pacman_qi(text: &str) -> Vec<(String, String, u64, i64)> {
    let mut out = Vec::new();
    let (mut name, mut desc, mut size, mut inst) = (String::new(), String::new(), 0u64, 0i64);
    let flush = |out: &mut Vec<_>, n: &mut String, d: &mut String, s: &mut u64, i: &mut i64| {
        if !n.is_empty() {
            out.push((std::mem::take(n), std::mem::take(d), *s, *i));
            (*s, *i) = (0, 0);
        }
    };
    for l in text.lines() {
        if l.trim().is_empty() {
            flush(&mut out, &mut name, &mut desc, &mut size, &mut inst);
            continue;
        }
        let Some((k, v)) = l.split_once(':') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "Name" => name = v.to_owned(),
            "Description" => desc = v.to_owned(),
            "Installed Size" => size = parse_human_size(v),
            "Install Date" => {
                // `LC_ALL=C` pacman prints e.g. `Mon Mar 16 14:22:10 2026`.
                inst = chrono::NaiveDateTime::parse_from_str(v, "%a %b %e %H:%M:%S %Y")
                    .or_else(|_| {
                        chrono::NaiveDateTime::parse_from_str(v, "%a %d %b %Y %H:%M:%S %Z")
                    })
                    .map(|d| d.and_utc().timestamp())
                    .unwrap_or(0);
            }
            _ => {}
        }
    }
    flush(&mut out, &mut name, &mut desc, &mut size, &mut inst);
    out
}

fn collect_pacman(sig: &Signals) -> Option<Vec<Package>> {
    if !has_tool("pacman") {
        return None;
    }
    let explicit: HashSet<String> = run_cmd("pacman", &["-Qetq"])
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let orphans: HashSet<String> = run_cmd("pacman", &["-Qdtq"])
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let qi = run_cmd("pacman", &["-Qi"])?;
    let mut pkg_bins: HashMap<String, (Vec<PathBuf>, bool)> = HashMap::new();
    if let Some(ql) = run_cmd("pacman", &["-Ql"]) {
        for l in ql.lines() {
            let Some((p, path)) = l.split_once(' ') else { continue };
            if !explicit.contains(p) && !orphans.contains(p) {
                continue;
            }
            if is_bin_path(path) {
                pkg_bins.entry(p.to_owned()).or_default().0.push(PathBuf::from(path));
            } else if path.starts_with("/usr/share/applications/") && path.ends_with(".desktop") {
                pkg_bins.entry(p.to_owned()).or_default().1 = true;
            }
        }
    }
    let mut out = Vec::new();
    for (pkg, summary, size, installed) in parse_pacman_qi(&qi) {
        let is_orphan = orphans.contains(&pkg);
        if (!explicit.contains(&pkg) && !is_orphan) || is_protected(&pkg) || !valid_pkg_name(&pkg) {
            continue;
        }
        let (bins, has_desktop) = pkg_bins.remove(&pkg).unwrap_or_default();
        let mut names = vec![pkg.clone()];
        for b in &bins {
            if let Some(n) = b.file_name().and_then(|n| n.to_str()) {
                names.push(n.to_owned());
            }
        }
        let app_dirs = sig.user_dirs_for(&names);
        let (last_used, use_kind) = sig.evaluate(&names, &bins, installed, &app_dirs, false);
        out.push(Package {
            id: pkg.clone(),
            name: pkg,
            summary,
            source: Source::Pacman,
            size,
            installed,
            last_used,
            use_kind,
            has_app: !bins.is_empty() || has_desktop,
            orphan: is_orphan,
        });
    }
    Some(out)
}

fn parse_flatpak_lines(text: &str) -> Vec<(String, String, u64, String)> {
    let mut out = Vec::new();
    for l in text.lines() {
        let l = l.trim();
        if l.is_empty() || l.starts_with("Application ID") {
            continue;
        }
        let cols: Vec<&str> = if l.contains('\t') {
            l.split('\t').map(str::trim).collect()
        } else {
            // Split on runs of 2+ spaces when Flatpak aligns columns.
            let mut v = Vec::new();
            let mut start = 0;
            let bytes = l.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b' ' && i + 1 < bytes.len() && bytes[i + 1] == b' ' {
                    let seg = l[start..i].trim();
                    if !seg.is_empty() {
                        v.push(seg);
                    }
                    while i < bytes.len() && bytes[i] == b' ' {
                        i += 1;
                    }
                    start = i;
                } else {
                    i += 1;
                }
            }
            let tail = l[start..].trim();
            if !tail.is_empty() {
                v.push(tail);
            }
            v
        };
        if cols.len() >= 3 {
            let id = cols[0].to_owned();
            let name = cols[1].to_owned();
            let size = parse_human_size(cols[2]);
            let origin = cols.get(3).copied().unwrap_or_default().to_owned();
            if valid_pkg_name(&id) {
                out.push((id, name, size, origin));
            }
        }
    }
    out
}

fn collect_flatpak(sig: &Signals) -> Option<Vec<Package>> {
    if !has_tool("flatpak") {
        return None;
    }
    let raw = run_cmd("flatpak", &["list", "--app", "--columns=application,name,size,origin"])?;
    let mut out = Vec::new();
    for (id, name, size, origin) in parse_flatpak_lines(&raw) {
        let short = id.rsplit('.').next().unwrap_or(&id).to_lowercase();
        let names = vec![name.to_lowercase(), short, id.to_lowercase()];
        let mut app_dirs = Vec::new();
        if let Some(h) = &sig.home {
            let var = h.join(".var/app").join(&id);
            for sub in ["cache", "config", "data"] {
                let p = var.join(sub);
                if p.exists() {
                    app_dirs.push(p);
                }
            }
            if app_dirs.is_empty() && var.exists() {
                app_dirs.push(var);
            }
        }
        let installed = app_dirs
            .iter()
            .filter_map(|p| fs::metadata(p).ok().map(|m| m.ctime()))
            .min()
            .unwrap_or(0);
        let (last_used, use_kind) = sig.evaluate(&names, &[], installed, &app_dirs, true);
        let use_kind = if use_kind == UseKind::Unknown && app_dirs.is_empty() {
            UseKind::Never
        } else {
            use_kind
        };
        out.push(Package {
            id,
            name,
            summary: if origin.is_empty() {
                "Flatpak app".into()
            } else {
                format!("Flatpak ({origin})")
            },
            source: Source::Flatpak,
            size,
            installed,
            last_used,
            use_kind,
            has_app: true,
            orphan: false,
        });
    }
    Some(out)
}

fn collect_snap(sig: &Signals) -> Option<Vec<Package>> {
    if !has_tool("snap") {
        return None;
    }
    let raw = run_cmd("snap", &["list"])?;
    let mut out = Vec::new();
    for l in raw.lines().skip(1) {
        let f: Vec<&str> = l.split_whitespace().collect();
        let Some(&name) = f.first() else { continue };
        let notes = f.get(5).copied().unwrap_or_default();
        if notes.contains("base")
            || name.starts_with("core")
            || name.starts_with("gnome-")
            || matches!(name, "bare" | "snapd" | "gtk-common-themes" | "icon-themes" | "snap-store")
            || is_protected(name)
            || !valid_pkg_name(name)
        {
            continue;
        }
        let mut app_dirs = sig.user_dirs_for(&[name.to_owned()]);
        if let Some(h) = &sig.home {
            let sdir = h.join("snap").join(name);
            if sdir.exists() {
                app_dirs.push(sdir);
            }
        }
        let cur = PathBuf::from(format!("/snap/{name}/current"));
        let installed = fs::metadata(&cur).map_or(0, |m| m.mtime());
        let (last_used, use_kind) =
            sig.evaluate(&[name.to_owned()], &[], installed, &app_dirs, true);
        out.push(Package {
            id: name.to_owned(),
            name: name.to_owned(),
            summary: format!("Snap ({})", f.get(4).copied().unwrap_or("snap")),
            source: Source::Snap,
            size: 0,
            installed,
            last_used,
            use_kind,
            has_app: true,
            orphan: false,
        });
    }
    Some(out)
}

fn collect_nix_profile(sig: &Signals) -> Option<Vec<Package>> {
    if !has_tool("nix") && !has_tool("nix-env") {
        return None;
    }
    let mut out = Vec::new();
    if has_tool("nix")
        && let Some(json) = run_cmd(
            "nix",
            &["--extra-experimental-features", "nix-command flakes", "profile", "list", "--json"],
        )
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&json)
        && let Some(elems) = v["elements"].as_object()
    {
        for (key, elem) in elems {
            if !valid_pkg_name(key) || is_protected(key) {
                continue;
            }
            let store = elem["storePaths"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(|p| p.as_str())
                .unwrap_or_default();
            let installed = fs::metadata(store).map_or(0, |m| m.ctime());
            let mut bins = Vec::new();
            let mut names = vec![key.clone()];
            if !store.is_empty() {
                for e in fs::read_dir(Path::new(store).join("bin")).into_iter().flatten().flatten()
                {
                    if let Some(n) = e.file_name().to_str() {
                        let u = unwrap_nix_name(n);
                        if !names.iter().any(|x| x == u) {
                            names.push(u.to_owned());
                        }
                    }
                    bins.push(e.path());
                }
            }
            let app_dirs = sig.user_dirs_for(&names);
            let (last_used, use_kind) = sig.evaluate(&names, &bins, installed, &app_dirs, true);
            out.push(Package {
                id: key.clone(),
                name: key.clone(),
                summary: elem["attrPath"]
                    .as_str()
                    .map(|a| format!("Nix profile ({a})"))
                    .unwrap_or_else(|| "Nix profile package".into()),
                source: Source::NixProfile,
                size: 0,
                installed,
                last_used,
                use_kind,
                has_app: true,
                orphan: false,
            });
        }
    }
    if out.is_empty()
        && let Some(raw) = run_cmd("nix-env", &["-q"])
    {
        for l in raw.lines().map(str::trim).filter(|s| !s.is_empty()) {
            if !valid_pkg_name(l) || is_protected(l) {
                continue;
            }
            let base = l.split('-').next().unwrap_or(l).to_owned();
            let names = vec![l.to_owned(), base];
            let app_dirs = sig.user_dirs_for(&names);
            let (last_used, use_kind) = sig.evaluate(&names, &[], 0, &app_dirs, true);
            out.push(Package {
                id: l.to_owned(),
                name: l.to_owned(),
                summary: "nix-env package".into(),
                source: Source::NixProfile,
                size: 0,
                installed: 0,
                last_used,
                use_kind,
                has_app: true,
                orphan: false,
            });
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Declarative NixOS system apps (read-only guidance: edit configuration.nix / flake to remove).
fn collect_nix_system(sig: &Signals) -> Option<Vec<Package>> {
    let apps_dir = Path::new("/run/current-system/sw/share/applications");
    if !apps_dir.is_dir() {
        return None;
    }
    let mut by_exec: BTreeMap<String, Package> = BTreeMap::new();
    for e in fs::read_dir(apps_dir).into_iter().flatten().flatten() {
        let path = e.path();
        if path.extension().is_none_or(|x| x != "desktop") {
            continue;
        }
        let text = read(&path).unwrap_or_default();
        let main = text.split("\n[Desktop Action").next().unwrap_or_default();
        let get = |k: &str| {
            main.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::trim)
        };
        if get("NoDisplay") == Some("true") || get("Hidden") == Some("true") {
            continue;
        }
        let (Some(name), Some(exec)) = (get("Name"), get("Exec")) else { continue };
        let Some(bin) = crate::roles::split(exec)
            .into_iter()
            .find(|a| a != "env" && !a.contains('=') && !a.starts_with('-'))
            .and_then(|a| a.rsplit('/').next().map(str::to_owned))
        else {
            continue;
        };
        let bin_low = unwrap_nix_name(&bin).to_lowercase();
        if bin_low.is_empty() || is_protected(&bin_low) || by_exec.contains_key(&bin_low) {
            continue;
        }
        let installed = fs::metadata(&path).map_or(0, |m| m.ctime());
        let names = vec![bin_low.clone(), name.to_lowercase()];
        let app_dirs = sig.user_dirs_for(&names);
        let (last_used, use_kind) = sig.evaluate(&names, &[], installed, &app_dirs, true);
        by_exec.insert(
            bin_low.clone(),
            Package {
                id: bin_low,
                name: name.to_owned(),
                summary: get("Comment")
                    .map(str::to_owned)
                    .unwrap_or_else(|| "Declared in NixOS configuration".into()),
                source: Source::NixSystem,
                size: 0,
                installed,
                last_used,
                use_kind,
                has_app: true,
                orphan: false,
            },
        );
    }
    Some(by_exec.into_values().collect())
}

/// Scans installed repo packages across all detected package managers on this Linux machine.
pub fn packages(data_dir: &Path) -> PackageReport {
    let sig = Signals::gather(data_dir);
    let mut report = PackageReport { access_times: sig.root_atime, ..Default::default() };
    let collectors: [(Source, Option<Vec<Package>>); 7] = [
        (Source::Apt, collect_apt(&sig)),
        (Source::Dnf, collect_dnf(&sig)),
        (Source::Pacman, collect_pacman(&sig)),
        (Source::Flatpak, collect_flatpak(&sig)),
        (Source::Snap, collect_snap(&sig)),
        (Source::NixProfile, collect_nix_profile(&sig)),
        (Source::NixSystem, collect_nix_system(&sig)),
    ];
    for (src, got) in collectors {
        if let Some(list) = got {
            report.sources.push(src);
            report.packages.extend(list);
        }
    }
    report.orphans = report.packages.iter().filter(|p| p.orphan).count();
    if !sig.root_atime
        && report.sources.iter().any(|s| matches!(s, Source::Apt | Source::Dnf | Source::Pacman))
    {
        report.notes.push(
            "Your system disk does not record access times (noatime/read-only), so usage relies on Plainsight's history and app data.".into(),
        );
    }
    if report.sources.contains(&Source::NixSystem) {
        report.notes.push(
            "NixOS system apps are declarative (/nix/store is read-only): edit your NixOS config and rebuild to remove them, or remove Flatpak / Nix profile apps directly here.".into(),
        );
    }
    // Sort: orphans first, then never/oldest used, then largest size.
    report.packages.sort_by(|a, b| {
        b.orphan
            .cmp(&a.orphan)
            .then_with(|| sort_rank(a.use_kind).cmp(&sort_rank(b.use_kind)))
            .then_with(|| a.last_used.cmp(&b.last_used))
            .then_with(|| b.size.cmp(&a.size))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    report
}

fn sort_rank(k: UseKind) -> u8 {
    match k {
        UseKind::Never => 0,
        UseKind::Unknown => 1,
        UseKind::AccessTime => 2,
        UseKind::AppData => 3,
        UseKind::History => 4,
        UseKind::RunningNow => 5,
    }
}

fn validate_ids(ids: &[String]) -> Result<(), String> {
    if ids.is_empty() {
        return Err("no packages selected".into());
    }
    for id in ids {
        if !valid_pkg_name(id) {
            return Err(format!("refusing unexpected package name: {id}"));
        }
        if is_protected(id) {
            return Err(format!("{id} is a vital system package and will not be removed"));
        }
    }
    Ok(())
}

/// Builds the exact command and runs a read-only dry-run where supported to surface extra removals.
pub fn plan_remove(source: Source, ids: &[String]) -> Result<RemovePlan, String> {
    validate_ids(ids)?;
    if !source.removable() {
        return Err(
            "NixOS system packages are declarative: remove them from your configuration.nix or flake and run nixos-rebuild."
                .into(),
        );
    }
    let joined = ids.join(" ");
    let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    match source {
        Source::Apt => {
            let mut args = vec!["--simulate", "remove", "--"];
            args.extend(ids.iter().map(String::as_str));
            let extra = run_cmd("apt-get", &args)
                .map(|t| {
                    parse_apt_remv(&t)
                        .into_iter()
                        .filter(|p| !wanted.contains(p.as_str()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let warning = (!extra.is_empty()).then(|| {
                format!(
                    "APT would also remove {} dependent package(s): {}",
                    extra.len(),
                    extra.join(", ")
                )
            });
            Ok(RemovePlan {
                command: format!("pkexec apt-get remove -y -- {joined}"),
                extra,
                warning,
            })
        }
        Source::Dnf => Ok(RemovePlan {
            command: format!("pkexec dnf remove -y -- {joined}"),
            extra: vec![],
            warning: Some(
                "DNF will also remove packages that strictly depend on the selection.".into(),
            ),
        }),
        Source::Pacman => {
            let mut args = vec!["-Rsp", "--"];
            args.extend(ids.iter().map(String::as_str));
            let extra = run_cmd("pacman", &args)
                .map(|t| {
                    t.lines()
                        .map(str::trim)
                        .filter(|p| !p.is_empty() && !wanted.contains(*p))
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let warning = (!extra.is_empty()).then(|| {
                format!(
                    "Pacman would also remove {} unneeded dependency package(s): {}",
                    extra.len(),
                    extra.join(", ")
                )
            });
            Ok(RemovePlan {
                command: format!("pkexec pacman -Rs --noconfirm -- {joined}"),
                extra,
                warning,
            })
        }
        Source::Flatpak => Ok(RemovePlan {
            command: format!("flatpak uninstall -y -- {joined}"),
            extra: vec![],
            warning: None,
        }),
        Source::Snap => Ok(RemovePlan {
            command: format!("pkexec snap remove -- {joined}"),
            extra: vec![],
            warning: None,
        }),
        Source::NixProfile => {
            let cmd = if has_tool("nix") {
                format!("nix profile remove {joined}")
            } else {
                format!("nix-env -e {joined}")
            };
            Ok(RemovePlan { command: cmd, extra: vec![], warning: None })
        }
        Source::NixSystem => unreachable!(),
    }
}

fn run_action(bin: &str, args: &[&str], admin: bool) -> Result<String, String> {
    let resolved = super::hw::find_bin(bin);
    let mut c = if admin {
        let mut p = Command::new(super::hw::find_bin("pkexec"));
        p.arg(resolved);
        p
    } else {
        Command::new(resolved)
    };
    let o = c.args(args).env("LC_ALL", "C").output().map_err(|e| format!("{bin}: {e}"))?;
    if o.status.success() {
        return Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned());
    }
    if admin && matches!(o.status.code(), Some(126 | 127)) {
        return Err("administrator permission was not granted".into());
    }
    let err = String::from_utf8_lossy(&o.stderr).trim().to_owned();
    Err(if err.is_empty() { format!("{bin} failed") } else { err })
}

pub fn remove_packages(source: Source, ids: &[String]) -> Result<(), String> {
    validate_ids(ids)?;
    if !source.removable() {
        return Err("NixOS system packages must be removed in your NixOS configuration".into());
    }
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    match source {
        Source::Apt => {
            let mut args = vec!["remove", "-y", "--"];
            args.extend(refs);
            run_action("apt-get", &args, true).map(drop)
        }
        Source::Dnf => {
            let mut args = vec!["remove", "-y", "--"];
            args.extend(refs);
            run_action("dnf", &args, true).map(drop)
        }
        Source::Pacman => {
            let mut args = vec!["-Rs", "--noconfirm", "--"];
            args.extend(refs);
            run_action("pacman", &args, true).map(drop)
        }
        Source::Flatpak => {
            let mut args = vec!["uninstall", "-y", "--"];
            args.extend(refs);
            run_action("flatpak", &args, false).map(drop)
        }
        Source::Snap => {
            let mut args = vec!["remove", "--"];
            args.extend(refs);
            run_action("snap", &args, true).map(drop)
        }
        Source::NixProfile => {
            if has_tool("nix") {
                let mut args = vec![
                    "--extra-experimental-features",
                    "nix-command flakes",
                    "profile",
                    "remove",
                ];
                args.extend(refs);
                run_action("nix", &args, false).map(drop)
            } else {
                let mut args = vec!["-e"];
                args.extend(refs);
                run_action("nix-env", &args, false).map(drop)
            }
        }
        Source::NixSystem => unreachable!(),
    }
}

pub fn autoremove(source: Source) -> Result<(), String> {
    match source {
        Source::Apt => run_action("apt-get", &["autoremove", "-y"], true).map(drop),
        Source::Dnf => run_action("dnf", &["autoremove", "-y"], true).map(drop),
        Source::Pacman => {
            let orphans: Vec<String> = run_cmd("pacman", &["-Qdtq"])
                .unwrap_or_default()
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            if orphans.is_empty() {
                return Ok(());
            }
            validate_ids(&orphans)?;
            let mut args = vec!["-Rns", "--noconfirm", "--"];
            args.extend(orphans.iter().map(String::as_str));
            run_action("pacman", &args, true).map(drop)
        }
        Source::Flatpak => run_action("flatpak", &["uninstall", "--unused", "-y"], false).map(drop),
        _ => Err("autoremove is not available for this package source".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_package_names_and_blocks_vital() {
        assert!(valid_pkg_name("gimp"));
        assert!(valid_pkg_name("com.rustdesk.RustDesk"));
        assert!(valid_pkg_name("g++"));
        assert!(!valid_pkg_name(""));
        assert!(!valid_pkg_name("-rf"));
        assert!(!valid_pkg_name("gimp; rm -rf /"));
        assert!(!valid_pkg_name("a b"));
        assert!(is_protected("systemd"));
        assert!(is_protected("apt"));
        assert!(is_protected("linux-image-6.8.0-generic"));
        assert!(is_protected("plainsight"));
        assert!(!is_protected("gimp"));
        assert!(plan_remove(Source::Apt, &["systemd".into()]).is_err());
        assert!(plan_remove(Source::Apt, &["--purge".into()]).is_err());
    }

    #[test]
    fn parses_dpkg_and_apt_simulate() {
        let sim = "Reading package lists...\nRemv old-lib [1.0]\nRemv gimp [2.10]\n";
        assert_eq!(parse_apt_remv(sim), ["old-lib", "gimp"]);
        let raw = "\
systemd\t10000\tno\timportant\tsystem manager
bash\t2000\tyes\trequired\tshell
gimp\t51200\tno\toptional\tGNU Image Manipulation Program
old-lib\t1024\tno\toptional\tUnused library
";
        let manual: HashSet<String> =
            ["systemd", "bash", "gimp"].into_iter().map(Into::into).collect();
        let orphans: HashSet<String> = ["old-lib"].into_iter().map(Into::into).collect();
        let sig = Signals {
            now: 1_800_000_000,
            running: HashSet::new(),
            history: HashMap::from([("gimp".into(), 1_799_999_000)]),
            root_atime: true,
            home: None,
        };
        let pkgs = parse_dpkg_packages(raw, &manual, &orphans, &HashMap::new(), &sig);
        assert_eq!(pkgs.len(), 2);
        assert_eq!(
            (pkgs[0].id.as_str(), pkgs[0].size, pkgs[0].use_kind),
            ("gimp", 51200 * 1024, UseKind::History)
        );
        assert_eq!((pkgs[1].id.as_str(), pkgs[1].orphan), ("old-lib", true));
    }

    #[test]
    fn parses_pacman_and_flatpak_formats() {
        let qi = "\
Name            : vlc
Installed Size  : 64.50 MiB
Description     : Multi-platform MPEG, VCD/DVD, and DivX player
Install Date    : Mon Mar 16 14:22:10 2026

Name            : ripgrep
Installed Size  : 4.50 MiB
Description     : A search tool
";
        let parsed = parse_pacman_qi(qi);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "vlc");
        assert!(parsed[0].2 > 60 << 20 && parsed[0].3 > 1_700_000_000);

        let fp = "Application ID               Name            Installed size       Origin\n\
com.rustdesk.RustDesk        RustDesk        91,1\u{a0}MB        flathub\n\
org.gimp.GIMP\tGIMP\t250.5 MB\tflathub\n";
        let apps = parse_flatpak_lines(fp);
        assert_eq!(apps.len(), 2);
        assert_eq!(
            (apps[0].0.as_str(), apps[0].1.as_str(), apps[0].3.as_str()),
            ("com.rustdesk.RustDesk", "RustDesk", "flathub")
        );
        assert!(apps[0].2 > 90 << 20);
        assert_eq!(apps[1].0, "org.gimp.GIMP");
    }
}
