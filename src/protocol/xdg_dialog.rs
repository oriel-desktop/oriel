//! `xdg-dialog`: a window says it is a dialog of its parent, and whether
//! it is modal, that is, whether the parent cannot be used until the
//! dialog is dealt with.
//!
//! A modal dialog is taken the way Windows takes one. Its parent passes
//! the focus on to it, however it is asked for, and takes no input at
//! all: no pointer, no touch, no presses on its title bar. Pressing on it
//! brings the dialog to the front, which then blinks to show where to
//! look. The dialog goes out of sight and comes back together with what
//! it is for (see `wm`). The parent may be of another program, through
//! `xdg_foreign`, which is where this counts most: a program does not
//! know of a dialog a portal shows for it, and cannot keep itself from
//! being used meanwhile.

use std::time::{Duration, Instant};

use protocols::xdg_dialog_v1::{XdgDialogV1, XdgWmDialogV1, xdg_dialog_v1, xdg_wm_dialog_v1};
use protocols::xdg_shell::XdgToplevel;
use wire::{Bind, ObjectMap};

use crate::state::State;
use crate::wm::WindowId;

/// How long a blink looks inactive, and then active again.
const BLINK: Duration = Duration::from_millis(80);
/// How many times a dialog blinks.
const BLINKS: u32 = 3;

#[derive(Default)]
pub struct Dialogs {
    /// Each dialog object with the window it is about.
    objects: ObjectMap<XdgDialogV1, XdgToplevel>,
    /// The dialog that blinks, and since when.
    blinking: Option<(WindowId, Instant)>,
}

impl Dialogs {
    /// How far a blink has come: the number of halves gone by, while it
    /// is not over.
    fn halves(&self, now: Instant) -> Option<(WindowId, u32)> {
        let (window, since) = self.blinking?;
        let halves = (now - since).as_millis() / BLINK.as_millis();
        (halves < u128::from(BLINKS * 2)).then_some((window, halves as u32))
    }
}

impl State {
    /// Does nothing once the window is gone, as the object then does.
    fn make_modal(&mut self, dialog: &XdgDialogV1, modal: bool) {
        let Some(toplevel) = self.dialogs.objects.get(dialog) else {
            return;
        };
        let Some(data) = self.toplevels.get_mut(toplevel) else {
            return;
        };
        data.modal = modal;
        if let Some(window) = data.window {
            self.wm.set_modal(window, modal);
        }
    }

    /// Whether a window is drawn, and told it is, as the one that has the
    /// focus: it has it, and is not blinking out.
    pub fn looks_active(&self, window: WindowId) -> bool {
        let out = |(blinking, halves)| blinking == window && halves % 2 == 0;
        let blinking_out = self.dialogs.halves(Instant::now()).is_some_and(out);
        self.active_window == Some(window) && !blinking_out
    }

    /// Makes the window that has the focus blink, as the modal dialog of
    /// a window that was pressed on.
    pub fn blink_focused(&mut self) {
        let Some(window) = self.wm.focused() else {
            return;
        };
        self.dialogs.blinking = Some((window, Instant::now()));
        self.reconfigure_window(window);
    }

    /// When the blinking dialog is to look the other way, or stop.
    pub(crate) fn blink_deadline(&self) -> Option<Instant> {
        let (_, since) = self.dialogs.blinking?;
        let halves = self.dialogs.halves(Instant::now());
        Some(since + BLINK * halves.map_or(BLINKS * 2, |(_, halves)| halves + 1))
    }

    /// Shows the dialog the way the blink has come to.
    pub(crate) fn wake_blink(&mut self, now: Instant) {
        let Some((window, _)) = self.dialogs.blinking else {
            return;
        };
        if self.dialogs.halves(now).is_none() {
            self.dialogs.blinking = None;
        }
        self.reconfigure_window(window);
    }
}

impl Bind<XdgWmDialogV1> for State {}

impl xdg_wm_dialog_v1::Requests for State {
    fn get_xdg_dialog(
        &mut self,
        this: &XdgWmDialogV1,
        id: XdgDialogV1,
        toplevel: XdgToplevel,
    ) -> wire::Result {
        if self
            .dialogs
            .objects
            .values()
            .any(|about| *about == toplevel)
        {
            let error = xdg_wm_dialog_v1::Error::AlreadyUsed;
            return Err(this.error(error, "the toplevel has a dialog object already"));
        }
        self.dialogs.objects.insert(&id, toplevel);
        Ok(())
    }
}

impl xdg_dialog_v1::Requests for State {
    fn set_modal(&mut self, this: &XdgDialogV1) -> wire::Result {
        self.make_modal(this, true);
        Ok(())
    }

    fn unset_modal(&mut self, this: &XdgDialogV1) -> wire::Result {
        self.make_modal(this, false);
        Ok(())
    }

    fn destroyed(&mut self, this: &XdgDialogV1) {
        self.make_modal(this, false);
        self.dialogs.objects.remove(this);
    }
}
