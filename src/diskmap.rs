//! How much each folder on a disk takes. Only reads.
use crate::{
    health::Progress,
    sys::{self, DiskMeter},
};
use std::{
    fs,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

/// Files smaller than this appear together, per folder.
const SMALL: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
    /// All the small files of a folder.
    Small,
}

#[derive(Debug)]
pub struct Item {
    pub name: Box<str>,
    pub kind: Kind,
    parent: u32,
    /// How much it takes on disk, with everything inside.
    pub size: u64,
    pub files: u64,
    /// The ones inside sit in a row.
    kids: Range<u32>,
}

/// The root is item 0; a parent always comes before its children.
pub struct Map {
    pub root: PathBuf,
    items: Vec<Item>,
    /// Folders we were not allowed into.
    pub denied: u64,
    pub stopped: bool,
    /// Used on the whole disk, when the root is an entire disk.
    pub used: Option<u64>,
}

impl Map {
    pub fn get(&self, i: u32) -> &Item {
        &self.items[i as usize]
    }

    pub fn parent(&self, i: u32) -> Option<u32> {
        (i != 0).then(|| self.get(i).parent)
    }

    /// What is in a folder, from large to small.
    pub fn inside(&self, i: u32) -> Vec<u32> {
        let mut v: Vec<u32> = self.get(i).kids.clone().filter(|&k| self.get(k).size > 0).collect();
        v.sort_by_key(|&k| std::cmp::Reverse(self.get(k).size));
        v
    }

    /// From the root to the item.
    pub fn trail(&self, i: u32) -> Vec<u32> {
        let mut v = vec![i];
        while let Some(p) = self.parent(v[v.len() - 1]) {
            v.push(p);
        }
        v.reverse();
        v
    }

    /// The path on disk; small files have none of their own, so they give the folder.
    pub fn path(&self, i: u32) -> PathBuf {
        let mut p = self.root.clone();
        let names = self.trail(i).into_iter().skip(1).map(|k| self.get(k));
        p.extend(names.filter(|k| k.kind != Kind::Small).map(|k| &*k.name));
        p
    }

    /// How much is used on the disk but not visible in folders.
    pub fn unseen(&self) -> u64 {
        match self.used {
            Some(u) if !self.stopped => u.saturating_sub(self.items[0].size),
            _ => 0,
        }
    }
}

struct Found {
    items: Vec<Item>,
    todo: Vec<(u32, PathBuf)>,
}

/// `p.done` and `p.total` are in bytes; the total is zero for an ordinary folder.
pub fn scan(root: PathBuf, p: &Progress) -> Result<Map, String> {
    fs::read_dir(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    let disk = sys::disks().into_iter().find(|d| Path::new(&d.name) == root);
    let used = disk.map(|d| d.total.saturating_sub(d.free));
    p.total.store(used.unwrap_or(0), Relaxed);
    let meter = DiskMeter::new(&root);
    let top = Item {
        name: root.display().to_string().into(),
        kind: Kind::Folder,
        parent: 0,
        size: 0,
        files: 0,
        kids: 0..0,
    };
    let found = Mutex::new(Found { items: vec![top], todo: vec![(0, root.clone())] });
    let (busy, denied) = (AtomicUsize::new(1), AtomicU64::new(0));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while busy.load(Relaxed) > 0 && !p.stop.load(Relaxed) {
                    let next = found.lock().unwrap().todo.pop();
                    let Some((me, dir)) = next else {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    };
                    let kids = folder(me, &dir, &meter, &denied);
                    p.done.fetch_add(kids.iter().map(|k| k.size).sum(), Relaxed);
                    let mut f = found.lock().unwrap();
                    let at = f.items.len() as u32;
                    f.items[me as usize].kids = at..at + kids.len() as u32;
                    for (i, k) in kids.into_iter().enumerate() {
                        if k.kind == Kind::Folder {
                            busy.fetch_add(1, Relaxed);
                            f.todo.push((at + i as u32, dir.join(&*k.name)));
                        }
                        f.items.push(k);
                    }
                    drop(f);
                    busy.fetch_sub(1, Relaxed);
                }
            });
        }
    });
    let mut items = found.into_inner().unwrap().items;
    for i in (1..items.len()).rev() {
        let (parent, size, files) = (items[i].parent as usize, items[i].size, items[i].files);
        items[parent].size += size;
        items[parent].files += files;
    }
    let (denied, stopped) = (denied.into_inner(), p.stop.load(Relaxed));
    Ok(Map { root, items, denied, stopped, used })
}

fn folder(me: u32, dir: &Path, meter: &DiskMeter, denied: &AtomicU64) -> Vec<Item> {
    let mut out = Vec::new();
    let item = |name: &str, kind, size, files| {
        let name = name.into();
        Item { name, kind, parent: me, size, files, kids: 0..0 }
    };
    let Ok(list) = fs::read_dir(dir) else {
        denied.fetch_add(1, Relaxed);
        return out;
    };
    let (mut size, mut files) = (0, 0);
    for e in list.flatten() {
        // Without following links: otherwise the same folder would be counted twice.
        let Ok(m) = e.metadata() else { continue };
        let name = e.file_name();
        if m.is_dir() {
            // A name that is not valid text could not be found again.
            if let Some(n) = name.to_str().filter(|_| meter.enter(&m)) {
                out.push(item(n, Kind::Folder, 0, 0));
            }
        } else if m.is_file() {
            let n = meter.size(&e, &m);
            if n >= SMALL {
                out.push(item(&name.to_string_lossy(), Kind::File, n, 1));
            } else {
                (size, files) = (size + n, files + 1);
            }
        }
    }
    if files > 0 {
        out.push(item("small files", Kind::Small, size, files));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_add_up_per_folder() {
        let d = std::env::temp_dir().join(format!("pmon-map-{}", std::process::id()));
        fs::create_dir_all(d.join("a/b")).unwrap();
        fs::create_dir_all(d.join("empty")).unwrap();
        fs::write(d.join("a/b/large.bin"), vec![1; 3 << 20]).unwrap();
        fs::write(d.join("a/one.txt"), vec![1; 5000]).unwrap();
        fs::write(d.join("a/two.txt"), vec![1; 5000]).unwrap();
        fs::write(d.join("medium.bin"), vec![1; 2 << 20]).unwrap();
        let link = d.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.join("a"), &link).unwrap();
        #[cfg(windows)]
        std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &d.join("a")])
            .output()
            .unwrap();
        assert!(link.exists());
        let m = scan(d.clone(), &Progress::default()).unwrap();
        let top: Vec<&str> = m.inside(0).iter().map(|&i| &*m.get(i).name).collect();
        assert_eq!(top, ["a", "medium.bin"], "by size, without the link and the empty folder");
        assert_eq!(m.get(0).files, 4);
        let a = m.inside(0)[0];
        let small = m.inside(a)[1];
        assert_eq!((m.get(small).kind, m.get(small).files), (Kind::Small, 2));
        assert!((10_000..40_000).contains(&m.get(small).size), "{}", m.get(small).size);
        assert_eq!(m.path(small), d.join("a"));
        let big = m.inside(m.inside(a)[0])[0];
        assert_eq!(m.path(big), d.join("a").join("b").join("large.bin"));
        assert_eq!(m.trail(big).len(), 4);
        assert_eq!(m.get(a).size, m.inside(a).iter().map(|&i| m.get(i).size).sum::<u64>());
        assert_eq!((m.unseen(), m.denied), (0, 0));
        fs::remove_dir_all(d).unwrap();
        assert!(scan("does-not-exist-at-all".into(), &Progress::default()).is_err());
    }

    /// How long it takes and how close it is to what the system says: `cargo test -- --ignored whole_disk`.
    #[test]
    #[ignore]
    fn whole_disk() {
        for d in sys::disks() {
            let t = std::time::Instant::now();
            let m = scan(d.name.clone().into(), &Progress::default()).unwrap();
            println!(
                "{} {:.1} s, {} items, found {}, used {}, no access {}",
                d.name,
                t.elapsed().as_secs_f32(),
                m.items.len(),
                crate::model::bytes(m.get(0).size as f64),
                crate::model::bytes((d.total - d.free) as f64),
                m.denied
            );
            for i in m.inside(0).into_iter().take(8) {
                println!("   {} {}", crate::model::bytes(m.get(i).size as f64), m.get(i).name);
            }
        }
    }
}
