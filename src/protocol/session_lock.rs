//! `ext-session-lock`: a program locks the session, shows what a locked
//! screen shows, and unlocks it again when it is satisfied that whoever
//! is there may come in. What being locked means to the rest of the
//! compositor is in [`crate::lock`].
//!
//! One program holds the lock at a time; another that asks while it does
//! is told that it is finished before it began. The one that holds it
//! puts a surface on each output, as large as the output: it is told the
//! size, acknowledges it, and commits a buffer of just that size. Until
//! it has, and wherever it has not, a locked output is black.
//!
//! A program that goes without unlocking leaves the session locked,
//! black on every output; the next to ask for the lock gets it, and is
//! the one that can unlock.

use std::collections::VecDeque;

use protocols::ext_session_lock_v1::{
    ExtSessionLockManagerV1, ExtSessionLockSurfaceV1, ExtSessionLockV1,
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
use protocols::wayland::{WlOutput, WlSurface};
use wire::Bind;

use crate::geometry::{Point, Size};
use crate::protocol::compositor::Role;
use crate::protocol::output::{Output, OutputId};
use crate::render::Element;
use crate::scene::stack::Root;
use crate::scene::{Scene, UI_KEYS};
use crate::state::State;

/// The black a locked output is, behind what the program that locks
/// shows: the output's number makes the key of each.
const BLACK_KEYS: u64 = UI_KEYS | (1 << 28);

/// What a locked screen shows on one output.
pub struct LockSurface {
    pub surface: WlSurface,
    lock: ExtSessionLockV1,
    output: OutputId,
    /// The sizes it was told and has not acknowledged, each with the
    /// serial it was told with.
    sent: VecDeque<(u32, Size)>,
    /// The size it acknowledged last, which its buffers have to have.
    acked: Option<Size>,
}

impl State {
    /// Whether a lock is the one that holds the session locked.
    fn holds(&self, lock: &ExtSessionLockV1) -> bool {
        self.lock.holder.as_ref() == Some(lock)
    }

    /// The surfaces of the program that holds the lock that have
    /// something to show, each with the output it is on.
    fn lock_surfaces_shown(&self) -> impl Iterator<Item = (&LockSurface, Point)> {
        self.lock_surfaces.values().filter_map(|data| {
            let shown = self.surfaces.get(&data.surface)?.has_content();
            let output = self.output(data.output)?;
            (shown && self.holds(&data.lock)).then_some((data, output.origin))
        })
    }

    /// Whether a surface is one a locked screen shows.
    pub fn is_lock_surface(&self, surface: &WlSurface) -> bool {
        let root = self.root_surface(surface);
        self.lock_surfaces_shown()
            .any(|(data, _)| data.surface == root)
    }

    /// The surface that has the keyboard while the session is locked:
    /// that of the primary output, where a lock is likeliest to ask for
    /// the password (oriel-desk-lock asks only there), or else any there is.
    pub fn lock_focus(&self) -> Option<WlSurface> {
        let primary = self.wm.primary().id;
        let mut shown: Vec<&LockSurface> =
            self.lock_surfaces_shown().map(|(data, _)| data).collect();
        shown.sort_by_key(|data| data.output != primary);
        shown.first().map(|data| data.surface.clone())
    }

    /// What the program that holds the lock shows, on each output.
    pub(crate) fn lock_roots(&self) -> Vec<Root> {
        let shown = self.lock_surfaces_shown();
        shown
            .map(|(data, origin)| Root::alone(data.surface.clone(), origin))
            .collect()
    }

    /// A locked session: every output black, and on that what the
    /// program that locks shows there.
    pub(crate) fn push_lock(&self, out: &mut Scene) {
        for output in &self.outputs {
            self.push_lock_on(output, out);
        }
    }

    /// The same of one output alone.
    pub(crate) fn push_lock_on(&self, output: &Output, out: &mut Scene) {
        let key = BLACK_KEYS | u64::from(output.id.0);
        let black = Element::solid(key, output.rect(), [0.0, 0.0, 0.0, 1.0], 0.0);
        out.push((black, None));
        let shown = self.lock_surfaces_shown();
        for (data, origin) in shown.filter(|(data, _)| data.output == output.id) {
            self.push_tree(&data.surface, origin, out);
        }
    }

    /// Tells a lock surface how large its output is, unless it knows.
    fn configure_lock_surface(&mut self, handle: &ExtSessionLockSurfaceV1) {
        let data = &self.lock_surfaces[handle];
        let Some(size) = self.output(data.output).map(|output| output.size) else {
            return;
        };
        let told = data.sent.back().map(|&(_, size)| size).or(data.acked);
        if told == Some(size) || !self.holds(&data.lock) {
            return;
        }
        let serial = self.server.next_serial();
        self.lock_surfaces[handle].sent.push_back((serial, size));
        handle.configure(serial, size.w as u32, size.h as u32);
    }

    /// The outputs changed: what a locked screen shows on each is told
    /// its size anew.
    pub fn configure_lock_surfaces(&mut self) {
        for handle in self.lock_surfaces.handles() {
            self.configure_lock_surface(&handle);
        }
    }

    /// The size the client of a lock surface acknowledged last.
    pub(crate) fn lock_surface_acked(&self, handle: &ExtSessionLockSurfaceV1) -> Option<Size> {
        self.lock_surfaces.get(handle)?.acked
    }

    /// Called when a commit of the surface of a lock surface takes
    /// effect, with the size its client had acknowledged by then.
    pub fn lock_surface_committed(
        &mut self,
        handle: &ExtSessionLockSurfaceV1,
        acked: Option<Size>,
    ) -> wire::Result {
        use ext_session_lock_surface_v1::Error;
        let Some(data) = self.lock_surfaces.get(handle) else {
            return Ok(());
        };
        // What comes of a lock that is no longer one is nobody's concern.
        if !self.holds(&data.lock) {
            return Ok(());
        }
        let Some(acked) = acked else {
            let reason = "committed before a size was acknowledged";
            return Err(handle.error(Error::CommitBeforeFirstAck, reason));
        };
        let surface = &self.surfaces[&data.surface];
        if !surface.has_content() {
            return Err(handle.error(Error::NullBuffer, "committed without a buffer"));
        }
        if surface.size() != acked {
            let reason = format!(
                "{} is not the {acked} that was acknowledged",
                surface.size()
            );
            return Err(handle.error(Error::DimensionsMismatch, reason));
        }
        Ok(())
    }
}

impl Bind<ExtSessionLockManagerV1> for State {}

impl ext_session_lock_manager_v1::Requests for State {
    fn lock(&mut self, _this: &ExtSessionLockManagerV1, id: ExtSessionLockV1) -> wire::Result {
        // Another program holds it: this one is over before it began.
        if self.lock.holder.is_some() {
            id.finished();
            return Ok(());
        }
        // Locked now, or still locked by one that is gone.
        self.lock.holder = Some(id.clone());
        self.begin_lock();
        id.locked();
        Ok(())
    }
}

impl ext_session_lock_v1::Requests for State {
    fn destroy(&mut self, this: &ExtSessionLockV1) -> wire::Result {
        if self.holds(this) {
            let error = ext_session_lock_v1::Error::InvalidDestroy;
            return Err(this.error(error, "the session is locked by this, which has to unlock"));
        }
        Ok(())
    }

    fn get_lock_surface(
        &mut self,
        this: &ExtSessionLockV1,
        id: ExtSessionLockSurfaceV1,
        surface: WlSurface,
        output: WlOutput,
    ) -> wire::Result {
        use ext_session_lock_v1::Error;
        let taken = self.surfaces[&surface].lock_surface.is_some();
        if taken || !self.set_role(&surface, Role::Lock) {
            return Err(this.error(Error::Role, "the surface already has a role"));
        }
        if self.surfaces[&surface].has_content() {
            let reason = "the surface has a buffer already";
            return Err(this.error(Error::AlreadyConstructed, reason));
        }
        // An output that is gone gets a surface nothing ever comes of.
        let on = self.output_of(&output).map(|output| output.id);
        let same = |data: &LockSurface| data.lock == *this && Some(data.output) == on;
        if self.lock_surfaces.values().any(same) {
            let reason = "the output has a lock surface already";
            return Err(this.error(Error::DuplicateOutput, reason));
        }
        self.surfaces[&surface].lock_surface = Some(id.clone());
        let data = LockSurface {
            surface,
            lock: this.clone(),
            output: on.unwrap_or(OutputId(u32::MAX)),
            sent: VecDeque::new(),
            acked: None,
        };
        self.lock_surfaces.insert(&id, data);
        self.configure_lock_surface(&id);
        Ok(())
    }

    fn unlock_and_destroy(&mut self, this: &ExtSessionLockV1) -> wire::Result {
        if !self.holds(this) {
            let error = ext_session_lock_v1::Error::InvalidUnlock;
            return Err(this.error(error, "the session is not locked by this"));
        }
        self.end_lock();
        Ok(())
    }

    fn destroyed(&mut self, this: &ExtSessionLockV1) {
        // Gone without unlocking, as when its program has died: the
        // session stays locked, and shows nothing.
        if self.holds(this) {
            tracing::warn!("the program that locked the session is gone; it stays locked");
            self.lock.holder = None;
            self.redraw_all();
        }
    }
}

impl ext_session_lock_surface_v1::Requests for State {
    fn ack_configure(&mut self, this: &ExtSessionLockSurfaceV1, serial: u32) -> wire::Result {
        let data = &mut self.lock_surfaces[this];
        let Some(&(_, size)) = data.sent.iter().find(|(sent, _)| *sent == serial) else {
            let error = ext_session_lock_surface_v1::Error::InvalidSerial;
            return Err(this.error(error, "no size was told with that serial"));
        };
        // Acknowledging one covers all that were sent before it.
        data.sent.retain(|&(sent, _)| sent > serial);
        data.acked = Some(size);
        Ok(())
    }

    fn destroyed(&mut self, this: &ExtSessionLockSurfaceV1) {
        let Some(data) = self.lock_surfaces.remove(this) else {
            return;
        };
        if let Some(surface) = self.surfaces.get_mut(&data.surface) {
            surface.lock_surface = None;
        }
    }
}
