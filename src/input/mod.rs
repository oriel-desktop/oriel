//! Input: where pointer, keyboard and touch events go.
//!
//! Backends feed events in through the `pointer_*`, `keyboard_*`,
//! `touch_*` and `tablet_*` methods of [`State`]; from there on it does
//! not matter where they came from.

pub mod bindings;
mod gesture;
pub mod keyboard;
mod keys;
mod layouts;
mod pointer;
mod switcher;
pub mod tablet;
mod touch;

use std::rc::Rc;

use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::Shape;
use protocols::relative_pointer_v1::ZwpRelativePointerV1;
use protocols::wayland::wl_seat::Capability;
use protocols::wayland::{WlKeyboard, WlPointer, WlSeat, WlSurface, WlTouch};
use protocols::wlr_layer_shell_v1::ZwlrLayerSurfaceV1;
use protocols::xdg_shell::XdgPopup;
use wire::Fixed;

use self::gesture::Gesturing;
use self::keyboard::{Keyboard, KeymapFile, Mods};
pub use self::switcher::{Entry, Switcher};
use self::touch::Finger;
use crate::decoration::Part;
use crate::geometry::{Point, Rect};
use crate::ipc::Own;
use crate::protocol::pointer_gestures::GestureHandle;
use crate::scene::ask::Choice;
use crate::settings;
use crate::shortcuts::Shortcut;
use crate::state::State;
use crate::wm::WindowId;

pub const BUTTON_LEFT: u32 = 0x110;
pub const BUTTON_RIGHT: u32 = 0x111;
pub const BUTTON_MIDDLE: u32 = 0x112;

/// What is under a point of the output.
pub enum Hit {
    Nothing,
    /// The question about a window whose program does not answer, and
    /// the answer the point is on, if it is on one.
    Ask(Option<Choice>),
    Surface {
        surface: WlSurface,
        /// Where the surface starts on the output.
        origin: Point,
        window: Option<WindowId>,
        /// The part of the desktop it belongs to, if it is not of a
        /// window.
        layer: Option<ZwlrLayerSurfaceV1>,
    },
    Decoration {
        window: WindowId,
        part: Part,
    },
    /// A window, or one of its popups, that takes no input while it has
    /// a modal dialog (see `xdg_dialog`).
    Blocked(WindowId),
}

/// Something that takes over the pointer until the buttons are released.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Grab {
    None,
    /// A drag from one client to another; see [`crate::protocol::data_device`].
    Drag,
    Move {
        window: WindowId,
        /// From the frame's corner to the pointer.
        offset: Point,
    },
    Resize {
        window: WindowId,
        edges: u32,
        start: Rect,
        pointer: Point,
    },
}

pub struct PointerFocus {
    pub surface: WlSurface,
    pub origin: Point,
    /// How far the surface was from the root of its tree when `origin`
    /// was worked out, to follow a subsurface moved under a held button.
    offset: Point,
    /// The window the surface belongs to, if it is of one.
    pub window: Option<WindowId>,
    /// The position last reported to the client.
    reported: (Fixed, Fixed),
}

#[derive(Clone, PartialEq)]
pub enum Cursor {
    /// The arrow, which is what shows unless a client says otherwise.
    Default,
    /// A shape of the cursor theme that a client asked for by name.
    Shape(Shape),
    Hidden,
    Surface {
        surface: WlSurface,
        hotspot: Point,
    },
}

/// Keyboards whose keys mean the same: every keyboard that has no layouts
/// of its own, or one that has, with what the names of its keymap are.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// The name of the keyboard it is of; `None` for every keyboard.
    pub of: Option<String>,
    pub names: settings::Keyboard,
}

/// A keyboard plugged in, as a backend that tells them apart has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// The number the backend gives it.
    pub id: u32,
    pub name: String,
    /// A key that writes was pressed on it since it was plugged in: it
    /// is one to type on, and not a mouse or a headset that the kernel
    /// takes for a keyboard by its buttons.
    pub typed: bool,
}

pub struct Seat {
    /// The objects clients bound, which hear what the seat has.
    pub seats: Vec<WlSeat>,
    /// What the keys mean of the keyboard that keys came from last:
    /// that of its group.
    pub keyboard: Keyboard,
    /// Which group that is.
    pub group: Group,
    /// The other groups, which change places with that one when keys
    /// come from a keyboard of theirs.
    pub others: Vec<(Group, Keyboard)>,
    pub devices: Vec<Device>,
    /// The one keys came from last.
    pub last_device: Option<u32>,
    /// The keyboards clients asked for, each with the keymap it was
    /// given last.
    pub keyboards: Vec<(WlKeyboard, Rc<KeymapFile>)>,
    pub pointers: Vec<WlPointer>,
    pub touches: Vec<WlTouch>,
    /// There is a touch screen.
    has_touch: bool,
    /// The fingers that are down.
    fingers: Vec<Finger>,
    /// Those that were told of fingers and not yet that this was all
    /// that happened at once.
    unframed: Vec<WlTouch>,
    /// Those that are told how far the mouse was moved.
    pub relative: Vec<ZwpRelativePointerV1>,
    /// Those that are told of gestures on a touchpad.
    pub gestures: Vec<GestureHandle>,
    pub position: (f64, f64),
    /// Where a device that says where the pointer is said so last.
    placed: Option<(f64, f64)>,
    pub focus: Option<PointerFocus>,
    pub keyboard_focus: Option<WlSurface>,
    /// How many pointer buttons are down.
    pub buttons: u32,
    /// Buttons whose press went to a client, which is then owed the release.
    pub(crate) forwarded: Vec<u32>,
    /// What a wheel turned that did not add up to a whole step yet, in
    /// 120ths, along each axis: horizontal, then vertical.
    wheel_rest: (i32, i32),
    /// The gesture fingers are making on a touchpad, while they do.
    gesture: Option<Gesturing>,
    /// The part of the desktop that was pressed on and has the keyboard
    /// since, instead of a window.
    pub layer_focus: Option<ZwlrLayerSurfaceV1>,
    pub grab: Grab,
    pub cursor: Cursor,
    /// Popups that keep the keyboard, outermost first.
    pub popup_grab: Vec<XdgPopup>,
    /// Alt stands in for Super as the main modifier.
    pub alt_is_main: bool,
    /// Keys whose press triggered a binding; their release is not passed on.
    swallowed: Vec<u32>,
    /// Keys that are down and told a program to do something, each with
    /// what it told: that is told again when the key is let go.
    pub(crate) shortcuts: Vec<(u32, Shortcut)>,
    /// The modifiers that are held, while nothing was done since the
    /// last of them went down: no other key, no button, no wheel. Let go
    /// like that, they may be a shortcut by themselves.
    tap: Option<Mods>,
    /// The connection that is to be told the next keys pressed together,
    /// which do nothing else ([`State::read_keys`]).
    pub(crate) reading: Option<Own>,
    pub switcher: Option<Switcher>,
    /// Whether Alt+Tab opens the switcher. It does not until the
    /// interface asks for it over the compositor's own socket, so that
    /// a desktop without one leaves Alt+Tab to the programs.
    pub switching: bool,
    last_title_click: Option<(u32, WindowId)>,
}

impl Seat {
    pub fn new(keyboard: Keyboard, names: settings::Keyboard) -> Self {
        Self {
            seats: Vec::new(),
            keyboard,
            group: Group { of: None, names },
            others: Vec::new(),
            devices: Vec::new(),
            last_device: None,
            keyboards: Vec::new(),
            pointers: Vec::new(),
            touches: Vec::new(),
            has_touch: false,
            fingers: Vec::new(),
            unframed: Vec::new(),
            relative: Vec::new(),
            gestures: Vec::new(),
            position: (0.0, 0.0),
            placed: None,
            focus: None,
            keyboard_focus: None,
            buttons: 0,
            forwarded: Vec::new(),
            wheel_rest: (0, 0),
            gesture: None,
            layer_focus: None,
            grab: Grab::None,
            cursor: Cursor::Default,
            popup_grab: Vec::new(),
            alt_is_main: true,
            swallowed: Vec::new(),
            shortcuts: Vec::new(),
            tap: None,
            reading: None,
            switcher: None,
            switching: false,
            last_title_click: None,
        }
    }

    /// What there is to the seat: a touch screen only where there is
    /// one, since programs lay themselves out for fingers when told of
    /// it.
    pub fn capabilities(&self) -> Capability {
        let always = Capability::POINTER | Capability::KEYBOARD;
        match self.has_touch {
            true => always | Capability::TOUCH,
            false => always,
        }
    }

    /// What the main modifier is called, for where shortcuts are shown.
    pub fn main_key(&self) -> &'static str {
        if self.alt_is_main { "Alt" } else { "Super" }
    }

    pub(crate) fn main_modifier(&self) -> bool {
        let mods = self.keyboard.mods();
        if self.alt_is_main {
            mods.alt
        } else {
            mods.logo
        }
    }

    pub(crate) fn pointer_point(&self) -> Point {
        Point::new(
            self.position.0.floor() as i32,
            self.position.1.floor() as i32,
        )
    }
}

impl State {
    /// Forgets a surface that is going away.
    pub fn input_surface_destroyed(&mut self, surface: &WlSurface) {
        if self
            .seat
            .focus
            .as_ref()
            .is_some_and(|focus| focus.surface == *surface)
        {
            self.seat.focus = None;
            self.seat.forwarded.clear();
        }
        if self.seat.keyboard_focus.as_ref() == Some(surface) {
            self.seat.keyboard_focus = None;
            self.sync_input_method();
        }
        self.touch_surface_destroyed(surface);
        self.tablet_surface_destroyed(surface);
        if matches!(&self.seat.cursor, Cursor::Surface { surface: cursor, .. } if cursor == surface)
        {
            self.seat.cursor = Cursor::Default;
        }
    }

    /// Lets go of windows that are gone: one that was being moved or
    /// made another size, and those the task switcher shows.
    pub(crate) fn forget_gone_windows(&mut self) {
        let wm = &self.wm;
        if let Grab::Move { window, .. } | Grab::Resize { window, .. } = self.seat.grab
            && wm.get(window).is_none()
        {
            self.seat.grab = Grab::None;
        }
        if let Some(switcher) = &mut self.seat.switcher {
            let count = switcher.entries.len();
            switcher
                .entries
                .retain(|entry| wm.get(entry.window).is_some());
            if switcher.entries.len() != count {
                switcher.index = 0;
            }
            if switcher.entries.is_empty() {
                self.seat.switcher = None;
            }
        }
    }
}
