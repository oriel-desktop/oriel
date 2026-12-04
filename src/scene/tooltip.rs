//! Tooltips: a few words that show next to something the pointer rests
//! on, to say what it is.
//!
//! Whatever has something to say names it with [`State::hover_tip`] while
//! the pointer is over it. The words show after the pointer has rested
//! there for a while, at once if another tooltip was showing just before,
//! and go when the pointer leaves or anything is pressed.

use std::time::{Duration, Instant};

use super::label::LabelKey;
use super::{SURFACE_ALPHA, Scene, UI_KEYS};
use crate::geometry::{Point, Rect, Size};
use crate::render::Element;
use crate::state::State;

/// How long the pointer rests on something before its tooltip shows.
const DELAY: Duration = Duration::from_millis(500);
/// After a tooltip went away, the next one shows without the wait for
/// this long: the pointer is going from one thing to its neighbour.
const WARM: Duration = Duration::from_millis(300);
/// A tooltip fades in for this long.
const FADE: Duration = Duration::from_millis(120);
/// How far a tooltip is from what it is about, and from the edges of the
/// output.
const GAP: i32 = 8;
/// Below what it is about it is further away, to clear the cursor that
/// points there.
const BELOW: i32 = 20;
const PADDING: Size = Size::new(8, 4);
const RADIUS: f32 = 6.0;
const SHADOW: [f32; 4] = [0.0, 0.0, 0.0, 0.35];
const SHADOW_KEY: u64 = UI_KEYS | 9;
const BOX_KEY: u64 = UI_KEYS | 10;
const TEXT_KEY: u64 = UI_KEYS | 11;

/// Something to say about what the pointer is over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tip {
    /// Tells what it is about apart from everything else that has a
    /// tooltip.
    pub key: u64,
    pub text: String,
    /// Where what it is about is on the output. The tooltip goes below.
    pub anchor: Rect,
}

#[derive(Default)]
pub struct Tooltips {
    /// What the pointer rests on, and since when.
    over: Option<(Tip, Instant)>,
    /// Since when its tooltip shows, if it does.
    shown: Option<Instant>,
    /// What was pressed while the pointer was over it: it says nothing
    /// more until the pointer has been elsewhere.
    dismissed: Option<u64>,
    /// When a tooltip last went away.
    closed: Option<Instant>,
}

impl Tooltips {
    /// Says what the pointer is over now. Returns whether what shows has
    /// changed.
    fn hover(&mut self, tip: Option<Tip>, now: Instant) -> bool {
        let key = tip.as_ref().map(|tip| tip.key);
        if key.is_none() || key != self.dismissed {
            self.dismissed = None;
        }
        let tip = tip.filter(|tip| Some(tip.key) != self.dismissed);
        if let (Some(new), Some((old, _))) = (&tip, &mut self.over)
            && new.key == old.key
        {
            // Still the same thing, which may have moved or been renamed.
            let changed = self.shown.is_some() && new != old;
            *old = new.clone();
            return changed;
        }
        let hidden = self.hide(now);
        let warm = self.closed.is_some_and(|closed| now < closed + WARM);
        self.shown = (tip.is_some() && warm).then_some(now);
        self.over = tip.map(|tip| (tip, now));
        hidden || self.shown.is_some()
    }

    /// Something was pressed: the tooltip goes and stays away. Returns
    /// whether one was showing.
    fn dismiss(&mut self, now: Instant) -> bool {
        self.dismissed = self.over.take().map(|(tip, _)| tip.key);
        self.hide(now)
    }

    fn hide(&mut self, now: Instant) -> bool {
        let shown = self.shown.take().is_some();
        if shown {
            self.closed = Some(now);
        }
        shown
    }

    /// When the tooltip is due that is waited for, if one is.
    fn deadline(&self) -> Option<Instant> {
        let (_, since) = self.over.as_ref()?;
        self.shown.is_none().then(|| *since + DELAY)
    }

    /// Shows the tooltip that is due. Returns whether one was.
    fn wake(&mut self, now: Instant) -> bool {
        let due = self.deadline().is_some_and(|deadline| now >= deadline);
        if due {
            self.shown = Some(now);
        }
        due
    }

    /// The tooltip that shows, and since when it does.
    fn showing(&self) -> Option<(&Tip, Instant)> {
        let (tip, _) = self.over.as_ref()?;
        Some((tip, self.shown?))
    }
}

/// Where a tooltip of a size goes: centred below what it is about, above
/// it where there is no room below, and inside the output either way.
fn place(anchor: Rect, size: Size, output: Rect) -> Rect {
    let x = anchor.x + (anchor.w - size.w) / 2;
    let x = x.clamp(
        output.x + GAP,
        (output.right() - GAP - size.w).max(output.x + GAP),
    );
    let below = anchor.bottom() + BELOW;
    let y = match below + size.h + GAP <= output.bottom() {
        true => below,
        false => anchor.y - GAP - size.h,
    };
    Rect::new(x, y, size.w, size.h)
}

impl State {
    /// Says what there is to say about what the pointer is over, or with
    /// `None` that there is nothing.
    pub fn hover_tip(&mut self, tip: Option<Tip>) {
        self.tooltips.hover(tip, Instant::now());
    }

    /// Takes the tooltip away because something was pressed.
    pub fn dismiss_tip(&mut self) {
        self.tooltips.dismiss(Instant::now());
    }

    /// When a tooltip is due, if one is waited for.
    pub fn tip_deadline(&self) -> Option<Instant> {
        self.tooltips.deadline()
    }

    /// Shows the tooltip that is due, if it is time.
    pub fn wake_tip(&mut self, now: Instant) {
        self.tooltips.wake(now);
    }

    /// The words of the tooltip that shows, as the label they are.
    pub(super) fn tip_label(&self) -> Option<LabelKey> {
        let (tip, _) = self.tooltips.showing()?;
        let color = self.theme.text.0;
        Some(LabelKey::new(tip.text.as_str(), color, 0))
    }

    /// Whether the tooltip is fading in by the frame being drawn.
    pub(super) fn tip_fading(&self) -> bool {
        let fading = |(_, since): (&Tip, Instant)| self.along(since, FADE) < 1.0;
        self.tooltips.showing().is_some_and(fading)
    }

    /// The tooltip, which goes on top of everything but the cursor.
    pub(super) fn push_tip(&self, out: &mut Scene) {
        let Some((tip, since)) = self.tooltips.showing() else {
            return;
        };
        let opacity = self.along(since, FADE) as f32;
        let Some(label) = self.tip_label().and_then(|key| self.label(&key)) else {
            return;
        };
        let size = Size::new(label.size.w + 2 * PADDING.w, label.size.h + 2 * PADDING.h);
        let middle = Point::new(tip.anchor.x + tip.anchor.w / 2, tip.anchor.y);
        let rect = place(tip.anchor, size, self.wm.screen_at(middle).rect);
        let origin = Point::new(rect.x + PADDING.w, rect.y + PADDING.h);
        let text = Rect::from_parts(origin, label.size);
        let surface = self.theme.surface.alpha(SURFACE_ALPHA);
        let parts = [
            Element::shadow(SHADOW_KEY, rect.translate(0, 2), SHADOW, RADIUS, 8),
            Element::solid(BOX_KEY, rect, surface, RADIUS),
            Element::image(TEXT_KEY, label.id, text, label.texture.clone()),
        ];
        out.extend(parts.map(|part| (part.faded(opacity), None)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::transition::progress;

    fn tip(key: u64) -> Option<Tip> {
        Some(Tip {
            key,
            text: format!("tip {key}"),
            anchor: Rect::new(100, 100, 14, 14),
        })
    }

    #[test]
    fn a_tooltip_shows_once_the_pointer_has_rested() {
        let mut tips = Tooltips::default();
        let start = Instant::now();
        assert!(!tips.hover(tip(1), start));
        assert_eq!(tips.deadline(), Some(start + DELAY));
        // Hearing of the same thing again does not start the wait anew.
        assert!(!tips.hover(tip(1), start + DELAY / 2));
        assert!(!tips.wake(start + DELAY / 2));
        assert!(tips.showing().is_none());
        assert!(tips.wake(start + DELAY));
        assert_eq!(tips.deadline(), None);
        // From then on it fades in.
        let (shown, since) = tips.showing().map(|(tip, since)| (tip.key, since)).unwrap();
        assert_eq!((shown, since), (1, start + DELAY));
        assert_eq!(progress(since, start + DELAY + FADE / 2, FADE), 0.5);
        // The pointer leaves.
        assert!(tips.hover(None, start + DELAY * 2));
        assert!(tips.showing().is_none());
        assert_eq!(tips.deadline(), None);
    }

    #[test]
    fn the_neighbour_of_a_tooltip_shows_without_the_wait() {
        let mut tips = Tooltips::default();
        let start = Instant::now();
        tips.hover(tip(1), start);
        tips.wake(start + DELAY);
        let moved = start + DELAY * 2;
        assert!(tips.hover(tip(2), moved));
        assert_eq!(tips.showing().map(|(tip, _)| tip.key), Some(2));
        // Not so after a while away from both.
        tips.hover(None, moved);
        let later = moved + WARM;
        assert!(!tips.hover(tip(1), later));
        assert_eq!(tips.deadline(), Some(later + DELAY));
    }

    #[test]
    fn what_was_pressed_says_nothing_until_the_pointer_has_been_elsewhere() {
        let mut tips = Tooltips::default();
        let start = Instant::now();
        tips.hover(tip(1), start);
        tips.wake(start + DELAY);
        assert!(tips.dismiss(start + DELAY));
        // The pointer is still there, and moves about on it.
        assert!(!tips.hover(tip(1), start + DELAY * 2));
        assert_eq!(tips.deadline(), None);
        tips.hover(None, start + DELAY * 3);
        tips.hover(tip(1), start + DELAY * 4);
        assert_eq!(tips.deadline(), Some(start + DELAY * 5));
    }

    #[test]
    fn a_tooltip_goes_below_what_it_is_about_and_stays_on_the_output() {
        let output = Rect::new(0, 0, 1280, 800);
        let size = Size::new(60, 26);
        let middle = place(Rect::new(600, 100, 14, 14), size, output);
        assert_eq!(middle, Rect::new(577, 114 + BELOW, 60, 26));
        let corner = place(Rect::new(1260, 36, 14, 14), size, output);
        assert_eq!(corner.right(), 1280 - GAP);
        let bottom = place(Rect::new(600, 780, 14, 14), size, output);
        assert_eq!(bottom.bottom(), 780 - GAP);
    }
}
