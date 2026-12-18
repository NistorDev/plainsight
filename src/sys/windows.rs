//! Windows: native APIs, without a driver and without administrator rights.
use crate::model::*;
use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, c_void},
    mem::{size_of, zeroed},
    net::{Ipv4Addr, Ipv6Addr},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
mod act;
mod bloat;
mod handles;
mod hw;
mod probe;
mod service;
mod shell;
mod space;
mod temps;
mod traffic;
mod trust;
pub use act::*;
pub use bloat::*;
pub use handles::*;
pub use hw::*;
pub use probe::*;
pub use service::run_service;
pub use shell::*;
pub use space::*;
pub use temps::*;
pub use traffic::*;
pub use trust::*;

use windows_sys::Win32::{
    Foundation::*,
    NetworkManagement::IpHelper::*,
    Security::*,
    Storage::FileSystem::*,
    System::{Registry::*, RestartManager::*, Services::*, SystemInformation::*, Threading::*},
};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> i32;
    fn NtQueryInformationProcess(
        h: HANDLE,
        class: u32,
        buf: *mut c_void,
        len: u32,
        ret: *mut u32,
    ) -> i32;
    fn NtSuspendProcess(h: HANDLE) -> i32;
    fn NtResumeProcess(h: HANDLE) -> i32;
}
const INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

#[repr(C)]
struct UnicodeString {
    len: u16,
    max: u16,
    ptr: *const u16,
}

/// SYSTEM_PROCESS_INFORMATION on 64 bits.
#[repr(C)]
struct Spi {
    next: u32,
    threads: u32,
    private_ws: i64,
    hard_faults: u32,
    threads_high: u32,
    cycles: u64,
    create: i64,
    user: i64,
    kernel: i64,
    name: UnicodeString,
    priority: i32,
    pid: usize,
    ppid: usize,
    handles: u32,
    session: u32,
    key: usize,
    peak_virtual: usize,
    virt: usize,
    faults: u32,
    peak_ws: usize,
    ws: usize,
    quotas: [usize; 4],
    pagefile: usize,
    peak_pagefile: usize,
    private_pages: usize,
    ops: [i64; 3],
    read: i64,
    write: i64,
    other: i64,
}

const _: () = assert!(size_of::<Spi>() == 256, "64-bit Windows only");

/// SYSTEM_THREAD_INFORMATION on 64 bits; immediately follows `Spi`.
#[repr(C)]
struct Sti {
    kernel_time: i64,
    user_time: i64,
    create_time: i64,
    wait_time: u32,
    _pad: u32,
    start_address: usize,
    client_id: [usize; 2],
    priority: i32,
    base_priority: i32,
    context_switches: u32,
    thread_state: u32,
    wait_reason: u32,
    _pad2: u32,
}

const _: () = assert!(size_of::<Sti>() == 80, "64-bit Windows only");

/// A handle that closes automatically.
struct Owned(HANDLE);
impl Owned {
    fn process(pid: u32, access: u32) -> Option<Self> {
        let h = unsafe { OpenProcess(access, 0, pid) };
        (!h.is_null()).then_some(Self(h))
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

fn from_buf(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

unsafe fn from_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

fn win_error(code: u32) -> String {
    if code == ERROR_ACCESS_DENIED {
        return "access denied (try running the program as administrator)".into();
    }
    std::io::Error::from_raw_os_error(code as i32).to_string()
}

fn last_error() -> String {
    win_error(unsafe { GetLastError() })
}

pub fn processes() -> Vec<RawProc> {
    let mut buf: Vec<u64> = vec![0; 128 * 1024];
    loop {
        let mut need = 0;
        let len = (buf.len() * 8) as u32;
        let st = unsafe { NtQuerySystemInformation(5, buf.as_mut_ptr().cast(), len, &mut need) };
        if st == INFO_LENGTH_MISMATCH {
            buf.resize((need.max(len) as usize + 64 * 1024) / 8, 0);
            continue;
        }
        if st < 0 {
            return Vec::new();
        }
        break;
    }
    let mut out = Vec::with_capacity(512);
    let total_bytes = buf.len() * size_of::<u64>();
    let base = buf.as_ptr().cast::<u8>();
    let mut off = 0usize;
    loop {
        if off.saturating_add(size_of::<Spi>()) > total_bytes {
            break;
        }
        let p = unsafe { &*base.add(off).cast::<Spi>() };
        let pid = p.pid as u32;
        // PID 0 is the processor's idle time, not a process.
        if pid != 0 {
            let name = if p.name.ptr.is_null() {
                "?".to_owned()
            } else {
                let s = unsafe { std::slice::from_raw_parts(p.name.ptr, p.name.len as usize / 2) };
                String::from_utf16_lossy(s)
            };
            let t_off = off + size_of::<Spi>();
            let t_count = p.threads as usize;
            let frozen = t_count > 0
                && t_off.saturating_add(t_count.saturating_mul(size_of::<Sti>())) <= total_bytes
                && unsafe {
                    let slice = std::slice::from_raw_parts(base.add(t_off).cast::<Sti>(), t_count);
                    // ThreadState 5 = Waiting, WaitReason 5 = Suspended.
                    slice.iter().all(|t| t.thread_state == 5 && t.wait_reason == 5)
                };
            out.push(RawProc {
                key: Key { pid, start: p.create as u64 },
                ppid: p.ppid as u32,
                name: name.into(),
                cpu_time: (p.user + p.kernel) as u64,
                mem: p.private_ws as u64,
                threads: p.threads,
                io: Some((p.read as u64, p.write as u64)),
                kernel: false,
                frozen,
            });
        }
        if p.next == 0 {
            break;
        }
        off += p.next as usize;
    }
    out
}

pub fn system() -> RawSystem {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Core {
        idle: i64,
        kernel: i64,
        user: i64,
        dpc: i64,
        interrupt: i64,
        count: u32,
    }
    let mut cores = [unsafe { zeroed::<Core>() }; 256];
    let mut got = 0;
    let st = unsafe {
        let len = size_of::<[Core; 256]>() as u32;
        NtQuerySystemInformation(8, cores.as_mut_ptr().cast(), len, &mut got)
    };
    let n = if st < 0 { 0 } else { (got as usize / size_of::<Core>()).min(cores.len()) };
    // Kernel time includes idle time.
    let cores = cores[..n]
        .iter()
        .map(|c| {
            let total = (c.kernel + c.user) as u64;
            (total.saturating_sub(c.idle as u64), total)
        })
        .collect();

    let mut mem: MEMORYSTATUSEX = unsafe { zeroed() };
    mem.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut mem) } == 0 {
        mem.ullTotalPhys = 0;
        mem.ullAvailPhys = 0;
    }

    let mut net = (0, 0);
    unsafe {
        let mut t: *mut MIB_IF_TABLE2 = null_mut();
        if GetIfTable2(&mut t) == 0 && !t.is_null() {
            let first = (&raw const (*t).Table).cast::<MIB_IF_ROW2>();
            for r in std::slice::from_raw_parts(first, (*t).NumEntries as usize) {
                // Bit 0 = physical card; otherwise the same traffic would be counted several times.
                if r.InterfaceAndOperStatusFlags._bitfield & 1 != 0 {
                    net.0 += r.InOctets;
                    net.1 += r.OutOctets;
                }
            }
            FreeMibTable(t.cast());
        }
    }
    RawSystem {
        cores,
        mem_used: mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys),
        mem_total: mem.ullTotalPhys,
        net,
    }
}

fn exe_path(h: &Owned) -> Option<String> {
    let mut buf = [0u16; 2048];
    let mut n = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(h.0, 0, buf.as_mut_ptr(), &mut n) };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
}

fn user_of(h: &Owned) -> Option<String> {
    unsafe {
        let mut tok = null_mut();
        if OpenProcessToken(h.0, TOKEN_QUERY, &mut tok) == 0 {
            return None;
        }
        let tok = Owned(tok);
        let mut buf = [0u64; 64];
        let mut n = 0;
        if GetTokenInformation(tok.0, TokenUser, buf.as_mut_ptr().cast(), 512, &mut n) == 0 {
            return None;
        }
        let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let (mut name, mut dom) = ([0u16; 256], [0u16; 256]);
        let (mut nn, mut dn, mut kind) = (256, 256, 0);
        let ok = LookupAccountSidW(
            null(),
            sid,
            name.as_mut_ptr(),
            &mut nn,
            dom.as_mut_ptr(),
            &mut dn,
            &mut kind,
        );
        (ok != 0).then(|| from_buf(&name))
    }
}

pub fn identity(p: &RawProc) -> Identity {
    let Some(h) = Owned::process(p.key.pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        let role = crate::roles::describe(&p.name, "").into();
        return Identity { role, ..Default::default() };
    };
    let exe = exe_path(&h).unwrap_or_default();
    let cmd = command_line(p.key.pid).unwrap_or_default();
    Identity {
        app: description(&exe).into(),
        role: crate::roles::describe(&p.name, &cmd).into(),
        user: user_of(&h).unwrap_or_default().into(),
        exe: exe.into(),
        cmd: cmd.into(),
    }
}

pub fn command_line(pid: u32) -> Option<String> {
    let h = Owned::process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut buf = vec![0u64; 8 * 1024 + 16];
    let mut n = 0;
    let len = (buf.len() * 8) as u32;
    let st = unsafe { NtQueryInformationProcess(h.0, 60, buf.as_mut_ptr().cast(), len, &mut n) };
    if st < 0 {
        return None;
    }
    let u = unsafe { &*buf.as_ptr().cast::<UnicodeString>() };
    if u.ptr.is_null() {
        return None;
    }
    let s = unsafe { std::slice::from_raw_parts(u.ptr, u.len as usize / 2) };
    Some(String::from_utf16_lossy(s))
}

/// Processes without which Windows crashes or closes the session.
pub fn is_critical(pid: u32, name: &str) -> bool {
    let vital = [
        "csrss.exe",
        "wininit.exe",
        "winlogon.exe",
        "services.exe",
        "lsass.exe",
        "smss.exe",
        "system",
        "registry",
        "secure system",
        "memory compression",
    ];
    pid <= 4 || vital.contains(&name.to_lowercase().as_str())
}

/// `_force` matters only on Linux: Windows has no polite stop for just any process.
pub fn kill(key: Key, _force: bool) -> Result<(), String> {
    let h = Owned::process(key.pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION)
        .ok_or_else(last_error)?;
    unsafe {
        let (mut c, mut e, mut k, mut u) = (zeroed::<FILETIME>(), zeroed(), zeroed(), zeroed());
        if GetProcessTimes(h.0, &mut c, &mut e, &mut k, &mut u) == 0 {
            return Err(last_error());
        }
        // The PID was reused meanwhile: we do not stop someone else.
        if ((c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64) != key.start {
            return Err("the process has already closed".into());
        }
        if TerminateProcess(h.0, 1) == 0 {
            return Err(last_error());
        }
    }
    Ok(())
}

pub fn disks() -> Vec<Disk> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask >> i & 1 == 1)
        .filter_map(|i| {
            let name = format!("{}:\\", (b'A' + i) as char);
            let w = wide(&name);
            // 3 = DRIVE_FIXED: network drives can block for tens of seconds.
            if unsafe { GetDriveTypeW(w.as_ptr()) } != 3 {
                return None;
            }
            let (mut avail, mut total, mut free) = (0, 0, 0);
            let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) };
            (ok != 0 && total > 0).then_some(Disk { name, total, free })
        })
        .collect()
}

fn tcp_state(s: u32) -> &'static str {
    match s {
        1 => "closed",
        2 => "listening",
        3 => "SYN sent",
        4 => "SYN received",
        5 => "connected",
        6 => "FIN-WAIT-1",
        7 => "FIN-WAIT-2",
        8 => "CLOSE-WAIT",
        9 => "CLOSING",
        10 => "LAST-ACK",
        11 => "TIME-WAIT",
        _ => "",
    }
}

fn port(p: u32) -> u16 {
    u16::from_be(p as u16)
}

/// Calls a table-type function and returns the rows.
fn table<T: Copy>(f: impl Fn(*mut c_void, *mut u32) -> u32) -> Vec<T> {
    let mut len = 64 * 1024u32;
    for _ in 0..8 {
        let mut buf = vec![0u64; len as usize / 8 + 1];
        let mut got = (buf.len() * 8) as u32;
        match f(buf.as_mut_ptr().cast(), &mut got) {
            0 => unsafe {
                // All the tables: a u32 count, then rows aligned to 4 bytes.
                let total_bytes = buf.len() * size_of::<u64>();
                let max_rows = total_bytes.saturating_sub(4) / size_of::<T>().max(1);
                let n = (*buf.as_ptr().cast::<u32>() as usize).min(max_rows);
                let rows = buf.as_ptr().cast::<u8>().add(4).cast::<T>();
                return (0..n).map(|i| rows.add(i).read_unaligned()).collect();
            },
            ERROR_INSUFFICIENT_BUFFER => len = got + 16 * 1024,
            _ => break,
        }
    }
    Vec::new()
}

pub fn connections() -> Vec<Conn> {
    const V4: u32 = 2;
    const V6: u32 = 23;
    let mut out = Vec::new();
    let v4 = |a: u32| Ipv4Addr::from(a.to_ne_bytes()).to_string();
    let v6 = |a: [u8; 16]| format!("[{}]", Ipv6Addr::from(a));
    let remote = |ip: String, p: u16, st: u32| {
        if st == 2 { String::new() } else { format!("{ip}:{p}") }
    };
    for r in table::<MIB_TCPROW_OWNER_PID>(|b, n| unsafe {
        GetExtendedTcpTable(b, n, 0, V4, TCP_TABLE_OWNER_PID_ALL, 0)
    }) {
        out.push(Conn {
            proto: "TCP",
            local: v4(r.dwLocalAddr),
            local_port: port(r.dwLocalPort),
            remote: remote(v4(r.dwRemoteAddr), port(r.dwRemotePort), r.dwState),
            state: tcp_state(r.dwState),
            pid: Some(r.dwOwningPid),
        });
    }
    for r in table::<MIB_TCP6ROW_OWNER_PID>(|b, n| unsafe {
        GetExtendedTcpTable(b, n, 0, V6, TCP_TABLE_OWNER_PID_ALL, 0)
    }) {
        out.push(Conn {
            proto: "TCP6",
            local: v6(r.ucLocalAddr),
            local_port: port(r.dwLocalPort),
            remote: remote(v6(r.ucRemoteAddr), port(r.dwRemotePort), r.dwState),
            state: tcp_state(r.dwState),
            pid: Some(r.dwOwningPid),
        });
    }
    for r in table::<MIB_UDPROW_OWNER_PID>(|b, n| unsafe {
        GetExtendedUdpTable(b, n, 0, V4, UDP_TABLE_OWNER_PID, 0)
    }) {
        out.push(Conn {
            proto: "UDP",
            local: v4(r.dwLocalAddr),
            local_port: port(r.dwLocalPort),
            remote: String::new(),
            state: "",
            pid: Some(r.dwOwningPid),
        });
    }
    for r in table::<MIB_UDP6ROW_OWNER_PID>(|b, n| unsafe {
        GetExtendedUdpTable(b, n, 0, V6, UDP_TABLE_OWNER_PID, 0)
    }) {
        out.push(Conn {
            proto: "UDP6",
            local: v6(r.ucLocalAddr),
            local_port: port(r.dwLocalPort),
            remote: String::new(),
            state: "",
            pid: Some(r.dwOwningPid),
        });
    }
    out
}

pub fn services() -> Result<Vec<Service>, String> {
    unsafe {
        let access = SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE;
        let scm = OpenSCManagerW(null(), null(), access);
        if scm.is_null() {
            return Err(last_error());
        }
        let mut buf: Vec<u64> = Vec::new();
        let (mut need, mut n) = (0, 0);
        loop {
            let mut resume = 0;
            let ok = EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                &mut need,
                &mut n,
                &mut resume,
                null(),
            );
            if ok != 0 {
                break;
            }
            let code = GetLastError();
            if code != ERROR_MORE_DATA {
                CloseServiceHandle(scm);
                return Err(win_error(code));
            }
            buf.resize(buf.len() + need as usize / 8 + 512, 0);
        }
        let first = buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>();
        let out = std::slice::from_raw_parts(first, n as usize)
            .iter()
            .map(|r| {
                let s = OpenServiceW(scm, r.lpServiceName, SERVICE_QUERY_CONFIG);
                let mut start = "?".to_owned();
                if !s.is_null() {
                    let mut cfg = [0u64; 1024];
                    let mut need = 0;
                    if QueryServiceConfigW(s, cfg.as_mut_ptr().cast(), 8192, &mut need) != 0 {
                        start = match (*cfg.as_ptr().cast::<QUERY_SERVICE_CONFIGW>()).dwStartType {
                            0 | 1 => "at boot",
                            2 => "automatic",
                            3 => "manual",
                            4 => "disabled",
                            _ => "?",
                        }
                        .into();
                    }
                    CloseServiceHandle(s);
                }
                Service {
                    name: from_ptr(r.lpServiceName),
                    title: from_ptr(r.lpDisplayName),
                    state: match r.ServiceStatusProcess.dwCurrentState {
                        1 => "stopped",
                        2 => "starting",
                        3 => "stopping",
                        4 => "running",
                        7 => "paused",
                        _ => "changing state",
                    }
                    .into(),
                    start,
                    pid: r.ServiceStatusProcess.dwProcessId,
                }
            })
            .collect();
        CloseServiceHandle(scm);
        Ok(out)
    }
}

/// All the values of a registry key: (name, type, data).
fn reg_values(root: HKEY, path: &str) -> Vec<(String, u32, Vec<u8>)> {
    let mut out = Vec::new();
    unsafe {
        let mut key = null_mut();
        if RegOpenKeyExW(root, wide(path).as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return out;
        }
        let mut name = vec![0u16; 16384];
        let mut data = vec![0u8; 64 * 1024];
        for i in 0.. {
            let (mut nn, mut dn, mut kind) = (name.len() as u32, data.len() as u32, 0);
            let r = RegEnumValueW(
                key,
                i,
                name.as_mut_ptr(),
                &mut nn,
                null(),
                &mut kind,
                data.as_mut_ptr(),
                &mut dn,
            );
            if r == ERROR_MORE_DATA {
                continue;
            }
            if r != 0 {
                break;
            }
            let name = String::from_utf16_lossy(&name[..nn as usize]);
            out.push((name, kind, data[..dn as usize].to_vec()));
        }
        RegCloseKey(key);
    }
    out
}

fn reg_text(data: &[u8]) -> String {
    let w: Vec<u16> = data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    from_buf(&w)
}

/// `%windir%\x` -> `C:\Windows\x`
fn expand(s: &str) -> String {
    let mut out = String::new();
    let mut parts = s.split('%');
    out.push_str(parts.next().unwrap_or_default());
    while let Some(name) = parts.next() {
        match (std::env::var(name), parts.next()) {
            (Ok(v), Some(rest)) => out.extend([v.as_str(), rest]),
            (_, Some(rest)) => out.extend(["%", name, "%", rest]),
            (_, None) => out.extend(["%", name]),
        }
    }
    out
}

/// The program a `.lnk` shortcut points to (the MS-SHLLINK format).
fn shortcut(path: &Path) -> Option<String> {
    let b = std::fs::read(path).ok()?;
    let u16_at = |i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize);
    let u32_at = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize);
    let flags = u32_at(0x14)?;
    let mut at = 0x4c;
    if flags & 1 != 0 {
        at += 2 + u16_at(at)?;
    }
    // Bit 2 = has LinkInfo; inside it, bit 1 = the path is on a local disk.
    if flags & 2 == 0 || u32_at(at + 8)? & 1 == 0 {
        return None;
    }
    let path = if u32_at(at + 4)? >= 0x24 {
        let from = at + u32_at(at + 0x1c)?;
        reg_text(b.get(from..)?.get(..1024).unwrap_or(b.get(from..)?))
    } else {
        let text = b.get(at + u32_at(at + 0x10)?..)?;
        let end = text.iter().position(|c| *c == 0)?;
        String::from_utf8_lossy(&text[..end]).into_owned()
    };
    (!path.is_empty()).then(|| format!("\"{path}\""))
}

pub fn startup() -> Vec<Startup> {
    const RUN: &str = r"Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\";
    // Task Manager marks disabling with an odd first byte.
    let approved = |root, sub: &str| -> HashMap<String, bool> {
        reg_values(root, &format!("{APPROVED}{sub}"))
            .into_iter()
            .map(|(n, _, d)| (n.to_lowercase(), d.first().is_none_or(|b| b & 1 == 0)))
            .collect()
    };
    let mut out = Vec::new();
    for (root, path, sub, source) in [
        (HKEY_CURRENT_USER, format!(r"Software\{RUN}"), "Run", "registry, user"),
        (HKEY_LOCAL_MACHINE, format!(r"Software\{RUN}"), "Run", "registry, everyone"),
        (
            HKEY_LOCAL_MACHINE,
            format!(r"Software\WOW6432Node\{RUN}"),
            "Run32",
            "registry, everyone (32-bit)",
        ),
    ] {
        let ok = approved(root, sub);
        for (name, kind, data) in reg_values(root, &path) {
            if kind == REG_SZ || kind == REG_EXPAND_SZ {
                let who = if root == HKEY_CURRENT_USER { "U" } else { "M" };
                out.push(Startup {
                    id: format!("{who}|{sub}|{name}"),
                    enabled: *ok.get(&name.to_lowercase()).unwrap_or(&true),
                    command: expand(&reg_text(&data)),
                    name,
                    source: source.into(),
                });
            }
        }
    }
    for (var, root, source) in [
        ("APPDATA", HKEY_CURRENT_USER, "Startup folder, user"),
        ("ProgramData", HKEY_LOCAL_MACHINE, "Startup folder, everyone"),
    ] {
        let Some(dir) = std::env::var_os(var) else { continue };
        let dir = PathBuf::from(dir).join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        let ok = approved(root, "StartupFolder");
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let who = if root == HKEY_CURRENT_USER { "U" } else { "M" };
            out.push(Startup {
                id: format!("{who}|StartupFolder|{name}"),
                enabled: *ok.get(&name.to_lowercase()).unwrap_or(&true),
                command: shortcut(&e.path()).unwrap_or_else(|| e.path().display().to_string()),
                name: name.strip_suffix(".lnk").unwrap_or(&name).to_owned(),
                source: source.into(),
            });
        }
    }
    out
}

const MAX_FILES: usize = 5000;

/// The files in a folder, without following links; `true` if the limit was reached.
fn walk(root: &Path) -> (Vec<PathBuf>, bool) {
    let (mut files, mut dirs) = (Vec::new(), vec![root.to_owned()]);
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => dirs.push(e.path()),
                Ok(t) if t.is_file() => files.push(e.path()),
                _ => {}
            }
            if files.len() >= MAX_FILES {
                return (files, true);
            }
        }
    }
    (files, false)
}

pub fn lockers(path: &Path) -> Result<LockReport, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    let (files, cut) = if meta.is_dir() { walk(&path) } else { (vec![path], false) };
    let mut seen = HashSet::new();
    let mut lockers = Vec::new();
    if !files.is_empty() {
        for r in restart_manager(&files)? {
            let pid = r.Process.dwProcessId;
            if seen.insert(pid) {
                let service = from_buf(&r.strServiceShortName);
                lockers.push(Locker {
                    pid,
                    name: from_buf(&r.strAppName),
                    how: if service.is_empty() {
                        "open file".into()
                    } else {
                        format!("service {service}")
                    },
                });
            }
        }
    }
    let note = if cut {
        Some(format!("Large folder: I checked only the first {MAX_FILES} files."))
    } else if meta.is_dir() {
        Some(
            "For folders the files inside are checked, not the programs that have the folder as \
            their current folder."
                .into(),
        )
    } else {
        None
    };
    Ok(LockReport { lockers, note })
}

fn restart_manager(files: &[PathBuf]) -> Result<Vec<RM_PROCESS_INFO>, String> {
    struct Session(u32);
    impl Drop for Session {
        fn drop(&mut self) {
            unsafe { RmEndSession(self.0) };
        }
    }
    let names: Vec<Vec<u16>> = files.iter().map(wide).collect();
    let ptrs: Vec<*const u16> = names.iter().map(|n| n.as_ptr()).collect();
    unsafe {
        let mut key = [0u16; 64];
        let mut h = 0;
        let r = RmStartSession(&mut h, 0, key.as_mut_ptr());
        if r != 0 {
            return Err(win_error(r));
        }
        let s = Session(h);
        let r = RmRegisterResources(s.0, ptrs.len() as u32, ptrs.as_ptr(), 0, null(), 0, null());
        if r != 0 {
            return Err(win_error(r));
        }
        let mut list: Vec<RM_PROCESS_INFO> = Vec::new();
        for _ in 0..10 {
            let (mut need, mut n, mut why) = (0, list.len() as u32, 0);
            match RmGetList(s.0, &mut need, &mut n, list.as_mut_ptr(), (&raw mut why).cast()) {
                0 => {
                    list.truncate(n as usize);
                    return Ok(list);
                }
                ERROR_MORE_DATA => list.resize(need as usize + 8, zeroed()),
                e => return Err(win_error(e)),
            }
            let _: u32 = why;
        }
        Err("the process list changes too fast, try again".into())
    }
}

/// Opens the program's folder, with the file selected.
pub fn reveal(exe: &str) {
    use std::os::windows::process::CommandExt;
    if exe.is_empty() || exe.contains(['"', '\0', '\r', '\n']) {
        return;
    }
    let arg = format!("/select,\"{exe}\"");
    let explorer = space::windir().join("explorer.exe");
    let _ = std::process::Command::new(explorer).raw_arg(arg).spawn();
}

/// The data folder when the one next to the program cannot be written.
pub fn fallback_data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Plainsight"))
}

pub fn elevated() -> bool {
    unsafe {
        let mut tok = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let tok = Owned(tok);
        let (mut e, mut n) = (0u32, 0);
        GetTokenInformation(tok.0, TokenElevation, (&raw mut e).cast(), 4, &mut n) != 0 && e != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_in_command() {
        let w = std::env::var("windir").unwrap();
        assert_eq!(expand(r"%windir%\a.exe /x"), format!(r"{w}\a.exe /x"));
        assert_eq!(expand("%does_not_exist% 100%"), "%does_not_exist% 100%");
    }

    /// Writes to the registry, so it runs only on request; deletes everything it writes.
    #[test]
    #[ignore]
    fn startup_switches() {
        const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
        let name = format!("PlainsightTest{}", std::process::id());
        let s = Startup {
            id: format!("U|Run|{name}"),
            name: name.clone(),
            command: String::new(),
            source: String::new(),
            enabled: true,
        };
        let first = || {
            let v = reg_values(HKEY_CURRENT_USER, KEY);
            v.iter().find(|v| v.0 == name).map(|v| v.2[0])
        };
        set_startup(&s, false).unwrap();
        let off = first();
        set_startup(&s, true).unwrap();
        let on = first();
        let (k, n) = (wide(KEY), wide(&name));
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr()) };
        assert_eq!((off, on, first()), (Some(3), Some(2), None));
        assert!(!autostart());
        set_autostart(true).unwrap();
        let on = autostart();
        set_autostart(false).unwrap();
        assert!(on && !autostart());
    }

    #[test]
    fn signatures_icons_and_folder() {
        let w = std::env::var("windir").unwrap();
        let sys = signature(&format!(r"{w}\System32\notepad.exe"));
        assert_eq!(sys.trust, Trust::Good, "{sys:?}");
        assert!(sys.signer.contains("Microsoft"), "{sys:?}");
        let me = std::env::current_exe().unwrap().display().to_string();
        assert_eq!(signature(&me).trust, Trust::None);
        let i = icon(&format!(r"{w}\explorer.exe")).unwrap();
        assert!(i.rgba.len() == 32 * 32 * 4 && i.rgba.iter().any(|b| *b != 0));
        let here = std::env::current_dir().unwrap().display().to_string();
        assert_eq!(cwd(std::process::id()).unwrap().to_lowercase(), here.to_lowercase());
    }
}
