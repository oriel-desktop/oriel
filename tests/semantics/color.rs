//! Colour: what clients say their surfaces mean and how their buffers are
//! read, and what they are told of the output.

use color::{Curve, Description, PQ_PEAK, Primaries};
use protocols::color_management_v1::client::{
    Event as ColorEvent, WpColorManagerV1, WpImageDescriptionCreatorParamsV1, WpImageDescriptionV1,
    wp_color_management_surface_feedback_v1 as color_feedback,
    wp_color_manager_v1 as color_manager, wp_image_description_info_v1 as color_info,
    wp_image_description_v1 as image_description,
};
use protocols::color_management_v1::wp_color_manager_v1::{
    Feature, Primaries as NamedPrimaries, RenderIntent, TransferFunction,
};
use protocols::color_management_v1::{
    wp_color_management_surface_v1, wp_image_description_creator_params_v1 as color_params,
};
use protocols::color_representation_v1::client::{
    Event as RepresentationEvent, WpColorRepresentationManagerV1,
    wp_color_representation_manager_v1 as representation_manager,
};
use protocols::color_representation_v1::wp_color_representation_surface_v1::{
    self as representation, AlphaMode, ChromaLocation, Coefficients, Range,
};
use protocols::wayland::client::{Event as WaylandEvent, WlCompositor, WlOutput, wl_output};

use oriel::backend::{Backend, Headless};
use oriel::geometry::Scale;
use oriel::protocol::compositor::{Matrix, Representation};
use oriel::render::YuvMatrix;
use oriel::settings::Hdr;
use oriel::state::DEFAULT_SIZE;

use crate::harness::*;

/// What the colours of the first surface there is mean, as far as its
/// client said.
fn meant(session: &Session) -> Option<Description> {
    session
        .state
        .surfaces
        .values()
        .next()
        .unwrap()
        .current
        .color
}

/// Whether an image description was made, among some events: its
/// number if it was.
pub(crate) fn made(events: &[Event], image: &WpImageDescriptionV1) -> Option<u32> {
    events.iter().find_map(|event| match event {
        Event::Color(ColorEvent::WpImageDescriptionV1(
            which,
            image_description::Event::Ready { identity },
        )) if which == image => Some(*identity),
        _ => None,
    })
}

#[test]
fn the_colour_manager_says_what_it_can_do_when_bound() {
    let mut session = Session::new();
    let _manager: WpColorManagerV1 = session.bind(1);
    let events = session.pump();
    let said = |wanted: fn(&color_manager::Event) -> bool| {
        let manager = events.iter().filter_map(|event| match event {
            Event::Color(ColorEvent::WpColorManagerV1(_, event)) => Some(event),
            _ => None,
        });
        manager.filter(|event| wanted(event)).count()
    };
    use color_manager::Event as Said;
    // The one intent everyone has, numbers but no profiles, the curve
    // and the primaries of HDR10, and an end to the list.
    assert_eq!(
        said(|event| matches!(event, Said::SupportedIntent { .. })),
        1
    );
    assert_eq!(
        said(|event| matches!(
            event,
            Said::SupportedFeature {
                feature: Feature::Parametric
            }
        )),
        1
    );
    assert_eq!(
        said(|event| matches!(
            event,
            Said::SupportedFeature {
                feature: Feature::IccV2V4
            }
        )),
        0
    );
    assert_eq!(
        said(|event| matches!(
            event,
            Said::SupportedTfNamed {
                tf: TransferFunction::St2084Pq
            }
        )),
        1
    );
    assert_eq!(
        said(|event| matches!(
            event,
            Said::SupportedPrimariesNamed {
                primaries: NamedPrimaries::Bt2020
            }
        )),
        1
    );
    assert_eq!(said(|event| matches!(event, Said::Done)), 1);
}

#[test]
fn a_surface_means_what_its_client_says_from_the_next_commit() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let manager: WpColorManagerV1 = session.bind(1);
    let creator = manager.create_parametric_creator();
    creator.set_tf_named(TransferFunction::St2084Pq);
    creator.set_primaries_named(NamedPrimaries::Bt2020);
    creator.set_mastering_luminance(50, 800);
    let image = creator.create();
    let events = session.pump();
    assert!(made(&events, &image).is_some());

    // Like everything about a surface, it waits for the commit.
    let colors = manager.get_surface(&window.surface);
    colors.set_image_description(&image, RenderIntent::Perceptual);
    // The description was copied: it may go at once.
    image.destroy();
    session.pump();
    assert_eq!(meant(&session), None);
    let before = session.state.surfaces().next().unwrap().serial;
    window.surface.commit();
    session.pump();
    // HDR10 as the standards have it, as bright as the client said.
    let hdr = meant(&session).expect("the surface says what it means");
    assert_eq!((hdr.primaries, hdr.curve), (Primaries::BT2020, Curve::Pq));
    assert_eq!(
        (hdr.luminance.max, hdr.luminance.reference),
        (PQ_PEAK, 203.0)
    );
    assert_eq!((hdr.peak, hdr.luminance.min), (800.0, 0.005));
    // The same buffer looks different now.
    assert!(session.state.surfaces().next().unwrap().serial > before);

    colors.unset_image_description();
    session.pump();
    assert!(meant(&session).is_some());
    window.surface.commit();
    session.pump();
    assert_eq!(meant(&session), None);

    // Without the object the surface says nothing again.
    let image = manager.create_windows_scrgb();
    colors.set_image_description(&image, RenderIntent::Perceptual);
    window.surface.commit();
    session.pump();
    let scrgb = meant(&session).expect("the surface says what it means");
    assert_eq!(
        (scrgb.primaries, scrgb.curve),
        (Primaries::SRGB, Curve::Linear)
    );
    assert_eq!(
        (scrgb.luminance.max, scrgb.luminance.reference),
        (80.0, 203.0)
    );
    colors.destroy();
    window.surface.commit();
    session.pump();
    assert_eq!(meant(&session), None);
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_description_is_made_of_what_was_said_and_of_what_goes_without_saying() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let manager: WpColorManagerV1 = session.bind(1);
    let colors = manager.get_surface(&window.surface);
    let mut shown = |build: &dyn Fn(&WpImageDescriptionCreatorParamsV1)| {
        let creator = manager.create_parametric_creator();
        build(&creator);
        let image = creator.create();
        colors.set_image_description(&image, RenderIntent::Perceptual);
        window.surface.commit();
        session.pump();
        assert!(session.protocol_error().is_none());
        meant(&session).unwrap()
    };

    // A power and primaries by their numbers: as bright as sRGB.
    let custom = shown(&|creator| {
        creator.set_tf_power(26_000);
        creator.set_primaries(
            680_000, 320_000, 265_000, 690_000, 150_000, 60_000, 312_700, 329_000,
        );
    });
    assert_eq!(custom.curve, Curve::Power(2.6));
    assert_eq!(custom.primaries, Primaries::DISPLAY_P3);
    assert_eq!(custom.luminance, Description::SRGB.luminance);
    assert_eq!(custom.peak, 80.0);

    // What is called sRGB is what screens make of it.
    let srgb = shown(&|creator| {
        creator.set_tf_named(TransferFunction::Srgb);
        creator.set_primaries_named(NamedPrimaries::Srgb);
    });
    assert_eq!(srgb, Description::SRGB);

    // Television is brighter and darker than that on its own.
    let video = shown(&|creator| {
        creator.set_tf_named(TransferFunction::Bt1886);
        creator.set_primaries_named(NamedPrimaries::Bt2020);
    });
    assert_eq!(video.curve, Curve::Power(2.4));
    assert_eq!((video.luminance.min, video.luminance.max), (0.01, 100.0));

    // HDR10 that says nothing of how bright it gets is not taken to use
    // all the curve has; one that says how bright its brightest pixel is,
    // is taken at its word, whatever the screen it was made on.
    let unsaid = shown(&|creator| {
        creator.set_tf_named(TransferFunction::St2084Pq);
        creator.set_primaries_named(NamedPrimaries::Bt2020);
    });
    assert_eq!(unsaid.peak, 1000.0);
    let said = shown(&|creator| {
        creator.set_tf_named(TransferFunction::St2084Pq);
        creator.set_primaries_named(NamedPrimaries::Bt2020);
        creator.set_luminances(100, 400, 250);
        creator.set_mastering_luminance(10, 4000);
        creator.set_mastering_display_primaries(
            680_000, 320_000, 265_000, 690_000, 150_000, 60_000, 312_700, 329_000,
        );
        creator.set_max_cll(1200);
        creator.set_max_fall(300);
    });
    // The curve's 1 is what it is, whatever was said of it.
    assert_eq!(
        (said.luminance.max, said.luminance.reference),
        (PQ_PEAK, 250.0)
    );
    assert_eq!((said.peak, said.luminance.min), (1200.0, 0.001));

    // Players that do not know how bright a picture gets say zero: that
    // is nothing said, and how bright the screen it was made on got is
    // what counts.
    let unknown = shown(&|creator| {
        creator.set_tf_named(TransferFunction::St2084Pq);
        creator.set_primaries_named(NamedPrimaries::Bt2020);
        creator.set_mastering_luminance(50, 1000);
        creator.set_max_cll(0);
        creator.set_max_fall(0);
    });
    assert_eq!(unknown.peak, 1000.0);
}

#[test]
fn a_description_that_makes_no_sense_is_a_protocol_error_or_is_never_ready() {
    let start = || {
        let mut session = Session::new();
        let window = session.open_window(400, 300);
        let manager: WpColorManagerV1 = session.bind(1);
        let creator = manager.create_parametric_creator();
        session.pump();
        (session, window, manager, creator)
    };
    let error = |session: &mut Session, id: u32, error: color_params::Error| {
        session.pump();
        assert_eq!(session.protocol_error(), Some((id, error.raw())));
    };

    // Neither a curve nor primaries.
    let (mut session, _window, _, creator) = start();
    creator.create();
    error(
        &mut session,
        creator.id(),
        color_params::Error::IncompleteSet,
    );

    // Twice.
    let (mut session, _window, _, creator) = start();
    creator.set_tf_named(TransferFunction::Gamma22);
    creator.set_tf_power(22_000);
    error(&mut session, creator.id(), color_params::Error::AlreadySet);
    let (mut session, _window, _, creator) = start();
    creator.set_primaries_named(NamedPrimaries::Srgb);
    creator.set_primaries_named(NamedPrimaries::Srgb);
    error(&mut session, creator.id(), color_params::Error::AlreadySet);

    // A curve that is known and not offered, and a power that is none.
    let (mut session, _window, _, creator) = start();
    creator.set_tf_named(TransferFunction::Hlg);
    error(&mut session, creator.id(), color_params::Error::InvalidTf);
    let (mut session, _window, _, creator) = start();
    creator.set_tf_power(9_999);
    error(&mut session, creator.id(), color_params::Error::InvalidTf);
    let (mut session, _window, _, creator) = start();
    creator.set_primaries_named(NamedPrimaries::Cie1931Xyz);
    let wrong = color_params::Error::InvalidPrimariesNamed;
    error(&mut session, creator.id(), wrong);

    // Black that is no darker than white.
    let (mut session, _window, _, creator) = start();
    creator.set_luminances(800_000, 80, 80);
    error(
        &mut session,
        creator.id(),
        color_params::Error::InvalidLuminance,
    );
    let (mut session, _window, _, creator) = start();
    creator.set_mastering_luminance(10_000, 1);
    error(
        &mut session,
        creator.id(),
        color_params::Error::InvalidLuminance,
    );
    // A frame that is on average brighter than its brightest pixel.
    let (mut session, _window, _, creator) = start();
    creator.set_tf_named(TransferFunction::St2084Pq);
    creator.set_primaries_named(NamedPrimaries::Bt2020);
    creator.set_max_cll(500);
    creator.set_max_fall(600);
    creator.create();
    error(
        &mut session,
        creator.id(),
        color_params::Error::InvalidLuminance,
    );

    // Primaries that lie in one line are not a protocol error: the
    // description just never comes to be, and cannot be used.
    let (mut session, window, manager, creator) = start();
    creator.set_tf_named(TransferFunction::Gamma22);
    creator.set_primaries(
        640_000, 330_000, 395_000, 195_000, 150_000, 60_000, 312_700, 329_000,
    );
    let image = creator.create();
    let events = session.pump();
    assert!(made(&events, &image).is_none());
    let failed = events.iter().any(|event| {
        matches!(
            event,
            Event::Color(ColorEvent::WpImageDescriptionV1(
                which,
                image_description::Event::Failed { .. }
            )) if *which == image
        )
    });
    assert!(failed && session.protocol_error().is_none());
    let colors = manager.get_surface(&window.surface);
    colors.set_image_description(&image, RenderIntent::Perceptual);
    session.pump();
    let wrong = wp_color_management_surface_v1::Error::ImageDescription.raw();
    assert_eq!(session.protocol_error(), Some((colors.id(), wrong)));
}

#[test]
fn what_cannot_be_done_with_colours_is_a_protocol_error() {
    let start = || {
        let mut session = Session::new();
        let window = session.open_window(400, 300);
        let manager: WpColorManagerV1 = session.bind(1);
        let image = manager.create_windows_scrgb();
        session.pump();
        (session, window, manager, image)
    };

    // A second object for the same surface.
    let (mut session, window, manager, _) = start();
    manager.get_surface(&window.surface);
    manager.get_surface(&window.surface);
    session.pump();
    let wrong = color_manager::Error::SurfaceExists.raw();
    assert_eq!(session.protocol_error(), Some((manager.id(), wrong)));

    // A profile, which is not taken.
    let (mut session, _window, manager, _) = start();
    manager.create_icc_creator();
    session.pump();
    let wrong = color_manager::Error::UnsupportedFeature.raw();
    assert_eq!(session.protocol_error(), Some((manager.id(), wrong)));

    // An intent that was not offered.
    let (mut session, window, manager, image) = start();
    let colors = manager.get_surface(&window.surface);
    colors.set_image_description(&image, RenderIntent::Saturation);
    session.pump();
    let wrong = wp_color_management_surface_v1::Error::RenderIntent.raw();
    assert_eq!(session.protocol_error(), Some((colors.id(), wrong)));

    // A surface that is gone.
    let (mut session, window, manager, image) = start();
    let colors = manager.get_surface(&window.surface);
    window.toplevel.destroy();
    window.xdg_surface.destroy();
    window.surface.destroy();
    colors.set_image_description(&image, RenderIntent::Perceptual);
    session.pump();
    let wrong = wp_color_management_surface_v1::Error::Inert.raw();
    assert_eq!(session.protocol_error(), Some((colors.id(), wrong)));

    // Asking what is in a description of one's own making.
    let (mut session, _window, _, image) = start();
    image.get_information();
    session.pump();
    let wrong = image_description::Error::NoInformation.raw();
    assert_eq!(session.protocol_error(), Some((image.id(), wrong)));
}

#[test]
fn a_client_is_told_what_the_output_is_sent() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let manager: WpColorManagerV1 = session.bind(1);
    let output: WlOutput = session.bind(4);
    let colors = manager.get_output(&output);
    let feedback = manager.get_surface_feedback(&window.surface);
    let of_output = colors.get_image_description();
    let preferred = feedback.get_preferred_parametric();
    let events = session.pump();
    // One and the same description, by its number.
    let number = made(&events, &of_output).expect("the output's is ready at once");
    assert_eq!(made(&events, &preferred), Some(number));

    let info = preferred.get_information();
    let events = session.pump();
    let told: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Color(ColorEvent::WpImageDescriptionInfoV1(which, event)) if *which == info => {
                Some(event)
            }
            _ => None,
        })
        .collect();
    // A screen that knows nothing of HDR: sRGB, as bright as it says.
    use color_info::Event as Told;
    assert!(told.iter().any(|event| matches!(
        event,
        Told::PrimariesNamed {
            primaries: NamedPrimaries::Srgb
        }
    )));
    assert!(told.iter().any(|event| matches!(
        event,
        Told::TfNamed {
            tf: TransferFunction::Gamma22
        }
    )));
    assert!(told.iter().any(|event| matches!(
        event,
        Told::Luminances {
            min_lum: 2000,
            max_lum: 80,
            reference_lum: 80
        }
    )));
    assert!(told.iter().any(|event| matches!(
        event,
        Told::TargetLuminance {
            min_lum: 2000,
            max_lum: 80
        }
    )));
    assert!(matches!(told.last(), Some(Told::Done)));
    // Nothing changed, so nothing is said to have.
    let changed = events.iter().any(|event| {
        matches!(
            event,
            Event::Color(ColorEvent::WpColorManagementSurfaceFeedbackV1(
                _,
                color_feedback::Event::PreferredChanged { .. }
            ))
        )
    });
    assert!(!changed && session.protocol_error().is_none());
}

#[test]
fn a_client_is_told_how_buffers_can_be_read() {
    let mut session = Session::new();
    let _manager: WpColorRepresentationManagerV1 = session.bind(1);
    let events = session.pump();
    let said: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Representation(RepresentationEvent::WpColorRepresentationManagerV1(_, said)) => {
                Some(said)
            }
            _ => None,
        })
        .collect();
    use representation_manager::Event as Said;
    let offered = |coefficients: Coefficients, range: Range| {
        said.iter().any(|said| {
            matches!(said, Said::SupportedCoefficientsAndRanges { coefficients: c, range: r }
                if (*c, *r) == (coefficients, range))
        })
    };
    // Red, green and blue as they are, and the three matrices of video
    // that are in use, each over all of the range and over part of it.
    assert!(offered(Coefficients::Identity, Range::Full));
    for matrix in [
        Coefficients::Bt601,
        Coefficients::Bt709,
        Coefficients::Bt2020,
    ] {
        assert!(offered(matrix, Range::Full) && offered(matrix, Range::Limited));
    }
    assert!(!offered(Coefficients::Identity, Range::Limited));
    assert!(!offered(Coefficients::Ictcp, Range::Full));
    let modes = said
        .iter()
        .filter(|said| matches!(said, Said::SupportedAlphaMode { .. }));
    assert_eq!(modes.count(), 1);
    assert!(matches!(said.last(), Some(Said::Done)));
}

#[test]
fn how_a_surface_has_its_buffers_read_waits_for_the_commit() {
    let mut session = Session::new();
    // No buffer yet: anything can be said of one that is not there.
    let compositor: WlCompositor = session.bind(6);
    let surface = compositor.create_surface();
    let manager: WpColorRepresentationManagerV1 = session.bind(1);
    let reading = manager.get_surface(&surface);
    let read = |session: &Session| {
        let surface = session.state.surfaces().next().unwrap();
        surface.current.representation
    };
    reading.set_coefficients_and_range(Coefficients::Bt2020, Range::Limited);
    reading.set_chroma_location(ChromaLocation::Type2);
    reading.set_alpha_mode(AlphaMode::PremultipliedElectrical);
    session.pump();
    assert!(read(&session) == Representation::default());
    surface.commit();
    session.pump();
    let said = read(&session);
    assert_eq!(said.matrix, Some(Matrix::Yuv(YuvMatrix::Bt2020, false)));
    assert_eq!(said.between, Some((false, false)));
    // What was not said is as most video has it.
    let unsaid = Representation::default().yuv();
    assert_eq!(
        (unsaid.matrix, unsaid.full, unsaid.between),
        (YuvMatrix::Bt709, false, (false, true))
    );
    assert_eq!(said.yuv().matrix, YuvMatrix::Bt2020);

    // One thing said anew leaves the other as it was.
    reading.set_coefficients_and_range(Coefficients::Bt601, Range::Full);
    surface.commit();
    session.pump();
    let said = read(&session);
    assert_eq!(said.matrix, Some(Matrix::Yuv(YuvMatrix::Bt601, true)));
    assert_eq!(said.between, Some((false, false)));

    // Without the object nothing is said again.
    reading.destroy();
    surface.commit();
    session.pump();
    assert!(read(&session) == Representation::default());
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_buffer_that_cannot_be_read_as_was_said_is_a_protocol_error() {
    let start = || {
        let mut session = Session::new();
        let window = session.open_window(400, 300);
        let manager: WpColorRepresentationManagerV1 = session.bind(1);
        let reading = manager.get_surface(&window.surface);
        session.pump();
        (session, window, manager, reading)
    };
    let error = |session: &mut Session, id: u32, error: representation::Error| {
        session.pump();
        assert_eq!(session.protocol_error(), Some((id, error.raw())));
    };

    // Red, green and blue as they are: that is what the window holds.
    let (mut session, window, _, reading) = start();
    reading.set_coefficients_and_range(Coefficients::Identity, Range::Full);
    window.surface.commit();
    session.pump();
    assert!(session.protocol_error().is_none());

    // The same by a matrix of video, which shows at the commit.
    let (mut session, window, _, reading) = start();
    reading.set_coefficients_and_range(Coefficients::Bt709, Range::Limited);
    session.pump();
    assert!(session.protocol_error().is_none());
    window.surface.commit();
    error(
        &mut session,
        reading.id(),
        representation::Error::PixelFormat,
    );

    // Where colour was measured, in a buffer that has it for every pixel.
    let (mut session, window, _, reading) = start();
    reading.set_chroma_location(ChromaLocation::Type0);
    window.surface.commit();
    error(
        &mut session,
        reading.id(),
        representation::Error::PixelFormat,
    );

    // What is not offered.
    let (mut session, _window, _, reading) = start();
    reading.set_coefficients_and_range(Coefficients::Ictcp, Range::Full);
    error(
        &mut session,
        reading.id(),
        representation::Error::Coefficients,
    );
    let (mut session, _window, _, reading) = start();
    reading.set_coefficients_and_range(Coefficients::Identity, Range::Limited);
    error(
        &mut session,
        reading.id(),
        representation::Error::Coefficients,
    );
    let (mut session, _window, _, reading) = start();
    reading.set_alpha_mode(AlphaMode::Straight);
    error(&mut session, reading.id(), representation::Error::AlphaMode);

    // A second object for the same surface, and a surface that is gone.
    let (mut session, window, manager, _) = start();
    manager.get_surface(&window.surface);
    session.pump();
    let wrong = representation_manager::Error::SurfaceExists.raw();
    assert_eq!(session.protocol_error(), Some((manager.id(), wrong)));
    let (mut session, window, _, reading) = start();
    window.toplevel.destroy();
    window.xdg_surface.destroy();
    window.surface.destroy();
    reading.set_chroma_location(ChromaLocation::Type0);
    error(&mut session, reading.id(), representation::Error::Inert);
}

#[test]
fn clients_hear_when_the_output_is_sent_hdr_and_when_white_gets_brighter() {
    let mut session = Session::new();
    // An output that takes HDR when it is asked to, and is not yet.
    let mut headless = Headless::default();
    assert_eq!(headless.add(DEFAULT_SIZE, Scale::ONE).id, ONLY);
    session.state.backend = Backend::Headless(headless);
    let window = session.open_window(400, 300);
    let manager: WpColorManagerV1 = session.bind(1);
    let output: WlOutput = session.bind(4);
    let colors = manager.get_output(&output);
    let _feedback = manager.get_surface_feedback(&window.surface);
    session.pump();

    // What the client is told the output is sent now: the curve, and
    // how bright plain white and the brightest are.
    let sent = |session: &mut Session| {
        let image = colors.get_image_description();
        session.pump();
        let info = image.get_information();
        let events = session.pump();
        let mut told = (None, 0, 0);
        for event in &events {
            let Event::Color(ColorEvent::WpImageDescriptionInfoV1(which, event)) = event else {
                continue;
            };
            assert!(*which == info);
            match event {
                color_info::Event::TfNamed { tf } => told.0 = Some(*tf),
                color_info::Event::Luminances { reference_lum, .. } => told.1 = *reference_lum,
                color_info::Event::TargetLuminance { max_lum, .. } => told.2 = *max_lum,
                _ => {}
            }
        }
        told
    };
    // Whether a change was told, to those who asked about the output and
    // to those who asked what a surface would best be given.
    let changed = |events: &[Event]| {
        let of_output = events.iter().any(|event| {
            matches!(
                event,
                Event::Color(ColorEvent::WpColorManagementOutputV1(_, _))
            )
        });
        let preferred = events.iter().any(|event| {
            matches!(
                event,
                Event::Color(ColorEvent::WpColorManagementSurfaceFeedbackV1(
                    _,
                    color_feedback::Event::PreferredChanged { .. }
                ))
            )
        });
        let done = events.iter().any(|event| {
            matches!(
                event,
                Event::Wayland(WaylandEvent::WlOutput(_, wl_output::Event::Done))
            )
        });
        (of_output, preferred, done)
    };
    assert_eq!(
        sent(&mut session),
        (Some(TransferFunction::Gamma22), 80, 80)
    );

    let on = Hdr {
        enabled: true,
        white: 203,
    };
    session.state.set_hdr(ONLY, on);
    assert_eq!(changed(&session.pump()), (true, true, true));
    assert_eq!(
        sent(&mut session),
        (Some(TransferFunction::St2084Pq), 203, 1000)
    );

    // Plain white made brighter is another description again.
    session.state.set_hdr(ONLY, Hdr { white: 300, ..on });
    assert_eq!(changed(&session.pump()), (true, true, true));
    assert_eq!(
        sent(&mut session),
        (Some(TransferFunction::St2084Pq), 300, 1000)
    );

    // The same asked for again is nothing new.
    session.state.set_hdr(ONLY, Hdr { white: 300, ..on });
    assert_eq!(changed(&session.pump()), (false, false, false));

    session.state.set_hdr(ONLY, Hdr::default());
    assert_eq!(changed(&session.pump()), (true, true, true));
    assert_eq!(
        sent(&mut session),
        (Some(TransferFunction::Gamma22), 80, 80)
    );
    assert!(session.protocol_error().is_none());
}
