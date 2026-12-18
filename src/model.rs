//! Types shared by all platforms.
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};

/// The identity of a process. The PID alone gets reused; the pair does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub pid: u32,
    pub start: u64,
}

/// What the operating system gives, with cumulative counters.
#[derive(Clone, Debug)]
pub struct RawProc {
    pub key: Key,
    pub ppid: u32,
    pub name: Arc<str>,
    /// Cumulative CPU time, in units of 100 ns.
    pub cpu_time: u64,
    /// Private memory, in bytes.
    pub mem: u64,
    pub threads: u32,
    /// Bytes read and written; `None` when the system does not let us see them.
    pub io: Option<(u64, u64)>,
    pub kernel: bool,
    pub frozen: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RawSystem {
    /// (busy, total) for each core, cumulative.
    pub cores: Vec<(u64, u64)>,
    pub mem_used: u64,
    pub mem_total: u64,
    /// Bytes (received, sent) on the network cards, cumulative.
    pub net: (u64, u64),
}

/// What does not change while the process lives.
#[derive(Clone, Debug, Default)]
pub struct Identity {
    pub exe: Arc<str>,
    pub user: Arc<str>,
    /// The human-friendly name ("Brave Browser"); empty if the program does not give it.
    pub app: Arc<str>,
    /// What the process does ("Network", "Web page", "Script: vite"); can be empty.
    pub role: Arc<str>,
    pub cmd: Arc<str>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Group {
    App,
    #[default]
    Background,
    System,
}

#[derive(Clone, Debug)]
pub struct Proc {
    pub key: Key,
    pub ppid: u32,
    pub name: Arc<str>,
    /// Percentage of the whole processor (100 = all cores).
    pub cpu: f32,
    /// The average of the last half minute.
    pub cpu_avg: f32,
    pub mem: u64,
    pub threads: u32,
    /// Bytes per second, read + write.
    pub io: Option<f64>,
    /// Bytes per second (received, sent) over the network; `None` = cannot be known.
    pub net: Option<(f64, f64)>,
    pub kernel: bool,
    pub frozen: bool,
    pub id: Identity,
    pub group: Group,
    /// The title of the main window, if it has one.
    pub title: Option<Arc<str>>,
    /// Percentage of the graphics card the process uses most.
    pub gpu: f32,
    pub gpu_mem: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub seq: u64,
    pub procs: Vec<Proc>,
    pub sys: SysPoint,
    pub cores: Vec<f32>,
    pub detail: Arc<Detail>,
    pub windows: Vec<Win>,
}

/// An open window. Several can belong to the same process.
#[derive(Clone, Debug)]
pub struct Win {
    pub id: u64,
    /// The PID that holds it.
    pub host: u32,
    /// The folder open in it, for editors; otherwise the title.
    pub name: Arc<str>,
    pub title: Arc<str>,
    /// False when it is deduced from logs, so it cannot be brought to the front.
    pub real: bool,
    /// The subprocesses that work only for it, when they can be known.
    pub members: Vec<u32>,
}

/// Detailed readings per component; gaps mean the system does not give them.
#[derive(Clone, Debug, Default)]
pub struct Detail {
    pub cpu: CpuInfo,
    pub mem: MemInfo,
    pub disks: Vec<DiskIo>,
    pub nets: Vec<Net>,
    pub gpus: Vec<Gpu>,
}

#[derive(Clone, Debug, Default)]
pub struct CpuInfo {
    pub name: String,
    pub cores: u32,
    pub base_mhz: u32,
    pub mhz: u32,
    pub temp: Option<f32>,
    /// The temperature of each physical core, when it can be read.
    pub core_temps: Vec<f32>,
    pub watts: Option<f32>,
    /// The processor lowered its own speed to avoid overheating.
    pub hot: bool,
    pub handles: u64,
    /// Seconds since the computer started.
    pub uptime: u64,
}

/// A reading of the processor sensors.
#[derive(Clone, Debug, Default)]
pub struct Heat {
    pub temp: f32,
    pub watts: Option<f32>,
    pub hot: bool,
    pub cores: Vec<f32>,
}

/// Can something that needs higher rights be read?
#[derive(Clone, Debug, PartialEq)]
pub enum Access {
    Fine,
    /// It can be enabled.
    Missing,
    Problem(String),
    Impossible,
}

#[derive(Clone, Debug, Default)]
pub struct MemInfo {
    pub cached: u64,
    pub commit: u64,
    pub commit_limit: u64,
    /// Kernel memory: (paged, nonpaged).
    pub pools: (u64, u64),
    /// (used, total)
    pub swap: (u64, u64),
}

#[derive(Clone, Debug, Default)]
pub struct DiskIo {
    pub name: String,
    pub read: f64,
    pub write: f64,
    /// The percentage of time it had work to do.
    pub active: f32,
    pub latency_ms: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Net {
    pub name: String,
    pub desc: String,
    pub ip: String,
    pub rx: f64,
    pub tx: f64,
    /// Link speed, in bits per second.
    pub link: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Gpu {
    pub name: String,
    pub dedicated: bool,
    pub usage: Option<f32>,
    pub engines: Vec<(String, f32)>,
    /// (used, total) on the card, and borrowed from the computer's memory.
    pub vram: Option<(u64, u64)>,
    pub shared: Option<(u64, u64)>,
    pub temp: Option<f32>,
    pub fan: Option<u32>,
    pub watts: Option<f32>,
}

/// PID -> bytes (received, sent), cumulative.
pub type NetProcs = HashMap<u32, (u64, u64)>;

/// PID -> (percentage, video memory).
pub type GpuProcs = HashMap<u32, (f32, u64)>;

#[derive(Clone, Copy, Debug, Default)]
pub struct SysPoint {
    /// The processor temperature; 0 = unknown.
    pub temp: f32,
    pub gpu: f32,
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub io: f64,
    pub net_rx: f64,
    pub net_tx: f64,
}

#[derive(Clone, Debug)]
pub struct Disk {
    pub name: String,
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Debug)]
pub struct Conn {
    pub proto: &'static str,
    pub local: String,
    pub local_port: u16,
    pub remote: String,
    pub state: &'static str,
    /// `None` when the process belongs to another user and we cannot find it.
    pub pid: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Service {
    pub name: String,
    pub title: String,
    pub state: String,
    pub start: String,
    pub pid: u32,
}

#[derive(Clone, Debug)]
pub struct Startup {
    /// How `sys::set_startup` finds it again.
    pub id: String,
    pub name: String,
    pub command: String,
    pub source: String,
    pub enabled: bool,
}

#[derive(Clone, Debug)]
pub struct Locker {
    pub pid: u32,
    pub name: String,
    pub how: String,
}

#[derive(Clone, Debug, Default)]
pub struct LockReport {
    pub lockers: Vec<Locker>,
    /// Limits of the search that the user must know about.
    pub note: Option<String>,
}

/// Something held open by a program.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OpenItem {
    pub pid: u32,
    pub kind: &'static str,
    pub path: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trust {
    /// A valid signature (Windows) or a file from a package (Linux).
    Good,
    None,
    /// The signature exists but does not verify: modified file or untrusted certificate.
    Bad,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Default)]
pub struct Signature {
    pub trust: Trust,
    pub signer: String,
}

/// A physical disk; gaps mean it cannot be read.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Drive {
    pub name: String,
    pub model: String,
    pub kind: String,
    pub size: u64,
    pub temp: Option<f32>,
    /// How much of its life has been used, in percent.
    pub wear: Option<u8>,
    pub hours: Option<u64>,
    pub written: Option<u64>,
    /// (remaining, minimum allowed), in percent
    pub spare: Option<(u8, u8)>,
    pub media_errors: Option<u64>,
    pub unsafe_stops: Option<u64>,
    pub reallocated: Option<u64>,
    pub pending: Option<u64>,
    pub failing: Option<bool>,
    /// It would tell more to an administrator.
    pub hidden: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Board {
    pub system: String,
    pub board: String,
    pub bios: String,
    pub ecc: bool,
    pub modules: Vec<Module>,
}

#[derive(Clone, Debug, Default)]
pub struct Module {
    pub slot: String,
    pub size: u64,
    pub kind: String,
    /// The module speed and the one it runs at now, in MT/s.
    pub speed: u16,
    pub now: u16,
    pub maker: String,
    pub part: String,
}

/// A hardware problem found in the system log, with its last date.
#[derive(Clone, Debug, PartialEq)]
pub struct HwEvent {
    pub t: i64,
    pub what: String,
    pub count: u32,
}

/// The state of the motherboard battery: `None` = cannot be known.
#[derive(Clone, Debug, Default)]
pub struct ClockBattery {
    pub ok: Option<bool>,
    pub text: String,
}

pub struct Image {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

/// "1 file", "2 files", "3 processes".
pub fn count(n: impl std::fmt::Display, one: &str) -> String {
    let end = match () {
        _ if n.to_string() == "1" => "",
        _ if one.ends_with('s') => "es",
        _ => "s",
    };
    format!("{n} {one}{end}")
}

pub fn bytes(n: f64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let (mut v, mut u) = (n, 0);
    while v >= 1000.0 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 || v >= 100.0 {
        format!("{v:.0} {}", units[u])
    } else {
        format!("{v:.1} {}", units[u])
    }
}
