//! `pointer-gestures`: a client is told of fingers swiping, pinching or
//! resting together on a touchpad while the pointer is on a surface of
//! its, so that a picture grows under two fingers moving apart, or a
//! browser goes back at a swipe. Each kind is told through an object of
//! its own, asked for through the client's `wl_pointer`. Which gestures
//! go to clients, and which are the desktop's own, is in
//! [`crate::input`].

use protocols::pointer_gestures_v1::{
    ZwpPointerGestureHoldV1, ZwpPointerGesturePinchV1, ZwpPointerGestureSwipeV1,
    ZwpPointerGesturesV1, zwp_pointer_gesture_hold_v1, zwp_pointer_gesture_pinch_v1,
    zwp_pointer_gesture_swipe_v1, zwp_pointer_gestures_v1,
};
use protocols::wayland::{WlPointer, WlSurface};
use wire::{Bind, Fixed};

use crate::backend::{GestureKind, GestureMotion};
use crate::state::State;

/// An object a client is told of one kind of gesture through.
#[derive(Clone, PartialEq)]
pub enum GestureHandle {
    Swipe(ZwpPointerGestureSwipeV1),
    Pinch(ZwpPointerGesturePinchV1),
    Hold(ZwpPointerGestureHoldV1),
}

impl GestureHandle {
    fn kind(&self) -> GestureKind {
        match self {
            Self::Swipe(_) => GestureKind::Swipe,
            Self::Pinch(_) => GestureKind::Pinch,
            Self::Hold(_) => GestureKind::Hold,
        }
    }

    fn client(&self) -> &wire::Client {
        match self {
            Self::Swipe(handle) => handle.client(),
            Self::Pinch(handle) => handle.client(),
            Self::Hold(handle) => handle.client(),
        }
    }
}

impl State {
    /// The objects the client a surface belongs to is told of a kind of
    /// gesture through. None once the surface is gone.
    fn gesture_handles(&self, kind: GestureKind, surface: &WlSurface) -> Vec<GestureHandle> {
        if !surface.is_alive() {
            return Vec::new();
        }
        let client = surface.client().id();
        let handles = self.seat.gestures.iter();
        let told =
            |handle: &&GestureHandle| handle.kind() == kind && handle.client().id() == client;
        handles.filter(told).cloned().collect()
    }

    /// Tells a client that so many fingers began a gesture over a
    /// surface of its.
    pub(crate) fn send_gesture_begin(&self, kind: GestureKind, surface: &WlSurface, fingers: u32) {
        let handles = self.gesture_handles(kind, surface);
        if handles.is_empty() {
            return;
        }
        let (serial, time) = (self.server.next_serial(), self.time_ms());
        for handle in handles {
            match handle {
                GestureHandle::Swipe(swipe) => swipe.begin(serial, time, surface, fingers),
                GestureHandle::Pinch(pinch) => pinch.begin(serial, time, surface, fingers),
                GestureHandle::Hold(hold) => hold.begin(serial, time, surface, fingers),
            }
        }
    }

    /// Tells a client how the fingers moved since it was last told.
    pub(crate) fn send_gesture_update(
        &self,
        kind: GestureKind,
        surface: &WlSurface,
        motion: &GestureMotion,
    ) {
        let time = self.time_ms();
        let [dx, dy, scale, rotation] = [
            motion.moved.0,
            motion.moved.1,
            motion.scale,
            motion.rotation,
        ]
        .map(Fixed::from_f64);
        for handle in self.gesture_handles(kind, surface) {
            match handle {
                GestureHandle::Swipe(swipe) => swipe.update(time, dx, dy),
                GestureHandle::Pinch(pinch) => pinch.update(time, dx, dy, scale, rotation),
                // Fingers that rest have nothing to say as they go.
                GestureHandle::Hold(_) => {}
            }
        }
    }

    /// Tells a client the fingers were lifted, and whether what they did
    /// counts for nothing.
    pub(crate) fn send_gesture_end(&self, kind: GestureKind, surface: &WlSurface, cancelled: bool) {
        let handles = self.gesture_handles(kind, surface);
        if handles.is_empty() {
            return;
        }
        let (serial, time) = (self.server.next_serial(), self.time_ms());
        let cancelled = i32::from(cancelled);
        for handle in handles {
            match handle {
                GestureHandle::Swipe(swipe) => swipe.end(serial, time, cancelled),
                GestureHandle::Pinch(pinch) => pinch.end(serial, time, cancelled),
                GestureHandle::Hold(hold) => hold.end(serial, time, cancelled),
            }
        }
    }

    fn gesture_gone(&mut self, handle: GestureHandle) {
        self.seat.gestures.retain(|kept| *kept != handle);
    }
}

impl Bind<ZwpPointerGesturesV1> for State {}

impl zwp_pointer_gestures_v1::Requests for State {
    fn get_swipe_gesture(
        &mut self,
        _: &ZwpPointerGesturesV1,
        id: ZwpPointerGestureSwipeV1,
        _pointer: WlPointer,
    ) -> wire::Result {
        self.seat.gestures.push(GestureHandle::Swipe(id));
        Ok(())
    }

    fn get_pinch_gesture(
        &mut self,
        _: &ZwpPointerGesturesV1,
        id: ZwpPointerGesturePinchV1,
        _pointer: WlPointer,
    ) -> wire::Result {
        self.seat.gestures.push(GestureHandle::Pinch(id));
        Ok(())
    }

    fn get_hold_gesture(
        &mut self,
        _: &ZwpPointerGesturesV1,
        id: ZwpPointerGestureHoldV1,
        _pointer: WlPointer,
    ) -> wire::Result {
        self.seat.gestures.push(GestureHandle::Hold(id));
        Ok(())
    }
}

impl zwp_pointer_gesture_swipe_v1::Requests for State {
    fn destroyed(&mut self, this: &ZwpPointerGestureSwipeV1) {
        self.gesture_gone(GestureHandle::Swipe(this.clone()));
    }
}

impl zwp_pointer_gesture_pinch_v1::Requests for State {
    fn destroyed(&mut self, this: &ZwpPointerGesturePinchV1) {
        self.gesture_gone(GestureHandle::Pinch(this.clone()));
    }
}

impl zwp_pointer_gesture_hold_v1::Requests for State {
    fn destroyed(&mut self, this: &ZwpPointerGestureHoldV1) {
        self.gesture_gone(GestureHandle::Hold(this.clone()));
    }
}
