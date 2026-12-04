//! Windows on their way from one rectangle to another, and surfaces of
//! layers that are told to glide too. This exists only in what is drawn:
//! the window manager's rectangles change at once, and so do where
//! layers are.

use std::collections::HashMap;
use std::time::Instant;

use super::Scene;
use super::transition::USUAL;
use crate::geometry::Rect;
use crate::state::State;
use crate::wm::WindowId;

/// A window, or a surface of a layer, on its way from one rectangle to
/// another.
#[derive(Clone, Copy)]
struct Animation {
    from: Rect,
    start: Instant,
}

/// Fast at first, then settling: the cubic ease-out curve.
pub fn ease_out(t: f64) -> f64 {
    let rest = 1.0 - t.clamp(0.0, 1.0);
    1.0 - rest * rest * rest
}

/// Slow at first and at last, fast in between: the cubic ease-in-out
/// curve.
pub fn ease_in_out(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    match t < 0.5 {
        true => 4.0 * t * t * t,
        false => 1.0 - (2.0 - 2.0 * t).powi(3) / 2.0,
    }
}

/// The rectangle part of the way from one to another.
pub fn blend(from: Rect, to: Rect, progress: f64) -> Rect {
    let mix = |a: i32, b: i32| (f64::from(a) + f64::from(b - a) * progress).round() as i32;
    let (x, y) = (mix(from.x, to.x), mix(from.y, to.y));
    let (right, bottom) = (
        mix(from.right(), to.right()),
        mix(from.bottom(), to.bottom()),
    );
    Rect::new(x, y, right - x, bottom - y)
}

/// Where a rectangle ends up when the space `from` is stretched onto `to`.
/// Edges are mapped one by one, so that neighbours stay neighbours.
pub fn map_rect(rect: Rect, from: Rect, to: Rect) -> Rect {
    let scale_x = f64::from(to.w) / f64::from(from.w.max(1));
    let scale_y = f64::from(to.h) / f64::from(from.h.max(1));
    let x = |value: i32| (f64::from(to.x) + f64::from(value - from.x) * scale_x).round() as i32;
    let y = |value: i32| (f64::from(to.y) + f64::from(value - from.y) * scale_y).round() as i32;
    let (left, top) = (x(rect.x), y(rect.y));
    Rect::new(left, top, x(rect.right()) - left, y(rect.bottom()) - top)
}

/// The windows and the surfaces of layers that are on their way, each
/// from where it set out.
#[derive(Default)]
pub struct Animations {
    windows: HashMap<WindowId, Animation>,
    /// By the number of the surface.
    layers: HashMap<u64, Animation>,
}

impl Animations {
    /// Whether anything is on the move.
    pub fn running(&self) -> bool {
        !self.windows.is_empty() || !self.layers.is_empty()
    }
}

impl State {
    /// Where a window is drawn by the frame being drawn, given where it
    /// really is.
    pub fn drawn_at(&self, window: WindowId, rect: Rect) -> Rect {
        let Some(animation) = self.animations.windows.get(&window) else {
            return rect;
        };
        let progress = self.along(animation.start, USUAL);
        blend(animation.from, rect, ease_out(progress))
    }

    /// A window that was at `old` glides from where it is drawn now to
    /// wherever it turns out to be.
    pub fn glide(&mut self, window: WindowId, old: Rect) {
        if !self.clock.glide().is_zero() {
            let from = self.drawn_at(window, old);
            let start = Instant::now();
            self.animations
                .windows
                .insert(window, Animation { from, start });
        }
    }

    /// Where a surface of a layer that is really at `rect` is drawn by
    /// the frame being drawn.
    fn layer_drawn_at(&self, uid: u64, rect: Rect) -> Rect {
        let Some(animation) = self.animations.layers.get(&uid) else {
            return rect;
        };
        let progress = self.along(animation.start, USUAL);
        blend(animation.from, rect, ease_out(progress))
    }

    /// A surface of a layer that was at `old` glides from where it is
    /// drawn now to wherever it is now, as a window does.
    pub(crate) fn glide_layer(&mut self, uid: u64, old: Rect) {
        if !self.clock.glide().is_zero() {
            let from = self.layer_drawn_at(uid, old);
            let start = Instant::now();
            self.animations
                .layers
                .insert(uid, Animation { from, start });
        }
    }

    /// A surface of a layer no longer shows, and goes where it is.
    pub(crate) fn layer_stops(&mut self, uid: u64) {
        self.animations.layers.remove(&uid);
    }

    /// Draws the elements of a surface of a layer added to a scene from
    /// `first` on where it has got to on its way: all of what it shows,
    /// as big as it is (`real`), is squeezed into the rectangle reached,
    /// as what a window shows is into its frame. Until it shows what it
    /// was told, that is what it showed before, which so first stays
    /// where it was.
    pub(crate) fn draw_gliding_layer(
        &self,
        uid: u64,
        rect: Rect,
        real: Rect,
        out: &mut Scene,
        first: usize,
    ) {
        if !self.animations.layers.contains_key(&uid) {
            return;
        }
        let shown = self.layer_drawn_at(uid, rect);
        // Squeezed one way more than the other, nothing gets rounder.
        let map = |rect| map_rect(rect, real, shown);
        for (element, _) in &mut out[first..] {
            *element = element.clone().mapped(map, 1.0);
        }
    }

    /// Forgets the windows that have got where they go by the frame
    /// being drawn.
    pub(super) fn settle_animations(&mut self) {
        let mut animations = std::mem::take(&mut self.animations);
        let going = |animation: &mut Animation| self.along(animation.start, USUAL) < 1.0;
        animations.windows.retain(|_, animation| going(animation));
        animations.layers.retain(|_, animation| going(animation));
        self.animations = animations;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_starts_fast_and_ends_exactly() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert_eq!(ease_out(7.0), 1.0);
        // Not linear: more than half of the way in the first third.
        assert!(ease_out(1.0 / 3.0) > 0.6);
        assert!(ease_out(0.5) < ease_out(0.6));
    }

    #[test]
    fn blending_reaches_both_ends() {
        let (from, to) = (Rect::new(100, 100, 300, 200), Rect::new(0, 28, 1280, 772));
        assert_eq!(blend(from, to, 0.0), from);
        assert_eq!(blend(from, to, 1.0), to);
        let half = blend(from, to, 0.5);
        assert_eq!((half.x, half.y, half.w, half.h), (50, 64, 790, 486));
    }

    #[test]
    fn mapping_keeps_neighbours_touching() {
        let (from, to) = (Rect::new(0, 0, 300, 300), Rect::new(10, 10, 100, 100));
        let left = map_rect(Rect::new(0, 0, 150, 300), from, to);
        let right = map_rect(Rect::new(150, 0, 150, 300), from, to);
        assert_eq!(left, Rect::new(10, 10, 50, 100));
        assert_eq!(left.right(), right.x);
        assert_eq!(right.right(), to.right());
    }
}
