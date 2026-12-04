//! The nested backend: each output is a window on another Wayland
//! compositor, which is also where the input comes from.
//!
//! It talks to the host with the client side of this project's own
//! protocol code. Frames are rendered into GBM buffers and handed over as
//! dmabufs.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::rc::Rc;

use protocols::color_management_v1::client::{
    Event as ColorEvent, WpColorManagementSurfaceFeedbackV1, WpColorManagerV1,
    WpImageDescriptionV1, wp_color_management_surface_feedback_v1 as color_feedback,
    wp_color_manager_v1 as color_manager, wp_image_description_info_v1 as color_info,
    wp_image_description_v1 as image_description,
};
use protocols::color_management_v1::wp_color_manager_v1::{
    Feature, Primaries, RenderIntent, TransferFunction,
};
use protocols::linux_dmabuf::client::{
    Event as DmabufEvent, ZwpLinuxDmabufV1, zwp_linux_dmabuf_v1 as dmabuf,
};
use protocols::linux_dmabuf::zwp_linux_buffer_params_v1::Flags;
use protocols::wayland::client::{
    Event as WaylandEvent, WlBuffer, WlCallback, WlCompositor, WlKeyboard, WlOutput, WlPointer,
    WlSeat, WlSurface, wl_callback, wl_keyboard, wl_output, wl_pointer, wl_surface,
};
use protocols::wayland::wl_keyboard::KeyState;
use protocols::wayland::wl_pointer::{Axis, AxisSource, ButtonState};
use protocols::xdg_decoration::client::{ZxdgDecorationManagerV1, ZxdgToplevelDecorationV1};
use protocols::xdg_decoration::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use protocols::xdg_shell::client::{
    Event as XdgEvent, XdgSurface, XdgToplevel, XdgWmBase, xdg_surface, xdg_toplevel, xdg_wm_base,
};
use wire::{Connection, ConnectionError, Globals, RawEvent};

use super::{BackendEvent, Frame, Head, NESTED_OUTPUT, Scroll, ScrollSource};
use crate::geometry::{Scale, Size};
use crate::protocol::output::OutputId;
use crate::render::{Renderer, Signal, Target, format};
use crate::settings::Settings;

/// Buffers cycle between this side and the host; three is enough for one
/// on screen, one waiting and one being drawn.
const MAX_BUFFERS: usize = 3;

/// What the host says of colours: what it can be told, and what it would
/// best be given.
#[derive(Default)]
struct HostColors {
    features: Vec<Feature>,
    curves: Vec<TransferFunction>,
    primaries: Vec<Primaries>,
    /// The descriptions the host has made so far.
    ready: Vec<WpImageDescriptionV1>,
    /// Of what it would best be given: how bright plain white is, and how
    /// dark and how bright it gets, the darkest in ten-thousandths of a
    /// candela per square metre.
    white: Option<u32>,
    range: Option<(u32, u32)>,
}

struct HostBuffer {
    target: Target,
    buffer: WlBuffer,
    /// The host may still be reading from it.
    busy: bool,
}

/// One output: a window on the host.
struct Window {
    id: OutputId,
    surface: WlSurface,
    xdg_surface: XdgSurface,
    toplevel: XdgToplevel,
    /// Whose title bar it is, where the host lets that be agreed on.
    decoration: Option<ZxdgToplevelDecorationV1>,
    /// The size the host asked for and the size in use, in the host's
    /// logical pixels.
    size: Size,
    wanted: Size,
    /// The buffer scale the host wants and the one in use.
    scale: i32,
    wanted_scale: i32,
    /// The host told the scale directly, which beats working it out from
    /// the outputs the window is on.
    scale_is_preferred: bool,
    /// The host's outputs the window is on.
    entered: Vec<WlOutput>,
    buffers: Vec<HostBuffer>,
    /// The host has not shown the last frame yet.
    frame: Option<WlCallback>,
    configured: bool,
    /// Through this the host says when it would best be given something
    /// else than it was.
    feedback: Option<WpColorManagementSurfaceFeedbackV1>,
    /// What the host is handed.
    signal: Signal,
}

impl Window {
    fn head(&self) -> Head {
        Head::of(
            NESTED_OUTPUT,
            self.id.0,
            self.size,
            Scale::whole(self.scale),
        )
    }

    fn close(&self) {
        for held in &self.buffers {
            held.buffer.destroy();
        }
        // The decoration goes first, as the protocol has it.
        if let Some(decoration) = &self.decoration {
            decoration.destroy();
        }
        self.toplevel.destroy();
        self.xdg_surface.destroy();
        self.surface.destroy();
    }
}

pub struct Nested {
    conn: Connection,
    stream: Rc<UnixStream>,
    dmabuf: ZwpLinuxDmabufV1,
    wm_base: XdgWmBase,
    seat: Option<WlSeat>,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    /// The outputs there are, each a window. Never none.
    windows: Vec<Window>,
    /// The window the pointer is in.
    pointed: Option<OutputId>,
    /// The host's outputs with their scales.
    outputs: Vec<(WlOutput, i32)>,
    /// The scroll the host is in the middle of telling: it comes in
    /// pieces, and is whole when the host says so.
    scroll: Option<Scroll>,
    /// The pixel formats the host takes buffers in.
    formats: Vec<u32>,
    colors: HostColors,
}

fn other(err: impl std::fmt::Display) -> io::Error {
    io::Error::other(err.to_string())
}

impl Nested {
    /// Connects to the compositor named by `WAYLAND_DISPLAY` and opens
    /// so many windows on it, each an output. What is decided of HDR
    /// for an output when it starts is asked of the host for its window.
    pub fn connect(size: Size, count: u32, settings: &Settings) -> io::Result<Self> {
        let stream = Rc::new(wire::connect()?);
        let conn = Connection::new();
        // The globals arrive first; everything is bound in one go after.
        let globals = Globals::fetch(&conn, stream.as_ref())?;
        let compositor: WlCompositor = globals
            .bind(4..=6)
            .ok_or(other("the host has no wl_compositor of version 4"))?;
        // Version 2 is the one that reports the scale.
        let outputs = globals.bind_all::<WlOutput>(2..=2);
        let outputs = outputs.into_iter().map(|(_, output)| (output, 1)).collect();
        let wm_base: XdgWmBase = globals
            .bind(1..=2)
            .ok_or(other("the host has no xdg_wm_base"))?;
        let dmabuf: ZwpLinuxDmabufV1 = globals
            .bind(1..=3)
            .ok_or(other("the host has no linux-dmabuf"))?;
        let seat: Option<WlSeat> = globals.bind(1..=8);
        let decorations: Option<ZxdgDecorationManagerV1> = globals.bind(1..=1);
        let colors: Option<WpColorManagerV1> = globals.bind(1..=1);

        let mut windows = Vec::new();
        for number in 1..=count.max(1) {
            let surface = compositor.create_surface();
            let xdg_surface = wm_base.get_xdg_surface(&surface);
            let toplevel = xdg_surface.get_toplevel();
            let head = Head::of(NESTED_OUTPUT, number, size, Scale::ONE);
            toplevel.set_title(&format!("oriel: {}", head.name));
            toplevel.set_app_id("oriel");
            // Where the host can draw a title bar, let it.
            let decoration = decorations.as_ref().map(|decorations| {
                let decoration = decorations.get_toplevel_decoration(&toplevel);
                decoration.set_mode(DecorationMode::ServerSide);
                decoration
            });
            surface.commit();
            windows.push(Window {
                id: head.id,
                surface,
                xdg_surface,
                toplevel,
                decoration,
                size,
                wanted: size,
                scale: 1,
                wanted_scale: 1,
                scale_is_preferred: false,
                entered: Vec::new(),
                buffers: Vec::new(),
                frame: None,
                configured: false,
                feedback: None,
                signal: Signal::SDR,
            });
        }
        let mut nested = Self {
            pointer: seat.as_ref().map(|seat| seat.get_pointer()),
            keyboard: seat.as_ref().map(|seat| seat.get_keyboard()),
            conn,
            stream,
            dmabuf,
            wm_base,
            seat,
            windows,
            pointed: None,
            outputs,
            scroll: None,
            formats: Vec::new(),
            colors: HostColors::default(),
        };
        // A window may not be drawn before its first configure.
        nested.roundtrip()?;
        for index in 0..nested.windows.len() {
            let window = &mut nested.windows[index];
            (window.size, window.scale) = (window.wanted, window.wanted_scale);
            let head = window.head();
            let hdr = settings.of(&head.key, &head.name).hdr;
            if let Some(colors) = colors.as_ref().filter(|_| hdr.enabled) {
                nested.settle_colors(index, colors)?;
            }
        }
        Ok(nested)
    }

    /// Waits until the host has answered everything said so far. Only
    /// while starting up, when nothing else runs.
    fn roundtrip(&mut self) -> io::Result<()> {
        let (conn, stream) = (self.conn.clone(), self.stream.clone());
        let mut early = Vec::new();
        conn.roundtrip(stream.as_ref(), |raw| {
            self.handle(decode(&raw)?, &mut early);
            Ok(())
        })
    }

    /// Sees whether the host shows anything brighter than plain white
    /// and can be handed HDR10; if so, tells it that this is what one of
    /// the windows holds from now on. Like the scale, how bright plain
    /// white is is for the host to say.
    fn settle_colors(&mut self, index: usize, colors: &WpColorManagerV1) -> io::Result<()> {
        (self.colors.white, self.colors.range) = (None, None);
        let host = &self.colors;
        let able = host.features.contains(&Feature::Parametric)
            && host.features.contains(&Feature::SetLuminances)
            && host.curves.contains(&TransferFunction::St2084Pq)
            && host.primaries.contains(&Primaries::Bt2020)
            && self.formats.contains(&format::XRGB2101010.fourcc);
        if !able {
            tracing::info!("the host cannot be handed HDR10");
            return Ok(());
        }
        // What the host would best be given tells what it can show.
        let feedback = colors.get_surface_feedback(&self.windows[index].surface);
        let preferred = feedback.get_preferred_parametric();
        self.roundtrip()?;
        self.windows[index].feedback = Some(feedback);
        if !self.colors.ready.contains(&preferred) {
            return Ok(());
        }
        preferred.get_information();
        self.roundtrip()?;
        preferred.destroy();
        let (Some(white), Some((darkest, brightest))) = (self.colors.white, self.colors.range)
        else {
            return Ok(());
        };
        if f64::from(brightest) <= f64::from(white) * 1.05 || darkest >= white * 10_000 {
            tracing::info!("the host shows nothing brighter than plain white");
            return Ok(());
        }
        let creator = colors.create_parametric_creator();
        creator.set_tf_named(TransferFunction::St2084Pq);
        creator.set_primaries_named(Primaries::Bt2020);
        // The curve's 1 is what it is; the host is told all the same.
        creator.set_luminances(darkest, 10_000, white);
        if self
            .colors
            .features
            .contains(&Feature::SetMasteringDisplayPrimaries)
        {
            creator.set_mastering_luminance(darkest, brightest);
        }
        let description = creator.create();
        self.roundtrip()?;
        if !self.colors.ready.contains(&description) {
            tracing::warn!("the host would not take a description of HDR10");
            return Ok(());
        }
        let meaning = colors.get_surface(&self.windows[index].surface);
        meaning.set_image_description(&description, RenderIntent::Perceptual);
        description.destroy();
        let darkest = darkest as f32 / 1e4;
        self.windows[index].signal = Signal::hdr10(white as f32, brightest as f32, darkest);
        tracing::info!("the host is handed HDR10, up to {brightest} cd/m² with white at {white}");
        Ok(())
    }

    /// The connection to the host, to wait on for what it sends.
    pub fn stream(&self) -> &UnixStream {
        &self.stream
    }

    /// The outputs there are.
    pub fn heads(&self) -> Vec<Head> {
        self.windows.iter().map(Window::head).collect()
    }

    fn window(&self, id: OutputId) -> Option<&Window> {
        self.windows.iter().find(|window| window.id == id)
    }

    /// Takes over a scale the host reported for a window, one way or the
    /// other.
    fn update_scale(&mut self, index: usize, preferred: Option<i32>, out: &mut Vec<BackendEvent>) {
        let window = &mut self.windows[index];
        let wanted = match preferred {
            Some(factor) => {
                window.scale_is_preferred = true;
                factor
            }
            None if window.scale_is_preferred => return,
            // The largest scale among the outputs the window is on.
            None => {
                let on = |(output, _): &&(WlOutput, i32)| window.entered.contains(output);
                let scales = self.outputs.iter().filter(on).map(|(_, scale)| *scale);
                scales.max().unwrap_or(1)
            }
        };
        let wanted = wanted.max(1);
        if wanted != window.wanted_scale {
            window.wanted_scale = wanted;
            out.push(BackendEvent::Scale(window.id, Scale::whole(wanted)));
        }
    }

    pub fn ready(&self, id: OutputId) -> bool {
        let ready = |window: &Window| window.configured && window.frame.is_none();
        self.window(id).is_some_and(ready)
    }

    /// Sends what is queued for the host.
    pub fn flush(&self) {
        // A full socket means the host is stuck; the rest goes out with
        // the next flush.
        let _ = self.conn.flush(self.stream.as_ref());
    }

    /// Takes in what the host sent and turns it into backend events.
    pub fn read(&mut self) -> io::Result<Vec<BackendEvent>> {
        match self.conn.recv(self.stream.as_ref()) {
            Ok(0) => return Err(other("it closed the connection")),
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::WouldBlock => {}
            Err(err) => return Err(err),
        }
        let mut out = Vec::new();
        while let Some(raw) = self.conn.next_event()? {
            let event = decode(&raw)?;
            self.handle(event, &mut out);
        }
        Ok(out)
    }

    fn handle(&mut self, event: Decoded, out: &mut Vec<BackendEvent>) {
        match event {
            Decoded::Wayland(WaylandEvent::WlCallback(
                callback,
                wl_callback::Event::Done { .. },
            )) => {
                let waited = |window: &&mut Window| window.frame.as_ref() == Some(&callback);
                if let Some(window) = self.windows.iter_mut().find(waited) {
                    window.frame = None;
                    // The host starts on its next frame, which is about
                    // when it has shown this one.
                    out.push(BackendEvent::Frame(window.id, None));
                }
            }
            Decoded::Wayland(WaylandEvent::WlBuffer(buffer, _release)) => {
                let buffers = self
                    .windows
                    .iter_mut()
                    .flat_map(|window| &mut window.buffers);
                for held in buffers {
                    held.busy &= held.buffer != buffer;
                }
            }
            Decoded::Wayland(WaylandEvent::WlSurface(surface, event)) => {
                let of = |window: &Window| window.surface == surface;
                let Some(index) = self.windows.iter().position(of) else {
                    return;
                };
                match event {
                    wl_surface::Event::PreferredBufferScale { factor } => {
                        self.update_scale(index, Some(factor), out);
                    }
                    wl_surface::Event::Enter { output } => {
                        self.windows[index].entered.push(output);
                        self.update_scale(index, None, out);
                    }
                    wl_surface::Event::Leave { output } => {
                        self.windows[index].entered.retain(|other| *other != output);
                        self.update_scale(index, None, out);
                    }
                    _ => {}
                }
            }
            Decoded::Wayland(WaylandEvent::WlOutput(
                output,
                wl_output::Event::Scale { factor },
            )) => {
                for known in &mut self.outputs {
                    if known.0 == output {
                        known.1 = factor;
                    }
                }
                for index in 0..self.windows.len() {
                    self.update_scale(index, None, out);
                }
            }
            Decoded::Wayland(WaylandEvent::WlPointer(pointer, event)) => match event {
                wl_pointer::Event::Enter {
                    serial,
                    surface,
                    surface_x,
                    surface_y,
                } => {
                    // The cursor is drawn by this compositor, not the host.
                    pointer.set_cursor(serial, None, 0, 0);
                    let entered = self.windows.iter().find(|window| window.surface == surface);
                    self.pointed = entered.map(|window| window.id);
                    out.extend(self.pointed.map(|output| BackendEvent::Motion {
                        output,
                        x: surface_x.to_f64(),
                        y: surface_y.to_f64(),
                    }));
                }
                wl_pointer::Event::Motion {
                    surface_x,
                    surface_y,
                    ..
                } => out.extend(self.pointed.map(|output| BackendEvent::Motion {
                    output,
                    x: surface_x.to_f64(),
                    y: surface_y.to_f64(),
                })),
                wl_pointer::Event::Button { button, state, .. } => out.push(BackendEvent::Button {
                    button,
                    pressed: state == ButtonState::Pressed,
                }),
                wl_pointer::Event::Axis { axis, value, .. } => {
                    let scroll = self.scroll.get_or_insert_default();
                    match axis {
                        Axis::HorizontalScroll => scroll.pixels.0 += value.to_f64(),
                        Axis::VerticalScroll => scroll.pixels.1 += value.to_f64(),
                    }
                }
                wl_pointer::Event::AxisSource { axis_source } => {
                    let source = match axis_source {
                        AxisSource::Wheel | AxisSource::WheelTilt => ScrollSource::Wheel,
                        AxisSource::Finger => ScrollSource::Finger,
                        AxisSource::Continuous => ScrollSource::Continuous,
                    };
                    self.scroll.get_or_insert_default().source = Some(source);
                }
                wl_pointer::Event::AxisValue120 { axis, value120 } => {
                    let scroll = self.scroll.get_or_insert_default();
                    match axis {
                        Axis::HorizontalScroll => scroll.steps.0 += value120,
                        Axis::VerticalScroll => scroll.steps.1 += value120,
                    }
                }
                wl_pointer::Event::AxisStop { axis, .. } => {
                    let scroll = self.scroll.get_or_insert_default();
                    match axis {
                        Axis::HorizontalScroll => scroll.stopped.0 = true,
                        Axis::VerticalScroll => scroll.stopped.1 = true,
                    }
                }
                wl_pointer::Event::Frame => {
                    out.extend(self.scroll.take().map(BackendEvent::Axis));
                }
                _ => {}
            },
            Decoded::Wayland(WaylandEvent::WlKeyboard(_, event)) => match event {
                wl_keyboard::Event::Keymap { fd, size, .. } => {
                    let mut text = vec![0u8; size as usize];
                    if File::from(fd).read_exact_at(&mut text, 0).is_ok() {
                        text.retain(|&byte| byte != 0);
                        out.extend(String::from_utf8(text).ok().map(BackendEvent::Keymap));
                    }
                }
                wl_keyboard::Event::Key { key, state, .. } => out.push(BackendEvent::Key {
                    keyboard: None,
                    code: key,
                    pressed: state == KeyState::Pressed,
                }),
                wl_keyboard::Event::Modifiers {
                    mods_depressed,
                    mods_latched,
                    mods_locked,
                    group,
                    ..
                } => out.push(BackendEvent::Modifiers {
                    depressed: mods_depressed,
                    latched: mods_latched,
                    locked: mods_locked,
                    group,
                }),
                wl_keyboard::Event::Leave { .. } => out.push(BackendEvent::KeyboardLeave),
                _ => {}
            },
            Decoded::Xdg(XdgEvent::XdgWmBase(_, xdg_wm_base::Event::Ping { serial })) => {
                self.wm_base.pong(serial);
            }
            Decoded::Xdg(XdgEvent::XdgToplevel(toplevel, event)) => {
                let of = |window: &Window| window.toplevel == toplevel;
                let Some(index) = self.windows.iter().position(of) else {
                    return;
                };
                match event {
                    xdg_toplevel::Event::Configure { width, height, .. } => {
                        if width > 0 && height > 0 {
                            self.windows[index].wanted = Size::new(width, height);
                        }
                    }
                    // The last window closed is the desktop closed; any
                    // other is an output that is gone.
                    xdg_toplevel::Event::Close if self.windows.len() == 1 => {
                        out.push(BackendEvent::Close);
                    }
                    xdg_toplevel::Event::Close => {
                        let window = self.windows.remove(index);
                        window.close();
                        self.pointed = self.pointed.filter(|pointed| *pointed != window.id);
                        out.push(BackendEvent::Removed(window.id));
                    }
                    _ => {}
                }
            }
            Decoded::Xdg(XdgEvent::XdgSurface(
                surface,
                xdg_surface::Event::Configure { serial },
            )) => {
                let of = |window: &&mut Window| window.xdg_surface == surface;
                if let Some(window) = self.windows.iter_mut().find(of) {
                    window.xdg_surface.ack_configure(serial);
                    window.configured = true;
                    if window.wanted != window.size {
                        out.push(BackendEvent::Resize(window.id, window.wanted));
                    }
                }
            }
            Decoded::Dmabuf(DmabufEvent::ZwpLinuxDmabufV1(_, event)) => match event {
                dmabuf::Event::Format { format } | dmabuf::Event::Modifier { format, .. } => {
                    self.formats.push(format);
                }
            },
            Decoded::Color(event) => self.handle_color(event),
            _ => {}
        }
    }

    /// Takes note of what the host says of colours.
    fn handle_color(&mut self, event: ColorEvent) {
        let host = &mut self.colors;
        match event {
            ColorEvent::WpColorManagerV1(_, event) => match event {
                color_manager::Event::SupportedFeature { feature } => host.features.push(feature),
                color_manager::Event::SupportedTfNamed { tf } => host.curves.push(tf),
                color_manager::Event::SupportedPrimariesNamed { primaries } => {
                    host.primaries.push(primaries);
                }
                _ => {}
            },
            ColorEvent::WpImageDescriptionV1(image, image_description::Event::Ready { .. }) => {
                host.ready.push(image);
            }
            ColorEvent::WpImageDescriptionInfoV1(_, event) => match event {
                color_info::Event::Luminances { reference_lum, .. } => {
                    host.white = Some(reference_lum);
                }
                color_info::Event::TargetLuminance { min_lum, max_lum } => {
                    host.range = Some((min_lum, max_lum));
                }
                _ => {}
            },
            ColorEvent::WpColorManagementSurfaceFeedbackV1(
                _,
                color_feedback::Event::PreferredChanged { .. },
            ) => {
                // What the window holds was settled when it opened.
                tracing::info!("the host would be given other colours now; start again to follow");
            }
            _ => {}
        }
    }

    /// A buffer of a window, of its current size, that the host is not
    /// using.
    fn free_buffer(&mut self, index: usize, renderer: &mut Renderer) -> Option<usize> {
        let window = &mut self.windows[index];
        if (window.size, window.scale) != (window.wanted, window.wanted_scale) {
            (window.size, window.scale) = (window.wanted, window.wanted_scale);
            for old in window.buffers.drain(..) {
                old.buffer.destroy();
            }
        }
        if let Some(index) = window.buffers.iter().position(|buffer| !buffer.busy) {
            return Some(index);
        }
        if window.buffers.len() >= MAX_BUFFERS {
            return None;
        }
        let physical = Size::new(window.size.w * window.scale, window.size.h * window.scale);
        let target = match renderer.create_target(physical, window.signal) {
            Ok(target) => target,
            Err(err) => {
                tracing::error!("cannot allocate an output buffer: {err}");
                return None;
            }
        };
        let params = self.dmabuf.create_params();
        let (high, low) = ((target.modifier >> 32) as u32, target.modifier as u32);
        params.add(
            target.fd.as_fd(),
            0,
            target.offset,
            target.stride,
            high,
            low,
        );
        let (width, height) = (target.size.w, target.size.h);
        let buffer = params.create_immed(width, height, target.format.fourcc, Flags(0));
        params.destroy();
        window.buffers.push(HostBuffer {
            target,
            buffer,
            busy: false,
        });
        Some(window.buffers.len() - 1)
    }

    /// What the host is handed for an output.
    pub fn signal(&self, id: OutputId) -> Signal {
        self.window(id).map_or(Signal::SDR, |window| window.signal)
    }

    pub fn present(&mut self, id: OutputId, renderer: &mut Renderer, frame: &Frame<'_>) -> bool {
        if !self.ready(id) {
            return false;
        }
        let Some(index) = self.windows.iter().position(|window| window.id == id) else {
            return false;
        };
        let Some(buffer) = self.free_buffer(index, renderer) else {
            return false;
        };
        let window = &mut self.windows[index];
        let held = &mut window.buffers[buffer];
        let whole = frame.draw(renderer, &held.target);
        // The host knows nothing of when the GPU is done.
        renderer.finish();
        held.busy = true;
        // The buffer has `scale` pixels for each of the host's logical
        // pixels, so the host shows it without stretching.
        window.surface.set_buffer_scale(window.scale);
        window.surface.attach(Some(&held.buffer), 0, 0);
        if whole {
            let size = held.target.size;
            window.surface.damage_buffer(0, 0, size.w, size.h);
        }
        // What the host has on screen is the previous frame, whichever
        // buffer that was in, so it needs this frame's damage only.
        for part in frame.damage.iter().filter(|_| !whole) {
            let scale = window.scale;
            let (x, y, w, h) = (
                part.x * scale,
                part.y * scale,
                part.w * scale,
                part.h * scale,
            );
            window.surface.damage_buffer(x, y, w, h);
        }
        window.frame = Some(window.surface.frame());
        window.surface.commit();
        self.flush();
        true
    }

    /// Asks the host to say when the next frame of an output would be
    /// due, without showing anything new.
    pub fn pace(&mut self, id: OutputId) {
        let waits = |window: &&mut Window| window.id == id && window.frame.is_none();
        let Some(window) = self
            .windows
            .iter_mut()
            .find(waits)
            .filter(|window| window.configured)
        else {
            return;
        };
        window.frame = Some(window.surface.frame());
        window.surface.commit();
        self.flush();
    }
}

impl Drop for Nested {
    fn drop(&mut self) {
        // Leave politely, so the host takes the window down at once.
        if let Some(keyboard) = &self.keyboard {
            keyboard.release();
        }
        if let Some(pointer) = &self.pointer {
            pointer.release();
        }
        if let Some(seat) = &self.seat {
            seat.release();
        }
        for window in &self.windows {
            window.close();
        }
        self.flush();
    }
}

/// An event of any of the protocols spoken with the host.
enum Decoded {
    Wayland(WaylandEvent),
    Xdg(XdgEvent),
    Dmabuf(DmabufEvent),
    Color(ColorEvent),
    Other,
}

fn decode(raw: &RawEvent) -> Result<Decoded, ConnectionError> {
    if let Some(event) = WaylandEvent::decode(raw)? {
        return Ok(Decoded::Wayland(event));
    }
    if let Some(event) = XdgEvent::decode(raw)? {
        return Ok(Decoded::Xdg(event));
    }
    if let Some(event) = DmabufEvent::decode(raw)? {
        return Ok(Decoded::Dmabuf(event));
    }
    if let Some(event) = ColorEvent::decode(raw)? {
        return Ok(Decoded::Color(event));
    }
    Ok(Decoded::Other)
}
