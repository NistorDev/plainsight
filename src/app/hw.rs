//! The Hardware page: disks, memory, processor, CMOS battery and errors recorded by the system.
use super::*;
use crate::{
    cleanup::{self, Answer},
    health::{self, CpuResult, Progress, RamResult},
};

type Facts = (Vec<Drive>, Board, Vec<HwEvent>, ClockBattery, Vec<(String, String)>);

#[derive(Default)]
pub struct Hw {
    facts: Job<Facts>,
    at: f64,
    admin: Job<Result<Answer, String>>,
    ram: Job<RamResult>,
    ram_run: Arc<Progress>,
    cpu: Job<CpuResult>,
    cpu_run: Arc<Progress>,
    /// Installing or removing temperature reading.
    heat: Job<Result<Answer, String>>,
}

impl Hw {
    pub fn poll(&mut self) {
        self.facts.poll();
        self.admin.poll();
        self.ram.poll();
        self.cpu.poll();
        self.heat.poll();
    }
}

fn state(ui: &mut Ui, ok: Option<bool>, good: &str, bad: &str, unknown: &str) {
    match ok {
        Some(true) => tint(ui, GREEN, good),
        Some(false) => tint(ui, RED, bad),
        None => ui.label(RichText::new(unknown).weak()),
    };
}

fn run_bar(ui: &mut Ui, p: &Progress) {
    ui.add(egui::ProgressBar::new(p.part()).desired_width(220.0).show_percentage());
    if ui.button("Stop the test").clicked() {
        p.stop.store(true, Relaxed);
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
}

/// Number with spaces between thousands.
fn many(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Finds the matching `Detail.disks` entry for a physical `Drive` on Windows and Linux.
fn match_disk(drive: &Drive, disks: &[DiskIo]) -> Option<usize> {
    if let Some(i) = disks.iter().position(|k| k.name.eq_ignore_ascii_case(&drive.name)) {
        return Some(i);
    }
    // Linux: Drive.name is "nvme0n1" while DiskIo.name is "nvme0n1 <model>".
    let prefix = format!("{} ", drive.name.to_lowercase());
    if let Some(i) = disks.iter().position(|k| k.name.to_lowercase().starts_with(&prefix)) {
        return Some(i);
    }
    // Windows fallback: match by "Disk <n>" even if drive letters differ in order.
    let mut words = drive.name.split_whitespace();
    if let (Some(a), Some(b)) = (words.next(), words.next())
        && a.eq_ignore_ascii_case("disk")
    {
        let head = format!("disk {b}").to_lowercase();
        let head_sp = format!("{head} ");
        return disks.iter().position(|k| {
            let low = k.name.to_lowercase();
            low == head || low.starts_with(&head_sp)
        });
    }
    None
}

impl App {
    pub(super) fn hardware(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let now = ui.input(|i| i.time);
        if (self.hw.facts.value.is_none() || now - self.hw.at > 60.0) && !self.hw.facts.busy() {
            self.hw.at = now;
            self.hw.facts.start(&ctx, || {
                let events = sys::hw_events();
                (sys::drives(), sys::board(), events, sys::clock_battery(), sys::sensors())
            });
        }
        if let Some(Err(e)) = &self.hw.admin.value {
            let e = e.clone();
            self.hw.admin.value = None;
            self.say(&ctx, false, e);
        }
        if let Some(r) = self.hw.heat.value.take() {
            match r {
                Ok(Answer::Done(Ok(()))) => self.say(&ctx, true, "Done.".into()),
                Ok(Answer::Done(Err(e))) | Err(e) => self.say(&ctx, false, e),
                Ok(_) => {}
            }
        }
        let step = self.engine.shared.interval_ms.load(Relaxed) as f32 / 1000.0;
        let heat: Vec<f32> =
            self.engine.shared.ring.lock().unwrap().iter().map(|r| r.0.temp).collect();
        let mut sensors_ask = None;
        let snap = self.snap.clone();
        let d = snap.detail.clone();
        let h = &mut self.hw;
        let Some((drives, board, events, battery, sensors)) = &h.facts.value else {
            ui.spinner();
            return;
        };
        let mut failed = None;
        let mut jump: Option<perf::Part> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if !board.system.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "{}   board {}   BIOS {}",
                        board.system, board.board, board.bios
                    ))
                    .weak(),
                );
                ui.add_space(4.0);
            }

            let rights = match &h.admin.value {
                Some(Ok(Answer::Drives(v))) => Some(v),
                _ => None,
            };
            ui.horizontal_wrapped(|ui| {
                let s = snap.sys;
                let warm = |t: f32, limit: f32| if t >= limit { RED } else { GREEN };
                if let Some(t) = d.cpu.temp
                    && charts::gauge_button(
                        ui,
                        t / 100.0,
                        warm(t, 95.0),
                        &format!("{t:.0}°C"),
                        "Processor",
                    )
                    .on_hover_text("Open Processor in Performance")
                    .clicked()
                {
                    jump = Some(perf::Part::Cpu);
                }
                if charts::gauge_button(
                    ui,
                    s.cpu / 100.0,
                    GREEN,
                    &format!("{:.0}%", s.cpu),
                    "Processor used",
                )
                .on_hover_text("Open Processor in Performance")
                .clicked()
                {
                    jump = Some(perf::Part::Cpu);
                }
                let mem = s.mem_used as f32 / s.mem_total.max(1) as f32;
                let color = if mem > 0.9 { RED } else { BLUE };
                if charts::gauge_button(
                    ui,
                    mem,
                    color,
                    &format!("{:.0}%", mem * 100.0),
                    "Memory used",
                )
                .on_hover_text("Open Memory in Performance")
                .clicked()
                {
                    jump = Some(perf::Part::Mem);
                }
                for (gi, g) in d.gpus.iter().enumerate() {
                    if let Some(t) = g.temp {
                        let text = format!("{t:.0}°C");
                        if charts::gauge_button(
                            ui,
                            t / 100.0,
                            warm(t, 90.0),
                            &text,
                            "Graphics card",
                        )
                        .on_hover_text(format!("{}\nOpen in Performance", g.name))
                        .clicked()
                        {
                            jump = Some(perf::Part::Gpu(gi));
                        }
                    }
                }
                for drive in rights.unwrap_or(drives) {
                    let short: String = drive.name.chars().take(14).collect();
                    let target = match_disk(drive, &d.disks).map(perf::Part::Disk);
                    if let Some(w) = drive.wear {
                        let left = 100u8.saturating_sub(w);
                        let color = if left < 10 { RED } else { GREEN };
                        let name = format!("Life {short}");
                        let tip = if target.is_some() {
                            format!(
                                "{}: how much of the disk's life is left\nOpen in Performance",
                                drive.model
                            )
                        } else {
                            format!("{}: how much of the disk's life is left", drive.model)
                        };
                        let resp = if target.is_some() {
                            charts::gauge_button(
                                ui,
                                left as f32 / 100.0,
                                color,
                                &format!("{left}%"),
                                &name,
                            )
                        } else {
                            charts::gauge(
                                ui,
                                left as f32 / 100.0,
                                color,
                                &format!("{left}%"),
                                &name,
                            )
                        };
                        if resp.on_hover_text(tip).clicked() {
                            jump = jump.or(target);
                        }
                    }
                    if let Some(t) = drive.temp {
                        let text = format!("{t:.0}°C");
                        let name = format!("Temp. {short}");
                        let tip = if target.is_some() {
                            format!("{}\nOpen in Performance", drive.model)
                        } else {
                            drive.model.clone()
                        };
                        let resp = if target.is_some() {
                            charts::gauge_button(ui, t / 100.0, warm(t, 70.0), &text, &name)
                        } else {
                            charts::gauge(ui, t / 100.0, warm(t, 70.0), &text, &name)
                        };
                        if resp.on_hover_text(tip).clicked() {
                            jump = jump.or(target);
                        }
                    }
                }
            });
            ui.add_space(8.0);
            ui.heading("Disks");
            for d in rights.unwrap_or(drives) {
                let (ok, why) = health::verdict(d);
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        ui.strong(&d.name);
                        ui.label(format!("{}   {}   {}", d.model, d.kind, bytes(d.size as f64)));
                        state(ui, ok, "healthy", "has problems", "unknown state");
                    });
                    if !why.is_empty() {
                        tint(ui, RED, why.join("; "));
                    }
                    let mut v: Vec<String> = Vec::new();
                    v.extend(d.temp.map(|t| format!("{t:.0}°C")));
                    v.extend(d.wear.map(|w| format!("wear {w}%")));
                    v.extend(d.hours.map(|h| format!("{} hours powered on", many(h))));
                    v.extend(d.written.map(|b| format!("{} written in total", bytes(b as f64))));
                    v.extend(d.spare.map(|s| format!("spare {}%", s.0)));
                    v.extend(d.media_errors.map(|n| count(n, "error")));
                    v.extend(d.reallocated.map(|n| count(n, "replaced sector")));
                    v.extend(d.unsafe_stops.map(|n| count(n, "sudden power loss")));
                    if !v.is_empty() {
                        ui.label(v.join("   "));
                    } else if d.kind == "USB" {
                        ui.label(
                            RichText::new("USB sticks say nothing about their health.").weak(),
                        );
                    } else if d.hidden {
                        ui.label(RichText::new("The disk only answers an administrator.").weak());
                    }
                });
            }
            let hidden = rights.is_none() && drives.iter().any(|d| d.hidden && d.kind != "USB");
            if hidden && !self.admin {
                ui.horizontal(|ui| {
                    let b = egui::Button::new("Read as administrator");
                    if ui.add_enabled(!h.admin.busy(), b).clicked() {
                        let dir = self.dir.clone();
                        h.admin.start(&ctx, move || cleanup::ask_admin(&dir, "disks", &[]));
                    }
                });
            }

            ui.add_space(10.0);
            ui.heading("RAM");
            for m in board.modules.iter().filter(|m| m.size > 0) {
                let slow = if m.now > 0 && m.now < m.speed {
                    format!(", running at {}", m.now)
                } else {
                    String::new()
                };
                ui.label(format!(
                    "{}   {} {}   {} MT/s{slow}   {} {}",
                    m.slot,
                    bytes(m.size as f64),
                    m.kind,
                    m.speed,
                    m.maker,
                    m.part
                ));
            }
            if board.modules.is_empty() {
                let msg = if cfg!(windows) {
                    "No memory module details reported by firmware."
                } else {
                    "The modules are visible only as root."
                };
                ui.label(RichText::new(msg).weak());
            }
            let s = snap.sys;
            let free = s.mem_total.saturating_sub(s.mem_used);
            ui.horizontal(|ui| {
                if h.ram.busy() {
                    run_bar(ui, &h.ram_run);
                    return;
                }
                let quick = (free / 4).min(2 << 30);
                // A fifth stays free, so other programs are not pushed out to disk.
                let long = free / 5 * 4;
                for (name, n) in [("Quick test", quick), ("Long test", long)] {
                    let text = format!("{name} ({})", bytes(n as f64));
                    if ui.button(text).clicked() {
                        h.ram_run = Arc::default();
                        let p = h.ram_run.clone();
                        h.ram.start(&ctx, move || health::ram_test(n, &p));
                    }
                }
                if cfg!(windows)
                    && ui
                        .button("Full test, at restart (Windows)")
                        .on_hover_text("Checks all the memory. Windows asks you when to restart.")
                        .clicked()
                {
                    failed = sys::full_memory_test().err();
                }
            });
            if let Some(r) = h.ram.value.as_ref().filter(|_| !h.ram.busy()) {
                if r.errors > 0 {
                    let first = r.first.clone().unwrap_or_default();
                    tint(
                        ui,
                        RED,
                        format!(
                            "{} ERRORS in {} tested ({first}). Run the full test; if it \
                                happens again, a module is faulty.",
                            r.errors,
                            bytes(r.tested as f64)
                        ),
                    );
                } else if r.stopped {
                    ui.label("Test stopped before the end; no errors until then.");
                } else {
                    tint(
                        ui,
                        GREEN,
                        format!("No errors: {} in {:.0} seconds.", bytes(r.tested as f64), r.secs),
                    );
                }
            }
            ui.label(
                RichText::new(
                    "The tests here only check memory that is free now; what programs occupy \
                        is checked by the full test.",
                )
                .weak(),
            );

            ui.add_space(10.0);
            ui.heading("Processor");
            ui.label(format!(
                "{}   {} cores   now {:.1} GHz, {:.0}% used",
                d.cpu.name,
                d.cpu.cores,
                d.cpu.mhz as f64 / 1000.0,
                s.cpu
            ));
            if let Some(t) = d.cpu.temp {
                let mut text = format!("{t:.0}°C");
                if let Some(w) = d.cpu.watts {
                    text += &format!("   using {w:.0} W");
                }
                ui.label(text);
                if d.cpu.hot {
                    tint(
                        ui,
                        RED,
                        "It has reached its temperature limit and is \
                        lowering its speed.",
                    );
                }
                let line = [(heat, ORANGE)];
                charts::chart(ui, 100.0, "100°C", &line, step, |_, v| format!("{v:.0}°C"));
                if !d.cpu.core_temps.is_empty() {
                    ui.label(RichText::new("Degrees on each core").weak());
                    perf::cells(ui, &d.cpu.core_temps, ORANGE, |t| format!("{t:.0}"));
                }
            }
            ui.horizontal_wrapped(|ui| {
                if h.heat.busy() {
                    ui.spinner();
                    ui.label("Setting up temperature reading; it can take a minute...");
                    return;
                }
                match sys::heat_state() {
                    Access::Missing => {
                        ui.label("Temperature: Windows only gives it through a driver.");
                        if ui.button("Enable temperatures").clicked() {
                            sensors_ask = Some(true);
                        }
                    }
                    Access::Problem(e) => {
                        tint(ui, RED, format!("Temperature: {e}."));
                        if ui.button("Try again").clicked() {
                            sensors_ask = Some(true);
                        }
                        if ui.button("Remove the driver").clicked() {
                            sensors_ask = Some(false);
                        }
                    }
                    Access::Fine if cfg!(windows) => {
                        if ui.button("Remove the temperature driver").clicked() {
                            sensors_ask = Some(false);
                        }
                    }
                    Access::Fine => {}
                    Access::Impossible => {
                        ui.label("The temperature cannot be read on this computer.");
                    }
                }
            });
            ui.horizontal(|ui| {
                if h.cpu.busy() {
                    run_bar(ui, &h.cpu_run);
                    return;
                }
                for (secs, name) in [(30, "30 s test"), (300, "5 minute test")] {
                    if ui
                        .button(name)
                        .on_hover_text(
                            "Loads all the cores; the computer is slow while it \
                            lasts.",
                        )
                        .clicked()
                    {
                        h.cpu_run = Arc::default();
                        let p = h.cpu_run.clone();
                        h.cpu.start(&ctx, move || health::cpu_test(secs, &p));
                    }
                }
            });
            if let Some(r) = h.cpu.value.as_ref().filter(|_| !h.cpu.busy()) {
                if !r.bad.is_empty() {
                    tint(
                        ui,
                        RED,
                        format!(
                            "Threads {:?} gave WRONG results. Processor, voltage or memory.",
                            r.bad
                        ),
                    );
                } else if r.stopped {
                    ui.label("Test stopped before the end; no mistakes until then.");
                } else {
                    let text =
                        format!("All {} threads computed correctly for {:.0} s. ", r.cores, r.secs);
                    if r.kept < 0.85 {
                        tint(
                            ui,
                            ORANGE,
                            format!(
                                "{text}Speed dropped to {:.0}% of the start: a power limit or \
                                    heat. If the fan is full of dust, clean it.",
                                r.kept * 100.0
                            ),
                        );
                    } else {
                        tint(ui, GREEN, format!("{text}Speed held steady."));
                    }
                }
            }

            ui.add_space(10.0);
            ui.heading("CMOS battery");
            ui.horizontal_wrapped(|ui| {
                state(ui, battery.ok, "good", "to check", "unknown level");
                ui.label(&battery.text);
            });

            let mut temps: Vec<(String, String)> = sensors.clone();
            for g in &d.gpus {
                temps.extend(g.temp.map(|t| (g.name.clone(), format!("{t:.0}°C"))));
            }
            if !temps.is_empty() {
                ui.add_space(10.0);
                ui.heading("Sensors");
                egui::Grid::new("sensors").num_columns(2).spacing([30.0, 3.0]).show(ui, |ui| {
                    for (k, v) in &temps {
                        ui.label(k);
                        ui.label(v);
                        ui.end_row();
                    }
                });
            }

            ui.add_space(10.0);
            ui.heading("Problems recorded by the system");
            if events.is_empty() {
                let text = if cfg!(windows) {
                    "No hardware errors in the last 90 days."
                } else {
                    "No memory errors counted by the controller."
                };
                tint(ui, GREEN, text);
            }
            for e in events {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(clock(e.t, true)).weak());
                    ui.label(&e.what);
                    if e.count > 1 {
                        let span = if cfg!(windows) { "in 90 days" } else { "since boot" };
                        ui.strong(format!("{} times {span}", e.count));
                    }
                });
            }
        });
        if let Some(p) = jump {
            self.page = Page::Perf;
            self.part = p;
        }
        if let Some(e) = failed {
            self.say(&ctx, false, e);
        }
        if let Some(on) = sensors_ask {
            self.ask_heat(on);
        }
    }

    fn ask_heat(&mut self, on: bool) {
        let (title, text, yes, what) = if on {
            (
                "Enable temperatures?",
                "I download the PawnIO 2.2.0 driver from its author (github.com/namazso), \
                    check that it is exactly the expected file and install it. It is \
                    signed, its source is public, and LibreHardwareMonitor uses it \
                    too.\n\nAlongside it goes a small service that starts with Windows \
                    and reads the processor's temperature and power draw, nothing more. \
                    It sends nothing anywhere.\n\nA driver works with full rights in the \
                    system. Everything can be removed from here. Windows will ask for \
                    administrator rights.",
                "Enable",
                cleanup::TEMPS_ON,
            )
        } else {
            (
                "Remove temperature reading?",
                "This removes the service and, if this program installed it, the PawnIO driver. \
                    Other programs that use it (FanControl, for example) are left without it.",
                "Remove",
                cleanup::TEMPS_OFF,
            )
        };
        self.sure = Some(Sure {
            title: title.into(),
            text: text.into(),
            yes,
            act: Box::new(move |app, ctx| {
                let dir = app.dir.clone();
                app.hw.heat.start(ctx, move || cleanup::ask_admin(&dir, what, &[]));
            }),
        });
    }

    /// For captures.
    pub(super) fn demo_tests(&mut self, ctx: &egui::Context) {
        self.hw.ram.start(ctx, || health::ram_test(256 << 20, &Progress::default()));
        self.hw.cpu.start(ctx, || health::cpu_test(1, &Progress::default()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands() {
        assert_eq!(many(7), "7");
        assert_eq!(many(1234567), "1 234 567");
    }

    #[test]
    fn matches_disks_across_windows_and_linux() {
        let io = |name: &str| DiskIo { name: name.into(), ..Default::default() };
        let drv = |name: &str| Drive { name: name.into(), ..Default::default() };

        let win = [io("Disk 0 C: D:"), io("Disk 1 E:"), io("Disk 10 F:")];
        assert_eq!(match_disk(&drv("Disk 0 C: D:"), &win), Some(0));
        assert_eq!(match_disk(&drv("Disk 1 E:"), &win), Some(1));
        assert_eq!(match_disk(&drv("Disk 0 D: C:"), &win), Some(0));
        assert_eq!(match_disk(&drv("Disk 2 G:"), &win), None);

        let lin = [io("nvme0n1 Samsung SSD 980"), io("nvme0n10 Backup"), io("sda")];
        assert_eq!(match_disk(&drv("nvme0n1"), &lin), Some(0));
        assert_eq!(match_disk(&drv("nvme0n10"), &lin), Some(1));
        assert_eq!(match_disk(&drv("sda"), &lin), Some(2));
        assert_eq!(match_disk(&drv("sdb"), &lin), None);
    }
}
