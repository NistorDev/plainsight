//! Linux: component state and places to clean.
use super::*;
use crate::{
    cleanup::{Cleaned, How, Place, Size},
    health,
    recycle::Gone,
};
use std::fs::Metadata;

fn line(p: impl AsRef<Path>) -> Option<String> {
    read(p).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
}

fn list(p: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> =
        fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect();
    v.sort();
    v
}

fn name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Physical disks; the details come from `smartctl`, if it is installed and we are allowed.
pub fn drives() -> Vec<Drive> {
    list("/sys/block")
        .into_iter()
        .filter(|p| p.join("device").exists() && !name(p).starts_with("sr"))
        .map(|p| {
            let dev = name(&p);
            let spins = line(p.join("queue/rotational")).as_deref() == Some("1");
            let usb = fs::canonicalize(&p).is_ok_and(|p| p.to_string_lossy().contains("/usb"));
            let kind = match (dev.starts_with("nvme"), usb, spins) {
                (true, ..) => "SSD NVMe",
                (_, true, _) => "USB",
                (_, _, true) => "HDD",
                _ => "SSD",
            };
            let size = line(p.join("size")).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let mut d = Drive {
                model: line(p.join("device/model")).unwrap_or_default(),
                name: dev.clone(),
                kind: kind.into(),
                size: size * 512,
                hidden: true,
                ..Default::default()
            };
            let hw = [p.join("device/hwmon"), p.join("device")];
            d.temp = hw
                .iter()
                .flat_map(list)
                .filter(|h| name(h).starts_with("hwmon"))
                .find_map(|h| line(h.join("temp1_input"))?.parse::<f32>().ok())
                .map(|t| t / 1000.0);
            let out = Command::new(find_bin("smartctl"))
                .args(["-a", "-j", &format!("/dev/{dev}")])
                .output();
            if let Ok(o) = out
                && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&o.stdout)
            {
                smartctl(&mut d, &v);
            }
            d
        })
        .collect()
}

fn smartctl(d: &mut Drive, v: &serde_json::Value) {
    let Some(ok) = v["smart_status"]["passed"].as_bool() else { return };
    d.hidden = false;
    d.failing = Some(!ok);
    d.hours = v["power_on_time"]["hours"].as_u64();
    d.temp = v["temperature"]["current"].as_f64().map(|t| t as f32).or(d.temp);
    let n = &v["nvme_smart_health_information_log"];
    if n.is_object() {
        d.wear = n["percentage_used"].as_u64().map(|p| p.min(255) as u8);
        d.written = n["data_units_written"].as_u64().map(|u| u.saturating_mul(512_000));
        d.media_errors = n["media_errors"].as_u64();
        d.unsafe_stops = n["unsafe_shutdowns"].as_u64();
        let part = |k: &str| n[k].as_u64().map(|p| p.min(255) as u8);
        d.spare = part("available_spare").zip(part("available_spare_threshold"));
    }
    for a in v["ata_smart_attributes"]["table"].as_array().into_iter().flatten() {
        let raw = a["raw"]["value"].as_u64();
        match a["id"].as_u64() {
            Some(5) => d.reallocated = raw,
            Some(197) => d.pending = raw,
            Some(177 | 202 | 231 | 233) if d.kind == "SSD" && d.wear.is_none() => {
                d.wear = a["value"].as_u64().map(|x| 100u64.saturating_sub(x) as u8);
            }
            _ => {}
        }
    }
}

/// Only root sees the memory modules; anyone sees the board and the BIOS.
pub fn board() -> Board {
    let mut b =
        fs::read("/sys/firmware/dmi/tables/DMI").map(|t| health::smbios(&t)).unwrap_or_default();
    let id = |k: &str| line(format!("/sys/class/dmi/id/{k}")).unwrap_or_default();
    if b.system.is_empty() {
        b.system = format!("{} {}", id("sys_vendor"), id("product_name")).trim().into();
        b.board = format!("{} {}", id("board_vendor"), id("board_name")).trim().into();
        b.bios = format!("{} of {}", id("bios_version"), id("bios_date"));
        if id("bios_version").is_empty() {
            b.bios.clear();
        }
    }
    b
}

pub fn pin(core: usize) {
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        if core < libc::CPU_SETSIZE as usize {
            libc::CPU_SET(core, &mut set);
            libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &set);
        }
    }
}

/// Memory errors counted by the controller (EDAC, for memory with ECC).
pub fn hw_events() -> Vec<HwEvent> {
    let mut out = Vec::new();
    for mc in list("/sys/devices/system/edac/mc") {
        for (file, what) in [
            ("ce_count", "Corrected memory errors (ECC)"),
            ("ue_count", "UNcorrected memory errors (ECC)"),
        ] {
            let n = line(mc.join(file)).and_then(|t| t.parse::<u32>().ok()).unwrap_or(0);
            if n > 0 {
                let t = chrono::Utc::now().timestamp();
                out.push(HwEvent { t, what: format!("{what}, {}", name(&mc)), count: n });
            }
        }
    }
    out
}

/// The battery voltage, if the board measures it; otherwise the state given by the clock.
pub fn clock_battery() -> ClockBattery {
    for h in list("/sys/class/hwmon") {
        for l in list(&h).iter().filter(|p| name(p).ends_with("_label")) {
            let label = line(l).unwrap_or_default().to_lowercase();
            let file = h.join(name(l).replace("_label", "_input"));
            if label.contains("bat")
                && name(l).starts_with("in")
                && let Some(mv) = line(file).and_then(|t| t.parse::<f32>().ok())
            {
                return ClockBattery {
                    ok: Some(mv >= 2700.0),
                    text: format!(
                        "{:.2} V (a new one has 3 V; below 2.7 V it must be replaced)",
                        mv / 1000.0
                    ),
                };
            }
        }
    }
    let rtc = read("/proc/driver/rtc").unwrap_or_default();
    let state = rtc.lines().find_map(|l| l.strip_prefix("batt_status")?.split(':').nth(1));
    match state.map(str::trim) {
        Some(s) => {
            ClockBattery { ok: Some(s == "okay"), text: format!("The motherboard clock says: {s}") }
        }
        None => ClockBattery { ok: None, text: "The board says nothing about the battery.".into() },
    }
}

/// All named temperatures, fans and voltages.
pub fn sensors() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for h in list("/sys/class/hwmon") {
        let chip = line(h.join("name")).unwrap_or_default();
        for f in list(&h) {
            let n = name(&f);
            let Some(base) = n.strip_suffix("_input") else { continue };
            let Some(v) = line(&f).and_then(|t| t.parse::<f32>().ok()) else { continue };
            let label = line(h.join(format!("{base}_label")));
            let text = if base.starts_with("temp") {
                format!("{:.0} degrees", v / 1000.0)
            } else if base.starts_with("fan") {
                format!("{v:.0} rpm")
            } else if base.starts_with("in") && label.is_some() {
                format!("{:.2} V", v / 1000.0)
            } else {
                continue;
            };
            out.push((format!("{chip} {}", label.unwrap_or(base.into())), text));
        }
    }
    out
}

/// On Linux the kernel gives the temperatures; there is nothing to install.
pub fn heat_state() -> Access {
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };
    static CACHE: Mutex<Option<(Instant, Access)>> = Mutex::new(None);
    if let Ok(g) = CACHE.lock()
        && let Some((at, ref a)) = *g
        && at.elapsed() < Duration::from_secs(5)
    {
        return a.clone();
    }
    let state = if sensors().iter().any(|s| s.1.ends_with("degrees")) {
        Access::Fine
    } else {
        Access::Impossible
    };
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((Instant::now(), state.clone()));
    }
    state
}

pub fn temps_install() -> Result<(), String> {
    Err("not needed on Linux".into())
}

pub fn temps_remove() -> Result<(), String> {
    temps_install()
}

pub fn full_memory_test() -> Result<(), String> {
    Err("On Linux the full test is memtest86+, started from the boot menu.".into())
}

// --- disk space -------------------------------------------------------------------------

/// Resolves system tools even when `pkexec` strips `/run/current-system/sw/bin` on NixOS.
fn find_bin(name: &str) -> PathBuf {
    for dir in ["/run/current-system/sw/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin"] {
        let p = Path::new(dir).join(name);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(name)
}

fn trash_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|h| h.join(".local/share")))
        .map(|d| d.join("Trash"))
}

fn all_trash_dirs() -> Vec<(PathBuf, PathBuf)> {
    let uid = unsafe { libc::getuid() };
    let mut dirs = Vec::new();
    if let Some(t) = trash_dir() {
        dirs.push((t, PathBuf::from("/")));
    }
    for d in disks() {
        let top = PathBuf::from(d.name);
        dirs.push((top.join(format!(".Trash-{uid}")), top.clone()));
        dirs.push((top.join(".Trash").join(uid.to_string()), top));
    }
    dirs
}

/// Downloaded packages: (the folder, the command that deletes them).
const CACHES: [(&str, &[&str]); 4] = [
    ("/var/cache/apt/archives", &["apt-get", "clean"]),
    ("/var/cache/dnf", &["dnf", "clean", "packages"]),
    ("/var/cache/libdnf5", &["dnf", "clean", "packages"]),
    ("/var/cache/pacman/pkg", &["pacman", "-Scc", "--noconfirm"]),
];

pub fn places() -> Vec<Place> {
    let mut out = vec![
        Place {
            how: How::Trash,
            on: false,
            ..Place::old(
                "bin",
                "Trash",
                "What you empty from here can no longer be recovered.",
                vec![],
            )
        },
        Place::old(
            "temp",
            "Your temporary files",
            "/tmp and /var/tmp, only what is yours, older than a day and not open.",
            vec!["/tmp".into(), "/var/tmp".into()],
        ),
    ];
    if let Some(home) = home().filter(|h| h.is_absolute()) {
        out.push(Place::old(
            "thumbnails",
            "Picture thumbnails",
            "They are rebuilt when you open the folder.",
            vec![home.join(".cache/thumbnails")],
        ));
    }
    let caches: Vec<PathBuf> =
        CACHES.iter().map(|c| PathBuf::from(c.0)).filter(|p| p.is_dir()).collect();
    if !caches.is_empty() {
        out.push(Place {
            admin: true,
            how: How::Special,
            ..Place::old(
                "packages",
                "Downloaded packages",
                "Copies of programs already installed.",
                caches,
            )
        });
    }
    if Path::new("/nix/store").is_dir() {
        out.push(Place {
            on: false,
            how: How::Special,
            ..Place::old(
                "nix",
                "Unused Nix packages",
                "nix-collect-garbage, without deleting old generations.",
                vec![],
            )
        });
    }
    out
}

/// On Linux an open folder can be renamed, so we ask directly what programs hold.
pub fn busy_paths(dir: &Path) -> Vec<PathBuf> {
    open_items(&pids())
        .0
        .into_iter()
        .map(|i| i.path.into())
        .filter(|p: &PathBuf| p.starts_with(dir))
        .collect()
}

pub fn in_use(_: &Path) -> bool {
    false
}

pub fn trash_size() -> Size {
    let paths: Vec<PathBuf> = all_trash_dirs().into_iter().map(|(d, _)| d.join("files")).collect();
    crate::cleanup::total(&paths)
}

pub fn empty_trash() -> Result<(), String> {
    for (dir, _) in all_trash_dirs() {
        for part in ["files", "info"] {
            for p in list(dir.join(part)) {
                let is_dir = fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir());
                let r = if is_dir { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
                r.map_err(|e| format!("{}: {e}", p.display()))?;
            }
        }
    }
    Ok(())
}

pub fn trash(files: &[PathBuf]) -> Result<(), String> {
    let o = Command::new("gio").arg("trash").arg("--").args(files).output();
    let o = o.map_err(|_| "the gio command is missing (the glib package)".to_owned())?;
    if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().into()) }
}

/// "%20" -> " "
fn percent(s: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten();
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(c) => (i, _) = (i + 3, out.push(c)),
            None => (i, _) = (i + 1, out.push(b[i])),
        }
    }
    std::ffi::OsString::from_vec(out).into()
}

/// What the user has in the home trash and in those on other disks.
pub fn trash_items() -> Vec<Gone> {
    use chrono::TimeZone;
    let mut out = Vec::new();
    for (dir, top) in all_trash_dirs() {
        for info in list(dir.join("info")) {
            let file = name(&info);
            let Some(id) = file.strip_suffix(".trashinfo") else { continue };
            let data = dir.join("files").join(id);
            let Ok(m) = fs::symlink_metadata(&data) else { continue };
            let text = read(&info).unwrap_or_default();
            let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k));
            let Some(from) = get("Path=") else { continue };
            let decoded = percent(from);
            if decoded.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
                continue;
            }
            let t = get("DeletionDate=")
                .and_then(|d| chrono::NaiveDateTime::parse_from_str(d, "%Y-%m-%dT%H:%M:%S").ok())
                .and_then(|d| chrono::Local.from_local_datetime(&d).earliest())
                .map_or(0, |d| d.timestamp());
            let size = if m.is_dir() {
                crate::cleanup::total(std::slice::from_ref(&data)).bytes
            } else {
                m.len()
            };
            // A relative path is counted from the root of the disk.
            out.push(Gone { from: top.join(decoded), data, info, size, t, dir: m.is_dir() });
        }
    }
    out
}

pub fn open_recovery_tool() {}

fn free(p: &Path) -> u64 {
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap_or_default();
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0 { s.f_bavail * s.f_frsize } else { 0 }
}

pub fn clean_special(p: &Place) -> Result<Cleaned, String> {
    let run = |c: &[&str]| {
        let o = Command::new(find_bin(c[0]))
            .args(&c[1..])
            .output()
            .map_err(|e| format!("{}: {e}", c[0]))?;
        if o.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).trim().to_owned())
        }
    };
    let at = if p.id == "nix" { Path::new("/nix/store") } else { Path::new("/var/cache") };
    let was = free(at);
    match p.id {
        "nix" => run(&["nix-collect-garbage"])?,
        "packages" => {
            for c in CACHES.iter().filter(|c| Path::new(c.0).is_dir()) {
                run(c.1)?;
            }
        }
        _ => return Err("unknown reason".into()),
    }
    Ok(Cleaned { freed: free(at).saturating_sub(was), ..Default::default() })
}

pub fn old_windows() -> Vec<PathBuf> {
    vec![]
}

pub fn open_system_cleaner() {}

pub fn run_as_admin(args: &[String]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let s = Command::new("pkexec").arg(exe).args(args).status();
    match s.map_err(|_| "pkexec is missing; start the program with sudo".to_owned())?.code() {
        Some(0) => Ok(()),
        Some(126 | 127) => Err("you did not grant administrator rights".into()),
        _ => Err("the program with administrator rights has stopped".into()),
    }
}

/// False if the disk is mounted with `noatime`.
pub fn access_times() -> bool {
    let Some(home) = home().filter(|h| h.is_absolute()) else { return true };
    let t = read("/proc/mounts").unwrap_or_default();
    let best = t
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            Some((f.get(1)?.replace(r"\040", " "), *f.get(3)?))
        })
        .filter(|m| home.starts_with(&m.0))
        .max_by_key(|m| m.0.len());
    best.is_none_or(|m| !m.1.split(',').any(|o| o == "noatime"))
}

/// On Linux we use only the file dates.
pub fn recent_files() -> HashMap<String, i64> {
    HashMap::new()
}

pub fn search_roots() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = home().into_iter().collect();
    for d in disks() {
        if ["/mnt/", "/media/", "/run/media/", "/data", "/srv"]
            .iter()
            .any(|p| d.name.starts_with(p))
        {
            v.push(d.name.into());
        }
    }
    v
}

pub fn skip_folder(path: &Path, _: &Metadata) -> bool {
    let n = name(path);
    let top = ["proc", "sys", "dev", "nix", "usr", "var", "boot", "snap", "run", "etc"];
    (n.starts_with('.') && n != ".")
        || n == "node_modules"
        || (path.parent() == Some(Path::new("/")) && top.contains(&n.as_str()))
}

/// Only the user's files: the others have no business with a "delete".
pub fn ordinary(m: &Metadata) -> bool {
    m.uid() == unsafe { libc::getuid() }
}

/// How much each file takes on disk; does not cross into other mounted disks.
pub struct DiskMeter {
    dev: u64,
    seen: std::sync::Mutex<HashSet<u64>>,
}

impl DiskMeter {
    pub fn new(root: &Path) -> Self {
        Self { dev: fs::metadata(root).map_or(0, |m| m.dev()), seen: Default::default() }
    }

    pub fn enter(&self, m: &Metadata) -> bool {
        m.dev() == self.dev
    }

    pub fn size(&self, _: &fs::DirEntry, m: &Metadata) -> u64 {
        // A file with several names is counted once.
        if m.nlink() > 1 && !self.seen.lock().unwrap().insert(m.ino()) {
            return 0;
        }
        m.blocks() * 512
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_trash() {
        assert_eq!(percent("/home/a/Fi%C8%99a%20mea.txt"), Path::new("/home/a/Fi\u{219}a mea.txt"));
        assert_eq!(percent("100%"), Path::new("100%"));
        assert_eq!(percent("a%zz"), Path::new("a%zz"));
    }

    #[test]
    fn smartctl_answer() {
        let v = serde_json::json!({
            "smart_status": {"passed": true}, "power_on_time": {"hours": 77},
            "temperature": {"current": 40},
            "nvme_smart_health_information_log": {"percentage_used": 3, "media_errors": 0,
                "available_spare": 100, "available_spare_threshold": 10}
        });
        let mut d = Drive { hidden: true, ..Default::default() };
        smartctl(&mut d, &v);
        assert_eq!((d.wear, d.hours, d.temp, d.hidden), (Some(3), Some(77), Some(40.0), false));
        assert_eq!(health::verdict(&d).0, Some(true));
    }
}
