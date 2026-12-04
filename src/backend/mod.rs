//! Backends: where frames go and where input comes from.

pub mod drm;
mod edid;
mod kms;
mod libinput;
pub mod nested;

use std::time::Duration;

use protocols::wayland::wl_output::Transform;
use serde::Serialize;

use crate::geometry::{Rect, Scale, Size};
use crate::input::keyboard::Leds;
use crate::protocol::output::OutputId;
use crate::render::damage::{self, DamageTracker};
use crate::render::glass::Glasses;
use crate::render::{Element, Mixer, Renderer, Signal, Target};
use crate::settings::{Accel, Clicking, Hdr, Pointers, Scrolling, SendEvents};

use self::drm::Drm;
use self::nested::Nested;

/// How many pixels one step of a wheel scrolls.
pub const WHEEL_STEP: f64 = 15.0;
/// What the outputs are called where there are no monitors to name
/// them, before the number that tells them apart, which starts at 1:
/// with no window anywhere, and in windows on another compositor.
pub const HEADLESS_OUTPUT: &str = "HEADLESS";
pub const NESTED_OUTPUT: &str = "NESTED";
/// How often an output that is no monitor shows a new picture, in mHz.
pub const VIRTUAL_REFRESH: i32 = 60_000;
/// How many buffers the headless backend cycles through.
const HEADLESS_BUFFERS: usize = 3;
/// How many steps the gamma table of an output that is no monitor has,
/// as that of many a graphics card does.
pub const GAMMA_SIZE: u32 = 256;

/// How bright a screen that takes HDR10 can get and how dark, in candela
/// per square metre, as the screen says of itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub peak: f32,
    pub min: f32,
}

/// The screen the headless backend makes believe it has, when it is asked
/// for HDR.
pub const HEADLESS_RANGE: Range = Range {
    peak: 1000.0,
    min: 0.005,
};

/// What a screen is sent, given what is asked for and what
/// the screen can do: `None` is a screen that knows nothing of HDR.
pub fn signal(hdr: &Hdr, range: Option<Range>) -> Signal {
    match range {
        Some(range) if hdr.enabled => Signal::hdr10(hdr.white as f32, range.peak, range.min),
        _ => Signal::SDR,
    }
}

/// Has the buffers of an output stand for another signal than they did,
/// where they can: where the pixels are laid out the same and only mean
/// something else, which is what a change of how bright plain white is
/// comes to. `false` when they cannot, and have to be made anew.
fn retarget<'a>(from: Signal, to: Signal, targets: impl Iterator<Item = &'a mut Target>) -> bool {
    if from.format != to.format {
        return false;
    }
    for target in targets {
        target.color = to.color;
    }
    true
}

/// An output as a backend tells of it: a monitor, a window on another
/// compositor, or nothing that can be seen.
#[derive(Clone, Debug, PartialEq)]
pub struct Head {
    /// Tells it from the others for as long as it is there.
    pub id: OutputId,
    /// What it is called, like `DP-1`.
    pub name: String,
    pub description: String,
    /// What is decided for it is kept under: what the monitor says it
    /// is, or its name where nothing says.
    pub key: String,
    /// In logical pixels.
    pub size: Size,
    /// In physical pixels, which with a scale that is no whole number
    /// need not be the above times the scale to the pixel.
    pub pixels: Size,
    /// Physical pixels to the logical one, in both directions: what the
    /// backend picks, which it has until something else is decided.
    pub scale: Scale,
    /// How often it shows a new picture, in mHz.
    pub refresh: i32,
}

impl Head {
    /// One that is no monitor: the `number`th of its kind, from 1.
    pub fn of(kind: &str, number: u32, size: Size, scale: Scale) -> Self {
        Self {
            id: OutputId(number),
            name: format!("{kind}-{number}"),
            description: "oriel output".to_string(),
            key: format!("{kind}-{number}"),
            size,
            pixels: scale.size(size),
            scale,
            refresh: VIRTUAL_REFRESH,
        }
    }
}

/// What a backend reports to the compositor.
pub enum BackendEvent {
    /// There is another output.
    Added(Head),
    /// An output is gone.
    Removed(OutputId),
    /// An output has a new size, in logical pixels.
    Resize(OutputId, Size),
    /// An output has a new scale.
    Scale(OutputId, Scale),
    /// The last frame of an output is on screen; the next one can be
    /// drawn. With what the hardware says of it, where it says anything.
    Frame(OutputId, Option<Flip>),
    /// Nothing that was drawn before is on screen any more.
    Redraw,
    /// The user closed the last output.
    Close,
    /// The pointer is at a place on an output, in its logical pixels.
    Motion {
        output: OutputId,
        x: f64,
        y: f64,
    },
    /// The pointer moved by this much, as mice and touchpads report it.
    RelativeMotion {
        dx: f64,
        dy: f64,
        /// The same before it was sped up or slowed down.
        unaccelerated: (f64, f64),
    },
    Button {
        button: u32,
        pressed: bool,
    },
    Axis(Scroll),
    /// Fingers swiping, pinching or resting together on a touchpad.
    Gesture(Gesture),
    /// There is a touch screen, or there is none any more.
    HasTouch(bool),
    /// A finger came down at a place on an output, in its logical
    /// pixels, or one that is down is at another. `id` tells it from
    /// the others that are down.
    Touch {
        output: OutputId,
        id: i32,
        x: f64,
        y: f64,
        down: bool,
    },
    /// A finger was lifted.
    TouchUp(i32),
    /// All that happened to the fingers at one time was reported.
    TouchFrame,
    /// The fingers that are down count for nothing.
    TouchCancel,
    Key {
        /// The keyboard it is a key of, where the backend tells them
        /// apart.
        keyboard: Option<u32>,
        code: u32,
        pressed: bool,
    },
    /// A keyboard was plugged in, with the number its keys come with and
    /// what it calls itself.
    KeyboardAdded {
        keyboard: u32,
        name: String,
    },
    KeyboardRemoved(u32),
    Modifiers {
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    },
    /// A new keymap in xkb text format.
    Keymap(String),
    /// The keyboard is no longer ours.
    KeyboardLeave,
    /// Something of a drawing tablet.
    Tablet(TabletEvent),
}

/// What a drawing tablet reports: the tablet, the pens that are used on
/// it, and the pad of buttons, rings and strips beside it. Each is told
/// by a number of its own, which is not used again.
pub enum TabletEvent {
    Added(Tablet),
    Removed(u32),
    /// A tool was used for the first time.
    ToolAdded(Tool),
    /// A tool will not be heard of again.
    ToolRemoved(u32),
    /// A tool did something over a tablet.
    Tool {
        tool: u32,
        tablet: u32,
        change: ToolChange,
        axes: ToolAxes,
    },
    PadAdded(Pad),
    PadRemoved(u32),
    /// Something of a pad was used, with the mode the group it is of
    /// is in now.
    Pad {
        pad: u32,
        group: u32,
        mode: u32,
        input: PadInput,
    },
}

/// A tablet as a client is told of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Tablet {
    pub id: u32,
    /// What it shares with the pad built into it, if it has one.
    pub device: u32,
    pub name: String,
    pub vendor: u32,
    pub product: u32,
    pub path: String,
}

/// What kind of thing a tool is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Pen,
    Eraser,
    Brush,
    Pencil,
    Airbrush,
    Mouse,
    Lens,
}

/// A tool as a client is told of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub id: u32,
    pub kind: ToolKind,
    /// The number that tells this very tool from all others, if it has
    /// one.
    pub serial: Option<u64>,
    /// The number of its model, in Wacom's terms; 0 when it has none.
    pub model: u64,
    pub tilt: bool,
    pub pressure: bool,
    pub distance: bool,
    pub rotation: bool,
    pub slider: bool,
    pub wheel: bool,
}

/// Where a tool is and how it is held, as far as it can tell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToolAxes {
    /// The place it points at, in the logical pixels of this output.
    pub output: OutputId,
    pub x: f64,
    pub y: f64,
    /// From 0 to 1.
    pub pressure: f64,
    /// From 0 to 1.
    pub distance: f64,
    /// In degrees, along each axis.
    pub tilt: (f64, f64),
    /// In degrees.
    pub rotation: f64,
    /// From -1 to 1.
    pub slider: f64,
    /// How far the wheel turned since it was last told, in degrees and
    /// in steps.
    pub wheel: (f64, i32),
}

/// What happened to a tool.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToolChange {
    /// It came near the tablet, or went away from it.
    Near(bool),
    /// Its tip touched the tablet, or was lifted.
    Tip(bool),
    /// A button on it, by its evdev code.
    Button(u32, bool),
    /// It moved, or is held otherwise.
    Moved,
}

/// A pad as a client is told of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Pad {
    pub id: u32,
    /// What it shares with the tablet it is built into.
    pub device: u32,
    pub path: String,
    pub buttons: u32,
    pub groups: Vec<PadGroup>,
}

/// Those buttons, rings and strips of a pad that change mode together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PadGroup {
    pub buttons: Vec<u32>,
    pub rings: Vec<u32>,
    pub strips: Vec<u32>,
    pub modes: u32,
    pub mode: u32,
}

/// What was used of a pad. Rings and strips say by which of them, and
/// where the finger is: in degrees on a ring, from 0 to 1 on a strip.
/// `None` when it was lifted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PadInput {
    Button(u32, bool),
    Ring(u32, Option<f64>),
    Strip(u32, Option<f64>),
}

/// What a scroll comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollSource {
    /// A wheel, which turns in steps.
    Wheel,
    /// Fingers on a touchpad, which are lifted when it is over.
    Finger,
    /// Something that scrolls smoothly and is no finger, like a
    /// trackpoint with a button held.
    Continuous,
}

/// One scroll of the pointer, along either axis or both: first what is
/// horizontal, then what is vertical.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scroll {
    /// `None` when that is not known.
    pub source: Option<ScrollSource>,
    /// How far, in pixels.
    pub pixels: (f64, f64),
    /// How far a wheel turned, in 120ths of one of its steps.
    pub steps: (i32, i32),
    /// The scrolling along an axis is over.
    pub stopped: (bool, bool),
}

impl Scroll {
    /// A wheel turned by so many 120ths of a step along each axis.
    pub fn wheel(horizontal: i32, vertical: i32) -> Self {
        let pixels = |steps: i32| f64::from(steps) / 120.0 * WHEEL_STEP;
        Self {
            source: Some(ScrollSource::Wheel),
            pixels: (pixels(horizontal), pixels(vertical)),
            steps: (horizontal, vertical),
            stopped: (false, false),
        }
    }
}

/// What fingers on a touchpad do together, as libinput makes it out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureKind {
    /// They move the same way.
    Swipe,
    /// They move apart or together, or turn about each other.
    Pinch,
    /// They rest on it without moving, as to stop something that
    /// scrolls on by itself.
    Hold,
}

/// A gesture of several fingers on a touchpad, as it goes. libinput
/// has one going at a time, so what follows a beginning is about it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gesture {
    /// So many fingers began one.
    Begin(GestureKind, u32),
    /// They moved. Fingers that rest never do.
    Update(GestureMotion),
    /// They were lifted. `true` when what they did counts for nothing,
    /// as when another finger came down.
    End(bool),
}

/// How fingers on a touchpad moved since libinput last said.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GestureMotion {
    /// How far the middle of them went, horizontally and vertically, as
    /// the pointer would have.
    pub moved: (f64, f64),
    /// The same before anything sped it up: in the steps of a mouse of
    /// 1000 dots per inch, which is how libinput measures a touchpad.
    pub unaccelerated: (f64, f64),
    /// How far apart they are against how far they were when they
    /// began: 1 for a swipe.
    pub scale: f64,
    /// How far they turned about each other since libinput last said,
    /// in degrees clockwise: 0 for a swipe.
    pub rotation: f64,
}

/// A frame coming to be on the screen, as the display controller
/// reports it.
#[derive(Clone, Copy)]
pub struct Flip {
    /// When that was, on the monotonic clock.
    pub time: Duration,
    /// The number of the refresh it happened in.
    pub sequence: u64,
    /// It came between two refreshes rather than in the middle of one,
    /// which would have torn the picture.
    pub vsync: bool,
}

/// One of the outputs that show nothing.
struct Unseen {
    id: OutputId,
    /// In physical pixels.
    size: Size,
    /// What the output that is not there would be sent.
    signal: Signal,
    targets: Vec<Target>,
    /// The buffer that holds the latest frame.
    current: usize,
    /// A frame was drawn since the last tick.
    drawn: bool,
}

/// Shows nothing. Frames are drawn at a steady pace, so that clients run as
/// they would on a screen, and into buffers that take turns, as they do on
/// the backends that show something: that way the same partial redraws are
/// exercised here, where the result can be read back and checked.
#[derive(Default)]
pub struct Headless {
    outputs: Vec<Unseen>,
    /// Counts the outputs there ever were.
    made: u32,
}

impl Headless {
    /// Another output of a size in logical pixels.
    pub fn add(&mut self, size: Size, scale: Scale) -> Head {
        self.made += 1;
        let head = Head::of(HEADLESS_OUTPUT, self.made, size, scale);
        self.outputs.push(Unseen {
            id: head.id,
            size: head.pixels,
            signal: Signal::SDR,
            targets: Vec::new(),
            current: 0,
            drawn: false,
        });
        head
    }

    /// Takes an output away. Returns whether there was such a one.
    pub fn remove(&mut self, id: OutputId) -> bool {
        let before = self.outputs.len();
        self.outputs.retain(|output| output.id != id);
        self.outputs.len() < before
    }

    /// Called at the refresh rate.
    pub fn tick(&mut self) {
        for output in &mut self.outputs {
            output.drawn = false;
        }
    }

    fn get(&self, id: OutputId) -> Option<&Unseen> {
        self.outputs.iter().find(|output| output.id == id)
    }

    fn get_mut(&mut self, id: OutputId) -> Option<&mut Unseen> {
        self.outputs.iter_mut().find(|output| output.id == id)
    }
}

impl Unseen {
    fn set_hdr(&mut self, hdr: &Hdr) {
        let wanted = signal(hdr, Some(HEADLESS_RANGE));
        if !retarget(self.signal, wanted, self.targets.iter_mut()) {
            self.targets.clear();
            self.current = 0;
        }
        self.signal = wanted;
    }

    /// Another size in physical pixels, which takes other buffers.
    fn resize(&mut self, size: Size) {
        if size != self.size {
            self.size = size;
            self.targets.clear();
            self.current = 0;
        }
    }

    fn present(&mut self, renderer: &mut Renderer, frame: &Frame<'_>) {
        if self.targets.len() < HEADLESS_BUFFERS {
            match renderer.create_target(self.size, self.signal) {
                Ok(target) => self.targets.push(target),
                Err(err) => {
                    tracing::error!("cannot allocate an output buffer: {err}");
                    return;
                }
            }
            self.current = self.targets.len() - 1;
        } else {
            self.current = (self.current + 1) % HEADLESS_BUFFERS;
        }
        frame.draw(renderer, &self.targets[self.current]);
        // It may be read back or copied at once.
        renderer.finish();
        self.drawn = true;
    }
}

/// A touchpad or a mouse that is plugged in, as the settings tell of
/// it: what of [`crate::settings::Touchpad`] or of
/// [`crate::settings::Mouse`] means something for it, and what it does
/// where the settings leave that to it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Pointer {
    pub name: String,
    pub touchpad: bool,
    /// The settings that are either way for it, by their names in the
    /// file, of `tap`, `tap_drag`, `natural_scroll`, `speed`,
    /// `disable_while_typing` and `left_handed`.
    pub can: Vec<&'static str>,
    /// What it can be asked to do of each of the others.
    pub accels: Vec<Accel>,
    pub scrolls: Vec<Scrolling>,
    pub clicks: Vec<Clicking>,
    pub send_events: Vec<SendEvents>,
    /// What it does now.
    pub accel: Option<Accel>,
    pub scroll: Option<Scrolling>,
    pub click: Option<Clicking>,
}

pub enum Backend {
    /// Outputs that are only said to be there: for tests that only look
    /// at protocol behaviour.
    None,
    Headless(Headless),
    Nested(Box<Nested>),
    Drm(Box<Drm>),
}

impl Backend {
    /// What an output is sent: how its buffers are laid out and what
    /// their pixels mean.
    pub fn signal(&self, id: OutputId) -> Signal {
        match self {
            Backend::None => Signal::SDR,
            Backend::Headless(headless) => {
                let output = headless.get(id);
                output.map_or(Signal::SDR, |output| output.signal)
            }
            Backend::Nested(nested) => nested.signal(id),
            Backend::Drm(drm) => drm.signal(id),
        }
    }

    /// Whether an output would be sent HDR if that were asked for, so
    /// that asking is worth a switch.
    pub fn takes_hdr(&self, id: OutputId) -> bool {
        match self {
            Backend::Headless(_) => true,
            Backend::Drm(drm) => drm.takes_hdr(id),
            // What a host is handed is settled when its window opens.
            Backend::None | Backend::Nested(_) => false,
        }
    }

    /// Changes what is asked for as far as HDR goes. What the output is
    /// sent may be another signal after this, which every picture for it
    /// then has to be drawn anew for.
    pub fn set_hdr(&mut self, id: OutputId, hdr: &Hdr) {
        match self {
            Backend::Headless(headless) => {
                if let Some(output) = headless.get_mut(id) {
                    output.set_hdr(hdr);
                }
            }
            Backend::Drm(drm) => drm.set_hdr(id, hdr),
            Backend::None | Backend::Nested(_) => {}
        }
    }

    /// How many values each of red, green and blue has in an output's
    /// gamma table, if it can have one. The outputs that show nothing
    /// have one of a common size, which changes nothing.
    pub fn gamma_size(&self, id: OutputId) -> Option<u32> {
        match self {
            Backend::Drm(drm) => drm.gamma_size(id),
            Backend::None | Backend::Headless(_) => Some(GAMMA_SIZE),
            // A host has no say over its screens' tables.
            Backend::Nested(_) => None,
        }
    }

    /// Gives an output another gamma table, or none, laid out as
    /// `zwlr_gamma_control_v1` lays it out. Returns whether it takes it.
    pub fn set_gamma(&mut self, id: OutputId, table: Option<&[u16]>) -> bool {
        match self {
            Backend::Drm(drm) => drm.set_gamma(id, table),
            Backend::None | Backend::Headless(_) => true,
            Backend::Nested(_) => false,
        }
    }

    /// Changes how often an output shows a new picture: the rate it has
    /// that is closest to the one asked for, or without one the rate it
    /// prefers. Returns what it is after that, in mHz, where there is
    /// anything to choose from.
    pub fn set_refresh(&mut self, id: OutputId, refresh: Option<u32>) -> Option<i32> {
        match self {
            Backend::Drm(drm) => drm.set_refresh(id, refresh),
            Backend::None | Backend::Headless(_) | Backend::Nested(_) => None,
        }
    }

    /// The rates there are to choose from for an output, in Hz, the
    /// lowest first. None where there is no choice.
    pub fn rates(&self, id: OutputId) -> Vec<u32> {
        match self {
            Backend::Drm(drm) => drm.rates(id),
            Backend::None | Backend::Headless(_) | Backend::Nested(_) => Vec::new(),
        }
    }

    /// Whether the scale of an output is the compositor's to choose. In
    /// a window on another compositor it is that one's.
    pub fn scales(&self) -> bool {
        !matches!(self, Backend::Nested(_))
    }

    /// Whether an output has as many physical pixels as it has, so that
    /// another scale makes it another size in logical ones. One that is
    /// nothing to be seen keeps its logical size instead.
    pub fn fixed_pixels(&self) -> bool {
        matches!(self, Backend::Drm(_))
    }

    /// An output has another scale, which a backend that says where on
    /// it something points has to know.
    pub fn set_scale(&mut self, id: OutputId, scale: Scale) {
        if let Backend::Drm(drm) = self {
            drm.set_scale(id, scale);
        }
    }

    /// An output that is nothing to be seen has another size, in
    /// physical pixels.
    pub fn resize(&mut self, id: OutputId, size: Size) {
        if let Backend::Headless(headless) = self
            && let Some(output) = headless.get_mut(id)
        {
            output.resize(size);
        }
    }

    /// Whether a frame is on the output as soon as it was drawn, and
    /// nothing is heard of it afterwards.
    pub fn shows_at_once(&self) -> bool {
        matches!(self, Backend::None | Backend::Headless(_))
    }

    /// The buffer that holds what is on an output, where there is one
    /// that can be read back.
    pub fn target(&self, id: OutputId) -> Option<&Target> {
        match self {
            Backend::Headless(headless) => {
                let output = headless.get(id)?;
                output.targets.get(output.current)
            }
            Backend::None | Backend::Nested(_) | Backend::Drm(_) => None,
        }
    }

    /// Whether a frame for an output can be drawn right now.
    pub fn ready(&self, id: OutputId) -> bool {
        match self {
            Backend::None => true,
            Backend::Headless(headless) => headless.get(id).is_some_and(|output| !output.drawn),
            Backend::Nested(nested) => nested.ready(id),
            Backend::Drm(drm) => drm.ready(id),
        }
    }

    /// Turns the screens off, or on again, where there are any that can
    /// be. Where there are not, what is drawn has to be black instead.
    pub fn set_power(&mut self, on: bool) {
        if let Backend::Drm(drm) = self {
            drm.set_power(on);
        }
    }

    /// Has the touchpads and the mice do what is decided for them, and
    /// those plugged in later as well.
    pub fn set_pointers(&mut self, pointers: &Pointers) {
        if let Backend::Drm(drm) = self {
            drm.input.set_pointers(pointers);
        }
    }

    /// The touchpads and the mice plugged in, where they are told apart.
    pub fn pointers(&self) -> Vec<Pointer> {
        match self {
            Backend::Drm(drm) => drm.input.pointers(),
            _ => Vec::new(),
        }
    }

    /// Lights the lights of a keyboard the backend tells apart from the
    /// others, where it has any to light.
    pub fn set_leds(&mut self, keyboard: u32, leds: Leds) {
        if let Backend::Drm(drm) = self {
            drm.input.set_leds(keyboard, leds);
        }
    }

    /// Asks to be moved to another virtual terminal, where that means
    /// something.
    pub fn switch_vt(&mut self, vt: i32) {
        if let Backend::Drm(drm) = self {
            drm.switch_vt(vt);
        }
    }

    /// Draws a frame for an output and shows it. Returns `false` if that
    /// was not possible.
    pub fn present(&mut self, id: OutputId, renderer: &mut Renderer, frame: &Frame<'_>) -> bool {
        match self {
            Backend::None => true,
            Backend::Headless(headless) => {
                if let Some(output) = headless.get_mut(id) {
                    output.present(renderer, frame);
                }
                true
            }
            Backend::Nested(nested) => nested.present(id, renderer, frame),
            Backend::Drm(drm) => drm.present(id, renderer, frame),
        }
    }

    /// Uses up the current refresh interval of an output without drawing
    /// anything, so that clients waiting for a frame callback are not
    /// answered faster than frames could be shown.
    pub fn pace(&mut self, id: OutputId) {
        match self {
            Backend::None => {}
            Backend::Headless(headless) => {
                if let Some(output) = headless.get_mut(id) {
                    output.drawn = true;
                }
            }
            Backend::Nested(nested) => nested.pace(id),
            Backend::Drm(drm) => drm.pace(id),
        }
    }
}

/// One frame to be drawn.
pub struct Frame<'a> {
    /// Physical pixels per logical pixel.
    pub scale: Scale,
    pub background: [f32; 3],
    /// Back to front.
    pub elements: &'a [Element],
    /// What changed since the previous frame.
    pub damage: &'a [Rect],
    pub tracker: &'a DamageTracker,
    /// The pictures kept of what is behind the output's glass; without
    /// them all glass is blurred as it is drawn.
    pub glass: Option<&'a Glasses>,
    /// Where the picture is put together, for an output whose buffers
    /// will not do for that.
    pub mixer: Option<&'a Mixer>,
    /// Which way round the picture goes into the buffer, which takes a
    /// mixer to turn it in.
    pub transform: Transform,
    /// It had better be on the screen at once, torn, than wait for the
    /// next refresh, where the backend can do that.
    pub tear: bool,
}

impl Frame<'_> {
    /// Draws the frame into a buffer: only what the buffer is missing,
    /// which depends on when it was last drawn into. Returns `true` when
    /// the whole buffer was drawn. The GPU may still be drawing it.
    pub fn draw(&self, renderer: &mut Renderer, target: &Target) -> bool {
        // What is blurred in this frame is drawn only as a whole.
        let zones: Vec<Rect> = match self.glass {
            Some(glass) => glass.zones(self.elements),
            None => (self.elements.iter())
                .filter_map(Element::backdrop_zone)
                .collect(),
        };
        // What something that was last drawn into in some frame lacks.
        let since = |drawn: u64| {
            let missing = self.tracker.repaint(self.damage, drawn);
            missing.map(|missing| damage::widen(damage::fringed(missing, self.scale), &zones))
        };
        let repaint = since(target.frame.get());
        let (scale, background, elements) = (self.scale, self.background, self.elements);
        let kept = self.glass;
        match self.mixer {
            None => renderer.render(
                target,
                scale,
                background,
                elements,
                repaint.as_deref(),
                kept,
            ),
            Some(mixer) => {
                // The mixer always holds the previous frame, the buffer
                // an older one: each gets what it lacks.
                let fresh = since(mixer.frame.get());
                renderer.mix(mixer, scale, background, elements, fresh.as_deref(), kept);
                mixer.frame.set(self.tracker.next_frame());
                let transform = self.transform;
                renderer.encode(mixer, target, scale, repaint.as_deref(), transform);
            }
        }
        target.frame.set(self.tracker.next_frame());
        repaint.is_none()
    }
}
