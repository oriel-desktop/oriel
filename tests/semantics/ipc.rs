//! What is asked, done and told on the compositor's own socket.

use protocols::text_input_v3::client::{
    Event as TextEvent, ZwpTextInputManagerV3, zwp_text_input_v3 as text_input,
};
use protocols::wayland::client::{Event as WaylandEvent, WlSeat, wl_keyboard};
use protocols::wayland::wl_keyboard::KeyState;
use protocols::wayland::wl_shm::Format;
use serde_json::json;

use oriel::effect::{self, Chosen};
use oriel::ipc::{Context, answer};
use oriel::state::State;
use oriel::wm::{Mode, WindowId};

use crate::harness::*;

#[test]
fn what_is_asked_is_answered_in_turn_with_what_it_comes_to() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    window.toplevel.set_title("Draft");
    window.toplevel.set_app_id("org.example.editor");
    session.pump();
    let state = &mut session.state;
    let windows = ask(state, json!({"do": "windows"})).unwrap();
    let told = &windows[0];
    assert_eq!(
        (&told["id"], &told["app"], &told["title"]),
        (&json!(1), &json!("org.example.editor"), &json!("Draft"))
    );
    assert_eq!(
        (&told["rect"][2], &told["rect"][3]),
        (&json!(400), &json!(300))
    );
    assert_eq!(
        (&told["workspace"], &told["output"], &told["mode"]),
        (&json!(0), &json!("HEADLESS-1"), &json!("normal"))
    );
    assert_eq!(told["focused"], true);
    // Workspaces are counted from 0, and every one of the row is there.
    assert_eq!(
        ask(state, json!({"do": "workspace", "workspace": 2})),
        Ok(json!(null))
    );
    assert_eq!(state.wm.active_workspace(), 2);
    let workspaces = ask(state, json!({"do": "workspaces"})).unwrap();
    assert_eq!(
        workspaces.as_array().unwrap().len(),
        state.wm.workspace_count()
    );
    assert_eq!(
        workspaces[0],
        json!({"output": null, "windows": 1, "front": 1})
    );
    assert_eq!(workspaces[2]["output"], "HEADLESS-1");
    let outputs = ask(state, json!({"do": "outputs"})).unwrap();
    let output = &outputs["outputs"][0];
    assert_eq!(
        (&output["workspace"], &output["focused"]),
        (&json!(2), &json!(true))
    );
    // A window is named by its number, or is the one that has the focus.
    let moved = json!({"do": "move-to-workspace", "window": 1, "workspace": 2});
    assert_eq!(ask(state, moved), Ok(json!(null)));
    assert_eq!(state.wm.focused().map(|window| window.0), Some(1));
    let set = json!({"do": "set-mode", "mode": "maximized"});
    assert_eq!(ask(state, set), Ok(json!(null)));
    let focused = state.wm.focused().and_then(|window| state.wm.get(window));
    assert_eq!(focused.map(|window| window.mode), Some(Mode::Maximized));

    // What cannot be is said, by a code and in words.
    let code =
        |answer: Result<serde_json::Value, serde_json::Value>| answer.unwrap_err()["code"].clone();
    let state = &mut session.state;
    assert_eq!(
        code(ask(state, json!({"do": "workspace", "workspace": 40}))),
        "failed"
    );
    assert_eq!(
        code(ask(state, json!({"do": "close", "window": 7}))),
        "not-found"
    );
    assert_eq!(code(ask(state, json!({"do": "nonsense"}))), "bad-request");
    assert_eq!(
        code(ask(state, json!({"do": "close", "windwo": 1}))),
        "bad-request"
    );
    assert_eq!(code(ask(state, json!(["close"]))), "bad-request");
    // An answer has the id of what it answers, whatever that is.
    let mut context = Context::default();
    let told = answer(state, r#"{"id": [1, "a"], "do": "hello"}"#, &mut context);
    let told: serde_json::Value = serde_json::from_str(&told).unwrap();
    assert_eq!(told["id"], json!([1, "a"]));
    assert_eq!(told["ok"]["protocol"], oriel::ipc::PROTOCOL);
    let told = answer(state, "not json", &mut context);
    assert!(
        told.starts_with(r#"{"err":{"code":"bad-request""#),
        "{told}"
    );
}

#[test]
fn workspaces_are_added_and_taken_away_at_the_end_of_the_row() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let told = session.state.subscribe();
    heard(&mut session, &told);
    let counts = |session: &mut Session| {
        let events = heard(session, &told);
        let counts = events.iter().filter(|event| event["event"] == "workspaces");
        counts
            .map(|event| event["count"].clone())
            .collect::<Vec<_>>()
    };
    ask(&mut session.state, json!({"do": "add-workspace"})).unwrap();
    assert_eq!(counts(&mut session), [json!(5)]);
    let state = &mut session.state;
    ask(state, json!({"do": "move-to-workspace", "workspace": 4})).unwrap();
    assert_eq!(state.wm.active_workspace(), 4);
    // The last goes while it shows: the output shows the one before it,
    // and the window goes there too.
    ask(state, json!({"do": "remove-workspace"})).unwrap();
    assert_eq!(state.wm.workspace_count(), 4);
    assert_eq!(state.wm.active_workspace(), 3);
    let windows = ask(state, json!({"do": "windows"})).unwrap();
    assert_eq!(windows[0]["workspace"], 3);
    assert_eq!(counts(&mut session), [json!(4)]);
    // One stays for the output there is.
    let state = &mut session.state;
    for _ in 0..3 {
        ask(state, json!({"do": "remove-workspace"})).unwrap();
    }
    assert!(ask(state, json!({"do": "remove-workspace"})).is_err());
    assert_eq!(state.wm.workspace_count(), 1);
    drop(window);
}

#[test]
fn the_interface_says_how_what_the_compositor_draws_looks() {
    use oriel::theme::{Rgb, Theme};
    let mut session = Session::new();
    let state = &mut session.state;
    // The colours of what is drawn here, which are the dark ones until
    // something else is told.
    assert_eq!(*state.theme(), Theme::dark());
    let told = json!({"do": "theme", "theme": {"dark": false, "accent": "#2f7d6b"}});
    assert_eq!(ask(state, told), Ok(json!(null)));
    let paper = Theme {
        accent: Rgb::hex(0x2f7d6b),
        ..Theme::light()
    };
    assert_eq!(*state.theme(), paper);
    assert_eq!(
        state.background(),
        Theme::light().background.alpha(1.0)[..3]
    );
    // What makes no sense is said, and changes nothing.
    let told = json!({"do": "theme", "theme": {"dark": true, "accent": "green"}});
    let err = ask(state, told).unwrap_err();
    assert!(
        err["message"].as_str().unwrap().contains("not a colour"),
        "{err}"
    );
    assert_eq!(*state.theme(), paper);
    // And what comes and goes in which effect: a window that is
    // minimized goes towards the bar, wherever the interface has it.
    let effects = json!({"minimize": "slide-left", "restore": "slide-left", "unlock": "fade"});
    let told = json!({"do": "effects", "effects": effects});
    assert_eq!(ask(state, told), Ok(json!(null)));
    let left = effect::named("slide-left").unwrap();
    let chosen = Chosen {
        minimize: left,
        restore: left,
        unlock: effect::named("fade").unwrap(),
        ..Chosen::default()
    };
    assert_eq!(*state.chosen(), chosen);
    let err = ask(
        state,
        json!({"do": "effects", "effects": {"open": "explode"}}),
    )
    .unwrap_err();
    assert!(
        err["message"]
            .as_str()
            .unwrap()
            .contains("no effect called `explode`")
    );
    assert_eq!(*state.chosen(), chosen);
}

#[test]
fn the_interface_says_what_the_words_of_the_compositor_are() {
    let mut session = Session::new();
    let state = &mut session.state;
    // English until something else is told.
    assert_eq!(state.say("Minimize"), "Minimize");
    let told = json!({"do": "words", "words": {"Minimize": "最小化", "Workspace %1": "工作区 %1"}});
    assert_eq!(ask(state, told), Ok(json!(null)));
    assert_eq!(state.say("Minimize"), "最小化");
    assert_eq!(state.say("Close"), "Close");
    // What is told next is all there is: what it leaves out is English
    // again.
    let told = json!({"do": "words", "words": {"Close": "关闭"}});
    assert_eq!(ask(state, told), Ok(json!(null)));
    assert_eq!(state.say("Close"), "关闭");
    assert_eq!(state.say("Minimize"), "Minimize");
    assert!(ask(state, json!({"do": "words", "words": {"Close": 1}})).is_err());
}

#[test]
fn what_happens_is_told_from_what_there_is_on() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    window.toplevel.set_app_id("editor");
    session.pump();
    // What there is when one starts to listen is told as though it had
    // just come.
    let told = session.state.subscribe();
    let events = heard(&mut session, &told);
    let names: Vec<&str> = events
        .iter()
        .map(|event| event["event"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "output",
            "workspaces",
            "window",
            "workspace",
            "output-focus",
            "focus",
            "output-settings",
            "layout",
            "keyboards",
            "pointers"
        ]
    );
    assert_eq!(events[1]["count"], 4);
    assert_eq!(events[2]["window"]["app"], "editor");
    // As `windows` and `ext-foreign-toplevel-list` call it.
    let identifier = events[2]["window"]["identifier"].clone();
    let windows = ask(&mut session.state, json!({"do": "windows"})).unwrap();
    assert_eq!(windows[0]["identifier"], identifier);
    assert!(heard(&mut session, &told).is_empty());

    window.toplevel.set_title("Draft\nof two lines");
    assert_eq!(
        heard(&mut session, &told),
        [json!({"event": "window", "window": {
            "id": 1, "app": "editor", "title": "Draft\nof two lines",
            "workspace": 0, "output": "HEADLESS-1", "mode": "normal", "minimized": false, "icon": null,
            "identifier": identifier,
        }})]
    );
    ask(
        &mut session.state,
        json!({"do": "move-to-workspace", "workspace": 1}),
    )
    .unwrap();
    let events = heard(&mut session, &told);
    assert_eq!(events[0]["window"]["workspace"], 1);
    assert_eq!(
        events[1],
        json!({"event": "workspace", "output": "HEADLESS-1", "workspace": 1})
    );
    window.toplevel.destroy();
    window.xdg_surface.destroy();
    window.surface.destroy();
    assert_eq!(
        heard(&mut session, &told),
        [
            json!({"event": "focus", "window": null}),
            json!({"event": "window-closed", "id": 1})
        ]
    );
    // One that does not read what it is told is not told for ever.
    for workspace in (0..4).cycle().take(2 * oriel::ipc::QUEUE + 2) {
        ask(
            &mut session.state,
            json!({"do": "workspace", "workspace": workspace}),
        )
        .unwrap();
        session.state.render();
    }
    assert!(told.len() <= oriel::ipc::QUEUE && told.is_closed());
}

#[test]
fn what_is_pasted_reaches_the_text_field_the_user_is_in() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    let manager: ZwpTextInputManagerV3 = session.bind(1);
    session.open_window(300, 200);
    let input = manager.get_text_input(&seat);
    session.pump();
    let window = |session: &mut Session| {
        ask(&mut session.state, json!({"do": "windows"})).unwrap()[0].clone()
    };
    assert_eq!(window(&mut session)["typing"], false);
    let commit = |text: &str| json!({"do": "edit-text", "commit": text});
    let err = ask(&mut session.state, commit("x")).unwrap_err();
    assert_eq!(err["message"], "no text field");

    // In a text field, text goes into it whole, spaces and lines and all.
    input.enable();
    input.commit();
    session.pump();
    assert_eq!(window(&mut session)["typing"], true);
    // Where the cursor is is known only once the window says so.
    assert_eq!(window(&mut session)["caret"], json!(null));
    input.enable();
    input.set_cursor_rectangle(10, 20, 2, 16);
    input.commit();
    session.pump();
    let told = window(&mut session);
    let (x, y) = (
        told["rect"][0].as_i64().unwrap(),
        told["rect"][1].as_i64().unwrap(),
    );
    assert_eq!(told["caret"], json!([x + 10, y + 20, 2, 16]));
    assert_eq!(
        ask(&mut session.state, commit(" a; b/c\n")),
        Ok(json!(null))
    );
    let commits: Vec<String> = session
        .pump()
        .into_iter()
        .filter_map(|event| match event {
            Event::Text(TextEvent::ZwpTextInputV3(_, text_input::Event::CommitString { text })) => {
                text
            }
            _ => None,
        })
        .collect();
    assert_eq!(commits, [" a; b/c\n"]);

    // A key with modifiers is pressed for the window, and the modifiers
    // are back to none after it.
    let shortcut = |keys: &str| json!({"do": "send-shortcut", "keys": keys});
    assert_eq!(ask(&mut session.state, shortcut("ctrl+v")), Ok(json!(null)));
    let events = session.pump();
    assert_eq!(
        keys(&events),
        [(47, KeyState::Pressed), (47, KeyState::Released)]
    );
    let held: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            Event::Wayland(WaylandEvent::WlKeyboard(
                _,
                wl_keyboard::Event::Modifiers { mods_depressed, .. },
            )) => Some(*mods_depressed),
            _ => None,
        })
        .collect();
    assert_eq!(held, [4, 4, 0]);
    let err = ask(&mut session.state, shortcut("ctrl+NoSuchKey")).unwrap_err();
    assert!(
        err["message"].as_str().unwrap().contains("NoSuchKey"),
        "{err}"
    );

    input.disable();
    input.commit();
    session.pump();
    let told = window(&mut session);
    assert_eq!(
        (&told["typing"], &told["caret"]),
        (&json!(false), &json!(null))
    );
}

#[test]
fn what_the_touchpads_and_the_mice_do_is_decided_and_told_of() {
    let mut session = Session::with_settings("[mouse]\nleft_handed = true\n");
    session.pump();
    let told = session.state.subscribe();
    heard(&mut session, &told);

    // What the file says, and as built in what it leaves out: a tap is
    // a click and what is scrolled follows the fingers. Without
    // libinput nothing is plugged in.
    let pointers = ask(&mut session.state, json!({"do": "pointers"})).unwrap();
    assert_eq!(pointers["mouse"]["left_handed"], true);
    assert_eq!(pointers["touchpad"]["tap"], true);
    assert_eq!(pointers["touchpad"]["natural_scroll"], true);
    assert_eq!(pointers["devices"], json!([]));

    let state = &mut session.state;
    let touchpad = json!({"tap": false, "speed": 0.5, "scroll": "edge", "send_events": "disabled-on-external-mouse"});
    assert_eq!(
        ask(state, json!({"do": "set-touchpad", "touchpad": touchpad})),
        Ok(json!(null))
    );
    // What cannot be is refused, and nothing changes.
    assert!(
        ask(
            state,
            json!({"do": "set-touchpad", "touchpad": {"speed": 2}})
        )
        .is_err()
    );
    assert!(
        ask(
            state,
            json!({"do": "set-touchpad", "touchpad": {"scroll": "sideways"}})
        )
        .is_err()
    );
    assert!(ask(state, json!({"do": "set-mouse", "mouse": {"tap": true}})).is_err());
    assert_eq!(heard(&mut session, &told), [json!({"event": "pointers"})]);
    let pointers = ask(&mut session.state, json!({"do": "pointers"})).unwrap();
    let touchpad = &pointers["touchpad"];
    assert_eq!(
        (&touchpad["tap"], &touchpad["speed"]),
        (&json!(false), &json!(0.5))
    );
    assert_eq!(touchpad["scroll"], "edge");
    assert_eq!(touchpad["send_events"], "disabled-on-external-mouse");
    // What is left out of the mouse is as built in.
    let mouse = json!({"do": "set-mouse", "mouse": {"accel": "flat"}});
    assert_eq!(ask(&mut session.state, mouse), Ok(json!(null)));
    let pointers = ask(&mut session.state, json!({"do": "pointers"})).unwrap();
    assert_eq!(pointers["mouse"]["left_handed"], false);
    assert_eq!(pointers["mouse"]["accel"], "flat");
    assert_eq!(pointers["touchpad"]["scroll"], "edge");
    assert_eq!(heard(&mut session, &told), [json!({"event": "pointers"})]);
}

#[test]
fn the_pointer_is_taken_somewhere_over_time_the_way_a_hand_would() {
    let mut session = Session::new();
    let state = &mut session.state;
    state.pointer_motion(0, 100.0, 100.0);
    let mut context = Context::default();
    let moved = json!({"do": "pointer-move", "x": 500, "y": 100, "duration": 200});
    assert_eq!(
        answer(state, &moved.to_string(), &mut context),
        r#"{"ok":null}"#
    );
    // A step every few milliseconds, the last of them where it was sent.
    let mut places = Vec::new();
    for (after, later) in context.later.drain(..) {
        later(state);
        places.push((state.seat.position, after.as_millis()));
    }
    assert!(places.len() >= 20, "{places:?}");
    assert_eq!(places.last(), Some(&((500.0, 100.0), 200)));
    // Along an arc rather than the straight line, slow to start and to
    // stop.
    assert!(places.iter().any(|((_, y), _)| (y - 100.0).abs() > 10.0));
    let step = |at: usize| {
        let (((x, y), _), ((x2, y2), _)) = (places[at], places[at + 1]);
        (x2 - x).hypot(y2 - y)
    };
    let middle = places.len() / 2;
    assert!(step(0) * 4.0 < step(middle) && step(places.len() - 2) * 4.0 < step(middle));

    // A move that is too long is no move, and nothing is done.
    for wrong in [
        json!({"do": "pointer-move", "x": 1, "y": 1, "duration": 70_000}),
        json!({"do": "pointer-move", "x": 1, "y": 1, "duration": u64::MAX}),
    ] {
        assert_eq!(
            ask(state, wrong.clone()).unwrap_err()["code"],
            "bad-request",
            "{wrong}"
        );
    }
    assert_eq!(state.seat.position, (500.0, 100.0));
}

#[test]
fn a_click_holds_the_button_down_a_moment_as_a_finger_does() {
    let mut session = Session::new();
    let state = &mut session.state;
    let mut context = Context::default();
    let click = json!({"do": "click", "x": 50, "y": 50});
    assert_eq!(
        answer(state, &click.to_string(), &mut context),
        r#"{"ok":null}"#
    );
    // Down at once, and let go of a while later.
    assert_eq!((state.seat.position, state.seat.buttons), ((50.0, 50.0), 1));
    let later: Vec<_> = context.later.drain(..).collect();
    assert_eq!(
        later
            .iter()
            .map(|(after, _)| after.as_millis())
            .collect::<Vec<_>>(),
        [80]
    );
    for (_, later) in later {
        later(state);
    }
    assert_eq!(state.seat.buttons, 0);
    // A click held too long is none.
    let held = json!({"do": "click", "x": 1, "y": 1, "hold": 70_000});
    assert_eq!(ask(state, held).unwrap_err()["code"], "bad-request");
    assert_eq!(state.seat.position, (50.0, 50.0));
}

#[test]
fn what_is_typed_is_typed_a_key_at_a_time() {
    let mut session = Session::new();
    let state = &mut session.state;
    let mut context = Context::default();
    let typed = json!({"do": "type", "text": "aB"});
    assert_eq!(
        answer(state, &typed.to_string(), &mut context),
        r#"{"ok":null}"#
    );
    // Nothing yet: each key goes down in turn, and up halfway to the next.
    assert!(state.seat.keyboard.pressed.is_empty());
    let times: Vec<u128> = context
        .later
        .iter()
        .map(|(after, _)| after.as_millis())
        .collect();
    assert_eq!(times, [0, 40, 80, 120]);
    let mut held = Vec::new();
    for (_, later) in context.later.drain(..) {
        later(state);
        held.push(state.seat.keyboard.pressed.len());
    }
    // The second, a capital, with shift.
    assert_eq!(held, [1, 0, 2, 0]);
    // With jitter, each key comes a little sooner or later, but in turn.
    let typed = json!({"do": "type", "text": "a".repeat(50), "interval": 100, "jitter": 30});
    answer(state, &typed.to_string(), &mut context);
    let times: Vec<u128> = context
        .later
        .iter()
        .map(|(after, _)| after.as_millis())
        .collect();
    let gaps: Vec<u128> = times
        .windows(3)
        .step_by(2)
        .map(|keys| keys[2] - keys[0])
        .collect();
    assert!(gaps.iter().all(|gap| (70..=130).contains(gap)), "{gaps:?}");
    assert!(gaps.iter().any(|gap| *gap != gaps[0]), "{gaps:?}");
    assert!(times.is_sorted());
    for (_, later) in context.later.drain(..) {
        later(state);
    }
    // What cannot be typed, or would take too long, is not typed at all.
    for wrong in [
        json!({"do": "type", "text": "a中"}),
        json!({"do": "type", "text": "abc", "interval": 30_000}),
        json!({"do": "type", "text": "abc", "interval": 50, "jitter": 60}),
        json!({"do": "type", "text": "a", "interval": u64::MAX, "jitter": u64::MAX}),
    ] {
        assert!(ask(state, wrong.clone()).is_err(), "{wrong}");
    }
    assert!(state.seat.keyboard.pressed.is_empty());
}

#[test]
fn where_a_surface_changed_is_told_and_shown_when_asked() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    session.pump();
    let surfaces = ask(&mut session.state, json!({"do": "surfaces"})).unwrap();
    let toplevel = surfaces
        .as_array()
        .unwrap()
        .iter()
        .find(|surface| surface["role"] == "toplevel")
        .unwrap();
    assert_eq!(toplevel["window"], 1);
    assert_eq!(toplevel["size"], json!([400, 300]));
    assert_eq!(toplevel["hint"], json!({"log": false, "show": false}));
    let id = toplevel["id"].as_u64().unwrap();
    // Only those of a window, when one is named.
    let _other = session.open_window(200, 100);
    session.pump();
    let of = |session: &mut Session, window: u64| {
        let request = json!({"do": "surfaces", "window": window});
        ask(&mut session.state, request).map(|surfaces| {
            let surfaces = surfaces.as_array().unwrap().iter();
            surfaces
                .map(|surface| surface["id"].as_u64().unwrap())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(of(&mut session, 1).unwrap(), [id]);
    assert!(!of(&mut session, 2).unwrap().contains(&id));
    assert_eq!(of(&mut session, 9).unwrap_err()["code"], "not-found");
    let missing = ask(
        &mut session.state,
        json!({"do": "damage-hint", "surface": 1_u64 << 40}),
    );
    assert_eq!(missing.unwrap_err()["code"], "not-found");

    let told = session.state.subscribe();
    heard(&mut session, &told);
    // Nothing is told of damage that was not asked for.
    let redraw = |session: &Session| {
        let buffer = session.buffer(400, 300, Format::Argb8888);
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.damage_buffer(10, 20, 30, 40);
        window.surface.commit();
        buffer.destroy();
    };
    redraw(&session);
    assert!(heard(&mut session, &told).is_empty());

    let request = json!({"do": "damage-hint", "surface": id, "log": true, "show": true});
    let hint = ask(&mut session.state, request).unwrap();
    assert_eq!(hint, json!({"log": true, "show": true}));
    redraw(&session);
    assert_eq!(
        heard(&mut session, &told),
        [json!({"event": "damage", "surface": id, "size": [400, 300],
                "rects": [[10, 20, 30, 40]]})]
    );
    // The tint is over the part that changed, wherever the surface is.
    let (x, y) = (toplevel["rect"][0].as_i64(), toplevel["rect"][1].as_i64());
    let (x, y) = (x.unwrap() as i32, y.unwrap() as i32);
    let tint = oriel::geometry::Rect::new(x + 10, y + 20, 30, 40);
    let at = session.state.build_scene(false);
    assert!(
        at.iter()
            .any(|(element, surface)| surface.is_none() && element.rect == tint)
    );

    // For every surface, that one too.
    let off = json!({"do": "damage-hint", "log": false});
    assert_eq!(
        ask(&mut session.state, off).unwrap(),
        json!({"log": false, "show": false})
    );
    redraw(&session);
    assert!(heard(&mut session, &told).is_empty());
}

#[test]
fn any_connection_may_keep_the_screen_awake() {
    let mut session = Session::new();
    let mut context = Context::default();
    let inhibit = r#"{"do": "inhibit", "who": "org.example.player"}"#;
    let told = answer(&mut session.state, inhibit, &mut context);
    let told: serde_json::Value = serde_json::from_str(&told).unwrap();
    let id = told["ok"].as_u64().expect("a number");
    assert!(session.state.idle_inhibited());
    let uninhibit = format!(r#"{{"do": "uninhibit", "inhibit": {id}}}"#);
    let told = answer(&mut session.state, &uninhibit, &mut context);
    assert!(told.contains(r#""ok":null"#), "{told}");
    assert!(!session.state.idle_inhibited());
    assert!(context.held.is_empty());
}

#[test]
fn what_a_remote_desktop_does_is_done_as_the_user_would() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    session.open_window(300, 200);
    session.pump();

    // A key by the symbol it types, with Shift where it needs it; Shift
    // is let go of once the key is down.
    let key = |sym: u32, pressed: bool| json!({"do": "key", "keysym": sym, "pressed": pressed});
    assert_eq!(ask(&mut session.state, key(0x41, true)), Ok(json!(null)));
    assert_eq!(ask(&mut session.state, key(0x41, false)), Ok(json!(null)));
    assert_eq!(ask(&mut session.state, key(0x61, true)), Ok(json!(null)));
    assert_eq!(ask(&mut session.state, key(0x61, false)), Ok(json!(null)));
    assert_eq!(
        keys(&session.pump()),
        [
            (42, KeyState::Pressed),
            (30, KeyState::Pressed),
            (42, KeyState::Released),
            (30, KeyState::Released),
            (30, KeyState::Pressed),
            (30, KeyState::Released),
        ]
    );
    // One no key of the layout types, and one asked both ways, are not.
    assert!(ask(&mut session.state, key(0x100_4e2d, true)).is_err());
    let both = json!({"do": "key", "key": "a", "keysym": 0x61, "pressed": true});
    assert_eq!(
        ask(&mut session.state, both).unwrap_err()["code"],
        "bad-request"
    );
    assert!(session.state.seat.keyboard.pressed.is_empty());
    // A key by its code is that key, and not the one that types the
    // number.
    let code = json!({"do": "key", "key": 2, "pressed": true});
    ask(&mut session.state, code).unwrap();
    assert_eq!(session.state.seat.keyboard.pressed, [2]);
    let code = json!({"do": "key", "key": 2, "pressed": false});
    ask(&mut session.state, code).unwrap();
    session.pump();

    // The pointer goes by so much, and any button goes down by its code.
    let state = &mut session.state;
    ask(state, json!({"do": "pointer-move", "x": 100, "y": 100})).unwrap();
    ask(state, json!({"do": "pointer-by", "dx": 5, "dy": -3})).unwrap();
    assert_eq!(state.seat.position, (105.0, 97.0));
    let side = |pressed| json!({"do": "pointer-button", "button": 275, "pressed": pressed});
    ask(state, side(true)).unwrap();
    assert_eq!(state.seat.buttons, 1);
    ask(state, side(false)).unwrap();
    assert_eq!(state.seat.buttons, 0);
    let scroll = json!({"do": "scroll", "dy": 12.5, "source": "finger", "stop": true});
    assert_eq!(ask(state, scroll), Ok(json!(null)));
    let wheel = json!({"do": "scroll", "source": "wheel", "steps": [0, 120]});
    assert_eq!(ask(state, wheel), Ok(json!(null)));

    // A finger on a window that knows no touch is the pointer, held down.
    ask(
        state,
        json!({"do": "touch-down", "finger": 3, "x": 120, "y": 110}),
    )
    .unwrap();
    assert_eq!(
        (state.seat.position, state.seat.buttons),
        ((120.0, 110.0), 1)
    );
    ask(
        state,
        json!({"do": "touch-motion", "finger": 3, "x": 130, "y": 110}),
    )
    .unwrap();
    assert_eq!(state.seat.position, (130.0, 110.0));
    ask(state, json!({"do": "touch-up", "finger": 3})).unwrap();
    assert_eq!(state.seat.buttons, 0);
}

#[test]
fn the_overview_of_an_output_is_told_of_as_it_opens_and_as_it_goes() {
    let mut session = Session::new();
    let _window = session.open_window(400, 300);
    let told = session.state.subscribe();
    let events = heard(&mut session, &told);
    let output = events[0]["name"].clone();
    let overviews = |events: Vec<serde_json::Value>| -> Vec<serde_json::Value> {
        let overview = |event: &serde_json::Value| event["event"] == "overview";
        events.into_iter().filter(overview).collect()
    };
    assert!(overviews(events).is_empty());

    session.state.toggle_overview(Some(true));
    let open = json!({"event": "overview", "output": output, "open": true});
    assert_eq!(
        overviews(heard(&mut session, &told)),
        std::slice::from_ref(&open)
    );
    // One that starts to listen while it is open hears that it is.
    let later = session.state.subscribe();
    assert_eq!(overviews(heard(&mut session, &later)), [open]);
    // It has gone as soon as it begins to.
    session.state.toggle_overview(Some(false));
    let gone = json!({"event": "overview", "output": output, "open": false});
    assert_eq!(overviews(heard(&mut session, &told)), [gone]);
}

#[test]
fn the_window_that_fills_an_output_is_told_of_while_it_is_in_front() {
    let mut session = Session::new();
    let (second, _) = second_output(&mut session, 1);
    let name = session.state.output(second).unwrap().name.clone();
    let film = session.open_window(400, 300);
    let _other = session.open_window(400, 300);
    let [first, other] = [1, 2].map(WindowId);
    let told = session.state.subscribe();
    let filled = |events: Vec<serde_json::Value>| -> Vec<serde_json::Value> {
        let fullscreen = |event: &serde_json::Value| event["event"] == "fullscreen";
        events.into_iter().filter(fullscreen).collect()
    };
    let says = |output: &str, window: Option<u64>| json!({"event": "fullscreen", "output": output, "window": window});
    let one = "HEADLESS-1";
    assert!(filled(heard(&mut session, &told)).is_empty());

    // Fullscreen behind another, it fills nothing until it is in front.
    film.toplevel.set_fullscreen(None);
    session.pump();
    session.state.focus_window(other);
    assert!(filled(heard(&mut session, &told)).is_empty());
    session.state.focus_window(first);
    let fills = says(one, Some(1));
    assert_eq!(
        filled(heard(&mut session, &told)),
        std::slice::from_ref(&fills)
    );
    // One that starts to listen meanwhile hears of it, and of no output
    // that nothing fills.
    let later = session.state.subscribe();
    assert_eq!(
        filled(heard(&mut session, &later)),
        std::slice::from_ref(&fills)
    );
    // Another workspace shows, and then its own again.
    for (workspace, window) in [(1, None), (0, Some(1))] {
        let show = json!({"do": "workspace", "workspace": workspace});
        ask(&mut session.state, show).unwrap();
        assert_eq!(filled(heard(&mut session, &told)), [says(one, window)]);
    }
    // It goes to the other output, and fills that.
    session.state.wm.move_to_screen(first, second);
    assert_eq!(
        filled(heard(&mut session, &told)),
        [says(one, None), says(&name, Some(1))]
    );
    film.toplevel.unset_fullscreen();
    assert_eq!(filled(heard(&mut session, &told)), [says(&name, None)]);
}

#[test]
fn the_window_in_front_leaves_fullscreen_for_what_it_was() {
    let mut session = Session::new();
    let (second, _) = second_output(&mut session, 1);
    let name = session.state.output(second).unwrap().name.clone();
    let _windows = [(); 3].map(|()| session.open_window(400, 300));
    let [below, front, beside] = [1, 2, 3].map(WindowId);
    let state = &mut session.state;
    state.wm.move_to_screen(beside, second);
    state.set_window_mode(front, Mode::Maximized);
    for window in [below, beside, front] {
        state.set_window_mode(window, Mode::Fullscreen);
    }
    state.focus_window(front);
    let modes = |state: &State| [below, front, beside].map(|id| state.wm.get(id).unwrap().mode);

    // The one in front on the screen with the focus, and no other: one
    // behind it has nothing make way for it.
    let leave = json!({"do": "leave-fullscreen"});
    assert_eq!(ask(state, leave.clone()), Ok(json!(null)));
    let left = [Mode::Fullscreen, Mode::Maximized, Mode::Fullscreen];
    assert_eq!(modes(state), left);
    // What is in front is not fullscreen now.
    assert_eq!(ask(state, leave), Ok(json!(null)));
    assert_eq!(modes(state), left);
    // On the screen that is named.
    let leave = json!({"do": "leave-fullscreen", "output": name});
    assert_eq!(ask(state, leave), Ok(json!(null)));
    assert_eq!(
        modes(state),
        [Mode::Fullscreen, Mode::Maximized, Mode::Normal]
    );
    let nowhere = json!({"do": "leave-fullscreen", "output": "nowhere"});
    assert_eq!(ask(state, nowhere).unwrap_err()["code"], "not-found");
}
