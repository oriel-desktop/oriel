//! `fifo-v1`: a client has a commit wait until what an earlier one
//! showed has been on the screen for a refresh. Games ask for that to
//! show each frame for a refresh at least, as on a screen that waits
//! for the monitor, without waiting for frame callbacks, which do not
//! come while their window cannot be seen.
//!
//! What is said takes effect with the next commit of the surface, in
//! [`crate::protocol::compositor`], which also holds back the commits
//! that wait. A refresh passes for a surface when a frame of its output
//! is drawn, or that output waits for its next refresh without one.
//! What cannot be seen waits for nothing.

use protocols::fifo_v1::{WpFifoManagerV1, WpFifoV1, wp_fifo_manager_v1, wp_fifo_v1};
use protocols::wayland::WlSurface;
use wire::Bind;

use crate::protocol::compositor::Surface;
use crate::state::State;

impl State {
    /// The surface of a fifo object, or the error for one whose surface
    /// is gone.
    fn fifo_surface(&mut self, this: &WpFifoV1) -> wire::Result<&mut Surface> {
        let surface = self.fifos.get(this);
        let surface = surface.and_then(|surface| self.surfaces.get_mut(surface));
        let error = wp_fifo_v1::Error::SurfaceDestroyed;
        surface.ok_or_else(|| this.error(error, "the surface is gone"))
    }
}

impl Bind<WpFifoManagerV1> for State {}

impl wp_fifo_manager_v1::Requests for State {
    fn get_fifo(
        &mut self,
        this: &WpFifoManagerV1,
        id: WpFifoV1,
        surface: WlSurface,
    ) -> wire::Result {
        let data = &mut self.surfaces[&surface];
        if data.fifo.is_some() {
            let error = wp_fifo_manager_v1::Error::AlreadyExists;
            return Err(this.error(error, "the surface has a fifo object"));
        }
        data.fifo = Some(id.clone());
        self.fifos.insert(&id, surface);
        Ok(())
    }
}

impl wp_fifo_v1::Requests for State {
    fn set_barrier(&mut self, this: &WpFifoV1) -> wire::Result {
        self.fifo_surface(this)?.set_barrier();
        Ok(())
    }

    fn wait_barrier(&mut self, this: &WpFifoV1) -> wire::Result {
        self.fifo_surface(this)?.wait_barrier();
        Ok(())
    }

    fn destroyed(&mut self, this: &WpFifoV1) {
        // What it said stays said.
        let surface = self.fifos.remove(this);
        if let Some(surface) = surface.and_then(|surface| self.surfaces.get_mut(&surface)) {
            surface.fifo = None;
        }
    }
}
