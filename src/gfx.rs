//! Tiny software renderer: tiny-skia for shapes, fontdue for text (glyphs cached).

use std::collections::{HashMap, VecDeque};

use fontdue::{Font, FontSettings, Metrics};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point, SpreadMode, Stroke,
    Transform,
};

use crate::stats::{Sampler, HISTORY};

type Rgb = (u8, u8, u8);

const GREEN: Rgb = (52, 224, 161);
const AMBER: Rgb = (255, 196, 61);
const RED: Rgb = (255, 92, 108);
const TEXT: Rgb = (244, 246, 250);
const MUTED: Rgb = (138, 146, 163);

/// Low / medium / high colour with short blended transitions between bands.
fn level_color(pct: f32) -> Rgb {
    let lerp = |a: Rgb, b: Rgb, t: f32| {
        let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
        (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
    };
    match pct {
        p if p < 40.0 => GREEN,
        p if p < 55.0 => lerp(GREEN, AMBER, (p - 40.0) / 15.0),
        p if p < 75.0 => AMBER,
        p if p < 88.0 => lerp(AMBER, RED, (p - 75.0) / 13.0),
        _ => RED,
    }
}

fn level_label(pct: f32) -> &'static str {
    match pct {
        p if p < 50.0 => "Normal",
        p if p < 80.0 => "Busy",
        _ => "Critical",
    }
}

fn col(c: Rgb, a: f32) -> Color {
    Color::from_rgba8(c.0, c.1, c.2, (a.clamp(0.0, 1.0) * 255.0) as u8)
}

fn paint_solid(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

fn paint_vgrad(y0: f32, y1: f32, a: Color, b: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.anti_alias = true;
    p.shader = LinearGradient::new(
        Point::from_xy(0.0, y0),
        Point::from_xy(0.0, y1),
        vec![GradientStop::new(0.0, a), GradientStop::new(1.0, b)],
        SpreadMode::Pad,
        Transform::identity(),
    )
    .unwrap_or(tiny_skia::Shader::SolidColor(a));
    p
}

fn paint_hgrad(x0: f32, x1: f32, a: Color, b: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.anti_alias = true;
    p.shader = LinearGradient::new(
        Point::from_xy(x0, 0.0),
        Point::from_xy(x1.max(x0 + 0.01), 0.0),
        vec![GradientStop::new(0.0, a), GradientStop::new(1.0, b)],
        SpreadMode::Pad,
        Transform::identity(),
    )
    .unwrap_or(tiny_skia::Shader::SolidColor(b));
    p
}

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = 0.552_284_75 * r;
    let mut b = PathBuilder::new();
    b.move_to(x + r, y);
    b.line_to(x + w - r, y);
    b.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    b.line_to(x + w, y + h - r);
    b.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    b.line_to(x + r, y + h);
    b.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    b.line_to(x, y + r);
    b.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    b.close();
    b.finish()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Face {
    Regular,
    Bold,
}

/// Logical x-range of the "Open at login" tick box, between "RAM MAP" and the total on that row.
pub const LOGIN_X: (f64, f64) = (94.0, 182.0);

pub struct Renderer {
    /// Whether hbeat opens at login; None hides the tick box (not running as an installed app).
    pub login: Option<bool>,
    regular: Option<Font>,
    bold: Option<Font>,
    cache: HashMap<(Face, char, u32), (Metrics, Vec<u8>)>,
    pix: Option<Pixmap>,
}

impl Renderer {
    pub fn new() -> Self {
        let (regular, bold) = load_fonts();
        Self { login: None, regular, bold, cache: HashMap::new(), pix: None }
    }

    fn font(&self, f: Face) -> Option<&Font> {
        match f {
            Face::Bold => self.bold.as_ref().or(self.regular.as_ref()),
            Face::Regular => self.regular.as_ref(),
        }
    }

    /// Width of `s` in logical px at `size`, with extra letter `spacing`.
    fn text_width(&mut self, face: Face, s: &str, size: f32, spacing: f32) -> f32 {
        let Some(font) = self.font(face) else { return 0.0 };
        s.chars().map(|c| font.metrics(c, size).advance_width + spacing).sum()
    }

    /// Draw text at logical (x, baseline). Pixel scale applied via `scale`.
    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, face: Face, s: &str, x: f32, base: f32, size: f32, spacing: f32, color: Rgb, alpha: f32, scale: f32) {
        let px = size * scale;
        let key_size = (px * 4.0) as u32;
        let mut pen = x * scale;
        let base = base * scale;
        for ch in s.chars() {
            let font = match face {
                Face::Bold => self.bold.as_ref().or(self.regular.as_ref()),
                Face::Regular => self.regular.as_ref(),
            };
            let Some(font) = font else { return };
            let entry = self.cache.entry((face, ch, key_size)).or_insert_with(|| font.rasterize(ch, px));
            let (m, bitmap) = (&entry.0, &entry.1);
            let Some(pix) = self.pix.as_mut() else { return };
            let (pw, ph) = (pix.width() as i32, pix.height() as i32);
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = (base - m.height as f32 - m.ymin as f32).round() as i32;
            let data = pix.data_mut();
            for row in 0..m.height as i32 {
                let y = gy + row;
                if y < 0 || y >= ph {
                    continue;
                }
                for colx in 0..m.width as i32 {
                    let xx = gx + colx;
                    if xx < 0 || xx >= pw {
                        continue;
                    }
                    let cov = bitmap[(row as usize) * m.width + colx as usize] as f32 / 255.0 * alpha;
                    if cov <= 0.0 {
                        continue;
                    }
                    let i = ((y * pw + xx) * 4) as usize;
                    let inv = 1.0 - cov;
                    // premultiplied source-over
                    data[i] = (color.0 as f32 * cov + data[i] as f32 * inv) as u8;
                    data[i + 1] = (color.1 as f32 * cov + data[i + 1] as f32 * inv) as u8;
                    data[i + 2] = (color.2 as f32 * cov + data[i + 2] as f32 * inv) as u8;
                    data[i + 3] = (255.0 * cov + data[i + 3] as f32 * inv) as u8;
                }
            }
            pen += m.advance_width + spacing * scale;
        }
    }

    fn text_right(&mut self, face: Face, s: &str, right: f32, base: f32, size: f32, spacing: f32, c: Rgb, a: f32, sc: f32) {
        let w = self.text_width(face, s, size, spacing);
        self.text(face, s, right - w, base, size, spacing, c, a, sc);
    }

    pub fn render(&mut self, st: &Sampler, w: u32, h: u32, scale: f32, compact: bool, expanded: bool, icon: bool, ram_open: bool, animating: bool, out: &mut [u32]) {
        if self.pix.as_ref().map_or(true, |p| p.width() != w || p.height() != h) {
            self.pix = Pixmap::new(w, h);
        }
        let Some(pix) = self.pix.as_mut() else { return };
        pix.fill(Color::TRANSPARENT);

        let lw = w as f32 / scale;
        let lh = h as f32 / scale;
        let ts = Transform::from_scale(scale, scale);

        // Card background + hairline border.
        let radius = if compact || icon { lh / 2.0 } else { 22.0 };
        if let Some(bg) = rrect(0.5, 0.5, lw - 1.0, lh - 1.0, radius) {
            let fill = paint_vgrad(0.0, lh, Color::from_rgba8(26, 29, 40, 238), Color::from_rgba8(12, 13, 19, 240));
            pix.fill_path(&bg, &fill, FillRule::Winding, ts, None);
            let line = paint_vgrad(0.0, lh, Color::from_rgba8(255, 255, 255, 40), Color::from_rgba8(255, 255, 255, 12));
            pix.stroke_path(&bg, &line, &Stroke { width: 1.0, ..Stroke::default() }, ts, None);
        }

        let worst = st.cpu.max(st.mem_pct);
        if icon {
            self.draw_icon(worst, lw, lh, scale);
        } else if compact {
            self.draw_compact(st, lw, lh, scale);
        } else {
            self.draw_full(st, worst, lw, scale, expanded, ram_open, animating);
        }

        // tiny-skia: premultiplied RGBA bytes -> 0xAARRGGBB premultiplied (CoreGraphics expects this).
        let Some(pix) = self.pix.as_ref() else { return };
        for (dst, px) in out.iter_mut().zip(pix.data().chunks_exact(4)) {
            *dst = (px[3] as u32) << 24 | (px[0] as u32) << 16 | (px[1] as u32) << 8 | px[2] as u32;
        }
    }

    /// Minimal mode: a round badge with an ECG pulse, tinted by overall load.
    fn draw_icon(&mut self, worst: f32, lw: f32, lh: f32, sc: f32) {
        let c = level_color(worst);
        let ts = Transform::from_scale(sc, sc);
        let Some(pix) = self.pix.as_mut() else { return };
        if let Some(ring) = rrect(2.0, 2.0, lw - 4.0, lh - 4.0, (lw - 4.0) / 2.0) {
            let st = Stroke { width: 1.5, ..Stroke::default() };
            pix.stroke_path(&ring, &paint_solid(col(c, 0.55)), &st, ts, None);
        }
        let (ox, oy) = (lw / 2.0 - 15.0, lh / 2.0);
        let pts = [(0.0, 0.0), (7.0, 0.0), (10.0, -4.0), (14.0, 9.0), (18.0, -11.0), (22.0, 3.0), (24.0, 0.0), (30.0, 0.0)];
        let mut pb = PathBuilder::new();
        for (i, (x, y)) in pts.iter().enumerate() {
            if i == 0 { pb.move_to(ox + x, oy + y) } else { pb.line_to(ox + x, oy + y) }
        }
        if let Some(path) = pb.finish() {
            let st = Stroke { width: 2.3, line_cap: tiny_skia::LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Stroke::default() };
            pix.stroke_path(&path, &paint_solid(col(c, 1.0)), &st, ts, None);
        }
    }

    fn draw_compact(&mut self, st: &Sampler, _lw: f32, lh: f32, sc: f32) {
        let mid = lh / 2.0;
        let items = [("CPU", st.cpu, 18.0), ("RAM", st.mem_pct, 106.0)];
        for (label, v, x) in items {
            let c = level_color(v);
            if let Some(pix) = self.pix.as_mut() {
                let mut pb = PathBuilder::new();
                pb.push_circle(x + 4.0, mid, 4.0);
                if let Some(dot) = pb.finish() {
                    pix.fill_path(&dot, &paint_solid(col(c, 1.0)), FillRule::Winding, Transform::from_scale(sc, sc), None);
                }
            }
            self.text(Face::Regular, label, x + 15.0, mid + 3.5, 10.0, 1.0, MUTED, 1.0, sc);
            let lw = self.text_width(Face::Regular, label, 10.0, 1.0);
            self.text(Face::Bold, &format!("{:.0}%", v), x + 15.0 + lw + 5.0, mid + 5.5, 15.0, 0.0, TEXT, 1.0, sc);
        }
    }

    fn draw_full(&mut self, st: &Sampler, worst: f32, lw: f32, sc: f32, expanded: bool, ram_open: bool, animating: bool) {
        let left = 24.0;
        let right = lw - 24.0;
        let ts = Transform::from_scale(sc, sc);

        // Header: live dot, title, overall state.
        let wc = level_color(worst);
        if let Some(pix) = self.pix.as_mut() {
            let mut pb = PathBuilder::new();
            pb.push_circle(left + 3.0, 27.0, 7.0);
            if let Some(halo) = pb.finish() {
                pix.fill_path(&halo, &paint_solid(col(wc, 0.16)), FillRule::Winding, ts, None);
            }
            let mut pb = PathBuilder::new();
            pb.push_circle(left + 3.0, 27.0, 3.0);
            if let Some(dot) = pb.finish() {
                pix.fill_path(&dot, &paint_solid(col(wc, 1.0)), FillRule::Winding, ts, None);
            }
        }
        self.text(Face::Regular, "SYSTEM", left + 18.0, 31.0, 10.0, 1.6, MUTED, 1.0, sc);
        if st.muted {
            let w = self.text_width(Face::Regular, "SYSTEM", 10.0, 1.6);
            self.text(Face::Regular, "· MUTED", left + 18.0 + w + 6.0, 31.0, 9.0, 1.2, MUTED, 0.6, sc);
        }
        self.text_right(Face::Bold, level_label(worst), right - 24.0, 31.0, 11.0, 0.0, wc, 1.0, sc);
        if let Some(pix) = self.pix.as_mut() {
            let (bx, by) = (right - 14.0, 27.0);
            let pts = [(0.0, 0.0), (3.0, 0.0), (5.0, -3.5), (8.0, 4.0), (10.0, -1.0), (11.0, 0.0), (14.0, 0.0)];
            let mut pb = PathBuilder::new();
            for (i, (x, y)) in pts.iter().enumerate() {
                if i == 0 { pb.move_to(bx + x, by + y) } else { pb.line_to(bx + x, by + y) }
            }
            if let Some(path) = pb.finish() {
                let st = Stroke { width: 1.5, line_cap: tiny_skia::LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Stroke::default() };
                pix.stroke_path(&path, &paint_solid(col(MUTED, 0.9)), &st, ts, None);
            }
        }

        let cpu_detail = format!("{} cores", core_count());
        let ram_detail = format!("{:.1} / {:.0} GB", st.mem_used_gb, st.mem_total_gb);
        self.block(44.0, "CPU", st.cpu, &cpu_detail, &st.cpu_hist, left, right, sc);
        self.block(112.0, "MEMORY", st.mem_pct, &ram_detail, &st.mem_hist, left, right, sc);

        // Footer: busiest process + swap.
        let top = if st.top_name.is_empty() { "—".to_string() } else { truncate(&st.top_name, 17) };
        self.text(Face::Regular, "TOP", left, 190.0, 9.5, 1.4, MUTED, 0.8, sc);
        let tw = self.text_width(Face::Regular, "TOP", 9.5, 1.4);
        self.text(Face::Regular, &top, left + tw + 8.0, 190.0, 11.0, 0.0, TEXT, 0.85, sc);
        let tail = if st.swap_used_gb >= 0.05 {
            format!("{:.0}%  ·  swap {:.1}G", st.top_cpu, st.swap_used_gb)
        } else {
            format!("{:.0}%", st.top_cpu)
        };
        self.text_right(Face::Regular, &tail, right, 190.0, 11.0, 0.0, MUTED, 1.0, sc);

        // "See more" toggle row.
        if let Some(pix) = self.pix.as_mut() {
            let mut pb = PathBuilder::new();
            pb.move_to(left, 205.0);
            pb.line_to(right, 205.0);
            if let Some(l) = pb.finish() {
                let st = Stroke { width: 1.0, ..Stroke::default() };
                pix.stroke_path(&l, &paint_solid(Color::from_rgba8(255, 255, 255, 18)), &st, ts, None);
            }
        }
        let label = if expanded { "SEE LESS" } else { "SEE MORE" };
        let tw = self.text_width(Face::Regular, label, 9.5, 1.6);
        let cx = lw / 2.0 - (tw + 16.0) / 2.0;
        self.text(Face::Regular, label, cx, 224.0, 9.5, 1.6, MUTED, 1.0, sc);
        if let Some(pix) = self.pix.as_mut() {
            let (ax, ay) = (cx + tw + 8.0, 220.0);
            let d = if expanded { -3.0 } else { 3.0 };
            let mut pb = PathBuilder::new();
            pb.move_to(ax - 4.0, ay - d / 2.0);
            pb.line_to(ax, ay + d / 2.0 + d * 0.3);
            pb.line_to(ax + 4.0, ay - d / 2.0);
            if let Some(ch) = pb.finish() {
                let st = Stroke { width: 1.6, line_cap: tiny_skia::LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Stroke::default() };
                pix.stroke_path(&ch, &paint_solid(col(MUTED, 1.0)), &st, ts, None);
            }
        }

        if expanded || animating {
            self.draw_more(st, left, right, sc, ram_open || animating);
        }
    }

    fn bar(&mut self, x: f32, y: f32, w: f32, h: f32, pct: f32, c: Rgb, sc: f32) {
        let ts = Transform::from_scale(sc, sc);
        let Some(pix) = self.pix.as_mut() else { return };
        if let Some(track) = rrect(x, y, w, h, h / 2.0) {
            pix.fill_path(&track, &paint_solid(Color::from_rgba8(255, 255, 255, 22)), FillRule::Winding, ts, None);
        }
        let fw = (w * pct.clamp(0.0, 100.0) / 100.0).max(h);
        if let Some(fill) = rrect(x, y, fw, h, h / 2.0) {
            pix.fill_path(&fill, &paint_solid(col(c, 1.0)), FillRule::Winding, ts, None);
        }
    }

    /// Extra metrics shown when expanded: per-core load, load average, swap, uptime, top processes.
    fn draw_more(&mut self, st: &Sampler, left: f32, right: f32, sc: f32, ram_open: bool) {
        let ts = Transform::from_scale(sc, sc);

        // Per-core vertical bars.
        self.text(Face::Regular, "CORES", left, 254.0, 10.0, 1.6, MUTED, 1.0, sc);
        self.text_right(Face::Regular, &format!("{} threads", st.per_core.len()), right, 254.0, 10.0, 0.0, MUTED, 0.9, sc);
        let n = st.per_core.len().max(1) as f32;
        let gap = 4.0;
        let bw = ((right - left) - gap * (n - 1.0)) / n;
        let (top, bot) = (264.0, 304.0);
        for (i, v) in st.per_core.iter().enumerate() {
            let x = left + i as f32 * (bw + gap);
            let c = level_color(*v);
            if let Some(pix) = self.pix.as_mut() {
                if let Some(track) = rrect(x, top, bw, bot - top, (bw / 2.0).min(3.0)) {
                    pix.fill_path(&track, &paint_solid(Color::from_rgba8(255, 255, 255, 20)), FillRule::Winding, ts, None);
                }
                let fh = ((bot - top) * v / 100.0).max(3.0);
                if let Some(fill) = rrect(x, bot - fh, bw, fh, (bw / 2.0).min(3.0)) {
                    pix.fill_path(&fill, &paint_solid(col(c, 1.0)), FillRule::Winding, ts, None);
                }
            }
        }

        // Load average.
        self.text(Face::Regular, "LOAD AVG", left, 334.0, 10.0, 1.6, MUTED, 1.0, sc);
        let la = format!("{:.2}   {:.2}   {:.2}", st.load[0], st.load[1], st.load[2]);
        self.text_right(Face::Bold, &la, right, 334.0, 12.0, 0.0, TEXT, 1.0, sc);
        self.text_right(Face::Regular, "1m      5m      15m", right, 348.0, 8.5, 0.0, MUTED, 0.7, sc);

        // Swap.
        let sp = if st.swap_total_gb > 0.0 { st.swap_used_gb / st.swap_total_gb * 100.0 } else { 0.0 };
        self.text(Face::Regular, "SWAP", left, 374.0, 10.0, 1.6, MUTED, 1.0, sc);
        self.text_right(Face::Regular, &format!("{:.1} / {:.1} GB", st.swap_used_gb, st.swap_total_gb), right, 374.0, 10.0, 0.0, MUTED, 0.9, sc);
        self.bar(left, 381.0, right - left, 4.0, sp, level_color(sp), sc);

        // Uptime.
        let (d, h, m) = (st.uptime / 86400, st.uptime % 86400 / 3600, st.uptime % 3600 / 60);
        let up = if d > 0 { format!("{d}d {h}h {m}m") } else { format!("{h}h {m}m") };
        self.text(Face::Regular, "UPTIME", left, 408.0, 10.0, 1.6, MUTED, 1.0, sc);
        self.text_right(Face::Bold, &up, right, 408.0, 12.0, 0.0, TEXT, 1.0, sc);

        // Top processes.
        self.text(Face::Regular, "TOP CPU", left, 432.0, 10.0, 1.6, MUTED, 1.0, sc);
        for (i, (name, c)) in st.top3.iter().enumerate() {
            let y = 452.0 + i as f32 * 18.0;
            self.text(Face::Regular, &truncate(name, 24), left, y, 11.0, 0.0, TEXT, 0.9, sc);
            self.text_right(Face::Bold, &format!("{:.0}%", c), right, y, 11.0, 0.0, level_color(*c * 2.0), 1.0, sc);
        }

        // RAM MAP: collapsible section (slides open) with the whole RAM split by category and app.
        let ts = Transform::from_scale(sc, sc);
        if let Some(pix) = self.pix.as_mut() {
            let mut pb = PathBuilder::new();
            pb.move_to(left, 500.0);
            pb.line_to(right, 500.0);
            if let Some(l) = pb.finish() {
                let stk = Stroke { width: 1.0, ..Stroke::default() };
                pix.stroke_path(&l, &paint_solid(Color::from_rgba8(255, 255, 255, 18)), &stk, ts, None);
            }
        }
        self.text(Face::Regular, "RAM MAP", left, 521.0, 10.0, 1.6, MUTED, 1.0, sc);
        self.text_right(Face::Regular, &format!("{:.0} GB total", st.mem_total_gb), right - 16.0, 521.0, 10.0, 0.0, MUTED, 0.9, sc);
        if let Some(pix) = self.pix.as_mut() {
            let (ax, ay) = (right - 6.0, 517.0);
            let d = if ram_open { -3.0 } else { 3.0 };
            let mut pb = PathBuilder::new();
            pb.move_to(ax - 4.0, ay - d / 2.0);
            pb.line_to(ax, ay + d / 2.0 + d * 0.3);
            pb.line_to(ax + 4.0, ay - d / 2.0);
            if let Some(ch) = pb.finish() {
                let stk = Stroke { width: 1.6, line_cap: tiny_skia::LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Stroke::default() };
                pix.stroke_path(&ch, &paint_solid(col(MUTED, 1.0)), &stk, ts, None);
            }
        }
        if let Some(on) = self.login {
            self.draw_login(on, sc);
        }
        if ram_open {
            self.draw_ram_map(st, left, right, sc);
        }
    }

    fn draw_login(&mut self, on: bool, sc: f32) {
        let ts = Transform::from_scale(sc, sc);
        let label = "Open at login";
        let w = 16.0 + self.text_width(Face::Regular, label, 10.0, 0.0);
        let x = (LOGIN_X.0 + LOGIN_X.1) as f32 / 2.0 - w / 2.0;
        let y = 512.0;
        if let (Some(pix), Some(square)) = (self.pix.as_mut(), rrect(x, y, 10.0, 10.0, 2.5)) {
            if on {
                pix.fill_path(&square, &paint_solid(col(GREEN, 1.0)), FillRule::Winding, ts, None);
                let mut pb = PathBuilder::new();
                pb.move_to(x + 2.4, y + 5.2);
                pb.line_to(x + 4.3, y + 7.1);
                pb.line_to(x + 7.8, y + 3.0);
                if let Some(tick) = pb.finish() {
                    let stk = Stroke { width: 1.4, line_cap: tiny_skia::LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Stroke::default() };
                    pix.stroke_path(&tick, &paint_solid(Color::from_rgba8(14, 16, 22, 255)), &stk, ts, None);
                }
            } else {
                let stk = Stroke { width: 1.1, ..Stroke::default() };
                pix.stroke_path(&square, &paint_solid(col(MUTED, 0.8)), &stk, ts, None);
            }
        }
        self.text(Face::Regular, label, x + 16.0, 521.0, 10.0, 0.0, MUTED, 1.0, sc);
    }

    fn draw_ram_map(&mut self, st: &Sampler, left: f32, right: f32, sc: f32) {
        let vm = st.vm;
        if vm.total == 0 {
            return;
        }
        let ts = Transform::from_scale(sc, sc);
        const APP_COLORS: [Rgb; 4] = [(99, 102, 241), (56, 189, 248), (167, 139, 250), (244, 114, 182)];
        const OTHER: Rgb = (100, 116, 139);
        const WIRED: Rgb = (203, 213, 225);
        const COMPRESSED: Rgb = (94, 234, 212);
        const CACHED: Rgb = (71, 85, 105);

        // Split "App memory" across the top apps (RSS is an estimate, so scale to fit).
        let sum_top: u64 = st.top_mem.iter().map(|m| m.1).sum();
        let k = if sum_top > vm.app && sum_top > 0 { vm.app as f64 / sum_top as f64 } else { 1.0 };
        let mut segs: Vec<(String, u64, Rgb)> = Vec::new();
        let mut used_by_top = 0u64;
        for (i, (name, bytes, n)) in st.top_mem.iter().enumerate() {
            let b = (*bytes as f64 * k) as u64;
            used_by_top += b;
            let label = if *n > 1 { format!("{} ×{}", truncate(name, 16), n) } else { truncate(name, 20) };
            segs.push((label, b, APP_COLORS[i % 4]));
        }
        segs.push(("Other apps".into(), vm.app.saturating_sub(used_by_top), OTHER));
        segs.push(("System (wired)".into(), vm.wired, WIRED));
        segs.push(("Compressed".into(), vm.compressed, COMPRESSED));
        segs.push(("Cached files".into(), vm.cached, CACHED));
        segs.push(("Free".into(), vm.free, (0, 0, 0)));

        // Stacked bar.
        let (by, bh) = (536.0, 14.0);
        let total = vm.total as f64;
        let width = right - left;
        if let Some(pix) = self.pix.as_mut() {
            if let Some(track) = rrect(left, by, width, bh, 4.0) {
                pix.fill_path(&track, &paint_solid(Color::from_rgba8(255, 255, 255, 18)), FillRule::Winding, ts, None);
            }
            let mut x = left;
            let last_bar = segs.len() - 1; // "Free" is the empty track itself
            for (i, (_, bytes, c)) in segs.iter().enumerate() {
                if i == last_bar {
                    break;
                }
                let w = (*bytes as f64 / total * width as f64) as f32;
                if w >= 1.0 {
                    if let Some(r) = rrect(x, by, (w - 1.0).max(1.0), bh, 2.5) {
                        pix.fill_path(&r, &paint_solid(col(*c, 1.0)), FillRule::Winding, ts, None);
                    }
                }
                x += w;
            }
        }

        // Legend: colour dot, name, size, share of total RAM.
        for (i, (name, bytes, c)) in segs.iter().enumerate() {
            let y = 578.0 + i as f32 * 18.0;
            if let Some(pix) = self.pix.as_mut() {
                let mut pb = PathBuilder::new();
                pb.push_circle(left + 4.0, y - 3.5, 3.5);
                if let Some(dot) = pb.finish() {
                    let paint = if i == segs.len() - 1 {
                        paint_solid(Color::from_rgba8(255, 255, 255, 40))
                    } else {
                        paint_solid(col(*c, 1.0))
                    };
                    pix.fill_path(&dot, &paint, FillRule::Winding, ts, None);
                }
            }
            self.text(Face::Regular, name, left + 16.0, y, 11.0, 0.0, TEXT, 0.9, sc);
            let gb = *bytes as f64 / 1_073_741_824.0;
            let size = if gb >= 1.0 { format!("{:.1} GB", gb) } else { format!("{:.0} MB", gb * 1024.0) };
            let pct = format!("{:>3.0}%", *bytes as f64 / total * 100.0);
            self.text_right(Face::Bold, &pct, right, y, 11.0, 0.0, TEXT, 1.0, sc);
            self.text_right(Face::Regular, &size, right - 38.0, y, 11.0, 0.0, MUTED, 1.0, sc);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn block(&mut self, y0: f32, label: &str, pct: f32, detail: &str, hist: &VecDeque<f32>, left: f32, right: f32, sc: f32) {
        let c = level_color(pct);
        let ts = Transform::from_scale(sc, sc);

        self.text(Face::Regular, label, left, y0 + 10.0, 10.0, 1.6, MUTED, 1.0, sc);
        self.text_right(Face::Regular, detail, right, y0 + 10.0, 10.0, 0.0, MUTED, 0.9, sc);

        let num = format!("{:.0}", pct);
        self.text(Face::Bold, &num, left, y0 + 44.0, 36.0, -0.5, TEXT, 1.0, sc);
        let nw = self.text_width(Face::Bold, &num, 36.0, -0.5);
        self.text(Face::Regular, "%", left + nw + 2.0, y0 + 44.0, 15.0, 0.0, c, 1.0, sc);

        // Sparkline (last 60 s) with soft area fill.
        let (sx0, sx1, sy0, sy1) = (left + 84.0, right, y0 + 20.0, y0 + 44.0);
        if let Some(pix) = self.pix.as_mut() {
            if hist.len() >= 2 {
                let dx = (sx1 - sx0) / (HISTORY as f32 - 1.0);
                let start_x = sx1 - dx * (hist.len() as f32 - 1.0);
                let pt = |i: usize, v: f32| (start_x + dx * i as f32, sy1 - (v.clamp(0.0, 100.0) / 100.0) * (sy1 - sy0));
                let mut line = PathBuilder::new();
                for (i, v) in hist.iter().enumerate() {
                    let (x, y) = pt(i, *v);
                    if i == 0 { line.move_to(x, y) } else { line.line_to(x, y) }
                }
                if let Some(lp) = line.finish() {
                    let mut area = PathBuilder::new();
                    let (fx, _) = pt(0, 0.0);
                    area.move_to(fx, sy1);
                    for (i, v) in hist.iter().enumerate() {
                        let (x, y) = pt(i, *v);
                        area.line_to(x, y);
                    }
                    area.line_to(sx1, sy1);
                    area.close();
                    if let Some(ap) = area.finish() {
                        let g = paint_vgrad(sy0, sy1, col(c, 0.30), col(c, 0.0));
                        pix.fill_path(&ap, &g, FillRule::Winding, ts, None);
                    }
                    let stroke = Stroke {
                        width: 1.6,
                        line_cap: tiny_skia::LineCap::Round,
                        line_join: tiny_skia::LineJoin::Round,
                        ..Stroke::default()
                    };
                    pix.stroke_path(&lp, &paint_solid(col(c, 1.0)), &stroke, ts, None);
                }
            }

            // Progress bar: glassy track + gradient fill.
            let (by, bh) = (y0 + 54.0, 5.0);
            if let Some(track) = rrect(left, by, right - left, bh, bh / 2.0) {
                pix.fill_path(&track, &paint_solid(Color::from_rgba8(255, 255, 255, 22)), FillRule::Winding, ts, None);
            }
            let fw = ((right - left) * pct.clamp(0.0, 100.0) / 100.0).max(bh);
            if let Some(fill) = rrect(left, by, fw, bh, bh / 2.0) {
                let dim = (c.0 as f32 * 0.65, c.1 as f32 * 0.65, c.2 as f32 * 0.65);
                let a = Color::from_rgba8(dim.0 as u8, dim.1 as u8, dim.2 as u8, 255);
                pix.fill_path(&fill, &paint_hgrad(left, left + fw, a, col(c, 1.0)), FillRule::Winding, ts, None);
            }
        }
    }
}

fn core_count() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n - 1).collect();
        t.push('…');
        t
    }
}

/// Load Helvetica Neue (ships with macOS): Medium (idx 10) for labels, Bold (idx 1) for numerals.
fn load_fonts() -> (Option<Font>, Option<Font>) {
    let Ok(data) = std::fs::read("/System/Library/Fonts/HelveticaNeue.ttc") else { return (None, None) };
    let load = |i: u32| {
        Font::from_bytes(data.as_slice(), FontSettings { collection_index: i, ..FontSettings::default() }).ok()
    };
    let regular = load(10).or_else(|| load(0));
    let bold = load(1).or_else(|| load(0));
    (regular, bold)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_colours_follow_the_bands() {
        for p in [0.0, 20.0, 39.9] { assert_eq!(level_color(p), GREEN, "{p}"); }
        for p in [55.0, 65.0, 74.9] { assert_eq!(level_color(p), AMBER, "{p}"); }
        for p in [88.0, 95.0, 100.0] { assert_eq!(level_color(p), RED, "{p}"); }
    }

    #[test]
    fn level_colours_blend_between_bands() {
        let mid = level_color(47.5);
        assert!(mid.0 > GREEN.0 && mid.0 < AMBER.0, "red channel should sit between green and amber");
        assert!(mid != GREEN && mid != AMBER);
        let mid = level_color(81.5);
        assert!(mid.1 < AMBER.1 && mid.1 > RED.1, "green channel should sit between amber and red");
    }

    #[test]
    fn status_label_thresholds() {
        assert_eq!(level_label(0.0), "Normal");
        assert_eq!(level_label(49.9), "Normal");
        assert_eq!(level_label(50.0), "Busy");
        assert_eq!(level_label(79.9), "Busy");
        assert_eq!(level_label(80.0), "Critical");
    }

    #[test]
    fn truncate_shortens_with_an_ellipsis() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("exactly10!", 10), "exactly10!");
        assert_eq!(truncate("a very long process name", 10), "a very lo\u{2026}");
        assert_eq!(truncate("a very long process name", 10).chars().count(), 10);
    }

    #[test]
    fn truncate_handles_multibyte_text() {
        let t = truncate("h\u{e9}llo w\u{f6}rld \u{1f600}\u{1f600}", 8);
        assert_eq!(t.chars().count(), 8);
        assert!(t.ends_with('\u{2026}'));
    }

    /// Draws every view and checks the corners stay transparent while the card body is opaque-ish.
    #[test]
    fn every_view_draws_a_rounded_transparent_card() {
        let mut st = Sampler::new();
        st.sample();
        let mut r = Renderer::new();
        // (width, height, compact, expanded, icon, ram_open)
        for (w, h, compact, expanded, icon, ram) in [
            (280u32, 234u32, false, false, false, false),
            (280, 742, false, true, false, true),
            (196, 44, true, false, false, false),
            (52, 52, false, false, true, false),
        ] {
            let mut buf = vec![0xDEAD_BEEFu32; (w * h) as usize];
            r.render(&st, w, h, 1.0, compact, expanded, icon, ram, false, &mut buf);
            let alpha = |x: u32, y: u32| buf[(y * w + x) as usize] >> 24;
            assert_eq!(alpha(0, 0), 0, "top-left corner should be transparent ({w}x{h})");
            assert_eq!(alpha(w - 1, h - 1), 0, "bottom-right corner should be transparent ({w}x{h})");
            if !icon {
                assert!(alpha(w / 2, h / 2) > 100, "card body should be drawn ({w}x{h})");
            }
        }
    }
}
