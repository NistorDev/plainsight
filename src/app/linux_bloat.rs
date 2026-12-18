//! Debloat (Linux): repo-installed packages, orphans, unused software, and safe removal.
use super::*;
use sys::{Package, PackageReport, RemovePlan, Source, UseKind};

type Planned = Result<Vec<(Source, Vec<String>, RemovePlan)>, String>;
type Removed = Vec<(Source, usize, Result<(), String>)>;

#[derive(Default)]
pub struct Bloat {
    report: Job<PackageReport>,
    picked: HashSet<(Source, String)>,
    filter: String,
    source: Option<Source>,
    /// Minimum days without use: 0 = show all, -1 = no sign of use only.
    age_days: i64,
    show_libs: bool,
    plan: Job<Planned>,
    remove: Job<Removed>,
    auto: Job<(Source, Result<(), String>)>,
    errors: Vec<String>,
}

const AGES: [(i64, &str); 6] = [
    (0, "All installed"),
    (30, "Unused 1+ month"),
    (90, "Unused 3+ months"),
    (180, "Unused 6+ months"),
    (365, "Unused 1+ year"),
    (-1, "No sign of use"),
];

fn matches_age(p: &Package, age_days: i64, now: i64) -> bool {
    if p.orphan {
        return true;
    }
    match age_days {
        0 => true,
        -1 => matches!(p.use_kind, UseKind::Never),
        d => {
            if matches!(p.use_kind, UseKind::RunningNow | UseKind::Unknown) {
                return false;
            }
            if p.last_used <= 0 {
                return matches!(p.use_kind, UseKind::Never);
            }
            p.last_used < now - d * 86_400
        }
    }
}

fn fmt_day(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

fn use_label(p: &Package, now: i64) -> (String, Option<Color32>) {
    match p.use_kind {
        UseKind::RunningNow => ("running now".into(), Some(GREEN)),
        UseKind::History => {
            let color = if now - p.last_used < 14 * 86_400 { GREEN } else { BLUE };
            (format!("{} (history)", fmt_day(p.last_used)), Some(color))
        }
        UseKind::AccessTime => {
            let old = p.last_used > 0 && now - p.last_used > 90 * 86_400;
            (fmt_day(p.last_used), old.then_some(ORANGE))
        }
        UseKind::AppData => {
            let old = p.last_used > 0 && now - p.last_used > 90 * 86_400;
            (format!("{} (app data)", fmt_day(p.last_used)), old.then_some(ORANGE))
        }
        UseKind::Never => {
            let text = if p.installed > 0 {
                format!("no sign since {}", fmt_day(p.installed))
            } else {
                "no sign of use".into()
            };
            (text, Some(ORANGE))
        }
        UseKind::Unknown => ("no recorded activity".into(), None),
    }
}

impl App {
    pub(super) fn poll_bloat(&mut self, ctx: &egui::Context) {
        self.bloat.report.poll();
        self.bloat.plan.poll();
        self.bloat.remove.poll();
        self.bloat.auto.poll();

        if let Some(planned) = self.bloat.plan.value.take() {
            match planned {
                Ok(groups) => {
                    let total: usize = groups.iter().map(|g| g.1.len()).sum();
                    let mut lines = Vec::new();
                    for (src, ids, plan) in &groups {
                        lines.push(format!("{}: {}", src.label(), ids.join(", ")));
                        if let Some(w) = &plan.warning {
                            lines.push(format!("Warning: {w}"));
                        }
                        lines.push(format!("Command: {}", plan.command));
                    }
                    let actions: Vec<(Source, Vec<String>)> =
                        groups.into_iter().map(|(s, ids, _)| (s, ids)).collect();
                    self.sure = Some(Sure {
                        title: format!("Remove {}?", count(total, "package")),
                        text: format!(
                            "{}\n\nYour package manager will ask for administrator rights when required. \
                            Personal files in your home folder are not deleted.",
                            lines.join("\n")
                        ),
                        yes: "Remove",
                        act: Box::new(move |app, ctx| {
                            app.bloat.remove.start(ctx, move || {
                                actions
                                    .into_iter()
                                    .map(|(s, ids)| {
                                        let n = ids.len();
                                        (s, n, sys::remove_packages(s, &ids))
                                    })
                                    .collect()
                            });
                        }),
                    });
                }
                Err(e) => self.say(ctx, false, e),
            }
        }

        if let Some(done) = self.bloat.remove.value.take() {
            self.bloat.errors.clear();
            self.bloat.picked.clear();
            let mut ok_n = 0usize;
            for (src, n, r) in done {
                match r {
                    Ok(()) => ok_n += n,
                    Err(e) => self.bloat.errors.push(format!("{}: {e}", src.label())),
                }
            }
            let dir = self.dir.clone();
            self.bloat.report.start(ctx, move || sys::packages(&dir));
            let ok = self.bloat.errors.is_empty();
            self.say(
                ctx,
                ok,
                if ok {
                    format!("Removed {}.", count(ok_n, "package"))
                } else {
                    format!("Removed {ok_n}; some package removals failed.")
                },
            );
        }

        if let Some((src, r)) = self.bloat.auto.value.take() {
            let dir = self.dir.clone();
            self.bloat.report.start(ctx, move || sys::packages(&dir));
            match r {
                Ok(()) => self.say(ctx, true, format!("Cleaned unused {} orphans.", src.label())),
                Err(e) => self.say(ctx, false, format!("{}: {e}", src.label())),
            }
        }
    }

    pub(super) fn bloat(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let dir = self.dir.clone();
        if self.bloat.report.value.is_none() && !self.bloat.report.busy() {
            self.bloat.report.start(&ctx, move || sys::packages(&dir));
        }

        let busy = self.bloat.report.busy()
            || self.bloat.plan.busy()
            || self.bloat.remove.busy()
            || self.bloat.auto.busy();

        let mut want_refresh = false;
        let mut want_remove = false;
        let mut want_copy = false;
        let mut want_auto: Option<Source> = None;

        ui.label(
            RichText::new(
                "Packages installed from your repositories, sorted by orphans and least recent use. \
                Vital system packages are hidden, and nothing is removed without confirmation.",
            )
            .weak(),
        );
        ui.add_space(4.0);

        for e in &self.bloat.errors {
            tint(ui, RED, e);
        }

        let b = &mut self.bloat;
        let Some(report) = b.report.value.as_ref() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Scanning installed packages...");
            });
            return;
        };

        for note in &report.notes {
            ui.label(RichText::new(note).weak());
        }

        if report.sources.is_empty() {
            ui.add_space(6.0);
            ui.label("No supported Linux package manager was detected on this machine.");
            return;
        }

        let now = chrono::Utc::now().timestamp();
        let (filter, age_days, source, show_libs, picked) =
            (&mut b.filter, &mut b.age_days, &mut b.source, &mut b.show_libs, &mut b.picked);

        // Top filter bar
        ui.horizontal_wrapped(|ui| {
            search(ui, filter, "Filter packages...", &mut self.focus_filter);
            egui::ComboBox::from_id_salt("linux_bloat_age")
                .selected_text(
                    AGES.iter().find(|a| a.0 == *age_days).map_or("All installed", |a| a.1),
                )
                .show_ui(ui, |ui| {
                    for (d, label) in AGES {
                        ui.selectable_value(age_days, d, label);
                    }
                });
            if report.sources.len() > 1 {
                egui::ComboBox::from_id_salt("linux_bloat_src")
                    .selected_text(source.map_or("All sources", Source::label))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(source, None, "All sources");
                        for &s in &report.sources {
                            ui.selectable_value(source, Some(s), s.label());
                        }
                    });
            }
            ui.checkbox(show_libs, "Show libraries & CLI tools");
            if ui.add_enabled(!busy, egui::Button::new("Refresh")).clicked() {
                want_refresh = true;
            }
            if busy {
                ui.spinner();
            }
        });

        // Orphan cleanup bar
        let orphan_sources: Vec<(Source, usize, u64)> = report
            .sources
            .iter()
            .copied()
            .filter(|s| s.supports_autoremove())
            .filter_map(|s| {
                let mut n = 0usize;
                let mut sz = 0u64;
                for p in report.packages.iter().filter(|p| p.source == s && p.orphan) {
                    n += 1;
                    sz += p.size;
                }
                (n > 0 || s == Source::Flatpak).then_some((s, n, sz))
            })
            .collect();
        if !orphan_sources.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for (src, n, sz) in orphan_sources {
                    let label = if n > 0 {
                        format!("Autoremove {} {} orphans ({})", n, src.label(), bytes(sz as f64))
                    } else {
                        format!("Clean unused {} runtimes", src.label())
                    };
                    if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                        want_auto = Some(src);
                    }
                }
            });
        }

        // Action bar
        let q = filter.trim().to_lowercase();
        let shown: Vec<&Package> = report
            .packages
            .iter()
            .filter(|p| {
                (*show_libs || p.has_app || p.orphan)
                    && source.is_none_or(|s| p.source == s)
                    && matches_age(p, *age_days, now)
                    && (q.is_empty()
                        || p.id.to_lowercase().contains(&q)
                        || p.name.to_lowercase().contains(&q)
                        || p.summary.to_lowercase().contains(&q))
            })
            .collect();

        ui.horizontal_wrapped(|ui| {
            let n = picked.len();
            let rm_btn = main_button(format!("Remove {n} ticked"));
            if ui.add_enabled(n > 0 && !busy, rm_btn).clicked() {
                want_remove = true;
            }
            if ui
                .add_enabled(n > 0, egui::Button::new("Copy command"))
                .on_hover_text("Copies the uninstall command(s) for the ticked packages.")
                .clicked()
            {
                want_copy = true;
            }
            if n > 0 && ui.button("Clear selection").clicked() {
                picked.clear();
            }
            let total_sz: u64 = shown.iter().map(|p| p.size).sum();
            let suffix =
                if total_sz > 0 { format!(" ({})", bytes(total_sz as f64)) } else { String::new() };
            ui.label(
                RichText::new(format!("Showing {}{suffix}", count(shown.len(), "package"))).weak(),
            );
        });

        ui.add_space(4.0);

        if shown.is_empty() {
            ui.label(RichText::new("No packages match the current filter.").weak());
        } else {
            let text_h = ui.text_style_height(&egui::TextStyle::Body) + 8.0;
            TableBuilder::new(ui)
                .striped(true)
                .resizable(true)
                .column(Column::exact(28.0))
                .column(Column::initial(200.0).at_least(120.0))
                .column(Column::initial(100.0).at_least(70.0))
                .column(Column::initial(90.0).at_least(65.0))
                .column(Column::initial(175.0).at_least(120.0))
                .column(Column::remainder().at_least(120.0))
                .header(text_h, |mut h| {
                    h.col(|_| {});
                    h.col(|ui| {
                        ui.strong("Package");
                    });
                    h.col(|ui| {
                        ui.strong("Source");
                    });
                    h.col(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.strong("Size");
                        });
                    });
                    h.col(|ui| {
                        ui.strong("Last used");
                    });
                    h.col(|ui| {
                        ui.strong("Description");
                    });
                })
                .body(|body| {
                    body.rows(text_h, shown.len(), |mut row| {
                        let p = shown[row.index()];
                        let key = (p.source, p.id.clone());
                        row.col(|ui| {
                            if p.source.removable() {
                                let mut on = picked.contains(&key);
                                if ui.checkbox(&mut on, "").clicked() {
                                    if on {
                                        picked.insert(key.clone());
                                    } else {
                                        picked.remove(&key);
                                    }
                                }
                            } else {
                                ui.add_enabled(false, egui::Checkbox::without_text(&mut false))
                                    .on_disabled_hover_text(
                                        "Declarative NixOS app: remove from your NixOS config and rebuild.",
                                    );
                            }
                        });
                        row.col(|ui| {
                            let label = if p.orphan {
                                format!("{} (orphan)", p.name)
                            } else {
                                p.name.clone()
                            };
                            let text = if p.orphan {
                                RichText::new(label).color(ink(ui, ORANGE))
                            } else {
                                RichText::new(label)
                            };
                            ui.add(egui::Label::new(text).truncate())
                                .on_hover_text(format!("{} — {}", p.id, p.summary));
                        });
                        row.col(|ui| {
                            ui.label(RichText::new(p.source.label()).weak());
                        });
                        row.col(|ui| {
                            let sz = if p.size > 0 { bytes(p.size as f64) } else { "-".into() };
                            right(ui, sz, ui.visuals().text_color());
                        });
                        row.col(|ui| {
                            let (txt, color) = use_label(p, now);
                            match color {
                                Some(c) => drop(tint(ui, c, txt)),
                                None => drop(ui.label(RichText::new(txt).weak())),
                            }
                        });
                        row.col(|ui| {
                            ui.add(egui::Label::new(RichText::new(&p.summary).weak()).truncate());
                        });
                    });
                });
        }

        // Actions outside borrows
        if want_refresh {
            let dir = self.dir.clone();
            self.bloat.picked.clear();
            self.bloat.errors.clear();
            self.bloat.report.start(&ctx, move || sys::packages(&dir));
        }

        if want_copy {
            let grouped = group_picked(&self.bloat.picked);
            let cmds: Vec<String> = grouped
                .into_iter()
                .filter_map(|(s, ids)| sys::plan_remove(s, &ids).ok().map(|p| p.command))
                .collect();
            if !cmds.is_empty() {
                ctx.copy_text(cmds.join(" && "));
                self.say(&ctx, true, "Uninstall command copied to clipboard.".into());
            }
        }

        if want_remove {
            let grouped = group_picked(&self.bloat.picked);
            self.bloat.plan.start(&ctx, move || {
                let mut out = Vec::new();
                for (src, ids) in grouped {
                    let plan = sys::plan_remove(src, &ids)?;
                    out.push((src, ids, plan));
                }
                Ok(out)
            });
        }

        if let Some(src) = want_auto {
            self.sure = Some(Sure {
                title: format!("Clean unused {} packages?", src.label()),
                text: format!(
                    "Runs the {} autoremove command to remove orphaned dependencies / unused runtimes.",
                    src.label()
                ),
                yes: "Clean",
                act: Box::new(move |app, ctx| {
                    app.bloat.auto.start(ctx, move || (src, sys::autoremove(src)));
                }),
            });
        }
    }
}

fn group_picked(picked: &HashSet<(Source, String)>) -> Vec<(Source, Vec<String>)> {
    let mut map: std::collections::BTreeMap<Source, Vec<String>> = Default::default();
    for (s, id) in picked {
        map.entry(*s).or_default().push(id.clone());
    }
    for ids in map.values_mut() {
        ids.sort();
    }
    map.into_iter().collect()
}
