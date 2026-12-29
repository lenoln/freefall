//! Where a drawing lands, in global points (Y down). Port of
//! `DrawGeometry.swift`; sizes in points are multiplied by the display's scale.

use super::{Shape, Spec};
use crate::plan::Mapping;

pub type Pt = [f64; 2];
/// `[x, y, w, h]`.
pub type Rect = [f64; 4];

pub fn centre(r: Rect) -> Pt {
    [r[0] + r[2] / 2.0, r[1] + r[3] / 2.0]
}
pub fn grow(r: Rect, dx: f64, dy: f64) -> Rect {
    [r[0] - dx, r[1] - dy, r[2] + 2.0 * dx, r[3] + 2.0 * dy]
}
pub fn contains(r: Rect, p: Pt) -> bool {
    p[0] >= r[0] && p[1] >= r[1] && p[0] < r[0] + r[2] && p[1] < r[1] + r[3]
}
pub fn intersects(a: Rect, b: Rect) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}
pub fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
    let (r, l) = ((a[0] + a[2]).max(b[0] + b[2]), (a[1] + a[3]).max(b[1] + b[3]));
    [x, y, r - x, l - y]
}
pub fn bounding(pts: &[Pt]) -> Rect {
    pts.iter()
        .map(|p| [p[0], p[1], 0.0, 0.0])
        .reduce(union)
        .unwrap_or_default()
}
pub fn dist(a: Pt, b: Pt) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}
fn square(c: Pt, r: f64) -> Rect {
    [c[0] - r, c[1] - r, 2.0 * r, 2.0 * r]
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Placement {
    pub rect: Rect,
    /// Line and arrow ends, stroke and ink points.
    pub points: Vec<Pt>,
    /// Where text, badges and cards attach.
    pub anchor: Pt,
}

impl Placement {
    pub fn shift(&mut self, dx: f64, dy: f64) {
        for p in self.points.iter_mut().chain([&mut self.anchor]) {
            p[0] += dx;
            p[1] += dy;
        }
        self.rect[0] += dx;
        self.rect[1] += dy;
    }
}

fn boxed(rect: Rect) -> Placement {
    Placement {
        rect,
        points: Vec::new(),
        anchor: [rect[0] + rect[2] / 2.0, rect[1] + rect[3]],
    }
}

fn path(points: Vec<Pt>) -> Placement {
    Placement {
        rect: bounding(&points),
        anchor: points[0],
        points,
    }
}

/// Radius of a step badge.
pub const BADGE: f64 = 13.0;

/// Where `spec` lands from its own coordinates. None: it has none
/// (`answer "..."`, `erase @id`), or they are outside the frame.
pub fn place(spec: &Spec, m: &Mapping, scale: f64) -> Option<Placement> {
    let n = &spec.nums;
    let at = |i: usize| m.to_global(*n.get(i)?, *n.get(i + 1)?).ok().map(|(x, y)| [x, y]);
    let unit = [m.region[2] / m.frame[0] as f64, m.region[3] / m.frame[1] as f64];
    let first = at(0)?;
    Some(match spec.shape {
        Shape::Box | Shape::Ellipse | Shape::Erase => boxed([
            // to_global maps a pixel to its centre; a box starts at its corner.
            first[0] - unit[0] / 2.0,
            first[1] - unit[1] / 2.0,
            *n.get(2)? as f64 * unit[0],
            *n.get(3)? as f64 * unit[1],
        ]),
        Shape::Circle => boxed(square(first, *n.get(2)? as f64 * unit[0])),
        Shape::Line | Shape::Arrow | Shape::Stroke | Shape::Pen | Shape::Marker => {
            path((0..n.len()).step_by(2).map(at).collect::<Option<_>>()?)
        }
        Shape::Step | Shape::Label | Shape::Card | Shape::Text | Shape::Answer => Placement {
            rect: square(first, BADGE * scale),
            points: Vec::new(),
            anchor: first,
        },
    })
}

/// Where `spec` lands on an element (`box #N`). `bounds`: the display.
pub fn place_on(spec: &Spec, el: Rect, bounds: Rect, s: f64) -> Option<Placement> {
    let on = |anchor: Pt| Placement {
        rect: el,
        points: Vec::new(),
        anchor,
    };
    Some(match spec.shape {
        Shape::Box => boxed(grow(el, 4.0 * s, 4.0 * s)),
        Shape::Ellipse => boxed(grow(el, 10.0 * s, 8.0 * s)),
        Shape::Circle => boxed(square(centre(el), el[2].hypot(el[3]) / 2.0 + 4.0 * s)),
        Shape::Arrow => path(arrow_to(el, bounds, s).to_vec()),
        Shape::Step => {
            // Pinned to the element's left edge, like a margin number.
            let p = [el[0] - 4.0 * s, el[1] + el[3] / 2.0];
            Placement {
                rect: square(p, BADGE * s),
                points: Vec::new(),
                anchor: p,
            }
        }
        Shape::Label => on([el[0] + el[2] / 2.0, el[1] + el[3] + 6.0 * s]),
        Shape::Card | Shape::Answer => on([el[0] + el[2] + 12.0 * s, el[1]]),
        _ => return None,
    })
}

/// An arrow that comes in from outside the element (up-left first, then the
/// other corners) and stops just short of its edge.
fn arrow_to(el: Rect, bounds: Rect, s: f64) -> [Pt; 2] {
    let start = |dx: f64, dy: f64| {
        let x = if dx < 0.0 { el[0] } else { el[0] + el[2] };
        let y = if dy < 0.0 { el[1] } else { el[1] + el[3] };
        [x + dx * 90.0 * s, y + dy * 54.0 * s]
    };
    let room = grow(bounds, -12.0 * s, -12.0 * s);
    let from = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
        .into_iter()
        .map(|(dx, dy)| start(dx, dy))
        .find(|p| contains(room, *p))
        .unwrap_or_else(|| start(-1.0, -1.0));
    [from, edge_point(grow(el, 6.0 * s, 6.0 * s), from)]
}

/// Where the segment from `p` to the centre of `r` enters `r`.
pub fn edge_point(r: Rect, p: Pt) -> Pt {
    let c = centre(r);
    let (dx, dy) = (p[0] - c[0], p[1] - c[1]);
    let t = |half: f64, d: f64| if d == 0.0 { f64::INFINITY } else { half / d.abs() };
    let k = t(r[2] / 2.0, dx).min(t(r[3] / 2.0, dy)).min(1.0);
    [c[0] + dx * k, c[1] + dy * k]
}

/// Control point of a curved arrow, bending up the screen; None: straight.
pub fn arrow_control(a: Pt, b: Pt, straight: bool, s: f64) -> Option<Pt> {
    let d = dist(a, b);
    if straight || d <= 1.0 {
        return None;
    }
    let mut n = [-(b[1] - a[1]) / d, (b[0] - a[0]) / d];
    if n[1] > 0.0 || (n[1] == 0.0 && n[0] > 0.0) {
        n = [-n[0], -n[1]];
    }
    let bend = (d * 0.2).min(80.0 * s);
    Some([(a[0] + b[0]) / 2.0 + n[0] * bend, (a[1] + b[1]) / 2.0 + n[1] * bend])
}

const STEPS: usize = 24;

pub fn quad(a: Pt, c: Pt, b: Pt) -> Vec<Pt> {
    (0..=STEPS)
        .map(|i| {
            let t = i as f64 / STEPS as f64;
            let u = 1.0 - t;
            [0, 1].map(|k| u * u * a[k] + 2.0 * u * t * c[k] + t * t * b[k])
        })
        .collect()
}

/// A Catmull-Rom curve through every point, as short lines.
pub fn smooth(p: &[Pt]) -> Vec<Pt> {
    let Some(first) = p.first() else {
        return Vec::new();
    };
    let mut out = vec![*first];
    for i in 0..p.len() - 1 {
        let (p0, p1, p2) = (p[i.saturating_sub(1)], p[i], p[i + 1]);
        let p3 = p[(i + 2).min(p.len() - 1)];
        for j in 1..=8 {
            let t = j as f64 / 8.0;
            let u = 1.0 - t;
            out.push([0, 1].map(|k| {
                let c1 = p1[k] + (p2[k] - p0[k]) / 6.0;
                let c2 = p2[k] - (p3[k] - p1[k]) / 6.0;
                u * u * u * p1[k] + 3.0 * u * u * t * c1 + 3.0 * u * t * t * c2 + t * t * t * p2[k]
            }));
        }
    }
    out
}

pub fn length(p: &[Pt]) -> f64 {
    p.windows(2).map(|w| dist(w[0], w[1])).sum()
}

/// The first `fraction` (0 to 1) of a path, by length.
pub fn trim(p: &[Pt], fraction: f64) -> Vec<Pt> {
    if fraction >= 1.0 || p.len() < 2 {
        return p.to_vec();
    }
    let mut left = length(p) * fraction.max(0.0);
    let mut out = vec![p[0]];
    for w in p.windows(2) {
        let d = dist(w[0], w[1]);
        if left < d {
            let k = left / d;
            out.push([0, 1].map(|i| w[0][i] + (w[1][i] - w[0][i]) * k));
            break;
        }
        out.push(w[1]);
        left -= d;
    }
    out
}

/// Seconds ink takes to draw at `speed` points per second.
pub fn duration(p: &[Pt], speed: f64) -> f64 {
    (length(p) / speed.max(1.0)).clamp(0.2, 6.0)
}

/// Distance from `p` to a path.
pub fn path_distance(path: &[Pt], p: Pt) -> f64 {
    path.windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1]);
            let d = [b[0] - a[0], b[1] - a[1]];
            let len = d[0] * d[0] + d[1] * d[1];
            let t = if len == 0.0 {
                0.0
            } else {
                (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / len).clamp(0.0, 1.0)
            };
            dist(p, [a[0] + d[0] * t, a[1] + d[1] * t])
        })
        .fold(f64::INFINITY, f64::min)
}

/// The display holding `p`, else the nearest one.
pub fn display_at(displays: &[(Rect, f64)], p: Pt) -> Option<(Rect, f64)> {
    let away = |r: Rect| {
        let dx = (r[0] - p[0]).max(p[0] - r[0] - r[2]).max(0.0);
        let dy = (r[1] - p[1]).max(p[1] - r[1] - r[3]).max(0.0);
        dx.hypot(dy)
    };
    displays.iter().copied().min_by(|a, b| away(a.0).total_cmp(&away(b.0)))
}

/// Keep a card near `target` inside the display: right of it, else left, else
/// below, then clamped. Without a target: the top right corner.
pub fn place_card(size: [f64; 2], target: Option<Rect>, bounds: Rect, s: f64) -> Rect {
    let (m, top, gap) = (16.0 * s, 40.0 * s, 14.0 * s);
    let area = [bounds[0] + m, bounds[1] + top, bounds[2] - 2.0 * m, bounds[3] - top - m];
    let [w, h] = size;
    let right = area[0] + area[2];
    let [x, y] = match target {
        None => [right - w, area[1]],
        Some(a) => {
            let spots = [
                [a[0] + a[2] + gap, a[1]],
                [a[0] - gap - w, a[1]],
                [a[0], a[1] + a[3] + gap],
            ];
            let fits = |p: &Pt| p[0] >= area[0] && p[0] + w <= right && p[1] >= area[1] && p[1] < area[1] + area[3];
            spots.into_iter().find(fits).unwrap_or(spots[0])
        }
    };
    let x = x.max(area[0]).min((right - w).max(area[0]));
    let y = y.max(area[1]).min((area[1] + area[3] - h).max(area[1]));
    [x, y, w, h]
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: Rect = [0.0, 0.0, 1000.0, 800.0];

    fn spec(shape: Shape, nums: &[i64]) -> Spec {
        Spec {
            nums: nums.to_vec(),
            ..Spec::new(shape)
        }
    }

    #[test]
    fn places_frame_pixels_on_a_second_display_scaled() {
        // A 1920 wide frame of a 3840 wide display left of the main one.
        let m = Mapping {
            region: [-3840.0, 100.0, 3840.0, 2160.0],
            frame: [1920, 1080],
        };
        let b = place(&spec(Shape::Box, &[10, 20, 30, 40]), &m, 1.0).unwrap();
        assert_eq!(b.rect, [-3820.0, 140.0, 60.0, 80.0]);
        let c = place(&spec(Shape::Circle, &[100, 100, 10]), &m, 1.0).unwrap();
        assert_eq!((centre(c.rect), c.rect[2]), ([-3639.0, 301.0], 40.0));
        let l = place(&spec(Shape::Line, &[0, 0, 10, 0]), &m, 1.0).unwrap();
        assert_eq!(l.points, [[-3839.0, 101.0], [-3819.0, 101.0]]);
        assert!(
            place(&spec(Shape::Label, &[1920, 0]), &m, 1.0).is_none(),
            "outside the frame"
        );
        assert!(place(&spec(Shape::Answer, &[]), &m, 1.0).is_none());
    }

    #[test]
    fn an_arrow_to_an_element_stays_on_the_display_and_stops_short() {
        let el = [10.0, 10.0, 100.0, 20.0];
        let p = place_on(&spec(Shape::Arrow, &[]), el, D, 1.0).unwrap();
        assert!(contains(D, p.points[0]), "the corner with room: {p:?}");
        assert!(!contains(el, p.points[1]) && contains(grow(el, 7.0, 7.0), p.points[1]));
        assert!(place_on(&spec(Shape::Pen, &[]), el, D, 1.0).is_none());
    }

    #[test]
    fn paths_trim_by_length_and_measure_distance() {
        let p = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]];
        assert_eq!(trim(&p, 0.75), [[0.0, 0.0], [10.0, 0.0], [10.0, 5.0]]);
        assert_eq!(trim(&p, 1.0), p);
        assert_eq!(path_distance(&p, [5.0, 3.0]), 3.0);
        assert_eq!(smooth(&p).last(), Some(&[10.0, 10.0]));
        assert!(smooth(&[]).is_empty());
        assert_eq!(duration(&p, 1.0), 6.0);
        let c = arrow_control([0.0, 100.0], [100.0, 100.0], false, 1.0).unwrap();
        assert_eq!(c, [50.0, 80.0], "bends up");
    }

    #[test]
    fn cards_stay_on_the_display() {
        let corner = place_card([200.0, 100.0], None, D, 1.0);
        assert_eq!(corner, [784.0, 40.0, 200.0, 100.0]);
        let left = place_card([200.0, 100.0], Some([900.0, 300.0, 50.0, 20.0]), D, 1.0);
        assert_eq!(left[0], 900.0 - 14.0 - 200.0);
        let low = place_card([200.0, 100.0], Some([10.0, 790.0, 5.0, 5.0]), D, 1.0);
        assert_eq!(low[1], 800.0 - 16.0 - 100.0);
    }
}
