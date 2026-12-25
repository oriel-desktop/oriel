//! Input: where the pointer, the keys and fingers go, and what keeps them.

use protocols::cursor_shape_v1::client::WpCursorShapeManagerV1;
use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::{self, Shape};
use protocols::keyboard_shortcuts_inhibit_v1::client::{
    Event as InhibitEvent, ZwpKeyboardShortcutsInhibitManagerV1,
    zwp_keyboard_shortcuts_inhibitor_v1 as shortcuts_inhibitor,
};
use protocols::keyboard_shortcuts_inhibit_v1::zwp_keyboard_shortcuts_inhibit_manager_v1;
use protocols::pointer_constraints_v1::client::{
    Event as ConstraintEvent, ZwpPointerConstraintsV1, zwp_confined_pointer_v1 as confined_pointer,
    zwp_locked_pointer_v1 as locked_pointer,
};
use protocols::pointer_constraints_v1::zwp_pointer_constraints_v1::{self, Lifetime};
use protocols::pointer_gestures_v1::client::{
    Event as GestureEvent, ZwpPointerGesturesV1, zwp_pointer_gesture_hold_v1 as hold_gesture,
    zwp_pointer_gesture_pinch_v1 as pinch_gesture, zwp_pointer_gesture_swipe_v1 as swipe_gesture,
};
use protocols::relative_pointer_v1::client::{
    Event as RelativeEvent, ZwpRelativePointerManagerV1,
    zwp_relative_pointer_v1 as relative_pointer,
};
use protocols::wayland::client::{
    Event as WaylandEvent, WlCompositor, WlKeyboard, WlPointer, WlSeat, WlSubcompositor, WlSurface,
    WlTouch, wl_keyboard, wl_pointer, wl_seat as client_seat, wl_touch,
};
use protocols::wayland::wl_keyboard::KeyState;
use serde_json::{Value, json};
use wire::Fixed;

use oriel::backend::{Gesture, GestureKind, GestureMotion, Scroll, ScrollSource};
use oriel::geometry::Rect;
use oriel::input::{BUTTON_LEFT, Cursor, Grab};
use oriel::ipc::{Context, answer};

use crate::harness::*;

#[test]
fn a_click_raises_and_focuses_and_input_goes_to_the_window_under_it() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let (pointer, keyboard): (WlPointer, WlKeyboard) = (seat.get_pointer(), seat.get_keyboard());
    // The pointer is where no window will open under it.
    session.state.pointer_motion(0, 1000.0, 700.0);
    let back = session.open_window(400, 300); // in the corner
    let front = session.open_window(400, 300); // one step further, focused
    assert_eq!(session.frames()[0], Rect::new(32, 32, 400, 300));

    // The corner of the first window that the second one leaves visible.
    session.state.pointer_motion(0, 10.0, 20.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    session.state.keyboard_key(0, 30, true); // the A key
    session.state.keyboard_key(0, 30, false);
    let events = session.pump();
    assert_eq!(session.frames()[0], Rect::new(0, 0, 400, 300), "raised");

    let wayland = events.into_iter().filter_map(|event| match event {
        Event::Wayland(event) => Some(event),
        Event::Xdg(_)
        | Event::Text(_)
        | Event::Method(_)
        | Event::Capture(_)
        | Event::Toplevel(_)
        | Event::Output(_)
        | Event::Color(_)
        | Event::Representation(_)
        | Event::Presentation(_)
        | Event::Effect(_)
        | Event::Layer(_)
        | Event::Lock(_)
        | Event::Idle(_)
        | Event::Managed(_)
        | Event::Workspace(_)
        | Event::Activation(_)
        | Event::Primary(_)
        | Event::Control(_)
        | Event::Relative(_)
        | Event::Fractional(_)
        | Event::Inhibit(_)
        | Event::Constraint(_)
        | Event::Gesture(_)
        | Event::Export(_)
        | Event::ForeignV1(_)
        | Event::Foreign(_)
        | Event::Gamma(_)
        | Event::Decoration(_)
        | Event::Icon(_)
        | Event::Tablet(_) => None,
    });
    let mut seen = Vec::new();
    for event in wayland {
        match event {
            WaylandEvent::WlPointer(target, event) => {
                assert_eq!(target, pointer);
                match event {
                    // The pointer comes from where no window is.
                    wl_pointer::Event::Enter {
                        surface,
                        surface_x,
                        surface_y,
                        ..
                    } => {
                        assert_eq!(surface, back.surface);
                        assert_eq!((surface_x.to_int(), surface_y.to_int()), (10, 20));
                        seen.push("pointer enter");
                    }
                    wl_pointer::Event::Button { button, .. } => {
                        assert_eq!(button, BUTTON_LEFT);
                        seen.push("button");
                    }
                    _ => {}
                }
            }
            WaylandEvent::WlKeyboard(target, event) => {
                assert_eq!(target, keyboard);
                match event {
                    wl_keyboard::Event::Enter { surface, .. } => {
                        seen.push(if surface == back.surface {
                            "enter back"
                        } else {
                            "enter front"
                        });
                    }
                    wl_keyboard::Event::Leave { surface, .. } => {
                        assert_eq!(surface, front.surface);
                        seen.push("leave front");
                    }
                    wl_keyboard::Event::Key { key, .. } => {
                        assert_eq!(key, 30);
                        seen.push("key");
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    assert_eq!(
        seen,
        [
            "pointer enter",
            "leave front",
            "enter back",
            "button",
            "button",
            "key",
            "key"
        ]
    );
}

#[test]
fn the_cursor_takes_the_shape_the_client_under_the_pointer_asks_for() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let pointer: WlPointer = seat.get_pointer();
    let manager: WpCursorShapeManagerV1 = session.bind(1);
    let device = manager.get_pointer(&pointer);
    let window = session.open_window(400, 300);

    // The pointer is elsewhere: the client has no say.
    session.state.pointer_motion(0, 900.0, 700.0);
    device.set_shape(0, Shape::Text);
    session.pump();
    assert!(session.state.cursor() == Cursor::Default);

    session.state.pointer_motion(0, 10.0, 20.0);
    device.set_shape(0, Shape::Text);
    session.pump();
    assert!(session.state.cursor() == Cursor::Shape(Shape::Text));

    // Leaving the window, the cursor is the arrow again.
    session.state.pointer_motion(0, 900.0, 700.0);
    assert!(session.state.cursor() == Cursor::Default);

    // A shape that came with version 2, asked of an object of version 1.
    device.set_shape(0, Shape::AllResize);
    session.pump();
    let expected = (
        device.id(),
        wp_cursor_shape_device_v1::Error::InvalidShape.raw(),
    );
    assert_eq!(session.protocol_error(), Some(expected));
    drop(window);
}

#[test]
fn on_the_edge_of_a_frame_the_cursor_shows_which_way_it_resizes() {
    let mut session = Session::new();
    let _window = session.open_window(400, 300);
    for toplevel in session.state.toplevels_mut() {
        toplevel.ssd = true;
    }
    let frame = session.frames()[0];
    let (left, top) = (f64::from(frame.x), f64::from(frame.y));
    let (right, bottom) = (f64::from(frame.right() - 1), f64::from(frame.bottom() - 1));
    let middle = (left + right) / 2.0;
    let shape_at = |session: &mut Session, x: f64, y: f64| {
        session.state.pointer_motion(0, x, y);
        session.state.cursor_shape()
    };
    let at = [
        (middle, top, Shape::NsResize),
        (right, (top + bottom) / 2.0, Shape::EwResize),
        (left, top, Shape::NwseResize),
        (right, bottom, Shape::NwseResize),
        (right, top, Shape::NeswResize),
        (left - 4.0, bottom, Shape::NeswResize),
        // On the title bar it is the arrow.
        (middle, top + 15.0, Shape::Default),
    ];
    for (x, y, shape) in at {
        assert_eq!(shape_at(&mut session, x, y), Some(shape), "at {x},{y}");
    }

    // While the window is resized it stays, even where the pointer has
    // left the edge behind.
    shape_at(&mut session, right, (top + bottom) / 2.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    assert!(matches!(session.state.grab(), Grab::Resize { .. }));
    assert_eq!(
        shape_at(&mut session, right - 100.0, (top + bottom) / 2.0),
        Some(Shape::EwResize)
    );
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(session.state.cursor_shape(), Some(Shape::Default));
}

#[test]
fn a_surface_that_asks_for_the_shortcuts_gets_the_keys_while_it_has_the_keyboard() {
    const TAB: u32 = 15;
    const SUPER: u32 = 125;
    let mut session = Session::new();
    session.state.main_is_alt(false);
    let seat: WlSeat = session.bind(7);
    let _keyboard: WlKeyboard = seat.get_keyboard();
    session.open_window(300, 200);
    let other = session.state.wm.focused().unwrap();
    let window = session.open_window(300, 200);
    let window_id = session.state.wm.focused().unwrap();
    session.pump();
    let manager: ZwpKeyboardShortcutsInhibitManagerV1 = session.bind(1);
    let inhibitor = manager.inhibit_shortcuts(&window.surface, &seat);
    let told = |event: &Event| {
        matches!(
            event,
            Event::Inhibit(InhibitEvent::ZwpKeyboardShortcutsInhibitorV1(
                _,
                shortcuts_inhibitor::Event::Active
            ))
        )
    };
    assert!(session.pump().iter().any(told));

    // What would turn to the next workspace is the window's to hear of.
    let chord = |session: &mut Session| {
        for (key, pressed) in [(SUPER, true), (TAB, true), (TAB, false), (SUPER, false)] {
            session.state.keyboard_key(0, key, pressed);
        }
        let tab = |(key, _): &(u32, KeyState)| *key == TAB;
        let heard = keys(&session.pump()).into_iter().filter(tab).count();
        (session.state.wm.active_workspace(), heard)
    };
    assert_eq!(chord(&mut session), (0, 2));

    // Not while another surface has the keyboard, which never asked.
    session.state.focus_window(other);
    assert_eq!(chord(&mut session), (1, 0));
    session.state.show_workspace(0);
    session.state.focus_window(window_id);

    // Nor once it is no longer asked for.
    inhibitor.destroy();
    session.pump();
    assert_eq!(chord(&mut session), (1, 0));

    // Asking twice for the same surface is an error.
    manager.inhibit_shortcuts(&window.surface, &seat);
    manager.inhibit_shortcuts(&window.surface, &seat);
    session.pump();
    let error = zwp_keyboard_shortcuts_inhibit_manager_v1::Error::AlreadyInhibited;
    assert_eq!(session.protocol_error(), Some((manager.id(), error.raw())));
}

/// What a client is told of fingers, in the order it is told.
fn touch_events(events: Vec<Event>) -> Vec<String> {
    let told = |event: Event| match event {
        Event::Wayland(WaylandEvent::WlTouch(_, event)) => Some(match event {
            wl_touch::Event::Down { id, x, y, .. } => {
                format!("down {id} at {},{}", x.to_f64(), y.to_f64())
            }
            wl_touch::Event::Motion { id, x, y, .. } => {
                format!("motion {id} to {},{}", x.to_f64(), y.to_f64())
            }
            wl_touch::Event::Up { id, .. } => format!("up {id}"),
            wl_touch::Event::Frame => "frame".to_string(),
            wl_touch::Event::Cancel => "cancel".to_string(),
            other => format!("{other:?}"),
        }),
        _ => None,
    };
    events.into_iter().filter_map(told).collect()
}

#[test]
fn a_seat_has_touch_only_while_there_is_a_touch_screen() {
    let mut session = Session::new();
    let _seat: WlSeat = session.bind(7);
    let said = |events: Vec<Event>| -> Vec<bool> {
        let touch = |event: Event| match event {
            Event::Wayland(WaylandEvent::WlSeat(
                _,
                client_seat::Event::Capabilities { capabilities },
            )) => Some(capabilities.contains(client_seat::Capability::TOUCH)),
            _ => None,
        };
        events.into_iter().filter_map(touch).collect()
    };
    assert_eq!(said(session.pump()), [false]);
    session.state.set_touch(true);
    session.state.set_touch(true);
    assert_eq!(said(session.pump()), [true]);
    session.state.set_touch(false);
    assert_eq!(said(session.pump()), [false]);
}

#[test]
fn a_finger_is_the_surface_s_it_came_down_on_until_it_is_lifted() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _touch: WlTouch = seat.get_touch();
    let below = session.open_window(300, 200);
    let above = session.open_window(200, 100);
    session.state.wm.set_rect(
        session.state.wm.focused().unwrap(),
        Rect::new(400, 300, 200, 100),
    );
    session.pump();
    let focused = |session: &Session| session.state.keyboard_focus().map(|s| s.id());
    assert_eq!(focused(&session), Some(above.surface.id()));

    // On the window behind, which comes to the front for it. Where it
    // is, is told from the corner of the surface.
    let state = &mut session.state;
    state.touch_down(0, 3, 100.5, 50.0);
    state.touch_frame();
    assert_eq!(
        touch_events(session.pump()),
        ["down 3 at 100.5,50", "frame"]
    );
    assert_eq!(focused(&session), Some(below.surface.id()));

    // A second one on the other window, while the first goes off its
    // own, which it stays the finger of.
    let state = &mut session.state;
    state.touch_down(0, 4, 450.0, 320.0);
    state.touch_motion(0, 3, 500.0, 350.0);
    state.touch_frame();
    state.touch_up(0, 3);
    state.touch_up(0, 4);
    state.touch_frame();
    assert_eq!(
        touch_events(session.pump()),
        [
            "down 4 at 50,20",
            "motion 3 to 500,350",
            "frame",
            "up 3",
            "up 4",
            "frame"
        ]
    );
    // Nothing of it moved the pointer or pressed a button of it.
    assert_eq!(session.state.pointer(), (0.0, 0.0));
    assert_eq!(session.state.buttons(), 0);

    // What the device takes back, the client hears of once.
    session.state.touch_down(0, 1, 10.0, 10.0);
    session.state.touch_cancel();
    assert_eq!(touch_events(session.pump()), ["down 1 at 10,10", "cancel"]);
    assert_eq!(session.error, None);
}

#[test]
fn a_finger_on_a_surface_that_goes_is_lifted_from_it() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _touch: WlTouch = seat.get_touch();
    let window = session.open_window(300, 200);
    let corner = session.frames()[0];
    let (x, y) = (f64::from(corner.x + 10), f64::from(corner.y + 10));
    session.state.touch_down(0, 2, x, y);
    session.state.touch_frame();
    assert_eq!(touch_events(session.pump()), ["down 2 at 10,10", "frame"]);

    window.toplevel.destroy();
    window.xdg_surface.destroy();
    window.surface.destroy();
    assert_eq!(touch_events(session.pump()), ["up 2", "frame"]);
    // The finger lifted from the screen afterwards is not told again.
    session.state.touch_up(0, 2);
    session.state.touch_frame();
    assert!(touch_events(session.pump()).is_empty());
    assert_eq!(session.error, None);
}

#[test]
fn a_window_that_goes_while_it_is_moved_is_let_go_of() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let window = session.open_window(300, 200);
    let frame = session.frames()[0];
    let (x, y) = (f64::from(frame.x) + 100.0, f64::from(frame.y) + 50.0);
    session.state.pointer_motion(0, x, y);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    let serial = |event: &Event| match event {
        Event::Wayland(WaylandEvent::WlPointer(_, wl_pointer::Event::Button { serial, .. })) => {
            Some(*serial)
        }
        _ => None,
    };
    let serial = session.pump().iter().find_map(serial).unwrap();
    window.toplevel.r#move(&seat, serial);
    session.pump();
    assert!(matches!(session.state.grab(), Grab::Move { .. }));

    // Nothing is held of it once it is gone, before the button is up.
    window.toplevel.destroy();
    session.pump();
    assert_eq!(session.state.grab(), Grab::None);
    session.state.pointer_motion(0, x + 50.0, y);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    session.pump();
    assert_eq!(session.state.buttons(), 0);
}

#[test]
fn a_finger_moves_the_window_a_client_asks_to_have_moved_for_it() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _touch: WlTouch = seat.get_touch();
    let window = session.open_window(300, 200);
    session.pump();
    session.state.touch_down(0, 0, 100.0, 50.0);
    session.state.touch_frame();
    let serial = |event: &Event| match event {
        Event::Wayland(WaylandEvent::WlTouch(_, wl_touch::Event::Down { serial, .. })) => {
            Some(*serial)
        }
        _ => None,
    };
    let serial = session.pump().iter().find_map(serial).unwrap();

    // From here on the finger is the pointer, and the client is rid of
    // it.
    window.toplevel.r#move(&seat, serial);
    assert_eq!(touch_events(session.pump()), ["cancel"]);
    session.state.touch_motion(0, 0, 400.0, 350.0);
    session.state.touch_frame();
    assert_eq!(session.frames(), [Rect::new(300, 300, 300, 200)]);
    assert_ne!(session.state.grab(), Grab::None);
    session.state.touch_up(0, 0);
    session.state.touch_frame();
    assert_eq!(session.state.grab(), Grab::None);
    assert_eq!(session.state.buttons(), 0);
    assert_eq!(touch_events(session.pump()), [] as [&str; 0]);

    // A finger on a client that knows the pointer only is the pointer
    // from the start: a press of its left button where it is.
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let _window = session.open_window(300, 200);
    session.pump();
    session.state.touch_down(0, 0, 100.0, 50.0);
    session.state.touch_up(0, 0);
    let buttons = |event: Event| match event {
        Event::Wayland(WaylandEvent::WlPointer(_, wl_pointer::Event::Button { state, .. })) => {
            Some(state)
        }
        _ => None,
    };
    let pressed: Vec<_> = session.pump().into_iter().filter_map(buttons).collect();
    assert_eq!(pressed.len(), 2);
    assert_eq!(session.error, None);
}

#[test]
fn a_scroll_is_told_with_what_it_comes_from_how_far_it_goes_and_that_it_is_over() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(8);
    let pointer: WlPointer = seat.get_pointer();
    // One that knows the protocol as it was before wheels were told of
    // in steps.
    let older: WlSeat = session.bind(7);
    let old_pointer: WlPointer = older.get_pointer();
    session.open_window(400, 300);
    session.state.pointer_motion(0, 100.0, 50.0);
    session.pump();

    let both = |session: &mut Session| {
        let events = session.pump();
        let of = |wanted: &WlPointer| -> Vec<String> {
            let name = |event: &Event| match event {
                Event::Wayland(WaylandEvent::WlPointer(target, event)) if target == wanted => {
                    Some(match event {
                        wl_pointer::Event::AxisSource { axis_source } => format!("{axis_source:?}"),
                        wl_pointer::Event::AxisValue120 { axis, value120 } => {
                            format!("{axis:?} {value120}/120")
                        }
                        wl_pointer::Event::Axis { axis, value, .. } => {
                            format!("{axis:?} {} px", value.to_f64())
                        }
                        wl_pointer::Event::AxisDiscrete { axis, discrete } => {
                            format!("{axis:?} {discrete} whole")
                        }
                        wl_pointer::Event::AxisStop { axis, .. } => format!("{axis:?} over"),
                        wl_pointer::Event::Frame => "frame".to_string(),
                        other => format!("{other:?}"),
                    })
                }
                _ => None,
            };
            events.iter().filter_map(name).collect()
        };
        (of(&pointer), of(&old_pointer))
    };

    // One step of a wheel down, and half a step to the side.
    session.state.pointer_axis(0, Scroll::wheel(60, 120));
    let (new, old) = both(&mut session);
    assert_eq!(
        new,
        [
            "Wheel",
            "VerticalScroll 120/120",
            "VerticalScroll 15 px",
            "HorizontalScroll 60/120",
            "HorizontalScroll 7.5 px",
            "frame"
        ]
    );
    // The older one hears of whole steps only: none to the side yet.
    assert_eq!(
        old,
        [
            "Wheel",
            "VerticalScroll 1 whole",
            "VerticalScroll 15 px",
            "HorizontalScroll 7.5 px",
            "frame"
        ]
    );
    // The other half makes the step whole; back again is steps back.
    session.state.pointer_axis(0, Scroll::wheel(60, 0));
    let (new, old) = both(&mut session);
    assert_eq!(new[1], "HorizontalScroll 60/120");
    assert_eq!(old[1], "HorizontalScroll 1 whole");
    session.state.pointer_axis(0, Scroll::wheel(0, -240));
    let (new, old) = both(&mut session);
    assert_eq!(new[1], "VerticalScroll -240/120");
    assert_eq!(old[1], "VerticalScroll -2 whole");

    // Two fingers move down, and are lifted.
    let finger = Scroll {
        source: Some(ScrollSource::Finger),
        pixels: (0.0, 4.5),
        ..Scroll::default()
    };
    session.state.pointer_axis(0, finger);
    let (new, old) = both(&mut session);
    assert_eq!(new, ["Finger", "VerticalScroll 4.5 px", "frame"]);
    assert_eq!(old, new);
    let lifted = Scroll {
        source: Some(ScrollSource::Finger),
        stopped: (false, true),
        ..Scroll::default()
    };
    session.state.pointer_axis(0, lifted);
    let (new, old) = both(&mut session);
    assert_eq!(new, ["Finger", "VerticalScroll over", "frame"]);
    assert_eq!(old, new);
}

/// What a client hears of its pointer, of how far the mouse went and of
/// the constraints it asked for.
pub(crate) fn pointer_events(events: Vec<Event>) -> Vec<String> {
    let said = |event: Event| match event {
        Event::Wayland(WaylandEvent::WlPointer(_, event)) => match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            } => Some(format!(
                "enter {},{}",
                surface_x.to_int(),
                surface_y.to_int()
            )),
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => Some(format!(
                "motion {},{}",
                surface_x.to_int(),
                surface_y.to_int()
            )),
            wl_pointer::Event::Leave { .. } => Some("leave".to_string()),
            wl_pointer::Event::Frame => Some("frame".to_string()),
            _ => None,
        },
        Event::Relative(RelativeEvent::ZwpRelativePointerV1(
            _,
            relative_pointer::Event::RelativeMotion {
                dx,
                dy,
                dx_unaccel,
                dy_unaccel,
                ..
            },
        )) => Some(format!(
            "moved {},{} of {},{}",
            dx.to_f64(),
            dy.to_f64(),
            dx_unaccel.to_f64(),
            dy_unaccel.to_f64()
        )),
        Event::Constraint(ConstraintEvent::ZwpLockedPointerV1(_, event)) => Some(match event {
            locked_pointer::Event::Locked => "locked".to_string(),
            locked_pointer::Event::Unlocked => "unlocked".to_string(),
        }),
        Event::Constraint(ConstraintEvent::ZwpConfinedPointerV1(_, event)) => Some(match event {
            confined_pointer::Event::Confined => "confined".to_string(),
            confined_pointer::Event::Unconfined => "unconfined".to_string(),
        }),
        _ => None,
    };
    events.into_iter().filter_map(said).collect()
}

#[test]
fn a_subsurface_moved_under_a_held_button_hears_where_the_pointer_is_on_it_now() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer = seat.get_pointer();
    let compositor: WlCompositor = session.bind(6);
    let subcompositor: WlSubcompositor = session.bind(1);
    session.state.pointer_motion(0, 1000.0, 700.0);
    let window = session.open_window(400, 300);
    let child = compositor.create_surface();
    let sub = subcompositor.get_subsurface(&child, &window.surface);
    sub.set_position(100, 100);
    session.draw(&child, 50, 50);
    window.surface.commit();
    session.pump();
    let corner = session.frames()[0];
    let at = |x: i32, y: i32| (f64::from(corner.x + x), f64::from(corner.y + y));

    // Taken hold of 10,10 into the subsurface, which the client then
    // moves 20 to the right along with the pointer.
    let (x, y) = at(110, 110);
    session.state.pointer_motion(0, x, y);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    sub.set_position(120, 100);
    window.surface.commit();
    session.pump();
    let (x, y) = at(130, 110);
    session.state.pointer_motion(0, x, y);
    let heard = pointer_events(session.pump());
    assert_eq!(
        heard,
        ["motion 10,10", "frame"],
        "still the same place on it"
    );
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(session.error, None);
}

#[test]
fn what_comes_and_goes_under_a_pointer_that_stays_hears_of_it() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer = seat.get_pointer();
    let compositor: WlCompositor = session.bind(6);
    let subcompositor: WlSubcompositor = session.bind(1);
    session.state.pointer_motion(0, 0.0, 0.0);
    let window = session.open_window(400, 300);
    let corner = session.frames()[0];
    let at = |x: i32, y: i32| (f64::from(corner.x + x), f64::from(corner.y + y));
    let (x, y) = at(110, 110);
    session.state.pointer_motion(0, x, y);
    assert_eq!(pointer_events(session.pump()), ["motion 110,110", "frame"]);

    // A subsurface shown under it has it from the parent.
    let child = compositor.create_surface();
    let sub = subcompositor.get_subsurface(&child, &window.surface);
    sub.set_position(100, 100);
    session.draw(&child, 50, 50);
    window.surface.commit();
    let heard = pointer_events(session.pump());
    assert_eq!(heard, ["leave", "frame", "enter 10,10", "frame"]);

    // Moved, it hears where the pointer is on it now.
    sub.set_position(90, 95);
    window.surface.commit();
    assert_eq!(pointer_events(session.pump()), ["motion 20,15", "frame"]);

    // One of its own over the pointer has it from the subsurface.
    let grandchild = compositor.create_surface();
    let below = subcompositor.get_subsurface(&grandchild, &child);
    below.set_position(10, 10);
    below.set_desync();
    session.draw(&grandchild, 20, 20);
    child.commit();
    window.surface.commit();
    let heard = pointer_events(session.pump());
    assert_eq!(heard, ["leave", "frame", "enter 10,5", "frame"]);

    // The subsurface taken away takes what hangs from it along, and the
    // pointer goes back to the window.
    child.attach(None, 0, 0);
    child.commit();
    window.surface.commit();
    let heard = pointer_events(session.pump());
    assert_eq!(heard, ["leave", "frame", "enter 110,110", "frame"]);
    assert_eq!(session.error, None);
}

#[test]
fn a_locked_pointer_stays_where_it_is_and_its_client_hears_how_far_the_mouse_went() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let pointer = seat.get_pointer();
    let relative: ZwpRelativePointerManagerV1 = session.bind(1);
    let _relative = relative.get_relative_pointer(&pointer);
    let constraints: ZwpPointerConstraintsV1 = session.bind(1);
    session.state.pointer_motion(0, 1000.0, 700.0);
    let window = session.open_window(400, 300);

    // Asked for while the pointer is elsewhere: it holds once it is there.
    let lock = constraints.lock_pointer(&window.surface, &pointer, None, Lifetime::Persistent);
    assert!(pointer_events(session.pump()).is_empty());
    session
        .state
        .pointer_relative(0, (-900.0, -600.0), (-450.0, -300.0));
    assert_eq!(
        pointer_events(session.pump()),
        ["enter 100,100", "frame", "locked"]
    );

    // The mouse moves, the pointer does not.
    session.state.pointer_relative(0, (5.0, -3.0), (2.5, -1.5));
    assert_eq!(
        pointer_events(session.pump()),
        ["moved 5,-3 of 2.5,-1.5", "frame"]
    );
    assert_eq!(session.state.pointer(), (100.0, 100.0));

    // A device that says where the pointer is: how far that is from where
    // it said last.
    session.state.pointer_absolute(0, 300.0, 200.0);
    session.state.pointer_absolute(0, 310.0, 180.0);
    assert_eq!(
        pointer_events(session.pump()),
        ["moved 10,-20 of 10,-20", "frame"]
    );
    assert_eq!(session.state.pointer(), (100.0, 100.0));

    // Turning to another window ends it, and coming back has it hold again.
    let id = session.state.wm.focused().unwrap();
    session.state.minimize_window(id);
    assert_eq!(
        pointer_events(session.pump()),
        ["leave", "frame", "unlocked"]
    );
    session.state.focus_window(id);
    assert_eq!(
        pointer_events(session.pump()),
        ["enter 100,100", "frame", "locked"]
    );

    // Let go by the client, the pointer is where the client had it shown,
    // which it said as of a commit.
    lock.set_cursor_position_hint(Fixed::from_f64(20.0), Fixed::from_f64(30.0));
    window.surface.commit();
    lock.destroy();
    assert_eq!(pointer_events(session.pump()), ["motion 20,30", "frame"]);
    assert_eq!(session.state.pointer(), (20.0, 30.0));
    session.state.pointer_relative(0, (5.0, 5.0), (5.0, 5.0));
    assert_eq!(session.state.pointer(), (25.0, 35.0));
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn a_confined_pointer_stays_within_the_part_of_the_surface_its_client_names() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let pointer = seat.get_pointer();
    let compositor: WlCompositor = session.bind(6);
    let constraints: ZwpPointerConstraintsV1 = session.bind(1);
    let _other = session.open_window(400, 300); // at 0, 0
    let other = session.state.wm.focused().unwrap();
    let window = session.open_window(400, 300); // 32 further each way
    let own = session.state.wm.focused().unwrap();
    session.state.pointer_motion(0, 132.0, 132.0);
    session.pump();

    let part = compositor.create_region();
    part.add(50, 50, 100, 100);
    let confined =
        constraints.confine_pointer(&window.surface, &pointer, Some(&part), Lifetime::Oneshot);
    assert_eq!(pointer_events(session.pump()), ["confined"]);
    session.state.pointer_motion(0, 300.0, 120.0);
    assert_eq!(pointer_events(session.pump()), ["motion 149,88", "frame"]);
    session.state.pointer_motion(0, 60.0, 500.0);
    assert_eq!(pointer_events(session.pump()), ["motion 50,149", "frame"]);

    // Another part, from the next commit of the surface.
    let wider = compositor.create_region();
    wider.add(0, 0, 400, 100);
    confined.set_region(Some(&wider));
    session.state.pointer_motion(0, 60.0, 100.0);
    assert_eq!(pointer_events(session.pump()), ["motion 50,68", "frame"]);
    window.surface.commit();
    session.pump();
    session.state.pointer_motion(0, 40.0, 500.0);
    assert_eq!(pointer_events(session.pump()), ["motion 8,99", "frame"]);

    // The other window gets the focus, and is under the pointer in front
    // of this one: that is the end of a constraint that holds once.
    session.state.focus_window(other);
    assert_eq!(
        pointer_events(session.pump()),
        ["leave", "frame", "enter 40,131", "frame", "unconfined"]
    );
    session.state.focus_window(own);
    assert_eq!(
        pointer_events(session.pump()),
        ["leave", "frame", "enter 8,99", "frame"]
    );

    // Its object is of no more use, and the surface is free for another;
    // but for one at a time.
    let _again = constraints.confine_pointer(&window.surface, &pointer, None, Lifetime::Persistent);
    assert_eq!(pointer_events(session.pump()), ["confined"]);
    assert_eq!(session.protocol_error(), None);
    constraints.lock_pointer(&window.surface, &pointer, None, Lifetime::Persistent);
    session.pump();
    let expected = (
        constraints.id(),
        zwp_pointer_constraints_v1::Error::AlreadyConstrained.raw(),
    );
    assert_eq!(session.protocol_error(), Some(expected));
}

/// Asks for a shortcut on its keys on a connection to the compositor's
/// own socket, as oriel-desk does: what it is answered.
pub(crate) fn bind_shortcut(
    session: &mut Session,
    on: &mut Context,
    shortcut: &str,
    keys: &[&str],
) -> Value {
    let request = json!({ "do": "bind-shortcut", "shortcut": shortcut, "keys": keys });
    let request = request.to_string();
    serde_json::from_str(&answer(&mut session.state, &request, on)).unwrap()
}

/// What a connection was told of its shortcuts since it last looked, in
/// order.
pub(crate) fn shortcuts_told(session: &mut Session, of: &Context) -> Vec<String> {
    let told = heard(session, of.events.as_ref().expect("it listens"));
    let shortcuts = told.iter().filter(|event| event["event"] == "shortcut");
    let said = |event: &Value| {
        let how = if event["pressed"] == true {
            "pressed"
        } else {
            "released"
        };
        format!("{} {how}", event["shortcut"].as_str().unwrap())
    };
    shortcuts.map(said).collect()
}

#[test]
fn the_key_of_a_shortcut_is_told_to_the_connection_that_asked_for_it_and_to_nobody_else() {
    const MUTE: u32 = 113;
    const VOLUME_UP: u32 = 115;
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    session.open_window(400, 300);
    let tap = |session: &mut Session, code: u32| {
        session.state.keyboard_key(0, code, true);
        let mut events = session.pump();
        session.state.keyboard_key(0, code, false);
        events.extend(session.pump());
        events
    };

    // Nobody's shortcut yet: a key like any other, for the window.
    let events = tap(&mut session, MUTE);
    let both = [(MUTE, KeyState::Pressed), (MUTE, KeyState::Released)];
    assert_eq!(keys(&events), both);

    // Answered with the keys as oriel writes them, whatever the case
    // and the order of the modifiers.
    let mut shell = Context::default();
    let told = bind_shortcut(
        &mut session,
        &mut shell,
        "oriel-desk:mute",
        &["xf86audiomute"],
    );
    assert_eq!(told["ok"], json!(["XF86AudioMute"]));
    let mut other = Context::default();
    let told = bind_shortcut(&mut session, &mut other, "another:x", &["shift+super+x"]);
    assert_eq!(told["ok"], json!(["Super+Shift+x"]));
    // One with no key is never told anything.
    let told = bind_shortcut(&mut session, &mut other, "another:mute", &[]);
    assert_eq!(told["ok"], json!([]));
    shortcuts_told(&mut session, &shell);
    shortcuts_told(&mut session, &other);
    let events = tap(&mut session, MUTE);
    let pressed = ["oriel-desk:mute pressed", "oriel-desk:mute released"];
    assert_eq!(shortcuts_told(&mut session, &shell), pressed);
    assert_eq!(shortcuts_told(&mut session, &other), [""; 0]);
    assert_eq!(keys(&events), []);
    // The other keys are as they were.
    let events = tap(&mut session, VOLUME_UP);
    assert_eq!(keys(&events).len(), 2);

    // With a modifier it is another key.
    session.state.keyboard_key(0, 42, true);
    session.pump();
    let events = tap(&mut session, MUTE);
    session.state.keyboard_key(0, 42, false);
    assert_eq!(shortcuts_told(&mut session, &shell), [""; 0]);
    assert_eq!(keys(&events), both);

    // No longer asked for while its key is down, it is still told that
    // the key came up; the window does not hear half a key either.
    session.state.keyboard_key(0, MUTE, true);
    session.pump();
    let request = r#"{"do": "unbind-shortcut", "shortcut": "oriel-desk:mute"}"#;
    answer(&mut session.state, request, &mut shell);
    session.state.keyboard_key(0, MUTE, false);
    assert_eq!(keys(&session.pump()), []);
    assert_eq!(shortcuts_told(&mut session, &shell), pressed);
    assert_eq!(keys(&tap(&mut session, MUTE)), both);
    let told = answer(&mut session.state, request, &mut shell);
    assert!(told.contains(r#""code":"not-found""#), "{told}");

    // Gone while its key is down, there is nobody to tell that it came
    // up; the window does not hear half a key either.
    bind_shortcut(
        &mut session,
        &mut shell,
        "oriel-desk:mute",
        &["XF86AudioMute"],
    );
    session.state.keyboard_key(0, MUTE, true);
    session.pump();
    drop(shell);
    session.pump();
    session.state.keyboard_key(0, MUTE, false);
    assert_eq!(keys(&session.pump()), []);
    assert_eq!(keys(&tap(&mut session, MUTE)), both);

    // The last connection to ask for a name has it, as a shell that
    // starts over asks before the one before it is gone; and when it
    // goes, the one before has it again.
    let mut shell = Context::default();
    bind_shortcut(
        &mut session,
        &mut shell,
        "oriel-desk:mute",
        &["XF86AudioMute"],
    );
    let mut again = Context::default();
    bind_shortcut(
        &mut session,
        &mut again,
        "oriel-desk:mute",
        &["XF86AudioMute"],
    );
    tap(&mut session, MUTE);
    assert_eq!(shortcuts_told(&mut session, &shell), [""; 0]);
    assert_eq!(shortcuts_told(&mut session, &again), pressed);
    drop(again);
    session.pump();
    tap(&mut session, MUTE);
    assert_eq!(shortcuts_told(&mut session, &shell), pressed);

    // The one before giving it up leaves it to the last.
    let mut again = Context::default();
    bind_shortcut(
        &mut session,
        &mut again,
        "oriel-desk:mute",
        &["XF86AudioMute"],
    );
    answer(&mut session.state, request, &mut shell);
    tap(&mut session, MUTE);
    assert_eq!(shortcuts_told(&mut session, &shell), [""; 0]);
    assert_eq!(shortcuts_told(&mut session, &again), pressed);

    // A key is the last shortcut's that asked for it, while that is
    // there; then it is the one's before again.
    bind_shortcut(&mut session, &mut other, "another:mute", &["XF86AudioMute"]);
    tap(&mut session, MUTE);
    let other_pressed = ["another:mute pressed", "another:mute released"];
    assert_eq!(shortcuts_told(&mut session, &other), other_pressed);
    assert_eq!(shortcuts_told(&mut session, &again), [""; 0]);
    drop(other);
    session.pump();
    tap(&mut session, MUTE);
    assert_eq!(shortcuts_told(&mut session, &again), pressed);

    // It is a program's, and its keys are keys.
    let mut other = Context::default();
    let told = bind_shortcut(&mut session, &mut other, "mute", &[]);
    assert_eq!(told["err"]["code"], "failed");
    let told = bind_shortcut(&mut session, &mut other, "a:b", &["Hyper+a"]);
    assert_eq!(told["err"]["code"], "failed");
    let told = bind_shortcut(&mut session, &mut other, "a:b", &["NoSuchKey"]);
    assert_eq!(told["err"]["code"], "failed");

    // What the compositor keeps for itself no program has: the way to
    // another console, out, between the windows, and (Alt being the main
    // modifier here, as when nested) to the workspaces.
    for keys in [
        "Ctrl+Alt+F2",
        "Ctrl+Alt+BackSpace",
        "Alt+Tab",
        "Alt+F4",
        "Alt+1",
        "Alt+Up",
    ] {
        let told = bind_shortcut(&mut session, &mut other, "a:b", &["F8", keys]);
        assert_eq!(told["err"]["code"], "failed", "{keys}");
    }
    // A key that types is for typing, by itself or with Shift; one that
    // types nothing, or with Ctrl, Alt or Super, may be a shortcut.
    for keys in ["a", "Shift+a", "space", "Return", "1", "Shift"] {
        let told = bind_shortcut(&mut session, &mut other, "a:b", &[keys]);
        assert_eq!(told["err"]["code"], "failed", "{keys}");
    }
    let keys = [
        "F9",
        "Shift+F9",
        "Print",
        "XF86AudioPlay",
        "Ctrl+a",
        "Super",
        "Super+a",
    ];
    let told = bind_shortcut(&mut session, &mut other, "a:b", &keys);
    let written = [
        "F9",
        "Shift+F9",
        "Print",
        "XF86AudioPlay",
        "Ctrl+a",
        "Super",
        "Super+a",
    ];
    assert_eq!(told["ok"], json!(written));

    // With Alt the main modifier, Super with a number is nobody's.
    let told = bind_shortcut(&mut session, &mut other, "a:b", &["Super+1"]);
    assert_eq!(told["ok"], json!(["Super+1"]));
}

#[test]
fn modifiers_let_go_with_nothing_done_in_between_are_a_shortcut_by_themselves() {
    const SUPER: u32 = 125;
    const SPACE: u32 = 57;
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    session.open_window(400, 300);
    let mut shell = Context::default();
    bind_shortcut(&mut session, &mut shell, "oriel-desk:overview", &["Super"]);
    shortcuts_told(&mut session, &shell);

    // Nothing is told while the key is down: what it is for is known
    // when it comes up. The window has it as it has any other key.
    session.state.keyboard_key(0, SUPER, true);
    let down = session.pump();
    assert_eq!(shortcuts_told(&mut session, &shell), [""; 0]);
    assert_eq!(keys(&down), [(SUPER, KeyState::Pressed)]);
    session.state.keyboard_key(0, SUPER, false);
    let up = session.pump();
    let tapped = [
        "oriel-desk:overview pressed",
        "oriel-desk:overview released",
    ];
    assert_eq!(shortcuts_told(&mut session, &shell), tapped);
    assert_eq!(keys(&up), [(SUPER, KeyState::Released)]);

    // Held for another key, or for a button, it was not by itself.
    session.state.keyboard_key(0, SUPER, true);
    session.state.keyboard_key(0, SPACE, true);
    session.state.keyboard_key(0, SPACE, false);
    session.state.keyboard_key(0, SUPER, false);
    assert_eq!(shortcuts_told(&mut session, &shell), [""; 0]);
    session.state.keyboard_key(0, SUPER, true);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    session.state.keyboard_key(0, SUPER, false);
    assert_eq!(shortcuts_told(&mut session, &shell), [""; 0]);

    // With another modifier it is another shortcut, which nothing has.
    session.state.keyboard_key(0, SUPER, true);
    session.state.keyboard_key(0, 42, true);
    session.state.keyboard_key(0, 42, false);
    session.state.keyboard_key(0, SUPER, false);
    assert_eq!(shortcuts_told(&mut session, &shell), [""; 0]);
}

/// What the compositor's own socket answers a request on a connection.
fn asked(session: &mut Session, on: &mut Context, request: Value) -> Value {
    serde_json::from_str(&answer(&mut session.state, &request.to_string(), on)).unwrap()
}

/// Keys pressed one after the other and let go of in reverse.
fn together(session: &mut Session, codes: &[u32]) -> Vec<(u32, KeyState)> {
    let mut events = Vec::new();
    for (codes, pressed) in [
        (codes.to_vec(), true),
        (codes.iter().rev().copied().collect(), false),
    ] {
        for code in codes {
            session.state.keyboard_key(0, code, pressed);
            events.extend(session.pump());
        }
    }
    keys(&events)
}

#[test]
fn a_shortcut_is_on_the_keys_the_user_chose_whatever_its_program_asks_for() {
    const SUPER: u32 = 125;
    const V: u32 = 47;
    const C: u32 = 46;
    let mut session = Session::new();
    let mut shell = Context::default();
    let mut other = Context::default();
    bind_shortcut(&mut session, &mut shell, "desk:history", &["Super+v"]);
    bind_shortcut(&mut session, &mut shell, "desk:colour", &["Super+c"]);
    let told = |session: &mut Session, shell: &Context| {
        shortcuts_told(session, shell)
            .iter()
            .filter_map(|told| told.strip_suffix(" pressed").map(str::to_string))
            .collect::<Vec<_>>()
    };
    let set = |session: &mut Session, shortcuts: Value| {
        let request = json!({ "do": "set-shortcuts", "shortcuts": shortcuts });
        asked(session, &mut Context::default(), request)
    };
    told(&mut session, &shell);

    // Its own keys do nothing for it any more; those of another shortcut
    // are its, though that asks for them again.
    let done = set(&mut session, json!({ "desk:history": ["super+C"] }));
    assert!(done.get("ok").is_some(), "{done}");
    bind_shortcut(&mut session, &mut shell, "desk:colour", &["Super+c"]);
    together(&mut session, &[SUPER, V]);
    assert_eq!(told(&mut session, &shell), [""; 0]);
    together(&mut session, &[SUPER, C]);
    assert_eq!(told(&mut session, &shell), ["desk:history"]);

    // A program that asks again is answered with the keys it is on, and
    // one whose key the user gave another that it is on none.
    let again = bind_shortcut(&mut session, &mut shell, "desk:history", &["Super+v"]);
    assert_eq!(again["ok"], json!(["Super+c"]));
    let again = bind_shortcut(&mut session, &mut shell, "desk:colour", &["Super+c"]);
    assert_eq!(again["ok"], json!([]));

    // On no key, and then on its program's own again.
    set(&mut session, json!({ "desk:history": [] }));
    for (code, whose) in [(V, None), (C, Some("desk:colour"))] {
        together(&mut session, &[SUPER, code]);
        assert_eq!(
            told(&mut session, &shell),
            whose.into_iter().collect::<Vec<_>>()
        );
    }
    set(&mut session, json!({}));
    together(&mut session, &[SUPER, V]);
    assert_eq!(told(&mut session, &shell), ["desk:history"]);

    // One that yields has not the key of another, asked for before or
    // after it, unless the user chose it for it.
    let request = json!({
        "do": "bind-shortcut", "shortcut": "app:x", "keys": ["Super+v", "Super+F5"],
        "title": "Say X", "yields": true,
    });
    let answered = asked(&mut session, &mut other, request);
    assert_eq!(answered["ok"], json!(["Super+F5"]));
    together(&mut session, &[SUPER, V]);
    assert_eq!(told(&mut session, &shell), ["desk:history"]);
    assert_eq!(told(&mut session, &other), [""; 0]);
    set(&mut session, json!({ "app:x": ["Super+v"] }));
    together(&mut session, &[SUPER, V]);
    assert_eq!(told(&mut session, &other), ["app:x"]);
    assert_eq!(told(&mut session, &shell), [""; 0]);

    // All of it is told of, with what is chosen for one that is not
    // there.
    let chosen = json!({ "app:x": ["Super+v"], "gone:y": ["F7"] });
    set(&mut session, chosen);
    let all = asked(&mut session, &mut other, json!({ "do": "shortcuts" }));
    let expected = json!([
        {
            "shortcut": "app:x", "title": "Say X", "keys": ["Super+v"], "lost": [],
            "chose": true, "asked": ["Super+v", "Super+F5"],
        },
        {
            "shortcut": "desk:colour", "title": null, "keys": ["Super+c"], "lost": [],
            "chose": false, "asked": ["Super+c"],
        },
        {
            "shortcut": "desk:history", "title": null, "keys": ["Super+v"],
            "lost": ["Super+v"], "chose": false, "asked": ["Super+v"],
        },
        {
            "shortcut": "gone:y", "title": null, "keys": ["F7"], "lost": [],
            "chose": true, "asked": null,
        },
    ]);
    assert_eq!(all["ok"], expected);

    // What no program may have the user cannot give one either; the
    // others are on the keys chosen all the same.
    for (name, keys) in [
        ("desk:history", "a"),
        ("desk:history", "Alt+Tab"),
        ("desk:history", "Super+NoSuchKey"),
        ("history", "F6"),
    ] {
        set(&mut session, json!({}));
        let refused = set(&mut session, json!({ name: [keys], "desk:colour": ["F8"] }));
        assert_eq!(refused["err"]["code"], "failed", "{keys}");
        let all = asked(&mut session, &mut other, json!({ "do": "shortcuts" }));
        let chosen = all["ok"].as_array().unwrap().iter();
        let chosen: Vec<_> = chosen.filter(|one| one["chose"] == true).collect();
        assert_eq!(chosen.len(), 1, "{keys}");
        assert_eq!(chosen[0]["keys"], json!(["F8"]));
    }
}

#[test]
fn those_that_listen_are_told_that_shortcuts_changed() {
    let mut session = Session::new();
    let mut settings = Context::default();
    asked(&mut session, &mut settings, json!({ "do": "subscribe" }));
    let changed = |session: &mut Session, of: &Context| {
        let told = heard(session, of.events.as_ref().unwrap());
        told.iter()
            .filter(|event| event["event"] == "shortcuts")
            .count()
    };
    assert_eq!(changed(&mut session, &settings), 0);
    let mut shell = Context::default();
    bind_shortcut(&mut session, &mut shell, "desk:history", &["Super+v"]);
    assert_eq!(changed(&mut session, &settings), 1);
    // Asked for again as it was, nothing changed.
    bind_shortcut(&mut session, &mut shell, "desk:history", &["Super+v"]);
    assert_eq!(changed(&mut session, &settings), 0);
    let request = json!({ "do": "set-shortcuts", "shortcuts": { "desk:history": [] } });
    asked(&mut session, &mut settings, request);
    assert_eq!(changed(&mut session, &settings), 1);
    drop(shell);
    assert_eq!(changed(&mut session, &settings), 1);
}

#[test]
fn keys_that_are_read_are_told_and_do_nothing_else() {
    const ESCAPE: u32 = 1;
    const ONE: u32 = 2;
    const TAB: u32 = 15;
    const SHIFT: u32 = 42;
    const V: u32 = 47;
    const ALT: u32 = 56;
    const SUPER: u32 = 125;
    let mut session = Session::new();
    session.state.main_is_alt(false);
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    session.open_window(400, 300);
    let mut shell = Context::default();
    bind_shortcut(&mut session, &mut shell, "desk:history", &["Super+v"]);
    bind_shortcut(&mut session, &mut shell, "desk:overview", &["Super"]);
    shortcuts_told(&mut session, &shell);

    let mut settings = Context::default();
    let read = |session: &mut Session, on: &mut Context| {
        let answered = asked(session, on, json!({ "do": "read-keys" }));
        assert!(answered.get("ok").is_some(), "{answered}");
    };
    let told = |session: &mut Session, of: &Context| {
        let told = heard(session, of.events.as_ref().unwrap());
        let keys = told.into_iter().filter(|event| event["event"] == "keys");
        keys.map(|event| (event["keys"].clone(), event["refused"].clone()))
            .collect::<Vec<_>>()
    };
    let none = Value::Null;
    // With Shift it is still the key that is pressed, not what it types;
    // what the compositor keeps or what is typed with is read too, and
    // said to be no shortcut.
    for (codes, keys, refused) in [
        (&[SUPER, V][..], "Super+v", none.clone()),
        (&[SUPER, SHIFT, ONE], "Super+Shift+1", json!("taken")),
        (&[ALT, TAB], "Alt+Tab", json!("taken")),
        (&[SHIFT, V], "Shift+v", json!("typing")),
        (&[ESCAPE], "Escape", json!("typing")),
        (&[SUPER], "Super", none.clone()),
    ] {
        read(&mut session, &mut settings);
        let window = together(&mut session, codes);
        assert_eq!(told(&mut session, &settings), [(json!(keys), refused)]);
        assert_eq!(shortcuts_told(&mut session, &shell), [""; 0], "{keys}");
        // The window has the modifiers as always, and not the key.
        let last = *codes.last().unwrap();
        let has_last = window.iter().any(|(code, _)| *code == last);
        assert_eq!(has_last, last == SUPER, "{keys}");
    }
    assert!(session.state.wm.active_workspace() == 0 && !session.state.switcher_open());

    // Only once: then they are what they were.
    together(&mut session, &[SUPER, V]);
    assert_eq!(shortcuts_told(&mut session, &shell).len(), 2);
    assert_eq!(told(&mut session, &settings), []);

    // Another that asks has them read instead, and one that is gone has
    // nothing read any more.
    read(&mut session, &mut settings);
    let mut other = Context::default();
    read(&mut session, &mut other);
    assert_eq!(
        told(&mut session, &settings),
        [(none.clone(), none.clone())]
    );
    drop(other);
    session.pump();
    together(&mut session, &[SUPER, V]);
    assert_eq!(shortcuts_told(&mut session, &shell).len(), 2);

    // The user goes on to another window, whose keys are its own.
    read(&mut session, &mut settings);
    session.open_window(200, 100);
    assert_eq!(
        told(&mut session, &settings),
        [(none.clone(), none.clone())]
    );

    // Nor is what is typed into a lock.
    read(&mut session, &mut settings);
    session.lock();
    assert_eq!(told(&mut session, &settings), [(none.clone(), none)]);
    let refused = asked(&mut session, &mut settings, json!({ "do": "read-keys" }));
    assert_eq!(refused["err"]["code"], "failed");
}

#[test]
fn three_fingers_swiping_sideways_turn_to_the_workspace_beside() {
    let mut session = Session::new();
    let state = &mut session.state;
    let swipe = |state: &mut oriel::state::State, fingers, moves: &[(f64, f64)], cancelled| {
        state.pointer_gesture(Gesture::Begin(GestureKind::Swipe, fingers));
        for &(dx, dy) in moves {
            state.pointer_gesture(swiped(dx, dy));
        }
        state.pointer_gesture(Gesture::End(cancelled));
        state.wm.active_workspace()
    };
    // Going left shows the workspace after, going right the one before.
    assert_eq!(swipe(state, 3, &[(-200.0, 10.0), (-200.0, 0.0)], false), 1);
    assert_eq!(swipe(state, 3, &[(-400.0, 0.0)], false), 2);
    assert_eq!(swipe(state, 3, &[(400.0, 0.0)], false), 1);
    // Not far enough, more up than sideways, called off, or with
    // another number of fingers, a swipe does not turn. More up than
    // sideways opens the overview instead, which is closed again here.
    assert_eq!(swipe(state, 3, &[(-100.0, 0.0)], false), 1);
    assert_eq!(swipe(state, 3, &[(-400.0, -500.0)], false), 1);
    let screen = state.wm.current().id;
    assert!(state.overview_open(screen));
    state.toggle_overview(Some(false));
    std::thread::sleep(std::time::Duration::from_millis(600));
    state.prepare_scene();
    assert_eq!(swipe(state, 3, &[(-400.0, 0.0)], true), 1);
    assert_eq!(swipe(state, 4, &[(-400.0, 0.0)], false), 1);
    // There is nothing past either end.
    assert_eq!(swipe(state, 3, &[(400.0, 0.0)], false), 0);
    assert_eq!(swipe(state, 3, &[(400.0, 0.0)], false), 0);
    state.show_workspace(3);
    assert_eq!(swipe(state, 3, &[(-400.0, 0.0)], false), 3);
}

#[test]
fn a_screen_three_fingers_let_go_of_turns_on_from_where_they_left_it() {
    let mut session = Session::new();
    session.open_window(200, 100);
    // Shown without a turn, so that none is going on.
    session.state.wm.switch_workspace(1);
    session.open_window(300, 150);
    let drawn = |state: &oriel::state::State| {
        let rects = state.scene().0.into_iter().map(|element| element.rect);
        let mut rects: Vec<_> = rects.map(|r| (r.x, r.y, r.w, r.h)).collect();
        rects.sort();
        rects
    };
    // Pulled towards the first workspace, which there is nothing
    // before, and let go of: nothing jumps back to where a turn begins.
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Swipe, 3));
    session.state.pointer_gesture(swiped(600.0, 0.0));
    let held = drawn(&session.state);
    session.state.pointer_gesture(Gesture::End(false));
    assert_eq!(session.state.wm.active_workspace(), 0);
    assert_eq!(drawn(&session.state), held);
}

/// What a client heard of gestures on a touchpad, in short: the kind,
/// then what of it, with the surface a beginning was over.
fn gestures_heard(events: Vec<Event>, surfaces: &[(&WlSurface, &str)]) -> Vec<String> {
    let named = |surface: &WlSurface| {
        let found = surfaces
            .iter()
            .find(|(known, _)| known.id() == surface.id());
        found.map_or("?", |(_, name)| name)
    };
    let end = |cancelled: i32| ["end", "cancelled"][usize::from(cancelled != 0)].to_string();
    let heard = events.into_iter().filter_map(|event| match event {
        Event::Gesture(GestureEvent::ZwpPointerGestureSwipeV1(_, event)) => Some(match event {
            swipe_gesture::Event::Begin {
                surface, fingers, ..
            } => {
                format!("swipe begin {} {fingers}", named(&surface))
            }
            swipe_gesture::Event::Update { dx, dy, .. } => {
                format!("swipe {},{}", dx.to_f64(), dy.to_f64())
            }
            swipe_gesture::Event::End { cancelled, .. } => format!("swipe {}", end(cancelled)),
        }),
        Event::Gesture(GestureEvent::ZwpPointerGesturePinchV1(_, event)) => Some(match event {
            pinch_gesture::Event::Begin {
                surface, fingers, ..
            } => {
                format!("pinch begin {} {fingers}", named(&surface))
            }
            pinch_gesture::Event::Update {
                dx,
                dy,
                scale,
                rotation,
                ..
            } => format!(
                "pinch {},{} x{} {}deg",
                dx.to_f64(),
                dy.to_f64(),
                scale.to_f64(),
                rotation.to_f64()
            ),
            pinch_gesture::Event::End { cancelled, .. } => format!("pinch {}", end(cancelled)),
        }),
        Event::Gesture(GestureEvent::ZwpPointerGestureHoldV1(_, event)) => Some(match event {
            hold_gesture::Event::Begin {
                surface, fingers, ..
            } => {
                format!("hold begin {} {fingers}", named(&surface))
            }
            hold_gesture::Event::End { cancelled, .. } => format!("hold {}", end(cancelled)),
        }),
        _ => None,
    });
    heard.collect()
}

#[test]
fn gestures_on_a_touchpad_go_to_the_surface_the_pointer_is_on_as_they_begin() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let pointer = seat.get_pointer();
    let gestures: ZwpPointerGesturesV1 = session.bind(3);
    let _swipe = gestures.get_swipe_gesture(&pointer);
    let pinch = gestures.get_pinch_gesture(&pointer);
    let _hold = gestures.get_hold_gesture(&pointer);
    let window = session.open_window(400, 300);
    let surfaces = [(&window.surface, "window")];
    let pinched = |scale, rotation| {
        Gesture::Update(GestureMotion {
            moved: (2.0, -1.0),
            unaccelerated: (1.0, -0.5),
            scale,
            rotation,
        })
    };

    // Nothing under the pointer, nobody hears of them.
    session.state.pointer_motion(0, 1000.0, 700.0);
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Pinch, 2));
    session.state.pointer_gesture(pinched(1.5, 0.0));
    session.state.pointer_gesture(Gesture::End(false));
    assert!(gestures_heard(session.pump(), &surfaces).is_empty());

    // Over the window, two fingers pinching are told of as they go, by
    // how far the pointer would have moved, until they are lifted; the
    // pointer going elsewhere meanwhile changes nothing.
    session.state.pointer_motion(0, 100.0, 100.0);
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Pinch, 2));
    session.state.pointer_gesture(pinched(1.5, 10.0));
    session.state.pointer_motion(0, 1000.0, 700.0);
    session.state.pointer_gesture(pinched(2.0, -5.0));
    session.state.pointer_gesture(Gesture::End(false));
    assert_eq!(
        gestures_heard(session.pump(), &surfaces),
        [
            "pinch begin window 2",
            "pinch 2,-1 x1.5 10deg",
            "pinch 2,-1 x2 -5deg",
            "pinch end"
        ]
    );

    // Fingers resting, then moving off together: the rest counts for
    // nothing, and a swipe of four fingers is the window's.
    session.state.pointer_motion(0, 100.0, 100.0);
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Hold, 4));
    session.state.pointer_gesture(Gesture::End(true));
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Swipe, 4));
    session.state.pointer_gesture(swiped(-30.0, 0.0));
    session.state.pointer_gesture(Gesture::End(false));
    assert_eq!(
        gestures_heard(session.pump(), &surfaces),
        [
            "hold begin window 4",
            "hold cancelled",
            "swipe begin window 4",
            "swipe -30,0",
            "swipe end"
        ]
    );

    // A client that let go of the object for one kind hears no more of it.
    pinch.destroy();
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Pinch, 2));
    session.state.pointer_gesture(pinched(1.5, 0.0));
    session.state.pointer_gesture(Gesture::End(false));
    assert!(gestures_heard(session.pump(), &surfaces).is_empty());

    // Three fingers swiping are the desktop's own: they turn to the
    // workspace beside, and the window hears nothing of them.
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Swipe, 3));
    session.state.pointer_gesture(swiped(-400.0, 0.0));
    session.state.pointer_gesture(Gesture::End(false));
    assert!(gestures_heard(session.pump(), &surfaces).is_empty());
    assert_eq!(session.state.wm.active_workspace(), 1);
    assert_eq!(session.protocol_error(), None);
}
