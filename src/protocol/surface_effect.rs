//! `oriel-surface-effect-v1`, oriel's own: a client says which of the
//! effects ([`crate::effect`]) a layer surface or a popup of its own
//! comes and goes in, and whether a layer surface glides when it moves.
//!
//! What it says is kept with the surface, whatever role it has, and is
//! looked at when the surface shows, moves and no longer shows, in
//! [`crate::protocol::layer_shell`] and [`crate::protocol::xdg_popup`].

use protocols::oriel_surface_effect_v1::OrielSurfaceEffectManagerV1;
use protocols::oriel_surface_effect_v1::oriel_surface_effect_manager_v1::{self, Effect};
use protocols::wayland::WlSurface;
use wire::Bind;

use crate::effect::of_protocol;
use crate::state::State;

impl Bind<OrielSurfaceEffectManagerV1> for State {}

impl oriel_surface_effect_manager_v1::Requests for State {
    fn set_effect(
        &mut self,
        _this: &OrielSurfaceEffectManagerV1,
        surface: WlSurface,
        open: Effect,
        close: Effect,
    ) -> wire::Result {
        let coming = &mut self.surfaces[&surface].coming;
        (coming.open, coming.close) = (of_protocol(open), of_protocol(close));
        Ok(())
    }

    fn set_glide(
        &mut self,
        _this: &OrielSurfaceEffectManagerV1,
        surface: WlSurface,
        glide: u32,
    ) -> wire::Result {
        self.surfaces[&surface].coming.glide = glide != 0;
        Ok(())
    }
}
