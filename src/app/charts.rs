//! Charts used by several pages. Values show on mouse over.
use super::*;

/// Values as percentages of the chart height.
pub type Line = (Vec<f32>, Color32);

/// Order of the colors when the pieces have no other meaning; the rest is summed into gray.
pub const PARTS: [Color32; 4] = [BLUE, ORANGE, GREEN, PURPLE];
pub const REST: Color32 = Color32::from_rgb(128, 128, 128);

/// Lines of the latest readings, the newest on the right.
pub fn draw(p: &egui::Painter, g: Rect, lines: &[Line]) {
    for (data, color) in lines {
        let x = |i: usize| g.right() - (data.len() - 1 - i) as f32 / (RING - 1) as f32 * g.width();
        let y = |v: f32| g.bottom() - (v / 100.0).clamp(0.0, 1.0) * g.height();
        let pts: Vec<Pos2> = data.iter().enumerate().map(|(i, v)| pos2(x(i), y(*v))).collect();
        if pts.len() > 1 {
            shade(p, &pts, g.bottom(), *color, if lines.len() > 1 { 0.12 } else { 0.28 });
            p.line(pts, Stroke::new(1.6, *color));
        }
    }
}

/// The shade under a line, fading towards the base.
pub fn shade(p: &egui::Painter, pts: &[Pos2], base: f32, color: Color32, alpha: f32) {
    let mut m = egui::Mesh::default();
    for (i, q) in pts.iter().enumerate() {
        m.colored_vertex(*q, color.gamma_multiply(alpha));
        m.colored_vertex(pos2(q.x, base), Color32::TRANSPARENT);
        if i > 0 {
            let k = i as u32 * 2;
            m.add_triangle(k - 2, k - 1, k);
            m.add_triangle(k - 1, k, k + 1);
        }
    }
    p.add(m);
}

/// Chart of the last minutes; `step` = seconds between readings, `show` writes the line's value.
pub fn chart(
    ui: &mut Ui,
    h: f32,
    top: &str,
    lines: &[Line],
    step: f32,
    show: impl Fn(usize, f32) -> String,
) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let p = ui.painter_at(r);
    let weak = ui.visuals().weak_text_color();
    p.rect_filled(r, 6.0, ui.visuals().faint_bg_color);
    for q in [0.25, 0.5, 0.75] {
        p.hline(r.x_range(), r.top() + r.height() * q, Stroke::new(1.0, weak.gamma_multiply(0.2)));
    }
    let g = r.shrink2(vec2(0.0, 4.0));
    draw(&p, g, lines);
    let at = r.left_top() + vec2(6.0, 4.0);
    p.text(at, Align2::LEFT_TOP, top, FontId::proportional(12.0), weak);
    let n = lines.first().map_or(0, |l| l.0.len());
    let Some(m) = resp.hover_pos().filter(|_| n > 1 && g.width() > 0.0) else { return };
    let back = ((g.right() - m.x) / g.width() * (RING - 1) as f32).round().max(0.0) as usize;
    if back >= n {
        return;
    }
    let x = g.right() - back as f32 / (RING - 1) as f32 * g.width();
    p.vline(x, r.y_range(), Stroke::new(1.0, weak));
    let mut text =
        if back == 0 { "now".to_owned() } else { format!("{:.0} seconds ago", back as f32 * step) };
    for (i, (data, color)) in lines.iter().enumerate() {
        let Some(&v) = data.len().checked_sub(1 + back).and_then(|idx| data.get(idx)) else {
            continue;
        };
        let y = g.bottom() - (v / 100.0).clamp(0.0, 1.0) * g.height();
        p.circle(pos2(x, y), 4.0, *color, Stroke::new(2.0, ui.visuals().panel_fill));
        text.push('\n');
        text += &show(i, v);
    }
    resp.on_hover_text_at_pointer(text);
}

/// Small line under a name and a value, for the menu.
pub fn spark(ui: &mut Ui, name: &str, value: &str, line: Line) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 62.0), Sense::click());
    let p = ui.painter_at(r);
    let v = ui.visuals();
    let font = FontId::proportional(12.0);
    let label_color = if resp.hovered() { v.strong_text_color() } else { v.weak_text_color() };
    p.text(r.left_top(), Align2::LEFT_TOP, name, font.clone(), label_color);
    p.text(r.right_top(), Align2::RIGHT_TOP, value, font, v.text_color());
    let g = Rect::from_min_max(pos2(r.left(), r.top() + 18.0), r.max - vec2(0.0, 4.0));
    let bg = if resp.hovered() { v.widgets.hovered.weak_bg_fill } else { v.faint_bg_color };
    p.rect_filled(g, 4.0, bg);
    if resp.hovered() {
        p.rect_stroke(g, 4.0, v.widgets.hovered.bg_stroke, egui::StrokeKind::Inside);
    }
    // The last two minutes, and a scale that fits them: at 3% a line at the bottom says nothing.
    let (data, color) = line;
    let data = &data[data.len().saturating_sub(SPARK)..];
    let top =
        [25.0, 50.0, 100.0].into_iter().find(|t| data.iter().all(|v| v <= t)).unwrap_or(100.0);
    let g = g.shrink2(vec2(2.0, 3.0));
    let x = |i: usize| g.right() - (data.len() - 1 - i) as f32 / (SPARK - 1) as f32 * g.width();
    let y = |v: f32| g.bottom() - (v / top).clamp(0.0, 1.0) * g.height();
    let pts: Vec<Pos2> = data.iter().enumerate().map(|(i, v)| pos2(x(i), y(*v))).collect();
    if pts.len() > 1 {
        shade(&p, &pts, g.bottom(), color, 0.28);
        p.line(pts, Stroke::new(1.6, color));
    }
    if top < 100.0 {
        let weak = v.weak_text_color();
        let at = g.left_top() + vec2(2.0, 0.0);
        p.text(at, Align2::LEFT_TOP, format!("{top:.0}%"), FontId::proportional(10.0), weak);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Readings in the small charts of the menu: two minutes at one per second.
const SPARK: usize = 120;

/// Gauge: a percentage, with the value in the middle and the name below.
pub fn gauge(ui: &mut Ui, part: f32, color: Color32, value: &str, name: &str) -> egui::Response {
    gauge_inner(ui, part, color, value, name, false)
}

/// Clickable gauge card with hover highlight and pointer cursor.
pub fn gauge_button(
    ui: &mut Ui,
    part: f32,
    color: Color32,
    value: &str,
    name: &str,
) -> egui::Response {
    gauge_inner(ui, part, color, value, name, true)
}

fn gauge_inner(
    ui: &mut Ui,
    part: f32,
    color: Color32,
    value: &str,
    name: &str,
    clickable: bool,
) -> egui::Response {
    let sense = if clickable { Sense::click() } else { Sense::hover() };
    let (r, resp) = ui.allocate_exact_size(vec2(124.0, 118.0), sense);
    let p = ui.painter_at(r);
    let v = ui.visuals();
    let bg =
        if clickable && resp.hovered() { v.widgets.hovered.weak_bg_fill } else { v.faint_bg_color };
    p.rect_filled(r, 8.0, bg);
    if clickable && resp.hovered() {
        p.rect_stroke(r, 8.0, v.widgets.hovered.bg_stroke, egui::StrokeKind::Inside);
    }
    let c = pos2(r.center().x, r.top() + 52.0);
    let arc = |to: f32| -> Vec<Pos2> {
        let n = (48.0 * to).ceil().max(1.0) as usize;
        (0..=n)
            .map(|i| {
                let a = (135.0 + 270.0 * to * i as f32 / n as f32).to_radians();
                c + vec2(a.cos(), a.sin()) * 38.0
            })
            .collect()
    };
    p.line(arc(1.0), Stroke::new(7.0, v.weak_text_color().gamma_multiply(0.25)));
    let part = part.clamp(0.0, 1.0);
    if part > 0.005 {
        p.line(arc(part), Stroke::new(7.0, color));
    }
    let font = FontId::proportional;
    p.text(c, Align2::CENTER_CENTER, value, font(17.0), v.strong_text_color());
    let at = pos2(r.center().x, r.bottom() - 6.0);
    p.text(at, Align2::CENTER_BOTTOM, name, font(12.0), v.weak_text_color());
    if clickable { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

/// Split bar, with a legend.
pub fn bar(ui: &mut Ui, parts: &[(&str, f64, Color32)], show: impl Fn(f64) -> String) {
    let all = parts.iter().map(|p| p.1).sum::<f64>();
    if all <= 0.0 {
        return;
    }
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    let mut x = r.left();
    for (i, (name, v, c)) in parts.iter().enumerate() {
        let w = (r.width() as f64 * v / all) as f32;
        let area = Rect::from_min_size(pos2(x, r.top()), vec2((w - 2.0).max(1.0), r.height()));
        x += w;
        if *v <= 0.0 {
            continue;
        }
        ui.painter().rect_filled(area, 3.0, *c);
        let id = ui.scope_id().with(("bar", r.top() as i32, i));
        ui.interact(area, id, Sense::hover()).on_hover_text(format!(
            "{name}: {} ({:.0}%)",
            show(*v),
            v / all * 100.0
        ));
    }
    ui.horizontal_wrapped(|ui| {
        for (name, v, c) in parts.iter().filter(|p| p.1 > 0.0) {
            dot(ui, *c, &format!("{name}: {}", show(*v)));
        }
    });
}

/// The first four pieces of a sorted list, then the rest together.
pub fn shares<'a>(list: &[(&'a str, f64)], rest: &'a str) -> Vec<(&'a str, f64, Color32)> {
    let mut v: Vec<_> = list.iter().zip(PARTS).map(|(l, c)| (l.0, l.1, c)).collect();
    v.push((rest, list.iter().skip(PARTS.len()).map(|l| l.1).sum(), REST));
    v
}

/// Colored dot with the name next to it: the text keeps the text color.
pub fn dot(ui: &mut Ui, c: Color32, text: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().rect_filled(r, 2.0, c);
    ui.label(text);
    ui.add_space(8.0);
}

pub fn legend(ui: &mut Ui, items: &[(&str, Color32)]) {
    ui.horizontal(|ui| items.iter().for_each(|(t, c)| dot(ui, *c, t)));
}

/// Equal columns: (label, value, mouse-over text).
pub fn columns(ui: &mut Ui, h: f32, color: Color32, data: &[(String, f32, String)]) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let p = ui.painter_at(r);
    let weak = ui.visuals().weak_text_color();
    let base = r.bottom() - 18.0;
    p.hline(r.x_range(), base, Stroke::new(1.0, weak.gamma_multiply(0.4)));
    let max = data.iter().map(|d| d.1).fold(1.0, f32::max);
    let w = r.width() / data.len().max(1) as f32;
    let every = (64.0 / w).ceil().max(1.0) as usize;
    for (i, (label, v, hover)) in data.iter().enumerate() {
        let x = r.left() + w * i as f32;
        let full = Rect::from_min_max(pos2(x, r.top()), pos2(x + w, base));
        let resp = ui.interact(full, ui.scope_id().with(("column", i)), Sense::hover());
        let mut col = full.shrink2(vec2((w * 0.15).max(1.0), 0.0));
        if *v > 0.0 {
            col.set_top(base - (v / max * (base - r.top() - 4.0)).max(3.0));
            let c = if resp.hovered() { color } else { color.gamma_multiply(0.8) };
            let round = egui::CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 };
            p.rect_filled(col, round, c);
        }
        if (data.len() - 1 - i).is_multiple_of(every) {
            let at = pos2(full.center().x.clamp(r.left() + 18.0, r.right() - 18.0), r.bottom());
            p.text(at, Align2::CENTER_BOTTOM, label, FontId::proportional(11.0), weak);
        }
        resp.on_hover_text(hover);
    }
}

/// Rectangles with area proportional to size, as close to squares as possible.
/// `sizes` is sorted in descending order.
pub fn tiles(sizes: &[f64], area: Rect) -> Vec<Rect> {
    let total: f64 = sizes.iter().sum();
    let mut out = Vec::with_capacity(sizes.len());
    if total <= 0.0 || area.width() <= 0.0 || area.height() <= 0.0 {
        return vec![Rect::from_min_size(area.min, vec2(0.0, 0.0)); sizes.len()];
    }
    let k = area.width() as f64 * area.height() as f64 / total;
    let (mut left, mut i) = (area, 0);
    while i < sizes.len() {
        let side = left.width().min(left.height()).max(0.001) as f64;
        // The worst side ratio if the row has `row`.
        let worst = |row: &[f64]| {
            let s: f64 = row.iter().sum::<f64>() * k;
            let ratio = |v: &f64| {
                let (a, b) = (side * side * v * k / (s * s), s * s / (side * side * v * k));
                a.max(b)
            };
            row.iter().map(ratio).fold(0.0, f64::max)
        };
        let mut n = 1;
        while i + n < sizes.len() && worst(&sizes[i..=i + n]) <= worst(&sizes[i..i + n]) {
            n += 1;
        }
        let row = &sizes[i..i + n];
        let thick = (row.iter().sum::<f64>() * k / side) as f32;
        let mut at = 0.0;
        for v in row {
            let long = (v * k / thick.max(0.001) as f64) as f32;
            out.push(if left.width() >= left.height() {
                Rect::from_min_size(left.min + vec2(0.0, at), vec2(thick, long))
            } else {
                Rect::from_min_size(left.min + vec2(at, 0.0), vec2(long, thick))
            });
            at += long;
        }
        if left.width() >= left.height() {
            left.min.x += thick;
        } else {
            left.min.y += thick;
        }
        i += n;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectangles_fill_everything() {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(600.0, 170.0));
        let sizes = [50.0, 20.0, 10.0, 10.0, 5.0, 3.0, 1.0, 1.0];
        let v = tiles(&sizes, area);
        assert_eq!(v.len(), sizes.len());
        for (r, s) in v.iter().zip(sizes) {
            assert!((r.area() - s as f32 * 1020.0).abs() < 20.0, "{r:?}");
            assert!(area.expand(0.5).contains_rect(*r), "{r:?}");
        }
        for (i, a) in v.iter().enumerate() {
            for b in &v[i + 1..] {
                let both = a.intersect(*b);
                assert!(both.width() < 0.1 || both.height() < 0.1, "{a:?} over {b:?}");
            }
        }
        assert_eq!(tiles(&[], area).len(), 0);
        assert_eq!(tiles(&[0.0], area).len(), 1);
    }

    #[test]
    fn rest_is_summed() {
        let v = shares(
            &[("a", 5.0), ("b", 4.0), ("c", 3.0), ("d", 2.0), ("e", 1.0), ("f", 1.0)],
            "rest",
        );
        assert_eq!(v.len(), 5);
        assert_eq!((v[4].0, v[4].1), ("rest", 2.0));
    }
}
