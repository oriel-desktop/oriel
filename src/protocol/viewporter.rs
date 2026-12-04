//! `viewporter`: a client has a surface show a part of its buffer, at a
//! size that need not be that of the part. Programs draw video and whole
//! windows that way, at whatever resolution suits them.
//!
//! What is set takes effect with the next commit of the surface, in
//! [`crate::protocol::compositor`].

use protocols::viewporter::wp_viewport::Error;
use protocols::viewporter::{WpViewport, WpViewporter, wp_viewport, wp_viewporter};
use protocols::wayland::WlSurface;
use wire::{Bind, Fixed};

use crate::geometry::Size;
use crate::protocol::compositor::Surface;
use crate::state::State;

impl State {
    /// The surface a viewport is of, which may be gone.
    fn viewport_surface(&mut self, viewport: &WpViewport) -> wire::Result<&mut Surface> {
        let surface = self.viewports.get(viewport);
        let surface = surface.and_then(|surface| self.surfaces.get_mut(surface));
        surface.ok_or_else(|| viewport.error(Error::NoSurface, "the surface is gone"))
    }
}

impl Bind<WpViewporter> for State {}

impl wp_viewporter::Requests for State {
    fn get_viewport(
        &mut self,
        this: &WpViewporter,
        id: WpViewport,
        surface: WlSurface,
    ) -> wire::Result {
        let data = &mut self.surfaces[&surface];
        if data.viewport.is_some() {
            let error = wp_viewporter::Error::ViewportExists;
            return Err(this.error(error, "the surface has a viewport"));
        }
        data.viewport = Some(id.clone());
        self.viewports.insert(&id, surface);
        Ok(())
    }
}

impl wp_viewport::Requests for State {
    fn set_source(
        &mut self,
        this: &WpViewport,
        x: Fixed,
        y: Fixed,
        width: Fixed,
        height: Fixed,
    ) -> wire::Result {
        let [x, y, w, h] = [x, y, width, height].map(Fixed::to_f64);
        // All of them minus one is how the source is taken back.
        let source = match [x, y, w, h] == [-1.0; 4] {
            true => None,
            false if x >= 0.0 && y >= 0.0 && w > 0.0 && h > 0.0 => Some([x, y, w, h]),
            false => return Err(this.error(Error::BadValue, "there is no such source")),
        };
        self.viewport_surface(this)?.set_source(source);
        Ok(())
    }

    fn set_destination(&mut self, this: &WpViewport, width: i32, height: i32) -> wire::Result {
        let destination = match (width, height) {
            (-1, -1) => None,
            _ if width > 0 && height > 0 => Some(Size::new(width, height)),
            _ => return Err(this.error(Error::BadValue, "there is no such size")),
        };
        self.viewport_surface(this)?.set_destination(destination);
        Ok(())
    }

    fn destroyed(&mut self, this: &WpViewport) {
        let surface = self.viewports.remove(this);
        // Without it the surface shows its buffer as it is again.
        if let Some(surface) = surface.and_then(|surface| self.surfaces.get_mut(&surface)) {
            surface.viewport = None;
            surface.set_source(None);
            surface.set_destination(None);
        }
    }
}
