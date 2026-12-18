//! The Locked files page: who holds a file, or everything a program holds open.
use super::*;

pub struct Files {
    by_program: bool,
    path: String,
    locks: Job<(String, Result<LockReport, String>)>,
    pub(super) recheck_on_kill: bool,
    pub(super) recheck_at: Option<f64>,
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
            recheck_on_kill: false,
            recheck_at: None,
            program: String::new(),
            items: Job::default(),
            show: [true, true, false],
            hide_system: true,
            grid: Grid::new(0, false),
        }
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    let hex = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(hi), Some(lo)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn normalize_path_for(raw: &str, windows: bool) -> String {
    let line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .unwrap_or("")
        .trim();
    let unquoted = if (line.starts_with('"') && line.ends_with('"') && line.len() >= 2)
        || (line.starts_with('\'') && line.ends_with('\'') && line.len() >= 2)
    {
        &line[1..line.len() - 1]
    } else {
        line
    }
    .trim();
    if unquoted.len() >= 7 && unquoted[..7].eq_ignore_ascii_case("file://") {
        let mut rest = &unquoted[7..];
        if rest.len() >= 10 && rest[..10].eq_ignore_ascii_case("localhost/") {
            rest = &rest[9..];
        }
        let decoded = percent_decode(rest);
        if windows {
            let trimmed = if decoded.len() >= 3
                && decoded.starts_with('/')
                && decoded.as_bytes()[1].is_ascii_alphabetic()
                && decoded.as_bytes()[2] == b':'
            {
                &decoded[1..]
            } else {
                &decoded
            };
            return trimmed.replace('/', "\\");
        }
        return decoded;
    }
    unquoted.to_owned()
}

pub(super) fn normalize_path(raw: &str) -> String {
    normalize_path_for(raw, cfg!(windows))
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
        self.files.path = normalize_path(&path);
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
        let path = normalize_path(&self.files.path);
        self.files.path.clone_from(&path);
        self.files.recheck_at = None;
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
            go |= ui.add(main_button("Search")).clicked();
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
        let now = ui.input(|i| i.time);
        if let Some(at) = self.files.recheck_at {
            if now >= at && !self.files.locks.busy() {
                self.files.recheck_at = None;
                self.find_locks(&ctx);
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            }
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let stroke_color = if hovering {
            ink(ui, BLUE)
        } else {
            ui.visuals().widgets.noninteractive.bg_stroke.color
        };
        let fill = if hovering { BLUE.gamma_multiply(0.14) } else { ui.visuals().faint_bg_color };
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(if hovering { 2.0 } else { 1.0 }, stroke_color))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let msg = if hovering {
                    RichText::new("Release to inspect & unlock this file or folder")
                        .color(ink(ui, BLUE))
                        .strong()
                } else {
                    RichText::new(
                        "Drag & drop a file or folder here, paste with Ctrl+V / Paste, or type its path.",
                    )
                    .weak()
                };
                ui.label(msg);
            });
        ui.add_space(6.0);

        let prev = self.files.path.clone();
        let ctrl_v = ui.input(|i| i.modifiers.command && i.key_pressed(K::V));
        let pasted_event = ui.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Paste(s) => Some(s.clone()),
                _ => None,
            })
        });
        let mut go = false;
        let mut paste_clicked = false;
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 170.0).max(160.0);
            let e = ui.add(
                egui::TextEdit::singleline(&mut self.files.path)
                    .hint_text(if cfg!(windows) { r"D:\Company\invoices.dbf" } else { "/srv/data" })
                    .desired_width(w),
            );
            if std::mem::take(&mut self.focus_filter) {
                e.request_focus();
            }
            go = e.lost_focus() && ui.input(|i| i.key_pressed(K::Enter));
            paste_clicked = ui
                .button("Paste")
                .on_hover_text("Paste a copied file or path from the clipboard (Ctrl+V).")
                .clicked();
            go |= ui.add(main_button("Search")).clicked();
        });
        if paste_clicked {
            if let Some(raw) = sys::clipboard_path() {
                let norm = normalize_path(&raw);
                if !norm.is_empty() {
                    self.files.path = norm;
                    go = true;
                } else {
                    self.say(&ctx, false, "Clipboard does not contain a file or path.".into());
                }
            } else {
                self.say(&ctx, false, "Clipboard does not contain a file or path.".into());
            }
        } else if ctrl_v && self.files.path == prev {
            // Handles both unfocused Ctrl+V and copied Explorer/file-manager files (CF_HDROP / URI).
            if let Some(raw) =
                pasted_event.filter(|s| !s.trim().is_empty()).or_else(sys::clipboard_path)
            {
                let norm = normalize_path(&raw);
                if !norm.is_empty() {
                    self.files.path = norm;
                    go = true;
                }
            }
        } else if self.files.path != prev && pasted_event.is_some() {
            let norm = normalize_path(&self.files.path);
            if norm != self.files.path {
                self.files.path = norm;
            }
        }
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
        let mut unlock_all: Option<(Vec<Key>, String)> = None;
        let mut freeze_act: Option<(Key, bool)> = None;
        let mut refresh = false;
        match &self.files.locks.value {
            None => {}
            Some((path, Err(e))) => {
                tint(ui, RED, format!("{path}: {e}"));
            }
            Some((path, Ok(r))) => {
                ui.add_space(6.0);
                let live_keys: Vec<Key> = r
                    .lockers
                    .iter()
                    .filter_map(|l| self.snap.procs.iter().find(|p| p.key.pid == l.pid))
                    .filter(|p| !sys::is_critical(p.key.pid, &p.name))
                    .map(|p| p.key)
                    .collect();
                ends(
                    ui,
                    |ui| {
                        if r.lockers.is_empty() {
                            ui.strong(format!("No process found holding {path}"));
                        } else {
                            let who = match r.lockers.len() {
                                1 => "One process holds".to_owned(),
                                n => format!("{n} processes hold"),
                            };
                            ui.strong(format!("{who} {path}"));
                        }
                    },
                    |ui| {
                        refresh = ui.button("Refresh").clicked();
                        if !live_keys.is_empty() {
                            let label = if live_keys.len() == 1 {
                                "Unlock (Stop process)".to_owned()
                            } else {
                                format!("Unlock (Stop all {})", live_keys.len())
                            };
                            let btn = egui::Button::new(RichText::new(label).color(Color32::WHITE))
                                .fill(RED_FILL);
                            if ui
                                .add(btn)
                                .on_hover_text(
                                    "Stop the locking process(es) so you can move, rename, or delete the file.",
                                )
                                .clicked()
                            {
                                let title = format!(
                                    "{} holding {path}",
                                    count(live_keys.len(), "process")
                                );
                                unlock_all = Some((live_keys.clone(), title));
                            }
                        }
                    },
                );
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
                                    if p.is_some_and(|p| p.frozen) {
                                        ui.label(
                                            RichText::new("[Frozen]").color(ink(ui, BLUE)).strong(),
                                        );
                                    }
                                    ui.label(RichText::new(&l.how).weak());
                                },
                                |ui| {
                                    if ui
                                        .button(RichText::new("Stop").color(ink(ui, RED)))
                                        .clicked()
                                    {
                                        stop = Some(p.map(|p| p.key));
                                    }
                                    if let Some(proc) = p.filter(|p| procs::can_freeze(p)) {
                                        let (label, color) = if proc.frozen {
                                            ("Resume", GREEN)
                                        } else {
                                            ("Freeze", BLUE)
                                        };
                                        if ui
                                            .button(RichText::new(label).color(ink(ui, color)))
                                            .on_hover_text(
                                                "Pause or resume this process without closing it.",
                                            )
                                            .clicked()
                                        {
                                            freeze_act = Some((proc.key, !proc.frozen));
                                        }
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
        if refresh {
            self.find_locks(&ctx);
        }
        if let Some((keys, title)) = unlock_all {
            self.files.recheck_on_kill = true;
            self.ask_stop(&ctx, keys, title, false);
        }
        if let Some((k, freeze)) = freeze_act {
            self.freeze_keys(&ctx, &[k], freeze);
        }
        match stop {
            Some(Some(k)) => {
                self.files.recheck_on_kill = true;
                self.ask_kill(&ctx, k, false, false);
            }
            Some(None) => self.say(&ctx, true, "The process has closed in the meantime.".into()),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_pasted_paths_and_file_uris() {
        assert_eq!(
            normalize_path_for("  \"C:\\Users\\Demo\\my file.docx\" \r\n", true),
            r"C:\Users\Demo\my file.docx"
        );
        assert_eq!(
            normalize_path_for("file:///C:/Users/Demo/my%20file.docx\n", true),
            r"C:\Users\Demo\my file.docx"
        );
        assert_eq!(
            normalize_path_for("file://localhost/C:/Data/test%231.dbf", true),
            r"C:\Data\test#1.dbf"
        );
        assert_eq!(
            normalize_path_for("# comment\nfile:///home/user/my%20doc.pdf\n", false),
            "/home/user/my doc.pdf"
        );
        assert_eq!(normalize_path_for("'/srv/data/file.txt'", false), "/srv/data/file.txt");
    }
}
