//! The two things there are to paste: the clipboard, and the primary
//! selection, which is whatever was selected last and goes where the
//! middle button is pressed.
//!
//! Three protocols set and read them. `wl_data_device` does the
//! clipboard and `primary-selection` the other, each for the client that
//! has the keyboard; `ext-data-control` does both for clients that are
//! told of them whether or not they have it. Whichever a source came
//! through, it is offered through all that read what it holds.

use std::os::fd::BorrowedFd;

use protocols::ext_data_control_v1::ExtDataControlSourceV1;
use protocols::primary_selection_v1::ZwpPrimarySelectionSourceV1;
use protocols::wayland::WlDataSource;

use crate::state::State;

/// One of the two.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Which {
    Clipboard,
    Primary,
}

/// The source that holds one of them, of whichever protocol.
#[derive(Clone, PartialEq)]
pub enum Holder {
    Data(WlDataSource),
    Primary(ZwpPrimarySelectionSourceV1),
    Control(ExtDataControlSourceV1),
}

impl Holder {
    fn is_alive(&self) -> bool {
        match self {
            Holder::Data(source) => source.is_alive(),
            Holder::Primary(source) => source.is_alive(),
            Holder::Control(source) => source.is_alive(),
        }
    }

    /// Has the source write what it holds into the pipe a receiver
    /// opened.
    pub fn send(&self, mime_type: &str, fd: BorrowedFd<'_>) {
        if !self.is_alive() {
            return;
        }
        match self {
            Holder::Data(source) => source.send(mime_type, fd),
            Holder::Primary(source) => source.send(mime_type, fd),
            Holder::Control(source) => source.send(mime_type, fd),
        }
    }

    fn cancelled(&self) {
        match self {
            Holder::Data(source) => source.cancelled(),
            Holder::Primary(source) => source.cancelled(),
            Holder::Control(source) => source.cancelled(),
        }
    }
}

/// What the clipboard and the primary selection hold, in that order.
#[derive(Default)]
pub struct Selections([Option<Holder>; 2]);

impl State {
    /// What holds one of the two, if anything does.
    pub(super) fn selection(&self, which: Which) -> Option<Holder> {
        let held = self.selections.0[which as usize].clone();
        held.filter(Holder::is_alive)
    }

    /// The MIME types a source offers.
    pub(super) fn mimes_of(&self, holder: &Holder) -> Vec<String> {
        match holder {
            Holder::Data(source) => self.data.mimes(source),
            Holder::Primary(source) => self.primary.mimes(source),
            Holder::Control(source) => self.control.mimes(source),
        }
        .to_vec()
    }

    /// Puts a source in the place of what held one of the two, or
    /// nothing, and tells those that read it.
    pub(super) fn select(&mut self, which: Which, holder: Option<Holder>) {
        let old = std::mem::replace(&mut self.selections.0[which as usize], holder.clone());
        if let Some(old) = old.filter(|old| Some(old) != holder.as_ref() && old.is_alive()) {
            old.cancelled();
        }
        self.announce_selection(which);
    }

    /// A source is gone, and what it held with it.
    pub(super) fn source_gone(&mut self, holder: &Holder) {
        for which in [Which::Clipboard, Which::Primary] {
            let held = &mut self.selections.0[which as usize];
            if held.as_ref() == Some(holder) {
                *held = None;
                self.announce_selection(which);
            }
        }
    }

    fn announce_selection(&mut self, which: Which) {
        self.tell_focus(which);
        self.tell_controls(which);
    }

    /// Tells the client that has the keyboard focus what there is to
    /// paste. Clients learn of it only while focused.
    pub fn send_selection(&mut self) {
        self.tell_focus(Which::Clipboard);
        self.tell_focus(Which::Primary);
    }

    fn tell_focus(&mut self, which: Which) {
        let Some(focus) = &self.seat.keyboard_focus else {
            return;
        };
        let client = focus.client().id();
        match which {
            Which::Clipboard => self.send_clipboard(client),
            Which::Primary => self.send_primary(client),
        }
    }
}
