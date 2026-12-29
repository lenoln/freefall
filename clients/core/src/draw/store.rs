//! Every drawing on screen, with its limits, and what the brain should hear
//! about them (`draw.event`). Port of `DrawBoard`, `DrawingStore` and
//! `DrawHitTest`.

use std::collections::HashMap;
use std::time::Instant;

use super::card::{self, Card};
use super::geometry::{self as g, Placement, Pt, Rect};
use super::{Font, LIFE, MAX_KEPT, MAX_ON_SCREEN, Measure, Rgba, Shape, Spec, scene};
use crate::protocol::{AxElement, DrawBy, DrawEvent, DrawKind};

const FADE_IN: f64 = 0.15;
const FADE_OUT: f64 = 0.8;
/// A drawing that moved is reported once it stood still this long, not on
/// every step of a window being dragged.
const SETTLE: f64 = 0.5;

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: u64,
    pub spec: Spec,
    pub place: Placement,
    pub start: f64,
    /// When it starts fading; None when kept.
    pub until: Option<f64>,
    pub draw_time: f64,
    /// The window it follows.
    pub window: Option<isize>,
    /// The element it was drawn on.
    pub element: Option<AxElement>,
    /// The display it is on and that display's scale.
    pub bounds: Rect,
    pub scale: f64,
    /// Measured size of the label or text.
    pub text: [f64; 2],
    pub card: Option<Card>,
    pub scroll: f64,
    pub copied: bool,
    /// Counts changes that need a repaint.
    pub rev: u32,
}

impl Item {
    pub fn new(spec: Spec, place: Placement, (bounds, scale): (Rect, f64), m: &dyn Measure) -> Item {
        let mut it = Item {
            id: 0,
            start: 0.0,
            until: None,
            draw_time: 0.45,
            window: None,
            element: None,
            bounds,
            scale,
            text: [0.0; 2],
            card: None,
            scroll: 0.0,
            copied: false,
            rev: 0,
            place,
            spec,
        };
        if it.spec.shape.is_card() {
            let accent = Rgba::of(it.spec.color.as_deref());
            let answer = it.spec.shape == Shape::Answer;
            it.card = Some(card::layout(&it.spec.text, answer, accent, scale, m));
        } else if !it.spec.text.is_empty() {
            let wide = if it.spec.shape == Shape::Text { 1000.0 } else { 280.0 };
            it.text = m.text(&it.spec.text, it.font(), wide * scale);
        }
        if it.spec.shape.is_paced() {
            let speed = it.spec.speed.unwrap_or(match it.spec.shape {
                Shape::Marker => 900.0,
                Shape::Stroke => 1400.0,
                _ => 700.0,
            });
            it.draw_time = g::duration(&it.place.points, speed * scale);
        }
        it
    }

    pub fn font(&self) -> Font {
        let size = if self.spec.shape == Shape::Text { 15.0 } else { 12.5 };
        Font {
            size: size * self.scale,
            bold: true,
            mono: false,
        }
    }

    fn kept(&self) -> bool {
        self.spec.keep || self.spec.shape == Shape::Answer
    }

    pub fn opacity(&self, t: f64) -> f64 {
        let fade_in = ((t - self.start) / FADE_IN).clamp(0.0, 1.0);
        let fade_out = self
            .until
            .map_or(1.0, |u| ((u + FADE_OUT - t) / FADE_OUT).clamp(0.0, 1.0));
        fade_in * fade_out
    }

    /// 0 to 1 of the path drawn so far.
    pub fn progress(&self, t: f64) -> f64 {
        let u = ((t - self.start) / self.draw_time).clamp(0.0, 1.0);
        if self.spec.shape.is_paced() {
            u
        } else {
            1.0 - (1.0 - u).powi(3)
        }
    }

    /// Looks different from one frame to the next.
    pub fn animating(&self, t: f64) -> bool {
        t < self.start + self.draw_time.max(FADE_IN) + 0.1 || self.until.is_some_and(|u| t >= u)
    }

    /// The label's pill, or the line of a `text`.
    pub fn label_rect(&self) -> Rect {
        let (s, p) = (self.scale, &self.place);
        if self.spec.shape == Shape::Text {
            let [x, y] = p.anchor;
            return [x, y - self.text[1] / 2.0, self.text[0] + 18.0 * s, self.text[1]];
        }
        let (w, h) = (self.text[0] + 38.0 * s, (self.text[1] + 8.0 * s).max(22.0 * s));
        let b = self.bounds;
        // The pill's top centre: beside the shape when there is room, else
        // under it, else over it.
        let [x, y] = match self.spec.shape {
            Shape::Label => p.anchor,
            Shape::Arrow | Shape::Line => {
                // At the tail, away from the head.
                let (a, tip) = (p.points[0], p.points[p.points.len() - 1]);
                [
                    a[0],
                    if a[1] <= tip[1] {
                        a[1] - h - 8.0 * s
                    } else {
                        a[1] + 8.0 * s
                    },
                ]
            }
            Shape::Step => {
                let away = (g::BADGE + 6.0) * s + w / 2.0;
                let left = p.anchor[0] - away;
                let room = left - w / 2.0 >= b[0] + 8.0 * s;
                [if room { left } else { p.anchor[0] + away }, p.anchor[1] - h / 2.0]
            }
            _ => {
                let c = g::centre(p.rect);
                let (right, bottom) = (p.rect[0] + p.rect[2], p.rect[1] + p.rect[3]);
                if right + 18.0 * s + w <= b[0] + b[2] {
                    [right + 10.0 * s + w / 2.0, c[1] - h / 2.0]
                } else if bottom + 16.0 * s + h <= b[1] + b[3] {
                    [c[0], bottom + 8.0 * s]
                } else {
                    [c[0], p.rect[1] - h - 8.0 * s]
                }
            }
        };
        // Whole on the display wherever it was put.
        let clamp = |v: f64, lo: f64, hi: f64| v.min(hi).max(lo);
        [
            clamp(x - w / 2.0, b[0] + 2.0 * s, b[0] + b[2] - w - 2.0 * s),
            clamp(y, b[1] + 2.0 * s, b[1] + b[3] - h - 2.0 * s),
            w,
            h,
        ]
    }

    /// What a card is about: None for an answer without a place.
    pub fn card_target(&self) -> Option<Rect> {
        if self.element.is_some() {
            return Some(self.place.rect);
        }
        let [x, y] = self.place.anchor;
        (!self.spec.nums.is_empty()).then_some([x - 1.0, y - 1.0, 2.0, 2.0])
    }

    pub fn card_rect(&self) -> Option<Rect> {
        let c = self.card.as_ref()?;
        Some(g::place_card(c.size, self.card_target(), self.bounds, self.scale))
    }

    /// Everything that covers the app under it, for the password field check.
    pub fn covers(&self) -> Vec<Rect> {
        let mut out: Vec<Rect> = self.card_rect().into_iter().collect();
        let pad = 4.0 * self.scale;
        match self.spec.shape {
            Shape::Card | Shape::Answer | Shape::Label | Shape::Text => {}
            _ => {
                let ink = pad + scene::line_width(self) / 2.0;
                let curve = g::union(self.place.rect, g::bounding(&scene::path(self)));
                let solid = matches!(self.spec.shape, Shape::Step);
                out.push(g::grow(if solid { self.place.rect } else { curve }, ink, ink));
            }
        }
        if self.card.is_none() && !self.spec.text.is_empty() {
            out.push(g::grow(self.label_rect(), pad, pad));
        }
        out
    }
}

const CLOSE: f64 = 18.0;

/// The close button of a drawing under the pointer, or of the answer card.
pub fn close_rect(it: &Item) -> Rect {
    let (p, s) = (&it.place, it.scale);
    if let Some(r) = it.card_rect() {
        return [r[0] + r[2] - 28.0 * s, r[1] + 8.0 * s, CLOSE * s, CLOSE * s];
    }
    let [x, y] = match it.spec.shape {
        Shape::Arrow | Shape::Line => p.points[0],
        Shape::Step => [p.anchor[0] + 14.0 * s, p.anchor[1] - 14.0 * s],
        Shape::Label | Shape::Text => {
            let r = it.label_rect();
            [r[0] + r[2], r[1]]
        }
        _ => [p.rect[0] + p.rect[2], p.rect[1]],
    };
    let half = CLOSE * s / 2.0;
    [x - half, y - half, 2.0 * half, 2.0 * half]
}

/// The Copy button of an answer card at `card`.
pub fn copy_rect(card: Rect, s: f64) -> Rect {
    [card[0] + card[2] - 88.0 * s, card[1] + 7.0 * s, 54.0 * s, 20.0 * s]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitPart {
    Shape,
    Close,
    Card,
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub id: u64,
    pub part: HitPart,
}

pub struct Store {
    items: Vec<Item>,
    pub hover: Option<u64>,
    /// The user turned drawing off: new lines are refused.
    paused: bool,
    /// Drive mode: the agent clicks where drawings may be, so none takes clicks.
    pub click_through: bool,
    next_id: u64,
    events: Vec<DrawEvent>,
    /// When drawings last moved, by id.
    moved: HashMap<u64, f64>,
    /// Top-left corners of followed windows.
    origins: HashMap<isize, Pt>,
    clock: Instant,
}

impl Default for Store {
    fn default() -> Store {
        Store {
            items: Vec::new(),
            hover: None,
            paused: false,
            click_through: false,
            next_id: 1,
            events: Vec::new(),
            moved: HashMap::new(),
            origins: HashMap::new(),
            clock: Instant::now(),
        }
    }
}

impl Store {
    pub fn items(&self) -> &[Item] {
        &self.items
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    /// The clock drawings run on.
    pub fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    fn event(&mut self, kind: DrawKind, ids: Vec<String>, by: DrawBy) {
        let ids = (!ids.is_empty()).then_some(ids);
        self.events.push(DrawEvent {
            kind,
            ids,
            by: Some(by),
        });
    }

    pub fn take_events(&mut self) -> Vec<DrawEvent> {
        std::mem::take(&mut self.events)
    }

    /// Show `it` from time `t`; one with the same @id is replaced. The error
    /// is the client error the brain gets.
    pub fn add(&mut self, mut it: Item, t: f64) -> Result<u64, String> {
        if self.paused {
            return Err("draw_paused: the user turned drawing off".into());
        }
        let same = |o: &Item| it.spec.id.is_some() && o.spec.id == it.spec.id;
        let old = self.items.iter().position(same);
        let kept = self.items.iter().filter(|o| o.kept() && !same(o)).count();
        if it.kept() && kept >= MAX_KEPT {
            return Err(format!(
                "draw_limit: at most {MAX_KEPT} kept drawings; erase some first"
            ));
        }
        if let Some(i) = old {
            self.items.remove(i);
        } else if self.items.len() >= MAX_ON_SCREEN {
            let oldest = self.items.iter().position(|o| !o.kept());
            let i = oldest.ok_or(format!("draw_limit: {MAX_ON_SCREEN} drawings on screen; clear first"))?;
            self.items.remove(i);
        }
        it.id = self.next_id;
        self.next_id += 1;
        it.start = t;
        it.until = (!it.kept()).then_some(t + it.draw_time + LIFE);
        let id = it.id;
        self.items.push(it);
        Ok(id)
    }

    /// Follow `window`, whose top-left corner is at `origin`.
    pub fn follow(&mut self, id: u64, window: isize, origin: Pt) {
        if let Some(it) = self.items.iter_mut().find(|it| it.id == id) {
            it.window = Some(window);
            self.origins.entry(window).or_insert(origin);
        }
    }

    pub fn windows(&self) -> Vec<isize> {
        let mut out: Vec<isize> = self.items.iter().filter_map(|it| it.window).collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Where a followed window is now; None: closed or minimized, and its
    /// drawings go with it.
    pub fn track(&mut self, window: isize, origin: Option<Pt>, t: f64) {
        let Some(at) = origin else {
            self.origins.remove(&window);
            self.dismiss_window(window, DrawBy::Client);
            return;
        };
        let old = self.origins.insert(window, at).unwrap_or(at);
        let (dx, dy) = (at[0] - old[0], at[1] - old[1]);
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        for it in self.items.iter_mut().filter(|it| it.window == Some(window)) {
            it.place.shift(dx, dy);
            it.rev += 1;
            self.moved.insert(it.id, t);
        }
    }

    /// The displays as they are now: a drawing dragged to another one lays its
    /// label and card out there.
    pub fn set_displays(&mut self, displays: &[(Rect, f64)]) {
        for it in &mut self.items {
            let at = if it.card_target().is_some() || it.card.is_none() {
                it.place.anchor
            } else {
                g::centre(it.bounds)
            };
            // The scale stays: sizes were measured with it.
            if let Some((b, _)) = g::display_at(displays, at)
                && b != it.bounds
            {
                it.bounds = b;
                it.rev += 1;
            }
        }
    }

    /// The element of drawing `id` as read again: moved, or gone.
    pub fn track_element(&mut self, id: u64, now: Option<(AxElement, Rect)>, t: f64) {
        let Some(i) = self.items.iter().position(|it| it.id == id) else {
            return;
        };
        let Some((element, r)) = now else {
            self.dismiss(id, DrawBy::Client);
            return;
        };
        let it = &mut self.items[i];
        it.element = Some(element);
        let Some(place) = g::place_on(&it.spec, r, it.bounds, it.scale) else {
            return;
        };
        // The frame's rounding is not a move.
        let away = |a: f64, b: f64| (a - b).abs() > 3.0;
        if (0..4).any(|k| away(place.rect[k], it.place.rect[k])) {
            it.place = place;
            it.rev += 1;
            self.moved.insert(id, t);
        }
    }

    fn remove(&mut self, gone: impl Fn(&Item) -> bool) -> Vec<Item> {
        let (out, rest) = std::mem::take(&mut self.items).into_iter().partition(gone);
        self.items = rest;
        out
    }

    pub fn erase_id(&mut self, name: &str) {
        self.remove(|it| it.spec.id.as_deref() == Some(name));
    }

    /// The eraser: every drawing that touches `r` goes.
    pub fn erase_area(&mut self, r: Rect) {
        self.remove(|it| {
            g::intersects(g::grow(it.place.rect, 2.0, 2.0), r)
                || g::contains(r, it.place.anchor)
                || it.card_rect().is_some_and(|c| g::intersects(c, r))
        });
    }

    /// `clear` from the model is silent; the user's Esc or menu is not.
    pub fn clear(&mut self, by_user: bool) {
        let gone = self.remove(|_| true);
        self.moved.clear();
        self.origins.clear();
        if by_user && !gone.is_empty() {
            self.event(DrawKind::Cleared, names(&gone), DrawBy::User);
        }
    }

    pub fn dismiss(&mut self, id: u64, by: DrawBy) {
        let gone = self.remove(|it| it.id == id);
        if !gone.is_empty() {
            self.event(DrawKind::Dismissed, names(&gone), by);
        }
    }

    pub fn dismiss_window(&mut self, window: isize, by: DrawBy) {
        let gone = self.remove(|it| it.window == Some(window));
        if !gone.is_empty() {
            self.event(DrawKind::Dismissed, names(&gone), by);
        }
    }

    pub fn set_paused(&mut self, on: bool) {
        if self.paused == on {
            return;
        }
        self.paused = on;
        self.clear(false);
        let kind = if on { DrawKind::Paused } else { DrawKind::Resumed };
        self.event(kind, Vec::new(), DrawBy::User);
    }

    pub fn scroll(&mut self, id: u64, by: f64) {
        if let Some(it) = self.items.iter_mut().find(|it| it.id == id)
            && let Some(c) = &it.card
        {
            let to = (it.scroll + by).clamp(0.0, c.overflow(it.scale));
            it.rev += (to != it.scroll) as u32;
            it.scroll = to;
        }
    }

    pub fn mark_copied(&mut self, id: u64) {
        if let Some(it) = self.items.iter_mut().find(|it| it.id == id) {
            it.copied = true;
            it.rev += 1;
        }
    }

    /// Drop faded drawings and report the ones that moved and settled.
    pub fn tick(&mut self, t: f64) {
        self.remove(|it| it.until.is_some_and(|u| t > u + FADE_OUT));
        let items = &self.items;
        self.moved.retain(|id, _| items.iter().any(|it| it.id == *id));
        let settled = |it: &&Item| self.moved.get(&it.id).is_some_and(|at| t - at >= SETTLE);
        let (named, unnamed): (Vec<&Item>, Vec<&Item>) =
            self.items.iter().filter(settled).partition(|it| it.spec.id.is_some());
        let (ids, any) = (names(named), !unnamed.is_empty());
        self.moved.retain(|_, at| t - *at < SETTLE);
        if !ids.is_empty() {
            self.event(DrawKind::Moved, ids, DrawBy::Client);
        }
        if any {
            self.event(DrawKind::Moved, Vec::new(), DrawBy::Client);
        }
    }

    /// What a click at `p` lands on, topmost first. Cards take their whole
    /// area; shapes only their outline, label, badge or close button, so the
    /// inside of a box stays the app's.
    pub fn hit(&self, p: Pt, t: f64) -> Option<Hit> {
        if self.click_through {
            return None;
        }
        let hit = |it: &Item, part| Some(Hit { id: it.id, part });
        if let Some(it) = self.items.iter().find(|it| Some(it.id) == self.hover)
            && it.card.is_none()
            && g::contains(g::grow(close_rect(it), 3.0, 3.0), p)
        {
            return hit(it, HitPart::Close);
        }
        for it in self.items.iter().rev().filter(|it| it.opacity(t) > 0.3) {
            if let Some(r) = it.card_rect() {
                if !g::contains(r, p) {
                    continue;
                }
                let answer = it.spec.shape == Shape::Answer;
                return hit(
                    it,
                    if answer && g::contains(copy_rect(r, it.scale), p) {
                        HitPart::Copy
                    } else if answer && g::contains(close_rect(it), p) {
                        HitPart::Close
                    } else {
                        HitPart::Card
                    },
                );
            }
            let on_label = !it.spec.text.is_empty() && g::contains(it.label_rect(), p);
            let on_badge = it.spec.shape == Shape::Step && g::contains(it.place.rect, p);
            let near = (scene::line_width(it) / 2.0 + 4.0 * it.scale).max(6.0 * it.scale);
            if on_label || on_badge || g::path_distance(&scene::path(it), p) <= near {
                return hit(it, HitPart::Shape);
            }
        }
        None
    }
}

fn names<'a>(items: impl IntoIterator<Item = &'a Item>) -> Vec<String> {
    items.into_iter().filter_map(|it| it.spec.id.clone()).take(32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::FakeMeasure;

    const D: (Rect, f64) = ([0.0, 0.0, 1000.0, 800.0], 1.0);

    fn at(shape: Shape, r: Rect, id: Option<&str>) -> Item {
        let spec = Spec {
            id: id.map(str::to_string),
            ..Spec::new(shape)
        };
        let place = Placement {
            rect: r,
            points: vec![[r[0], r[1]], [r[0] + r[2], r[1] + r[3]]],
            anchor: [r[0], r[1]],
        };
        Item::new(spec, place, D, &FakeMeasure)
    }
    fn boxed(x: f64, id: Option<&str>) -> Item {
        at(Shape::Box, [x, 100.0, 50.0, 50.0], id)
    }
    fn keep(mut it: Item) -> Item {
        it.spec.keep = true;
        it
    }
    fn event(kind: DrawKind, ids: &[&str], by: DrawBy) -> DrawEvent {
        DrawEvent {
            kind,
            ids: (!ids.is_empty()).then(|| ids.iter().map(|i| i.to_string()).collect()),
            by: Some(by),
        }
    }

    #[test]
    fn the_oldest_not_kept_drawing_makes_room_and_kept_ones_are_limited() {
        let mut s = Store::default();
        let first = s.add(keep(boxed(0.0, None)), 0.0).unwrap();
        for i in 1..MAX_ON_SCREEN {
            s.add(boxed(i as f64, None), 0.0).unwrap();
        }
        s.add(boxed(500.0, None), 0.0).unwrap();
        assert_eq!(s.items().len(), MAX_ON_SCREEN);
        assert_eq!((s.items()[0].id, s.items()[1].place.rect[0]), (first, 2.0));

        let mut s = Store::default();
        for i in 0..MAX_KEPT {
            s.add(keep(boxed(0.0, Some(&format!("k{i}")))), 0.0).unwrap();
        }
        let more = s.add(keep(boxed(0.0, None)), 0.0).unwrap_err();
        assert!(more.starts_with("draw_limit"), "{more}");
        s.add(keep(boxed(9.0, Some("k3"))), 0.0).unwrap();
        assert_eq!(s.items().len(), MAX_KEPT, "the same @id replaces it");
    }

    #[test]
    fn drawings_fade_after_their_life_and_kept_ones_stay() {
        let mut s = Store::default();
        s.add(boxed(0.0, None), 1.0).unwrap();
        s.add(keep(boxed(0.0, None)), 1.0).unwrap();
        s.add(at(Shape::Answer, [0.0; 4], None), 1.0).unwrap();
        let it = s.items()[0].clone();
        assert_eq!((it.opacity(1.0), it.opacity(3.0)), (0.0, 1.0));
        assert!(it.animating(1.2) && !it.animating(3.0) && it.animating(7.6));
        assert!(it.opacity(7.8) < 1.0);
        s.tick(8.0);
        assert_eq!(s.items().len(), 3);
        s.tick(8.3);
        assert_eq!(s.items().len(), 2);
        assert!(s.take_events().is_empty(), "fading is not news");
    }

    #[test]
    fn the_brain_hears_what_the_user_did_and_not_what_it_did() {
        let mut s = Store::default();
        s.add(boxed(0.0, Some("a")), 0.0).unwrap();
        s.clear(false);
        s.clear(true);
        assert!(s.take_events().is_empty(), "its own clear, then nothing to clear");
        s.add(boxed(0.0, Some("a")), 0.0).unwrap();
        s.add(boxed(0.0, None), 0.0).unwrap();
        s.clear(true);
        assert_eq!(s.take_events(), [event(DrawKind::Cleared, &["a"], DrawBy::User)]);
        let id = s.add(boxed(0.0, Some("b")), 0.0).unwrap();
        s.dismiss(id, DrawBy::User);
        s.dismiss(id, DrawBy::User);
        assert_eq!(s.take_events(), [event(DrawKind::Dismissed, &["b"], DrawBy::User)]);
        s.set_paused(true);
        assert!(s.add(boxed(0.0, None), 0.0).unwrap_err().starts_with("draw_paused"));
        s.set_paused(false);
        let kinds: Vec<DrawKind> = s.take_events().iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [DrawKind::Paused, DrawKind::Resumed]);
    }

    #[test]
    fn drawings_follow_their_window_and_report_once_it_stands_still() {
        let mut s = Store::default();
        let id = s.add(keep(boxed(10.0, Some("a"))), 0.0).unwrap();
        s.follow(id, 7, [100.0, 100.0]);
        assert_eq!(s.windows(), [7]);
        s.track(7, Some([105.0, 100.0]), 1.0);
        s.track(7, Some([110.0, 90.0]), 1.2);
        assert_eq!(s.items()[0].place.rect, [20.0, 90.0, 50.0, 50.0]);
        s.tick(1.5);
        assert!(s.take_events().is_empty(), "still being dragged");
        s.tick(1.8);
        s.tick(3.0);
        assert_eq!(s.take_events(), [event(DrawKind::Moved, &["a"], DrawBy::Client)]);
        s.track(7, None, 4.0);
        assert!(s.items().is_empty());
        assert_eq!(s.take_events(), [event(DrawKind::Dismissed, &["a"], DrawBy::Client)]);
    }

    #[test]
    fn clicks_land_on_the_outline_not_inside() {
        let mut s = Store::default();
        let id = s.add(keep(boxed(100.0, None)), 0.0).unwrap();
        let part = |s: &Store, p| s.hit(p, 2.0).map(|h| h.part);
        assert_eq!(part(&s, [100.0, 125.0]), Some(HitPart::Shape));
        assert_eq!(part(&s, [125.0, 125.0]), None, "the app under it gets the click");
        assert_eq!(part(&s, [158.0, 92.0]), None);
        s.hover = Some(id);
        assert_eq!(part(&s, [158.0, 92.0]), Some(HitPart::Close));
        s.click_through = true;
        assert_eq!(part(&s, [100.0, 125.0]), None);

        let mut s = Store::default();
        s.add(at(Shape::Answer, [0.0; 4], None), 0.0).unwrap();
        let r = s.items()[0].card_rect().unwrap();
        let mid = |r: Rect| g::centre(r);
        assert_eq!(part(&s, mid(copy_rect(r, 1.0))), Some(HitPart::Copy));
        assert_eq!(part(&s, mid(close_rect(&s.items()[0]))), Some(HitPart::Close));
        assert_eq!(part(&s, [r[0] + 5.0, r[1] + r[3] - 3.0]), Some(HitPart::Card));
    }

    #[test]
    fn erasing_by_name_and_by_area() {
        let mut s = Store::default();
        for (x, id) in [(0.0, "a"), (200.0, "b"), (400.0, "c")] {
            s.add(boxed(x, Some(id)), 0.0).unwrap();
        }
        s.erase_id("b");
        s.erase_area([420.0, 110.0, 5.0, 5.0]);
        assert_eq!(names(s.items()), ["a"]);
        assert!(s.take_events().is_empty());
    }

    #[test]
    fn labels_stay_on_the_display_and_count_as_cover() {
        let mut edge = at(Shape::Box, [900.0, 750.0, 90.0, 40.0], None);
        edge.spec.text = "a fairly long label".into();
        let edge = Item::new(edge.spec, edge.place, D, &FakeMeasure);
        let r = edge.label_rect();
        assert!(r[0] >= 0.0 && r[0] + r[2] <= 1000.0 && r[1] + r[3] <= 800.0, "{r:?}");
        assert_eq!(edge.covers().len(), 2);
        // A curved arrow bows out of the rectangle between its ends.
        let arrow = at(Shape::Arrow, [100.0, 500.0, 300.0, 0.0], None);
        assert!(arrow.covers()[0][1] < 470.0);
    }

    #[test]
    fn every_shape_paints_inside_its_extent_and_ends_whole() {
        for shape in [
            Shape::Box,
            Shape::Circle,
            Shape::Ellipse,
            Shape::Line,
            Shape::Arrow,
            Shape::Stroke,
            Shape::Pen,
            Shape::Marker,
            Shape::Step,
            Shape::Label,
            Shape::Text,
            Shape::Card,
            Shape::Answer,
        ] {
            let mut it = at(shape, [300.0, 300.0, 120.0, 60.0], None);
            it.spec.text = "Hello **you**\n- one\n- two".into();
            let it = keep(Item::new(it.spec, it.place, D, &FakeMeasure));
            assert!(scene::scene(&it, 0.0, false).is_empty(), "{shape:?} starts invisible");
            let done = scene::scene(&it, 9.0, true);
            let r = scene::extent(&done).unwrap();
            assert!(r[2] > 10.0 && r[2] < 700.0 && r[3] < 500.0, "{shape:?} {r:?}");
            assert_eq!(done, scene::scene(&it, 20.0, true), "{shape:?} is still when drawn");
        }
    }
}
