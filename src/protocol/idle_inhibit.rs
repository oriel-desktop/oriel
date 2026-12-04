//! `idle-inhibit`: a client asks that the screen neither lock nor go dark
//! by itself while a surface of its is to be seen, as a player does for
//! a film. What comes of it is in [`crate::lock`].

use protocols::idle_inhibit_v1::{
    ZwpIdleInhibitManagerV1, ZwpIdleInhibitorV1, zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1,
};
use protocols::wayland::WlSurface;
use wire::Bind;

use crate::state::State;

impl Bind<ZwpIdleInhibitManagerV1> for State {}

impl zwp_idle_inhibit_manager_v1::Requests for State {
    fn create_inhibitor(
        &mut self,
        _this: &ZwpIdleInhibitManagerV1,
        id: ZwpIdleInhibitorV1,
        surface: WlSurface,
    ) -> wire::Result {
        self.inhibitors.insert(&id, surface);
        Ok(())
    }
}

impl zwp_idle_inhibitor_v1::Requests for State {
    fn destroyed(&mut self, this: &ZwpIdleInhibitorV1) {
        if self.inhibitors.remove(this).is_some() {
            self.inhibitor_gone();
        }
    }
}
