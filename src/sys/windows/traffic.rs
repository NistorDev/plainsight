//! Traffic per program: the Windows kernel announces each packet with its PID, but
//! only to an administrator. A small service listens to it, without any driver, adding up the bytes;
//! the content of the packets does not pass through here.
use super::{service::*, *};
use std::{sync::Mutex, thread::JoinHandle, time::Duration};
use windows_sys::{
    Win32::System::{Diagnostics::Etw::*, SystemInformation::GetTickCount64},
    core::GUID,
};

pub(super) const SERVICE: Small = Small {
    name: "PlainsightTraffic",
    flag: "--serviciu-trafic",
    exe: "trafic.exe",
    title: "Plainsight - traffic",
    about: "Counts the bytes sent and received by each program, for Plainsight.",
    run: serve,
};
const MAP: &str = r"Global\PlainsightTraffic";
const SESSION: &str = "PlainsightTraffic";
const VERSION: u32 = 1;
const MAX: usize = 1024;

/// Microsoft-Windows-Kernel-Network
const PROVIDER: GUID = GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88);
const IPV4_IPV6: u64 = 0x10 | 0x20;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Row {
    pid: u32,
    rx: u64,
    tx: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Table {
    /// Milliseconds since the computer started.
    ms: u64,
    n: u32,
    rows: [Row; MAX],
}

static SEEN: Reader<Table> = Reader::new(MAP, VERSION);

/// Bytes added up per PID, with the time of the reading in milliseconds.
#[derive(Default)]
pub struct Traffic;

impl Traffic {
    pub fn read(&mut self) -> Option<(u64, NetProcs)> {
        #[cfg(debug_assertions)]
        if let Some(v) = pretend() {
            return Some(v);
        }
        let t = SEEN.latest()?.ok()?;
        let rows = &t.rows[..(t.n as usize).min(MAX)];
        Some((t.ms, rows.iter().map(|r| (r.pid, (r.rx, r.tx))).collect()))
    }
}

/// Made-up figures, so the pages can be seen without the service; not in the final build.
#[cfg(debug_assertions)]
fn pretend() -> Option<(u64, NetProcs)> {
    std::env::var_os("PLAINSIGHT_TEST_TRAFFIC")?;
    let ms = unsafe { GetTickCount64() };
    let one = |p: RawProc| {
        let k = match p.key.pid / 4 % 9 {
            0 => 900,
            1 => 40,
            _ => return None,
        };
        Some((p.key.pid, (ms * k, ms * k / 12)))
    };
    Some((ms, processes().into_iter().filter_map(one).collect()))
}

pub fn traffic_state() -> Access {
    #[cfg(debug_assertions)]
    if std::env::var_os("PLAINSIGHT_TEST_TRAFFIC").is_some() {
        return Access::Fine;
    }
    match SEEN.latest() {
        Some(Ok(_)) => Access::Fine,
        Some(Err(e)) => {
            Access::Problem(format!("Windows does not give the traffic: {}", win_error(e)))
        }
        None if SERVICE.exists() => {
            Access::Problem("the service is installed but not running".into())
        }
        None => Access::Missing,
    }
}

pub fn traffic_install() -> Result<(), String> {
    if SERVICE.install(|| SEEN.latest().is_some_and(|r| r.is_ok()))? {
        return Ok(());
    }
    Err(match traffic_state() {
        Access::Problem(e) => e,
        _ => "the service gave no reading".into(),
    })
}

pub fn traffic_remove() -> Result<(), String> {
    SERVICE.remove()
}

// --- the service ------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Sum {
    rx: u64,
    tx: u64,
    /// The number of its last packet; the oldest ones leave when the table is full.
    last: u64,
}

#[derive(Default)]
struct Counter {
    pids: HashMap<u32, Sum>,
    seen: u64,
}

static COUNT: Mutex<Option<Counter>> = Mutex::new(None);

/// (PID, bytes, sent?) from an event; `None` for traffic inside the machine.
fn packet(id: u16, d: &[u8]) -> Option<(u32, u64, bool)> {
    let (v6, sent) = match id {
        10 | 42 => (false, true),
        11 | 43 => (false, false),
        26 | 58 => (true, true),
        27 | 59 => (true, false),
        _ => return None,
    };
    let word = |i: usize| Some(u32::from_le_bytes(d.get(i..i + 4)?.try_into().ok()?));
    let n = if v6 { 16 } else { 4 };
    let (to, from) = (d.get(8..8 + n)?, d.get(8 + n..8 + 2 * n)?);
    let home = |a: &[u8]| if v6 { a == Ipv6Addr::LOCALHOST.octets() } else { a[0] == 127 };
    if to == from || home(to) || home(from) {
        return None;
    }
    Some((word(0)?, word(4)? as u64, sent))
}

impl Counter {
    fn add(&mut self, (pid, size, sent): (u32, u64, bool)) {
        self.seen += 1;
        let s = self.pids.entry(pid).or_default();
        *(if sent { &mut s.tx } else { &mut s.rx }) += size;
        s.last = self.seen;
        if self.pids.len() > MAX
            && let Some(old) = self.pids.iter().min_by_key(|s| s.1.last).map(|s| *s.0)
        {
            self.pids.remove(&old);
        }
    }

    fn table(&self, ms: u64) -> Table {
        let mut t = Table { ms, n: self.pids.len() as u32, rows: [Row::default(); MAX] };
        for (r, (pid, s)) in t.rows.iter_mut().zip(&self.pids) {
            *r = Row { pid: *pid, rx: s.rx, tx: s.tx };
        }
        t
    }
}

unsafe extern "system" fn event(e: *mut EVENT_RECORD) {
    if e.is_null() {
        return;
    }
    let e = unsafe { &*e };
    if e.UserData.is_null() || e.EventHeader.ProviderId.data1 != PROVIDER.data1 {
        return;
    }
    let d = unsafe { std::slice::from_raw_parts(e.UserData.cast(), e.UserDataLength as usize) };
    if let Some(p) = packet(e.EventHeader.EventDescriptor.Id, d) {
        COUNT.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_default().add(p);
    }
}

#[repr(C)]
struct Properties {
    base: EVENT_TRACE_PROPERTIES,
    name: [u16; 64],
}

fn properties() -> Properties {
    let mut p: Properties = unsafe { zeroed() };
    p.base.Wnode.BufferSize = size_of::<Properties>() as u32;
    p.base.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p.base.Wnode.ClientContext = 1;
    p.base.BufferSize = 64;
    p.base.MinimumBuffers = 8;
    p.base.MaximumBuffers = 64;
    p.base.FlushTimer = 1;
    p.base.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    p.base.LoggerNameOffset = std::mem::offset_of!(Properties, name) as u32;
    p
}

fn stop_session() {
    let (name, mut p) = (wide(SESSION), properties());
    let none = CONTROLTRACE_HANDLE { Value: 0 };
    unsafe { ControlTraceW(none, name.as_ptr(), &raw mut p.base, EVENT_TRACE_CONTROL_STOP) };
}

/// Starts listening; the thread ends when the session stops.
fn listen() -> Result<JoinHandle<()>, u32> {
    // Left over from a service that stopped abruptly.
    stop_session();
    let (mut name, mut p) = (wide(SESSION), properties());
    unsafe {
        let mut session = CONTROLTRACE_HANDLE { Value: 0 };
        let e = StartTraceW(&mut session, name.as_ptr(), &raw mut p.base);
        if e != ERROR_SUCCESS {
            return Err(e);
        }
        let on = EVENT_CONTROL_CODE_ENABLE_PROVIDER;
        let level = TRACE_LEVEL_INFORMATION as u8;
        let e = EnableTraceEx2(session, &PROVIDER, on, level, IPV4_IPV6, 0, 0, null());
        if e != ERROR_SUCCESS {
            stop_session();
            return Err(e);
        }
        let mut log: EVENT_TRACE_LOGFILEW = zeroed();
        log.LoggerName = name.as_mut_ptr();
        log.Anonymous1.ProcessTraceMode =
            PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        log.Anonymous2.EventRecordCallback = Some(event);
        let h = OpenTraceW(&mut log);
        if h.Value == u64::MAX {
            let e = GetLastError();
            stop_session();
            return Err(e);
        }
        Ok(std::thread::spawn(move || {
            ProcessTrace(&h, 1, null(), null());
            CloseTrace(h);
        }))
    }
}

fn serve() {
    let Some(view) = View::create(MAP) else { return };
    let mut thread: Option<JoinHandle<()>> = None;
    loop {
        // Another program can stop the session; we start over, keeping the total.
        let mut error = 0;
        if thread.as_ref().is_none_or(|t| t.is_finished()) {
            match listen() {
                Ok(t) => thread = Some(t),
                Err(e) => (thread, error) = (None, e),
            }
        }
        let now = chrono::Utc::now().timestamp();
        if thread.is_some() {
            let ms = unsafe { GetTickCount64() };
            let t = COUNT.lock().unwrap().get_or_insert_default().table(ms);
            view.put(VERSION, Ok(&t), now);
        } else {
            view.put(VERSION, Err(error), now);
        }
        if pause(Duration::from_secs(if thread.is_some() { 1 } else { 10 })) {
            break;
        }
    }
    stop_session();
    if let Some(t) = thread {
        let _ = t.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(pid: u32, size: u32, to: &[u8], from: &[u8]) -> Vec<u8> {
        [&pid.to_le_bytes(), &size.to_le_bytes(), to, from, &[0; 20]].concat()
    }

    #[test]
    fn packets_are_read() {
        let (a, b) = ([192, 168, 1, 5], [8, 8, 8, 8]);
        assert_eq!(packet(10, &raw(7, 1500, &b, &a)), Some((7, 1500, true)));
        assert_eq!(packet(43, &raw(7, 60, &b, &a)), Some((7, 60, false)));
        assert_eq!(packet(12, &raw(7, 60, &b, &a)), None, "connecting, not data");
        assert_eq!(packet(10, &raw(7, 60, &[127, 0, 0, 1], &[127, 0, 0, 1])), None);
        assert_eq!(packet(10, &raw(7, 60, &a, &a)), None, "with itself, on the network address");
        assert_eq!(packet(10, &[1, 2, 3]), None);
        let (mut x, mut y) = ([0u8; 16], [0u8; 16]);
        (x[0], y[0], y[15]) = (0x20, 0x20, 1);
        assert_eq!(packet(26, &raw(9, 40, &x, &y)), Some((9, 40, true)));
        x[0] = 127;
        assert!(packet(59, &raw(9, 40, &x, &y)).is_some(), "127 is local only in IPv4");
        assert_eq!(packet(27, &raw(9, 40, &Ipv6Addr::LOCALHOST.octets(), &y)), None);
    }

    #[test]
    fn full_table_forgets_the_oldest() {
        let mut c = Counter::default();
        (0..MAX as u32 + 3).for_each(|p| c.add((p, 10, p % 2 == 0)));
        assert_eq!(c.pids.len(), MAX);
        assert!(!c.pids.contains_key(&2) && c.pids.contains_key(&3));
        c.add((3, 5, true));
        let t = c.table(77);
        let r = t.rows[..t.n as usize].iter().find(|r| r.pid == 3).unwrap();
        assert_eq!((t.ms, r.rx, r.tx), (77, 10, 5));
    }

    /// Needs administrator: without it the session must be refused cleanly.
    #[test]
    fn without_rights_says_why() {
        if !elevated() {
            // 183 = the session exists already: the installed service holds it.
            assert!(matches!(listen().err(), Some(ERROR_ACCESS_DENIED | 183)));
        }
    }

    /// Only as administrator: downloads something and checks that it shows.
    #[test]
    #[ignore]
    fn real_traffic() {
        let t = listen().unwrap();
        let mut c = std::process::Command::new("curl.exe")
            .args(["-s", "-o", "NUL", "https://github.com"])
            .spawn()
            .unwrap();
        let pid = c.id();
        c.wait().unwrap();
        std::thread::sleep(Duration::from_secs(3));
        stop_session();
        t.join().unwrap();
        let n = COUNT.lock().unwrap().as_ref().and_then(|c| c.pids.get(&pid).copied());
        assert!(n.is_some_and(|s| s.rx > 1000 && s.tx > 100), "{n:?}");
    }
}
