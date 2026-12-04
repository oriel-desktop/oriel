//! `hyprland-toplevel-export-v1`: a client has what one window shows
//! copied into a buffer of its own, a frame for each time it asks. It is
//! the one way Quickshell knows to the picture of a window.
//!
//! The picture is the one `ext-image-copy-capture` gives of a window,
//! made by the same means ([`super::image_capture`]): the window and its
//! popups, nothing of its frame, whether or not it can be seen.
//!
//! A frame is an object for one copy, told what its buffer has to be
//! like when it is made. What changed in a window since it was last
//! copied can therefore not be kept with the frame; it is kept in a
//! [`Stream`], one for each window a client has copied, with the cursor
//! or without. A stream is followed with every frame of an output, which
//! is work, so it does not outlive the last frame that was asked of it
//! by long: a client that asks again later is given all of the window,
//! as if for the first time.

use std::time::{Duration, Instant};

use protocols::hyprland_toplevel_export_v1::hyprland_toplevel_export_frame_v1::{Error, Flags};
use protocols::hyprland_toplevel_export_v1::{
    HyprlandToplevelExportFrameV1, HyprlandToplevelExportManagerV1,
    hyprland_toplevel_export_frame_v1, hyprland_toplevel_export_manager_v1,
};
use protocols::wayland::WlBuffer;
use protocols::wayland::wl_shm::Format;
use protocols::wlr_foreign_toplevel_management_v1::ZwlrForeignToplevelHandleV1;
use wire::{Bind, ObjectMap};

use crate::geometry::Size;
use crate::protocol::image_capture::{Live, Source, Subject, fits};
use crate::protocol::now;
use crate::state::State;
use crate::wm::WindowId;

/// How long a stream is followed after the last frame that was asked of
/// it: long enough for a client that goes on to ask for the next.
const LINGER: Duration = Duration::from_secs(1);

fn subject(window: WindowId, cursor: bool) -> Subject {
    let source = Source::Window(window);
    Subject::Whole { source, cursor }
}

/// A window as one client has it copied, from one frame to the next.
struct Stream {
    /// What changed is counted from the last copy asked of the same
    /// manager.
    manager: HyprlandToplevelExportManagerV1,
    window: WindowId,
    cursor: bool,
    live: Live,
    /// When a frame was last asked for or copied.
    asked: Instant,
}

/// A frame that is not over: the client was told what to bring, and has
/// not been told how the copy went.
pub struct Frame {
    manager: HyprlandToplevelExportManagerV1,
    window: WindowId,
    cursor: bool,
    /// The size the client was told its buffer has to have, in physical
    /// pixels.
    size: Size,
    /// What the client brought; then the copy is waiting to be made.
    buffer: Option<WlBuffer>,
    /// The copy does not wait for the window to change.
    at_once: bool,
}

impl Frame {
    fn of(&self, stream: &Stream) -> bool {
        (&self.manager, self.window, self.cursor) == (&stream.manager, stream.window, stream.cursor)
    }
}

#[derive(Default)]
pub struct ExportState {
    streams: Vec<Stream>,
    frames: ObjectMap<HyprlandToplevelExportFrameV1, Frame>,
}

impl State {
    /// Starts a frame: tells the client what buffer to bring for a
    /// window as large as it is now, or that there is no such window.
    fn export_frame(
        &mut self,
        manager: &HyprlandToplevelExportManagerV1,
        frame: HyprlandToplevelExportFrameV1,
        cursor: bool,
        window: Option<WindowId>,
    ) {
        let scale = self.largest_scale();
        let content = window.and_then(|window| self.window_content(window));
        let size = content.map(|content| scale.size(content.size()));
        let Some((window, size)) = window.zip(size.filter(|size| !size.is_empty())) else {
            frame.failed();
            return;
        };
        let format = subject(window, cursor).format();
        let (width, height) = (size.w as u32, size.h as u32);
        if let Some(shm) = Format::from_raw(format.shm()) {
            frame.buffer(shm, width, height, width * 4);
        }
        if let Some(dmabuf) = &self.dmabuf {
            for (format, _) in dmabuf.modifiers(format) {
                frame.linux_dmabuf(format, width, height);
            }
        }
        frame.buffer_done();
        let data = Frame {
            manager: manager.clone(),
            window,
            cursor,
            size,
            buffer: None,
            at_once: false,
        };
        self.export.frames.insert(&frame, data);
    }

    /// Takes note of a frame of an output for the windows that are
    /// being copied, and makes the copies that were waiting for it. The
    /// damage of surfaces must still be known.
    pub(super) fn export_windows(&mut self) {
        if self.export.streams.is_empty() {
            return;
        }
        let mut streams = std::mem::take(&mut self.export.streams);
        streams.retain_mut(|stream| self.export_stream(stream));
        self.export.streams = streams;
    }

    /// Brings a stream up to date with its window and makes the copies
    /// that are waiting to be made. Whether there is a stream after
    /// that.
    fn export_stream(&mut self, stream: &mut Stream) -> bool {
        let frames = &self.export.frames;
        let waiting = |frame: &HyprlandToplevelExportFrameV1| {
            frames[frame].buffer.is_some() && frames[frame].of(stream)
        };
        let waiting: Vec<_> = frames.handles().into_iter().filter(waiting).collect();
        let Some((elements, size)) = self.window_alone(stream.window, stream.cursor) else {
            for frame in waiting {
                self.export.frames.remove(&frame);
                frame.failed();
            }
            return false;
        };
        if waiting.is_empty() && stream.asked.elapsed() > LINGER {
            return false;
        }
        let scale = self.largest_scale();
        let desktop = self.background();
        let size = scale.size(size);
        if size != stream.live.size && !size.is_empty() {
            stream.live = Live::new(subject(stream.window, stream.cursor), size);
        }
        let live = &mut stream.live;
        live.track(&elements, scale);
        let mut copied = false;
        for frame in waiting {
            let data = &self.export.frames[&frame];
            if !data.at_once && !live.fresh && live.damage.is_empty() {
                continue;
            }
            let data = self.export.frames.remove(&frame).expect("it was waiting");
            let buffer = data.buffer.as_ref();
            // A window that has another size by now is copied all the
            // same, as far as it goes into the buffer: a frame that
            // failed would be the last the client asks for.
            let drawn = match (
                buffer.and_then(|buffer| self.buffers.get(buffer)),
                &mut self.renderer,
            ) {
                (None, _) => Err("the buffer is gone".to_string()),
                (Some(buffer), Some(renderer)) => {
                    live.copy(renderer, scale, &elements, buffer, desktop)
                }
                // Without a renderer nothing is drawn, so nothing is
                // copied either; all the rest goes the way it otherwise
                // does.
                (Some(_), None) => Ok(()),
            };
            if let Err(err) = drawn {
                tracing::warn!("copying a window failed: {err}");
                frame.failed();
                continue;
            }
            frame.flags(Flags(0));
            if !data.at_once {
                let whole = [live.whole()];
                let changed = if live.fresh { &whole } else { &live.damage[..] };
                for part in changed {
                    frame.damage(part.x as u32, part.y as u32, part.w as u32, part.h as u32);
                }
            }
            let (high, low, nanoseconds) = now();
            frame.ready(high, low, nanoseconds);
            copied = true;
        }
        if copied {
            live.damage.clear();
            live.fresh = false;
            stream.asked = Instant::now();
        }
        true
    }

    /// Lets go of what is copied of windows that were unmapped: there
    /// is nothing left of them to copy.
    pub(super) fn forget_gone_exports(&mut self) {
        let wm = &self.wm;
        self.export
            .streams
            .retain(|stream| wm.get(stream.window).is_some());
        for frame in self.export.frames.handles() {
            // One the client has yet to bring a buffer for is told when
            // it does.
            let data = &self.export.frames[&frame];
            if self.wm.get(data.window).is_none() && data.buffer.is_some() {
                self.export.frames.remove(&frame);
                frame.failed();
            }
        }
    }

    /// Whether what is exported is of windows that are there.
    pub(super) fn exports_there(&self) -> bool {
        let there = |window| self.wm.get(window).is_some();
        let streams = self
            .export
            .streams
            .iter()
            .all(|stream| there(stream.window));
        let frames = self.export.frames.values();
        streams
            && frames
                .into_iter()
                .all(|frame| frame.buffer.is_none() || there(frame.window))
    }
}

impl Bind<HyprlandToplevelExportManagerV1> for State {}

impl hyprland_toplevel_export_manager_v1::Requests for State {
    fn capture_toplevel(
        &mut self,
        this: &HyprlandToplevelExportManagerV1,
        frame: HyprlandToplevelExportFrameV1,
        overlay_cursor: i32,
        handle: u32,
    ) -> wire::Result {
        // The number the window has on the compositor's own socket
        // (crate::ipc).
        let window = WindowId(handle.into());
        self.export_frame(this, frame, overlay_cursor != 0, Some(window));
        Ok(())
    }

    fn capture_toplevel_with_wlr_toplevel_handle(
        &mut self,
        this: &HyprlandToplevelExportManagerV1,
        frame: HyprlandToplevelExportFrameV1,
        overlay_cursor: i32,
        handle: ZwlrForeignToplevelHandleV1,
    ) -> wire::Result {
        // A handle may be of a window that was closed since.
        let window = self.managed_window(&handle);
        self.export_frame(this, frame, overlay_cursor != 0, window);
        Ok(())
    }
}

impl hyprland_toplevel_export_frame_v1::Requests for State {
    fn copy(
        &mut self,
        this: &HyprlandToplevelExportFrameV1,
        buffer: WlBuffer,
        ignore_damage: i32,
    ) -> wire::Result {
        let open = |frame: &&mut Frame| frame.buffer.is_none();
        let Some(data) = self.export.frames.get_mut(this).filter(open) else {
            return Err(this.error(
                Error::AlreadyUsed,
                "the frame is over, or its copy asked for",
            ));
        };
        let format = subject(data.window, data.cursor).format();
        let brought = self.buffers.get(&buffer);
        if !brought.is_some_and(|brought| fits(brought, data.size, format)) {
            return Err(this.error(Error::InvalidBuffer, "not the buffer that was asked for"));
        }
        data.buffer = Some(buffer);
        data.at_once = ignore_damage != 0;
        let data = &self.export.frames[this];
        let streams = &mut self.export.streams;
        match streams.iter_mut().find(|stream| data.of(stream)) {
            Some(stream) => stream.asked = Instant::now(),
            None => streams.push(Stream {
                manager: data.manager.clone(),
                window: data.window,
                cursor: data.cursor,
                live: Live::new(subject(data.window, data.cursor), data.size),
                asked: Instant::now(),
            }),
        }
        // The copy is made along with a frame of the output, which is
        // also where it is found that the window is gone.
        Ok(())
    }

    fn destroyed(&mut self, this: &HyprlandToplevelExportFrameV1) {
        self.export.frames.remove(this);
    }
}
