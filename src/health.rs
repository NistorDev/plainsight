//! Component health: memory and processor tests, disk state, RAM modules.
use crate::{model::*, sys};
use std::{
    hint::black_box,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

/// Progress of a test or a long search, read from the window.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub stop: AtomicBool,
}

impl Progress {
    pub fn part(&self) -> f32 {
        let t = self.total.load(Relaxed);
        if t == 0 { 0.0 } else { (self.done.load(Relaxed) as f32 / t as f32).min(1.0) }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RamResult {
    pub tested: u64,
    pub errors: u64,
    pub first: Option<String>,
    pub secs: f32,
    pub stopped: bool,
}

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// What must be found at position `i` in pass `pass`.
fn pattern(pass: u64, i: u64) -> u64 {
    match pass {
        0 => 0,
        1 => !0,
        2 => 0xaaaa_aaaa_aaaa_aaaa,
        3 => 0x5555_5555_5555_5555,
        // A value tied to the address: catches mixed-up address lines.
        4 => mix(i),
        _ => !mix(i),
    }
}
const PASSES: u64 = 6;

/// Writes and re-reads patterns in free memory. Memory used by other programs is not touched.
pub fn ram_test(bytes: u64, p: &Progress) -> RamResult {
    let start = Instant::now();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    const BLOCK: usize = 64 << 20;
    let blocks = (bytes as usize / BLOCK).max(1);
    p.done.store(0, Relaxed);
    p.total.store((blocks * BLOCK) as u64 * PASSES * 2, Relaxed);
    let out = Mutex::new(RamResult::default());
    std::thread::scope(|s| {
        for n in 0..threads {
            let out = &out;
            let mine = blocks / threads + (n < blocks % threads) as usize;
            s.spawn(move || {
                let mut own: Vec<Vec<u64>> = Vec::new();
                for _ in 0..mine {
                    let mut v: Vec<u64> = Vec::new();
                    if v.try_reserve_exact(BLOCK / 8).is_err() {
                        break;
                    }
                    v.resize(BLOCK / 8, 0);
                    own.push(v);
                }
                let mut r = RamResult::default();
                let base = |b: usize| ((n * blocks + b) as u64) << 32;
                'all: for pass in 0..PASSES {
                    for (b, v) in own.iter_mut().enumerate() {
                        if p.stop.load(Relaxed) {
                            break 'all;
                        }
                        for (i, x) in v.iter_mut().enumerate() {
                            *x = pattern(pass, base(b) + i as u64);
                        }
                        black_box(&mut *v);
                        p.done.fetch_add(BLOCK as u64, Relaxed);
                    }
                    // The reading comes after all the writes, so the data leaves the cache.
                    for (b, v) in own.iter().enumerate() {
                        if p.stop.load(Relaxed) {
                            break 'all;
                        }
                        let (bad, first) = check(black_box(v), pass, base(b));
                        r.errors += bad;
                        r.first = r.first.take().or(first);
                        p.done.fetch_add(BLOCK as u64, Relaxed);
                    }
                }
                let mut o = out.lock().unwrap();
                o.tested += (own.len() * BLOCK) as u64;
                o.errors += r.errors;
                o.first = o.first.take().or(r.first);
            });
        }
    });
    let mut r = out.into_inner().unwrap();
    (r.secs, r.stopped) = (start.elapsed().as_secs_f32(), p.stop.load(Relaxed));
    r
}

fn check(v: &[u64], pass: u64, base: u64) -> (u64, Option<String>) {
    let mut bad = 0;
    let mut first = None;
    for (i, x) in v.iter().enumerate() {
        let want = pattern(pass, base + i as u64);
        if *x != want {
            bad += 1;
            first.get_or_insert_with(|| format!("{x:016x} instead of {want:016x}"));
        }
    }
    (bad, first)
}

#[derive(Clone, Debug, Default)]
pub struct CpuResult {
    /// The cores that computed wrongly.
    pub bad: Vec<usize>,
    pub cores: usize,
    /// Speed at the end relative to the start; it drops when the processor heats up.
    pub kept: f32,
    pub secs: f32,
    pub stopped: bool,
}

/// A computation with an always identical result: integers, floating point and cache memory.
fn work(table: &mut [u64; 4096]) -> u64 {
    for (i, x) in table.iter_mut().enumerate() {
        *x = mix(i as u64 + 1);
    }
    let (mut h, mut f) = (0x9e37_79b9_7f4a_7c15u64, 1.0f64);
    for i in 0..200_000u64 {
        let j = (h % 4096) as usize;
        h = mix(h ^ table[j]).rotate_left(7).wrapping_add(i);
        table[j] = h;
        f = (f * 1.000_000_7 + (h & 0xff) as f64).sqrt() + 1.0;
    }
    h ^ f.to_bits()
}

/// Loads all the cores for `secs` seconds and checks every result.
pub fn cpu_test(secs: u32, p: &Progress) -> CpuResult {
    let want = work(&mut [0; 4096]);
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let start = Instant::now();
    let len = Duration::from_secs(secs as u64);
    p.total.store(secs as u64 * 1000, Relaxed);
    p.done.store(0, Relaxed);
    let bad = Mutex::new(Vec::new());
    // How many computations were done in the first and the last fifth.
    let count = [AtomicU64::new(0), AtomicU64::new(0)];
    std::thread::scope(|s| {
        for c in 0..cores {
            let (bad, count) = (&bad, &count);
            s.spawn(move || {
                sys::pin(c);
                let mut table = [0; 4096];
                let mut ok = true;
                while start.elapsed() < len && !p.stop.load(Relaxed) {
                    ok &= work(black_box(&mut table)) == want;
                    let q = start.elapsed().as_secs_f32() / len.as_secs_f32().max(0.001);
                    if q < 0.2 {
                        count[0].fetch_add(1, Relaxed);
                    } else if (0.8..1.0).contains(&q) {
                        count[1].fetch_add(1, Relaxed);
                    }
                    if c == 0 {
                        p.done.store(start.elapsed().as_millis() as u64, Relaxed);
                    }
                }
                if !ok {
                    bad.lock().unwrap().push(c);
                }
            });
        }
    });
    let mut bad = bad.into_inner().unwrap();
    bad.sort();
    let [a, b] = count.map(|c| c.into_inner() as f32);
    CpuResult {
        bad,
        cores,
        kept: if a > 0.0 { b / a } else { 1.0 },
        secs: start.elapsed().as_secs_f32(),
        stopped: p.stop.load(Relaxed),
    }
}

/// The verdict for a disk: `None` when there is nothing to judge from.
pub fn verdict(d: &Drive) -> (Option<bool>, Vec<String>) {
    let mut why = Vec::new();
    if d.failing == Some(true) {
        why.push("the disk itself reports that it is failing".into());
    }
    if let Some(n) = d.media_errors.filter(|n| *n > 0) {
        why.push(count(n, "read/write error"));
    }
    if let Some(n) = d.reallocated.filter(|n| *n > 0) {
        why.push(count(n, "replaced sector"));
    }
    if let Some(n) = d.pending.filter(|n| *n > 0) {
        why.push(format!("{} that can no longer be read", count(n, "sector")));
    }
    if let Some(n) = d.wear.filter(|n| *n >= 90) {
        why.push(format!("wear {n}%"));
    }
    if let Some((left, min)) = d.spare.filter(|s| s.0 < s.1) {
        why.push(format!("spare cells {left}%, below the limit of {min}%"));
    }
    if let Some(t) = d.temp.filter(|t| *t >= 70.0) {
        why.push(format!("too hot: {t:.0} degrees"));
    }
    let known = d.failing.is_some() || d.wear.is_some() || d.reallocated.is_some();
    (if why.is_empty() { known.then_some(true) } else { Some(false) }, why)
}

/// The NVMe health log (page 2, 512 bytes).
pub fn nvme(d: &mut Drive, b: &[u8]) {
    if b.len() < 192 {
        return;
    }
    let big = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    let kelvin = u16::from_le_bytes([b[1], b[2]]);
    if kelvin > 200 {
        d.temp = Some(kelvin as f32 - 273.0);
    }
    d.failing = Some(b[0] != 0);
    d.spare = Some((b[3], b[4]));
    d.wear = Some(b[5]);
    // The unit is 1000 x 512 bytes.
    d.written = Some(big(48).saturating_mul(512_000));
    d.hours = Some(big(128));
    d.unsafe_stops = Some(big(144));
    d.media_errors = Some(big(160));
}

/// The SMART table of SATA disks: 30 rows of 12 bytes each, from position 2.
pub fn ata(d: &mut Drive, b: &[u8]) {
    for r in b.get(2..362).unwrap_or_default().as_chunks::<12>().0 {
        let raw = u32::from_le_bytes([r[5], r[6], r[7], r[8]]) as u64;
        match r[0] {
            5 => d.reallocated = Some(raw),
            // Some models put minutes or other things in the upper bytes.
            9 => d.hours = Some(raw & 0xff_ffff),
            190 | 194 if d.temp.is_none() && (1..100).contains(&r[5]) => d.temp = Some(r[5] as f32),
            197 => d.pending = Some(raw),
            // The "normalized" value falls from 100 towards 0 with wear.
            177 | 202 | 231 | 233 if d.kind.contains("SSD") && d.wear.is_none() => {
                d.wear = Some(100u8.saturating_sub(r[3]));
            }
            _ => {}
        }
    }
}

/// The motherboard, the BIOS and the memory modules, from the SMBIOS tables.
pub fn smbios(mut b: &[u8]) -> Board {
    let mut out = Board::default();
    while b.len() >= 4 && b[1] >= 4 && b.len() > b[1] as usize {
        let (kind, n) = (b[0], b[1] as usize);
        let (s, rest) = b.split_at(n);
        // The texts come after the structure, ended by two zeros.
        let end = rest.windows(2).position(|w| w == [0, 0]).unwrap_or(rest.len());
        let texts: Vec<String> = rest[..end]
            .split(|c| *c == 0)
            .map(|t| String::from_utf8_lossy(t).trim().to_owned())
            .collect();
        let text = |i: usize| {
            let k = s.get(i).copied().unwrap_or(0) as usize;
            k.checked_sub(1).and_then(|k| texts.get(k)).cloned().unwrap_or_default()
        };
        let w = |i: usize| s.get(i..i + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]));
        let join_pair = |a: String, b: String, sep: &str| match (a.is_empty(), b.is_empty()) {
            (true, true) => String::new(),
            (false, true) => a,
            (true, false) => b,
            (false, false) => format!("{a}{sep}{b}"),
        };
        match kind {
            0 => out.bios = join_pair(text(5), text(8), " of "),
            1 => out.system = join_pair(text(4), text(5), " "),
            2 if out.board.is_empty() => out.board = join_pair(text(4), text(5), " "),
            16 => out.ecc = matches!(s.get(6), Some(5 | 6)),
            17 => {
                let size = match w(0xc) {
                    0 | 0xffff => 0,
                    0x7fff => {
                        s.get(0x1c..0x20).map_or(0, |v| {
                            u32::from_le_bytes(v.try_into().unwrap()) as u64 & 0x7fff_ffff
                        }) << 20
                    }
                    v if v & 0x8000 != 0 => (v as u64 & 0x7fff) << 10,
                    v => (v as u64) << 20,
                };
                let kind = match s.get(0x12) {
                    Some(0x18) => "DDR3",
                    Some(0x1a) => "DDR4",
                    Some(0x1d) => "LPDDR3",
                    Some(0x1e) => "LPDDR4",
                    Some(0x22) => "DDR5",
                    Some(0x23) => "LPDDR5",
                    _ => "",
                };
                out.modules.push(Module {
                    slot: text(0x10),
                    size,
                    kind: kind.into(),
                    speed: w(0x15),
                    now: w(0x20),
                    maker: maker(&text(0x17)),
                    part: text(0x1a),
                });
            }
            127 => break,
            _ => {}
        }
        b = rest.get(end + 2..).unwrap_or_default();
    }
    out
}

/// Some BIOSes write the JEDEC code instead of the name.
fn maker(s: &str) -> String {
    let known =
        [("80AD", "SK hynix"), ("80CE", "Samsung"), ("802C", "Micron"), ("0198", "Kingston")];
    known.iter().find(|k| s.starts_with(k.0)).map_or(s, |k| k.1).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_memory_passes_and_bad_does_not() {
        let r = ram_test(128 << 20, &Progress::default());
        assert_eq!((r.errors, r.tested, r.stopped), (0, 128 << 20, false));
        for pass in 0..PASSES {
            let mut v: Vec<u64> = (0..1000).map(|i| pattern(pass, 7 + i)).collect();
            assert_eq!(check(&v, pass, 7).0, 0);
            v[500] ^= 1 << 13;
            assert_eq!(check(&v, pass, 7).0, 1, "a single wrong bit");
        }
    }

    #[test]
    fn processor_computes_the_same() {
        let r = cpu_test(1, &Progress::default());
        assert!(r.bad.is_empty() && r.cores > 0);
    }

    #[test]
    fn nvme_log() {
        let mut b = [0u8; 512];
        b[1..3].copy_from_slice(&310u16.to_le_bytes());
        (b[3], b[4], b[5]) = (100, 10, 7);
        b[128] = 200;
        let mut d = Drive::default();
        assert_eq!(verdict(&d).0, None);
        nvme(&mut d, &b);
        assert_eq!((d.temp, d.wear, d.hours), (Some(37.0), Some(7), Some(200)));
        assert_eq!(verdict(&d).0, Some(true));
        b[160] = 3;
        nvme(&mut d, &b);
        assert_eq!(verdict(&d).0, Some(false));
    }

    #[test]
    fn sata_smart() {
        let mut b = [0u8; 512];
        b[2..14].copy_from_slice(&[5, 0, 0, 100, 100, 8, 0, 0, 0, 0, 0, 0]);
        b[14..26].copy_from_slice(&[194, 0, 0, 60, 60, 41, 0, 20, 0, 0, 0, 0]);
        b[26..38].copy_from_slice(&[9, 0, 0, 90, 90, 0x10, 0x27, 0, 0, 0, 0, 0]);
        let mut d = Drive { kind: "HDD".into(), ..Default::default() };
        ata(&mut d, &b);
        assert_eq!((d.reallocated, d.temp, d.hours), (Some(8), Some(41.0), Some(10000)));
        assert_eq!(verdict(&d).0, Some(false));
    }

    #[test]
    fn smbios_table() {
        let mut s = vec![0u8; 0x22];
        (s[0], s[1], s[0xd], s[0x10], s[0x12]) = (17, 0x22, 0x40, 1, 0x22);
        (s[0x15], s[0x16], s[0x17], s[0x1a]) = (0xc0, 0x12, 2, 3);
        s.extend(b"DIMM1\x0080AD000080AD\0HMCG78 \0\0");
        s.extend([127, 4, 0, 0, 0, 0]);
        let b = smbios(&s);
        assert_eq!(b.modules.len(), 1);
        let m = &b.modules[0];
        assert_eq!((m.size, m.speed, &*m.kind), (16 << 30, 4800, "DDR5"));
        assert_eq!((&*m.slot, &*m.maker, &*m.part), ("DIMM1", "SK hynix", "HMCG78"));
    }

    #[test]
    fn smbios_empty_fields_stay_empty() {
        let mut s = vec![0u8; 9];
        (s[0], s[1]) = (0, 9);
        s.extend([0, 0]);
        let mut sys_rec = vec![0u8; 6];
        (sys_rec[0], sys_rec[1]) = (1, 6);
        sys_rec.extend([0, 0]);
        s.extend(sys_rec);
        let b = smbios(&s);
        assert!(b.bios.is_empty() && b.system.is_empty());
    }
}
