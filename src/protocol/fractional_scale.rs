//! `fractional-scale-v1`: a client hears the scale a surface would best
//! be drawn at as it is, where that is no whole number. It then draws a
//! buffer of the surface's size times that scale, rounded, and says with
//! a viewport how large the surface is.
//!
//! The scale is told where the others are: with
//! [`Surface::tell_scale`](crate::protocol::compositor::Surface::tell_scale).

use protocols::fractional_scale_v1::wp_fractional_scale_manager_v1::Error;
use protocols::fractional_scale_v1::{
    WpFractionalScaleManagerV1, WpFractionalScaleV1, wp_fractional_scale_manager_v1,
    wp_fractional_scale_v1,
};
use protocols::wayland::WlSurface;
use wire::Bind;

use crate::state::State;

impl Bind<WpFractionalScaleManagerV1> for State {}

impl wp_fractional_scale_manager_v1::Requests for State {
    fn get_fractional_scale(
        &mut self,
        this: &WpFractionalScaleManagerV1,
        id: WpFractionalScaleV1,
        surface: WlSurface,
    ) -> wire::Result {
        let data = &mut self.surfaces[&surface];
        if data.fractional.is_some() {
            let error = Error::FractionalScaleExists;
            return Err(this.error(error, "the surface is told its scale already"));
        }
        // What it was told as a whole number so far.
        id.preferred_scale(data.scale.raw());
        data.fractional = Some(id);
        Ok(())
    }
}

impl wp_fractional_scale_v1::Requests for State {
    fn destroyed(&mut self, this: &WpFractionalScaleV1) {
        for surface in self.surfaces.values_mut() {
            surface.fractional.take_if(|told| told == this);
        }
    }
}
