//! `ext-background-effect-v1`: a client has what is behind a part of a
//! surface shown blurred, as its own translucent pixels then lie over
//! frosted glass.
//!
//! Where that is takes effect with the next commit of the surface, in
//! [`crate::protocol::compositor`]; how it is drawn is in [`crate::scene`],
//! and how often what is behind it is blurred again in
//! [`crate::render::glass`].

use protocols::ext_background_effect_v1::ext_background_effect_manager_v1::Capability;
use protocols::ext_background_effect_v1::{
    ExtBackgroundEffectManagerV1, ExtBackgroundEffectSurfaceV1, ext_background_effect_manager_v1,
    ext_background_effect_surface_v1,
};
use protocols::wayland::{WlRegion, WlSurface};
use wire::{Bind, GlobalName};

use crate::state::State;

impl Bind<ExtBackgroundEffectManagerV1> for State {
    fn bind(&mut self, this: &ExtBackgroundEffectManagerV1, _: GlobalName) -> wire::Result {
        // Blurring is the renderer's to do, and there may be none.
        this.capabilities(match self.renderer {
            Some(_) => Capability::BLUR,
            None => Capability::default(),
        });
        Ok(())
    }
}

impl ext_background_effect_manager_v1::Requests for State {
    fn get_background_effect(
        &mut self,
        this: &ExtBackgroundEffectManagerV1,
        id: ExtBackgroundEffectSurfaceV1,
        surface: WlSurface,
    ) -> wire::Result {
        let data = &mut self.surfaces[&surface];
        if data.effect_surface.is_some() {
            let error = ext_background_effect_manager_v1::Error::BackgroundEffectExists;
            return Err(this.error(error, "the surface has a background effect"));
        }
        data.effect_surface = Some(id.clone());
        self.background_effects.insert(&id, surface);
        Ok(())
    }
}

impl ext_background_effect_surface_v1::Requests for State {
    fn set_blur_region(
        &mut self,
        this: &ExtBackgroundEffectSurfaceV1,
        region: Option<WlRegion>,
    ) -> wire::Result {
        // The region is copied, as those of the surface itself are.
        let region = region.map(|region| self.regions[&region].clone());
        let surface = self.background_effects.get(this);
        let Some(surface) = surface.and_then(|surface| self.surfaces.get_mut(surface)) else {
            let error = ext_background_effect_surface_v1::Error::SurfaceDestroyed;
            return Err(this.error(error, "the surface is gone"));
        };
        surface.set_blur_region(region);
        Ok(())
    }

    fn destroyed(&mut self, this: &ExtBackgroundEffectSurfaceV1) {
        let surface = self.background_effects.remove(this);
        // Without it nothing is blurred, from the next commit on.
        if let Some(surface) = surface.and_then(|surface| self.surfaces.get_mut(&surface)) {
            surface.effect_surface = None;
            surface.set_blur_region(None);
        }
    }
}
