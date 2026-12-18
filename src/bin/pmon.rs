//! The terminal version.
use monitor::{cleanup, health, history, model::*, sampler::*, security, sys};
use std::{collections::HashMap, io::Write, path::Path, time::Duration};

const HELP: &str = "\
pmon - process monitor for the terminal (Plainsight CLI)

  pmon [cpu|mem|io] [-n 20]             processes, sorted
  pmon ports [text]                     connections and ports (e.g. pmon ports 8080)
  pmon who <file or folder>             who holds the file open
  pmon open <program>                   everything a program holds open
  pmon gpu                              graphics card, disks, network
  pmon security                         signatures and question marks
  pmon scan <file>                      scan with the installed antivirus (report only)
  pmon windows                          the open windows and the processes of each
  pmon hardware                         disks, memory, CMOS battery, recorded errors
  pmon space                            how much can be cleaned (deletes nothing)
  pmon unused <folder> [-d days]        files over 10 MB, untouched for that many days
  pmon packages [text] [-d days]        repo packages & orphans, sorted by least used (read-only)
  pmon bin                              what is in the recycle bin and where it came from
  pmon services [text]
  pmon startup                          startup programs
  pmon kill <pid> [--force]             stops a process
  pmon freeze <pid>                     suspends a process without losing its state
  pmon resume <pid>                     resumes a frozen process
  pmon history [\"YYYY-MM-DD HH:MM\"] [-m 60]
                                        usage in a time range (the last hour by default)
  pmon record                           writes the history until Ctrl+C";

fn snapshot() -> Snapshot {
    let mut s = Sampler::default();
    s.sample();
    std::thread::sleep(Duration::from_millis(800));
    s.sample()
}

fn opt(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

/// Writes a table; stops quietly if the output is closed (e.g. `| head`).
fn print(rows: Vec<Vec<String>>, right: &[usize]) {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let w: Vec<usize> = (0..cols)
        .map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0).min(60))
        .collect();
    let mut out = std::io::stdout().lock();
    for r in &rows {
        let cell = |(c, v): (usize, &String)| {
            let w = w[c];
            if right.contains(&c) { format!("{v:>w$}") } else { format!("{v:<w$}") }
        };
        let line: Vec<String> = r.iter().enumerate().map(cell).collect();
        if writeln!(out, "{}", line.join("  ").trim_end()).is_err() {
            return;
        }
    }
}

fn row<const N: usize>(v: [&str; N]) -> Vec<String> {
    v.map(str::to_owned).to_vec()
}

fn days_cutoff(now: i64, days: i64) -> i64 {
    now.saturating_sub(days.clamp(0, 36_500).saturating_mul(86_400))
}

fn history_span(mins: i64) -> i64 {
    mins.clamp(1, 365 * 24 * 60).saturating_mul(60)
}

fn run(args: &[String]) -> Result<(), String> {
    let cmd = args.first().map_or("cpu", String::as_str);
    let text = args.get(1).filter(|a| !a.starts_with('-')).map(|s| s.to_lowercase());
    let has = |s: &str| text.as_ref().is_none_or(|t| s.to_lowercase().contains(t));
    // The second name of a command is the one it had before version 0.6.
    match cmd {
        "cpu" | "mem" | "io" | "-n" => {
            let mut s = snapshot();
            match cmd {
                "mem" => s.procs.sort_by_key(|p| std::cmp::Reverse(p.mem)),
                "io" => s.procs.sort_by(|a, b| b.io.unwrap_or(0.0).total_cmp(&a.io.unwrap_or(0.0))),
                _ => s.procs.sort_by(|a, b| b.cpu.total_cmp(&a.cpu)),
            }
            let n = opt(args, "-n").and_then(|n| n.parse().ok()).unwrap_or(20);
            let mut rows = vec![row(["PID", "NAME", "CPU %", "MEMORY", "I/O /s", "USER"])];
            rows.extend(s.procs.iter().take(n).map(|p| {
                vec![
                    p.key.pid.to_string(),
                    p.name.to_string(),
                    format!("{:.1}", p.cpu),
                    bytes(p.mem as f64),
                    p.io.map_or("-".into(), bytes),
                    p.id.user.to_string(),
                ]
            }));
            print(rows, &[0, 2, 3, 4]);
            let _ = writeln!(
                std::io::stdout(),
                "\nCPU {:.0}%   memory {} of {}   {} processes",
                s.sys.cpu,
                bytes(s.sys.mem_used as f64),
                bytes(s.sys.mem_total as f64),
                s.procs.len()
            );
        }
        "ports" | "porturi" => {
            let names: HashMap<u32, _> =
                sys::processes().into_iter().map(|p| (p.key.pid, p.name)).collect();
            let head = ["PROTO", "LOCAL", "PORT", "REMOTE", "STATE", "PID", "PROCESS"];
            let mut rows = vec![row(head)];
            let mut conns = sys::connections();
            conns.sort_by_key(|c| (c.local_port, c.proto));
            for c in conns {
                let name = c.pid.and_then(|p| names.get(&p)).map_or("?", |n| n);
                if has(&format!("{} {name} {} {}", c.local_port, c.remote, c.state)) {
                    rows.push(vec![
                        c.proto.into(),
                        c.local,
                        c.local_port.to_string(),
                        c.remote,
                        c.state.into(),
                        c.pid.map_or("?".into(), |p| p.to_string()),
                        name.into(),
                    ]);
                }
            }
            print(rows, &[2, 5]);
        }
        "who" | "cine" => {
            let path = args.get(1).ok_or("the path is missing")?;
            let r = sys::lockers(Path::new(path))?;
            if r.lockers.is_empty() {
                println!("No process found.");
            } else {
                let mut rows = vec![row(["PID", "PROCESS", "HOW"])];
                rows.extend(r.lockers.into_iter().map(|l| vec![l.pid.to_string(), l.name, l.how]));
                print(rows, &[0]);
            }
            if let Some(n) = r.note {
                println!("\n{n}");
            }
        }
        "open" | "deschise" => {
            let name = text.as_deref().ok_or("the program name is missing")?;
            let pids: Vec<u32> = sys::processes()
                .iter()
                .filter(|p| p.name.to_lowercase().contains(name) && p.key.pid != std::process::id())
                .map(|p| p.key.pid)
                .collect();
            let (items, hidden) = sys::open_items(&pids);
            let mut rows = vec![row(["PID", "WHAT", "PATH"])];
            rows.extend(items.into_iter().map(|i| vec![i.pid.to_string(), i.kind.into(), i.path]));
            print(rows, &[0]);
            if hidden > 0 {
                println!(
                    "\n{hidden} of {} processes cannot be checked without higher rights.",
                    pids.len()
                );
            }
        }
        "gpu" | "placa" => {
            let mut s = Sampler::detailed();
            s.sample();
            std::thread::sleep(Duration::from_secs(1));
            println!("{:#?}", s.sample().detail);
        }
        "security" | "securitate" => {
            let r = security::scan(&snapshot());
            let mut rows = vec![row(["LEVEL", "PROGRAM", "SIGNED BY", "WHY", "PATH"])];
            rows.extend(r.list.into_iter().map(|f| {
                let level = match f.level {
                    security::Level::Ok => "ok",
                    security::Level::Attention => "caution",
                    security::Level::Check => "CHECK",
                };
                vec![level.into(), f.name, f.sig.signer, f.reasons.join("; "), f.exe]
            }));
            print(rows, &[]);
            println!("\n{} processes with no visible path.", r.hidden);
        }
        "scan" | "scaneaza" => {
            println!("{}", sys::antivirus(args.get(1).ok_or("the path is missing")?)?)
        }
        "hardware" => {
            for d in sys::drives() {
                println!("{:?} {d:#?}", health::verdict(&d));
            }
            println!("{:#?}\n{:#?}\n{:#?}", sys::board(), sys::hw_events(), sys::clock_battery());
            println!("{:#?}", sys::sensors());
        }
        "space" | "spatiu" => {
            let mut rows = vec![row(["ID", "WHAT", "SIZE", "FILES", "NO ACCESS"])];
            rows.extend(sys::places().iter().map(|p| {
                let s = cleanup::measure(p);
                let (id, name) = (p.id.into(), p.name.into());
                vec![id, name, bytes(s.bytes as f64), s.files.to_string(), s.denied.to_string()]
            }));
            print(rows, &[2, 3, 4]);
        }
        "unused" | "nefolosite" => {
            let dir = args.get(1).ok_or("the folder is missing")?;
            let days: i64 =
                opt(args, "-d").or(opt(args, "-z")).and_then(|n| n.parse().ok()).unwrap_or(180);
            let limit = days_cutoff(chrono::Utc::now().timestamp(), days);
            let all = cleanup::big_files(vec![dir.into()], 10 << 20, &health::Progress::default());
            let mut rows = vec![row(["SIZE", "USED", "PATH"])];
            rows.extend(all.into_iter().filter(|f| f.last < limit).map(|f| {
                let day = chrono::DateTime::from_timestamp(f.last, 0).unwrap_or_default();
                let day =
                    if f.never { "no sign".into() } else { day.format("%Y-%m-%d").to_string() };
                vec![bytes(f.size as f64), day, f.path.display().to_string()]
            }));
            print(rows, &[0]);
        }
        "packages" | "bloat" | "pachete" => {
            #[cfg(target_os = "linux")]
            {
                let days: i64 = opt(args, "-d").and_then(|n| n.parse().ok()).unwrap_or(0);
                let all_libs = args.iter().any(|a| a == "--all");
                let now = chrono::Utc::now().timestamp();
                let limit = if days > 0 { days_cutoff(now, days) } else { i64::MAX };
                let r = sys::packages(&history::data_dir());
                let mut rows = vec![row(["SOURCE", "PACKAGE", "SIZE", "LAST USED", "SUMMARY"])];
                for p in r.packages {
                    if (!all_libs && !p.has_app && !p.orphan)
                        || !has(&format!("{} {} {} {}", p.source.label(), p.id, p.name, p.summary))
                    {
                        continue;
                    }
                    if days > 0
                        && !p.orphan
                        && (matches!(p.use_kind, sys::UseKind::RunningNow | sys::UseKind::Unknown)
                            || (p.last_used > 0 && p.last_used >= limit)
                            || (p.last_used == 0 && p.use_kind != sys::UseKind::Never))
                    {
                        continue;
                    }
                    let used = match p.use_kind {
                        sys::UseKind::RunningNow => "running now".into(),
                        sys::UseKind::Never => "no sign of use".into(),
                        sys::UseKind::Unknown => "unknown".into(),
                        _ => chrono::DateTime::from_timestamp(p.last_used, 0)
                            .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
                            .unwrap_or_else(|| "unknown".into()),
                    };
                    let pkg = if p.orphan { format!("{} (orphan)", p.name) } else { p.name };
                    let sz = if p.size > 0 { bytes(p.size as f64) } else { "-".into() };
                    rows.push(vec![p.source.label().into(), pkg, sz, used, p.summary]);
                }
                print(rows, &[2]);
                if r.orphans > 0 {
                    println!("\n{} auto-removable orphan package(s) found.", r.orphans);
                }
                for n in r.notes {
                    println!("\nNote: {n}");
                }
            }
            #[cfg(windows)]
            {
                let apps = sys::store_apps()?;
                let mut rows = vec![row(["ADVICE", "NAME", "PACKAGE", "ABOUT"])];
                for a in apps {
                    if !has(&format!("{} {} {}", a.name, a.full, a.about)) {
                        continue;
                    }
                    let adv = match a.advice {
                        sys::Advice::Useless => "unneeded",
                        sys::Advice::Depends => "depends",
                        sys::Advice::Keep => "keep",
                    };
                    rows.push(vec![adv.into(), a.name, a.full, a.about.into()]);
                }
                print(rows, &[]);
            }
        }
        "bin" | "cos" => {
            let mut all = sys::trash_items();
            all.sort_by_key(|g| std::cmp::Reverse(g.t));
            let mut rows = vec![row(["SIZE", "DELETED", "WAS IN"])];
            rows.extend(all.into_iter().map(|g| {
                let day = chrono::DateTime::from_timestamp(g.t, 0).unwrap_or_default();
                let day = day.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M");
                vec![bytes(g.size as f64), day.to_string(), g.from.display().to_string()]
            }));
            print(rows, &[0]);
        }
        "windows" | "ferestre" => {
            for w in snapshot().windows {
                println!("{:>6}  {}  [{}]  {:?}", w.host, w.name, w.title, w.members);
            }
        }
        "services" | "servicii" => {
            let mut rows = vec![row(["NAME", "STATE", "STARTS", "DESCRIPTION"])];
            rows.extend(
                sys::services()?
                    .into_iter()
                    .filter(|s| has(&format!("{} {} {}", s.name, s.title, s.state)))
                    .map(|s| vec![s.name, s.state, s.start, s.title]),
            );
            print(rows, &[]);
        }
        "startup" | "pornire" => {
            let mut rows = vec![row(["NAME", "ENABLED", "SOURCE", "COMMAND"])];
            rows.extend(sys::startup().into_iter().map(|s| {
                vec![s.name, if s.enabled { "yes" } else { "no" }.into(), s.source, s.command]
            }));
            print(rows, &[]);
        }
        "kill" | "opreste" => {
            let pid: u32 = args.get(1).and_then(|p| p.parse().ok()).ok_or("the PID is missing")?;
            let p = sys::processes()
                .into_iter()
                .find(|p| p.key.pid == pid)
                .ok_or("there is no such process")?;
            if sys::is_critical(pid, &p.name) {
                return Err(format!("{} is a vital system process, I will not stop it", p.name));
            }
            sys::kill(p.key, args.iter().any(|a| a == "--force" || a == "--forta"))?;
            println!("Asked to stop: {} ({pid})", p.name);
        }
        "freeze" | "resume" => {
            let freeze = cmd == "freeze";
            let pid: u32 = args.get(1).and_then(|p| p.parse().ok()).ok_or("the PID is missing")?;
            let p = sys::processes()
                .into_iter()
                .find(|p| p.key.pid == pid)
                .ok_or("there is no such process")?;
            if sys::is_critical(pid, &p.name) {
                return Err(format!("{} is a vital system process, I will not freeze it", p.name));
            }
            sys::set_frozen(p.key, freeze)?;
            println!("{}: {} ({pid})", if freeze { "Frozen" } else { "Resumed" }, p.name);
        }
        "history" | "istoric" => {
            let mins: i64 = opt(args, "-m").and_then(|m| m.parse().ok()).unwrap_or(60);
            let span = history_span(mins);
            let (from, to) = match args.get(1).filter(|a| !a.starts_with('-')) {
                Some(t) => {
                    let t = chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M")
                        .map_err(|_| "write the date as \"YYYY-MM-DD HH:MM\"")?
                        .and_local_timezone(chrono::Local)
                        .earliest()
                        .ok_or("that hour does not exist (clock change)")?
                        .timestamp();
                    (t, t.saturating_add(span - 1))
                }
                None => {
                    let now = chrono::Utc::now().timestamp();
                    (now.saturating_sub(span), now)
                }
            };
            let u = history::usage(&history::data_dir(), from, to);
            if u.is_empty() {
                println!("Nothing recorded in the requested range.");
                return Ok(());
            }
            let mut rows = vec![row(["NAME", "AVG CPU %", "MAX CPU %", "MAX MEMORY", "I/O /s"])];
            rows.extend(u.into_iter().take(20).map(|u| {
                vec![
                    u.name,
                    format!("{:.1}", u.cpu),
                    format!("{:.1}", u.cpu_max),
                    bytes(u.mem as f64),
                    bytes(u.io as f64),
                ]
            }));
            print(rows, &[1, 2, 3, 4]);
        }
        "record" | "inregistreaza" => {
            let dir = history::data_dir();
            let mut r = history::Recorder::open(&dir)
                .ok_or("another program is already writing the history")?;
            println!("Writing the history to {} (Ctrl+C stops)", dir.display());
            let mut s = Sampler::default();
            s.sample();
            loop {
                std::thread::sleep(Duration::from_secs(2));
                r.add(&s.sample(), chrono::Utc::now().timestamp());
                if let Some(e) = r.error.take() {
                    eprintln!("{e}");
                }
            }
        }
        _ => println!("{HELP}"),
    }
    Ok(())
}

/// The words of the command; quotes keep a path with spaces together.
fn split(line: &str) -> Vec<String> {
    let (mut out, mut word, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if any || !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                any = false;
            }
            c => word.push(c),
        }
    }
    if any || !word.is_empty() {
        out.push(word);
    }
    out
}

/// Started with a double click: the window would vanish after the first command, so it waits for more.
fn talk() {
    println!("{HELP}\n\nType a command, with or without \"pmon\" in front. To leave: exit\n");
    loop {
        print!("pmon> ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if !matches!(std::io::stdin().read_line(&mut line), Ok(n) if n > 0) {
            return;
        }
        let mut args = split(&line);
        if args.first().is_some_and(|a| a == "pmon") {
            args.remove(0);
            if args.is_empty() {
                args.push("cpu".into());
            }
        }
        match args.first().map(String::as_str) {
            None => continue,
            Some("exit" | "quit" | "iesire") => return,
            _ => {}
        }
        if let Err(e) = run(&args) {
            println!("Error: {e}");
        }
        println!();
    }
}

fn main() {
    #[cfg(unix)]
    unsafe {
        // Exit quietly when output is piped to tools like `head`.
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let args: Vec<String> =
        std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    if args.first().map(String::as_str) == Some(monitor::update::PROBE) {
        println!("{}", monitor::update::VERSION);
        return;
    }
    if args.first().map(String::as_str) == Some(sys::HELPER) {
        return sys::helper(&args[1..]);
    }
    if args.is_empty() && sys::own_console() {
        return talk();
    }
    if let Err(e) = run(&args) {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_words() {
        let s = split("  who \"C:\\A folder\\a.txt\"  -n 5 \"\"\r\n");
        assert_eq!(s, ["who", "C:\\A folder\\a.txt", "-n", "5", ""]);
    }

    #[test]
    fn huge_time_flags_do_not_overflow() {
        assert!(days_cutoff(1_700_000_000, i64::MAX) < 1_700_000_000);
        assert_eq!(days_cutoff(1_700_000_000, -5), 1_700_000_000);
        assert_eq!(history_span(0), 60);
        assert_eq!(history_span(i64::MAX), 365 * 24 * 60 * 60);
    }
}
