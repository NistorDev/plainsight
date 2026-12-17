//! The Optimize page: usage, cleanup, unused files and (on Windows) debloat.
use super::*;
use crate::{
    cleanup::{self, Answer, Big, Cleaned, Place, Size},
    health::Progress,
};

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Tab {
    #[default]
    Now,
    Clean,
    Map,
    Unused,
    Recover,
    Bloat,
}

pub struct Space {
    /// The tabs of the Optimize and Cleanup pages.
    pub tab: Tab,
    pub ctab: Tab,
    places: Vec<Place>,
    on: HashSet<&'static str>,
    sizes: HashMap<String, Size>,
    measure: Job<Vec<(String, Size)>>,
    measure_admin: Job<Result<Answer, String>>,
    clean: Job<Cleaned>,
    old_windows: Vec<PathBuf>,
    last: Option<Cleaned>,
    /// Through the bin, so it can be recovered.
    keep: bool,
    // unused files
    roots: Vec<(PathBuf, bool)>,
    other: String,
    min_mb: u64,
    /// Days without use; 0 = never opened.
    age: i64,
    find: Job<Vec<Big>>,
    progress: Arc<Progress>,
    picked: HashSet<PathBuf>,
    noted: bool,
    moved: Job<(Vec<PathBuf>, Result<(), String>)>,
}

impl Default for Space {
    fn default() -> Self {
        let places = sys::places();
        Self {
            tab: Tab::Now,
            ctab: Tab::Clean,
            on: places.iter().filter(|p| p.on).map(|p| p.id).collect(),
            places,
            sizes: HashMap::new(),
            measure: Job::default(),
            measure_admin: Job::default(),
            clean: Job::default(),
            old_windows: sys::old_windows(),
            last: None,
            keep: true,
            roots: sys::search_roots().into_iter().map(|p| (p, true)).collect(),
            other: String::new(),
            min_mb: 50,
            age: 180,
            find: Job::default(),
            progress: Arc::default(),
            picked: HashSet::new(),
            noted: sys::access_times(),
            moved: Job::default(),
        }
    }
}

const AGES: [(i64, &str); 6] = [
    (30, "1 month"),
    (90, "3 months"),
    (180, "6 months"),
    (365, "12 months"),
    (730, "2 years"),
    (0, "no sign of being opened"),
];

/// Does the file count as "unused for `age` days"?
fn idle(f: &Big, age: i64, now: i64) -> bool {
    // What appeared recently has not had time to be opened.
    if age == 0 { f.never && f.last < now - 7 * 86400 } else { f.last < now - age * 86400 }
}

impl Space {
    /// The bin has changed: sizes are measured again.
    pub fn forget_sizes(&mut self) {
        self.sizes.clear();
    }
}

impl App {
    pub(super) fn poll_space(&mut self, ctx: &egui::Context) {
        let s = &mut self.space;
        s.measure.poll();
        if let Some(v) = s.measure.value.take() {
            s.sizes.extend(v);
        }
        s.find.poll();
        s.measure_admin.poll();
        s.clean.poll();
        s.moved.poll();
        match s.measure_admin.value.take() {
            Some(Ok(Answer::Sizes(v))) => s.sizes.extend(v),
            Some(Err(e)) => self.say(ctx, false, e),
            _ => {}
        }
        if let Some(c) = self.space.clean.value.take() {
            let mut text = format!("Freed {}.", bytes(c.freed as f64));
            if c.kept > 0 {
                text += &format!(" In the bin: {}.", bytes(c.kept as f64));
            }
            self.recover.stale();
            self.say(ctx, c.errors.is_empty(), text);
            self.space.last = Some(c);
            self.space.sizes.clear();
            self.disks_at = f64::MIN;
        }
        if let Some((files, r)) = self.space.moved.value.take() {
            // What disappeared really was moved, even when part of it failed.
            let gone: HashSet<&PathBuf> = files.iter().filter(|f| !f.exists()).collect();
            if let Some(v) = &mut self.space.find.value {
                v.retain(|b| !gone.contains(&b.path));
            }
            self.space.picked.retain(|p| !gone.contains(p));
            let n = gone.len();
            self.recover.stale();
            match r {
                Ok(()) => self.say(ctx, true, format!("{} moved to the bin.", count(n, "file"))),
                Err(e) => self.say(ctx, false, format!("{n} of {} moved: {e}", files.len())),
            }
        }
    }

    pub(super) fn optimize(&mut self, ui: &mut Ui) {
        if cfg!(windows) {
            let t = &mut self.space.tab;
            tabs(ui, t, &[(Tab::Now, "Usage"), (Tab::Bloat, "Debloat")]);
        }
        match self.space.tab {
            #[cfg(windows)]
            Tab::Bloat => self.bloat(ui),
            _ => self.usage_now(ui),
        }
    }

    pub(super) fn cleaning(&mut self, ui: &mut Ui) {
        let list = [
            (Tab::Clean, "What can be deleted"),
            (Tab::Map, "What fills the disk"),
            (Tab::Unused, "Unused files"),
            (Tab::Recover, "Recovery"),
        ];
        tabs(ui, &mut self.space.ctab, &list);
        match self.space.ctab {
            Tab::Map => self.disk_map(ui),
            Tab::Unused => self.unused(ui),
            Tab::Recover => self.recover(ui),
            _ => self.clean(ui),
        }
    }

    fn clean(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let now = ui.input(|i| i.time);
        if now - self.disks_at > 10.0 && !self.disks.busy() {
            self.disks_at = now;
            self.disks.start(&ctx, sys::disks);
        }
        let s = &mut self.space;
        let busy = s.clean.busy();
        if s.sizes.is_empty() && !s.measure.busy() && !busy {
            let places = s.places.clone();
            s.measure.start(&ctx, move || {
                places.iter().map(|p| (p.id.to_owned(), cleanup::measure(p))).collect()
            });
        }
        ui.horizontal_wrapped(|ui| {
            for d in self.disks.value.iter().flatten() {
                let used = 1.0 - d.free as f32 / d.total.max(1) as f32;
                let color = if used > 0.9 { RED } else { BLUE };
                let (a, b) = (bytes(d.free as f64), bytes(d.total as f64));
                charts::gauge(ui, used, color, &format!("{:.0}%", used * 100.0), &d.name)
                    .on_hover_text(format!("{a} free of {b}"));
            }
        });
        let mut found: Vec<(&str, f64)> = s
            .places
            .iter()
            .filter_map(|p| Some((p.name, s.sizes.get(p.id)?.bytes as f64)))
            .filter(|p| p.1 > 0.0)
            .collect();
        found.sort_by(|a, b| b.1.total_cmp(&a.1));
        if !found.is_empty() {
            let all: f64 = found.iter().map(|f| f.1).sum();
            ui.strong(format!("Found to clean: {}", bytes(all)));
            charts::bar(ui, &charts::shares(&found, "the rest"), bytes);
        }
        ui.add_space(6.0);
        let mut ask = false;
        let mut look = None;
        ui.horizontal(|ui| {
            let total: u64 = s
                .places
                .iter()
                .filter(|p| s.on.contains(p.id))
                .filter_map(|p| s.sizes.get(p.id))
                .map(|v| v.bytes)
                .sum();
            let b = main_button(format!("Clean what is ticked ({})", bytes(total as f64)));
            ask = ui.add_enabled(!busy && !s.measure.busy() && !s.on.is_empty(), b).clicked();
            if ui.add_enabled(!busy, egui::Button::new("Measure again")).clicked() {
                s.sizes.clear();
            }
            let hidden = s.places.iter().any(|p| p.admin) && !self.admin;
            let b = egui::Button::new("Measure as administrator too");
            if hidden
                && ui
                    .add_enabled(!busy && !s.measure_admin.busy(), b)
                    .on_hover_text("Some system folders are not visible otherwise.")
                    .clicked()
            {
                let dir = self.dir.clone();
                s.measure_admin.start(&ctx, move || cleanup::ask_admin(&dir, "measure", &[]));
            }
            if busy || s.measure.busy() || s.measure_admin.busy() {
                ui.spinner();
                ui.label(if busy { "Cleaning..." } else { "Measuring..." });
            }
        });
        ui.checkbox(&mut s.keep, "Go through the bin, so I can recover").on_hover_text(
            "What is yours goes to the bin and can be put back from Recovery; the space is \
                freed when you empty the bin. What belongs to the system is deleted permanently.",
        );
        let mut recover = false;
        if let Some(c) = &s.last {
            let mut text = format!("Last cleanup: {} freed", bytes(c.freed as f64));
            if c.files > 0 {
                text += &format!(", {}", count(c.files, "file"));
            }
            if c.left > 0 {
                text += &format!("; {} left in place (in use or no access)", count(c.left, "item"));
            }
            tint(ui, GREEN, text);
            if c.kept_files > 0 {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "In the bin: {} ({}); the space is freed when you delete them \
                            permanently.",
                        bytes(c.kept as f64),
                        count(c.kept_files, "file")
                    ));
                    recover = ui.button("See in Recovery").clicked();
                });
            }
            for e in &c.errors {
                tint(ui, RED, e);
            }
        }
        ui.add_space(4.0);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for p in &s.places {
                ui.group(|ui| {
                    ends(
                        ui,
                        |ui| {
                            let mut on = s.on.contains(p.id);
                            if ui.checkbox(&mut on, RichText::new(p.name).strong()).clicked()
                                && !s.on.remove(p.id)
                            {
                                s.on.insert(p.id);
                            }
                            if p.admin {
                                ui.label(RichText::new("needs administrator").weak());
                            }
                        },
                        |ui| {
                            match s.sizes.get(p.id) {
                                Some(v) if v.files > 0 => {
                                    ui.strong(bytes(v.bytes as f64));
                                    let some = if v.denied > 0 { "at least " } else { "" };
                                    ui.label(format!("{some}{}", count(v.files, "file")));
                                }
                                Some(v) if v.denied > 0 => {
                                    ui.label("visible only as administrator");
                                }
                                Some(_) if p.paths.is_empty() && p.how == cleanup::How::Special => {
                                    ui.label("known at the end");
                                }
                                Some(_) => {
                                    ui.label(RichText::new("nothing to clean").weak());
                                }
                                None => {}
                            }
                            // More buttons would cover the name.
                            let few = if p.paths.len() > 2 { 1 } else { 2 };
                            for d in p.paths.iter().take(few).rev() {
                                let name = d.file_name().unwrap_or_default().to_string_lossy();
                                let b = ui.button(format!("Open {name}"));
                                if b.on_hover_text(d.display().to_string()).clicked() {
                                    look = Some(d.clone());
                                }
                            }
                        },
                    );
                    ui.label(RichText::new(p.about).weak());
                });
            }
            if !s.old_windows.is_empty() {
                ui.group(|ui| {
                    ends(
                        ui,
                        |ui| {
                            ui.strong("Old Windows installations");
                        },
                        |ui| {
                            if ui.button("Open Disk Cleanup").clicked() {
                                sys::open_system_cleaner();
                            }
                        },
                    );
                    let list: Vec<String> =
                        s.old_windows.iter().map(|p| p.display().to_string()).collect();
                    ui.label(
                        RichText::new(format!(
                            "{}. Only the Windows tool deletes them, with \"Clean up system \
                                files\".",
                            list.join(", ")
                        ))
                        .weak(),
                    );
                });
            }
        });
        if let Some(d) = look {
            // `reveal` selects an item, so we give it one from inside.
            let inside = std::fs::read_dir(&d).ok().and_then(|mut l| l.next()?.ok());
            sys::reveal(&inside.map_or(d, |e| e.path()).display().to_string());
        }
        if recover {
            s.ctab = Tab::Recover;
        }
        if ask {
            self.ask_clean();
        }
    }

    fn ask_clean(&mut self) {
        let s = &self.space;
        let list: Vec<Place> = s.places.iter().filter(|p| s.on.contains(p.id)).cloned().collect();
        let keep = s.keep;
        let safe = |p: &Place| keep && p.how == cleanup::How::Old && !p.admin;
        let name = |v: Vec<&Place>| v.iter().map(|p| p.name).collect::<Vec<_>>().join("\n");
        let (soft, hard): (Vec<&Place>, Vec<&Place>) = list.iter().partition(|p| safe(p));
        let mut text = String::new();
        if !soft.is_empty() {
            text += &format!("These go to the bin and can be recovered:\n{}\n\n", name(soft));
        }
        if !hard.is_empty() {
            text += &format!("These are deleted PERMANENTLY:\n{}\n\n", name(hard));
        }
        if list.iter().any(|p| p.how == cleanup::How::Trash) {
            text += "The bin is emptied first. What is in it is shown on the Recovery tab.";
        }
        let (admin, mut mine): (Vec<Place>, Vec<Place>) = list.into_iter().partition(|p| p.admin);
        // Otherwise what was just put in the bin would be lost too.
        mine.sort_by_key(|p| p.how != cleanup::How::Trash);
        if !admin.is_empty() && !self.admin {
            text += " The system will ask for administrator rights for some of them.";
        }
        self.sure = Some(Sure {
            title: "Clean now?".into(),
            text,
            yes: "Clean",
            act: Box::new(move |app, ctx| {
                let dir = app.dir.clone();
                app.space.last = None;
                app.space.clean.start(ctx, move || {
                    let mut c = Cleaned::default();
                    let f = if keep { cleanup::keep } else { cleanup::clean };
                    mine.iter().for_each(|p| c.add(f(p)));
                    let ids: Vec<String> = admin.iter().map(|p| p.id.to_owned()).collect();
                    if !ids.is_empty() {
                        match cleanup::ask_admin(&dir, "clean", &ids) {
                            Ok(Answer::Cleaned(a)) => c.add(a),
                            Ok(_) => {}
                            Err(e) => c.errors.push(e),
                        }
                    }
                    c
                });
            }),
        });
    }

    fn unused(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let s = &mut self.space;
        let busy = s.find.busy();
        ui.horizontal(|ui| {
            ui.label("Search in:");
            for (p, on) in &mut s.roots {
                ui.checkbox(on, p.display().to_string());
            }
            ui.add(
                egui::TextEdit::singleline(&mut s.other)
                    .hint_text("or only in the folder...")
                    .desired_width(240.0),
            );
        });
        let mut start = false;
        ui.horizontal(|ui| {
            ui.label("Larger than");
            ui.add(egui::DragValue::new(&mut s.min_mb).range(1..=100_000).suffix(" MB"));
            if busy {
                if ui.button("Stop").clicked() {
                    s.progress.stop.store(true, Relaxed);
                }
                ui.spinner();
                ui.label(format!("{} files checked", s.progress.done.load(Relaxed)));
                ctx.request_repaint_after(std::time::Duration::from_millis(300));
            } else {
                start = ui.button(RichText::new("Search").strong()).clicked();
            }
            ui.separator();
            ui.label("Unused for");
            for (d, name) in AGES {
                ui.selectable_value(&mut s.age, d, name);
            }
        });
        if start {
            let one = s.other.trim().trim_matches('"');
            let roots: Vec<PathBuf> = if one.is_empty() {
                s.roots.iter().filter(|r| r.1).map(|r| r.0.clone()).collect()
            } else {
                vec![PathBuf::from(one)]
            };
            if roots.iter().any(|r| !r.is_dir()) || roots.is_empty() {
                self.say(&ctx, false, "Choose a disk or a folder that exists.".into());
                return;
            }
            s.progress = Arc::default();
            s.picked.clear();
            let (p, min) = (s.progress.clone(), s.min_mb << 20);
            s.find.start(&ctx, move || cleanup::big_files(roots, min, &p));
            return;
        }
        ui.label(
            RichText::new(if s.noted {
                if cfg!(windows) {
                    "The date is the last opening, change or copy. Windows, programs, AppData, \
                        .git and cloud-only files are skipped. Star: a scan (antivirus) has \
                        gone over it, so the real date may be newer. Unused does not mean \
                        useless: look before you delete."
                } else {
                    "The date is the last opening, change or copy. System folders, hidden \
                        folders, node_modules and .git are skipped. Star: a scan (backup or \
                        indexer) has gone over it, so the real date may be newer. Unused does \
                        not mean useless: look before you delete."
                }
            } else {
                "WARNING: on this computer the system does not record when a file is opened, \
                    so the date is only that of the last change or copy. \"No sign of \
                    being opened\" is not reliable here."
            })
            .weak(),
        );
        let Some(all) = &s.find.value else {
            if !busy {
                ui.add_space(20.0);
                ui.label(
                    "Press Search. On a large disk it takes from a few seconds to a few minutes.",
                );
            }
            return;
        };
        let now = chrono::Utc::now().timestamp();
        let list: Vec<&Big> = all.iter().filter(|f| idle(f, s.age, now)).collect();
        // What is no longer visible in the list must not be deleted.
        let shown: HashSet<&PathBuf> = list.iter().map(|f| &f.path).collect();
        s.picked.retain(|p| shown.contains(p));
        let mut go = false;
        ui.horizontal(|ui| {
            let sum: u64 = list.iter().map(|f| f.size).sum();
            ui.strong(format!("{}, {}", count(list.len(), "file"), bytes(sum as f64)));
            let part: u64 =
                list.iter().filter(|f| s.picked.contains(&f.path)).map(|f| f.size).sum();
            let text = format!("Move to bin {} ({})", s.picked.len(), bytes(part as f64));
            let b = main_button(text);
            go = ui.add_enabled(!s.picked.is_empty() && !s.moved.busy(), b).clicked();
            if s.moved.busy() {
                ui.spinner();
            }
        });
        map(ui, &list, &mut s.picked, now);
        TableBuilder::new(ui)
            .striped(true)
            .auto_shrink([false, false])
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::exact(26.0))
            .column(Column::exact(86.0))
            .column(Column::exact(150.0))
            .column(Column::initial(260.0).at_least(80.0).resizable(true).clip(true))
            .column(Column::remainder().clip(true))
            .header(26.0, |mut h| {
                for t in ["", "Size", "Last used", "Name", "Folder"] {
                    h.col(|ui| {
                        ui.strong(t);
                    });
                }
            })
            .body(|b| {
                b.rows(24.0, list.len(), |mut r| {
                    let f = list[r.index()];
                    r.col(|ui| {
                        let mut on = s.picked.contains(&f.path);
                        if ui.checkbox(&mut on, "").clicked() && !s.picked.remove(&f.path) {
                            s.picked.insert(f.path.clone());
                        }
                    });
                    r.col(|ui| {
                        ui.label(bytes(f.size as f64));
                    });
                    r.col(|ui| {
                        let mut text = ago(now - f.last);
                        if f.swept.is_some() {
                            text.push_str(" *");
                        }
                        let r = ui.label(text);
                        if let Some(t) = f.swept {
                            r.on_hover_text(format!(
                                "Also read on {}, but together with dozens of unrelated \
                                    files: an antivirus or a backup, not a person.",
                                clock(t, true)
                            ));
                        }
                    });
                    r.col(|ui| {
                        // Only a few files have a kind: beside the name, not in a column of its own.
                        if let Some(k) = cleanup::precious(&f.path) {
                            tint(ui, ORANGE, k)
                                .on_hover_text("It may belong to a program. Check first.");
                        }
                        let name = f.path.file_name().unwrap_or_default().to_string_lossy();
                        ui.add(egui::Label::new(name).truncate());
                    });
                    r.col(|ui| {
                        if ui.small_button("Show").clicked() {
                            sys::reveal(&f.path.display().to_string());
                        }
                        let dir = f.path.parent().map(|p| p.display().to_string());
                        let text = RichText::new(dir.unwrap_or_default()).weak();
                        ui.add(egui::Label::new(text).truncate());
                    });
                });
            });
        if go {
            let files: Vec<PathBuf> = self.space.picked.iter().cloned().collect();
            let odd = files.iter().filter(|f| cleanup::precious(f).is_some()).count();
            let mut text = format!("To the recycle bin: {}.", count(files.len(), "file"));
            if odd > 0 {
                text += &format!(
                    "\n\nWARNING: {odd} seem to belong to a program (databases, virtual \
                        machines, backups)."
                );
            }
            self.sure = Some(Sure {
                title: "Move the files to the bin?".into(),
                text,
                yes: "Move to bin",
                act: Box::new(move |app, ctx| {
                    app.space.moved.start(ctx, move || {
                        let r = sys::trash(&files);
                        (files, r)
                    });
                }),
            });
        }
    }

    /// For captures: starts the search in a small folder.
    pub(super) fn demo_search(&mut self, ctx: &egui::Context) {
        let s = &mut self.space;
        (s.ctab, s.min_mb, s.age) = (Tab::Unused, 50, 30);
        let roots = sys::search_roots();
        let p = s.progress.clone();
        s.find.start(ctx, move || cleanup::big_files(roots, 50 << 20, &p));
    }
}

fn tabs(ui: &mut Ui, at: &mut Tab, list: &[(Tab, &str)]) {
    ui.horizontal(|ui| {
        for (t, name) in list {
            ui.selectable_value(at, *t, *name);
        }
    });
    ui.separator();
}

/// The largest files, area by size; click = tick.
fn map(ui: &mut Ui, list: &[&Big], picked: &mut HashSet<PathBuf>, now: i64) {
    // The list comes sorted by size.
    let top = &list[..list.len().min(40)];
    if top.len() < 2 {
        return;
    }
    let legend = [("ordinary file", BLUE), ("may belong to a program", ORANGE), ("ticked", RED)];
    charts::legend(ui, &legend);
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 170.0), Sense::hover());
    let sizes: Vec<f64> = top.iter().map(|f| f.size as f64).collect();
    for (i, (f, r)) in top.iter().zip(charts::tiles(&sizes, area)).enumerate() {
        let r = r.shrink(1.0);
        let resp = ui.interact(r, ui.scope_id().with(("map", i)), Sense::click());
        let on = picked.contains(&f.path);
        let color = match cleanup::precious(&f.path) {
            _ if on => RED,
            Some(_) => ORANGE,
            None => BLUE,
        };
        let p = ui.painter_at(r);
        // On a light background the faded shades are too pale under white text.
        let fill = if ui.visuals().dark_mode {
            color.gamma_multiply(if resp.hovered() { 0.85 } else { 0.6 })
        } else {
            ink(ui, color).gamma_multiply(if resp.hovered() { 0.85 } else { 1.0 })
        };
        p.rect_filled(r, 3.0, fill);
        let name = f.path.file_name().unwrap_or_default().to_string_lossy();
        if r.width() > 60.0 && r.height() > 34.0 {
            let (at, white) = (r.min + vec2(5.0, 3.0), Color32::WHITE);
            let font = FontId::proportional(12.0);
            p.text(at, Align2::LEFT_TOP, &name, font.clone(), white);
            let size = bytes(f.size as f64);
            p.text(at + vec2(0.0, 15.0), Align2::LEFT_TOP, size, font, white);
        }
        if resp.clicked() && !picked.remove(&f.path) {
            picked.insert(f.path.clone());
        }
        resp.on_hover_text(format!(
            "{}\n{}, used {}\nClick: tick or untick",
            f.path.display(),
            bytes(f.size as f64),
            ago(now - f.last)
        ));
    }
    ui.add_space(4.0);
}

fn ago(secs: i64) -> String {
    match secs / 86400 {
        0 => "today".into(),
        1 => "yesterday".into(),
        d if d < 60 => format!("{d} days ago"),
        d if d < 730 => format!("{} months ago", d / 30),
        d => format!("{} years ago", d / 365),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_filter() {
        let now = 1000 * 86400;
        let f = |days: i64, never| Big {
            path: PathBuf::new(),
            size: 1,
            last: now - days * 86400,
            never,
            swept: None,
        };
        assert!(idle(&f(40, false), 30, now) && !idle(&f(20, false), 30, now));
        assert!(idle(&f(40, true), 0, now) && !idle(&f(400, false), 0, now));
        assert!(!idle(&f(2, true), 0, now), "just appeared");
    }
}
