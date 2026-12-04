//! Text input: text fields, input methods and what goes between them.

use std::os::fd::AsFd;

use protocols::ext_session_lock_v1::client::ExtSessionLockManagerV1;
use protocols::input_method_v2::client::{
    Event as MethodEvent, ZwpInputMethodManagerV2, zwp_input_method_keyboard_grab_v2 as grab,
    zwp_input_method_v2 as method, zwp_input_popup_surface_v2 as input_popup,
};
use protocols::text_input_v3::client::{
    Event as TextEvent, ZwpTextInputManagerV3, ZwpTextInputV3, zwp_text_input_v3 as text_input,
};
use protocols::text_input_v3::zwp_text_input_v3::{ChangeCause, ContentHint, ContentPurpose};
use protocols::virtual_keyboard_v1::client::ZwpVirtualKeyboardManagerV1;
use protocols::wayland::client::{WlCompositor, WlOutput, WlSeat};
use protocols::wayland::wl_keyboard::{KeyState, KeymapFormat};
use protocols::wlr_layer_shell_v1::zwlr_layer_shell_v1::Layer;
use protocols::wlr_layer_shell_v1::zwlr_layer_surface_v1::{Anchor as Edge, KeyboardInteractivity};

use oriel::geometry::{Point, Rect};
use oriel::input::BUTTON_LEFT;
use oriel::protocol::text_input::{Edit, Surrounding};
use oriel::state::DEFAULT_SIZE;

use crate::harness::*;

/// What a text input was sent, in words, with surfaces by their numbers.
fn text_events(events: Vec<Event>, input: &ZwpTextInputV3) -> Vec<String> {
    let mut seen = Vec::new();
    for event in events {
        let Event::Text(TextEvent::ZwpTextInputV3(to, event)) = event else {
            continue;
        };
        assert_eq!(&to, input);
        seen.push(match event {
            text_input::Event::Enter { surface } => format!("enter {}", surface.id()),
            text_input::Event::Leave { surface } => format!("leave {}", surface.id()),
            text_input::Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => format!("preedit {text:?} {cursor_begin} {cursor_end}"),
            text_input::Event::CommitString { text } => format!("commit {text:?}"),
            text_input::Event::DeleteSurroundingText {
                before_length,
                after_length,
            } => format!("delete {before_length} {after_length}"),
            text_input::Event::Done { serial } => format!("done {serial}"),
            other => panic!("unexpected event {other:?}"),
        });
    }
    seen
}

#[test]
fn a_text_input_follows_the_keyboard_and_is_sent_what_an_input_method_does() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let manager: ZwpTextInputManagerV3 = session.bind(1);
    let second = session.open_window(300, 200); // in the corner, below the bar
    let first = session.open_window(300, 200); // one step further, focused
    // The window has the keyboard already, which the text input hears of.
    let input = manager.get_text_input(&seat);
    let events = session.pump();
    assert_eq!(
        text_events(events, &input),
        [format!("enter {}", first.surface.id())]
    );

    // Nothing counts until it is committed.
    input.enable();
    input.set_surrounding_text("héllo", 3, 2);
    input.set_content_type(ContentHint(0), ContentPurpose::Email);
    input.set_cursor_rectangle(10, 20, 2, 16);
    session.pump();
    assert!(session.state.text_input().is_none());
    assert!(!session.state.edit_text(&Edit::default()));

    input.commit();
    session.pump();
    let (field, surface) = session.state.text_input().expect("an enabled text input");
    assert_eq!(surface.id(), first.surface.id());
    // The anchor was inside a character, and was moved to its start.
    let surrounding = Surrounding {
        text: "héllo".to_string(),
        cursor: 3,
        anchor: 1,
    };
    assert_eq!(field.surrounding, Some(surrounding));
    assert_eq!(field.purpose, ContentPurpose::Email);
    assert_eq!(field.cursor, Some(Rect::new(10, 20, 2, 16)));
    assert_eq!(field.cause, ChangeCause::InputMethod);

    // One commit so far, which is what the text is marked with.
    let composing = Edit {
        preedit: Some(("ni".to_string(), 2, 2)),
        ..Edit::default()
    };
    assert!(session.state.edit_text(&composing));
    let settled = Edit {
        delete: Some((1, 0)),
        commit: Some("你好".to_string()),
        preedit: None,
    };
    assert!(session.state.edit_text(&settled));
    let events = session.pump();
    assert_eq!(
        text_events(events, &input),
        [
            "preedit Some(\"ni\") 2 2",
            "done 1",
            "commit Some(\"你好\")",
            "delete 1 0",
            "done 1"
        ]
    );

    // A change of one thing leaves the others as they were.
    input.set_cursor_rectangle(30, 20, 2, 16);
    input.set_text_change_cause(ChangeCause::Other);
    input.commit();
    session.pump();
    let (field, _) = session.state.text_input().unwrap();
    assert_eq!(field.cursor, Some(Rect::new(30, 20, 2, 16)));
    assert_eq!(field.purpose, ContentPurpose::Email);
    assert_eq!(field.cause, ChangeCause::Other);
    // Enabling anew starts from nothing.
    input.enable();
    input.commit();
    session.pump();
    let (field, _) = session.state.text_input().unwrap();
    assert_eq!(
        (field.cursor, field.purpose),
        (None, ContentPurpose::Normal)
    );
    assert_eq!(field.surrounding, None);

    // Another window takes the keyboard, and the field is no more.
    session.state.pointer_motion(0, 10.0, 20.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    let events = session.pump();
    let moved = [
        format!("leave {}", first.surface.id()),
        format!("enter {}", second.surface.id()),
    ];
    assert_eq!(text_events(events, &input), moved);
    assert!(session.state.text_input().is_none());
    assert!(!session.state.edit_text(&settled));

    // It has to be enabled again there, and can be disabled.
    input.enable();
    input.commit();
    session.pump();
    assert!(session.state.edit_text(&composing));
    let events = session.pump();
    assert_eq!(
        text_events(events, &input),
        ["preedit Some(\"ni\") 2 2", "done 4"]
    );
    input.disable();
    input.commit();
    session.pump();
    assert!(session.state.text_input().is_none());
    assert_eq!(session.error, None);
}

#[test]
fn a_text_input_without_the_keyboard_is_not_listened_to() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let manager: ZwpTextInputManagerV3 = session.bind(1);
    let input = manager.get_text_input(&seat);
    input.enable();
    input.commit();
    let events = session.pump();
    assert!(text_events(events, &input).is_empty());
    assert!(session.state.text_input().is_none());

    // Once a window of its application has the keyboard, it is.
    let window = session.open_window(300, 200);
    input.enable();
    input.commit();
    session.pump();
    let (_, surface) = session.state.text_input().expect("an enabled text input");
    assert_eq!(surface.id(), window.surface.id());
    input.destroy();
    session.pump();
    assert!(session.state.text_input().is_none());
    assert_eq!(session.error, None);
}

/// What an input method and what belongs to it were sent, in words.
fn method_events(events: &[Event]) -> Vec<String> {
    let mut seen = Vec::new();
    for event in events {
        let Event::Method(event) = event else {
            continue;
        };
        seen.push(match event {
            MethodEvent::ZwpInputMethodV2(_, event) => match event {
                method::Event::Activate => "activate".to_string(),
                method::Event::Deactivate => "deactivate".to_string(),
                method::Event::SurroundingText {
                    text,
                    cursor,
                    anchor,
                } => format!("surrounding {text:?} {cursor} {anchor}"),
                method::Event::TextChangeCause { cause } => format!("cause {cause:?}"),
                method::Event::ContentType { purpose, .. } => format!("purpose {purpose:?}"),
                method::Event::Done => "done".to_string(),
                method::Event::Unavailable => "unavailable".to_string(),
            },
            MethodEvent::ZwpInputPopupSurfaceV2(_, event) => {
                let input_popup::Event::TextInputRectangle {
                    x,
                    y,
                    width,
                    height,
                } = event;
                format!("cursor {x},{y} {width}x{height}")
            }
            MethodEvent::ZwpInputMethodKeyboardGrabV2(_, event) => match event {
                grab::Event::Keymap { .. } => "keymap".to_string(),
                grab::Event::Key { key, state, .. } => format!("key {key} {state:?}"),
                grab::Event::Modifiers { .. } => "modifiers".to_string(),
                grab::Event::RepeatInfo { .. } => "repeat".to_string(),
            },
        });
    }
    seen
}

#[test]
fn an_input_method_is_told_of_the_text_field_and_what_it_composes_reaches_it() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let texts: ZwpTextInputManagerV3 = session.bind(1);
    let methods: ZwpInputMethodManagerV2 = session.bind(1);
    session.open_window(300, 200);
    let input = texts.get_text_input(&seat);
    let composer = methods.get_input_method(&seat);
    // No text field, nothing to say.
    assert!(method_events(&session.pump()).is_empty());

    input.enable();
    input.set_surrounding_text("ab", 2, 2);
    input.set_content_type(ContentHint(0), ContentPurpose::Email);
    input.commit();
    let told = [
        "activate",
        "surrounding \"ab\" 2 2",
        "cause InputMethod",
        "purpose Email",
        "done",
    ];
    assert_eq!(method_events(&session.pump()), told);

    // What it composes goes to the field, marked with the field's count.
    composer.set_preedit_string("ni", 2, 2);
    composer.commit(1);
    let events = session.pump();
    assert_eq!(
        text_events(events, &input),
        ["preedit Some(\"ni\") 2 2", "done 1"]
    );
    // What was meant for an earlier state of the field is dropped.
    composer.commit_string("旧");
    composer.commit(0);
    let events = session.pump();
    assert!(text_events(events, &input).is_empty());
    composer.commit_string("你");
    composer.delete_surrounding_text(1, 0);
    composer.commit(1);
    let events = session.pump();
    let settled = ["commit Some(\"你\")", "delete 1 0", "done 1"];
    assert_eq!(text_events(events, &input), settled);

    // The field changes, which the input method hears of, and counts.
    input.set_surrounding_text("a你", 4, 4);
    input.commit();
    let changed = [
        "surrounding \"a你\" 4 4",
        "cause InputMethod",
        "purpose Email",
        "done",
    ];
    assert_eq!(method_events(&session.pump()), changed);
    composer.commit_string("好");
    composer.commit(1);
    assert!(text_events(session.pump(), &input).is_empty());
    composer.commit_string("好");
    composer.commit(2);
    let events = session.pump();
    assert_eq!(
        text_events(events, &input),
        ["commit Some(\"好\")", "done 2"]
    );

    // There is one input method; a second is turned away.
    let late = methods.get_input_method(&seat);
    assert_eq!(method_events(&session.pump()), ["unavailable"]);
    late.commit_string("no");
    late.commit(2);
    assert!(text_events(session.pump(), &input).is_empty());

    input.disable();
    input.commit();
    assert_eq!(method_events(&session.pump()), ["deactivate", "done"]);
    // With the first one gone there is room for another.
    composer.destroy();
    session.pump();
    methods.get_input_method(&seat);
    assert!(method_events(&session.pump()).is_empty());
    assert_eq!(session.error, None);
}

#[test]
fn what_an_input_method_was_composing_goes_with_it() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let texts: ZwpTextInputManagerV3 = session.bind(1);
    let methods: ZwpInputMethodManagerV2 = session.bind(1);
    session.open_window(300, 200);
    let input = texts.get_text_input(&seat);
    let composer = methods.get_input_method(&seat);
    input.enable();
    input.commit();
    session.pump();
    composer.set_preedit_string("ni", 2, 2);
    composer.commit(1);
    let events = session.pump();
    assert_eq!(
        text_events(events, &input),
        ["preedit Some(\"ni\") 2 2", "done 1"]
    );

    // Gone in the middle of it, as when its program has died: the field
    // is not left showing what nobody will finish.
    composer.destroy();
    let events = session.pump();
    assert_eq!(text_events(events, &input), ["preedit None 0 0", "done 1"]);

    // One that had no field to compose in leaves nothing to say.
    input.disable();
    input.commit();
    let idle = methods.get_input_method(&seat);
    session.pump();
    idle.destroy();
    assert!(text_events(session.pump(), &input).is_empty());
    assert_eq!(session.error, None);
}

#[test]
fn a_grabbing_input_method_gets_the_keys_and_passes_on_those_it_does_not_want() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    let methods: ZwpInputMethodManagerV2 = session.bind(1);
    let keyboards: ZwpVirtualKeyboardManagerV1 = session.bind(1);
    session.open_window(300, 200);
    let composer = methods.get_input_method(&seat);
    session.pump();

    // Without a grab the keys go to the window.
    session.state.keyboard_key(0, 30, true);
    session.state.keyboard_key(0, 30, false);
    let events = session.pump();
    assert_eq!(
        keys(&events),
        [(30, KeyState::Pressed), (30, KeyState::Released)]
    );

    let grabbed = composer.grab_keyboard();
    assert_eq!(
        method_events(&session.pump()),
        ["keymap", "repeat", "modifiers"]
    );
    session.state.keyboard_key(0, 31, true);
    session.state.keyboard_key(0, 31, false);
    let events = session.pump();
    assert!(keys(&events).is_empty());
    assert_eq!(
        method_events(&events),
        ["key 31 Pressed", "key 31 Released"]
    );

    // What it presses itself reaches the window, and not itself again.
    let pressing = keyboards.create_virtual_keyboard(&seat);
    let (fd, size) = keymap_file("");
    pressing.keymap(KeymapFormat::XkbV1, fd.as_fd(), size);
    pressing.key(0, 31, 1);
    pressing.key(0, 31, 0);
    let events = session.pump();
    assert_eq!(
        keys(&events),
        [(31, KeyState::Pressed), (31, KeyState::Released)]
    );
    assert!(method_events(&events).is_empty());

    grabbed.release();
    session.pump();
    session.state.keyboard_key(0, 32, true);
    let events = session.pump();
    assert_eq!(keys(&events), [(32, KeyState::Pressed)]);
    assert_eq!(session.error, None);

    // A keyboard has to say what its keys mean before it presses any.
    let mute = keyboards.create_virtual_keyboard(&seat);
    mute.key(0, 30, 1);
    session.pump();
    assert!(session.protocol_error().is_some());
}

#[test]
fn the_popup_of_an_input_method_goes_next_to_the_cursor_of_the_text_field() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let compositor: WlCompositor = session.bind(6);
    let texts: ZwpTextInputManagerV3 = session.bind(1);
    let methods: ZwpInputMethodManagerV2 = session.bind(1);
    session.open_window(300, 200); // at 0, 0
    let input = texts.get_text_input(&seat);
    let composer = methods.get_input_method(&seat);
    let surface = compositor.create_surface();
    let _popup = composer.get_input_popup_surface(&surface);
    session.draw(&surface, 120, 40);
    session.pump();
    // There is no text field for it to be next to.
    assert!(session.state.input_popups().is_empty());

    input.enable();
    input.set_cursor_rectangle(10, 20, 2, 16);
    input.commit();
    let events = session.pump();
    // Below the cursor, which from there is right above it.
    let below = Point::new(10, 36);
    let places = |session: &Session| -> Vec<Point> {
        let popups = session.state.input_popups();
        popups.into_iter().map(|(_, origin)| origin).collect()
    };
    assert_eq!(places(&session), [below]);
    assert!(method_events(&events).contains(&"cursor 0,-16 2x16".to_string()));

    // At the bottom of the output there is only room above the cursor,
    // and at its right edge only further left.
    let (right, bottom) = (DEFAULT_SIZE.w, DEFAULT_SIZE.h);
    input.set_cursor_rectangle(right - 4, bottom - 16, 2, 16);
    input.commit();
    session.pump();
    let above = Point::new(right - 120, DEFAULT_SIZE.h - 16 - 40);
    assert_eq!(places(&session), [above]);

    input.disable();
    input.commit();
    session.pump();
    assert!(session.state.input_popups().is_empty());

    // A surface that is something else already cannot become one.
    let window = session.open_window(100, 100);
    composer.get_input_popup_surface(&window.surface);
    session.pump();
    assert!(session.protocol_error().is_some());
}

#[test]
fn the_popup_of_an_input_method_shows_over_a_layer_the_text_field_is_in() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let compositor: WlCompositor = session.bind(6);
    let texts: ZwpTextInputManagerV3 = session.bind(1);
    let methods: ZwpInputMethodManagerV2 = session.bind(1);
    let exclusive = KeyboardInteractivity::Exclusive;
    // In the middle of the output, over everything.
    let launcher = session.open_part_with(Layer::Overlay, Edge(0), (400, 200), 0, exclusive);
    let input = texts.get_text_input(&seat);
    let composer = methods.get_input_method(&seat);
    let surface = compositor.create_surface();
    let _popup = composer.get_input_popup_surface(&surface);
    session.draw(&surface, 120, 40);
    input.enable();
    input.set_cursor_rectangle(10, 20, 2, 16);
    input.commit();
    session.pump();

    let corner = Point::new((DEFAULT_SIZE.w - 400) / 2, (DEFAULT_SIZE.h - 200) / 2);
    let below = Rect::new(corner.x + 10, corner.y + 36, 120, 40);
    // Next to the cursor in the layer, and in front of the layer.
    assert_eq!(session.shown().last(), Some(&below));
    let hit = session.state.hit_test(below.x + 5, below.y + 5);
    assert!(
        matches!(hit, oriel::input::Hit::Surface { surface: at, .. } if at.id() == surface.id())
    );
    drop(launcher);
    assert!(session.protocol_error().is_none());
}

#[test]
fn behind_a_lock_no_input_method_and_no_other_keyboard_reaches_the_password() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    let output: WlOutput = session.bind(4);
    let texts: ZwpTextInputManagerV3 = session.bind(1);
    let methods: ZwpInputMethodManagerV2 = session.bind(1);
    let keyboards: ZwpVirtualKeyboardManagerV1 = session.bind(1);
    session.open_window(300, 200);
    let input = texts.get_text_input(&seat);
    let composer = methods.get_input_method(&seat);
    let _grabbed = composer.grab_keyboard();
    input.enable();
    input.commit();
    session.pump();

    // Locked, the input method hears that the field is gone.
    let locks: ExtSessionLockManagerV1 = session.bind(1);
    let lock = locks.lock();
    assert_eq!(method_events(&session.pump()), ["deactivate", "done"]);
    let (_surface, _shown) = session.lock_surface(&lock, &output);

    // The password field is not told of, and the keys go past the input
    // method to the lock.
    input.enable();
    input.set_surrounding_text("secret", 6, 6);
    input.set_content_type(ContentHint(0), ContentPurpose::Password);
    input.commit();
    tap(&mut session, 30);
    let events = session.pump();
    assert!(method_events(&events).is_empty(), "{events:?}");
    assert_eq!(keys(&events).len(), 2);
    // Nor does what it sends reach the field, whatever count it names.
    for serial in 0..4 {
        composer.commit_string("x");
        composer.commit(serial);
    }
    assert!(text_events(session.pump(), &input).is_empty());

    // The program that locks may type with a virtual keyboard of its own.
    let pressing = keyboards.create_virtual_keyboard(&seat);
    let (fd, size) = keymap_file("");
    pressing.keymap(KeymapFormat::XkbV1, fd.as_fd(), size);
    pressing.key(0, 31, 1);
    pressing.key(0, 31, 0);
    assert_eq!(keys(&session.pump()).len(), 2);

    // Unlocked, the input method has the keys again, and first learns
    // where the modifiers stand.
    lock.unlock_and_destroy();
    let events = session.pump();
    assert_eq!(method_events(&events), ["modifiers"]);
    tap(&mut session, 32);
    let events = session.pump();
    assert!(keys(&events).is_empty());
    assert_eq!(
        method_events(&events),
        ["key 32 Pressed", "key 32 Released"]
    );
    assert_eq!(session.error, None);
}
