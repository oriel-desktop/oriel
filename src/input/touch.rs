//! Fingers on a touch screen: which surface each of them is on, and
//! what one does where there is none.
//!
//! A finger that comes down on a surface of a client that listens for
//! touch is that surface's until it is lifted. Anywhere else it stands
//! in for the pointer with its left button held: on the frame of a
//! window, on a menu, on what is asked of the user, and on the surface
//! of a client that knows the pointer only. That way a finger does there
//! what the mouse does, and nothing is written twice. One finger at a
//! time is the pointer; others that come down beside it do nothing.

use protocols::wayland::{WlSurface, WlTouch};
use wire::{ClientId, Fixed};

use super::{BUTTON_LEFT, Grab, Hit};
use crate::geometry::Point;
use crate::state::State;

/// What a finger that is down is to.
#[derive(Clone)]
enum Target {
    /// A surface, which starts at a place on the outputs.
    Surface { surface: WlSurface, origin: Point },
    /// The pointer, which goes where it goes.
    Pointer,
    /// Nothing: it came down where another had the say, or woke the
    /// screen and no more.
    Nothing,
}

/// A finger that is down.
pub struct Finger {
    /// What the device tells it from the others by.
    id: i32,
    /// Where it is among the outputs.
    at: (f64, f64),
    target: Target,
}

impl State {
    fn touches_of(&self, client: ClientId) -> Vec<WlTouch> {
        let owned = |touch: &&WlTouch| touch.client().id() == client && touch.is_alive();
        self.seat.touches.iter().filter(owned).cloned().collect()
    }

    /// Remembers who was told something, to be told when all that
    /// happened at once was said.
    fn touched(&mut self, touches: Vec<WlTouch>) {
        for touch in touches {
            if !self.seat.unframed.contains(&touch) {
                self.seat.unframed.push(touch);
            }
        }
    }

    /// A finger came down at a place among the outputs.
    pub fn touch_down(&mut self, time: u32, id: i32, x: f64, y: f64) {
        // It goes where things stand after what came before it.
        self.settle();
        // One that was never seen to lift is lifted now.
        self.touch_up(time, id);
        self.seat.tap = None;
        // A finger that finds the screen dark only brings it back.
        let target = match self.note_input() {
            true => Target::Nothing,
            false => self.touch_target(time, id, (x, y)),
        };
        let at = (x, y);
        self.seat.fingers.push(Finger { id, at, target });
    }

    /// Decides what a finger that comes down is to, and tells whoever
    /// that is.
    fn touch_target(&mut self, time: u32, id: i32, (x, y): (f64, f64)) -> Target {
        self.dismiss_tip();
        self.ping_focused();
        let point = Point::new(x.floor() as i32, y.floor() as i32);
        let hit = self.hit_test(point.x, point.y);
        // While something is dragged or a menu is open, that has the
        // say everywhere.
        let free = self.seat.grab == Grab::None && self.menu.is_none();
        if let (
            Hit::Surface {
                surface, origin, ..
            },
            true,
        ) = (&hit, free)
        {
            let touches = self.touches_of(surface.client().id());
            if !touches.is_empty() {
                self.mean_output(point);
                if !self.locked() {
                    self.attend(&hit);
                }
                let serial = self.server.next_serial();
                let (sx, sy) = (x - f64::from(origin.x), y - f64::from(origin.y));
                for touch in &touches {
                    let (sx, sy) = (Fixed::from_f64(sx), Fixed::from_f64(sy));
                    touch.down(serial, time, surface, id, sx, sy);
                }
                self.touched(touches);
                let (surface, origin) = (surface.clone(), *origin);
                return Target::Surface { surface, origin };
            }
        }
        if self.seat.buttons > 0 {
            return Target::Nothing;
        }
        self.pointer_motion(time, x, y);
        self.pointer_button(time, BUTTON_LEFT, true);
        Target::Pointer
    }

    /// A finger that is down is somewhere else.
    pub fn touch_motion(&mut self, time: u32, id: i32, x: f64, y: f64) {
        self.note_input();
        let Some(finger) = self.seat.fingers.iter_mut().find(|finger| finger.id == id) else {
            return;
        };
        finger.at = (x, y);
        match finger.target.clone() {
            Target::Surface { surface, origin } if surface.is_alive() => {
                let (sx, sy) = (x - f64::from(origin.x), y - f64::from(origin.y));
                let touches = self.touches_of(surface.client().id());
                for touch in &touches {
                    touch.motion(time, id, Fixed::from_f64(sx), Fixed::from_f64(sy));
                }
                self.touched(touches);
            }
            Target::Pointer => self.pointer_motion(time, x, y),
            Target::Surface { .. } | Target::Nothing => {}
        }
    }

    /// A finger was lifted.
    pub fn touch_up(&mut self, time: u32, id: i32) {
        let fingers = &mut self.seat.fingers;
        let Some(index) = fingers.iter().position(|finger| finger.id == id) else {
            return;
        };
        match fingers.remove(index).target {
            Target::Surface { surface, .. } if surface.is_alive() => {
                let touches = self.touches_of(surface.client().id());
                let serial = self.server.next_serial();
                for touch in &touches {
                    touch.up(serial, time, id);
                }
                self.touched(touches);
            }
            Target::Pointer => self.pointer_button(time, BUTTON_LEFT, false),
            Target::Surface { .. } | Target::Nothing => {}
        }
    }

    /// All that happened to the fingers at one time has been told.
    pub fn touch_frame(&mut self) {
        for touch in std::mem::take(&mut self.seat.unframed) {
            if touch.is_alive() {
                touch.frame();
            }
        }
    }

    /// The fingers that are down are no longer anyone's: the device
    /// says so, or is gone.
    pub fn touch_cancel(&mut self) {
        let time = self.time_ms();
        for finger in std::mem::take(&mut self.seat.fingers) {
            match finger.target {
                Target::Surface { surface, .. } if surface.is_alive() => {
                    self.cancel_touches(surface.client().id());
                }
                Target::Pointer => self.pointer_button(time, BUTTON_LEFT, false),
                Target::Surface { .. } | Target::Nothing => {}
            }
        }
    }

    /// Tells a client its fingers are taken from it, all of them, which
    /// is the only way it is told.
    fn cancel_touches(&mut self, client: ClientId) {
        for touch in self.touches_of(client) {
            touch.cancel();
        }
        for finger in &mut self.seat.fingers {
            let its = |surface: &WlSurface| surface.client().id() == client;
            if matches!(&finger.target, Target::Surface { surface, .. } if its(surface)) {
                finger.target = Target::Nothing;
            }
        }
    }

    /// A client that is touched asks for what goes with the pointer
    /// only: to have a window moved or resized, or something dragged
    /// out of it. The first of its fingers becomes the pointer with a
    /// button held, and the client hears no more of any. Whether there
    /// was such a finger, and the pointer was free for it.
    pub(crate) fn touch_to_pointer(&mut self, client: ClientId) -> bool {
        let its = |finger: &Finger| {
            matches!(&finger.target, Target::Surface { surface, .. }
                if surface.client().id() == client)
        };
        let found = self.seat.fingers.iter().position(its);
        let (Some(index), 0) = (found, self.seat.buttons) else {
            return false;
        };
        self.cancel_touches(client);
        let finger = &mut self.seat.fingers[index];
        finger.target = Target::Pointer;
        let (x, y) = finger.at;
        self.pointer_motion(self.time_ms(), x, y);
        // As if it had been pressed where the finger is.
        self.seat.buttons += 1;
        true
    }

    /// Forgets a surface that is going away: fingers on it are nobody's,
    /// and its client hears them lifted, or it would wait for them.
    pub(super) fn touch_surface_destroyed(&mut self, surface: &WlSurface) {
        let mut lifted = Vec::new();
        for finger in &mut self.seat.fingers {
            if matches!(&finger.target, Target::Surface { surface: on, .. } if on == surface) {
                finger.target = Target::Nothing;
                lifted.push(finger.id);
            }
        }
        if lifted.is_empty() {
            return;
        }
        let (time, serial) = (self.time_ms(), self.server.next_serial());
        for touch in self.touches_of(surface.client().id()) {
            for &id in &lifted {
                touch.up(serial, time, id);
            }
            touch.frame();
        }
    }

    /// There is a touch screen, or there is none any more, which the
    /// seats tell their clients.
    pub fn set_touch(&mut self, there: bool) {
        if std::mem::replace(&mut self.seat.has_touch, there) == there {
            return;
        }
        if !there {
            self.touch_cancel();
        }
        let capabilities = self.seat.capabilities();
        for seat in &self.seat.seats {
            seat.capabilities(capabilities);
        }
    }
}
