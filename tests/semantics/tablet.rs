//! Drawing tablets: tools on surfaces that know them, tools that stand in
//! for the pointer elsewhere, and pads that follow the keyboard.

use protocols::cursor_shape_v1::client::WpCursorShapeManagerV1;
use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::Shape;
use protocols::tablet_v2::client::{
    Event as TabletEvent, ZwpTabletManagerV2, ZwpTabletSeatV2, zwp_tablet_pad_group_v2,
    zwp_tablet_pad_v2, zwp_tablet_seat_v2, zwp_tablet_tool_v2, zwp_tablet_v2,
};
use protocols::wayland::client::{Event as WaylandEvent, WlPointer, WlSeat, wl_pointer};

use oriel::backend::{
    Pad, PadGroup, PadInput, Tablet, TabletEvent as Reported, Tool, ToolAxes, ToolChange, ToolKind,
};
use oriel::input::{BUTTON_LEFT, Cursor, Grab};

use crate::harness::*;

const TABLET: u32 = 1;
const PAD: u32 = 2;
const PEN: u32 = 3;

fn tablet() -> Reported {
    Reported::Added(Tablet {
        id: TABLET,
        device: 7,
        name: "Test Tablet".to_string(),
        vendor: 0x56a,
        product: 0x374,
        path: "/dev/input/event9".to_string(),
    })
}

fn pen() -> Reported {
    Reported::ToolAdded(Tool {
        id: PEN,
        kind: ToolKind::Pen,
        serial: Some(0x1_0000_0002),
        model: 0x802,
        tilt: true,
        pressure: true,
        distance: false,
        rotation: false,
        slider: false,
        wheel: false,
    })
}

fn pad() -> Reported {
    Reported::PadAdded(Pad {
        id: PAD,
        device: 7,
        path: "/dev/input/event10".to_string(),
        buttons: 2,
        groups: vec![PadGroup {
            buttons: vec![0, 1],
            rings: vec![0],
            strips: Vec::new(),
            modes: 3,
            mode: 1,
        }],
    })
}

fn axes(x: f64, y: f64, pressure: f64) -> ToolAxes {
    ToolAxes {
        output: ONLY,
        x,
        y,
        pressure,
        distance: 0.0,
        tilt: (0.0, 0.0),
        rotation: 0.0,
        slider: 0.0,
        wheel: (0.0, 0),
    }
}

fn tool(session: &mut Session, change: ToolChange, at: ToolAxes) {
    session.state.tablet_event(
        5,
        Reported::Tool {
            tool: PEN,
            tablet: TABLET,
            change,
            axes: at,
        },
    );
}

/// What a client heard of tablets, one line for each event.
fn heard(events: Vec<Event>) -> Vec<String> {
    let line = |event: Event| {
        let Event::Tablet(event) = event else {
            return None;
        };
        Some(match event {
            TabletEvent::ZwpTabletSeatV2(_, zwp_tablet_seat_v2::Event::TabletAdded { .. }) => {
                "tablet".to_string()
            }
            TabletEvent::ZwpTabletSeatV2(_, zwp_tablet_seat_v2::Event::ToolAdded { .. }) => {
                "tool".to_string()
            }
            TabletEvent::ZwpTabletSeatV2(_, zwp_tablet_seat_v2::Event::PadAdded { .. }) => {
                "pad".to_string()
            }
            TabletEvent::ZwpTabletV2(_, zwp_tablet_v2::Event::Name { name }) => name,
            TabletEvent::ZwpTabletV2(_, zwp_tablet_v2::Event::Id { vid, pid }) => {
                format!("id {vid:x}:{pid:x}")
            }
            TabletEvent::ZwpTabletV2(_, zwp_tablet_v2::Event::Done) => "tablet done".to_string(),
            TabletEvent::ZwpTabletV2(_, zwp_tablet_v2::Event::Removed) => {
                "tablet removed".to_string()
            }
            TabletEvent::ZwpTabletToolV2(_, event) => match event {
                zwp_tablet_tool_v2::Event::ProximityIn { .. } => "in".to_string(),
                zwp_tablet_tool_v2::Event::ProximityOut => "out".to_string(),
                zwp_tablet_tool_v2::Event::Motion { x, y } => {
                    format!("motion {} {}", x.to_f64(), y.to_f64())
                }
                zwp_tablet_tool_v2::Event::Pressure { pressure } => format!("pressure {pressure}"),
                zwp_tablet_tool_v2::Event::Tilt { .. } => "tilt".to_string(),
                zwp_tablet_tool_v2::Event::Down { .. } => "down".to_string(),
                zwp_tablet_tool_v2::Event::Up => "up".to_string(),
                zwp_tablet_tool_v2::Event::Button { button, state, .. } => {
                    format!("button {button:x} {state:?}")
                }
                zwp_tablet_tool_v2::Event::Frame { .. } => "frame".to_string(),
                zwp_tablet_tool_v2::Event::Done => "tool done".to_string(),
                zwp_tablet_tool_v2::Event::Removed => "tool removed".to_string(),
                _ => return None,
            },
            TabletEvent::ZwpTabletPadV2(_, event) => match event {
                zwp_tablet_pad_v2::Event::Enter { .. } => "pad in".to_string(),
                zwp_tablet_pad_v2::Event::Leave { .. } => "pad out".to_string(),
                zwp_tablet_pad_v2::Event::Button { button, state, .. } => {
                    format!("pad button {button} {state:?}")
                }
                zwp_tablet_pad_v2::Event::Done => "pad done".to_string(),
                zwp_tablet_pad_v2::Event::Removed => "pad removed".to_string(),
                _ => return None,
            },
            TabletEvent::ZwpTabletPadGroupV2(_, event) => match event {
                zwp_tablet_pad_group_v2::Event::ModeSwitch { mode, .. } => format!("mode {mode}"),
                zwp_tablet_pad_group_v2::Event::Modes { modes } => format!("modes {modes}"),
                _ => return None,
            },
            TabletEvent::ZwpTabletPadRingV2(..) => "ring".to_string(),
            _ => return None,
        })
    };
    events.into_iter().filter_map(line).collect()
}

fn tablet_seat(session: &mut Session) -> ZwpTabletSeatV2 {
    let seat: WlSeat = session.bind(8);
    let manager: ZwpTabletManagerV2 = session.bind(2);
    manager.get_tablet_seat(&seat)
}

/// The object of the only tool, as a client was told of it.
fn tool_of(events: &[Event]) -> protocols::tablet_v2::client::ZwpTabletToolV2 {
    let tool = events.iter().find_map(|event| match event {
        Event::Tablet(TabletEvent::ZwpTabletSeatV2(
            _,
            zwp_tablet_seat_v2::Event::ToolAdded { id },
        )) => Some(id.clone()),
        _ => None,
    });
    tool.expect("a tool")
}

#[test]
fn a_client_hears_of_what_was_there_and_of_what_comes() {
    let mut session = Session::new();
    session.state.tablet_event(0, tablet());
    session.state.tablet_event(0, pen());
    let _seat = tablet_seat(&mut session);
    let told = heard(session.pump());
    assert!(told.starts_with(&[
        "tablet".to_string(),
        "Test Tablet".to_string(),
        "id 56a:374".to_string(),
        "tablet done".to_string(),
        "tool".to_string(),
        "tool done".to_string(),
    ]));

    session.state.tablet_event(0, pad());
    let told = heard(session.pump());
    assert_eq!(told, ["pad", "modes 3", "pad done"]);

    session.state.tablet_event(0, Reported::ToolRemoved(PEN));
    session.state.tablet_event(0, Reported::Removed(TABLET));
    assert_eq!(heard(session.pump()), ["tool removed", "tablet removed"]);
}

#[test]
fn a_tool_is_the_surface_s_and_the_pointer_hears_nothing() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(8);
    let _pointer: WlPointer = seat.get_pointer();
    let _tablets = tablet_seat(&mut session);
    session.state.tablet_event(0, tablet());
    session.state.tablet_event(0, pen());
    let window = session.open_window(400, 300);
    let frame = session.frames()[0];
    session.pump();

    let (x, y) = (f64::from(frame.x) + 10.0, f64::from(frame.y) + 20.0);
    tool(&mut session, ToolChange::Near(true), axes(x, y, 0.0));
    tool(&mut session, ToolChange::Tip(true), axes(x, y, 0.5));
    tool(&mut session, ToolChange::Moved, axes(x + 1.0, y, 0.5));
    tool(
        &mut session,
        ToolChange::Button(0x14b, true),
        axes(x + 1.0, y, 0.5),
    );
    tool(
        &mut session,
        ToolChange::Button(0x14b, false),
        axes(x + 1.0, y, 0.5),
    );
    tool(&mut session, ToolChange::Tip(false), axes(x + 1.0, y, 0.0));
    tool(&mut session, ToolChange::Near(false), axes(x + 1.0, y, 0.0));
    let events = session.pump();
    let pointed = events.iter().any(|event| {
        matches!(
            event,
            Event::Wayland(WaylandEvent::WlPointer(
                _,
                wl_pointer::Event::Enter { .. } | wl_pointer::Event::Motion { .. }
            ))
        )
    });
    assert!(pointed, "the pointer comes back once the tool is gone");
    let told = heard(events);
    let told: Vec<&str> = told.iter().map(String::as_str).collect();
    let (origin_x, origin_y) = (10.0, 20.0);
    assert_eq!(
        told,
        [
            "in",
            format!("motion {origin_x} {origin_y}").as_str(),
            "pressure 0",
            "tilt",
            "frame",
            "pressure 32768",
            "down",
            "frame",
            "motion 11 20",
            "frame",
            "button 14b Pressed",
            "frame",
            "button 14b Released",
            "frame",
            "pressure 0",
            "up",
            "frame",
            "out",
            "frame",
        ]
    );
    let _ = window;
}

#[test]
fn a_tool_held_down_stays_on_its_surface() {
    let mut session = Session::new();
    let _tablets = tablet_seat(&mut session);
    session.state.tablet_event(0, tablet());
    session.state.tablet_event(0, pen());
    session.open_window(100, 100);
    let frame = session.frames()[0];
    session.pump();

    let (x, y) = (f64::from(frame.x) + 10.0, f64::from(frame.y) + 10.0);
    tool(&mut session, ToolChange::Near(true), axes(x, y, 0.0));
    tool(&mut session, ToolChange::Tip(true), axes(x, y, 0.5));
    session.pump();
    tool(&mut session, ToolChange::Moved, axes(x + 500.0, y, 0.5));
    let told = heard(session.pump());
    assert_eq!(told, ["motion 510 10", "frame"]);

    // Let go off the surface, it goes where it is, which is the pointer.
    tool(
        &mut session,
        ToolChange::Tip(false),
        axes(x + 500.0, y, 0.0),
    );
    tool(&mut session, ToolChange::Moved, axes(x + 501.0, y, 0.0));
    let told = heard(session.pump());
    assert_eq!(told, ["pressure 0", "up", "frame", "out", "frame"]);
    assert_eq!(session.state.pointer(), (x + 501.0, y));
}

#[test]
fn a_tool_is_the_pointer_for_a_client_that_knows_no_tablets() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(8);
    let _pointer: WlPointer = seat.get_pointer();
    session.state.tablet_event(0, tablet());
    session.state.tablet_event(0, pen());
    session.open_window(400, 300);
    let frame = session.frames()[0];
    session.pump();

    let (x, y) = (f64::from(frame.x) + 10.0, f64::from(frame.y) + 20.0);
    tool(&mut session, ToolChange::Near(true), axes(x, y, 0.0));
    tool(&mut session, ToolChange::Tip(true), axes(x, y, 0.5));
    tool(&mut session, ToolChange::Tip(false), axes(x, y, 0.0));
    tool(
        &mut session,
        ToolChange::Button(0x14b, true),
        axes(x, y, 0.0),
    );
    tool(&mut session, ToolChange::Near(false), axes(x, y, 0.0));
    let buttons: Vec<(u32, bool)> = session
        .pump()
        .into_iter()
        .filter_map(|event| match event {
            Event::Wayland(WaylandEvent::WlPointer(
                _,
                wl_pointer::Event::Button { button, state, .. },
            )) => Some((button, state == wl_pointer::ButtonState::Pressed)),
            _ => None,
        })
        .collect();
    assert_eq!(
        buttons,
        [(0x110, true), (0x110, false), (0x111, true), (0x111, false)],
        "the tip is the left button, the one on the side the right"
    );
    assert_eq!(session.state.buttons(), 0);
}

#[test]
fn a_window_is_moved_with_a_tool() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(8);
    let _tablets = tablet_seat(&mut session);
    session.state.tablet_event(0, tablet());
    session.state.tablet_event(0, pen());
    let window = session.open_window(400, 300);
    let frame = session.frames()[0];
    session.pump();

    let (x, y) = (f64::from(frame.x) + 10.0, f64::from(frame.y) + 20.0);
    tool(&mut session, ToolChange::Near(true), axes(x, y, 0.0));
    tool(&mut session, ToolChange::Tip(true), axes(x, y, 0.5));
    session.pump();
    let serial = 0;
    window.toplevel.r#move(&seat, serial);
    let told = heard(session.pump());
    assert_eq!(told, ["up", "out", "frame"]);
    assert!(matches!(session.state.grab(), Grab::Move { .. }));

    tool(&mut session, ToolChange::Moved, axes(x + 50.0, y, 0.5));
    assert_eq!(session.frames()[0].x, frame.x + 50);
    tool(&mut session, ToolChange::Tip(false), axes(x + 50.0, y, 0.0));
    assert_eq!(session.state.grab(), Grab::None);
    assert_eq!(session.state.buttons(), 0);
}

#[test]
fn a_tool_on_a_surface_decides_the_cursor() {
    let mut session = Session::new();
    let _tablets = tablet_seat(&mut session);
    session.state.tablet_event(0, tablet());
    session.state.tablet_event(0, pen());
    let events = session.pump();
    let pen_object = tool_of(&events);
    let shapes: WpCursorShapeManagerV1 = session.bind(2);
    let device = shapes.get_tablet_tool_v2(&pen_object);
    session.open_window(400, 300);
    let frame = session.frames()[0];
    session.pump();

    device.set_shape(0, Shape::Crosshair);
    session.pump();
    assert!(
        session.state.cursor() == Cursor::Default,
        "it is not there yet"
    );

    let (x, y) = (f64::from(frame.x) + 10.0, f64::from(frame.y) + 20.0);
    tool(&mut session, ToolChange::Near(true), axes(x, y, 0.0));
    device.set_shape(0, Shape::Crosshair);
    session.pump();
    assert!(session.state.cursor() == Cursor::Shape(Shape::Crosshair));

    tool(&mut session, ToolChange::Near(false), axes(x, y, 0.0));
    assert!(session.state.cursor() == Cursor::Default);
}

#[test]
fn a_surface_that_goes_lets_go_of_the_tool() {
    let mut session = Session::new();
    let _tablets = tablet_seat(&mut session);
    session.state.tablet_event(0, tablet());
    session.state.tablet_event(0, pen());
    let window = session.open_window(400, 300);
    let frame = session.frames()[0];
    session.pump();

    let (x, y) = (f64::from(frame.x) + 10.0, f64::from(frame.y) + 20.0);
    tool(&mut session, ToolChange::Near(true), axes(x, y, 0.0));
    tool(&mut session, ToolChange::Tip(true), axes(x, y, 0.5));
    session.pump();
    window.toplevel.destroy();
    window.xdg_surface.destroy();
    window.surface.destroy();
    let told = heard(session.pump());
    assert_eq!(told, ["up", "out", "frame"]);
    tool(&mut session, ToolChange::Tip(false), axes(x, y, 0.0));
    tool(&mut session, ToolChange::Near(false), axes(x, y, 0.0));
    assert_eq!(session.state.buttons(), 0);
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_pad_goes_where_the_keys_go() {
    let mut session = Session::new();
    let _tablets = tablet_seat(&mut session);
    // The second covers the first but for a corner.
    let (first, second) = (session.open_window(400, 300), session.open_window(400, 300));
    session.state.tablet_event(0, pad());
    assert!(
        !heard(session.pump()).contains(&"pad in".to_string()),
        "it has no tablet yet"
    );
    session.state.tablet_event(0, tablet());
    let told = heard(session.pump());
    assert_eq!(told[told.len() - 2..], ["pad in", "mode 1"]);

    let used = |pad_input| Reported::Pad {
        pad: PAD,
        group: 0,
        mode: 2,
        input: pad_input,
    };
    session
        .state
        .tablet_event(5, used(PadInput::Button(1, true)));
    session
        .state
        .tablet_event(5, used(PadInput::Ring(0, Some(90.0))));
    session.state.tablet_event(5, used(PadInput::Ring(0, None)));
    let told = heard(session.pump());
    assert_eq!(told[0], "mode 2", "the mode comes first");
    assert_eq!(told[1], "pad button 1 Pressed");
    assert!(told[2..].iter().all(|line| line == "ring"), "{told:?}");

    session.state.pointer_motion(0, 10.0, 20.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    assert_eq!(heard(session.pump()), ["pad out", "pad in", "mode 2"]);

    session.state.tablet_event(0, Reported::PadRemoved(PAD));
    assert_eq!(heard(session.pump()), ["pad out", "pad removed"]);
    let _ = (first, second);
}
