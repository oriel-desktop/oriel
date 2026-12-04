//! Windows that go along with a drag.

use protocols::wayland::client::{
    Event as WaylandEvent, WlCompositor, WlDataDevice, WlDataDeviceManager, WlDataSource, WlSeat,
    wl_data_device, wl_data_source,
};
use protocols::xdg_shell::client::XdgWmBase;
use protocols::xdg_toplevel_drag_v1::client::{XdgToplevelDragManagerV1, XdgToplevelDragV1};
use protocols::xdg_toplevel_drag_v1::{xdg_toplevel_drag_manager_v1, xdg_toplevel_drag_v1};

use oriel::input::{BUTTON_LEFT, Grab};

use crate::harness::*;

/// A window to start the drag from, the pointer pressed on it, and all
/// it takes to start one.
struct Dragging {
    session: Session,
    device: WlDataDevice,
    source: WlDataSource,
    manager: XdgToplevelDragManagerV1,
    drag: XdgToplevelDragV1,
    from: Window,
}

fn dragging() -> Dragging {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let data: WlDataDeviceManager = session.bind(3);
    let manager: XdgToplevelDragManagerV1 = session.bind(1);
    let device = data.get_data_device(&seat);
    let _pointer = seat.get_pointer();
    let source = data.create_data_source();
    source.offer("text/plain");
    source.set_actions(protocols::wayland::wl_data_device_manager::DndAction::COPY);
    let drag = manager.get_xdg_toplevel_drag(&source);
    let from = session.open_window(400, 300);
    let frame = session.frames()[0];
    session
        .state
        .pointer_motion(0, f64::from(frame.x) + 10.0, f64::from(frame.y) + 10.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.pump();
    Dragging {
        session,
        device,
        source,
        manager,
        drag,
        from,
    }
}

impl Dragging {
    fn start(&mut self) -> Vec<Event> {
        self.device
            .start_drag(Some(&self.source), &self.from.surface, None, 0);
        self.session.pump()
    }
}

#[test]
fn a_window_attached_goes_along_and_is_not_what_it_is_dragged_over() {
    let mut test = dragging();
    let carried = test.session.open_window(200, 100);
    test.session.state.pointer_motion(0, 40.0, 40.0);
    test.session.state.pointer_button(0, BUTTON_LEFT, false);
    test.session.state.pointer_button(0, BUTTON_LEFT, true);
    test.session.pump();
    test.drag.attach(&carried.toplevel, 5, 6);
    let events = test.start();
    assert_eq!(test.session.state.grab(), Grab::Drag);

    // The window it came from, with the other one right on top.
    let entered = events.iter().find_map(|event| match event {
        Event::Wayland(WaylandEvent::WlDataDevice(
            _,
            wl_data_device::Event::Enter { surface, .. },
        )) => Some(surface.clone()),
        _ => None,
    });
    assert_eq!(entered.expect("a drag over something"), test.from.surface);

    test.session.state.pointer_motion(0, 200.0, 200.0);
    test.session.pump();
    let frame = test.session.frames()[0];
    assert_eq!(
        (frame.x, frame.y),
        (195, 194),
        "as far from the pointer as it says"
    );

    test.session.state.pointer_motion(0, 300.0, 250.0);
    test.session.state.pointer_button(0, BUTTON_LEFT, false);
    test.session.pump();
    assert_eq!(test.session.state.grab(), Grab::None);
    let frame = test.session.frames()[0];
    assert_eq!(
        (frame.x, frame.y),
        (295, 244),
        "and stays where it was let go"
    );
    test.drag.destroy();
    test.session.pump();
    assert_eq!(test.session.protocol_error(), None);
}

#[test]
fn a_window_attached_before_it_is_mapped_opens_at_the_pointer() {
    let mut test = dragging();
    test.start();
    test.session.state.pointer_motion(0, 300.0, 300.0);
    let compositor: WlCompositor = test.session.bind(6);
    let wm_base: XdgWmBase = test.session.bind(5);
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    test.drag.attach(&toplevel, 20, 30);
    surface.commit();
    let events = test.session.pump();
    xdg_surface.ack_configure(last_configure(&events).expect("a configure"));
    test.session.draw(&surface, 100, 100);
    test.session.pump();
    let point = test.session.state.pointer();
    let frame = test.session.frames()[0];
    assert_eq!(
        (f64::from(frame.x), f64::from(frame.y)),
        (point.0 - 20.0, point.1 - 30.0)
    );

    // Unmapped, it no longer goes along, and another may.
    surface.attach(None, 0, 0);
    surface.commit();
    test.session.pump();
    test.session.pump();
    test.drag.attach(&test.from.toplevel, 0, 0);
    test.session.pump();
    assert_eq!(test.session.protocol_error(), None);
    let frame = test.session.frames()[0];
    assert_eq!((frame.x, frame.y), (300, 300));
}

#[test]
fn a_drag_that_ends_for_lack_of_a_target_leaves_the_window_as_a_move_would() {
    let mut test = dragging();
    let carried = test.session.open_window(200, 100);
    test.drag.attach(&carried.toplevel, 0, 0);
    test.start();
    test.session.state.pointer_motion(0, 500.0, 400.0);
    test.session.state.pointer_button(0, BUTTON_LEFT, false);
    let events = test.session.pump();
    let frame = test.session.frames()[0];
    assert_eq!((frame.x, frame.y), (500, 400));
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Wayland(WaylandEvent::WlDataSource(
            _,
            wl_data_source::Event::Cancelled
        ))
    )));
}

#[test]
fn only_one_window_is_attached_at_a_time() {
    let mut test = dragging();
    let (one, two) = (
        test.session.open_window(50, 50),
        test.session.open_window(50, 50),
    );
    test.drag.attach(&one.toplevel, 0, 0);
    test.drag.attach(&two.toplevel, 0, 0);
    test.session.pump();
    let error = xdg_toplevel_drag_v1::Error::ToplevelAttached.raw();
    assert_eq!(test.session.protocol_error(), Some((test.drag.id(), error)));
}

#[test]
fn the_object_stays_until_the_drag_ends() {
    let mut test = dragging();
    test.start();
    test.drag.destroy();
    test.session.pump();
    let error = xdg_toplevel_drag_v1::Error::OngoingDrag.raw();
    assert_eq!(test.session.protocol_error(), Some((test.drag.id(), error)));
}

#[test]
fn a_source_carries_for_one_drag_and_is_for_nothing_else() {
    let mut test = dragging();
    test.device.set_selection(Some(&test.source), 0);
    test.session.pump();
    let error = xdg_toplevel_drag_manager_v1::Error::InvalidSource.raw();
    assert_eq!(
        test.session.protocol_error(),
        Some((test.manager.id(), error))
    );

    let mut test = dragging();
    let _again = test.manager.get_xdg_toplevel_drag(&test.source);
    test.session.pump();
    assert_eq!(
        test.session.protocol_error(),
        Some((test.manager.id(), error))
    );
}
