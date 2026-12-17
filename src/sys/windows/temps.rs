//! The processor temperature, through the PawnIO driver.
//! The driver only answers an administrator, so a small service placed in Program Files reads it;
//! the window gets only the figures from it, in a memory it cannot write.
use super::{service::*, *};
use crate::update;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::IO::DeviceIoControl;

pub(super) const SERVICE: Small = Small {
    name: "PlainsightTemperatures",
    flag: "--serviciu-temperaturi",
    exe: "temperaturi.exe",
    title: "Plainsight - temperatures",
    about: "Reads the processor temperature for Plainsight.",
    run: serve,
};
const MAP: &str = r"Global\PlainsightTemperatures";

const SETUP_URL: &str =
    "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe";
/// Of version 2.2.0; the same as in Microsoft's winget catalog.
const SETUP_SHA: &str = "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032";

// --- the driver -------------------------------------------------------------------------

const LOAD: u32 = (41394 << 16) | (0x821 << 2);
const EXECUTE: u32 = (41394 << 16) | (0x841 << 2);

struct Driver(Owned);

impl Driver {
    /// The error is a Windows code.
    fn open(module: &[u8]) -> Result<Self, u32> {
        unsafe {
            let h = CreateFileW(
                wide(r"\\?\GLOBALROOT\Device\PawnIO").as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            if h == INVALID_HANDLE_VALUE {
                return Err(GetLastError());
            }
            let d = Driver(Owned(h));
            let (p, n) = (module.as_ptr().cast(), module.len() as u32);
            if DeviceIoControl(h, LOAD, p, n, null_mut(), 0, &mut 0, null_mut()) == 0 {
                return Err(GetLastError());
            }
            Ok(d)
        }
    }

    /// Used only with the module's read functions.
    fn read(&self, function: &str, at: u64) -> Option<u64> {
        let input = request(function, at);
        let (mut out, mut n) = (0u64, 0u32);
        let ok = unsafe {
            let (p, o) = (input.as_ptr().cast(), (&raw mut out).cast());
            DeviceIoControl(self.0.0, EXECUTE, p, 40, o, 8, &mut n, null_mut())
        };
        (ok != 0 && n == 8).then_some(out)
    }

    fn msr(&self, n: u64) -> Option<u64> {
        self.read("ioctl_read_msr", n)
    }
}

/// The function name on 32 bytes, then the argument.
fn request(function: &str, at: u64) -> [u8; 40] {
    let mut b = [0; 40];
    b[..function.len()].copy_from_slice(function.as_bytes());
    b[32..].copy_from_slice(&at.to_le_bytes());
    b
}

// --- the reading ------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Maker {
    Intel,
    Amd,
}

impl Maker {
    fn get() -> Option<Self> {
        let reg = reg_values(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
        match reg_text(&reg.iter().find(|v| v.0 == "VendorIdentifier")?.2).trim() {
            "GenuineIntel" => Some(Maker::Intel),
            "AuthenticAMD" => Some(Maker::Amd),
            _ => None,
        }
    }
    fn module(self) -> &'static [u8] {
        match self {
            Maker::Intel => include_bytes!("../../../assets/pawnio/IntelMSR.bin"),
            Maker::Amd => include_bytes!("../../../assets/pawnio/AMDFamily17.bin"),
        }
    }
}

/// IA32_THERM_STATUS: how many degrees remain to the limit; bit 31 = good reading.
fn intel_temp(status: u64, limit: f32) -> Option<f32> {
    ((status >> 31) & 1 == 1).then_some(limit - ((status >> 16) & 0x7f) as f32)
}

fn intel_limit(target: u64) -> Option<f32> {
    let t = ((target >> 16) & 0xff) as f32;
    (50.0..=130.0).contains(&t).then_some(t)
}

/// SMN 0x59800, as in the Linux k10temp driver.
fn amd_temp(v: u64) -> Option<f32> {
    let shifted = (v >> 19) & 1 == 1 || (v >> 16) & 3 == 3;
    let t = ((v >> 21) & 0x7ff) as f32 * 0.125 - if shifted { 49.0 } else { 0.0 };
    (v != 0 && (1.0..=150.0).contains(&t)).then_some(t)
}

/// The energy is a 32-bit counter that wraps around to zero.
fn watts(before: u64, now: u64, unit: u64, secs: f64) -> f32 {
    let used = (now as u32).wrapping_sub(before as u32) as f64;
    (used / (1u64 << ((unit >> 8) & 0x1f)) as f64 / secs.max(0.001)) as f32
}

/// One thread from each physical core.
fn one_per_core() -> Vec<GROUP_AFFINITY> {
    let mut out = Vec::new();
    unsafe {
        let mut len = 0;
        GetLogicalProcessorInformationEx(RelationProcessorCore, null_mut(), &mut len);
        let mut buf = vec![0u64; len as usize / 8 + 1];
        let first = buf.as_mut_ptr().cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
        if GetLogicalProcessorInformationEx(RelationProcessorCore, first, &mut len) != 0 {
            let mut off = 0;
            while off < len as usize {
                let p = first.byte_add(off);
                let mut g = (*p).Anonymous.Processor.GroupMask[0];
                g.Mask &= g.Mask.wrapping_neg();
                out.push(g);
                off += (*p).Size.max(8) as usize;
            }
        }
    }
    out
}

struct Meter {
    driver: Driver,
    maker: Maker,
    cores: Vec<GROUP_AFFINITY>,
    energy: Option<(Instant, u64)>,
}

impl Meter {
    fn read(&mut self) -> Option<Heat> {
        let d = &self.driver;
        let mut out = Heat::default();
        let (unit, energy) = match self.maker {
            Maker::Intel => {
                let limit = intel_limit(d.msr(0x1a2)?)?;
                let package = d.msr(0x1b1)?;
                out.temp = intel_temp(package, limit)?;
                out.hot = package & 1 == 1;
                let mut home: GROUP_AFFINITY = unsafe { zeroed() };
                for (i, c) in self.cores.iter().enumerate() {
                    let was = if i == 0 { &raw mut home } else { null_mut() };
                    // A core's register can be read only from that core.
                    if unsafe { SetThreadGroupAffinity(GetCurrentThread(), c, was) } != 0 {
                        out.cores.extend(d.msr(0x19c).and_then(|v| intel_temp(v, limit)));
                    }
                }
                if home.Mask != 0 {
                    unsafe { SetThreadGroupAffinity(GetCurrentThread(), &home, null_mut()) };
                }
                (d.msr(0x606), d.msr(0x611))
            }
            Maker::Amd => {
                out.temp = amd_temp(with_pci(|| d.read("ioctl_read_smn", 0x59800))?)?;
                (d.msr(0xc001_0299), d.msr(0xc001_029b))
            }
        };
        if let (Some(u), Some(e)) = (unit, energy) {
            let now = Instant::now();
            if let Some((t, b)) = self.energy.replace((now, e)) {
                out.watts = Some(watts(b, e, u, (now - t).as_secs_f64())).filter(|w| *w < 2000.0);
            }
        }
        Some(out)
    }
}

/// Programs of this kind take turns at the PCI registers through the same mutex.
fn with_pci<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
    unsafe {
        let name = wide(r"Global\Access_PCI");
        let h = with_rights("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;AU)", |s| {
            CreateMutexW(s, 0, name.as_ptr())
        })?;
        if h.is_null() {
            return None;
        }
        let h = Owned(h);
        if !matches!(WaitForSingleObject(h.0, 500), WAIT_OBJECT_0 | WAIT_ABANDONED) {
            return None;
        }
        let r = f();
        ReleaseMutex(h.0);
        r
    }
}

// --- what gets published ----------------------------------------------------------------

const VERSION: u32 = 1;
const MAX: usize = 128;
/// The code for: the driver works, but the processor says nothing.
const SILENT: u32 = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy)]
struct Table {
    temp: f32,
    /// Negative = unknown.
    watts: f32,
    hot: u32,
    n: u32,
    cores: [f32; MAX],
}

impl From<&Heat> for Table {
    fn from(h: &Heat) -> Self {
        let mut cores = [0.0; MAX];
        cores.iter_mut().zip(&h.cores).for_each(|(a, b)| *a = *b);
        let n = h.cores.len().min(MAX) as u32;
        Self { temp: h.temp, watts: h.watts.unwrap_or(-1.0), hot: h.hot as u32, n, cores }
    }
}

impl From<Table> for Heat {
    fn from(t: Table) -> Self {
        Heat {
            temp: t.temp,
            watts: (t.watts >= 0.0).then_some(t.watts),
            hot: t.hot != 0,
            cores: t.cores[..(t.n as usize).min(MAX)].to_vec(),
        }
    }
}

static SEEN: Reader<Table> = Reader::new(MAP, VERSION);

/// The last reading of the service; `Err` = the driver's error code.
fn latest() -> Option<Result<Heat, u32>> {
    Some(SEEN.latest()?.map(Heat::from))
}

/// Made-up figures, so the pages can be seen without the driver; not in the final build.
#[cfg(debug_assertions)]
fn pretend() -> Option<Heat> {
    std::env::var_os("PLAINSIGHT_TEST_TEMPS")?;
    let t = chrono::Utc::now().timestamp_millis().rem_euclid(60000) as f32 / 60000.0
        * std::f32::consts::TAU;
    let cores = (0..24).map(|i| 55.0 + 12.0 * (t + i as f32).sin()).collect();
    Some(Heat { temp: 62.0 + 9.0 * t.sin(), watts: Some(88.0), hot: false, cores })
}

pub(super) fn heat() -> Option<Heat> {
    #[cfg(debug_assertions)]
    if let Some(h) = pretend() {
        return Some(h);
    }
    latest()?.ok()
}

pub fn heat_state() -> Access {
    #[cfg(debug_assertions)]
    if pretend().is_some() {
        return Access::Fine;
    }
    match latest() {
        Some(Ok(_)) => Access::Fine,
        Some(Err(SILENT)) => Access::Problem("the processor does not tell its temperature".into()),
        Some(Err(e)) => Access::Problem(format!("the driver does not respond: {}", win_error(e))),
        None if SERVICE.exists() => {
            Access::Problem("the service is installed but not running".into())
        }
        None if Maker::get().is_none() => Access::Impossible,
        None => Access::Missing,
    }
}

// --- the service ------------------------------------------------------------------------

fn serve() {
    let Some(view) = View::<Table>::create(MAP) else { return };
    let mut meter: Result<Meter, u32> = Err(0);
    let mut silent = 0;
    loop {
        if meter.is_err() {
            meter = match Maker::get() {
                None => Err(SILENT),
                Some(maker) => Driver::open(maker.module()).map(|driver| Meter {
                    driver,
                    maker,
                    cores: one_per_core(),
                    energy: None,
                }),
            };
        }
        let now = chrono::Utc::now().timestamp();
        match &mut meter {
            Err(e) => view.put(VERSION, Err(*e), now),
            Ok(m) => match m.read() {
                Some(h) => {
                    silent = 0;
                    view.put(VERSION, Ok(&Table::from(&h)), now);
                }
                // A failed reading is skipped; several in a row mean it does not work.
                None => {
                    silent += 1;
                    if silent > 3 {
                        view.put(VERSION, Err(SILENT), now);
                    }
                }
            },
        }
        if pause(Duration::from_secs(if meter.is_ok() { 2 } else { 10 })) {
            return;
        }
    }
}

// --- installation (administrator process) -----------------------------------------------

/// `true` = it asks for a computer restart.
fn setup(exe: &Path, what: &str) -> Result<bool, String> {
    // Checked here, in the folder only the administrator writes to.
    if update::sha256(exe)? != SETUP_SHA {
        let _ = std::fs::remove_file(exe);
        return Err("the downloaded driver is not the expected one; I did not start it".into());
    }
    let s = std::process::Command::new(exe).args([what, "-silent"]).status();
    match s.map_err(|e| e.to_string())?.code() {
        Some(0) => Ok(false),
        Some(3010) => Ok(true),
        c => Err(format!("the driver installer stopped with code {}", c.unwrap_or(-1))),
    }
}

pub fn temps_install() -> Result<(), String> {
    let maker = Maker::get().ok_or("the processor is not Intel or AMD")?;
    let dir = home()?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut restart = false;
    if Driver::open(maker.module()).is_err() {
        // It stays here for uninstalling; if it is missing, another program installed the driver.
        let exe = dir.join("PawnIO_setup.exe");
        update::download(SETUP_URL, &exe, 60)?;
        restart = setup(&exe, "-install")?;
    }
    if SERVICE.install(|| heat().is_some())? {
        return Ok(());
    }
    Err(match heat_state() {
        _ if restart => "The driver is installed but only works after the computer restarts".into(),
        Access::Problem(e) => e,
        _ => "the service gave no reading".into(),
    })
}

pub fn temps_remove() -> Result<(), String> {
    let exe = home()?.join("PawnIO_setup.exe");
    let _ = hidden("sc.exe", &["stop", SERVICE.name]);
    // If the driver is not removed, the installer stays for another try.
    if exe.exists() {
        setup(&exe, "-uninstall")?;
        std::fs::remove_file(&exe).map_err(|e| e.to_string())?;
    }
    SERVICE.remove()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processor_figures() {
        assert_eq!(intel_limit(100 << 16), Some(100.0));
        assert_eq!(intel_limit(0), None);
        assert_eq!(intel_temp((1 << 31) | (58 << 16), 100.0), Some(42.0));
        assert_eq!(intel_temp(58 << 16, 100.0), None, "invalid reading");
        assert_eq!(amd_temp(400 << 21), Some(50.0));
        assert_eq!(amd_temp((800 << 21) | (1 << 19)), Some(51.0));
        assert_eq!(amd_temp(0), None);
        // 2^14 pulses per joule; the counter passes through zero.
        let unit = 14 << 8;
        assert_eq!(watts(0, 16384 * 100, unit, 2.0), 50.0);
        assert_eq!(watts(u32::MAX as u64 - 16383, 16384, unit, 1.0), 2.0);
    }

    #[test]
    fn driver_request() {
        let r = request("ioctl_read_msr", 0x1a2);
        assert_eq!(&r[..15], b"ioctl_read_msr\0");
        assert_eq!(r[32..34], [0xa2, 1]);
        assert_eq!((LOAD, EXECUTE), (0xa1b2_2084, 0xa1b2_2104));
        assert!(!one_per_core().is_empty() && Maker::get().is_some());
    }

    #[test]
    fn figures_pass_through_memory() {
        let h = Heat { temp: 51.5, watts: None, hot: true, cores: vec![50.0, 51.5] };
        let g = Heat::from(Table::from(&h));
        assert_eq!((g.temp, g.watts, g.hot, g.cores), (51.5, None, true, h.cores));
        let many = Heat { cores: vec![1.0; MAX + 9], ..Default::default() };
        assert_eq!(Heat::from(Table::from(&many)).cores.len(), MAX);
    }
}
