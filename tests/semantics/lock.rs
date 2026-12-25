//! Keeping others out and noticing that nobody is there: the lock, the
//! screen going dark, and those told of the user doing nothing.

use protocols::ext_idle_notify_v1::client::{
    Event as IdleEvent, ExtIdleNotificationV1, ExtIdleNotifierV1, ext_idle_notification_v1,
};
use protocols::ext_session_lock_v1::client::{
    Event as LockEvent, ExtSessionLockManagerV1, ExtSessionLockSurfaceV1, ExtSessionLockV1,
    ext_session_lock_surface_v1 as lock_surface, ext_session_lock_v1 as session_lock,
};
use protocols::idle_inhibit_v1::client::ZwpIdleInhibitManagerV1;
use protocols::wayland::client::{
    Event as WaylandEvent, WlCompositor, WlOutput, WlSeat, WlSurface, wl_keyboard, wl_pointer,
};

use oriel::effect::Chosen;
use oriel::geometry::Rect;
use oriel::input::{BUTTON_LEFT, BUTTON_RIGHT};
use oriel::state::DEFAULT_SIZE;

use serde_json::json;

use crate::harness::*;
use crate::input::{bind_shortcut, shortcuts_told};
use oriel::ipc::Context;

/// What a lock was told among some events: that the session is locked,
/// or that it is finished.
fn lock_told(events: &[Event], of: &ExtSessionLockV1) -> Vec<&'static str> {
    let told = |event: &Event| match event {
        Event::Lock(LockEvent::ExtSessionLockV1(lock, event)) if lock == of => Some(match event {
            session_lock::Event::Locked => "locked",
            session_lock::Event::Finished => "finished",
        }),
        _ => None,
    };
    events.iter().filter_map(told).collect()
}

impl Session {
    /// Locks the session the way a program that locks does.
    pub(crate) fn lock(&mut self) -> ExtSessionLockV1 {
        let manager: ExtSessionLockManagerV1 = self.bind(1);
        let lock = manager.lock();
        let events = self.pump();
        assert_eq!(lock_told(&events, &lock), ["locked"]);
        lock
    }

    /// Shows a surface on an output of a locked session: as large as it
    /// is told, once it has said that it knows.
    pub(crate) fn lock_surface(
        &mut self,
        lock: &ExtSessionLockV1,
        output: &WlOutput,
    ) -> (WlSurface, ExtSessionLockSurfaceV1) {
        let compositor: WlCompositor = self.bind(6);
        let surface = compositor.create_surface();
        let shown = lock.get_lock_surface(&surface, output);
        let events = self.pump();
        let size = events.iter().find_map(|event| match event {
            Event::Lock(LockEvent::ExtSessionLockSurfaceV1(
                of,
                lock_surface::Event::Configure {
                    serial,
                    width,
                    height,
                },
            )) if *of == shown => Some((*serial, *width as i32, *height as i32)),
            _ => None,
        });
        let (serial, width, height) = size.expect("a size");
        shown.ack_configure(serial);
        self.draw(&surface, width, height);
        self.pump();
        (surface, shown)
    }
}

#[test]
fn a_program_locks_the_session_and_only_what_it_shows_is_reached() {
    let (alt, ctrl, key_a, backspace) = (56, 29, 30, 14);
    let mut session = Session::new();
    session.state.set_switching(true);
    let seat: WlSeat = session.bind(7);
    let (_pointer, _keyboard) = (seat.get_pointer(), seat.get_keyboard());
    let output: WlOutput = session.bind(4);
    let window = session.open_window(400, 300);
    let focus = |session: &Session| session.state.keyboard_focus().map(|s| s.id());
    assert_eq!(focus(&session), Some(window.surface.id()));
    assert_eq!(session.state.scene().1.len(), 1);

    // Locked at once: the window is gone from what shows, and its
    // client is told that it has lost the keyboard. Until the program
    // shows something, the output is black and nothing else.
    session.pump();
    let manager: ExtSessionLockManagerV1 = session.bind(1);
    let lock = manager.lock();
    let events = session.pump();
    assert_eq!(lock_told(&events, &lock), ["locked"]);
    assert!(session.state.locked() && focus(&session).is_none());
    let left = |event: &Event| {
        matches!(
            event,
            Event::Wayland(WaylandEvent::WlKeyboard(
                _,
                wl_keyboard::Event::Leave { .. }
            ))
        )
    };
    assert!(events.iter().any(left), "{events:?}");
    let (elements, shown) = session.state.scene();
    assert!(shown.is_empty());
    let whole = Rect::new(0, 0, DEFAULT_SIZE.w, DEFAULT_SIZE.h);
    assert_eq!((elements.len(), elements[0].opaque), (1, Some(whole)));
    // Keys and buttons are nobody's meanwhile, and open nothing.
    tap(&mut session, key_a);
    session.state.pointer_motion(0, 300.0, 300.0);
    session.state.pointer_button(0, BUTTON_RIGHT, true);
    session.state.pointer_button(0, BUTTON_RIGHT, false);
    let events = session.pump();
    assert!(events.is_empty(), "{events:?}");
    assert!(session.state.menu().is_none());

    // What the program shows is as large as the output, has the
    // keyboard, and is what the pointer reaches.
    let (surface, shown) = session.lock_surface(&lock, &output);
    assert_eq!(focus(&session), Some(surface.id()));
    assert_eq!(session.shown(), [whole]);
    session.state.pointer_motion(0, 310.0, 300.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    tap(&mut session, key_a);
    let events = session.pump();
    // The pointer was on it from the moment it showed.
    let under = session
        .state
        .seat
        .focus
        .as_ref()
        .map(|focus| focus.surface.id());
    let entered = under == Some(surface.id());
    let pressed = |event: &&Event| {
        matches!(
            event,
            Event::Wayland(WaylandEvent::WlPointer(_, wl_pointer::Event::Button { .. }))
        )
    };
    assert!(
        entered && events.iter().filter(pressed).count() == 2,
        "{events:?}"
    );
    assert_eq!(keys(&events).len(), 2);

    // A window that opens meanwhile gets neither the keyboard nor a
    // place in what shows; the keys the compositor keeps to itself are
    // the lock's too, so that none of them leads past it.
    let other = session.open_window(200, 100);
    assert_eq!(focus(&session), Some(surface.id()));
    assert_eq!(session.shown(), [whole]);
    session.state.keyboard_key(0, ctrl, true);
    session.state.keyboard_key(0, alt, true);
    tap(&mut session, backspace);
    session.state.keyboard_key(0, alt, false);
    session.state.keyboard_key(0, ctrl, false);
    session.state.keyboard_key(0, alt, true);
    tap(&mut session, 15); // Tab
    session.state.keyboard_key(0, alt, false);
    assert!(session.state.running && session.state.locked());
    assert!(!session.state.switcher_open());
    assert_eq!(keys(&session.pump()).len(), 10);

    // Another that asks for the lock is over before it began, and
    // cannot unlock.
    let second = manager.lock();
    assert_eq!(lock_told(&session.pump(), &second), ["finished"]);
    second.destroy();
    session.pump();
    assert!(session.state.locked() && session.protocol_error().is_none());

    // The one that holds it unlocks: the session is back, and the
    // keyboard with the window that had it.
    lock.unlock_and_destroy();
    let events = session.pump();
    assert!(!session.state.locked());
    assert_eq!(focus(&session), Some(other.surface.id()));
    assert_eq!(session.state.scene().1.len(), 2);
    let back = |event: &Event| {
        matches!(
            event,
            Event::Wayland(WaylandEvent::WlKeyboard(
                _,
                wl_keyboard::Event::Enter { .. }
            ))
        )
    };
    assert!(events.iter().any(back), "{events:?}");
    shown.destroy();
    session.pump();
    assert!(session.protocol_error().is_none());
    drop(window);
}

#[test]
fn what_a_lock_showed_rises_and_fades_away_over_the_session_once_it_is_unlocked() {
    let mut session = Session::new();
    let output: WlOutput = session.bind(4);
    let window = session.open_window(400, 300);
    let lock = session.lock();
    let (_surface, shown) = session.lock_surface(&lock, &output);
    let effects = |session: &Session| {
        let (elements, _) = session.state.scene();
        let effects = elements.into_iter().filter_map(|element| element.effect);
        effects.collect::<Vec<_>>()
    };
    assert!(effects(&session).is_empty());

    // Unlocked, the session is back at once, the window to be reached
    // and shown, with the black and what the program showed over it,
    // rising and fading away about the whole of the outputs, its
    // program having let go of it.
    lock.unlock_and_destroy();
    shown.destroy();
    session.pump();
    assert!(!session.state.locked());
    let (elements, surfaces) = session.state.scene();
    let surfaces: Vec<_> = surfaces.iter().map(|surface| surface.id()).collect();
    assert_eq!(surfaces, [window.surface.id()]);
    let whole = Rect::new(0, 0, DEFAULT_SIZE.w, DEFAULT_SIZE.h);
    let going = effects(&session);
    let rise = oriel::effect::named("rise").unwrap();
    assert_eq!(going.len(), 2, "the black and the lock's surface");
    for effect in &going {
        assert_eq!((Some(effect.id), effect.leaving), (rise, true));
        assert_eq!(effect.frame, whole);
    }
    // In front of everything, and in the way of nothing.
    let last = elements.iter().rev().take(2);
    assert!(last.into_iter().all(|element| element.effect.is_some()));
    let rect = session.state.wm.visible().next().unwrap().rect;
    let (x, y) = (rect.x + rect.w / 2, rect.y + rect.h / 2);
    let hit = session.state.hit_test(x, y);
    let reached = matches!(&hit, oriel::input::Hit::Surface { surface, .. }
        if surface.id() == window.surface.id());
    assert!(reached, "the window is what the pointer reaches");

    // A moment later it is gone.
    std::thread::sleep(std::time::Duration::from_millis(440));
    session.pump();
    assert!(effects(&session).is_empty() && !session.state.effects_running());
    assert!(session.protocol_error().is_none());
}

#[test]
fn each_screen_is_unlocked_in_the_effect_chosen_about_its_own_middle() {
    let mut session = Session::new();
    let output: WlOutput = session.bind(4);
    let (id, other) = second_output(&mut session, 1);
    let zoom = oriel::effect::named("zoom").unwrap();
    let unlock = |session: &mut Session, effect| {
        session.state.set_effects(Chosen {
            unlock: effect,
            ..Chosen::default()
        });
        let lock = session.lock();
        let (_first, first) = session.lock_surface(&lock, &output);
        let (_second, second) = session.lock_surface(&lock, &other);
        lock.unlock_and_destroy();
        first.destroy();
        second.destroy();
        session.pump();
        assert!(!session.state.locked());
    };
    unlock(&mut session, zoom);
    let second = session.state.output(id).unwrap().rect();
    let first = Rect::new(0, 0, DEFAULT_SIZE.w, DEFAULT_SIZE.h);
    let (elements, _) = session.state.scene();
    let going = elements.iter().filter_map(|element| {
        let effect = element.effect.as_ref()?;
        assert_eq!((Some(effect.id), effect.leaving), (zoom, true));
        assert_eq!(element.rect, effect.frame, "each fills its own screen");
        Some(effect.frame)
    });
    let going: Vec<Rect> = going.collect();
    assert_eq!(going, [first, first, second, second]);

    // With no effect it is gone at once.
    std::thread::sleep(std::time::Duration::from_millis(300));
    session.pump();
    unlock(&mut session, None);
    assert!(!session.state.effects_running());
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_locked_session_gives_the_keyboard_to_the_primary_screen_whichever_has_the_focus() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    let output: WlOutput = session.bind(4);
    let primary = session.state.wm.primary().id;
    let (_, other) = second_output(&mut session, 1);
    let screens: Vec<_> = session.state.wm.screens().iter().map(|s| s.id).collect();
    let second = *screens.iter().find(|&&id| id != primary).unwrap();
    session.state.wm.set_current(second);

    // The other screen's surface comes first, and has the focus.
    let lock = session.lock();
    let (_beside, _) = session.lock_surface(&lock, &other);
    let (main, _) = session.lock_surface(&lock, &output);
    let focus = session.state.keyboard_focus().map(|s| s.id());
    assert_eq!(focus, Some(main.id()));
}

#[test]
fn a_session_stays_locked_when_the_program_that_locked_it_goes() {
    let mut session = Session::new();
    let output: WlOutput = session.bind(4);
    let _window = session.open_window(400, 300);
    let lock = session.lock();
    let _shown = session.lock_surface(&lock, &output);
    assert_eq!(session.shown().len(), 1);

    // Its connection ends without a word.
    session
        .server
        .remove_client(&session.peer, &mut session.state);
    assert!(session.state.locked());
    let (elements, shown) = session.state.scene();
    assert!(shown.is_empty() && elements.len() == 1);
    assert!(session.state.keyboard_focus().is_none());
}

#[test]
fn a_program_that_locks_and_breaks_the_rules_is_told_so() {
    // Going without unlocking is not for the one that holds the lock.
    let mut session = Session::new();
    let lock = session.lock();
    lock.destroy();
    session.pump();
    assert_eq!(session.protocol_error(), Some((lock.id(), 0)));

    // Unlocking is for nobody else.
    let mut session = Session::new();
    let _lock = session.lock();
    let manager: ExtSessionLockManagerV1 = session.bind(1);
    let second = manager.lock();
    second.unlock_and_destroy();
    session.pump();
    assert_eq!(session.protocol_error(), Some((second.id(), 1)));

    // One surface for an output.
    let mut session = Session::new();
    let output: WlOutput = session.bind(4);
    let lock = session.lock();
    let _shown = session.lock_surface(&lock, &output);
    let compositor: WlCompositor = session.bind(6);
    let surface = compositor.create_surface();
    let _again = lock.get_lock_surface(&surface, &output);
    session.pump();
    assert_eq!(session.protocol_error(), Some((lock.id(), 3)));

    // No buffer before the size was acknowledged, and none of another
    // size after.
    let mut session = Session::new();
    let output: WlOutput = session.bind(4);
    let lock = session.lock();
    let compositor: WlCompositor = session.bind(6);
    let surface = compositor.create_surface();
    let shown = lock.get_lock_surface(&surface, &output);
    session.draw(&surface, 1280, 800);
    session.pump();
    assert_eq!(session.protocol_error(), Some((shown.id(), 0)));

    let mut session = Session::new();
    let output: WlOutput = session.bind(4);
    let lock = session.lock();
    let (surface, shown) = session.lock_surface(&lock, &output);
    session.draw(&surface, 640, 400);
    session.pump();
    assert_eq!(session.protocol_error(), Some((shown.id(), 2)));
}

#[test]
fn the_screen_goes_dark_by_itself_and_comes_back_with_the_first_input() {
    use std::time::{Duration, Instant};
    let mut session = Session::new();
    // The interface says how long, on the compositor's own socket.
    let idle = |seconds: serde_json::Value| json!({"do": "idle", "seconds": seconds});
    assert_eq!(
        ask(&mut session.state, idle(json!(120))),
        Ok(serde_json::Value::Null)
    );
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    let output: WlOutput = session.bind(4);
    let start = Instant::now();
    let after = |seconds: u64| start + Duration::from_secs(seconds);
    session.state.pointer_motion(0, 10.0, 10.0);
    let due = session.state.idle_deadline().unwrap();
    assert!(due > after(119) && due < after(121));

    // Nothing locks by itself, and it is not dark yet.
    session.state.wake(after(70));
    assert!(!session.state.locked() && !session.state.screen_dark());
    // A program locks; and locked, the screen is dark soon after.
    let lock = session.lock();
    let _shown = session.lock_surface(&lock, &output);
    let locked = Instant::now();
    session.state.wake(locked + Duration::from_secs(20));
    assert!(!session.state.screen_dark());
    session.state.wake(locked + Duration::from_secs(31));
    assert!(session.state.locked() && session.state.screen_dark());
    assert!(session.state.idle_deadline().is_none());
    // Dark is black, and nothing else.
    let (elements, shown) = session.state.scene();
    assert!(elements.len() == 1 && shown.is_empty());
    assert!(elements[0].opaque.is_some());

    // The key that finds it dark brings it back and is nobody's; the
    // next is the lock's.
    session.pump();
    tap(&mut session, 30);
    assert!(!session.state.screen_dark() && session.state.locked());
    assert!(keys(&session.pump()).is_empty());
    tap(&mut session, 30);
    assert_eq!(keys(&session.pump()).len(), 2);
    lock.unlock_and_destroy();
    session.pump();
    assert!(!session.state.locked());

    // Open, the screen goes dark later, and the pointer brings it back.
    let state = &mut session.state;
    let now = Instant::now();
    state.wake(now + Duration::from_secs(119));
    assert!(!state.screen_dark());
    state.wake(now + Duration::from_secs(121));
    assert!(state.screen_dark() && !state.locked());
    state.pointer_motion(0, 20.0, 20.0);
    assert!(!state.screen_dark());
    // Not at all, where that is not wanted.
    assert_eq!(ask(state, idle(json!(0))), Ok(serde_json::Value::Null));
    assert!(state.idle_deadline().is_none());
    // Nor what would go dark under the hands, or is no time at all.
    let message = |state: &mut oriel::state::State, seconds| {
        let err = ask(state, idle(seconds)).unwrap_err();
        err["message"].as_str().unwrap().to_string()
    };
    assert!(message(state, json!(5)).contains("from 10"));
    assert!(message(state, json!("soon")).contains("expected u64"));
    assert!(state.idle_deadline().is_none());
}

#[test]
fn a_client_keeps_the_screen_from_going_dark_while_its_window_is_to_be_seen() {
    use std::time::{Duration, Instant};
    let mut session = Session::new();
    session.state.set_screen_off_after(60).unwrap();
    let window = session.open_window(400, 300);
    let manager: ZwpIdleInhibitManagerV1 = session.bind(1);
    let inhibitor = manager.create_inhibitor(&window.surface);
    session.pump();
    assert!(session.state.idle_inhibited());
    let later = |seconds: u64| Instant::now() + Duration::from_secs(seconds);
    session.state.wake(later(61));
    assert!(!session.state.screen_dark());

    // Out of sight, the window keeps nothing from happening.
    window.toplevel.set_minimized();
    session.pump();
    assert!(!session.state.idle_inhibited());

    // Neither does it once it no longer asks; from then on the screen
    // goes dark as long after as it would after an input.
    let other = session.open_window(400, 300);
    let second = manager.create_inhibitor(&other.surface);
    session.pump();
    assert!(session.state.idle_inhibited());
    second.destroy();
    inhibitor.destroy();
    session.pump();
    assert!(!session.state.idle_inhibited() && session.state.inhibitors.is_empty());
    session.state.wake(later(30));
    assert!(!session.state.screen_dark());
    session.state.wake(later(61));
    assert!(session.state.screen_dark());
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_client_is_told_when_nothing_is_done_for_as_long_as_it_says_and_when_something_is() {
    use std::time::{Duration, Instant};
    // Nothing of the compositor's own happens for doing nothing.
    let mut session = Session::new();
    session.state.set_screen_off_after(0).unwrap();
    let seat: WlSeat = session.bind(7);
    let _keyboard = seat.get_keyboard();
    let window = session.open_window(400, 300);
    let notifier: ExtIdleNotifierV1 = session.bind(2);
    let short = notifier.get_idle_notification(60_000, &seat);
    let long = notifier.get_idle_notification(300_000, &seat);
    let input = notifier.get_input_idle_notification(60_000, &seat);
    session.pump();
    let told = |session: &mut Session, of: &ExtIdleNotificationV1| -> Vec<&'static str> {
        let said = |event: Event| match event {
            Event::Idle(IdleEvent::ExtIdleNotificationV1(note, event)) if note == *of => {
                Some(match event {
                    ext_idle_notification_v1::Event::Idled => "idled",
                    ext_idle_notification_v1::Event::Resumed => "resumed",
                })
            }
            _ => None,
        };
        session.pump().into_iter().filter_map(said).collect()
    };
    let later = |seconds: u64| Instant::now() + Duration::from_secs(seconds);
    let due = session
        .state
        .idle_deadline()
        .expect("something to wait for");
    assert!(due > later(59) && due < later(61));

    // Each in its own time, and once.
    session.state.wake(later(30));
    assert!(told(&mut session, &short).is_empty());
    session.state.wake(later(61));
    session.state.wake(later(90));
    let events = session.pump();
    let idled = |event: &&Event| matches!(event, Event::Idle(_));
    assert_eq!(events.iter().filter(idled).count(), 2, "{events:?}");
    let due = session.state.idle_deadline().unwrap();
    assert!(due > later(299) && due < later(301));

    // A key is for the window as ever, and tells those that were told
    // that somebody is there again; the other hears nothing.
    tap(&mut session, 30);
    let events = session.pump();
    assert_eq!(keys(&events).len(), 2);
    let resumed = |event: &&Event| {
        matches!(
            event,
            Event::Idle(IdleEvent::ExtIdleNotificationV1(
                _,
                ext_idle_notification_v1::Event::Resumed
            ))
        )
    };
    assert_eq!(events.iter().filter(resumed).count(), 2, "{events:?}");
    session.state.wake(later(301));
    assert_eq!(told(&mut session, &long), ["idled"]);
    session.state.pointer_motion(0, 500.0, 500.0);
    assert_eq!(told(&mut session, &long), ["resumed"]);

    // While a window keeps the screen from going dark, only the one
    // that goes by input alone is told; the others start over.
    let manager: ZwpIdleInhibitManagerV1 = session.bind(1);
    let inhibitor = manager.create_inhibitor(&window.surface);
    session.pump();
    session.state.wake(later(61));
    let events = session.pump();
    assert_eq!(events.iter().filter(idled).count(), 1, "{events:?}");
    assert!(told(&mut session, &input).is_empty());
    assert!(session.state.idle_deadline().unwrap() > later(60));
    inhibitor.destroy();
    session.pump();
    // As long again after the moment they were held off at.
    session.state.wake(later(125));
    assert_eq!(told(&mut session, &short), ["idled"]);

    // One that is gone is waited for no longer.
    short.destroy();
    long.destroy();
    input.destroy();
    session.pump();
    assert!(session.state.idle_notes.is_empty());
    assert!(session.state.idle_deadline().is_none());
    // No time at all is up at once.
    let now = notifier.get_idle_notification(0, &seat);
    session.pump();
    session.state.wake(Instant::now());
    assert_eq!(told(&mut session, &now), ["idled"]);
    assert!(session.protocol_error().is_none());
}

#[test]
fn behind_a_lock_the_program_that_locks_is_still_told_of_its_shortcuts() {
    const MUTE: u32 = 113;
    const VOLUME_UP: u32 = 115;
    let mut session = Session::new();
    // The program that locks, and another, on the compositor's own
    // socket: known there by their processes.
    session.state.pids.insert(session.peer.id(), 100);
    let mut shell = Context {
        pid: Some(100),
        ..Context::default()
    };
    let mut other = Context {
        pid: Some(200),
        ..Context::default()
    };
    bind_shortcut(
        &mut session,
        &mut shell,
        "oriel-desk:mute",
        &["XF86AudioMute"],
    );
    bind_shortcut(
        &mut session,
        &mut other,
        "oriel-desk:volumeUp",
        &["XF86AudioRaiseVolume"],
    );
    session.lock();
    shortcuts_told(&mut session, &shell);
    let tap = |session: &mut Session, code: u32| {
        session.state.keyboard_key(0, code, true);
        session.state.keyboard_key(0, code, false);
    };
    tap(&mut session, MUTE);
    let pressed = ["oriel-desk:mute pressed", "oriel-desk:mute released"];
    assert_eq!(shortcuts_told(&mut session, &shell), pressed);
    tap(&mut session, VOLUME_UP);
    assert_eq!(shortcuts_told(&mut session, &other), [""; 0]);

    // Locked by another process, the interface is told nothing.
    session.state.pids.insert(session.peer.id(), 300);
    tap(&mut session, MUTE);
    assert_eq!(shortcuts_told(&mut session, &shell), [""; 0]);
}
