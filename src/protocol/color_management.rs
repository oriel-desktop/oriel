//! `color-management-v1`: a client says what the colours of a surface's
//! pictures mean, and hears what the output would best be given.
//!
//! What a client says takes effect with the next commit of the surface,
//! in [`crate::protocol::compositor`], and from there the renderer takes
//! every picture to what the output shows. A client that says nothing has
//! its pictures taken for sRGB.
//!
//! Descriptions are made from numbers only. ICC profiles are not taken,
//! and the two curves that need more than a curve to be shown right, the
//! hybrid log-gamma of broadcasts among them, are not offered.

use color::{Curve, Description, Luminance, PQ_PEAK, Primaries};
use protocols::color_management_v1::wp_color_manager_v1::{
    Feature, Primaries as Named, RenderIntent, TransferFunction,
};
use protocols::color_management_v1::wp_image_description_creator_params_v1::Error as ParamsError;
use protocols::color_management_v1::wp_image_description_v1::{Cause, Error as ImageError};
use protocols::color_management_v1::{
    WpColorManagementOutputV1, WpColorManagementSurfaceFeedbackV1, WpColorManagementSurfaceV1,
    WpColorManagerV1, WpImageDescriptionCreatorIccV1, WpImageDescriptionCreatorParamsV1,
    WpImageDescriptionInfoV1, WpImageDescriptionReferenceV1, WpImageDescriptionV1,
    wp_color_management_output_v1, wp_color_management_surface_feedback_v1,
    wp_color_management_surface_v1, wp_color_manager_v1, wp_image_description_creator_icc_v1,
    wp_image_description_creator_params_v1, wp_image_description_reference_v1,
    wp_image_description_v1,
};
use protocols::wayland::{WlOutput, WlSurface};
use std::os::fd::OwnedFd;
use wire::{Bind, GlobalName, ObjectMap};

use crate::protocol::output::OutputId;
use crate::state::State;

/// What can be asked for beyond the least there is.
const FEATURES: [Feature; 7] = [
    Feature::Parametric,
    Feature::SetPrimaries,
    Feature::SetTfPower,
    Feature::SetLuminances,
    Feature::SetMasteringDisplayPrimaries,
    Feature::ExtendedTargetVolume,
    Feature::WindowsScrgb,
];

/// The primaries that have names, by them.
const PRIMARIES: [(Named, Primaries); 9] = [
    (Named::Srgb, Primaries::SRGB),
    (Named::PalM, Primaries::PAL_M),
    (Named::Pal, Primaries::PAL),
    (Named::Ntsc, Primaries::NTSC),
    (Named::GenericFilm, Primaries::GENERIC_FILM),
    (Named::Bt2020, Primaries::BT2020),
    (Named::DciP3, Primaries::DCI_P3),
    (Named::DisplayP3, Primaries::DISPLAY_P3),
    (Named::AdobeRgb, Primaries::ADOBE_RGB),
];

/// How bright a picture is when nothing says, in candela per square
/// metre: what sRGB puts its screen at.
const PLAIN: Luminance = Description::SRGB.luminance;

/// The curves that have names, by them, each with how bright a picture
/// that has the curve is unless it says otherwise.
///
/// The curve that is called sRGB is the power of 2.2 here, which is what
/// screens do with such pictures and what others take it for.
const CURVES: [(TransferFunction, Curve, Luminance); 6] = [
    (
        TransferFunction::Bt1886,
        Curve::Power(2.4),
        Luminance {
            min: 0.01,
            max: 100.0,
            reference: 100.0,
        },
    ),
    (TransferFunction::Gamma22, Curve::Power(2.2), PLAIN),
    (TransferFunction::Gamma28, Curve::Power(2.8), PLAIN),
    (TransferFunction::ExtLinear, Curve::Linear, PLAIN),
    (TransferFunction::Srgb, Curve::Power(2.2), PLAIN),
    (
        TransferFunction::St2084Pq,
        Curve::Pq,
        Luminance {
            min: 0.005,
            max: PQ_PEAK,
            reference: 203.0,
        },
    ),
];

/// A picture in the perceptual quantizer that does not say how bright it
/// gets is taken to get this bright, not as bright as the curve could
/// tell of: next to nothing does, and all of it would be brought down for
/// the sake of what is not there.
const UNSAID_PEAK: f32 = 1000.0;

/// What an image description object stands for.
struct Image {
    /// `None` for one that could not be made, which is never ready.
    description: Option<Description>,
    /// Whether the client may ask what is in it: those it made itself it
    /// may not.
    told: bool,
}

/// What a client has said so far of a description it is making.
#[derive(Default)]
struct Params {
    curve: Option<Curve>,
    /// How bright a picture with the curve is unless told.
    implied: Option<Luminance>,
    primaries: Option<Primaries>,
    luminance: Option<Luminance>,
    /// The screen the picture was made on: its primaries, which are
    /// taken note of and no more, and how dark and how bright it gets.
    mastering_primaries: bool,
    mastering: Option<(f32, f32)>,
    /// The brightest pixel there is, and the brightest a frame is on
    /// average.
    max_cll: Option<u32>,
    max_fall: Option<u32>,
}

impl Params {
    /// The description all of it adds up to, or what is wrong with it.
    fn description(&self) -> Result<Description, (ParamsError, &'static str)> {
        let (Some(curve), Some(primaries)) = (self.curve, self.primaries) else {
            let missing = "a curve and primaries have to be set";
            return Err((ParamsError::IncompleteSet, missing));
        };
        let mut luminance = self.luminance.or(self.implied).unwrap_or(PLAIN);
        if curve == Curve::Pq {
            // Whatever was said: the curve's 1 is what it is.
            luminance.max = PQ_PEAK;
        }
        let (darkest, _) = self.mastering.unwrap_or((luminance.min, luminance.max));
        // Players that do not know how bright a picture gets say zero,
        // which is taken as nothing said. The first version of the
        // protocol also has light levels outside of what the screen the
        // picture was made on could show be an error; players say such
        // things of pictures that are fine, and later versions let them.
        let said = |level: Option<u32>| level.filter(|&level| level > 0);
        let (max_cll, max_fall) = (said(self.max_cll), said(self.max_fall));
        if let (Some(cll), Some(fall)) = (max_cll, max_fall)
            && fall > cll
        {
            let wrong = "a frame is brighter on average than its brightest pixel";
            return Err((ParamsError::InvalidLuminance, wrong));
        }
        let peak = match (max_cll, self.mastering) {
            (Some(cll), _) => cll as f32,
            (None, Some((_, brightest))) => brightest,
            (None, None) if curve == Curve::Pq => UNSAID_PEAK,
            (None, None) => luminance.max,
        };
        luminance.min = darkest;
        Ok(Description {
            primaries,
            curve,
            luminance,
            peak,
        })
    }
}

/// Everything clients have made through the protocol.
pub struct ColorManagement {
    images: ObjectMap<WpImageDescriptionV1, Image>,
    creators: ObjectMap<WpImageDescriptionCreatorParamsV1, Params>,
    /// The surface each of these is of.
    surfaces: ObjectMap<WpColorManagementSurfaceV1, WlSurface>,
    feedbacks: ObjectMap<WpColorManagementSurfaceFeedbackV1, WlSurface>,
    /// Each of these with the output it tells of.
    outputs: Vec<(WpColorManagementOutputV1, OutputId)>,
    /// The number the next description gets. Zero is none.
    next_id: u32,
}

impl Default for ColorManagement {
    fn default() -> Self {
        Self {
            images: ObjectMap::new(),
            creators: ObjectMap::new(),
            surfaces: ObjectMap::new(),
            feedbacks: ObjectMap::new(),
            outputs: Vec::new(),
            next_id: 1,
        }
    }
}

impl ColorManagement {
    /// A number no description has had.
    pub(crate) fn fresh_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    /// Makes an image description object stand for something and says so.
    /// One the compositor tells of is an output's, and has the number
    /// the output's has; any other gets one of its own.
    fn ready(&mut self, image: &WpImageDescriptionV1, description: Description, told: Option<u32>) {
        let id = told.unwrap_or_else(|| self.fresh_id());
        let made = Image {
            description: Some(description),
            told: told.is_some(),
        };
        self.images.insert(image, made);
        image.ready(id);
    }

    /// Makes an image description object one that stands for nothing.
    fn failed(&mut self, image: &WpImageDescriptionV1, cause: Cause, why: &str) {
        let made = Image {
            description: None,
            told: false,
        };
        self.images.insert(image, made);
        image.failed(cause, why);
    }
}

/// A point of CIE 1931 as the protocol carries it: in millionths.
fn millionths([x, y]: [f32; 2]) -> [i32; 2] {
    [x, y].map(|part| (part * 1e6).round() as i32)
}

fn point(x: i32, y: i32) -> [f32; 2] {
    [x, y].map(|part| part as f32 / 1e6)
}

/// Sends everything that makes up a description, and that that was all.
fn inform(info: &WpImageDescriptionInfoV1, description: &Description) {
    let Description {
        primaries,
        curve,
        luminance,
        peak,
    } = *description;
    let [[rx, ry], [gx, gy], [bx, by], [wx, wy]] = [
        primaries.red,
        primaries.green,
        primaries.blue,
        primaries.white,
    ]
    .map(millionths);
    info.primaries(rx, ry, gx, gy, bx, by, wx, wy);
    if let Some((name, _)) = PRIMARIES.iter().find(|(_, known)| *known == primaries) {
        info.primaries_named(*name);
    }
    match (CURVES.iter().find(|(_, known, _)| *known == curve), curve) {
        (Some((name, ..)), _) => info.tf_named(*name),
        (None, Curve::Power(power)) => info.tf_power((power * 1e4).round() as u32),
        // Every other curve there is has a name above.
        (None, _) => {}
    }
    let tenths = |level: f32| (level * 1e4).round() as u32;
    let whole = |level: f32| level.round() as u32;
    info.luminances(
        tenths(luminance.min),
        whole(luminance.max),
        whole(luminance.reference),
    );
    // What can really be shown: the same colours, up to the brightest
    // the screen gets.
    info.target_primaries(rx, ry, gx, gy, bx, by, wx, wy);
    info.target_luminance(tenths(luminance.min), whole(peak));
    info.done();
}

impl State {
    /// Tells clients that what an output is sent has changed, when it
    /// has: those that asked about the output, and, for the primary
    /// output, those that asked what a surface would best be given.
    pub fn follow_output_color(&mut self, id: OutputId) {
        let sent = self.backend.signal(id).color;
        if self.output(id).is_none_or(|output| output.color.0 == sent) {
            return;
        }
        let fresh = self.color.fresh_id();
        let primary = self.primary().id == id;
        let Some(output) = self.output_mut(id) else {
            return;
        };
        output.color = (sent, fresh);
        let handles = output.handles.clone();
        for (told, _) in self.color.outputs.iter().filter(|(_, of)| *of == id) {
            told.image_description_changed();
            let client = told.client().id();
            for handle in handles
                .iter()
                .filter(|handle| handle.client().id() == client)
            {
                if handle.version() >= 2 {
                    handle.done();
                }
            }
        }
        if primary {
            for feedback in self.color.feedbacks.handles() {
                feedback.preferred_changed(fresh);
            }
        }
    }

    /// The description an image description object stands for, if it is
    /// ready.
    fn image(&self, image: &WpImageDescriptionV1) -> Option<Description> {
        self.color.images.get(image)?.description
    }

    /// The parameters a creator has so far.
    fn params(&mut self, creator: &WpImageDescriptionCreatorParamsV1) -> &mut Params {
        &mut self.color.creators[creator]
    }
}

/// The error for a property that is set a second time.
fn already_set(creator: &WpImageDescriptionCreatorParamsV1) -> wire::Error {
    creator.error(ParamsError::AlreadySet, "that was set before")
}

impl Bind<WpColorManagerV1> for State {
    fn bind(&mut self, this: &WpColorManagerV1, _global: GlobalName) -> wire::Result {
        // Colours are taken from one description to another so that they
        // look the same, which is the one intent everyone has to offer.
        this.supported_intent(RenderIntent::Perceptual);
        for feature in FEATURES {
            this.supported_feature(feature);
        }
        for (name, ..) in CURVES {
            this.supported_tf_named(name);
        }
        for (name, _) in PRIMARIES {
            this.supported_primaries_named(name);
        }
        this.done();
        Ok(())
    }
}

impl wp_color_manager_v1::Requests for State {
    fn get_output(
        &mut self,
        _this: &WpColorManagerV1,
        id: WpColorManagementOutputV1,
        output: WlOutput,
    ) -> wire::Result {
        // Of an output that is gone it tells what the primary one is sent.
        let of = self.output_of(&output).unwrap_or(self.primary()).id;
        self.color.outputs.push((id, of));
        Ok(())
    }

    fn get_surface(
        &mut self,
        this: &WpColorManagerV1,
        id: WpColorManagementSurfaceV1,
        surface: WlSurface,
    ) -> wire::Result {
        let data = &mut self.surfaces[&surface];
        if data.color_surface.is_some() {
            let error = wp_color_manager_v1::Error::SurfaceExists;
            return Err(this.error(error, "the surface has one already"));
        }
        data.color_surface = Some(id.clone());
        self.color.surfaces.insert(&id, surface);
        Ok(())
    }

    fn get_surface_feedback(
        &mut self,
        _this: &WpColorManagerV1,
        id: WpColorManagementSurfaceFeedbackV1,
        surface: WlSurface,
    ) -> wire::Result {
        self.color.feedbacks.insert(&id, surface);
        Ok(())
    }

    fn create_icc_creator(
        &mut self,
        this: &WpColorManagerV1,
        _obj: WpImageDescriptionCreatorIccV1,
    ) -> wire::Result {
        let error = wp_color_manager_v1::Error::UnsupportedFeature;
        Err(this.error(error, "ICC profiles are not taken"))
    }

    fn create_parametric_creator(
        &mut self,
        _this: &WpColorManagerV1,
        obj: WpImageDescriptionCreatorParamsV1,
    ) -> wire::Result {
        self.color.creators.insert(&obj, Params::default());
        Ok(())
    }

    fn create_windows_scrgb(
        &mut self,
        _this: &WpColorManagerV1,
        image_description: WpImageDescriptionV1,
    ) -> wire::Result {
        // The numbers are the light, 1 being 80 candela per square metre;
        // plain white is taken to be where BT.2408 puts it, and nothing
        // says how bright it gets.
        let description = Description {
            primaries: Primaries::SRGB,
            curve: Curve::Linear,
            luminance: Luminance {
                min: 0.0,
                max: 80.0,
                reference: 203.0,
            },
            peak: UNSAID_PEAK,
        };
        self.color.ready(&image_description, description, None);
        Ok(())
    }

    fn get_image_description(
        &mut self,
        this: &WpColorManagerV1,
        _image_description: WpImageDescriptionV1,
        _reference: WpImageDescriptionReferenceV1,
    ) -> wire::Result {
        // From a later version than is offered, and nothing here makes
        // the references it takes.
        let error = wp_color_manager_v1::Error::UnsupportedFeature;
        Err(this.error(error, "there are no references"))
    }

    fn create_windows_bt2100(
        &mut self,
        this: &WpColorManagerV1,
        _image_description: WpImageDescriptionV1,
    ) -> wire::Result {
        // From a later version than is offered, too.
        let error = wp_color_manager_v1::Error::UnsupportedFeature;
        Err(this.error(error, "that description is not offered"))
    }
}

impl wp_color_management_output_v1::Requests for State {
    fn get_image_description(
        &mut self,
        this: &WpColorManagementOutputV1,
        image_description: WpImageDescriptionV1,
    ) -> wire::Result {
        let of = self.color.outputs.iter().find(|(told, _)| told == this);
        let output = of.and_then(|(_, id)| self.output(*id));
        let (sent, id) = output.unwrap_or(self.primary()).color;
        self.color.ready(&image_description, sent, Some(id));
        Ok(())
    }

    fn destroyed(&mut self, this: &WpColorManagementOutputV1) {
        self.color.outputs.retain(|(output, _)| output != this);
    }
}

impl wp_color_management_surface_v1::Requests for State {
    fn set_image_description(
        &mut self,
        this: &WpColorManagementSurfaceV1,
        image_description: WpImageDescriptionV1,
        render_intent: RenderIntent,
    ) -> wire::Result {
        use wp_color_management_surface_v1::Error;
        if render_intent != RenderIntent::Perceptual {
            return Err(this.error(Error::RenderIntent, "that intent is not offered"));
        }
        let Some(description) = self.image(&image_description) else {
            return Err(this.error(Error::ImageDescription, "the description is not ready"));
        };
        let surface = self.color.surfaces.get(this);
        let surface = surface.and_then(|surface| self.surfaces.get_mut(surface));
        let surface = surface.ok_or_else(|| this.error(Error::Inert, "the surface is gone"))?;
        surface.set_color(Some(description));
        Ok(())
    }

    fn unset_image_description(&mut self, this: &WpColorManagementSurfaceV1) -> wire::Result {
        use wp_color_management_surface_v1::Error;
        let surface = self.color.surfaces.get(this);
        let surface = surface.and_then(|surface| self.surfaces.get_mut(surface));
        let surface = surface.ok_or_else(|| this.error(Error::Inert, "the surface is gone"))?;
        surface.set_color(None);
        Ok(())
    }

    fn destroyed(&mut self, this: &WpColorManagementSurfaceV1) {
        let surface = self.color.surfaces.remove(this);
        // Without it the surface says nothing of its colours again.
        if let Some(surface) = surface.and_then(|surface| self.surfaces.get_mut(&surface)) {
            surface.color_surface = None;
            surface.set_color(None);
        }
    }
}

impl wp_color_management_surface_feedback_v1::Requests for State {
    fn get_preferred(
        &mut self,
        this: &WpColorManagementSurfaceFeedbackV1,
        image_description: WpImageDescriptionV1,
    ) -> wire::Result {
        use wp_color_management_surface_feedback_v1::Error;
        let surface = self.color.feedbacks.get(this);
        if !surface.is_some_and(|surface| self.surfaces.contains(surface)) {
            return Err(this.error(Error::Inert, "the surface is gone"));
        }
        // What the output is sent is what is least work to show, and
        // what loses nothing on the way.
        let (sent, id) = self.primary().color;
        self.color.ready(&image_description, sent, Some(id));
        Ok(())
    }

    fn get_preferred_parametric(
        &mut self,
        this: &WpColorManagementSurfaceFeedbackV1,
        image_description: WpImageDescriptionV1,
    ) -> wire::Result {
        // Descriptions here are made of numbers and nothing else.
        self.get_preferred(this, image_description)
    }

    fn destroyed(&mut self, this: &WpColorManagementSurfaceFeedbackV1) {
        self.color.feedbacks.remove(this);
    }
}

impl wp_image_description_creator_icc_v1::Requests for State {
    fn set_icc_file(
        &mut self,
        this: &WpImageDescriptionCreatorIccV1,
        _icc_profile: OwnedFd,
        _offset: u32,
        _length: u32,
    ) -> wire::Result {
        // No such object is ever made.
        let error = wp_image_description_creator_icc_v1::Error::BadFd;
        Err(this.error(error, "ICC profiles are not taken"))
    }
}

impl wp_image_description_creator_params_v1::Requests for State {
    fn create(
        &mut self,
        this: &WpImageDescriptionCreatorParamsV1,
        image_description: WpImageDescriptionV1,
    ) -> wire::Result {
        let params = self.color.creators.remove(this).unwrap_or_default();
        let description = params.description();
        let description = description.map_err(|(error, why)| this.error(error, why))?;
        match description.valid() {
            true => self.color.ready(&image_description, description, None),
            false => {
                let why = "these numbers describe no colours";
                self.color
                    .failed(&image_description, Cause::Unsupported, why);
            }
        }
        Ok(())
    }

    fn set_tf_named(
        &mut self,
        this: &WpImageDescriptionCreatorParamsV1,
        tf: TransferFunction,
    ) -> wire::Result {
        let Some((_, curve, implied)) = CURVES.iter().find(|(name, ..)| *name == tf) else {
            return Err(this.error(ParamsError::InvalidTf, "that curve is not offered"));
        };
        let params = self.params(this);
        if params.curve.is_some() {
            return Err(already_set(this));
        }
        (params.curve, params.implied) = (Some(*curve), Some(*implied));
        Ok(())
    }

    fn set_tf_power(
        &mut self,
        this: &WpImageDescriptionCreatorParamsV1,
        eexp: u32,
    ) -> wire::Result {
        if !(10_000..=100_000).contains(&eexp) {
            return Err(this.error(ParamsError::InvalidTf, "the power is not from 1 to 10"));
        }
        let params = self.params(this);
        if params.curve.is_some() {
            return Err(already_set(this));
        }
        params.curve = Some(Curve::Power(eexp as f32 / 1e4));
        Ok(())
    }

    fn set_primaries_named(
        &mut self,
        this: &WpImageDescriptionCreatorParamsV1,
        primaries: Named,
    ) -> wire::Result {
        let Some((_, known)) = PRIMARIES.iter().find(|(name, _)| *name == primaries) else {
            let error = ParamsError::InvalidPrimariesNamed;
            return Err(this.error(error, "those primaries are not offered"));
        };
        let params = self.params(this);
        if params.primaries.is_some() {
            return Err(already_set(this));
        }
        params.primaries = Some(*known);
        Ok(())
    }

    fn set_primaries(
        &mut self,
        this: &WpImageDescriptionCreatorParamsV1,
        r_x: i32,
        r_y: i32,
        g_x: i32,
        g_y: i32,
        b_x: i32,
        b_y: i32,
        w_x: i32,
        w_y: i32,
    ) -> wire::Result {
        let params = self.params(this);
        if params.primaries.is_some() {
            return Err(already_set(this));
        }
        params.primaries = Some(Primaries {
            red: point(r_x, r_y),
            green: point(g_x, g_y),
            blue: point(b_x, b_y),
            white: point(w_x, w_y),
        });
        Ok(())
    }

    fn set_luminances(
        &mut self,
        this: &WpImageDescriptionCreatorParamsV1,
        min_lum: u32,
        max_lum: u32,
        reference_lum: u32,
    ) -> wire::Result {
        let luminance = Luminance {
            min: min_lum as f32 / 1e4,
            max: max_lum as f32,
            reference: reference_lum as f32,
        };
        if luminance.max <= luminance.min || luminance.reference <= luminance.min {
            let wrong = "the darkest is not below the rest";
            return Err(this.error(ParamsError::InvalidLuminance, wrong));
        }
        let params = self.params(this);
        if params.luminance.is_some() {
            return Err(already_set(this));
        }
        params.luminance = Some(luminance);
        Ok(())
    }

    fn set_mastering_display_primaries(
        &mut self,
        this: &WpImageDescriptionCreatorParamsV1,
        _r_x: i32,
        _r_y: i32,
        _g_x: i32,
        _g_y: i32,
        _b_x: i32,
        _b_y: i32,
        _w_x: i32,
        _w_y: i32,
    ) -> wire::Result {
        // Which colours the screen a picture was made on could show does
        // not change what its numbers mean.
        let params = self.params(this);
        if params.mastering_primaries {
            return Err(already_set(this));
        }
        params.mastering_primaries = true;
        Ok(())
    }

    fn set_mastering_luminance(
        &mut self,
        this: &WpImageDescriptionCreatorParamsV1,
        min_lum: u32,
        max_lum: u32,
    ) -> wire::Result {
        let (darkest, brightest) = (min_lum as f32 / 1e4, max_lum as f32);
        if brightest <= darkest {
            let wrong = "the darkest is not below the brightest";
            return Err(this.error(ParamsError::InvalidLuminance, wrong));
        }
        let params = self.params(this);
        if params.mastering.is_some() {
            return Err(already_set(this));
        }
        params.mastering = Some((darkest, brightest));
        Ok(())
    }

    fn set_max_cll(
        &mut self,
        this: &WpImageDescriptionCreatorParamsV1,
        max_cll: u32,
    ) -> wire::Result {
        let params = self.params(this);
        if params.max_cll.is_some() {
            return Err(already_set(this));
        }
        params.max_cll = Some(max_cll);
        Ok(())
    }

    fn set_max_fall(
        &mut self,
        this: &WpImageDescriptionCreatorParamsV1,
        max_fall: u32,
    ) -> wire::Result {
        let params = self.params(this);
        if params.max_fall.is_some() {
            return Err(already_set(this));
        }
        params.max_fall = Some(max_fall);
        Ok(())
    }

    fn destroyed(&mut self, this: &WpImageDescriptionCreatorParamsV1) {
        self.color.creators.remove(this);
    }
}

impl wp_image_description_v1::Requests for State {
    fn get_information(
        &mut self,
        this: &WpImageDescriptionV1,
        information: WpImageDescriptionInfoV1,
    ) -> wire::Result {
        let image = self.color.images.get(this);
        let Some(description) = image.and_then(|image| image.description) else {
            return Err(this.error(ImageError::NotReady, "the description is not ready"));
        };
        if !image.is_some_and(|image| image.told) {
            let why = "a description the client made is its own to know";
            return Err(this.error(ImageError::NoInformation, why));
        }
        inform(&information, &description);
        Ok(())
    }

    fn destroyed(&mut self, this: &WpImageDescriptionV1) {
        self.color.images.remove(this);
    }
}

impl wp_image_description_reference_v1::Requests for State {}
