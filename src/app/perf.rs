//! The Performance page: components on the left, details of the chosen one on the right.
use super::{charts::*, *};
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    Cpu,
    Mem,
    Disk(usize),
    Net(usize),
    Gpu(usize),
}

type Ring = VecDeque<(SysPoint, Arc<Detail>)>;

fn speed(bits: u64) -> String {
    match bits {
        0 => "-".into(),
        b if b >= 1_000_000_000 => format!("{} Gb/s", b as f64 / 1e9),
        b => format!("{} Mb/s", b / 1_000_000),
    }
}

fn ghz(mhz: u32) -> String {
    if mhz == 0 { String::new() } else { format!("{:.2} GHz", mhz as f32 / 1000.0) }
}

fn duration(s: u64) -> String {
    let (d, h, m) = (s / 86400, s / 3600 % 24, s / 60 % 60);
    if d > 0 { format!("{d} d {h} h") } else { format!("{h} h {m} min") }
}

fn percent(a: u64, b: u64) -> f32 {
    a as f32 / b.max(1) as f32 * 100.0
}

/// The chart scale and the lines brought to percentages of it.
fn rates(ring: &Ring, f: impl Fn(&Detail) -> [f64; 2]) -> (f64, [Vec<f32>; 2]) {
    let v: Vec<[f64; 2]> = ring.iter().map(|r| f(&r.1)).collect();
    let top = v.iter().flatten().copied().fold(100.0 * 1024.0, f64::max);
    (top, [0, 1].map(|i| v.iter().map(|p| (p[i] / top * 100.0) as f32).collect()))
}

fn gpu(ring: &Ring, i: usize) -> Vec<f32> {
    ring.iter().map(|r| r.1.gpus.get(i).and_then(|g| g.usage).unwrap_or(0.0)).collect()
}

fn busy(ring: &Ring, i: usize) -> Vec<f32> {
    ring.iter().map(|r| r.1.disks.get(i).map_or(0.0, |d| d.active)).collect()
}

fn net(ring: &Ring, i: usize) -> (f64, [Vec<f32>; 2]) {
    rates(ring, |d| d.nets.get(i).map_or([0.0; 2], |n| [n.rx, n.tx]))
}

impl App {
    pub(super) fn perf(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        if now - self.disks_at > 10.0 && !self.disks.busy() {
            self.disks_at = now;
            self.disks.start(ui.ctx(), sys::disks);
        }
        let ring: Ring = self.engine.shared.ring.lock().unwrap().clone();
        let snap = self.snap.clone();
        let (s, d) = (snap.sys, snap.detail.clone());
        // A component removed from the computer does not leave the page empty.
        match self.part {
            Part::Disk(i) if i >= d.disks.len() => self.part = Part::Cpu,
            Part::Net(i) if i >= d.nets.len() => self.part = Part::Cpu,
            Part::Gpu(i) if i >= d.gpus.len() => self.part = Part::Cpu,
            _ => {}
        }
        let cpu: Vec<f32> = ring.iter().map(|r| r.0.cpu).collect();
        let mem: Vec<f32> = ring.iter().map(|r| percent(r.0.mem_used, r.0.mem_total)).collect();

        let mut part = self.part;
        egui::Panel::left("components").exact_size(236.0).resizable(false).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let mut add = |p: Part, name: &str, value: String, sub: &str, lines: &[Line]| {
                    if tile(ui, part == p, name, &value, sub, lines) {
                        part = p;
                    }
                };
                let now = ghz(d.cpu.mhz);
                add(
                    Part::Cpu,
                    "Processor",
                    format!("{:.0}%", s.cpu),
                    &now,
                    &[(cpu.clone(), GREEN)],
                );
                let sub = format!("{} of {}", bytes(s.mem_used as f64), bytes(s.mem_total as f64));
                let value = format!("{:.0}%", percent(s.mem_used, s.mem_total));
                add(Part::Mem, "Memory", value, &sub, &[(mem.clone(), BLUE)]);
                for (i, g) in d.gpus.iter().enumerate() {
                    let kind = if g.dedicated { "Dedicated GPU" } else { "Integrated GPU" };
                    let value = g.usage.map_or("-".into(), |u| format!("{u:.0}%"));
                    add(Part::Gpu(i), kind, value, &g.name, &[(gpu(&ring, i), PURPLE)]);
                }
                for (i, k) in d.disks.iter().enumerate() {
                    let sub = format!("{}/s", bytes(k.read + k.write));
                    let value = format!("{:.0}%", k.active);
                    add(Part::Disk(i), &k.name, value, &sub, &[(busy(&ring, i), ORANGE)]);
                }
                for (i, n) in d.nets.iter().enumerate() {
                    let (_, [rx, tx]) = net(&ring, i);
                    let sub = format!("sending {}/s", bytes(n.tx));
                    let value = format!("{}/s", bytes(n.rx));
                    add(Part::Net(i), &n.name, value, &sub, &[(rx, BLUE), (tx, ORANGE)]);
                }
            });
        });
        self.part = part;

        let inner = egui::Frame::NONE.inner_margin(egui::Margin { left: 10, ..Default::default() });
        inner.show(ui, |ui| self.part_page(ui, part, &ring, &snap));
    }

    fn part_page(&mut self, ui: &mut Ui, part: Part, ring: &Ring, snap: &Snapshot) {
        let (s, d) = (snap.sys, &snap.detail);
        let step = self.engine.shared.interval_ms.load(Relaxed) as f32 / 1000.0;
        let pct = |name: &'static str| move |_: usize, v: f32| format!("{name} {v:.0}%");
        let cpu: Vec<f32> = ring.iter().map(|r| r.0.cpu).collect();
        let mem: Vec<f32> = ring.iter().map(|r| percent(r.0.mem_used, r.0.mem_total)).collect();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match part {
            Part::Cpu => {
                title(ui, "Processor", &d.cpu.name);
                chart(ui, 170.0, "100%", &[(cpu, GREEN)], step, pct("processor"));
                let heat: Vec<f32> = ring.iter().map(|r| r.0.temp).collect();
                if d.cpu.temp.is_some() {
                    ui.label(RichText::new("Temperature").weak());
                    let line = [(heat, ORANGE)];
                    chart(ui, 90.0, "100°C", &line, step, |_, v| format!("{v:.0}°C"));
                }
                let temp = match d.cpu.temp {
                    Some(t) if d.cpu.hot => format!("{t:.0}°C, lowering its speed"),
                    Some(t) => format!("{t:.0}°C"),
                    None => String::new(),
                };
                facts(
                    ui,
                    &[
                        ("Usage", format!("{:.0}%", s.cpu)),
                        ("Frequency now", ghz(d.cpu.mhz)),
                        ("Base frequency", ghz(d.cpu.base_mhz)),
                        ("Temperature", temp),
                        ("Power", d.cpu.watts.map_or_else(String::new, |w| format!("{w:.0} W"))),
                        (
                            "Cores",
                            format!("{} physical, {} logical", d.cpu.cores, snap.cores.len()),
                        ),
                        ("Processes", snap.procs.len().to_string()),
                        (
                            "Threads",
                            snap.procs.iter().map(|p| p.threads as u64).sum::<u64>().to_string(),
                        ),
                        ("Open handles", d.cpu.handles.to_string()),
                        ("Running for", duration(d.cpu.uptime)),
                    ],
                );
                ui.add_space(6.0);
                ui.strong("On each logical core");
                cores(ui, &snap.cores);
                self.top(
                    ui,
                    snap,
                    "Who uses the processor",
                    |p| p.cpu_avg as f64,
                    |v| format!("{v:.1}%"),
                );
            }
            Part::Mem => {
                title(ui, "Memory", &format!("{} in total", bytes(s.mem_total as f64)));
                chart(ui, 190.0, "100%", &[(mem, BLUE)], step, pct("memory"));
                let free = s.mem_total.saturating_sub(s.mem_used);
                let cached = d.mem.cached.min(free);
                bar(
                    ui,
                    &[
                        ("used by programs", s.mem_used as f64, BLUE),
                        ("cache, freed when needed", cached as f64, BLUE.gamma_multiply(0.4)),
                        ("free", (free - cached) as f64, REST.gamma_multiply(0.3)),
                    ],
                    bytes,
                );
                let swap = match d.mem.swap {
                    (_, 0) => String::new(),
                    (a, b) => format!("{} of {}", bytes(a as f64), bytes(b as f64)),
                };
                let commit = format!(
                    "{} of {}",
                    bytes(d.mem.commit as f64),
                    bytes(d.mem.commit_limit as f64)
                );
                facts(
                    ui,
                    &[
                        ("Used", bytes(s.mem_used as f64)),
                        ("Available", bytes(free as f64)),
                        ("Cached", bytes(d.mem.cached as f64)),
                        ("Committed", commit),
                        ("Swap", swap),
                        ("Kernel, paged", bytes(d.mem.pools.0 as f64)),
                        ("Kernel, nonpaged", bytes(d.mem.pools.1 as f64)),
                    ],
                );
                self.top(ui, snap, "Who uses the memory", |p| p.mem as f64, bytes);
            }
            Part::Gpu(i) => {
                let g = &d.gpus[i];
                let kind = if g.dedicated {
                    "Dedicated graphics card"
                } else {
                    "Integrated graphics card"
                };
                title(ui, kind, &g.name);
                chart(ui, 190.0, "100%", &[(gpu(ring, i), PURPLE)], step, pct("graphics card"));
                let pair = |m: Option<(u64, u64)>| match m {
                    Some((a, b)) => format!("{} of {}", bytes(a as f64), bytes(b as f64)),
                    None => String::new(),
                };
                let usage = g.usage.map_or("cannot be read".into(), |u| format!("{u:.0}%"));
                facts(
                    ui,
                    &[
                        ("Usage", usage),
                        ("Own memory", pair(g.vram)),
                        ("From the computer's memory", pair(g.shared)),
                        ("Temperature", g.temp.map_or_else(String::new, |t| format!("{t:.0}°C"))),
                        ("Fan", g.fan.map_or_else(String::new, |f| format!("{f} rpm"))),
                        ("Power", g.watts.map_or_else(String::new, |w| format!("{w:.0} W"))),
                    ],
                );
                ui.add_space(6.0);
                ui.strong("By engine");
                for (name, v) in &g.engines {
                    ui.horizontal(|ui| {
                        fixed(ui, 150.0, name);
                        meter(ui, v / 100.0, PURPLE, &format!("{v:.1}%"));
                    });
                }
                self.top(
                    ui,
                    snap,
                    "Who uses the graphics card",
                    |p| p.gpu as f64,
                    |v| format!("{v:.1}%"),
                );
                self.top(ui, snap, "Who uses video memory", |p| p.gpu_mem as f64, bytes);
            }
            Part::Disk(i) => {
                let k = &d.disks[i];
                title(ui, &k.name, "share of time it is busy");
                chart(ui, 150.0, "100%", &[(busy(ring, i), ORANGE)], step, pct("busy"));
                let (top, [r, w]) =
                    rates(ring, |d| d.disks.get(i).map_or([0.0; 2], |k| [k.read, k.write]));
                legend(ui, &[("read", BLUE), ("write", ORANGE)]);
                let lines = [(r, BLUE), (w, ORANGE)];
                chart(ui, 130.0, &format!("{}/s", bytes(top)), &lines, step, |i, v| {
                    format!("{} {}/s", ["read", "write"][i], bytes(v as f64 / 100.0 * top))
                });
                facts(
                    ui,
                    &[
                        ("Busy", format!("{:.0}%", k.active)),
                        ("Read", format!("{}/s", bytes(k.read))),
                        ("Write", format!("{}/s", bytes(k.write))),
                        ("Response time", format!("{:.1} ms", k.latency_ms)),
                    ],
                );
                ui.add_space(6.0);
                ui.strong("Space");
                for d in self.disks.value.iter().flatten() {
                    // On Windows the disk knows its letters; on Linux we show everything.
                    if cfg!(windows) && !k.name.contains(d.name.trim_end_matches('\\')) {
                        continue;
                    }
                    let used = 1.0 - d.free as f32 / d.total.max(1) as f32;
                    ui.horizontal(|ui| {
                        fixed(ui, 150.0, &d.name);
                        let color = if used > 0.9 { RED } else { BLUE };
                        let (free, total) = (bytes(d.free as f64), bytes(d.total as f64));
                        meter(ui, used, color, &format!("{free} free of {total}"));
                    });
                }
                self.top(
                    ui,
                    snap,
                    if cfg!(windows) {
                        "Who reads and writes (all disks and the network)"
                    } else {
                        "Who reads and writes (all disks)"
                    },
                    |p| p.io.unwrap_or(0.0),
                    |v| format!("{}/s", bytes(v)),
                );
            }
            Part::Net(i) => {
                let n = &d.nets[i];
                title(ui, &n.name, &n.desc);
                let (top, [rx, tx]) = net(ring, i);
                legend(ui, &[("receiving", BLUE), ("sending", ORANGE)]);
                let lines = [(rx, BLUE), (tx, ORANGE)];
                chart(ui, 190.0, &format!("{}/s", bytes(top)), &lines, step, |i, v| {
                    format!("{} {}/s", ["receiving", "sending"][i], bytes(v as f64 / 100.0 * top))
                });
                facts(
                    ui,
                    &[
                        ("Receiving", format!("{}/s", bytes(n.rx))),
                        ("Sending", format!("{}/s", bytes(n.tx))),
                        ("Link speed", speed(n.link)),
                        ("IP address", n.ip.clone()),
                    ],
                );
                ui.add_space(6.0);
                self.traffic(ui, snap);
            }
        });
    }

    fn traffic(&mut self, ui: &mut Ui, snap: &Snapshot) {
        let state = sys::traffic_state();
        if state == Access::Fine {
            let rate = |v| format!("{}/s", bytes(v));
            self.top(ui, snap, "Who downloads", |p| p.net.map_or(0.0, |n| n.0), rate);
            self.top(ui, snap, "Who sends", |p| p.net.map_or(0.0, |n| n.1), rate);
            ui.add_space(6.0);
            let text = if cfg!(windows) {
                "Across all network cards; traffic inside the computer is not counted. What \
                    each one used per day is in History."
            } else {
                "Across all network cards, TCP only: some video and calls go over UDP and do \
                    not show up. Without root only your own programs are visible."
            };
            ui.label(RichText::new(text).weak());
        }
        let mut ask = None;
        ui.horizontal_wrapped(|ui| {
            if self.traffic.busy() {
                ui.spinner();
                ui.label("Working...");
                return;
            }
            match state {
                Access::Missing => {
                    ui.label("Windows tells each program's traffic only to an administrator.");
                    if ui.button("Show traffic by program").clicked() {
                        ask = Some(true);
                    }
                }
                Access::Problem(e) => {
                    tint(ui, RED, format!("Traffic by program: {e}."));
                    if ui.button("Try again").clicked() {
                        ask = Some(true);
                    }
                    if ui.button("Remove the service").clicked() {
                        ask = Some(false);
                    }
                }
                Access::Fine if cfg!(windows) => {
                    if ui.button("Stop tracking traffic by program").clicked() {
                        ask = Some(false);
                    }
                }
                Access::Fine => {}
                Access::Impossible => {
                    ui.label("Traffic by program cannot be read on this computer.");
                }
            }
        });
        let Some(on) = ask else { return };
        let (title, text, yes, what) = if on {
            (
                "Track traffic by program?",
                "This adds a small service that starts with Windows and counts how many bytes \
                    each program sends and receives. It installs no driver, keeps no \
                    addresses or content and sends nothing anywhere.\n\nIt can be removed \
                    from here. Windows will ask for administrator rights.",
                "Track",
                cleanup::TRAFFIC_ON,
            )
        } else {
            (
                "Stop tracking traffic?",
                "The service is removed. What is already written in the history stays.",
                "Remove",
                cleanup::TRAFFIC_OFF,
            )
        };
        self.sure = Some(Sure {
            title: title.into(),
            text: text.into(),
            yes,
            act: Box::new(move |app, ctx| {
                let dir = app.dir.clone();
                app.traffic.start(ctx, move || cleanup::ask_admin(&dir, what, &[]));
            }),
        });
    }

    pub(super) fn poll_traffic(&mut self, ctx: &egui::Context) {
        self.traffic.poll();
        match self.traffic.value.take() {
            Some(Ok(cleanup::Answer::Done(Ok(())))) => self.say(ctx, true, "Done.".into()),
            Some(Ok(cleanup::Answer::Done(Err(e))) | Err(e)) => self.say(ctx, false, e),
            _ => {}
        }
    }

    /// The top apps by some measure, with their subprocesses added up.
    fn top(
        &mut self,
        ui: &mut Ui,
        snap: &Snapshot,
        name: &str,
        of: impl Fn(&Proc) -> f64,
        show: impl Fn(f64) -> String,
    ) {
        let (_, roots, _) = families(&snap.procs);
        let mut sum: HashMap<usize, f64> = HashMap::new();
        for (p, r) in snap.procs.iter().zip(roots) {
            *sum.entry(r).or_default() += of(p);
        }
        let mut v: Vec<(usize, f64)> = sum.into_iter().filter(|v| v.1 > 0.0).collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        ui.add_space(8.0);
        ui.strong(name);
        let max = v.first().map_or(1.0, |v| v.1);
        if v.is_empty() {
            ui.label(RichText::new("Nobody, right now.").weak());
        }
        for (i, x) in v.into_iter().take(8) {
            let p = &snap.procs[i];
            let row = ui
                .horizontal(|ui| {
                    self.icons.show(ui, &p.id.exe, &p.name);
                    fixed(ui, 230.0, nice(p));
                    meter(ui, (x / max) as f32, Color32::GRAY, &show(x));
                })
                .response
                .interact(Sense::click())
                .on_hover_text("Click: show in Processes");
            if row.clicked() {
                self.go_to(Some(p.key));
            }
        }
    }

    pub(super) fn go_to(&mut self, key: Option<Key>) {
        self.selected = key;
        if let Some(k) = key {
            self.tree.show_proc(&self.snap.procs, &self.snap.windows, k);
        }
        self.page = Page::Procs;
    }
}

fn title(ui: &mut Ui, name: &str, sub: &str) {
    ui.horizontal(|ui| {
        ui.heading(name);
        ui.label(RichText::new(sub).weak());
    });
}

fn fixed(ui: &mut Ui, w: f32, text: &str) {
    ui.allocate_ui_with_layout(vec2(w, 20.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_width(w);
        ui.add(egui::Label::new(text).truncate());
    });
}

/// Bar with the value written to its right.
fn meter(ui: &mut Ui, part: f32, color: Color32, text: &str) {
    let w = (ui.available_width() - 190.0).max(60.0);
    let (r, _) = ui.allocate_exact_size(vec2(w, 12.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 4.0, ui.visuals().faint_bg_color);
    let mut fill = r;
    fill.set_width(r.width() * part.clamp(0.0, 1.0));
    p.rect_filled(fill, 4.0, color.gamma_multiply(0.75));
    ui.label(text);
}

/// Name - value pairs, in columns; empty ones are left out.
fn facts(ui: &mut Ui, items: &[(&str, String)]) {
    ui.add_space(6.0);
    let shown: Vec<_> = items.iter().filter(|i| !i.1.is_empty()).collect();
    let cols = ((ui.available_width() / 230.0) as usize).clamp(1, 4);
    egui::Grid::new(("details list", items[0].0, items.len()))
        .num_columns(cols)
        .spacing([28.0, 10.0])
        .show(ui, |ui| {
            for row in shown.chunks(cols) {
                for (k, v) in row.iter() {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.add(egui::Label::new(RichText::new(*k).weak().size(12.0)).extend());
                        ui.add(egui::Label::new(RichText::new(v).strong().size(16.0)).extend());
                    });
                }
                ui.end_row();
            }
        });
}

pub(super) fn cores(ui: &mut Ui, v: &[f32]) {
    cells(ui, v, GREEN, |c| format!("{c:.0}%"));
}

/// One box per core, filled by percentage.
pub(super) fn cells(ui: &mut Ui, v: &[f32], color: Color32, show: impl Fn(f32) -> String) {
    ui.horizontal_wrapped(|ui| {
        for (i, c) in v.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(vec2(50.0, 30.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(r, 4.0, ui.visuals().faint_bg_color);
            let mut fill = r;
            fill.set_top(r.bottom() - r.height() * (c / 100.0).clamp(0.0, 1.0));
            p.rect_filled(fill, 4.0, color.gamma_multiply(0.45));
            let text = ui.visuals().text_color();
            let font = FontId::proportional(12.0);
            p.text(r.center(), Align2::CENTER_CENTER, show(*c), font, text);
            resp.on_hover_text(format!("Core {i}"));
        }
    });
}

/// Component in the left list; `true` on click.
fn tile(ui: &mut Ui, on: bool, name: &str, value: &str, sub: &str, lines: &[Line]) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 74.0), Sense::click());
    let p = ui.painter_at(r);
    let v = ui.visuals();
    let fill = if on {
        v.selection.bg_fill.gamma_multiply(0.45)
    } else if resp.hovered() {
        v.widgets.hovered.bg_fill
    } else {
        v.faint_bg_color
    };
    p.rect_filled(r, 6.0, fill);
    let a = r.min + vec2(10.0, 7.0);
    let end = pos2(r.right() - 10.0, a.y);
    let font = FontId::proportional;
    let w = p.text(end, Align2::RIGHT_TOP, value, font(16.0), v.strong_text_color()).width();
    let clip = |w: f32| Rect::from_min_max(r.min, pos2(r.right() - w, r.bottom()));
    // A long name ends in "..." before the value, and shows whole on hover.
    let mut job = egui::text::LayoutJob::simple_singleline(name.into(), font(14.0), v.text_color());
    job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - w - 34.0);
    let title = p.layout_job(job);
    let cut = title.elided;
    p.galley(a, title, v.text_color());
    let c = p.with_clip_rect(clip(8.0));
    c.text(a + vec2(0.0, 19.0), Align2::LEFT_TOP, sub, font(12.0), v.weak_text_color());
    let g = Rect::from_min_max(pos2(r.left(), r.top() + 44.0), r.max - vec2(0.0, 5.0));
    draw(&p, g, lines);
    if cut { resp.on_hover_text(name).clicked() } else { resp.clicked() }
}
