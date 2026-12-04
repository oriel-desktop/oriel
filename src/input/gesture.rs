//! Gestures of several fingers on a touchpad, as libinput tells of
//! them. Three fingers swiping are the desktop's own: sideways they turn
//! to the workspace beside, and pushed up far enough they open the
//! overview ([`crate::scene::overview`]). The others go to the client
//! the pointer is on, through `pointer-gestures`
//! ([`crate::protocol::pointer_gestures`]).

use protocols::wayland::WlSurface;

use crate::backend::{Gesture, GestureKind};
use crate::state::State;
use crate::wm::ScreenId;

/// How far three fingers have to swipe sideways to turn to another
/// workspace, as libinput measures it: about 8 mm.
const SWIPE_DISTANCE: f64 = 300.0;
/// How far they swipe to pull a screen sideways by a card, while they
/// hold it: about 25 mm.
const SWIPE_WIDTH: f64 = 1000.0;
/// How far sideways they go, and further than up, before the cards
/// slide along with them: about 2 mm. From then on they only turn to a
/// workspace, and no longer open the overview, even back where they
/// began; until then, fingers pushing up may drift sideways.
const SIDEWAYS: f64 = 80.0;
/// How far up they push against the overview before they get through
/// to it, about 3 mm, and how far the windows are on their way to it
/// by then: a little, for the push to be felt.
const PUSH: f64 = 120.0;
const LIFT: f64 = 0.08;
/// How far up they go, once through, to take the overview from the
/// cards to the windows laid out: about 7 mm.
const DEPTH: f64 = 280.0;

/// Who a gesture going on is for.
pub(crate) enum Gesturing {
    /// Three fingers swiping, which pull the screen along: how far they
    /// went since they began, before anything sped it up, and once they
    /// went sideways enough to only turn to a workspace, how far sideways
    /// they were then, from where on the cards slide along.
    Turn(f64, f64, Option<f64>),
    /// Three fingers that hold the overview of a screen, the one that
    /// had the focus then: the depth it was at when they took it, and
    /// how far up they went since, as far as it goes.
    Overview(ScreenId, f64, f64),
    /// One a client is told of: the surface the pointer was on when it
    /// began, which is told of the rest of it wherever the pointer goes.
    Client(GestureKind, WlSurface),
    /// One nobody is told of, because nothing was under the pointer.
    Nobody,
}

/// How far up fingers that took the overview at a depth have gone since,
/// kept to what keeps it between the desktop and the windows laid out:
/// past either end it stays there, and comes back the moment they do.
fn pushed(from: f64, up: f64) -> f64 {
    up.clamp(-from * DEPTH, (2.0 - from) * DEPTH)
}

impl State {
    /// Three fingers swiping across a touchpad pull the primary screen,
    /// whichever has the focus, along with them, the workspace beside the
    /// one it shows
    /// coming in after it: that after it when they go left, as if they
    /// pushed the row of workspaces along, and that before it when they
    /// go right. Past either end it goes only a little, held back as if
    /// by a band, and slides back. Lifted after going far
    /// enough, more sideways than up or down, they turn to it; else the
    /// screen goes back.
    ///
    /// Unless they went sideways first, three fingers pushed up meet
    /// some resistance, and once through it take the screen on to the
    /// overview, from then on only up or down, wherever they hold it.
    /// Lifted, it opens or goes back by where it was going. Three
    /// fingers on a screen whose overview is there, or on its way, take
    /// it from where it is.
    ///
    /// Other gestures go to the surface the pointer is on as they begin.
    pub fn pointer_gesture(&mut self, gesture: Gesture) {
        // It goes where things stand after what came before it.
        self.settle();
        self.seat.tap = None;
        if self.note_input() {
            // A gesture that woke the screen does nothing else.
            self.end_gesture(true);
            return;
        }
        match gesture {
            Gesture::Begin(kind, fingers) => {
                // libinput ends one before it begins another, but a
                // gesture left going would never be ended otherwise.
                self.end_gesture(true);
                let surface = self.seat.focus.as_ref().map(|focus| focus.surface.clone());
                let overview = self.overview_depth().filter(|_| !self.locked());
                let overview = overview.map(|depth| depth.clamp(0.0, 2.0));
                self.seat.gesture = Some(match (kind, fingers, surface) {
                    (GestureKind::Swipe, 3, _) => match overview {
                        Some(depth) => {
                            let screen = self.wm.current().id;
                            self.hold_overview(screen, depth);
                            Gesturing::Overview(screen, depth, 0.0)
                        }
                        None => Gesturing::Turn(0.0, 0.0, None),
                    },
                    (_, _, Some(surface)) => {
                        self.send_gesture_begin(kind, &surface, fingers);
                        Gesturing::Client(kind, surface)
                    }
                    (_, _, None) => Gesturing::Nobody,
                });
            }
            Gesture::Update(motion) => match &mut self.seat.gesture {
                Some(Gesturing::Turn(dx, dy, sideways)) => {
                    *dx += motion.unaccelerated.0;
                    *dy += motion.unaccelerated.1;
                    let up = (-*dy).max(0.0);
                    let past = SIDEWAYS.max(up);
                    if sideways.is_none() && dx.abs() > past {
                        *sideways = Some(dx.signum() * past);
                    }
                    let (dx, sideways) = (*dx, *sideways);
                    if self.locked() {
                        return;
                    }
                    if sideways.is_none() && up >= PUSH {
                        // Through: the overview takes the screen over
                        // from where the turn has it, which is the
                        // primary one, and that has the focus from now.
                        self.focus_output(self.wm.primary().id);
                        self.open_overview(Some(1.0 + LIFT));
                        let screen = self.wm.current().id;
                        let further = pushed(1.0 + LIFT, up - PUSH);
                        self.hold_overview(screen, 1.0 + LIFT + further / DEPTH);
                        let held = Gesturing::Overview(screen, 1.0 + LIFT, further);
                        self.seat.gesture = Some(held);
                        return;
                    }
                    let pulled = sideways.map_or(0.0, |from| dx - from);
                    let lift = if sideways.is_some() {
                        0.0
                    } else {
                        LIFT * up / PUSH
                    };
                    self.hold_turn(pulled / SWIPE_WIDTH, lift);
                }
                Some(Gesturing::Overview(screen, from, up)) => {
                    *up = pushed(*from, *up - motion.unaccelerated.1);
                    let (screen, depth) = (*screen, *from + *up / DEPTH);
                    if !self.locked() {
                        self.hold_overview(screen, depth);
                    }
                }
                Some(Gesturing::Client(kind, surface)) => {
                    let (kind, surface) = (*kind, surface.clone());
                    self.send_gesture_update(kind, &surface, &motion);
                }
                Some(Gesturing::Nobody) | None => {}
            },
            Gesture::End(cancelled) => self.end_gesture(cancelled),
        }
    }

    /// Ends the gesture going on, if there is one: three fingers lifted
    /// far enough along turn to the workspace beside, unless what they
    /// did counts for nothing; the overview they held opens or goes
    /// back; a client is told the fingers were lifted.
    fn end_gesture(&mut self, cancelled: bool) {
        match self.seat.gesture.take() {
            Some(Gesturing::Turn(dx, dy, sideways)) => {
                let here = self.wm.active_workspace();
                let dx = sideways.map_or(0.0, |from| dx - from);
                let turned =
                    !cancelled && !self.locked() && dx.abs() >= SWIPE_DISTANCE.max(dy.abs());
                let to = match dx < 0.0 {
                    true => Some(here + 1),
                    false => here.checked_sub(1),
                };
                self.release_turn(to.filter(|_| turned));
            }
            Some(Gesturing::Overview(..)) => self.release_overview(cancelled),
            Some(Gesturing::Client(kind, surface)) => {
                self.send_gesture_end(kind, &surface, cancelled);
            }
            Some(Gesturing::Nobody) | None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingers_move_the_overview_one_to_one_and_no_further_than_its_ends() {
        assert_eq!(pushed(1.0, 0.0), 0.0);
        assert_eq!(pushed(1.0, DEPTH / 2.0), DEPTH / 2.0);
        // Past either end it stays there.
        assert_eq!(pushed(1.0, DEPTH * 3.0), DEPTH);
        assert_eq!(pushed(1.0, -DEPTH * 3.0), -DEPTH);
        assert_eq!(pushed(0.5, -DEPTH), -DEPTH / 2.0);
    }
}
