//! `keyboard-shortcuts-inhibit`: a client asks for the keys the
//! compositor keeps for itself while a surface of its has the keyboard,
//! as a program does that shows another machine, whose desktop has
//! shortcuts of its own.
//!
//! Whoever asks is given it, and it holds for as long as the object is
//! there: nothing here takes it back. What stays the compositor's all
//! the same is in [`crate::input::keys`].

use protocols::keyboard_shortcuts_inhibit_v1::zwp_keyboard_shortcuts_inhibit_manager_v1::Error;
use protocols::keyboard_shortcuts_inhibit_v1::{
    ZwpKeyboardShortcutsInhibitManagerV1, ZwpKeyboardShortcutsInhibitorV1,
    zwp_keyboard_shortcuts_inhibit_manager_v1, zwp_keyboard_shortcuts_inhibitor_v1,
};
use protocols::wayland::{WlSeat, WlSurface};
use wire::Bind;

use crate::state::State;

impl State {
    /// The surface that has the keyboard asked for the keys the
    /// compositor would keep.
    pub(crate) fn shortcuts_inhibited(&self) -> bool {
        let focus = self.seat.keyboard_focus.as_ref();
        focus.is_some_and(|focus| self.shortcut_inhibitors.values().any(|of| of == focus))
    }
}

impl Bind<ZwpKeyboardShortcutsInhibitManagerV1> for State {}

impl zwp_keyboard_shortcuts_inhibit_manager_v1::Requests for State {
    fn inhibit_shortcuts(
        &mut self,
        this: &ZwpKeyboardShortcutsInhibitManagerV1,
        id: ZwpKeyboardShortcutsInhibitorV1,
        surface: WlSurface,
        // There is one seat.
        _seat: WlSeat,
    ) -> wire::Result {
        if self.shortcut_inhibitors.values().any(|of| *of == surface) {
            let error = Error::AlreadyInhibited;
            return Err(this.error(error, "the surface has the shortcuts already"));
        }
        id.active();
        self.shortcut_inhibitors.insert(&id, surface);
        Ok(())
    }
}

impl zwp_keyboard_shortcuts_inhibitor_v1::Requests for State {
    fn destroyed(&mut self, this: &ZwpKeyboardShortcutsInhibitorV1) {
        self.shortcut_inhibitors.remove(this);
    }
}
