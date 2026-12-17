//! Everything a process holds open: files, folders and libraries.
//!
//! Some handles (busy pipes) block forever whoever asks them anything.
//! That is why the questions are asked by a helper process, which we can close.
use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Command, Stdio},
    sync::mpsc::channel,
    time::Duration,
};
use windows_sys::Win32::System::ProcessStatus::*;

pub const HELPER: &str = "--handles";

/// PROCESS_HANDLE_TABLE_ENTRY_INFO
#[repr(C)]
#[derive(Clone, Copy)]
struct Entry {
    handle: usize,
    count: usize,
    pointers: usize,
    access: u32,
    kind: u32,
    attributes: u32,
    reserved: u32,
}

/// The handles of a process, by value.
fn list(h: HANDLE) -> Vec<Entry> {
    let mut buf = vec![0u64; 16 * 1024];
    loop {
        let len = (buf.len() * 8) as u32;
        let mut need = 0;
        let st =
            unsafe { NtQueryInformationProcess(h, 51, buf.as_mut_ptr().cast(), len, &mut need) };
        if st == INFO_LENGTH_MISMATCH && buf.len() < 64 * 1024 * 1024 {
            buf.resize((need as usize / 8 + 1024).max(buf.len() * 2), 0);
            continue;
        }
        if st < 0 {
            return vec![];
        }
        let total_bytes = buf.len().saturating_sub(2) * size_of::<u64>();
        let max_entries = total_bytes / size_of::<Entry>().max(1);
        let count = (buf[0] as usize).min(max_entries);
        let first = unsafe { buf.as_ptr().add(2) }.cast::<Entry>();
        let mut v = unsafe { std::slice::from_raw_parts(first, count) }.to_vec();
        v.sort_by_key(|e| e.handle);
        return v;
    }
}

/// Runs in the helper process: `--handles <pid> <after>`.
pub fn helper(args: &[String]) {
    let n = |i: usize| args.get(i).and_then(|a| a.parse::<usize>().ok()).unwrap_or(0);
    let (pid, after) = (n(0) as u32, n(1));
    let mut out = std::io::stdout().lock();
    let Some(h) = Owned::process(pid, PROCESS_QUERY_INFORMATION | PROCESS_DUP_HANDLE) else {
        let _ = writeln!(out, "X");
        return;
    };
    // The number of the "file" type differs between versions: we learn it from a file of our own.
    let Ok(mine) = std::env::current_exe().and_then(std::fs::File::open) else { return };
    let me = unsafe { GetCurrentProcess() };
    let own = mine.as_raw_handle() as usize;
    let Some(kind) = list(me).iter().find(|e| e.handle == own).map(|e| e.kind) else { return };
    for e in list(h.0).into_iter().filter(|e| e.kind == kind && e.handle > after) {
        let mut copy = null_mut();
        let ok = unsafe {
            DuplicateHandle(h.0, e.handle as HANDLE, me, &mut copy, 0, 0, DUPLICATE_SAME_ACCESS)
        };
        if ok == 0 {
            continue;
        }
        let copy = Owned(copy);
        // Announced beforehand: if we block, the parent knows what to skip.
        if writeln!(out, "H{}", e.handle).and_then(|_| out.flush()).is_err() {
            return;
        }
        if unsafe { GetFileType(copy.0) } != FILE_TYPE_DISK {
            continue;
        }
        let mut buf = vec![0u16; 4096];
        let n = unsafe { GetFinalPathNameByHandleW(copy.0, buf.as_mut_ptr(), 4096, 0) } as usize;
        if n == 0 || n >= buf.len() {
            continue;
        }
        let path = String::from_utf16_lossy(&buf[..n]);
        let path = match path.strip_prefix(r"\\?\UNC\") {
            Some(p) => format!(r"\\{p}"),
            None => path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned(),
        };
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { zeroed() };
        unsafe { GetFileInformationByHandle(copy.0, &mut info) };
        let dir = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        let _ = writeln!(out, "{}{path}", if dir { 'D' } else { 'F' });
    }
    let _ = writeln!(out, "E");
}

/// `None` if the process does not let us look.
fn files(pid: u32) -> Option<Vec<OpenItem>> {
    let mut out = Vec::new();
    let mut after = 0usize;
    // Each block costs a restart; past this many we stop with what we have.
    for _ in 0..40 {
        let mut child = Command::new(std::env::current_exe().ok()?)
            .args([HELPER, &pid.to_string(), &after.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .ok()?;
        let pipe = child.stdout.take()?;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(pipe).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        let (mut moved, mut end, mut refused) = (false, false, false);
        while !end
            && let Ok(l) = rx.recv_timeout(Duration::from_millis(if moved { 600 } else { 4000 }))
        {
            let Some(rest) = l.get(1..) else { continue };
            match l.as_bytes()[0] {
                b'H' => (after, moved) = (rest.parse().unwrap_or(after), true),
                b'F' => out.push(OpenItem { pid, kind: "file", path: rest.into() }),
                b'D' => out.push(OpenItem { pid, kind: "folder", path: rest.into() }),
                b'X' => (end, refused) = (true, true),
                b'E' => end = true,
                _ => {}
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        if refused || (!end && !moved && out.is_empty()) {
            return None;
        }
        if end || !moved {
            break;
        }
    }
    Some(out)
}

fn modules(pid: u32) -> Vec<OpenItem> {
    let Some(h) = Owned::process(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ) else {
        return vec![];
    };
    let mut mods = vec![null_mut(); 2048];
    let mut need = 0;
    let size = (mods.len() * 8) as u32;
    let all = LIST_MODULES_ALL;
    if unsafe { K32EnumProcessModulesEx(h.0, mods.as_mut_ptr(), size, &mut need, all) } == 0 {
        return vec![];
    }
    mods.truncate(need as usize / 8);
    mods.into_iter()
        .filter_map(|m| {
            let mut buf = [0u16; 1024];
            let n = unsafe { K32GetModuleFileNameExW(h.0, m, buf.as_mut_ptr(), 1024) };
            let path = from_buf(&buf);
            (n > 0).then_some(OpenItem { pid, kind: "library", path })
        })
        .collect()
}

/// What the given processes have open and how many of them cannot be checked.
pub fn open_items(pids: &[u32]) -> (Vec<OpenItem>, usize) {
    let mut out = Vec::new();
    let mut hidden = 0;
    for part in pids.chunks(8) {
        std::thread::scope(|s| {
            let jobs: Vec<_> =
                part.iter().map(|&p| s.spawn(move || (files(p), modules(p)))).collect();
            for j in jobs {
                let Ok((f, m)) = j.join() else { continue };
                hidden += f.is_none() as usize;
                out.extend(f.unwrap_or_default());
                out.extend(m);
            }
        });
    }
    out.sort();
    out.dedup();
    (out, hidden)
}
