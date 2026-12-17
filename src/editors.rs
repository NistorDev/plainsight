//! VS Code and its relatives (Cursor, VSCodium...) keep all windows in a single process.
//! Which subprocess belongs to which window is learned from the command line and their logs.
use crate::{model::*, roles, sys};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

const MARK: &str = "--vscode-window-config=";

#[derive(Clone, Debug, Default, PartialEq)]
struct Editor {
    host: u32,
    /// The extension host; it also serves as identity on Linux.
    ext: u32,
    folder: String,
    members: Vec<u32>,
}

/// Remembers the split and rebuilds it only when editor processes appear or vanish.
#[derive(Default)]
pub struct Editors {
    seen: Vec<Key>,
    tries: u32,
    list: Vec<Editor>,
}

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().find_map(|a| a.strip_prefix(name))
}

impl Editors {
    /// Fills in the windows with their folder and processes.
    pub fn apply(&mut self, procs: &[Proc], wins: &mut Vec<Win>) {
        let hosts: HashSet<u32> =
            procs.iter().filter(|p| p.id.cmd.contains(MARK)).map(|p| p.ppid).collect();
        if hosts.is_empty() {
            self.list.clear();
            self.seen.clear();
            return;
        }
        let kids: Vec<&Proc> = procs.iter().filter(|p| hosts.contains(&p.ppid)).collect();
        let keys: Vec<Key> = kids.iter().map(|p| p.key).collect();
        if keys != self.seen {
            (self.seen, self.tries) = (keys, 0);
        }
        // The log is written a few moments after the new process, so we retry for a while.
        if self.tries < 8 {
            self.tries += 1;
            self.list = hosts.iter().flat_map(|h| find(*h, &kids)).collect();
        }
        for h in hosts {
            let mine: Vec<&Editor> = self.list.iter().filter(|e| e.host == h).collect();
            merge(h, &mine, wins);
        }
    }
}

fn merge(host: u32, editors: &[&Editor], wins: &mut Vec<Win>) {
    let mut left: Vec<&Editor> = editors.to_vec();
    let fill = |w: &mut Win, e: &Editor| {
        w.members = e.members.clone();
        if !e.folder.is_empty() {
            w.name = e.folder.as_str().into();
        }
    };
    let mut blank = Vec::new();
    let real = wins.iter().any(|w| w.host == host);
    for (i, w) in wins.iter_mut().enumerate().filter(|w| w.1.host == host) {
        // The title: "file - folder - profile - Visual Studio Code"
        let hit = left.iter().position(|e| {
            !e.folder.is_empty() && w.title.split(" - ").any(|s| s.trim() == e.folder)
        });
        match hit {
            Some(j) => fill(w, left.remove(j)),
            None => blank.push(i),
        }
    }
    if let ([i], [e]) = (&blank[..], &left[..]) {
        fill(&mut wins[*i], e);
    }
    // On Linux titles cannot be read: the folder name remains.
    if !real {
        wins.extend(left.iter().map(|e| {
            let name: std::sync::Arc<str> =
                if e.folder.is_empty() { "Window without a folder" } else { &e.folder }.into();
            Win {
                id: e.ext as u64,
                host,
                title: name.clone(),
                name,
                real: false,
                members: e.members.clone(),
            }
        }));
    }
}

struct Log {
    ext: u32,
    /// When the window was opened, in Unix seconds.
    born: f64,
    folder: String,
}

fn find(host: u32, kids: &[&Proc]) -> Vec<Editor> {
    let kids: Vec<&Proc> = kids.iter().copied().filter(|p| p.ppid == host).collect();
    let args: Vec<Vec<String>> = kids.iter().map(|p| roles::split(&p.id.cmd)).collect();
    let Some(base) = args.iter().find_map(|a| arg(a, "--user-data-dir=")).map(PathBuf::from) else {
        return vec![];
    };
    let live: HashSet<u32> = kids.iter().map(|p| p.key.pid).collect();
    let logs = logs(&base, &live);
    let start = |p: &Proc| sys::unix_start(p.key);
    // The pages of a window carry the same identifier.
    let mut pages: HashMap<&str, (f64, Vec<u32>)> = HashMap::new();
    for (p, a) in kids.iter().zip(&args) {
        if let Some(id) = arg(a, MARK) {
            let e = pages.entry(id).or_insert((f64::MAX, vec![]));
            e.0 = e.0.min(start(p));
            e.1.push(p.key.pid);
        }
    }
    let mut pages: Vec<(f64, Vec<u32>)> = pages.into_values().collect();
    pages.sort_by(|a, b| a.0.total_cmp(&b.0));
    let pairs = pair(&logs.iter().map(|l| l.born).collect::<Vec<_>>(), &pages);
    let ext_at: HashMap<u32, f64> = kids
        .iter()
        .filter(|p| logs.iter().any(|l| l.ext == p.key.pid))
        .map(|p| (p.key.pid, start(p)))
        .collect();
    let mut out: Vec<Editor> = logs
        .iter()
        .zip(pairs)
        .map(|(l, page)| {
            let mut members = page.map(|i| pages[i].1.clone()).unwrap_or_default();
            members.push(l.ext);
            Editor { host, ext: l.ext, folder: l.folder.clone(), members }
        })
        .collect();
    // The helpers (search, file watching) start right after the extension host.
    for (p, a) in kids.iter().zip(&args) {
        let helper = arg(a, "--utility-sub-type=").is_some_and(|s| s.contains("NodeService"));
        if !helper || ext_at.contains_key(&p.key.pid) {
            continue;
        }
        let t = start(p);
        let near: Vec<usize> = (0..out.len())
            .filter(|&i| ext_at.get(&out[i].ext).is_some_and(|e| (0.0..5.0).contains(&(t - e))))
            .collect();
        // Two windows started at once: we do not guess.
        if let [i] = near[..] {
            out[i].members.push(p.key.pid);
        }
    }
    out
}

/// For each window, the group of pages started just before it.
fn pair(born: &[f64], pages: &[(f64, Vec<u32>)]) -> Vec<Option<usize>> {
    let mut out = vec![None; born.len()];
    let mut order: Vec<usize> = (0..born.len()).collect();
    order.sort_by(|&a, &b| born[a].total_cmp(&born[b]));
    let mut used = HashSet::new();
    for i in order {
        let hit = (0..pages.len())
            .filter(|j| !used.contains(j) && (-2.0..60.0).contains(&(born[i] - pages[*j].0)))
            .max_by(|&a, &b| pages[a].0.total_cmp(&pages[b].0));
        if let Some(j) = hit {
            used.insert(j);
            out[i] = Some(j);
        }
    }
    let free: Vec<usize> = (0..pages.len()).filter(|j| !used.contains(j)).collect();
    let mut alone = out.iter_mut().filter(|o| o.is_none());
    if let ([j], Some(o), None) = (&free[..], alone.next(), alone.next()) {
        *o = Some(*j);
    }
    out
}

/// The windows open now, from the logs of the latest starts.
fn logs(base: &Path, live: &HashSet<u32>) -> Vec<Log> {
    let dir = |p: &Path| -> Vec<PathBuf> {
        fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect()
    };
    let mut runs = dir(&base.join("logs"));
    runs.sort();
    for run in runs.iter().rev().take(6) {
        let list: Vec<Log> = dir(run)
            .iter()
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("window")))
            .filter_map(|w| {
                let t = fs::read(w.join("exthost").join("exthost.log")).ok()?;
                parse(&String::from_utf8_lossy(&t), live, base)
            })
            .collect();
        if !list.is_empty() {
            return list;
        }
    }
    vec![]
}

fn parse(t: &str, live: &HashSet<u32>, base: &Path) -> Option<Log> {
    let mut ext = None;
    for l in t.lines() {
        if let Some(r) = l.split("Extension host with pid ").nth(1)
            && r.trim_end().ends_with("started")
        {
            ext = r.split(' ').next()?.parse().ok();
        }
    }
    let ext = ext.filter(|p| live.contains(p))?;
    let born = chrono::NaiveDateTime::parse_from_str(t.get(..23)?, "%Y-%m-%d %H:%M:%S%.f")
        .ok()?
        .and_local_timezone(chrono::Local)
        .earliest()?
        .timestamp_millis() as f64
        / 1000.0;
    let hash =
        t.rsplit("workspaceStorage").next().filter(|r| r.len() < t.len()).map(|r| {
            r.chars().skip(1).take_while(|c| c.is_ascii_alphanumeric()).collect::<String>()
        });
    let folder = hash
        .filter(|h| !h.is_empty())
        .and_then(|h| {
            let f = base.join("User").join("workspaceStorage").join(h).join("workspace.json");
            let v: serde_json::Value = serde_json::from_slice(&fs::read(f).ok()?).ok()?;
            let url = v.get("folder").or(v.get("workspace"))?.as_str()?.to_owned();
            Some(last_part(&url))
        })
        .unwrap_or_default();
    Some(Log { ext, born, folder })
}

/// `file:///d%3A/New%20messages` -> `New messages`
fn last_part(url: &str) -> String {
    let b = url.trim_end_matches('/').rsplit('/').next().unwrap_or_default().as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let hex = if b[i] == b'%' { b.get(i + 1..i + 3) } else { None };
        match hex.and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()) {
            Some(c) => {
                out.push(c);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    let s = String::from_utf8_lossy(&out).into_owned();
    s.strip_suffix(".code-workspace").map(|n| format!("{n} (Workspace)")).unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_and_folder() {
        assert_eq!(last_part("file:///d%3A/New%20messages/"), "New messages");
        assert_eq!(last_part("file:///c%3A/x/a.code-workspace"), "a (Workspace)");
        let t = "2026-12-16 10:22:13.642 [info] Extension host with pid 1380 \
            started\n2026-12-16 10:22:16.588 [info] Extension host with pid 1380 exiting \
            with code 0\n2026-12-16 10:22:17.229 [info] Extension host with pid 26968 \
            started\n";
        let live = HashSet::from([26968]);
        assert_eq!(parse(t, &live, Path::new("x")).unwrap().ext, 26968);
        assert!(
            parse(t, &HashSet::from([1380]), Path::new("x")).is_none(),
            "the old host has exited"
        );
    }

    #[test]
    fn windows_find_their_pages() {
        let p = |t: f64| (t, vec![]);
        assert_eq!(pair(&[200.0, 11.0], &[p(10.0), p(199.0)]), [Some(1), Some(0)]);
        // A page restarted after a crash: it is the only one left unmatched.
        assert_eq!(pair(&[11.0, 200.0], &[p(10.0), p(900.0)]), [Some(0), Some(1)]);
    }

    #[test]
    fn title_leads_to_folder() {
        let w = |id, title: &str| Win {
            id,
            host: 1,
            name: title.into(),
            title: title.into(),
            real: true,
            members: vec![],
        };
        let e = |ext, f: &str| Editor { host: 1, ext, folder: f.into(), members: vec![ext] };
        let mut v =
            vec![w(1, "a.txt - Messages - VS"), w(2, "Welcome - VS"), w(3, "b - Accounts - VS")];
        let (a, b, c) = (e(10, "Accounts"), e(20, "Messages"), e(30, ""));
        merge(1, &[&a, &b, &c], &mut v);
        let got: Vec<u32> = v.iter().map(|w| w.members[0]).collect();
        assert_eq!(got, [20, 30, 10]);
        assert_eq!((&*v[0].name, &*v[1].name), ("Messages", "Welcome - VS"));
    }
}
