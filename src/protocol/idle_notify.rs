//! `ext-idle-notify`: a client is told when the user has done nothing for
//! as long as it says, and when they are back. Programs that lock the
//! screen or put the machine to sleep after a while go by it.
//!
//! Each notification has a time of its own, counted from the last input
//! or from when it was asked for, whichever is later. Those of the first
//! kind hold off while a client keeps the screen from going dark
//! ([`State::idle_inhibited`]); those that are asked for by input alone
//! do not. The times are looked at with the rest of what waits for
//! nothing to happen ([`crate::lock`]).

use std::time::{Duration, Instant};

use protocols::ext_idle_notify_v1::{
    ExtIdleNotificationV1, ExtIdleNotifierV1, ext_idle_notification_v1, ext_idle_notifier_v1,
};
use protocols::wayland::WlSeat;
use wire::Bind;

use crate::state::State;

/// What a client waits to hear.
pub struct IdleNote {
    /// How long nothing has to be done.
    timeout: Duration,
    /// Not before this is nothing counted as not done: when it was asked
    /// for, or when a client last kept it from being told.
    from: Instant,
    /// It was told that nothing is done, and not yet that something is.
    idled: bool,
    /// Whatever clients keep from happening, it goes by input alone.
    input_only: bool,
}

impl State {
    /// When a notification is due, unless it was told already.
    fn idle_note_due(&self, note: &IdleNote) -> Option<Instant> {
        let last = match note.input_only {
            true => self.lock.touched,
            false => self.lock.last_input,
        };
        (!note.idled).then(|| last.max(note.from) + note.timeout)
    }

    /// When the first of the notifications is due.
    pub fn idle_notes_deadline(&self) -> Option<Instant> {
        let due = self.idle_notes.values();
        due.filter_map(|note| self.idle_note_due(note)).min()
    }

    /// Tells those whose time has come that nothing is being done.
    pub fn wake_idle_notes(&mut self, now: Instant) {
        let due = |note: &IdleNote| self.idle_note_due(note).is_some_and(|at| now >= at);
        let handles = self.idle_notes.handles();
        let due: Vec<ExtIdleNotificationV1> = handles
            .into_iter()
            .filter(|handle| due(&self.idle_notes[handle]))
            .collect();
        if due.is_empty() {
            return;
        }
        let inhibited = self.idle_inhibited();
        for handle in due {
            let note = &mut self.idle_notes[&handle];
            if inhibited && !note.input_only {
                // As far off again as if it had just been asked for.
                note.from = now;
            } else {
                note.idled = true;
                handle.idled();
            }
        }
    }

    /// The user did something: those that were told otherwise hear of it.
    pub(crate) fn idle_resumed(&mut self) {
        for handle in self.idle_notes.handles() {
            if std::mem::take(&mut self.idle_notes[&handle].idled) {
                handle.resumed();
            }
        }
    }

    fn add_idle_note(&mut self, id: &ExtIdleNotificationV1, timeout: u32, input_only: bool) {
        let note = IdleNote {
            timeout: Duration::from_millis(u64::from(timeout)),
            from: Instant::now(),
            idled: false,
            input_only,
        };
        self.idle_notes.insert(id, note);
    }
}

impl Bind<ExtIdleNotifierV1> for State {}

impl ext_idle_notifier_v1::Requests for State {
    fn get_idle_notification(
        &mut self,
        _this: &ExtIdleNotifierV1,
        id: ExtIdleNotificationV1,
        timeout: u32,
        _seat: WlSeat,
    ) -> wire::Result {
        self.add_idle_note(&id, timeout, false);
        Ok(())
    }

    fn get_input_idle_notification(
        &mut self,
        _this: &ExtIdleNotifierV1,
        id: ExtIdleNotificationV1,
        timeout: u32,
        _seat: WlSeat,
    ) -> wire::Result {
        self.add_idle_note(&id, timeout, true);
        Ok(())
    }
}

impl ext_idle_notification_v1::Requests for State {
    fn destroyed(&mut self, this: &ExtIdleNotificationV1) {
        self.idle_notes.remove(this);
    }
}
