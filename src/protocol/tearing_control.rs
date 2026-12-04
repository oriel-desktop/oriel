//! `tearing-control-v1`: a client says that what a surface shows had
//! better be on the screen at once than wait for the next refresh, at the
//! price of a picture that is of two frames for a moment. Games ask for
//! that when they are told not to wait for the monitor.
//!
//! What is said takes effect with the next commit of the surface, in
//! [`crate::protocol::compositor`]. It is followed only where nothing
//! else would be seen to tear: for a fullscreen window that is in front
//! on its output, and by a backend that can show a frame at once, which
//! is [`crate::backend::drm`] alone.

use protocols::tearing_control_v1::wp_tearing_control_v1::PresentationHint;
use protocols::tearing_control_v1::{
    WpTearingControlManagerV1, WpTearingControlV1, wp_tearing_control_manager_v1,
    wp_tearing_control_v1,
};
use protocols::wayland::WlSurface;
use wire::Bind;

use crate::protocol::output::OutputId;
use crate::state::State;
use crate::wm::Mode;

impl State {
    /// Whether the frames of an output are shown at once, torn: its
    /// front window is fullscreen and says that it may be.
    pub fn tears(&self, output: OutputId) -> bool {
        let front = self.wm.front(output).and_then(|window| self.wm.get(window));
        let Some(window) = front.filter(|window| window.mode == Mode::Fullscreen) else {
            return false;
        };
        let toplevel = self.windows.get(&window.id);
        let surface =
            toplevel.and_then(|toplevel| self.surfaces.get(&self.toplevels[toplevel].surface));
        surface.is_some_and(|surface| surface.current.tearing)
    }
}

impl Bind<WpTearingControlManagerV1> for State {}

impl wp_tearing_control_manager_v1::Requests for State {
    fn get_tearing_control(
        &mut self,
        this: &WpTearingControlManagerV1,
        id: WpTearingControlV1,
        surface: WlSurface,
    ) -> wire::Result {
        let data = &mut self.surfaces[&surface];
        if data.tearing_control.is_some() {
            let error = wp_tearing_control_manager_v1::Error::TearingControlExists;
            return Err(this.error(error, "the surface has a tearing control"));
        }
        data.tearing_control = Some(id.clone());
        self.tearing_controls.insert(&id, surface);
        Ok(())
    }
}

impl wp_tearing_control_v1::Requests for State {
    fn set_presentation_hint(
        &mut self,
        this: &WpTearingControlV1,
        hint: PresentationHint,
    ) -> wire::Result {
        // Without its surface it is there to be destroyed, and no more.
        let surface = self.tearing_controls.get(this);
        if let Some(surface) = surface.and_then(|surface| self.surfaces.get_mut(surface)) {
            surface.set_tearing(hint == PresentationHint::Async);
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &WpTearingControlV1) {
        let surface = self.tearing_controls.remove(this);
        // Without it nothing tears, from the next commit on.
        if let Some(surface) = surface.and_then(|surface| self.surfaces.get_mut(&surface)) {
            surface.tearing_control = None;
            surface.set_tearing(false);
        }
    }
}
