//! Detailed readings: frequency, disks, network and graphics cards (the Windows PDH counters).
use super::*;
use windows_sys::Win32::System::{Performance::*, ProcessStatus::*};

type Counter = PDH_HCOUNTER;

/// The same counters that Task Manager reads.
pub struct Probe {
    query: PDH_HQUERY,
    ready: bool,
    cpu_perf: Counter,
    disk: [Counter; 4],
    gpu_engine: Counter,
    gpu_mem: [Counter; 2],
    gpu_proc_mem: [Counter; 2],
    cpu: CpuInfo,
    adapters: Vec<Adapter>,
    nets: HashMap<u64, (u64, u64)>,
    last: std::time::Instant,
}

// PDH handles are not tied to the thread that created them.
unsafe impl Send for Probe {}

struct Adapter {
    luid: LUID,
    /// How it appears in the counter names.
    tag: String,
    name: String,
    vram: u64,
    shared: u64,
    dedicated: bool,
}

impl Probe {
    pub fn new() -> Self {
        let mut query = null_mut();
        unsafe { PdhOpenQueryW(null(), 0, &mut query) };
        let add = |path: &str| {
            let mut c = null_mut();
            unsafe { PdhAddEnglishCounterW(query, wide(path).as_ptr(), 0, &mut c) };
            c
        };
        let mut p = Self {
            query,
            ready: false,
            cpu_perf: add(r"\Processor Information(_Total)\% Processor Performance"),
            disk: [
                add(r"\PhysicalDisk(*)\Disk Read Bytes/sec"),
                add(r"\PhysicalDisk(*)\Disk Write Bytes/sec"),
                add(r"\PhysicalDisk(*)\% Idle Time"),
                add(r"\PhysicalDisk(*)\Avg. Disk sec/Transfer"),
            ],
            gpu_engine: add(r"\GPU Engine(*)\Utilization Percentage"),
            gpu_mem: [
                add(r"\GPU Adapter Memory(*)\Dedicated Usage"),
                add(r"\GPU Adapter Memory(*)\Shared Usage"),
            ],
            gpu_proc_mem: [
                add(r"\GPU Process Memory(*)\Dedicated Usage"),
                add(r"\GPU Process Memory(*)\Shared Usage"),
            ],
            cpu: cpu_info(),
            adapters: adapters(),
            nets: HashMap::new(),
            last: std::time::Instant::now(),
        };
        // Speeds need two readings; this is the first.
        unsafe { PdhCollectQueryData(p.query) };
        p.nets();
        p
    }

    pub fn read(&mut self) -> (Detail, GpuProcs) {
        // Two readings back to back would give meaningless speeds.
        if self.last.elapsed().as_millis() < 100 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        self.ready = unsafe { PdhCollectQueryData(self.query) } == 0;
        let nets = self.nets();
        let mut perf: PERFORMANCE_INFORMATION = unsafe { zeroed() };
        unsafe { K32GetPerformanceInfo(&mut perf, size_of::<PERFORMANCE_INFORMATION>() as u32) };
        let page = perf.PageSize as u64;
        let mut cpu = self.cpu.clone();
        let speed = self.values(self.cpu_perf).first().map_or(0.0, |v| v.1);
        cpu.mhz = (cpu.base_mhz as f64 * speed / 100.0) as u32;
        if let Some(h) = heat() {
            (cpu.temp, cpu.watts, cpu.hot) = (Some(h.temp), h.watts, h.hot);
            cpu.core_temps = h.cores;
        }
        cpu.handles = perf.HandleCount as u64;
        cpu.uptime = unsafe { GetTickCount64() } / 1000;
        let (gpus, procs) = self.gpus();
        let detail = Detail {
            cpu,
            mem: MemInfo {
                cached: perf.SystemCache as u64 * page,
                commit: perf.CommitTotal as u64 * page,
                commit_limit: perf.CommitLimit as u64 * page,
                pools: (perf.KernelPaged as u64 * page, perf.KernelNonpaged as u64 * page),
                swap: (0, 0),
            },
            disks: self.disks(),
            nets,
            gpus,
        };
        (detail, procs)
    }

    /// (instance, value) for all instances of a counter.
    fn values(&self, c: Counter) -> Vec<(String, f64)> {
        // 0x8000 = PDH_FMT_NOCAP100: PDH otherwise cuts off the turbo frequency.
        const FORMAT: u32 = PDH_FMT_DOUBLE | 0x8000;
        if !self.ready || c.is_null() {
            return vec![];
        }
        let mut buf: Vec<u64> = Vec::new();
        for _ in 0..4 {
            let (mut len, mut n) = ((buf.len() * 8) as u32, 0);
            let st = unsafe {
                let p = if buf.is_empty() { null_mut() } else { buf.as_mut_ptr().cast() };
                PdhGetFormattedCounterArrayW(c, FORMAT, &mut len, &mut n, p)
            };
            if st == PDH_MORE_DATA {
                buf.resize(len as usize / 8 + 256, 0);
                continue;
            }
            if st != 0 || buf.is_empty() {
                return vec![];
            }
            let first = buf.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let items = unsafe { std::slice::from_raw_parts(first, n as usize) };
            return items
                .iter()
                .filter(|i| i.FmtValue.CStatus <= 1)
                .map(|i| unsafe { (from_ptr(i.szName), i.FmtValue.Anonymous.doubleValue) })
                .collect();
        }
        vec![]
    }

    fn disks(&self) -> Vec<DiskIo> {
        let v = self.disk.map(|c| self.values(c).into_iter().collect::<HashMap<_, _>>());
        let get = |i: usize, k: &str| v[i].get(k).copied().unwrap_or(0.0);
        let mut out: Vec<DiskIo> = v[0]
            .keys()
            .filter(|k| *k != "_Total")
            .map(|k| DiskIo {
                // "0 C: D:" = the physical disk and its letters
                name: format!("Disk {k}"),
                read: get(0, k),
                write: get(1, k),
                active: (100.0 - get(2, k)).clamp(0.0, 100.0) as f32,
                latency_ms: (get(3, k) * 1000.0) as f32,
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    fn nets(&mut self) -> Vec<Net> {
        let dt = self.last.elapsed().as_secs_f64().max(0.05);
        self.last = std::time::Instant::now();
        let ips = addresses();
        let mut out = Vec::new();
        unsafe {
            let mut t: *mut MIB_IF_TABLE2 = null_mut();
            if GetIfTable2(&mut t) != 0 || t.is_null() {
                return out;
            }
            let first = (&raw const (*t).Table).cast::<MIB_IF_ROW2>();
            for r in std::slice::from_raw_parts(first, (*t).NumEntries as usize) {
                let luid = r.InterfaceLuid.Value;
                let ip = ips.get(&luid).cloned().unwrap_or_default();
                // Physical cards, plus the VPNs and switches that have an address.
                let physical = r.InterfaceAndOperStatusFlags._bitfield & 1 != 0;
                // 1 = up, 24 = loopback
                if r.OperStatus != 1 || r.Type == 24 || (!physical && ip.is_empty()) {
                    continue;
                }
                let now = (r.InOctets, r.OutOctets);
                let was = self.nets.insert(luid, now).unwrap_or(now);
                out.push(Net {
                    name: from_buf(&r.Alias),
                    desc: from_buf(&r.Description),
                    ip,
                    rx: now.0.saturating_sub(was.0) as f64 / dt,
                    tx: now.1.saturating_sub(was.1) as f64 / dt,
                    link: r.ReceiveLinkSpeed,
                });
            }
            FreeMibTable(t.cast());
        }
        out
    }

    fn gpus(&mut self) -> (Vec<Gpu>, GpuProcs) {
        // "pid_12_luid_0x00000000_0x0000D1C4_phys_0_eng_3_engtype_VideoDecode"
        let mut engines: HashMap<(String, String), (String, f64)> = HashMap::new();
        let mut per_proc: HashMap<(u32, String), f64> = HashMap::new();
        for (name, v) in self.values(self.gpu_engine) {
            let Some((pid, rest)) = split_pid(&name) else { continue };
            let Some((unit, kind)) = rest.split_once("_engtype_") else { continue };
            let Some((luid, eng)) = unit.split_once("_phys_") else { continue };
            let e = engines
                .entry((luid.to_lowercase(), eng.to_owned()))
                .or_insert_with(|| (kind.to_owned(), 0.0));
            e.1 += v;
            *per_proc.entry((pid, unit.to_owned())).or_default() += v;
        }
        let mut procs = GpuProcs::new();
        for ((pid, _), v) in per_proc {
            let e = procs.entry(pid).or_default();
            e.0 = e.0.max(v.min(100.0) as f32);
        }
        for c in self.gpu_proc_mem {
            for (name, v) in self.values(c) {
                if let Some((pid, _)) = split_pid(&name) {
                    procs.entry(pid).or_default().1 += v as u64;
                }
            }
        }
        let mem = self.gpu_mem.map(|c| self.values(c));
        let used = |i: usize, tag: &str| -> u64 {
            let mine = mem[i].iter().filter(|(n, _)| n.to_lowercase().starts_with(tag));
            mine.map(|v| v.1 as u64).sum()
        };
        let gpus = self
            .adapters
            .iter()
            // Virtual monitors (USB, remote) duplicate the card without having engines.
            .filter(|a| {
                engines.keys().any(|(l, _)| *l == a.tag)
                    || !self.adapters.iter().any(|b| b.tag != a.tag && b.name == a.name)
            })
            .map(|a| {
                let mut kinds: HashMap<String, f32> = HashMap::new();
                for ((luid, _), (kind, v)) in &engines {
                    if *luid == a.tag {
                        let e = kinds.entry(engine_name(kind)).or_default();
                        *e = e.max(v.min(100.0) as f32);
                    }
                }
                let mut engines: Vec<_> = kinds.into_iter().collect();
                engines.sort_by(|a, b| a.0.cmp(&b.0));
                let (temp, fan) = thermals(a.luid);
                Gpu {
                    name: a.name.clone(),
                    dedicated: a.dedicated,
                    usage: Some(engines.iter().map(|e| e.1).fold(0.0, f32::max)),
                    engines,
                    vram: Some((used(0, &a.tag), a.vram)),
                    shared: Some((used(1, &a.tag), a.shared)),
                    temp,
                    fan,
                    watts: None,
                }
            })
            .collect();
        (gpus, procs)
    }
}

impl Default for Probe {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

fn split_pid(s: &str) -> Option<(u32, &str)> {
    let (pid, rest) = s.strip_prefix("pid_")?.split_once('_')?;
    Some((pid.parse().ok()?, rest))
}

fn engine_name(kind: &str) -> String {
    match kind {
        "VideoDecode" => "Video decoding".into(),
        "VideoEncode" => "Video encoding".into(),
        "VideoProcessing" => "Video processing".into(),
        "Copy" => "Copying".into(),
        "LegacyOverlay" => "Video overlay".into(),
        "" => "Others".into(),
        k if k.starts_with("Compute") => "Compute".into(),
        k => k.into(),
    }
}

fn cpu_info() -> CpuInfo {
    let reg = reg_values(HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
    let get = |k: &str| reg.iter().find(|v| v.0 == k).map(|v| v.2.as_slice()).unwrap_or_default();
    let mut len = 0;
    let mut cores = 0;
    unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, null_mut(), &mut len);
        let mut buf = vec![0u64; len as usize / 8 + 1];
        let first = buf.as_mut_ptr().cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
        if GetLogicalProcessorInformationEx(RelationProcessorCore, first, &mut len) != 0 {
            let mut off = 0;
            while off < len as usize {
                cores += 1;
                off += (*first.byte_add(off)).Size.max(8) as usize;
            }
        }
    }
    CpuInfo {
        name: reg_text(get("ProcessorNameString")).trim().to_owned(),
        cores,
        base_mhz: get("~MHz").try_into().map_or(0, u32::from_le_bytes),
        ..Default::default()
    }
}

/// LUID -> IPv4 address, otherwise IPv6.
fn addresses() -> HashMap<u64, String> {
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    let mut out: HashMap<u64, String> = HashMap::new();
    unsafe {
        let mut t: *mut MIB_UNICASTIPADDRESS_TABLE = null_mut();
        if GetUnicastIpAddressTable(0, &mut t) != 0 || t.is_null() {
            return out;
        }
        let first = (&raw const (*t).Table).cast::<MIB_UNICASTIPADDRESS_ROW>();
        for r in std::slice::from_raw_parts(first, (*t).NumEntries as usize) {
            let luid = r.InterfaceLuid.Value;
            if r.Address.si_family == AF_INET {
                let a = r.Address.Ipv4.sin_addr.S_un.S_addr;
                out.insert(luid, Ipv4Addr::from(a.to_ne_bytes()).to_string());
            } else if r.Address.si_family == AF_INET6 {
                let a = r.Address.Ipv6.sin6_addr.u.Byte;
                out.entry(luid).or_insert_with(|| Ipv6Addr::from(a).to_string());
            }
        }
        FreeMibTable(t.cast());
    }
    out
}

#[link(name = "dxgi")]
unsafe extern "system" {
    fn CreateDXGIFactory1(id: *const windows_sys::core::GUID, out: *mut *mut c_void) -> i32;
}

#[repr(C)]
struct AdapterDesc {
    name: [u16; 128],
    ids: [u32; 4],
    vram: usize,
    reserved: usize,
    shared: usize,
    luid: LUID,
    flags: u32,
}

/// Graphics cards, through DXGI. The two COM interfaces are called directly through their table.
fn adapters() -> Vec<Adapter> {
    type Enum = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    type Desc = unsafe extern "system" fn(*mut c_void, *mut AdapterDesc) -> i32;
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    const FACTORY1: windows_sys::core::GUID =
        windows_sys::core::GUID::from_u128(0x770aae78_f26f_4dba_a829_253c83d1b387);
    /// Function number `i` of a COM object.
    unsafe fn slot<F: Copy>(obj: *mut c_void, i: usize) -> F {
        unsafe { (*obj.cast::<*const *const c_void>()).add(i).cast::<F>().read() }
    }
    let mut out: Vec<Adapter> = Vec::new();
    unsafe {
        let mut factory = null_mut();
        if CreateDXGIFactory1(&FACTORY1, &mut factory) < 0 {
            return out;
        }
        for i in 0.. {
            let mut a = null_mut();
            if slot::<Enum>(factory, 12)(factory, i, &mut a) < 0 {
                break;
            }
            let mut d: AdapterDesc = zeroed();
            let ok = slot::<Desc>(a, 10)(a, &mut d) >= 0;
            slot::<Release>(a, 2)(a);
            let tag = format!("luid_0x{:08x}_0x{:08x}", d.luid.HighPart, d.luid.LowPart);
            // Bit 2 = software adapter.
            if !ok || d.flags & 2 != 0 || out.iter().any(|o| o.tag == tag) {
                continue;
            }
            let name = from_buf(&d.name);
            out.push(Adapter {
                luid: d.luid,
                tag,
                dedicated: crate::roles::gpu_is_dedicated(&name, d.vram as u64),
                name,
                vram: d.vram as u64,
                shared: d.shared as u64,
            });
        }
        slot::<Release>(factory, 2)(factory);
    }
    out
}

#[repr(C)]
struct OpenLuid {
    luid: LUID,
    handle: u32,
}

#[repr(C)]
struct AdapterQuery {
    handle: u32,
    kind: i32,
    data: *mut c_void,
    size: u32,
}

/// D3DKMT_ADAPTER_PERFDATA
#[repr(C)]
#[derive(Default)]
struct PerfData {
    index: u32,
    freq: [u64; 3],
    bandwidth: [u64; 2],
    fan: u32,
    power: u32,
    /// Tenths of a degree.
    temp: u32,
    state: u8,
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn D3DKMTOpenAdapterFromLuid(a: *mut OpenLuid) -> i32;
    fn D3DKMTQueryAdapterInfo(a: *const AdapterQuery) -> i32;
    fn D3DKMTCloseAdapter(a: *const u32) -> i32;
}

/// (temperature, fan speed); integrated cards usually do not report them.
fn thermals(luid: LUID) -> (Option<f32>, Option<u32>) {
    unsafe {
        let mut a = OpenLuid { luid, handle: 0 };
        if D3DKMTOpenAdapterFromLuid(&mut a) < 0 {
            return (None, None);
        }
        let mut d = PerfData::default();
        let size = size_of::<PerfData>() as u32;
        let q = AdapterQuery { handle: a.handle, kind: 62, data: (&raw mut d).cast(), size };
        let ok = D3DKMTQueryAdapterInfo(&q) >= 0;
        D3DKMTCloseAdapter(&a.handle);
        if !ok {
            return (None, None);
        }
        let temp = (1..2000).contains(&d.temp).then(|| d.temp as f32 / 10.0);
        (temp, (d.fan > 0).then_some(d.fan))
    }
}
