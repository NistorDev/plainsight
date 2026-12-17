//! Places to clean, the Recycle Bin, administrator rights on request.
use super::*;
use crate::{
    cleanup::{self, Cleaned, How, Place, Size},
    recycle::Gone,
};
use std::{
    fs::{Metadata, OpenOptions},
    os::windows::{fs::MetadataExt, process::CommandExt},
    process::Command,
    sync::Mutex,
};
use windows_sys::Win32::{
    Security::Authorization::ConvertSidToStringSidW,
    UI::{Shell::*, WindowsAndMessaging::SW_HIDE},
};

/// The Windows folder, asked directly: anyone can change the environment variable.
pub(super) fn windir() -> PathBuf {
    let mut buf = [0u16; 260];
    unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), 260) };
    PathBuf::from(from_buf(&buf))
}

pub fn system32(exe: &str) -> PathBuf {
    windir().join("System32").join(exe)
}

/// Runs a system program, hidden; returns what it wrote.
pub(super) fn hidden(exe: &str, args: &[&str]) -> Result<String, String> {
    let o = Command::new(system32(exe))
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("{exe}: {e}"))?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_owned();
    if o.status.success() {
        return Ok(text(&o.stdout));
    }
    let err = text(&o.stderr);
    Err(if err.is_empty() { text(&o.stdout) } else { err })
}

pub(super) fn powershell(script: &str) -> Result<String, String> {
    let full = format!(
        "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; \
         [Console]::OutputEncoding=[Text.Encoding]::UTF8; {script}"
    );
    let exe = r"WindowsPowerShell\v1.0\powershell.exe";
    hidden(exe, &["-NoProfile", "-NonInteractive", "-Command", &full])
}

fn roots() -> Vec<PathBuf> {
    disks().into_iter().map(|d| PathBuf::from(d.name)).collect()
}

pub fn places() -> Vec<Place> {
    let w = windir();
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_absolute());
    let (local, data) = (env("LOCALAPPDATA"), env("ProgramData"));
    let some = |v: Vec<PathBuf>| v.into_iter().filter(|p| p.is_dir()).collect::<Vec<_>>();
    let local_reports = local
        .map(|l| vec![l.join("CrashDumps"), l.join(r"Microsoft\Windows\WER")])
        .unwrap_or_default();
    let mut out = vec![
        Place {
            how: How::Trash,
            on: false,
            ..Place::old(
                "bin",
                "Recycle Bin",
                "From all disks. What you empty from here can no longer be recovered.",
                vec![],
            )
        },
        Place::old(
            "temp",
            "Your temporary files",
            "Only what has not changed for a day and is not open.",
            vec![std::env::temp_dir()],
        ),
        Place::old(
            "reports",
            "Error reports",
            "Copies made when a program crashed. Useful only to whoever repairs it.",
            some(local_reports),
        ),
        Place {
            on: false,
            ..Place::old(
                "temp-disks",
                "Temp folders on disks",
                "X:\\Temp and X:\\Tmp. Look inside first: people sometimes keep their own \
                    things there.",
                some(roots().iter().flat_map(|r| [r.join("Temp"), r.join("Tmp")]).collect()),
            )
        },
    ];
    let system = |id, name, about, p| Place { admin: true, ..Place::old(id, name, about, p) };
    let special = |id, name, about, p| Place { how: How::Special, ..system(id, name, about, p) };
    out.extend([
        system(
            "temp-windows",
            "Windows temporary files",
            "Windows\\Temp, only what is older \
            than a day and not open.",
            vec![w.join("Temp")],
        ),
        special(
            "updates",
            "Downloaded updates",
            "Files left after updates were installed. \
            Windows downloads them again if it needs them.",
            vec![w.join(r"SoftwareDistribution\Download")],
        ),
        special(
            "delivery",
            "Delivery Optimization",
            "Pieces of updates kept to be sent to other computers.",
            vec![
                w.join(r"ServiceProfiles\NetworkService\AppData\Local")
                    .join(r"Microsoft\Windows\DeliveryOptimization\Cache"),
                w.join(r"SoftwareDistribution\DeliveryOptimization"),
            ],
        ),
        system(
            "reports-windows",
            "Windows error reports",
            "Including the memory copies made \
            at a blue screen.",
            some({
                let mut v = vec![w.join("Minidump"), w.join("LiveKernelReports")];
                if let Some(d) = data {
                    v.push(d.join(r"Microsoft\Windows\WER\ReportArchive"));
                    v.push(d.join(r"Microsoft\Windows\WER\ReportQueue"));
                }
                v
            }),
        ),
        Place {
            on: false,
            ..special(
                "components",
                "Old versions of Windows components",
                "Cleanup done by Windows \
                itself (DISM). It takes a few minutes; the gain shows at the end.",
                vec![],
            )
        },
    ]);
    out.retain(|p| p.how != How::Old || !p.paths.is_empty());
    out
}

/// Windows itself keeps track of what is open; see `in_use`.
pub fn busy_paths(_: &Path) -> Vec<PathBuf> {
    vec![]
}

/// A program loaded from the folder does not prevent renaming it, but it does not let the file
/// be opened for writing either; that is how we recognize it.
pub fn in_use(file: &Path) -> bool {
    let ext = file.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let code = ["exe", "dll", "pyd", "node", "ocx", "fll", "drv", "cpl", "tmp"];
    code.contains(&ext.as_str())
        && OpenOptions::new()
            .write(true)
            .open(file)
            .is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32))
}

pub fn trash_size() -> Size {
    let mut info: SHQUERYRBINFO = unsafe { zeroed() };
    info.cbSize = size_of::<SHQUERYRBINFO>() as u32;
    if unsafe { SHQueryRecycleBinW(null(), &mut info) } != 0 {
        return Size::default();
    }
    Size { bytes: info.i64Size as u64, files: info.i64NumItems as u64, denied: 0 }
}

pub fn empty_trash() -> Result<(), String> {
    if trash_size().files == 0 {
        return Ok(());
    }
    let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
    match unsafe { SHEmptyRecycleBinW(null_mut(), null(), flags) } {
        0 => Ok(()),
        e => Err(win_error((e & 0xffff) as u32)),
    }
}

/// Moves the files to the Recycle Bin; those too large for it ask for a separate confirmation.
pub fn trash(files: &[PathBuf]) -> Result<(), String> {
    let mut from: Vec<u16> = Vec::new();
    files.iter().for_each(|f| from.extend(wide(f)));
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = unsafe { zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_NOERRORUI) as u16;
    match unsafe { SHFileOperationW(&mut op) } {
        0 if op.fAnyOperationsAborted == 0 => Ok(()),
        0 => Err("some of the files were given up".into()),
        e => Err(format!("some files could not be moved (code {e})")),
    }
}

/// The account that started the program, in the form S-1-5-...
fn own_sid() -> Option<String> {
    unsafe {
        let mut tok = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return None;
        }
        let tok = Owned(tok);
        let mut buf = [0u64; 64];
        if GetTokenInformation(tok.0, TokenUser, buf.as_mut_ptr().cast(), 512, &mut 0) == 0 {
            return None;
        }
        let mut text = null_mut();
        if ConvertSidToStringSidW((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text) == 0 {
            return None;
        }
        let n = (0..).take_while(|&i| *text.add(i) != 0).count();
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
        LocalFree(text.cast());
        Some(s)
    }
}

/// The $I file in the bin: (size, when it was deleted, where it was).
fn parse_trash(b: &[u8]) -> Option<(u64, i64, PathBuf)> {
    use std::os::windows::ffi::OsStringExt;
    let long = |i: usize| Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?));
    let text = match long(0)? {
        // Windows 8.1 and older: a fixed space of 260 characters.
        1 => b.get(24..)?,
        2 => {
            let n = u32::from_le_bytes(b.get(24..28)?.try_into().ok()?) as usize;
            b.get(28..28 + n.checked_mul(2)?)?
        }
        _ => return None,
    };
    let text: Vec<u16> = text
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|c| *c != 0)
        .collect();
    let t = (long(16)? / 10_000_000) as i64 - 11_644_473_600;
    Some((long(8)?, t, PathBuf::from(std::ffi::OsString::from_wide(&text))))
}

/// What the user has in the bin, on all disks.
pub fn trash_items() -> Vec<Gone> {
    let Some(sid) = own_sid() else { return vec![] };
    let mut out = Vec::new();
    for root in roots() {
        let dir = root.join("$Recycle.Bin").join(&sid);
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_prefix("$I") else { continue };
            let info = e.path();
            let data = info.with_file_name(format!("$R{id}"));
            let Ok(m) = std::fs::symlink_metadata(&data) else { continue };
            let Some((size, t, from)) = std::fs::read(&info).ok().and_then(|b| parse_trash(&b))
            else {
                continue;
            };
            out.push(Gone { from, data, info, size, t, dir: m.is_dir() });
        }
    }
    out
}

/// Microsoft's free tool for permanently deleted files, in the Store.
pub fn open_recovery_tool() {
    open_url("ms-windows-store://pdp/?ProductId=9N26S50LN705");
}

fn free() -> u64 {
    let root = windir().ancestors().last().unwrap_or(Path::new("C:\\")).display().to_string();
    disks().iter().find(|d| d.name.eq_ignore_ascii_case(&root)).map_or(0, |d| d.free)
}

/// Stops a service while the work lasts and starts it again only if it was running.
fn paused<T>(names: &[&str], f: impl FnOnce() -> T) -> T {
    struct Restart<'a>(Vec<&'a str>);
    impl Drop for Restart<'_> {
        fn drop(&mut self) {
            for n in self.0.iter().rev() {
                let _ = hidden("net.exe", &["start", n]);
            }
        }
    }
    let on: HashSet<String> = services()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.pid != 0)
        .map(|s| s.name.to_lowercase())
        .collect();
    let mine: Vec<&str> = names.iter().copied().filter(|n| on.contains(*n)).collect();
    for n in &mine {
        let _ = hidden("net.exe", &["stop", n, "/y"]);
    }
    let _restart = Restart(mine);
    f()
}

pub fn clean_special(p: &Place) -> Result<Cleaned, String> {
    match p.id {
        "updates" => Ok(paused(&["wuauserv", "bits"], || {
            let mut c = Cleaned::default();
            p.paths.iter().for_each(|d| c.add(cleanup::wipe(d)));
            c
        })),
        "delivery" => {
            let was = cleanup::total(&p.paths);
            powershell("Delete-DeliveryOptimizationCache -Force")?;
            let now = cleanup::total(&p.paths);
            Ok(Cleaned {
                freed: was.bytes.saturating_sub(now.bytes),
                files: was.files.saturating_sub(now.files),
                ..Default::default()
            })
        }
        "components" => {
            let was = free();
            hidden("Dism.exe", &["/Online", "/Cleanup-Image", "/StartComponentCleanup"])?;
            Ok(Cleaned { freed: free().saturating_sub(was), ..Default::default() })
        }
        _ => Err("unknown reason".into()),
    }
}

/// Folders left after a new version of Windows; only the Windows tool deletes them.
pub fn old_windows() -> Vec<PathBuf> {
    let root = windir().ancestors().last().map(Path::to_owned).unwrap_or_default();
    ["Windows.old", "$Windows.~BT", "$Windows.~WS", "$GetCurrent"]
        .iter()
        .map(|n| root.join(n))
        .filter(|p| p.is_dir())
        .collect()
}

pub fn open_system_cleaner() {
    open_url(&system32("cleanmgr.exe").display().to_string());
}

fn quote_win_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut slashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                for _ in 0..(slashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                slashes = 0;
            }
            _ => {
                for _ in 0..slashes {
                    out.push('\\');
                }
                out.push(ch);
                slashes = 0;
            }
        }
    }
    for _ in 0..(slashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Starts another copy of the program, with the Windows prompt, and waits for it to finish.
pub fn run_as_admin(args: &[String]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let line: Vec<String> = args.iter().map(|a| quote_win_arg(a)).collect();
    let (verb, file, line) = (wide("runas"), wide(exe), wide(line.join(" ")));
    let mut s: SHELLEXECUTEINFOW = unsafe { zeroed() };
    s.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    s.fMask = SEE_MASK_NOCLOSEPROCESS;
    (s.lpVerb, s.lpFile, s.lpParameters) = (verb.as_ptr(), file.as_ptr(), line.as_ptr());
    s.nShow = SW_HIDE;
    unsafe {
        if ShellExecuteExW(&mut s) == 0 {
            return Err(match GetLastError() {
                ERROR_CANCELLED => "you refused administrator rights".into(),
                e => win_error(e),
            });
        }
        let h = Owned(s.hProcess);
        WaitForSingleObject(h.0, INFINITE);
    }
    Ok(())
}

/// Does Windows record when each file was opened?
pub fn access_times() -> bool {
    let v = reg_values(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\FileSystem");
    let v = v.iter().find(|v| v.0.eq_ignore_ascii_case("NtfsDisableLastAccessUpdate"));
    // Bit 0: 1 = not recorded.
    v.and_then(|v| v.2.first()).is_none_or(|b| b & 1 == 0)
}

/// What the user opened from Explorer and programs: the path in lower case -> when.
pub fn recent_files() -> HashMap<String, i64> {
    let Some(dir) = std::env::var_os("APPDATA").map(PathBuf::from).filter(|p| p.is_absolute())
    else {
        return HashMap::new();
    };
    let list = std::fs::read_dir(dir.join(r"Microsoft\Windows\Recent"));
    let one = |e: std::fs::DirEntry| {
        let t = e.metadata().ok()?.modified().ok()?;
        let t = t.duration_since(std::time::SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64;
        Some((shortcut(&e.path())?.trim_matches('"').to_lowercase(), t))
    };
    list.into_iter().flatten().flatten().filter_map(one).collect()
}

/// Where the search for unused files starts.
pub fn search_roots() -> Vec<PathBuf> {
    roots()
}

/// System and program folders, in which people do not keep files.
pub fn skip_folder(path: &Path, m: &Metadata) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let top = path.parent().is_some_and(|p| p.parent().is_none());
    let system = FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_HIDDEN;
    name.starts_with('$')
        || matches!(
            name.as_str(),
            "appdata" | ".git" | "node_modules" | "system volume information"
        )
        || (m.file_attributes() & system) == system
        || (top
            && matches!(
                name.as_str(),
                "windows"
                    | "program files"
                    | "program files (x86)"
                    | "programdata"
                    | "recovery"
                    | "windows.old"
            ))
}

/// False for system files and for those kept only in the cloud (OneDrive).
pub fn ordinary(m: &Metadata) -> bool {
    let cloud = FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    m.file_attributes() & (cloud | FILE_ATTRIBUTE_SYSTEM) == 0
}

/// How much each file takes on disk.
pub struct DiskMeter {
    /// Here thousands of files have two names each (WinSxS and System32).
    windows: PathBuf,
    seen: Mutex<HashSet<(u32, u64)>>,
}

impl DiskMeter {
    pub fn new(_: &Path) -> Self {
        Self { windows: windir(), seen: Mutex::default() }
    }

    pub fn enter(&self, _: &Metadata) -> bool {
        true
    }

    pub fn size(&self, e: &std::fs::DirEntry, m: &Metadata) -> u64 {
        let a = m.file_attributes();
        if a & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) != 0 {
            // It is only in the cloud.
            return 0;
        }
        let path = e.path();
        if path.starts_with(&self.windows) && self.twice(&path) {
            return 0;
        }
        if a & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_SPARSE_FILE) != 0 {
            let mut high = 0;
            let low = unsafe { GetCompressedFileSizeW(wide(&path).as_ptr(), &mut high) };
            if low != u32::MAX || unsafe { GetLastError() } == ERROR_SUCCESS {
                return ((high as u64) << 32) | low as u64;
            }
        }
        // Space is given in 4 KB pieces; very small ones fit in the disk's own records.
        if m.len() < 700 { m.len() } else { m.len().next_multiple_of(4096) }
    }

    /// Was the file already counted under another name?
    fn twice(&self, path: &Path) -> bool {
        unsafe {
            let all = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
            let flags = FILE_FLAG_OPEN_REPARSE_POINT;
            let h =
                CreateFileW(wide(path).as_ptr(), 0, all, null(), OPEN_EXISTING, flags, null_mut());
            if h == INVALID_HANDLE_VALUE {
                return false;
            }
            let h = Owned(h);
            let mut i: BY_HANDLE_FILE_INFORMATION = zeroed();
            if GetFileInformationByHandle(h.0, &mut i) == 0 || i.nNumberOfLinks < 2 {
                return false;
            }
            let id = ((i.nFileIndexHigh as u64) << 32) | i.nFileIndexLow as u64;
            !self.seen.lock().unwrap().insert((i.dwVolumeSerialNumber, id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bin_records() {
        let t = (1_700_000_000u64 + 11_644_473_600) * 10_000_000;
        let path: Vec<u8> =
            wide("D:\\papers\\sheet \u{219}.txt").iter().flat_map(|c| c.to_le_bytes()).collect();
        let n = (path.len() / 2) as u32;
        let head = |v: u64| [v.to_le_bytes(), 77u64.to_le_bytes(), t.to_le_bytes()].concat();
        let want = Some((77, 1_700_000_000, PathBuf::from("D:\\papers\\sheet \u{219}.txt")));
        assert_eq!(parse_trash(&[&head(2)[..], &n.to_le_bytes(), &path].concat()), want);
        let mut old = [head(1), path].concat();
        old.resize(24 + 520, 0);
        assert_eq!(parse_trash(&old), want);
        assert_eq!(parse_trash(&[&head(2)[..], &u32::MAX.to_le_bytes()].concat()), None);
        assert_eq!(parse_trash(&[2, 0, 0]), None);
        assert!(own_sid().unwrap().starts_with("S-1-"));
    }

    /// A real bin, with files made here; at the end nothing is left in it.
    #[test]
    fn back_from_the_bin() {
        use crate::recycle;
        let dir = std::env::temp_dir().join(format!("bin sample {}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        // The bin remembers the long name, not the short 8.3 one.
        let dir = std::fs::canonicalize(dir).unwrap();
        let dir = PathBuf::from(dir.display().to_string().trim_start_matches(r"\\?\"));
        let files = [dir.join("one.txt"), dir.join("two.txt"), dir.join("folder")];
        std::fs::write(&files[0], "one").unwrap();
        std::fs::write(&files[1], "two").unwrap();
        std::fs::write(files[2].join("three.txt"), "three").unwrap();
        // A folder with something open in it does not go, not even half of it.
        let open = std::fs::File::open(files[2].join("three.txt")).unwrap();
        let place = Place::old("x", "x", "x", vec![dir.clone()]);
        let c = cleanup::keep_all(&place, std::time::Duration::ZERO);
        assert_eq!((c.kept_files, c.left, c.freed), (2, 1, 0), "{c:?}");
        drop(open);
        let c = cleanup::keep_all(&place, std::time::Duration::ZERO);
        assert_eq!((c.kept_files, c.left), (1, 0), "{c:?}");
        assert!(files.iter().all(|f| !f.exists()));
        let all = trash_items();
        let mine = |f: &PathBuf| all.iter().find(|g| g.from == *f).unwrap();
        assert!(mine(&files[2]).dir && mine(&files[0]).size == 3);
        assert_eq!(recycle::restore(mine(&files[0])).unwrap(), files[0]);
        recycle::restore(mine(&files[2])).unwrap();
        assert_eq!(std::fs::read_to_string(files[2].join("three.txt")).unwrap(), "three");
        recycle::purge(mine(&files[1])).unwrap();
        assert!(!trash_items().iter().any(|g| g.from.starts_with(&dir)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Leaves a file in the Recycle Bin, so it runs only on request.
    #[test]
    #[ignore]
    fn moving_to_the_bin() {
        let dir = std::env::temp_dir().join(format!("bin sample {}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let files = [dir.join("plainsight-sample-1.txt"), dir.join("plainsight-sample-2.txt")];
        files.iter().for_each(|f| std::fs::write(f, "x").unwrap());
        let was = trash_size().files;
        trash(&files).unwrap();
        assert!(files.iter().all(|f| !f.exists()));
        assert_eq!(trash_size().files, was + 2);
        std::fs::remove_dir(dir).unwrap();
        assert!(trash(&files).is_err(), "the files no longer exist");
    }

    /// Writes 0 again only where it is already 0, so it does not change the user's settings.
    #[test]
    #[ignore]
    fn switches_that_are_off_stay_off() {
        for s in SWITCHES.iter().filter(|s| !s.on()) {
            s.set(false).unwrap();
            assert!(!s.on(), "{}", s.name);
        }
    }

    #[test]
    fn loaded_program_counts_as_in_use() {
        assert!(in_use(&std::env::current_exe().unwrap()));
        assert!(!in_use(Path::new("does-not-exist.dll")));
    }
}
