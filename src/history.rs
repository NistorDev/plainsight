//! Per-minute history, in daily text files: `YYYY-MM-DD.jsonl` (UTC).
//! A file cut short by a crash loses at most its last line.
use crate::{model::Snapshot, sys};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

pub const KEEP_DAYS: i64 = 30;
/// How many processes are kept per minute from each ranking.
const TOP: usize = 12;

/// (name, CPU %, memory in bytes, I/O in bytes per second)
pub type Entry = (String, f32, u64, u64);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Minute {
    /// Unix seconds, the start of the minute.
    pub t: i64,
    pub cpu: f32,
    pub mem: u64,
    pub memt: u64,
    pub io: u64,
    pub rx: u64,
    pub tx: u64,
    /// The busiest graphics card, in percent; missing from old history.
    #[serde(default)]
    pub g: f32,
    /// The processor temperature; 0 = unknown.
    #[serde(default)]
    pub ct: f32,
    #[serde(default)]
    pub p: Vec<Entry>,
    /// Bytes (received, sent) in this minute by the programs that used the network.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub n: Vec<(String, u64, u64)>,
}

/// The same row without processes: for the chart.
#[derive(Clone, Debug, Deserialize)]
pub struct Point {
    pub t: i64,
    pub cpu: f32,
    pub mem: u64,
    pub memt: u64,
    #[serde(default)]
    pub io: u64,
    #[serde(default)]
    pub rx: u64,
    #[serde(default)]
    pub tx: u64,
    #[serde(default)]
    pub g: f32,
    #[serde(default)]
    pub ct: f32,
}

/// What is normal for a program, according to the history.
#[derive(Clone, Copy, Debug)]
pub struct Typical {
    /// The average over the minutes in which it was among the top ones.
    pub cpu: f32,
    pub mem_max: u64,
    pub minutes: u32,
}

#[derive(Clone, Debug)]
pub struct Usage {
    pub name: String,
    pub cpu: f32,
    pub cpu_max: f32,
    pub mem: u64,
    pub io: u64,
    /// Bytes received and sent over the whole range.
    pub net: (u64, u64),
    pub minutes: u32,
}

/// The `data` folder next to the program; otherwise the user's (e.g. from /nix/store).
pub fn data_dir() -> PathBuf {
    let near = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("data")));
    if let Some(d) = near {
        let probe = d.join(format!(".scriere-{}", std::process::id()));
        if fs::create_dir_all(&d).is_ok() && fs::write(&probe, b"").is_ok() {
            let _ = fs::remove_file(probe);
            return d;
        }
    }
    let d = sys::fallback_data_dir().unwrap_or_else(|| std::env::temp_dir().join("Plainsight"));
    let _ = fs::create_dir_all(&d);
    d
}

fn day_of(t: i64) -> String {
    DateTime::<Utc>::from_timestamp(t, 0).unwrap_or_default().format("%Y-%m-%d").to_string()
}

fn day_file(dir: &Path, t: i64) -> PathBuf {
    dir.join(format!("{}.jsonl", day_of(t)))
}

#[derive(Default)]
struct Sum {
    cpu: f64,
    mem: f64,
    io: f64,
}

pub struct Recorder {
    dir: PathBuf,
    _lock: File,
    minute: i64,
    samples: u32,
    sys: [f64; 6],
    /// The sum of the temperatures and how many there were.
    heat: (f64, u32),
    memt: u64,
    procs: HashMap<Arc<str>, Sum>,
    net: HashMap<Arc<str>, (f64, f64)>,
    last: Option<i64>,
    pub error: Option<String>,
}

impl Recorder {
    /// `None` if another window is already writing to the same folder.
    pub fn open(dir: &Path) -> Option<Self> {
        fs::create_dir_all(dir).ok()?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("istoric.lock"))
            .ok()?;
        lock.try_lock().ok()?;
        clean(dir, Utc::now().timestamp());
        Some(Self {
            dir: dir.to_owned(),
            _lock: lock,
            minute: 0,
            samples: 0,
            sys: [0.0; 6],
            heat: (0.0, 0),
            memt: 0,
            procs: HashMap::new(),
            net: HashMap::new(),
            last: None,
            error: None,
        })
    }

    pub fn add(&mut self, s: &Snapshot, now: i64) {
        let minute = now - now.rem_euclid(60);
        if minute != self.minute {
            self.flush();
            if self.minute != 0 && day_of(minute) != day_of(self.minute) {
                clean(&self.dir, now);
            }
            self.minute = minute;
        }
        self.samples += 1;
        let y = &s.sys;
        let v = [y.cpu as f64, y.mem_used as f64, y.io, y.net_rx, y.net_tx, y.gpu as f64];
        for (a, b) in self.sys.iter_mut().zip(v) {
            *a += b;
        }
        if y.temp > 0.0 {
            self.heat = (self.heat.0 + y.temp as f64, self.heat.1 + 1);
        }
        self.memt = s.sys.mem_total;
        // A long pause (sleeping computer) does not mean traffic all through it.
        let secs = self.last.replace(now).map_or(0, |t| (now - t).clamp(0, 15)) as f64;
        for (p, (rx, tx)) in s.procs.iter().filter_map(|p| Some((p, p.net?))) {
            if rx + tx > 0.0 {
                let e = self.net.entry(p.name.clone()).or_default();
                *e = (e.0 + rx * secs, e.1 + tx * secs);
            }
        }
        for p in &s.procs {
            let e = self.procs.entry(p.name.clone()).or_default();
            e.cpu += p.cpu as f64;
            e.mem += p.mem as f64;
            e.io += p.io.unwrap_or(0.0);
        }
    }

    pub fn flush(&mut self) {
        if self.samples == 0 {
            return;
        }
        let n = self.samples as f64;
        let all: Vec<Entry> = self
            .procs
            .drain()
            .map(|(k, s)| {
                let cpu = (s.cpu / n * 100.0).round() / 100.0;
                (k.to_string(), cpu as f32, (s.mem / n) as u64, (s.io / n) as u64)
            })
            .collect();
        // The top ones by CPU, memory and I/O, without duplicates.
        let mut keep = HashSet::new();
        let scores: [fn(&Entry) -> f64; 3] = [|p| p.1 as f64, |p| p.2 as f64, |p| p.3 as f64];
        for score in scores {
            let mut order: Vec<usize> = (0..all.len()).filter(|&i| score(&all[i]) > 0.0).collect();
            order.sort_by(|&a, &b| score(&all[b]).total_cmp(&score(&all[a])));
            keep.extend(order.into_iter().take(TOP));
        }
        let top = all.into_iter().enumerate().filter(|(i, _)| keep.contains(i)).map(|(_, p)| p);
        let net = self.net.drain().map(|(k, v)| (k.to_string(), v.0 as u64, v.1 as u64));
        let mut net: Vec<_> = net.filter(|v| v.1 + v.2 >= 1024).collect();
        net.sort_by_key(|v| std::cmp::Reverse(v.1 + v.2));
        net.truncate(TOP);
        let s = self.sys.map(|v| v / n);
        let m = Minute {
            t: self.minute,
            cpu: (s[0] * 10.0).round() as f32 / 10.0,
            mem: s[1] as u64,
            memt: self.memt,
            io: s[2] as u64,
            rx: s[3] as u64,
            tx: s[4] as u64,
            g: (s[5] * 10.0).round() as f32 / 10.0,
            ct: (self.heat.0 / self.heat.1.max(1) as f64).round() as f32,
            p: top.collect(),
            n: net,
        };
        self.samples = 0;
        self.sys = [0.0; 6];
        self.heat = (0.0, 0);
        self.error = append(&day_file(&self.dir, m.t), &m)
            .err()
            .map(|e| format!("The history cannot be written: {e}"));
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.flush();
    }
}

fn append(path: &Path, m: &Minute) -> std::io::Result<()> {
    let mut f = OpenOptions::new().create(true).read(true).append(true).open(path)?;
    let mut line = serde_json::to_string(m)?;
    line.push('\n');
    // After a crash the last line can be cut: do not append to it.
    if f.seek(SeekFrom::End(0))? > 0 {
        f.seek(SeekFrom::End(-1))?;
        let mut b = [0];
        f.read_exact(&mut b)?;
        if b[0] != b'\n' {
            line.insert(0, '\n');
        }
    }
    f.write_all(line.as_bytes())
}

/// Deletes only the files with our naming, older than `KEEP_DAYS`.
fn clean(dir: &Path, now: i64) {
    let limit = day_of(now - KEEP_DAYS * 86400);
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(day) = name.strip_suffix(".jsonl")
            && chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok()
            && *day < *limit
        {
            let _ = fs::remove_file(e.path());
        }
    }
}

fn scan<T: DeserializeOwned>(dir: &Path, from: i64, to: i64, mut f: impl FnMut(T)) {
    let mut t = from - from.rem_euclid(86400);
    while t <= to {
        if let Ok(file) = File::open(day_file(dir, t)) {
            for line in BufReader::new(file).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str(&line) {
                    f(v);
                }
            }
        }
        t += 86400;
    }
}

pub fn points(dir: &Path, from: i64, to: i64) -> Vec<Point> {
    let mut v = Vec::new();
    scan(dir, from, to, |p: Point| {
        if (from..=to).contains(&p.t) {
            v.push(p);
        }
    });
    v.sort_by_key(|p| p.t);
    v
}

pub fn typical(dir: &Path, from: i64, to: i64) -> HashMap<String, Typical> {
    let mut map: HashMap<String, (f64, u64, u32)> = HashMap::new();
    scan(dir, from, to, |m: Minute| {
        if (from..=to).contains(&m.t) {
            for (name, cpu, mem, _) in m.p {
                let e = map.entry(name).or_default();
                (e.0, e.1, e.2) = (e.0 + cpu as f64, e.1.max(mem), e.2 + 1);
            }
        }
    });
    map.into_iter()
        .map(|(k, (cpu, mem_max, minutes))| {
            (k, Typical { cpu: (cpu / minutes as f64) as f32, mem_max, minutes })
        })
        .collect()
}

/// Latest timestamp each process name (lowercased) appeared in the history range.
pub fn last_seen(dir: &Path, from: i64, to: i64) -> HashMap<String, i64> {
    let mut out: HashMap<String, i64> = HashMap::new();
    scan(dir, from, to, |m: Minute| {
        if !(from..=to).contains(&m.t) {
            return;
        }
        for (name, _, _, _) in m.p {
            let key = name.to_lowercase();
            out.entry(key).and_modify(|t| *t = (*t).max(m.t)).or_insert(m.t);
        }
    });
    out
}

/// Who used resources between two moments; the average is over the whole recorded range.
pub fn usage(dir: &Path, from: i64, to: i64) -> Vec<Usage> {
    let mut map: HashMap<String, (f64, f32, u64, f64, u32)> = HashMap::new();
    let mut net: HashMap<String, (u64, u64)> = HashMap::new();
    let mut rows = 0u32;
    scan(dir, from, to, |m: Minute| {
        if !(from..=to).contains(&m.t) {
            return;
        }
        rows += 1;
        for (name, cpu, mem, io) in m.p {
            let e = map.entry(name).or_default();
            e.0 += cpu as f64;
            e.1 = e.1.max(cpu);
            e.2 = e.2.max(mem);
            e.3 += io as f64;
            e.4 += 1;
        }
        for (name, rx, tx) in m.n {
            // It can be among the top ones for the network only.
            map.entry(name.clone()).or_default();
            let e = net.entry(name).or_default();
            *e = (e.0 + rx, e.1 + tx);
        }
    });
    let n = rows.max(1) as f64;
    let mut v: Vec<_> = map
        .into_iter()
        .map(|(name, (cpu, cpu_max, mem, io, minutes))| Usage {
            net: net.get(&name).copied().unwrap_or_default(),
            name,
            cpu: (cpu / n) as f32,
            cpu_max,
            mem,
            io: (io / n) as u64,
            minutes,
        })
        .collect();
    v.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.mem.cmp(&a.mem)));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pmon-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn snap(name: &str, cpu: f32) -> Snapshot {
        Snapshot {
            procs: vec![Proc {
                name: name.into(),
                cpu,
                mem: 100,
                ..crate::sampler::blank(1, 0, 1)
            }],
            sys: SysPoint { cpu, mem_used: 5, mem_total: 10, ..Default::default() },
            ..Default::default()
        }
    }

    #[test]
    fn writes_reads_and_averages() {
        let d = temp("average");
        // Across midnight UTC, so it goes through two files.
        let t0 = 1_800_000_000 - 1_800_000_000 % 86400 - 60;
        let mut r = Recorder::open(&d).unwrap();
        r.add(&snap("a", 10.0), t0);
        r.add(&snap("a", 20.0), t0 + 30);
        r.add(&snap("b", 50.0), t0 + 60);
        r.flush();
        let p = points(&d, t0, t0 + 60);
        assert_eq!(p.iter().map(|p| p.cpu).collect::<Vec<_>>(), [15.0, 50.0]);
        let u = usage(&d, t0, t0 + 60);
        assert_eq!((u[0].name.as_str(), u[0].cpu, u[0].cpu_max), ("b", 25.0, 50.0));
        assert_eq!((u[1].name.as_str(), u[1].cpu), ("a", 7.5));
        let seen = last_seen(&d, t0, t0 + 60);
        assert_eq!((seen.get("a").copied(), seen.get("b").copied()), (Some(t0), Some(t0 + 60)));
        assert!(Recorder::open(&d).is_none(), "the second writer must be refused");
        drop(r);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn traffic_adds_up_in_bytes() {
        let d = temp("traffic");
        let t0 = 1_800_000_000;
        let net = |v| {
            let mut s = snap("a", 1.0);
            s.procs[0].net = v;
            s
        };
        let mut r = Recorder::open(&d).unwrap();
        for i in 0..24 {
            r.add(&net(Some((1000.0, 100.0))), t0 + i * 5);
        }
        // After an hour of sleep at most 15 seconds are counted.
        r.add(&net(Some((1000.0, 0.0))), t0 + 3600);
        r.flush();
        let u = usage(&d, t0, t0 + 3600);
        assert_eq!(u[0].net, (115_000 + 15_000, 11_500));
        drop(r);
        let mut r = Recorder::open(&d).unwrap();
        r.add(&net(None), t0 + 7200);
        r.flush();
        assert_eq!(usage(&d, t0 + 7200, t0 + 7200)[0].net, (0, 0));
        let text = fs::read_to_string(day_file(&d, t0 + 7200)).unwrap();
        assert!(!text.lines().last().unwrap().contains("\"n\""), "no data, no field");
        drop(r);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn cut_line_does_not_spoil_the_next() {
        let d = temp("cut");
        let f = day_file(&d, 600);
        fs::write(&f, "{\"t\":540,\"cpu\":1").unwrap();
        let m = Minute {
            t: 600,
            cpu: 2.0,
            mem: 1,
            memt: 2,
            io: 0,
            rx: 0,
            tx: 0,
            g: 0.0,
            ct: 0.0,
            p: vec![],
            n: vec![],
        };
        append(&f, &m).unwrap();
        assert_eq!(points(&d, 0, 1000).len(), 1);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn cleanup_deletes_only_our_old_files() {
        let d = temp("clean");
        let now = 1_800_000_000;
        let (old, new) = (day_file(&d, now - 31 * 86400), day_file(&d, now - 30 * 86400));
        let other = d.join("0000-notes.jsonl");
        for f in [&old, &new, &other] {
            fs::write(f, "x").unwrap();
        }
        clean(&d, now);
        assert!(!old.exists() && new.exists() && other.exists());
        fs::remove_dir_all(d).unwrap();
    }
}
