//! The window: pages, tables and charts drawn with egui.
use crate::{cleanup, history, model::*, roles, sampler::*, security, sys, tray, update, watch};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Key as K, Layout, Pos2, Rect, RichText, Sense, Stroke,
    Ui, pos2, vec2,
};
use egui_extras::{Column, TableBuilder};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::Ordering::Relaxed,
        mpsc::{Receiver, Sender, channel},
    },
};

#[cfg(windows)]
mod bloat;
#[cfg(target_os = "linux")]
#[path = "linux_bloat.rs"]
mod bloat;
mod care;
mod charts;
mod disk;
mod files;
mod hw;
mod perf;
mod ports;
mod procs;
mod recover;
mod space;
mod version;
use procs::nice;

const GREEN: Color32 = Color32::from_rgb(43, 166, 122);
const BLUE: Color32 = Color32::from_rgb(66, 133, 224);
const ORANGE: Color32 = Color32::from_rgb(217, 116, 44);
const RED: Color32 = Color32::from_rgb(214, 72, 72);
const PURPLE: Color32 = Color32::from_rgb(158, 112, 222);
/// Under white text: GREEN itself is too light for it.
const GREEN_FILL: Color32 = Color32::from_rgb(23, 121, 86);
const RED_FILL: Color32 = Color32::from_rgb(186, 40, 40);

/// The button that does what the page is for: filled, so it stands out from the others.
fn main_button(text: impl Into<String>) -> egui::Button<'static> {
    let text = RichText::new(text.into()).color(Color32::WHITE);
    egui::Button::new(text).fill(Color32::from_rgb(31, 99, 191))
}

/// The accent colors as text: on a light background they need darker shades to be read.
fn ink(ui: &Ui, c: Color32) -> Color32 {
    let dark = ui.visuals().dark_mode;
    let pairs = [
        (GREEN, GREEN, Color32::from_rgb(23, 121, 86)),
        (BLUE, BLUE, Color32::from_rgb(31, 99, 191)),
        (ORANGE, ORANGE, Color32::from_rgb(168, 79, 18)),
        (RED, Color32::from_rgb(232, 96, 96), Color32::from_rgb(186, 40, 40)),
        (PURPLE, PURPLE, Color32::from_rgb(117, 70, 184)),
    ];
    match pairs.iter().find(|p| p.0 == c) {
        Some(p) if dark => p.1,
        Some(p) => p.2,
        None => c,
    }
}

fn tint(ui: &mut Ui, c: Color32, text: impl Into<RichText>) -> egui::Response {
    let c = ink(ui, c);
    ui.colored_label(c, text)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Procs,
    Perf,
    Hardware,
    History,
    Alerts,
    Files,
    Ports,
    Security,
    Optimize,
    Clean,
    Services,
    Startup,
}

impl Page {
    pub const ALL: [(Page, &'static str); 12] = [
        (Page::Procs, "Processes"),
        (Page::Perf, "Performance"),
        (Page::Hardware, "Hardware"),
        (Page::History, "History"),
        (Page::Alerts, "Alerts"),
        (Page::Clean, "Cleanup"),
        (Page::Optimize, "Optimize"),
        (Page::Security, "Security"),
        (Page::Files, "Locked files"),
        (Page::Ports, "Ports"),
        (Page::Services, "Services"),
        (Page::Startup, "Startup"),
    ];
}

/// A slow read done on another thread. A new request replaces the old one.
struct Job<T> {
    rx: Option<Receiver<T>>,
    value: Option<T>,
}

impl<T> Default for Job<T> {
    fn default() -> Self {
        Self { rx: None, value: None }
    }
}

impl<T: Send + 'static> Job<T> {
    fn start(&mut self, ctx: &egui::Context, f: impl FnOnce() -> T + Send + 'static) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
        self.rx = Some(rx);
    }
    fn poll(&mut self) {
        let Some(r) = self.rx.as_ref() else { return };
        match r.try_recv() {
            Ok(v) => {
                self.value = Some(v);
                self.rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
    fn busy(&self) -> bool {
        self.rx.is_some()
    }
}

#[derive(Clone)]
enum Cell {
    Text(String),
    Num(f64, String),
}

impl Cell {
    fn text(&self) -> &str {
        match self {
            Cell::Text(s) | Cell::Num(_, s) => s,
        }
    }
    fn cmp(&self, o: &Cell) -> Ordering {
        match (self, o) {
            (Cell::Num(a, _), Cell::Num(b, _)) => a.total_cmp(b),
            _ => self.text().to_lowercase().cmp(&o.text().to_lowercase()),
        }
    }
}

fn t(s: impl Into<String>) -> Cell {
    Cell::Text(s.into())
}
fn n_(v: f64, s: impl Into<String>) -> Cell {
    Cell::Num(v, s.into())
}

/// Simple table, sortable, with a filter.
struct Grid {
    filter: String,
    sort: (usize, bool),
}

impl Grid {
    fn new(col: usize, desc: bool) -> Self {
        Self { filter: String::new(), sort: (col, desc) }
    }

    fn show(&mut self, ui: &mut Ui, id: &str, heads: &[(&str, f32)], rows: &[Vec<Cell>]) {
        let f = self.filter.trim().to_lowercase();
        let mut view: Vec<&Vec<Cell>> = rows
            .iter()
            .filter(|r| f.is_empty() || r.iter().any(|c| c.text().to_lowercase().contains(&f)))
            .collect();
        let (col, desc) = self.sort;
        view.sort_by(|a, b| {
            let o = a[col].cmp(&b[col]);
            if desc { o.reverse() } else { o }
        });
        ui.push_id(id, |ui| {
            let mut tb = TableBuilder::new(ui)
                .striped(true)
                .auto_shrink([false, false])
                .cell_layout(Layout::left_to_right(Align::Center));
            for (i, (_, w)) in heads.iter().enumerate() {
                tb = tb.column(if i + 1 == heads.len() {
                    Column::remainder().at_least(*w).clip(true)
                } else {
                    Column::initial(*w).at_least(40.0).resizable(true).clip(true)
                });
            }
            tb.header(26.0, |mut h| {
                for (i, (name, _)) in heads.iter().enumerate() {
                    h.col(|ui| head(ui, name, i, &mut self.sort, i > 0));
                }
            })
            .body(|b| {
                b.rows(24.0, view.len(), |mut r| {
                    for c in view[r.index()] {
                        r.col(|ui| {
                            let x = ui.add(egui::Label::new(c.text()).truncate());
                            x.context_menu(|ui| {
                                if ui.button("Copy").clicked() {
                                    ui.ctx().copy_text(c.text().to_owned());
                                    ui.close();
                                }
                                let path = c.text();
                                let file = path.get(1..3) == Some(":\\") || path.starts_with('/');
                                if file && ui.button("Show in folder").clicked() {
                                    sys::reveal(path);
                                    ui.close();
                                }
                            });
                        });
                    }
                });
            });
        });
    }
}

/// Column header that is clicked to sort.
fn head<C: PartialEq + Copy>(
    ui: &mut Ui,
    name: &str,
    col: C,
    sort: &mut (C, bool),
    desc_first: bool,
) {
    let on = sort.0 == col;
    let text = RichText::new(name).strong();
    if ui.add(egui::Button::new(text).frame(false)).clicked() {
        *sort = (col, if on { !sort.1 } else { desc_first });
    }
    if on {
        let (r, _) = ui.allocate_exact_size(vec2(8.0, 18.0), Sense::hover());
        triangle(ui, r.center(), if sort.1 { Point::Down } else { Point::Up });
    }
}

struct Ask {
    keys: Vec<Key>,
    title: String,
    force: bool,
}

type Act = Box<dyn FnOnce(&mut App, &egui::Context)>;

/// Question before something that cannot be undone.
struct Sure {
    title: String,
    text: String,
    yes: &'static str,
    act: Act,
}

pub struct App {
    engine: Engine,
    dir: PathBuf,
    admin: bool,
    page: Page,
    snap: Arc<Snapshot>,
    paused: bool,
    focus_filter: bool,
    tree: procs::Tree,
    icons: Icons,
    selected: Option<Key>,
    /// Does the chosen process have low priority?
    gentle: Option<(Key, bool)>,
    ask: Option<Ask>,
    sure: Option<Sure>,
    toast: Option<(f64, bool, String)>,
    alerts_rx: Receiver<watch::Alert>,
    part: perf::Part,
    disks: Job<Vec<Disk>>,
    disks_at: f64,
    files: files::Files,
    ports: ports::Ports,
    care: care::Care,
    space: space::Space,
    disk: disk::DiskMap,
    recover: recover::Recover,
    traffic: Job<Result<cleanup::Answer, String>>,
    hw: hw::Hw,
    version: version::Version,
    bloat: bloat::Bloat,
    services: Job<Result<Vec<Service>, String>>,
    services_grid: Grid,
    range_h: i64,
    points: Job<(i64, i64, Vec<history::Point>)>,
    points_at: f64,
    span: Option<(i64, i64)>,
    drag: Option<i64>,
    usage: Job<(i64, i64, Vec<history::Usage>)>,
    usage_grid: Grid,
    show_at: f64,
    shots: Option<Shots>,
    shot_step: usize,
}

/// Saves one image of each page (`--captures folder`), for checking.
struct Shots {
    dir: PathBuf,
    at: usize,
    since: f64,
    rx: Option<Receiver<Arc<egui::ColorImage>>>,
}

fn style(ctx: &egui::Context) {
    // Segoe UI looks better on Windows; elsewhere the bundled fonts stay.
    #[cfg(windows)]
    if let Some(font) = std::env::var_os("WINDIR")
        .and_then(|w| std::fs::read(PathBuf::from(w).join(r"Fonts\segoeui.ttf")).ok())
    {
        let mut f = egui::FontDefinitions::default();
        f.font_data.insert("segoe".into(), Arc::new(egui::FontData::from_owned(font)));
        f.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "segoe".into());
        ctx.set_fonts(f);
    }
    for (theme, text) in [(egui::Theme::Dark, 225), (egui::Theme::Light, 35)] {
        let mut v = theme.default_visuals();
        v.widgets.noninteractive.fg_stroke.color = Color32::from_gray(text);
        v.weak_text_color = Some(Color32::from_gray(if text > 128 { 150 } else { 100 }));
        if theme == egui::Theme::Light {
            // The default link blue is too pale to read on white.
            v.hyperlink_color = Color32::from_rgb(31, 99, 191);
        }
        ctx.set_visuals_of(theme, v);
    }
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 5.0);
        s.interaction.selectable_labels = false;
        for f in s.text_styles.values_mut() {
            f.size = (f.size + 1.0).max(12.0);
        }
    });
}

impl App {
    pub fn new(ctx: &egui::Context, dir: PathBuf, shots: Option<PathBuf>) -> Self {
        style(ctx);
        let (c, c2) = (ctx.clone(), ctx.clone());
        let (tx, alerts_rx) = channel();
        let engine = Engine::start(
            dir.clone(),
            false,
            move || c.request_repaint(),
            move |a| {
                let _ = tx.send(a);
                c2.request_repaint();
            },
        );
        Self {
            engine,
            dir,
            admin: sys::elevated(),
            page: Page::Procs,
            snap: Arc::default(),
            paused: false,
            focus_filter: false,
            tree: procs::Tree::default(),
            icons: Icons::new(ctx),
            selected: None,
            gentle: None,
            ask: None,
            sure: None,
            toast: None,
            alerts_rx,
            part: perf::Part::Cpu,
            disks: Job::default(),
            disks_at: f64::MIN,
            files: files::Files::default(),
            ports: ports::Ports::default(),
            care: care::Care::default(),
            space: space::Space::default(),
            disk: disk::DiskMap::default(),
            recover: recover::Recover::default(),
            traffic: Job::default(),
            hw: hw::Hw::default(),
            version: version::Version::default(),
            bloat: bloat::Bloat::default(),
            services: Job::default(),
            services_grid: Grid::new(0, false),
            range_h: 6,
            points: Job::default(),
            points_at: f64::MIN,
            span: None,
            drag: None,
            usage: Job::default(),
            usage_grid: Grid::new(1, true),
            show_at: 0.0,
            shots: shots.map(|dir| Shots { dir, at: 0, since: 0.0, rx: None }),
            shot_step: usize::MAX,
        }
    }

    /// The background process asked for the window to come to the front (click on the tray icon).
    fn come_forward(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if now - self.show_at > 0.4 {
            self.show_at = now;
            if std::fs::remove_file(self.dir.join(tray::SHOW)).is_ok() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
    }

    fn shoot(&mut self, ctx: &egui::Context) {
        let Some(s) = &mut self.shots else { return };
        let now = ctx.input(|i| i.time);
        ctx.request_repaint();
        if let Some(img) = s.rx.as_ref().and_then(|r| r.try_recv().ok()) {
            let mut out =
                format!("P6\n{} {}\n255\n", img.resolution()[0], img.resolution()[1]).into_bytes();
            out.extend(img.pixels().iter().flat_map(|p| [p.r(), p.g(), p.b()]));
            let _ = std::fs::create_dir_all(&s.dir);
            if let Err(e) = std::fs::write(s.dir.join(format!("{:02}.ppm", s.at)), out) {
                eprintln!("{e}");
            }
            (s.rx, s.since, s.at) = (None, now, s.at + 1);
        } else if s.rx.is_none() && now - s.since > 3.0 {
            let (tx, rx) = channel();
            let c = ctx.clone();
            ctx.request_screenshot(move |i| {
                let _ = tx.send(i);
                c.request_repaint();
            });
            s.rx = Some(rx);
        }
        // Runs only once, when the step begins.
        let step = s.at;
        if self.shot_step == step {
            return;
        }
        self.shot_step = step;
        let me = self.snap.procs.iter().find(|p| p.key.pid == std::process::id()).map(|p| p.key);
        // The app with the most subprocesses, expanded.
        let (_, roots, groups) = families(&self.snap.procs);
        let mut size: HashMap<usize, usize> = HashMap::new();
        roots
            .iter()
            .filter(|r| groups[**r] == Group::App)
            .for_each(|r| *size.entry(*r).or_default() += 1);
        let big = size.into_iter().max_by_key(|v| v.1).map(|v| self.snap.procs[v.0].key);
        if let Some(p) = Page::ALL.get(step) {
            self.page = p.0;
            return;
        }
        match step - 1 {
            11 => self.go_to(big),
            12 => {
                if let Some(k) = big {
                    self.show_open(ctx, k);
                }
            }
            13 => (self.page, self.part) = (Page::Perf, perf::Part::Gpu(0)),
            14 => self.part = perf::Part::Mem,
            15 => self.part = perf::Part::Disk(0),
            16 => self.part = perf::Part::Net(0),
            17 => {
                self.go_to(me);
                if let Some(k) = me {
                    self.ask_kill(ctx, k, false, false);
                }
            }
            18 => {
                self.ask = None;
                ctx.set_theme(egui::Theme::Light);
                let exe = std::env::current_exe().unwrap_or_default();
                self.who_holds(ctx, exe.display().to_string());
            }
            19 => (self.page, self.selected) = (Page::Procs, None),
            20 => {
                ctx.set_theme(egui::Theme::Dark);
                self.page = Page::Clean;
            }
            21 => self.demo_search(ctx),
            22 => {}
            23 => (self.page, self.space.tab) = (Page::Optimize, space::Tab::Bloat),
            24 => {
                self.page = Page::Hardware;
                self.demo_tests(ctx);
            }
            25 => {
                self.page = Page::Security;
                self.version.show = true;
            }
            26 => {
                self.version.show = false;
                // A process started just for this check: the page must refresh by itself.
                let ours = |p: &&Proc| p.name.starts_with("stop-test");
                let keys: Vec<Key> = self.snap.procs.iter().filter(ours).map(|p| p.key).collect();
                if !keys.is_empty() {
                    self.kill_now(ctx, Ask { keys, title: "sample".into(), force: false });
                }
            }
            27 => {
                self.page = Page::Clean;
                self.demo_map(ctx);
            }
            28 | 30 => {}
            29 => self.demo_enter(),
            31 => self.space.ctab = space::Tab::Recover,
            _ => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    fn say(&mut self, ctx: &egui::Context, ok: bool, text: String) {
        self.toast = Some((ctx.input(|i| i.time) + if ok { 4.0 } else { 9.0 }, ok, text));
    }

    fn ask_kill(&mut self, ctx: &egui::Context, key: Key, tree: bool, force: bool) {
        let Some(p) = self.snap.procs.iter().find(|p| p.key == key) else { return };
        let keys = if tree { subtree(&self.snap.procs, key) } else { vec![key] };
        let name = p.name.clone();
        let title = if keys.len() > 1 {
            format!(
                "{name} (PID {}) and {} started by it",
                key.pid,
                count(keys.len() - 1, "process")
            )
        } else {
            format!("{name} (PID {})", key.pid)
        };
        self.ask_stop(ctx, keys, title, force);
    }

    fn ask_stop(&mut self, ctx: &egui::Context, keys: Vec<Key>, title: String, force: bool) {
        let vital = self
            .snap
            .procs
            .iter()
            .find(|p| keys.contains(&p.key) && sys::is_critical(p.key.pid, &p.name))
            .map(|p| p.name.clone());
        if let Some(v) = vital {
            self.say(ctx, false, format!("{v} is a vital system process, I will not stop it."));
            return;
        }
        self.ask = Some(Ask { keys, title, force });
    }

    /// The question from `sure`; runs the action only after a "yes".
    fn make_sure(&mut self, ctx: &egui::Context) {
        let Some(q) = &self.sure else { return };
        let (mut go, mut no) = (false, false);
        let m = egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.heading(&q.title);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| ui.label(&q.text));
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let b =
                    egui::Button::new(RichText::new(q.yes).color(Color32::WHITE)).fill(RED_FILL);
                go = ui.add(b).clicked();
                no = ui.button("Cancel").clicked();
            });
        });
        if go {
            let q = self.sure.take().unwrap();
            (q.act)(self, ctx);
        } else if no || m.should_close() {
            self.sure = None;
        }
    }

    fn confirm(&mut self, ctx: &egui::Context) {
        let Some(ask) = &self.ask else { return };
        let (mut go, mut no) = (false, false);
        let m = egui::Modal::new(egui::Id::unique("stop")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading(if ask.force { "Force it to stop?" } else { "Stop the process?" });
            ui.label(&ask.title);
            ui.label(RichText::new("Unsaved data in it is lost.").weak());
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let b =
                    egui::Button::new(RichText::new("Stop").color(Color32::WHITE)).fill(RED_FILL);
                go = ui.add(b).clicked();
                no = ui.button("Cancel").clicked();
            });
        });
        if go {
            let ask = self.ask.take().unwrap();
            self.kill_now(ctx, ask);
        } else if no || m.should_close() {
            self.ask = None;
            self.files.recheck_on_kill = false;
        }
    }

    fn kill_now(&mut self, ctx: &egui::Context, ask: Ask) {
        let total = ask.keys.len();
        self.care.stopped(&ask.keys, ctx.input(|i| i.time));
        let errors: Vec<String> =
            ask.keys.iter().filter_map(|k| sys::kill(*k, ask.force).err()).collect();
        if std::mem::take(&mut self.files.recheck_on_kill) {
            self.files.recheck_at = Some(ctx.input(|i| i.time) + 0.5);
        }
        match errors.first() {
            None => self.say(ctx, true, format!("Asked to stop: {}", ask.title)),
            Some(e) if total == 1 => self.say(ctx, false, format!("It did not stop: {e}")),
            Some(e) => {
                let bad = errors.len();
                self.say(ctx, false, format!("{bad} of {total} did not stop: {e}"));
            }
        }
    }

    pub(super) fn freeze_keys(&mut self, ctx: &egui::Context, keys: &[Key], freeze: bool) {
        let mut allowed = Vec::new();
        for &k in keys {
            if k.pid == std::process::id() {
                continue;
            }
            let ok = self.snap.procs.iter().find(|p| p.key == k).is_none_or(procs::can_freeze);
            if ok {
                allowed.push(k);
            }
        }
        if allowed.is_empty() {
            self.say(
                ctx,
                false,
                "Cannot freeze or resume a protected system process or Plainsight itself.".into(),
            );
            return;
        }
        let errors: Vec<String> =
            allowed.iter().filter_map(|k| sys::set_frozen(*k, freeze).err()).collect();
        let verb = if freeze { "Frozen" } else { "Resumed" };
        let total = allowed.len();
        match errors.first() {
            None if total == 1 => {
                let k = allowed[0];
                let name =
                    self.snap.procs.iter().find(|p| p.key == k).map(nice).unwrap_or("process");
                self.say(ctx, true, format!("{verb}: {name} (PID {})", k.pid));
            }
            None => self.say(ctx, true, format!("{verb} {}.", count(total, "process"))),
            Some(e) if total == 1 => self.say(ctx, false, format!("Could not change state: {e}")),
            Some(e) => {
                let bad = errors.len();
                let act = if freeze { "freeze" } else { "resume" };
                self.say(ctx, false, format!("{bad} of {total} could not {act}: {e}"));
            }
        }
    }

    fn history(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        let ctx = ui.ctx().clone();
        let mut reload = now - self.points_at > 60.0;
        ui.horizontal(|ui| {
            for (h, name) in [
                (1, "1 hour"),
                (6, "6 hours"),
                (24, "24 hours"),
                (72, "3 days"),
                (168, "7 days"),
                (720, "30 days"),
            ] {
                if ui.selectable_label(self.range_h == h, name).clicked() {
                    self.range_h = h;
                    reload = true;
                }
            }
            if self.span.is_some() && ui.button("Whole range").clicked() {
                self.span = None;
                reload = true;
            }
            if self.points.busy() || self.usage.busy() {
                ui.spinner();
            }
        });
        if reload && !self.points.busy() {
            self.points_at = now;
            let (dir, to) = (self.dir.clone(), chrono::Utc::now().timestamp());
            let from = to - self.range_h * 3600;
            self.points.start(&ctx, move || (from, to, history::points(&dir, from, to)));
            if self.span.is_none() {
                self.load_usage(&ctx, from, to);
            }
        }
        if !self.engine.shared.recording.load(Relaxed) {
            tint(
                ui,
                GREEN,
                "The history is written by the background process (the icon next to the clock).",
            );
        }
        let error = self.engine.shared.error.lock().unwrap().clone();
        if let Some(e) = error {
            tint(ui, RED, e);
        }
        let Some((from, to, pts)) = self.points.value.take() else {
            ui.label("Loading...");
            return;
        };
        let io = pts.iter().map(|p| p.io.max(p.rx + p.tx)).max().unwrap_or(0).max(100 << 10) as f32;
        let load: [Series; 3] = [
            ("memory", BLUE, &|p| Some(p.mem as f32 / p.memt.max(1) as f32), &|p| {
                bytes(p.mem as f64)
            }),
            ("video", PURPLE, &|p| Some(p.g / 100.0), &|p| format!("{:.0}%", p.g)),
            ("processor", GREEN, &|p| Some(p.cpu / 100.0), &|p| format!("{:.0}%", p.cpu)),
        ];
        let rate = |v: u64| format!("{}/s", bytes(v as f64));
        let files = if cfg!(windows) { "reads and writes" } else { "disk" };
        let flow: [Series; 2] = [
            (files, ORANGE, &|p| Some(p.io as f32 / io), &|p| rate(p.io)),
            ("network", BLUE, &|p| Some((p.rx + p.tx) as f32 / io), &|p| rate(p.rx + p.tx)),
        ];
        let heat: [Series; 1] =
            [("processor temperature", ORANGE, &|p| (p.ct > 0.0).then_some(p.ct / 110.0), &|p| {
                if p.ct > 0.0 { format!("{:.0}°C", p.ct) } else { "unknown".into() }
            })];
        let mut chosen = self.timeline(ui, from, to, &pts, 160.0, "100%", &load);
        chosen = chosen.or(self.timeline(ui, from, to, &pts, 92.0, &rate(io as u64), &flow));
        if pts.iter().any(|p| p.ct > 0.0) {
            chosen = chosen.or(self.timeline(ui, from, to, &pts, 92.0, "110°C", &heat));
        }
        if let Some((a, b)) = chosen {
            self.span = Some((a, b));
            self.load_usage(&ctx, a, b);
        }
        if pts.is_empty() {
            ui.label("Nothing recorded yet. The first point appears after a minute.");
        }
        self.points.value = Some((from, to, pts));
        ui.label(RichText::new("Click the chart for a moment, drag for a range.").weak());
        ui.add_space(4.0);
        if let Some((a, b, u)) = &self.usage.value {
            ui.strong(format!("Who used resources: {} - {}", clock(*a, true), clock(*b, true)));
            let net = |v: u64| n_(v as f64, if v > 0 { bytes(v as f64) } else { "-".into() });
            let rows: Vec<Vec<Cell>> = u
                .iter()
                .map(|u| {
                    vec![
                        t(&*u.name),
                        n_(u.cpu as f64, format!("{:.2}%", u.cpu)),
                        n_(u.cpu_max as f64, format!("{:.1}%", u.cpu_max)),
                        n_(u.mem as f64, bytes(u.mem as f64)),
                        n_(u.io as f64, format!("{}/s", bytes(u.io as f64))),
                        net(u.net.0),
                        net(u.net.1),
                        n_(u.minutes as f64, u.minutes.to_string()),
                    ]
                })
                .collect();
            let heads = [
                ("Process", 230.0),
                ("Average CPU", 100.0),
                ("Peak CPU", 100.0),
                ("Peak memory", 130.0),
                (if cfg!(windows) { "Average I/O" } else { "Average disk" }, 110.0),
                ("Downloaded", 100.0),
                ("Sent", 100.0),
                ("Minutes in top", 100.0),
            ];
            self.usage_grid.show(ui, "usage", &heads, &rows);
        }
    }

    fn load_usage(&mut self, ctx: &egui::Context, a: i64, b: i64) {
        let dir = self.dir.clone();
        self.usage.start(ctx, move || (a, b, history::usage(&dir, a, b)));
    }

    /// One history chart; returns the range the user picked.
    #[allow(clippy::too_many_arguments)]
    fn timeline(
        &mut self,
        ui: &mut Ui,
        from: i64,
        to: i64,
        pts: &[history::Point],
        h: f32,
        top: &str,
        series: &[Series],
    ) -> Option<(i64, i64)> {
        let names: Vec<(&str, Color32)> = series.iter().map(|s| (s.0, s.1)).collect();
        charts::legend(ui, &names);
        let size = vec2(ui.available_width(), h);
        let (r, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let p = ui.painter_at(r);
        let plot = Rect::from_min_max(r.min, pos2(r.right(), r.bottom() - 20.0));
        p.rect_filled(plot, 6.0, ui.visuals().faint_bg_color);
        let span = (to - from).max(1) as f32;
        let x = |t: i64| plot.left() + (t - from) as f32 / span * plot.width();
        let at = |x: f32| from + (((x - plot.left()) / plot.width()).clamp(0.0, 1.0) * span) as i64;
        let weak = ui.visuals().weak_text_color();
        let grid = Stroke::new(1.0, weak.gamma_multiply(0.25));
        for q in [0.25, 0.5, 0.75] {
            let y = plot.top() + plot.height() * q;
            p.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], grid);
        }
        let ticks = (plot.width() / 130.0).max(2.0) as i64;
        for i in 0..ticks {
            let t = from + (to - from) * i / ticks;
            let pos = pos2(x(t) + 4.0, r.bottom());
            let label = clock(t, self.range_h > 24);
            p.text(pos, Align2::LEFT_BOTTOM, label, FontId::proportional(12.0), weak);
        }
        let corner = plot.left_top() + vec2(6.0, 4.0);
        p.text(corner, Align2::LEFT_TOP, top, FontId::proportional(12.0), weak);
        // One point per pixel (the maximum), otherwise 30 days would mean 43,000 segments.
        let bucket = ((span / plot.width()) as i64).max(60);
        let value = |v: f32| plot.bottom() - 2.0 - v.clamp(0.0, 1.0) * (plot.height() - 4.0);
        for (_, color, f, _) in series {
            let color = *color;
            let mut line: Vec<Pos2> = Vec::new();
            let mut last: Option<(i64, f32)> = None;
            let flush = |line: &mut Vec<Pos2>| {
                match line.len() {
                    0 => {}
                    1 => {
                        p.circle_filled(line[0], 2.0, color);
                    }
                    _ => {
                        charts::shade(&p, line, plot.bottom(), color, 0.12);
                        p.line(line.clone(), Stroke::new(1.5, color));
                    }
                }
                line.clear();
            };
            for (q, fq) in pts.iter().filter_map(|q| Some((q, f(q)?))) {
                let b = q.t - q.t.rem_euclid(bucket);
                match &mut last {
                    Some((t, v)) if *t == b => *v = v.max(fq),
                    _ => {
                        if let Some((t, v)) = last {
                            line.push(pos2(x(t), value(v)));
                            // The program was closed: a gap stays a gap, not a straight line.
                            if b - t > bucket.max(60) * 2 {
                                flush(&mut line);
                            }
                        }
                        last = Some((b, fq));
                    }
                }
            }
            if let Some((t, v)) = last {
                line.push(pos2(x(t), value(v)));
            }
            flush(&mut line);
        }
        let band = |a: i64, b: i64| {
            let (l, mut rr) = (x(a), x(b));
            if rr - l < 3.0 {
                rr = l + 3.0;
            }
            let area = Rect::from_x_y_ranges(l..=rr, plot.y_range());
            p.rect_filled(area, 0.0, ORANGE.gamma_multiply(0.25));
        };
        let minute = |t: i64| t - t.rem_euclid(60);
        let ptr = resp.interact_pointer_pos().or(resp.hover_pos());
        if resp.drag_started() {
            let origin = ui.input(|i| i.pointer.press_origin()).or(ptr);
            self.drag = origin.map(|o| at(o.x));
        }
        let live = self.drag.zip(ptr).map(|(d, o)| {
            let e = at(o.x);
            (minute(d.min(e)), minute(d.max(e)))
        });
        if let Some((a, b)) = live.or(self.span) {
            band(a, b);
        }
        if let Some(h) = resp.hover_pos() {
            p.vline(h.x, plot.y_range(), grid);
            let t = at(h.x);
            let i = pts.partition_point(|q| q.t <= t);
            let near = i.checked_sub(1).map(|i| &pts[i]).filter(|q| t - q.t < bucket.max(120));
            let text = match near {
                Some(q) => {
                    let list = series.iter().map(|s| format!("\n{}: {}", s.0, s.3(q)));
                    clock(q.t, true) + &list.collect::<String>()
                }
                None => format!("{}\nno data", clock(t, true)),
            };
            resp.clone().on_hover_text_at_pointer(text);
        }
        if resp.drag_stopped() {
            self.drag = None;
            return live;
        }
        if resp.clicked() {
            return ptr.map(|o| {
                let a = minute(at(o.x));
                // At 30 days one pixel means several minutes.
                (a, a + (bucket - 1).max(59))
            });
        }
        None
    }

    fn services(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            search(ui, &mut self.services_grid.filter, "Search service", &mut self.focus_filter);
            let click = ui.button("Reload").clicked();
            if (click || self.services.value.is_none()) && !self.services.busy() {
                self.services.start(ui.ctx(), sys::services);
            }
            if self.services.busy() {
                ui.spinner();
            }
        });
        match &self.services.value {
            None => {}
            Some(Err(e)) => {
                tint(ui, RED, e);
            }
            Some(Ok(v)) => {
                let rows: Vec<Vec<Cell>> = v
                    .iter()
                    .map(|s| vec![t(&*s.name), t(&*s.state), t(&*s.start), t(&*s.title)])
                    .collect();
                let heads =
                    [("Name", 260.0), ("State", 100.0), ("Startup", 100.0), ("Description", 300.0)];
                self.services_grid.show(ui, "services", &heads, &rows);
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shoot(&ctx);
        if !self.paused {
            self.snap = self.engine.shared.snap.lock().unwrap().clone();
        }
        self.disks.poll();
        self.files.poll();
        self.ports.poll();
        self.care.poll();
        self.hw.poll();
        self.poll_version(&ctx);
        self.poll_space(&ctx);
        self.poll_disk(&ctx);
        self.poll_recover(&ctx);
        self.poll_traffic(&ctx);
        self.poll_bloat(&ctx);
        self.services.poll();
        self.icons.poll(&ctx);
        self.come_forward(&ctx);
        self.refresh_care(ctx.input(|i| i.time));
        if let Ok(a) = self.alerts_rx.try_recv() {
            let name = if a.name.is_empty() { &a.kind } else { &a.name };
            let text = format!("{name}: {}", a.text);
            self.say(&ctx, matches!(a.kind.as_str(), "report" | "raport"), text);
        }
        self.points.poll();
        self.usage.poll();

        let dropped = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_owned()));
        if let Some(p) = dropped {
            self.who_holds(&ctx, p.display().to_string());
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, K::F)) {
            if matches!(
                self.page,
                Page::Perf
                    | Page::Hardware
                    | Page::History
                    | Page::Alerts
                    | Page::Security
                    | Page::Optimize
                    | Page::Clean
            ) {
                self.page = Page::Procs;
            }
            self.focus_filter = true;
        }
        let keys = [
            K::Num1,
            K::Num2,
            K::Num3,
            K::Num4,
            K::Num5,
            K::Num6,
            K::Num7,
            K::Num8,
            K::Num9,
            K::Num0,
        ];
        for (i, k) in keys.into_iter().enumerate() {
            if ctx.input_mut(|s| s.consume_key(egui::Modifiers::COMMAND, k)) {
                self.page = Page::ALL[i].0;
            }
        }

        egui::Panel::left("menu").resizable(false).exact_size(168.0).show(ui, |ui| {
            // In a short window the pages matter more than the figures.
            let tall = ui.available_height() >= 740.0;
            let foot = egui::Panel::bottom("menu-foot")
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::NONE);
            foot.show(ui, |ui| {
                if tall {
                    let who = match (self.admin, cfg!(windows)) {
                        (true, true) => "administrator",
                        (true, false) => "root",
                        _ => "normal user",
                    };
                    ui.label(RichText::new(who).weak());
                    ui.label(format!("{} processes", self.snap.procs.len()));
                    let s = self.snap.sys;
                    let part = |s: &SysPoint| s.mem_used as f32 / s.mem_total.max(1) as f32 * 100.0;
                    let (cpu, mem): (Vec<f32>, Vec<f32>) = {
                        let ring = self.engine.shared.ring.lock().unwrap();
                        ring.iter().map(|r| (r.0.cpu, part(&r.0))).unzip()
                    };
                    let mut now = format!("{:.0}%", s.cpu);
                    if s.temp > 0.0 {
                        now += &format!(", {:.0}°C", s.temp);
                    }
                    if charts::spark(ui, "Processor", &now, (cpu, GREEN))
                        .on_hover_text("Open Processor in Performance")
                        .clicked()
                    {
                        self.page = Page::Perf;
                        self.part = perf::Part::Cpu;
                    }
                    if charts::spark(ui, "Memory", &format!("{:.0}%", part(&s)), (mem, BLUE))
                        .on_hover_text("Open Memory in Performance")
                        .clicked()
                    {
                        self.page = Page::Perf;
                        self.part = perf::Part::Mem;
                    }
                }
                ui.add_space(4.0);
                self.coffee_button(ui);
                self.issue_button(ui);
                self.version_button(ui);
                let mut theme = ui.ctx().options(|o| o.theme_preference);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.spacing_mut().button_padding.x = 7.0;
                    ui.selectable_value(&mut theme, egui::ThemePreference::System, "Auto");
                    ui.selectable_value(&mut theme, egui::ThemePreference::Light, "Light");
                    ui.selectable_value(&mut theme, egui::ThemePreference::Dark, "Dark");
                });
                ui.ctx().set_theme(theme);
                ui.add_space(8.0);
            });
            ui.add_space(10.0);
            ui.heading("Plainsight");
            ui.add_space(8.0);
            // Scrolls only when the window is too short for all the pages.
            egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                ui.with_layout(Layout::top_down_justified(Align::LEFT), |ui| {
                    for (p, name) in Page::ALL {
                        ui.selectable_value(&mut self.page, p, name);
                    }
                });
            });
        });
        egui::CentralPanel::default().show(ui, |ui| match self.page {
            Page::Procs => self.procs(ui),
            Page::Perf => self.perf(ui),
            Page::Hardware => self.hardware(ui),
            Page::History => self.history(ui),
            Page::Alerts => self.alerts(ui),
            Page::Files => self.files(ui),
            Page::Security => self.security(ui),
            Page::Optimize => self.optimize(ui),
            Page::Clean => self.cleaning(ui),
            Page::Ports => self.ports(ui),
            Page::Services => self.services(ui),
            Page::Startup => self.startup(ui),
        });
        self.confirm(&ctx);
        self.make_sure(&ctx);
        self.about(&ctx);
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            egui::Area::new(egui::Id::unique("drop-overlay"))
                .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .order(egui::Order::Foreground)
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .stroke(Stroke::new(2.0, ink(ui, BLUE)))
                        .inner_margin(egui::Margin::symmetric(24, 16))
                        .show(ui, |ui| {
                            ui.heading(
                                RichText::new("Drop file or folder to inspect & unlock")
                                    .color(ink(ui, BLUE)),
                            );
                        });
                });
        }
        if let Some((until, ok, text)) = &self.toast {
            if ctx.input(|i| i.time) > *until {
                self.toast = None;
            } else {
                egui::Area::new(egui::Id::unique("message"))
                    .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -20.0))
                    .order(egui::Order::Foreground)
                    .show(&ctx, |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            tint(ui, if *ok { GREEN } else { RED }, text);
                        });
                    });
            }
        }
    }
}

/// A history line: the name, the color, the height (0..1, `None` = missing) and the written value.
type Series<'a> = (
    &'a str,
    Color32,
    &'a dyn Fn(&history::Point) -> Option<f32>,
    &'a dyn Fn(&history::Point) -> String,
);

fn clock(t: i64, day: bool) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_opt(t, 0)
        .single()
        .map(|d| d.format(if day { "%d.%m %H:%M" } else { "%H:%M" }).to_string())
        .unwrap_or_default()
}

fn search(ui: &mut Ui, text: &mut String, hint: &'static str, focus: &mut bool) {
    let e = ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(320.0));
    if std::mem::take(focus) {
        e.request_focus();
    }
}

/// A row with buttons on the right. When the window is too narrow, the right part moves to
/// its own line instead of covering the left one.
fn ends<L>(ui: &mut Ui, left: impl FnOnce(&mut Ui) -> L, right: impl FnOnce(&mut Ui)) -> L {
    let id = ui.next_auto_id().with("ends");
    // The width both parts need side by side, measured when they were side by side.
    let need: Option<f32> = ui.data(|d| d.get_temp(id));
    let gap = ui.spacing().item_spacing.x * 3.0;
    let to_right = Layout::right_to_left(Align::Center);
    if need.is_none_or(|w| w <= ui.available_width()) {
        ui.horizontal(|ui| {
            let out = left(ui);
            let wide = ui.min_rect().width();
            let rw = ui.with_layout(to_right, |ui| {
                right(ui);
                ui.min_rect().width()
            });
            ui.data_mut(|d| d.insert_temp(id, wide + rw.inner + gap));
            out
        })
        .inner
    } else {
        let out = ui.horizontal_wrapped(left).inner;
        ui.horizontal(|ui| ui.with_layout(to_right, right));
        out
    }
}

fn right(ui: &mut Ui, text: impl Into<String>, color: Color32) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let color = ink(ui, color);
        ui.label(RichText::new(text).color(color));
    });
}

/// Cell with a background colored by how much it uses.
fn heat(ui: &mut Ui, level: f32, color: Color32, text: &str) {
    let alpha = level.clamp(0.0, 1.0).sqrt() * 0.55;
    if alpha > 0.03 {
        ui.painter().rect_filled(ui.max_rect(), 3.0, color.gamma_multiply(alpha));
    }
    let c = ui.visuals().text_color();
    right(ui, text, c);
}

enum Point {
    Up,
    Down,
    Right,
}

/// Drawn, not written: some fonts lack these signs.
fn triangle(ui: &Ui, c: Pos2, to: Point) {
    let d = 4.0;
    let pts = match to {
        Point::Right => [vec2(-d * 0.6, -d), vec2(d * 0.8, 0.0), vec2(-d * 0.6, d)],
        Point::Down => [vec2(-d, -d * 0.6), vec2(d, -d * 0.6), vec2(0.0, d * 0.8)],
        Point::Up => [vec2(-d, d * 0.6), vec2(0.0, -d * 0.8), vec2(d, d * 0.6)],
    };
    let color = ui.visuals().text_color();
    let pts = pts.map(|v| c + v).to_vec();
    ui.painter().add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Program icons, read on another thread and remembered.
struct Icons {
    map: HashMap<Arc<str>, Option<egui::TextureHandle>>,
    ask: Sender<Arc<str>>,
    got: Receiver<(Arc<str>, Option<Image>)>,
}

impl Icons {
    fn new(ctx: &egui::Context) -> Self {
        let (ask, todo) = channel::<Arc<str>>();
        let (tx, got) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            for exe in todo {
                let i = sys::icon(&exe);
                if tx.send((exe, i)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self { map: HashMap::new(), ask, got }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((exe, img)) = self.got.try_recv() {
            if let Some(i) = img {
                let c = egui::ColorImage::from_rgba_unmultiplied(i.size, &i.rgba);
                let tex = ctx.load_texture(&*exe, c, egui::TextureOptions::LINEAR);
                self.map.insert(exe, Some(tex));
            }
        }
    }

    fn show(&mut self, ui: &mut Ui, exe: &str, name: &str) {
        let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        if !exe.is_empty() && !self.map.contains_key(exe) {
            if self.map.len() >= 512 {
                self.map.clear();
            }
            let key: Arc<str> = exe.into();
            self.map.insert(key.clone(), None);
            let _ = self.ask.send(key);
        }
        if let Some(Some(tex)) = self.map.get(exe) {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().image(tex.id(), r, uv, Color32::WHITE);
            return;
        }
        // No icon: the first letter, on a color tied to the name.
        let hue = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 360;
        let color = egui::ecolor::Hsva::new(hue as f32 / 360.0, 0.45, 0.55, 1.0);
        ui.painter().rect_filled(r.shrink(1.0), 4.0, color);
        let letter = name.chars().next().unwrap_or('?').to_uppercase().to_string();
        let font = FontId::proportional(11.0);
        ui.painter().text(r.center(), Align2::CENTER_CENTER, letter, font, Color32::WHITE);
    }
}
