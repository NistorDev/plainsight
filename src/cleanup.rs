//! Disk space: what can be cleaned and which large files nobody uses anymore.
use crate::{health::Progress, sys};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, DirEntry, Metadata, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// Only what has not changed for a day and is not open.
    Old,
    Trash,
    /// A system action; `sys::clean_special` knows it.
    Special,
}

#[derive(Clone, Debug)]
pub struct Place {
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub paths: Vec<PathBuf>,
    pub admin: bool,
    /// Ticked from the start.
    pub on: bool,
    pub how: How,
}

impl Place {
    pub fn old(id: &'static str, name: &'static str, about: &'static str, p: Vec<PathBuf>) -> Self {
        Self { id, name, about, paths: p, admin: false, on: true, how: How::Old }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub bytes: u64,
    pub files: u64,
    /// Items we cannot read.
    pub denied: u64,
}

impl Size {
    fn add(&mut self, o: Size) {
        self.bytes += o.bytes;
        self.files += o.files;
        self.denied += o.denied;
    }
}

const DAY: Duration = Duration::from_secs(86400);

/// The size of an item and the date of its newest change; `None` = not to be touched.
fn look(path: &Path, m: &Metadata) -> Option<(Size, SystemTime)> {
    let when = |m: &Metadata| {
        let a = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        a.max(m.created().unwrap_or(a))
    };
    let mut newest = when(m);
    if !m.is_dir() {
        // An old socket can belong to a running program.
        let size = Size { bytes: m.len(), files: 1, denied: 0 };
        return (m.is_file() || m.is_symlink()).then_some((size, newest));
    }
    let mut size = Size::default();
    let mut dirs = vec![path.to_owned()];
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(d).ok()? {
            let e = e.ok()?;
            // Does not follow links or junctions.
            let m = e.metadata().ok()?;
            newest = newest.max(when(&m));
            if m.is_dir() {
                dirs.push(e.path());
            } else if m.is_file() || m.is_symlink() {
                (size.bytes, size.files) = (size.bytes + m.len(), size.files + 1);
            } else {
                return None;
            }
        }
    }
    Some((size, newest))
}

/// The items in a temporary folder that can go, and how many cannot be read.
fn old(dir: &Path, age: Duration) -> (Vec<(PathBuf, Size)>, u64) {
    let list = match fs::read_dir(dir) {
        Ok(l) => l,
        Err(e) => return (vec![], (e.kind() == std::io::ErrorKind::PermissionDenied) as u64),
    };
    let limit = SystemTime::now().checked_sub(age).unwrap_or(SystemTime::UNIX_EPOCH);
    let busy = sys::busy_paths(dir);
    let mut denied = 0;
    let mut out = Vec::new();
    for e in list.flatten() {
        let path = e.path();
        let Ok(m) = e.metadata() else {
            denied += 1;
            continue;
        };
        if !sys::ordinary(&m) {
            continue;
        }
        match look(&path, &m) {
            Some((s, t)) if t < limit && !busy.iter().any(|b| b.starts_with(&path)) => {
                out.push((path, s));
            }
            Some(_) => {}
            None => denied += 1,
        }
    }
    (out, denied)
}

pub fn measure(p: &Place) -> Size {
    match p.how {
        How::Trash => sys::trash_size(),
        How::Special => total(&p.paths),
        How::Old => {
            let mut s = Size::default();
            for d in &p.paths {
                let (list, denied) = old(d, DAY);
                s.denied += denied;
                list.iter().for_each(|e| s.add(e.1));
            }
            s
        }
    }
}

/// Everything in the folders; what cannot be read is counted separately.
pub fn total(paths: &[PathBuf]) -> Size {
    let mut s = Size::default();
    let mut dirs: Vec<PathBuf> = paths.to_vec();
    while let Some(d) = dirs.pop() {
        match fs::read_dir(&d) {
            Ok(list) => {
                for e in list.flatten() {
                    match e.metadata() {
                        Ok(m) if m.is_dir() => dirs.push(e.path()),
                        Ok(m) => s.add(Size { bytes: m.len(), files: 1, denied: 0 }),
                        Err(_) => s.denied += 1,
                    }
                }
            }
            Err(e) => s.denied += (e.kind() == std::io::ErrorKind::PermissionDenied) as u64,
        }
    }
    s
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Cleaned {
    pub freed: u64,
    pub files: u64,
    pub left: u64,
    pub errors: Vec<String>,
    /// Moved to the bin, so still on the disk.
    #[serde(default)]
    pub kept: u64,
    #[serde(default)]
    pub kept_files: u64,
}

impl Cleaned {
    pub fn add(&mut self, o: Cleaned) {
        self.freed += o.freed;
        self.files += o.files;
        self.left += o.left;
        self.errors.extend(o.errors);
        self.kept += o.kept;
        self.kept_files += o.kept_files;
    }
}

const GONE: &str = ".plainsight-del";

/// Deletes a folder only if nobody has anything open in it.
fn remove(path: &Path) -> std::io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        // A junction is a kind of folder too: it is deleted itself, not what is behind it.
        return fs::remove_file(path).or_else(|e| fs::remove_dir(path).map_err(|_| e));
    }
    // Windows refuses the rename while a file inside is open: this way no
    // half-deleted folder is left under a running program.
    if holds_running_code(path)? {
        return Err(std::io::ErrorKind::ResourceBusy.into());
    }
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!("{GONE}.{}", std::process::id()));
    let aside = path.with_file_name(name);
    fs::rename(path, &aside)?;
    fs::remove_dir_all(aside)
}

fn holds_running_code(dir: &Path) -> std::io::Result<bool> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let t = e.file_type()?;
        if (t.is_dir() && holds_running_code(&e.path())?) || (t.is_file() && sys::in_use(&e.path()))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn clean_old(dir: &Path, age: Duration, out: &mut Cleaned) {
    let (list, denied) = old(dir, age);
    out.left += denied;
    for (path, s) in list {
        match remove(&path) {
            Ok(()) => (out.freed, out.files) = (out.freed + s.bytes, out.files + s.files),
            Err(_) => out.left += 1,
        }
    }
}

/// Like `clean`, but what can go to the bin does, from where it can be put back.
pub fn keep(p: &Place) -> Cleaned {
    if p.how == How::Old && !p.admin { keep_all(p, DAY) } else { clean(p) }
}

/// A zero `age` takes everything; used in tests.
pub(crate) fn keep_all(p: &Place, age: Duration) -> Cleaned {
    let mut out = Cleaned::default();
    for d in &p.paths {
        let (list, denied) = old(d, age);
        out.left += denied;
        let (go, stay): (Vec<_>, Vec<_>) = list.into_iter().partition(|e| idle(&e.0));
        out.left += stay.len() as u64;
        if go.is_empty() {
            continue;
        }
        let files: Vec<PathBuf> = go.iter().map(|e| e.0.clone()).collect();
        if let Err(e) = sys::trash(&files) {
            out.errors.push(format!("{}: {e}", p.name));
        }
        for (path, s) in go {
            if fs::symlink_metadata(&path).is_ok() {
                out.left += 1;
            } else {
                (out.kept, out.kept_files) = (out.kept + s.bytes, out.kept_files + s.files);
            }
        }
    }
    out
}

/// Nobody has anything open in it: only then does Windows allow the rename.
fn idle(path: &Path) -> bool {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return !sys::in_use(path);
    }
    if !holds_running_code(path).is_ok_and(|b| !b) {
        return false;
    }
    #[cfg(not(windows))]
    {
        true
    }
    #[cfg(windows)]
    {
        let mut name = path.file_name().unwrap_or_default().to_owned();
        name.push(".plainsight-probe");
        let aside = path.with_file_name(name);
        if fs::rename(path, &aside).is_err() {
            return false;
        }
        // An antivirus can hold it for a moment; the old name must be put back without fail.
        (0..50).any(|_| {
            let back = fs::rename(&aside, path).is_ok();
            if !back {
                std::thread::sleep(Duration::from_millis(100));
            }
            back
        })
    }
}

pub fn clean(p: &Place) -> Cleaned {
    let mut out = Cleaned::default();
    match p.how {
        How::Old => p.paths.iter().for_each(|d| clean_old(d, DAY, &mut out)),
        How::Trash => {
            let was = sys::trash_size();
            match sys::empty_trash() {
                Ok(()) => (out.freed, out.files) = (was.bytes, was.files),
                Err(e) => out.errors.push(format!("{}: {e}", p.name)),
            }
        }
        How::Special => match sys::clean_special(p) {
            Ok(c) => out = c,
            Err(e) => out.errors.push(format!("{}: {e}", p.name)),
        },
    }
    out
}

/// Empties a folder completely, however new the files are; what is open stays.
pub fn wipe(dir: &Path) -> Cleaned {
    let mut out = Cleaned::default();
    clean_old(dir, Duration::ZERO, &mut out);
    out
}

// --- the part that needs an administrator -----------------------------------------------

pub const ADMIN: &str = "--admin";
pub const TEMPS_ON: &str = "temps-on";
pub const TEMPS_OFF: &str = "temps-off";
pub const TRAFFIC_ON: &str = "traffic-on";
pub const TRAFFIC_OFF: &str = "traffic-off";

#[derive(Serialize, Deserialize)]
pub enum Answer {
    Sizes(Vec<(String, Size)>),
    Cleaned(Cleaned),
    Drives(Vec<crate::model::Drive>),
    Done(Result<(), String>),
}

/// Only accepts an expected temporary answer file (`admin.<digits>[.<digits>].tmp`)
/// inside a real, non-symlink directory, refusing to follow or overwrite existing files.
fn valid_admin_out(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    let Some(mid) = name.strip_prefix("admin.").and_then(|s| s.strip_suffix(".tmp")) else {
        return false;
    };
    if mid.is_empty()
        || !mid.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let Some(parent) = path.parent() else { return false };
    let Ok(pm) = fs::symlink_metadata(parent) else { return false };
    if !pm.is_dir() || pm.file_type().is_symlink() {
        return false;
    }
    fs::symlink_metadata(path).is_err()
}

fn write_admin_answer(path: &Path, text: &str) -> std::io::Result<()> {
    if !valid_admin_out(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing unsafe admin output path",
        ));
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW).mode(0o644);
    }
    let mut f = opts.open(path)?;
    f.write_all(text.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Override restrictive root umask (e.g. 0077) so the non-root GUI can read the answer.
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
    }
    Ok(())
}

/// Runs in the process started as administrator: does one single thing and exits.
pub fn admin(args: &[String]) {
    let [out, what, ids @ ..] = args else { return };
    let out = Path::new(out);
    if !valid_admin_out(out) {
        return;
    }
    let mine = || sys::places().into_iter().filter(|p| p.admin);
    let answer = match what.as_str() {
        "measure" => Answer::Sizes(mine().map(|p| (p.id.into(), measure(&p))).collect()),
        "clean" => {
            let mut c = Cleaned::default();
            // Only places the program knows; a path received from outside is not deleted.
            mine().filter(|p| ids.iter().any(|i| i == p.id)).for_each(|p| c.add(clean(&p)));
            Answer::Cleaned(c)
        }
        "disks" => Answer::Drives(sys::drives()),
        TEMPS_ON => Answer::Done(sys::temps_install()),
        TEMPS_OFF => Answer::Done(sys::temps_remove()),
        TRAFFIC_ON => Answer::Done(sys::traffic_install()),
        TRAFFIC_OFF => Answer::Done(sys::traffic_remove()),
        _ => return,
    };
    if let Ok(t) = serde_json::to_string(&answer) {
        let _ = write_admin_answer(out, &t);
    }
}

/// Asks for permission (the system dialog) and waits for the answer.
pub fn ask_admin(dir: &Path, what: &str, ids: &[String]) -> Result<Answer, String> {
    let _ = fs::create_dir_all(dir);
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let file = dir.join(format!("admin.{}.{nonce}.tmp", std::process::id()));
    let _ = fs::remove_file(&file);
    let mut args = vec![ADMIN.to_owned(), file.display().to_string(), what.to_owned()];
    args.extend_from_slice(ids);
    if sys::elevated() {
        admin(&args[1..]);
    } else {
        sys::run_as_admin(&args)?;
    }
    let t = fs::read_to_string(&file).map_err(|_| "no answer received".to_owned())?;
    let _ = fs::remove_file(&file);
    serde_json::from_str(&t).map_err(|e| e.to_string())
}

// --- unused files -----------------------------------------------------------------------

/// Walks the folders on several threads. `keep` decides which folders are entered.
pub fn walk(
    roots: Vec<PathBuf>,
    p: &Progress,
    keep: impl Fn(&DirEntry, &Metadata) -> bool + Sync,
    each: impl Fn(&DirEntry, &Metadata) + Sync,
) {
    let busy = AtomicUsize::new(roots.len());
    let todo = Mutex::new(roots);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                while busy.load(Relaxed) > 0 && !p.stop.load(Relaxed) {
                    let next = todo.lock().unwrap().pop();
                    let Some(d) = next else {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    };
                    let mut more = Vec::new();
                    for e in fs::read_dir(d).into_iter().flatten().flatten() {
                        let Ok(m) = e.metadata() else { continue };
                        if m.is_dir() {
                            if keep(&e, &m) {
                                more.push(e.path());
                            }
                        } else if m.is_file() {
                            p.done.fetch_add(1, Relaxed);
                            each(&e, &m);
                        }
                    }
                    busy.fetch_add(more.len(), Relaxed);
                    todo.lock().unwrap().extend(more);
                    busy.fetch_sub(1, Relaxed);
                }
            });
        }
    });
}

#[derive(Clone, Debug)]
pub struct Big {
    pub path: PathBuf,
    pub size: u64,
    /// The last sign of use, in Unix seconds.
    pub last: i64,
    /// Untouched since it appeared on the disk.
    pub never: bool,
    /// When a disk scan last read it; that read does not count.
    pub swept: Option<i64>,
}

/// (last use, never opened) from the file's three dates.
fn used(read: i64, changed: i64, born: i64) -> (i64, bool) {
    const HOUR: i64 = 3600;
    (read.max(changed).max(born), read <= born + HOUR && changed <= born + HOUR)
}

/// The hours in which something read the whole disk in turn: antivirus, backup, indexing.
/// A person does not open dozens of large old files from unrelated folders within an hour.
fn sweeps(reads: &[(i64, PathBuf)]) -> HashSet<i64> {
    let mut hours: HashMap<i64, (usize, HashSet<&Path>)> = HashMap::new();
    for (hour, dir) in reads {
        let e = hours.entry(*hour).or_default();
        e.0 += 1;
        e.1.insert(dir);
    }
    hours.into_iter().filter(|(_, (n, dirs))| *n >= 15 && dirs.len() >= 8).map(|h| h.0).collect()
}

/// The files of at least `min` bytes, the largest first.
pub fn big_files(roots: Vec<PathBuf>, min: u64, p: &Progress) -> Vec<Big> {
    struct Raw {
        path: PathBuf,
        size: u64,
        read: i64,
        changed: i64,
        born: i64,
    }
    let out = Mutex::new(Vec::new());
    // To recognize scans, files smaller than the user asks for are enough too.
    let low = min.min(1 << 20);
    walk(
        roots,
        p,
        |e, m| !sys::skip_folder(&e.path(), m),
        |e, m| {
            if m.len() < low || !sys::ordinary(m) {
                return;
            }
            let secs = |t: std::io::Result<SystemTime>| {
                t.ok()
                    .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs() as i64)
            };
            let (read, changed, born) = (secs(m.accessed()), secs(m.modified()), secs(m.created()));
            out.lock().unwrap().push(Raw { path: e.path(), size: m.len(), read, changed, born });
        },
    );
    let raw = out.into_inner().unwrap();
    let late: Vec<(i64, PathBuf)> = raw
        .iter()
        .filter(|f| f.read > f.changed.max(f.born) + 86400)
        .map(|f| (f.read / 3600, f.path.parent().unwrap_or(Path::new("")).to_owned()))
        .collect();
    let sweeps = sweeps(&late);
    let opened = sys::recent_files();
    let mut v: Vec<Big> = raw
        .into_iter()
        .filter(|f| f.size >= min)
        .map(|f| {
            let swept = sweeps.contains(&(f.read / 3600)).then_some(f.read);
            let read = if swept.is_some() { 0 } else { f.read };
            // The system's list of what the user opened shows real use.
            let seen = opened.get(&f.path.to_string_lossy().to_lowercase()).copied();
            let read = read.max(seen.unwrap_or(0));
            let (last, never) = used(read, f.changed, f.born);
            let never = never && f.born > 0 && seen.is_none();
            Big { path: f.path, size: f.size, last, never, swept }
        })
        .collect();
    v.sort_by(|a, b| b.size.cmp(&a.size).then(a.path.cmp(&b.path)));
    v
}

/// Files that usually belong to a program: unused does not mean useless.
pub fn precious(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    Some(match ext.as_str() {
        "dbf" | "fpt" | "cdx" | "dbc" | "dct" | "dcx" | "mdf" | "ldf" | "ndf" | "ibd" | "fdb"
        | "gdb" | "sqlite" | "sqlite3" | "db" | "mdb" | "accdb" => "database",
        "vhd" | "vhdx" | "avhdx" | "vmdk" | "vdi" | "qcow2" | "ova" => "virtual machine",
        "bak" | "bkf" | "dump" | "backup" | "wim" | "vbk" | "tib" => "backup copy",
        "pst" | "ost" | "mbox" | "kdbx" => "mail or passwords",
        "exe" | "dll" | "sys" | "so" | "pack" | "jar" => "program",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("plainsight-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("a/b")).unwrap();
        fs::write(d.join("a/b/x.bin"), [1; 5000]).unwrap();
        fs::write(d.join("y.bin"), [1; 70]).unwrap();
        d
    }

    fn pause() {
        std::thread::sleep(Duration::from_millis(50));
    }

    #[test]
    fn new_files_stay() {
        let d = folder("new");
        let mut c = Cleaned::default();
        clean_old(&d, DAY, &mut c);
        assert!(d.join("a/b/x.bin").exists() && c.files == 0);
        assert_eq!(total(std::slice::from_ref(&d)), Size { bytes: 5070, files: 2, denied: 0 });
        pause();
        let c = wipe(&d);
        assert_eq!((c.freed, c.files, c.left), (5070, 2, 0));
        assert_eq!(fs::read_dir(&d).unwrap().count(), 0);
        fs::remove_dir(d).unwrap();
    }

    #[test]
    fn used_folder_stays_whole() {
        let d = folder("opened");
        let open = fs::File::open(d.join("a/b/x.bin")).unwrap();
        pause();
        assert_eq!(wipe(&d).files, 1);
        assert!(d.join("a/b/x.bin").exists());
        drop(open);
        // Another test may be starting a program that still carries a copy of the open file.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(wipe(&d).files, 1);
        fs::remove_dir(d).unwrap();
    }

    /// A link in the temporary folder must not lead the deletion somewhere else.
    #[test]
    fn links_are_not_followed() {
        let (d, t) = (folder("link"), folder("target"));
        for link in [d.join("a").join("lnk"), d.join("lnk")] {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&t, &link).unwrap();
            #[cfg(windows)]
            assert!(
                std::process::Command::new("cmd")
                    .args(["/c", "mklink", "/J"])
                    .args([&link, &t])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            assert!(link.join("y.bin").exists());
        }
        pause();
        wipe(&d);
        assert_eq!(fs::read_dir(&d).unwrap().count(), 0);
        assert!(t.join("a/b/x.bin").exists() && t.join("y.bin").exists());
        fs::remove_dir_all(d).unwrap();
        fs::remove_dir_all(t).unwrap();
    }

    #[test]
    fn search_finds_large_files() {
        let d = folder("large");
        let p = Progress::default();
        let v = big_files(vec![d.clone()], 1000, &p);
        assert_eq!((v.len(), v[0].size, p.done.load(Relaxed)), (1, 5000, 2));
        assert!(v[0].never);
        fs::remove_dir_all(d).unwrap();
        assert_eq!(used(100, 50, 100), (100, true));
        assert_eq!(used(9000, 50, 100), (9000, false));
        let read = |hour: i64, n: usize, dirs: usize| {
            (0..n).map(move |i| (hour, PathBuf::from(format!("d{}", i % dirs))))
        };
        let all: Vec<_> = read(1, 30, 10).chain(read(2, 30, 3)).chain(read(3, 9, 9)).collect();
        assert_eq!(sweeps(&all), HashSet::from([1]), "only the hour with many different folders");
        assert_eq!(precious(Path::new("a/COMPANY.DBF")), Some("database"));
    }

    #[test]
    fn admin_out_validation_and_gone_suffix() {
        let d = folder("admin-sec");
        assert!(valid_admin_out(&d.join("admin.1234.5678.tmp")));
        assert!(!valid_admin_out(&d.join("evil.txt")));
        assert!(!valid_admin_out(&d.join("admin.nope.tmp")));
        assert!(!valid_admin_out(&d.join("y.bin")));
        let existing = d.join("admin.99.tmp");
        fs::write(&existing, "taken").unwrap();
        assert!(!valid_admin_out(&existing));
        let gone_dir = d.join(format!("nested{GONE}"));
        fs::create_dir_all(&gone_dir).unwrap();
        fs::write(gone_dir.join("f.bin"), [2; 16]).unwrap();
        remove(&gone_dir).unwrap();
        assert!(!gone_dir.exists());
        fs::remove_dir_all(d).unwrap();
    }
}
