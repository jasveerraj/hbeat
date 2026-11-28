//! Generates the app icon (1024x1024 PNG): dark rounded square + glowing ECG pulse.
use tiny_skia::*;

fn main() {
    let out = std::env::args().nth(1).expect("usage: icon <out.png>");
    let s = 1024.0f32;
    let mut pm = Pixmap::new(1024, 1024).unwrap();
    let mut p = Paint::default();
    p.anti_alias = true;

    // macOS-style rounded square (inset 100px margin per Apple's template).
    let (m, r) = (100.0, 185.0);
    let k = 0.5523 * r;
    let (x, y, w) = (m, m, s - 2.0 * m);
    let mut b = PathBuilder::new();
    b.move_to(x + r, y);
    b.line_to(x + w - r, y);
    b.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    b.line_to(x + w, y + w - r);
    b.cubic_to(x + w, y + w - r + k, x + w - r + k, y + w, x + w - r, y + w);
    b.line_to(x + r, y + w);
    b.cubic_to(x + r - k, y + w, x, y + w - r + k, x, y + w - r);
    b.line_to(x, y + r);
    b.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    b.close();
    let card = b.finish().unwrap();
    p.shader = LinearGradient::new(
        Point::from_xy(0.0, y),
        Point::from_xy(0.0, y + w),
        vec![GradientStop::new(0.0, Color::from_rgba8(34, 38, 52, 255)), GradientStop::new(1.0, Color::from_rgba8(12, 13, 19, 255))],
        SpreadMode::Pad,
        Transform::identity(),
    )
    .unwrap();
    pm.fill_path(&card, &p, FillRule::Winding, Transform::identity(), None);

    // ECG pulse: soft glow pass then crisp pass.
    let pts = [(0.0, 0.0), (0.18, 0.0), (0.27, -0.10), (0.38, 0.22), (0.50, -0.30), (0.62, 0.10), (0.68, 0.0), (1.0, 0.0)];
    let (ox, oy, sw) = (m + w * 0.12, m + w * 0.5, w * 0.76);
    let mut pb = PathBuilder::new();
    for (i, (px, py)) in pts.iter().enumerate() {
        let (xx, yy) = (ox + px * sw, oy + py * sw);
        if i == 0 { pb.move_to(xx, yy) } else { pb.line_to(xx, yy) }
    }
    let path = pb.finish().unwrap();
    for (width, alpha) in [(80.0, 40u8), (44.0, 90), (26.0, 255)] {
        let mut q = Paint::default();
        q.anti_alias = true;
        q.set_color(Color::from_rgba8(52, 224, 161, alpha));
        let st = Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
        pm.stroke_path(&path, &q, &st, Transform::identity(), None);
    }
    pm.save_png(&out).unwrap();
}
