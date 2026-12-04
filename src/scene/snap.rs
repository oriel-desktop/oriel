//! The preview of a snap: while a window is dragged against an edge of the
//! output, a pane of glass shows where it lands when it is let go. Top is
//! maximized, left and right are the halves. Nothing happens to the window
//! before the button is up.

use std::time::{Duration, Instant};

use super::animation::{blend, ease_out};
use super::transition::progress;
use super::{Scene, UI_KEYS};
use crate::geometry::{Point, Rect};
use crate::render::Element;
use crate::state::State;
use crate::wm::{Mode, ScreenId, Side, WindowId};

/// Within this many pixels of an edge of the output, the pointer is
/// against it.
const EDGE: i32 = 2;
/// The preview keeps this far from the edges of what it previews.
const MARGIN: i32 = 8;
/// How long the preview takes to come, to move on and to go, when
/// windows glide as long as is usual.
const LENGTH: Duration = Duration::from_millis(160);
const BLUR: f32 = 24.0;
/// How round its corners are.
const CORNER: f32 = 8.0;
/// How much of what is behind the glass shows through it unblurred.
const SEE_THROUGH: f32 = 0.35;
/// How much of the theme's overlay is laid on the preview.
const TINT: f32 = 0.08;
/// The border, a little darker than what it is around.
const BORDER: f32 = 1.0;
const BORDER_SHADE: f32 = 0.3;
const BACKDROP_KEY: u64 = UI_KEYS | 7;
const TINT_KEY: u64 = UI_KEYS | 8;
const BORDER_KEY: u64 = UI_KEYS | 12;

/// Where a preview is and how much of it shows.
type Look = (Rect, f32);

pub struct Preview {
    /// The window being dragged.
    window: WindowId,
    /// What letting go of the window does, and on which output; nothing
    /// once the pointer has left the edge and the preview is on its way
    /// out.
    mode: Option<(Mode, ScreenId)>,
    from: Look,
    to: Look,
    start: Instant,
}

impl Preview {
    fn look(&self, now: Instant, length: Duration) -> Look {
        let progress = ease_out(progress(self.start, now, length));
        let opacity = self.from.1 + (self.to.1 - self.from.1) * progress as f32;
        (blend(self.from.0, self.to.0, progress), opacity)
    }
}

/// What a window dragged to a point of an output snaps to, if the point
/// is against an edge, and the point just past that edge of the output.
/// The edges are those of `usable`, the part of the output windows may
/// fill: over a bar along an edge is as good as against that edge.
fn target(output: Rect, usable: Rect, point: Point) -> Option<(Mode, Point)> {
    if point.x < usable.x + EDGE {
        Some((Mode::Half(Side::Left), Point::new(output.x - 1, point.y)))
    } else if point.x >= usable.right() - EDGE {
        Some((Mode::Half(Side::Right), Point::new(output.right(), point.y)))
    } else if point.y < usable.y + EDGE {
        Some((Mode::Maximized, Point::new(point.x, output.y - 1)))
    } else {
        None
    }
}

impl State {
    fn snap_length(&self) -> Duration {
        self.span(LENGTH)
    }

    /// Follows the window being dragged, if one is, to where the pointer
    /// is now.
    pub(crate) fn follow_snap(&mut self) {
        if let Some(window) = self.carried() {
            self.update_snap(window, self.seat.pointer_point());
        }
    }

    /// Follows a window that is being dragged: shows the preview when the
    /// pointer gets to an edge, moves it when that is another edge now,
    /// and lets it go when the pointer leaves.
    pub fn update_snap(&mut self, window: WindowId, point: Point) {
        let screen = *self.wm.screen_at(point);
        // An edge another output begins at is on the way there, and
        // nothing to stop against.
        let outer = |&(_, past): &(Mode, Point)| self.wm.screen_containing(past).is_none();
        let mode = target(screen.rect, screen.usable, point).filter(outer);
        // An overview carries it to a workspace, not to a part of the
        // screen.
        let mode = mode.filter(|_| !self.overview_open(screen.id));
        let mode = mode.map(|(mode, _)| (mode, screen.id));
        let shown = self.snap.as_ref().and_then(|preview| preview.mode);
        if mode == shown {
            return;
        }
        let (now, length) = (Instant::now(), self.snap_length());
        let current = self.snap.as_ref().map(|preview| preview.look(now, length));
        let filled = mode.and_then(|(mode, screen)| self.wm.mode_rect(screen, mode));
        let (from, to) = match (filled, current) {
            (Some(rect), current) => {
                // It grows out of the window.
                let frame = self.wm.get(window).map_or(rect, |window| window.rect);
                let rect = rect.outset(-MARGIN, -MARGIN, -MARGIN, -MARGIN);
                (current.unwrap_or((frame, 0.0)), (rect, 1.0))
            }
            (None, Some(current)) => (current, (current.0, 0.0)),
            (None, None) => return,
        };
        self.snap = Some(Preview {
            window,
            mode,
            from,
            to,
            start: now,
        });
    }

    /// The drag is over. Returns what the window snaps to and on which
    /// output, if anything.
    pub fn take_snap(&mut self) -> Option<(Mode, ScreenId)> {
        self.snap.take()?.mode
    }

    /// Whether the preview is between two looks.
    pub(super) fn snap_moving(&self) -> bool {
        let (now, length) = (self.clock.now, self.snap_length());
        let moving = |preview: &Preview| progress(preview.start, now, length) < 1.0;
        self.snap.as_ref().is_some_and(moving)
    }

    /// Forgets a preview that has faded away or lost its drag.
    pub(super) fn settle_snap(&mut self) {
        let dragged = |preview: &Preview| self.carried() == Some(preview.window);
        let gone = |preview: &Preview| preview.mode.is_none() && !self.snap_moving();
        if self
            .snap
            .as_ref()
            .is_some_and(|preview| gone(preview) || !dragged(preview))
        {
            self.snap = None;
        }
    }

    /// The preview, which goes right below the window it is for.
    pub(super) fn push_snap(&self, window: WindowId, out: &mut Scene) {
        let Some(preview) = self
            .snap
            .as_ref()
            .filter(|preview| preview.window == window)
        else {
            return;
        };
        let (rect, opacity) = preview.look(self.clock.now, self.snap_length());
        if opacity <= 0.0 || rect.is_empty() {
            return;
        }
        let theme = &self.theme;
        let glass = Element::backdrop(BACKDROP_KEY, rect, BLUR, !theme.dark);
        let glass = glass.rounded(CORNER).faded(opacity * (1.0 - SEE_THROUGH));
        let tint = theme.overlay().alpha(TINT);
        let tint = Element::solid(TINT_KEY, rect, tint, CORNER).faded(opacity);
        let shade = [0.0, 0.0, 0.0, BORDER_SHADE];
        let border = Element::ring(BORDER_KEY, rect, shade, CORNER, BORDER).faded(opacity);
        out.extend([(glass, None), (tint, None), (border, None)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_edges_snap_and_the_middle_does_not() {
        let output = Rect::new(0, 0, 1280, 800);
        let at = |x, y| target(output, output, Point::new(x, y)).map(|(mode, _)| mode);
        assert_eq!(at(640, 0), Some(Mode::Maximized));
        assert_eq!(at(0, 400), Some(Mode::Half(Side::Left)));
        assert_eq!(at(1279, 400), Some(Mode::Half(Side::Right)));
        // A corner is the side it is on.
        assert_eq!(at(0, 0), Some(Mode::Half(Side::Left)));
        assert_eq!(at(640, 400), None);
        assert_eq!(at(640, 799), None);
        // A bar along the top and one along the left are part of the
        // edges they are on.
        let usable = Rect::new(48, 32, 1232, 768);
        let at = |x, y| target(output, usable, Point::new(x, y)).map(|(mode, _)| mode);
        assert_eq!(at(640, 20), Some(Mode::Maximized));
        assert_eq!(at(30, 400), Some(Mode::Half(Side::Left)));
        assert_eq!(at(1279, 400), Some(Mode::Half(Side::Right)));
        assert_eq!(at(640, 40), None);
    }

    #[test]
    fn a_preview_gets_from_one_look_to_the_other() {
        let start = Instant::now();
        let (small, large) = (Rect::new(100, 100, 200, 100), Rect::new(0, 0, 640, 800));
        let preview = Preview {
            window: WindowId(1),
            mode: Some((Mode::Half(Side::Left), ScreenId(0))),
            from: (small, 0.0),
            to: (large, 1.0),
            start,
        };
        let length = Duration::from_millis(160);
        assert_eq!(preview.look(start, length), (small, 0.0));
        assert_eq!(preview.look(start + length, length), (large, 1.0));
        let (rect, opacity) = preview.look(start + length / 2, length);
        assert!(rect.w > small.w && rect.w < large.w && opacity > 0.5 && opacity < 1.0);
        // Without animations it is there at once.
        assert_eq!(preview.look(start, Duration::ZERO), (large, 1.0));
    }
}
