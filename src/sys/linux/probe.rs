//! Detailed readings from /proc and /sys; NVIDIA through the driver library, if present.
use super::*;
use std::{
    ffi::{CStr, c_char, c_void},
    time::Instant,
};

fn num(p: impl AsRef<Path>) -> Option<u64> {
    read(p)?.trim().parse().ok()
}

fn text(p: impl AsRef<Path>) -> String {
    read(p).unwrap_or_default().trim().to_owned()
}

fn dir(p: impl AsRef<Path>) -> Vec<PathBuf> {
    fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect()
}

pub struct Probe {
    cpu: CpuInfo,
    last: Instant,
    /// Cumulative counters: read, written, busy time, operations, response time.
    disks: HashMap<String, [u64; 5]>,
    nets: HashMap<String, (u64, u64)>,
    cards: Vec<Card>,
    /// (PID, client, engine) -> nanoseconds
    engines: HashMap<(u32, String, String), u64>,
    nvidia: Option<Nvml>,
}

struct Card {
    dev: PathBuf,
    pci: String,
    name: String,
    dedicated: bool,
}

impl Probe {
    pub fn new() -> Self {
        let info = read("/proc/cpuinfo").unwrap_or_default();
        let get = |k: &str| {
            info.lines().find(|l| l.starts_with(k)).and_then(|l| Some(l.split_once(':')?.1.trim()))
        };
        let mut ids = HashSet::new();
        for c in dir("/sys/devices/system/cpu") {
            let id = (num(c.join("topology/physical_package_id")), num(c.join("topology/core_id")));
            if id.1.is_some() {
                ids.insert(id);
            }
        }
        let base = num("/sys/devices/system/cpu/cpu0/cpufreq/base_frequency")
            .or_else(|| num("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq"));
        let mut p = Self {
            cpu: CpuInfo {
                name: get("model name").or(get("Model")).unwrap_or("Processor").to_owned(),
                // In containers /sys may be missing.
                cores: match ids.len() {
                    0 => std::thread::available_parallelism().map_or(1, |n| n.get() as u32),
                    n => n as u32,
                },
                base_mhz: base.unwrap_or(0) as u32 / 1000,
                ..Default::default()
            },
            last: Instant::now(),
            disks: HashMap::new(),
            nets: HashMap::new(),
            cards: cards(),
            engines: HashMap::new(),
            nvidia: Nvml::open(),
        };
        p.read();
        p
    }

    pub fn read(&mut self) -> (Detail, GpuProcs) {
        let dt = self.last.elapsed().as_secs_f64().max(0.05);
        self.last = Instant::now();
        let mut cpu = self.cpu.clone();
        let freq: Vec<u64> = dir("/sys/devices/system/cpu")
            .iter()
            .filter_map(|c| num(c.join("cpufreq/scaling_cur_freq")))
            .collect();
        cpu.mhz = if freq.is_empty() {
            // Virtual machines: no cpufreq, but with the frequency in cpuinfo.
            let info = read("/proc/cpuinfo").unwrap_or_default();
            let v = info.lines().find(|l| l.starts_with("cpu MHz"));
            v.and_then(|l| l.split_once(':')?.1.trim().parse::<f32>().ok()).unwrap_or(0.0) as u32
        } else {
            (freq.iter().sum::<u64>() / freq.len() as u64 / 1000) as u32
        };
        cpu.temp = hwmon(
            &["coretemp", "k10temp", "zenpower", "cpu_thermal"],
            Path::new("/sys/class/hwmon"),
        );
        cpu.core_temps = core_temps();
        cpu.handles = text("/proc/sys/fs/file-nr")
            .split_whitespace()
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        cpu.uptime =
            text("/proc/uptime").split('.').next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let mem = read("/proc/meminfo").unwrap_or_default();
        let kb = |k: &str| {
            mem.lines()
                .find_map(|l| l.strip_prefix(k))
                .and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok())
                .unwrap_or(0)
                * 1024
        };
        let (gpus, procs) = self.gpus(dt);
        let detail = Detail {
            cpu,
            mem: MemInfo {
                cached: kb("Cached:") + kb("Buffers:"),
                commit: kb("Committed_AS:"),
                commit_limit: kb("CommitLimit:"),
                pools: (kb("SReclaimable:"), kb("SUnreclaim:")),
                swap: (kb("SwapTotal:").saturating_sub(kb("SwapFree:")), kb("SwapTotal:")),
            },
            disks: self.disks(dt),
            nets: self.nets(dt),
            gpus,
        };
        (detail, procs)
    }

    fn disks(&mut self, dt: f64) -> Vec<DiskIo> {
        let mut out = Vec::new();
        for l in read("/proc/diskstats").unwrap_or_default().lines() {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 13 {
                continue;
            }
            let name = f[2];
            // Only whole physical disks: partitions and loops would double the figures.
            if !Path::new("/sys/block").join(name).join("device").exists() {
                continue;
            }
            let n = |i: usize| f[i].parse::<u64>().unwrap_or(0);
            let now = [n(5) * 512, n(9) * 512, n(12), n(3) + n(7), n(6) + n(10)];
            let was = self.disks.insert(name.to_owned(), now).unwrap_or(now);
            let d: Vec<f64> =
                now.iter().zip(was).map(|(a, b)| a.saturating_sub(b) as f64).collect();
            let model = text(format!("/sys/block/{name}/device/model"));
            out.push(DiskIo {
                name: format!("{name} {model}").trim().to_owned(),
                read: d[0] / dt,
                write: d[1] / dt,
                active: (d[2] / dt / 10.0).min(100.0) as f32,
                latency_ms: if d[3] > 0.0 { (d[4] / d[3]) as f32 } else { 0.0 },
            });
        }
        out
    }

    fn nets(&mut self, dt: f64) -> Vec<Net> {
        let ips = addresses();
        let mut out = Vec::new();
        for l in read("/proc/net/dev").unwrap_or_default().lines().skip(2) {
            let Some((name, rest)) = l.split_once(':') else { continue };
            let name = name.trim();
            let sys = Path::new("/sys/class/net").join(name);
            let ip = ips.get(name).cloned().unwrap_or_default();
            if name == "lo" || (!sys.join("device").exists() && ip.is_empty()) {
                continue;
            }
            let v: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            let now = (*v.first().unwrap_or(&0), *v.get(8).unwrap_or(&0));
            let was = self.nets.insert(name.to_owned(), now).unwrap_or(now);
            let wifi = sys.join("wireless").exists();
            out.push(Net {
                name: name.to_owned(),
                desc: if wifi { "Wi-Fi" } else { "" }.into(),
                ip,
                rx: now.0.saturating_sub(was.0) as f64 / dt,
                tx: now.1.saturating_sub(was.1) as f64 / dt,
                // -1 when the cable is unplugged
                link: num(sys.join("speed")).unwrap_or(0) * 1_000_000,
            });
        }
        out
    }

    fn gpus(&mut self, dt: f64) -> (Vec<Gpu>, GpuProcs) {
        let mut procs = GpuProcs::new();
        let mut per_card: HashMap<String, HashMap<String, f32>> = HashMap::new();
        if !self.cards.is_empty() {
            let mut next = HashMap::new();
            for (pid, c) in
                pids().into_iter().flat_map(|p| clients(p).into_iter().map(move |c| (p, c)))
            {
                let e = procs.entry(pid).or_default();
                e.1 += c.mem;
                for (engine, ns) in c.engines {
                    let key = (pid, c.id.clone(), engine.clone());
                    let was = self.engines.get(&key).copied().unwrap_or(ns);
                    let pct = (ns.saturating_sub(was) as f64 / dt / 1e7).min(100.0) as f32;
                    e.0 = e.0.max(pct);
                    *per_card.entry(c.pci.clone()).or_default().entry(engine).or_default() += pct;
                    next.insert(key, ns);
                }
            }
            self.engines = next;
        }
        let mut out: Vec<Gpu> = self
            .cards
            .iter()
            .map(|c| {
                let mut engines: Vec<(String, f32)> = per_card
                    .remove(&c.pci)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(k, v)| (engine_name(&k).to_owned(), v.min(100.0)))
                    .collect();
                engines.sort_by(|a, b| a.0.cmp(&b.0));
                // amdgpu gives the percentage directly; for Intel we add it up from the visible processes.
                let seen = engines.iter().map(|e| e.1).reduce(f32::max);
                let pair = |u: &str, t: &str| Some((num(c.dev.join(u))?, num(c.dev.join(t))?));
                let hw = c.dev.join("hwmon");
                let power = dir(&hw).iter().find_map(|h| num(h.join("power1_average")));
                Gpu {
                    name: c.name.clone(),
                    dedicated: c.dedicated,
                    usage: num(c.dev.join("gpu_busy_percent")).map(|v| v as f32).or(seen),
                    engines,
                    vram: pair("mem_info_vram_used", "mem_info_vram_total"),
                    shared: pair("mem_info_gtt_used", "mem_info_gtt_total"),
                    temp: hwmon(&[], &hw),
                    fan: dir(&hw).iter().find_map(|h| num(h.join("fan1_input"))).map(|v| v as u32),
                    watts: power.map(|p| p as f32 / 1e6),
                }
            })
            .collect();
        if let Some(n) = &self.nvidia {
            out.extend(n.read(&mut procs));
        }
        (out, procs)
    }
}

impl Default for Probe {
    fn default() -> Self {
        Self::new()
    }
}

/// Core temperatures, in order; only the Intel driver gives them.
fn core_temps() -> Vec<f32> {
    let mut v: Vec<(u32, f32)> = Vec::new();
    for h in dir("/sys/class/hwmon").into_iter().filter(|h| text(h.join("name")) == "coretemp") {
        for f in dir(&h) {
            let n = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let Some(base) = n.strip_suffix("_label") else { continue };
            let core = text(&f).strip_prefix("Core ").and_then(|c| c.trim().parse().ok());
            let temp = num(h.join(format!("{base}_input")));
            v.extend(core.zip(temp).map(|(c, t)| (c, t as f32 / 1000.0)));
        }
    }
    v.sort_by_key(|c| c.0);
    v.into_iter().map(|c| c.1).collect()
}

/// The first temperature of a sensor with one of the given names (empty = any).
fn hwmon(names: &[&str], at: &Path) -> Option<f32> {
    dir(at)
        .into_iter()
        .filter(|h| names.is_empty() || names.contains(&text(h.join("name")).as_str()))
        .find_map(|h| num(h.join("temp1_input")))
        .map(|t| t as f32 / 1000.0)
}

fn engine_name(k: &str) -> &str {
    match k {
        "gfx" | "render" | "rcs" => "3D",
        "dec" | "video" | "vcs" => "Video decoding",
        "enc" => "Video encoding",
        "video-enhance" | "vecs" => "Video processing",
        "copy" | "dma" | "bcs" => "Copying",
        "compute" | "ccs" => "Compute",
        k => k,
    }
}

fn cards() -> Vec<Card> {
    let mut out: Vec<Card> = dir("/sys/class/drm")
        .into_iter()
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            n.strip_prefix("card").is_some_and(|r| r.chars().all(|c| c.is_ascii_digit()))
        })
        .filter_map(|p| {
            let dev = fs::canonicalize(p.join("device")).ok()?;
            let vendor = text(dev.join("vendor"));
            let driver = fs::read_link(dev.join("driver")).ok();
            let driver =
                driver.as_deref().and_then(Path::file_name)?.to_string_lossy().into_owned();
            let brand = match vendor.as_str() {
                "0x1002" => "AMD",
                "0x8086" => "Intel",
                // Cards with the nvidia driver are read through NVML.
                "0x10de" if driver == "nvidia" => return None,
                "0x10de" => "NVIDIA",
                _ => "Graphics card",
            };
            let id = text(dev.join("device"));
            let model = pci_name(&vendor, &id).unwrap_or_else(|| format!("{brand} {id}"));
            let vram = num(dev.join("mem_info_vram_total")).unwrap_or(0);
            let arc = model.to_lowercase().contains("arc ");
            Some(Card {
                pci: dev.file_name()?.to_string_lossy().into_owned(),
                dedicated: arc || crate::roles::gpu_is_dedicated(&model, vram),
                name: model,
                dev,
            })
        })
        .collect();
    out.sort_by(|a, b| a.pci.cmp(&b.pci));
    out
}

/// The card name from the `pci.ids` database, if the system has it.
fn pci_name(vendor: &str, device: &str) -> Option<String> {
    let t = [
        "/usr/share/hwdata/pci.ids",
        "/usr/share/misc/pci.ids",
        "/run/current-system/sw/share/hwdata/pci.ids",
    ]
    .iter()
    .find_map(read)?;
    let (v, d) = (vendor.strip_prefix("0x")?, device.strip_prefix("0x")?);
    let mut lines = t.lines().skip_while(|l| !l.starts_with(v));
    let brand = lines.next()?.get(4..)?.trim().split([' ', ',']).next()?.to_owned();
    let name = lines
        .take_while(|l| l.starts_with('\t') || l.starts_with('#'))
        .find_map(|l| l.strip_prefix('\t')?.strip_prefix(d))?
        .trim();
    // "Raptor Lake-S GT1 [UHD Graphics 770]": the commercial name is in the brackets.
    let nice = name.split_once('[').map_or(name, |(_, r)| r.trim_end_matches(']'));
    Some(format!("{brand} {nice}"))
}

#[derive(Debug, Default, PartialEq)]
struct Client {
    pci: String,
    id: String,
    mem: u64,
    engines: Vec<(String, u64)>,
}

/// The video contexts of a process; those of other users are visible only as root.
fn clients(pid: u32) -> Vec<Client> {
    let mut out: Vec<Client> = Vec::new();
    for fd in fs::read_dir(format!("/proc/{pid}/fd")).into_iter().flatten().flatten() {
        if !fs::read_link(fd.path()).is_ok_and(|t| t.starts_with("/dev/dri")) {
            continue;
        }
        let Some(n) = fd.file_name().to_str().map(str::to_owned) else { continue };
        let info = read(format!("/proc/{pid}/fdinfo/{n}")).unwrap_or_default();
        // The same context appears on several descriptors.
        if let Some(c) = fdinfo(&info)
            && !out.iter().any(|o| o.id == c.id && o.pci == c.pci)
        {
            out.push(c);
        }
    }
    out
}

fn fdinfo(t: &str) -> Option<Client> {
    let mut c = Client::default();
    for l in t.lines() {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.trim();
        let first = || v.split_whitespace().next().and_then(|x| x.parse::<u64>().ok());
        if k == "drm-pdev" {
            c.pci = v.to_owned();
        } else if k == "drm-client-id" {
            c.id = v.to_owned();
        } else if k.starts_with("drm-resident-") || k == "drm-memory-vram" {
            c.mem += first().unwrap_or(0) * if v.ends_with("MiB") { 1 << 20 } else { 1024 };
        } else if let Some(e) = k.strip_prefix("drm-engine-")
            && !e.starts_with("capacity")
            && let Some(ns) = first()
        {
            c.engines.push((e.to_owned(), ns));
        }
    }
    (!c.id.is_empty()).then_some(c)
}

fn addresses() -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    unsafe {
        let mut first = std::ptr::null_mut();
        if libc::getifaddrs(&mut first) != 0 {
            return out;
        }
        let mut at = first;
        while !at.is_null() {
            let a = &*at;
            at = a.ifa_next;
            if a.ifa_addr.is_null() {
                continue;
            }
            let name = CStr::from_ptr(a.ifa_name).to_string_lossy().into_owned();
            match (*a.ifa_addr).sa_family as i32 {
                libc::AF_INET => {
                    let s = (*a.ifa_addr.cast::<libc::sockaddr_in>()).sin_addr.s_addr;
                    let ip = std::net::Ipv4Addr::from(s.to_ne_bytes());
                    out.insert(name, ip.to_string());
                }
                libc::AF_INET6 => {
                    let s = (*a.ifa_addr.cast::<libc::sockaddr_in6>()).sin6_addr.s6_addr;
                    out.entry(name).or_insert_with(|| std::net::Ipv6Addr::from(s).to_string());
                }
                _ => {}
            }
        }
        libc::freeifaddrs(first);
    }
    out
}

/// The NVIDIA driver library, opened only if it is installed.
struct Nvml {
    lib: *mut c_void,
    initialized: bool,
    devices: Vec<(*mut c_void, String)>,
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            if self.initialized
                && let Some(shutdown) = self.sym::<extern "C" fn() -> i32>(c"nvmlShutdown")
            {
                shutdown();
            }
            if !self.lib.is_null() {
                libc::dlclose(self.lib);
            }
        }
    }
}

// The library can be used from any thread.
unsafe impl Send for Nvml {}

/// nvmlProcessInfo_t (the _v3 variant)
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvProc {
    pid: u32,
    mem: u64,
    gi: u32,
    ci: u32,
}

impl Nvml {
    unsafe fn sym<F: Copy>(&self, name: &CStr) -> Option<F> {
        unsafe {
            let p = libc::dlsym(self.lib, name.as_ptr());
            (!p.is_null()).then(|| std::mem::transmute_copy::<*mut c_void, F>(&p))
        }
    }

    fn open() -> Option<Self> {
        // On NixOS the driver is in /run/opengl-driver.
        let names = [c"libnvidia-ml.so.1", c"/run/opengl-driver/lib/libnvidia-ml.so.1"];
        unsafe {
            let lib = names
                .iter()
                .map(|n| libc::dlopen(n.as_ptr(), libc::RTLD_LAZY))
                .find(|l| !l.is_null())?;
            let mut n = Self { lib, initialized: false, devices: vec![] };
            let init: extern "C" fn() -> i32 = n.sym(c"nvmlInit_v2")?;
            let count: extern "C" fn(*mut u32) -> i32 = n.sym(c"nvmlDeviceGetCount_v2")?;
            let get: extern "C" fn(u32, *mut *mut c_void) -> i32 =
                n.sym(c"nvmlDeviceGetHandleByIndex_v2")?;
            let name: extern "C" fn(*mut c_void, *mut c_char, u32) -> i32 =
                n.sym(c"nvmlDeviceGetName")?;
            let mut total = 0;
            if init() != 0 {
                return None;
            }
            n.initialized = true;
            if count(&mut total) != 0 {
                return None;
            }
            for i in 0..total {
                let mut d = std::ptr::null_mut();
                let mut buf = [0 as c_char; 96];
                if get(i, &mut d) == 0 {
                    name(d, buf.as_mut_ptr(), 96);
                    let text = CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned();
                    n.devices.push((d, text));
                }
            }
            (!n.devices.is_empty()).then_some(n)
        }
    }

    fn read(&self, procs: &mut GpuProcs) -> Vec<Gpu> {
        type One = extern "C" fn(*mut c_void, *mut u32) -> i32;
        type Temp = extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
        type Util = extern "C" fn(*mut c_void, *mut [u32; 2]) -> i32;
        type Mem = extern "C" fn(*mut c_void, *mut [u64; 3]) -> i32;
        type Codec = extern "C" fn(*mut c_void, *mut u32, *mut u32) -> i32;
        type Procs = extern "C" fn(*mut c_void, *mut u32, *mut NvProc) -> i32;
        self.devices
            .iter()
            .map(|(d, name)| unsafe {
                let one = |f: &CStr| {
                    let mut v = 0;
                    self.sym::<One>(f).filter(|f| f(*d, &mut v) == 0).map(|_| v)
                };
                let codec = |f: &CStr| {
                    let (mut v, mut t) = (0, 0);
                    self.sym::<Codec>(f).filter(|f| f(*d, &mut v, &mut t) == 0).map(|_| v as f32)
                };
                let (mut util, mut mem, mut temp) = ([0; 2], [0; 3], 0);
                let util = self
                    .sym::<Util>(c"nvmlDeviceGetUtilizationRates")
                    .filter(|f| f(*d, &mut util) == 0)
                    .map(|_| util[0] as f32);
                let vram = self
                    .sym::<Mem>(c"nvmlDeviceGetMemoryInfo")
                    .filter(|f| f(*d, &mut mem) == 0)
                    .map(|_| (mem[2], mem[0]));
                let temp = self
                    .sym::<Temp>(c"nvmlDeviceGetTemperature")
                    .filter(|f| f(*d, 0, &mut temp) == 0)
                    .map(|_| temp as f32);
                for f in [
                    c"nvmlDeviceGetGraphicsRunningProcesses_v3",
                    c"nvmlDeviceGetComputeRunningProcesses_v3",
                ] {
                    let mut list = [NvProc::default(); 256];
                    let mut n = 256;
                    if let Some(f) = self.sym::<Procs>(f)
                        && f(*d, &mut n, list.as_mut_ptr()) == 0
                    {
                        for p in list.iter().take(n as usize).filter(|p| p.mem != u64::MAX) {
                            let e = procs.entry(p.pid).or_default();
                            e.1 = e.1.max(p.mem);
                        }
                    }
                }
                let engines = [
                    ("3D", util),
                    ("Video decoding", codec(c"nvmlDeviceGetDecoderUtilization")),
                    ("Video encoding", codec(c"nvmlDeviceGetEncoderUtilization")),
                ];
                Gpu {
                    name: name.clone(),
                    dedicated: true,
                    usage: util,
                    engines: engines
                        .into_iter()
                        .filter_map(|(k, v)| Some((k.into(), v?)))
                        .collect(),
                    vram,
                    shared: None,
                    temp,
                    fan: None,
                    watts: one(c"nvmlDeviceGetPowerUsage").map(|v| v as f32 / 1000.0),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_video_context() {
        let t = "pos:\t0\ndrm-driver:\tamdgpu\ndrm-pdev:\t0000:03:00.0\ndrm-client-id:\t7\ndrm-memory-vram:\t2048 \
            KiB\ndrm-engine-gfx:\t1000 ns\ndrm-engine-capacity-gfx:\t1";
        let c = fdinfo(t).unwrap();
        assert_eq!((c.pci.as_str(), c.id.as_str(), c.mem), ("0000:03:00.0", "7", 2 << 20));
        assert_eq!(c.engines, [("gfx".to_owned(), 1000)]);
        assert_eq!(fdinfo("pos: 0"), None);
    }
}
