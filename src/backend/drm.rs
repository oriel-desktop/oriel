//! The DRM backend: the outputs are monitors, driven through kernel mode
//! setting, and the input comes from libinput, in [`super::libinput`].
//! The session, and with it the permission to open devices, comes from
//! libseat.
//!
//! Every monitor connected to one graphics card is driven: the first
//! card that has any, trying first the one the configuration names. Monitors come and go while it runs, which the
//! kernel tells of on a socket of its own. Mode setting is atomic, which
//! is in [`super::kms`]; what a monitor can show beyond the ordinary is
//! read from what it says of itself, in [`super::edid`].

use std::cell::RefCell;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::rc::Rc;
use std::time::{Duration, Instant};

use drm::control::{
    Device as ControlDevice, Event as DrmEvent, FbCmd2Flags, Mode, ModeFlags, ModeTypeFlags,
    connector, crtc, framebuffer,
};
use libseat::{Seat, SeatEvent};

use rustix::net::netlink::{self, SocketAddrNetlink};
use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType, bind, recv, socket_with};

use super::kms::Pipeline;
use super::libinput::Inputs;
use super::{BackendEvent, Flip, Frame, Head, Range, edid};
use crate::geometry::{Scale, Size};
use crate::protocol::output::OutputId;
use crate::render::{MOD_INVALID, Renderer, Signal, Target, drm_nodes, is_card};
use crate::settings::Hdr;

/// Front, queued and one to draw into.
const MAX_BUFFERS: usize = 3;
/// How many dots per inch a screen looks best at, by how near it is
/// looked at: a small one, like a laptop's, is nearer than one on a
/// desk, whose diagonal is at least so many inches.
const NEAR_DPI: f64 = 135.0;
const FAR_DPI: f64 = 110.0;
const DESK_INCHES: f64 = 20.0;
/// The fewest logical pixels a guessed scale leaves along the shorter
/// side of a screen, so that windows made for 720p still fit.
const FEWEST_LOGICAL: i32 = 720;
/// The largest scale that is guessed.
const LARGEST_GUESS: f64 = 4.0;

/// How long to wait for the session to become the active one.
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(10);

/// The file descriptors the backend has to be woken up for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Seat,
    Card,
    Input,
    /// Where the kernel says that a monitor came or went.
    Hotplug,
}

/// The DRM device node, as the `drm` crate wants it.
struct Card(OwnedFd);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl ControlDevice for Card {}

struct Scanout {
    target: Target,
    framebuffer: framebuffer::Handle,
}

/// One monitor and what it takes to show something on it.
struct Monitor {
    id: OutputId,
    /// What its connector is called, like `DP-1`.
    name: String,
    connector: connector::Handle,
    crtc: crtc::Handle,
    pipeline: Pipeline,
    /// What the monitor says it is, where it says.
    identity: Option<String>,
    /// The modes it can be driven in, and the one it is.
    modes: Vec<Mode>,
    mode: Mode,
    /// How bright and how dark it gets when it is sent HDR, if it and
    /// the driver are up to that.
    range: Option<Range>,
    /// What it is sent, or, until that was tried, what it is meant to be.
    signal: Signal,
    /// The driver agreed to send it.
    settled: bool,
    scale: Scale,
    buffers: Vec<Scanout>,
    /// The buffer on screen and the one that will be after the next flip.
    front: Option<usize>,
    queued: Option<usize>,
    /// The flip that is on its way shows in the middle of a refresh.
    tearing: bool,
    /// The mode has to be set before the next frame can be shown.
    needs_modeset: bool,
    /// Completed page flips, for the log.
    flips: u64,
    /// It was pulled out, and is kept as the output there is until
    /// another monitor comes: nothing is shown on it.
    gone: bool,
}

pub struct Drm {
    seat: Rc<RefCell<Seat>>,
    /// What the session reported since it was last looked at.
    seat_events: Rc<RefCell<Vec<SeatEvent>>>,
    card: Card,
    pub(super) input: Inputs,
    /// The monitors that are driven. Never none.
    monitors: Vec<Monitor>,
    /// Counts the monitors there ever were, which numbers them.
    made: u32,
    /// Where the kernel tells of monitors that come and go, if it could
    /// be listened to.
    hotplug: Option<OwnedFd>,
    /// The session is ours; while it is not, the devices must be left alone.
    active: bool,
    /// The monitors are to be off: nothing is shown until they are on
    /// again.
    asleep: bool,
}

fn other(what: &str, err: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{what}: {err}"))
}

/// A socket on which the kernel says what happens to devices.
fn uevents() -> io::Result<OwnedFd> {
    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    let kind = Some(netlink::KOBJECT_UEVENT);
    let socket = socket_with(AddressFamily::NETLINK, SocketType::DGRAM, flags, kind)?;
    // The first group is what the kernel itself says.
    bind(&socket, &SocketAddrNetlink::new(0, 1))?;
    Ok(socket)
}

impl Monitor {
    /// Sets a monitor up on a connector that has one, driven by a CRTC.
    fn new(
        card: &Card,
        id: OutputId,
        info: &connector::Info,
        crtc: crtc::Handle,
    ) -> io::Result<Self> {
        let name = connector_name(info);
        let mode = pick_mode(info.modes(), None)
            .ok_or_else(|| io::Error::other("the monitor has no mode"))?;
        let pipeline = Pipeline::new(card, info.handle(), crtc, mode)?;
        // HDR takes a monitor that says it shows it and a driver that
        // can tell the monitor so.
        let said = pipeline.edid(card);
        let identity = said.as_deref().and_then(edid::identity);
        match &identity {
            Some(identity) => tracing::info!("{name} says it is {identity}"),
            None => tracing::info!("{name} does not say which monitor it is"),
        }
        let range = said.and_then(|said| edid::hdr_range(&said));
        match range {
            Some(range) => tracing::info!(
                "{name} takes HDR10, from {} to {} cd/m²",
                range.min,
                range.peak
            ),
            None => tracing::info!("{name} does not say it takes HDR10"),
        }
        if range.is_some() && !pipeline.takes_hdr() {
            tracing::info!("the driver cannot tell {name} of HDR");
        }
        let range = range.filter(|_| pipeline.takes_hdr());
        let (width, height) = mode.size();
        tracing::info!("{name} at {width}x{height}, {} Hz", mode.vrefresh());
        let pixels = Size::new(i32::from(width), i32::from(height));
        let scale = guess_scale(pixels, info.size().unwrap_or((0, 0)));
        tracing::info!("{name} would look best at scale {scale}");
        Ok(Self {
            id,
            name,
            connector: info.handle(),
            crtc,
            pipeline,
            identity,
            modes: info.modes().to_vec(),
            mode,
            range,
            signal: Signal::SDR,
            settled: false,
            scale,
            buffers: Vec::new(),
            front: None,
            queued: None,
            tearing: false,
            needs_modeset: true,
            flips: 0,
            gone: false,
        })
    }

    fn physical_size(&self) -> Size {
        let (width, height) = self.mode.size();
        Size::new(i32::from(width), i32::from(height))
    }

    fn head(&self) -> Head {
        let physical = self.physical_size();
        Head {
            id: self.id,
            name: self.name.clone(),
            description: self.identity.clone().unwrap_or_else(|| self.name.clone()),
            key: self.identity.clone().unwrap_or_else(|| self.name.clone()),
            size: self.scale.logical(physical),
            pixels: physical,
            scale: self.scale,
            refresh: self.mode.vrefresh() as i32 * 1000,
        }
    }

    /// Stops sending it anything, unless a frame is on its way to it.
    fn sleep(&mut self, card: &Card) -> bool {
        if self.queued.is_some() || self.gone {
            return true;
        }
        match self.pipeline.sleep(card) {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!("cannot turn {} off: {err}", self.name);
                false
            }
        }
    }

    /// Has it driven at another rate: the one it has at its size that is
    /// closest to what is asked for, or the one it prefers. The mode is
    /// set anew with the next frame; the buffers are as large as they
    /// were.
    fn set_refresh(&mut self, card: &Card, refresh: Option<u32>) {
        let Some(mode) = pick_mode(&self.modes, refresh).filter(|mode| *mode != self.mode) else {
            return;
        };
        match self.pipeline.set_mode(card, mode) {
            Ok(()) => {
                tracing::info!("{} at {} Hz", self.name, mode.vrefresh());
                self.mode = mode;
                self.needs_modeset = true;
            }
            Err(err) => tracing::warn!("{} stays at its rate: {err}", self.name),
        }
    }

    /// Changes what is asked for as far as HDR goes. Another kind of
    /// signal takes other buffers and setting the mode anew, which the
    /// driver may still refuse; plain white being brighter or darker
    /// takes neither.
    fn set_hdr(&mut self, card: &Card, hdr: &Hdr) {
        let wanted = super::signal(hdr, self.range);
        let buffers = self.buffers.iter_mut().map(|buffer| &mut buffer.target);
        if !super::retarget(self.signal, wanted, buffers) {
            self.drop_buffers(card);
            self.needs_modeset = true;
            self.settled = false;
        }
        self.signal = wanted;
    }

    /// A buffer that is neither on screen nor about to be.
    fn free_buffer(&mut self, card: &Card, renderer: &mut Renderer) -> Option<usize> {
        let busy = |index: &usize| Some(*index) == self.front || Some(*index) == self.queued;
        if let Some(index) = (0..self.buffers.len()).find(|index| !busy(index)) {
            return Some(index);
        }
        if self.buffers.len() >= MAX_BUFFERS {
            return None;
        }
        let target = match renderer.create_scanout_target(self.physical_size(), self.signal) {
            Ok(target) => target,
            Err(err) => {
                tracing::error!("cannot allocate an output buffer: {err}");
                return None;
            }
        };
        // The layout comes with the buffer.
        let flags = match target.modifier {
            MOD_INVALID => FbCmd2Flags::empty(),
            _ => FbCmd2Flags::MODIFIERS,
        };
        let framebuffer = match card.add_planar_framebuffer(&target.bo, flags) {
            Ok(framebuffer) => framebuffer,
            Err(err) => {
                tracing::error!("cannot make a framebuffer of the output buffer: {err}");
                return None;
            }
        };
        self.buffers.push(Scanout {
            target,
            framebuffer,
        });
        Some(self.buffers.len() - 1)
    }

    fn present(&mut self, card: &Card, renderer: &mut Renderer, frame: &Frame<'_>) -> bool {
        if !self.settled {
            self.settle(card, renderer);
        }
        let Some(index) = self.free_buffer(card, renderer) else {
            return false;
        };
        let buffer = &self.buffers[index];
        frame.draw(renderer, &buffer.target);
        // Where the driver can wait for the GPU, it does, and the
        // compositor goes on meanwhile. Setting the mode, or a frame that
        // may tear, waits here: the one blocks, and the other is to be
        // shown at once.
        let fence = match self.needs_modeset || frame.tear || !self.pipeline.fences() {
            true => {
                renderer.finish();
                None
            }
            false => renderer.fence(),
        };
        if self.needs_modeset {
            let color = &self.signal.color;
            let set = self.pipeline.set(card, buffer.framebuffer, color, false);
            if let Err(err) = set {
                tracing::error!("cannot set the mode of {}: {err}", self.name);
                return false;
            }
            // Setting the mode shows the buffer at once, without an event.
            tracing::debug!("mode of {} set, first frame shown", self.name);
            self.needs_modeset = false;
            self.front = Some(index);
            return true;
        }
        match self.flip(card, index, frame.tear, fence) {
            Ok(()) => true,
            Err(err) => {
                tracing::error!("cannot show the frame on {}: {err}", self.name);
                false
            }
        }
    }

    /// Finds out what the driver agrees to send: what the monitor is
    /// meant to be sent, or else what every monitor takes. Asking takes a
    /// buffer of the kind, which is kept for the frames to come.
    fn settle(&mut self, card: &Card, renderer: &mut Renderer) {
        self.settled = true;
        for signal in [self.signal, Signal::SDR] {
            self.signal = signal;
            let Some(index) = self.free_buffer(card, renderer) else {
                continue;
            };
            let buffer = self.buffers[index].framebuffer;
            match self.pipeline.set(card, buffer, &signal.color, true) {
                Ok(()) => return,
                Err(err) => tracing::warn!("the driver will not send {signal:?}: {err}"),
            }
            self.drop_buffers(card);
        }
    }

    fn drop_buffers(&mut self, card: &Card) {
        for buffer in self.buffers.drain(..) {
            let _ = card.destroy_framebuffer(buffer.framebuffer);
        }
        (self.front, self.queued) = (None, None);
    }

    fn flip(
        &mut self,
        card: &Card,
        index: usize,
        tear: bool,
        fence: Option<OwnedFd>,
    ) -> io::Result<()> {
        let framebuffer = self.buffers[index].framebuffer;
        let handed = fence.as_ref().map(AsFd::as_fd);
        self.tearing = self.pipeline.flip(card, framebuffer, tear, handed)?;
        self.queued = Some(index);
        Ok(())
    }

    /// Lets go of the monitor for good. What is on it stays there, where
    /// the kernel can leave it, until whoever takes over shows something
    /// else: no black between this session and the next.
    fn release(&mut self, card: &Card) {
        self.pipeline.release(card);
        for index in [self.front, self.queued].into_iter().flatten() {
            // Destroying it after that finds nothing to take away.
            let _ = close_framebuffer(card, self.buffers[index].framebuffer);
        }
        self.drop_buffers(card);
    }
}

impl Drm {
    /// Takes over the session, finds the monitors, on the card `wanted`
    /// names if it has any ([`crate::config::Gpu`]), and gets the input
    /// devices. Also returns the DRM device for the renderer to work on.
    /// Each monitor is as it prefers to be until it is told what is
    /// decided for it, which is before anything is shown on it.
    pub fn open(wanted: Option<&str>) -> io::Result<(Self, File)> {
        let seat_events = Rc::new(RefCell::new(Vec::new()));
        let events = seat_events.clone();
        let seat = Seat::open(move |_, event| events.borrow_mut().push(event))
            .map_err(|err| other("cannot open a session (run from a text console)", err))?;
        let seat = Rc::new(RefCell::new(seat));
        // The session is announced as enabled once it really is ours. When
        // it is not in the foreground yet, it is announced as disabled
        // first, which has to be acknowledged like any other time.
        let deadline = Instant::now() + ACTIVATION_TIMEOUT;
        let mut enabled = false;
        while !enabled {
            if Instant::now() > deadline {
                return Err(io::Error::other("the session did not become active"));
            }
            let dispatched = seat.borrow_mut().dispatch(100);
            dispatched.map_err(|err| other("session", err))?;
            let events: Vec<SeatEvent> = seat_events.borrow_mut().drain(..).collect();
            for event in events {
                match event {
                    SeatEvent::Enable => enabled = true,
                    SeatEvent::Disable => {
                        enabled = false;
                        let disabled = seat.borrow_mut().disable();
                        disabled.map_err(|err| other("session", err))?;
                    }
                }
            }
        }
        seat_events.borrow_mut().clear();

        let card = find_card(&seat, wanted)?;
        let render_device = File::from(card.0.try_clone()?);
        let input = Inputs::open(&seat)?;
        let hotplug = uevents()
            .inspect_err(|err| tracing::warn!("monitors that come later go unnoticed: {err}"))
            .ok();
        let mut drm = Self {
            seat,
            seat_events,
            card,
            input,
            monitors: Vec::new(),
            made: 0,
            hotplug,
            active: true,
            asleep: false,
        };
        drm.scan();
        if drm.monitors.is_empty() {
            return Err(io::Error::other("no monitor could be set up"));
        }
        Ok((drm, render_device))
    }

    /// The outputs there are.
    pub fn heads(&self) -> Vec<Head> {
        self.monitors.iter().map(Monitor::head).collect()
    }

    fn monitor(&self, id: OutputId) -> Option<&Monitor> {
        self.monitors.iter().find(|monitor| monitor.id == id)
    }

    /// Looks at which connectors have a monitor now, and takes up those
    /// that are new and lets go of those that are gone. The last monitor
    /// is kept as an output when it goes, for a desktop to be somewhere,
    /// until another comes.
    fn scan(&mut self) -> Vec<BackendEvent> {
        let mut out = Vec::new();
        let Ok(resources) = self.card.resource_handles() else {
            return out;
        };
        let connected: Vec<connector::Info> = resources
            .connectors()
            .iter()
            .filter_map(|&handle| self.card.get_connector(handle, true).ok())
            .filter(|info| info.state() == connector::State::Connected && !info.modes().is_empty())
            .collect();
        let there = |monitor: &Monitor| {
            connected
                .iter()
                .any(|info| info.handle() == monitor.connector)
        };
        for monitor in &mut self.monitors {
            if !monitor.gone && !there(monitor) {
                tracing::info!("{} was pulled out", monitor.name);
                monitor.release(&self.card);
                monitor.gone = true;
            }
        }
        for info in &connected {
            // What comes back to a connector may be another monitor than
            // left it: it is set up as one that is new.
            let driven = |monitor: &Monitor| !monitor.gone && monitor.connector == info.handle();
            if self.monitors.iter().any(driven) {
                continue;
            }
            // Any CRTC one of the connector's encoders can use will do,
            // as long as no other monitor has it.
            let taken =
                |crtc: &crtc::Handle| self.monitors.iter().any(|m| !m.gone && m.crtc == *crtc);
            let encoders = info.encoders().iter();
            let crtc = encoders
                .filter_map(|&encoder| self.card.get_encoder(encoder).ok())
                .flat_map(|encoder| resources.filter_crtcs(encoder.possible_crtcs()))
                .find(|crtc| !taken(crtc));
            let Some(crtc) = crtc else {
                tracing::warn!("nothing is left to drive {} with", connector_name(info));
                continue;
            };
            let id = OutputId(self.made + 1);
            match Monitor::new(&self.card, id, info, crtc) {
                Ok(mut monitor) => {
                    // Two that say they are the same monitor are told
                    // apart by where they are plugged in.
                    let same = |other: &Monitor| !other.gone && other.identity == monitor.identity;
                    if self.monitors.iter().any(same) {
                        monitor.identity = None;
                    }
                    self.made += 1;
                    out.push(BackendEvent::Added(monitor.head()));
                    self.monitors.push(monitor);
                }
                Err(err) => tracing::warn!("cannot set up {}: {err}", connector_name(info)),
            }
        }
        // One that is gone is kept only while there is no other.
        if self.monitors.iter().any(|monitor| !monitor.gone) {
            let (gone, kept): (Vec<Monitor>, Vec<Monitor>) = std::mem::take(&mut self.monitors)
                .into_iter()
                .partition(|monitor| monitor.gone);
            self.monitors = kept;
            out.extend(gone.iter().map(|monitor| BackendEvent::Removed(monitor.id)));
        }
        out
    }

    /// The sources there are to wait on.
    pub fn sources(&self) -> Vec<Source> {
        let hotplug = self.hotplug.as_ref().map(|_| Source::Hotplug);
        [
            Some(Source::Seat),
            Some(Source::Card),
            Some(Source::Input),
            hotplug,
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// A descriptor to wait on for a source.
    pub fn watch(&self, source: Source) -> io::Result<OwnedFd> {
        match source {
            Source::Seat => {
                let mut seat = self.seat.borrow_mut();
                let fd = seat.get_fd().map_err(|err| other("session", err))?;
                fd.try_clone_to_owned()
            }
            Source::Card => self.card.0.try_clone(),
            Source::Input => self.input.as_fd().try_clone_to_owned(),
            Source::Hotplug => match &self.hotplug {
                Some(socket) => socket.try_clone(),
                None => Err(io::Error::other("the kernel is not listened to")),
            },
        }
    }

    pub fn ready(&self, id: OutputId) -> bool {
        let free = |monitor: &Monitor| monitor.queued.is_none() && !monitor.gone;
        self.active && !self.asleep && self.monitor(id).is_some_and(free)
    }

    /// Turns the monitors off, or on again. Off, no frame is taken; on
    /// again, the modes are set anew with the next frames.
    pub fn set_power(&mut self, on: bool) {
        if on != self.asleep {
            return;
        }
        self.asleep = !on;
        match on {
            true => self
                .monitors
                .iter_mut()
                .for_each(|m| m.needs_modeset = true),
            false => self.sleep(),
        }
    }

    /// Turns the monitors off if they are to be and can be now: the
    /// session is ours, and for each, no frame is on its way to it.
    fn sleep(&mut self) {
        if !self.asleep || !self.active {
            return;
        }
        let card = &self.card;
        // One that will not go off keeps all of them on, showing what
        // is drawn, which is black.
        if !self.monitors.iter_mut().all(|monitor| monitor.sleep(card)) {
            self.asleep = false;
        }
    }

    /// What a monitor is sent.
    pub fn signal(&self, id: OutputId) -> Signal {
        self.monitor(id)
            .map_or(Signal::SDR, |monitor| monitor.signal)
    }

    /// Whether a monitor would be sent HDR if that were asked for.
    pub fn takes_hdr(&self, id: OutputId) -> bool {
        self.monitor(id)
            .is_some_and(|monitor| monitor.range.is_some())
    }

    /// Changes how often a monitor shows a new picture. Returns what it
    /// is after that, in mHz.
    pub fn set_refresh(&mut self, id: OutputId, refresh: Option<u32>) -> Option<i32> {
        let card = &self.card;
        let monitor = self.monitors.iter_mut().find(|monitor| monitor.id == id)?;
        monitor.set_refresh(card, refresh);
        Some(monitor.head().refresh)
    }

    /// The rates a monitor has at its size, in Hz, the lowest first.
    pub fn rates(&self, id: OutputId) -> Vec<u32> {
        let Some(monitor) = self.monitor(id) else {
            return Vec::new();
        };
        let mut rates: Vec<u32> = choice(&monitor.modes).map(|mode| mode.vrefresh()).collect();
        rates.sort_unstable();
        rates.dedup();
        rates
    }

    /// A monitor has another scale: what points at a place on it points
    /// at another in logical pixels.
    pub fn set_scale(&mut self, id: OutputId, scale: Scale) {
        if let Some(monitor) = self.monitors.iter_mut().find(|monitor| monitor.id == id) {
            monitor.scale = scale;
        }
    }

    /// Changes what is asked of a monitor as far as HDR goes.
    pub fn set_hdr(&mut self, id: OutputId, hdr: &Hdr) {
        let card = &self.card;
        if let Some(monitor) = self.monitors.iter_mut().find(|monitor| monitor.id == id) {
            monitor.set_hdr(card, hdr);
        }
    }

    /// How many values each of red, green and blue has in a monitor's
    /// gamma table, if it can have one.
    pub fn gamma_size(&self, id: OutputId) -> Option<u32> {
        self.monitor(id)?.pipeline.gamma_size()
    }

    /// Gives a monitor another gamma table, or none, from its next frame
    /// on. Returns whether the driver takes it; while the session is not
    /// ours, that is found out when it is again.
    pub fn set_gamma(&mut self, id: OutputId, table: Option<&[u16]>) -> bool {
        let (card, active) = (&self.card, self.active);
        let Some(monitor) = self.monitors.iter_mut().find(|monitor| monitor.id == id) else {
            return false;
        };
        match monitor.pipeline.set_gamma(card, table, active) {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!("{} will not take the gamma table: {err}", monitor.name);
                false
            }
        }
    }

    /// Handles what a descriptor became readable for.
    pub fn dispatch(&mut self, source: Source) -> Vec<BackendEvent> {
        let mut out = Vec::new();
        match source {
            Source::Seat => self.dispatch_seat(&mut out),
            Source::Card => self.dispatch_card(&mut out),
            Source::Input => self.dispatch_input(&mut out),
            Source::Hotplug => self.dispatch_hotplug(&mut out),
        }
        out
    }

    fn dispatch_seat(&mut self, out: &mut Vec<BackendEvent>) {
        if let Err(err) = self.seat.borrow_mut().dispatch(0) {
            tracing::error!("session: {err}");
            out.push(BackendEvent::Close);
            return;
        }
        let events: Vec<SeatEvent> = self.seat_events.borrow_mut().drain(..).collect();
        for event in events {
            match event {
                SeatEvent::Disable => {
                    // Another session is taking over the screens and the
                    // input devices: let go of both, then say so.
                    tracing::info!("session paused");
                    self.active = false;
                    for monitor in &mut self.monitors {
                        monitor.queued = None;
                        monitor.pipeline.release(&self.card);
                    }
                    self.input.suspend();
                    if let Err(err) = self.seat.borrow_mut().disable() {
                        tracing::error!("cannot release the session: {err}");
                    }
                }
                SeatEvent::Enable => {
                    tracing::info!("session resumed");
                    self.active = true;
                    for monitor in &mut self.monitors {
                        monitor.needs_modeset = true;
                    }
                    self.input.resume();
                    // Monitors may have come and gone meanwhile.
                    out.extend(self.scan());
                    // Whatever is in the buffers, the screens show none of it.
                    out.push(BackendEvent::Redraw);
                    self.sleep();
                }
            }
        }
    }

    fn dispatch_card(&mut self, out: &mut Vec<BackendEvent>) {
        let events = match self.card.receive_events() {
            Ok(events) => events,
            Err(err) => {
                tracing::error!("reading DRM events: {err}");
                return;
            }
        };
        for event in events {
            let DrmEvent::PageFlip(flip) = event else {
                continue;
            };
            let flipped = |monitor: &&mut Monitor| monitor.crtc == flip.crtc;
            let Some(monitor) = self.monitors.iter_mut().find(flipped) else {
                continue;
            };
            if let Some(shown) = monitor.queued.take() {
                monitor.front = Some(shown);
                monitor.flips += 1;
                if monitor.flips.is_power_of_two() {
                    tracing::debug!("{}: {} page flips completed", monitor.name, monitor.flips);
                }
                // What the event calls a duration is the time of the flip.
                let flip = Flip {
                    time: flip.duration,
                    sequence: u64::from(flip.frame),
                    vsync: !monitor.tearing,
                };
                out.push(BackendEvent::Frame(monitor.id, Some(flip)));
            }
        }
        // It waited for the frames that were on their way.
        self.sleep();
    }

    /// The kernel said something about some device: if it is about a
    /// monitor, the monitors are looked at again.
    fn dispatch_hotplug(&mut self, out: &mut Vec<BackendEvent>) {
        let Some(socket) = &self.hotplug else {
            return;
        };
        let mut about_monitors = false;
        let mut said = [0u8; 4096];
        while let Ok((length, _)) = recv(socket, &mut said[..], RecvFlags::empty()) {
            // Lines that end in a zero byte, among them what kind of
            // device it is about.
            let mut lines = said[..length].split(|&byte| byte == 0);
            about_monitors |= lines.any(|line| line == b"SUBSYSTEM=drm");
        }
        if about_monitors && self.active {
            out.extend(self.scan());
        }
    }

    fn dispatch_input(&mut self, out: &mut Vec<BackendEvent>) {
        // What points at a place on a screen points at the first one.
        let first = self.monitors[0].head();
        // A touch screen is the panel that is built in, where there is
        // one: nothing says which monitor it lies on.
        let built_in = |monitor: &&Monitor| {
            let panels = ["eDP", "LVDS", "DSI"];
            panels.iter().any(|panel| monitor.name.starts_with(panel))
        };
        let touched = self.monitors.iter().find(built_in);
        let touched = touched.map_or_else(|| first.clone(), Monitor::head);
        self.input.dispatch(&first, &touched, out);
    }

    pub fn present(&mut self, id: OutputId, renderer: &mut Renderer, frame: &Frame<'_>) -> bool {
        if !self.ready(id) {
            return false;
        }
        let card = &self.card;
        let monitor = self.monitors.iter_mut().find(|monitor| monitor.id == id);
        monitor.is_some_and(|monitor| monitor.present(card, renderer, frame))
    }

    /// Waits for the next refresh of a monitor by flipping to the buffer
    /// already shown.
    pub fn pace(&mut self, id: OutputId) {
        if !self.ready(id) {
            return;
        }
        let card = &self.card;
        let monitor = self.monitors.iter_mut().find(|monitor| monitor.id == id);
        if let Some(monitor) = monitor
            && let Some(front) = monitor.front
        {
            let _ = monitor.flip(card, front, false, None);
        }
    }

    /// Asks the session to switch to another virtual terminal.
    pub fn switch_vt(&mut self, vt: i32) {
        if let Err(err) = self.seat.borrow_mut().switch_session(vt) {
            tracing::warn!("cannot switch to VT {vt}: {err}");
        }
    }
}

impl Drop for Drm {
    fn drop(&mut self) {
        for monitor in &mut self.monitors {
            monitor.release(&self.card);
        }
    }
}

/// Lets go of a framebuffer without taking it off the screen, as
/// destroying it would: `DRM_IOCTL_MODE_CLOSEFB`, which kernels before
/// 6.8 do not know.
fn close_framebuffer(card: &Card, framebuffer: framebuffer::Handle) -> io::Result<()> {
    // _IOWR('d', 0xD0, struct drm_mode_closefb { __u32 fb_id, pad; })
    const CLOSEFB: u32 = 0xC008_64D0;
    let mut request = [u32::from(framebuffer), 0];
    let fd = card.as_fd().as_raw_fd();
    // SAFETY: the request is the struct the ioctl reads and writes.
    match unsafe { libc::ioctl(fd, CLOSEFB as _, request.as_mut_ptr()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// What a connector is called, as the kernel and every other compositor
/// call it.
fn connector_name(info: &connector::Info) -> String {
    format!("{}-{}", info.interface().as_str(), info.interface_id())
}

/// The scale a monitor has until something else is decided for it:
/// the one in quarters that brings it nearest to the dots per inch it
/// looks best at, but never so large that fewer than
/// [`FEWEST_LOGICAL`] logical pixels are left along its shorter side.
/// The dots per inch are measured along the diagonal, which is the same
/// whichever way round the monitor gives its size. One that does not
/// say how large it is, or only says its shape, has 1.
fn guess_scale(pixels: Size, (width, height): (u32, u32)) -> Scale {
    // What EDID has room for in place of a size, to give a shape: 16:9
    // or 16:10, in centimetres or millimetres.
    const SHAPES: [(u32, u32); 4] = [(16, 9), (16, 10), (160, 90), (160, 100)];
    if width == 0 || height == 0 || SHAPES.contains(&(width, height)) {
        return Scale::ONE;
    }
    let inches = f64::from(width).hypot(f64::from(height)) / 25.4;
    let dots = f64::from(pixels.w).hypot(f64::from(pixels.h));
    let best = if inches < DESK_INCHES {
        NEAR_DPI
    } else {
        FAR_DPI
    };
    let wanted = (dots / inches / best).clamp(1.0, LARGEST_GUESS);
    let shorter = f64::from(pixels.w.min(pixels.h));
    let largest = (shorter / f64::from(FEWEST_LOGICAL)).max(1.0);
    let mut quarters = (wanted * 4.0).round();
    while quarters > 4.0 && quarters / 4.0 > largest {
        quarters -= 1.0;
    }
    Scale::nearest(quarters / 4.0)
}

/// Which of the rates there are comes closest to the one asked for: of
/// two as close, the earlier.
fn closest(rates: impl IntoIterator<Item = u32>, wanted: u32) -> Option<usize> {
    let rates = rates.into_iter().enumerate();
    let (index, _) = rates.min_by_key(|(_, rate)| rate.abs_diff(wanted))?;
    Some(index)
}

/// The modes there are to choose from: the one the monitor prefers
/// first, then all that are as large. A mode that shows half the lines
/// at a time is no choice.
fn choice(modes: &[Mode]) -> impl Iterator<Item = &Mode> {
    let preferred = |mode: &&Mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED);
    let native = modes.iter().find(preferred).or(modes.first());
    let whole = |mode: &&Mode| !mode.flags().contains(ModeFlags::INTERLACE);
    let sized = move |mode: &&Mode| native.is_some_and(|native| mode.size() == native.size());
    native
        .into_iter()
        .chain(modes.iter().filter(sized).filter(whole))
}

/// The mode a monitor is driven in: the one it prefers, or, where a rate
/// is asked for, the one of that size that comes closest to the rate.
/// The preferred one is the one of two as close.
fn pick_mode(modes: &[Mode], refresh: Option<u32>) -> Option<Mode> {
    let choice: Vec<&Mode> = choice(modes).collect();
    let index = match refresh {
        Some(refresh) => closest(choice.iter().map(|mode| mode.vrefresh()), refresh)?,
        None => 0,
    };
    choice.get(index).copied().copied()
}

/// Looks through the DRM devices for one that has a monitor connected,
/// the card `wanted` names first.
fn find_card(seat: &Rc<RefCell<Seat>>, wanted: Option<&str>) -> io::Result<Card> {
    for node in drm_nodes("card", wanted)? {
        let device = match seat.borrow_mut().open_device(&node) {
            Ok(device) => device,
            Err(err) => {
                tracing::warn!("cannot open {}: {err}", node.display());
                continue;
            }
        };
        // The session's own descriptor is never closed: it lives as long
        // as the session does.
        let card = Card(device.as_fd().try_clone_to_owned()?);
        let Ok(resources) = card.resource_handles() else {
            continue;
        };
        let connectors = resources.connectors().iter();
        let mut connectors =
            connectors.filter_map(|&handle| card.get_connector(handle, false).ok());
        if connectors.any(|info| info.state() == connector::State::Connected) {
            if let Some(wanted) = wanted.filter(|wanted| !is_card(&node, wanted)) {
                tracing::warn!("`{wanted}` has no monitor connected");
            }
            tracing::info!("driving the monitors of {}", node.display());
            return Ok(card);
        }
    }
    Err(io::Error::other("no connected monitor found"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_monitor_is_guessed_a_scale_by_how_dense_and_how_large_it_is() {
        let guess = |w, h, mm| guess_scale(Size::new(w, h), mm).to_string();
        // Laptops, looked at from near.
        assert_eq!(guess(1920, 1080, (344, 194)), "1"); // 15.6"
        assert_eq!(guess(1920, 1080, (294, 165)), "1.25"); // 13.3"
        assert_eq!(guess(2256, 1504, (285, 190)), "1.5"); // 13.5"
        assert_eq!(guess(2560, 1600, (286, 179)), "1.75"); // 13.3"
        assert_eq!(guess(3840, 2160, (344, 194)), "2"); // 15.6"
        // Monitors on a desk, from further away.
        assert_eq!(guess(1920, 1080, (531, 299)), "1"); // 24"
        assert_eq!(guess(2560, 1440, (597, 336)), "1"); // 27"
        assert_eq!(guess(3840, 2160, (697, 392)), "1.25"); // 32"
        assert_eq!(guess(3840, 2160, (597, 336)), "1.5"); // 27"
        assert_eq!(guess(5120, 2880, (597, 336)), "2"); // 27"
        // Turned, it says its size the other way round or not at all.
        assert_eq!(guess(1600, 2560, (286, 179)), "1.75");
        // Never fewer than 720 logical pixels down the shorter side.
        assert_eq!(guess(1280, 800, (135, 85)), "1");
        assert_eq!(guess(1920, 1200, (135, 85)), "1.5");
        // A monitor that does not say how large it is, or only says its
        // shape, is not guessed at.
        assert_eq!(guess(3840, 2160, (0, 0)), "1");
        assert_eq!(guess(3840, 2160, (160, 90)), "1");
        assert_eq!(guess(3840, 2160, (16, 9)), "1");
    }

    #[test]
    fn the_rate_asked_for_is_met_as_closely_as_the_monitor_can() {
        let rates = [60, 144, 120, 60, 50];
        assert_eq!(closest(rates, 144), Some(1));
        // One it has not: the nearest, whichever side that is on.
        assert_eq!(closest(rates, 165), Some(1));
        assert_eq!(closest(rates, 100), Some(2));
        assert_eq!(closest(rates, 30), Some(4));
        // Of two as close, and of two the same, the earlier.
        assert_eq!(closest(rates, 55), Some(0));
        assert_eq!(closest(rates, 60), Some(0));
        assert_eq!(closest([], 60), None);
    }
}
