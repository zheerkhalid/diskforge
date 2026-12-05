//! Charts: lines over time (history and live activity), the health ring,
//! meters and the surface-scan map.

use super::theme::{pal, regular, semibold};
use crate::surface::Speed;
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
};
use std::f32::consts::PI;

pub struct Series<'a> {
    pub label: &'a str,
    pub color: Color32,
    /// (x, y) points, x rising.
    pub points: Vec<(f64, f64)>,
}

/// A band drawn behind the lines: a "too hot" zone, for example.
pub struct Band {
    pub from: f64,
    pub to: f64,
    pub color: Color32,
}

pub struct ChartSpec<'a> {
    pub height: f32,
    pub series: Vec<Series<'a>>,
    pub bands: Vec<Band>,
    /// Formats a y value for the axis and the read-out.
    pub y_fmt: &'a dyn Fn(f64) -> String,
    /// Formats an x value for the axis and the read-out.
    pub x_fmt: &'a dyn Fn(f64) -> String,
    /// Start the y axis at zero.
    pub zero: bool,
    /// The smallest y range shown (so a flat line is not blown up).
    pub min_span: f64,
    /// Fixed x range, or the data's range when None.
    pub x_range: Option<(f64, f64)>,
    /// Fill below the first series.
    pub fill: bool,
}

/// The binary unit that suits values up to `max` bytes: (divisor, name).
pub fn byte_unit(max: f64) -> (f64, &'static str) {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut div = 1.0;
    let mut i = 0;
    while max / div >= 1024.0 && i < UNITS.len() - 1 {
        div *= 1024.0;
        i += 1;
    }
    (div, UNITS[i])
}

/// "12.5", "120", "3.25" (short, for axis labels).
pub fn short_number(v: f64) -> String {
    let a = v.abs();
    if a >= 100.0 || v == v.round() {
        format!("{v:.0}")
    } else if a >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    }
}

pub fn nice_step(span: f64, ticks: usize) -> f64 {
    let raw = span / ticks.max(1) as f64;
    if raw <= 0.0 || !raw.is_finite() {
        return 1.0;
    }
    let mag = 10f64.powf(raw.log10().floor());
    let n = raw / mag;
    let step = if n <= 1.0 {
        1.0
    } else if n <= 2.0 {
        2.0
    } else if n <= 2.5 {
        2.5
    } else if n <= 5.0 {
        5.0
    } else {
        10.0
    };
    step * mag
}

/// The y range for the data: (low, high, step).
pub fn y_axis(lo: f64, hi: f64, zero: bool, min_span: f64) -> (f64, f64, f64) {
    let (mut lo, mut hi) = if lo.is_finite() && hi.is_finite() { (lo, hi) } else { (0.0, 1.0) };
    if zero {
        lo = lo.min(0.0);
    }
    if hi - lo < min_span {
        let mid = (hi + lo) / 2.0;
        lo = if zero { lo } else { mid - min_span / 2.0 };
        hi = lo + min_span;
    }
    let step = nice_step(hi - lo, 4);
    let lo = (lo / step).floor() * step;
    let hi = (hi / step).ceil() * step;
    (lo, hi.max(lo + step), step)
}

pub fn chart(ui: &mut Ui, spec: &ChartSpec) {
    let p = pal(ui);
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, spec.height), Sense::hover());
    let painter = ui.painter_at(rect.expand(2.0));
    let all = spec.series.iter().flat_map(|s| s.points.iter());
    let (mut xlo, mut xhi, mut ylo, mut yhi) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for &(x, y) in all {
        xlo = xlo.min(x);
        xhi = xhi.max(x);
        ylo = ylo.min(y);
        yhi = yhi.max(y);
    }
    if let Some((a, b)) = spec.x_range {
        xlo = a;
        xhi = b;
    }
    if xlo >= xhi {
        if xlo == f64::MAX {
            painter.text(rect.center(), Align2::CENTER_CENTER, "No data yet", regular(13.0), p.faint);
            return;
        }
        xlo -= 1.0;
        xhi += 1.0;
    }
    let (ylo, yhi, ystep) = y_axis(ylo, yhi, spec.zero, spec.min_span);
    let font = regular(11.5);
    // Room for the y labels.
    let label_w = [ylo, yhi]
        .iter()
        .map(|&v| ui.fonts(|f| f.layout_no_wrap((spec.y_fmt)(v), font.clone(), p.faint).size().x))
        .fold(0.0f32, f32::max);
    let plot = Rect::from_min_max(pos2(rect.left() + label_w + 8.0, rect.top() + 6.0), pos2(rect.right() - 4.0, rect.bottom() - 20.0));
    let x_of = |x: f64| plot.left() + ((x - xlo) / (xhi - xlo)) as f32 * plot.width();
    let y_of = |y: f64| plot.bottom() - ((y - ylo) / (yhi - ylo)) as f32 * plot.height();
    for b in &spec.bands {
        let top = y_of(b.to.min(yhi));
        let bottom = y_of(b.from.max(ylo));
        if bottom > top {
            painter.rect_filled(Rect::from_x_y_ranges(plot.x_range(), top..=bottom), CornerRadius::ZERO, b.color);
        }
    }
    // Grid and y labels.
    let mut v = ylo;
    while v <= yhi + ystep * 0.01 {
        let y = y_of(v);
        painter.hline(plot.x_range(), y, Stroke::new(1.0_f32, p.border.gamma_multiply(0.7)));
        painter.text(pos2(plot.left() - 6.0, y), Align2::RIGHT_CENTER, (spec.y_fmt)(v), font.clone(), p.faint);
        v += ystep;
    }
    // X labels: four, evenly spaced.
    for i in 0..=3 {
        let x = xlo + (xhi - xlo) * f64::from(i) / 3.0;
        let align = match i {
            0 => Align2::LEFT_TOP,
            3 => Align2::RIGHT_TOP,
            _ => Align2::CENTER_TOP,
        };
        painter.text(pos2(x_of(x), plot.bottom() + 5.0), align, (spec.x_fmt)(x), font.clone(), p.faint);
    }
    for (i, s) in spec.series.iter().enumerate() {
        if s.points.is_empty() {
            continue;
        }
        let pts: Vec<Pos2> = s.points.iter().map(|&(x, y)| pos2(x_of(x), y_of(y))).collect();
        if i == 0 && spec.fill && pts.len() > 1 {
            let fill = s.color.gamma_multiply(0.16);
            for w in pts.windows(2) {
                let quad = vec![w[0], w[1], pos2(w[1].x, plot.bottom()), pos2(w[0].x, plot.bottom())];
                painter.add(Shape::convex_polygon(quad, fill, Stroke::NONE));
            }
        }
        if pts.len() == 1 {
            painter.circle_filled(pts[0], 3.0, s.color);
        } else {
            painter.add(Shape::line(pts, Stroke::new(2.0_f32, s.color)));
        }
    }
    // Read-out under the pointer.
    if let Some(pos) = resp.hover_pos().filter(|p| plot.expand(4.0).contains(*p)) {
        let x = xlo + f64::from((pos.x - plot.left()) / plot.width()) * (xhi - xlo);
        painter.vline(pos.x, plot.y_range(), Stroke::new(1.0_f32, p.faint));
        let mut lines = vec![(spec.x_fmt)(x)];
        for s in &spec.series {
            let near = s
                .points
                .iter()
                .min_by(|a, b| (a.0 - x).abs().total_cmp(&(b.0 - x).abs()));
            if let Some(&(px, py)) = near {
                painter.circle_filled(pos2(x_of(px), y_of(py)), 3.5, s.color);
                lines.push(format!("{}: {}", s.label, (spec.y_fmt)(py)));
            }
        }
        let text = lines.join("\n");
        let galley = ui.fonts(|f| f.layout_no_wrap(text, regular(12.5), p.text));
        let size = galley.size() + vec2(16.0, 12.0);
        let mut at = pos + vec2(12.0, -size.y - 6.0);
        if at.x + size.x > rect.right() {
            at.x = pos.x - size.x - 12.0;
        }
        at.y = at.y.max(rect.top());
        let tip = Rect::from_min_size(at, size);
        let fg = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.id().with("chart-tip")));
        fg.rect(tip, CornerRadius::same(8), p.card, Stroke::new(1.0_f32, p.border), StrokeKind::Inside);
        fg.galley(tip.min + vec2(8.0, 6.0), galley, p.text);
    }
}

/// Legend: coloured dots with labels, on one line.
pub fn legend(ui: &mut Ui, items: &[(&str, Color32)]) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        for (label, color) in items {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 4.5, *color);
            ui.label(egui::RichText::new(*label).size(12.5).color(p.muted));
            ui.add_space(8.0);
        }
    });
}

/// The health ring: a circle filled to `fraction`, with a big figure in the
/// middle.
pub fn ring(ui: &mut Ui, size: f32, fraction: Option<f32>, color: Color32, big: &str, small: &str) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let c = rect.center();
    let r = size / 2.0 - 8.0;
    let w = (size / 14.0).max(6.0);
    ui.painter().circle_stroke(c, r, Stroke::new(w, p.border));
    if let Some(f) = fraction {
        let f = f.clamp(0.0, 1.0);
        let n = (f * 96.0).ceil().max(2.0) as usize;
        let start = -PI / 2.0;
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| {
                let a = start + 2.0 * PI * f * i as f32 / n as f32;
                c + vec2(a.cos(), a.sin()) * r
            })
            .collect();
        if f > 0.0 {
            ui.painter().add(Shape::line(pts, Stroke::new(w, color)));
        }
    }
    ui.painter().text(c - vec2(0.0, size * 0.06), Align2::CENTER_CENTER, big, semibold(size * 0.24), p.text);
    ui.painter().text(c + vec2(0.0, size * 0.17), Align2::CENTER_CENTER, small, regular((size * 0.09).max(11.0)), color);
}

/// A thin horizontal meter.
pub fn meter(ui: &mut Ui, fraction: f32, color: Color32, width: f32, height: f32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    paint_meter(ui, rect, fraction, color);
    rect
}

pub fn paint_meter(ui: &Ui, rect: Rect, fraction: f32, color: Color32) {
    let p = pal(ui);
    let r = CornerRadius::same((rect.height() / 2.0) as u8);
    ui.painter().rect_filled(rect, r, p.border);
    let f = fraction.clamp(0.0, 1.0);
    if f > 0.0 {
        let w = (rect.width() * f).max(rect.height());
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(w, rect.height())), r, color);
    }
}

/// A meter split in coloured parts (fractions of the whole).
pub fn segmented_bar(ui: &mut Ui, parts: &[(f32, Color32)], height: f32) -> Rect {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(4), p.border);
    let mut x = rect.left();
    for &(f, color) in parts {
        let w = rect.width() * f.clamp(0.0, 1.0);
        if w >= 1.0 {
            ui.painter().rect_filled(Rect::from_min_size(pos2(x, rect.top()), vec2(w, height)), CornerRadius::same(3), color);
            ui.painter().vline(x + w, rect.y_range(), Stroke::new(1.0_f32, p.card));
        }
        x += w;
    }
    rect
}

pub fn speed_color(ui: &Ui, s: Speed) -> Color32 {
    let p = pal(ui);
    match s {
        Speed::Fast => p.good,
        Speed::Normal => p.good.gamma_multiply(0.55),
        Speed::Slowish => Color32::from_rgb(0xc9, 0xc0, 0x3c),
        Speed::Slow => p.warn,
        Speed::VerySlow => Color32::from_rgb(0xff, 0x7a, 0x3d),
        Speed::Unreadable => p.danger,
    }
}

/// The surface-scan map: one square per cell, in reading order; cells not
/// scanned yet are drawn empty. Returns the hovered cell.
pub fn block_map(ui: &mut Ui, cells: &[Speed], total_cells: usize, height: f32) -> Option<usize> {
    let p = pal(ui);
    let width = ui.available_width();
    let total = total_cells.max(1);
    // The largest square size that fits all cells.
    let mut side = 14.0f32;
    while side > 3.0 {
        let cols = (width / side).floor().max(1.0) as usize;
        let rows = total.div_ceil(cols);
        if rows as f32 * side <= height {
            break;
        }
        side -= 1.0;
    }
    let cols = (width / side).floor().max(1.0) as usize;
    let used = (total.div_ceil(cols) as f32 * side).min(height);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, used), Sense::hover());
    let gap = if side >= 7.0 { 1.5 } else { 0.5 };
    let painter = ui.painter_at(rect);
    let mut hovered = None;
    for i in 0..total {
        let (row, col) = (i / cols, i % cols);
        let r = Rect::from_min_size(rect.min + vec2(col as f32 * side, row as f32 * side), vec2(side - gap, side - gap));
        if r.top() > rect.bottom() {
            break;
        }
        let color = match cells.get(i) {
            Some(&s) => speed_color(ui, s),
            None => p.border.gamma_multiply(0.6),
        };
        painter.rect_filled(r, CornerRadius::same(if side >= 8.0 { 2 } else { 0 }), color);
        if resp.hover_pos().is_some_and(|h| r.expand(gap).contains(h)) {
            hovered = Some(i);
            painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(1.5_f32, p.text), StrokeKind::Outside);
        }
    }
    hovered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_steps_are_round() {
        assert_eq!(nice_step(100.0, 4), 25.0);
        assert_eq!(nice_step(7.0, 4), 2.0);
        assert_eq!(nice_step(0.0, 4), 1.0);
        let (lo, hi, step) = y_axis(31.0, 58.0, false, 10.0);
        assert!(lo <= 31.0 && hi >= 58.0 && step > 0.0);
        assert_eq!(y_axis(5.0, 5.0, true, 10.0).0, 0.0);
        let (lo, hi, _) = y_axis(f64::NAN, 1.0, true, 1.0);
        assert!(lo == 0.0 && hi >= 1.0);
    }
}
