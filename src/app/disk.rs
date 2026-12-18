//! Cleanup / What fills the disk: the folder map, with a way in.
use super::*;
use crate::{
    diskmap::{self, Kind, Map},
    health::Progress,
};

#[derive(Default)]
pub struct DiskMap {
    other: String,
    scan: Job<Result<Map, String>>,
    progress: Arc<Progress>,
    /// The folder we are looking at.
    at: u32,
    list: Vec<u32>,
    /// The layout, rebuilt only when the folder or the window size changes.
    tiles: Vec<Tile>,
    laid: Option<(u32, Rect)>,
}

struct Tile {
    rect: Rect,
    what: What,
    /// Folder with its contents drawn inside: it only has a header with the name.
    open: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    Item(u32),
    /// Those too small to be drawn: (how many, bytes).
    Rest(usize, u64),
    /// Used, but not seen.
    Unseen(u64),
}

// Dark colors, so white text is readable on them in both themes.
const FOLDER: Color32 = Color32::from_rgb(44, 98, 172);
const FILE: Color32 = Color32::from_rgb(166, 84, 28);
const OTHER: Color32 = Color32::from_rgb(98, 98, 104);
const HEAD: f32 = 19.0;

/// The largest `max` pieces, the rest together.
fn parts(m: &Map, list: &[u32], max: usize, unseen: u64) -> Vec<(What, f64)> {
    let mut v: Vec<(What, f64)> =
        list.iter().take(max).map(|&i| (What::Item(i), m.get(i).size as f64)).collect();
    let rest: u64 = list.iter().skip(max).map(|&i| m.get(i).size).sum();
    if rest > 0 {
        v.push((What::Rest(list.len() - max, rest), rest as f64));
    }
    if unseen > 0 {
        v.push((What::Unseen(unseen), unseen as f64));
    }
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v
}

fn lay(m: &Map, at: u32, list: &[u32], area: Rect) -> Vec<Tile> {
    let mut out = Vec::new();
    let unseen = if at == 0 { m.unseen() } else { 0 };
    let top = parts(m, list, 60, unseen);
    let sizes: Vec<f64> = top.iter().map(|p| p.1).collect();
    for ((what, _), r) in top.iter().zip(charts::tiles(&sizes, area)) {
        let rect = r.shrink(1.5);
        let kids = match what {
            What::Item(i) if rect.width() > 90.0 && rect.height() > 64.0 => m.inside(*i),
            _ => vec![],
        };
        let open = !kids.is_empty();
        out.push(Tile { rect, what: *what, open });
        if open {
            let mut inner = rect.shrink(2.0);
            inner.min.y += HEAD - 2.0;
            let sub = parts(m, &kids, 30, 0);
            let sizes: Vec<f64> = sub.iter().map(|p| p.1).collect();
            for ((what, _), r) in sub.iter().zip(charts::tiles(&sizes, inner)) {
                if r.width() > 3.0 && r.height() > 3.0 {
                    out.push(Tile { rect: r.shrink(0.75), what: *what, open: false });
                }
            }
        }
    }
    out
}

fn color(m: &Map, w: What) -> Color32 {
    match w {
        What::Item(i) => match m.get(i).kind {
            Kind::Folder => FOLDER,
            Kind::File => FILE,
            Kind::Small => OTHER,
        },
        _ => OTHER,
    }
}

fn many(n: u64) -> String {
    if n == 1 { "one file".into() } else { format!("{n} files") }
}

/// Renders the Back button and clickable breadcrumb trail; `full` adds totals and "Show in folder".
fn nav_bar(
    ui: &mut Ui,
    id: &str,
    m: &Map,
    at: u32,
    trail: &[u32],
    full: bool,
) -> (Option<u32>, Option<PathBuf>) {
    let mut go = None;
    let mut show = None;
    ui.push_id(id, |ui| {
        ui.horizontal_wrapped(|ui| {
            if let Some(up) = m.parent(at)
                && ui
                    .button("Back")
                    .on_hover_text("Go up one folder (Alt+Left or Backspace)")
                    .clicked()
            {
                go = Some(up);
            }
            for (n, &i) in trail.iter().enumerate() {
                if n > 0 {
                    ui.label(RichText::new("/").weak());
                }
                if ui.selectable_label(i == at, &*m.get(i).name).clicked() {
                    go = Some(i);
                }
            }
            if full {
                let it = m.get(at);
                ui.strong(bytes(it.size as f64));
                ui.label(RichText::new(many(it.files)).weak());
                if ui.button("Show in folder").clicked() {
                    show = Some(m.path(at));
                }
            }
        });
    });
    (go, show)
}

/// Maps a table row index to either the parent (`None`) or a child entry (`Some(list_index)`).
fn table_row_target(row: usize, has_parent: bool) -> Option<usize> {
    if has_parent { row.checked_sub(1) } else { Some(row) }
}

impl App {
    pub(super) fn poll_disk(&mut self, ctx: &egui::Context) {
        let d = &mut self.disk;
        if !d.scan.busy() {
            return;
        }
        d.scan.poll();
        if d.scan.busy() {
            return;
        }
        (d.at, d.laid) = (0, None);
        match &d.scan.value {
            Some(Ok(m)) => d.list = m.inside(0),
            Some(Err(e)) => {
                let e = e.clone();
                d.scan.value = None;
                self.say(ctx, false, e);
            }
            None => {}
        }
    }

    fn scan_disk(&mut self, ctx: &egui::Context, root: PathBuf) {
        let d = &mut self.disk;
        d.progress.stop.store(true, Relaxed);
        d.progress = Arc::default();
        // The old map can take tens of MB; do not keep it next to the new one.
        d.scan.value = None;
        let p = d.progress.clone();
        d.scan.start(ctx, move || diskmap::scan(root, &p));
    }

    pub(super) fn disk_map(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let now = ui.input(|i| i.time);
        if now - self.disks_at > 10.0 && !self.disks.busy() {
            self.disks_at = now;
            self.disks.start(&ctx, sys::disks);
        }
        let mut start: Option<PathBuf> = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Scan:");
            for d in self.disks.value.iter().flatten() {
                let used = d.total.saturating_sub(d.free);
                let text = format!("{}  {} used", d.name, bytes(used as f64));
                let b = ui.add_enabled(!self.disk.scan.busy(), egui::Button::new(text));
                if b.on_hover_text(format!("of {}", bytes(d.total as f64))).clicked() {
                    start = Some(d.name.clone().into());
                }
            }
            let e = ui.add(
                egui::TextEdit::singleline(&mut self.disk.other)
                    .hint_text("or just the folder...")
                    .desired_width(240.0),
            );
            let enter = e.lost_focus() && ui.input(|i| i.key_pressed(K::Enter));
            let one = self.disk.other.trim().trim_matches('"').to_owned();
            let ok = !one.is_empty() && !self.disk.scan.busy();
            if (ui.add_enabled(ok, egui::Button::new("Scan the folder")).clicked() || enter) && ok {
                start = Some(one.into());
            }
        });
        if let Some(r) = start {
            self.scan_disk(&ctx, r);
        }
        let d = &mut self.disk;
        if d.scan.busy() {
            let p = &d.progress;
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let done = bytes(p.done.load(Relaxed) as f64);
                let bar = if p.total.load(Relaxed) > 0 {
                    egui::ProgressBar::new(p.part()).text(format!("{done} found"))
                } else {
                    ui.spinner();
                    egui::ProgressBar::new(0.0).text(format!("{done} found"))
                };
                ui.add(bar.desired_width(420.0));
                if ui.button("Stop").clicked() {
                    p.stop.store(true, Relaxed);
                }
            });
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
            return;
        }
        let Some(Ok(m)) = &d.scan.value else {
            ui.add_space(16.0);
            ui.label(
                "Choose a disk. You see which folders fill it and go into them with a \
                click.",
            );
            ui.label(RichText::new("It only reads; it deletes and moves nothing.").weak());
            return;
        };

        let mut go: Option<u32> = None;
        let mut show: Option<PathBuf> = None;
        let trail = m.trail(d.at);
        let parent = m.parent(d.at);
        if let Some(up) = parent
            && !ctx.egui_wants_keyboard_input()
        {
            let back_key = ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::ALT, K::ArrowLeft)
                    || i.consume_key(egui::Modifiers::NONE, K::Backspace)
            });
            let mouse_back = ctx.input(|i| i.pointer.button_clicked(egui::PointerButton::Extra1));
            if back_key || mouse_back {
                go = Some(up);
            }
        }
        let (top_go, top_show) = nav_bar(ui, "top-nav", m, d.at, &trail, true);
        go = go.or(top_go);
        show = show.or(top_show);
        if m.stopped {
            tint(ui, ORANGE, "Stopped before the end: the figures are partial.");
        }
        let names = [("folders", FOLDER), ("files", FILE), ("small or unseen", OTHER)];
        charts::legend(ui, &names);

        let h = (ui.available_height() * 0.52).max(180.0);
        let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        if d.laid != Some((d.at, area)) {
            d.laid = Some((d.at, area));
            d.tiles = lay(m, d.at, &d.list, area);
        }
        let mouse = ui.input(|i| i.pointer.hover_pos()).filter(|p| area.contains(*p));
        // The innermost is drawn last.
        let over = mouse.and_then(|p| d.tiles.iter().rposition(|t| t.rect.contains(p)));
        let p = ui.painter_at(area);
        for (n, t) in d.tiles.iter().enumerate() {
            let c = color(m, t.what);
            let fill = if t.open { c.gamma_multiply(0.35) } else { c };
            p.rect_filled(t.rect, 3.0, fill);
            if over == Some(n) {
                let edge = Stroke::new(2.0, ui.visuals().strong_text_color());
                p.rect_stroke(t.rect, 3.0, edge, egui::StrokeKind::Inside);
            }
            let (name, size) = match t.what {
                What::Item(i) => (m.get(i).name.to_string(), m.get(i).size),
                What::Rest(n, s) => (format!("{n} others"), s),
                What::Unseen(s) => ("unseen".into(), s),
            };
            let room = t.rect.width() - 10.0;
            if room < 34.0 || t.rect.height() < 17.0 {
                continue;
            }
            let ink = if t.open { ui.visuals().strong_text_color() } else { Color32::WHITE };
            let clip = p.with_clip_rect(t.rect.shrink2(vec2(4.0, 0.0)));
            let font = FontId::proportional(12.0);
            let at = t.rect.min + vec2(5.0, 2.0);
            let size = bytes(size as f64);
            if t.open {
                let text = format!("{name}  {size}");
                clip.text(at, Align2::LEFT_TOP, text, font, ink);
            } else {
                clip.text(at, Align2::LEFT_TOP, name, font.clone(), ink);
                if t.rect.height() > 34.0 {
                    clip.text(at + vec2(0.0, 15.0), Align2::LEFT_TOP, size, font, ink);
                }
            }
        }
        if let Some(n) = over {
            let what = d.tiles[n].what;
            let resp = ui.interact(area, ui.scope_id().with("map"), Sense::click());
            let all = m.get(d.at).size.max(1) as f64;
            let text = match what {
                What::Item(i) => {
                    let it = m.get(i);
                    let part = it.size as f64 / all * 100.0;
                    let how = match it.kind {
                        Kind::Folder => "Click: open the folder",
                        _ => "Click: show in folder",
                    };
                    format!(
                        "{}\n{} ({part:.1}%), {}\n{how}",
                        m.path(i).display(),
                        bytes(it.size as f64),
                        many(it.files)
                    )
                }
                What::Rest(n, s) => {
                    format!("{n} smaller items, {}\nThey are in the list.", bytes(s as f64))
                }
                What::Unseen(s) => unseen_text(s),
            };
            if resp.clicked()
                && let What::Item(i) = what
            {
                match m.get(i).kind {
                    Kind::Folder => go = Some(i),
                    _ => show = Some(m.path(i)),
                }
            }
            resp.on_hover_text_at_pointer(text);
        }
        if d.at == 0 && m.unseen() > 0 {
            ui.label(RichText::new(unseen_text(m.unseen())).weak());
        }
        ui.add_space(4.0);
        let (list_go, _) = nav_bar(ui, "list-nav", m, d.at, &trail, false);
        go = go.or(list_go);
        ui.add_space(2.0);

        let all = m.get(d.at).size.max(1) as f32;
        let has_parent = parent.is_some();
        TableBuilder::new(ui)
            .id_salt(("contents", d.at))
            .striped(true)
            .auto_shrink([false, false])
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::remainder().at_least(200.0).clip(true))
            .column(Column::exact(100.0))
            .column(Column::exact(180.0))
            .column(Column::exact(90.0))
            .column(Column::exact(80.0))
            .header(26.0, |mut h| {
                for t in ["Name", "Size", "Share of folder", "Files", ""] {
                    h.col(|ui| {
                        ui.strong(t);
                    });
                }
            })
            .body(|b| {
                b.rows(24.0, d.list.len() + usize::from(has_parent), |mut r| {
                    let Some(idx) = table_row_target(r.index(), has_parent) else {
                        let up = parent.unwrap();
                        r.col(|ui| {
                            let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                            ui.painter().rect_filled(dot, 2.0, FOLDER);
                            ui.strong("..");
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("(up to {})", m.get(up).name)).weak(),
                                )
                                .truncate(),
                            );
                        });
                        for _ in 0..4 {
                            r.col(|_| {});
                        }
                        if r.response().clicked() {
                            go = Some(up);
                        }
                        return;
                    };
                    let i = d.list[idx];
                    let it = m.get(i);
                    let part = it.size as f32 / all;
                    r.col(|ui| {
                        let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                        ui.painter().rect_filled(dot, 2.0, color(m, What::Item(i)));
                        ui.add(egui::Label::new(&*it.name).truncate());
                    });
                    r.col(|ui| {
                        ui.label(bytes(it.size as f64));
                    });
                    r.col(|ui| {
                        let (bar, _) = ui.allocate_exact_size(vec2(110.0, 10.0), Sense::hover());
                        ui.painter().rect_filled(bar, 3.0, ui.visuals().faint_bg_color);
                        let full = Rect::from_min_size(bar.min, vec2(110.0 * part, 10.0));
                        ui.painter().rect_filled(full, 3.0, color(m, What::Item(i)));
                        ui.label(format!("{:.1}%", part * 100.0));
                    });
                    r.col(|ui| {
                        ui.label(RichText::new(it.files.to_string()).weak());
                    });
                    r.col(|ui| {
                        if ui.small_button("Show").clicked() {
                            show = Some(m.path(i));
                        }
                    });
                    if r.response().clicked() && it.kind == Kind::Folder {
                        go = Some(i);
                    }
                });
            });
        if let Some(i) = go {
            d.list = m.inside(i);
            d.at = i;
        }
        if let Some(p) = show {
            sys::reveal(&p.display().to_string());
        }
    }

    /// For captures: scans the programs folder or the user's, then goes into the largest one.
    pub(super) fn demo_map(&mut self, ctx: &egui::Context) {
        self.space.ctab = space::Tab::Map;
        if let Some(p) = std::env::var_os("PLAINSIGHT_MAP").map(PathBuf::from) {
            self.scan_disk(ctx, p);
        }
    }

    pub(super) fn demo_enter(&mut self) {
        let d = &mut self.disk;
        if let Some(Ok(m)) = &d.scan.value
            && let Some(&i) = d.list.iter().find(|&&i| m.get(i).kind == Kind::Folder)
        {
            (d.at, d.list) = (i, m.inside(i));
        }
    }
}

fn unseen_text(n: u64) -> String {
    format!(
        "{} are used but not visible in folders: {}.",
        bytes(n as f64),
        if cfg!(windows) {
            "restore points, other users' folders and the disk's own records"
        } else {
            "the folders you have no access to and the disk's own records"
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_row_offsets_table_indices() {
        assert_eq!(table_row_target(0, false), Some(0));
        assert_eq!(table_row_target(2, false), Some(2));
        assert_eq!(table_row_target(0, true), None);
        assert_eq!(table_row_target(1, true), Some(0));
        assert_eq!(table_row_target(3, true), Some(2));
    }
}
