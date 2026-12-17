// The program icon, drawn in code: an eye whose pupil is a pulse line.
// Shared with build.rs, which puts it into the Windows `.exe`; so it uses nothing else.

/// RGBA pixels, `n` x `n`.
pub fn logo(n: usize) -> Vec<u8> {
    let s = n as f32;
    // The eye: where two circles overlap, so it is pointed at the corners.
    let (d, r_eye) = (0.2133, 0.4533);
    // The pulse line, in fractions of the width.
    let pts = [(0.24, 0.5), (0.38, 0.5), (0.45, 0.35), (0.55, 0.65), (0.62, 0.5), (0.76, 0.5)];
    // Thinner lines at small sizes, so the eye stays an eye at 16 pixels.
    let (w, pw) = ((0.75 / s).max(0.04), (0.8 / s).max(0.045));
    let mut out = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        for x in 0..n {
            let (px, py) = ((x as f32 + 0.5) / s, (y as f32 + 0.5) / s);
            // A square with rounded corners.
            let r = 0.22;
            let (dx, dy) = ((px - 0.5).abs() - 0.5 + r, (py - 0.5).abs() - 0.5 + r);
            let edge = dx.max(0.0).hypot(dy.max(0.0)) - r;
            let alpha = (0.5 - edge * s).clamp(0.0, 1.0);
            let lens = ((px - 0.5).hypot(py - 0.5 - d) - r_eye)
                .max((px - 0.5).hypot(py - 0.5 + d) - r_eye);
            let outline = ((w - lens.abs()) * s + 0.5).clamp(0.0, 1.0);
            let near = pts
                .windows(2)
                .map(|p| {
                    let ((ax, ay), (bx, by)) = (p[0], p[1]);
                    let (ux, uy) = (bx - ax, by - ay);
                    let t = ((px - ax) * ux + (py - ay) * uy) / (ux * ux + uy * uy);
                    let t = t.clamp(0.0, 1.0);
                    (px - ax - ux * t).hypot(py - ay - uy * t)
                })
                .fold(1.0, f32::min);
            let k = outline.max(((pw - near) * s + 0.5).clamp(0.0, 1.0));
            let mix = |a: f32, b: f32| (a + (b - a) * k) as u8;
            out.extend([
                mix(24.0, 72.0),
                mix(32.0, 214.0),
                mix(44.0, 150.0),
                (alpha * 255.0) as u8,
            ]);
        }
    }
    out
}
