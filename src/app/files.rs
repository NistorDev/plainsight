//! The Locked files page: who holds a file, or everything a program holds open.
use super::*;

pub struct Files {
    by_program: bool,
    path: String,
    locks: Job<(String, Result<LockReport, String>)>,
    program: String,
    /// (program searched, what it has open, hidden processes, number of processes)
    items: Job<(String, Vec<OpenItem>, usize, usize)>,
    show: [bool; 3],
    hide_system: bool,
    grid: Grid,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            by_program: false,
            path: String::new(),
            locks: Job::default(),
            program: String::new(),
            items: Job::default(),
            show: [true, true, false],
            hide_system: true,
            grid: Grid::new(0, false),
        }
    }
}

impl Files {
    pub fn poll(&mut self) {
        self.locks.poll();
        self.items.poll();
    }
}

impl App {
    /// Finds who holds the given file.
    pub(super) fn who_holds(&mut self, ctx: &egui::Context, path: String) {
        self.page = Page::Files;
        self.files.by_program = false;
        self.files.path = path;
        self.find_locks(ctx);
    }

    /// Shows what the app that the process belongs to has open.
    pub(super) fn show_open(&mut self, ctx: &egui::Context, key: Key) {
        let Some(p) = self.snap.procs.iter().find(|p| p.key == key) else { return };
        let name = nice(p).to_owned();
        let pids = subtree(&self.snap.procs, key).iter().map(|k| k.pid).collect();
        self.page = Page::Files;
        self.files.by_program = true;
        self.files.program.clone_from(&name);
        self.load_open(ctx, name, pids);
    }

    fn load_open(&mut self, ctx: &egui::Context, name: String, pids: Vec<u32>) {
        let titles = self.snap.procs.iter().filter(|p| pids.contains(&p.key.pid)).filter_map(|p| {
            let path = p.title.as_ref()?.to_string();
            Some(OpenItem { pid: p.key.pid, kind: "window", path })
        });
        let mut items: Vec<OpenItem> = titles.collect();
        self.files.items.start(ctx, move || {
            let (files, hidden) = sys::open_items(&pids);
            let ports = sys::connections().into_iter().filter(|c| c.state == "listening");
            let ports = ports.filter_map(|c| {
                let pid = c.pid.filter(|p| pids.contains(p))?;
                let path = format!("{} {}:{}", c.proto, c.local, c.local_port);
                Some(OpenItem { pid, kind: "port", path })
            });
            items.extend(ports);
            items.extend(files);
            (name, items, hidden, pids.len())
        });
    }

    fn find_program(&mut self, ctx: &egui::Context) {
        let f = self.files.program.trim().to_lowercase();
        if f.is_empty() {
            return;
        }
        let p = &self.snap.procs;
        let hit = |p: &Proc| {
            p.name.to_lowercase().contains(&f)
                || p.id.app.to_lowercase().contains(&f)
                || p.key.pid.to_string() == f
        };
        let mut pids: HashSet<u32> = HashSet::new();
        for q in p.iter().filter(|p| hit(p)) {
            pids.insert(q.key.pid);
        }
        let pids: Vec<u32> = pids.into_iter().collect();
        if pids.is_empty() {
            let text = format!("No program named \"{}\" is running now.", self.files.program);
            return self.say(ctx, false, text);
        }
        let name = self.files.program.trim().to_owned();
        self.load_open(ctx, name, pids);
    }

    fn find_locks(&mut self, ctx: &egui::Context) {
        let path = self.files.path.trim().trim_matches('"').to_owned();
        if !path.is_empty() {
            self.files.locks.start(ctx, move || {
                let r = sys::lockers(std::path::Path::new(&path));
                (path, r)
            });
        }
    }

    pub(super) fn files(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.files.by_program, false, "Who holds a file");
            ui.selectable_value(&mut self.files.by_program, true, "What a program has open");
        });
        ui.add_space(4.0);
        if self.files.by_program { self.program_files(ui) } else { self.file_holders(ui) }
    }

    fn program_files(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut go = false;
        ui.horizontal(|ui| {
            let e = ui.add(
                egui::TextEdit::singleline(&mut self.files.program)
                    .hint_text("Program name, e.g. brave, code, excel")
                    .desired_width(320.0),
            );
            if std::mem::take(&mut self.focus_filter) {
                e.request_focus();
            }
            go = e.lost_focus() && ui.input(|i| i.key_pressed(K::Enter));
            go |= ui.button("Search").clicked();
            if self.files.items.value.is_some() && ui.button("Another program").clicked() {
                self.files.items.value = None;
                self.files.program.clear();
            }
            if self.files.items.busy() {
                ui.spinner();
            }
        });
        if go {
            self.find_program(&ctx);
        }
        let Some((name, items, hidden, n)) = &self.files.items.value else {
            return self.pick_program(ui);
        };
        let root = std::env::var("WINDIR").unwrap_or_default().to_lowercase();
        let system = |i: &OpenItem| {
            let p = i.path.to_lowercase();
            (!root.is_empty() && p.starts_with(&root))
                || ["/usr/lib", "/usr/share", "/lib", "/dev/", "/proc/", "/sys/", "/nix/store"]
                    .iter()
                    .any(|s| p.starts_with(s))
        };
        let of = |k: &str| items.iter().filter(|i| i.kind == k).count();
        ui.horizontal(|ui| {
            ui.strong(format!("{name}: {}", count(n, "process")));
            let kinds = [("Files", "file"), ("Folders", "folder"), ("Libraries", "library")];
            for (on, (label, k)) in self.files.show.iter_mut().zip(kinds) {
                ui.checkbox(on, format!("{label} ({})", of(k)));
            }
            ui.checkbox(&mut self.files.hide_system, "Hide system files");
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.files.grid.filter)
                    .hint_text("Filter the results")
                    .desired_width(320.0),
            );
            if *hidden > 0 {
                let text =
                    format!("{hidden} of {n} processes cannot be checked without higher rights.");
                ui.label(RichText::new(text).color(ink(ui, ORANGE)));
            }
        });
        let roles: HashMap<u32, &Proc> = self.snap.procs.iter().map(|p| (p.key.pid, p)).collect();
        let [files, folders, libs] = self.files.show;
        let rows: Vec<Vec<Cell>> = items
            .iter()
            .filter(|i| match i.kind {
                "file" => files,
                "folder" => folders,
                "library" => libs,
                _ => true,
            })
            .filter(|i| !self.files.hide_system || !system(i))
            .map(|i| {
                let who = roles.get(&i.pid).map_or(String::new(), |p| {
                    if p.id.role.is_empty() { p.name.to_string() } else { p.id.role.to_string() }
                });
                vec![t(i.kind), t(&*i.path), t(who), n_(i.pid as f64, i.pid.to_string())]
            })
            .collect();
        let heads = [("What", 80.0), ("Path", 640.0), ("Subprocess", 200.0), ("PID", 60.0)];
        self.files.grid.show(ui, "open", &heads, &rows);
    }

    /// The running apps, so the name does not have to be typed.
    fn pick_program(&mut self, ui: &mut Ui) {
        let snap = self.snap.clone();
        let (_, roots, groups) = families(&snap.procs);
        let mut apps: Vec<usize> =
            (0..roots.len()).filter(|&i| roots[i] == i && groups[i] == Group::App).collect();
        apps.sort_by_key(|&i| nice(&snap.procs[i]).to_lowercase());
        ui.label(RichText::new("Or choose a running app:").weak());
        let mut pick = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for i in apps {
                let p = &snap.procs[i];
                ui.horizontal(|ui| {
                    self.icons.show(ui, &p.id.exe, &p.name);
                    if ui.button(nice(p)).clicked() {
                        pick = Some(p.key);
                    }
                    let title = p.title.as_deref().unwrap_or_default();
                    ui.add(egui::Label::new(RichText::new(title).weak()).truncate());
                });
            }
        });
        if let Some(k) = pick {
            self.show_open(&ui.ctx().clone(), k);
        }
    }

    fn file_holders(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ui.label("Drag a file or folder anywhere onto the window, or type its path.");
        let mut go = false;
        ui.horizontal(|ui| {
            let w = ui.available_width() - 110.0;
            let e = ui.add(
                egui::TextEdit::singleline(&mut self.files.path)
                    .hint_text(if cfg!(windows) { r"D:\Company\invoices.dbf" } else { "/srv/data" })
                    .desired_width(w),
            );
            go = e.lost_focus() && ui.input(|i| i.key_pressed(K::Enter));
            go |= ui.button("Search").clicked();
        });
        if go {
            self.find_locks(&ctx);
        }
        if self.files.locks.busy() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Searching...");
            });
            return;
        }
        let mut stop = None;
        match &self.files.locks.value {
            None => {}
            Some((path, Err(e))) => {
                tint(ui, RED, format!("{path}: {e}"));
            }
            Some((path, Ok(r))) => {
                ui.add_space(6.0);
                if r.lockers.is_empty() {
                    ui.strong(format!("No process found holding {path}"));
                } else {
                    let who = match r.lockers.len() {
                        1 => "One process holds".to_owned(),
                        n => format!("{n} processes hold"),
                    };
                    ui.strong(format!("{who} {path}"));
                }
                if let Some(note) = &r.note {
                    ui.label(RichText::new(note).weak());
                }
                egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                    for l in &r.lockers {
                        let p = self.snap.procs.iter().find(|p| p.key.pid == l.pid);
                        ui.group(|ui| {
                            ends(
                                ui,
                                |ui| {
                                    self.icons.show(ui, p.map_or("", |p| &p.id.exe), &l.name);
                                    ui.strong(&l.name);
                                    ui.label(format!("PID {}", l.pid));
                                    ui.label(RichText::new(&l.how).weak());
                                },
                                |ui| {
                                    if ui
                                        .button(RichText::new("Stop").color(ink(ui, RED)))
                                        .clicked()
                                    {
                                        stop = Some(p.map(|p| p.key));
                                    }
                                },
                            );
                        });
                    }
                });
            }
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(
                "It only sees programs on this computer, not other stations that \
                open the file over the network.",
            )
            .weak(),
        );
        match stop {
            Some(Some(k)) => self.ask_kill(&ctx, k, false, false),
            Some(None) => self.say(&ctx, true, "The process has closed in the meantime.".into()),
            None => {}
        }
    }
}
