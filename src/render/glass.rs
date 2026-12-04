//! The pictures kept of what is behind glass.
//!
//! Blurring is what costs most of all that is drawn, and what is behind
//! glass has to be drawn in whole for it. So the blurred picture behind
//! each pane of an output is kept, and made again only when the pane
//! itself is another, or when something behind it changed where it
//! looks and the picture is [`LIMIT`] old: what moves behind glass moves
//! there ten times a second, and what is drawn over glass costs no
//! blurring at all.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::{Canvas, Element, ElementKind};
use crate::geometry::Rect;

/// How old the picture behind a pane gets before what changed behind
/// the pane shows in it.
pub const LIMIT: Duration = Duration::from_millis(100);

/// What a picture depends on of the pane itself: where it is, where it
/// is cut off, and how far it blurs.
type Look = (Rect, Option<Rect>, u32);

struct Kept {
    /// The picture, and what of the buffer it is a picture of, in
    /// physical pixels. None until the pane is drawn.
    picture: Option<(Canvas, Rect)>,
    look: Look,
    made: Instant,
    /// Something behind the pane changed where it looks since the
    /// picture was made.
    dirty: bool,
    /// The next time the pane is drawn, the picture is made again; all
    /// that is behind the pane is drawn then.
    renew: bool,
}

/// The pictures behind the panes of glass of one output, by the keys of
/// their elements.
#[derive(Default)]
pub struct Glasses(RefCell<HashMap<u64, Kept>>);

impl Glasses {
    /// Forgets every picture: what they were made of is no more, as
    /// when the output has another size or is sent another signal.
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    /// Decides which panes the frame about to be drawn makes the
    /// picture of again, given what it shows and where that differs
    /// from the frame before, each part with the place among `elements`
    /// of what changed there, if that is known
    /// ([`super::damage::DamageTracker::changes`]): what changed above a
    /// pane is nothing to its picture. Returns the zones of those, which
    /// are drawn only as a whole ([`super::damage::widen`]); one that is
    /// due while nothing changes any more is added to the changes.
    pub fn plan(
        &self,
        elements: &[Element],
        changes: &mut Vec<(Option<usize>, Rect)>,
        now: Instant,
    ) -> Vec<Rect> {
        let mut kept = self.0.borrow_mut();
        let panes = || {
            elements
                .iter()
                .enumerate()
                .filter_map(|(at, e)| Some((at, pane(e)?)))
        };
        kept.retain(|key, _| panes().any(|(_, (element, ..))| element.key == *key));
        let mut zones = Vec::new();
        // Back to front: a picture made again is a change behind the
        // panes above it.
        for (at, (element, zone, look)) in panes() {
            let new = Kept {
                picture: None,
                look,
                made: now,
                dirty: false,
                renew: true,
            };
            let pane = kept.entry(element.key).or_insert(new);
            let behind = |(layer, part): &(Option<usize>, Rect)| {
                layer.is_none_or(|layer| layer < at) && part.intersect(zone).is_some()
            };
            pane.dirty |= changes.iter().any(behind);
            pane.renew |= pane.look != look || (pane.dirty && pane.made + LIMIT <= now);
            pane.look = look;
            if pane.renew {
                if pane.picture.is_some() {
                    changes.push((Some(at), zone));
                }
                zones.push(zone);
            }
        }
        zones
    }

    /// The zones of the panes whose picture is made when they are drawn
    /// next.
    pub fn zones(&self, elements: &[Element]) -> Vec<Rect> {
        let kept = self.0.borrow();
        let renewed = |key: u64| kept.get(&key).is_none_or(|pane| pane.renew);
        let panes = elements.iter().filter_map(pane);
        let zones = panes.filter(|(element, ..)| renewed(element.key));
        zones.map(|(_, zone, _)| zone).collect()
    }

    /// When the first of the pictures that something changed behind is
    /// old enough to be made again, if that is yet to come: one that is
    /// due is made with the next frame anyway.
    pub fn deadline(&self, now: Instant) -> Option<Instant> {
        let kept = self.0.borrow();
        let waiting = kept.values().filter(|pane| pane.dirty && !pane.renew);
        let due = waiting.map(|pane| pane.made + LIMIT);
        due.filter(|at| *at > now).min()
    }

    /// The picture kept behind a pane, if it is one of `source` and
    /// still stands.
    pub(super) fn picture(&self, key: u64, source: Rect) -> Option<glow::Texture> {
        let kept = self.0.borrow();
        let pane = kept.get(&key).filter(|pane| !pane.renew)?;
        let (canvas, of) = pane.picture.as_ref()?;
        (*of == source).then_some(canvas.texture.0.id)
    }

    /// Takes the picture of a pane away, for another to be made in its
    /// place; `None` for a pane no picture is kept of.
    pub(super) fn take(&self, key: u64) -> Option<Option<Canvas>> {
        let mut kept = self.0.borrow_mut();
        let pane = kept.get_mut(&key)?;
        Some(pane.picture.take().map(|(canvas, _)| canvas))
    }

    /// Keeps the picture just made of what is behind a pane.
    pub(super) fn keep(&self, key: u64, canvas: Canvas, source: Rect) {
        if let Some(pane) = self.0.borrow_mut().get_mut(&key) {
            pane.picture = Some((canvas, source));
            pane.made = Instant::now();
            (pane.dirty, pane.renew) = (false, false);
        }
    }
}

/// An element that is a pane of glass, with its zone and its look.
fn pane(element: &Element) -> Option<(&Element, Rect, Look)> {
    let ElementKind::Backdrop { radius, .. } = element.kind else {
        return None;
    };
    let look = (element.rect, element.clip, radius.to_bits());
    Some((element, element.backdrop_zone()?, look))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZONE: Rect = Rect::new(-12, -12, 124, 124);

    /// A pane of glass, second of three elements.
    fn glass() -> Vec<Element> {
        let solid = |key| Element::solid(key, Rect::new(0, 0, 100, 100), [1.0; 4], 0.0);
        vec![
            solid(0),
            Element::blurred(1, Rect::new(0, 0, 100, 100), 8.0),
            solid(2),
        ]
    }

    /// As the renderer does once it has drawn a pane.
    fn drawn(glasses: &Glasses, at: Instant) {
        let mut kept = glasses.0.borrow_mut();
        let pane = kept.get_mut(&1).unwrap();
        (pane.made, pane.dirty, pane.renew) = (at, false, false);
    }

    #[test]
    fn what_changes_behind_glass_waits_for_the_picture_to_be_old() {
        let (glasses, start) = (Glasses::default(), Instant::now());
        let behind = vec![(Some(0), Rect::new(10, 10, 5, 5))];
        // New glass is blurred at once.
        assert_eq!(glasses.plan(&glass(), &mut behind.clone(), start), [ZONE]);
        drawn(&glasses, start);
        assert_eq!(glasses.zones(&glass()), []);

        // A change soon after is drawn by itself, over the picture
        // there is, and the picture is due when it is old enough.
        let soon = start + LIMIT / 2;
        let mut damage = behind.clone();
        assert_eq!(glasses.plan(&glass(), &mut damage, soon), []);
        assert_eq!(damage, behind);
        assert_eq!(glasses.deadline(soon), Some(start + LIMIT));

        // Then it is made again, though nothing changes any more.
        let late = start + LIMIT;
        assert_eq!(glasses.deadline(late), None);
        assert_eq!(glasses.plan(&glass(), &mut Vec::new(), late), [ZONE]);
        drawn(&glasses, late);
        assert_eq!(glasses.deadline(late), None);

        // A change elsewhere is nothing to it.
        let mut elsewhere = vec![(Some(0), Rect::new(300, 0, 5, 5))];
        let later = late + LIMIT * 3;
        assert_eq!(glasses.plan(&glass(), &mut elsewhere, later), []);
        assert_eq!(glasses.deadline(later), None);
    }

    #[test]
    fn what_changes_over_glass_is_nothing_to_it() {
        let (glasses, start) = (Glasses::default(), Instant::now());
        glasses.plan(&glass(), &mut Vec::new(), start);
        drawn(&glasses, start);
        let later = start + LIMIT * 3;
        // Over it, and the glass itself, as when its parts change.
        for over in [2, 1] {
            let mut changes = vec![(Some(over), Rect::new(10, 10, 5, 5))];
            assert_eq!(glasses.plan(&glass(), &mut changes, later), []);
            assert_eq!(glasses.deadline(later), None);
        }
        // What is gone was anywhere.
        let mut changes = vec![(None, Rect::new(10, 10, 5, 5))];
        assert_eq!(glasses.plan(&glass(), &mut changes, later), [ZONE]);
    }

    #[test]
    fn glass_that_moves_is_blurred_with_every_frame() {
        let (glasses, start) = (Glasses::default(), Instant::now());
        glasses.plan(&glass(), &mut Vec::new(), start);
        drawn(&glasses, start);
        let mut moved = glass();
        moved[1] = moved[1].clone().moved(1, 0);
        let zones = glasses.plan(&moved, &mut Vec::new(), start);
        assert_eq!(zones, [ZONE.translate(1, 0)]);
        // And glass that is gone leaves nothing behind.
        glasses.plan(&[], &mut Vec::new(), start);
        assert!(glasses.0.borrow().is_empty());
    }
}
