//! Working out which parts of the output have to be drawn again.
//!
//! Everything here is plain geometry in logical pixels, without a GPU.

use std::collections::{HashMap, VecDeque};

use super::Element;
use crate::geometry::{Rect, Scale};

/// How many frames of damage are remembered. Buffers that were last drawn
/// longer ago are drawn in full.
const HISTORY: usize = 4;
/// More rectangles than this are replaced by the one that contains them.
const MAX_RECTS: usize = 8;

/// Removes the elements that are completely hidden behind something
/// opaque above them. `elements` is back to front. An element that is
/// cut off covers nothing beyond where it is cut off, whatever it says
/// it covers.
pub fn cull<T>(elements: Vec<(Element, T)>) -> Vec<(Element, T)> {
    let mut covers: Vec<Rect> = Vec::new();
    let mut kept = Vec::with_capacity(elements.len());
    for (element, extra) in elements.into_iter().rev() {
        if covers.iter().any(|cover| contains(*cover, element.reach())) {
            continue;
        }
        let shown = |opaque: Rect| match element.clip {
            Some(clip) => opaque.intersect(clip),
            None => Some(opaque),
        };
        covers.extend(
            element
                .opaque
                .and_then(shown)
                .filter(|opaque| !opaque.is_empty()),
        );
        kept.push((element, extra));
    }
    kept.reverse();
    kept
}

fn contains(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

pub fn bounding(rects: &[Rect]) -> Rect {
    let x = rects.iter().map(|rect| rect.x).min().unwrap_or(0);
    let y = rects.iter().map(|rect| rect.y).min().unwrap_or(0);
    let right = rects.iter().map(|rect| rect.right()).max().unwrap_or(0);
    let bottom = rects.iter().map(|rect| rect.bottom()).max().unwrap_or(0);
    Rect::new(x, y, right - x, bottom - y)
}

/// Drops empty and swallowed rectangles, and gives up on precision when
/// there are too many.
pub fn simplify(mut rects: Vec<Rect>) -> Vec<Rect> {
    rects.retain(|rect| !rect.is_empty());
    let mut out: Vec<Rect> = Vec::new();
    for rect in rects {
        if out.iter().any(|kept| contains(*kept, rect)) {
            continue;
        }
        out.retain(|kept| !contains(rect, *kept));
        out.push(rect);
    }
    if out.len() > MAX_RECTS {
        out = vec![bounding(&out)];
    }
    out
}

/// Grows damage to respect zones that can only be redrawn as a whole:
/// when anything inside a zone is damaged, all of it is, together with
/// whatever damage touches it, as one rectangle. That way a zone is never
/// drawn in two overlapping parts.
pub fn widen(mut damage: Vec<Rect>, zones: &[Rect]) -> Vec<Rect> {
    for zone in zones {
        let (touching, mut rest): (Vec<Rect>, Vec<Rect>) = damage
            .into_iter()
            .partition(|rect| rect.intersect(*zone).is_some());
        if !touching.is_empty() {
            let mut all = touching;
            all.push(*zone);
            rest.push(bounding(&all));
        }
        damage = rest;
    }
    damage
}

/// Damage as it is drawn anew on an output of a scale. At one that is no
/// whole number a physical pixel at the edge of a part may hold some of
/// what lies next to the part too: each part grows by a logical pixel,
/// which takes such pixels in whole, with all that shows in them.
pub fn fringed(mut damage: Vec<Rect>, scale: Scale) -> Vec<Rect> {
    if !scale.is_whole() {
        for part in &mut damage {
            *part = part.outset(1, 1, 1, 1);
        }
    }
    damage
}

#[derive(Clone, Copy, PartialEq)]
struct Seen {
    version: u64,
    rect: Rect,
    /// Position among the elements, back to front.
    index: usize,
}

/// Remembers what the last frames looked like.
#[derive(Default)]
pub struct DamageTracker {
    previous: HashMap<u64, Seen>,
    /// The damage of the last frames, newest first.
    history: VecDeque<Vec<Rect>>,
    /// Number of frames drawn so far.
    frame: u64,
    /// The frame of the last reset: what was drawn up to then is stale.
    stale: u64,
}

impl DamageTracker {
    /// Forgets everything: the next frame is drawn in full.
    pub fn reset(&mut self) {
        *self = Self {
            frame: self.frame,
            stale: self.frame,
            ..Self::default()
        };
    }

    /// Whether nothing was drawn since everything was forgotten, or
    /// ever: the next frame is the first there is to build upon.
    pub fn fresh(&self) -> bool {
        self.frame == self.stale
    }

    /// The number the next frame will get.
    pub fn next_frame(&self) -> u64 {
        self.frame + 1
    }

    /// What differs between `elements` and the last frame.
    pub fn diff(&self, elements: &[Element]) -> Vec<Rect> {
        simplify(
            self.changes(elements)
                .into_iter()
                .map(|(_, part)| part)
                .collect(),
        )
    }

    /// What differs between `elements` and the last frame, each part with
    /// the place among `elements` of what changed there, where that is
    /// one place: not of what is gone or changed places with others.
    pub fn changes(&self, elements: &[Element]) -> Vec<(Option<usize>, Rect)> {
        let mut damage = Vec::new();
        let mut current = HashMap::new();
        for (index, element) in elements.iter().enumerate() {
            current.insert(element.key, index);
            // Where it may be drawn, which an effect makes more than where
            // it is.
            let rect = element.reach();
            let at = |part: Rect| (Some(index), part);
            match self.previous.get(&element.key) {
                None => damage.push(at(rect)),
                Some(old) if old.rect != rect => damage.extend([at(old.rect), at(rect)]),
                Some(old) if old.version != element.version => {
                    // The element says which parts changed, or else all of it.
                    match element.damage.is_empty() {
                        true => damage.push(at(rect)),
                        false => damage.extend(
                            element
                                .damage
                                .iter()
                                .filter_map(|part| part.intersect(rect))
                                .map(at),
                        ),
                    }
                }
                Some(_) => {}
            }
        }
        // Elements that are gone, and elements that changed places with
        // others in the stacking order.
        let mut survivors: Vec<(usize, u64)> = Vec::new();
        for (key, old) in &self.previous {
            match current.get(key) {
                None => damage.push((None, old.rect)),
                Some(_) => survivors.push((old.index, *key)),
            }
        }
        survivors.sort();
        let mut order = elements
            .iter()
            .filter(|e| self.previous.contains_key(&e.key));
        for (_, key) in survivors {
            let now = order.next().expect("as many as there are survivors");
            if now.key != key {
                damage.push((None, now.reach()));
                damage.push((None, self.previous[&key].rect));
            }
        }
        damage
    }

    /// What has to be drawn into a buffer that was last drawn in frame
    /// `drawn` (zero for never), given the damage of the frame about to be
    /// drawn. `None` means everything.
    pub fn repaint(&self, damage: &[Rect], drawn: u64) -> Option<Vec<Rect>> {
        let missed = self.frame.checked_sub(drawn)? as usize;
        if drawn <= self.stale || missed > self.history.len() {
            return None;
        }
        let mut all = damage.to_vec();
        all.extend(self.history.iter().take(missed).flatten());
        Some(simplify(all))
    }

    /// Records that a frame with these elements was drawn.
    pub fn commit(&mut self, elements: &[Element], damage: Vec<Rect>) {
        self.previous = elements
            .iter()
            .enumerate()
            .map(|(index, element)| {
                let seen = Seen {
                    version: element.version,
                    rect: element.reach(),
                    index,
                };
                (element.key, seen)
            })
            .collect();
        self.history.push_front(damage);
        self.history.truncate(HISTORY);
        self.frame += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(key: u64, rect: Rect, opaque: bool) -> Element {
        let alpha = if opaque { 1.0 } else { 0.5 };
        Element::solid(key, rect, [0.0, 0.0, 0.0, alpha], 0.0)
    }

    #[test]
    fn nothing_changed_means_no_damage() {
        let mut tracker = DamageTracker::default();
        let elements = [solid(1, Rect::new(0, 0, 10, 10), true)];
        assert_eq!(tracker.diff(&elements), [Rect::new(0, 0, 10, 10)]);
        tracker.commit(&elements, tracker.diff(&elements));
        assert!(tracker.diff(&elements).is_empty());
    }

    #[test]
    fn moving_damages_the_old_and_the_new_place() {
        let mut tracker = DamageTracker::default();
        let before = [solid(1, Rect::new(0, 0, 10, 10), true)];
        tracker.commit(&before, Vec::new());
        let after = [solid(1, Rect::new(50, 0, 10, 10), true)];
        let damage = tracker.diff(&after);
        assert_eq!(damage, [Rect::new(0, 0, 10, 10), Rect::new(50, 0, 10, 10)]);
        // Removing damages where it was.
        tracker.commit(&after, damage);
        assert_eq!(tracker.diff(&[]), [Rect::new(50, 0, 10, 10)]);
    }

    #[test]
    fn a_new_version_damages_the_parts_named_or_everything() {
        let mut tracker = DamageTracker::default();
        let rect = Rect::new(100, 100, 50, 50);
        tracker.commit(&[solid(1, rect, true)], Vec::new());
        let mut changed = solid(1, rect, true);
        changed.version += 1;
        assert_eq!(tracker.diff(std::slice::from_ref(&changed)), [rect]);
        changed.damage = vec![Rect::new(110, 110, 5, 5), Rect::new(0, 0, 500, 101)];
        let damage = tracker.diff(&[changed]);
        // Clipped to the element.
        assert_eq!(
            damage,
            [Rect::new(110, 110, 5, 5), Rect::new(100, 100, 50, 1)]
        );
    }

    #[test]
    fn restacking_damages_the_elements_that_changed_places() {
        let mut tracker = DamageTracker::default();
        let (a, b, c) = (
            Rect::new(0, 0, 10, 10),
            Rect::new(5, 5, 10, 10),
            Rect::new(100, 0, 10, 10),
        );
        tracker.commit(
            &[solid(1, a, true), solid(2, b, true), solid(3, c, true)],
            vec![],
        );
        let damage = tracker.diff(&[solid(2, b, true), solid(1, a, true), solid(3, c, true)]);
        assert_eq!(damage.len(), 2);
        assert!(damage.contains(&a) && damage.contains(&b));
    }

    #[test]
    fn an_older_buffer_also_needs_the_damage_it_missed() {
        let mut tracker = DamageTracker::default();
        let (first, second, third) = (
            Rect::new(0, 0, 1, 1),
            Rect::new(10, 0, 1, 1),
            Rect::new(20, 0, 1, 1),
        );
        tracker.commit(&[], vec![first]); // frame 1
        tracker.commit(&[], vec![second]); // frame 2
        // Drawn in frame 2: only the new damage. In frame 1: also frame 2's.
        assert_eq!(tracker.repaint(&[third], 2), Some(vec![third]));
        assert_eq!(tracker.repaint(&[third], 1), Some(vec![third, second]));
        // Never drawn, or too long ago: everything.
        assert_eq!(tracker.repaint(&[third], 0), None);
        for _ in 0..HISTORY {
            tracker.commit(&[], Vec::new());
        }
        assert_eq!(tracker.repaint(&[third], 1), None);
        // Nothing drawn before a reset can be built upon.
        let last = tracker.next_frame() - 1;
        assert!(tracker.repaint(&[third], last).is_some());
        tracker.reset();
        assert_eq!(tracker.repaint(&[third], last), None);
    }

    #[test]
    fn damage_inside_a_zone_takes_the_whole_zone() {
        let zone = Rect::new(0, 0, 100, 40);
        let (inside, outside) = (Rect::new(90, 30, 30, 30), Rect::new(500, 500, 5, 5));
        assert_eq!(widen(vec![outside], &[zone]), [outside]);
        // The zone and what touches it become one rectangle.
        assert_eq!(
            widen(vec![outside, inside], &[zone]),
            [outside, Rect::new(0, 0, 120, 60)]
        );
        assert!(widen(Vec::new(), &[zone]).is_empty());
    }

    #[test]
    fn what_is_fully_behind_something_opaque_is_culled() {
        let elements = vec![
            (solid(1, Rect::new(10, 10, 20, 20), true), "hidden"),
            (solid(2, Rect::new(0, 0, 200, 20), true), "sticks out"),
            (solid(3, Rect::new(0, 0, 100, 100), true), "cover"),
            (solid(4, Rect::new(20, 20, 10, 10), false), "translucent"),
            (solid(5, Rect::new(30, 30, 5, 5), true), "on top"),
        ];
        let kept: Vec<_> = cull(elements).into_iter().map(|(_, name)| name).collect();
        assert_eq!(kept, ["sticks out", "cover", "translucent", "on top"]);
    }

    #[test]
    fn what_is_cut_off_covers_nothing_beyond_that() {
        let mut cut = solid(2, Rect::new(0, 0, 100, 100), true);
        cut.clip = Some(Rect::new(0, 0, 100, 80));
        let behind = |rect| vec![(solid(1, rect, true), "behind"), (cut.clone(), "cut")];
        let kept = |rect| cull(behind(rect)).len();
        // What shows below where the one above is cut off stays.
        assert_eq!(kept(Rect::new(0, 0, 100, 100)), 2);
        assert_eq!(kept(Rect::new(0, 0, 100, 80)), 1);
    }
}
