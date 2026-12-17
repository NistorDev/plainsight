//! Cleanup / Recovery: what is in the bin, before it is deleted permanently.
use super::*;
use crate::recycle::{self, Gone};

#[derive(Default)]
pub struct Recover {
    list: Job<Vec<Gone>>,
    at: f64,
    filter: String,
    picked: HashSet<PathBuf>,
    /// (how many worked, errors, text)
    work: Job<(usize, Vec<String>, &'static str)>,
    sort: Option<(Col, bool)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Col {
    Name,
    Size,
    When,
    From,
}

impl Recover {
    /// The list is stale: it is read again when next shown.
    pub fn stale(&mut self) {
        self.at = f64::MIN;
    }
}

impl App {
    pub(super) fn poll_recover(&mut self, ctx: &egui::Context) {
        let r = &mut self.recover;
        r.list.poll();
        r.work.poll();
        if let Some((n, errors, what)) = r.work.value.take() {
            r.stale();
            r.picked.clear();
            self.space.forget_sizes();
            self.disks_at = f64::MIN;
            match errors.first() {
                None => self.say(ctx, true, format!("{n} {what}.")),
                Some(e) => {
                    self.say(ctx, false, format!("{n} {what}, {} not: {e}", errors.len()));
                }
            }
        }
    }

    pub(super) fn recover(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let now = ui.input(|i| i.time);
        let r = &mut self.recover;
        if (r.list.value.is_none() || now - r.at > 20.0) && !r.list.busy() && !r.work.busy() {
            r.at = now;
            r.list.start(&ctx, sys::trash_items);
        }
        ui.label(
            RichText::new(
                "What you delete goes to the bin first, and from here it can be put back. After \
                    \"Delete permanently\" or after the bin is emptied it does not come back.",
            )
            .weak(),
        );
        let Some(all) = &r.list.value else {
            ui.spinner();
            return;
        };
        let f = r.filter.trim().to_lowercase();
        let hit = |g: &&Gone| f.is_empty() || g.from.to_string_lossy().to_lowercase().contains(&f);
        let mut view: Vec<&Gone> = all.iter().filter(hit).collect();
        let mut sort = r.sort.unwrap_or((Col::When, true));
        view.sort_by(|a, b| {
            let o = match sort.0 {
                Col::Name => a.from.file_name().cmp(&b.from.file_name()),
                Col::Size => a.size.cmp(&b.size),
                Col::When => a.t.cmp(&b.t),
                Col::From => a.from.cmp(&b.from),
            };
            if sort.1 { o.reverse() } else { o }
        });
        // What is no longer visible in the list does not stay ticked in secret.
        let shown: HashSet<&PathBuf> = view.iter().map(|g| &g.data).collect();
        r.picked.retain(|p| shown.contains(p));

        let (mut back, mut purge) = (false, false);
        ui.horizontal_wrapped(|ui| {
            search(ui, &mut r.filter, "Search by name or folder", &mut self.focus_filter);
            let total: u64 = view.iter().map(|g| g.size).sum();
            ui.strong(format!("{} in the bin, {}", view.len(), bytes(total as f64)));
            if r.work.busy() {
                ui.spinner();
            }
        });
        ui.horizontal_wrapped(|ui| {
            let part: u64 =
                view.iter().filter(|g| r.picked.contains(&g.data)).map(|g| g.size).sum();
            let on = !r.picked.is_empty() && !r.work.busy();
            let b = main_button(format!("Restore {}", r.picked.len()));
            back = ui.add_enabled(on, b).clicked();
            let text = format!("Delete permanently {} ({})", r.picked.len(), bytes(part as f64));
            let b = egui::Button::new(RichText::new(text).color(ink(ui, RED)));
            purge = ui.add_enabled(on, b).clicked();
            ui.separator();
            ui.label("Tick:");
            if ui.button("all").clicked() {
                r.picked = view.iter().map(|g| g.data.clone()).collect();
            }
            if ui.button("deleted over 30 days ago").clicked() {
                let limit = chrono::Utc::now().timestamp() - 30 * 86400;
                let old = view.iter().filter(|g| g.t < limit);
                r.picked = old.map(|g| g.data.clone()).collect();
            }
            if ui.button("none").clicked() {
                r.picked.clear();
            }
        });

        let low = (ui.available_height() - 132.0).max(120.0);
        if view.is_empty() {
            ui.add_space(12.0);
            ui.label(if all.is_empty() { "The bin is empty." } else { "Nothing with this name." });
            ui.add_space(12.0);
        } else {
            TableBuilder::new(ui)
                .id_salt("bin")
                .striped(true)
                .auto_shrink([false, true])
                .max_scroll_height(low)
                .cell_layout(Layout::left_to_right(Align::Center))
                .column(Column::exact(26.0))
                .column(Column::initial(300.0).at_least(100.0).resizable(true).clip(true))
                .column(Column::exact(96.0))
                .column(Column::exact(110.0))
                .column(Column::remainder().clip(true))
                .header(26.0, |mut h| {
                    h.col(|_| {});
                    for (name, c, desc) in [
                        ("Name", Col::Name, false),
                        ("Size", Col::Size, true),
                        ("Deleted", Col::When, true),
                        ("Was in", Col::From, false),
                    ] {
                        h.col(|ui| head(ui, name, c, &mut sort, desc));
                    }
                })
                .body(|b| {
                    b.rows(24.0, view.len(), |mut row| {
                        let g = view[row.index()];
                        row.col(|ui| {
                            let mut on = r.picked.contains(&g.data);
                            if ui.checkbox(&mut on, "").clicked() && !r.picked.remove(&g.data) {
                                r.picked.insert(g.data.clone());
                            }
                        });
                        row.col(|ui| {
                            let name = g.from.file_name().unwrap_or_default().to_string_lossy();
                            let name =
                                if g.dir { format!("{name}  (folder)") } else { name.into() };
                            ui.add(egui::Label::new(name).truncate());
                        });
                        row.col(|ui| {
                            ui.label(bytes(g.size as f64));
                        });
                        row.col(|ui| {
                            ui.label(day(g.t));
                        });
                        row.col(|ui| {
                            let up = g.from.parent().map(|p| p.display().to_string());
                            let text = RichText::new(up.unwrap_or_default()).weak();
                            ui.add(egui::Label::new(text).truncate());
                        });
                    });
                });
        }
        r.sort = Some(sort);

        ui.separator();
        ui.strong("Not in the bin?");
        ui.horizontal_wrapped(|ui| {
            if cfg!(windows) {
                ui.label(
                    "If it was deleted permanently there is one more chance: Microsoft's \
                        tool. Do not use the disk until then, and recover onto another \
                        disk. On an SSD the chances are small.",
                );
                if ui.button("Windows File Recovery").clicked() {
                    sys::open_recovery_tool();
                }
            } else {
                ui.label(
                    "If it was deleted permanently there is one more chance with testdisk / \
                        photorec. Do not use the disk until then, and recover onto \
                        another disk. On an SSD the chances are small.",
                );
            }
        });

        let chosen: Vec<Gone> =
            view.iter().filter(|g| r.picked.contains(&g.data)).map(|g| (*g).clone()).collect();
        if back {
            r.work.start(&ctx, move || {
                all_of(&chosen, "restored", |g| recycle::restore(g).map(|_| ()))
            });
        } else if purge {
            let size: u64 = chosen.iter().map(|g| g.size).sum();
            let mut names: Vec<String> =
                chosen.iter().take(12).map(|g| g.from.display().to_string()).collect();
            if chosen.len() > 12 {
                names.push(format!("and {} more", chosen.len() - 12));
            }
            self.sure = Some(Sure {
                title: "Delete permanently?".into(),
                text: format!(
                    "{}\n\nThis frees {}. After this they cannot be put back.",
                    names.join("\n"),
                    bytes(size as f64)
                ),
                yes: "Delete permanently",
                act: Box::new(move |app, ctx| {
                    app.recover
                        .work
                        .start(ctx, move || all_of(&chosen, "deleted permanently", recycle::purge));
                }),
            });
        }
    }
}

fn all_of(
    list: &[Gone],
    what: &'static str,
    f: impl Fn(&Gone) -> Result<(), String>,
) -> (usize, Vec<String>, &'static str) {
    let errors: Vec<String> = list.iter().filter_map(|g| f(g).err()).collect();
    (list.len() - errors.len(), errors, what)
}

/// The bin can hold things from last year too.
fn day(t: i64) -> String {
    use chrono::{Local, TimeZone};
    let d = Local.timestamp_opt(t, 0).single();
    d.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_default()
}
