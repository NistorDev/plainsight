//! The Alerts, Security, Optimize and Startup pages.
use super::*;
use security::{Finding, Level, Report};
use watch::{Alert, Config};

#[derive(Default)]
pub struct Care {
    pub cfg: Config,
    cfg_at: f64,
    alerts: Vec<Alert>,
    autostart: bool,
    report: Job<Report>,
    show_all: bool,
    /// (program, result)
    scan: Job<(String, Result<String, String>)>,
    day: Job<Vec<history::Usage>>,
    day_at: f64,
    /// Programs that were asked to stop, and until when we wait for them.
    leaving: Option<(Vec<Key>, f64)>,
    agent: bool,
    startup: Job<Vec<Startup>>,
    startup_filter: String,
}

impl Care {
    /// After something is stopped, the Security page refreshes by itself.
    pub fn stopped(&mut self, keys: &[Key], now: f64) {
        self.leaving = Some((keys.to_vec(), now + 8.0));
    }

    pub fn poll(&mut self) {
        self.report.poll();
        self.scan.poll();
        self.day.poll();
        self.startup.poll();
    }
}

impl App {
    /// Re-reads the settings and alerts: the background process can change them too.
    pub(super) fn refresh_care(&mut self, now: f64) {
        if now - self.care.cfg_at > 2.0 || self.care.cfg_at == 0.0 {
            self.care.cfg_at = now.max(0.001);
            self.care.cfg = Config::load(&self.dir);
            self.care.alerts = watch::alerts(&self.dir);
            self.care.autostart = sys::autostart();
            self.care.agent = watch::held(&self.dir, watch::AGENT);
        }
    }

    pub(super) fn save_config(&mut self, ctx: &egui::Context) {
        self.care.cfg_at = ctx.input(|i| i.time);
        if let Err(e) = self.care.cfg.save(&self.dir) {
            self.say(ctx, false, e);
        }
        tray::ensure(&self.dir);
    }

    pub(super) fn alerts(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let before = self.care.cfg.clone();
        let now = chrono::Utc::now().timestamp();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let c = &mut self.care.cfg;
            let (color, text) = match (c.alerts, self.care.agent, self.care.autostart) {
                (false, ..) => (RED, "Alerts are off."),
                (_, false, _) if c.background => (
                    ORANGE,
                    "The background process is not running, so alerts stop when this \
                        window is closed.",
                ),
                (_, false, _) => (
                    ORANGE,
                    "Alerts only work while this window is open. Tick \"Stay in the \
                        notification area\" below.",
                ),
                (_, _, false) => (
                    ORANGE,
                    "Alerts work all the time, even with the window closed, but they stop \
                        after a computer restart. Tick \"Start with the computer\" below.",
                ),
                _ => (GREEN, "Alerts work around the clock while the computer is on."),
            };
            ui.horizontal_wrapped(|ui| {
                tint(ui, color, text);
                if c.alerts && c.background && !self.care.agent && ui.button("Start it").clicked() {
                    tray::ensure(&self.dir);
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.strong("Close watch");
                if (c.watch.0..c.watch.1).contains(&now) {
                    let left = (c.watch.1 - now + 59) / 60;
                    tint(ui, GREEN, format!("active, {} h {} min left", left / 60, left % 60));
                    if ui.button("End now with a report").clicked() {
                        c.watch.1 = now;
                    }
                } else if c.watch.1 != 0 {
                    ui.label("preparing the report...");
                } else {
                    for (h, name) in [
                        (1, "1 hour"),
                        (4, "4 hours"),
                        (8, "8 hours"),
                        (24, "24 hours"),
                        (72, "3 days"),
                    ] {
                        if ui.button(name).clicked() {
                            c.watch = (now, now + h * 3600);
                        }
                    }
                }
            });
            ui.label(
                RichText::new(
                    "Optional. During the chosen period the same problem alerts you every \
                        hour instead of once a day, and at the end you get a report.",
                )
                .weak(),
            );
            ui.separator();
            ui.checkbox(
                &mut c.background,
                "Stay in the notification area after the window is \
                closed",
            )
            .on_hover_text(
                "This is how the 30-day history gets written without an open \
                    window.",
            );
            let mut auto = self.care.autostart;
            if ui.checkbox(&mut auto, "Start with the computer").clicked() {
                let r = sys::set_autostart(auto);
                self.care.autostart = sys::autostart();
                if let Err(e) = r {
                    self.say(&ctx, false, e);
                }
            }
            let c = &mut self.care.cfg;
            ui.checkbox(&mut c.alerts, "Tell me when something unusual happens");
            ui.add_enabled_ui(c.alerts, |ui| {
                ui.horizontal(|ui| {
                    ui.label("A program goes over");
                    ui.add(
                        egui::DragValue::new(&mut c.cpu).range(1.0..=100.0).suffix("% processor"),
                    );
                    ui.label("or");
                    ui.add(
                        egui::DragValue::new(&mut c.mem_gb)
                            .range(0.5..=256.0)
                            .speed(0.1)
                            .suffix(" GB"),
                    );
                    ui.label("for");
                    ui.add(egui::DragValue::new(&mut c.minutes).range(1..=60).suffix(" min"));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut c.unusual, "Far above its usual")
                        .on_hover_text("Compared with the last 7 days of history.");
                    ui.checkbox(&mut c.system, "Busy computer, full disk");
                    ui.checkbox(&mut c.programs, "New and suspicious program");
                    ui.checkbox(&mut c.ports, "Port newly opened to the network");
                    ui.checkbox(&mut c.startup, "New startup program");
                });
            });
            if !c.ignore.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("No alerts about:").weak());
                    let mut back = None;
                    for (i, n) in c.ignore.iter().enumerate() {
                        if ui.button(n).on_hover_text("Click: alert again").clicked() {
                            back = Some(i);
                        }
                    }
                    if let Some(i) = back {
                        c.ignore.remove(i);
                    }
                });
            }
            ui.separator();
            if self.care.alerts.is_empty() {
                ui.label("No alerts so far.");
            } else {
                ui.strong("Alerts per day");
                charts::columns(ui, 76.0, ORANGE, &per_day(&self.care.alerts, now));
                ui.add_space(4.0);
            }
            let (mut look, mut ignore) = (None, None);
            for a in self.care.alerts.iter().rev().take(200) {
                ui.group(|ui| {
                    ends(
                        ui,
                        |ui| {
                            ui.label(RichText::new(clock(a.t, true)).weak());
                            let color = if matches!(a.kind.as_str(), "report" | "raport") {
                                GREEN
                            } else {
                                ORANGE
                            };
                            tint(ui, color, &a.kind);
                            ui.strong(&a.name);
                        },
                        |ui| {
                            if !a.name.is_empty() && ui.button("Ignore this program").clicked() {
                                ignore = Some(a.name.to_lowercase());
                            }
                            if ui.button("See in history").clicked() {
                                look = Some(a.t);
                            }
                        },
                    );
                    ui.label(&a.text);
                });
            }
            if let Some(n) = ignore
                && !self.care.cfg.ignore.contains(&n)
            {
                self.care.cfg.ignore.push(n);
            }
            if let Some(t) = look {
                self.page = Page::History;
                // The shortest range in which the alert is visible on the chart.
                let ago = (now - t) / 3600 + 1;
                self.range_h = [6, 24, 72, 168, 720].into_iter().find(|h| *h > ago).unwrap_or(720);
                self.points_at = f64::MIN;
                let span = (t - 1800, t);
                self.span = Some(span);
                self.load_usage(&ctx, span.0, span.1);
            }
        });
        if self.care.cfg != before {
            self.save_config(&ctx);
        }
    }

    pub(super) fn security(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut rescan = self.care.report.value.is_none();
        if let Some((keys, until)) = &self.care.leaving {
            // The live reading, not `self.snap`, which stands still while paused.
            let live = self.engine.shared.snap.lock().unwrap().clone();
            let gone = !live.procs.iter().any(|p| keys.contains(&p.key));
            if gone || ui.input(|i| i.time) > *until {
                self.care.leaving = None;
                self.snap = live;
                rescan = true;
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        ui.horizontal(|ui| {
            rescan |= ui.button("Check again").clicked();
            ui.checkbox(&mut self.care.show_all, "Show the programs that are fine too");
            if self.care.report.busy() || self.care.scan.busy() {
                ui.spinner();
            }
        });
        if rescan && !self.care.report.busy() && !self.snap.procs.is_empty() {
            let snap = self.snap.clone();
            self.care.report.start(&ctx, move || security::scan(&snap));
        }
        let Some(r) = &self.care.report.value else {
            ui.label("Checking the signatures of running programs...");
            return;
        };
        let trusted = |f: &Finding| self.care.cfg.trusted.contains(&f.exe.to_lowercase());
        let level = |f: &Finding| if trusted(f) { Level::Ok } else { f.level };
        let of = |l: Level| r.list.iter().filter(|f| level(f) == l).count();
        ui.horizontal(|ui| {
            ui.label(format!("{} programs checked:", r.list.len()));
            if r.hidden > 0 {
                let text = format!("{} system processes cannot be read", r.hidden);
                ui.label(RichText::new(text).weak()).on_hover_text(
                    "Start the program as administrator (root on Linux) to see them too.",
                );
            }
        });
        let parts = [
            ("to check", of(Level::Check) as f64, RED),
            ("to watch", of(Level::Attention) as f64, ORANGE),
            ("fine", of(Level::Ok) as f64, GREEN),
        ];
        charts::bar(ui, &parts, |v| format!("{v:.0}"));
        ui.label(
            RichText::new(if cfg!(windows) {
                "It looks for signs, not proof: an unsigned program of your own can show up \
                    here without being bad, and a well-hidden keylogger can be missing. \
                    It does not replace an antivirus."
            } else {
                "It looks for signs, not proof: programs from outside packages and whoever \
                    reads the keyboard. As root it sees all processes. It does not \
                    replace an antivirus."
            })
            .weak(),
        );
        if let Some((name, res)) = &self.care.scan.value {
            let (color, text) = match res {
                Ok(t) => (GREEN, t),
                Err(t) => (RED, t),
            };
            tint(ui, color, format!("{name}: {text}"));
        }
        ui.add_space(4.0);
        let (mut stop, mut scan, mut trust) = (None, None, None);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for f in &r.list {
                let l = level(f);
                if l == Level::Ok && !self.care.show_all {
                    continue;
                }
                ui.group(|ui| {
                    ends(
                        ui,
                        |ui| {
                            self.icons.show(ui, &f.exe, &f.name);
                            ui.strong(&f.name);
                            let (color, text) = match l {
                                Level::Ok => (GREEN, "fine"),
                                Level::Attention => (ORANGE, "to watch"),
                                Level::Check => (RED, "to check"),
                            };
                            tint(ui, color, text);
                            let sig = match (f.sig.trust, f.sig.signer.as_str()) {
                                (Trust::Good, s) => format!("signed: {s}"),
                                (Trust::None, _) => "unsigned".into(),
                                (Trust::Bad, s) => format!("invalid signature: {s}"),
                                (Trust::Unknown, _) => "the signature cannot be read".into(),
                            };
                            ui.label(RichText::new(sig).weak());
                        },
                        |ui| {
                            if ui.button(RichText::new("Stop").color(ink(ui, RED))).clicked() {
                                stop = Some((f.name.clone(), f.pids.clone()));
                            }
                            let av = if cfg!(windows) {
                                "Scan with the antivirus"
                            } else {
                                "Scan with ClamAV"
                            };
                            if ui
                                .add_enabled(!self.care.scan.busy(), egui::Button::new(av))
                                .clicked()
                            {
                                scan = Some((f.name.clone(), f.exe.clone()));
                            }
                            if ui.button("Folder").clicked() {
                                sys::reveal(&f.exe);
                            }
                            if f.level > Level::Ok {
                                let text =
                                    if trusted(f) { "Stop trusting it" } else { "I trust it" };
                                if ui.button(text).clicked() {
                                    trust = Some(f.exe.to_lowercase());
                                }
                            }
                        },
                    );
                    ui.label(RichText::new(&f.exe).weak());
                    if !f.reasons.is_empty() {
                        ui.label(f.reasons.join("; "));
                    }
                });
            }
        });
        if let Some(e) = trust {
            let v = &mut self.care.cfg.trusted;
            match v.iter().position(|x| *x == e) {
                Some(i) => drop(v.remove(i)),
                None => v.push(e),
            }
            self.save_config(&ctx);
        }
        if let Some((name, exe)) = scan {
            self.care.scan.start(&ctx, move || (name, sys::antivirus(&exe)));
        }
        if let Some((name, pids)) = stop {
            let live = self.snap.procs.iter().filter(|p| pids.contains(&p.key.pid));
            let keys: Vec<Key> = live.map(|p| p.key).collect();
            match keys[..] {
                [] => self.care.leaving = Some((keys, 0.0)),
                [k] => self.ask_kill(&ctx, k, false, false),
                _ => {
                    let title = format!("{name}: all {} processes", keys.len());
                    self.ask_stop(&ctx, keys, title, false);
                }
            }
        }
    }

    pub(super) fn set_gentle(&mut self, ctx: &egui::Context, key: Key, on: bool) {
        let all = subtree(&self.snap.procs, key);
        let bad: Vec<String> = all.iter().filter_map(|k| sys::set_gentle(*k, on).err()).collect();
        self.gentle = None;
        match bad.first() {
            None if on => {
                self.say(ctx, true, "It now has low priority, along with its subprocesses.".into())
            }
            None => self.say(ctx, true, "It has normal priority again.".into()),
            Some(e) => self.say(ctx, false, format!("{} of {}: {e}", bad.len(), all.len())),
        }
    }

    fn load_startup(&mut self, ctx: &egui::Context) {
        self.care.startup.start(ctx, sys::startup);
    }

    pub(super) fn usage_now(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let now = ui.input(|i| i.time);
        if (self.care.day.value.is_none() || now - self.care.day_at > 120.0)
            && !self.care.day.busy()
        {
            self.care.day_at = now;
            let dir = self.dir.clone();
            let to = chrono::Utc::now().timestamp();
            self.care.day.start(&ctx, move || history::usage(&dir, to - 86400, to));
        }
        if self.care.startup.value.is_none() && !self.care.startup.busy() {
            self.load_startup(&ctx);
        }
        let snap = self.snap.clone();
        let (_, roots, groups) = families(&snap.procs);
        // (average CPU, memory, processes) per app
        let mut apps: HashMap<usize, (f32, u64, usize)> = HashMap::new();
        for (p, r) in snap.procs.iter().zip(&roots) {
            let e = apps.entry(*r).or_default();
            (e.0, e.1, e.2) = (e.0 + p.cpu_avg, e.1 + p.mem, e.2 + 1);
        }
        let core = 100.0 / snap.cores.len().max(1) as f32;
        let total = snap.sys.mem_total.max(1);
        // A lot = half a core without stopping, or a twentieth of the memory.
        let big = |v: &(f32, u64, usize)| v.0 >= core / 2.0 || v.1 >= total / 20;
        let mut heavy: Vec<_> = apps
            .iter()
            .filter(|(i, v)| groups[**i] != Group::System && big(v))
            .map(|(i, v)| (*i, *v))
            .collect();
        let weight = |v: &(f32, u64, usize)| v.0 / core + v.1 as f32 / total as f32 * 10.0;
        heavy.sort_by(|a, b| weight(&b.1).total_cmp(&weight(&a.1)));
        let (mut stop, mut calm, mut look) = (None, None, None);
        let mut switch: Option<(Startup, bool)> = None;

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.label(
                RichText::new("Nothing changes by itself: every action waits for your click.")
                    .weak(),
            );
            ui.add_space(4.0);
            let mut split = |title: &str,
                             rest,
                             of: &dyn Fn(&(f32, u64, usize)) -> f64,
                             show: &dyn Fn(f64) -> String| {
                let mut v: Vec<(&str, f64)> =
                    apps.iter().map(|(i, a)| (nice(&snap.procs[*i]), of(a))).collect();
                v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
                ui.strong(title);
                charts::bar(ui, &charts::shares(&v, rest), show);
                ui.add_space(4.0);
            };
            split("Memory, by program", "the others", &|a| a.1 as f64, &bytes);
            split("Processor used, by program", "the others", &|a| a.0 as f64, &|v| {
                format!("{v:.1}%")
            });
            ui.add_space(4.0);
            ui.strong("Using a lot right now");
            if heavy.is_empty() {
                ui.label("No program is using an unusual amount.");
            }
            for (i, v) in heavy.iter().take(12) {
                let p = &snap.procs[*i];
                ui.group(|ui| {
                    ends(
                        ui,
                        |ui| {
                            self.icons.show(ui, &p.id.exe, &p.name);
                            ui.strong(nice(p));
                            let mut why = Vec::new();
                            if v.0 >= core / 2.0 {
                                why.push(format!("CPU {:.1}% ({:.1} cores)", v.0, v.0 / core));
                            }
                            why.push(format!(
                                "{}, {:.0}% of memory",
                                bytes(v.1 as f64),
                                v.1 as f32 / total as f32 * 100.0
                            ));
                            why.push(count(v.2, "process"));
                            ui.label(why.join("   "));
                            if groups[*i] == Group::Background {
                                tint(ui, ORANGE, "no window");
                            }
                        },
                        |ui| {
                            if ui.button(RichText::new("Stop").color(ink(ui, RED))).clicked() {
                                stop = Some(p.key);
                            }
                            if ui.button("Low priority").clicked() {
                                calm = Some(p.key);
                            }
                            if ui.button("Show").clicked() {
                                look = Some(p.key);
                            }
                        },
                    );
                });
            }
            ui.add_space(8.0);
            ui.strong("Most resources in the last 24 hours");
            let day = self.care.day.value.as_deref().unwrap_or_default();
            if day.is_empty() {
                ui.label("The history is still empty; it fills up while monitoring runs.");
            }
            egui::Grid::new("day").num_columns(4).spacing([30.0, 4.0]).striped(true).show(
                ui,
                |ui| {
                    for u in day.iter().take(10) {
                        ui.label(&u.name);
                        ui.label(format!("CPU average {:.2}%", u.cpu));
                        ui.label(format!("peak {:.1}%", u.cpu_max));
                        ui.label(format!("memory up to {}", bytes(u.mem as f64)));
                        ui.end_row();
                    }
                },
            );
            ui.add_space(8.0);
            let list = self.care.startup.value.as_deref().unwrap_or_default();
            let on = list.iter().filter(|s| s.enabled).count();
            ui.strong(format!("Starting with the computer: {on} of {}", list.len()));
            ui.label(
                RichText::new(
                    "Disabled ones stay in the list and can be enabled again at any time.",
                )
                .weak(),
            );
            let running: HashMap<String, usize> = snap
                .procs
                .iter()
                .zip(&roots)
                .filter(|(p, _)| !p.id.exe.is_empty())
                .map(|(p, r)| (p.id.exe.to_lowercase(), *r))
                .collect();
            for s in list {
                ui.horizontal(|ui| {
                    let mut en = s.enabled;
                    if ui.checkbox(&mut en, &s.name).clicked() {
                        switch = Some((s.clone(), en));
                    }
                    let exe = security::startup_exe(&s.command).to_lowercase();
                    if let Some(v) = running.get(&exe).and_then(|r| apps.get(r)) {
                        ui.label(format!("running now, {}", bytes(v.1 as f64)));
                    }
                    ui.add(egui::Label::new(RichText::new(&s.command).weak()).truncate());
                });
            }
        });
        if let Some(k) = stop {
            self.ask_kill(&ctx, k, true, false);
        }
        if let Some(k) = calm {
            self.set_gentle(&ctx, k, true);
        }
        if look.is_some() {
            self.go_to(look);
        }
        if let Some((s, on)) = switch {
            self.switch_startup(&ctx, &s, on);
        }
    }

    fn switch_startup(&mut self, ctx: &egui::Context, s: &Startup, on: bool) {
        match sys::set_startup(s, on) {
            Ok(()) => {
                let what = if on { "will start" } else { "will no longer start" };
                self.say(ctx, true, format!("{} {what} with the computer.", s.name));
            }
            Err(e) => self.say(ctx, false, format!("{}: {e}", s.name)),
        }
        self.load_startup(ctx);
    }

    pub(super) fn startup(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            search(ui, &mut self.care.startup_filter, "Search program", &mut self.focus_filter);
            let click = ui.button("Reload").clicked();
            if (click || self.care.startup.value.is_none()) && !self.care.startup.busy() {
                self.load_startup(&ctx);
            }
        });
        let f = self.care.startup_filter.trim().to_lowercase();
        let rows: Vec<&Startup> = self
            .care
            .startup
            .value
            .iter()
            .flatten()
            .filter(|s| format!("{} {}", s.name, s.command).to_lowercase().contains(&f))
            .collect();
        let mut switch = None;
        TableBuilder::new(ui)
            .striped(true)
            .auto_shrink([false, false])
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::exact(60.0))
            .column(Column::initial(260.0).resizable(true).clip(true))
            .column(Column::initial(190.0).resizable(true).clip(true))
            .column(Column::remainder().clip(true))
            .header(26.0, |mut h| {
                for t in ["Enabled", "Name", "Source", "Command"] {
                    h.col(|ui| {
                        ui.strong(t);
                    });
                }
            })
            .body(|b| {
                b.rows(26.0, rows.len(), |mut r| {
                    let s = rows[r.index()];
                    r.col(|ui| {
                        let mut on = s.enabled;
                        if ui.checkbox(&mut on, "").clicked() {
                            switch = Some((s.clone(), on));
                        }
                    });
                    r.col(|ui| {
                        self.icons.show(ui, &security::startup_exe(&s.command), &s.name);
                        ui.add(egui::Label::new(&s.name).truncate());
                    });
                    r.col(|ui| {
                        ui.add(egui::Label::new(RichText::new(&s.source).weak()).truncate());
                    });
                    r.col(|ui| {
                        ui.add(egui::Label::new(&s.command).truncate());
                    });
                });
            });
        if let Some((s, on)) = switch {
            self.switch_startup(&ctx, &s, on);
        }
    }
}

/// How many alerts there were on each of the last 30 days; reports do not count.
fn per_day(all: &[watch::Alert], now: i64) -> Vec<(String, f32, String)> {
    let day = |t: i64| clock(t, true).split(' ').next().unwrap_or_default().to_owned();
    let mut sum: HashMap<String, (u32, HashMap<&str, u32>)> = HashMap::new();
    for a in all
        .iter()
        .filter(|a| !matches!(a.kind.as_str(), "report" | "raport") && a.t > now - 30 * 86400)
    {
        let e = sum.entry(day(a.t)).or_default();
        e.0 += 1;
        *e.1.entry(a.kind.as_str()).or_default() += 1;
    }
    (0..30)
        .rev()
        .map(|i| {
            let d = day(now - i * 86400);
            let (n, kinds) = sum.get(&d).cloned().unwrap_or_default();
            let mut kinds: Vec<_> = kinds.into_iter().collect();
            kinds.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            let list: String =
                kinds.iter().take(8).map(|k| format!("\n{}: {}", k.0, k.1)).collect();
            (d.clone(), n as f32, format!("{d}: {}{list}", count(n, "alert")))
        })
        .collect()
}
