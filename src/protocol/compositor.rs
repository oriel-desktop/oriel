//! `wl_compositor`, `wl_surface`, `wl_region`, `wl_subcompositor` and
//! `wl_subsurface`: surfaces, their double-buffered state and their trees.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use color::Description;
use protocols::color_management_v1::WpColorManagementSurfaceV1;
use protocols::color_representation_v1::WpColorRepresentationSurfaceV1;
use protocols::color_representation_v1::wp_color_representation_surface_v1::Error as RepresentationError;
use protocols::commit_timing_v1::WpCommitTimerV1;
use protocols::ext_background_effect_v1::ExtBackgroundEffectSurfaceV1;
use protocols::ext_session_lock_v1::ExtSessionLockSurfaceV1;
use protocols::fifo_v1::WpFifoV1;
use protocols::fractional_scale_v1::WpFractionalScaleV1;
use protocols::linux_drm_syncobj_v1::WpLinuxDrmSyncobjSurfaceV1;
use protocols::presentation_time::WpPresentationFeedback;
use protocols::tearing_control_v1::WpTearingControlV1;
use protocols::viewporter::WpViewport;
use protocols::viewporter::wp_viewport::Error as ViewportError;
use protocols::wayland::wl_output::Transform;
use protocols::wayland::wl_surface::Error;
use protocols::wayland::{
    WlBuffer, WlCallback, WlCompositor, WlOutput, WlRegion, WlSubcompositor, WlSubsurface,
    WlSurface, wl_compositor, wl_region, wl_shm, wl_subcompositor, wl_subsurface, wl_surface,
};
use protocols::wlr_layer_shell_v1::ZwlrLayerSurfaceV1;
use protocols::xdg_shell::XdgSurface;
use wire::{Bind, Resource};

use crate::effect::Coming;
use crate::geometry::{Point, Rect, Scale, Size};
use crate::protocol::drm_syncobj::{SyncPoints, TimelinePoint};
use crate::protocol::output::OutputId;
use crate::protocol::pointer_constraints::ConstraintCommit;
use crate::protocol::presentation;
use crate::protocol::shm::Buffer;
use crate::protocol::xdg_shell::RoleCommit;
use crate::render::{Crop, Texture, Yuv, YuvMatrix, sideways, turned, upright};
use crate::state::State;

/// Damage that covers all of a surface, however big it is.
const EVERYTHING: Rect = Rect::new(0, 0, i32::MAX / 2, i32::MAX / 2);

/// A region is the ordered list of rectangles added to and subtracted from it.
#[derive(Clone, Debug, Default)]
pub struct Region {
    pub ops: Vec<(RegionOp, Rect)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionOp {
    Add,
    Subtract,
}

impl Region {
    /// The largest rectangle that is certainly inside the region: one of
    /// the added ones, provided nothing was subtracted.
    pub fn largest_rect(&self) -> Option<Rect> {
        let only_added = self.ops.iter().all(|(op, _)| *op == RegionOp::Add);
        let rects = self.ops.iter().map(|(_, rect)| *rect);
        let area = |rect: &Rect| i64::from(rect.w.max(0)) * i64::from(rect.h.max(0));
        rects.filter(|_| only_added).max_by_key(area)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        // The last rectangle that covers the point decides.
        let last = self.ops.iter().rev().find(|(_, rect)| rect.contains(x, y));
        matches!(last, Some((RegionOp::Add, _)))
    }

    /// The region as rectangles that do not overlap, as far as it lies
    /// within `bounds`.
    pub fn rects(&self, bounds: Rect) -> Vec<Rect> {
        let mut rects: Vec<Rect> = Vec::new();
        for (op, rect) in &self.ops {
            let Some(rect) = rect.intersect(bounds) else {
                continue;
            };
            // Taken away, or about to be there once and not twice.
            rects = rects
                .into_iter()
                .flat_map(|kept| without(kept, rect))
                .collect();
            if *op == RegionOp::Add {
                rects.push(rect);
            }
        }
        rects
    }
}

/// What is left of a rectangle without the part of it that is in another:
/// what is above that, below it, and to its left and right.
fn without(rect: Rect, hole: Rect) -> Vec<Rect> {
    let Some(hole) = rect.intersect(hole) else {
        return vec![rect];
    };
    let parts = [
        Rect::new(rect.x, rect.y, rect.w, hole.y - rect.y),
        Rect::new(rect.x, hole.bottom(), rect.w, rect.bottom() - hole.bottom()),
        Rect::new(rect.x, hole.y, hole.x - rect.x, hole.h),
        Rect::new(hole.right(), hole.y, rect.right() - hole.right(), hole.h),
    ];
    parts.into_iter().filter(|part| !part.is_empty()).collect()
}

/// What a surface is used for. A role is permanent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    None,
    Subsurface,
    Cursor,
    /// A toplevel or a popup; the details live with the `xdg_surface`.
    Xdg,
    /// What an input method shows next to the cursor of a text field.
    InputPopup,
    /// What a locked screen shows on an output; the details live with
    /// the `ext_session_lock_surface_v1`.
    Lock,
    /// A part of the desktop in one of the layers of an output; the
    /// details live with the `zwlr_layer_surface_v1`.
    Layer,
}

/// The pixels a surface shows.
#[derive(Clone)]
pub struct Content {
    /// `None` when there is no renderer.
    pub texture: Option<Texture>,
    pub buffer_size: Size,
    /// The buffer format has no alpha channel.
    pub opaque: bool,
}

/// What a client says through `viewporter` about how a surface shows
/// its buffer.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Viewport {
    /// The part of the buffer that shows, as x, y, width and height in
    /// buffer pixels divided by the buffer scale, of the buffer the way
    /// round it shows. `None` is all of it.
    pub source: Option<[f64; 4]>,
    /// The size the surface has, whatever that of its buffer is.
    pub destination: Option<Size>,
}

/// How red, green and blue are had from the numbers in a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matrix {
    /// They are the numbers.
    Rgb,
    /// By one of the matrices of video, the numbers using all of their
    /// range or not.
    Yuv(YuvMatrix, bool),
}

/// What a client says through `color-representation` about how the
/// buffers of a surface are read. `None` is nothing said.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Representation {
    pub matrix: Option<Matrix>,
    /// Where the colour of four pixels was measured: between the two
    /// columns, and between the two rows.
    pub between: Option<(bool, bool)>,
}

impl Representation {
    /// How a buffer of video is read, with what was not said as most
    /// video has it.
    pub fn yuv(&self) -> Yuv {
        let unsaid = Yuv::UNSAID;
        let (matrix, full) = match self.matrix {
            Some(Matrix::Yuv(matrix, full)) => (matrix, full),
            Some(Matrix::Rgb) | None => (unsaid.matrix, unsaid.full),
        };
        Yuv {
            matrix,
            full,
            between: self.between.unwrap_or(unsaid.between),
        }
    }
}

/// State applied by `wl_surface.commit`.
pub struct SurfaceState {
    pub content: Option<Content>,
    /// What the colours of the content mean, where the client said so.
    pub color: Option<Description>,
    pub representation: Representation,
    pub viewport: Viewport,
    pub opaque_region: Option<Region>,
    /// `None` means the whole surface accepts input.
    pub input_region: Option<Region>,
    /// Where what is behind the surface shows blurred; `None` is nowhere.
    pub blur_region: Option<Region>,
    /// What it shows had better be on the screen at once, torn, than
    /// wait for the next refresh.
    pub tearing: bool,
    pub transform: Transform,
    pub scale: i32,
}

impl Default for SurfaceState {
    fn default() -> Self {
        Self {
            content: None,
            color: None,
            representation: Representation::default(),
            viewport: Viewport::default(),
            opaque_region: None,
            input_region: None,
            blur_region: None,
            tearing: false,
            transform: Transform::Normal,
            scale: 1,
        }
    }
}

/// A buffer as it was when it was attached: what it stands for is kept,
/// whatever becomes of the `wl_buffer` before the commit takes effect.
struct Attached {
    handle: WlBuffer,
    buffer: Buffer,
    /// When it may be read from, and how to say it is not any more,
    /// where its client says.
    sync: Option<SyncPoints>,
}

impl Attached {
    fn let_go(self, still_used: bool) {
        let release = self.sync.map(|sync| sync.release);
        Held {
            handle: self.handle,
            release,
        }
        .let_go(still_used);
    }

    /// Whether it may be read from: what it was drawn with is done.
    fn drawn(&self) -> bool {
        self.sync.as_ref().is_none_or(|sync| sync.acquire.reached())
    }
}

/// A buffer that is read from while it is shown, as a dmabuf is.
struct Held {
    handle: WlBuffer,
    release: Option<TimelinePoint>,
}

impl Held {
    /// Gives the buffer back to its client, which commits no longer use:
    /// unless `still_used`, as when the same buffer comes again. Its
    /// release point is reached all the same, for that commit is done
    /// with it.
    fn let_go(self, still_used: bool) {
        if !still_used {
            self.handle.release();
        }
        if let Some(release) = self.release {
            release.reach();
        }
    }
}

/// Changes requested since the last commit. `None` means "not changed".
#[derive(Default)]
struct Pending {
    buffer: Option<Option<Attached>>,
    opaque_region: Option<Option<Region>>,
    input_region: Option<Option<Region>>,
    blur_region: Option<Option<Region>>,
    tearing: Option<bool>,
    transform: Option<Transform>,
    scale: Option<i32>,
    source: Option<Option<[f64; 4]>>,
    destination: Option<Option<Size>>,
    color: Option<Option<Description>>,
    matrix: Option<Option<Matrix>>,
    between: Option<Option<(bool, bool)>>,
    /// How far the commit moves the surface.
    offset: Option<Point>,
    /// Changed parts, in surface and in buffer coordinates.
    damage: Vec<Rect>,
    buffer_damage: Vec<Rect>,
    frame_callbacks: Vec<WlCallback>,
    /// Those that want to hear when this commit is on the screen.
    feedback: Vec<WpPresentationFeedback>,
    /// Where subsurfaces of this surface are from now on.
    positions: Vec<(WlSurface, Point)>,
    /// Subsurfaces of this surface to put right above or below another
    /// of them or the surface itself, in the order it was asked.
    restacks: Vec<(WlSurface, WlSurface, bool)>,
    /// What is shown from this commit on is to be on the screen for a
    /// refresh before a commit that waits for that takes effect.
    barrier: bool,
    /// This commit waits for that, where a commit before it said so.
    wait_barrier: bool,
    /// When this commit is to be on the screen, and not before, by the
    /// clock of [`presentation`].
    timestamp: Option<Duration>,
}

impl Pending {
    /// Adds a later commit on top of this one. The later one is taken
    /// apart by the names of its fields, all of them: one that is added
    /// to it is missed here by the compiler and not by a subsurface.
    fn merge(&mut self, later: Pending) {
        let Pending {
            buffer,
            opaque_region,
            input_region,
            blur_region,
            tearing,
            transform,
            scale,
            source,
            destination,
            color,
            matrix,
            between,
            offset,
            damage,
            buffer_damage,
            frame_callbacks,
            feedback,
            positions,
            restacks,
            barrier,
            wait_barrier,
            timestamp,
        } = later;
        if let Some(later) = buffer {
            // The earlier buffer is never shown, and its client has it
            // back.
            if let Some(Some(earlier)) = self.buffer.replace(later) {
                let again =
                    matches!(&self.buffer, Some(Some(later)) if later.handle == earlier.handle);
                earlier.let_go(again);
            }
        }
        self.opaque_region = opaque_region.or(self.opaque_region.take());
        self.input_region = input_region.or(self.input_region.take());
        self.blur_region = blur_region.or(self.blur_region.take());
        self.tearing = tearing.or(self.tearing);
        self.transform = transform.or(self.transform);
        self.scale = scale.or(self.scale);
        self.source = source.or(self.source);
        self.destination = destination.or(self.destination);
        self.color = color.or(self.color);
        self.matrix = matrix.or(self.matrix);
        self.between = between.or(self.between);
        self.offset = offset.or(self.offset);
        self.damage.extend(damage);
        self.buffer_damage.extend(buffer_damage);
        self.frame_callbacks.extend(frame_callbacks);
        self.feedback.extend(feedback);
        self.positions.extend(positions);
        self.restacks.extend(restacks);
        self.barrier |= barrier;
        self.wait_barrier |= wait_barrier;
        self.timestamp = timestamp.or(self.timestamp);
    }
}

/// Everything one commit makes so: of the surface, of what it is used
/// for, and of the subsurfaces whose commits waited for this one.
#[derive(Default)]
struct Commit {
    surface: Pending,
    role: RoleCommit,
    constraint: ConstraintCommit,
    children: Vec<(WlSurface, Commit)>,
}

impl Commit {
    /// Adds a later commit on top of this one. Only those of a
    /// subsurface come to be held back: nothing is made of a role for
    /// one, and what waits for it in turn is gathered when it stops
    /// waiting itself.
    fn merge(&mut self, later: Commit) {
        let Commit {
            surface,
            role: _,
            constraint,
            children: _,
        } = later;
        self.surface.merge(surface);
        self.constraint.merge(constraint);
    }

    /// Whether its buffers, and those of the commits that wait for it,
    /// may be read from.
    fn drawn(&self) -> bool {
        let own = match &self.surface.buffer {
            Some(Some(attached)) => attached.drawn(),
            _ => true,
        };
        own && self.children.iter().all(|(_, child)| child.drawn())
    }

    /// The acquire points of its buffers that are yet to be reached.
    fn unreached(&self) -> Vec<TimelinePoint> {
        let own = match &self.surface.buffer {
            Some(Some(Attached {
                sync: Some(sync), ..
            })) => Some(&sync.acquire),
            _ => None,
        };
        let own = own.filter(|point| !point.reached()).cloned();
        let waiting = self
            .children
            .iter()
            .flat_map(|(_, child)| child.unreached());
        own.into_iter().chain(waiting).collect()
    }

    /// Drops a commit that will never take effect, and with it those
    /// that waited for it: their buffers go back to their clients, and
    /// those who wanted to hear of them being shown hear they never were.
    fn let_go(self) {
        if let Some(Some(attached)) = self.surface.buffer {
            attached.let_go(false);
        }
        for feedback in self.surface.feedback {
            feedback.discarded();
        }
        for (_, child) in self.children {
            child.let_go();
        }
    }
}

/// The part of a surface's state that exists because it is a subsurface.
pub struct SubState {
    pub handle: WlSubsurface,
    pub parent: Option<WlSurface>,
    /// Relative to the parent's top-left corner.
    pub position: Point,
    sync: bool,
}

pub struct Surface {
    /// Never reused, unlike object ids: tells surfaces apart across frames.
    pub uid: u64,
    /// Counts the buffers that were applied.
    pub serial: u64,
    /// What changed since the last frame was drawn, in surface coordinates.
    pub damage: Vec<Rect>,
    pending: Pending,
    /// Commits of a synchronized subsurface wait here for the parent.
    cached: Option<Commit>,
    /// Commits that wait for their buffers to be drawn, oldest first.
    waiting: VecDeque<Commit>,
    pub current: SurfaceState,
    pub role: Role,
    pub xdg: Option<XdgSurface>,
    pub layer: Option<ZwlrLayerSurfaceV1>,
    pub lock_surface: Option<ExtSessionLockSurfaceV1>,
    /// Subsurfaces under and over this surface, each back to front.
    pub below: Vec<WlSurface>,
    pub above: Vec<WlSurface>,
    pub sub: Option<SubState>,
    /// How far the surface was moved by its commits. Only the icon of a
    /// drag is placed by it.
    pub offset: Point,
    /// Fired when the surface is next shown on screen.
    pub frame_callbacks: Vec<WlCallback>,
    /// Those that hear when the latest commit is on the screen, or that
    /// it never was. They leave with the frame that shows it.
    pub feedback: Vec<WpPresentationFeedback>,
    /// The client's `wl_output` objects it was told it is on.
    pub outputs: Vec<WlOutput>,
    /// The scale it was last told it would best draw at.
    pub scale: Scale,
    /// The object that tells the client of that scale as it is, where
    /// it asked for one; without it the client hears of whole ones.
    pub fractional: Option<WpFractionalScaleV1>,
    /// A dmabuf the surface samples from; released when replaced.
    held: Option<Held>,
    /// The object the client sets the viewport through, if it has one.
    pub viewport: Option<WpViewport>,
    /// The object the client says through what its colours mean, if it
    /// has one.
    pub color_surface: Option<WpColorManagementSurfaceV1>,
    /// The object the client says through how its buffers are read, if
    /// it has one.
    pub representation_surface: Option<WpColorRepresentationSurfaceV1>,
    /// The object the client says through where what is behind the
    /// surface is blurred, if it has one.
    pub effect_surface: Option<ExtBackgroundEffectSurfaceV1>,
    /// How it comes, goes and moves as a layer surface or a popup, as its
    /// client says through `oriel-surface-effect-v1`.
    pub coming: Coming,
    /// The object the client says through whether what the surface shows
    /// may tear, if it has one.
    pub tearing_control: Option<WpTearingControlV1>,
    /// The object the client says through when its buffers are drawn,
    /// if it has one.
    pub syncobj: Option<WpLinuxDrmSyncobjSurfaceV1>,
    /// The objects the client says through which commits wait for a
    /// refresh, and which for a time, if it has them.
    pub fifo: Option<WpFifoV1>,
    pub commit_timer: Option<WpCommitTimerV1>,
    /// What it shows is to be on the screen for a refresh before a
    /// commit that waits for that takes effect.
    barrier: bool,
    /// The output whose refreshes it goes by, which is the one most of
    /// it was on in the last frame; `None` where it was not seen.
    pub(crate) home: Option<OutputId>,
}

impl Surface {
    fn new(uid: u64) -> Self {
        Self {
            uid,
            serial: 0,
            damage: Vec::new(),
            pending: Pending::default(),
            cached: None,
            waiting: VecDeque::new(),
            current: SurfaceState::default(),
            role: Role::None,
            xdg: None,
            layer: None,
            lock_surface: None,
            below: Vec::new(),
            above: Vec::new(),
            sub: None,
            offset: Point::default(),
            frame_callbacks: Vec::new(),
            feedback: Vec::new(),
            outputs: Vec::new(),
            scale: Scale::ONE,
            fractional: None,
            held: None,
            syncobj: None,
            viewport: None,
            color_surface: None,
            representation_surface: None,
            effect_surface: None,
            coming: Coming::default(),
            tearing_control: None,
            fifo: None,
            commit_timer: None,
            barrier: false,
            home: None,
        }
    }

    /// Tells the client the scale the surface would best be drawn at,
    /// if that is news: as it is to one that asked for that, and the
    /// next whole one, which it draws at otherwise.
    pub fn tell_scale(&mut self, handle: &WlSurface, scale: Scale) {
        let told = std::mem::replace(&mut self.scale, scale);
        if told.ceil() != scale.ceil() {
            handle.preferred_buffer_scale(scale.ceil());
        }
        if let Some(fractional) = self.fractional.as_ref().filter(|_| told != scale) {
            fractional.preferred_scale(scale.raw());
        }
    }

    /// The size of the buffer the way round it shows, in buffer pixels
    /// divided by the buffer scale, which is what a viewport is measured
    /// in.
    fn buffer_extent(&self) -> Option<(f64, f64)> {
        let size = self.current.content.as_ref()?.buffer_size;
        let scale = f64::from(self.current.scale.max(1));
        let (width, height) = (f64::from(size.w) / scale, f64::from(size.h) / scale);
        Some(match sideways(self.current.transform) {
            true => (height, width),
            false => (width, height),
        })
    }

    /// The size in logical pixels; empty while there is no content. It
    /// is what the viewport says, or else that of the buffer.
    pub fn size(&self) -> Size {
        let Some((width, height)) = self.buffer_extent() else {
            return Size::default();
        };
        let viewport = self.current.viewport;
        let [_, _, width, height] = viewport.source.unwrap_or([0.0, 0.0, width, height]);
        let shown = Size::new(width as i32, height as i32);
        viewport.destination.unwrap_or(shown)
    }

    /// The part of the buffer that shows, and which way round.
    pub fn crop(&self) -> Crop {
        let whole = upright(self.current.transform);
        let (Some((width, height)), Some([x, y, w, h])) =
            (self.buffer_extent(), self.current.viewport.source)
        else {
            return whole;
        };
        whole.part([x / width, y / height, w / width, h / height].map(|part| part as f32))
    }

    /// Where on the surface a part of its buffer shows, given in buffer
    /// pixels.
    fn buffer_to_surface(&self, rect: Rect) -> Rect {
        let (Some((width, height)), Some(content)) = (self.buffer_extent(), &self.current.content)
        else {
            return rect;
        };
        let rect = turned(self.current.transform, content.buffer_size, rect);
        let scale = f64::from(self.current.scale.max(1));
        let [x, y, w, h] = self
            .current
            .viewport
            .source
            .unwrap_or([0.0, 0.0, width, height]);
        let size = self.size();
        let (across, down) = (f64::from(size.w) / w, f64::from(size.h) / h);
        let left = ((f64::from(rect.x) / scale - x) * across).floor() as i32;
        let top = ((f64::from(rect.y) / scale - y) * down).floor() as i32;
        let right = ((f64::from(rect.right()) / scale - x) * across).ceil() as i32;
        let bottom = ((f64::from(rect.bottom()) / scale - y) * down).ceil() as i32;
        Rect::new(left, top, right - left, bottom - top)
    }

    /// Has someone hear when the next commit is on the screen.
    pub fn want_feedback(&mut self, feedback: WpPresentationFeedback) {
        self.pending.feedback.push(feedback);
    }

    /// Lets go of the commits that did not take effect, as the surface
    /// goes: everyone waiting to hear of one hears that it will not be
    /// seen, and the buffers held back go back to their clients.
    fn drop_commits(&mut self) {
        let waiting = self.feedback.drain(..);
        for feedback in waiting.chain(self.pending.feedback.drain(..)) {
            feedback.discarded();
        }
        for commit in self.cached.take().into_iter().chain(self.waiting.drain(..)) {
            commit.let_go();
        }
    }

    /// Changes the part of the buffer that shows with the next commit.
    pub fn set_source(&mut self, source: Option<[f64; 4]>) {
        self.pending.source = Some(source);
    }

    /// Changes what the colours of the surface mean with the next commit;
    /// `None` is nothing said.
    pub fn set_color(&mut self, color: Option<Description>) {
        self.pending.color = Some(color);
    }

    /// Changes how red, green and blue are had from the surface's
    /// buffers with the next commit; `None` is nothing said.
    pub fn set_matrix(&mut self, matrix: Option<Matrix>) {
        self.pending.matrix = Some(matrix);
    }

    /// Changes where the colour of four pixels of the surface's buffers
    /// was measured, with the next commit; `None` is nothing said.
    pub fn set_between(&mut self, between: Option<(bool, bool)>) {
        self.pending.between = Some(between);
    }

    /// Changes where what is behind the surface is blurred, with the
    /// next commit; `None` is nowhere.
    pub fn set_blur_region(&mut self, region: Option<Region>) {
        self.pending.blur_region = Some(region);
    }

    /// Changes whether what the surface shows may tear, with the next
    /// commit.
    pub fn set_tearing(&mut self, tearing: bool) {
        self.pending.tearing = Some(tearing);
    }

    /// Has what the next commit shows stay on the screen for a refresh
    /// before a commit that waits for that takes effect.
    pub fn set_barrier(&mut self) {
        self.pending.barrier = true;
    }

    /// Has the next commit wait for what an earlier one showed to have
    /// been on the screen for a refresh.
    pub fn wait_barrier(&mut self) {
        self.pending.wait_barrier = true;
    }

    /// Has the next commit be on the screen no sooner than a time.
    /// Returns `false` if it already has one.
    pub fn set_timestamp(&mut self, time: Duration) -> bool {
        self.pending.timestamp.replace(time).is_none()
    }

    /// The rectangles of the surface behind which everything is blurred,
    /// none of them over another.
    pub fn blurred(&self) -> Vec<Rect> {
        let size = self.size();
        let region = self.current.blur_region.as_ref();
        region.map_or(Vec::new(), |region| {
            region.rects(Rect::new(0, 0, size.w, size.h))
        })
    }

    /// Changes the size the surface has with the next commit.
    pub fn set_destination(&mut self, destination: Option<Size>) {
        self.pending.destination = Some(destination);
    }

    pub fn has_content(&self) -> bool {
        self.current.content.is_some()
    }

    /// Whether a buffer was committed to it, or is attached to be.
    pub fn has_buffer(&self) -> bool {
        self.has_content() || matches!(self.pending.buffer, Some(Some(_)))
    }

    /// Moves a subsurface of this surface, `own`, directly above or
    /// below a sibling or the surface itself. Nothing comes of it where
    /// either is no longer a subsurface of it.
    fn restack(&mut self, own: &WlSurface, child: &WlSurface, sibling: &WlSurface, above: bool) {
        let known = |surface: &WlSurface| {
            let mut children = self.below.iter().chain(&self.above);
            children.any(|child| child == surface)
        };
        if !known(child) || (sibling != own && !known(sibling)) {
            return;
        }
        self.below.retain(|other| other != child);
        self.above.retain(|other| other != child);
        if sibling == own {
            // Right next to the parent: first above it or last below it.
            match above {
                true => self.above.insert(0, child.clone()),
                false => self.below.push(child.clone()),
            }
            return;
        }
        for list in [&mut self.below, &mut self.above] {
            if let Some(index) = list.iter().position(|other| other == sibling) {
                list.insert(index + usize::from(above), child.clone());
                break;
            }
        }
    }

    fn accepts_input(&self, x: i32, y: i32) -> bool {
        let size = self.size();
        let inside = x >= 0 && y >= 0 && x < size.w && y < size.h;
        inside
            && self
                .current
                .input_region
                .as_ref()
                .is_none_or(|region| region.contains(x, y))
    }
}

impl State {
    /// Gives a surface its role. Returns `false` if it already has another
    /// one.
    pub fn set_role(&mut self, surface: &WlSurface, role: Role) -> bool {
        let surface = &mut self.surfaces[surface];
        if surface.role != Role::None && surface.role != role {
            return false;
        }
        surface.role = role;
        true
    }

    /// Has a commit take effect, unless it is not ready ([`Self::ready`])
    /// or an earlier commit of the surface waits: then it waits too.
    fn take_or_wait(&mut self, this: &WlSurface, commit: Commit) -> wire::Result {
        let surface = &self.surfaces[this];
        if surface.waiting.is_empty() && self.ready(surface, &commit, presentation::clock()) {
            return self.take_effect(this, commit);
        }
        for point in &commit.unreached() {
            self.syncobjs.wait_for(point);
        }
        self.surfaces[this].waiting.push_back(commit);
        Ok(())
    }

    /// Whether a commit of a surface can take effect by now: its buffers
    /// are drawn; it does not wait for a refresh to pass that has yet to;
    /// and if it says when it is to be on the screen, the next frame of
    /// the surface's output is about then, or later. A surface that is
    /// not seen goes by no refreshes, and by the time alone.
    fn ready(&self, surface: &Surface, commit: &Commit, now: Duration) -> bool {
        let pending = &commit.surface;
        let blocked = pending.wait_barrier && surface.barrier && surface.home.is_some();
        if !commit.drawn() || blocked {
            return false;
        }
        let Some(time) = pending.timestamp else {
            return true;
        };
        match surface.home {
            None => time <= now,
            Some(id) => {
                let (next, period) = self.next_refresh(id, now);
                self.backend.ready(id) && time <= next + period / 4
            }
        }
    }

    /// When the frame drawn now for an output would be on the screen, and
    /// how long a refresh of the output takes; by the time the last frame
    /// was, which repeats every refresh. Without that, now.
    fn next_refresh(&self, id: OutputId, now: Duration) -> (Duration, Duration) {
        let Some(output) = self.output(id) else {
            return (now, Duration::ZERO);
        };
        let period = Duration::from_nanos(1_000_000_000_000 / output.refresh.max(1) as u64);
        let next = match output.last_shown {
            Some(last) if last <= now => {
                let period = period.as_nanos().max(1);
                let passed = (now - last).as_nanos() / period;
                last + Duration::from_nanos(((passed + 1) * period) as u64)
            }
            _ => now,
        };
        (next, period)
    }

    /// The commits that are ready by now take effect, of each surface in
    /// the order they came, up to one that is not. That is when the
    /// buffers of one have been drawn, when a refresh has passed or as a
    /// frame is about to be drawn.
    pub fn latch(&mut self) {
        let now = presentation::clock();
        for handle in self.surfaces.handles() {
            let ready = |state: &Self| {
                let surface = state.surfaces.get(&handle)?;
                let front = surface.waiting.front()?;
                state.ready(surface, front, now).then_some(())
            };
            while ready(self).is_some() {
                let commit = self.surfaces[&handle].waiting.pop_front();
                let commit = commit.expect("one ready");
                if let Err(err) = self.take_effect(&handle, commit) {
                    handle.client().post_error(err);
                    break;
                }
            }
        }
    }

    /// A refresh of their output has passed for these surfaces: what
    /// they showed has been on the screen for it, and commits that wait
    /// for that no longer do.
    pub fn refreshed(&mut self, shown: &[WlSurface]) {
        for surface in shown {
            if let Some(surface) = self.surfaces.get_mut(surface) {
                surface.barrier = false;
            }
        }
    }

    /// Whether one of these surfaces wants the refresh of its output to
    /// pass even when nothing is drawn: what it shows is to be on the
    /// screen for one, or it has a commit that is to be on the screen
    /// within one.
    pub fn refresh_wanted(&self, id: OutputId, shown: &[WlSurface]) -> bool {
        let now = presentation::clock();
        let (next, period) = self.next_refresh(id, now);
        let wants = |surface: &Surface| {
            let soon = |commit: &Commit| {
                let at = commit.surface.timestamp;
                at.is_some_and(|at| at <= next + period)
            };
            surface.barrier || surface.waiting.front().is_some_and(soon)
        };
        shown
            .iter()
            .filter_map(|surface| self.surfaces.get(surface))
            .any(wants)
    }

    /// When a commit that waits for a time is first to be looked at
    /// again: a refresh before it, on the output of its surface, from
    /// when on that output is paced until then ([`Self::refresh_wanted`]);
    /// at the time itself where the surface is not seen.
    pub fn timing_deadline(&self) -> Option<Instant> {
        let now = presentation::clock();
        let due = |surface: &Surface| {
            let time = surface.waiting.front()?.surface.timestamp?;
            let lead = surface
                .home
                .map_or(Duration::ZERO, |id| self.next_refresh(id, now).1);
            time.checked_sub(lead).filter(|&at| at > now)
        };
        let earliest = self.surfaces.values().filter_map(due).min()?;
        Some(Instant::now() + (earliest - now))
    }

    fn take_effect(&mut self, this: &WlSurface, mut commit: Commit) -> wire::Result {
        let role = std::mem::take(&mut commit.role);
        // A surface of a layer that is withdrawn goes while what it last
        // looked like is still there.
        if matches!(commit.surface.buffer, Some(None))
            && let Some(layer) = self.surfaces[this].layer.clone()
        {
            self.layer_goes(&layer);
        }
        self.apply(this, commit)?;
        self.announce_output(this);
        self.surface_committed(this, role)?;
        // What is under the pointer may be another surface now, or the
        // same one somewhere else: its client hears of it before the
        // answers to what it asks after this commit.
        self.sync_pointer();
        Ok(())
    }

    /// Some point that was waited for is reached: the commits whose
    /// buffers are drawn now take effect, as far as they are ready.
    pub fn points_reached(&mut self) {
        self.syncobjs.woken();
        self.latch();
    }

    /// Whether commits of this surface wait for its parent.
    fn is_synchronized(&self, surface: &WlSurface) -> bool {
        let mut current = surface.clone();
        while let Some(sub) = self.surfaces.get(&current).and_then(|s| s.sub.as_ref()) {
            if sub.sync {
                return true;
            }
            match &sub.parent {
                Some(parent) => current = parent.clone(),
                None => return false,
            }
        }
        false
    }

    /// The commits that subsurfaces of a surface held back for it, each
    /// with those that were held back for that subsurface in turn.
    fn held_back(&mut self, parent: &WlSurface) -> Vec<(WlSurface, Commit)> {
        let surface = &self.surfaces[parent];
        let children: Vec<WlSurface> = surface
            .below
            .iter()
            .chain(&surface.above)
            .cloned()
            .collect();
        let mut held = Vec::new();
        for child in children {
            if !self.is_synchronized(&child) {
                continue;
            }
            let cached = self.surfaces.get_mut(&child).and_then(|s| s.cached.take());
            if let Some(mut commit) = cached {
                commit.children = self.held_back(&child);
                held.push((child, commit));
            }
        }
        held
    }

    /// Makes a commit so, for the surface and for the subsurfaces that
    /// waited for it. One that would leave a surface in a state it must
    /// not be in is refused here, where the state it meets is known.
    fn apply(&mut self, handle: &WlSurface, commit: Commit) -> wire::Result {
        // A subsurface may be gone since its commit was held back.
        if !self.surfaces.contains(handle) {
            commit.let_go();
            return Ok(());
        }
        self.check_viewport(handle, &commit.surface)?;
        self.check_representation(handle, &commit.surface)?;
        self.apply_surface(handle, commit.surface);
        self.constraint_committed(handle, commit.constraint);
        for (child, held_back) in commit.children {
            self.apply(&child, held_back)?;
        }
        Ok(())
    }

    /// Makes pending state of a surface current.
    fn apply_surface(&mut self, handle: &WlSurface, pending: Pending) {
        // How a buffer shows comes first: its damage is told by that.
        let surface = &mut self.surfaces[handle];
        let damaged = surface.damage.len();
        let current = &mut surface.current;
        let before = current.viewport;
        let facing = current.transform;
        current.transform = pending.transform.unwrap_or(facing);
        current.scale = pending.scale.unwrap_or(current.scale);
        current.viewport.source = pending.source.unwrap_or(before.source);
        current.viewport.destination = pending.destination.unwrap_or(before.destination);
        let meant = current.color;
        current.color = pending.color.unwrap_or(meant);
        let read = current.representation;
        current.representation = Representation {
            matrix: pending.matrix.unwrap_or(read.matrix),
            between: pending.between.unwrap_or(read.between),
        };
        let reread = current.representation != read;
        let shown = current.viewport != before || current.transform != facing;
        if shown || current.color != meant || reread {
            // The same buffer looks different.
            surface.serial += 1;
            surface.damage.push(EVERYTHING);
        }
        if let Some(attached) = pending.buffer {
            self.take_buffer(handle, attached);
            let surface = &mut self.surfaces[handle];
            surface.serial += 1;
            let buffer_damage = pending.buffer_damage.iter();
            let scaled: Vec<Rect> = buffer_damage
                .map(|rect| surface.buffer_to_surface(*rect))
                .collect();
            let before = surface.damage.len();
            surface
                .damage
                .extend(pending.damage.iter().copied().chain(scaled));
            if surface.damage.len() == before {
                // A client that names no damage gets all of it redrawn.
                surface.damage.push(EVERYTHING);
            }
        }
        self.hint_damage(handle, damaged);
        let surface = &mut self.surfaces[handle];
        let current = &mut surface.current;
        if let Some(region) = pending.opaque_region {
            current.opaque_region = region;
        }
        if let Some(region) = pending.input_region {
            current.input_region = region;
        }
        if let Some(region) = pending.blur_region {
            current.blur_region = region;
        }
        current.tearing = pending.tearing.unwrap_or(current.tearing);
        surface.barrier |= pending.barrier;
        if let Some(offset) = pending.offset {
            surface.offset = surface.offset.offset(offset.x, offset.y);
        }
        surface.frame_callbacks.extend(pending.frame_callbacks);
        // What the last commit showed is not what will be seen any more.
        for feedback in std::mem::replace(&mut surface.feedback, pending.feedback) {
            feedback.discarded();
        }
        for (child, sibling, above) in pending.restacks {
            surface.restack(handle, &child, &sibling, above);
        }
        for (child, position) in pending.positions {
            // Not one that left this surface for another since.
            let sub = self.surfaces.get_mut(&child).and_then(|s| s.sub.as_mut());
            if let Some(sub) = sub.filter(|sub| sub.parent.as_ref() == Some(handle)) {
                sub.position = position;
            }
        }
    }

    /// Makes what a buffer holds what a surface shows. Shared memory and
    /// single pixels are copied and given back at once; a dmabuf is read
    /// from where it is, and kept until another takes its place.
    fn take_buffer(&mut self, handle: &WlSurface, mut attached: Option<Attached>) {
        let sync = attached.as_mut().and_then(|attached| attached.sync.take());
        let release = sync.map(|sync| sync.release);
        let surface = &mut self.surfaces[handle];
        let old = surface.current.content.take();
        let old_held = surface.held.take();
        let mut held = None;
        let renderer = &mut self.renderer;
        let content = attached.map(|Attached { handle, buffer, .. }| match buffer {
            Buffer::Shm(shm) => {
                let size = Size::new(shm.width, shm.height);
                let old_texture = old.and_then(|old| old.texture);
                let texture = renderer.as_mut().and_then(|renderer| {
                    let upload = |bytes: &[u8]| {
                        renderer.upload(old_texture, shm.format, bytes, size, shm.stride)
                    };
                    let Some(uploaded) = shm.with_bytes(upload) else {
                        // Its file is shorter than the pool it said
                        // was in it.
                        let code = wl_shm::Error::InvalidFd as u32;
                        let error = handle.object().error(code, "the pool's file is too short");
                        handle.client().post_error(error);
                        return None;
                    };
                    uploaded.ok()
                });
                // The pixels were copied; the client may reuse the buffer.
                handle.release();
                Content {
                    texture,
                    buffer_size: size,
                    opaque: !shm.format.alpha,
                }
            }
            Buffer::Dmabuf(dmabuf) => {
                held = Some(Held { handle, release });
                Content {
                    texture: dmabuf.texture,
                    buffer_size: dmabuf.size,
                    opaque: !dmabuf.format.alpha,
                }
            }
            Buffer::Pixel(color) => {
                let size = Size::new(1, 1);
                // As a pixel of shared memory would be, of the eight
                // bits to a channel that those have: blue first.
                let [red, green, blue, alpha] = color.map(|part| (part >> 24) as u8);
                let format = &crate::render::format::ARGB8888;
                let old_texture = old.and_then(|old| old.texture);
                let texture = renderer.as_mut().and_then(|renderer| {
                    let pixel = [blue, green, red, alpha];
                    let upload = renderer.upload(old_texture, format, &pixel, size, 4);
                    upload.ok()
                });
                handle.release();
                Content {
                    texture,
                    buffer_size: size,
                    opaque: alpha == u8::MAX,
                }
            }
        });
        if let Some(previous) = old_held {
            let again = held
                .as_ref()
                .is_some_and(|held| held.handle == previous.handle);
            previous.let_go(again);
        }
        let surface = &mut self.surfaces[handle];
        surface.current.content = content;
        surface.held = held;
    }

    /// Refuses a commit that would leave a surface with a buffer that
    /// cannot be read the way the surface says: red, green and blue by a
    /// matrix of video, or video as the numbers it holds.
    fn check_representation(&self, handle: &WlSurface, pending: &Pending) -> wire::Result {
        let surface = &self.surfaces[handle];
        let current = &surface.current;
        let Some(object) = &surface.representation_surface else {
            return Ok(());
        };
        let buffer = match &pending.buffer {
            Some(attached) => attached.as_ref().map(|attached| &attached.buffer),
            // What was copied out of shared memory and let go of is
            // never video.
            None => surface
                .held
                .as_ref()
                .and_then(|held| self.buffers.get(&held.handle)),
        };
        let shows = pending
            .buffer
            .as_ref()
            .map_or(current.content.is_some(), Option::is_some);
        if !shows {
            return Ok(());
        }
        let video = buffer.is_some_and(|buffer| match buffer {
            Buffer::Dmabuf(dmabuf) => dmabuf.format.is_video(),
            _ => false,
        });
        let matrix = pending.matrix.unwrap_or(current.representation.matrix);
        let between = pending.between.unwrap_or(current.representation.between);
        let fits = match matrix {
            Some(Matrix::Rgb) => !video,
            Some(Matrix::Yuv(..)) => video,
            None => true,
        };
        if !fits || (between.is_some() && !video) {
            let error = RepresentationError::PixelFormat;
            return Err(object.error(error, "the buffer cannot be read that way"));
        }
        Ok(())
    }

    /// Refuses a commit that would leave a surface showing a part of its
    /// buffer that is not there, or that has no whole size.
    fn check_viewport(&self, handle: &WlSurface, pending: &Pending) -> wire::Result {
        let surface = &self.surfaces[handle];
        let current = &surface.current;
        let source = pending.source.unwrap_or(current.viewport.source);
        let (Some(viewport), Some([x, y, w, h])) = (&surface.viewport, source) else {
            return Ok(());
        };
        let destination = pending.destination.unwrap_or(current.viewport.destination);
        if destination.is_none() && (w.fract() != 0.0 || h.fract() != 0.0) {
            let error = ViewportError::BadSize;
            return Err(viewport.error(error, "the source has no whole size"));
        }
        let buffer = match &pending.buffer {
            Some(attached) => attached.as_ref().map(|attached| match &attached.buffer {
                Buffer::Shm(shm) => Size::new(shm.width, shm.height),
                Buffer::Dmabuf(dmabuf) => dmabuf.size,
                Buffer::Pixel(_) => Size::new(1, 1),
            }),
            None => current.content.as_ref().map(|content| content.buffer_size),
        };
        let scale = f64::from(pending.scale.unwrap_or(current.scale).max(1));
        // Of the buffer the way round it shows.
        let buffer =
            buffer.map(
                |size| match sideways(pending.transform.unwrap_or(current.transform)) {
                    true => Size::new(size.h, size.w),
                    false => size,
                },
            );
        let outside = buffer.is_some_and(|size| {
            x + w > f64::from(size.w) / scale || y + h > f64::from(size.h) / scale
        });
        if outside {
            let error = ViewportError::OutOfBuffer;
            return Err(viewport.error(error, "the source reaches beyond the buffer"));
        }
        Ok(())
    }

    /// The surfaces of a tree with the position of each, back to front.
    /// What hangs from a surface without content is not there either.
    pub fn surface_tree(&self, root: &WlSurface, origin: Point, out: &mut Vec<(WlSurface, Point)>) {
        let Some(surface) = self.surfaces.get(root).filter(|s| s.has_content()) else {
            return;
        };
        let child_origin = |child: &WlSurface| {
            let sub = self.surfaces.get(child)?.sub.as_ref()?;
            Some(origin.offset(sub.position.x, sub.position.y))
        };
        for child in &surface.below {
            if let Some(child_origin) = child_origin(child) {
                self.surface_tree(child, child_origin, out);
            }
        }
        out.push((root.clone(), origin));
        for child in &surface.above {
            if let Some(child_origin) = child_origin(child) {
                self.surface_tree(child, child_origin, out);
            }
        }
    }

    /// The surface of a tree that takes input at a point, with its position.
    pub fn surface_at(
        &self,
        root: &WlSurface,
        origin: Point,
        x: i32,
        y: i32,
    ) -> Option<(WlSurface, Point)> {
        let mut tree = Vec::new();
        self.surface_tree(root, origin, &mut tree);
        tree.into_iter().rev().find(|(surface, origin)| {
            self.surfaces[surface].accepts_input(x - origin.x, y - origin.y)
        })
    }

    /// How far a surface is from the root of the tree it belongs to.
    pub fn tree_offset(&self, surface: &WlSurface) -> Point {
        let mut offset = Point::new(0, 0);
        let mut current = surface.clone();
        while let Some(sub) = self.surfaces.get(&current).and_then(|s| s.sub.as_ref()) {
            offset = offset.offset(sub.position.x, sub.position.y);
            match &sub.parent {
                Some(parent) => current = parent.clone(),
                None => break,
            }
        }
        offset
    }

    /// The surface at the root of the tree a surface belongs to.
    pub fn root_surface(&self, surface: &WlSurface) -> WlSurface {
        let mut current = surface.clone();
        loop {
            let parent = self.surfaces.get(&current).and_then(|s| s.sub.as_ref());
            match parent.and_then(|sub| sub.parent.clone()) {
                Some(parent) => current = parent,
                None => return current,
            }
        }
    }
}

/// A rectangle from a client, for damage or a region, with coordinates
/// that cannot overflow later on. Clients like to say "everything" with
/// the largest numbers there are.
fn sane(x: i32, y: i32, w: i32, h: i32) -> Rect {
    const LIMIT: i32 = i32::MAX / 4;
    let (x, y) = (x.clamp(-LIMIT, LIMIT), y.clamp(-LIMIT, LIMIT));
    Rect::new(x, y, w.clamp(0, LIMIT), h.clamp(0, LIMIT))
}

impl Bind<WlCompositor> for State {}

impl wl_compositor::Requests for State {
    fn create_surface(&mut self, _this: &WlCompositor, id: WlSurface) -> wire::Result {
        self.next_surface += 1;
        let mut surface = Surface::new(self.next_surface);
        // From version 6 on a surface is told its scale directly: that
        // of the output a window would open on, until it is seen where
        // it really is.
        surface.scale = self.current_output().scale;
        id.preferred_buffer_scale(surface.scale.ceil());
        self.surfaces.insert(&id, surface);
        self.announce_output(&id);
        Ok(())
    }

    fn create_region(&mut self, _this: &WlCompositor, id: WlRegion) -> wire::Result {
        self.regions.insert(&id, Region::default());
        Ok(())
    }
}

impl wl_region::Requests for State {
    fn add(&mut self, this: &WlRegion, x: i32, y: i32, w: i32, h: i32) -> wire::Result {
        self.regions[this]
            .ops
            .push((RegionOp::Add, sane(x, y, w, h)));
        Ok(())
    }

    fn subtract(&mut self, this: &WlRegion, x: i32, y: i32, w: i32, h: i32) -> wire::Result {
        let rect = sane(x, y, w, h);
        self.regions[this].ops.push((RegionOp::Subtract, rect));
        Ok(())
    }

    fn destroyed(&mut self, this: &WlRegion) {
        self.regions.remove(this);
    }
}

impl wl_surface::Requests for State {
    fn attach(
        &mut self,
        this: &WlSurface,
        buffer: Option<WlBuffer>,
        x: i32,
        y: i32,
    ) -> wire::Result {
        if this.version() >= 5 && (x != 0 || y != 0) {
            return Err(this.error(
                Error::InvalidOffset,
                "attach offset must be zero, use wl_surface.offset",
            ));
        }
        if buffer.is_some() {
            self.xdg_buffer_attached(this)?;
        }
        let buffer = buffer.and_then(|handle| {
            let buffer = self.buffers.get(&handle)?.clone();
            let sync = None;
            Some(Attached {
                handle,
                buffer,
                sync,
            })
        });
        let pending = &mut self.surfaces[this].pending;
        pending.buffer = Some(buffer);
        if x != 0 || y != 0 {
            // How old clients say what `offset` says now.
            pending.offset = Some(Point::new(x, y));
        }
        Ok(())
    }

    fn damage(&mut self, this: &WlSurface, x: i32, y: i32, w: i32, h: i32) -> wire::Result {
        let pending = &mut self.surfaces[this].pending;
        pending.damage.push(sane(x, y, w, h));
        Ok(())
    }

    fn damage_buffer(&mut self, this: &WlSurface, x: i32, y: i32, w: i32, h: i32) -> wire::Result {
        let pending = &mut self.surfaces[this].pending;
        pending.buffer_damage.push(sane(x, y, w, h));
        Ok(())
    }

    fn frame(&mut self, this: &WlSurface, callback: WlCallback) -> wire::Result {
        self.surfaces[this].pending.frame_callbacks.push(callback);
        Ok(())
    }

    fn set_opaque_region(&mut self, this: &WlSurface, region: Option<WlRegion>) -> wire::Result {
        // The region is copied: later changes to the wl_region do not apply.
        let region = region.map(|region| self.regions[&region].clone());
        self.surfaces[this].pending.opaque_region = Some(region);
        Ok(())
    }

    fn set_input_region(&mut self, this: &WlSurface, region: Option<WlRegion>) -> wire::Result {
        let region = region.map(|region| self.regions[&region].clone());
        self.surfaces[this].pending.input_region = Some(region);
        Ok(())
    }

    fn set_buffer_transform(&mut self, this: &WlSurface, transform: Transform) -> wire::Result {
        self.surfaces[this].pending.transform = Some(transform);
        Ok(())
    }

    fn set_buffer_scale(&mut self, this: &WlSurface, scale: i32) -> wire::Result {
        if scale < 1 {
            return Err(this.error(
                Error::InvalidScale,
                format!("buffer scale {scale} is not positive"),
            ));
        }
        self.surfaces[this].pending.scale = Some(scale);
        Ok(())
    }

    fn offset(&mut self, this: &WlSurface, x: i32, y: i32) -> wire::Result {
        self.surfaces[this].pending.offset = Some(Point::new(x, y));
        Ok(())
    }

    fn destroy(&mut self, this: &WlSurface) -> wire::Result {
        if self.surfaces[this].xdg.is_some() {
            let error = Error::DefunctRoleObject;
            return Err(this.error(error, "the xdg_surface must be destroyed first"));
        }
        Ok(())
    }

    fn commit(&mut self, this: &WlSurface) -> wire::Result {
        let attached = match &self.surfaces[this].pending.buffer {
            Some(Some(attached)) => Some(matches!(attached.buffer, Buffer::Dmabuf(_))),
            _ => None,
        };
        let sync = self.take_sync_points(this, attached)?;
        if let Some(Some(attached)) = &mut self.surfaces[this].pending.buffer {
            attached.sync = sync;
        }
        let mut commit = Commit {
            surface: std::mem::take(&mut self.surfaces[this].pending),
            role: self.take_role(this),
            constraint: self.take_constraint(this),
            children: Vec::new(),
        };
        let synchronized = self.is_synchronized(this);
        // Its parent says when it takes effect.
        commit.surface.wait_barrier &= !synchronized;
        // One that waits for its buffer keeps the later ones of its
        // surface behind it, even those that would wait for the parent.
        if synchronized && self.surfaces[this].waiting.is_empty() {
            match &mut self.surfaces[this].cached {
                Some(cached) => cached.merge(commit),
                cached => *cached = Some(commit),
            }
            return Ok(());
        }
        commit.children = self.held_back(this);
        self.take_or_wait(this, commit)
    }

    fn destroyed(&mut self, this: &WlSurface) {
        self.surface_destroyed(this);
        let Some(mut surface) = self.surfaces.remove(this) else {
            return;
        };
        surface.drop_commits();
        if let Some(held) = surface.held {
            held.let_go(false);
        }
        if let Some(parent) = surface.sub.and_then(|sub| sub.parent)
            && let Some(parent) = self.surfaces.get_mut(&parent)
        {
            parent.below.retain(|child| child != this);
            parent.above.retain(|child| child != this);
        }
        for child in surface.below.iter().chain(&surface.above) {
            if let Some(sub) = self.surfaces.get_mut(child).and_then(|s| s.sub.as_mut()) {
                sub.parent = None;
            }
        }
    }
}

impl Bind<WlSubcompositor> for State {}

impl wl_subcompositor::Requests for State {
    fn get_subsurface(
        &mut self,
        this: &WlSubcompositor,
        id: WlSubsurface,
        surface: WlSurface,
        parent: WlSurface,
    ) -> wire::Result {
        use wl_subcompositor::Error;
        if surface == parent || self.root_surface(&parent) == surface {
            return Err(this.error(Error::BadParent, "a surface cannot be its own ancestor"));
        }
        if !self.set_role(&surface, Role::Subsurface) || self.surfaces[&surface].sub.is_some() {
            return Err(this.error(Error::BadSurface, "the surface already has a role"));
        }
        self.surfaces[&surface].sub = Some(SubState {
            handle: id.clone(),
            parent: Some(parent.clone()),
            position: Point::default(),
            sync: true,
        });
        self.surfaces[&parent].above.push(surface.clone());
        self.subsurfaces.insert(&id, surface);
        Ok(())
    }
}

impl State {
    /// The subsurface state behind a `wl_subsurface`. The object outlives
    /// its surface and is inert from then on.
    fn sub_state(&mut self, this: &WlSubsurface) -> Option<&mut SubState> {
        let surface = self.subsurfaces.get(this)?;
        self.surfaces.get_mut(surface)?.sub.as_mut()
    }

    /// Has a subsurface moved directly above or below a sibling or the
    /// parent, with the next commit of the parent.
    fn restack(&mut self, this: &WlSubsurface, sibling: &WlSurface, above: bool) -> wire::Result {
        let surface = self.subsurfaces[this].clone();
        let parent = self.sub_state(this).and_then(|sub| sub.parent.clone());
        let Some(parent) = parent.filter(|parent| self.surfaces.contains(parent)) else {
            return Ok(());
        };
        let parent_surface = &mut self.surfaces[&parent];
        let is_sibling = parent_surface
            .below
            .iter()
            .chain(&parent_surface.above)
            .any(|s| s == sibling);
        if *sibling != parent && !is_sibling || *sibling == surface {
            let error = wl_subsurface::Error::BadSurface;
            return Err(this.error(error, "not a sibling or the parent"));
        }
        let restacks = &mut parent_surface.pending.restacks;
        restacks.push((surface, sibling.clone(), above));
        Ok(())
    }
}

impl wl_subsurface::Requests for State {
    fn set_position(&mut self, this: &WlSubsurface, x: i32, y: i32) -> wire::Result {
        // Where its children are is the parent's to make so.
        let surface = self.subsurfaces.get(this).cloned();
        let parent = self.sub_state(this).and_then(|sub| sub.parent.clone());
        if let (Some(surface), Some(parent)) = (surface, parent)
            && let Some(parent) = self.surfaces.get_mut(&parent)
        {
            let positions = &mut parent.pending.positions;
            positions.push((surface, Point::new(x, y)));
        }
        Ok(())
    }

    fn place_above(&mut self, this: &WlSubsurface, sibling: WlSurface) -> wire::Result {
        self.restack(this, &sibling, true)
    }

    fn place_below(&mut self, this: &WlSubsurface, sibling: WlSurface) -> wire::Result {
        self.restack(this, &sibling, false)
    }

    fn set_sync(&mut self, this: &WlSubsurface) -> wire::Result {
        if let Some(sub) = self.sub_state(this) {
            sub.sync = true;
        }
        Ok(())
    }

    fn set_desync(&mut self, this: &WlSubsurface) -> wire::Result {
        let surface = self.subsurfaces[this].clone();
        let Some(sub) = self.sub_state(this) else {
            return Ok(());
        };
        sub.sync = false;
        // What was held back for the parent takes effect now.
        if !self.is_synchronized(&surface)
            && let Some(mut cached) = self.surfaces[&surface].cached.take()
        {
            cached.children = self.held_back(&surface);
            self.take_or_wait(&surface, cached)?;
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &WlSubsurface) {
        let Some(surface) = self.subsurfaces.remove(this) else {
            return;
        };
        // The surface stays, but is no longer part of the tree.
        let Some(state) = self.surfaces.get_mut(&surface) else {
            return;
        };
        let parent = state.sub.take().and_then(|sub| sub.parent);
        if let Some(cached) = state.cached.take() {
            cached.let_go();
        }
        if let Some(parent) = parent.and_then(|parent| self.surfaces.get_mut(&parent)) {
            parent.below.retain(|child| *child != surface);
            parent.above.retain(|child| *child != surface);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_comes_apart_into_rectangles_that_do_not_overlap() {
        let bounds = Rect::new(0, 0, 100, 100);
        let area = |rects: &[Rect]| rects.iter().map(|rect| rect.w * rect.h).sum::<i32>();
        let apart = |rects: &[Rect]| {
            let mut pairs = rects.iter().enumerate();
            pairs.all(|(index, one)| {
                rects[..index]
                    .iter()
                    .all(|other| one.intersect(*other).is_none())
            })
        };
        let mut region = Region::default();
        assert!(region.rects(bounds).is_empty());
        // Two that share a corner, and more than there is room for.
        region
            .ops
            .push((RegionOp::Add, Rect::new(-10, -10, 60, 60)));
        region
            .ops
            .push((RegionOp::Add, Rect::new(40, 40, 100, 100)));
        let rects = region.rects(bounds);
        assert!(apart(&rects), "{rects:?}");
        assert_eq!(area(&rects), 50 * 50 + 60 * 60 - 10 * 10);
        // A hole over the corner they share.
        region
            .ops
            .push((RegionOp::Subtract, Rect::new(30, 30, 30, 30)));
        let rects = region.rects(bounds);
        assert!(apart(&rects), "{rects:?}");
        // Of the hole, only what was in either of them is missing.
        assert_eq!(area(&rects), 50 * 50 + 60 * 60 - 10 * 10 - 700);
        assert!(rects.iter().all(|rect| !rect.contains(45, 45)));
        // What is added after it was taken away is there again.
        region.ops.push((RegionOp::Add, bounds));
        assert_eq!(region.rects(bounds), [bounds]);
    }

    #[test]
    fn damage_of_a_buffer_lands_where_the_viewport_shows_it() {
        let mut surface = Surface::new(1);
        surface.current.content = Some(Content {
            texture: None,
            buffer_size: Size::new(800, 600),
            opaque: true,
        });
        surface.current.scale = 2;
        let part = Rect::new(200, 100, 100, 50);
        // Only the scale: half of everything, and whole pixels around
        // what does not divide.
        assert_eq!(surface.buffer_to_surface(part), Rect::new(100, 50, 50, 25));
        let odd = Rect::new(201, 101, 1, 1);
        assert_eq!(surface.buffer_to_surface(odd), Rect::new(100, 50, 1, 1));
        // Shown at another size.
        surface.current.viewport.destination = Some(Size::new(800, 600));
        assert_eq!(
            surface.buffer_to_surface(part),
            Rect::new(200, 100, 100, 50)
        );
        // Only the right half of the buffer, at that size.
        surface.current.viewport.source = Some([200.0, 0.0, 200.0, 300.0]);
        assert_eq!(
            surface.buffer_to_surface(part),
            Rect::new(-400, 100, 200, 50)
        );
        let right = Rect::new(600, 300, 100, 100);
        assert_eq!(
            surface.buffer_to_surface(right),
            Rect::new(400, 300, 200, 100)
        );
    }

    /// Where a place in what shows is in the buffer, both in fractions.
    fn sampled(crop: Crop, x: f32, y: f32) -> [f32; 2] {
        [0, 1].map(|index| crop.corner[index] + crop.across[index] * x + crop.down[index] * y)
    }

    #[test]
    fn a_buffer_shows_the_way_round_its_client_says_it_is() {
        let mut surface = Surface::new(1);
        let buffer = Size::new(800, 600);
        surface.current.content = Some(Content {
            texture: None,
            buffer_size: buffer,
            opaque: true,
        });
        // The corner of the buffer that its first pixel is in, and what
        // has changed there.
        let first = Rect::new(0, 0, 80, 60);
        let wide = Size::new(800, 600);
        let high = Size::new(600, 800);
        // What of the surface shows that corner, by how the buffer was
        // turned: the size of the surface and where on it the corner is.
        let cases = [
            (Transform::Normal, wide, Rect::new(0, 0, 80, 60)),
            (Transform::_90, high, Rect::new(0, 720, 60, 80)),
            (Transform::_180, wide, Rect::new(720, 540, 80, 60)),
            (Transform::_270, high, Rect::new(540, 0, 60, 80)),
            (Transform::Flipped, wide, Rect::new(720, 0, 80, 60)),
            (Transform::Flipped90, high, Rect::new(0, 0, 60, 80)),
            (Transform::Flipped180, wide, Rect::new(0, 540, 80, 60)),
            (Transform::Flipped270, high, Rect::new(540, 720, 60, 80)),
        ];
        for (transform, size, lands) in cases {
            surface.current.transform = transform;
            assert_eq!(surface.size(), size, "{transform:?}");
            assert_eq!(surface.buffer_to_surface(first), lands, "{transform:?}");
            // What is drawn there is read from that corner of the buffer:
            // the two say the same.
            let crop = surface.crop();
            let (w, h) = (size.w as f32, size.h as f32);
            let middle = (lands.x + lands.w / 2, lands.y + lands.h / 2);
            let [u, v] = sampled(crop, middle.0 as f32 / w, middle.1 as f32 / h);
            let at = (u * buffer.w as f32, v * buffer.h as f32);
            assert!(
                (at.0 - 40.0).abs() < 0.01 && (at.1 - 30.0).abs() < 0.01,
                "{transform:?}: {at:?}"
            );
        }

        // A viewport is measured on the buffer the way round it shows:
        // the top half of what shows is the right half of this buffer.
        surface.current.transform = Transform::_90;
        surface.current.viewport.source = Some([0.0, 0.0, 600.0, 400.0]);
        assert_eq!(surface.size(), Size::new(600, 400));
        let crop = surface.crop();
        assert_eq!(sampled(crop, 0.0, 0.0), [1.0, 0.0]);
        assert_eq!(sampled(crop, 1.0, 1.0), [0.5, 1.0]);
        // Damage outside the buffer is of nothing.
        let outside = surface.buffer_to_surface(Rect::new(900, 0, 50, 50));
        assert!(outside.is_empty());
    }
}
