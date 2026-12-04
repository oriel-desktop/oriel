//! Copies of what is shown: of an output, of a window and of the cursor.

use protocols::ext_foreign_toplevel_list_v1::client::{
    Event as ToplevelEvent, ExtForeignToplevelHandleV1, ExtForeignToplevelListV1,
    ext_foreign_toplevel_list_v1 as toplevel_list,
};
use protocols::ext_image_capture_source_v1::client::{
    ExtForeignToplevelImageCaptureSourceManagerV1, ExtOutputImageCaptureSourceManagerV1,
};
use protocols::ext_image_copy_capture_v1::client::{
    Event as CaptureEvent, ExtImageCopyCaptureCursorSessionV1, ExtImageCopyCaptureFrameV1,
    ExtImageCopyCaptureManagerV1, ExtImageCopyCaptureSessionV1,
    ext_image_copy_capture_cursor_session_v1 as capture_cursor,
    ext_image_copy_capture_frame_v1 as capture_frame,
    ext_image_copy_capture_session_v1 as capture_session,
};
use protocols::ext_image_copy_capture_v1::ext_image_copy_capture_frame_v1::FailureReason;
use protocols::ext_image_copy_capture_v1::ext_image_copy_capture_manager_v1::{
    self as capture_manager, Options,
};
use protocols::hyprland_toplevel_export_v1::client::{
    Event as ExportEvent, HyprlandToplevelExportManagerV1,
    hyprland_toplevel_export_frame_v1 as export_frame,
};
use protocols::hyprland_toplevel_export_v1::hyprland_toplevel_export_frame_v1;
use protocols::wayland::client::{
    Event as WaylandEvent, WlBuffer, WlCompositor, WlOutput, WlPointer, WlSeat, wl_pointer,
};
use protocols::wayland::wl_shm::Format;
use protocols::wlr_foreign_toplevel_management_v1::client::{
    ZwlrForeignToplevelHandleV1, ZwlrForeignToplevelManagerV1,
};

use oriel::geometry::Scale;

use crate::desktop::managed_told;
use crate::harness::*;

/// What the sessions and frames of a capture were told, in words.
pub fn capture_events(events: Vec<Event>) -> Vec<String> {
    let name = |event| match event {
        Event::Capture(CaptureEvent::ExtImageCopyCaptureSessionV1(_, event)) => match event {
            capture_session::Event::BufferSize { width, height } => {
                format!("size {width}x{height}")
            }
            capture_session::Event::ShmFormat { format } => format!("format {format:?}"),
            capture_session::Event::Done => "done".to_string(),
            other => format!("{other:?}"),
        },
        Event::Capture(CaptureEvent::ExtImageCopyCaptureFrameV1(_, event)) => match event {
            capture_frame::Event::Transform { transform } => format!("transform {transform:?}"),
            capture_frame::Event::Damage {
                x,
                y,
                width,
                height,
            } => format!("damage {x},{y} {width}x{height}"),
            // No two are the same.
            capture_frame::Event::PresentationTime { .. } => "time".to_string(),
            capture_frame::Event::Ready => "ready".to_string(),
            capture_frame::Event::Failed { reason } => format!("failed {reason:?}"),
        },
        Event::Capture(CaptureEvent::ExtImageCopyCaptureCursorSessionV1(_, event)) => match event {
            capture_cursor::Event::Enter => "enter".to_string(),
            capture_cursor::Event::Leave => "leave".to_string(),
            capture_cursor::Event::Position { x, y } => format!("position {x},{y}"),
            capture_cursor::Event::Hotspot { x, y } => format!("hotspot {x},{y}"),
        },
        _ => String::new(),
    };
    let names = events.into_iter().map(name);
    names.filter(|name| !name.is_empty()).collect()
}

impl Session {
    /// A session that captures the output, and what it is told first.
    pub fn capture_output(
        &mut self,
        options: Options,
    ) -> (ExtImageCopyCaptureSessionV1, Vec<String>) {
        let sources: ExtOutputImageCaptureSourceManagerV1 = self.bind(1);
        let manager: ExtImageCopyCaptureManagerV1 = self.bind(1);
        let output: WlOutput = self.bind(4);
        let source = sources.create_source(&output);
        let capture = manager.create_session(&source, options);
        source.destroy();
        let events = capture_events(self.pump());
        (capture, events)
    }

    /// Asks for a copy into a buffer and returns the frame with what it
    /// is told at once.
    pub fn capture_into(
        &mut self,
        capture: &ExtImageCopyCaptureSessionV1,
        buffer: &WlBuffer,
    ) -> (ExtImageCopyCaptureFrameV1, Vec<String>) {
        let frame = capture.create_frame();
        frame.attach_buffer(buffer);
        frame.damage_buffer(0, 0, i32::MAX, i32::MAX);
        frame.capture();
        let events = capture_events(self.pump());
        (frame, events)
    }
}

#[test]
fn a_capture_is_copied_at_once_and_then_whenever_the_output_has_changed() {
    let mut session = Session::with_scale(2);
    let window = session.open_window(400, 300);
    let (capture, events) = session.capture_output(Options::PAINT_CURSORS);
    assert_eq!(events, ["format Xrgb8888", "size 2560x1600", "done"]);
    let buffer = session.buffer(2560, 1600, Format::Xrgb8888);

    // The first copy is of everything.
    let (frame, events) = session.capture_into(&capture, &buffer);
    let whole = "damage 0,0 2560x1600";
    assert_eq!(events, ["transform Normal", whole, "time", "ready"]);
    frame.destroy();

    // The next one waits until there is something new to see, and says
    // where that is in pixels of the buffer.
    let (frame, events) = session.capture_into(&capture, &buffer);
    assert_eq!(events, [] as [&str; 0]);
    session.draw(&window.surface, 400, 300);
    let events = capture_events(session.pump());
    let rect = session.frames()[0];
    let changed = format!("damage {},{} 800x600", rect.x * 2, rect.y * 2);
    assert_eq!(
        events,
        ["transform Normal", changed.as_str(), "time", "ready"]
    );
    frame.destroy();

    // What changes while nobody asks is not forgotten.
    session.draw(&window.surface, 400, 300);
    session.pump();
    let (_, events) = session.capture_into(&capture, &buffer);
    assert_eq!(
        events,
        ["transform Normal", changed.as_str(), "time", "ready"]
    );
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_capture_fails_into_a_buffer_that_is_not_what_was_asked_for() {
    let mut session = Session::new();
    let (capture, _) = session.capture_output(Options(0));
    let failed = format!("failed {:?}", FailureReason::BufferConstraints);
    // The wrong size, and a format with an alpha channel.
    for buffer in [
        session.buffer(640, 480, Format::Xrgb8888),
        session.buffer(1280, 800, Format::Argb8888),
    ] {
        let (frame, events) = session.capture_into(&capture, &buffer);
        assert_eq!(events, [failed.as_str()]);
        frame.destroy();
    }
    // The output changes its size: the session says so, and the buffer
    // that was right is not any more.
    let buffer = session.buffer(1280, 800, Format::Xrgb8888);
    let (frame, events) = session.capture_into(&capture, &buffer);
    assert_eq!(events.last().map(String::as_str), Some("ready"));
    frame.destroy();
    let (frame, events) = session.capture_into(&capture, &buffer);
    assert_eq!(events, [] as [&str; 0]);
    session.state.set_output_scale(ONLY, Scale::whole(2));
    let events = capture_events(session.pump());
    assert_eq!(
        events,
        ["format Xrgb8888", "size 2560x1600", "done", failed.as_str()]
    );
    frame.destroy();

    // A frame outlives its session, but nothing is copied into it.
    let frame = capture.create_frame();
    frame.attach_buffer(&buffer);
    capture.destroy();
    frame.capture();
    let events = capture_events(session.pump());
    assert_eq!(events, [format!("failed {:?}", FailureReason::Stopped)]);
    assert!(session.protocol_error().is_none());
}

#[test]
fn what_a_capture_must_not_be_asked_is_a_protocol_error() {
    let mut session = Session::new();
    let sources: ExtOutputImageCaptureSourceManagerV1 = session.bind(1);
    let manager: ExtImageCopyCaptureManagerV1 = session.bind(1);
    let output: WlOutput = session.bind(4);
    let source = sources.create_source(&output);
    manager.create_session(&source, Options(2));
    session.pump();
    let expected = (manager.id(), capture_manager::Error::InvalidOption.raw());
    assert_eq!(session.protocol_error(), Some(expected));

    // A second frame while the first is there.
    let mut session = Session::new();
    let (capture, _) = session.capture_output(Options(0));
    let _frame = capture.create_frame();
    capture.create_frame();
    session.pump();
    let expected = (capture.id(), capture_session::Error::DuplicateFrame.raw());
    assert_eq!(session.protocol_error(), Some(expected));

    // A copy into nothing.
    let mut session = Session::new();
    let (capture, _) = session.capture_output(Options(0));
    let frame = capture.create_frame();
    frame.capture();
    session.pump();
    let expected = (frame.id(), capture_frame::Error::NoBuffer.raw());
    assert_eq!(session.protocol_error(), Some(expected));

    // Damage that is nowhere.
    let mut session = Session::new();
    let (capture, _) = session.capture_output(Options(0));
    let frame = capture.create_frame();
    frame.damage_buffer(0, 0, 0, 10);
    session.pump();
    let expected = (frame.id(), capture_frame::Error::InvalidBufferDamage.raw());
    assert_eq!(session.protocol_error(), Some(expected));

    // Another buffer once the copy was asked for.
    let mut session = Session::new();
    let (capture, _) = session.capture_output(Options(0));
    let buffer = session.buffer(1280, 800, Format::Xrgb8888);
    let (frame, _) = session.capture_into(&capture, &buffer);
    frame.attach_buffer(&buffer);
    session.pump();
    let expected = (frame.id(), capture_frame::Error::AlreadyCaptured.raw());
    assert_eq!(session.protocol_error(), Some(expected));
}

#[test]
fn the_cursor_is_captured_by_itself_for_those_who_ask_for_it_apart() {
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let seat: WlSeat = session.bind(7);
    let pointer: WlPointer = seat.get_pointer();
    let sources: ExtOutputImageCaptureSourceManagerV1 = session.bind(1);
    let manager: ExtImageCopyCaptureManagerV1 = session.bind(1);
    let output: WlOutput = session.bind(4);
    let source = sources.create_source(&output);
    let follow: ExtImageCopyCaptureCursorSessionV1 =
        manager.create_pointer_cursor_session(&source, &pointer);
    let picture = follow.get_capture_session();
    // Without a renderer the arrow has no picture: there is no cursor.
    let events = capture_events(session.pump());
    assert_eq!(events, ["format Argb8888", "size 1x1", "done"]);
    let (bare, _) = session.capture_output(Options(0));
    let whole = session.buffer(1280, 800, Format::Xrgb8888);
    let (frame, events) = session.capture_into(&bare, &whole);
    assert_eq!(events.last().map(String::as_str), Some("ready"));
    frame.destroy();

    // The client under the pointer draws a cursor of its own.
    session.state.pointer_motion(0, 1000.0, 700.0);
    session.open_window(400, 300);
    let (x, y) = (40.0, 60.0);
    session.state.pointer_motion(0, x, y);
    let enter = |event: &Event| match event {
        Event::Wayland(WaylandEvent::WlPointer(_, wl_pointer::Event::Enter { serial, .. })) => {
            Some(*serial)
        }
        _ => None,
    };
    let serial = session.pump().iter().find_map(enter).expect("an enter");
    let cursor = compositor.create_surface();
    pointer.set_cursor(serial, Some(&cursor), 3, 5);
    session.draw(&cursor, 16, 24);
    let events = capture_events(session.pump());
    let (px, py) = (x as i32, y as i32);
    assert_eq!(
        events,
        [
            "enter".to_string(),
            format!("position {px},{py}"),
            "hotspot 3,5".to_string(),
            "format Argb8888".to_string(),
            "size 16x24".to_string(),
            "done".to_string(),
        ]
    );
    let small = session.buffer(16, 24, Format::Argb8888);
    let (cursor_frame, events) = session.capture_into(&picture, &small);
    assert_eq!(
        events,
        ["transform Normal", "damage 0,0 16x24", "time", "ready"]
    );
    cursor_frame.destroy();

    // The pointer moves: its place is told, and neither the picture of
    // the cursor nor the output without it looks any different.
    let (cursor_frame, _) = session.capture_into(&picture, &small);
    let (frame, events) = session.capture_into(&bare, &whole);
    assert_eq!(
        events.last().map(String::as_str),
        Some("ready"),
        "the window"
    );
    frame.destroy();
    let (frame, events) = session.capture_into(&bare, &whole);
    assert_eq!(events, [] as [&str; 0]);
    session.state.pointer_motion(0, x + 7.0, y);
    let events = capture_events(session.pump());
    assert_eq!(events, [format!("position {},{py}", px + 7)]);

    // The cursor goes away.
    pointer.set_cursor(serial, None, 0, 0);
    let events = capture_events(session.pump());
    assert_eq!(events[0], "leave");
    assert!(session.protocol_error().is_none());
    drop((frame, cursor_frame));

    follow.get_capture_session();
    session.pump();
    let expected = (follow.id(), capture_cursor::Error::DuplicateSession.raw());
    assert_eq!(session.protocol_error(), Some(expected));
}

#[test]
fn a_window_is_captured_by_itself_for_as_long_as_it_is_there() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let other = session.open_window(200, 100);
    let list: ExtForeignToplevelListV1 = session.bind(1);
    let listed = |event: Event| match event {
        Event::Toplevel(ToplevelEvent::ExtForeignToplevelListV1(
            _,
            toplevel_list::Event::Toplevel { toplevel },
        )) => Some(toplevel),
        _ => None,
    };
    // In the order they were mapped.
    let handles: Vec<ExtForeignToplevelHandleV1> =
        session.pump().into_iter().filter_map(listed).collect();
    assert_eq!(handles.len(), 2);

    let sources: ExtForeignToplevelImageCaptureSourceManagerV1 = session.bind(1);
    let manager: ExtImageCopyCaptureManagerV1 = session.bind(1);
    let source = sources.create_source(&handles[0]);
    let capture = manager.create_session(&source, Options(0));
    let events = capture_events(session.pump());
    assert_eq!(events, ["format Xrgb8888", "size 400x300", "done"]);
    let buffer = session.buffer(400, 300, Format::Xrgb8888);
    let (frame, events) = session.capture_into(&capture, &buffer);
    let whole = ["transform Normal", "damage 0,0 400x300", "time", "ready"];
    assert_eq!(events, whole);
    frame.destroy();

    // What another window does is nothing to it; what it does is, told
    // from its own corner. Being behind the other makes no difference.
    let (frame, events) = session.capture_into(&capture, &buffer);
    assert_eq!(events, [] as [&str; 0]);
    session.draw(&other.surface, 200, 100);
    assert_eq!(capture_events(session.pump()), [] as [&str; 0]);
    session.draw(&window.surface, 400, 300);
    assert_eq!(capture_events(session.pump()), whole);
    frame.destroy();

    // It has another size: so have its buffers.
    let (frame, events) = session.capture_into(&capture, &buffer);
    assert_eq!(events, [] as [&str; 0]);
    session.draw(&window.surface, 500, 300);
    let failed = format!("failed {:?}", FailureReason::BufferConstraints);
    assert_eq!(
        capture_events(session.pump()),
        ["format Xrgb8888", "size 500x300", "done", failed.as_str()]
    );
    frame.destroy();

    // The window goes, and with it what there was to capture.
    let buffer = session.buffer(500, 300, Format::Xrgb8888);
    let (frame, events) = session.capture_into(&capture, &buffer);
    assert_eq!(events.last().map(String::as_str), Some("ready"));
    frame.destroy();
    let (frame, _) = session.capture_into(&capture, &buffer);
    window.toplevel.destroy();
    let stopped = format!("failed {:?}", FailureReason::Stopped);
    assert_eq!(
        capture_events(session.pump()),
        ["Stopped", stopped.as_str()]
    );
    frame.destroy();
    let (_, events) = session.capture_into(&capture, &buffer);
    assert_eq!(events, [stopped.as_str()]);

    // Neither the old source nor the handle leads anywhere now.
    for source in [source, sources.create_source(&handles[0])] {
        manager.create_session(&source, Options(0));
        assert_eq!(capture_events(session.pump()), ["Stopped"]);
    }
    assert!(session.protocol_error().is_none());
    drop(list);
}

/// What the frames of exported windows were told, in words.
fn export_events(events: Vec<Event>) -> Vec<String> {
    let name = |event| match event {
        Event::Export(ExportEvent::HyprlandToplevelExportFrameV1(_, event)) => Some(match event {
            export_frame::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => format!("buffer {format:?} {width}x{height} {stride}"),
            export_frame::Event::LinuxDmabuf { .. } => "dmabuf".to_string(),
            export_frame::Event::BufferDone => "done".to_string(),
            export_frame::Event::Damage {
                x,
                y,
                width,
                height,
            } => format!("damage {x},{y} {width}x{height}"),
            export_frame::Event::Flags { flags } => format!("flags {}", flags.raw()),
            // No two are the same.
            export_frame::Event::Ready { .. } => "ready".to_string(),
            export_frame::Event::Failed => "failed".to_string(),
        }),
        _ => None,
    };
    events.into_iter().filter_map(name).collect()
}

#[test]
fn a_window_is_exported_a_frame_at_a_time_and_then_whenever_it_has_changed() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let other = session.open_window(200, 100);
    let _tasks: ZwlrForeignToplevelManagerV1 = session.bind(3);
    // In the order they were mapped.
    let told = managed_told(session.pump());
    let new = told.into_iter().filter(|(_, said)| said == "new");
    let handles: Vec<ZwlrForeignToplevelHandleV1> = new.map(|(handle, _)| handle).collect();
    assert_eq!(handles.len(), 2);

    // What its buffer has to be like is told of every frame; the first
    // copy is of all of the window, and made at once.
    let manager: HyprlandToplevelExportManagerV1 = session.bind(2);
    let asked = ["buffer Xrgb8888 400x300 1600", "done"];
    let buffer = session.buffer(400, 300, Format::Xrgb8888);
    let frame = manager.capture_toplevel_with_wlr_toplevel_handle(0, &handles[0]);
    assert_eq!(export_events(session.pump()), asked);
    frame.copy(&buffer, 1);
    assert_eq!(export_events(session.pump()), ["flags 0", "ready"]);
    frame.destroy();

    // The next waits for the window to change, if it was not told
    // otherwise. What another window does is nothing to it, and being
    // behind that one makes no difference.
    let frame = manager.capture_toplevel_with_wlr_toplevel_handle(0, &handles[0]);
    assert_eq!(export_events(session.pump()), asked);
    frame.copy(&buffer, 0);
    assert_eq!(export_events(session.pump()), [""; 0]);
    session.draw(&other.surface, 200, 100);
    assert_eq!(export_events(session.pump()), [""; 0]);
    session.draw(&window.surface, 400, 300);
    let changed = ["flags 0", "damage 0,0 400x300", "ready"];
    assert_eq!(export_events(session.pump()), changed);
    frame.destroy();

    // A window that has another size by the time it is copied is copied
    // into the buffer that was asked for all the same; the next frame
    // is told the size it has.
    let frame = manager.capture_toplevel_with_wlr_toplevel_handle(0, &handles[0]);
    session.pump();
    frame.copy(&buffer, 0);
    session.draw(&window.surface, 500, 300);
    let resized = ["flags 0", "damage 0,0 500x300", "ready"];
    assert_eq!(export_events(session.pump()), resized);
    frame.destroy();
    let asked = ["buffer Xrgb8888 500x300 2000", "done"];
    let buffer = session.buffer(500, 300, Format::Xrgb8888);

    // The address Hyprland's socket gives a window names it as well.
    let address = session.state.wm.focused().unwrap().0 as u32 - 1;
    let frame = manager.capture_toplevel(0, address);
    assert_eq!(export_events(session.pump()), asked);
    frame.copy(&buffer, 1);
    assert_eq!(export_events(session.pump()), ["flags 0", "ready"]);
    frame.destroy();

    // The window goes while a copy of it is waiting, and before a
    // buffer was brought for another: neither is made.
    let waiting = manager.capture_toplevel_with_wlr_toplevel_handle(0, &handles[0]);
    let open = manager.capture_toplevel_with_wlr_toplevel_handle(0, &handles[0]);
    assert_eq!(export_events(session.pump()), [asked, asked].concat());
    waiting.copy(&buffer, 0);
    session.pump();
    window.toplevel.destroy();
    assert_eq!(export_events(session.pump()), ["failed"]);
    open.copy(&buffer, 0);
    assert_eq!(export_events(session.pump()), ["failed"]);
    // Nor is there anything to bring a buffer for from here on.
    manager.capture_toplevel_with_wlr_toplevel_handle(0, &handles[0]);
    manager.capture_toplevel(0, address);
    assert_eq!(export_events(session.pump()), ["failed", "failed"]);
    assert!(session.protocol_error().is_none());
}

#[test]
fn what_an_exported_frame_must_not_be_asked_is_a_protocol_error() {
    let export = |session: &mut Session| {
        session.open_window(400, 300);
        let address = session.state.wm.focused().unwrap().0 as u32;
        let manager: HyprlandToplevelExportManagerV1 = session.bind(2);
        let frame = manager.capture_toplevel(0, address);
        session.pump();
        frame
    };

    // A buffer of another size than was asked for.
    let mut session = Session::new();
    let frame = export(&mut session);
    frame.copy(&session.buffer(300, 300, Format::Xrgb8888), 1);
    session.pump();
    let error = hyprland_toplevel_export_frame_v1::Error::InvalidBuffer;
    assert_eq!(session.protocol_error(), Some((frame.id(), error.raw())));

    // A second copy into the same frame.
    let mut session = Session::new();
    let frame = export(&mut session);
    let buffer = session.buffer(400, 300, Format::Xrgb8888);
    frame.copy(&buffer, 1);
    session.pump();
    assert!(session.protocol_error().is_none());
    frame.copy(&buffer, 1);
    session.pump();
    let error = hyprland_toplevel_export_frame_v1::Error::AlreadyUsed;
    assert_eq!(session.protocol_error(), Some((frame.id(), error.raw())));
}

#[test]
fn the_capture_of_an_output_that_goes_stops() {
    let mut session = Session::new();
    let (id, output) = crate::harness::second_output(&mut session, 1);
    let sources: ExtOutputImageCaptureSourceManagerV1 = session.bind(1);
    let manager: ExtImageCopyCaptureManagerV1 = session.bind(1);
    let source = sources.create_source(&output);
    let capture = manager.create_session(&source, Options(0));
    let events = capture_events(session.pump());
    assert_eq!(events, ["format Xrgb8888", "size 1920x1080", "done"]);
    let buffer = session.buffer(1920, 1080, Format::Xrgb8888);
    let (frame, _) = session.capture_into(&capture, &buffer);
    frame.destroy();

    // One that waits for something new to see is told there is nothing
    // more, as is a session asked for of the source afterwards.
    let (_frame, events) = session.capture_into(&capture, &buffer);
    assert_eq!(events, [] as [&str; 0]);
    session.state.remove_output(id);
    let stopped = format!("failed {:?}", FailureReason::Stopped);
    assert_eq!(
        capture_events(session.pump()),
        ["Stopped", stopped.as_str()]
    );
    manager.create_session(&source, Options(0));
    assert_eq!(capture_events(session.pump()), ["Stopped"]);
    assert!(session.protocol_error().is_none());
}
