//! `xdg-toplevel-icon-v1`: the icon a window gives itself, which the task
//! switcher shows rather than that of its desktop entry.

use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use std::sync::{Mutex, MutexGuard, PoisonError};

use oriel::icons::Icon;
use protocols::wayland::client::{WlBuffer, WlShm};
use protocols::wayland::wl_shm::Format;
use protocols::xdg_toplevel_icon_v1::client::Event as IconEvent;
use protocols::xdg_toplevel_icon_v1::client::{
    XdgToplevelIconManagerV1, xdg_toplevel_icon_manager_v1,
};
use protocols::xdg_toplevel_icon_v1::xdg_toplevel_icon_v1::Error;
use rustix::fs::{MemfdFlags, memfd_create};

use crate::harness::*;

/// Held by a test for as long as it may have pixels read. The compositor
/// keeps the mapping it is reading for the whole process, being of one
/// thread, while the tests are a thread each: two that had pixels read at
/// once would take each other's mapping for their own. Nothing else that
/// is tested here reads a client's memory, as that takes a renderer.
fn reading() -> MutexGuard<'static, ()> {
    static READING: Mutex<()> = Mutex::new(());
    READING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A square buffer whose pixels are all one, given as the bytes of
/// `wl_shm`'s little-endian words: blue, green, red, alpha.
fn square(session: &Session, side: i32, pixel: [u8; 4]) -> WlBuffer {
    let shm: WlShm = session.bind(1);
    let mut file = File::from(memfd_create("icon", MemfdFlags::CLOEXEC).unwrap());
    file.write_all(&pixel.repeat((side * side) as usize))
        .unwrap();
    let pool = shm.create_pool(file.as_fd(), side * side * 4);
    let buffer = pool.create_buffer(0, side, side, side * 4, Format::Argb8888);
    pool.destroy();
    buffer
}

/// The picture the switcher would show for the focused window, if any.
fn shown(session: &mut Session) -> Option<Icon> {
    let window = session.state.wm.focused().unwrap();
    let number = session.state.window_icon(window);
    session.state.icons.get(number).cloned()
}

#[test]
fn the_sizes_wanted_are_told_on_binding() {
    let mut session = Session::new();
    let _manager: XdgToplevelIconManagerV1 = session.bind(1);
    let told: Vec<_> = session
        .pump()
        .into_iter()
        .filter_map(|event| match event {
            Event::Icon(IconEvent::XdgToplevelIconManagerV1(_, event)) => Some(event),
            _ => None,
        })
        .collect();
    assert!(matches!(
        told[..],
        [
            xdg_toplevel_icon_manager_v1::Event::IconSize { size: 64 },
            xdg_toplevel_icon_manager_v1::Event::Done,
        ]
    ));
}

#[test]
fn pixels_are_shown_from_the_next_commit_on() {
    let _reading = reading();
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let manager: XdgToplevelIconManagerV1 = session.bind(1);
    let icon = manager.create_icon();
    // The theme has no such icon, so the pixels are taken: those that
    // are large enough, and no larger than need be.
    icon.set_name("no-such-icon-anywhere");
    for side in [32, 128, 256] {
        icon.add_buffer(&square(&session, side, [1, 2, 3, 4]), 1);
    }
    manager.set_icon(&window.toplevel, Some(&icon));
    icon.destroy();
    session.pump();
    assert!(shown(&mut session).is_none());

    window.surface.commit();
    session.pump();
    let Some(Icon::Pixels { size, pixels }) = shown(&mut session) else {
        panic!("no pixels shown");
    };
    assert_eq!((size.w, size.h), (128, 128));
    assert_eq!(pixels[..4], [3, 2, 1, 4]);
}

#[test]
fn an_icon_let_go_of_leaves_the_table() {
    let _reading = reading();
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let manager: XdgToplevelIconManagerV1 = session.bind(1);
    let icon = manager.create_icon();
    icon.add_buffer(&square(&session, 16, [0, 0, 0, 255]), 1);
    manager.set_icon(&window.toplevel, Some(&icon));
    window.surface.commit();
    session.pump();
    let focused = session.state.wm.focused().unwrap();
    let number = session.state.window_icon(focused);
    assert!(session.state.icons.get(number).is_some());

    // Back to that of the desktop entry, which there is none of here.
    manager.set_icon(&window.toplevel, None);
    window.surface.commit();
    session.pump();
    assert_eq!(session.state.window_icon(focused), 0);
    assert!(session.state.icons.get(number).is_none());

    // And when the window goes, so does its icon.
    let icon = manager.create_icon();
    icon.add_buffer(&square(&session, 16, [0, 0, 0, 255]), 1);
    manager.set_icon(&window.toplevel, Some(&icon));
    window.surface.commit();
    session.pump();
    let number = session.state.window_icon(focused);
    window.toplevel.destroy();
    session.pump();
    assert!(session.state.icons.get(number).is_none());
}

#[test]
fn an_icon_set_cannot_be_changed() {
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let manager: XdgToplevelIconManagerV1 = session.bind(1);
    let icon = manager.create_icon();
    icon.set_name("folder");
    manager.set_icon(&window.toplevel, Some(&icon));
    icon.set_name("folder-open");
    session.pump();
    assert_eq!(
        session.protocol_error(),
        Some((icon.id(), Error::Immutable as u32))
    );
}

#[test]
fn a_buffer_must_be_square() {
    let mut session = Session::new();
    let manager: XdgToplevelIconManagerV1 = session.bind(1);
    let icon = manager.create_icon();
    icon.add_buffer(&session.buffer(32, 16, Format::Argb8888), 1);
    session.pump();
    assert_eq!(
        session.protocol_error(),
        Some((icon.id(), Error::InvalidBuffer as u32))
    );
}

#[test]
fn pixels_are_told_of_as_a_file_for_as_long_as_they_are_the_icon() {
    let _reading = reading();
    let mut session = Session::new();
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("told-icons");
    session.state.icons.write_into(dir.clone());
    let window = session.open_window(300, 200);
    let told = session.state.subscribe();
    let icons = |session: &mut Session| {
        let events = heard(session, &told);
        let windows = events.iter().filter(|event| event["event"] == "window");
        windows
            .map(|event| event["window"]["icon"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(icons(&mut session), [serde_json::Value::Null]);

    // Half red, half seen through: in the buffer the red is multiplied.
    let manager: XdgToplevelIconManagerV1 = session.bind(1);
    let icon = manager.create_icon();
    icon.add_buffer(&square(&session, 16, [0, 0, 128, 128]), 1);
    manager.set_icon(&window.toplevel, Some(&icon));
    window.surface.commit();
    let said = icons(&mut session);
    let [serde_json::Value::String(path)] = &said[..] else {
        panic!("{said:?}");
    };
    assert!(path.starts_with(dir.to_str().unwrap()), "{path}");
    let windows = ask(&mut session.state, serde_json::json!({"do": "windows"})).unwrap();
    assert_eq!(windows[0]["icon"], path.as_str());
    let picture = image::open(path).unwrap().into_rgba8();
    assert_eq!(picture.dimensions(), (16, 16));
    assert_eq!(picture.get_pixel(0, 0).0, [255, 0, 0, 128]);

    // Another icon is another file, and the one before is gone.
    let icon = manager.create_icon();
    icon.add_buffer(&square(&session, 16, [0, 0, 0, 255]), 1);
    manager.set_icon(&window.toplevel, Some(&icon));
    window.surface.commit();
    let said = icons(&mut session);
    assert!(said.len() == 1 && said[0] != path.as_str(), "{said:?}");
    assert!(!std::path::Path::new(path).exists());

    manager.set_icon(&window.toplevel, None);
    window.surface.commit();
    assert_eq!(icons(&mut session), [serde_json::Value::Null]);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
}

#[test]
fn pixels_whose_file_was_made_shorter_are_no_icon() {
    let _reading = reading();
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let shm: WlShm = session.bind(1);
    let side = 64;
    let file = File::from(memfd_create("icon", MemfdFlags::CLOEXEC).unwrap());
    file.set_len((side * side * 4) as u64).unwrap();
    let pool = shm.create_pool(file.as_fd(), side * side * 4);
    let buffer = pool.create_buffer(0, side, side, side * 4, Format::Argb8888);
    let manager: XdgToplevelIconManagerV1 = session.bind(1);
    let icon = manager.create_icon();
    icon.add_buffer(&buffer, 1);
    session.pump();
    // What is read of it now is not there, which is survived.
    file.set_len(0).unwrap();
    manager.set_icon(&window.toplevel, Some(&icon));
    window.surface.commit();
    session.pump();
    assert!(session.protocol_error().is_none());
    assert!(shown(&mut session).is_none());
}
