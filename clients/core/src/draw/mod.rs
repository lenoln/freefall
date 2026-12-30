//! Drawing on the user's screen (`x-draw` in
//! protocol/freefall-protocol.v1.json): shapes, ink and the written answer.
//! Mirrors `Draw.swift`, `DrawGeometry.swift` and `DrawOverlay.swift` of the
//! macOS app. Everything here is pure: a client's overlay backend
//! ([`Overlay`]) only measures text, says what is under a drawing and paints
//! the [`scene::Prim`]s. Drawing never posts input, in any mode.
//!
//! The lines are read by the brain's own parser (`freefall-lines`), so
//! both sides agree on limits, colours and text that asks for a secret.

pub mod card;
pub mod geometry;
pub mod scene;
pub mod store;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use freefall_lines::{Elements, Parsed, parse_line};
use serde_json::{Map, Value, json};

use crate::privacy::TargetBinding;
pub use geometry::{Placement, Pt, Rect};
pub use store::{Hit, HitPart, Item, Store};

/// Drawings on screen at once (the oldest one not kept goes first) and kept ones.
pub const MAX_ON_SCREEN: usize = 24;
pub const MAX_KEPT: usize = 8;
/// Seconds a drawing stays before it fades (unless kept).
pub const LIFE: f64 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Box,
    Circle,
    Ellipse,
    Line,
    Arrow,
    Stroke,
    Step,
    Label,
    Card,
    Text,
    Pen,
    Marker,
    Erase,
    Answer,
}

impl Shape {
    fn of(verb: &str) -> Option<Shape> {
        Some(match verb {
            "box" | "highlight" => Shape::Box,
            "circle" => Shape::Circle,
            "ellipse" => Shape::Ellipse,
            "line" => Shape::Line,
            "arrow" => Shape::Arrow,
            "stroke" => Shape::Stroke,
            "step" => Shape::Step,
            "label" => Shape::Label,
            "card" => Shape::Card,
            "text" => Shape::Text,
            "pen" => Shape::Pen,
            "marker" => Shape::Marker,
            "erase" => Shape::Erase,
            "answer" => Shape::Answer,
            _ => return None,
        })
    }
    /// Drawn along its path at a pace.
    pub fn is_paced(self) -> bool {
        matches!(self, Shape::Pen | Shape::Marker | Shape::Stroke)
    }
    pub fn is_card(self) -> bool {
        matches!(self, Shape::Card | Shape::Answer)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub shape: Shape,
    /// Frame pixels: box, ellipse and erase X Y W H; circle X Y R; line and
    /// arrow X1 Y1 X2 Y2; stroke, pen and marker the points (absolute);
    /// step, label, card, text and answer X Y. Empty for `#N`, `erase @id`
    /// and `answer "..."`.
    pub nums: Vec<i64>,
    pub element: Option<u32>,
    pub step: i64,
    /// The label, or the text of label, card, text and answer.
    pub text: String,
    pub id: Option<String>,
    pub color: Option<String>,
    pub keep: bool,
    pub width: Option<f64>,
    pub speed: Option<f64>,
    pub straight: bool,
}

impl Spec {
    pub fn new(shape: Shape) -> Spec {
        Spec {
            shape,
            nums: Vec::new(),
            element: None,
            step: 1,
            text: String::new(),
            id: None,
            color: None,
            keep: false,
            width: None,
            speed: None,
            straight: false,
        }
    }

    fn read(shape: Shape, a: &Map<String, Value>) -> Spec {
        let int = |k: &str| a.get(k).and_then(Value::as_i64);
        let text = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_string);
        let flag = |k: &str| a.get(k) == Some(&Value::Bool(true));
        let pairs = |k: &str| -> Vec<i64> {
            let list = a.get(k).and_then(Value::as_array).into_iter().flatten();
            list.flat_map(|p| p.as_array().into_iter().flatten())
                .filter_map(Value::as_i64)
                .collect()
        };
        let mut nums: Vec<i64> = match shape {
            Shape::Line | Shape::Arrow => ["x1", "y1", "x2", "y2"].iter().filter_map(|k| int(k)).collect(),
            Shape::Stroke => pairs("pts"),
            _ => ["x", "y", "w", "h", "r"].iter().filter_map(|k| int(k)).collect(),
        };
        // Pen and marker moves are relative: make them absolute.
        for d in pairs("moves").chunks_exact(2) {
            let n = nums.len();
            nums.extend([nums[n - 2] + d[0], nums[n - 1] + d[1]]);
        }
        Spec {
            nums,
            element: int("el").map(|n| n as u32),
            step: int("n").unwrap_or(1),
            text: text("text").or(text("label")).unwrap_or_default(),
            id: text("id"),
            color: text("color"),
            keep: flag("keep"),
            width: int("width").map(|w| w as f64),
            speed: int("speed").map(|s| s as f64),
            straight: flag("straight"),
            ..Spec::new(shape)
        }
    }
}

/// A line that only shows something.
#[derive(Debug, Clone, PartialEq)]
pub enum Show {
    Clear,
    Draw(Spec),
}

impl Show {
    pub fn element(&self) -> Option<u32> {
        match self {
            Show::Clear => None,
            Show::Draw(s) => s.element,
        }
    }
}

/// Read `line` when it draws or points: None for every other line. `frame`
/// is the size of the screenshot it was written for, `element` the number the
/// brain resolved in the turn's table (`#N` lines). `point X Y "label"` is a
/// ring there and `point #N` a box around the element: this client has no
/// companion to fly to the place, as the macOS app does.
pub fn parse(line: &str, frame: [u32; 2], element: Option<u32>) -> Option<Result<Show, String>> {
    let line = line.trim();
    let end = line.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(line.len());
    let (word, rest) = line.split_at(end);
    let verb = freefall_lines::draw::alias(&word.to_ascii_lowercase());
    let points = verb == "point" && rest.trim_start().starts_with(|c: char| c == '#' || c.is_ascii_digit());
    if !points && !freefall_lines::draw::is_draw_verb(&verb) {
        return None;
    }
    let elements = element.map(|n| Elements {
        table: Value::Null,
        items: BTreeMap::from([(n as i64, json!({}))]),
    });
    let [w, h] = frame.map(|v| Some(v as i64));
    let cmd = match parse_line(line, w, h, 0, elements.as_ref(), true) {
        Some(Parsed::Command(c)) => c,
        Some(Parsed::Rejected(r)) => return Some(Err(r.reason)),
        None => return Some(Err(format!("unreadable {verb} line"))),
    };
    let base = cmd.verb.strip_prefix("el_").unwrap_or(&cmd.verb);
    Some(Ok(match base {
        "clear" => Show::Clear,
        "point" => Show::Draw(Spec::read(Shape::Box, &cmd.args)),
        "point_at" => {
            let mut ring = Spec::read(Shape::Circle, &cmd.args);
            ring.nums.push((frame[0] as i64 / 100).max(8));
            Show::Draw(ring)
        }
        v => match Shape::of(v) {
            Some(shape) => Show::Draw(Spec::read(shape, &cmd.args)),
            None => return Some(Err(format!("unknown drawing {v}"))),
        },
    }))
}

/// Straight sRGB, 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba(pub f32, pub f32, pub f32, pub f32);

impl Rgba {
    pub const fn hex(v: u32) -> Rgba {
        let [_, r, g, b] = v.to_be_bytes();
        Rgba(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)
    }
    pub fn fade(self, k: f64) -> Rgba {
        Rgba(self.0, self.1, self.2, self.3 * k as f32)
    }
    /// A colour name or `#RRGGBB[AA]` as the parser lets through; the app's
    /// orange without one.
    pub fn of(name: Option<&str>) -> Rgba {
        let v = match name.unwrap_or_default() {
            "red" => 0xFF3B30,
            "orange" => 0xFF9500,
            "yellow" => 0xFFCC00,
            "green" => 0x34C759,
            "mint" => 0x00C7BE,
            "teal" => 0x30B0C7,
            "cyan" => 0x32ADE6,
            "blue" => 0x007AFF,
            "indigo" => 0x5856D6,
            "purple" => 0xAF52DE,
            "pink" => 0xFF2D55,
            "brown" => 0xA2845E,
            "gray" => 0x8E8E93,
            "white" => 0xFFFFFF,
            "black" => 0x000000,
            hex => {
                let Some(d) = hex
                    .strip_prefix('#')
                    .filter(|d| d.is_ascii() && matches!(d.len(), 6 | 8))
                else {
                    return ACCENT;
                };
                let Ok(rgb) = u32::from_str_radix(&d[..6], 16) else {
                    return ACCENT;
                };
                let alpha = u32::from_str_radix(&d[6..], 16).unwrap_or(255);
                return Rgba::hex(rgb).fade(alpha.max(0x40) as f64 / 255.0);
            }
        };
        Rgba::hex(v)
    }
}

pub const ACCENT: Rgba = Rgba::hex(0xFF6233);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Font {
    /// Height in pixels.
    pub size: f64,
    pub bold: bool,
    pub mono: bool,
}

/// Text size as the overlay will paint it.
pub trait Measure {
    /// `[width, height]` of `text` wrapped at `max_width`.
    fn text(&self, text: &str, font: Font, max_width: f64) -> [f64; 2];
}

/// What lies under a drawing.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Under {
    /// The window at the drawing's centre and its top-left corner: the
    /// drawing follows it.
    pub window: Option<(isize, Pt)>,
    /// Frames of password fields, global points. Never their values.
    pub secure: Vec<Rect>,
}

/// The store is shared with the thread that paints.
pub type SharedStore = Arc<Mutex<Store>>;

/// The OS half of drawing.
pub trait Overlay {
    fn store(&self) -> SharedStore;
    /// Each display's bounds (global points) and its interface scale (1.0 at 96 DPI).
    fn displays(&self) -> Vec<(Rect, f64)>;
    fn pointer(&self) -> Pt;
    fn measure(&self) -> &dyn Measure;
    /// The window at `at` and the password fields that may lie in `area`. With a
    /// `target` only that app is read. An error means nobody can tell whether a
    /// password field is there, so nothing is drawn.
    fn under(&mut self, area: Rect, at: Pt, target: Option<TargetBinding>) -> Result<Under, String>;
    /// The store changed: paint it.
    fn wake(&self);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(line: &str) -> Spec {
        match parse(line, [1280, 800], Some(3)) {
            Some(Ok(Show::Draw(s))) => s,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn reads_every_shape_of_the_protocol() {
        let b = draw(r#"box 10 20 30 40 "Save" @save color=blue keep width=5"#);
        assert_eq!((b.shape, b.nums.as_slice()), (Shape::Box, &[10, 20, 30, 40][..]));
        assert_eq!((b.text.as_str(), b.id.as_deref()), ("Save", Some("save")));
        assert_eq!((b.color.as_deref(), b.keep, b.width), (Some("blue"), true, Some(5.0)));
        assert_eq!(draw("highlight 1 2 3 4").shape, Shape::Box);
        assert_eq!(draw("circle 100 100 20").nums, [100, 100, 20]);
        assert_eq!(draw("ellipse #3").element, Some(3));
        assert!(draw("arrow 1 2 30 40 straight").straight);
        assert_eq!(draw("stroke 1 2 3 4 5 6").nums, [1, 2, 3, 4, 5, 6]);
        let pen = draw("pen 10 10 5 0 0 5 speed=slow");
        assert_eq!(pen.nums, [10, 10, 15, 10, 15, 15], "moves are relative");
        assert_eq!(pen.speed, Some(300.0));
        let step = draw(r#"step 2 50 60 "Open it""#);
        assert_eq!((step.step, step.nums.as_slice()), (2, &[50, 60][..]));
        assert_eq!(draw(r#"card 5 6 "a\nb""#).text, "a\nb");
        assert_eq!(draw(r##"answer "# Hi""##).nums, Vec::<i64>::new());
        assert_eq!(draw("erase @save").id.as_deref(), Some("save"));
        assert_eq!(parse("clear", [10, 10], None), Some(Ok(Show::Clear)));
        let ring = draw(r#"point 5 6 "here""#);
        assert_eq!((ring.shape, ring.text.as_str()), (Shape::Circle, "here"));
        assert_eq!(ring.nums, [5, 6, 12]);
        assert_eq!(
            (draw("point #3").shape, draw("point #3").element),
            (Shape::Box, Some(3))
        );
    }

    #[test]
    fn other_lines_are_not_drawings_and_bad_ones_are_refused() {
        for line in [
            "click 1 2",
            "press #3",
            "say \"box\"",
            "point \"the Apply button\"",
            "wait 5",
            "",
        ] {
            assert_eq!(parse(line, [100, 100], None), None, "{line}");
        }
        for line in [
            "box 90 90 30 30",
            "circle 5 5 0",
            "box #3",
            "label 1 1",
            "line 1 1 1 1",
            "card 1 1 \"enter your password\"",
            "box 1 1 5 5 color=#ff000010",
        ] {
            assert!(matches!(parse(line, [100, 100], None), Some(Err(_))), "{line}");
        }
    }

    #[test]
    fn colours_by_name_and_hex_never_fade_to_nothing() {
        assert_eq!(Rgba::of(None), ACCENT);
        assert_eq!(Rgba::of(Some("white")), Rgba(1.0, 1.0, 1.0, 1.0));
        assert_eq!(Rgba::of(Some("#0000ff")), Rgba(0.0, 0.0, 1.0, 1.0));
        assert!(Rgba::of(Some("#0000ff00")).3 >= 0.25);
    }
}
