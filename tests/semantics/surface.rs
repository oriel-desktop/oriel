//! Surfaces: what a commit makes so, subsurfaces, viewports, and what is
//! heard of a commit having been shown.

use protocols::ext_background_effect_v1::client::{
    Event as EffectEvent, ExtBackgroundEffectManagerV1,
    ext_background_effect_manager_v1 as effect_manager,
};
use protocols::ext_background_effect_v1::ext_background_effect_manager_v1::Capability;
use protocols::ext_background_effect_v1::{
    ext_background_effect_manager_v1, ext_background_effect_surface_v1,
};
use protocols::presentation_time::client::{
    Event as PresentationEvent, WpPresentation, wp_presentation, wp_presentation_feedback,
};
use protocols::single_pixel_buffer_v1::client::WpSinglePixelBufferManagerV1;
use protocols::viewporter::client::WpViewporter;
use protocols::viewporter::{wp_viewport, wp_viewporter};
use protocols::wayland::client::{
    Event as WaylandEvent, WlCompositor, WlOutput, WlSubcompositor, wl_buffer, wl_callback,
};
use protocols::wayland::wl_output::Transform;
use protocols::wayland::wl_shm::Format;
use protocols::wayland::wl_surface;
use wire::Fixed;

use oriel::geometry::{Point, Rect};
use oriel::protocol::compositor::RegionOp;
use oriel::render::Crop;

use crate::harness::*;

#[test]
fn surface_state_changes_only_on_commit() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let surface = compositor.create_surface();
    surface.set_buffer_scale(2);
    surface.set_buffer_transform(Transform::_90);
    session.pump();
    let current = &session.state.surfaces().next().unwrap().current;
    assert_eq!((current.scale, current.transform), (1, Transform::Normal));

    surface.commit();
    session.pump();
    let current = &session.state.surfaces().next().unwrap().current;
    assert_eq!((current.scale, current.transform), (2, Transform::_90));
}

#[test]
fn a_region_is_copied_when_it_is_set() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let surface = compositor.create_surface();
    let region = compositor.create_region();
    region.add(0, 0, 10, 10);
    surface.set_opaque_region(Some(&region));
    region.subtract(0, 0, 5, 5); // after the fact: must not apply
    region.destroy();
    surface.commit();
    session.pump();
    assert_eq!(session.error, None);
    let current = &session.state.surfaces().next().unwrap().current;
    let ops = &current.opaque_region.as_ref().unwrap().ops;
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].0, RegionOp::Add);
    assert!(session.state.regions_are_gone());
}

/// The buffer scale of the surfaces there are, in the order they were
/// made: what is seen of a commit having taken effect.
pub(crate) fn scales(session: &Session) -> Vec<i32> {
    let mut surfaces: Vec<_> = session.state.surfaces().collect();
    surfaces.sort_by_key(|surface| surface.uid);
    let scale = |surface: &&oriel::protocol::compositor::Surface| surface.current.scale;
    surfaces.iter().map(scale).collect()
}

#[test]
fn a_subsurface_changes_with_its_parent_until_it_is_told_not_to_wait() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let subcompositor: WlSubcompositor = session.bind(1);
    let parent = compositor.create_surface();
    let child = compositor.create_surface();
    let sub = subcompositor.get_subsurface(&child, &parent);

    child.set_buffer_scale(2);
    child.commit();
    session.pump();
    assert_eq!(scales(&session), [1, 1], "held back for the parent");
    // What is held back is added to, and not replaced.
    child.set_buffer_transform(Transform::_90);
    child.commit();
    parent.commit();
    session.pump();
    assert_eq!(scales(&session), [1, 2]);
    let transform = |session: &Session| {
        let mut surfaces = session.state.surfaces();
        surfaces
            .find(|surface| surface.uid == 2)
            .unwrap()
            .current
            .transform
    };
    assert_eq!(transform(&session), Transform::_90);

    // Letting go of the parent lets what was held back take effect.
    child.set_buffer_scale(3);
    child.commit();
    session.pump();
    assert_eq!(scales(&session), [1, 2]);
    sub.set_desync();
    session.pump();
    assert_eq!(scales(&session), [1, 3]);
    child.set_buffer_scale(4);
    child.commit();
    session.pump();
    assert_eq!(scales(&session), [1, 4], "and nothing waits from then on");
    assert_eq!(session.error, None);
}

#[test]
fn what_waits_below_a_subsurface_that_waits_takes_effect_with_the_root() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let subcompositor: WlSubcompositor = session.bind(1);
    let root = compositor.create_surface();
    let child = compositor.create_surface();
    let grandchild = compositor.create_surface();
    let _sub = subcompositor.get_subsurface(&child, &root);
    let below = subcompositor.get_subsurface(&grandchild, &child);
    // It waits all the same: the one above it does.
    below.set_desync();

    grandchild.set_buffer_scale(3);
    grandchild.commit();
    session.pump();
    assert_eq!(scales(&session), [1, 1, 1]);
    child.set_buffer_scale(2);
    child.commit();
    session.pump();
    assert_eq!(scales(&session), [1, 1, 1]);
    root.commit();
    session.pump();
    assert_eq!(scales(&session), [1, 2, 3]);
    assert_eq!(session.error, None);
}

#[test]
fn a_subsurface_is_moved_and_restacked_when_its_parent_is_committed() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let subcompositor: WlSubcompositor = session.bind(1);
    let parent = compositor.create_surface();
    let first = compositor.create_surface();
    let second = compositor.create_surface();
    let first_sub = subcompositor.get_subsurface(&first, &parent);
    let second_sub = subcompositor.get_subsurface(&second, &parent);
    session.pump();
    // Which surface of the three is where: 2 and 3 are the subsurfaces.
    let tree = |session: &Session| {
        let uid = |handle| session.state.uid(handle);
        let mut surfaces = session.state.surfaces();
        let parent = surfaces.find(|surface| surface.uid == 1).unwrap();
        let below: Vec<u64> = parent.below.iter().map(uid).collect();
        let above: Vec<u64> = parent.above.iter().map(uid).collect();
        let mut surfaces = session.state.surfaces();
        let first = surfaces.find(|surface| surface.uid == 2).unwrap();
        (below, above, first.sub.as_ref().unwrap().position)
    };
    assert_eq!(tree(&session), (vec![], vec![2, 3], Point::new(0, 0)));

    first_sub.set_position(30, 40);
    first_sub.place_above(&second);
    second_sub.place_below(&parent);
    // Its own commit is not what it waits for.
    first.commit();
    session.pump();
    assert_eq!(tree(&session), (vec![], vec![2, 3], Point::new(0, 0)));
    parent.commit();
    session.pump();
    assert_eq!(tree(&session), (vec![3], vec![2], Point::new(30, 40)));
    assert_eq!(session.error, None);
}

#[test]
fn a_buffer_destroyed_while_its_commit_waits_is_still_shown() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let subcompositor: WlSubcompositor = session.bind(1);
    let parent = compositor.create_surface();
    let child = compositor.create_surface();
    let _sub = subcompositor.get_subsurface(&child, &parent);
    // Attached, committed, and destroyed before the parent is committed.
    session.draw(&child, 16, 8);
    session.pump();
    let shown = |session: &Session| {
        let mut surfaces = session.state.surfaces();
        let child = surfaces.find(|surface| surface.uid == 2).unwrap();
        child
            .current
            .content
            .as_ref()
            .map(|content| content.buffer_size)
    };
    assert_eq!(shown(&session), None);
    parent.commit();
    session.pump();
    assert_eq!(shown(&session).map(|size| (size.w, size.h)), Some((16, 8)));
    assert_eq!(session.error, None);
}

#[test]
fn a_buffer_whose_commit_never_takes_effect_goes_back_to_its_client() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let subcompositor: WlSubcompositor = session.bind(1);
    let parent = compositor.create_surface();
    let child = compositor.create_surface();
    let sub = subcompositor.get_subsurface(&child, &parent);
    let released = |events: Vec<Event>| -> Vec<u32> {
        let released = |event: Event| match event {
            Event::Wayland(WaylandEvent::WlBuffer(buffer, wl_buffer::Event::Release)) => {
                Some(buffer.id())
            }
            _ => None,
        };
        events.into_iter().filter_map(released).collect()
    };

    // Two commits wait for the parent; the later buffer takes the place
    // of the earlier, which is never shown.
    let first = session.buffer(16, 8, Format::Argb8888);
    let second = session.buffer(16, 8, Format::Argb8888);
    child.attach(Some(&first), 0, 0);
    child.commit();
    child.attach(Some(&second), 0, 0);
    child.commit();
    assert_eq!(released(session.pump()), [first.id()]);
    // The same buffer twice is still to be shown.
    child.attach(Some(&second), 0, 0);
    child.commit();
    assert!(released(session.pump()).is_empty());

    // One that waits for a parent the surface leaves is never shown.
    sub.destroy();
    assert_eq!(released(session.pump()), [second.id()]);
    assert_eq!(session.error, None);
}

#[test]
fn a_non_positive_buffer_scale_is_a_protocol_error() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let surface = compositor.create_surface();
    surface.set_buffer_scale(0);
    session.pump();
    let expected = (surface.id(), wl_surface::Error::InvalidScale.raw());
    assert_eq!(session.protocol_error(), Some(expected));
}

#[test]
fn an_attach_offset_is_refused_from_version_5() {
    for (version, refused) in [(4, false), (5, true)] {
        let mut session = Session::new();
        let compositor: WlCompositor = session.bind(version);
        let surface = compositor.create_surface();
        surface.attach(None, 1, 0);
        session.pump();
        let expected = (surface.id(), wl_surface::Error::InvalidOffset.raw());
        assert_eq!(session.protocol_error(), refused.then_some(expected));
    }
}

#[test]
fn frame_callbacks_fire_once_the_surface_was_shown() {
    let mut session = Session::new();
    let window = session.open_window(200, 100);
    let first = window.surface.frame();
    let second = window.surface.frame();
    assert!(session.pump().is_empty(), "nothing before the commit");

    window.surface.commit();
    let events = session.pump();
    let [
        Event::Wayland(WaylandEvent::WlCallback(a, wl_callback::Event::Done { .. })),
        Event::Wayland(WaylandEvent::WlCallback(b, wl_callback::Event::Done { .. })),
    ] = &events[..]
    else {
        panic!("unexpected events {events:?}");
    };
    assert_eq!((a, b), (&first, &second));

    // A surface that is not on screen is not asked to draw.
    let compositor: WlCompositor = session.bind(6);
    let hidden = compositor.create_surface();
    hidden.frame();
    hidden.commit();
    let events = session.pump();
    let is_done = |event: &Event| matches!(event, Event::Wayland(WaylandEvent::WlCallback(..)));
    assert!(!events.iter().any(is_done), "{events:?}");
}

#[test]
fn a_viewport_says_how_large_a_surface_is_and_what_of_its_buffer_shows() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let viewporter: WpViewporter = session.bind(1);
    let viewport = viewporter.get_viewport(&window.surface);
    let shown = |session: &Session| {
        let surface = session.state.surfaces().next().unwrap();
        (surface.size(), surface.crop())
    };
    let size = oriel::geometry::Size::new;
    let whole = Crop::ALL;
    let part = |part| Crop::ALL.part(part);

    // Like everything about a surface, it waits for the commit.
    viewport.set_destination(200, 150);
    session.pump();
    assert_eq!(shown(&session), (size(400, 300), whole));
    window.surface.commit();
    session.pump();
    assert_eq!(shown(&session), (size(200, 150), whole));
    assert_eq!(session.frames()[0].size(), size(200, 150));

    // A part of the buffer, as large as it is and then stretched.
    let fixed = Fixed::from_int;
    viewport.set_source(fixed(100), fixed(75), fixed(200), fixed(150));
    viewport.set_destination(-1, -1);
    window.surface.commit();
    session.pump();
    assert_eq!(
        shown(&session),
        (size(200, 150), part([0.25, 0.25, 0.5, 0.5]))
    );
    viewport.set_destination(800, 600);
    window.surface.commit();
    session.pump();
    assert_eq!(
        shown(&session),
        (size(800, 600), part([0.25, 0.25, 0.5, 0.5]))
    );

    // Without the viewport the buffer shows as it is.
    viewport.destroy();
    window.surface.commit();
    session.pump();
    assert_eq!(shown(&session), (size(400, 300), whole));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_surface_is_as_its_buffer_is_once_that_is_the_way_round_its_client_says() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let shown = |session: &Session| {
        let surface = session.state.surfaces().next().unwrap();
        (surface.size(), surface.serial)
    };
    let size = oriel::geometry::Size::new;
    let (_, drawn) = shown(&session);

    // Like everything about a surface, it waits for the commit; and then
    // the same buffer looks different.
    window.surface.set_buffer_transform(Transform::_90);
    session.pump();
    assert_eq!(shown(&session), (size(400, 300), drawn));
    window.surface.commit();
    session.pump();
    assert_eq!(shown(&session), (size(300, 400), drawn + 1));

    // A viewport is measured on the buffer as it shows: one that fits
    // it on its side reaches beyond it the right way up.
    let viewporter: WpViewporter = session.bind(1);
    let viewport = viewporter.get_viewport(&window.surface);
    viewport.set_source(
        Fixed::from_int(0),
        Fixed::from_int(0),
        Fixed::from_int(300),
        Fixed::from_int(400),
    );
    window.surface.commit();
    session.pump();
    assert_eq!(session.protocol_error(), None);
    window.surface.set_buffer_transform(Transform::Normal);
    window.surface.commit();
    session.pump();
    let expected = (viewport.id(), wp_viewport::Error::OutOfBuffer.raw());
    assert_eq!(session.protocol_error(), Some(expected));
}

#[test]
fn a_buffer_of_one_pixel_fills_what_a_viewport_says() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let manager: WpSinglePixelBufferManagerV1 = session.bind(1);
    let viewporter: WpViewporter = session.bind(1);
    let viewport = viewporter.get_viewport(&window.surface);
    let shown = |session: &Session| {
        let surface = session.state.surfaces().next().unwrap();
        let content = surface.current.content.as_ref().unwrap();
        (surface.size(), content.buffer_size, content.opaque)
    };
    let released = |events: &[Event]| {
        let released = |event: &&Event| {
            matches!(
                event,
                Event::Wayland(WaylandEvent::WlBuffer(_, wl_buffer::Event::Release))
            )
        };
        events.iter().filter(released).count()
    };
    let size = oriel::geometry::Size::new;

    // By itself it is as large as it is: one pixel. Nothing of it is
    // kept, so the client has it back at once.
    let most = u32::MAX;
    let black = manager.create_u32_rgba_buffer(0, 0, 0, most);
    window.surface.attach(Some(&black), 0, 0);
    window.surface.commit();
    assert_eq!(released(&session.pump()), 1);
    assert_eq!(shown(&session), (size(1, 1), size(1, 1), true));

    // Stretched over what the viewport says, and seen through where its
    // colour is not all there.
    let faint = manager.create_u32_rgba_buffer(most / 4, 0, 0, most / 2);
    viewport.set_destination(640, 480);
    window.surface.attach(Some(&faint), 0, 0);
    window.surface.commit();
    assert_eq!(released(&session.pump()), 1);
    assert_eq!(shown(&session), (size(640, 480), size(1, 1), false));
    assert_eq!(session.frames()[0].size(), size(640, 480));

    // It goes like any buffer, and the manager without taking it along.
    manager.destroy();
    faint.destroy();
    window.surface.attach(Some(&black), 0, 0);
    window.surface.commit();
    session.pump();
    assert_eq!(shown(&session), (size(640, 480), size(1, 1), true));
    black.destroy();
    session.pump();
    assert!(session.state.buffers.is_empty());

    // More of it than the one pixel is not there to show.
    let fixed = Fixed::from_int;
    viewport.set_source(fixed(0), fixed(0), fixed(2), fixed(1));
    window.surface.commit();
    session.pump();
    let expected = (viewport.id(), wp_viewport::Error::OutOfBuffer.raw());
    assert_eq!(session.protocol_error(), Some(expected));
}

#[test]
fn a_viewport_that_makes_no_sense_is_a_protocol_error() {
    let fixed = Fixed::from_int;
    let start = || {
        let mut session = Session::new();
        let window = session.open_window(400, 300);
        let viewporter: WpViewporter = session.bind(1);
        let viewport = viewporter.get_viewport(&window.surface);
        (session, window, viewporter, viewport)
    };

    let (mut session, window, viewporter, _viewport) = start();
    viewporter.get_viewport(&window.surface);
    session.pump();
    let expected = (viewporter.id(), wp_viewporter::Error::ViewportExists.raw());
    assert_eq!(session.protocol_error(), Some(expected));

    let (mut session, _window, _, viewport) = start();
    viewport.set_destination(0, 100);
    session.pump();
    let expected = (viewport.id(), wp_viewport::Error::BadValue.raw());
    assert_eq!(session.protocol_error(), Some(expected));

    // More than the buffer has, which shows when it is committed.
    let (mut session, window, _, viewport) = start();
    viewport.set_source(fixed(300), fixed(0), fixed(200), fixed(100));
    session.pump();
    assert!(session.protocol_error().is_none());
    window.surface.commit();
    session.pump();
    let expected = (viewport.id(), wp_viewport::Error::OutOfBuffer.raw());
    assert_eq!(session.protocol_error(), Some(expected));

    // Half a pixel, and nothing that says how large that is to be.
    let (mut session, window, _, viewport) = start();
    viewport.set_source(fixed(0), fixed(0), Fixed::from_f64(100.5), fixed(100));
    window.surface.commit();
    session.pump();
    let expected = (viewport.id(), wp_viewport::Error::BadSize.raw());
    assert_eq!(session.protocol_error(), Some(expected));

    let (mut session, window, _, viewport) = start();
    window.toplevel.destroy();
    window.xdg_surface.destroy();
    window.surface.destroy();
    viewport.set_destination(100, 100);
    session.pump();
    let expected = (viewport.id(), wp_viewport::Error::NoSurface.raw());
    assert_eq!(session.protocol_error(), Some(expected));
}

/// What was said about when commits were shown, in words; each of those
/// who asked goes by its place in `asked`.
fn presentation_events(events: Vec<Event>, asked: &[u32]) -> Vec<String> {
    let name = |event| match event {
        Event::Presentation(PresentationEvent::WpPresentation(
            _,
            wp_presentation::Event::ClockId { clk_id },
        )) => format!("clock {clk_id}"),
        Event::Presentation(PresentationEvent::WpPresentationFeedback(target, event)) => {
            let index = asked.iter().position(|id| *id == target.id()).unwrap();
            match event {
                wp_presentation_feedback::Event::SyncOutput { .. } => format!("{index} output"),
                wp_presentation_feedback::Event::Presented {
                    refresh,
                    seq_hi,
                    seq_lo,
                    flags,
                    ..
                } => format!(
                    "{index} presented, every {refresh} ns, number {}, flags {}",
                    (u64::from(seq_hi) << 32) | u64::from(seq_lo),
                    flags.0
                ),
                wp_presentation_feedback::Event::Discarded => format!("{index} discarded"),
            }
        }
        _ => String::new(),
    };
    let names = events.into_iter().map(name);
    names.filter(|name| !name.is_empty()).collect()
}

#[test]
fn a_client_hears_when_a_commit_was_shown_or_that_it_never_was() {
    let mut session = Session::new();
    let _output: WlOutput = session.bind(4);
    let presentation: WpPresentation = session.bind(2);
    assert_eq!(presentation_events(session.pump(), &[]), ["clock 1"]);
    let window = session.open_window(400, 300);

    // Asked along with a commit, answered when the frame with it is out.
    // Nothing here says when that really was, or which refresh it was.
    let first = presentation.feedback(&window.surface);
    assert!(presentation_events(session.pump(), &[first.id()]).is_empty());
    session.draw(&window.surface, 400, 300);
    let events = presentation_events(session.pump(), &[first.id()]);
    let shown = "presented, every 16666666 ns, number 0, flags 0";
    assert_eq!(events, ["0 output".to_string(), format!("0 {shown}")]);

    // Two commits before a frame: the first of them is never seen.
    let lost = presentation.feedback(&window.surface);
    session.draw(&window.surface, 400, 300);
    let kept = presentation.feedback(&window.surface);
    session.draw(&window.surface, 400, 300);
    let events = presentation_events(session.pump(), &[lost.id(), kept.id()]);
    assert_eq!(
        events,
        [
            "0 discarded".to_string(),
            "1 output".to_string(),
            format!("1 {shown}")
        ]
    );

    // A commit that changes nothing to look at counts as shown as well.
    let same = presentation.feedback(&window.surface);
    window.surface.commit();
    let events = presentation_events(session.pump(), &[same.id()]);
    assert_eq!(events.last(), Some(&format!("0 {shown}")));

    // A window that is not shown has to wait, and hears when it is gone.
    let window_id = session.state.wm.visible().next().unwrap().id;
    session.state.minimize_window(window_id);
    let hidden = presentation.feedback(&window.surface);
    session.draw(&window.surface, 400, 300);
    assert!(presentation_events(session.pump(), &[hidden.id()]).is_empty());
    let never = presentation.feedback(&window.surface);
    window.toplevel.destroy();
    window.xdg_surface.destroy();
    window.surface.destroy();
    let mut events = presentation_events(session.pump(), &[hidden.id(), never.id()]);
    events.sort();
    assert_eq!(events, ["0 discarded", "1 discarded"]);
    assert!(session.protocol_error().is_none());
}

/// Where what is behind a surface is blurred, from the top left corner
/// of the surface: the glass in the scene and what is drawn right over it.
fn blurred(session: &Session) -> Vec<Rect> {
    use oriel::render::{ElementKind, Tint};
    let (elements, _) = session.state.scene();
    let glass = |kind: &ElementKind| {
        matches!(
            kind,
            ElementKind::Backdrop {
                tint: Tint::Clear,
                ..
            }
        )
    };
    let over = elements.iter().rposition(|element| glass(&element.kind));
    let Some(surface) = over.map(|last| elements[last + 1].rect) else {
        return Vec::new();
    };
    let shown = |kind: &ElementKind| match kind {
        ElementKind::Backdrop { parts, .. } => parts.clone(),
        _ => Vec::new(),
    };
    let parts = elements.iter().filter(|element| glass(&element.kind));
    let mut parts: Vec<Rect> = parts
        .flat_map(|part| shown(&part.kind))
        .map(|part| part.translate(-surface.x, -surface.y))
        .collect();
    parts.sort_by_key(|part| (part.y, part.x));
    parts
}

#[test]
fn a_client_is_told_whether_what_is_behind_a_surface_can_be_blurred() {
    let mut session = Session::new();
    let _manager: ExtBackgroundEffectManagerV1 = session.bind(1);
    let events = session.pump();
    let said: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Effect(EffectEvent::ExtBackgroundEffectManagerV1(_, said)) => Some(said),
            _ => None,
        })
        .collect();
    // There is no renderer here, and so nothing that could blur.
    let [effect_manager::Event::Capabilities { flags }] = said[..] else {
        panic!("{said:?}");
    };
    assert_eq!(*flags, Capability::default());
}

#[test]
fn what_is_behind_a_surface_is_blurred_where_its_client_says_from_the_next_commit() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let compositor: WlCompositor = session.bind(6);
    let manager: ExtBackgroundEffectManagerV1 = session.bind(1);
    let effect = manager.get_background_effect(&window.surface);
    assert!(blurred(&session).is_empty());

    // More than the surface, with a hole in it: what is on the surface
    // is blurred, in parts that do not overlap.
    let region = compositor.create_region();
    region.add(-50, 0, 500, 100);
    region.subtract(100, 0, 200, 100);
    effect.set_blur_region(Some(&region));
    region.destroy();
    session.pump();
    assert!(blurred(&session).is_empty());
    window.surface.commit();
    session.pump();
    let sides = [Rect::new(0, 0, 100, 100), Rect::new(300, 0, 100, 100)];
    assert_eq!(blurred(&session), sides);

    // The glass is drawn again with whatever changes on it or near it.
    let (elements, _) = session.state.scene();
    let zones = elements
        .iter()
        .filter_map(|element| element.backdrop_zone());
    assert_eq!(zones.count(), 2);

    // No region is nothing blurred, and so is no object to say it with.
    effect.set_blur_region(None);
    window.surface.commit();
    session.pump();
    assert!(blurred(&session).is_empty());
    let region = compositor.create_region();
    region.add(0, 0, 400, 300);
    effect.set_blur_region(Some(&region));
    window.surface.commit();
    session.pump();
    assert_eq!(blurred(&session), [Rect::new(0, 0, 400, 300)]);
    effect.destroy();
    session.pump();
    assert_eq!(blurred(&session), [Rect::new(0, 0, 400, 300)]);
    window.surface.commit();
    session.pump();
    assert!(blurred(&session).is_empty());

    // Then there can be another.
    manager.get_background_effect(&window.surface);
    session.pump();
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_place_to_blur_in_parts_near_each_other_is_blurred_at_once() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let compositor: WlCompositor = session.bind(6);
    let manager: ExtBackgroundEffectManagerV1 = session.bind(1);
    let effect = manager.get_background_effect(&window.surface);
    let region = compositor.create_region();
    for stripe in 0..40 {
        region.add(10, stripe * 4, 100, 2);
    }
    effect.set_blur_region(Some(&region));
    window.surface.commit();
    session.pump();
    // One pane of glass, as large as all of them, that shows in each.
    let stripes: Vec<Rect> = (0..40)
        .map(|stripe| Rect::new(10, stripe * 4, 100, 2))
        .collect();
    assert_eq!(blurred(&session), stripes);
    let (elements, _) = session.state.scene();
    let zones: Vec<Rect> = elements
        .iter()
        .filter_map(|element| element.backdrop_zone())
        .collect();
    let [zone] = zones[..] else {
        panic!("{zones:?}");
    };
    assert_eq!((zone.w - 100, zone.h - 158), (72, 72));

    // In too many parts, it is the one rectangle they all fit in.
    let region = compositor.create_region();
    for part in 0..300 {
        region.add(10 + part % 2 * 200, part / 2 * 2, 100, 1);
    }
    effect.set_blur_region(Some(&region));
    window.surface.commit();
    session.pump();
    assert_eq!(blurred(&session), [Rect::new(10, 0, 300, 299)]);
}

#[test]
fn what_cannot_be_done_with_a_background_effect_is_a_protocol_error() {
    let start = || {
        let mut session = Session::new();
        let window = session.open_window(400, 300);
        let manager: ExtBackgroundEffectManagerV1 = session.bind(1);
        let effect = manager.get_background_effect(&window.surface);
        (session, window, manager, effect)
    };

    let (mut session, window, manager, _effect) = start();
    manager.get_background_effect(&window.surface);
    session.pump();
    let error = ext_background_effect_manager_v1::Error::BackgroundEffectExists;
    assert_eq!(session.protocol_error(), Some((manager.id(), error.raw())));

    let (mut session, window, _, effect) = start();
    window.toplevel.destroy();
    window.xdg_surface.destroy();
    window.surface.destroy();
    effect.set_blur_region(None);
    session.pump();
    let error = ext_background_effect_surface_v1::Error::SurfaceDestroyed;
    assert_eq!(session.protocol_error(), Some((effect.id(), error.raw())));

    // Only to let go of it is still fine then.
    let (mut session, window, _, effect) = start();
    window.toplevel.destroy();
    window.xdg_surface.destroy();
    window.surface.destroy();
    effect.destroy();
    session.pump();
    assert!(session.protocol_error().is_none());
    assert!(session.state.background_effects.is_empty());
}
