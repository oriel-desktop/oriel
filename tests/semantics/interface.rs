//! What the compositor draws itself and the user works: the task switcher
//! and menus.

use protocols::wayland::client::{
    Event as WaylandEvent, WlCompositor, WlKeyboard, WlPointer, WlSeat, wl_pointer,
};
use protocols::xdg_shell::client::{Event as XdgEvent, xdg_toplevel};

use oriel::effect::{self, Chosen};
use oriel::geometry::{Point, Rect};
use oriel::input::{BUTTON_LEFT, BUTTON_RIGHT, Grab};
use oriel::state::State;
use oriel::wm::{Mode, Side};

use crate::harness::*;
use crate::input::pointer_events;

#[test]
fn a_preview_in_the_task_switcher_hides_nothing_behind_it() {
    const ALT: u32 = 56;
    const TAB: u32 = 15;
    let mut session = Session::new();
    // A large window that lets nothing through, and a small one over it.
    let large = session.open_window(600, 400);
    let compositor: WlCompositor = session.bind(6);
    let region = compositor.create_region();
    region.add(0, 0, 600, 400);
    large.surface.set_opaque_region(Some(&region));
    session.draw(&large.surface, 600, 400);
    session.pump();
    let small = session.open_window(100, 100);
    let shown = session.state.scene().1.len();
    assert_eq!(shown, 2);
    ask(
        &mut session.state,
        serde_json::json!({ "do": "switcher", "on": true }),
    )
    .unwrap();
    // The large one is selected, and drawn a second time as it is.
    session.state.keyboard_key(0, ALT, true);
    session.state.keyboard_key(0, TAB, true);
    session.state.keyboard_key(0, TAB, false);
    assert_eq!(session.state.switcher_entries().len(), 2);
    // Once the switcher has come and its row is at rest.
    std::thread::sleep(session.state.clock.glide() * 2);
    session.state.clock.tick();
    assert_eq!(session.state.scene().1.len(), shown, "both still show");
    session.state.keyboard_key(0, ALT, false);
    drop((large, small));
}

#[test]
fn the_task_switcher_lists_windows_and_gives_the_chosen_one_the_focus() {
    const ALT: u32 = 56;
    const TAB: u32 = 15;
    const SHIFT: u32 = 42;
    const SUPER: u32 = 125;
    const ESC: u32 = 1;
    const LEFT: u32 = 105;
    const RIGHT: u32 = 106;
    let mut session = Session::new();
    let first = session.open_window(300, 200);
    let second = session.open_window(300, 200);
    let third = session.open_window(300, 200);
    let focused = |session: &Session| {
        let window = session.state.wm.focused().unwrap();
        session.state.wm.get(window).unwrap().rect.x / 32
    };
    assert_eq!(focused(&session), 2, "the third window, opened last");
    let tap = |session: &mut Session, key: u32| {
        session.state.keyboard_key(0, key, true);
        session.state.keyboard_key(0, key, false);
    };
    // Which entry is in the middle of the output, where the mark is.
    let selected = |session: &Session| {
        let output = session.state.wm.current().rect;
        let middle = output.x + output.w / 2;
        let entries = session.state.switcher_entries();
        let centred = |(_, entry): &(_, Rect)| (entry.x + entry.w / 2 - middle).abs() <= 1;
        entries.iter().position(centred)
    };

    // Alt+Tab opens nothing until the interface asks for the switcher.
    session.state.keyboard_key(0, ALT, true);
    tap(&mut session, TAB);
    session.state.keyboard_key(0, ALT, false);
    assert!(session.state.switcher_entries().is_empty());
    assert_eq!(focused(&session), 2);
    ask(
        &mut session.state,
        serde_json::json!({ "do": "switcher", "on": true }),
    )
    .unwrap();

    // Alt+Tab: open while Alt is held, one entry per window, the focus
    // moves when Alt is let go.
    session.state.keyboard_key(0, ALT, true);
    tap(&mut session, TAB);
    let entries = session.state.switcher_entries();
    assert_eq!(entries.len(), 3);
    // In a row, one beside the other, across the middle of the output.
    assert!(
        entries
            .windows(2)
            .all(|pair| pair[0].1.right() <= pair[1].1.x)
    );
    let output = session.state.wm.current().rect;
    let (_, entry) = entries[1];
    assert!(entry.y > output.y + output.h / 4 && entry.bottom() < output.bottom());
    assert_eq!(selected(&session), Some(1), "the one used before");
    assert_eq!(focused(&session), 2, "not before Alt is released");
    session.state.keyboard_key(0, ALT, false);
    assert!(session.state.switcher_entries().is_empty());
    assert_eq!(focused(&session), 1, "the one used before");

    // The row slides under the mark: further with every Tab, back with
    // Shift, around its ends, and with the arrows too.
    session.state.keyboard_key(0, ALT, true);
    tap(&mut session, TAB);
    tap(&mut session, TAB);
    assert_eq!(selected(&session), Some(2));
    tap(&mut session, TAB);
    assert_eq!(selected(&session), Some(0), "around the end");
    session.state.keyboard_key(0, SHIFT, true);
    tap(&mut session, TAB);
    session.state.keyboard_key(0, SHIFT, false);
    assert_eq!(selected(&session), Some(2), "and back");
    tap(&mut session, LEFT);
    assert_eq!(selected(&session), Some(1));
    tap(&mut session, RIGHT);
    assert_eq!(selected(&session), Some(2));
    session.state.keyboard_key(0, ALT, false);
    assert!(session.state.switcher_entries().is_empty());
    assert_eq!(focused(&session), 0, "two steps along the row");

    // Escape does not close it: only letting go of Alt does.
    session.state.keyboard_key(0, ALT, true);
    tap(&mut session, TAB);
    tap(&mut session, ESC);
    assert_eq!(session.state.switcher_entries().len(), 3);
    session.state.keyboard_key(0, ALT, false);
    assert!(session.state.switcher_entries().is_empty());
    assert_eq!(focused(&session), 1, "the one used before");

    // A tap on Super opens nothing.
    tap(&mut session, SUPER);
    assert!(session.state.switcher_entries().is_empty());

    // Asked not to be, one that is open goes, and no window is chosen.
    session.state.keyboard_key(0, ALT, true);
    tap(&mut session, TAB);
    assert_eq!(session.state.switcher_entries().len(), 3);
    ask(
        &mut session.state,
        serde_json::json!({ "do": "switcher", "on": false }),
    )
    .unwrap();
    assert!(!session.state.switcher_open());
    tap(&mut session, TAB);
    session.state.keyboard_key(0, ALT, false);
    assert!(!session.state.switcher_open());
    assert_eq!(focused(&session), 1, "as it was");
    session.pump();
    assert_eq!(session.error, None);
    drop((first, second, third));
}

#[test]
fn a_menu_has_the_pointer_and_the_keys_until_something_in_it_is_chosen() {
    use oriel::scene::menu::{Item, Mark, Menu, MenuKey};
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let _keyboard: WlKeyboard = seat.get_keyboard();
    session.pump();

    // Four entries and a line; the third opens a menu of two, and the
    // last cannot be chosen. Without a renderer nothing says how wide
    // the words are, so every menu is as narrow as menus get, 180, its
    // entries 22 high under 5 of room, the line 11.
    // What is chosen shows by what it does to the window the menu is
    // of: the entries are those the menu of a window has for filling
    // the area, going out of sight and going back to its own size.
    let (first, on, other, never) = (5, 4, 1, 6);
    let id = session.state.wm.focused().unwrap();
    let entries = |state: &mut State| {
        let mut more = Item::new(0, "More");
        let mut marked = Item::new(on, "On");
        marked.mark = Mark::Radio;
        more.children = vec![marked, Item::new(other, "Other")];
        let items = vec![
            Item::new(first, "First"),
            Item::separator(),
            more,
            Item::new(never, "Never").disabled(),
        ];
        state.open_menu(Menu::new(id, items, Point::new(500, 400)));
    };
    let click = |state: &mut State, x: f64, y: f64| {
        state.pointer_motion(0, x, y);
        state.pointer_button(0, BUTTON_LEFT, true);
        state.pointer_button(0, BUTTON_LEFT, false);
    };
    // The entry that was chosen since this was last asked, if one was:
    // the window is half the screen again afterwards, which none of
    // them makes it.
    let picked = |state: &mut State| {
        let window = state.wm.get(id).unwrap();
        let chosen = match (window.minimized, window.mode) {
            (true, _) => Some(on),
            (false, Mode::Maximized) => Some(first),
            (false, Mode::Normal) => Some(other),
            _ => None,
        };
        state.wm.set_minimized(id, false);
        state.set_window_mode(id, Mode::Half(Side::Left));
        state.settle();
        chosen
    };
    let state = &mut session.state;
    picked(state);

    // The first entry, by the pointer.
    entries(state);
    click(state, 520.0, 420.0);
    assert_eq!(picked(state), Some(first));
    assert!(state.menu().is_none());

    // The entry that opens a menu opens it when the pointer is on it,
    // beside itself; an entry of that one is chosen there.
    entries(state);
    state.pointer_motion(0, 520.0, 400.0 + 5.0 + 22.0 + 11.0 + 11.0);
    click(
        state,
        500.0 + 180.0 + 20.0,
        400.0 + 22.0 + 11.0 + 5.0 + 22.0 + 11.0,
    );
    assert_eq!(picked(state), Some(other));

    // One that cannot be chosen is not, and neither is the line; the
    // menu stays.
    entries(state);
    click(state, 520.0, 400.0 + 6.0 + 28.0 + 9.0 + 28.0 + 14.0);
    click(state, 520.0, 400.0 + 6.0 + 28.0 + 4.0);
    assert_eq!(picked(state), None);
    assert!(state.menu().is_some());
    // A press anywhere else closes it, and reaches nothing: the window
    // under it neither gets the focus back nor hears of the button.
    session.pump();
    click(&mut session.state, 100.0, 50.0);
    assert!(session.state.menu().is_none());
    let events = session.pump();
    let button = |event: &Event| match event {
        Event::Wayland(WaylandEvent::WlPointer(_, event)) => {
            matches!(event, wl_pointer::Event::Button { .. })
        }
        _ => false,
    };
    assert!(!events.iter().any(button), "{events:?}");

    // By the keys: down past the line, into the menu, down, and choose.
    let state = &mut session.state;
    entries(state);
    for key in [
        MenuKey::Down,
        MenuKey::Down,
        MenuKey::In,
        MenuKey::Down,
        MenuKey::Choose,
    ] {
        state.menu_key(key);
    }
    assert_eq!(picked(state), Some(other));
    // Up from nowhere is the last entry that can be chosen; out of the
    // menu it opens is back on it; and there is a key that closes.
    entries(state);
    for key in [
        MenuKey::Up,
        MenuKey::In,
        MenuKey::Out,
        MenuKey::Choose,
        MenuKey::Choose,
    ] {
        state.menu_key(key);
    }
    assert_eq!(picked(state), Some(on));
    entries(state);
    state.menu_key(MenuKey::Close);
    assert!(state.menu().is_none());
    assert_eq!(picked(state), None);

    // While it is open the keys are its own: the window hears of none.
    session.pump();
    entries(&mut session.state);
    session.state.keyboard_key(0, 30, true);
    session.state.keyboard_key(0, 30, false);
    session.state.keyboard_key(0, 1, true);
    session.state.keyboard_key(0, 1, false);
    assert!(session.state.menu().is_none());
    assert!(keys(&session.pump()).is_empty());
    drop(window);
}

#[test]
fn a_menu_goes_when_a_window_comes_to_fill_its_screen() {
    use oriel::scene::menu::{Item, Menu};
    let mut session = Session::new();
    let (second, _) = second_output(&mut session, 1);
    let on_second = session.state.wm.screen(second).unwrap().rect;
    let on_second = Point::new(on_second.x + 100, on_second.y + 100);
    let on_first = Point::new(100, 100);
    let first = session.open_window(400, 300);
    let first_id = session.state.wm.focused().unwrap();
    // A menu of the first window, of entries that mean nothing to it.
    let menu = |state: &mut State, at: Point| {
        let items = vec![Item::new(50, "One"), Item::new(51, "Two")];
        state.open_menu(Menu::new(first_id, items, at));
    };

    // One that fills another screen leaves it be.
    menu(&mut session.state, on_second);
    first.toplevel.set_fullscreen(None);
    session.pump();
    assert_eq!(
        session.state.wm.get(first_id).unwrap().mode,
        Mode::Fullscreen
    );
    assert!(session.state.menu().is_some());

    // One there already when it opened leaves it be too.
    menu(&mut session.state, on_first);
    session.state.settle();
    assert!(session.state.menu().is_some());

    // Another one that comes to fill its screen closes it.
    let second_window = session.open_window(200, 100);
    let second_id = session.state.wm.focused().unwrap();
    assert!(session.state.menu().is_some());
    second_window.toplevel.set_fullscreen(None);
    session.pump();
    assert!(session.state.menu().is_none());

    // As does one that was there, not filling it, when it opened.
    session.state.set_window_mode(second_id, Mode::Normal);
    menu(&mut session.state, on_first);
    session.state.set_window_mode(second_id, Mode::Fullscreen);
    assert!(session.state.menu().is_none());
}

#[test]
fn a_menu_goes_when_a_part_of_the_desktop_takes_the_keyboard() {
    use protocols::wlr_layer_shell_v1::zwlr_layer_shell_v1::Layer;
    use protocols::wlr_layer_shell_v1::zwlr_layer_surface_v1::{
        Anchor as Edge, KeyboardInteractivity as Keys,
    };
    let mut session = Session::new();
    let _window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    let at = Point::new(100, 100);
    let edges = Edge(Edge::TOP.0 | Edge::LEFT.0);

    let open = |session: &mut Session| {
        session.state.open_window_menu(id, at);
        session.state.settle();
        assert!(session.state.menu().is_some());
    };

    // One that takes it only when pressed on leaves it be.
    let chooser = session.open_part_with(Layer::Overlay, edges, (300, 200), 0, Keys::OnDemand);
    open(&mut session);
    assert!(session.state.menu().is_some());
    // When it comes to have it for as long as it shows, the menu goes,
    // as what a piece of the screen is chosen with asks once the screens
    // stand still: the menu is in the picture, and the keys and the
    // first press are for choosing.
    chooser.layer.set_keyboard_interactivity(Keys::Exclusive);
    chooser.surface.commit();
    session.pump();
    assert!(session.state.menu().is_none());
    // One that was there when the menu opened leaves it be, and so does
    // one that comes behind it, which the keys do not go to.
    open(&mut session);
    let _behind = session.open_part_with(Layer::Top, edges, (300, 200), 0, Keys::Exclusive);
    assert!(session.state.menu().is_some());
    // One that comes in front of it, as a launcher or a question does,
    // closes it.
    let _launcher = session.open_part_with(Layer::Overlay, edges, (300, 200), 0, Keys::Exclusive);
    assert!(session.state.menu().is_none());

    // Locking closes it too.
    session.state.open_window_menu(id, at);
    let _lock = session.lock();
    assert!(session.state.menu().is_none());
}

#[test]
fn the_menu_of_a_window_goes_when_the_overview_opens() {
    use oriel::backend::{Gesture, GestureKind};
    let mut session = Session::new();
    let _window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    let at = Point::new(100, 100);

    // Opened as the interface asks for it.
    session.state.open_window_menu(id, at);
    session.state.settle();
    assert!(session.state.menu().is_some());
    session.state.toggle_overview(Some(true));
    session.state.settle();
    assert!(session.state.menu().is_none());
    session.state.toggle_overview(Some(false));
    std::thread::sleep(std::time::Duration::from_millis(600));
    session.pump();

    // Or by three fingers pushed up through the cards.
    session.state.open_window_menu(id, at);
    session.state.settle();
    assert!(session.state.menu().is_some());
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Swipe, 3));
    session.state.pointer_gesture(swiped(0.0, -400.0));
    session.state.settle();
    assert!(session.state.menu().is_none());
    session.state.pointer_gesture(Gesture::End(false));
}

#[test]
fn the_menu_of_a_window_goes_with_it() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    session.state.open_window_menu(id, Point::new(100, 100));
    assert!(session.state.menu().is_some());
    window.toplevel.destroy();
    session.pump();
    assert!(session.state.wm.get(id).is_none());
    assert!(session.state.menu().is_none());
}

#[test]
fn the_title_bar_the_compositor_draws_has_a_menu_of_what_to_do_with_the_window() {
    let mut session = Session::new();
    let _window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    let frame = session.frames()[0];
    let click = |state: &mut State, button: u32, x: i32, y: i32| {
        state.pointer_motion(0, f64::from(x), f64::from(y));
        state.pointer_button(0, button, true);
        state.pointer_button(0, button, false);
    };
    // Asks on the title bar, and chooses the entry so far down the
    // menu, which opens where it was asked for: every entry 22 high
    // under 5 of room, and a line of 11 on either side of the workspaces,
    // which are before the last.
    let (restore, moving, minimize, maximize, close) = (0, 1, 3, 4, 6);
    let choose = |state: &mut State, entry: i32| {
        let frame = state.wm.get(id).unwrap().rect;
        let (x, y) = (frame.x + 50, frame.y + 10);
        click(state, BUTTON_RIGHT, x, y);
        assert_eq!(state.menu().map(|menu| menu.window), Some(id));
        let line = if entry == close { 2 * 11 } else { 0 };
        click(state, BUTTON_LEFT, x + 20, y + 5 + entry * 22 + line + 11);
    };
    let mode = |state: &State| state.wm.get(id).unwrap().mode;
    let state = &mut session.state;

    // A window that draws its own title bar is asked itself.
    click(state, BUTTON_RIGHT, frame.x + 50, frame.y + 10);
    assert!(state.menu().is_none());
    for toplevel in state.toplevels_mut() {
        toplevel.ssd = true;
    }

    // At its own size there is nothing to go back to: the entry is not
    // chosen, and the menu stays.
    choose(state, restore);
    assert!(state.menu().is_some() && mode(state) == Mode::Normal);
    click(state, BUTTON_LEFT, frame.x + 20, frame.bottom() + 20);
    assert!(state.menu().is_none());
    // Filling the area, it is neither moved nor made to fill it again.
    choose(state, maximize);
    assert!(state.menu().is_none() && mode(state) == Mode::Maximized);
    for entry in [maximize, moving] {
        choose(state, entry);
        assert!(state.menu().is_some() && state.grab() == Grab::None);
        assert_eq!(mode(state), Mode::Maximized);
    }
    choose(state, restore);
    assert_eq!(
        (mode(state), state.wm.get(id).unwrap().rect),
        (Mode::Normal, frame)
    );

    // Moved from the menu, it follows the pointer, no button held, until
    // one is pressed and let go.
    choose(state, moving);
    assert!(matches!(state.grab(), Grab::Move { window, .. } if window == id));
    let (x, y) = state.pointer();
    state.pointer_motion(0, x + 100.0, y + 50.0);
    assert_eq!(state.wm.get(id).unwrap().rect, frame.translate(100, 50));
    state.pointer_button(0, BUTTON_LEFT, true);
    state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(state.grab(), Grab::None);
    assert_eq!(state.wm.get(id).unwrap().rect, frame.translate(100, 50));

    // Out of sight, and closed, which is up to the program.
    session.pump();
    choose(&mut session.state, close);
    let closed = |event: &Event| {
        matches!(
            event,
            Event::Xdg(XdgEvent::XdgToplevel(_, xdg_toplevel::Event::Close))
        )
    };
    let events = session.pump();
    assert!(events.iter().any(closed), "{events:?}");
    choose(&mut session.state, minimize);
    assert!(session.frames().is_empty());
    assert_eq!(session.error, None);
}

#[test]
fn a_menu_comes_and_goes_in_the_effect_menus_have() {
    use oriel::scene::menu::{Item, Menu, MenuKey};
    let fade = effect::named("fade").unwrap();
    assert_eq!(Chosen::default().menu, fade);
    let mut session = Session::with_effects(Chosen {
        open: None,
        close: None,
        ..Chosen::default()
    });
    let effects = |session: &Session| {
        let (elements, _) = session.state.scene();
        let effects = elements.into_iter().filter_map(|element| element.effect);
        effects.collect::<Vec<_>>()
    };
    // A menu of a window, of entries that mean nothing to it: what is
    // chosen comes to nothing. The window is out of the menu's way.
    let open = |session: &mut Session| {
        let _window = session.open_window(400, 300);
        let id = session.state.wm.focused().unwrap();
        let items = vec![Item::new(50, "One"), Item::new(51, "Two")];
        let menu = Menu::new(id, items, Point::new(500, 400));
        session.state.open_menu(menu);
        _window
    };

    // Coming, all of it is in the effect, about the menu as a whole.
    let _window = open(&mut session);
    session.pump();
    let coming = effects(&session);
    assert!(!coming.is_empty());
    let frame = coming[0].frame;
    assert!(frame.x == 500 && frame.y == 400 && frame.w >= 180);
    for effect in &coming {
        assert_eq!(
            (Some(effect.id), effect.leaving, effect.frame),
            (fade, false, frame)
        );
    }
    // It is there to be used at once all the same.
    session.state.menu_key(MenuKey::Down);
    session.state.menu_key(MenuKey::Choose);
    assert!(session.state.menu().is_none());
    // Gone, what it looked like goes in the same effect, and is no
    // longer anything to the pointer.
    session.pump();
    let going = effects(&session);
    assert!(!going.is_empty());
    assert!(
        going
            .iter()
            .all(|effect| effect.leaving && effect.frame == frame)
    );
    assert!(matches!(
        session.state.hit_test(520, 420),
        oriel::input::Hit::Nothing
    ));
    std::thread::sleep(std::time::Duration::from_millis(260));
    session.pump();
    assert!(effects(&session).is_empty() && !session.state.effects_running());

    // With windows that do not glide nothing takes any time.
    let mut session = Session::with_effects(Chosen {
        duration_ms: 0,
        ..Chosen::default()
    });
    let _window = open(&mut session);
    session.pump();
    assert!(effects(&session).is_empty() && !session.state.effects_running());
    let with_menu = session.state.scene().0.len();
    session.state.close_menu();
    session.pump();
    assert!(session.state.scene().0.len() < with_menu);
    assert!(effects(&session).is_empty() && !session.state.effects_running());
}

#[test]
fn a_window_that_draws_its_own_title_bar_asks_for_the_menu_of_the_window() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer = seat.get_pointer();
    let window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    session.state.pointer_motion(0, 50.0, 10.0);
    session.state.pointer_button(0, BUTTON_RIGHT, true);
    assert_eq!(
        pointer_events(session.pump()),
        ["motion 50,10", "frame", "frame"]
    );

    // The menu opens where the client says, and has the pointer and the
    // button that is held from then on.
    window.toplevel.show_window_menu(&seat, 0, 50, 10);
    assert_eq!(pointer_events(session.pump()), ["leave", "frame"]);
    let of = |state: &State| state.menu().map(|menu| menu.window);
    assert_eq!(of(&session.state), Some(id));
    session.state.pointer_button(0, BUTTON_RIGHT, false);
    assert_eq!(of(&session.state), Some(id));
    assert!(pointer_events(session.pump()).is_empty());

    // The entry that puts the window out of sight: the fourth, each 22
    // high under 5 of room.
    session
        .state
        .pointer_motion(0, 70.0, f64::from(10 + 5 + 3 * 22 + 11));
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert!(session.state.menu().is_none());
    assert!(session.frames().is_empty());
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn the_menu_of_a_window_moves_it_to_another_workspace() {
    use oriel::scene::menu::MenuKey;
    let mut session = Session::new();
    let _window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();

    // Down past moving, resizing, minimizing and filling the area to the
    // workspaces, into them past the one the window is on, which cannot
    // be chosen, onto the second.
    session.state.open_window_menu(id, Point::new(50, 10));
    for _ in 0..5 {
        session.state.menu_key(MenuKey::Down);
    }
    session.state.menu_key(MenuKey::In);
    session.state.menu_key(MenuKey::Choose);
    assert!(session.state.menu().is_none());
    assert_eq!(session.state.wm.get(id).unwrap().workspace(), Some(1));
    // The workspace shown stays, and the window no longer has the focus.
    assert_eq!(session.state.wm.active_workspace(), 0);
    assert_ne!(session.state.wm.focused(), Some(id));
    session.pump();
    assert_eq!(session.protocol_error(), None);
}
