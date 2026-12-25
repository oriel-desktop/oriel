//! Which window is seen, and which has the focus, when one comes to fill
//! a screen, fullscreen or maximized, that another may fill already: one
//! whose program asks for it without having the focus gets in nobody's
//! way, and one the user asks it of comes forward.

use protocols::wayland::client::{WlCompositor, WlOutput};
use protocols::xdg_shell::client::{Event as XdgEvent, XdgWmBase, xdg_surface, xdg_toplevel};
use serde_json::{Value, json};

use oriel::geometry::{Point, Rect};
use oriel::ipc::Queue;
use oriel::protocol::output::OutputId;
use oriel::wm::{Mode, Place, WindowId};

use crate::harness::*;

const FIRST: Rect = Rect::new(0, 0, 1280, 800);
const SECOND: Rect = Rect::new(1280, 0, 1920, 1080);
const BACK: WindowId = WindowId(1);
const FRONT: WindowId = WindowId(2);

/// Has a window be what it was last told to be, if it was told anything.
fn follow(session: &mut Session, window: &Window) {
    let mut size = None;
    let mut last = None;
    for event in session.pump() {
        match event {
            Event::Xdg(XdgEvent::XdgToplevel(
                of,
                xdg_toplevel::Event::Configure { width, height, .. },
            )) if of == window.toplevel => size = Some((width, height)),
            Event::Xdg(XdgEvent::XdgSurface(of, xdg_surface::Event::Configure { serial }))
                if of == window.xdg_surface =>
            {
                last = Some(serial);
            }
            _ => {}
        }
    }
    if let (Some((width, height)), Some(serial)) = (size, last) {
        window.xdg_surface.ack_configure(serial);
        session.draw(&window.surface, width, height);
        session.pump();
    }
}

/// Two windows, the one in front fullscreen.
fn one_fullscreen(session: &mut Session) -> [Window; 2] {
    let back = session.open_window(400, 300);
    let front = session.open_window(400, 300);
    front.toplevel.set_fullscreen(None);
    follow(session, &front);
    assert_eq!(order(session), [BACK, FRONT]);
    assert_eq!(shape(session, FRONT), (Mode::Fullscreen, FIRST));
    [back, front]
}

/// The windows that show, back to front.
fn order(session: &Session) -> Vec<WindowId> {
    session.state.wm.visible().map(|window| window.id).collect()
}

fn shape(session: &Session, window: WindowId) -> (Mode, Rect) {
    let window = session.state.wm.get(window).unwrap();
    (window.mode, window.rect)
}

/// What was told of the focus, of what fills an output, and of windows
/// that want the user's attention.
fn told(session: &mut Session, queue: &Queue) -> Vec<Value> {
    let names = ["focus", "fullscreen", "attention", "workspace"];
    let mut events = heard(session, queue);
    events.retain(|event| names.iter().any(|name| event["event"] == *name));
    events
}

fn attention(window: WindowId) -> Value {
    json!({"event": "attention", "window": window.0})
}

#[test]
fn a_window_behind_that_asks_to_be_fullscreen_is_so_behind() {
    let mut session = Session::new();
    let [back, front] = one_fullscreen(&mut session);
    let queue = session.state.subscribe();
    told(&mut session, &queue);

    back.toplevel.set_fullscreen(None);
    follow(&mut session, &back);
    assert_eq!(shape(&session, BACK), (Mode::Fullscreen, FIRST));
    assert_eq!(shape(&session, FRONT), (Mode::Fullscreen, FIRST));
    assert_eq!(order(&session), [BACK, FRONT]);
    assert_eq!(session.state.wm.focused(), Some(FRONT));
    assert_eq!(told(&mut session, &queue), [attention(BACK)]);
    // Asking again for what it has says nothing more.
    back.toplevel.set_fullscreen(None);
    assert!(told(&mut session, &queue).is_empty());

    // The one with the focus asks for itself, and nobody is told that it
    // wants any.
    front.toplevel.unset_fullscreen();
    follow(&mut session, &front);
    front.toplevel.set_fullscreen(None);
    follow(&mut session, &front);
    let events = told(&mut session, &queue);
    assert!(!events.contains(&attention(FRONT)), "{events:?}");
    assert_eq!(shape(&session, FRONT), (Mode::Fullscreen, FIRST));

    // It leaves as quietly as it came.
    back.toplevel.unset_fullscreen();
    follow(&mut session, &back);
    assert_eq!(
        shape(&session, BACK),
        (Mode::Normal, Rect::new(0, 0, 400, 300))
    );
    assert_eq!(order(&session), [BACK, FRONT]);
    assert_eq!(session.state.wm.focused(), Some(FRONT));
}

#[test]
fn a_window_behind_that_asks_to_be_maximized_is_so_behind() {
    let mut session = Session::new();
    let back = session.open_window(400, 300);
    let front = session.open_window(400, 300);
    let queue = session.state.subscribe();
    told(&mut session, &queue);

    back.toplevel.set_maximized();
    follow(&mut session, &back);
    assert_eq!(shape(&session, BACK), (Mode::Maximized, FIRST));
    assert_eq!(order(&session), [BACK, FRONT]);
    assert_eq!(session.state.wm.focused(), Some(FRONT));
    assert_eq!(told(&mut session, &queue), [attention(BACK)]);
    // Asking again for what it has says nothing more, and neither does
    // filling less of the screen than before.
    back.toplevel.set_maximized();
    assert!(told(&mut session, &queue).is_empty());
    back.toplevel.set_fullscreen(None);
    follow(&mut session, &back);
    assert_eq!(told(&mut session, &queue), [attention(BACK)]);
    for mode in [Mode::Maximized, Mode::Normal] {
        match mode {
            Mode::Maximized => back.toplevel.unset_fullscreen(),
            _ => back.toplevel.unset_maximized(),
        }
        follow(&mut session, &back);
        assert_eq!(shape(&session, BACK).0, mode);
        assert_eq!(order(&session), [BACK, FRONT]);
        assert!(told(&mut session, &queue).is_empty());
    }

    // The one with the focus asks for itself.
    front.toplevel.set_maximized();
    follow(&mut session, &front);
    assert_eq!(shape(&session, FRONT), (Mode::Maximized, FIRST));
    assert!(told(&mut session, &queue).is_empty());
}

#[test]
fn a_minimized_window_that_asks_to_fill_the_screen_stays_out_of_sight() {
    let mut session = Session::new();
    let [back, _front] = one_fullscreen(&mut session);
    session.state.minimize_window(BACK);
    let queue = session.state.subscribe();
    told(&mut session, &queue);

    // Nor does it come back by filling it no longer.
    type Ask = fn(&Window);
    let asks: [(Ask, Mode, bool); 6] = [
        (|w| w.toplevel.set_fullscreen(None), Mode::Fullscreen, true),
        (|w| w.toplevel.unset_fullscreen(), Mode::Normal, false),
        (|w| w.toplevel.set_maximized(), Mode::Maximized, true),
        (|w| w.toplevel.unset_maximized(), Mode::Normal, false),
        (|w| w.toplevel.set_maximized(), Mode::Maximized, true),
        (|w| w.toplevel.set_fullscreen(None), Mode::Fullscreen, true),
    ];
    for (ask, mode, calls) in asks {
        ask(&back);
        follow(&mut session, &back);
        assert_eq!(shape(&session, BACK).0, mode);
        assert_eq!(order(&session), [FRONT]);
        assert_eq!(session.state.wm.focused(), Some(FRONT));
        let said: Vec<Value> = calls.then(|| attention(BACK)).into_iter().collect();
        assert_eq!(told(&mut session, &queue), said);
    }

    // Once the user turns to it, it fills the screen.
    session.state.focus_window(BACK);
    assert_eq!(order(&session), [FRONT, BACK]);
    assert_eq!(shape(&session, BACK), (Mode::Fullscreen, FIRST));
}

#[test]
fn a_window_on_another_workspace_that_names_its_own_screen_stays_there() {
    let mut session = Session::new();
    let (_, output) = second_output(&mut session, 1);
    let own: WlOutput = session.bind(4);
    let [back, _front] = one_fullscreen(&mut session);
    session.state.wm.add_workspace();
    session.state.wm.move_to_workspace(BACK, 1);
    let queue = session.state.subscribe();
    told(&mut session, &queue);

    back.toplevel.set_fullscreen(Some(&own));
    follow(&mut session, &back);
    let place = |session: &Session| session.state.wm.get(BACK).unwrap().place;
    assert_eq!(place(&session), Place::Workspace(1));
    assert_eq!(shape(&session, BACK), (Mode::Fullscreen, FIRST));
    assert_eq!(order(&session), [FRONT]);
    assert_eq!(told(&mut session, &queue), [attention(BACK)]);

    // On the other, which shows nothing else, it is seen, as slides are
    // beside their notes; but the focus stays.
    back.toplevel.set_fullscreen(Some(&output));
    follow(&mut session, &back);
    assert_eq!(shape(&session, BACK), (Mode::Fullscreen, SECOND));
    assert_eq!(order(&session), [BACK, FRONT]);
    assert_eq!(session.state.wm.focused(), Some(FRONT));
    let events = told(&mut session, &queue);
    let fills = |event: &Value| event["event"] == "fullscreen" && event["window"] == BACK.0;
    assert!(events.iter().any(fills), "{events:?}");
    assert!(!events.iter().any(|event| event["event"] == "focus"));
}

#[test]
fn a_window_that_names_a_screen_another_fills_goes_behind_that() {
    let mut session = Session::new();
    let first = session.state.wm.current().id;
    let (second, output) = second_output(&mut session, 1);
    let back = session.open_window(400, 300);
    let front = session.open_window(400, 300);
    front.toplevel.set_fullscreen(Some(&output));
    follow(&mut session, &front);
    session.state.focus_output(first);
    let _user = session.open_window(400, 300);
    let user = WindowId(3);
    let on = |session: &Session, screen| {
        let wm = &session.state.wm;
        let on = wm.on(wm.shown(screen)).map(|window| window.id);
        on.collect::<Vec<_>>()
    };
    assert_eq!(on(&session, first), [BACK, user]);
    assert_eq!(on(&session, second), [FRONT]);

    back.toplevel.set_fullscreen(Some(&output));
    session.state.settle();
    let events = session.pump();
    // It is there before it has drawn anything as large, and so is not
    // seen to go there.
    assert_eq!(shape(&session, BACK), (Mode::Fullscreen, SECOND));
    assert_eq!(on(&session, second), [BACK, FRONT]);
    assert_eq!(session.state.wm.front(second), Some(FRONT));
    assert_eq!(session.state.wm.focused(), Some(user));
    let (width, height, _) = last_toplevel_configure(&events).unwrap();
    assert_eq!((width, height), (1920, 1080));
    back.xdg_surface
        .ack_configure(last_configure(&events).unwrap());
    session.draw(&back.surface, width, height);
    session.pump();
    assert_eq!(shape(&session, BACK), (Mode::Fullscreen, SECOND));

    // Fullscreen no more, it goes back to where it was, behind the window
    // the user is with there.
    back.toplevel.unset_fullscreen();
    follow(&mut session, &back);
    assert_eq!(
        shape(&session, BACK),
        (Mode::Normal, Rect::new(0, 0, 400, 300))
    );
    assert_eq!(on(&session, first), [BACK, user]);
    assert_eq!(on(&session, second), [FRONT]);
    assert_eq!(session.state.wm.focused(), Some(user));
}

#[test]
fn a_fullscreen_window_with_the_focus_goes_to_the_screen_it_names() {
    let mut session = Session::new();
    let (_, output) = second_output(&mut session, 1);
    let [_back, front] = one_fullscreen(&mut session);
    let queue = session.state.subscribe();
    told(&mut session, &queue);
    front.toplevel.set_fullscreen(Some(&output));
    follow(&mut session, &front);
    assert_eq!(shape(&session, FRONT), (Mode::Fullscreen, SECOND));
    assert_eq!(session.state.wm.focused(), Some(FRONT));
    let events = told(&mut session, &queue);
    assert!(!events.contains(&attention(FRONT)), "{events:?}");
}

#[test]
fn a_window_the_user_has_fill_the_screen_comes_forward() {
    for (name, mode) in [
        ("fullscreen", Mode::Fullscreen),
        ("maximized", Mode::Maximized),
    ] {
        let mut session = Session::new();
        let [back, _front] = one_fullscreen(&mut session);
        // Away from the corner it is to go to.
        session.state.wm.move_to(BACK, Point::new(50, 60));
        let queue = session.state.subscribe();
        told(&mut session, &queue);
        let fill = json!({"do": "set-mode", "window": BACK.0, "mode": name});
        assert_eq!(ask(&mut session.state, fill), Ok(Value::Null));
        follow(&mut session, &back);
        assert_eq!(shape(&session, BACK), (mode, FIRST));
        assert_eq!(order(&session), [FRONT, BACK]);
        assert_eq!(session.state.wm.focused(), Some(BACK));
        let events = told(&mut session, &queue);
        assert!(!events.contains(&attention(BACK)), "{events:?}");

        // Filling less of it than before leaves the other where it is.
        for less in ["maximized", "left-half", "normal"] {
            let less = json!({"do": "set-mode", "window": FRONT.0, "mode": less});
            assert_eq!(ask(&mut session.state, less), Ok(Value::Null));
            assert_eq!(order(&session), [FRONT, BACK]);
        }
    }
}

#[test]
fn leaving_fullscreen_for_maximized_takes_no_focus_from_another_screen() {
    let mut session = Session::new();
    let (second, _) = second_output(&mut session, 1);
    let film = session.open_window(400, 300);
    film.toplevel.set_maximized();
    follow(&mut session, &film);
    film.toplevel.set_fullscreen(None);
    follow(&mut session, &film);
    session.state.focus_output(second);
    let _user = session.open_window(400, 300);
    assert_eq!(session.state.wm.focused(), Some(FRONT));

    let leave = json!({"do": "leave-fullscreen", "output": "HEADLESS-1"});
    assert_eq!(ask(&mut session.state, leave), Ok(Value::Null));
    assert_eq!(shape(&session, BACK).0, Mode::Maximized);
    assert_eq!(session.state.wm.focused(), Some(FRONT));
}

/// A window its program has said nothing of yet, not even that it is one
/// to be shown.
fn unopened(session: &mut Session) -> Window {
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    Window {
        surface,
        xdg_surface,
        toplevel,
    }
}

#[test]
fn a_window_opens_on_the_screen_it_named_before_it_was_there() {
    // Whether it asks once it was told what it is to be, or before.
    for told in [false, true] {
        let mut session = Session::new();
        let first = session.state.wm.current().id;
        let (second, output) = second_output(&mut session, 1);
        session.state.focus_output(first);
        let _user = session.open_window(400, 300);
        let window = unopened(&mut session);
        if told {
            window.surface.commit();
            session.pump();
            window.toplevel.set_fullscreen(Some(&output));
        } else {
            window.toplevel.set_fullscreen(Some(&output));
            window.surface.commit();
        }
        // It is told that size at once, and has the focus there as any
        // window that opens has.
        follow(&mut session, &window);
        assert_eq!(shape(&session, FRONT), (Mode::Fullscreen, SECOND));
        assert_eq!(session.state.wm.screen_of(FRONT).id, second);
        assert_eq!(session.state.wm.current().id, second);
        assert_eq!(session.state.wm.focused(), Some(FRONT));
        // That is the screen it opened on, so it stays there when it is
        // fullscreen no more.
        window.toplevel.unset_fullscreen();
        follow(&mut session, &window);
        let (mode, rect) = shape(&session, FRONT);
        assert_eq!(mode, Mode::Normal);
        assert_eq!(rect.intersect(SECOND), Some(rect));
        assert_eq!(session.state.wm.screen_of(FRONT).id, second);
        assert_eq!(session.protocol_error(), None);
    }
}

#[test]
fn a_window_opens_where_the_focus_is_once_the_screen_it_named_means_nothing() {
    type Then = fn(&mut Session, &Window, OutputId);
    let cases: [(Then, Mode); 3] = [
        // The last it asks is what counts.
        (|_, w, _| w.toplevel.set_fullscreen(None), Mode::Fullscreen),
        (|_, w, _| w.toplevel.unset_fullscreen(), Mode::Normal),
        // The screen goes before the window is there.
        (
            |s, _, second| s.state.remove_output(second),
            Mode::Fullscreen,
        ),
    ];
    for (then, mode) in cases {
        let mut session = Session::new();
        let first = session.state.wm.current().id;
        let (second, output) = second_output(&mut session, 1);
        session.state.focus_output(first);
        let window = unopened(&mut session);
        window.toplevel.set_fullscreen(Some(&output));
        window.surface.commit();
        session.pump();
        then(&mut session, &window, second);
        session.pump();
        session.draw(&window.surface, 1280, 800);
        session.pump();
        assert_eq!(shape(&session, BACK).0, mode);
        assert_eq!(session.state.wm.screen_of(BACK).id, first);
        assert_eq!(session.protocol_error(), None);
    }
}

#[test]
fn a_dialog_that_names_a_screen_before_it_is_there_opens_on_that() {
    let mut session = Session::new();
    let first = session.state.wm.current().id;
    let (second, output) = second_output(&mut session, 1);
    session.state.focus_output(first);
    let parent = session.open_window(400, 300);
    let dialog = unopened(&mut session);
    dialog.toplevel.set_parent(Some(&parent.toplevel));
    dialog.toplevel.set_fullscreen(Some(&output));
    dialog.surface.commit();
    follow(&mut session, &dialog);
    assert_eq!(shape(&session, FRONT), (Mode::Fullscreen, SECOND));
    assert_eq!(session.state.wm.screen_of(FRONT).id, second);
    assert_eq!(session.state.wm.focused(), Some(FRONT));
}

#[test]
fn a_window_that_opens_fullscreen_goes_back_to_maximized_if_it_was_to_be_that() {
    type Ask = fn(&Window);
    let cases: [(Ask, Mode); 4] = [
        (|w| w.toplevel.set_fullscreen(None), Mode::Normal),
        (
            |w| {
                w.toplevel.set_maximized();
                w.toplevel.set_fullscreen(None);
            },
            Mode::Maximized,
        ),
        (
            |w| {
                w.toplevel.set_fullscreen(None);
                w.toplevel.set_maximized();
            },
            Mode::Maximized,
        ),
        (
            |w| {
                w.toplevel.set_maximized();
                w.toplevel.set_fullscreen(None);
                w.toplevel.unset_maximized();
            },
            Mode::Normal,
        ),
    ];
    for (ask, beneath) in cases {
        // Whether it leaves before it is there, or after.
        for there in [false, true] {
            let mut session = Session::new();
            let window = unopened(&mut session);
            ask(&window);
            window.surface.commit();
            if there {
                follow(&mut session, &window);
                assert_eq!(shape(&session, BACK), (Mode::Fullscreen, FIRST));
            }
            window.toplevel.unset_fullscreen();
            session.pump();
            session.draw(&window.surface, 1280, 800);
            session.pump();
            assert_eq!(shape(&session, BACK).0, beneath);
        }
    }
}

#[test]
fn a_window_taken_down_starts_out_anew() {
    let mut session = Session::new();
    let first = session.state.wm.current().id;
    let (_, output) = second_output(&mut session, 1);
    let window = unopened(&mut session);
    window.toplevel.set_fullscreen(Some(&output));
    window.surface.commit();
    follow(&mut session, &window);
    assert_eq!(shape(&session, BACK), (Mode::Fullscreen, SECOND));

    window.surface.attach(None, 0, 0);
    window.surface.commit();
    session.pump();
    assert!(session.state.wm.is_empty());
    session.state.focus_output(first);
    session.draw(&window.surface, 400, 300);
    session.pump();
    assert_eq!(shape(&session, FRONT).0, Mode::Normal);
    assert_eq!(session.state.wm.screen_of(FRONT).id, first);
}
