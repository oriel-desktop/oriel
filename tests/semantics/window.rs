//! Windows: how they come, are placed, sized and go, and what is done about
//! a program that does not answer.

use protocols::tearing_control_v1::client::WpTearingControlManagerV1;
use protocols::tearing_control_v1::wp_tearing_control_manager_v1;
use protocols::tearing_control_v1::wp_tearing_control_v1::PresentationHint;
use protocols::wayland::client::{
    Event as WaylandEvent, WlCompositor, WlKeyboard, WlPointer, WlSeat, WlSubcompositor, wl_pointer,
};
use protocols::wayland::wl_keyboard::KeyState;
use protocols::wayland::wl_shm::Format;
use protocols::wlr_layer_shell_v1::zwlr_layer_shell_v1::Layer;
use protocols::wlr_layer_shell_v1::zwlr_layer_surface_v1::Anchor as Edge;
use protocols::xdg_dialog_v1::client::XdgWmDialogV1;
use protocols::xdg_dialog_v1::xdg_wm_dialog_v1;
use protocols::xdg_foreign_v1::client::{
    Event as ForeignV1Event, ZxdgExporterV1, ZxdgImporterV1, zxdg_exported_v1, zxdg_imported_v1,
};
use protocols::xdg_foreign_v2::client::{
    Event as ForeignEvent, ZxdgExporterV2, ZxdgImporterV2, zxdg_exported_v2, zxdg_imported_v2,
};
use protocols::xdg_foreign_v2::zxdg_exporter_v2;
use protocols::xdg_shell::client::{
    Event as XdgEvent, XdgWmBase, xdg_popup, xdg_surface, xdg_wm_base,
};
use protocols::xdg_shell::xdg_positioner::{Anchor, Gravity};

use oriel::effect::{self, Chosen};
use oriel::geometry::{Point, Rect};
use oriel::input::{BUTTON_LEFT, BUTTON_RIGHT, Grab};
use oriel::scene::transition::Clock;
use oriel::state::DEFAULT_SIZE;
use oriel::wm::{Mode, Place, Side};

use crate::harness::*;
use crate::layer::ACROSS;

#[test]
fn the_limits_of_a_window_s_size_change_when_it_is_committed() {
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let limits = |session: &Session| {
        let toplevel = session.state.toplevels().next().unwrap();
        (
            toplevel.min.w,
            toplevel.min.h,
            toplevel.max.w,
            toplevel.max.h,
        )
    };
    window.toplevel.set_min_size(100, 50);
    window.toplevel.set_max_size(800, 600);
    session.pump();
    assert_eq!(limits(&session), (0, 0, 0, 0));
    window.surface.commit();
    session.pump();
    assert_eq!(limits(&session), (100, 50, 800, 600));
}

#[test]
fn a_window_that_sets_no_geometry_takes_in_its_subsurfaces() {
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let compositor: WlCompositor = session.bind(6);
    let subcompositor: WlSubcompositor = session.bind(1);
    let frame = session.frames()[0];
    // Where the window's own surface is, against its frame.
    let surface_at = |session: &Session| {
        let toplevel = session.state.toplevels().next().unwrap();
        let origin = session.state.xdg_surface_origin(&toplevel.xdg).unwrap();
        let frame = session.frames()[0];
        Point::new(origin.x - frame.x, origin.y - frame.y)
    };
    assert_eq!(surface_at(&session), Point::new(0, 0));

    // Sticking out past the left and top edges.
    let child = compositor.create_surface();
    let sub = subcompositor.get_subsurface(&child, &window.surface);
    sub.set_position(-40, -30);
    session.draw(&child, 100, 50);
    window.surface.commit();
    session.pump();
    let grown = session.frames()[0];
    assert_eq!((grown.x, grown.y), (frame.x, frame.y));
    assert_eq!((grown.w, grown.h), (340, 230));
    assert_eq!(surface_at(&session), Point::new(40, 30));

    // A geometry the client sets is what counts from then on.
    window.xdg_surface.set_window_geometry(0, 0, 300, 200);
    window.surface.commit();
    session.pump();
    let set = session.frames()[0];
    assert_eq!((set.w, set.h), (300, 200));
    assert_eq!(surface_at(&session), Point::new(0, 0));
    assert_eq!(session.error, None);
}

#[test]
fn a_window_is_mapped_by_its_first_buffer_and_gets_the_focus() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let _toplevel = xdg_surface.get_toplevel();
    let events = session.pump();
    assert!(
        last_configure(&events).is_none(),
        "no configure before the first commit"
    );

    surface.commit();
    let events = session.pump();
    // The client is free to choose its size, and is not active yet.
    assert_eq!(last_toplevel_configure(&events), Some((0, 0, vec![])));
    assert!(session.state.wm.is_empty());

    xdg_surface.ack_configure(last_configure(&events).unwrap());
    session.draw(&surface, 300, 200);
    let events = session.pump();
    assert_eq!(session.error, None);
    // Where the cascade starts, some steps from the top left.
    assert_eq!(session.frames(), [Rect::new(160, 160, 300, 200)]);
    let (.., states) = last_toplevel_configure(&events).unwrap();
    assert_eq!(states, [ACTIVATED]);
}

#[test]
fn a_program_s_window_opens_again_where_its_last_one_was() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let open = |session: &mut Session, app_id: &str| {
        let surface = compositor.create_surface();
        let xdg_surface = wm_base.get_xdg_surface(&surface);
        let toplevel = xdg_surface.get_toplevel();
        toplevel.set_app_id(app_id);
        surface.commit();
        let serial = last_configure(&session.pump()).unwrap();
        xdg_surface.ack_configure(serial);
        session.draw(&surface, 300, 200);
        session.pump();
        Window {
            surface,
            xdg_surface,
            toplevel,
        }
    };
    let close = |session: &mut Session, window: Window| {
        window.toplevel.destroy();
        window.xdg_surface.destroy();
        window.surface.destroy();
        session.pump();
    };

    let first = open(&mut session, "org.example.tray");
    let id = session.state.wm.focused().unwrap();
    let moved = Rect::new(400, 250, 300, 200);
    session.state.wm.set_rect(id, moved);
    close(&mut session, first);

    // Another program in between is placed as any new window.
    let other = open(&mut session, "org.example.other");
    assert_ne!(session.frames()[0], moved);
    let again = open(&mut session, "org.example.tray");
    assert_eq!(session.frames()[0], moved);
    // A second window of it beside the first would hide that one.
    let second = open(&mut session, "org.example.tray");
    assert_ne!(session.frames()[0], moved);
    for window in [other, again, second] {
        close(&mut session, window);
    }
}

#[test]
fn a_program_s_window_that_opens_maximized_goes_back_to_its_last_one_s_size() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let open = |session: &mut Session, maximized: bool| {
        let surface = compositor.create_surface();
        let xdg_surface = wm_base.get_xdg_surface(&surface);
        let toplevel = xdg_surface.get_toplevel();
        toplevel.set_app_id("org.example.terminal");
        if maximized {
            toplevel.set_maximized();
        }
        surface.commit();
        let events = session.pump();
        let (width, height, _) = last_toplevel_configure(&events).unwrap();
        xdg_surface.ack_configure(last_configure(&events).unwrap());
        let (width, height) = if maximized {
            (width, height)
        } else {
            (300, 200)
        };
        session.draw(&surface, width, height);
        session.pump();
        Window {
            surface,
            xdg_surface,
            toplevel,
        }
    };

    // As kitty does: closed while maximized, it opens maximized again.
    let first = open(&mut session, false);
    let id = session.state.wm.focused().unwrap();
    session.state.wm.set_rect(id, Rect::new(100, 80, 500, 400));
    session.state.wm.set_mode(id, Mode::Maximized);
    first.toplevel.destroy();
    first.xdg_surface.destroy();
    first.surface.destroy();
    session.pump();

    let again = open(&mut session, true);
    again.toplevel.unset_maximized();
    let events = session.pump();
    let (width, height, states) = last_toplevel_configure(&events).unwrap();
    assert_eq!((width, height, states), (500, 400, vec![ACTIVATED]));
}

#[test]
fn maximizing_takes_effect_when_the_client_has_drawn_the_new_size() {
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    window.toplevel.set_maximized();
    let events = session.pump();
    let (width, height, states) = last_toplevel_configure(&events).unwrap();
    assert_eq!((width, height), (1280, 800));
    assert!(states.contains(&MAXIMIZED));
    // Until the client follows, the window is where it was.
    assert_eq!(session.frames(), [Rect::new(0, 0, 300, 200)]);

    window
        .xdg_surface
        .ack_configure(last_configure(&events).unwrap());
    session.draw(&window.surface, width, height);
    session.pump();
    assert_eq!(session.frames(), [Rect::new(0, 0, 1280, 800)]);
    assert_eq!(
        session.state.wm.visible().next().unwrap().mode,
        Mode::Maximized
    );

    window.toplevel.unset_maximized();
    let events = session.pump();
    let (width, height, states) = last_toplevel_configure(&events).unwrap();
    assert_eq!((width, height, states), (300, 200, vec![ACTIVATED]));
}

#[test]
fn leaving_fullscreen_goes_back_to_maximized_and_keeps_the_normal_size() {
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let follow = |session: &mut Session| {
        let events = session.pump();
        let (width, height, states) = last_toplevel_configure(&events).unwrap();
        window
            .xdg_surface
            .ack_configure(last_configure(&events).unwrap());
        session.draw(&window.surface, width, height);
        session.pump();
        (width, height, states)
    };
    window.toplevel.set_maximized();
    follow(&mut session);
    window.toplevel.set_fullscreen(None);
    follow(&mut session);

    // As Firefox leaves fullscreen.
    window.toplevel.unset_fullscreen();
    let (width, height, states) = follow(&mut session);
    assert_eq!((width, height), (1280, 800));
    assert!(states.contains(&MAXIMIZED));

    // As Chrome does: it says "maximized" again before it has drawn
    // the new size, which must not become the size to go back to.
    window.toplevel.set_fullscreen(None);
    follow(&mut session);
    window.toplevel.unset_fullscreen();
    window.toplevel.set_maximized();
    let (.., states) = follow(&mut session);
    assert!(states.contains(&MAXIMIZED));

    window.toplevel.unset_maximized();
    let (width, height, _) = follow(&mut session);
    assert_eq!((width, height), (300, 200));
}

#[test]
fn where_a_window_is_to_be_is_not_forgotten_for_what_it_is_told_next() {
    // Whether it answers only the last of what it is told, or each.
    for each in [false, true] {
        let mut session = Session::new();
        let window = session.open_window(300, 200);
        let id = session.state.wm.focused().unwrap();
        session.state.wm.move_to(id, Point::new(50, 60));
        let _other = session.open_window(300, 200);

        // It is told to fill the screen, and then that it has the focus,
        // which says nothing of where.
        session.state.set_window_mode(id, Mode::Maximized);
        let serials = session.pump().into_iter().filter_map(|event| match event {
            Event::Xdg(XdgEvent::XdgSurface(of, xdg_surface::Event::Configure { serial }))
                if of == window.xdg_surface =>
            {
                Some(serial)
            }
            _ => None,
        });
        let serials: Vec<u32> = serials.collect();
        assert_eq!(serials.len(), 2);
        for &serial in if each { &serials[..] } else { &serials[1..] } {
            window.xdg_surface.ack_configure(serial);
        }
        session.draw(&window.surface, 1280, 800);
        session.pump();
        let rect = session.state.wm.get(id).unwrap().rect;
        assert_eq!(rect, Rect::new(0, 0, 1280, 800));
    }
}

#[test]
fn a_minimized_window_that_is_maximized_comes_back_in_front() {
    let mut session = Session::new();
    let _first = session.open_window(300, 200);
    let first = session.state.wm.focused().unwrap();
    let _second = session.open_window(300, 200);
    session.state.minimize_window(first);
    session.pump();
    assert_eq!(session.state.wm.visible().count(), 1);

    session.state.set_window_mode(first, Mode::Maximized);
    session.pump();
    assert_eq!(session.state.wm.visible().count(), 2);
    assert_eq!(session.state.wm.focused(), Some(first));
    assert_eq!(session.state.wm.get(first).unwrap().mode, Mode::Maximized);
}

#[test]
fn a_window_let_go_at_an_edge_snaps_to_it_and_not_before() {
    const ALT: u32 = 56;
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let normal = Rect::new(0, 0, 300, 200);
    let mode = |session: &Session| session.state.wm.visible().next().unwrap().mode;

    // Dragged by its middle, with the modifier, to the left edge.
    let state = &mut session.state;
    state.keyboard_key(0, ALT, true);
    state.pointer_motion(0, 100.0, 50.0);
    state.pointer_button(0, BUTTON_LEFT, true);
    state.pointer_motion(0, 400.0, 400.0);
    assert!(state.snap().is_none());
    state.pointer_motion(0, 0.0, 400.0);
    assert!(state.snap().is_some());
    // Only a preview so far: the window is as large as it was.
    let events = session.pump();
    assert_eq!(last_toplevel_configure(&events), None);
    assert_eq!(session.frames()[0].size(), normal.size());
    assert_eq!(mode(&session), Mode::Normal);

    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert!(session.state.snap().is_none());
    let events = session.pump();
    let (width, height, states) = last_toplevel_configure(&events).unwrap();
    assert_eq!((width, height), (640, 800));
    assert!(states.contains(&TILED_LEFT) && !states.contains(&MAXIMIZED));
    window
        .xdg_surface
        .ack_configure(last_configure(&events).unwrap());
    session.draw(&window.surface, width, height);
    session.pump();
    let half = Rect::new(0, 0, 640, 800);
    assert_eq!(session.frames(), [half]);
    assert_eq!(mode(&session), Mode::Half(Side::Left));

    // Dragged away from there it is its old size again, and letting it
    // go in the middle of the output leaves it at that.
    // It glides there, as it glided to the edge, which is over by now.
    std::thread::sleep(session.state.clock.glide());
    session.pump();
    assert!(!session.state.animations.running());
    let state = &mut session.state;
    state.pointer_button(0, BUTTON_LEFT, true);
    state.pointer_motion(0, 400.0, 400.0);
    assert!(state.animations.running());
    let events = session.pump();
    let (width, height, _) = last_toplevel_configure(&events).unwrap();
    assert_eq!((width, height), (normal.w, normal.h));
    // The glide starts over from where it has got to when the window
    // has its old size, still held.
    std::thread::sleep(session.state.clock.glide());
    window
        .xdg_surface
        .ack_configure(last_configure(&events).unwrap());
    session.draw(&window.surface, width, height);
    session.pump();
    assert!(session.state.animations.running());
    assert_eq!(session.frames()[0].size(), normal.size());
    let state = &mut session.state;
    state.pointer_button(0, BUTTON_LEFT, false);
    state.keyboard_key(0, ALT, false);
    assert_eq!(mode(&session), Mode::Normal);
    assert_eq!(session.error, None);
}

#[test]
fn a_half_that_is_resized_is_a_normal_window_of_its_new_size() {
    const ALT: u32 = 56;
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let id = session.state.wm.visible().next().unwrap().id;
    // The client follows whatever it is asked for, as often as it is.
    let follow = |session: &mut Session| {
        let mut last = None;
        loop {
            let events = session.pump();
            let Some((width, height, states)) = last_toplevel_configure(&events) else {
                return last;
            };
            window
                .xdg_surface
                .ack_configure(last_configure(&events).unwrap());
            session.draw(&window.surface, width, height);
            last = Some(states);
        }
    };
    session.state.set_window_mode(id, Mode::Half(Side::Left));
    assert!(follow(&mut session).unwrap().contains(&TILED_LEFT));
    let half = Rect::new(0, 0, 640, 800);
    assert_eq!(session.frames(), [half]);

    // Its lower right corner is dragged, with the modifier.
    let state = &mut session.state;
    state.keyboard_key(0, ALT, true);
    state.pointer_motion(0, 500.0, 600.0);
    state.pointer_button(0, BUTTON_RIGHT, true);
    assert_eq!(state.wm.get(id).unwrap().mode, Mode::Normal);
    state.pointer_motion(0, 600.0, 500.0);
    let states = follow(&mut session).unwrap();
    assert!(!states.contains(&TILED_LEFT));
    let resized = Rect::new(0, 0, 740, 700);
    assert_eq!(session.frames(), [resized]);

    // Let go, it stays as it is: the size from before the half is gone.
    let state = &mut session.state;
    state.pointer_button(0, BUTTON_RIGHT, false);
    state.keyboard_key(0, ALT, false);
    follow(&mut session);
    assert_eq!(session.frames(), [resized]);
    let window = session.state.wm.get(id).unwrap();
    assert_eq!((window.mode, window.restore), (Mode::Normal, None));
    assert_eq!(session.error, None);
}

#[test]
fn the_arrow_keys_snap_the_focused_window_with_the_main_modifier() {
    const ALT: u32 = 56;
    const KEYS: [(&str, u32); 4] = [("up", 103), ("left", 105), ("right", 106), ("down", 108)];
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let mut press = |name: &str| {
        let code = KEYS.iter().find(|key| key.0 == name).unwrap().1;
        let state = &mut session.state;
        state.keyboard_key(0, ALT, true);
        state.keyboard_key(0, code, true);
        state.keyboard_key(0, code, false);
        state.keyboard_key(0, ALT, false);
        // The client follows whatever it is asked for.
        let events = session.pump();
        if let Some((width, height, _)) = last_toplevel_configure(&events) {
            window
                .xdg_surface
                .ack_configure(last_configure(&events).unwrap());
            let (width, height) = (width.max(300), height.max(200));
            session.draw(&window.surface, width, height);
            session.pump();
        }
        let shown = session.state.wm.visible().next().unwrap();
        (shown.mode, shown.rect)
    };
    let below = 800;
    let left = (Mode::Half(Side::Left), Rect::new(0, 0, 640, below));
    let right = (Mode::Half(Side::Right), Rect::new(640, 0, 640, below));
    let normal = (Mode::Normal, Rect::new(0, 0, 300, 200));
    assert_eq!(press("left"), left);
    assert_eq!(press("left"), left);
    // The way to the other half leads through the window's own size.
    assert_eq!(press("right"), normal);
    assert_eq!(press("right"), right);
    let whole = Rect::new(0, 0, 1280, below);
    assert_eq!(press("up"), (Mode::Maximized, whole));
    assert_eq!(press("left"), left);
    assert_eq!(press("right"), normal);
    // Down is a step at a time: out of filling the area or a half of it
    // to its own size, and from that out of sight.
    assert_eq!(press("up"), (Mode::Maximized, whole));
    assert_eq!(press("down"), normal);
    assert_eq!(press("left"), left);
    assert_eq!(press("down"), normal);
    let state = &mut session.state;
    state.keyboard_key(0, ALT, true);
    state.keyboard_key(0, 108, true);
    state.keyboard_key(0, 108, false);
    state.keyboard_key(0, ALT, false);
    assert!(state.wm.visible().next().is_none() && state.wm.focused().is_none());
}

#[test]
fn a_key_turns_to_the_next_workspace_and_around_and_shows_nothing_for_it() {
    const TAB: u32 = 15;
    const SHIFT: u32 = 42;
    const SUPER: u32 = 125;
    let mut session = Session::new();
    // As on a monitor, where the key that goes with the others is Super.
    session.state.main_is_alt(false);
    let seat: WlSeat = session.bind(7);
    let _keyboard: WlKeyboard = seat.get_keyboard();
    let _window = session.open_window(300, 200);
    session.pump();
    let tap = |session: &mut Session, key: u32| {
        session.state.keyboard_key(0, key, true);
        session.state.keyboard_key(0, key, false);
        session.state.wm.active_workspace()
    };
    let count = session.state.wm.workspace_count();
    assert_eq!((count, session.state.wm.active_workspace()), (4, 0));

    // Each press is one workspace on, and after the last comes the first.
    session.state.keyboard_key(0, SUPER, true);
    let turned: Vec<usize> = (0..count).map(|_| tap(&mut session, TAB)).collect();
    assert_eq!(turned, [1, 2, 3, 0]);
    // There is no list to choose from meanwhile, and the window is not
    // told of the key.
    assert!(!session.state.switcher_open());
    // With Shift it is the one before, and before the first the last.
    session.state.keyboard_key(0, SHIFT, true);
    assert_eq!(tap(&mut session, TAB), 3);
    assert_eq!(tap(&mut session, TAB), 2);
    session.state.keyboard_key(0, SHIFT, false);
    // With a digit it is the workspace of that number, if there is one:
    // the keys of the digits are numbered from 2, and here are four.
    assert_eq!(tap(&mut session, 2), 0);
    assert_eq!(tap(&mut session, 5), 3);
    assert_eq!(tap(&mut session, 10), 3);
    assert_eq!(tap(&mut session, 4), 2);
    session.state.keyboard_key(0, SUPER, false);
    assert_eq!(session.state.wm.active_workspace(), 2);
    let tab = |(key, _): &(u32, KeyState)| *key == TAB;
    assert!(!keys(&session.pump()).iter().any(tab));
    assert_eq!(session.error, None);
}

#[test]
fn a_popup_is_placed_by_its_positioner_and_kept_on_the_output() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let popup_at = |session: &mut Session, anchor_x: i32| {
        let positioner = wm_base.create_positioner();
        positioner.set_size(200, 100);
        positioner.set_anchor_rect(anchor_x, 50, 20, 20);
        positioner.set_anchor(Anchor::BottomLeft);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_constraint_adjustment(
            protocols::xdg_shell::xdg_positioner::ConstraintAdjustment::SLIDE_X,
        );
        let surface = compositor.create_surface();
        let xdg_surface = wm_base.get_xdg_surface(&surface);
        let _popup = xdg_surface.get_popup(Some(&window.xdg_surface), &positioner);
        surface.commit();
        let events = session.pump();
        let configure = events.iter().find_map(|event| match event {
            Event::Xdg(XdgEvent::XdgPopup(_, xdg_popup::Event::Configure { x, y, .. })) => {
                Some((*x, *y))
            }
            _ => None,
        });
        configure.expect("a popup configure")
    };
    // Hanging below the anchor rectangle, starting at its left edge.
    assert_eq!(popup_at(&mut session, 10), (10, 70));
    // Too far right for the output: slid back until it fits.
    assert_eq!(popup_at(&mut session, 1200), (1080, 70));
    assert_eq!(session.error, None);
}

#[test]
fn a_popup_behind_another_window_is_not_reached_through_it() {
    let mut session = Session::new();
    let back = session.open_window(400, 300);
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let positioner = wm_base.create_positioner();
    positioner.set_size(100, 100);
    positioner.set_anchor_rect(100, 100, 1, 1);
    positioner.set_anchor(Anchor::TopLeft);
    positioner.set_gravity(Gravity::BottomRight);
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let _popup = xdg_surface.get_popup(Some(&back.xdg_surface), &positioner);
    surface.commit();
    let serial = last_configure(&session.pump()).expect("a popup configure");
    xdg_surface.ack_configure(serial);
    session.draw(&surface, 100, 100);
    session.pump();
    let shown = session.shown();
    let popup = shown.iter().find(|rect| rect.w == 100).expect("the popup");
    let (x, y) = (popup.x + 50, popup.y + 50);
    let on = |session: &Session, surface: &protocols::wayland::client::WlSurface| {
        let hit = session.state.hit_test(x, y);
        matches!(hit, oriel::input::Hit::Surface { surface: at, .. } if at.id() == surface.id())
    };
    assert!(on(&session, &surface));
    // Another window in front of both: the popup is drawn behind it,
    // with its own window, and is no more pressed there than seen.
    let front = session.open_window(400, 300);
    assert!(on(&session, &front.surface));
    assert_eq!(session.error, None);
}

#[test]
fn a_popup_is_cut_down_and_moves_along_as_its_client_asks() {
    use protocols::xdg_shell::xdg_positioner::ConstraintAdjustment as Adjust;

    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let corner = session.frames()[0];
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let configured = |events: &[Event]| {
        let configure = |event: &Event| match event {
            Event::Xdg(XdgEvent::XdgPopup(_, xdg_popup::Event::Configure { x, width, .. })) => {
                Some((*x, *width))
            }
            _ => None,
        };
        events.iter().rev().find_map(configure)
    };
    let open = |session: &mut Session, x: i32, adjust: Adjust, reactive: bool| {
        let positioner = wm_base.create_positioner();
        positioner.set_size(200, 100);
        positioner.set_anchor_rect(x, 50, 1, 1);
        positioner.set_anchor(Anchor::TopLeft);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_constraint_adjustment(adjust);
        if reactive {
            positioner.set_reactive();
        }
        let surface = compositor.create_surface();
        let xdg_surface = wm_base.get_xdg_surface(&surface);
        let popup = xdg_surface.get_popup(Some(&window.xdg_surface), &positioner);
        surface.commit();
        let events = session.pump();
        (popup, configured(&events).expect("a popup configure"))
    };

    // Reaching past the left edge of the output by 50: only what is on
    // it is left.
    let left = -corner.x - 50;
    let (_popup, placed) = open(&mut session, left, Adjust::RESIZE_X, false);
    assert_eq!(placed, (-corner.x, 150));

    // One that slides and is reactive slides anew when the window moves.
    let (_popup, placed) = open(&mut session, left, Adjust::SLIDE_X, true);
    assert_eq!(placed, (-corner.x, 200));
    let id = session.state.wm.focused().unwrap();
    session
        .state
        .wm
        .move_to(id, Point::new(corner.x + 30, corner.y));
    let events = session.pump();
    assert_eq!(configured(&events), Some((-corner.x - 30, 200)));

    assert_eq!(session.error, None);
}

#[test]
fn a_disconnect_removes_everything_the_client_created() {
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let compositor: WlCompositor = session.bind(6);
    compositor.create_region();
    window.surface.frame();
    session.pump();
    assert_eq!(session.state.wm.len(), 1);
    session
        .server
        .remove_client(&session.peer, &mut session.state);
    assert!(session.state.surfaces().next().is_none());
    assert!(session.state.regions_are_gone());
    assert!(session.state.toplevels().next().is_none());
    assert!(session.state.wm.is_empty() && session.state.windows_are_gone());
}

#[test]
fn a_program_that_does_not_answer_is_noticed_and_can_be_waited_for() {
    use std::time::{Duration, Instant};
    let mut session = Session::new();
    session.open_window(400, 300);
    let window = session.state.wm.focused().unwrap();
    let later = || Instant::now() + Duration::from_secs(60);

    // It was asked when its window got the focus, and has time to answer.
    assert!(session.state.ping_deadline().is_some());
    assert_eq!(session.state.hung_window(), None);
    session.state.wake_pings(later());
    assert_eq!(session.state.hung_window(), Some(window));
    assert_eq!(session.state.ping_deadline(), None);

    // The user waits: it is asked again when they next turn to it.
    session.state.wait_for_hung();
    assert_eq!(session.state.hung_window(), None);
    let asked = |events: Vec<Event>| {
        let ping = |event| match event {
            Event::Xdg(XdgEvent::XdgWmBase(base, xdg_wm_base::Event::Ping { serial })) => {
                Some((base, serial))
            }
            _ => None,
        };
        events.into_iter().find_map(ping)
    };
    session.state.pointer_motion(0, 100.0, 50.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    let (base, serial) = asked(session.pump()).expect("a ping");
    session.state.wake_pings(later());
    assert_eq!(session.state.hung_window(), Some(window));

    // An answer to something else is none; a late one still counts.
    base.pong(serial.wrapping_add(1));
    session.pump();
    assert_eq!(session.state.hung_window(), Some(window));
    base.pong(serial);
    session.pump();
    assert_eq!(session.state.hung_window(), None);

    // Having just answered, it is left alone for a moment.
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert!(asked(session.pump()).is_none());
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_program_is_asked_through_what_its_window_was_made_with() {
    use std::time::{Duration, Instant};
    let mut session = Session::new();
    // One it binds first and never answers on, the way Godot's editor
    // keeps one for itself.
    let unheard: XdgWmBase = session.bind(5);
    let spare: XdgWmBase = session.bind(5);
    session.open_window(400, 300);
    let window = session.state.wm.focused().unwrap();
    // Letting go of another one changes nothing.
    spare.destroy();
    session.pump();

    session
        .state
        .wake_pings(Instant::now() + Duration::from_secs(60));
    session.state.wait_for_hung();
    session.state.pointer_motion(0, 100.0, 50.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    let ping = |event| match event {
        Event::Xdg(XdgEvent::XdgWmBase(base, xdg_wm_base::Event::Ping { serial })) => {
            Some((base, serial))
        }
        _ => None,
    };
    let asked: Vec<_> = session.pump().into_iter().filter_map(ping).collect();
    let [(base, serial)] = asked.as_slice() else {
        panic!("one ping, not {}", asked.len());
    };
    assert!(*base != unheard);
    base.pong(*serial);
    session.pump();
    session
        .state
        .wake_pings(Instant::now() + Duration::from_secs(60));
    assert_eq!(session.state.hung_window(), None);
    assert_eq!(session.state.wm.focused(), Some(window));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_program_that_does_not_answer_can_be_closed_by_force() {
    use std::time::{Duration, Instant};
    let mut session = Session::new();
    session.open_window(400, 300);
    // While it answers there is nothing to close.
    session.state.kill_hung();
    session.pump();
    assert!(session.protocol_error().is_none());

    session
        .state
        .wake_pings(Instant::now() + Duration::from_secs(60));
    assert!(session.state.hung_window().is_some());
    session.state.kill_hung();
    session.pump();
    // The connection is ended from this side, with a word on why.
    assert!(session.peer.is_closing());
    assert_eq!(session.protocol_error(), Some((1, 3)));
}

#[test]
fn a_window_comes_and_goes_with_an_effect_that_all_of_it_is_in() {
    let (jelly, dissolve) = (
        effect::named("jelly").unwrap(),
        effect::named("dissolve").unwrap(),
    );
    let mut session = Session::with_effects(Chosen {
        open: jelly,
        close: dissolve,
        menu: None,
        ..Chosen::default()
    });
    let effects = |session: &Session| {
        let (elements, _) = session.state.scene();
        let effects = elements.into_iter().filter_map(|element| element.effect);
        effects.collect::<Vec<_>>()
    };
    assert!(effects(&session).is_empty());

    // Just opened, it is like jelly, about its frame, and more of the
    // output than it fills may look different.
    let window = session.open_window(400, 300);
    let frame = session.frames()[0];
    let opening = effects(&session);
    assert!(!opening.is_empty());
    for effect in &opening {
        assert_eq!((Some(effect.id), effect.leaving), (jelly, false));
        assert_eq!(effect.frame, frame);
        assert!((0.0..1.0).contains(&effect.time));
    }
    assert!(session.state.effects_running());
    let (elements, _) = session.state.scene();
    let part = elements.iter().find(|element| element.effect.is_some());
    let reach = part.unwrap().reach();
    assert!(reach.w > frame.w && reach.h > frame.h, "{reach:?}");

    // Closed while it is still coming: it goes instead, as what it last
    // looked like, although nothing of it is there any more.
    window.toplevel.destroy();
    window.xdg_surface.destroy();
    window.surface.destroy();
    session.pump();
    assert!(session.state.surfaces().next().is_none() && session.frames().is_empty());
    let closing = effects(&session);
    assert!(!closing.is_empty());
    for effect in &closing {
        assert_eq!((Some(effect.id), effect.leaving), (dissolve, true));
        assert_eq!(effect.frame, frame);
    }

    // When the time is up, nothing is left of it.
    std::thread::sleep(std::time::Duration::from_millis(450));
    session.pump();
    assert!(effects(&session).is_empty());
    assert!(!session.state.effects_running());
}

#[test]
fn a_window_goes_when_it_is_minimized_and_comes_when_it_is_brought_back() {
    let zoom = effect::named("zoom").unwrap();
    let slide = effect::named("slide-bottom").unwrap();
    let mut session = Session::with_effects(Chosen {
        open: None,
        close: None,
        minimize: slide,
        restore: zoom,
        ..Chosen::default()
    });
    let effects = |session: &Session| {
        let (elements, _) = session.state.scene();
        let effects = elements.into_iter().filter_map(|element| element.effect);
        effects.collect::<Vec<_>>()
    };
    let _window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    let frame = session.frames()[0];
    std::thread::sleep(std::time::Duration::from_millis(300));
    session.pump();
    assert!(effects(&session).is_empty());

    // Minimized, it is not there, and what it looked like goes.
    session.state.minimize_window(id);
    session.pump();
    assert!(session.frames().is_empty());
    let going = effects(&session);
    assert!(!going.is_empty());
    for effect in &going {
        assert_eq!((effect.id, effect.leaving), (slide.unwrap(), true));
        assert_eq!(effect.frame, frame);
    }

    // Brought back, however that is done, it comes.
    std::thread::sleep(std::time::Duration::from_millis(300));
    session.state.focus_window(id);
    session.pump();
    let coming = effects(&session);
    assert!(!coming.is_empty());
    for effect in &coming {
        assert_eq!((effect.id, effect.leaving), (zoom.unwrap(), false));
        assert_eq!(effect.frame, frame);
    }

    // One that is minimized where no screen shows it does neither when
    // a screen turns to its workspace.
    std::thread::sleep(std::time::Duration::from_millis(300));
    session.state.minimize_window(id);
    session.pump();
    session.state.show_workspace(1);
    session.pump();
    std::thread::sleep(std::time::Duration::from_millis(300));
    session.pump();
    session.state.show_workspace(0);
    session.pump();
    assert!(effects(&session).is_empty());
}

/// How the windows are drawn, back to front: how far right each is of
/// where it would be if its workspace only shrank towards the middle of
/// the screen, and how large it is to what it is. The windows here are
/// all as large, and in the same place.
fn turned(session: &mut Session, frame: Rect) -> Vec<(i32, f64)> {
    session.pump();
    let (elements, _) = session.state.scene();
    // What the clients drew, and nothing the compositor drew for them.
    let of_window = |part: &&oriel::render::Element| part.key < 1 << 52;
    let middle = |rect: Rect| f64::from(rect.x) + f64::from(rect.w) / 2.0;
    let screen = f64::from(DEFAULT_SIZE.w) / 2.0;
    let drawn = elements.iter().filter(of_window);
    drawn
        .map(|part| {
            let scale = f64::from(part.rect.w) / f64::from(frame.w);
            // As much smaller one way as the other, to the pixel.
            let tall = f64::from(frame.h) * scale;
            assert!(
                (f64::from(part.rect.h) - tall).abs() <= 1.0,
                "{:?}",
                part.rect
            );
            let shrunk = screen + (middle(frame) - screen) * scale;
            ((middle(part.rect) - shrunk).round() as i32, scale)
        })
        .collect()
}

/// How far apart the middles of two cards are, side by side, while
/// windows are drawn so large.
fn pitch(scale: f64) -> i32 {
    use oriel::scene::turn::{GAP, ZOOM};
    let zoom = (1.0 - scale) / (1.0 - ZOOM);
    (f64::from(DEFAULT_SIZE.w) * scale + GAP * zoom).round() as i32
}

fn settle(session: &mut Session) {
    std::thread::sleep(std::time::Duration::from_millis(500));
    session.pump();
    assert!(!session.state.turns_running());
}

#[test]
fn a_window_moved_to_a_workspace_is_taken_along_as_the_screen_turns_there() {
    use oriel::input::bindings::Action;
    let mut session = Session::new();
    let _here = session.open_window(400, 300);
    let taken = session.state.wm.focused().unwrap();
    let frame = session.frames()[0];
    // One there already, where the other will be.
    let _there = session.open_window(400, 300);
    let there = session.state.wm.focused().unwrap();
    session
        .state
        .wm
        .move_to(there, Point::new(frame.x, frame.y));
    session.state.wm.move_to_workspace(there, 1);
    session.state.focus_window(taken);
    settle(&mut session);
    assert_eq!(session.state.wm.active_workspace(), 0);

    // The keys for it turn the screen to the workspace with the window,
    // which draws back with the screen, but stays in the middle of it
    // while the one already there comes in from the right.
    session.state.run(Action::MoveToWorkspace(1));
    assert_eq!(session.state.wm.active_workspace(), 1);
    assert_eq!(session.state.wm.focused(), Some(taken));
    assert!(session.state.turns_running());
    std::thread::sleep(std::time::Duration::from_millis(150));
    let [(coming, _), (along, scale)] = turned(&mut session, frame)[..] else {
        panic!("two windows show");
    };
    assert!(along.abs() <= 2 && scale < 1.0, "{along} {scale}");
    assert!(coming > 100, "{coming}");
    // Once there, it is as large as it was.
    settle(&mut session);
    assert_eq!(turned(&mut session, frame), [(0, 1.0), (0, 1.0)]);
    assert_eq!(session.state.wm.get(taken).unwrap().workspace(), Some(1));
    assert_eq!(session.error, None);
}

#[test]
fn the_workspaces_draw_back_slide_along_and_come_forward_when_a_screen_turns() {
    use oriel::scene::turn::ZOOM;
    let mut session = Session::new();
    let width = DEFAULT_SIZE.w;
    let _first = session.open_window(400, 300);
    let first = session.state.wm.focused().unwrap();
    let frame = session.frames()[0];
    let sleep = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
    assert!(!session.state.turns_running());

    // Turned to a later workspace, what was there draws back first,
    // although it is on no screen any more, before it goes anywhere.
    session.state.show_workspace(1);
    assert!(session.frames().is_empty() && session.state.turns_running());
    sleep(30);
    let [(shift, scale)] = turned(&mut session, frame)[..] else {
        panic!("one window is going");
    };
    assert!(
        shift.abs() <= 2 && scale < 1.0 && scale > ZOOM,
        "{shift} {scale}"
    );
    // Then the row slides left, all of it as small as it gets.
    sleep(100);
    let [(left, scale)] = turned(&mut session, frame)[..] else {
        panic!("one window is going");
    };
    assert!(left < 0 && (scale - ZOOM).abs() < 0.01, "{left} {scale}");
    // What is there now comes from the right, a card behind it.
    let _second = session.open_window(400, 300);
    let second = session.state.wm.focused().unwrap();
    session
        .state
        .wm
        .move_to(second, Point::new(frame.x, frame.y));
    let [(out, scale), (coming, also)] = turned(&mut session, frame)[..] else {
        panic!("one window is going and one is coming");
    };
    assert!(out < left && (scale - also).abs() < 0.01);
    assert!((coming - out - pitch(scale)).abs() <= 2, "{out} {coming}");
    // None of it shows outside its card, which has round corners.
    let (elements, _) = session.state.scene();
    for part in elements.iter().filter(|part| part.key < 1 << 52) {
        let clip = part.clip.expect("cut off where its card ends");
        assert_eq!(
            Rect::new(0, 0, width, DEFAULT_SIZE.h).intersect(clip),
            Some(clip)
        );
        assert!(part.mask.round.is_some());
    }

    // Turned back in the middle of that, both go the other way from
    // where they are, and nothing is drawn twice.
    session.state.show_workspace(0);
    // What is going now is drawn first.
    let [(back, _), (returning, _)] = turned(&mut session, frame)[..] else {
        panic!("one window is going and one is coming");
    };
    assert!(returning >= out && back >= coming, "{returning} {back}");
    sleep(100);
    let [(back, _), (returning, _)] = turned(&mut session, frame)[..] else {
        panic!("one window is going and one is coming");
    };
    assert!(returning > out && back > coming, "{returning} {back}");
    let (elements, _) = session.state.scene();
    let mut keys: Vec<u64> = elements.iter().map(|part| part.key).collect();
    let drawn = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), drawn);

    // When it is over, everything is where it is, shown as it is.
    settle(&mut session);
    assert_eq!(turned(&mut session, frame), [(0, 1.0)]);
    let (elements, _) = session.state.scene();
    assert!(elements.iter().all(|part| part.clip.is_none()));
    assert_eq!(session.frames(), [frame]);

    // To an earlier workspace it is the other way around; and so it is
    // when a window is turned to that is on another workspace.
    session.state.show_workspace(1);
    settle(&mut session);
    session.state.focus_window(first);
    assert_eq!(session.state.wm.active_workspace(), 0);
    sleep(150);
    let [(out, scale), (coming, _)] = turned(&mut session, frame)[..] else {
        panic!("one window is going and one is coming");
    };
    assert!(
        out > 0 && (out - coming - pitch(scale)).abs() <= 2,
        "{out} {coming}"
    );
    assert_eq!(session.error, None);
}

#[test]
fn what_a_screen_was_already_turning_away_from_keeps_going_when_it_turns_again() {
    let mut session = Session::new();
    let _first = session.open_window(400, 300);
    let frame = session.frames()[0];
    let sleep = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
    session.state.show_workspace(1);
    sleep(150);
    let [(before, _)] = turned(&mut session, frame)[..] else {
        panic!("the window is going");
    };
    // Turned on in the middle of that, it does not vanish but goes on
    // from where it is, out of the way of what comes now.
    session.state.show_workspace(2);
    let [(after, _)] = turned(&mut session, frame)[..] else {
        panic!("the window is still going");
    };
    assert!(
        (before - 2..=before).contains(&after),
        "{after} after {before}"
    );
    sleep(60);
    let [(later, _)] = turned(&mut session, frame)[..] else {
        panic!("the window is still going");
    };
    assert!(later < after, "{later} after {after}");
    settle(&mut session);
    assert!(turned(&mut session, frame).is_empty());
    assert_eq!(session.error, None);
}

#[test]
fn fingers_swiping_on_a_touchpad_pull_the_workspace_beside_along_with_them() {
    use oriel::backend::{Gesture, GestureKind};
    use oriel::scene::turn::ZOOM;
    let mut session = Session::new();
    let _first = session.open_window(400, 300);
    let frame = session.frames()[0];
    let sleep = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
    session.state.show_workspace(1);
    settle(&mut session);
    let _second = session.open_window(400, 300);
    let second = session.state.wm.focused().unwrap();
    let at = Point::new(frame.x, frame.y);
    session.state.wm.move_to(second, at);
    session.state.show_workspace(0);
    settle(&mut session);
    // Where windows are, a card of so many apart from where they are.
    let near = |drawn: (i32, f64), cards: f64| {
        let card = f64::from(pitch(ZOOM));
        (f64::from(drawn.0) - cards * card).abs() <= 2.0 && (drawn.1 - ZOOM).abs() < 0.01
    };

    // Going left, the screen draws back, and the workspace and the one
    // after it are where the fingers have them, for as long as they do.
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Swipe, 3));
    session.state.pointer_gesture(swiped(-400.0, 0.0));
    sleep(200);
    let held = turned(&mut session, frame);
    let [next, here] = held[..] else {
        panic!("two windows show: {held:?}");
    };
    assert!(near(next, 0.68) && near(here, -0.32), "{held:?}");
    sleep(30);
    assert_eq!(turned(&mut session, frame), held);
    assert_eq!(session.state.wm.active_workspace(), 0);
    // Lifted, they turn to it from there.
    session.state.pointer_gesture(Gesture::End(false));
    assert_eq!(session.state.wm.active_workspace(), 1);
    let [(going, _), (coming, _)] = turned(&mut session, frame)[..] else {
        panic!("one window is going and one is coming");
    };
    assert!(coming > 0 && coming <= next.0, "{coming}");
    assert!(going < coming);
    settle(&mut session);

    // Not far enough, the screen goes back to where it was.
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Swipe, 3));
    session.state.pointer_gesture(swiped(100.0, 0.0));
    sleep(200);
    let held = turned(&mut session, frame);
    assert!(near(held[0], -0.98) && near(held[1], 0.02), "{held:?}");
    session.state.pointer_gesture(swiped(-300.0, 0.0));
    let held = turned(&mut session, frame);
    assert!(held.len() == 1 && near(held[0], -0.28), "{held:?}");
    session.state.pointer_gesture(swiped(250.0, 0.0));
    session.state.pointer_gesture(Gesture::End(false));
    assert_eq!(session.state.wm.active_workspace(), 1);
    settle(&mut session);
    assert_eq!(turned(&mut session, frame), [(0, 1.0)]);

    // There is nothing to pull in before the first workspace: the screen
    // goes along a little, held back, the more the further, the one
    // after it going off the edge, and slides back when let go of.
    session.state.show_workspace(0);
    settle(&mut session);
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Swipe, 3));
    session.state.pointer_gesture(swiped(400.0, 0.0));
    sleep(200);
    let held = turned(&mut session, frame);
    // A third of a card pulled, less than a tenth gone.
    assert!(held.len() == 1 && near(held[0], 0.0936), "{held:?}");
    session.state.pointer_gesture(swiped(4000.0, 0.0));
    let further = turned(&mut session, frame);
    assert!(further[0].0 > held[0].0, "{further:?}");
    assert!(f64::from(further[0].0) < 0.2 * f64::from(pitch(ZOOM)));
    session.state.pointer_gesture(Gesture::End(false));
    assert_eq!(session.state.wm.active_workspace(), 0);
    settle(&mut session);
    assert_eq!(turned(&mut session, frame), [(0, 1.0)]);
    assert_eq!(session.error, None);
}

#[test]
fn fingers_pushed_up_through_the_cards_lay_the_windows_out_in_the_overview() {
    use oriel::backend::{Gesture, GestureKind};
    use oriel::scene::turn::ZOOM;
    let mut session = Session::new();
    let first = session.open_window(400, 300);
    let second = session.open_window(400, 300);
    let (a, b) = (
        session.state.wm.visible().next().unwrap().id,
        session.state.wm.focused().unwrap(),
    );
    // One right over the other.
    session.state.wm.move_to(a, Point::new(100, 100));
    session.state.wm.move_to(b, Point::new(120, 120));
    settle(&mut session);
    let screen = session.state.wm.current().id;
    let open = |session: &Session| session.state.overview_open(screen);
    // What the clients drew, where it is drawn.
    let drawn = |session: &mut Session| {
        session.pump();
        let (elements, _) = session.state.scene();
        let of_window = |part: &&oriel::render::Element| part.key < 1 << 52;
        elements
            .iter()
            .filter(of_window)
            .map(|part| part.rect)
            .collect::<Vec<Rect>>()
    };
    let begin = |session: &mut Session| {
        let gesture = Gesture::Begin(GestureKind::Swipe, 3);
        session.state.pointer_gesture(gesture);
    };

    // Pushed up a little, nothing gives but the cards.
    begin(&mut session);
    session.state.pointer_gesture(swiped(0.0, -50.0));
    std::thread::sleep(std::time::Duration::from_millis(200));
    session.state.pointer_gesture(swiped(0.0, -69.0));
    assert!(!open(&session));
    let before = drawn(&mut session);
    // Through, the overview has them, from where they were drawn.
    session.state.pointer_gesture(swiped(0.0, -2.0));
    assert!(open(&session));
    let after = drawn(&mut session);
    let near = |a: Rect, b: Rect| (a.x - b.x).abs() <= 2 && (a.w - b.w).abs() <= 2;
    assert!(
        before.iter().zip(&after).all(|(a, b)| near(*a, *b)),
        "{before:?} {after:?}"
    );
    // And lifted, it opens.
    session.state.pointer_gesture(swiped(0.0, -600.0));
    assert!(open(&session));
    session.state.pointer_gesture(Gesture::End(false));
    settle(&mut session);
    assert!(open(&session));
    let laid = drawn(&mut session);
    let [one, two] = laid[..] else {
        panic!("two windows show: {laid:?}");
    };
    assert!(one.intersect(two).is_none(), "{one:?} on {two:?}");
    let small = (f64::from(DEFAULT_SIZE.w) * ZOOM) as i32;
    assert!(one.w <= 400 && one.w < small, "{one:?}");
    // Nothing of it is told to the windows.
    assert_eq!(session.frames().len(), 2);
    assert!(session.frames().iter().all(|frame| frame.w == 400));

    // A click on a window gives it the focus and goes back.
    let (target, rect) = match session.state.wm.focused() == Some(b) {
        true => (a, laid[0]),
        false => (b, laid[1]),
    };
    let middle = |rect: Rect| {
        (
            f64::from(rect.x + rect.w / 2),
            f64::from(rect.y + rect.h / 2),
        )
    };
    let (x, y) = middle(rect);
    session.state.pointer_motion(0, x, y);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(session.state.wm.focused(), Some(target));
    assert!(!open(&session));
    settle(&mut session);
    let back = drawn(&mut session);
    assert!(back.iter().all(|rect| rect.w == 400), "{back:?}");

    // Fingers that come down on it take it from where it is, back
    // down as well as up.
    session.state.toggle_overview(Some(true));
    assert!(open(&session));
    begin(&mut session);
    session.state.pointer_gesture(swiped(0.0, 900.0));
    session.state.pointer_gesture(Gesture::End(false));
    assert!(!open(&session));
    settle(&mut session);
    assert!(drawn(&mut session).iter().all(|rect| rect.w == 400));

    // Escape leaves it.
    session.state.toggle_overview(None);
    assert!(open(&session));
    tap(&mut session, 1);
    assert!(!open(&session));
    settle(&mut session);

    // The wheel turns to the workspace beside, and a click off the
    // windows, at an edge with no card beside, goes back.
    session.state.toggle_overview(Some(true));
    settle(&mut session);
    let wheel = oriel::backend::Scroll::wheel;
    session.state.pointer_motion(0, 640.0, 400.0);
    session.state.pointer_axis(0, wheel(0, 120));
    assert_eq!(session.state.wm.active_workspace(), 1);
    session.state.pointer_axis(0, wheel(0, -120));
    assert_eq!(session.state.wm.active_workspace(), 0);
    // Fingers scrolling sideways pull the row of cards along with them,
    // and lifted, turn on to the workspace beside or slide back.
    let fingers = |pixels: f64, stopped: bool| oriel::backend::Scroll {
        source: Some(oriel::backend::ScrollSource::Finger),
        pixels: (pixels, 0.0),
        steps: (0, 0),
        stopped: (stopped, false),
    };
    settle(&mut session);
    let cards = |session: &mut Session| {
        session.pump();
        let (elements, _) = session.state.scene();
        // The dark panes of the cards, left to right.
        let mut panes: Vec<i32> = elements
            .iter()
            .filter(|part| part.key >> 60 == 1 && part.key & (1 << 29) != 0)
            .map(|part| part.rect.x)
            .collect();
        panes.sort();
        panes
    };
    let still = cards(&mut session);
    session.state.pointer_axis(0, fingers(100.0, false));
    let pulled = cards(&mut session);
    assert!(
        still
            .iter()
            .zip(&pulled)
            .all(|(a, b)| (a - b - 100).abs() <= 2),
        "{still:?} {pulled:?}"
    );
    assert_eq!(session.state.wm.active_workspace(), 0);
    std::thread::sleep(std::time::Duration::from_millis(150));
    session.state.pointer_axis(0, fingers(0.0, true));
    assert_eq!(session.state.wm.active_workspace(), 0);
    settle(&mut session);
    assert_eq!(cards(&mut session), still);
    session.state.pointer_axis(0, fingers(200.0, false));
    session.state.pointer_axis(0, fingers(200.0, false));
    std::thread::sleep(std::time::Duration::from_millis(150));
    session.state.pointer_axis(0, fingers(0.0, true));
    assert_eq!(session.state.wm.active_workspace(), 1);
    // From where they let go of it, not from a card further.
    let going = cards(&mut session);
    assert!(
        going.iter().zip(&still).all(|(a, b)| a < b),
        "{going:?} {still:?}"
    );
    settle(&mut session);
    session.state.pointer_axis(0, wheel(0, -120));
    assert_eq!(session.state.wm.active_workspace(), 0);
    assert!(open(&session));
    settle(&mut session);
    session.state.pointer_motion(0, 2.0, 400.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert!(!open(&session));
    assert_eq!(session.state.wm.active_workspace(), 0);
    settle(&mut session);

    // Gone sideways first, the fingers only turn to a workspace.
    begin(&mut session);
    session.state.pointer_gesture(swiped(-300.0, 0.0));
    session.state.pointer_gesture(swiped(0.0, -900.0));
    assert!(!open(&session));
    session.state.pointer_gesture(Gesture::End(false));
    assert!(!open(&session));
    settle(&mut session);
    // Even back where they began, once the cards slid along.
    begin(&mut session);
    session.state.pointer_gesture(swiped(-100.0, 0.0));
    session.state.pointer_gesture(swiped(100.0, 0.0));
    session.state.pointer_gesture(swiped(0.0, -900.0));
    assert!(!open(&session));
    session.state.pointer_gesture(Gesture::End(false));
    assert!(!open(&session));
    settle(&mut session);
    // But fingers pushing up may drift sideways on the way.
    begin(&mut session);
    session.state.pointer_gesture(swiped(-150.0, -250.0));
    session.state.pointer_gesture(swiped(-100.0, -600.0));
    assert!(open(&session));
    session.state.pointer_gesture(Gesture::End(false));
    settle(&mut session);
    assert!(open(&session));
    tap(&mut session, 1);
    settle(&mut session);

    // A window that is minimized shows in the overview among the
    // others, and a click on it brings it back.
    let third = session.open_window(400, 300);
    let hidden = session.state.wm.focused().unwrap();
    session.state.minimize_window(hidden);
    settle(&mut session);
    assert_eq!(drawn(&mut session).len(), 2);
    session.state.toggle_overview(Some(true));
    settle(&mut session);
    let laid = drawn(&mut session);
    assert_eq!(laid.len(), 3, "{laid:?}");
    for (n, a) in laid.iter().enumerate() {
        assert!(
            laid[n + 1..].iter().all(|b| a.intersect(*b).is_none()),
            "{laid:?}"
        );
    }
    // It is behind the others, so drawn first.
    let (x, y) = middle(laid[0]);
    session.state.pointer_motion(0, x, y);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(session.state.wm.focused(), Some(hidden));
    assert!(!session.state.wm.get(hidden).unwrap().minimized);
    settle(&mut session);
    assert_eq!(drawn(&mut session).len(), 3);
    drop((first, second, third));
    assert_eq!(session.error, None);
}

#[test]
fn outputs_are_looked_at_again_at_every_refresh_while_something_is_on_its_way() {
    use oriel::backend::{Backend, Headless};
    use oriel::geometry::Scale;
    let mut session = Session::new();
    session.open_window(400, 300);
    let mut headless = Headless::default();
    assert_eq!(headless.add(DEFAULT_SIZE, Scale::ONE).id, ONLY);
    session.state.backend = Backend::Headless(headless);
    // A frame in the middle of the turn may look like the one before,
    // where nothing moved by as much as a pixel. The output then waits
    // for the next refresh all the same, and is looked at again then.
    session.state.show_workspace(1);
    loop {
        session.state.render();
        if !session.state.backend.ready(ONLY) {
            break;
        }
        assert!(
            session.state.turns_running(),
            "the turn was over without the output waiting for a refresh"
        );
    }
    // Once it is over, a frame that looks as the last does is not
    // waited for.
    std::thread::sleep(std::time::Duration::from_millis(500));
    let Backend::Headless(headless) = &mut session.state.backend else {
        unreachable!();
    };
    headless.tick();
    session.state.render();
    session.state.render();
    assert!(!session.state.transitions_running() && session.state.backend.ready(ONLY));
}

#[test]
fn the_question_about_a_window_that_does_not_answer_is_answered_with_the_pointer() {
    use oriel::input::Hit;
    use oriel::scene::ask::Choice;
    use std::time::{Duration, Instant};
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    session.open_window(600, 400);
    let window = session.state.wm.focused().unwrap();
    // While the program answers, nothing is asked.
    assert!(session.state.ask_at(Point::new(300, 200)).is_none());
    session
        .state
        .wake_pings(Instant::now() + Duration::from_secs(60));
    assert_eq!(session.state.hung_window(), Some(window));

    // In the middle of the window, over it: what is under it is not
    // reached, and a press beside the answers does nothing.
    assert_eq!(session.state.ask_at(Point::new(300, 200)), Some(None));
    assert!(matches!(session.state.hit_test(300, 200), Hit::Ask(None)));
    session.pump();
    session.state.pointer_motion(0, 300.0, 200.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    let events = session.pump();
    let reached = |event: &Event| match event {
        Event::Wayland(WaylandEvent::WlPointer(_, event)) => !matches!(
            event,
            wl_pointer::Event::Leave { .. } | wl_pointer::Event::Frame
        ),
        _ => false,
    };
    assert!(!events.iter().any(reached), "{events:?}");
    assert_eq!(session.state.hung_window(), Some(window));

    // Each answer says what it does, and does it when pressed.
    let wait = session.state.ask_tip(Choice::Wait).expect("an answer");
    let kill = session.state.ask_tip(Choice::Kill).expect("an answer");
    assert!(wait.anchor.right() <= kill.anchor.x && wait.text != kill.text);
    let press = |session: &mut Session, on: Rect| {
        let (x, y) = (on.x + on.w / 2, on.y + on.h / 2);
        session.state.pointer_motion(0, f64::from(x), f64::from(y));
        session.state.pointer_button(0, BUTTON_LEFT, true);
        session.state.pointer_button(0, BUTTON_LEFT, false);
    };
    press(&mut session, wait.anchor);
    assert_eq!(session.state.hung_window(), None);
    assert!(session.state.ask_at(Point::new(300, 200)).is_none());
    // Turned to again, it is asked again, and again takes too long.
    press(&mut session, Rect::new(100, 50, 2, 2));
    session
        .state
        .wake_pings(Instant::now() + Duration::from_secs(120));
    assert_eq!(session.state.hung_window(), Some(window));
    press(&mut session, kill.anchor);
    session.pump();
    assert!(session.peer.is_closing());
}

#[test]
fn the_main_modifier_and_the_main_button_move_a_window_from_anywhere_on_it() {
    let (logo, alt) = (125, 56);
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    session.state.pointer_motion(0, 1000.0, 700.0);
    session.open_window(400, 300);
    let window = session.state.wm.focused().unwrap();
    session.pump();
    let drag = |session: &mut Session, held: u32| {
        let state = &mut session.state;
        state.keyboard_key(0, held, true);
        state.pointer_motion(0, 200.0, 150.0);
        state.pointer_button(0, BUTTON_LEFT, true);
        let moving = matches!(state.grab(), Grab::Move { window: moved, .. } if moved == window);
        state.pointer_motion(0, 260.0, 190.0);
        state.pointer_button(0, BUTTON_LEFT, false);
        state.keyboard_key(0, held, false);
        let pressed = |event: &Event| {
            matches!(
                event,
                Event::Wayland(WaylandEvent::WlPointer(_, wl_pointer::Event::Button { .. }))
            )
        };
        // Whether it was the compositor's, and not the client's.
        (moving, !session.pump().iter().any(pressed))
    };

    // On a monitor the main modifier is Super: the window goes with the
    // pointer from the middle of what it shows, and its client does not
    // hear of the button.
    session.state.main_is_alt(false);
    assert_eq!(drag(&mut session, logo), (true, true));
    assert_eq!(session.frames(), [Rect::new(60, 40, 400, 300)]);
    assert_eq!(session.state.grab(), Grab::None);
    // Alt is the client's there.
    assert_eq!(drag(&mut session, alt), (false, false));
    assert_eq!(session.frames(), [Rect::new(60, 40, 400, 300)]);
    // Inside another desktop, which keeps Super to itself, it is Alt.
    session.state.main_is_alt(true);
    assert_eq!(drag(&mut session, alt), (true, true));
    assert_eq!(session.frames(), [Rect::new(120, 80, 400, 300)]);
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_window_being_dragged_goes_along_to_another_workspace() {
    let (logo, shift, tab, two) = (125, 42, 15, 3);
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    session.state.main_is_alt(false);
    session.open_window(400, 300);
    let stays = session.state.wm.focused().unwrap();
    session.open_window(400, 300);
    let window = session.state.wm.focused().unwrap();
    session.pump();
    let frame = session.state.wm.get(window).unwrap().rect;
    let tap = |session: &mut Session, code: u32| {
        session.state.keyboard_key(0, code, true);
        session.state.keyboard_key(0, code, false);
    };
    let workspace = |session: &Session, id| session.state.wm.get(id).unwrap().workspace().unwrap();

    session.state.keyboard_key(0, logo, true);
    session
        .state
        .pointer_motion(0, f64::from(frame.x + 50), f64::from(frame.y + 50));
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session
        .state
        .pointer_motion(0, f64::from(frame.x + 80), f64::from(frame.y + 70));
    let moved = Rect::new(frame.x + 30, frame.y + 20, frame.w, frame.h);
    assert_eq!(session.state.wm.get(window).unwrap().rect, moved);

    // To a workspace by its number, and to the next one: the window is
    // there with the pointer, where it was, and still has the focus.
    tap(&mut session, two);
    assert_eq!(session.state.wm.active_workspace(), 1);
    assert_eq!(workspace(&session, window), 1);
    assert_eq!(workspace(&session, stays), 0);
    tap(&mut session, tab);
    assert_eq!(session.state.wm.active_workspace(), 2);
    assert_eq!(workspace(&session, window), 2);
    assert_eq!(session.state.wm.get(window).unwrap().rect, moved);
    assert_eq!(session.state.wm.focused(), Some(window));
    // Drawn as it is all the while, not in the cards that turn.
    let (elements, _) = session.state.scene();
    let mut drawn = elements.iter().filter(|part| part.key < 1 << 52);
    assert!(drawn.any(|part| part.rect == moved && part.clip.is_none()));
    // Sending it away goes along too, rather than losing it.
    session.state.keyboard_key(0, shift, true);
    tap(&mut session, two);
    session.state.keyboard_key(0, shift, false);
    assert_eq!(session.state.wm.active_workspace(), 1);
    assert_eq!(workspace(&session, window), 1);
    assert!(matches!(session.state.grab(), Grab::Move { window: moved, .. } if moved == window));

    // It is still being dragged, and is let go of there.
    session
        .state
        .pointer_motion(0, f64::from(frame.x + 90), f64::from(frame.y + 70));
    session.state.pointer_button(0, BUTTON_LEFT, false);
    session.state.keyboard_key(0, logo, false);
    assert_eq!(workspace(&session, window), 1);
    assert_eq!(session.state.wm.get(window).unwrap().rect.x, frame.x + 40);
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_window_let_go_of_comes_forward_after_alt_tab() {
    let (logo, alt, tab) = (125, 56, 15);
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    session.state.main_is_alt(false);
    ask(
        &mut session.state,
        serde_json::json!({ "do": "switcher", "on": true }),
    )
    .unwrap();
    session.open_window(400, 300);
    let other = session.state.wm.focused().unwrap();
    session.open_window(400, 300);
    let window = session.state.wm.focused().unwrap();
    session.pump();
    let frame = session.state.wm.get(window).unwrap().rect;
    let front = |session: &Session| session.state.wm.visible().last().map(|w| w.id);

    session.state.keyboard_key(0, logo, true);
    session
        .state
        .pointer_motion(0, f64::from(frame.x + 50), f64::from(frame.y + 50));
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.keyboard_key(0, logo, false);
    session
        .state
        .pointer_motion(0, f64::from(frame.x + 80), f64::from(frame.y + 70));
    assert!(matches!(session.state.grab(), Grab::Move { window: moved, .. } if moved == window));
    // Alt+Tab, still dragging, brings the other one forward.
    session.state.keyboard_key(0, alt, true);
    session.state.keyboard_key(0, tab, true);
    session.state.keyboard_key(0, tab, false);
    session.state.keyboard_key(0, alt, false);
    assert_eq!(session.state.wm.focused(), Some(other));
    assert_eq!(front(&session), Some(other));

    // Let go of, the one dragged comes forward again with the focus.
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(session.state.grab(), Grab::None);
    assert_eq!(session.state.wm.focused(), Some(window));
    assert_eq!(front(&session), Some(window));
    assert!(session.protocol_error().is_none());
}

/// Where what a window drew is drawn, by the frame being drawn: the
/// parts of it that are of no part of the desktop, back to front.
fn drawn_windows(session: &mut Session) -> Vec<Rect> {
    session.pump();
    let (elements, _) = session.state.scene();
    let windows = elements.iter().filter(|part| part.key < 1 << 52);
    windows.map(|part| part.rect).collect()
}

/// A session with the overview opened at once, as nothing takes any
/// time, and a pointer.
fn overview_session() -> (Session, WlSeat, WlPointer) {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let pointer = seat.get_pointer();
    session.state.main_is_alt(false);
    session.state.clock = Clock::new(std::time::Duration::ZERO);
    (session, seat, pointer)
}

#[test]
fn a_window_dragged_into_the_overview_is_carried_small_over_the_others() {
    let logo = 125;
    let (mut session, _seat, _pointer) = overview_session();
    let _other = session.open_window(400, 300);
    let _dragged = session.open_window(400, 300);
    let window = session.state.wm.focused().unwrap();
    session.pump();
    let frame = session.state.wm.get(window).unwrap().rect;

    // Picked up on the desktop, and the overview opened under it.
    session.state.keyboard_key(0, logo, true);
    session
        .state
        .pointer_motion(0, f64::from(frame.x + 50), f64::from(frame.y + 50));
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.keyboard_key(0, logo, false);
    session.state.toggle_overview(Some(true));
    session.state.pointer_motion(0, 640.0, 400.0);

    // It is drawn over the other, smaller, by where it was taken, and
    // stays where it was on the screen.
    let drawn = drawn_windows(&mut session);
    let carried = *drawn.last().expect("the windows are drawn");
    assert!(carried.w < frame.w && carried.h < frame.h, "{carried:?}");
    assert!(
        carried.contains(640, 400) && carried.x < 640 - 20,
        "{carried:?}"
    );
    assert_eq!(session.state.wm.get(window).unwrap().rect, frame);
    // Against the top, nothing is shown that it would fill.
    session.state.pointer_motion(0, 640.0, 0.0);
    assert!(session.state.snap.is_none());

    // Let go of there, it stays as it was, and the overview stays open.
    session.state.pointer_button(0, BUTTON_LEFT, false);
    let found = session.state.wm.get(window).unwrap();
    assert_eq!((found.rect, found.mode), (frame, Mode::Normal));
    assert_eq!(found.place, Place::Workspace(0));
    assert!(session.state.overview_open(session.state.wm.primary().id));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_window_pressed_on_in_the_overview_is_clicked_unless_dragged_away() {
    let (mut session, _seat, _pointer) = overview_session();
    let _window = session.open_window(400, 300);
    let window = session.state.wm.focused().unwrap();
    session.pump();
    let frame = session.state.wm.get(window).unwrap().rect;
    let screen = session.state.wm.primary().id;
    session.state.toggle_overview(Some(true));
    let tile = drawn_windows(&mut session)[0];
    let (x, y) = (tile.x + tile.w / 2, tile.y + tile.h / 2);

    // A hand that moves a little as it clicks still clicks.
    session.state.pointer_motion(0, f64::from(x), f64::from(y));
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session
        .state
        .pointer_motion(0, f64::from(x + 5), f64::from(y + 3));
    assert_eq!(session.state.grab(), Grab::None);
    assert!(session.state.overview_open(screen));
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert!(!session.state.overview_open(screen));
    assert_eq!(session.state.wm.focused(), Some(window));

    // Further, it is picked up by where it was pressed on, as small as
    // it was laid out, and let go of beside the card in the middle it
    // goes to the workspace that way, as it was, the screen staying.
    session.state.toggle_overview(Some(true));
    session.state.pointer_motion(0, f64::from(x), f64::from(y));
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session
        .state
        .pointer_motion(0, f64::from(x + 30), f64::from(y));
    assert!(matches!(session.state.grab(), Grab::Move { window: moved, .. } if moved == window));
    let carried = drawn_windows(&mut session)[0];
    let near = |a: i32, b: i32| (a - b).abs() <= 1;
    assert!(
        near(carried.w, tile.w) && near(carried.h, tile.h),
        "{carried:?} {tile:?}"
    );
    assert!(
        near(carried.x, tile.x + 30) && near(carried.y, tile.y),
        "{carried:?} {tile:?}"
    );
    let right = DEFAULT_SIZE.w - 10;
    session
        .state
        .pointer_motion(0, f64::from(right), f64::from(y));
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(session.state.grab(), Grab::None);
    let found = session.state.wm.get(window).unwrap();
    assert_eq!((found.rect, found.place), (frame, Place::Workspace(1)));
    assert_eq!(session.state.wm.active_workspace(), 0);
    assert!(session.state.overview_open(screen));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_minimized_window_dragged_in_the_overview_shows_and_stays_minimized() {
    let (mut session, _seat, _pointer) = overview_session();
    let _window = session.open_window(400, 300);
    let window = session.state.wm.focused().unwrap();
    session.pump();
    let frame = session.state.wm.get(window).unwrap().rect;
    session.state.minimize_window(window);
    session.state.toggle_overview(Some(true));
    let tile = drawn_windows(&mut session)[0];
    let (x, y) = (tile.x + tile.w / 2, tile.y + tile.h / 2);

    // Picked up, it is drawn under the pointer as it was laid out.
    session.state.pointer_motion(0, f64::from(x), f64::from(y));
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session
        .state
        .pointer_motion(0, f64::from(x + 30), f64::from(y));
    assert!(matches!(session.state.grab(), Grab::Move { window: moved, .. } if moved == window));
    let drawn = drawn_windows(&mut session);
    assert_eq!(drawn.len(), 1, "{drawn:?}");
    assert!(
        (drawn[0].x - (tile.x + 30)).abs() <= 1,
        "{drawn:?} {tile:?}"
    );

    // Let go of beside the middle, it goes to that workspace minimized.
    let right = DEFAULT_SIZE.w - 10;
    session
        .state
        .pointer_motion(0, f64::from(right), f64::from(y));
    session.state.pointer_button(0, BUTTON_LEFT, false);
    let found = session.state.wm.get(window).unwrap();
    assert_eq!((found.rect, found.place), (frame, Place::Workspace(1)));
    assert!(found.minimized);
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_click_beside_the_middle_of_the_overview_turns_to_that_workspace() {
    use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::Shape;
    let (mut session, _seat, _pointer) = overview_session();
    let _window = session.open_window(400, 300);
    session.pump();
    let screen = session.state.wm.primary().id;
    let click = |session: &mut Session, x: i32, y: i32| {
        session.state.pointer_motion(0, f64::from(x), f64::from(y));
        session.state.pointer_button(0, BUTTON_LEFT, true);
        session.state.pointer_button(0, BUTTON_LEFT, false);
    };
    session.state.toggle_overview(Some(true));
    let right = DEFAULT_SIZE.w - 10;

    // Right of the middle card it turns on, with the hand there, and the
    // overview stays; left of it, it turns back.
    session.state.pointer_motion(0, f64::from(right), 400.0);
    assert_eq!(session.state.cursor_shape(), Some(Shape::Pointer));
    click(&mut session, right, 400);
    assert_eq!(session.state.wm.active_workspace(), 1);
    assert!(session.state.overview_open(screen));
    click(&mut session, 10, 400);
    assert_eq!(session.state.wm.active_workspace(), 0);
    assert!(session.state.overview_open(screen));

    // Where there is no workspace that way, it goes back to the desktop.
    session.state.pointer_motion(0, 10.0, 400.0);
    assert_ne!(session.state.cursor_shape(), Some(Shape::Pointer));
    click(&mut session, 10, 400);
    assert_eq!(session.state.wm.active_workspace(), 0);
    assert!(!session.state.overview_open(screen));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_window_held_beside_the_middle_of_the_overview_turns_the_row_and_goes_along() {
    let (mut session, _seat, _pointer) = overview_session();
    let _window = session.open_window(400, 300);
    let window = session.state.wm.focused().unwrap();
    session.pump();
    let frame = session.state.wm.get(window).unwrap().rect;
    session.state.toggle_overview(Some(true));
    let tile = drawn_windows(&mut session)[0];
    let (x, y) = (tile.x + tile.w / 2, tile.y + tile.h / 2);
    session.state.pointer_motion(0, f64::from(x), f64::from(y));
    session.state.pointer_button(0, BUTTON_LEFT, true);

    // Left of the first workspace there is none to turn to.
    session.state.pointer_motion(0, 5.0, f64::from(y));
    assert_eq!(session.state.overview_deadline(), None);
    // Right, the row turns once it has been held there for a while, and
    // on again after as long.
    let right = f64::from(DEFAULT_SIZE.w - 10);
    session.state.pointer_motion(0, right, f64::from(y));
    let due = session
        .state
        .overview_deadline()
        .expect("the row is to turn");
    session
        .state
        .wake(due - std::time::Duration::from_millis(100));
    assert_eq!(session.state.wm.active_workspace(), 0);
    session.state.wake(due);
    assert_eq!(session.state.wm.active_workspace(), 1);
    assert_eq!(
        session.state.wm.get(window).unwrap().place,
        Place::Workspace(1)
    );
    let again = session.state.overview_deadline().expect("it turns on");
    assert!(again > due);
    // Taken back to the middle, it is let go of there, as it was.
    session.state.pointer_motion(0, f64::from(x), f64::from(y));
    assert_eq!(session.state.overview_deadline(), None);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    let found = session.state.wm.get(window).unwrap();
    assert_eq!((found.rect, found.place), (frame, Place::Workspace(1)));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_window_dragged_to_another_screen_stays_there_as_the_primary_one_turns() {
    let (logo, three) = (125, 4);
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    session.state.main_is_alt(false);
    let (second, _) = second_output(&mut session, 1);
    session.open_window(400, 300);
    let window = session.state.wm.focused().unwrap();
    session.pump();
    let frame = session.state.wm.get(window).unwrap().rect;

    // Pressed on the first screen, dragged over to the second.
    session.state.keyboard_key(0, logo, true);
    session
        .state
        .pointer_motion(0, f64::from(frame.x + 50), f64::from(frame.y + 50));
    session.state.pointer_button(0, BUTTON_LEFT, true);
    let over = DEFAULT_SIZE.w + 300;
    session
        .state
        .pointer_motion(0, f64::from(over), f64::from(frame.y + 50));
    assert_eq!(session.state.wm.screen_of(window).id, second);

    // The primary screen turns, and the window stays on the other one.
    session.state.keyboard_key(0, three, true);
    session.state.keyboard_key(0, three, false);
    assert_eq!(session.state.wm.active_workspace(), 2);
    assert_eq!(
        session.state.wm.get(window).unwrap().place,
        Place::Screen(second)
    );
    session.state.pointer_button(0, BUTTON_LEFT, false);
    session.state.keyboard_key(0, logo, false);
    assert!(session.protocol_error().is_none());
}

#[test]
fn fingers_pull_the_row_of_cards_a_little_past_its_end_and_it_slides_back() {
    use oriel::backend::{Scroll, ScrollSource};
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    // Nothing takes any time, for what is drawn to be there at once.
    session.state.clock = Clock::new(std::time::Duration::ZERO);
    let _window = session.open_window(400, 300);
    session.state.toggle_overview(Some(true));
    session.state.pointer_motion(0, 600.0, 400.0);
    // Where what the window drew is, in the card.
    let drawn = |session: &mut Session| {
        session.pump();
        let (elements, _) = session.state.scene();
        let part = elements.iter().find(|part| part.key < 1 << 52);
        part.expect("the window is drawn").rect.x
    };
    let fingers = |pixels: f64, stopped: bool| Scroll {
        source: Some(ScrollSource::Finger),
        pixels: (pixels, 0.0),
        steps: (0, 0),
        stopped: (stopped, false),
    };
    let rest = drawn(&mut session);
    // A card and the gap after it: what windows have of the screen made
    // smaller, as the overview has it.
    let card = (f64::from(DEFAULT_SIZE.w) * 0.9 + 48.0) as i32;

    // Towards a workspace there is not, before the first, the fingers
    // go ten cards and the row a fifth of one at most, a little less the
    // more it is pulled.
    let pull = |session: &mut Session| {
        session
            .state
            .pointer_axis(0, fingers(-f64::from(card), false));
    };
    pull(&mut session);
    let little = drawn(&mut session) - rest;
    for _ in 0..9 {
        pull(&mut session);
    }
    let far = drawn(&mut session) - rest;
    assert!(
        0 < little && little < far && far < card / 5,
        "{little} {far}"
    );
    assert!(far > card / 6, "{far}");
    // Let go of, it is back in its place, on the same workspace.
    session.state.pointer_axis(0, fingers(0.0, true));
    assert_eq!(drawn(&mut session), rest);
    assert_eq!(session.state.wm.active_workspace(), 0);
    assert!(session.protocol_error().is_none());
}

#[test]
fn the_overview_is_of_the_output_that_has_the_focus() {
    let (esc, left) = (1, 105);
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    session.state.main_is_alt(false);
    session.state.clock = Clock::new(std::time::Duration::ZERO);
    let on_first = session.open_window(400, 300);
    let (second, _) = second_output(&mut session, 1);
    let press = |session: &mut Session, x: f64, y: f64| {
        session.state.pointer_motion(0, x, y);
        session.state.pointer_button(0, BUTTON_LEFT, true);
        session.state.pointer_button(0, BUTTON_LEFT, false);
    };
    let key = |session: &mut Session, code: u32| {
        session.state.keyboard_key(0, code, true);
        session.state.keyboard_key(0, code, false);
    };
    press(&mut session, 2500.0, 900.0);
    let on_second = session.open_window(400, 300);
    let window = session.state.wm.focused().unwrap();
    assert_eq!(
        session.state.wm.get(window).unwrap().place,
        Place::Screen(second)
    );

    // Opened on the primary output, its overview alone opens, and goes
    // with a press on the other.
    press(&mut session, 1000.0, 700.0);
    session.state.toggle_overview(Some(true));
    assert!(session.state.overview_open(ONLY) && !session.state.overview_open(second));
    press(&mut session, 2500.0, 900.0);
    assert!(!session.state.overview_open(ONLY));
    assert_eq!(session.state.wm.current().id, second);

    // Opened on the other, it is of that one alone: the arrows go
    // nowhere, and a workspace asked for shows on the primary output
    // while it stays open. A press on the primary one closes it.
    session.state.toggle_overview(Some(true));
    assert!(session.state.overview_open(second) && !session.state.overview_open(ONLY));
    // Its one card has the window that is on it, made small; the other
    // output shows its own as it was.
    session.pump();
    let (elements, _) = session.state.scene();
    let drawn = elements.iter().filter(|part| part.key < 1 << 52);
    let widths: Vec<(bool, i32)> = drawn
        .map(|part| (part.rect.x >= 1280, part.rect.w))
        .collect();
    assert!(widths.contains(&(false, 400)), "{widths:?}");
    assert!(widths.iter().any(|&(on, w)| on && w < 400), "{widths:?}");
    key(&mut session, left);
    assert_eq!(session.state.wm.active_workspace(), 0);
    session.state.show_workspace(1);
    assert_eq!(session.state.wm.active_workspace(), 1);
    assert!(session.state.overview_open(second));
    key(&mut session, esc);
    assert!(!session.state.overview_open(second));
    session.state.toggle_overview(Some(true));
    press(&mut session, 1000.0, 700.0);
    assert!(!session.state.overview_open(second));
    drop((on_first, on_second));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_window_that_opens_maximized_fills_what_is_left_when_it_shows() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    toplevel.set_maximized();
    surface.commit();
    let events = session.pump();
    assert_eq!(
        last_toplevel_configure(&events).map(|c| (c.0, c.1)),
        Some((1280, 800))
    );
    // A bar takes its strip before the window has drawn anything.
    let top = Edge(Edge::TOP.0 | ACROSS.0);
    let _bar = session.open_part(Layer::Top, top, (0, 30), 30);
    xdg_surface.ack_configure(last_configure(&events).unwrap());
    session.draw(&surface, 1280, 800);
    // It is told the size that is left, and has it once it has drawn it.
    let events = session.pump();
    assert_eq!(
        last_toplevel_configure(&events).map(|c| (c.0, c.1)),
        Some((1280, 770))
    );
    xdg_surface.ack_configure(last_configure(&events).unwrap());
    session.draw(&surface, 1280, 770);
    session.pump();
    assert_eq!(session.frames(), [Rect::new(0, 30, 1280, 770)]);
    assert!(session.protocol_error().is_none());
    drop(toplevel);
}

#[test]
fn a_fullscreen_window_in_front_tears_once_its_client_said_it_may_and_committed() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    let manager: WpTearingControlManagerV1 = session.bind(1);
    let control = manager.get_tearing_control(&window.surface);
    session.state.set_window_mode(id, Mode::Fullscreen);
    session.pump();
    assert!(!session.state.tears(ONLY));

    control.set_presentation_hint(PresentationHint::Async);
    session.pump();
    assert!(!session.state.tears(ONLY));
    window.surface.commit();
    session.pump();
    assert!(session.state.tears(ONLY));

    // Only while it has all of the screen: beside it there would be
    // things that never said they may tear.
    session.state.set_window_mode(id, Mode::Maximized);
    assert!(!session.state.tears(ONLY));
    session.state.set_window_mode(id, Mode::Fullscreen);
    assert!(session.state.tears(ONLY));

    // And only while it is the one in front.
    session.open_window(200, 100);
    assert!(!session.state.tears(ONLY));
    session.state.focus_window(id);
    assert!(session.state.tears(ONLY));

    control.set_presentation_hint(PresentationHint::Vsync);
    window.surface.commit();
    session.pump();
    assert!(!session.state.tears(ONLY));

    // Without the object to say it with nothing tears, from the next
    // commit on; then there can be another.
    control.set_presentation_hint(PresentationHint::Async);
    window.surface.commit();
    control.destroy();
    session.pump();
    assert!(session.state.tears(ONLY));
    window.surface.commit();
    session.pump();
    assert!(!session.state.tears(ONLY));
    manager.get_tearing_control(&window.surface);
    session.pump();
    assert!(session.protocol_error().is_none());

    // But not two at a time.
    manager.get_tearing_control(&window.surface);
    session.pump();
    let error = wp_tearing_control_manager_v1::Error::TearingControlExists;
    assert_eq!(session.protocol_error(), Some((manager.id(), error.raw())));
}

/// The handle an export was given, among events.
fn handle(events: &[Event]) -> Option<String> {
    events.iter().find_map(|event| match event {
        Event::Foreign(ForeignEvent::ZxdgExportedV2(
            _,
            zxdg_exported_v2::Event::Handle { handle },
        ))
        | Event::ForeignV1(ForeignV1Event::ZxdgExportedV1(
            _,
            zxdg_exported_v1::Event::Handle { handle },
        )) => Some(handle.clone()),
        _ => None,
    })
}

/// How many imports were told their handle stands for nothing.
fn ended(events: &[Event]) -> usize {
    let ended = |event: &&Event| {
        matches!(
            event,
            Event::Foreign(ForeignEvent::ZxdgImportedV2(
                _,
                zxdg_imported_v2::Event::Destroyed
            )) | Event::ForeignV1(ForeignV1Event::ZxdgImportedV1(
                _,
                zxdg_imported_v1::Event::Destroyed
            ))
        )
    };
    events.iter().filter(ended).count()
}

#[test]
fn a_window_of_one_program_can_be_the_parent_of_a_window_of_another() {
    let mut session = Session::new();
    let exporter: ZxdgExporterV2 = session.bind(1);
    let importer: ZxdgImporterV2 = session.bind(1);
    let parent = session.open_window(800, 600);
    let parent_id = session.state.wm.focused().unwrap();
    let dialog = session.open_window(300, 200);
    let dialog_id = session.state.wm.focused().unwrap();
    let parent_of = |session: &Session| session.state.wm.get(dialog_id).unwrap().parent;

    let exported = exporter.export_toplevel(&parent.surface);
    let token = handle(&session.pump()).expect("a handle");
    let imported = importer.import_toplevel(&token);
    imported.set_parent_of(&dialog.surface);
    assert_eq!(ended(&session.pump()), 0);
    assert_eq!(parent_of(&session), Some(parent_id));

    // Destroying the import undoes what it did.
    imported.destroy();
    session.pump();
    assert_eq!(parent_of(&session), None);

    // So does ending the export, and the importer is told.
    let imported = importer.import_toplevel(&token);
    imported.set_parent_of(&dialog.surface);
    session.pump();
    assert_eq!(parent_of(&session), Some(parent_id));
    exported.destroy();
    assert_eq!(ended(&session.pump()), 1);
    assert_eq!(parent_of(&session), None);
    // The handle stands for nothing now, and the import can do nothing.
    imported.set_parent_of(&dialog.surface);
    let again = importer.import_toplevel(&token);
    assert_eq!(ended(&session.pump()), 1);
    assert_eq!(parent_of(&session), None);
    imported.destroy();
    again.destroy();

    // A handle made up stands for nothing either.
    importer.import_toplevel("made up");
    assert_eq!(ended(&session.pump()), 1);

    // The window going away ends its exports.
    exporter.export_toplevel(&parent.surface);
    let token = handle(&session.pump()).expect("a handle");
    let imported = importer.import_toplevel(&token);
    imported.set_parent_of(&dialog.surface);
    session.pump();
    parent.toplevel.destroy();
    assert_eq!(ended(&session.pump()), 1);
    assert_eq!(parent_of(&session), None);
    assert!(session.protocol_error().is_none());

    // Only windows can be exported.
    let compositor: WlCompositor = session.bind(6);
    let surface = compositor.create_surface();
    exporter.export_toplevel(&surface);
    session.pump();
    let error = zxdg_exporter_v2::Error::InvalidSurface as u32;
    assert_eq!(session.protocol_error(), Some((exporter.id(), error)));
}

#[test]
fn the_first_version_does_the_same_and_passes_over_what_is_not_a_window() {
    let mut session = Session::new();
    let exporter: ZxdgExporterV1 = session.bind(1);
    let importer: ZxdgImporterV1 = session.bind(1);
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let parent = session.open_window(800, 600);
    let parent_id = session.state.wm.focused().unwrap();
    exporter.export(&parent.surface);
    let token = handle(&session.pump()).expect("a handle");

    // The parent is set before the dialog shows, as GTK does: it shows
    // in the middle of its parent.
    let imported = importer.import(&token);
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let _toplevel = xdg_surface.get_toplevel();
    imported.set_parent_of(&surface);
    surface.commit();
    let serial = last_configure(&session.pump()).expect("an initial configure");
    xdg_surface.ack_configure(serial);
    session.draw(&surface, 300, 200);
    session.pump();
    let dialog = session.state.wm.focused().unwrap();
    assert_eq!(
        session.state.wm.get(dialog).unwrap().parent,
        Some(parent_id)
    );
    assert_eq!(session.frames()[0], Rect::new(250, 200, 300, 200));

    let other = compositor.create_surface();
    imported.set_parent_of(&other);
    exporter.export(&other);
    let token = handle(&session.pump()).expect("a handle all the same");
    importer.import(&token);
    assert_eq!(ended(&session.pump()), 1);
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_window_takes_no_input_while_its_modal_dialog_is_there() {
    let mut session = Session::new();
    let dialogs: XdgWmDialogV1 = session.bind(1);
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let parent = session.open_window(800, 600);
    let parent_id = session.state.wm.focused().unwrap();

    // The dialog says it is modal before it shows, as toolkits do.
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    toplevel.set_parent(Some(&parent.toplevel));
    let dialog = dialogs.get_xdg_dialog(&toplevel);
    dialog.set_modal();
    surface.commit();
    let serial = last_configure(&session.pump()).expect("an initial configure");
    xdg_surface.ack_configure(serial);
    session.draw(&surface, 300, 200);
    session.pump();
    let dialog_id = session.state.wm.focused().unwrap();
    assert_ne!(dialog_id, parent_id);
    let other = session.open_window(300, 200);
    let other_id = session.state.wm.focused().unwrap();

    // Asked for, the parent passes the focus on.
    session.state.focus_window(parent_id);
    assert_eq!(session.state.wm.focused(), Some(dialog_id));
    session.state.focus_window(other_id);

    // Pressed on, it does the same, and neither the press nor the
    // pointer reaches it.
    session.pump();
    let state = &mut session.state;
    state.pointer_motion(0, 700.0, 500.0);
    assert!(state.seat.focus.is_none(), "the parent is not entered");
    state.pointer_button(0, BUTTON_LEFT, true);
    state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(state.wm.focused(), Some(dialog_id));
    assert_eq!(state.active_window, Some(dialog_id));
    assert!(!state.looks_active(dialog_id), "blinking to be found");
    let pressed = session.pump().into_iter().any(|event| {
        matches!(
            event,
            Event::Wayland(WaylandEvent::WlPointer(_, wl_pointer::Event::Button { .. }))
        )
    });
    assert!(!pressed);

    // Not modal, the parent is a window like any other.
    dialog.unset_modal();
    session.pump();
    let state = &mut session.state;
    assert!(state.seat.focus.is_some(), "entered as soon as it is free");
    state.pointer_button(0, BUTTON_LEFT, true);
    state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(state.wm.focused(), Some(parent_id));

    // Made modal later, the dialog takes the focus from the parent that
    // has it; destroying the dialog object frees the parent again.
    dialog.set_modal();
    session.pump();
    assert_eq!(session.state.wm.focused(), Some(dialog_id));
    dialog.destroy();
    session.pump();
    session.state.focus_window(parent_id);
    assert_eq!(session.state.wm.focused(), Some(parent_id));

    // A window has one dialog object at most.
    dialogs.get_xdg_dialog(&toplevel);
    dialogs.get_xdg_dialog(&toplevel);
    session.pump();
    let error = xdg_wm_dialog_v1::Error::AlreadyUsed as u32;
    assert_eq!(session.protocol_error(), Some((dialogs.id(), error)));
    drop(other);
}

#[test]
fn in_the_overview_a_modal_dialog_is_laid_out_on_what_it_is_for() {
    let (mut session, _seat, _pointer) = overview_session();
    let dialogs: XdgWmDialogV1 = session.bind(1);
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let _other = session.open_window(400, 300);
    let other_id = session.state.wm.focused().unwrap();
    let parent = session.open_window(800, 600);
    let parent_id = session.state.wm.focused().unwrap();
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    toplevel.set_parent(Some(&parent.toplevel));
    dialogs.get_xdg_dialog(&toplevel).set_modal();
    surface.commit();
    let serial = last_configure(&session.pump()).expect("an initial configure");
    xdg_surface.ack_configure(serial);
    session.draw(&surface, 300, 200);
    session.pump();
    let dialog_id = session.state.wm.focused().unwrap();
    let state = &session.state;
    let frame = state.wm.get(parent_id).unwrap().rect;
    let dialog = state.wm.get(dialog_id).unwrap().rect;
    assert!(frame.intersect(dialog).is_some(), "{frame:?} {dialog:?}");

    // Another window in front, which the parent is not to take from.
    session.state.focus_window(other_id);
    session.state.toggle_overview(Some(true));
    let drawn = drawn_windows(&mut session);
    let [parent_tile, dialog_tile, other] = drawn[..] else {
        panic!("three windows drawn: {drawn:?}");
    };
    // Two laid out side by side, the dialog over the parent where it is
    // on it, as small as the parent is drawn.
    assert!(other.intersect(parent_tile).is_none(), "{drawn:?}");
    let by = f64::from(parent_tile.w) / f64::from(frame.w);
    let at = |from: i32, to: i32| (f64::from(to - from) * by).round() as i32;
    let expected = (
        parent_tile.x + at(frame.x, dialog.x),
        parent_tile.y + at(frame.y, dialog.y),
    );
    assert!((dialog_tile.x - expected.0).abs() <= 1, "{drawn:?}");
    assert!((dialog_tile.y - expected.1).abs() <= 1, "{drawn:?}");
    assert!((f64::from(dialog_tile.w) - f64::from(dialog.w) * by).abs() <= 1.0);
    // On the dialog, the button that closes is that of the whole, on the
    // corner of the parent.
    let (x, y) = (dialog_tile.x + 5, dialog_tile.y + 5);
    session.state.pointer_motion(0, f64::from(x), f64::from(y));
    let (elements, _) = session.state.scene();
    let marks = elements.iter().filter(|e| e.key & (1 << 59) != 0);
    let buttons: Vec<Rect> = marks.filter(|e| e.key & 0xf == 2).map(|e| e.rect).collect();
    let [button] = buttons[..] else {
        panic!("one button: {buttons:?}");
    };
    let middle = (button.x + button.w / 2, button.y + button.h / 2);
    let corner = (parent_tile.right(), parent_tile.y);
    assert!((middle.0 - corner.0).abs() <= 1 && (middle.1 - corner.1).abs() <= 1);

    // A click on the parent gives the dialog the focus.
    let (x, y) = (parent_tile.x + 5, parent_tile.bottom() - 5);
    assert!(!dialog_tile.contains(x, y));
    session.state.pointer_motion(0, f64::from(x), f64::from(y));
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(session.state.wm.focused(), Some(dialog_id));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_buffer_comes_to_an_xdg_surface_only_after_its_first_configure() {
    use protocols::xdg_shell::{xdg_surface, xdg_wm_base};

    // Already there when the surface is made one.
    for committed in [false, true] {
        let mut session = Session::new();
        let compositor: WlCompositor = session.bind(6);
        let wm_base: XdgWmBase = session.bind(5);
        let surface = compositor.create_surface();
        let buffer = session.buffer(10, 10, Format::Argb8888);
        surface.attach(Some(&buffer), 0, 0);
        if committed {
            surface.commit();
        }
        let _xdg_surface = wm_base.get_xdg_surface(&surface);
        session.pump();
        let error = xdg_wm_base::Error::InvalidSurfaceState.raw();
        assert_eq!(session.protocol_error(), Some((wm_base.id(), error)));
    }

    // Attached to one that is neither a toplevel nor a popup, and not
    // even committed.
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let surface = compositor.create_surface();
    let xdg = wm_base.get_xdg_surface(&surface);
    let buffer = session.buffer(10, 10, Format::Argb8888);
    surface.attach(Some(&buffer), 0, 0);
    session.pump();
    let error = xdg_surface::Error::UnconfiguredBuffer.raw();
    assert_eq!(session.protocol_error(), Some((xdg.id(), error)));
}

#[test]
fn a_window_belongs_to_neither_itself_nor_one_of_its_own() {
    use protocols::xdg_shell::xdg_toplevel::Error;

    let mut session = Session::new();
    let window = session.open_window(100, 100);
    window.toplevel.set_parent(Some(&window.toplevel));
    session.pump();
    let error = Error::InvalidParent.raw();
    assert_eq!(
        session.protocol_error(),
        Some((window.toplevel.id(), error))
    );

    let mut session = Session::new();
    let parent = session.open_window(100, 100);
    let child = session.open_window(100, 100);
    let grandchild = session.open_window(100, 100);
    child.toplevel.set_parent(Some(&parent.toplevel));
    grandchild.toplevel.set_parent(Some(&child.toplevel));
    session.pump();
    assert_eq!(session.protocol_error(), None);
    parent.toplevel.set_parent(Some(&grandchild.toplevel));
    session.pump();
    assert_eq!(
        session.protocol_error(),
        Some((parent.toplevel.id(), error))
    );
}

#[test]
fn a_decoration_object_is_one_to_a_window_and_goes_before_it() {
    use protocols::xdg_decoration::client::{
        Event as DecorationEvent, ZxdgDecorationManagerV1, zxdg_toplevel_decoration_v1,
    };
    use protocols::xdg_decoration::zxdg_toplevel_decoration_v1::{Error, Mode};

    let mut session = Session::new();
    let manager: ZxdgDecorationManagerV1 = session.bind(1);
    let window = session.open_window(100, 100);
    let _first = manager.get_toplevel_decoration(&window.toplevel);
    let second = manager.get_toplevel_decoration(&window.toplevel);
    session.pump();
    let error = Error::AlreadyConstructed.raw();
    assert_eq!(session.protocol_error(), Some((second.id(), error)));

    // Destroyed the right way round, nothing is wrong. Before that, it
    // hears that the title bar is drawn here.
    let mut session = Session::new();
    let manager: ZxdgDecorationManagerV1 = session.bind(1);
    let window = session.open_window(100, 100);
    let decoration = manager.get_toplevel_decoration(&window.toplevel);
    let told = session.pump().into_iter().any(|event| {
        matches!(
            event,
            Event::Decoration(DecorationEvent::ZxdgToplevelDecorationV1(
                _,
                zxdg_toplevel_decoration_v1::Event::Configure {
                    mode: Mode::ServerSide
                }
            ))
        )
    });
    assert!(told);
    decoration.destroy();
    window.toplevel.destroy();
    session.pump();
    assert_eq!(session.protocol_error(), None);

    let mut session = Session::new();
    let manager: ZxdgDecorationManagerV1 = session.bind(1);
    let window = session.open_window(100, 100);
    let decoration = manager.get_toplevel_decoration(&window.toplevel);
    session.pump();
    window.toplevel.destroy();
    session.pump();
    let error = Error::Orphaned.raw();
    assert_eq!(session.protocol_error(), Some((decoration.id(), error)));
}

#[test]
fn a_window_that_did_not_wait_for_its_first_configure_is_told_what_it_is_to_be() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    // Content with the first commit, which the protocol has it wait for.
    session.draw(&surface, 300, 200);
    let events = session.pump();
    assert_eq!(session.state.wm.len(), 1);
    let (.., states) = last_toplevel_configure(&events).expect("a configure once it shows");
    assert!(states.contains(&ACTIVATED));

    toplevel.set_maximized();
    let events = session.pump();
    let (.., states) = last_toplevel_configure(&events).expect("a configure");
    assert!(states.contains(&MAXIMIZED));
    assert_eq!(session.error, None);
}

/// The states of the last configure among some events.
fn states_of(events: &[Event]) -> Vec<u32> {
    last_toplevel_configure(events).expect("a configure").2
}

const SUSPENDED: u32 = 9;
const CONSTRAINED_LEFT: u32 = 10;
const CONSTRAINED_RIGHT: u32 = 11;
const CONSTRAINED_TOP: u32 = 12;
const CONSTRAINED_BOTTOM: u32 = 13;

#[test]
fn a_window_that_shows_nowhere_is_suspended_until_it_shows_again() {
    let mut session = Session::new();
    let _window = session.open_window_at(6, 200, 100);
    let id = session.state.wm.visible().next().unwrap().id;
    let _old = session.open_window_at(5, 200, 100);
    let old = session.state.wm.visible().last().unwrap().id;
    session.pump();

    session.state.minimize_window(id);
    let events = session.pump();
    assert!(states_of(&events).contains(&SUSPENDED));
    session.state.focus_window(id);
    let events = session.pump();
    assert!(!states_of(&events).contains(&SUSPENDED));

    // Before version 6 it has no such state to be told of.
    session.state.minimize_window(old);
    let events = session.pump();
    assert!(last_toplevel_configure(&events).is_none_or(|told| !told.2.contains(&SUSPENDED)));
}

#[test]
fn a_window_covered_by_another_is_suspended() {
    let mut session = Session::new();
    let _covered = session.open_window_at(6, 200, 100);
    session.pump();
    // In its corner, so that it is over all of the other.
    let on_top = session.open_window(400, 300);
    let id = session.state.wm.visible().last().unwrap().id;
    session
        .state
        .wm
        .move_to(id, oriel::geometry::Point::new(0, 0));
    let compositor: WlCompositor = session.bind(6);
    let region = compositor.create_region();
    region.add(0, 0, 400, 300);
    on_top.surface.set_opaque_region(Some(&region));
    on_top.surface.commit();
    let events = session.pump();
    assert!(states_of(&events).contains(&SUSPENDED));
}

#[test]
fn the_edges_of_a_window_against_the_screen_are_constrained_from_version_7() {
    let mut session = Session::new();
    let _old = session.open_window_at(6, 200, 100);
    let old = session.state.wm.visible().last().unwrap().id;
    let _window = session.open_window_at(7, 200, 100);
    let id = session.state.wm.visible().last().unwrap().id;
    session.pump();

    let constrained = |events: &[Event]| -> Vec<u32> {
        let states = states_of(events);
        states
            .into_iter()
            .filter(|state| *state >= CONSTRAINED_LEFT)
            .collect()
    };
    session.state.set_window_mode(id, Mode::Half(Side::Left));
    let told = constrained(&session.pump());
    assert_eq!(
        told,
        [CONSTRAINED_LEFT, CONSTRAINED_TOP, CONSTRAINED_BOTTOM]
    );
    session.state.set_window_mode(id, Mode::Half(Side::Right));
    let told = constrained(&session.pump());
    assert_eq!(
        told,
        [CONSTRAINED_RIGHT, CONSTRAINED_TOP, CONSTRAINED_BOTTOM]
    );
    session.state.set_window_mode(id, Mode::Maximized);
    let told = constrained(&session.pump());
    let all = [
        CONSTRAINED_LEFT,
        CONSTRAINED_RIGHT,
        CONSTRAINED_TOP,
        CONSTRAINED_BOTTOM,
    ];
    assert_eq!(told, all);
    session.state.set_window_mode(id, Mode::Normal);
    assert!(constrained(&session.pump()).is_empty());

    session.state.set_window_mode(old, Mode::Maximized);
    assert!(constrained(&session.pump()).is_empty());
}

#[test]
fn fingers_let_go_of_the_overview_they_held_whatever_has_the_focus_by_then() {
    use oriel::backend::{Gesture, GestureKind};
    let mut session = Session::new();
    let _window = session.open_window(400, 300);
    let first = session.state.wm.current().id;
    let _ = second_output(&mut session, 1);
    let others: Vec<_> = session.state.wm.screens().iter().map(|s| s.id).collect();
    let second = *others.iter().find(|&&id| id != first).unwrap();
    session.state.toggle_overview(Some(true));
    settle(&mut session);

    // Held on the first screen, which loses the focus to the other
    // while they are down, and let go of: it goes back all the same.
    let gesture = Gesture::Begin(GestureKind::Swipe, 3);
    session.state.pointer_gesture(gesture);
    session.state.pointer_gesture(swiped(0.0, 100.0));
    session.state.wm.set_current(second);
    session.state.pointer_gesture(swiped(0.0, 600.0));
    session.state.pointer_gesture(Gesture::End(false));
    assert!(!session.state.overview_open(first));
    settle(&mut session);
    assert!(!session.state.overviews_moving());
    assert_eq!(session.error, None);
}

#[test]
fn fingers_take_the_overview_no_further_than_its_ends() {
    use oriel::backend::{Gesture, GestureKind};
    let mut session = Session::new();
    let _window = session.open_window(400, 300);
    let screen = session.state.wm.current().id;
    let drawn = |session: &mut Session| {
        session.pump();
        let (elements, _) = session.state.scene();
        let of_window = |part: &&oriel::render::Element| part.key < 1 << 52;
        elements
            .iter()
            .filter(of_window)
            .map(|part| part.rect)
            .collect::<Vec<Rect>>()
    };
    let begin = |session: &mut Session| {
        let gesture = Gesture::Begin(GestureKind::Swipe, 3);
        session.state.pointer_gesture(gesture);
    };
    session.state.toggle_overview(Some(true));
    settle(&mut session);
    let laid = drawn(&mut session);

    // Pushed far past the windows laid out, then back a little, they
    // come back at once.
    begin(&mut session);
    session.state.pointer_gesture(swiped(0.0, -3000.0));
    assert_eq!(drawn(&mut session), laid);
    session.state.pointer_gesture(swiped(0.0, 60.0));
    assert_ne!(drawn(&mut session), laid);

    // Flung down to the desktop, it is gone the moment it gets there,
    // and the windows are there to be pressed on.
    session.state.pointer_gesture(swiped(0.0, 3000.0));
    session.state.pointer_gesture(Gesture::End(false));
    assert!(!session.state.overview_open(screen));
    session.pump();
    assert!(!session.state.overviews_moving());
    let rect = session.state.wm.visible().next().unwrap().rect;
    let hit = session
        .state
        .hit_test(rect.x + rect.w / 2, rect.y + rect.h / 2);
    assert!(!matches!(hit, oriel::input::Hit::Nothing));
    assert_eq!(session.error, None);
}

#[test]
fn in_the_overview_a_window_goes_without_an_effect_and_the_others_make_room_gliding() {
    let dissolve = effect::named("dissolve").unwrap();
    let mut session = Session::with_effects(Chosen {
        open: None,
        close: dissolve,
        menu: None,
        ..Chosen::default()
    });
    let first = session.open_window(400, 300);
    let second = session.open_window(400, 300);
    settle(&mut session);
    session.state.toggle_overview(Some(true));
    settle(&mut session);
    let drawn = |session: &mut Session| {
        session.pump();
        let (elements, _) = session.state.scene();
        let of_window = |part: &&oriel::render::Element| part.key < 1 << 52;
        let effects = elements.iter().filter(|e| e.effect.is_some()).count();
        let rects = elements.iter().filter(of_window).map(|part| part.rect);
        (rects.collect::<Vec<Rect>>(), effects)
    };
    let (side_by_side, _) = drawn(&mut session);
    assert_eq!(side_by_side.len(), 2);

    // Closed, it is gone at once, and the other goes from where it was
    // to where it is laid out alone.
    second.toplevel.destroy();
    second.xdg_surface.destroy();
    second.surface.destroy();
    let (going, effects) = drawn(&mut session);
    assert_eq!(effects, 0);
    let [going] = going[..] else {
        panic!("one window shows: {going:?}");
    };
    let near = |a: &Rect, b: &Rect| (a.x - b.x).abs() <= 4 && (a.y - b.y).abs() <= 4;
    assert!(
        side_by_side.iter().any(|was| near(was, &going)),
        "{going:?} {side_by_side:?}"
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    let (halfway, _) = drawn(&mut session);
    settle(&mut session);
    let (alone, _) = drawn(&mut session);
    let x = |rects: &[Rect]| rects[0].x;
    assert!(
        x(&halfway) != going.x && x(&halfway) != x(&alone),
        "{going:?} {halfway:?} {alone:?}"
    );
    assert!(session.state.overview_open(session.state.wm.current().id));

    // One that comes is laid out among them, and they make room for it.
    let third = session.open_window(400, 300);
    let (made_room, _) = drawn(&mut session);
    assert_eq!(made_room.len(), 2);
    std::thread::sleep(std::time::Duration::from_millis(100));
    let (later, _) = drawn(&mut session);
    let moved = |a: &[Rect], b: &[Rect]| a.iter().zip(b).any(|(a, b)| a != b);
    assert!(moved(&made_room, &later), "{made_room:?} {later:?}");

    // A window that is asked for, as from the bar, takes the overview
    // away as a click on it would.
    settle(&mut session);
    let back = session.state.wm.visible().next().unwrap().id;
    let request = serde_json::json!({"do": "focus-window", "window": back.0});
    ask(&mut session.state, request).unwrap();
    assert_eq!(session.state.wm.focused(), Some(back));
    assert!(!session.state.overview_open(session.state.wm.current().id));
    drop((first, third));
    assert_eq!(session.error, None);
}

#[test]
fn in_the_overview_the_window_under_the_pointer_has_a_button_that_closes_it() {
    use oriel::render::ElementKind;
    use protocols::xdg_shell::client::xdg_toplevel;
    let mut session = Session::new();
    let first = session.open_window(400, 300);
    let second = session.open_window(400, 300);
    settle(&mut session);
    session.state.toggle_overview(Some(true));
    settle(&mut session);
    let scene = |session: &mut Session| {
        session.pump();
        session.state.scene().0
    };
    let elements = scene(&mut session);
    let tiles: Vec<Rect> = elements
        .iter()
        .filter(|e| e.key < 1 << 52)
        .map(|e| e.rect)
        .collect();
    let buttons = |elements: &[oriel::render::Element]| {
        let marks = elements.iter().filter(|e| e.key & (1 << 59) != 0);
        let buttons = marks.filter(|e| e.key & 0xf == 2);
        let colour = |e: &oriel::render::Element| match e.kind {
            ElementKind::Solid { color, .. } => color,
            _ => panic!("a button is all one colour"),
        };
        buttons.map(|e| (e.rect, colour(e))).collect::<Vec<_>>()
    };
    // Off the windows, there is none.
    session.state.pointer_motion(0, 5.0, 5.0);
    assert!(buttons(&scene(&mut session)).is_empty());

    // On one, it is in its top right corner, and turns another colour
    // once the pointer is on it too.
    let tile = tiles[0];
    let middle = (tile.x + tile.w / 2, tile.y + tile.h / 2);
    session
        .state
        .pointer_motion(0, f64::from(middle.0), f64::from(middle.1));
    let away = buttons(&scene(&mut session));
    let [(button, looks)] = away[..] else {
        panic!("one button: {away:?}");
    };
    // Its middle on the corner, partly off the window.
    let at = (button.x + button.w / 2, button.y + button.h / 2);
    assert!((at.0 - tile.right()).abs() <= 1 && (at.1 - tile.y).abs() <= 1);
    use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::Shape;
    assert_ne!(session.state.cursor_shape(), Some(Shape::Pointer));
    session
        .state
        .pointer_motion(0, f64::from(at.0), f64::from(at.1));
    let over = buttons(&scene(&mut session));
    assert_eq!(over.len(), 1);
    assert!(over[0].1 != looks, "{over:?}");
    // A hand, for a button to be pressed, also where it is off the
    // window.
    assert_eq!(session.state.cursor_shape(), Some(Shape::Pointer));
    let off = (button.right() - 3, button.y + 3);
    assert!(!tile.contains(off.0, off.1));
    session
        .state
        .pointer_motion(0, f64::from(off.0), f64::from(off.1));
    assert_eq!(buttons(&scene(&mut session)).len(), 1);
    assert_eq!(session.state.cursor_shape(), Some(Shape::Pointer));
    session
        .state
        .pointer_motion(0, f64::from(at.0), f64::from(at.1));

    // Pressed, the window is asked to close, and the overview stays.
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    let closing = session.pump().iter().any(|event| {
        matches!(
            event,
            Event::Xdg(XdgEvent::XdgToplevel(_, xdg_toplevel::Event::Close))
        )
    });
    assert!(closing);
    assert!(session.state.overview_open(session.state.wm.current().id));
    drop((first, second));
    assert_eq!(session.error, None);
}

#[test]
fn the_overview_lays_out_four_columns_of_as_many_rows_as_there_is_room_for() {
    // A screen 800 high has room for two rows: eight windows of the
    // fourteen show, and the others go.
    let mut session = Session::new();
    let windows: Vec<_> = (0..14).map(|_| session.open_window(300, 200)).collect();
    settle(&mut session);
    let front = session.state.wm.focused();
    session.state.toggle_overview(Some(true));
    settle(&mut session);
    session.pump();
    let (elements, _) = session.state.scene();
    let shown: Vec<_> = elements
        .iter()
        .filter(|e| e.key < 1 << 52 && e.opacity > 0.0)
        .map(|e| e.rect)
        .collect();
    assert_eq!(shown.len(), 8, "{shown:?}");
    let mut lefts: Vec<i32> = shown.iter().map(|rect| rect.x).collect();
    let mut tops: Vec<i32> = shown.iter().map(|rect| rect.y).collect();
    lefts.sort();
    lefts.dedup();
    tops.sort();
    tops.dedup();
    assert!(lefts.len() <= 4 && tops.len() <= 2, "{shown:?}");
    // Opening it changes nothing about the windows.
    assert_eq!(session.state.wm.focused(), front);
    drop(windows);
    assert_eq!(session.error, None);
}

#[test]
fn fingers_pushed_up_from_another_screen_open_the_primary_ones_overview() {
    use oriel::backend::{Gesture, GestureKind};
    let mut session = Session::new();
    let _window = session.open_window(400, 300);
    let first = session.state.wm.primary().id;
    let (second, _) = second_output(&mut session, 1);
    session.state.wm.set_current(second);

    // The turn they begin is of the primary screen, which the overview
    // then takes over, and the focus goes with it.
    let gesture = Gesture::Begin(GestureKind::Swipe, 3);
    session.state.pointer_gesture(gesture);
    session.state.pointer_gesture(swiped(0.0, -3000.0));
    session.state.pointer_gesture(Gesture::End(false));
    assert!(session.state.overview_open(first));
    assert!(!session.state.overview_open(second));
    assert_eq!(session.state.wm.current().id, first);
    // Nothing is left held.
    settle(&mut session);
    assert_eq!(session.error, None);
}

#[test]
fn the_overview_goes_when_the_socket_gives_another_output_the_focus() {
    let mut session = Session::new();
    let _window = session.open_window(400, 300);
    let first = session.state.wm.current().id;
    let _ = second_output(&mut session, 1);
    session.state.toggle_overview(Some(true));
    settle(&mut session);
    assert!(session.state.overview_open(first));

    let name = session.state.outputs[1].name.clone();
    let request = serde_json::json!({"do": "focus-output", "output": name});
    ask(&mut session.state, request).unwrap();
    assert!(!session.state.overview_open(first));
    settle(&mut session);
}

#[test]
fn a_window_dragged_in_the_overview_stays_held_by_its_point_when_it_closes() {
    for maximized in [false, true] {
        let (mut session, _seat, _pointer) = overview_session();
        let shown = session.open_window(400, 300);
        let window = session.state.wm.focused().unwrap();
        // The client follows whatever it is asked for.
        let follow = |session: &mut Session| {
            let events = session.pump();
            if let Some((width, height, _)) = last_toplevel_configure(&events) {
                let serial = last_configure(&events).unwrap();
                shown.xdg_surface.ack_configure(serial);
                session.draw(&shown.surface, width.max(400), height.max(300));
                session.pump();
            }
        };
        if maximized {
            session.state.set_window_mode(window, Mode::Maximized);
            follow(&mut session);
        }
        let frame = session.state.wm.get(window).unwrap().rect;
        session.state.toggle_overview(Some(true));
        let tile = drawn_windows(&mut session)[0];

        // Taken by a point a quarter of the way along it and down, and
        // carried well away from where it is, Escape is pressed.
        let (x, y) = (tile.x + tile.w / 4, tile.y + tile.h / 4);
        session.state.pointer_motion(0, f64::from(x), f64::from(y));
        session.state.pointer_button(0, BUTTON_LEFT, true);
        let (x, y) = (x + 200, y + 100);
        session.state.pointer_motion(0, f64::from(x), f64::from(y));
        tap(&mut session, 1);
        follow(&mut session);
        assert!(!session.state.overview_open(session.state.wm.primary().id));

        // It is moved with the pointer again, held by that point of it,
        // and drawn there, out of whatever it filled.
        let found = session.state.wm.get(window).unwrap().clone();
        assert_eq!(found.mode, Mode::Normal);
        assert_eq!((found.rect.w, found.rect.h), (400, 300), "{frame:?}");
        let near = |a: i32, b: i32| (a - b).abs() <= 2;
        let held = (x - found.rect.x, y - found.rect.y);
        assert!(
            near(held.0, 100) && near(held.1, 75),
            "{held:?} {maximized}"
        );
        assert_eq!(drawn_windows(&mut session)[0], found.rect);
        session.state.pointer_button(0, BUTTON_LEFT, false);
        assert!(session.protocol_error().is_none());
    }
}
