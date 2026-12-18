//! The Processes page: apps, background and system, each with its subprocesses below it.
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub enum Col {
    Name,
    Pid,
    Cpu,
    Mem,
    Gpu,
    Io,
    Net,
    User,
}

#[derive(Clone, Copy, Default)]
struct Total {
    n: usize,
    frozen: usize,
    cpu: f32,
    avg: f32,
    mem: u64,
    gpu: f32,
    io: f64,
    net: f64,
}

impl Total {
    fn add(&mut self, o: Total) {
        self.n += o.n;
        self.frozen += o.frozen;
        self.cpu += o.cpu;
        self.avg += o.avg;
        self.mem += o.mem;
        self.gpu = (self.gpu + o.gpu).min(100.0);
        self.io += o.io;
        self.net += o.net;
    }
}

impl From<&Proc> for Total {
    fn from(p: &Proc) -> Self {
        let io = p.io.unwrap_or(0.0);
        let net = p.net.map_or(0.0, |n| n.0 + n.1);
        Self {
            n: 1,
            frozen: usize::from(p.frozen),
            cpu: p.cpu,
            avg: p.cpu_avg,
            mem: p.mem,
            gpu: p.gpu,
            io,
            net,
        }
    }
}

enum Row {
    Section(Group, usize, Total),
    Proc {
        i: usize,
        depth: usize,
        kids: bool,
        shut: bool,
        sum: Total,
    },
    /// A window of the process `host`, with its subprocesses.
    Win {
        w: usize,
        host: usize,
        depth: usize,
        kids: bool,
        shut: bool,
        sum: Total,
    },
}

#[derive(Clone, Copy)]
enum Item {
    Proc(usize),
    Win(usize, usize),
}

pub struct Tree {
    pub filter: String,
    flat: bool,
    kernel: bool,
    /// Rows stay in place; they are re-sorted only when the user asks.
    fixed: bool,
    sort: (Col, bool),
    rank: HashMap<Key, usize>,
    rerank: bool,
    pub open: HashSet<Key>,
    open_win: HashSet<u64>,
    shut: HashSet<Group>,
    /// The row to bring into view on the next frame.
    reveal: Option<Key>,
}

impl Default for Tree {
    fn default() -> Self {
        Self {
            filter: String::new(),
            flat: false,
            kernel: false,
            fixed: true,
            sort: (Col::Name, false),
            rank: HashMap::new(),
            rerank: false,
            open: HashSet::new(),
            open_win: HashSet::new(),
            shut: HashSet::from([Group::System]),
            reveal: None,
        }
    }
}

/// The human-friendly name of a process.
pub fn nice(p: &Proc) -> &str {
    if p.id.app.is_empty() { &p.name } else { &p.id.app }
}

/// Whether the process can safely be frozen and resumed without breaking the OS or Plainsight.
pub(super) fn can_freeze(p: &Proc) -> bool {
    !p.kernel && !sys::is_critical(p.key.pid, &p.name) && p.key.pid != std::process::id()
}

/// (main text, explanation) for a row.
fn words(p: &Proc, parent: Option<&Proc>) -> (String, String) {
    let role = &*p.id.role;
    if p.name.eq_ignore_ascii_case("applicationframehost.exe")
        && let Some(t) = &p.title
    {
        return (t.to_string(), "Store app".into());
    }
    if let Some(q) = parent
        && q.id.exe == p.id.exe
        && !role.is_empty()
    {
        return (role.to_owned(), String::new());
    }
    let about = match (&p.title, role) {
        (Some(t), "") => t.to_string(),
        (Some(t), _) if parent.is_none() => t.to_string(),
        (Some(t), r) => format!("{r}: {t}"),
        (None, r) => r.to_owned(),
    };
    (nice(p).to_owned(), about)
}

impl Tree {
    /// Opens everything above the process and everything below it, and scrolls to it.
    pub fn show_proc(&mut self, p: &[Proc], wins: &[Win], key: Key) {
        let Some(at) = p.iter().position(|q| q.key == key) else { return };
        let (par, _, groups) = families(p);
        self.shut.remove(&groups[at]);
        let mut chain = vec![at];
        while let Some(j) = par[*chain.last().unwrap()].filter(|j| !chain.contains(j)) {
            chain.push(j);
        }
        // Below it: every descendant.
        let (mut below, mut seen) = (vec![at], vec![false; p.len()]);
        seen[at] = true;
        let mut n = 0;
        while n < below.len() {
            let i = below[n];
            for c in 0..p.len() {
                if par[c] == Some(i) && !seen[c] {
                    seen[c] = true;
                    below.push(c);
                }
            }
            n += 1;
        }
        let pids: HashSet<u32> = chain.iter().chain(&below).map(|&i| p[i].key.pid).collect();
        self.open.extend(chain.iter().chain(&below).map(|&i| p[i].key));
        let held = |w: &&Win| w.members.iter().any(|m| pids.contains(m));
        self.open_win.extend(wins.iter().filter(held).map(|w| w.id));
        let f = self.filter.trim().to_lowercase();
        let hidden = !f.is_empty()
            && !(p[at].key.pid.to_string() == f
                || [&p[at].name, &p[at].id.app, &p[at].id.role, &p[at].id.cmd]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&f)));
        if hidden {
            self.filter.clear();
        }
        if p[at].kernel {
            self.kernel = true;
        }
        self.reveal = Some(key);
    }

    fn rows(&mut self, p: &[Proc], wins: &[Win]) -> Vec<Row> {
        let f = self.filter.trim().to_lowercase();
        let named = |w: &Win| w.title.to_lowercase().contains(&f);
        let found: HashSet<u32> =
            wins.iter().filter(|w| !f.is_empty() && named(w)).map(|w| w.host).collect();
        let hit = |p: &Proc| {
            (self.kernel || !p.kernel)
                && (f.is_empty()
                    || p.key.pid.to_string() == f
                    || [&p.name, &p.id.app, &p.id.role, &p.id.user, &p.id.exe, &p.id.cmd]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&f))
                    || p.title.as_ref().is_some_and(|t| t.to_lowercase().contains(&f))
                    || found.contains(&p.key.pid))
        };
        let (mut par, _, groups) = families(p);
        if self.flat {
            par.fill(None);
        }
        // In the tree, the parents of the processes found stay too.
        let mut keep = vec![false; p.len()];
        for i in (0..p.len()).filter(|&i| hit(&p[i])) {
            let mut at = Some(i);
            while let Some(j) = at.filter(|&j| !keep[j]) {
                keep[j] = true;
                at = par[j];
            }
        }
        let mut kids: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
        for i in (0..p.len()).filter(|&i| keep[i]) {
            kids.entry(par[i]).or_default().push(i);
        }
        // A program with several windows shows each one, with what works for it.
        let at_pid: HashMap<u32, usize> =
            p.iter().enumerate().map(|(i, p)| (p.key.pid, i)).collect();
        let mut win_of: HashMap<usize, Vec<usize>> = HashMap::new();
        for (w, win) in wins.iter().enumerate().filter(|_| !self.flat) {
            if let Some(&i) = at_pid.get(&win.host).filter(|&&i| keep[i]) {
                win_of.entry(i).or_default().push(w);
            }
        }
        win_of.retain(|_, v| v.len() > 1);
        let owner: HashMap<usize, usize> = win_of
            .iter()
            .flat_map(|(&i, v)| v.iter().map(move |&w| (i, w)))
            .flat_map(|(i, w)| wins[w].members.iter().map(move |m| (i, w, m)))
            .filter_map(|(i, w, m)| Some((*at_pid.get(m).filter(|&&m| par[m] == Some(i))?, w)))
            .collect();
        // The total of each process with its descendants: from the leaves up.
        let mut order: Vec<usize> = kids.get(&None).cloned().unwrap_or_default();
        let mut at = 0;
        while at < order.len() {
            order.extend(kids.get(&Some(order[at])).into_iter().flatten());
            at += 1;
        }
        let mut sum: Vec<Total> = p.iter().map(Total::from).collect();
        for &i in order.iter().rev() {
            if let Some(j) = par[i] {
                let s = sum[i];
                sum[j].add(s);
            }
        }
        let (col, desc) = self.sort;
        let metric = |i: usize| match col {
            Col::Cpu => sum[i].avg as f64,
            Col::Mem => sum[i].mem as f64,
            Col::Gpu => sum[i].gpu as f64,
            Col::Io => sum[i].io,
            Col::Net => sum[i].net,
            _ => 0.0,
        };
        let text = |i: usize| words(&p[i], par[i].map(|j| &p[j])).0.to_lowercase();
        let frozen = self.fixed && !self.rerank;
        let mut sort = |v: &mut Vec<usize>| match col {
            Col::Name | Col::User => {
                let of = |i: usize| {
                    if col == Col::Name { text(i) } else { p[i].id.user.to_lowercase() }
                };
                let mut keyed: Vec<_> = v.iter().map(|&i| (of(i), i)).collect();
                keyed.sort_by(|a, b| {
                    let o = a.0.cmp(&b.0);
                    (if desc { o.reverse() } else { o }).then(p[a.1].key.cmp(&p[b.1].key))
                });
                *v = keyed.into_iter().map(|k| k.1).collect();
            }
            Col::Pid => {
                v.sort_by_key(|&i| p[i].key.pid);
                if desc {
                    v.reverse();
                }
            }
            // Processes that appeared meanwhile stay at the end until the next sort.
            _ if frozen => v.sort_by_key(|&i| {
                (self.rank.get(&p[i].key).copied().unwrap_or(usize::MAX), p[i].key.start)
            }),
            _ => v.sort_by(|&a, &b| {
                let o = metric(a).total_cmp(&metric(b));
                (if desc { o.reverse() } else { o }).then(p[a].key.cmp(&p[b].key))
            }),
        };
        kids.values_mut().for_each(&mut sort);
        if self.rerank {
            self.rerank = false;
            self.rank.clear();
            for v in kids.values() {
                self.rank.extend(v.iter().enumerate().map(|(n, &i)| (p[i].key, n)));
            }
        }
        let mut out = Vec::new();
        for g in [Group::App, Group::Background, Group::System] {
            let roots: Vec<usize> = kids
                .get(&None)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&i| groups[i] == g)
                .collect();
            if roots.is_empty() {
                continue;
            }
            let mut all = Total::default();
            roots.iter().for_each(|&i| all.add(sum[i]));
            out.push(Row::Section(g, roots.len(), all));
            if self.shut.contains(&g) && f.is_empty() {
                continue;
            }
            let mut stack: Vec<(Item, usize)> =
                roots.into_iter().rev().map(|i| (Item::Proc(i), 0)).collect();
            while let Some((item, depth)) = stack.pop() {
                // The children that belong to window `w` (or to none) of process `i`.
                let (owner, kids) = (&owner, &kids);
                let of = |i: usize, w: Option<usize>| {
                    let all = kids.get(&Some(i)).into_iter().flatten().rev();
                    all.copied().filter(move |c| owner.get(c).copied() == w)
                };
                match item {
                    Item::Proc(i) => {
                        let w = win_of.get(&i);
                        let k = w.is_some() || kids.contains_key(&Some(i));
                        let shut = !self.open.contains(&p[i].key) && f.is_empty();
                        out.push(Row::Proc { i, depth, kids: k, shut, sum: sum[i] });
                        if !shut {
                            stack.extend(of(i, None).map(|c| (Item::Proc(c), depth + 1)));
                            let w = w.into_iter().flatten().rev();
                            stack.extend(w.map(|&w| (Item::Win(i, w), depth + 1)));
                        }
                    }
                    Item::Win(host, w) => {
                        let mine: Vec<usize> = of(host, Some(w)).collect();
                        let shut = !self.open_win.contains(&wins[w].id) && f.is_empty();
                        let mut total = Total::default();
                        mine.iter().for_each(|&c| total.add(sum[c]));
                        let kids = !mine.is_empty();
                        out.push(Row::Win { w, host, depth, kids, shut, sum: total });
                        if !shut {
                            stack.extend(mine.into_iter().map(|c| (Item::Proc(c), depth + 1)));
                        }
                    }
                }
            }
        }
        out
    }
}

impl App {
    pub(super) fn procs(&mut self, ui: &mut Ui) {
        let frozen_keys: Vec<Key> =
            self.snap.procs.iter().filter(|p| p.frozen && can_freeze(p)).map(|p| p.key).collect();
        let mut resume_all = false;
        ends(
            ui,
            |ui| {
                let hint = "Search name, window, PID, path  (Ctrl+F)";
                search(ui, &mut self.tree.filter, hint, &mut self.focus_filter);
                ui.selectable_value(&mut self.tree.flat, false, "Tree");
                ui.selectable_value(&mut self.tree.flat, true, "List");
                if !self.tree.flat {
                    if ui
                        .button("Expand the list")
                        .on_hover_text("Show each program's windows and subprocesses.")
                        .clicked()
                    {
                        self.tree.open.extend(self.snap.procs.iter().map(|p| p.key));
                        self.tree.open_win.extend(self.snap.windows.iter().map(|w| w.id));
                    }
                    if ui
                        .button("Collapse the list")
                        .on_hover_text("Hide the subprocesses in the list. It stops no program.")
                        .clicked()
                    {
                        self.tree.open.clear();
                        self.tree.open_win.clear();
                    }
                }
                if cfg!(target_os = "linux") {
                    ui.checkbox(&mut self.tree.kernel, "Kernel threads");
                }
                let metric =
                    matches!(self.tree.sort.0, Col::Cpu | Col::Mem | Col::Gpu | Col::Io | Col::Net);
                if metric {
                    ui.checkbox(&mut self.tree.fixed, "Fixed order")
                        .on_hover_text("Rows stay in place even when the values change.");
                    if self.tree.fixed && ui.button("Re-sort").clicked() {
                        self.tree.rerank = true;
                    }
                }
                if !frozen_keys.is_empty() {
                    let label = RichText::new(format!("Resume all ({} frozen)", frozen_keys.len()))
                        .color(Color32::WHITE);
                    resume_all = ui
                        .add(egui::Button::new(label).fill(GREEN_FILL))
                        .on_hover_text("Resume every currently frozen process.")
                        .clicked();
                }
            },
            |ui| {
                let cell = &self.engine.shared.interval_ms;
                let mut ms = cell.load(Relaxed);
                egui::ComboBox::from_id_salt("pace")
                    .width(70.0)
                    .selected_text(format!("every {} s", ms as f64 / 1000.0))
                    .show_ui(ui, |ui| {
                        for v in [500, 1000, 2000, 5000] {
                            ui.selectable_value(
                                &mut ms,
                                v,
                                format!("every {} s", v as f64 / 1000.0),
                            );
                        }
                    });
                cell.store(ms, Relaxed);
                if ui.selectable_label(self.paused, "Pause").clicked() {
                    self.paused = !self.paused;
                }
            },
        );
        if resume_all {
            let ctx = ui.ctx().clone();
            self.freeze_keys(&ctx, &frozen_keys, false);
        }
        self.details(ui);

        let snap = self.snap.clone();
        let rows = self.tree.rows(&snap.procs, &snap.windows);
        let ctx = ui.ctx().clone();
        if self.ask.is_none()
            && !ctx.egui_wants_keyboard_input()
            && let Some(k) = self.selected
            && ui.input(|i| i.key_pressed(K::Delete))
        {
            self.ask_kill(&ctx, k, false, false);
        }
        let by_pid: HashMap<u32, usize> =
            snap.procs.iter().enumerate().map(|(i, p)| (p.key.pid, i)).collect();
        let mut titles: HashMap<u32, Vec<&str>> = HashMap::new();
        snap.windows.iter().for_each(|w| titles.entry(w.host).or_default().push(&w.name));
        let mut sort = self.tree.sort;
        let mut toggle = None;
        let mut toggle_group = None;
        let mut toggle_win = None;
        let mut pick = None;
        let mut act: Option<(Key, bool, bool)> = None;
        let mut freeze_act: Option<(Vec<Key>, bool)> = None;
        let mut look: Option<Key> = None;
        let weak = ui.visuals().weak_text_color();
        let flat = self.tree.flat;
        // The column appears only when per-program traffic can be read.
        let net = snap.procs.iter().any(|p| p.net.is_some());
        let flow = |ui: &mut Ui, v: f64| {
            if v < 1.0 {
                right(ui, "0", weak);
            } else {
                heat(ui, (v / 5e6) as f32, BLUE, &bytes(v));
            }
        };
        let reveal = self.tree.reveal.take().and_then(|k| {
            rows.iter().position(|r| matches!(r, Row::Proc { i, .. } if snap.procs[*i].key == k))
        });
        let mut table = TableBuilder::new(ui);
        if let Some(n) = reveal {
            table = table.scroll_to_row(n, Some(Align::Center));
        }
        table
            .striped(true)
            .sense(Sense::click())
            .auto_shrink([false, false])
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::remainder().at_least(260.0).clip(true))
            .column(Column::exact(72.0))
            .column(Column::exact(88.0))
            .column(Column::exact(66.0))
            .columns(Column::exact(88.0), if net { 2 } else { 1 })
            .column(Column::exact(64.0))
            .column(Column::initial(110.0).at_least(60.0).resizable(true).clip(true))
            .header(26.0, |mut h| {
                for (name, c, desc) in [
                    ("Name", Col::Name, false),
                    ("CPU", Col::Cpu, true),
                    ("Memory", Col::Mem, true),
                    ("Video", Col::Gpu, true),
                    (if cfg!(windows) { "I/O" } else { "Disk" }, Col::Io, true),
                    ("Internet", Col::Net, true),
                    ("PID", Col::Pid, false),
                    ("User", Col::User, false),
                ] {
                    if c == Col::Net && !net {
                        continue;
                    }
                    h.col(|ui| {
                        if matches!(c, Col::Name | Col::User) {
                            head(ui, name, c, &mut sort, desc);
                        } else {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                head(ui, name, c, &mut sort, desc);
                            });
                        }
                    });
                }
            })
            .body(|b| {
                b.rows(25.0, rows.len(), |mut r| {
                    let (i, depth, kids, shut, sum) = match &rows[r.index()] {
                        Row::Section(g, n, sum) => {
                            let closed = self.tree.shut.contains(g) && self.tree.filter.is_empty();
                            r.col(|ui| {
                                let (tri, _) =
                                    ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
                                let to = if closed { Point::Right } else { Point::Down };
                                triangle(ui, tri.center(), to);
                                let name = match g {
                                    Group::App => "Apps",
                                    Group::Background => "Background",
                                    Group::System => "System",
                                };
                                ui.label(RichText::new(format!("{name} ({n})")).strong());
                                ui.label(RichText::new(count(sum.n, "process")).weak());
                                if sum.frozen > 0 {
                                    ui.label(
                                        RichText::new(format!("[{} frozen]", sum.frozen))
                                            .color(ink(ui, BLUE))
                                            .strong(),
                                    );
                                }
                            });
                            let strong = ui_strong(&ctx);
                            r.col(|ui| right(ui, format!("{:.1}%", sum.cpu), strong));
                            r.col(|ui| right(ui, bytes(sum.mem as f64), strong));
                            r.col(|ui| right(ui, format!("{:.0}%", sum.gpu), strong));
                            r.col(|ui| right(ui, bytes(sum.io), strong));
                            if net {
                                r.col(|ui| right(ui, bytes(sum.net), strong));
                            }
                            r.col(|_| {});
                            r.col(|_| {});
                            if r.response().clicked() {
                                toggle_group = Some(*g);
                            }
                            return;
                        }
                        Row::Win { w, host, depth, kids, shut, sum } => {
                            let w = &snap.windows[*w];
                            let mut win_keys: Vec<Key> = Vec::new();
                            let mut seen = HashSet::new();
                            for &pid in &w.members {
                                if pid == w.host {
                                    continue;
                                }
                                if let Some(&idx) = by_pid.get(&pid) {
                                    for k in subtree(&snap.procs, snap.procs[idx].key) {
                                        if k.pid != w.host
                                            && seen.insert(k)
                                            && let Some(&j) = by_pid.get(&k.pid)
                                            && can_freeze(&snap.procs[j])
                                        {
                                            win_keys.push(k);
                                        }
                                    }
                                }
                            }
                            let win_frozen = sum.frozen > 0
                                || win_keys.iter().any(|k| {
                                    by_pid.get(&k.pid).is_some_and(|&j| snap.procs[j].frozen)
                                });
                            r.col(|ui| {
                                ui.add_space(8.0 + *depth as f32 * 18.0);
                                let (tri, resp) =
                                    ui.allocate_exact_size(vec2(14.0, 18.0), Sense::click());
                                if *kids {
                                    let to = if *shut { Point::Right } else { Point::Down };
                                    triangle(ui, tri.center(), to);
                                    if resp.clicked() {
                                        toggle_win = Some(w.id);
                                    }
                                }
                                let p = &snap.procs[*host];
                                self.icons.show(ui, &p.id.exe, &p.name);
                                let n = if sum.n > 1 { format!(" ({})", sum.n) } else { "".into() };
                                let name = RichText::new(format!("{}{n}", w.name)).strong();
                                ui.add(egui::Label::new(name).truncate());
                                if win_frozen {
                                    ui.label(
                                        RichText::new("[Frozen]").color(ink(ui, BLUE)).strong(),
                                    );
                                }
                                if w.title != w.name {
                                    let t = RichText::new(&*w.title).color(weak);
                                    ui.add(egui::Label::new(t).truncate());
                                }
                            });
                            if *kids {
                                r.col(|ui| {
                                    heat(ui, sum.cpu / 25.0, GREEN, &format!("{:.1}%", sum.cpu))
                                });
                                r.col(|ui| {
                                    let part = sum.mem as f32 / snap.sys.mem_total.max(1) as f32;
                                    heat(ui, part * 10.0, BLUE, &bytes(sum.mem as f64));
                                });
                                r.col(|ui| right(ui, format!("{:.1}%", sum.gpu), weak));
                                r.col(|ui| right(ui, bytes(sum.io), weak));
                                if net {
                                    r.col(|ui| flow(ui, sum.net));
                                }
                            } else {
                                (0..if net { 5 } else { 4 }).for_each(|_| {
                                    r.col(|ui| right(ui, "-", weak));
                                });
                            }
                            r.col(|_| {});
                            r.col(|ui| {
                                ui.label(RichText::new("window").color(weak));
                            });
                            let resp = r.response();
                            if resp.double_clicked() && w.real {
                                sys::focus_window(w.id);
                            } else if resp.clicked() && *kids {
                                toggle_win = Some(w.id);
                            }
                            if w.real || !win_keys.is_empty() {
                                let hint = if w.real {
                                    "Double click: bring the window to the front. Right \
                                        click: freeze, resume, or close."
                                } else {
                                    "Right click: freeze or resume this window's subprocesses."
                                };
                                resp.clone().on_hover_text(hint);
                                resp.context_menu(|ui| {
                                    if !win_keys.is_empty() {
                                        if win_frozen && ui.button("Resume window").clicked() {
                                            freeze_act = Some((win_keys.clone(), false));
                                            ui.close();
                                        }
                                        if !win_frozen && ui.button("Freeze window").clicked() {
                                            freeze_act = Some((win_keys.clone(), true));
                                            ui.close();
                                        }
                                    }
                                    if w.real {
                                        if ui.button("Bring to front").clicked() {
                                            sys::focus_window(w.id);
                                            ui.close();
                                        }
                                        if ui.button("Close the window").clicked() {
                                            sys::close_window(w.id);
                                            ui.close();
                                        }
                                    }
                                });
                            }
                            return;
                        }
                        Row::Proc { i, depth, kids, shut, sum } => (*i, *depth, *kids, *shut, *sum),
                    };
                    let p = &snap.procs[i];
                    // Collapsed, the row shows the total; expanded, only its own share.
                    let sum = if kids && shut { sum } else { Total::from(p) };
                    r.set_selected(self.selected == Some(p.key));
                    r.col(|ui| {
                        ui.add_space(8.0 + depth as f32 * 18.0);
                        let (tri, resp) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::click());
                        if kids {
                            let to = if shut { Point::Right } else { Point::Down };
                            triangle(ui, tri.center(), to);
                            if resp.clicked() {
                                toggle = Some(p.key);
                            }
                        }
                        self.icons.show(ui, &p.id.exe, &p.name);
                        let parent = by_pid.get(&p.ppid).map(|&j| &snap.procs[j]);
                        let (name, mut about) = words(p, parent.filter(|_| depth > 0 && !flat));
                        if let Some(v) = titles.get(&p.key.pid).filter(|v| v.len() > 1 && !flat) {
                            about = format!("{} windows: {}", v.len(), v.join("  |  "));
                        }
                        let name = if sum.n > 1 { format!("{name} ({})", sum.n) } else { name };
                        ui.label(name);
                        if p.frozen || (sum.frozen > 0 && sum.frozen == sum.n) {
                            ui.label(RichText::new("[Frozen]").color(ink(ui, BLUE)).strong());
                        } else if sum.frozen > 0 {
                            ui.label(
                                RichText::new(format!("[{} frozen]", sum.frozen))
                                    .color(ink(ui, BLUE))
                                    .strong(),
                            );
                        }
                        ui.add(egui::Label::new(RichText::new(about).color(weak)).truncate());
                    });
                    r.col(|ui| heat(ui, sum.cpu / 25.0, GREEN, &format!("{:.1}%", sum.cpu)));
                    r.col(|ui| {
                        let part = sum.mem as f32 / snap.sys.mem_total.max(1) as f32;
                        heat(ui, part * 10.0, BLUE, &bytes(sum.mem as f64));
                    });
                    r.col(|ui| match sum.gpu {
                        v if v < 0.05 => right(ui, "0", weak),
                        v => heat(ui, v / 50.0, PURPLE, &format!("{v:.1}%")),
                    });
                    r.col(|ui| {
                        if p.io.is_none() && sum.n == 1 {
                            right(ui, "-", weak);
                        } else if sum.io < 1.0 {
                            right(ui, "0", weak);
                        } else {
                            right(ui, bytes(sum.io), ui.visuals().text_color());
                        }
                    });
                    if net {
                        r.col(|ui| flow(ui, sum.net));
                    }
                    r.col(|ui| right(ui, p.key.pid.to_string(), weak));
                    r.col(|ui| {
                        let u = if p.id.user.is_empty() { "-" } else { &*p.id.user };
                        ui.add(egui::Label::new(RichText::new(u).color(weak)).truncate());
                    });
                    let resp = r.response();
                    if resp.clicked() || resp.secondary_clicked() {
                        pick = Some(p.key);
                    }
                    if resp.double_clicked() && kids {
                        toggle = Some(p.key);
                    }
                    resp.context_menu(|ui| {
                        let mut item = |text: &str| {
                            let c = ui.button(text).clicked();
                            if c {
                                ui.close();
                            }
                            c
                        };
                        let can = can_freeze(p);
                        if kids {
                            let family_keys: Vec<Key> = subtree(&snap.procs, p.key)
                                .into_iter()
                                .filter(|k| {
                                    by_pid.get(&k.pid).is_some_and(|&j| can_freeze(&snap.procs[j]))
                                })
                                .collect();
                            let any_frozen = family_keys
                                .iter()
                                .any(|k| by_pid.get(&k.pid).is_some_and(|&j| snap.procs[j].frozen));
                            let any_running = family_keys.iter().any(|k| {
                                by_pid.get(&k.pid).is_some_and(|&j| !snap.procs[j].frozen)
                            });
                            if any_running && item("Freeze whole app") {
                                freeze_act = Some((family_keys.clone(), true));
                            }
                            if any_frozen && item("Resume whole app") {
                                freeze_act = Some((family_keys, false));
                            }
                        }
                        if can {
                            let label = if p.frozen { "Resume" } else { "Freeze" };
                            if item(label) {
                                freeze_act = Some((vec![p.key], !p.frozen));
                            }
                        }
                        if kids && item("Stop the whole app") {
                            act = Some((p.key, true, false));
                        }
                        if item("Stop only this process") {
                            act = Some((p.key, false, false));
                        }
                        if cfg!(target_os = "linux") && item("Force stop") {
                            act = Some((p.key, false, true));
                        }
                        if item("What it has open") {
                            look = Some(p.key);
                        }
                        if !p.id.exe.is_empty() {
                            if item("Open the folder") {
                                sys::reveal(&p.id.exe);
                            }
                            if item("Copy the path") {
                                ctx.copy_text(p.id.exe.to_string());
                            }
                        }
                        if item("Copy the PID") {
                            ctx.copy_text(p.key.pid.to_string());
                        }
                    });
                });
            });
        if sort != self.tree.sort {
            self.tree.sort = sort;
            self.tree.rerank = true;
        }
        if let Some(k) = toggle
            && !self.tree.open.remove(&k)
        {
            self.tree.open.insert(k);
        }
        if let Some(w) = toggle_win
            && !self.tree.open_win.remove(&w)
        {
            self.tree.open_win.insert(w);
        }
        if let Some(g) = toggle_group
            && !self.tree.shut.remove(&g)
        {
            self.tree.shut.insert(g);
        }
        if pick.is_some() {
            self.selected = pick;
        }
        if let Some((k, tree, force)) = act {
            self.ask_kill(&ctx, k, tree, force);
        }
        if let Some((keys, freeze)) = freeze_act {
            self.freeze_keys(&ctx, &keys, freeze);
        }
        if let Some(k) = look {
            self.show_open(&ctx, k);
        }
    }

    fn details(&mut self, ui: &mut Ui) {
        let snap = self.snap.clone();
        let Some(i) = self.selected.and_then(|k| snap.procs.iter().position(|p| p.key == k)) else {
            return;
        };
        let p = &snap.procs[i];
        let sub = subtree(&snap.procs, p.key);
        let family = sub.len() - 1;
        let family_keys: Vec<Key> = sub
            .into_iter()
            .filter(|k| snap.procs.iter().any(|q| q.key == *k && can_freeze(q)))
            .collect();
        let family_frozen =
            family_keys.iter().any(|k| snap.procs.iter().any(|q| q.key == *k && q.frozen));
        let can = can_freeze(p);
        if self.gentle.is_none_or(|g| g.0 != p.key) {
            self.gentle = Some((p.key, sys::is_gentle(p.key.pid)));
        }
        let gentle = self.gentle.is_some_and(|g| g.1);
        let mut act = None;
        let mut freeze_act: Option<(Vec<Key>, bool)> = None;
        let (mut close, mut look, mut calm) = (false, false, false);
        egui::Panel::bottom("details").show(ui, |ui| {
            ui.add_space(6.0);
            ends(
                ui,
                |ui| {
                    self.icons.show(ui, &p.id.exe, &p.name);
                    ui.heading(nice(p));
                    if p.frozen {
                        ui.label(RichText::new("[Frozen]").color(ink(ui, BLUE)).strong());
                    }
                    ui.label(RichText::new(&*p.id.role).weak());
                },
                |ui| {
                    close = ui.button("Close").clicked();
                    if family > 0
                        && ui
                            .button(
                                RichText::new(format!("Stop with {}", count(family, "subprocess")))
                                    .color(ink(ui, RED)),
                            )
                            .clicked()
                    {
                        act = Some(true);
                    }
                    if ui.button(RichText::new("Stop").color(ink(ui, RED))).clicked() {
                        act = Some(false);
                    }
                    if family > 0 && !family_keys.is_empty() {
                        let (label, color) = if family_frozen {
                            ("Resume whole app", GREEN)
                        } else {
                            ("Freeze whole app", BLUE)
                        };
                        if ui
                            .button(RichText::new(label).color(ink(ui, color)))
                            .on_hover_text(
                                "Suspends or resumes the app and its subprocesses without losing state.",
                            )
                            .clicked()
                        {
                            freeze_act = Some((family_keys.clone(), !family_frozen));
                        }
                    }
                    if can {
                        let (label, color) =
                            if p.frozen { ("Resume", GREEN) } else { ("Freeze", BLUE) };
                        if ui
                            .button(RichText::new(label).color(ink(ui, color)))
                            .on_hover_text(
                                "Suspends execution without closing or losing state (0% CPU).",
                            )
                            .clicked()
                        {
                            freeze_act = Some((vec![p.key], !p.frozen));
                        }
                    }
                    let text = if gentle { "Normal priority" } else { "Low priority" };
                    calm = ui
                        .button(text)
                        .on_hover_text("Lets the other programs go first.")
                        .clicked();
                    look = ui.button("What it has open").clicked();
                },
            );
            let video = if p.gpu_mem > 0 {
                format!("   video {:.1}%, {}", p.gpu, bytes(p.gpu_mem as f64))
            } else {
                String::new()
            };
            let net = p.net.map_or_else(String::new, |(rx, tx)| {
                format!("   internet: receiving {}/s, sending {}/s", bytes(rx), bytes(tx))
            });
            ui.label(format!(
                "{}   PID {}   CPU {:.1}%   memory {}{video}{net}   {} threads",
                p.name,
                p.key.pid,
                p.cpu,
                bytes(p.mem as f64),
                p.threads
            ));
            let or = |s: &str| {
                if s.is_empty() { "cannot be read without higher rights" } else { s }.to_owned()
            };
            let from = chain(&snap.procs, i);
            let lines = [
                ("Window", p.title.as_ref().map(|t| t.to_string()).unwrap_or_default()),
                ("Started from", from),
                ("Program", or(&p.id.exe)),
                ("Command", or(&p.id.cmd)),
            ];
            for (k, v) in lines.into_iter().filter(|l| !l.1.is_empty()) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(k).weak());
                    ui.add(egui::Label::new(v).truncate().selectable(true));
                });
            }
            if roles::is_browser(&p.name) && p.id.cmd.contains("--type=renderer") {
                ui.label(
                    RichText::new(
                        "The browser does not tell other programs which site is in each page. \
                            See its own list with Shift+Esc in the browser; the PID is \
                            the same.",
                    )
                    .weak(),
                );
            }
            ui.add_space(4.0);
        });
        let key = p.key;
        let ctx = ui.ctx().clone();
        if close {
            self.selected = None;
        }
        if calm {
            self.set_gentle(&ctx, key, !gentle);
        }
        if look {
            self.show_open(&ctx, key);
        }
        if let Some(tree) = act {
            self.ask_kill(&ctx, key, tree, false);
        }
        if let Some((keys, freeze)) = freeze_act {
            self.freeze_keys(&ctx, &keys, freeze);
        }
    }
}

/// "Visual Studio Code > pwsh > node": who started it, from the app down.
pub fn chain(procs: &[Proc], i: usize) -> String {
    let par = parents(procs);
    let mut names: Vec<&str> = Vec::new();
    let mut seen = HashSet::from([i]);
    let mut at = par[i];
    while let Some(j) = at {
        if !seen.insert(j) {
            break;
        }
        let p = &procs[j];
        if roles::is_launcher(&p.name) {
            break;
        }
        // The app and its subprocesses appear only once.
        if names.last() != Some(&nice(p)) {
            names.push(nice(p));
        }
        at = par[j].filter(|_| names.len() < 8);
    }
    names.reverse();
    names.join(" > ")
}

fn ui_strong(ctx: &egui::Context) -> Color32 {
    ctx.global_style().visuals.strong_text_color()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sampler::blank;

    fn procs(cpu: [f32; 3]) -> Vec<Proc> {
        ["a", "b", "c"]
            .iter()
            .zip(cpu)
            .enumerate()
            .map(|(i, (n, cpu))| Proc {
                name: (*n).into(),
                cpu_avg: cpu,
                ..blank(i as u32 + 10, 0, i as u64)
            })
            .collect()
    }

    fn names(t: &mut Tree, p: &[Proc]) -> String {
        t.rows(p, &[])
            .iter()
            .filter_map(|r| match r {
                Row::Proc { i, .. } => Some(&*p[*i].name),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn rows_stay_in_place() {
        let mut t = Tree { sort: (Col::Cpu, true), rerank: true, ..Default::default() };
        assert_eq!(names(&mut t, &procs([1.0, 9.0, 5.0])), "bca");
        assert_eq!(
            names(&mut t, &procs([99.0, 0.0, 5.0])),
            "bca",
            "without a request it does not move"
        );
        t.rerank = true;
        assert_eq!(names(&mut t, &procs([99.0, 0.0, 5.0])), "acb");
        t.fixed = false;
        assert_eq!(names(&mut t, &procs([0.0, 1.0, 2.0])), "cba");
    }

    #[test]
    fn going_to_a_process_opens_its_whole_branch() {
        let mut v = procs([1.0, 2.0, 4.0]);
        (v[1].ppid, v[2].ppid) = (10, 11);
        let mut t = Tree { filter: "nothing like it".into(), ..Default::default() };
        t.show_proc(&v, &[], v[1].key);
        assert!(t.filter.is_empty(), "a search that hides it is cleared");
        assert_eq!(names(&mut t, &v), "abc", "parent, itself and its child are open");
        let rows = t.rows(&v, &[]);
        let at = rows.iter().position(|r| matches!(r, Row::Proc { i: 1, .. }));
        assert!(at.is_some() && t.reveal == Some(v[1].key));
    }

    #[test]
    fn collapsed_shows_total() {
        let mut v = procs([1.0, 2.0, 4.0]);
        (v[1].ppid, v[2].ppid) = (10, 11);
        let mut t = Tree::default();
        let r = t.rows(&v, &[]);
        assert_eq!(r.len(), 2, "the section and the root");
        assert!(matches!(&r[1], Row::Proc { sum, .. } if sum.n == 3 && sum.avg == 7.0));
        t.open.extend([v[0].key, v[1].key]);
        assert_eq!(names(&mut t, &v), "abc");
    }

    #[test]
    fn windows_keep_their_subprocesses() {
        let mut v = procs([1.0, 2.0, 4.0]);
        (v[1].ppid, v[2].ppid) = (10, 10);
        let w = |id, members| Win {
            id,
            host: 10,
            name: "f".into(),
            title: "f".into(),
            real: true,
            members,
        };
        let mut t = Tree::default();
        t.open.insert(v[0].key);
        let shape = |t: &mut Tree, w: &[Win]| -> String {
            let one = |r: &Row| match r {
                Row::Section(..) => "#",
                Row::Win { .. } => "W",
                Row::Proc { i, .. } => ["a", "b", "c"][*i],
            };
            t.rows(&v, w).iter().map(one).collect()
        };
        assert_eq!(shape(&mut t, &[w(1, vec![11])]), "#abc", "a single window: as before");
        let two = [w(1, vec![12]), w(2, vec![])];
        assert_eq!(shape(&mut t, &two), "#aWWb");
        assert!(matches!(t.rows(&v, &two)[2], Row::Win { sum, .. } if sum.avg == 4.0));
        t.open_win.insert(1);
        assert_eq!(shape(&mut t, &two), "#aWcWb");
    }
}
