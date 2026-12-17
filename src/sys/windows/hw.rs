//! Component state: disks, memory modules, the Windows error log.
use super::*;
use crate::health;
use windows_sys::Win32::{Storage::FileSystem::CreateFileW, System::IO::DeviceIoControl};

fn device(path: &str, access: u32) -> Option<Owned> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
    let p = wide(path);
    let h = unsafe { CreateFileW(p.as_ptr(), access, share, null(), OPEN_EXISTING, 0, null_mut()) };
    (h != INVALID_HANDLE_VALUE).then_some(Owned(h))
}

fn control(h: &Owned, code: u32, input: &[u8], out: usize) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; out];
    let mut n = 0;
    let ok = unsafe {
        DeviceIoControl(
            h.0,
            code,
            input.as_ptr().cast(),
            input.len() as u32,
            buf.as_mut_ptr().cast(),
            out as u32,
            &mut n,
            null_mut(),
        )
    };
    buf.truncate(n as usize);
    (ok != 0).then_some(buf)
}

const QUERY_PROPERTY: u32 = 0x002D_1400;
const GEOMETRY_EX: u32 = 0x0007_00A0;
const DEVICE_NUMBER: u32 = 0x002D_1080;
const SMART_READ: u32 = 0x0007_C088;

fn u32s(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 4).map_or(0, |v| u32::from_le_bytes(v.try_into().unwrap()))
}

/// STORAGE_PROPERTY_QUERY: the property, the query type (0 = standard), then the parameters.
fn property(h: &Owned, id: u32, extra: &[u32], out: usize) -> Option<Vec<u8>> {
    let mut q = u32s(&[id, 0]);
    q.extend(u32s(extra));
    q.resize(q.len().max(12), 0);
    control(h, QUERY_PROPERTY, &q, out)
}

/// The letters on each physical disk.
fn letters() -> HashMap<u32, String> {
    let mut out: HashMap<u32, String> = HashMap::new();
    for c in 'A'..='Z' {
        let root = wide(format!("{c}:\\"));
        // 2 = removable, 3 = fixed; the rest (network, CD) have no physical disk of ours.
        if !matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3) {
            continue;
        }
        let n = device(&format!(r"\\.\{c}:"), 0).and_then(|h| control(&h, DEVICE_NUMBER, &[], 12));
        if let Some(b) = n {
            let e = out.entry(u32_at(&b, 4)).or_default();
            e.push_str(&format!(" {c}:"));
        }
    }
    out
}

pub fn drives() -> Vec<Drive> {
    let letters = letters();
    (0..32u32).filter_map(|n| drive(n, letters.get(&n).map_or("", |s| s))).collect()
}

fn drive(n: u32, letters: &str) -> Option<Drive> {
    let path = format!(r"\\.\PhysicalDrive{n}");
    let h = device(&path, 0)?;
    let d = property(&h, 0, &[], 1024)?;
    let text = |at: usize| {
        let i = u32_at(&d, at) as usize;
        let s = d.get(i..).filter(|_| i > 0).unwrap_or_default();
        let end = s.iter().position(|c| *c == 0).unwrap_or(s.len());
        String::from_utf8_lossy(&s[..end]).trim().to_owned()
    };
    let bus = u32_at(&d, 28);
    // Property 7: does it have a moving read head?
    let spins = property(&h, 7, &[], 12).filter(|b| b.len() >= 9).map(|b| b[8] != 0);
    let kind = match (bus, spins) {
        (17, _) => "SSD NVMe",
        (7, _) => "USB",
        (12 | 13, _) => "memory card",
        (14 | 15, _) => "virtual disk",
        (_, Some(false)) => "SSD",
        (_, Some(true)) => "HDD",
        _ => "disk",
    };
    let size = control(&h, GEOMETRY_EX, &[], 256)
        .and_then(|b| Some(u64::from_le_bytes(b.get(24..32)?.try_into().ok()?)));
    let maker = text(12);
    let model = text(16);
    let mut out = Drive {
        name: format!("Disk {n}{letters}"),
        // Many SSDs put "NVMe" in place of the maker.
        model: if maker.is_empty() || maker == "NVMe" { model } else { format!("{maker} {model}") },
        kind: kind.into(),
        size: size.unwrap_or(0),
        ..Default::default()
    };
    if bus == 17 {
        // Page 2 of the NVMe log: protocol 3, type 2 (log), 512 bytes after the header.
        let ask = [3, 2, 2, 0, 40, 512, 0, 0, 0, 0];
        if let Some(b) = property(&h, 50, &ask, 8 + 40 + 512)
            && let Some(log) = b.get(8 + u32_at(&b, 8 + 16) as usize..)
        {
            health::nvme(&mut out, log);
        }
    } else if matches!(bus, 3 | 11) {
        out.hidden = true;
        if let Some(h) = device(&path, GENERIC_READ | GENERIC_WRITE)
            && let Some(b) = smart(&h, n)
        {
            out.hidden = false;
            health::ata(&mut out, &b);
        }
    }
    if out.temp.is_none()
        && let Some(b) = property(&h, 52, &[], 256)
        && u32_at(&b, 12) & 0xffff > 0
        && b.len() >= 28
    {
        // STORAGE_TEMPERATURE_INFO starts at 24: index, then temperature.
        let t = i16::from_le_bytes([b[26], b[27]]);
        out.temp = Some(t as f32).filter(|t| (1.0..120.0).contains(t));
    }
    Some(out)
}

/// The SMART table of a SATA disk (needs administrator).
fn smart(h: &Owned, n: u32) -> Option<Vec<u8>> {
    let mut q = u32s(&[512]);
    // The registers: function 0xD0 (read), the SMART signature 4F C2, command 0xB0.
    q.extend([0xd0, 1, 1, 0x4f, 0xc2, 0xa0, 0xb0, 0]);
    q.push(n as u8);
    q.resize(33, 0);
    let b = control(h, SMART_READ, &q, 16 + 512)?;
    (b.len() >= 16 + 362).then(|| b[16..].to_vec())
}

pub fn board() -> Board {
    let rsmb = u32::from_be_bytes(*b"RSMB");
    let mut buf = vec![0u8; unsafe { GetSystemFirmwareTable(rsmb, 0, null_mut(), 0) } as usize];
    unsafe { GetSystemFirmwareTable(rsmb, 0, buf.as_mut_ptr(), buf.len() as u32) };
    health::smbios(buf.get(8..).unwrap_or_default())
}

/// Keeps the current thread on a single core (supports >64 logical cores via processor groups).
pub fn pin(core: usize) {
    let group = (core / 64) as u16;
    let bit = core % 64;
    let mut ga: GROUP_AFFINITY = unsafe { zeroed() };
    ga.Group = group;
    ga.Mask = 1usize << bit;
    unsafe { SetThreadGroupAffinity(GetCurrentThread(), &ga, null_mut()) };
}

/// An event from the Windows log, as much as we need from the XML.
struct Event {
    source: String,
    id: u32,
    t: i64,
    xml: String,
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let s = s.split_once(a)?.1;
    Some(s.split_once(b)?.0)
}

fn parse_events(xml: &str) -> Vec<Event> {
    xml.split("<Event ")
        .skip(1)
        .filter_map(|e| {
            let id = between(e, "<EventID", "</EventID>")?.rsplit('>').next()?.parse().ok()?;
            let t = between(e, "SystemTime='", "'")?;
            let t = chrono::DateTime::parse_from_rfc3339(t).ok()?.timestamp();
            let source = between(e, "Provider Name='", "'")?.to_owned();
            Some(Event { source, id, t, xml: e.to_owned() })
        })
        .collect()
}

fn events(query: &str, max: u32) -> Vec<Event> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(system32("wevtutil.exe"))
        .args(["qe", "System", "/rd:true", "/f:xml"])
        .arg(format!("/c:{max}"))
        .arg(format!("/q:{query}"))
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    out.map(|o| parse_events(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

/// What an event says; `None` when it is not about hardware.
fn meaning(e: &Event) -> Option<String> {
    let disk = || {
        let n = between(&e.xml, r"\Harddisk", r"\").or(between(&e.xml, r"\Harddisk", "<"));
        n.map_or("a disk".into(), |n| format!("disk {n} (its number at that time)"))
    };
    Some(match (e.source.as_str(), e.id) {
        ("Microsoft-Windows-WHEA-Logger", _) => {
            "Error reported by the processor, memory or motherboard (WHEA)".into()
        }
        ("disk", 7) => format!("Bad sector on {}", disk()),
        ("disk", 11) => format!("Controller or cable error at {}", disk()),
        ("disk", 51) => {
            format!(
                "Write error on {}; on a USB stick it appears when it is pulled out while in use",
                disk()
            )
        }
        ("disk", 153) => format!("Retried operation on {}", disk()),
        ("Ntfs" | "Microsoft-Windows-Ntfs", 55) => "Damaged file system".into(),
        ("Microsoft-Windows-Kernel-Power", 41) => {
            match between(&e.xml, "'BugcheckCode'>", "<").unwrap_or("0") {
                "0" => "Sudden shutdown: power cut, freeze or held power button".into(),
                _ => "Restart after a blue screen".into(),
            }
        }
        ("Microsoft-Windows-MemoryDiagnostics-Results", 1101 | 1201) => {
            "Windows memory test: no errors".into()
        }
        ("Microsoft-Windows-MemoryDiagnostics-Results", 1102 | 1202) => {
            "Windows memory test FOUND ERRORS".into()
        }
        _ => return None,
    })
}

fn group(events: &[Event]) -> Vec<HwEvent> {
    let mut out: Vec<HwEvent> = Vec::new();
    for e in events {
        let Some(what) = meaning(e) else { continue };
        match out.iter_mut().find(|h| h.what == what) {
            Some(h) => (h.t, h.count) = (h.t.max(e.t), h.count + 1),
            None => out.push(HwEvent { t: e.t, what, count: 1 }),
        }
    }
    out.sort_by_key(|h| std::cmp::Reverse(h.t));
    out
}

/// The hardware problems of the last 90 days.
pub fn hw_events() -> Vec<HwEvent> {
    let who = "(Provider[@Name='Microsoft-Windows-WHEA-Logger'] and Level<=3) or \
        (Provider[@Name='disk'] and Level<=3) or ((Provider[@Name='Ntfs'] or \
        Provider[@Name='Microsoft-Windows-Ntfs']) and EventID=55) or \
        (Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41) or \
        Provider[@Name='Microsoft-Windows-MemoryDiagnostics-Results']";
    let days = 90u64 * 86_400_000;
    group(&events(
        &format!("*[System[({who}) and TimeCreated[timediff(@SystemTime) <= {days}]]]"),
        500,
    ))
}

/// The battery level cannot be read; it only shows when the clock has gone astray.
pub fn clock_battery() -> ClockBattery {
    let q = "*[System[Provider[@Name='Microsoft-Windows-Kernel-General'] and EventID=1]]";
    clock_verdict(&events(q, 300))
}

fn clock_verdict(list: &[Event]) -> ClockBattery {
    let jump = |e: &&Event| {
        let ms = between(&e.xml, "'TimeDeltaInMs'>", "<").and_then(|v| v.parse::<i64>().ok());
        ms.is_some_and(|v| v.abs() > 86_400_000)
    };
    const LIMIT: &str = "Windows cannot read the battery level; the exact value, if the board \
        measures it, is in the BIOS under Hardware Monitor (VBAT, normally above 2.9 V).";
    match list.iter().find(jump) {
        Some(e) => {
            let day = chrono::DateTime::from_timestamp(e.t, 0)
                .map(|d| d.format("%d.%m.%Y").to_string())
                .unwrap_or_default();
            ClockBattery {
                ok: Some(false),
                text: format!(
                    "The clock jumped by more than a day on {day}: this usually means a worn \
                        battery (CR2032). {LIMIT}"
                ),
            }
        }
        None => ClockBattery {
            ok: None,
            text: format!("No sign that the clock has lost the date. {LIMIT}"),
        },
    }
}

/// Sensors beyond those on the Performance page: on Windows they need a driver.
pub fn sensors() -> Vec<(String, String)> {
    vec![]
}

/// The full test, done by Windows at restart; it asks first.
pub fn full_memory_test() -> Result<(), String> {
    open_url(&system32("mdsched.exe").display().to_string());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = "<Event xmlns='x'><System><Provider Name='disk'/><EventID Qualifiers='32772'>51</EventID><TimeCreated SystemTime='2026-10-23T06:06:19.9478334Z'/></System><EventData><Data>\\Device\\Harddisk1\\DR2</Data></EventData></Event>\
        <Event xmlns='x'><System><Provider Name='Microsoft-Windows-Kernel-General' Guid='{a}'/><EventID>1</EventID><TimeCreated SystemTime='2026-10-25T01:00:00.0096776Z'/></System><EventData><Data Name='TimeDeltaInMs'>-99000000</Data></EventData></Event>\
        <Event xmlns='x'><System><Provider Name='disk'/><EventID Qualifiers='32772'>51</EventID><TimeCreated SystemTime='2026-10-24T06:06:19Z'/></System><EventData><Data>\\Device\\Harddisk1\\DR2</Data></EventData></Event>";

    #[test]
    fn events_and_clock() {
        let v = parse_events(XML);
        assert_eq!(v.iter().map(|e| e.id).collect::<Vec<_>>(), [51, 1, 51]);
        let g = group(&v);
        assert_eq!((g.len(), g[0].count), (1, 2));
        assert!(g[0].what.contains("disk 1") && g[0].t == v[2].t);
        assert_eq!(clock_verdict(&v).ok, Some(false));
        assert_eq!(clock_verdict(&v[..1]).ok, None);
    }

    #[test]
    fn disks_and_memory_are_visible() {
        let d = drives();
        assert!(d.iter().any(|d| d.size > 1 << 30 && !d.model.is_empty()), "{d:?}");
        assert!(board().modules.iter().any(|m| m.size > 0));
    }
}
