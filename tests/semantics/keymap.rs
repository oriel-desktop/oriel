//! Keymaps: which one an application reads its keys with, when they come
//! from more than one keyboard.

use std::os::fd::AsFd;

use protocols::input_method_v2::client::{
    Event as MethodEvent, ZwpInputMethodManagerV2, zwp_input_method_keyboard_grab_v2 as grab,
};
use protocols::virtual_keyboard_v1::client::{ZwpVirtualKeyboardManagerV1, ZwpVirtualKeyboardV1};
use protocols::wayland::client::{Event as WaylandEvent, WlSeat, wl_keyboard};
use protocols::wayland::wl_keyboard::KeymapFormat;

use oriel::input::keyboard::{Keyboard, Leds, Mods};
use oriel::ipc::Context;
use oriel::settings;
use xkbcommon::xkb::keysyms;

use serde_json::json;

use crate::harness::*;
use crate::input::{bind_shortcut, shortcuts_told};

/// What the keyboard of the client was told, in words, with keymaps by
/// the name of their first layout.
fn keyboard_events(events: Vec<Event>) -> Vec<String> {
    let mut seen = Vec::new();
    for event in events {
        let Event::Wayland(WaylandEvent::WlKeyboard(_, event)) = event else {
            continue;
        };
        seen.push(match event {
            wl_keyboard::Event::Keymap { fd, size, .. } => {
                format!("keymap {}", keymap_layout(fd, size))
            }
            wl_keyboard::Event::Modifiers { group, .. } => format!("modifiers {group}"),
            wl_keyboard::Event::Key { key, state, .. } => format!("key {key} {state:?}"),
            _ => continue,
        });
    }
    seen
}

/// A client with a window that has the keyboard, and a virtual keyboard
/// with the keymap of a layout.
fn pressing(layout: &str) -> (Session, ZwpVirtualKeyboardV1) {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    let keyboards: ZwpVirtualKeyboardManagerV1 = session.bind(1);
    session.open_window(300, 200);
    let pressing = keyboards.create_virtual_keyboard(&seat);
    let (fd, size) = keymap_file(layout);
    pressing.keymap(KeymapFormat::XkbV1, fd.as_fd(), size);
    session.pump();
    (session, pressing)
}

/// The name of the layout of the keyboard there is.
fn ours() -> String {
    let (fd, size) = keymap_file("");
    format!("keymap {}", keymap_layout(fd, size))
}

#[test]
fn a_virtual_keyboard_with_the_keymap_there_is_hands_over_none() {
    let (mut session, pressing) = pressing("");
    pressing.key(0, 30, 1);
    pressing.key(0, 30, 0);
    assert_eq!(
        keyboard_events(session.pump()),
        ["key 30 Pressed", "key 30 Released"]
    );
    assert_eq!(session.error, None);
}

#[test]
fn the_keys_of_a_virtual_keyboard_are_read_with_its_keymap() {
    let (mut session, pressing) = pressing("de");
    assert_ne!(ours(), "keymap German");

    // The application is handed the keymap before the first key, once.
    pressing.key(0, 21, 1);
    pressing.key(0, 21, 0);
    pressing.key(0, 21, 1);
    assert_eq!(
        keyboard_events(session.pump()),
        [
            "keymap German",
            "modifiers 0",
            "key 21 Pressed",
            "key 21 Released",
            "key 21 Pressed",
        ]
    );

    // A key of the keyboard there is brings its keymap back.
    tap(&mut session, 21);
    assert_eq!(
        keyboard_events(session.pump()),
        [
            ours().as_str(),
            "modifiers 0",
            "key 21 Pressed",
            "key 21 Released"
        ]
    );

    // Modifiers are read with the keymap too, and told once.
    pressing.modifiers(1, 0, 0, 0);
    assert_eq!(
        keyboard_events(session.pump()),
        ["keymap German", "modifiers 0"]
    );
    assert_eq!(session.error, None);
}

#[test]
fn a_virtual_keyboard_whose_keymap_is_no_use_has_its_keys_refused() {
    let (mut session, pressing) = pressing("");
    let (fd, _) = keymap_file("");
    pressing.keymap(KeymapFormat::XkbV1, fd.as_fd(), 0);
    pressing.key(0, 30, 1);
    session.pump();
    assert!(session.protocol_error().is_some());
}

#[test]
fn a_new_keymap_reaches_the_applications_and_the_input_method() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    let methods: ZwpInputMethodManagerV2 = session.bind(1);
    session.open_window(300, 200);
    let _grabbed = methods.get_input_method(&seat).grab_keyboard();
    session.pump();

    let (fd, size) = keymap_file("de");
    session
        .state
        .set_keymap(Keyboard::from_file(fd, size).unwrap());
    let events = session.pump();
    let grabbed = |event: &Event| match event {
        Event::Method(MethodEvent::ZwpInputMethodKeyboardGrabV2(_, event)) => match event {
            grab::Event::Keymap { .. } => Some("keymap"),
            grab::Event::Modifiers { .. } => Some("modifiers"),
            _ => None,
        },
        _ => None,
    };
    let method: Vec<_> = events.iter().filter_map(grabbed).collect();
    assert_eq!(method, ["keymap", "modifiers"]);
    assert_eq!(keyboard_events(events), ["keymap German", "modifiers 0"]);
}

/// Gives the keyboard there is the layouts given, and turns it to the
/// one counted from 0.
fn layouts(session: &mut Session, layouts: &str, layout: u32) {
    let (fd, size) = keymap_file(layouts);
    session
        .state
        .set_keymap(Keyboard::from_file(fd, size).unwrap());
    session.state.keyboard_modifiers(0, 0, 0, layout);
}

#[test]
fn keys_are_bound_by_the_latin_letters_they_write_in_another_layout() {
    const V: u32 = 47;
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    session.open_window(300, 200);
    layouts(&mut session, "us,ru", 1);
    session.pump();
    let keyboard = &session.state.seat.keyboard;
    assert_eq!(keyboard.base_sym(V), keysyms::KEY_v);
    assert_eq!(keyboard.code_of(keysyms::KEY_v), Some((V, 0)));
    // What has no letter is what it is.
    assert_eq!(keyboard.base_sym(1), keysyms::KEY_Escape);

    // Ctrl+V pressed for the application is pressed in the layout that
    // writes V, and the one in use is back after.
    let ctrl = Mods {
        ctrl: true,
        ..Mods::default()
    };
    session.state.send_shortcut(ctrl, keysyms::KEY_v).unwrap();
    assert_eq!(
        keyboard_events(session.pump()),
        [
            "modifiers 0",
            "key 47 Pressed",
            "modifiers 0",
            "key 47 Released",
            "modifiers 1"
        ]
    );
}

#[test]
fn the_keys_of_the_numbers_turn_to_workspaces_whatever_they_write() {
    const SUPER: u32 = 125;
    let mut session = Session::new();
    session.state.main_is_alt(false);
    session.open_window(300, 200);
    // French writes `&é"'` with the first four.
    layouts(&mut session, "fr", 0);
    // A program that asks for the key by what it writes is let have
    // it, but is not told of it: it is the compositor's still.
    let mut shell = Context::default();
    let told = bind_shortcut(&mut session, &mut shell, "a:quote", &["Super+quotedbl"]);
    assert_eq!(told["ok"], json!(["Super+quotedbl"]));
    shortcuts_told(&mut session, &shell);
    session.state.keyboard_key(0, SUPER, true);
    tap(&mut session, 4);
    session.state.keyboard_key(0, SUPER, false);
    assert_eq!(session.state.wm.active_workspace(), 2);
    assert_eq!(shortcuts_told(&mut session, &shell), [""; 0]);
}

/// A key of a keyboard the backend tells apart, pressed and let go.
fn press(session: &mut Session, device: u32, code: u32) {
    session.state.device_key(device, 0, code, true);
    session.state.device_key(device, 0, code, false);
}

fn german() -> settings::Keyboard {
    settings::Keyboard {
        layout: "de".to_string(),
        ..settings::Keyboard::default()
    }
}

#[test]
fn a_keyboard_with_layouts_of_its_own_has_its_keys_read_with_them() {
    const A: u32 = 30;
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    session.open_window(300, 200);
    session
        .state
        .keyboard_added(1, "AT Translated Set 2 keyboard");
    session.state.keyboard_added(2, "Some USB Keyboard");
    session.state.keyboard_added(3, "Other Keyboard");
    session.state.keyboard_added(5, "Power Button");
    let own = Some("some-usb-keyboard");
    session.state.set_keyboard(own, Some(german())).unwrap();
    session.pump();
    let keys = ["key 30 Pressed", "key 30 Released"];

    // Those without layouts of their own are as one.
    press(&mut session, 1, A);
    press(&mut session, 3, A);
    assert_eq!(keyboard_events(session.pump()), [keys, keys].concat());
    // The other is handed over before its keys, and back after.
    press(&mut session, 2, A);
    press(&mut session, 2, A);
    let german = ["keymap German", "modifiers 0"];
    assert_eq!(
        keyboard_events(session.pump()),
        [&german[..], &keys, &keys].concat()
    );
    press(&mut session, 1, A);
    let ours = [ours(), "modifiers 0".to_string()];
    assert_eq!(
        keyboard_events(session.pump()),
        [&ours[..], &keys.map(String::from)].concat()
    );

    // Each is told of with its layouts, and the one keys came from last
    // is the main one.
    let told = ask(&mut session.state, json!({"do": "keyboards"})).unwrap();
    let keyboards = told["devices"].as_array().unwrap();
    let names: Vec<_> = keyboards.iter().map(|keyboard| &keyboard["name"]).collect();
    assert_eq!(
        names,
        [
            "at-translated-set-2-keyboard",
            "some-usb-keyboard",
            "other-keyboard",
            "power-button"
        ]
    );
    // Keys that write were pressed on the first three, and not on the
    // last, which is no keyboard to type on.
    let typed: Vec<_> = keyboards
        .iter()
        .map(|keyboard| &keyboard["typed"])
        .collect();
    assert_eq!(typed, [true, true, true, false]);
    let usb = &keyboards[1];
    assert_eq!(
        (&usb["names"]["layout"], &usb["own"]),
        (&json!("de"), &json!(true))
    );
    assert_eq!(told["current"]["name"], "at-translated-set-2-keyboard");

    // Unplugged while in use, it leaves the keymap of the others.
    press(&mut session, 2, A);
    session.pump();
    session.state.keyboard_removed(2);
    assert_eq!(keyboard_events(session.pump()), ours);
    // Plugged in again, its layouts are what they were; till they are
    // those of every keyboard again.
    session.state.keyboard_added(4, "Some USB Keyboard");
    press(&mut session, 4, A);
    assert_eq!(keyboard_events(session.pump())[0], "keymap German");
    session.state.set_keyboard(own, None).unwrap();
    assert_eq!(keyboard_events(session.pump()), ours);
    assert_eq!(session.error, None);
}

#[test]
fn caps_lock_lights_the_keyboards_read_the_same() {
    const CAPS_LOCK: u32 = 58;
    let mut session = Session::new();
    session
        .state
        .keyboard_added(1, "AT Translated Set 2 keyboard");
    session.state.keyboard_added(2, "Some USB Keyboard");
    session.state.keyboard_added(3, "Other Keyboard");
    let own = Some("some-usb-keyboard");
    session.state.set_keyboard(own, Some(german())).unwrap();
    let off = Leds::default();
    let caps = Leds { caps: true, ..off };
    assert_eq!(session.state.leds(), [(1, off), (2, off), (3, off)]);

    // Turned on on one keyboard, it is on for the others without
    // layouts of their own, and not for the one that has.
    press(&mut session, 3, CAPS_LOCK);
    assert_eq!(session.state.leds(), [(1, caps), (2, off), (3, caps)]);
    // That one has a Caps Lock of its own.
    press(&mut session, 2, CAPS_LOCK);
    press(&mut session, 1, CAPS_LOCK);
    assert_eq!(session.state.leds(), [(1, off), (2, caps), (3, off)]);
}

#[test]
fn the_layouts_are_decided_turned_to_and_told_of() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    session.open_window(300, 200);
    session.pump();
    session.pump();
    let listening = session.state.subscribe();
    let lines = |session: &mut Session| {
        let events = keyboard_events(session.pump());
        (events, heard(session, &listening))
    };
    lines(&mut session);

    let state = &mut session.state;
    let layouts = |layouts| json!({"do": "set-keyboard", "layouts": layouts});
    assert_eq!(
        ask(state, layouts(json!({"layout": "ru,us"}))),
        Ok(json!(null))
    );
    assert!(ask(state, layouts(json!({"layout": "no-such-layout"}))).is_err());
    assert!(ask(state, layouts(json!({"layuot": "us"}))).is_err());
    let keyboards = ask(state, json!({"do": "keyboards"})).unwrap();
    assert_eq!(keyboards["all"]["layout"], "ru,us");
    let (events, told) = lines(&mut session);
    assert_eq!(events, ["keymap Russian", "modifiers 0"]);
    // What is kept of the layouts changed too.
    assert_eq!(
        told,
        [
            json!({"event": "layout", "keyboard": null, "layout": "Russian"}),
            json!({"event": "keyboards"})
        ]
    );

    let state = &mut session.state;
    let switch = |to| json!({"do": "switch-layout", "to": to});
    assert_eq!(ask(state, switch(json!("next"))), Ok(json!(null)));
    assert!(ask(state, switch(json!(2))).is_err());
    let someone = json!({"do": "switch-layout", "keyboard": "someone", "to": "next"});
    assert!(ask(state, someone).is_err());
    let (events, told) = lines(&mut session);
    assert_eq!(events, ["modifiers 1"]);
    assert_eq!(
        told,
        [json!({"event": "layout", "keyboard": null, "layout": "English (US)"})]
    );
    let keyboards = ask(&mut session.state, json!({"do": "keyboards"})).unwrap();
    assert_eq!(keyboards["current"]["layout"], "English (US)");

    // Caps Lock is told of, and a keyboard that comes.
    tap(&mut session, 58);
    let (_, told) = lines(&mut session);
    assert_eq!(told, [json!({"event": "caps-lock", "on": true})]);
    session.state.keyboard_added(1, "Some USB Keyboard");
    let (_, told) = lines(&mut session);
    assert_eq!(told, [json!({"event": "keyboards"})]);
}

#[test]
fn the_layouts_the_settings_have_are_there_from_the_start() {
    let mut session = Session::with_settings("[keyboard]\nlayout = \"de\"\n");
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    assert_eq!(keyboard_events(session.pump()), ["keymap German"]);
}
