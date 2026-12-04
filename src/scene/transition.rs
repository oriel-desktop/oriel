//! Transitions: how far along something is that takes a moment.
//!
//! Nothing the compositor does waits for a transition. What changed has
//! changed at once, where windows are and who has the focus included;
//! only how it is drawn gets there gradually. So all there is to a
//! transition is when it began and how long it takes, and everything
//! that glides, fades or grows asks here how far along it is by the
//! frame being drawn.
//!
//! Every length is said for windows that glide as long as is usual
//! ([`USUAL`]), and is longer or shorter along with how long they are
//! set to glide: with that at nothing, nothing takes any time.

use std::time::{Duration, Instant};

use crate::state::State;

/// How long windows glide unless the configuration says otherwise.
pub const USUAL: Duration = Duration::from_millis(240);

/// Overrides how long windows glide, in milliseconds. Stretching it
/// makes it possible to look at a transition in the middle; zero turns
/// them all off.
const LENGTH_ENV: &str = "ORIEL_ANIMATION_MS";

/// How far along something is at a moment that began at another and
/// takes so long, from 0 to 1. What takes no time is over at once.
pub fn progress(since: Instant, now: Instant, length: Duration) -> f64 {
    if length.is_zero() {
        return 1.0;
    }
    let elapsed = now.saturating_duration_since(since);
    (elapsed.as_secs_f64() / length.as_secs_f64()).min(1.0)
}

/// What every transition goes by: the time of the frame being drawn,
/// and how long windows glide.
pub struct Clock {
    pub now: Instant,
    glide: Duration,
}

impl Clock {
    /// A clock for windows that glide so long, unless the environment
    /// says otherwise.
    pub fn new(glide: Duration) -> Self {
        let mut clock = Self {
            now: Instant::now(),
            glide,
        };
        clock.set_glide(glide);
        clock
    }

    /// Windows glide so long from now on, unless the environment says
    /// otherwise.
    pub fn set_glide(&mut self, glide: Duration) {
        let said = std::env::var(LENGTH_ENV).ok();
        let said = said.and_then(|value| value.parse().ok());
        self.glide = said.map_or(glide, Duration::from_millis);
    }

    /// How long windows glide; nothing at all when transitions are off.
    pub fn glide(&self) -> Duration {
        self.glide
    }

    /// Starts preparing a frame: fixes its time.
    pub fn tick(&mut self) {
        self.now = Instant::now();
    }
}

impl State {
    /// How long something takes that takes `usual` when windows glide
    /// as long as is usual.
    pub fn span(&self, usual: Duration) -> Duration {
        let glide = self.clock.glide();
        usual.mul_f64(glide.as_secs_f64() / USUAL.as_secs_f64())
    }

    /// How far along something is by the frame being drawn that began
    /// at a moment and usually takes so long.
    pub fn along(&self, since: Instant, usual: Duration) -> f64 {
        progress(since, self.clock.now, self.span(usual))
    }

    /// Whether anything is on its way by the frame being drawn. While
    /// something is, outputs are looked at again at every refresh even
    /// when what they show looks no different: a step too small to show
    /// by one refresh, such as the last pixel of a window gliding to a
    /// stop, shows by a later one, and nothing else might come along to
    /// have that drawn.
    pub fn transitions_running(&self) -> bool {
        self.animations.running()
            || self.effects_running()
            || self.turns_running()
            || self.overviews_moving()
            || self.snap_moving()
            || self.switcher_moving()
            || self.tip_fading()
            || self.hints_fading()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_takes_a_while_gets_there_and_what_takes_no_time_is_there() {
        let start = Instant::now();
        let length = Duration::from_millis(200);
        assert_eq!(progress(start, start, length), 0.0);
        assert_eq!(progress(start, start + length / 2, length), 0.5);
        assert_eq!(progress(start, start + length * 3, length), 1.0);
        // Asked about a moment before it began, it has not begun.
        assert_eq!(progress(start + length, start, length), 0.0);
        assert_eq!(progress(start, start, Duration::ZERO), 1.0);
    }
}
