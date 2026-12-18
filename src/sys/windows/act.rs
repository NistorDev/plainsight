//! Actions the user explicitly asks for: priority, startup programs.
use super::*;

/// Low priority and efficiency mode; `false` brings them back to normal.
pub fn set_gentle(key: Key, on: bool) -> Result<(), String> {
    let h = Owned::process(key.pid, PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION)
        .ok_or_else(last_error)?;
    unsafe {
        let (mut c, mut e, mut k, mut u) = (zeroed::<FILETIME>(), zeroed(), zeroed(), zeroed());
        GetProcessTimes(h.0, &mut c, &mut e, &mut k, &mut u);
        if ((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64) != key.start {
            return Err("the process has already closed".into());
        }
        let class = if on { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
        if SetPriorityClass(h.0, class) == 0 {
            return Err(last_error());
        }
        let speed = if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 };
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: speed,
            StateMask: speed,
        };
        // Efficiency mode is missing from older Windows 10; the priority is enough.
        let size = size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32;
        SetProcessInformation(h.0, ProcessPowerThrottling, (&raw const state).cast(), size);
    }
    Ok(())
}

pub fn is_gentle(pid: u32) -> bool {
    Owned::process(pid, PROCESS_QUERY_LIMITED_INFORMATION).is_some_and(|h| {
        let c = unsafe { GetPriorityClass(h.0) };
        c == BELOW_NORMAL_PRIORITY_CLASS || c == IDLE_PRIORITY_CLASS
    })
}

/// Suspends or resumes a process without losing its state; trims RAM on freeze when allowed.
pub fn set_frozen(key: Key, freeze: bool) -> Result<(), String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetProcessWorkingSetSize(h: HANDLE, min: usize, max: usize) -> i32;
    }
    if key.pid <= 4 {
        return Err("system process".into());
    }
    if key.pid == std::process::id() {
        return Err("cannot freeze Plainsight itself".into());
    }
    const PROCESS_SUSPEND_RESUME: u32 = 0x0800;
    const PROCESS_SET_QUOTA: u32 = 0x0100;
    let h = Owned::process(key.pid, PROCESS_SUSPEND_RESUME | PROCESS_QUERY_LIMITED_INFORMATION)
        .ok_or_else(last_error)?;
    unsafe {
        let (mut c, mut e, mut k, mut u) = (zeroed::<FILETIME>(), zeroed(), zeroed(), zeroed());
        GetProcessTimes(h.0, &mut c, &mut e, &mut k, &mut u);
        if ((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64) != key.start {
            return Err("the process has already closed".into());
        }
        let st = if freeze { NtSuspendProcess(h.0) } else { NtResumeProcess(h.0) };
        if st < 0 {
            return Err(format!(
                "could not {} process (NTSTATUS 0x{:08X})",
                if freeze { "freeze" } else { "resume" },
                st as u32
            ));
        }
        if freeze
            && let Some(q) =
                Owned::process(key.pid, PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION)
        {
            // Best-effort: move inactive pages to the pagefile while frozen.
            SetProcessWorkingSetSize(q.0, usize::MAX, usize::MAX);
        }
    }
    Ok(())
}

pub(super) fn write(
    root: HKEY,
    path: &str,
    name: &str,
    kind: u32,
    data: &[u8],
) -> Result<(), String> {
    unsafe {
        let mut key = null_mut();
        let p = wide(path);
        let (opt, access) = (REG_OPTION_NON_VOLATILE, KEY_SET_VALUE);
        let done = null_mut();
        let r = RegCreateKeyExW(root, p.as_ptr(), 0, null(), opt, access, null(), &mut key, done);
        if r != 0 {
            return Err(win_error(r));
        }
        let r = RegSetValueExW(key, wide(name).as_ptr(), 0, kind, data.as_ptr(), data.len() as u32);
        RegCloseKey(key);
        if r == 0 { Ok(()) } else { Err(win_error(r)) }
    }
}

/// The same switch as in Task Manager; the entry stays, so it can be enabled again.
pub fn set_startup(s: &Startup, on: bool) -> Result<(), String> {
    let mut f = s.id.splitn(3, '|');
    let (Some(who), Some(sub), Some(name)) = (f.next(), f.next(), f.next()) else {
        return Err("unknown entry".into());
    };
    if !matches!(who, "U" | "M") || !matches!(sub, "Run" | "Run32" | "StartupFolder") {
        return Err("unknown entry".into());
    }
    let root = if who == "U" { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE };
    let mut data = [0u8; 12];
    data[0] = if on { 2 } else { 3 };
    if !on {
        let mut t: FILETIME = unsafe { zeroed() };
        unsafe { GetSystemTimeAsFileTime(&mut t) };
        data[4..8].copy_from_slice(&t.dwLowDateTime.to_le_bytes());
        data[8..].copy_from_slice(&t.dwHighDateTime.to_le_bytes());
    }
    const PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
    write(root, &format!(r"{PATH}\{sub}"), name, REG_BINARY, &data)
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "Plainsight";

fn remove_run(name: &str) -> Result<(), String> {
    let (p, n) = (wide(RUN), wide(name));
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, p.as_ptr(), n.as_ptr()) } {
        0 | ERROR_FILE_NOT_FOUND => Ok(()),
        e => Err(win_error(e)),
    }
}

/// Executable path to re-launch this program (e.g. autostart, tray).
pub fn launch_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}

/// Starts the program in the notification area at sign-in.
pub fn set_autostart(on: bool) -> Result<(), String> {
    if on {
        let exe = launch_exe()?;
        let cmd = wide(format!("\"{}\" --fundal", exe.display()));
        let data: Vec<u8> = cmd.iter().flat_map(|c| c.to_le_bytes()).collect();
        return write(HKEY_CURRENT_USER, RUN, NAME, REG_SZ, &data);
    }
    remove_run(NAME)
}

/// True only if the entry starts this very copy of the program.
pub fn autostart() -> bool {
    let Ok(me) = std::env::current_exe() else { return false };
    let exe = me.display().to_string().to_lowercase();
    let quoted = format!("\"{exe}\"");
    reg_values(HKEY_CURRENT_USER, RUN).iter().any(|v| {
        if v.0 != NAME {
            return false;
        }
        let val = reg_text(&v.2).trim().to_lowercase();
        val == exe || val.starts_with(&format!("{exe} ")) || val.starts_with(&quoted)
    })
}
