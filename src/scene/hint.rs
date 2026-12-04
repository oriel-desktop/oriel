//! Showing where surfaces say they changed, to see what a client draws
//! anew and how often: as a `damage` event to those that listen on the
//! compositor's own socket, and as a tint that flashes over the parts
//! that changed and fades.
//!
//! Which surfaces get which is asked for over that socket, for one
//! surface by its number or for every one, those still to come as well.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use protocols::wayland::WlSurface;
use serde_json::json;

use super::Scene;
use crate::geometry::{Point, Rect};
use crate::render::Element;
use crate::state::State;

/// How long the tint stays over what changed, fading all the while.
const FADE: Duration = Duration::from_millis(400);
/// The tint, where it is strongest: a see-through light blue.
const TINT: [f32; 4] = [0.45, 0.75, 1.0, 0.3];
/// The edge around each part that changed, where it is strongest: orange.
const EDGE: [f32; 4] = [1.0, 0.55, 0.1, 0.9];
/// How wide that edge is.
const EDGE_WIDTH: i32 = 2;
/// The most parts of a surface that are tinted at once; past that, the
/// oldest go.
const MOST: usize = 32;
/// What is drawn over a surface that changed: the surface's number, then
/// which of the parts it is, then which of its tint and four edges.
const HINT_KEYS: u64 = 1 << 57;

/// What is shown of the damage of a surface.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Hint {
    /// Told to those that listen.
    pub log: bool,
    /// Tinted on the screen.
    pub show: bool,
}

#[derive(Default)]
pub struct Hints {
    /// What every surface gets that was not asked about by itself.
    every: Hint,
    /// What surfaces asked about by themselves get, by their numbers.
    own: HashMap<u64, Hint>,
    /// The parts of each surface that changed lately, where it was then,
    /// with when.
    flashes: HashMap<u64, Vec<(Rect, Instant)>>,
}

impl Hints {
    /// What a surface gets.
    pub fn of(&self, uid: u64) -> Hint {
        self.own.get(&uid).copied().unwrap_or(self.every)
    }

    /// Changes what a surface gets, or with `None` every surface, those
    /// asked about by themselves too. What is left out stays as it is.
    pub fn set(&mut self, uid: Option<u64>, log: Option<bool>, show: Option<bool>) -> Hint {
        let mut hint = uid.map_or(self.every, |uid| self.of(uid));
        hint.log = log.unwrap_or(hint.log);
        hint.show = show.unwrap_or(hint.show);
        match uid {
            Some(uid) => drop(self.own.insert(uid, hint)),
            None => {
                self.own.clear();
                self.every = hint;
            }
        }
        let shown = |uid: &u64, _: &mut Vec<_>| self.own.get(uid).unwrap_or(&self.every).show;
        self.flashes.retain(shown);
        hint
    }
}

impl State {
    /// A commit was made: what it said changed of a surface is its
    /// damage from `from` on, in the surface's own coordinates.
    pub(crate) fn hint_damage(&mut self, handle: &WlSurface, from: usize) {
        let surface = &self.surfaces[handle];
        let (uid, size) = (surface.uid, surface.size());
        let hint = self.hints.of(uid);
        let damage = surface.damage.get(from..).unwrap_or_default();
        if hint == Hint::default() || damage.is_empty() {
            return;
        }
        let all = Rect::from_parts(Point::default(), size);
        let parts: Vec<Rect> = damage.iter().filter_map(|p| p.intersect(all)).collect();
        if hint.log {
            let rects: Vec<_> = parts.iter().map(|r| [r.x, r.y, r.w, r.h]).collect();
            let about = json!({ "surface": uid, "size": [size.w, size.h], "rects": rects });
            self.ipc.tell("damage", about);
        }
        if hint.show {
            let now = Instant::now();
            let flashes = self.hints.flashes.entry(uid).or_default();
            flashes.extend(parts.into_iter().map(|part| (part, now)));
            let over = flashes.len().saturating_sub(MOST);
            flashes.drain(..over);
        }
    }

    /// Forgets what has faded, and what is of surfaces that are gone.
    pub(super) fn settle_hints(&mut self) {
        if self.hints.own.is_empty() && self.hints.flashes.is_empty() {
            return;
        }
        let now = self.clock.now;
        let flashes = &mut self.hints.flashes;
        for parts in flashes.values_mut() {
            parts.retain(|(_, since)| now < *since + FADE);
        }
        flashes.retain(|_, parts| !parts.is_empty());
        let live: Vec<u64> = self.surfaces.values().map(|surface| surface.uid).collect();
        self.hints.own.retain(|uid, _| live.contains(uid));
    }

    pub(super) fn hints_fading(&self) -> bool {
        !self.hints.flashes.is_empty()
    }

    /// The tint and its edge over what changed lately of a surface whose
    /// top left corner is at `origin`.
    pub(super) fn push_hints(&self, uid: u64, origin: Point, out: &mut Scene) {
        let Some(parts) = self.hints.flashes.get(&uid) else {
            return;
        };
        for (index, (part, since)) in parts.iter().enumerate() {
            let age = self.clock.now.saturating_duration_since(*since);
            let left = 1.0 - age.as_secs_f32() / FADE.as_secs_f32();
            let faded = |[red, green, blue, alpha]: [f32; 4]| {
                [red, green, blue, alpha * left.clamp(0.0, 1.0)]
            };
            let key = HINT_KEYS | (uid << 8) | (index as u64) << 3;
            let rect = part.translate(origin.x, origin.y);
            out.push((Element::solid(key, rect, faded(TINT), 0.0), None));
            // The edges lie inside the part, so that they show no more
            // than what changed.
            let (w, h) = (EDGE_WIDTH.min(rect.w), EDGE_WIDTH.min(rect.h));
            let edges = [
                Rect::new(rect.x, rect.y, rect.w, h),
                Rect::new(rect.x, rect.bottom() - h, rect.w, h),
                Rect::new(rect.x, rect.y + h, w, rect.h - 2 * h),
                Rect::new(rect.right() - w, rect.y + h, w, rect.h - 2 * h),
            ];
            for (side, edge) in (1..).zip(edges) {
                if !edge.is_empty() {
                    let element = Element::solid(key | side, edge, faded(EDGE), 0.0);
                    out.push((element, None));
                }
            }
        }
    }
}
