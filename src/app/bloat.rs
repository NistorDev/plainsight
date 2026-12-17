//! Debloat (Windows): preinstalled apps and ads, removed only on request.
use super::*;
use sys::{Advice, Removed, SWITCHES, StoreApp};

type Done = Vec<(Removed, Result<(), String>)>;

#[derive(Default)]
pub struct Bloat {
    apps: Job<Result<Vec<StoreApp>, String>>,
    picked: HashSet<String>,
    all: bool,
    remove: Job<Done>,
    errors: Vec<String>,
    /// What was removed from here, so it can be reinstalled.
    gone: Option<Vec<Removed>>,
    switches: Vec<bool>,
}

const FILE: &str = "scoase.json";

impl App {
    pub(super) fn poll_bloat(&mut self, ctx: &egui::Context) {
        self.bloat.apps.poll();
        self.bloat.remove.poll();
        let Some(done) = self.bloat.remove.value.take() else { return };
        let total = done.len();
        let b = &mut self.bloat;
        b.errors.clear();
        b.picked.clear();
        let gone = b.gone.get_or_insert_default();
        for (app, r) in done {
            match r {
                Ok(()) => {
                    gone.retain(|g| g.family != app.family);
                    gone.push(app);
                }
                Err(e) => b.errors.push(format!("{}: {e}", app.name)),
            }
        }
        if let Ok(t) = serde_json::to_string_pretty(gone) {
            let _ = std::fs::write(self.dir.join(FILE), t);
        }
        let bad = b.errors.len();
        b.apps.start(ctx, sys::store_apps);
        self.say(ctx, bad == 0, format!("{} of {total} apps removed.", total - bad));
    }

    pub(super) fn bloat(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let b = &mut self.bloat;
        if b.apps.value.is_none() && !b.apps.busy() {
            b.apps.start(&ctx, sys::store_apps);
        }
        if b.gone.is_none() {
            let t = std::fs::read_to_string(self.dir.join(FILE)).unwrap_or_default();
            b.gone = Some(serde_json::from_str(&t).unwrap_or_default());
        }
        if b.switches.is_empty() {
            b.switches = SWITCHES.iter().map(|s| s.on()).collect();
        }
        let mut ask = false;
        let mut error = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.label(
                RichText::new(
                    "Everything applies only to your account. Apps can be reinstalled from the \
                        Microsoft Store, and the switches can be turned back on.",
                )
                .weak(),
            );
            ui.add_space(4.0);
            ui.strong("Ads and suggestions in Windows");
            let on = b.switches.iter().filter(|s| **s).count();
            ui.horizontal(|ui| {
                ui.label(format!("{on} of {} on", SWITCHES.len()));
                if on > 0 && ui.button("Turn them all off").clicked() {
                    error = SWITCHES.iter().find_map(|s| s.set(false).err());
                    b.switches.clear();
                }
            });
            for (i, s) in SWITCHES.iter().enumerate() {
                let Some(on) = b.switches.get_mut(i) else { break };
                ui.horizontal(|ui| {
                    if ui.checkbox(on, s.name).clicked() {
                        error = s.set(*on).err();
                        *on = s.on();
                    }
                    ui.add(egui::Label::new(RichText::new(s.about).weak()).truncate());
                });
            }
            ui.label(RichText::new("Some only take effect after you sign out and back in.").weak());
            ui.add_space(10.0);
            ui.strong("Preinstalled apps");
            for e in &b.errors {
                tint(ui, RED, e);
            }
            let list = match &b.apps.value {
                Some(Ok(v)) => v,
                Some(Err(e)) => {
                    tint(ui, RED, e);
                    return;
                }
                None => {
                    ui.spinner();
                    return;
                }
            };
            ui.horizontal(|ui| {
                if ui.button("Tick the unneeded ones").clicked() {
                    let v = list.iter().filter(|a| a.advice == Advice::Useless);
                    b.picked.extend(v.map(|a| a.full.clone()));
                }
                let text = format!("Remove {} ticked", b.picked.len());
                let button = main_button(text);
                ask = ui.add_enabled(!b.picked.is_empty() && !b.remove.busy(), button).clicked();
                ui.checkbox(&mut b.all, "Show the other Store apps too");
                if ui.button("Installed programs (Settings)").clicked() {
                    sys::open_url("ms-settings:appsfeatures");
                }
                if b.remove.busy() || b.apps.busy() {
                    ui.spinner();
                }
            });
            for (advice, title, color) in [
                (Advice::Useless, "Usually not needed", ORANGE),
                (Advice::Depends, "Depends on whether you use them", BLUE),
                (Advice::Keep, "The rest", GREEN),
            ] {
                let mine: Vec<&StoreApp> = list.iter().filter(|a| a.advice == advice).collect();
                if mine.is_empty() || (advice == Advice::Keep && !b.all) {
                    continue;
                }
                ui.add_space(6.0);
                tint(ui, color, format!("{title} ({})", mine.len()));
                for a in mine {
                    ui.horizontal(|ui| {
                        let mut on = b.picked.contains(&a.full);
                        let r = ui.checkbox(&mut on, &a.name).on_hover_text(&a.full);
                        if r.clicked() && !b.picked.remove(&a.full) {
                            b.picked.insert(a.full.clone());
                        }
                        ui.label(RichText::new(a.about).weak());
                    });
                }
            }
            let gone = b.gone.as_deref().unwrap_or_default();
            if !gone.is_empty() {
                ui.add_space(10.0);
                ui.strong("Removed from here");
                for g in gone.iter().rev() {
                    ui.horizontal(|ui| {
                        ui.label(&g.name);
                        if ui.button("Reinstall from Store").clicked() {
                            sys::open_store(&g.family);
                        }
                    });
                }
            }
        });
        if let Some(e) = error {
            self.say(&ctx, false, e);
        }
        if ask {
            let b = &self.bloat;
            let list: Vec<StoreApp> = (b.apps.value.iter().flatten().flatten())
                .filter(|a| b.picked.contains(&a.full))
                .cloned()
                .collect();
            let names: Vec<&str> = list.iter().map(|a| a.name.as_str()).collect();
            self.sure = Some(Sure {
                title: format!("Remove {}?", count(list.len(), "app")),
                text: format!(
                    "{}\n\nTheir local data is deleted too. They stay for the other accounts \
                        on this computer and can be reinstalled from the Store.",
                    names.join(", ")
                ),
                yes: "Remove",
                act: Box::new(move |app, ctx| {
                    app.bloat.remove.start(ctx, move || {
                        list.into_iter()
                            .map(|a| {
                                let r = sys::remove_app(&a.full);
                                (Removed { name: a.name, family: a.family }, r)
                            })
                            .collect()
                    });
                }),
            });
        }
    }
}
