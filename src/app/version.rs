//! The program version and its update.
use super::*;
use crate::update::Release;

/// The donation page. While it is empty, the button does not show.
fn coffee() -> &'static str {
    "https://ko-fi.com/nistordev"
}

fn repo_url() -> String {
    let repo = update::repo();
    if !repo.is_empty() {
        return format!("https://github.com/{repo}");
    }
    env!("CARGO_PKG_REPOSITORY").trim_end_matches('/').to_owned()
}

fn encode_query(s: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn issue_url() -> String {
    let base = repo_url();
    if base.is_empty() {
        return String::new();
    }
    let body = format!(
        "**Plainsight:** {}\n**Platform:** {} ({})\n\n**What happened:**\n\n\n**Steps to reproduce:**\n1. \n",
        update::VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    format!("{base}/issues/new?body={}", encode_query(&body))
}

/// Drawn, because the fonts lack the sign.
fn cup(ui: &Ui, c: Pos2) {
    let (p, line) = (ui.painter(), Stroke::new(1.5, Color32::BLACK));
    p.circle_stroke(c + vec2(5.5, -0.5), 3.0, line);
    let body = Rect::from_center_size(c, vec2(11.0, 9.0));
    let round = egui::CornerRadius { nw: 0, ne: 0, sw: 4, se: 4 };
    p.rect_filled(body, round, Color32::BLACK);
    for x in [-2.5, 2.5] {
        p.line_segment([c + vec2(x, -10.0), c + vec2(x, -7.0)], line);
    }
}

#[derive(Default)]
pub struct Version {
    pub show: bool,
    look: Job<Result<Option<Release>, String>>,
    at: Option<f64>,
    found: Option<Release>,
    /// What the last check answered.
    said: Option<Result<String, String>>,
    install: Job<Result<PathBuf, String>>,
}

impl App {
    pub(super) fn poll_version(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        let v = &mut self.version;
        v.look.poll();
        v.install.poll();
        let due = v.at.is_none_or(|t| now - t > 86400.0);
        let may = !update::repo().is_empty() && self.care.cfg.updates && self.shots.is_none();
        // Settings are read on the first frame, so "do not check by itself" is respected.
        if due && may && now > 3.0 && !v.look.busy() {
            v.at = Some(now);
            v.look.start(ctx, update::check);
        }
        match v.look.value.take() {
            Some(Ok(None)) => v.said = Some(Ok("You have the newest version.".into())),
            Some(Ok(Some(r))) => (v.found, v.said) = (Some(r), None),
            Some(Err(e)) => v.said = Some(Err(e)),
            None => {}
        }
        match v.install.value.take() {
            Some(Ok(exe)) => {
                // The new window starts the new background process too.
                tray::launch_at(&exe, &[update::AFTER]);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(Err(e)) => {
                v.show = true;
                v.said = Some(Err(format!(
                    "The update failed: {e}. The old version is still in place."
                )));
            }
            None => {}
        }
    }

    /// The menu button: clearly clickable About button, green when an update is available.
    pub(super) fn version_button(&mut self, ui: &mut Ui) {
        let size = vec2(ui.available_width(), 26.0);
        let clicked = match &self.version.found {
            Some(r) => {
                let nix = update::is_nix_install();
                let label = if nix {
                    format!("New: v{}", r.version)
                } else {
                    format!("Update to {}", r.version)
                };
                let tip = if nix {
                    "A new version is available — click to view notes and Nix update instructions."
                } else {
                    "A new version is ready — click to see notes and update."
                };
                let text = RichText::new(label).color(Color32::WHITE);
                ui.add(egui::Button::new(text).fill(GREEN_FILL).min_size(size))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(tip)
                    .clicked()
            }
            None => {
                let text = RichText::new(format!("About  ·  v{}", update::VERSION));
                ui.add(egui::Button::new(text).min_size(size))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("About Plainsight, links, and update check.")
                    .clicked()
            }
        };
        self.version.show |= clicked;
    }

    /// On every page, but it never opens or asks anything by itself.
    pub(super) fn coffee_button(&mut self, ui: &mut Ui) {
        if coffee().is_empty() && self.shots.is_none() {
            return;
        }
        let size = vec2(ui.available_width(), 30.0);
        // Calmer on a dark background, so it does not outshine the page; bright under the mouse.
        let lit = ui.rect_contains_pointer(Rect::from_min_size(ui.cursor().min, size));
        let fill = if lit || !ui.visuals().dark_mode {
            Color32::from_rgb(255, 213, 64)
        } else {
            Color32::from_rgb(196, 160, 58)
        };
        let text = RichText::new("        Buy me a coffee").strong().color(Color32::BLACK);
        let b = egui::Button::new(text).fill(fill).min_size(size);
        let r = ui.add(b).on_hover_text("Opens the donation page in your browser.");
        cup(ui, pos2(r.rect.left() + 19.0, r.rect.center().y + 2.0));
        if r.clicked() {
            sys::open_url(coffee());
        }
    }

    pub(super) fn issue_button(&self, ui: &mut Ui) {
        let url = issue_url();
        if url.is_empty() {
            return;
        }
        let size = vec2(ui.available_width(), 26.0);
        let r = ui
            .add(egui::Button::new("Report an issue").min_size(size))
            .on_hover_text("Opens GitHub Issues in your browser with app version and OS.");
        if r.clicked() {
            sys::open_url(&url);
        }
    }

    pub(super) fn about(&mut self, ctx: &egui::Context) {
        if !self.version.show {
            return;
        }
        let before = self.care.cfg.updates;
        let (mut close, mut go) = (false, false);
        let v = &mut self.version;
        let updates = &mut self.care.cfg.updates;
        let m = egui::Modal::new(egui::Id::unique("version")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.heading(format!("Plainsight {}", update::VERSION));
            ui.label("Made by NistorDev. Free and open source (GPL-3.0), with no ads and no tracking.");
            #[cfg(windows)]
            ui.label(
                RichText::new(
                    "Includes PawnIO CPU modules (LGPL-2.1-or-later) for optional temperature reading.",
                )
                .weak()
                .small(),
            );
            ui.horizontal(|ui| {
                if !coffee().is_empty()
                    && ui.link("Support it on Ko-fi").on_hover_text(coffee()).clicked()
                {
                    sys::open_url(coffee());
                }
                let issue = issue_url();
                if !issue.is_empty() {
                    if !coffee().is_empty() {
                        ui.label(RichText::new("·").weak());
                    }
                    if ui
                        .link("Report an issue on GitHub")
                        .on_hover_text("Opens GitHub Issues in your browser.")
                        .clicked()
                    {
                        sys::open_url(&issue);
                    }
                }
            });
            ui.add_space(4.0);
            let busy = v.install.busy();
            let nix = update::is_nix_install();
            if update::repo().is_empty() {
                ui.label(
                    "This copy is not linked to a GitHub repo, so it has nowhere to update \
                        from. The builds published on GitHub know their own address.",
                );
            } else {
                ui.label(RichText::new(format!("github.com/{}", update::repo())).weak());
                ui.checkbox(updates, "Look for new versions by itself, once a day")
                    .on_hover_text("It only asks GitHub which version is the latest.");
                if nix {
                    ui.label(
                        RichText::new(
                            "Installed via Nix (/nix/store is read-only). Update with \
                            nixos-rebuild or nix flake update.",
                        )
                        .weak(),
                    );
                }
            }
            if let Some(r) = &v.found {
                ui.separator();
                let heading = if nix {
                    format!("Version {} is available.", r.version)
                } else {
                    format!("Version {} is ready to install.", r.version)
                };
                ui.strong(heading);
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| ui.label(&r.notes));
            }
            match &v.said {
                Some(Ok(t)) => drop(tint(ui, GREEN, t)),
                Some(Err(t)) => drop(tint(ui, RED, t)),
                None => {}
            }
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Downloading and checking. The window reopens by itself.");
                });
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(r) = &v.found {
                    if nix {
                        let text = RichText::new("Open release on GitHub").color(Color32::WHITE);
                        if ui.add(egui::Button::new(text).fill(GREEN_FILL)).clicked() {
                            sys::open_url(&update::release_url(Some(&r.version)));
                        }
                    } else {
                        let text = RichText::new("Update now").color(Color32::WHITE);
                        go = ui
                            .add_enabled(!busy, egui::Button::new(text).fill(GREEN_FILL))
                            .clicked();
                    }
                }
                close = ui.button("Close").clicked();
                if !update::repo().is_empty() && !busy {
                    let b = egui::Button::new("Check now");
                    if ui.add_enabled(!v.look.busy(), b).clicked() {
                        v.said = None;
                        v.at = Some(ctx.input(|i| i.time));
                        v.look.start(ctx, update::check);
                    }
                }
                if v.look.busy() {
                    ui.spinner();
                }
            });
        });
        if let Some(r) = v.found.clone().filter(|_| go) {
            let dir = self.dir.clone();
            v.said = None;
            v.install.start(ctx, move || {
                let exe = update::install(&r)?;
                tray::stop(&dir);
                Ok(exe)
            });
        }
        if close || m.should_close() {
            v.show = false;
        }
        if self.care.cfg.updates != before {
            self.save_config(ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_url_prefills_version_and_platform() {
        let url = issue_url();
        assert!(url.starts_with("https://github.com/NistorDev/plainsight/issues/new?body="));
        assert!(url.contains(update::VERSION));
        assert!(url.contains(std::env::consts::OS));
        assert!(url.contains(std::env::consts::ARCH));
        assert!(!url.contains(' ') && !url.contains('\n'));
    }
}
