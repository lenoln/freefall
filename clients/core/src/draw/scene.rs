//! One drawing at one moment, as a few paint operations. The overlay backend
//! only has to know how to paint a [`Prim`].

use std::f64::consts::{PI, TAU};

use super::card::{HEADER, INK, INK2, SURFACE};
use super::geometry::{self as g, Pt, Rect};
use super::store::{Item, close_rect, copy_rect};
use super::{Font, Rgba, Shape};

#[derive(Debug, Clone, PartialEq)]
pub enum Prim {
    /// Round caps and joins.
    Line {
        pts: Vec<Pt>,
        closed: bool,
        width: f64,
        color: Rgba,
        dash: bool,
    },
    Polygon {
        pts: Vec<Pt>,
        color: Rgba,
    },
    Fill {
        r: Rect,
        radius: f64,
        color: Rgba,
    },
    Oval {
        r: Rect,
        color: Rgba,
    },
    /// Wrapped at the width of `r`, from its top; `centred` puts one line in
    /// the middle of it.
    Text {
        r: Rect,
        text: String,
        font: Font,
        color: Rgba,
        centred: bool,
    },
    /// Until `Unclip`, paint only inside.
    Clip(Rect),
    Unclip,
}

impl Prim {
    pub fn text(r: Rect, text: &str, font: Font, color: Rgba) -> Prim {
        Prim::Text {
            r,
            text: text.into(),
            font,
            color,
            centred: false,
        }
    }
    pub fn centred(r: Rect, text: &str, font: Font, color: Rgba) -> Prim {
        Prim::Text {
            r,
            text: text.into(),
            font,
            color,
            centred: true,
        }
    }

    /// The pixels it may touch.
    pub fn bounds(&self) -> Option<Rect> {
        match self {
            Prim::Line { pts, width, .. } => Some(g::grow(g::bounding(pts), *width / 2.0, *width / 2.0)),
            Prim::Polygon { pts, .. } => Some(g::bounding(pts)),
            Prim::Fill { r, .. } | Prim::Oval { r, .. } | Prim::Text { r, .. } => Some(*r),
            Prim::Clip(_) | Prim::Unclip => None,
        }
    }

    fn moved(mut self, by: Pt, k: f64) -> Prim {
        match &mut self {
            Prim::Fill { r, color, .. } | Prim::Oval { r, color } | Prim::Text { r, color, .. } => {
                r[0] += by[0];
                r[1] += by[1];
                *color = color.fade(k);
            }
            Prim::Line { pts, color, .. } | Prim::Polygon { pts, color } => {
                pts.iter_mut().for_each(|p| *p = [p[0] + by[0], p[1] + by[1]]);
                *color = color.fade(k);
            }
            Prim::Clip(r) => {
                r[0] += by[0];
                r[1] += by[1];
            }
            Prim::Unclip => {}
        }
        self
    }
}

const BLACK: Rgba = Rgba::hex(0);

/// The stroked path of a shape; empty for badges, text and cards.
pub fn path(it: &Item) -> Vec<Pt> {
    let p = &it.place;
    match it.spec.shape {
        Shape::Box => {
            let [x, y, w, h] = p.rect;
            let r = (8.0 * it.scale).min(w.min(h) / 3.0);
            let corners = [
                ([x + w - r, y + r], -PI / 2.0),
                ([x + w - r, y + h - r], 0.0),
                ([x + r, y + h - r], PI / 2.0),
                ([x + r, y + r], PI),
            ];
            let mut out: Vec<Pt> = corners
                .iter()
                .flat_map(|(c, from)| {
                    (0..=6).map(move |i| {
                        let a = from + PI / 2.0 * i as f64 / 6.0;
                        [c[0] + r * a.cos(), c[1] + r * a.sin()]
                    })
                })
                .collect();
            out.push(out[0]);
            out
        }
        Shape::Circle | Shape::Ellipse => {
            let c = g::centre(p.rect);
            // From the top, the way a hand would.
            (0..=72)
                .map(|i| {
                    let a = -PI / 2.0 + TAU * i as f64 / 72.0;
                    [c[0] + p.rect[2] / 2.0 * a.cos(), c[1] + p.rect[3] / 2.0 * a.sin()]
                })
                .collect()
        }
        Shape::Line => p.points.clone(),
        Shape::Arrow => {
            let (a, b) = (p.points[0], p.points[1]);
            match g::arrow_control(a, b, it.spec.straight, it.scale) {
                Some(c) => g::quad(a, c, b),
                None => vec![a, b],
            }
        }
        Shape::Stroke | Shape::Pen | Shape::Marker => g::smooth(&p.points),
        _ => Vec::new(),
    }
}

pub fn line_width(it: &Item) -> f64 {
    let points = it.spec.width.unwrap_or(match it.spec.shape {
        Shape::Marker => 16.0,
        Shape::Arrow | Shape::Stroke | Shape::Pen => 3.5,
        _ => 3.0,
    });
    points * it.scale
}

/// The label in its pill, starting with the Freefall mark so no drawn word
/// passes for the system's or another app's.
fn pill(it: &Item, color: Rgba, out: &mut Vec<Prim>) {
    let (r, s) = (it.label_rect(), it.scale);
    let k = color.3 as f64;
    out.push(Prim::Fill {
        r: g::grow(r, 1.5 * s, 1.5 * s),
        radius: r[3] / 2.0 + 1.5 * s,
        color: BLACK.fade(0.25 * k),
    });
    out.push(Prim::Fill {
        r: g::grow(r, s, s),
        radius: r[3] / 2.0 + s,
        color: SURFACE.fade(k),
    });
    // Opaque under the words, whatever alpha the line asked for.
    out.push(Prim::Fill {
        r,
        radius: r[3] / 2.0,
        color,
    });
    let y = r[1] + r[3] / 2.0;
    mark([r[0] + 15.0 * s, y], SURFACE.fade(k), color, s, out);
    let x = r[0] + 28.0 * s;
    out.push(Prim::text(
        [x, y - it.text[1] / 2.0, it.text[0], it.text[1]],
        &it.spec.text,
        it.font(),
        readable(color),
    ));
}

/// White words, or black ones on a light colour.
fn readable(on: Rgba) -> Rgba {
    let light = 0.299 * on.0 + 0.587 * on.1 + 0.114 * on.2 > 0.72;
    if light { INK } else { SURFACE }.fade(on.3 as f64)
}

fn mark(c: Pt, disc: Rgba, ink: Rgba, s: f64, out: &mut Vec<Prim>) {
    let r = [c[0] - 7.0 * s, c[1] - 7.0 * s, 14.0 * s, 14.0 * s];
    let font = Font {
        size: 9.5 * s,
        bold: true,
        mono: false,
    };
    out.push(Prim::Oval { r, color: disc });
    out.push(Prim::centred(r, "F", font, ink));
}

fn close_button(r: Rect, s: f64, k: f64, out: &mut Vec<Prim>) {
    out.push(Prim::Oval {
        r: g::grow(r, s, s),
        color: BLACK.fade(0.25 * k),
    });
    out.push(Prim::Oval {
        r,
        color: SURFACE.fade(k),
    });
    cross(r, s, k, out);
}

fn cross(r: Rect, s: f64, k: f64, out: &mut Vec<Prim>) {
    let [x, y, w, h] = g::grow(r, -5.5 * s, -5.5 * s);
    for pts in [vec![[x, y], [x + w, y + h]], vec![[x + w, y], [x, y + h]]] {
        out.push(Prim::Line {
            pts,
            closed: false,
            width: 1.6 * s,
            color: INK.fade(0.8 * k),
            dash: false,
        });
    }
}

/// What to paint for `it` at time `t`, in global points.
pub fn scene(it: &Item, t: f64, hover: bool) -> Vec<Prim> {
    let alpha = it.opacity(t);
    let mut out = Vec::new();
    if alpha <= 0.001 {
        return out;
    }
    let (k, s) = (it.progress(t), it.scale);
    let color = Rgba::of(it.spec.color.as_deref()).fade(alpha);
    // Words sit on a solid colour.
    let solid = Rgba(color.0, color.1, color.2, alpha as f32);
    let labelled = !it.spec.text.is_empty();
    match it.spec.shape {
        Shape::Erase => {}
        Shape::Card | Shape::Answer => {
            card(it, color, alpha, &mut out);
            return out;
        }
        Shape::Label => pill(it, solid, &mut out),
        Shape::Text => {
            let r = it.label_rect();
            let y = r[1] + r[3] / 2.0;
            mark([r[0] + 7.0 * s, y], solid, readable(solid), s, &mut out);
            let at = [r[0] + 18.0 * s, r[1], it.text[0], it.text[1]];
            for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                let shadow = [at[0] + dx * s, at[1] + dy * s, at[2], at[3]];
                out.push(Prim::text(shadow, &it.spec.text, it.font(), BLACK.fade(0.35 * alpha)));
            }
            out.push(Prim::text(at, &it.spec.text, it.font(), solid));
        }
        Shape::Step => {
            // A small pop: 0.6, 1.08, 1.
            let pop = if k < 0.7 {
                0.6 + 0.48 * k / 0.7
            } else {
                1.08 - 0.08 * (k - 0.7) / 0.3
            };
            let (c, r) = (it.place.anchor, g::BADGE * s * pop);
            let disc = |r: f64, color| Prim::Oval {
                r: [c[0] - r, c[1] - r, 2.0 * r, 2.0 * r],
                color,
            };
            out.push(disc(r + 2.0 * s, BLACK.fade(0.25 * alpha)));
            out.push(disc(r + s, SURFACE.fade(alpha)));
            out.push(disc(r - s, solid));
            let font = Font {
                size: 13.0 * s * pop,
                bold: true,
                mono: false,
            };
            let r = [c[0] - r, c[1] - r, 2.0 * r, 2.0 * r];
            out.push(Prim::centred(r, &it.spec.step.to_string(), font, readable(solid)));
            if labelled && k > 0.5 {
                pill(it, solid, &mut out);
            }
        }
        shape => {
            let w = line_width(it);
            let full = path(it);
            let pts = g::trim(&full, k);
            let closed = k >= 1.0 && matches!(shape, Shape::Box | Shape::Circle | Shape::Ellipse);
            let line = |width: f64, color: Rgba| Prim::Line {
                pts: pts.clone(),
                closed,
                width,
                color,
                dash: false,
            };
            if shape == Shape::Marker {
                out.push(line(w, color.fade(0.38)));
            } else {
                // A soft glow, a dark halo for light backgrounds, then the ink.
                out.push(line(w + 9.0 * s, color.fade(0.12)));
                out.push(line(w + 5.0 * s, color.fade(0.2)));
                out.push(line(w + 2.5 * s, BLACK.fade(0.28 * alpha)));
                out.push(line(w, color));
            }
            if shape == Shape::Box && k >= 1.0 {
                out.push(Prim::Fill {
                    r: it.place.rect,
                    radius: 8.0 * s,
                    color: color.fade(0.08),
                });
            }
            if shape == Shape::Arrow && k > 0.8 {
                head(it, w, color.fade((k - 0.8) / 0.2), &mut out);
            }
            if labelled && k > 0.6 {
                pill(it, solid.fade((k - 0.6) / 0.4), &mut out);
            }
        }
    }
    if hover {
        close_button(close_rect(it), s, alpha, &mut out);
    }
    out
}

fn head(it: &Item, w: f64, color: Rgba, out: &mut Vec<Prim>) {
    let (a, b) = (it.place.points[0], it.place.points[1]);
    let from = g::arrow_control(a, b, it.spec.straight, it.scale).unwrap_or(a);
    let angle = (b[1] - from[1]).atan2(b[0] - from[0]);
    let size = 11.0 * it.scale + 1.6 * w;
    let back = |spread: f64| {
        [
            b[0] - (angle + spread).cos() * size,
            b[1] - (angle + spread).sin() * size,
        ]
    };
    out.push(Prim::Polygon {
        pts: vec![b, back(-PI / 7.0), back(PI / 7.0)],
        color,
    });
}

fn card(it: &Item, accent: Rgba, k: f64, out: &mut Vec<Prim>) {
    let (Some(card), Some(r)) = (&it.card, it.card_rect()) else {
        return;
    };
    let s = it.scale;
    if let Some(target) = it.card_target() {
        // A thin dashed line from the card to what it is about.
        let from = g::edge_point(r, g::centre(target));
        let to = g::edge_point(g::grow(target, 4.0 * s, 4.0 * s), from);
        if g::dist(from, to) > 12.0 * s && !g::contains(r, to) {
            out.push(Prim::Line {
                pts: vec![from, to],
                closed: false,
                width: 1.5 * s,
                color: accent.fade(0.8),
                dash: true,
            });
            out.push(Prim::Oval {
                r: [to[0] - 3.0 * s, to[1] - 3.0 * s, 6.0 * s, 6.0 * s],
                color: accent,
            });
        }
    }
    for (d, shade) in [(4.0, 0.06), (2.0, 0.10), (1.0, 0.16)] {
        out.push(Prim::Fill {
            r: g::grow(r, d * s, d * s),
            radius: (12.0 + d) * s,
            color: BLACK.fade(shade * k),
        });
    }
    out.push(Prim::Fill {
        r,
        radius: 12.0 * s,
        color: SURFACE.fade(k),
    });
    out.push(Prim::Fill {
        r: [r[0] + 4.0 * s, r[1] + 10.0 * s, 3.0 * s, r[3] - 20.0 * s],
        radius: 1.5 * s,
        color: accent,
    });
    let small = |bold| Font {
        size: 11.0 * s,
        bold,
        mono: false,
    };
    let head = HEADER * s;
    let solid = Rgba(accent.0, accent.1, accent.2, k as f32);
    let middle = r[1] + head / 2.0;
    mark([r[0] + 21.0 * s, middle], solid, readable(solid), s, out);
    out.push(Prim::text(
        [r[0] + 34.0 * s, middle - 8.0 * s, 90.0 * s, 16.0 * s],
        "Freefall",
        small(false),
        INK2.fade(k),
    ));
    if it.spec.shape == Shape::Answer {
        let copy = copy_rect(r, s);
        out.push(Prim::Fill {
            r: copy,
            radius: copy[3] / 2.0,
            color: INK.fade(0.06 * k),
        });
        let word = if it.copied { "Copied" } else { "Copy" };
        out.push(Prim::centred(copy, word, small(true), INK2.fade(k)));
        cross(close_rect(it), s, k, out);
    }
    let view = [r[0], r[1] + head, r[2], r[3] - head - 4.0 * s];
    out.push(Prim::Clip(view));
    let origin = [r[0], r[1] + head - it.scroll];
    let seen = |p: &Prim| p.bounds().is_none_or(|b| g::intersects(b, view));
    out.extend(card.body.iter().map(|p| p.clone().moved(origin, k)).filter(seen));
    out.push(Prim::Unclip);
}

/// Everything `prims` may touch, one pixel of slack around it.
pub fn extent(prims: &[Prim]) -> Option<Rect> {
    // A clipped body never reaches past its card.
    let mut clip = None;
    let mut all: Option<Rect> = None;
    for p in prims {
        match p {
            Prim::Clip(r) => clip = Some(*r),
            Prim::Unclip => clip = None,
            _ => {
                if let (None, Some(b)) = (clip, p.bounds()) {
                    all = Some(all.map_or(b, |a| g::union(a, b)));
                }
            }
        }
    }
    all.map(|r| g::grow(r, 1.0, 1.0))
}
