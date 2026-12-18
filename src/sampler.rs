//! Turns the cumulative counters into speeds and publishes them periodically.
use crate::{
    editors::Editors,
    history::Recorder,
    model::*,
    roles, sys,
    watch::{self, Alert, Config, Watcher},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

struct Before {
    cpu: u64,
    io: Option<(u64, u64)>,
    id: Identity,
    group: Group,
    avg: f32,
    /// The last window title and when it was seen.
    title: Option<(Arc<str>, Instant)>,
}

type Prev = HashMap<Key, Before>;

/// How long a program that closed its window stays an "app"; otherwise it would keep jumping.
const WINDOW_KEPT: Duration = Duration::from_secs(30);

/// Traffic per PID: the time of the reading, the bytes added up and the speeds since the previous one.
struct NetSeen {
    ms: u64,
    sum: NetProcs,
    rate: HashMap<u32, (f64, f64)>,
}

impl NetSeen {
    fn next(old: Option<Self>, ms: u64, sum: NetProcs) -> Self {
        let Some(old) = old else { return Self { ms, sum, rate: HashMap::new() } };
        // The service publishes at its own pace: the same reading means the same speeds.
        if ms <= old.ms {
            return old;
        }
        let secs = (ms - old.ms) as f64 / 1000.0;
        let one = |(pid, now): (&u32, &(u64, u64))| {
            let was = old.sum.get(pid).copied().unwrap_or_default();
            let rate = |a: u64, b: u64| a.saturating_sub(b) as f64 / secs;
            (*pid, (rate(now.0, was.0), rate(now.1, was.1)))
        };
        let rate = sum.iter().map(one).collect();
        Self { ms, sum, rate }
    }
}

#[derive(Default)]
pub struct Sampler {
    prev: Prev,
    sys: Option<(Instant, RawSystem)>,
    seq: u64,
    /// `None` for short commands, which do not need details.
    probe: Option<sys::Probe>,
    traffic: sys::Traffic,
    net: Option<NetSeen>,
    services: HashMap<u32, String>,
    services_at: Option<Instant>,
    editors: Editors,
}

impl Sampler {
    pub fn detailed() -> Self {
        Self { probe: Some(sys::Probe::new()), ..Default::default() }
    }

    pub fn sample(&mut self) -> Snapshot {
        let raw = sys::processes();
        let now = Instant::now();
        let s = sys::system();
        let old = self.sys.take();
        let first = old.is_none();
        let dt = old.as_ref().map_or(0.0, |(t, _)| (now - *t).as_secs_f64().max(0.001));
        let cores: Vec<f32> = match &old {
            Some((_, o)) if o.cores.len() == s.cores.len() => s
                .cores
                .iter()
                .zip(&o.cores)
                .map(|(a, b)| {
                    let total = a.1.saturating_sub(b.1);
                    let busy = a.0.saturating_sub(b.0);
                    if total == 0 { 0.0 } else { (busy as f32 / total as f32 * 100.0).min(100.0) }
                })
                .collect(),
            _ => vec![0.0; s.cores.len()],
        };
        let rate = |a: u64, b: u64| if dt > 0.0 { a.saturating_sub(b) as f64 / dt } else { 0.0 };
        let capacity = dt * 1e7 * s.cores.len().max(1) as f64;
        let mut wins = sys::windows();
        // The process title is that of the window used last; the list comes in this order.
        let mut windows: HashMap<u32, Arc<str>> = HashMap::new();
        for w in &wins {
            windows.entry(w.host).or_insert_with(|| w.title.clone());
        }
        // Their rows stay in place, whichever one is in front.
        wins.sort_by_key(|w| (w.host, w.id));
        if self.services_at.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            self.services_at = Some(now);
            self.services = sys::service_names();
        }
        let (detail, gpu) = self.probe.as_mut().map(|p| p.read()).unwrap_or_default();
        let traffic = if self.probe.is_some() { self.traffic.read() } else { None };
        self.net = traffic.map(|(ms, sum)| NetSeen::next(self.net.take(), ms, sum));
        let net_of =
            |pid: u32| Some(self.net.as_ref()?.rate.get(&pid).copied().unwrap_or_default());
        let mut next = Prev::with_capacity(raw.len());
        let mut io_total = 0.0;
        let mut procs = Vec::with_capacity(raw.len());
        for r in raw {
            let was = self.prev.remove(&r.key).unwrap_or_else(|| {
                let id = sys::identity(&r);
                // New process: everything it used is from this interval.
                let (cpu, io) = if first { (r.cpu_time, r.io) } else { (0, Some((0, 0))) };
                Before { cpu, io, group: sys::group(&r, &id), id, avg: 0.0, title: None }
            });
            let (cpu0, io0, mut id) = (was.cpu, was.io, was.id);
            if let Some(s) = self.services.get(&r.key.pid)
                && id.role.strip_prefix("Service: ") != Some(s)
            {
                id.role = format!("Service: {s}").into();
            }
            let title = match windows.get(&r.key.pid) {
                Some(t) => Some((t.clone(), now)),
                None => was.title.filter(|t| now - t.1 < WINDOW_KEPT),
            };
            let cpu = if capacity > 0.0 {
                (r.cpu_time.saturating_sub(cpu0) as f64 / capacity * 100.0).min(100.0) as f32
            } else {
                0.0
            };
            let io = r.io.map(|a| {
                let b = io0.unwrap_or(a);
                rate(a.0, b.0) + rate(a.1, b.1)
            });
            io_total += io.unwrap_or(0.0);
            let k = if was.avg == 0.0 { 1.0 } else { (dt / 30.0).min(1.0) as f32 };
            let avg = was.avg + (cpu - was.avg) * k;
            let (gpu, gpu_mem) = gpu.get(&r.key.pid).copied().unwrap_or_default();
            next.insert(
                r.key,
                Before {
                    cpu: r.cpu_time,
                    io: r.io,
                    id: id.clone(),
                    group: was.group,
                    avg,
                    title: title.clone(),
                },
            );
            procs.push(Proc {
                key: r.key,
                ppid: r.ppid,
                name: r.name,
                cpu,
                cpu_avg: avg,
                mem: r.mem,
                threads: r.threads,
                io,
                net: net_of(r.key.pid),
                kernel: r.kernel,
                frozen: r.frozen,
                id,
                group: if title.is_some() { Group::App } else { was.group },
                title: title.map(|t| t.0),
                gpu,
                gpu_mem,
            });
        }
        self.prev = next;
        let net0 = old.as_ref().map_or(s.net, |(_, o)| o.net);
        let point = SysPoint {
            temp: detail.cpu.temp.unwrap_or(0.0),
            gpu: detail.gpus.iter().filter_map(|g| g.usage).fold(0.0, f32::max),
            cpu: cores.iter().sum::<f32>() / cores.len().max(1) as f32,
            mem_used: s.mem_used,
            mem_total: s.mem_total,
            io: io_total,
            net_rx: rate(s.net.0, net0.0),
            net_tx: rate(s.net.1, net0.1),
        };
        self.sys = Some((now, s));
        self.seq += 1;
        self.editors.apply(&procs, &mut wins);
        let detail = Arc::new(detail);
        Snapshot { seq: self.seq, procs, sys: point, cores, detail, windows: wins }
    }
}

/// The real parent: on Windows the PPID can belong to a newer process.
pub fn parents(procs: &[Proc]) -> Vec<Option<usize>> {
    let by: HashMap<u32, usize> = procs.iter().enumerate().map(|(i, p)| (p.key.pid, i)).collect();
    let find = |(i, p): (usize, &Proc)| {
        by.get(&p.ppid).copied().filter(|&j| j != i && procs[j].key.start <= p.key.start)
    };
    procs.iter().enumerate().map(find).collect()
}

/// The tree by app: what the user starts from Start is not a "child" of the taskbar, and
/// a program with its own window, started from another, stands apart.
pub fn app_parents(procs: &[Proc]) -> Vec<Option<usize>> {
    let mut par = parents(procs);
    for (i, p) in procs.iter().enumerate() {
        if let Some(j) = par[i] {
            let q = &procs[j];
            // Without rights the path is empty for both; then the name decides.
            let other = p.id.exe != q.id.exe || p.name != q.name;
            // On Linux the user's session is started by root programs (login, sshd, sudo).
            let session =
                cfg!(target_os = "linux") && q.group == Group::System && p.group != Group::System;
            if other && (roles::is_launcher(&q.name) || p.title.is_some() || session) {
                par[i] = None;
            }
        }
    }
    par
}

/// The category and root of each process: an app takes along everything it started.
pub fn families(procs: &[Proc]) -> (Vec<Option<usize>>, Vec<usize>, Vec<Group>) {
    let par = app_parents(procs);
    let roots: Vec<usize> = (0..procs.len())
        .map(|mut i| {
            let mut seen = HashSet::new();
            while let Some(j) = par[i] {
                if !seen.insert(i) {
                    break;
                }
                i = j;
            }
            i
        })
        .collect();
    let mut groups: Vec<Group> = roots.iter().map(|&r| procs[r].group).collect();
    let apps: HashSet<usize> =
        (0..procs.len()).filter(|&i| procs[i].group == Group::App).map(|i| roots[i]).collect();
    for (g, r) in groups.iter_mut().zip(&roots) {
        if apps.contains(r) {
            *g = Group::App;
        }
    }
    (par, roots, groups)
}

/// The process and all its descendants, children before parents.
pub fn subtree(procs: &[Proc], root: Key) -> Vec<Key> {
    let par = parents(procs);
    let Some(r) = procs.iter().position(|p| p.key == root) else { return vec![] };
    let mut order = vec![r];
    let mut seen = vec![false; procs.len()];
    seen[r] = true;
    let mut i = 0;
    while i < order.len() {
        for (c, p) in par.iter().enumerate() {
            if *p == Some(order[i]) && !seen[c] {
                seen[c] = true;
                order.push(c);
            }
        }
        i += 1;
    }
    order.into_iter().rev().map(|i| procs[i].key).collect()
}

pub const RING: usize = 180;

pub struct Shared {
    pub snap: Mutex<Arc<Snapshot>>,
    pub ring: Mutex<VecDeque<(SysPoint, Arc<Detail>)>>,
    pub interval_ms: AtomicU64,
    /// False if the history is written by the other process (usually the background one).
    pub recording: AtomicBool,
    pub error: Mutex<Option<String>>,
    stop: AtomicBool,
}

pub struct Engine {
    pub shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    /// `agent`: the background process, which has priority in writing the history.
    pub fn start(
        dir: PathBuf,
        agent: bool,
        notify: impl Fn() + Send + 'static,
        alert: impl Fn(Alert) + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            snap: Mutex::default(),
            ring: Mutex::default(),
            interval_ms: AtomicU64::new(if agent { 5000 } else { 1000 }),
            recording: AtomicBool::new(true),
            error: Mutex::default(),
            stop: AtomicBool::new(false),
        });
        let sh = shared.clone();
        let thread = std::thread::spawn(move || {
            let mut rec: Option<(Recorder, Watcher)> = None;
            let mut turn: Option<Instant> = None;
            let mut s = Sampler::detailed();
            s.sample();
            std::thread::sleep(Duration::from_millis(250));
            while !sh.stop.load(Relaxed) {
                let t = Instant::now();
                let snap = s.sample();
                let now = chrono::Utc::now().timestamp();
                // From time to time we check who writes: the background process if it runs, otherwise the window.
                if turn.is_none_or(|t| t.elapsed() > Duration::from_secs(4)) {
                    turn = Some(Instant::now());
                    if !agent && watch::held(&dir, watch::AGENT) && Config::load(&dir).background {
                        rec = None;
                    } else if rec.is_none() {
                        rec = Recorder::open(&dir).map(|r| (r, Watcher::new(&dir, now)));
                    }
                    sh.recording.store(rec.is_some(), Relaxed);
                }
                if let Some((r, w)) = &mut rec {
                    r.add(&snap, now);
                    sh.error.lock().unwrap().clone_from(&r.error);
                    w.add(&snap, now).into_iter().for_each(&alert);
                }
                {
                    let mut ring = sh.ring.lock().unwrap();
                    ring.push_back((snap.sys, snap.detail.clone()));
                    while ring.len() > RING {
                        ring.pop_front();
                    }
                }
                *sh.snap.lock().unwrap() = Arc::new(snap);
                notify();
                // Waits in small steps, so that closing and pace changes are immediate.
                while !sh.stop.load(Relaxed)
                    && t.elapsed() < Duration::from_millis(sh.interval_ms.load(Relaxed))
                {
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
        });
        Self { shared, thread: Some(thread) }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
pub fn blank(pid: u32, ppid: u32, start: u64) -> Proc {
    Proc {
        key: Key { pid, start },
        ppid,
        name: "x".into(),
        cpu: 0.0,
        cpu_avg: 0.0,
        mem: 0,
        threads: 1,
        io: None,
        net: None,
        kernel: false,
        frozen: false,
        id: Identity::default(),
        group: Group::Background,
        title: None,
        gpu: 0.0,
        gpu_mem: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::{blank as p, *};

    #[test]
    fn app_families() {
        let named = |p: Proc, name: &str, title: bool| Proc {
            name: name.into(),
            id: Identity { exe: name.into(), ..Default::default() },
            title: title.then(|| "t".into()),
            group: if title { Group::App } else { Group::Background },
            ..p
        };
        let v = [
            named(p(1, 0, 1), "explorer.exe", false),
            named(p(2, 1, 2), "code.exe", true),
            named(p(3, 2, 3), "node.exe", false),
            named(p(4, 3, 4), "brave.exe", true),
            named(p(5, 4, 5), "brave.exe", false),
        ];
        let (par, roots, groups) = families(&v);
        assert_eq!(par, [None, None, Some(1), None, Some(3)]);
        assert_eq!(roots, [0, 1, 1, 3, 3]);
        assert_eq!(groups[2], Group::App, "node belongs to the editor");
        assert_eq!(groups[0], Group::Background);
    }

    #[test]
    fn details_make_sense() {
        let mut s = Sampler::detailed();
        s.sample();
        std::thread::sleep(Duration::from_millis(400));
        let d = s.sample().detail;
        assert!(d.cpu.cores > 0 && d.cpu.uptime > 0 && !d.cpu.name.is_empty(), "{:?}", d.cpu);
        assert!(d.mem.commit > 0);
        for g in &d.gpus {
            assert!(g.usage.is_none_or(|u| (0.0..=100.0).contains(&u)), "{g:?}");
        }
        println!("{d:#?}");
    }

    #[test]
    fn traffic_per_program() {
        let sum = |v: &[(u32, (u64, u64))]| v.iter().copied().collect::<HashMap<_, _>>();
        let a = NetSeen::next(None, 1000, sum(&[(1, (5000, 0))]));
        assert!(a.rate.is_empty(), "the first reading gives no speed");
        let b = NetSeen::next(Some(a), 3000, sum(&[(1, (9000, 100)), (2, (600, 0))]));
        assert_eq!((b.rate[&1], b.rate[&2]), ((2000.0, 50.0), (300.0, 0.0)));
        let b = NetSeen::next(Some(b), 3000, sum(&[(1, (9000, 100))]));
        assert_eq!(b.rate[&1], (2000.0, 50.0), "the same reading");
        let c = NetSeen::next(Some(b), 4000, sum(&[(1, (10, 0))]));
        assert_eq!(c.rate[&1], (0.0, 0.0), "the service has restarted");
    }

    #[test]
    fn tree_ignores_reused_pid() {
        // 30 says it is a child of 20, but 20 started after it.
        let v = [p(10, 0, 1), p(20, 10, 5), p(30, 20, 3), p(40, 20, 6)];
        assert_eq!(parents(&v), [None, Some(0), None, Some(1)]);
        let k: Vec<u32> = subtree(&v, v[0].key).iter().map(|k| k.pid).collect();
        assert_eq!(k, [40, 20, 10]);
    }

    #[test]
    fn sees_itself_and_the_cpu_it_uses() {
        let mut s = Sampler::default();
        s.sample();
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(500) {
            std::hint::black_box(0);
        }
        let snap = s.sample();
        let me = snap.procs.iter().find(|p| p.key.pid == std::process::id()).unwrap();
        // One busy core = 100 / number of cores, with tolerance for a loaded machine.
        let one = 100.0 / snap.cores.len() as f32;
        assert!(me.cpu > one * 0.4, "{} of {one}", me.cpu);
        assert!(me.mem > 0 && !me.id.exe.is_empty() && !me.id.user.is_empty());
        assert!(snap.sys.mem_used < snap.sys.mem_total);
    }

    #[test]
    fn stops_only_the_requested_process() {
        let (cmd, arg) = if cfg!(windows) { ("ping", "-n") } else { ("sleep", "30") };
        let mut c = std::process::Command::new(cmd);
        c.arg(arg).stdout(std::process::Stdio::null());
        if cfg!(windows) {
            c.args(["30", "127.0.0.1"]);
        }
        let mut child = c.spawn().unwrap();
        let find = || sys::processes().into_iter().find(|p| p.key.pid == child.id()).unwrap().key;
        let key = find();
        let wrong = Key { start: key.start + 1, ..key };
        assert!(sys::kill(wrong, true).is_err(), "Reused PID: must be refused");
        assert!(child.try_wait().unwrap().is_none());
        assert!(sys::set_gentle(wrong, true).is_err());
        sys::set_gentle(key, true).unwrap();
        assert!(sys::is_gentle(key.pid));
        assert!(sys::set_frozen(wrong, true).is_err());
        sys::set_frozen(key, true).unwrap();
        let wait_frozen = |want: bool| {
            for _ in 0..25 {
                if sys::processes().into_iter().any(|p| p.key == key && p.frozen == want) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        };
        assert!(wait_frozen(true), "process should report frozen");
        sys::set_frozen(key, false).unwrap();
        assert!(wait_frozen(false), "process should report resumed");
        sys::kill(key, true).unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn finds_who_holds_the_file() {
        let f = std::env::temp_dir().join(format!("pmon-locked-{}", std::process::id()));
        let open = std::fs::File::create(&f).unwrap();
        let has = || {
            let r = sys::lockers(&f).unwrap();
            r.lockers.iter().any(|l| l.pid == std::process::id())
        };
        assert!(has());
        drop(open);
        assert!(!has());
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    fn finds_the_open_port() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let c = sys::connections();
        let c = c.iter().find(|c| c.local_port == port && c.proto == "TCP").unwrap();
        assert_eq!((c.pid, c.state), (Some(std::process::id()), "listening"));
    }

    #[test]
    fn families_handles_equal_timestamp_pid_cycle() {
        let a = blank(10, 20, 100);
        let b = blank(20, 10, 100);
        let (_par, roots, _groups) = families(&[a, b]);
        assert_eq!(roots.len(), 2);
    }
}
