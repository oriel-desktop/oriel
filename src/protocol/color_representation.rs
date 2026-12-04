//! `color-representation-v1`: a client says how red, green and blue are
//! had from the numbers in a surface's buffers. Decoded video holds
//! brightness and two differences of colour instead, and comes in
//! several kinds; this is what tells them apart.
//!
//! What is said takes effect with the next commit of the surface, in
//! [`crate::protocol::compositor`], which is also where a buffer that
//! cannot be read the way the surface says is refused. The reading is
//! done by the shader that draws the buffer, by the arithmetic of
//! [`crate::render::Yuv`].

use protocols::color_representation_v1::wp_color_representation_surface_v1::{
    AlphaMode, ChromaLocation, Coefficients, Error, Range,
};
use protocols::color_representation_v1::{
    WpColorRepresentationManagerV1, WpColorRepresentationSurfaceV1,
    wp_color_representation_manager_v1, wp_color_representation_surface_v1,
};
use protocols::wayland::WlSurface;
use wire::{Bind, GlobalName};

use crate::protocol::compositor::{Matrix, Surface};
use crate::render::YuvMatrix;
use crate::state::State;

/// The matrices of video that can be asked for, by their names. Each
/// goes with numbers that use all of their range and with numbers that
/// do not.
const MATRICES: [(Coefficients, YuvMatrix); 5] = [
    (Coefficients::Bt709, YuvMatrix::Bt709),
    (Coefficients::Fcc, YuvMatrix::Fcc),
    (Coefficients::Bt601, YuvMatrix::Bt601),
    (Coefficients::Smpte240, YuvMatrix::Smpte240),
    (Coefficients::Bt2020, YuvMatrix::Bt2020),
];

impl State {
    /// The surface one of these objects is of, which may be gone.
    fn represented(&mut self, this: &WpColorRepresentationSurfaceV1) -> wire::Result<&mut Surface> {
        let surface = self.representations.get(this);
        let surface = surface.and_then(|surface| self.surfaces.get_mut(surface));
        surface.ok_or_else(|| this.error(Error::Inert, "the surface is gone"))
    }
}

impl Bind<WpColorRepresentationManagerV1> for State {
    fn bind(&mut self, this: &WpColorRepresentationManagerV1, _: GlobalName) -> wire::Result {
        // Colours come multiplied by how much of them shows, as
        // everything else here has them.
        this.supported_alpha_mode(AlphaMode::PremultipliedElectrical);
        this.supported_coefficients_and_ranges(Coefficients::Identity, Range::Full);
        for (name, _) in MATRICES {
            this.supported_coefficients_and_ranges(name, Range::Full);
            this.supported_coefficients_and_ranges(name, Range::Limited);
        }
        this.done();
        Ok(())
    }
}

impl wp_color_representation_manager_v1::Requests for State {
    fn get_surface(
        &mut self,
        this: &WpColorRepresentationManagerV1,
        id: WpColorRepresentationSurfaceV1,
        surface: WlSurface,
    ) -> wire::Result {
        let data = &mut self.surfaces[&surface];
        if data.representation_surface.is_some() {
            let error = wp_color_representation_manager_v1::Error::SurfaceExists;
            return Err(this.error(error, "the surface has one already"));
        }
        data.representation_surface = Some(id.clone());
        self.representations.insert(&id, surface);
        Ok(())
    }
}

impl wp_color_representation_surface_v1::Requests for State {
    fn set_alpha_mode(
        &mut self,
        this: &WpColorRepresentationSurfaceV1,
        alpha_mode: AlphaMode,
    ) -> wire::Result {
        self.represented(this)?;
        // The one mode there is is the one surfaces have anyway.
        match alpha_mode {
            AlphaMode::PremultipliedElectrical => Ok(()),
            _ => Err(this.error(Error::AlphaMode, "that alpha mode is not offered")),
        }
    }

    fn set_coefficients_and_range(
        &mut self,
        this: &WpColorRepresentationSurfaceV1,
        coefficients: Coefficients,
        range: Range,
    ) -> wire::Result {
        let surface = self.represented(this)?;
        let known = MATRICES.iter().find(|(name, _)| *name == coefficients);
        let matrix = match (coefficients, known, range) {
            (Coefficients::Identity, _, Range::Full) => Matrix::Rgb,
            (_, Some((_, matrix)), range) => Matrix::Yuv(*matrix, range == Range::Full),
            _ => return Err(this.error(Error::Coefficients, "that matrix is not offered")),
        };
        surface.set_matrix(Some(matrix));
        Ok(())
    }

    fn set_chroma_location(
        &mut self,
        this: &WpColorRepresentationSurfaceV1,
        chroma_location: ChromaLocation,
    ) -> wire::Result {
        // Across, colour is measured on the left column or between the
        // two. Down, on the upper row or between the two; the lower row,
        // which next to nothing uses, is taken as between.
        let between = match chroma_location {
            ChromaLocation::Type0 | ChromaLocation::Type4 => (false, true),
            ChromaLocation::Type1 | ChromaLocation::Type5 => (true, true),
            ChromaLocation::Type2 => (false, false),
            ChromaLocation::Type3 => (true, false),
        };
        self.represented(this)?.set_between(Some(between));
        Ok(())
    }

    fn destroyed(&mut self, this: &WpColorRepresentationSurfaceV1) {
        let surface = self.representations.remove(this);
        // Without it the surface says nothing of its buffers again.
        if let Some(surface) = surface.and_then(|surface| self.surfaces.get_mut(&surface)) {
            surface.representation_surface = None;
            surface.set_matrix(None);
            surface.set_between(None);
        }
    }
}
