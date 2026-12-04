//! `ext-image-copy-capture-v1` and `ext-image-capture-source-v1`: a client
//! has what is on the output copied into buffers of its own, frame after
//! frame. That is how the screen is recorded and shared.
//!
//! What is captured is the output or one window, which a client names
//! by its handle from `ext-foreign-toplevel-list`. It is copied into
//! shared memory, or drawn straight into a dmabuf when the client brings
//! one, which spares reading the picture back from the GPU.
//!
//! A session sees what the output shows, or what a window and its popups
//! show and nothing of its frame, with the cursor on it or without; or
//! it sees the cursor alone. Each works out for itself what changed from
//! one frame of the output to the next. A frame is copied when the
//! client has asked for one and something changed since the last; the
//! first is copied at once. A window that cannot be seen is captured all
//! the same, as far as its client goes on drawing it.
//!
//! [`super::toplevel_export`] is another way to the same picture of a
//! window, and makes it with what is here.

use protocols::ext_foreign_toplevel_list_v1::ExtForeignToplevelHandleV1;
use protocols::ext_image_capture_source_v1::{
    ExtForeignToplevelImageCaptureSourceManagerV1, ExtImageCaptureSourceV1,
    ExtOutputImageCaptureSourceManagerV1, ext_foreign_toplevel_image_capture_source_manager_v1,
    ext_image_capture_source_v1, ext_output_image_capture_source_manager_v1,
};
use protocols::ext_image_copy_capture_v1::ext_image_copy_capture_frame_v1::FailureReason;
use protocols::ext_image_copy_capture_v1::ext_image_copy_capture_manager_v1::Options;
use protocols::ext_image_copy_capture_v1::{
    ExtImageCopyCaptureCursorSessionV1, ExtImageCopyCaptureFrameV1, ExtImageCopyCaptureManagerV1,
    ExtImageCopyCaptureSessionV1, ext_image_copy_capture_cursor_session_v1 as cursor_session,
    ext_image_copy_capture_frame_v1 as frame, ext_image_copy_capture_manager_v1 as manager,
    ext_image_copy_capture_session_v1 as session,
};
use protocols::wayland::wl_output::{Transform, WlOutput};
use protocols::wayland::wl_shm::Format;
use protocols::wayland::{WlBuffer, WlPointer};
use wire::{Bind, ObjectMap};

use crate::geometry::{Point, Rect, Scale, Size};
use crate::protocol::dmabuf::DmabufState;
use crate::protocol::now;
use crate::protocol::output::OutputId;
use crate::protocol::shm::Buffer;
use crate::render::damage::{self, DamageTracker};
use crate::render::{Element, Offscreen, PixelFormat, Renderer, format};
use crate::state::State;
use crate::wm::WindowId;

/// What there is to capture.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Source {
    Output(OutputId),
    Window(WindowId),
}

/// What a session copies.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Subject {
    /// The output or a window, with the cursor on it or without.
    Whole { source: Source, cursor: bool },
    /// The picture of the cursor and nothing else.
    Cursor,
}

impl Subject {
    /// The cursor alone has nothing behind it, which takes an alpha
    /// channel to say; the rest lets nothing through.
    pub(super) fn format(self) -> &'static PixelFormat {
        match self {
            Subject::Whole { .. } => &format::XRGB8888,
            Subject::Cursor => &format::ARGB8888,
        }
    }

    /// What shows where nothing is drawn, premultiplied, given what
    /// shows behind the windows of the output.
    fn background(self, [r, g, b]: [f32; 3]) -> [f32; 4] {
        match self {
            Subject::Whole {
                source: Source::Output(_),
                ..
            } => [r, g, b, 1.0],
            // Where a window lets something through, that is black.
            Subject::Whole { .. } => [0.0, 0.0, 0.0, 1.0],
            Subject::Cursor => [0.0; 4],
        }
    }
}

pub struct Session {
    /// The frame the client has made and not destroyed yet.
    frame: Option<ExtImageCopyCaptureFrameV1>,
    /// What goes on while there is something to copy; `None` once that
    /// is gone and the client was told the session has stopped.
    live: Option<Live>,
}

impl Session {
    /// What it copies, while there is something to copy.
    fn subject(&self) -> Option<Subject> {
        self.live.as_ref().map(|live| live.subject)
    }
}

pub(super) struct Live {
    subject: Subject,
    /// The size the client was told its buffers have to have, in
    /// physical pixels.
    pub(super) size: Size,
    tracker: DamageTracker,
    /// What changed since the last copy, in pixels of the buffer.
    pub(super) damage: Vec<Rect>,
    /// Nothing was copied since the client was told the size: the next
    /// copy does not wait for a change, and all of it is new.
    pub(super) fresh: bool,
    /// Where a copy into shared memory is drawn before it is read back.
    offscreen: Option<Offscreen>,
}

impl Live {
    pub(super) fn new(subject: Subject, size: Size) -> Self {
        Self {
            subject,
            size,
            tracker: DamageTracker::default(),
            damage: Vec::new(),
            fresh: true,
            offscreen: None,
        }
    }

    pub(super) fn whole(&self) -> Rect {
        Rect::new(0, 0, self.size.w, self.size.h)
    }

    /// Takes note of what there is to copy now: `elements` in logical
    /// pixels, of which a buffer pixel is one in `scale`.
    pub(super) fn track(&mut self, elements: &[Element], scale: Scale) {
        let zones: Vec<Rect> = elements.iter().filter_map(|e| e.backdrop_zone()).collect();
        let changed = damage::widen(self.tracker.diff(elements), &zones);
        let whole = self.whole();
        let parts = changed.iter().map(|part| scale.cover(*part));
        self.damage
            .extend(parts.filter_map(|part| part.intersect(whole)));
        self.damage = damage::simplify(std::mem::take(&mut self.damage));
        self.tracker.commit(elements, changed);
    }

    /// The buffer, if it is what the client was told to bring.
    fn fitting<'a>(&self, buffer: Option<&'a Buffer>) -> Option<&'a Buffer> {
        buffer.filter(|buffer| fits(buffer, self.size, self.subject.format()))
    }

    /// Draws a scene into a buffer that fits. A dmabuf is drawn into;
    /// for shared memory the scene is drawn off screen, read back and
    /// written there.
    pub(super) fn copy(
        &mut self,
        renderer: &mut Renderer,
        scale: Scale,
        elements: &[Element],
        buffer: &Buffer,
        desktop: [f32; 3],
    ) -> Result<(), String> {
        let background = self.subject.background(desktop);
        let shm = match buffer {
            Buffer::Shm(shm) => shm,
            Buffer::Dmabuf(dmabuf) => {
                let texture = dmabuf.texture.as_ref();
                let texture = texture.ok_or("the buffer was not imported")?;
                return renderer.render_texture(texture, scale, background, elements);
            }
            Buffer::Pixel(_) => return Err("not a buffer to copy into".to_string()),
        };
        if self.offscreen.is_none() {
            self.offscreen = Some(renderer.create_offscreen(self.size)?);
        }
        let offscreen = self.offscreen.as_ref().expect("made above");
        let rgba = renderer.render_offscreen(offscreen, scale, background, elements);
        let row = self.size.w as usize * 4;
        let written = shm.with_bytes_mut(|bytes| {
            let rows = bytes.chunks_mut(shm.stride as usize).zip(rgba.chunks(row));
            for (to, from) in rows {
                // The buffer has blue first where what was read has red.
                for (to, from) in to.chunks_exact_mut(4).zip(from.chunks_exact(4)) {
                    let alpha = if shm.format.alpha { from[3] } else { 255 };
                    to.copy_from_slice(&[from[2], from[1], from[0], alpha]);
                }
            }
        });
        written.ok_or_else(|| "the buffer cannot be written to".into())
    }
}

/// Whether a buffer is one a client was told to bring: of that size, and
/// holding what that format holds.
pub(super) fn fits(buffer: &Buffer, size: Size, wanted: &PixelFormat) -> bool {
    let (of, alike) = match buffer {
        Buffer::Shm(shm) => (Size::new(shm.width, shm.height), shm.format == wanted),
        // On the GPU the order of the channels is not what counts.
        Buffer::Dmabuf(dmabuf) => (dmabuf.size, dmabuf.format.like(wanted)),
        // One pixel of a colour is nothing to copy into.
        Buffer::Pixel(_) => return false,
    };
    of == size && alike
}

#[derive(PartialEq)]
enum Stage {
    /// The client is still saying what to copy into.
    Open,
    /// The client asked for the copy, which is made when there is
    /// something new to see.
    Waiting,
    /// The client was told how it went.
    Over,
}

pub struct Frame {
    session: ExtImageCopyCaptureSessionV1,
    buffer: Option<WlBuffer>,
    stage: Stage,
}

pub struct CursorSession {
    /// What the cursor is followed over; `None` once that is gone.
    source: Option<Source>,
    /// The session that copies the picture of the cursor was asked for.
    taken: bool,
    /// What the client was last told: where the pointer is in the buffer
    /// of what is captured and in that of the cursor. `None` while no
    /// cursor shows there.
    told: Option<(Point, Point)>,
}

#[derive(Default)]
pub struct CaptureState {
    /// Each source with what it stands for; `None` when that was gone
    /// already.
    sources: ObjectMap<ExtImageCaptureSourceV1, Option<Source>>,
    sessions: ObjectMap<ExtImageCopyCaptureSessionV1, Session>,
    frames: ObjectMap<ExtImageCopyCaptureFrameV1, Frame>,
    cursors: ObjectMap<ExtImageCopyCaptureCursorSessionV1, CursorSession>,
}

/// A scene with the size of its picture in logical pixels.
type Scene = (Vec<Element>, Size);

/// The scenes that sessions share.
struct Scenes<'a> {
    /// The output that has a frame now, with what it shows.
    output: (OutputId, &'a [Element], Size),
    /// Left out when no session wants it.
    without_cursor: Vec<Element>,
    /// `None` while no cursor shows.
    cursor: Option<Scene>,
}

impl Scenes<'_> {
    /// What a subject looks like now and how large its picture is, in
    /// logical pixels; no size when the picture is as large as it was.
    /// `window` is the scene of the window, for a subject that is one.
    /// `None` when there is nothing to copy.
    fn of<'a>(
        &'a self,
        subject: Subject,
        window: Option<&'a Scene>,
    ) -> Option<(&'a [Element], Option<Size>)> {
        let scene = |(elements, size): &'a Scene| (&elements[..], Some(*size));
        Some(match subject {
            // Another output is copied along with a frame of its own.
            Subject::Whole {
                source: Source::Output(id),
                ..
            } if id != self.output.0 => return None,
            Subject::Whole {
                source: Source::Output(_),
                cursor: true,
            } => (self.output.1, Some(self.output.2)),
            Subject::Whole {
                source: Source::Output(_),
                cursor: false,
            } => (&self.without_cursor[..], Some(self.output.2)),
            Subject::Whole {
                source: Source::Window(_),
                ..
            } => scene(window?),
            // Without a cursor, nothing in a picture of the last one's size.
            Subject::Cursor => self.cursor.as_ref().map_or((&[][..], None), scene),
        })
    }
}

/// Tells a session what its buffers have to be like.
fn constrain(handle: &ExtImageCopyCaptureSessionV1, live: &Live, dmabuf: Option<&DmabufState>) {
    let format = live.subject.format();
    if let Some(shm) = Format::from_raw(format.shm()) {
        handle.shm_format(shm);
    }
    if let Some(dmabuf) = dmabuf {
        handle.dmabuf_device(dmabuf.device());
        for (format, modifiers) in dmabuf.modifiers(format) {
            handle.dmabuf_format(format, &modifiers);
        }
    }
    handle.buffer_size(live.size.w as u32, live.size.h as u32);
    handle.done();
}

impl State {
    /// How many physical pixels a logical one is in the picture of a
    /// subject: as many as on the output it is, or for what is no
    /// output, as on the densest of them.
    fn capture_scale(&self, subject: Option<Subject>) -> Scale {
        let output = match subject {
            Some(Subject::Whole {
                source: Source::Output(id),
                ..
            }) => self.output(id),
            _ => None,
        };
        output.map_or(self.largest_scale(), |output| output.scale)
    }

    /// Takes note of a frame of an output for those that capture it,
    /// and makes the copies that were waiting for it. `elements` is what
    /// the output shows; the damage of surfaces must still be known.
    pub fn capture(&mut self, id: OutputId, elements: &[Element]) {
        self.tell_cursor_sessions();
        self.export_windows();
        if self.capture.sessions.is_empty() {
            return;
        }
        let wanted = |subject| {
            let mut sessions = self.capture.sessions.values();
            sessions.any(|session| session.subject() == Some(subject))
        };
        let size = self
            .output(id)
            .map_or(Size::default(), |output| output.size);
        let scenes = Scenes {
            output: (id, elements, size),
            without_cursor: match wanted(Subject::Whole {
                source: Source::Output(id),
                cursor: false,
            }) {
                true => self.scene_without_cursor(id),
                false => Vec::new(),
            },
            cursor: match wanted(Subject::Cursor) {
                true => self.cursor_alone(),
                false => None,
            },
        };
        for handle in self.capture.sessions.handles() {
            self.capture_session(&handle, &scenes);
        }
    }

    /// Brings a session up to date with what it copies, and makes the
    /// copy if one is waiting to be made.
    fn capture_session(&mut self, handle: &ExtImageCopyCaptureSessionV1, scenes: &Scenes<'_>) {
        let Some(subject) = self.capture.sessions[handle].subject() else {
            return;
        };
        // A window is the only thing each session draws for itself.
        let window = match subject {
            Subject::Whole {
                source: Source::Window(window),
                cursor,
            } => self.window_alone(window, cursor),
            _ => None,
        };
        let Some((elements, size)) = scenes.of(subject, window.as_ref()) else {
            return;
        };
        let scale = self.capture_scale(Some(subject));
        let session = &mut self.capture.sessions[handle];
        let live = session.live.as_mut().expect("it has a subject");
        let size = size.map(|size| scale.size(size));
        if let Some(size) = size.filter(|size| *size != live.size && !size.is_empty()) {
            // Buffers of the old size are of no use from here on.
            *live = Live::new(subject, size);
            constrain(handle, live, self.dmabuf.as_ref());
        }
        live.track(elements, scale);
        self.deliver(handle, elements);
    }

    /// Makes the copy a session was asked for, if it was asked for one
    /// and there is something new to see, and says how that went.
    fn deliver(&mut self, handle: &ExtImageCopyCaptureSessionV1, elements: &[Element]) {
        let desktop = self.background();
        let scale = self.capture_scale(self.capture.sessions[handle].subject());
        let session = &mut self.capture.sessions[handle];
        let Some(live) = &mut session.live else {
            return;
        };
        let waiting =
            |frame: &ExtImageCopyCaptureFrameV1| self.capture.frames[frame].stage == Stage::Waiting;
        let Some(frame) = session.frame.clone().filter(waiting) else {
            return;
        };
        if !live.fresh && live.damage.is_empty() {
            return;
        }
        let data = &mut self.capture.frames[&frame];
        data.stage = Stage::Over;
        let buffer = data.buffer.as_ref();
        let buffer = buffer.and_then(|buffer| self.buffers.get(buffer));
        let Some(buffer) = live.fitting(buffer) else {
            frame.failed(FailureReason::BufferConstraints);
            return;
        };
        // Without a renderer nothing is drawn, so nothing is copied
        // either; all the rest goes the way it otherwise does.
        if let Some(renderer) = &mut self.renderer
            && let Err(err) = live.copy(renderer, scale, elements, buffer, desktop)
        {
            tracing::warn!("capturing failed: {err}");
            frame.failed(FailureReason::Unknown);
            return;
        }
        frame.transform(Transform::Normal);
        if live.fresh {
            live.damage = vec![live.whole()];
        }
        for part in live.damage.drain(..) {
            frame.damage(part.x, part.y, part.w, part.h);
        }
        live.fresh = false;
        // What was copied is what the output shows about now.
        let (high, low, nanoseconds) = now();
        frame.presentation_time(high, low, nanoseconds);
        frame.ready();
    }

    /// Ends a session: tells the client there is nothing to copy any
    /// more, and the frame that was waiting that it will not be.
    fn stop_capture(&mut self, handle: &ExtImageCopyCaptureSessionV1) {
        let session = &mut self.capture.sessions[handle];
        if session.live.take().is_some() {
            handle.stopped();
        }
        let frame = session.frame.clone();
        self.fail_waiting(frame);
    }

    /// Tells a frame that is waiting to be copied that it will not be.
    fn fail_waiting(&mut self, frame: Option<ExtImageCopyCaptureFrameV1>) {
        if let Some(frame) = frame
            && let Some(data) = self.capture.frames.get_mut(&frame)
            && data.stage == Stage::Waiting
        {
            data.stage = Stage::Over;
            frame.failed(FailureReason::Stopped);
        }
    }

    /// Tells those that follow the cursor where it is now, if that is not
    /// what they last heard.
    fn tell_cursor_sessions(&mut self) {
        if self.capture.cursors.is_empty() {
            return;
        }
        let cursor = self.cursor_rect();
        for handle in self.capture.cursors.handles() {
            // Where what is captured is among the outputs, if the cursor
            // can be on it at all.
            let source = self.capture.cursors[&handle].source;
            let scale = self.capture_scale(source.map(|source| Subject::Whole {
                source,
                cursor: true,
            }));
            let area = match source {
                Some(Source::Output(id)) => self.output(id).map(|output| output.rect()),
                Some(Source::Window(window)) => {
                    let content = self.window_content(window);
                    content.filter(|_| self.pointer_on_window(window))
                }
                None => None,
            };
            // A cursor is there when any of its picture is.
            let now = area.zip(cursor).and_then(|(area, (rect, hotspot))| {
                rect.intersect(area)?;
                let (x, y) = (rect.x + hotspot.x - area.x, rect.y + hotspot.y - area.y);
                Some((scale.point(Point::new(x, y)), scale.point(hotspot)))
            });
            let told = std::mem::replace(&mut self.capture.cursors[&handle].told, now);
            let Some((position, hotspot)) = now else {
                if told.is_some() {
                    handle.leave();
                }
                continue;
            };
            if told.is_none() {
                handle.enter();
            }
            if told.map(|told| told.0) != Some(position) {
                handle.position(position.x, position.y);
            }
            if told.map(|told| told.1) != Some(hotspot) {
                handle.hotspot(hotspot.x, hotspot.y);
            }
        }
    }

    /// Starts a session. Without a subject there is nothing to copy, and
    /// the session is over before it began.
    fn open_capture(&mut self, handle: &ExtImageCopyCaptureSessionV1, subject: Option<Subject>) {
        let scale = self.capture_scale(subject);
        let size = match subject {
            Some(Subject::Whole {
                source: Source::Output(id),
                ..
            }) => self.output(id).map(|output| output.size),
            Some(Subject::Whole {
                source: Source::Window(window),
                ..
            }) => self.window_content(window).map(Rect::size),
            // Until there is a cursor, its picture is as small as can be.
            Some(Subject::Cursor) => {
                let cursor = self.cursor_rect();
                Some(cursor.map_or(Size::new(1, 1), |(rect, _)| rect.size()))
            }
            None => None,
        };
        let size = size.filter(|size| !size.is_empty());
        let live = subject
            .zip(size)
            .map(|(subject, size)| Live::new(subject, scale.size(size)));
        match &live {
            Some(live) => constrain(handle, live, self.dmabuf.as_ref()),
            None => handle.stopped(),
        }
        let session = Session { frame: None, live };
        self.capture.sessions.insert(handle, session);
    }

    /// Lets go of what there is nothing left of to capture: windows
    /// that were unmapped and outputs that are gone. Neither number is
    /// ever given again, so one that is not there is gone for good.
    pub(crate) fn forget_gone_captures(&mut self) {
        for source in self.captured() {
            if !self.capture_source_there(source) {
                self.capture_source_gone(source);
            }
        }
        self.forget_gone_exports();
    }

    /// Whether everything captured is there: what
    /// [`Self::forget_gone_captures`] leaves.
    pub(crate) fn captures_there(&self) -> bool {
        let mut captured = self.captured().into_iter();
        captured.all(|source| self.capture_source_there(source)) && self.exports_there()
    }

    /// What sources, cursor sessions and sessions are of.
    fn captured(&self) -> Vec<Source> {
        let capture = &self.capture;
        let sources = capture.sources.values().flatten().copied();
        let cursors = capture.cursors.values().filter_map(|data| data.source);
        let sessions = capture
            .sessions
            .values()
            .filter_map(|data| match data.subject() {
                Some(Subject::Whole { source, .. }) => Some(source),
                _ => None,
            });
        sources.chain(cursors).chain(sessions).collect()
    }

    /// Whether what is captured is still there to be.
    fn capture_source_there(&self, source: Source) -> bool {
        match source {
            Source::Output(id) => self.output(id).is_some(),
            Source::Window(window) => self.wm.get(window).is_some(),
        }
    }

    fn capture_source_gone(&mut self, gone: Source) {
        for source in self.capture.sources.values_mut() {
            if *source == Some(gone) {
                *source = None;
            }
        }
        for handle in self.capture.cursors.handles() {
            let data = &mut self.capture.cursors[&handle];
            if data.source == Some(gone) {
                data.source = None;
                if data.told.take().is_some() {
                    handle.leave();
                }
            }
        }
        for handle in self.capture.sessions.handles() {
            let subject = self.capture.sessions[&handle].subject();
            if matches!(subject, Some(Subject::Whole { source, .. }) if source == gone) {
                self.stop_capture(&handle);
            }
        }
    }
}

impl Bind<ExtOutputImageCaptureSourceManagerV1> for State {}

impl ext_output_image_capture_source_manager_v1::Requests for State {
    fn create_source(
        &mut self,
        _: &ExtOutputImageCaptureSourceManagerV1,
        source: ExtImageCaptureSourceV1,
        output: WlOutput,
    ) -> wire::Result {
        // Of an output that is gone there is nothing to capture.
        let of = self
            .output_of(&output)
            .map(|output| Source::Output(output.id));
        self.capture.sources.insert(&source, of);
        Ok(())
    }
}

impl Bind<ExtForeignToplevelImageCaptureSourceManagerV1> for State {}

impl ext_foreign_toplevel_image_capture_source_manager_v1::Requests for State {
    fn create_source(
        &mut self,
        _: &ExtForeignToplevelImageCaptureSourceManagerV1,
        source: ExtImageCaptureSourceV1,
        toplevel_handle: ExtForeignToplevelHandleV1,
    ) -> wire::Result {
        // A handle may be of a window that was closed since.
        let window = self.foreign_window(&toplevel_handle);
        self.capture
            .sources
            .insert(&source, window.map(Source::Window));
        Ok(())
    }
}

impl ext_image_capture_source_v1::Requests for State {
    fn destroyed(&mut self, this: &ExtImageCaptureSourceV1) {
        self.capture.sources.remove(this);
    }
}

impl Bind<ExtImageCopyCaptureManagerV1> for State {}

impl manager::Requests for State {
    fn create_session(
        &mut self,
        this: &ExtImageCopyCaptureManagerV1,
        session: ExtImageCopyCaptureSessionV1,
        source: ExtImageCaptureSourceV1,
        options: Options,
    ) -> wire::Result {
        if options.0 & !Options::PAINT_CURSORS.0 != 0 {
            return Err(this.error(manager::Error::InvalidOption, "there is no such option"));
        }
        let cursor = options.contains(Options::PAINT_CURSORS);
        let source = self.capture.sources[&source];
        self.open_capture(
            &session,
            source.map(|source| Subject::Whole { source, cursor }),
        );
        Ok(())
    }

    fn create_pointer_cursor_session(
        &mut self,
        _: &ExtImageCopyCaptureManagerV1,
        session: ExtImageCopyCaptureCursorSessionV1,
        source: ExtImageCaptureSourceV1,
        _pointer: WlPointer,
    ) -> wire::Result {
        // There is one pointer, whichever object stands for it.
        let data = CursorSession {
            source: self.capture.sources[&source],
            taken: false,
            told: None,
        };
        self.capture.cursors.insert(&session, data);
        Ok(())
    }
}

impl session::Requests for State {
    fn create_frame(
        &mut self,
        this: &ExtImageCopyCaptureSessionV1,
        frame: ExtImageCopyCaptureFrameV1,
    ) -> wire::Result {
        let session = &mut self.capture.sessions[this];
        if session.frame.is_some() {
            let error = session::Error::DuplicateFrame;
            return Err(this.error(error, "the last frame is still there"));
        }
        session.frame = Some(frame.clone());
        let data = Frame {
            session: this.clone(),
            buffer: None,
            stage: Stage::Open,
        };
        self.capture.frames.insert(&frame, data);
        Ok(())
    }

    fn destroyed(&mut self, this: &ExtImageCopyCaptureSessionV1) {
        let session = self.capture.sessions.remove(this);
        // Its frame lives on, but there is nothing left to copy into it.
        self.fail_waiting(session.and_then(|session| session.frame));
    }
}

impl frame::Requests for State {
    fn attach_buffer(
        &mut self,
        this: &ExtImageCopyCaptureFrameV1,
        buffer: WlBuffer,
    ) -> wire::Result {
        let data = &mut self.capture.frames[this];
        if data.stage != Stage::Open {
            return Err(this.error(frame::Error::AlreadyCaptured, "the copy was asked for"));
        }
        data.buffer = Some(buffer);
        Ok(())
    }

    fn damage_buffer(
        &mut self,
        this: &ExtImageCopyCaptureFrameV1,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> wire::Result {
        if self.capture.frames[this].stage != Stage::Open {
            return Err(this.error(frame::Error::AlreadyCaptured, "the copy was asked for"));
        }
        if x < 0 || y < 0 || width <= 0 || height <= 0 {
            let error = frame::Error::InvalidBufferDamage;
            return Err(this.error(error, "damage outside of any buffer"));
        }
        // The parts of its buffer the client has no use for any more.
        // Every copy is of the whole picture, so they are among it.
        Ok(())
    }

    fn capture(&mut self, this: &ExtImageCopyCaptureFrameV1) -> wire::Result {
        let data = &mut self.capture.frames[this];
        if data.stage != Stage::Open {
            return Err(this.error(frame::Error::AlreadyCaptured, "the copy was asked for"));
        }
        if data.buffer.is_none() {
            return Err(this.error(frame::Error::NoBuffer, "there is no buffer to copy into"));
        }
        let handle = data.session.clone();
        let session = self.capture.sessions.get(&handle);
        if session.is_some_and(|session| session.live.is_some()) {
            data.stage = Stage::Waiting;
            // The copy is made along with a frame of the output.
        } else {
            data.stage = Stage::Over;
            this.failed(FailureReason::Stopped);
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &ExtImageCopyCaptureFrameV1) {
        let Some(data) = self.capture.frames.remove(this) else {
            return;
        };
        if let Some(session) = self.capture.sessions.get_mut(&data.session)
            && session.frame.as_ref() == Some(this)
        {
            session.frame = None;
        }
    }
}

impl cursor_session::Requests for State {
    fn get_capture_session(
        &mut self,
        this: &ExtImageCopyCaptureCursorSessionV1,
        session: ExtImageCopyCaptureSessionV1,
    ) -> wire::Result {
        let data = &mut self.capture.cursors[this];
        if data.taken {
            let error = cursor_session::Error::DuplicateSession;
            return Err(this.error(error, "the session was asked for before"));
        }
        data.taken = true;
        self.open_capture(&session, Some(Subject::Cursor));
        Ok(())
    }

    fn destroyed(&mut self, this: &ExtImageCopyCaptureCursorSessionV1) {
        self.capture.cursors.remove(this);
    }
}
