//! `linux-drm-syncobj-v1`: a client says of each buffer it commits a
//! point on a DRM timeline that is reached once the buffer is drawn,
//! and another that the compositor reaches once it is done with it.
//! Drivers that do not keep track of who uses a buffer, NVIDIA's among
//! them, need this; others are spared guessing.
//!
//! A commit whose buffer is not drawn yet waits, in
//! [`crate::protocol::compositor`], until the kernel says its point is
//! reached. A buffer is done with once another takes its place and the
//! GPU has drawn the frames that may have read it: its point is reached
//! right then if the GPU is done, and otherwise by the kernel once it
//! is, from the sync file of the last frame handed over without waiting
//! ([`Renderer::fence`]).

use std::cell::RefCell;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::rc::Rc;

use drm::control::{Device as ControlDevice, syncobj};
use drm::{Device as _, DriverCapability};
use protocols::linux_drm_syncobj_v1::wp_linux_drm_syncobj_surface_v1::Error;
use protocols::linux_drm_syncobj_v1::{
    WpLinuxDrmSyncobjManagerV1, WpLinuxDrmSyncobjSurfaceV1, WpLinuxDrmSyncobjTimelineV1,
    wp_linux_drm_syncobj_manager_v1, wp_linux_drm_syncobj_surface_v1,
    wp_linux_drm_syncobj_timeline_v1,
};
use protocols::wayland::WlSurface;
use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use wire::{Bind, ObjectMap};

use crate::render::Renderer;
use crate::state::State;

/// The device the timelines are on, and the sync file of the frame the
/// GPU may still be drawing ([`Renderer::drawing`]).
struct Card {
    fd: OwnedFd,
    drawing: Rc<RefCell<Option<OwnedFd>>>,
}

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl Card {
    /// Has a point reached once a sync file is readable. The file goes
    /// into a syncobj of its own first, which the kernel only does into
    /// one that is there already, and from there to the point.
    fn reach_after(
        &self,
        handle: syncobj::Handle,
        value: u64,
        fence: BorrowedFd<'_>,
    ) -> io::Result<()> {
        let carrier = self.create_syncobj(false)?;
        let moved = self
            .import(carrier, fence)
            .and_then(|()| self.syncobj_timeline_transfer(carrier, handle, 0, value));
        let _ = self.destroy_syncobj(carrier);
        moved
    }

    /// `DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE` with `IMPORT_SYNC_FILE`, into a
    /// syncobj that is there; drm-rs only asks for a new one.
    fn import(&self, into: syncobj::Handle, fence: BorrowedFd<'_>) -> io::Result<()> {
        // _IOWR('d', 0xC2, struct drm_syncobj_handle), as it was before it
        // had a point, which the kernel takes as none.
        const FD_TO_HANDLE: u32 = 0xC010_64C2;
        const IMPORT_SYNC_FILE: u32 = 1;
        let mut request = [
            u32::from(into),
            IMPORT_SYNC_FILE,
            fence.as_raw_fd() as u32,
            0,
        ];
        // SAFETY: the request is the struct the ioctl reads and writes.
        match unsafe { libc::ioctl(self.fd.as_raw_fd(), FD_TO_HANDLE as _, request.as_mut_ptr()) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

impl drm::Device for Card {}
impl ControlDevice for Card {}

/// A timeline a client handed over, as the device knows it.
pub struct Timeline {
    card: Rc<Card>,
    handle: syncobj::Handle,
}

impl Drop for Timeline {
    fn drop(&mut self) {
        let _ = self.card.destroy_syncobj(self.handle);
    }
}

/// A point on a timeline.
#[derive(Clone)]
pub struct TimelinePoint {
    timeline: Rc<Timeline>,
    value: u64,
}

impl TimelinePoint {
    /// Whether it is reached: its fence is there and has signalled.
    pub fn reached(&self) -> bool {
        let Timeline { card, handle } = &*self.timeline;
        // A deadline long past is a look without waiting.
        let wait = card.syncobj_timeline_wait(&[*handle], &[self.value], 0, true, true, false);
        wait.is_ok()
    }

    /// Reaches it once the GPU is done with the frame it may still be
    /// drawing, which may have read the buffer; from here, at once, when
    /// there is none.
    pub fn reach(&self) {
        let Timeline { card, handle } = &*self.timeline;
        let drawing = card.drawing.borrow();
        let reached = match drawing.as_ref().filter(|fence| !readable(fence.as_fd())) {
            Some(fence) => card.reach_after(*handle, self.value, fence.as_fd()),
            None => card.syncobj_timeline_signal(&[*handle], &[self.value]),
        };
        if let Err(err) = reached {
            tracing::warn!("a release point cannot be reached: {err}");
        }
    }
}

/// The two points of a buffer that was committed.
pub struct SyncPoints {
    /// It may be read from once this is reached.
    pub acquire: TimelinePoint,
    /// Reached once it is not read from any more.
    pub release: TimelinePoint,
}

/// What an object of a surface was told since the surface's last commit.
struct Told {
    surface: WlSurface,
    acquire: Option<TimelinePoint>,
    release: Option<TimelinePoint>,
}

pub struct Syncobjs {
    /// The device, where it keeps timelines and can say when a point is
    /// reached.
    card: Option<Rc<Card>>,
    /// Where the kernel says that a point that is waited for is reached:
    /// one for all of them, read by the main loop.
    wakeup: Option<OwnedFd>,
    timelines: ObjectMap<WpLinuxDrmSyncobjTimelineV1, Rc<Timeline>>,
    surfaces: ObjectMap<WpLinuxDrmSyncobjSurfaceV1, Told>,
}

impl Syncobjs {
    /// Looks at whether the renderer's device keeps timelines and can
    /// say when a point on one is reached, which needs Linux 6.6.
    pub fn new(renderer: Option<&Renderer>) -> Self {
        let none = Self {
            card: None,
            wakeup: None,
            timelines: ObjectMap::new(),
            surfaces: ObjectMap::new(),
        };
        let Some(renderer) = renderer else {
            return none;
        };
        let Ok(fd) = renderer.open_device() else {
            return none;
        };
        let card = Card {
            fd,
            drawing: renderer.drawing(),
        };
        let timelines = card.get_driver_capability(DriverCapability::TimelineSyncObj);
        if timelines.unwrap_or(0) == 0 {
            return none;
        }
        let Ok(wakeup) = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK) else {
            return none;
        };
        let tried = card.create_syncobj(true).and_then(|handle| {
            let told = card.syncobj_eventfd(handle, 0, wakeup.as_fd(), false);
            let _ = card.destroy_syncobj(handle);
            told
        });
        if let Err(err) = tried {
            tracing::info!("no explicit synchronisation, the kernel cannot tell of it: {err}");
            return none;
        }
        Self {
            card: Some(Rc::new(card)),
            wakeup: Some(wakeup),
            ..none
        }
    }

    pub fn supported(&self) -> bool {
        self.card.is_some()
    }

    /// What the main loop waits on for points to be reached.
    pub fn wakeup(&self) -> Option<BorrowedFd<'_>> {
        self.wakeup.as_ref().map(AsFd::as_fd)
    }

    /// Has the main loop woken up once a point is reached.
    pub fn wait_for(&self, point: &TimelinePoint) {
        let Some(wakeup) = &self.wakeup else {
            return;
        };
        let Timeline { card, handle } = &*point.timeline;
        if let Err(err) = card.syncobj_eventfd(*handle, point.value, wakeup.as_fd(), false) {
            tracing::warn!("cannot wait for an acquire point: {err}");
        }
    }

    /// Empties what the main loop was woken up by.
    pub fn woken(&self) {
        if let Some(wakeup) = &self.wakeup {
            let _ = rustix::io::read(wakeup, &mut [0; 8]);
        }
    }
}

impl State {
    /// Takes the points a surface's object was told for its commit and
    /// refuses a commit they do not fit: they come with a buffer, both,
    /// and the buffer has to be a dmabuf.
    pub(super) fn take_sync_points(
        &mut self,
        surface: &WlSurface,
        buffer: Option<bool>,
    ) -> wire::Result<Option<SyncPoints>> {
        let Some(object) = self.surfaces[surface].syncobj.clone() else {
            return Ok(None);
        };
        let told = &mut self.syncobjs.surfaces[&object];
        let (acquire, release) = (told.acquire.take(), told.release.take());
        let error = |code, message: &str| Err(object.error(code, message));
        let dmabuf = match buffer {
            Some(dmabuf) => dmabuf,
            None if acquire.is_none() && release.is_none() => return Ok(None),
            None => return error(Error::NoBuffer, "points were set without a buffer"),
        };
        let (acquire, release) = match (acquire, release) {
            _ if !dmabuf => return error(Error::UnsupportedBuffer, "only dmabufs are synced"),
            (None, _) => return error(Error::NoAcquirePoint, "the buffer has no acquire point"),
            (_, None) => return error(Error::NoReleasePoint, "the buffer has no release point"),
            (Some(acquire), Some(release)) => (acquire, release),
        };
        let same = Rc::ptr_eq(&acquire.timeline, &release.timeline);
        if same && acquire.value >= release.value {
            return error(
                Error::ConflictingPoints,
                "the release point is not after the acquire point",
            );
        }
        Ok(Some(SyncPoints { acquire, release }))
    }

    /// The points a surface's object is told are for its own surface,
    /// while that is there.
    fn told_points(&mut self, this: &WpLinuxDrmSyncobjSurfaceV1) -> wire::Result<&mut Told> {
        let told = &mut self.syncobjs.surfaces[this];
        match self.surfaces.contains(&told.surface) {
            true => Ok(told),
            false => Err(this.error(Error::NoSurface, "the surface is gone")),
        }
    }

    fn point(&self, timeline: &WpLinuxDrmSyncobjTimelineV1, high: u32, low: u32) -> TimelinePoint {
        TimelinePoint {
            timeline: self.syncobjs.timelines[timeline].clone(),
            value: u64::from(high) << 32 | u64::from(low),
        }
    }
}

impl Bind<WpLinuxDrmSyncobjManagerV1> for State {}

impl wp_linux_drm_syncobj_manager_v1::Requests for State {
    fn get_surface(
        &mut self,
        this: &WpLinuxDrmSyncobjManagerV1,
        id: WpLinuxDrmSyncobjSurfaceV1,
        surface: WlSurface,
    ) -> wire::Result {
        let data = &mut self.surfaces[&surface];
        if data.syncobj.is_some() {
            let error = wp_linux_drm_syncobj_manager_v1::Error::SurfaceExists;
            return Err(this.error(error, "the surface is synchronised already"));
        }
        data.syncobj = Some(id.clone());
        let (acquire, release) = (None, None);
        let told = Told {
            surface,
            acquire,
            release,
        };
        self.syncobjs.surfaces.insert(&id, told);
        Ok(())
    }

    fn import_timeline(
        &mut self,
        this: &WpLinuxDrmSyncobjManagerV1,
        id: WpLinuxDrmSyncobjTimelineV1,
        fd: OwnedFd,
    ) -> wire::Result {
        let card = self.syncobjs.card.clone();
        let imported = card
            .as_ref()
            .map(|card| card.fd_to_syncobj(fd.as_fd(), false));
        let (Some(card), Some(Ok(handle))) = (card, imported) else {
            let error = wp_linux_drm_syncobj_manager_v1::Error::InvalidTimeline;
            return Err(this.error(error, "the timeline cannot be imported"));
        };
        let timeline = Rc::new(Timeline { card, handle });
        self.syncobjs.timelines.insert(&id, timeline);
        Ok(())
    }
}

impl wp_linux_drm_syncobj_timeline_v1::Requests for State {
    fn destroyed(&mut self, this: &WpLinuxDrmSyncobjTimelineV1) {
        // Points on it that were set live on with what they were set for.
        self.syncobjs.timelines.remove(this);
    }
}

impl wp_linux_drm_syncobj_surface_v1::Requests for State {
    fn set_acquire_point(
        &mut self,
        this: &WpLinuxDrmSyncobjSurfaceV1,
        timeline: WpLinuxDrmSyncobjTimelineV1,
        point_hi: u32,
        point_lo: u32,
    ) -> wire::Result {
        let point = self.point(&timeline, point_hi, point_lo);
        self.told_points(this)?.acquire = Some(point);
        Ok(())
    }

    fn set_release_point(
        &mut self,
        this: &WpLinuxDrmSyncobjSurfaceV1,
        timeline: WpLinuxDrmSyncobjTimelineV1,
        point_hi: u32,
        point_lo: u32,
    ) -> wire::Result {
        let point = self.point(&timeline, point_hi, point_lo);
        self.told_points(this)?.release = Some(point);
        Ok(())
    }

    fn destroyed(&mut self, this: &WpLinuxDrmSyncobjSurfaceV1) {
        // What it was told since the last commit is forgotten; what was
        // committed stays as it is.
        let Some(told) = self.syncobjs.surfaces.remove(this) else {
            return;
        };
        if let Some(surface) = self.surfaces.get_mut(&told.surface) {
            surface.syncobj = None;
        }
    }
}

/// Whether a sync file is readable: what it waits for is done.
fn readable(fence: BorrowedFd<'_>) -> bool {
    let mut fds = [PollFd::new(&fence, PollFlags::IN)];
    let now = Timespec::default();
    poll(&mut fds, Some(&now)).is_ok_and(|ready| ready > 0)
}
