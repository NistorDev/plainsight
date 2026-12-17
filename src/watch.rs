//! The background watch: settings, alerts and the report for a period.
use crate::{health, history, model::*, security, sys};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Stays in the notification area after the window is closed.
    pub background: bool,
    pub alerts: bool,
    /// Percentage of the whole processor, held for `minutes` minutes by a program.
    pub cpu: f32,
    pub mem_gb: f32,
    pub minutes: u32,
    pub unusual: bool,
    pub system: bool,
    pub programs: bool,
    pub ports: bool,
    pub startup: bool,
    /// Looks for new versions of the program by itself, once a day.
    pub updates: bool,
    /// Programs we no longer want alerts about, in lower case.
    pub ignore: Vec<String>,
    /// Programs the user has declared good, by path, in lower case.
    pub trusted: Vec<String>,
    /// The closely watched period, in Unix seconds; (0, 0) = none.
    pub watch: (i64, i64),
}

impl Default for Config {
    fn default() -> Self {
        Self {
            background: true,
            alerts: true,
            cpu: 25.0,
            mem_gb: 4.0,
            minutes: 5,
            unusual: true,
            system: true,
            programs: true,
            ports: true,
            startup: true,
            updates: true,
            ignore: vec![],
            trusted: vec![],
            watch: (0, 0),
        }
    }
}

impl Config {
    pub fn load(dir: &Path) -> Self {
        fs::read_to_string(dir.join("setari.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        // Written beside it and renamed: the other process never reads half a file.
        let tmp = dir.join(format!("setari.{}.tmp", std::process::id()));
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&tmp, text)
            .and_then(|_| fs::rename(&tmp, dir.join("setari.json")))
            .map_err(|e| format!("The settings cannot be saved: {e}"))
    }
}

/// Held while the process lives; `None` if someone else has it.
pub fn lock(dir: &Path, name: &str) -> Option<File> {
    let f =
        OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(name)).ok()?;
    f.try_lock().ok()?;
    Some(f)
}

pub const AGENT: &str = "fundal.lock";
pub const WINDOW: &str = "fereastra.lock";

pub fn held(dir: &Path, name: &str) -> bool {
    lock(dir, name).is_none()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Alert {
    pub t: i64,
    pub kind: String,
    /// The program concerned; empty for alerts about the whole system.
    pub name: String,
    pub text: String,
}

const ALERTS: &str = "alerte.jsonl";

pub fn alerts(dir: &Path) -> Vec<Alert> {
    let t = fs::read_to_string(dir.join(ALERTS)).unwrap_or_default();
    t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn store(dir: &Path, a: &Alert) {
    if let (Ok(mut f), Ok(line)) = (
        OpenOptions::new().create(true).append(true).open(dir.join(ALERTS)),
        serde_json::to_string(a),
    ) {
        let _ = writeln!(f, "{line}");
    }
}

fn prune(dir: &Path, now: i64) {
    let all = alerts(dir);
    let keep: Vec<&Alert> = all.iter().filter(|a| a.t > now - history::KEEP_DAYS * 86400).collect();
    if keep.len() < all.len() {
        let text: String =
            keep.iter().filter_map(|a| Some(serde_json::to_string(a).ok()? + "\n")).collect();
        let tmp = dir.join(format!("{ALERTS}.{}.tmp", std::process::id()));
        if fs::write(&tmp, text).is_ok() {
            let _ = fs::rename(&tmp, dir.join(ALERTS));
        }
    }
}

/// What has been seen before, so we know what is new.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Known {
    programs: HashSet<String>,
    ports: HashSet<String>,
    startup: HashSet<String>,
}

#[derive(Default)]
struct Use {
    cpu: f64,
    mem: f64,
}

pub struct Watcher {
    dir: PathBuf,
    pub cfg: Config,
    known: Known,
    /// First run: everything that already exists is considered known, without alerts.
    seeding: bool,
    minute: i64,
    samples: u32,
    sums: HashMap<Arc<str>, Use>,
    /// Processor, memory (percent) and temperature.
    sys: [f64; 3],
    /// The last hour, by minute: program -> (CPU, memory).
    past: HashMap<Arc<str>, VecDeque<(f32, u64)>>,
    sys_past: VecDeque<[f32; 3]>,
    typical: HashMap<String, history::Typical>,
    typical_at: i64,
    slow_at: i64,
    health_at: i64,
    last: HashMap<(String, String), i64>,
    reported: i64,
}

const HOUR: usize = 60;

impl Watcher {
    pub fn new(dir: &Path, now: i64) -> Self {
        prune(dir, now);
        let file = fs::read_to_string(dir.join("cunoscute.json")).ok();
        let known: Option<Known> = file.and_then(|t| serde_json::from_str(&t).ok());
        let mut last = HashMap::new();
        // Old alerts matter: a restart must not repeat them.
        for a in alerts(dir) {
            last.entry((a.kind, a.name))
                .and_modify(|t: &mut i64| *t = (*t).max(a.t))
                .or_insert(a.t);
        }
        Self {
            dir: dir.to_owned(),
            cfg: Config::load(dir),
            seeding: known.is_none(),
            known: known.unwrap_or_default(),
            minute: 0,
            samples: 0,
            sums: HashMap::new(),
            sys: [0.0; 3],
            past: HashMap::new(),
            sys_past: VecDeque::new(),
            typical: HashMap::new(),
            typical_at: 0,
            slow_at: 0,
            health_at: 0,
            last,
            reported: 0,
        }
    }

    pub fn watching(&self, now: i64) -> bool {
        (self.cfg.watch.0..self.cfg.watch.1).contains(&now)
    }

    /// Adds a reading; at each completed minute returns the new alerts.
    pub fn add(&mut self, s: &Snapshot, now: i64) -> Vec<Alert> {
        let minute = now - now.rem_euclid(60);
        let mut out = Vec::new();
        if minute != self.minute {
            if self.minute != 0 && self.samples > 0 {
                self.close_minute(s.cores.len(), now, &mut out);
                self.slow_checks(s, now, &mut out);
            }
            self.minute = minute;
            self.cfg = Config::load(&self.dir);
            self.report(now, &mut out);
        }
        self.samples += 1;
        self.sys[0] += s.sys.cpu as f64;
        self.sys[2] += s.sys.temp as f64;
        self.sys[1] += s.sys.mem_used as f64 / s.sys.mem_total.max(1) as f64 * 100.0;
        // Compressed memory belongs to all programs, not to one.
        let real = |p: &&Proc| !p.name.eq_ignore_ascii_case("memory compression");
        for p in s.procs.iter().filter(real) {
            let e = self.sums.entry(p.name.clone()).or_default();
            e.cpu += p.cpu as f64;
            e.mem += p.mem as f64;
        }
        let on = self.cfg.alerts;
        out.retain(|a| {
            matches!(a.kind.as_str(), "report" | "raport")
                || (on && !self.cfg.ignore.contains(&a.name.to_lowercase()))
        });
        out.retain(|a| {
            // The same problem once a day; in the watched period, once an hour.
            let pause =
                if (self.cfg.watch.0..self.cfg.watch.1).contains(&now) { 3600 } else { 86400 };
            let key = (a.kind.clone(), a.name.clone());
            let fresh = matches!(a.kind.as_str(), "report" | "raport")
                || self.last.get(&key).is_none_or(|t| now - t >= pause);
            if fresh {
                self.last.insert(key, now);
                store(&self.dir, a);
            }
            fresh
        });
        out
    }

    fn close_minute(&mut self, cores: usize, now: i64, out: &mut Vec<Alert>) {
        let n = std::mem::take(&mut self.samples) as f64;
        let sys = std::mem::take(&mut self.sys);
        push(&mut self.sys_past, sys.map(|v| (v / n) as f32));
        let sums = std::mem::take(&mut self.sums);
        self.past.retain(|k, _| sums.contains_key(k));
        for (k, v) in sums {
            push(self.past.entry(k).or_default(), ((v.cpu / n) as f32, (v.mem / n) as u64));
        }
        if now - self.typical_at > 3600 {
            self.typical_at = now;
            // Without the last hour, so the current problem does not look usual.
            self.typical = history::typical(&self.dir, now - 7 * 86400, now - 3600);
        }
        let core = 100.0 / cores.max(1) as f32;
        for (name, v) in &self.past {
            if let Some((kind, text)) = judge(&self.cfg, v, self.typical.get(&**name), core) {
                out.push(Alert { t: now, kind: kind.into(), name: name.to_string(), text });
            }
        }
        let m = self.cfg.minutes.clamp(1, HOUR as u32) as usize;
        if self.cfg.system && self.sys_past.len() >= m {
            let [cpu, mem, temp] = [0, 1, 2]
                .map(|i| self.sys_past.iter().rev().take(m).map(|p| p[i]).sum::<f32>() / m as f32);
            let mut add = |kind: &str, text: String| {
                out.push(Alert { t: now, kind: kind.into(), name: String::new(), text });
            };
            if cpu >= 90.0 {
                add("processor", format!("The processor has been at {cpu:.0}% for {m} minutes."));
            }
            if temp >= 95.0 {
                add(
                    "temperature",
                    format!("The processor has been at {temp:.0} degrees for {m} minutes."),
                );
            }
            if mem >= 90.0 {
                add("memory", format!("Memory has been {mem:.0}% full for {m} minutes."));
            }
        }
    }

    /// More expensive checks, once every few minutes.
    fn slow_checks(&mut self, s: &Snapshot, now: i64, out: &mut Vec<Alert>) {
        let seeding = self.seeding;
        let mut changed = seeding;
        for p in s.procs.iter().filter(|p| !p.id.exe.is_empty()) {
            if self.known.programs.insert(p.id.exe.to_lowercase()) {
                changed = true;
                if seeding || !self.cfg.programs {
                    continue;
                }
                let file = p.id.exe.trim_end_matches(" (deleted)").to_owned();
                let sig = sys::signatures(std::slice::from_ref(&file)).remove(&file);
                let trust = sig.unwrap_or_default().trust;
                let (level, why) = security::judge(&security::Facts {
                    name: &p.name,
                    exe: &p.id.exe,
                    trust,
                    window: p.title.is_some(),
                    ..Default::default()
                });
                // Signed ones and those the user compiled in their own folders do not deserve an alert.
                if level > security::Level::Ok {
                    let text = format!("New program: {} ({}). {file}", p.name, why.join("; "));
                    out.push(Alert {
                        t: now,
                        kind: "new program".into(),
                        name: p.name.to_string(),
                        text,
                    });
                }
            }
        }
        if seeding || now - self.slow_at >= 300 {
            self.slow_at = now;
            let names: HashMap<u32, &Proc> = s.procs.iter().map(|p| (p.key.pid, p)).collect();
            for c in sys::connections() {
                let local = c.local.starts_with("127.") || c.local == "[::1]";
                // From 49152 up, ports are allocated at random.
                if c.state != "listening" || local || c.local_port >= 49152 {
                    continue;
                }
                let Some(p) = c.pid.and_then(|p| names.get(&p)) else { continue };
                if self.known.ports.insert(format!("{}:{}", p.name.to_lowercase(), c.local_port)) {
                    changed = true;
                    if !seeding && self.cfg.ports {
                        let text = format!(
                            "{} opened port {} to other computers on the network too.",
                            p.name, c.local_port
                        );
                        let kind = format!("port {}", c.local_port);
                        out.push(Alert { t: now, kind, name: p.name.to_string(), text });
                    }
                }
            }
            for e in sys::startup().into_iter().filter(|e| e.enabled) {
                if self.known.startup.insert(format!("{}|{}", e.id, e.command)) {
                    changed = true;
                    if !seeding && self.cfg.startup {
                        let text =
                            format!("{} will start by itself from now on: {}", e.name, e.command);
                        out.push(Alert { t: now, kind: "startup".into(), name: e.name, text });
                    }
                }
            }
            if self.cfg.system {
                for d in sys::disks() {
                    if d.free < 10 << 30 && (d.free as f64) < d.total as f64 * 0.05 {
                        let text =
                            format!("{} has only {} left free.", d.name, bytes(d.free as f64));
                        out.push(Alert { t: now, kind: "disk full".into(), name: d.name, text });
                    }
                }
                if now - self.health_at > 3600 {
                    self.health_at = now;
                    for d in sys::drives() {
                        let (ok, why) = health::verdict(&d);
                        if ok == Some(false) {
                            let text = format!(
                                "{} ({}): {}. Make a copy of your important data.",
                                d.name,
                                d.model,
                                why.join("; ")
                            );
                            let kind = "disk health".into();
                            out.push(Alert { t: now, kind, name: d.name, text });
                        }
                    }
                }
            }
        }
        self.seeding = false;
        if changed && let Ok(t) = serde_json::to_string(&self.known) {
            let tmp = self.dir.join("cunoscute.tmp");
            let _ =
                fs::write(&tmp, t).and_then(|_| fs::rename(tmp, self.dir.join("cunoscute.json")));
        }
    }

    /// A summary at the end of the period the user chose.
    fn report(&mut self, now: i64, out: &mut Vec<Alert>) {
        let (from, to) = self.cfg.watch;
        if to == 0 || now < to || self.reported == to {
            return;
        }
        self.reported = to;
        let all = alerts(&self.dir);
        // The program was restarted after the report had already been written.
        if !all.iter().any(|a| matches!(a.kind.as_str(), "report" | "raport") && a.t >= to) {
            let pts = history::points(&self.dir, from, to);
            let n = pts.len().max(1) as f32;
            let cpu = pts.iter().map(|p| p.cpu).sum::<f32>() / n;
            let top = pts.iter().map(|p| p.cpu).fold(0.0, f32::max);
            let mem = pts.iter().map(|p| p.mem).max().unwrap_or(0);
            let who: Vec<String> = history::usage(&self.dir, from, to)
                .iter()
                .take(3)
                .map(|u| format!("{} {:.1}%", u.name, u.cpu))
                .collect();
            let bad = all.iter().filter(|a| (from..to).contains(&a.t)).count();
            let text = format!(
                "The watch has ended ({} minutes recorded). Processor: average {cpu:.0}%, peak \
                    {top:.0}%. Memory, peak: {}. Top users: {}. Alerts: {bad}.",
                pts.len(),
                bytes(mem as f64),
                if who.is_empty() { "none".into() } else { who.join(", ") },
            );
            out.push(Alert { t: now, kind: "report".into(), name: String::new(), text });
        }
        self.cfg.watch = (0, 0);
        let _ = self.cfg.save(&self.dir);
    }
}

fn push<T>(q: &mut VecDeque<T>, v: T) {
    q.push_back(v);
    while q.len() > HOUR {
        q.pop_front();
    }
}

/// Is a program using an unusual amount? Takes the last minutes and what is normal for it.
fn judge(
    cfg: &Config,
    v: &VecDeque<(f32, u64)>,
    typical: Option<&history::Typical>,
    core: f32,
) -> Option<(&'static str, String)> {
    let m = cfg.minutes.clamp(1, HOUR as u32) as usize;
    if v.len() < m {
        return None;
    }
    let cpu = v.iter().rev().take(m).map(|p| p.0).sum::<f32>() / m as f32;
    let mem = v.iter().rev().take(m).map(|p| p.1).min().unwrap_or(0);
    if cpu >= cfg.cpu {
        return Some((
            "processor",
            format!("It has kept the processor at {cpu:.0}% for {m} minutes."),
        ));
    }
    let known = typical.filter(|t| t.minutes >= 60);
    if cfg.unusual
        && let Some(t) = known
        && cpu >= core * 0.8
        && cpu >= t.cpu * 4.0
    {
        let text = format!(
            "It has used {cpu:.1}% of the processor for {m} minutes; usually {:.1}%.",
            t.cpu
        );
        return Some(("processor", text));
    }
    let limit = (cfg.mem_gb as f64 * (1u64 << 30) as f64) as u64;
    if mem >= limit && known.is_none_or(|t| mem > t.mem_max + t.mem_max / 2) {
        let usual = known
            .map_or(String::new(), |t| format!("; until now at most {}", bytes(t.mem_max as f64)));
        return Some(("memory", format!("It uses {} of memory{usual}.", bytes(mem as f64))));
    }
    // Continuous growth for an hour: the pattern of a memory leak.
    if cfg.unusual && v.len() >= HOUR {
        let part = |i: usize| v.iter().skip(i * 10).take(10).map(|p| p.1).sum::<u64>() / 10;
        let steps: Vec<u64> = (0..6).map(part).collect();
        let rising = steps.windows(2).all(|w| w[1] > w[0]);
        if rising && steps[5] >= steps[0] * 2 && steps[5] - steps[0] >= 1 << 30 {
            return Some((
                "growing memory",
                format!(
                    "Its memory has been growing for an hour without stopping: {} -> {}.",
                    bytes(steps[0] as f64),
                    bytes(steps[5] as f64)
                ),
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn minutes(n: usize, f: impl Fn(u64) -> (f32, u64)) -> VecDeque<(f32, u64)> {
        (0..n as u64).map(f).collect()
    }

    #[test]
    fn alerts_only_on_the_unusual() {
        let c = Config::default();
        let usual = history::Typical { cpu: 0.5, mem_max: 5 * GB, minutes: 500 };
        let kind = |v: &VecDeque<_>, t| judge(&c, v, t, 3.125).map(|a| a.0);
        assert_eq!(kind(&minutes(4, |_| (90.0, 0)), None), None, "too few minutes");
        assert_eq!(kind(&minutes(5, |_| (30.0, 0)), None), Some("processor"));
        // A whole core: unusual only for something that does not usually do this.
        let one = minutes(5, |_| (3.0, 0));
        assert_eq!(kind(&one, Some(&usual)), Some("processor"));
        assert_eq!(kind(&one, None), None);
        let busy = history::Typical { cpu: 2.5, ..usual };
        assert_eq!(kind(&one, Some(&busy)), None);
        let heavy = minutes(5, |_| (0.0, 6 * GB));
        assert_eq!(kind(&heavy, Some(&usual)), None, "it always uses this much");
        assert_eq!(kind(&heavy, None), Some("memory"));
        assert_eq!(kind(&minutes(60, |i| (0.0, GB + i * GB / 30)), None), Some("growing memory"));
        assert_eq!(kind(&minutes(60, |i| (0.0, 3 * GB + i % 7 * GB / 10)), None), None);
    }

    #[test]
    fn does_not_repeat_and_writes_the_report() {
        let d = std::env::temp_dir().join(format!("pmon-alerts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let t0 = 1_800_000_000;
        Config {
            minutes: 1,
            watch: (t0, t0 + 300),
            programs: false,
            ports: false,
            startup: false,
            system: false,
            ..Default::default()
        }
        .save(&d)
        .unwrap();
        let mut w = Watcher::new(&d, t0);
        let p = Proc { name: "x".into(), cpu: 80.0, ..crate::sampler::blank(1, 0, 1) };
        let s = Snapshot { procs: vec![p], cores: vec![0.0; 4], ..Default::default() };
        let mut got = Vec::new();
        for i in 0..12 {
            got.extend(w.add(&s, t0 + i * 30));
        }
        let kinds: Vec<&str> = got.iter().map(|a| a.kind.as_str()).collect();
        assert_eq!(kinds, ["processor", "report"]);
        assert_eq!(alerts(&d).len(), 2);
        assert_eq!(Config::load(&d).watch, (0, 0));
        // After a restart it does not repeat today's alert.
        let mut w = Watcher::new(&d, t0 + 400);
        assert!((0..4).all(|i| w.add(&s, t0 + 400 + i * 60).is_empty()));
        fs::remove_dir_all(d).unwrap();
    }
}
