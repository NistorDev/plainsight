//! The program's small services: with full rights they read something the window is not given
//! and publish only the figures, in a memory the others can read but not write.
use super::*;
use std::{
    marker::PhantomData,
    sync::{
        Condvar, Mutex, OnceLock,
        atomic::{AtomicIsize, AtomicU32, Ordering, fence},
    },
    time::Duration,
};
use windows_sys::Win32::{
    Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
    System::Memory::*,
};

pub(super) struct Small {
    pub name: &'static str,
    /// How the program is called to be this service.
    pub flag: &'static str,
    pub exe: &'static str,
    pub title: &'static str,
    pub about: &'static str,
    /// Works until `pause` returns `true`.
    pub run: fn(),
}

// --- shared memory ----------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Slot<T> {
    /// Odd while it is being written.
    seq: u32,
    version: u32,
    t: i64,
    /// 0 = `value` is good; otherwise the problem code.
    status: u32,
    value: T,
}

/// Runs `f` with a parsed SDDL security descriptor; fails closed (`None`) if SDDL conversion fails.
pub(super) fn with_rights<T>(
    sddl: &str,
    f: impl FnOnce(*const SECURITY_ATTRIBUTES) -> T,
) -> Option<T> {
    unsafe {
        let mut d = null_mut();
        let text = wide(sddl);
        let ok = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            1,
            &mut d,
            null_mut(),
        );
        if ok == 0 || d.is_null() {
            return None;
        }
        let s = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: d,
            bInheritHandle: 0,
        };
        let r = f(&s);
        LocalFree(d);
        Some(r)
    }
}

pub(super) struct View<T>(*mut Slot<T>, #[allow(dead_code)] Owned, PhantomData<T>);
unsafe impl<T> Send for View<T> {}
impl<T> Drop for View<T> {
    fn drop(&mut self) {
        unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.0.cast() }) };
    }
}

impl<T: Copy> View<T> {
    fn map(h: HANDLE, access: u32) -> Option<Self> {
        if h.is_null() {
            return None;
        }
        let h = Owned(h);
        let p = unsafe { MapViewOfFile(h.0, access, 0, 0, size_of::<Slot<T>>()) }.Value;
        (!p.is_null()).then(|| View(p.cast(), h, PhantomData))
    }

    /// Only the system and administrators write; the rest read.
    pub fn create(name: &str) -> Option<Self> {
        let name = wide(name);
        let h = with_rights("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;AU)", |s| unsafe {
            let n = size_of::<Slot<T>>() as u32;
            CreateFileMappingW(INVALID_HANDLE_VALUE, s, PAGE_READWRITE, 0, n, name.as_ptr())
        })?;
        Self::map(h, FILE_MAP_WRITE | FILE_MAP_READ)
    }

    pub fn open(name: &str) -> Option<Self> {
        let name = wide(name);
        Self::map(unsafe { OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr()) }, FILE_MAP_READ)
    }

    /// On an error the old value stays written, but nobody takes it into account anymore.
    pub fn put(&self, version: u32, value: Result<&T, u32>, now: i64) {
        let p = self.0;
        unsafe {
            let seq_atom = &*(&raw const (*p).seq).cast::<AtomicU32>();
            let seq = seq_atom.load(Ordering::Relaxed) | 1;
            seq_atom.store(seq, Ordering::Release);
            fence(Ordering::SeqCst);
            (&raw mut (*p).version).write_volatile(version);
            (&raw mut (*p).t).write_volatile(now);
            (&raw mut (*p).status).write_volatile(value.err().unwrap_or(0));
            if let Ok(v) = value {
                (&raw mut (*p).value).write_volatile(*v);
            }
            fence(Ordering::Release);
            seq_atom.store(seq.wrapping_add(1), Ordering::Release);
        }
    }

    fn get(&self) -> Option<Slot<T>> {
        for _ in 0..20 {
            unsafe {
                let seq_atom = &*(&raw const (*self.0).seq).cast::<AtomicU32>();
                let before = seq_atom.load(Ordering::Acquire);
                if !before.is_multiple_of(2) || before == 0 {
                    std::thread::yield_now();
                    continue;
                }
                fence(Ordering::Acquire);
                let t = self.0.read_volatile();
                fence(Ordering::Acquire);
                let after = seq_atom.load(Ordering::Acquire);
                if before == after {
                    return Some(t);
                }
            }
            std::thread::yield_now();
        }
        None
    }
}

/// The window's side: the last value published by the service.
pub(super) struct Reader<T> {
    map: &'static str,
    version: u32,
    view: Mutex<Option<View<T>>>,
}

impl<T: Copy> Reader<T> {
    pub const fn new(map: &'static str, version: u32) -> Self {
        Self { map, version, view: Mutex::new(None) }
    }

    /// `None` = the service is not running; `Err` = its problem code.
    pub fn latest(&self) -> Option<Result<T, u32>> {
        let now = chrono::Utc::now().timestamp();
        let mut v = self.view.lock().unwrap();
        if v.is_none() {
            *v = View::open(self.map);
        }
        let s = v.as_ref()?.get();
        let Some(s) = s.filter(|s| (now - s.t).abs() <= 15 && s.version == self.version) else {
            // A restarted service creates another memory for itself.
            *v = None;
            return None;
        };
        Some(if s.status == 0 { Ok(s.value) } else { Err(s.status) })
    }
}

// --- the service ------------------------------------------------------------------------

static WHICH: OnceLock<&'static Small> = OnceLock::new();
static STATUS: AtomicIsize = AtomicIsize::new(0);
static STOP: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Waits; `true` = Windows asked it to stop.
pub(super) fn pause(t: Duration) -> bool {
    *STOP.1.wait_timeout_while(STOP.0.lock().unwrap(), t, |s| !*s).unwrap().0
}

fn report(state: u32) {
    let s = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
        ..Default::default()
    };
    unsafe { SetServiceStatus(STATUS.load(Ordering::Relaxed) as _, &s) };
}

unsafe extern "system" fn control(c: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    if matches!(c, SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN) {
        *STOP.0.lock().unwrap_or_else(|p| p.into_inner()) = true;
        STOP.1.notify_all();
    }
    0
}

unsafe extern "system" fn service_main(_: u32, _: *mut *mut u16) {
    let Some(me) = WHICH.get() else { return };
    let name = wide(me.name);
    let h = unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(control), null()) };
    STATUS.store(h as isize, Ordering::Relaxed);
    report(SERVICE_RUNNING);
    (me.run)();
    report(SERVICE_STOPPED);
}

/// If the program was started by Windows as a service, it works until stopped.
pub fn run_service(flag: &str) -> bool {
    let Some(me) = [&temps::SERVICE, &traffic::SERVICE].into_iter().find(|s| s.flag == flag) else {
        return false;
    };
    let _ = WHICH.set(me);
    let mut name = wide(me.name);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    true
}

// --- installation (administrator process) -----------------------------------------------

/// From the system registry: anyone can change the environment variable.
pub(super) fn program_files() -> Result<PathBuf, String> {
    let reg = reg_values(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion");
    let dir = reg.iter().find(|v| v.0 == "ProgramFilesDir").map(|v| reg_text(&v.2));
    let dir = dir.filter(|d| !d.is_empty()).ok_or("cannot find the Program Files folder")?;
    Ok(PathBuf::from(dir))
}

pub(super) fn home() -> Result<PathBuf, String> {
    Ok(program_files()?.join("Plainsight"))
}

/// A file that just stopped running stays locked for a moment.
fn patient(mut f: impl FnMut() -> std::io::Result<()>) -> Result<(), String> {
    let mut last = String::new();
    for _ in 0..40 {
        match f() {
            Ok(()) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(last)
}

impl Small {
    pub fn exists(&self) -> bool {
        let key = format!(r"SYSTEM\CurrentControlSet\Services\{}", self.name);
        !reg_values(HKEY_LOCAL_MACHINE, &key).is_empty()
    }

    /// Copies the program to Program Files, registers it as a service and waits for the first reading;
    /// `false` = it runs but has read nothing.
    pub fn install(&self, works: impl Fn() -> bool) -> Result<bool, String> {
        let dir = home()?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let _ = hidden("sc.exe", &["stop", self.name]);
        let exe = dir.join(self.exe);
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        patient(|| std::fs::copy(&me, &exe).map(|_| ()))?;
        let line = format!("\"{}\" {}", exe.display(), self.flag);
        let verb = if self.exists() { "config" } else { "create" };
        let args =
            [verb, self.name, "binPath=", &line, "start=", "auto", "DisplayName=", self.title];
        hidden("sc.exe", &args)?;
        let _ = hidden("sc.exe", &["description", self.name, self.about]);
        let again = ["failure", self.name, "reset=", "86400", "actions=", "restart/60000"];
        let _ = hidden("sc.exe", &again);
        hidden("sc.exe", &["start", self.name])?;
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(250));
            if works() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn remove(&self) -> Result<(), String> {
        let _ = hidden("sc.exe", &["stop", self.name]);
        if self.exists() {
            hidden("sc.exe", &["delete", self.name])?;
        }
        let dir = home()?;
        let exe = dir.join(self.exe);
        if exe.exists() {
            patient(|| std::fs::remove_file(&exe))?;
        }
        // It stays if the other service still uses it.
        let _ = std::fs::remove_dir(dir);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_memory() {
        let name = format!(r"Local\plainsight-sample-{}", std::process::id());
        let w = View::<[u64; 3]>::create(&name).unwrap();
        let r = View::<[u64; 3]>::open(&name).unwrap();
        assert!(r.get().is_none(), "nothing written yet");
        w.put(4, Ok(&[7, 8, 9]), 70);
        let s = r.get().unwrap();
        assert_eq!((s.version, s.t, s.status, s.value), (4, 70, 0, [7, 8, 9]));
        w.put(4, Err(5), 80);
        assert_eq!(r.get().unwrap().status, 5);
    }

    #[test]
    fn unknown_flag_is_not_a_service() {
        assert!(!run_service("--something-else"));
    }
}
