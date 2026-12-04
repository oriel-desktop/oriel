//! Keyboard state: the keymap, which keys are down and which modifiers
//! that makes active.

use std::fs::File;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::rc::Rc;

use rustix::fs::{MemfdFlags, memfd_create};
use xkbcommon::xkb;

use crate::settings;

/// The most a client may hand over as a keymap. Those xkb writes are
/// some tens of kilobytes.
const KEYMAP_LIMIT: u32 = 4 << 20;

/// The modifiers key bindings care about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
}

/// The lights a keyboard has lit, as the keymap says they are: Caps
/// Lock on lights the one of Caps Lock, but a keymap may also have the
/// one of Scroll Lock tell the layout, say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Leds {
    pub caps: bool,
    pub num: bool,
    pub scroll: bool,
}

/// A keymap as clients are handed it: its text in a file of its own.
/// Which one a client was handed last is told by which of these it is,
/// not by what it says.
pub struct KeymapFile {
    pub fd: OwnedFd,
    pub size: u32,
    text: String,
}

pub struct Keyboard {
    keymap: xkb::Keymap,
    state: xkb::State,
    pub file: Rc<KeymapFile>,
    /// Evdev codes of the keys that are down.
    pub pressed: Vec<u32>,
}

impl Keyboard {
    /// The keymap the environment asks for (`XKB_DEFAULT_LAYOUT` and so on).
    pub fn from_environment() -> Result<Self, String> {
        Self::from_names(&settings::Keyboard::default())
    }

    /// The keymap xkb makes of its names, with what the environment
    /// asks for in place of those left empty.
    pub fn from_names(names: &settings::Keyboard) -> Result<Self, String> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
        let options = Some(names.options.clone()).filter(|options| !options.is_empty());
        let keymap = xkb::Keymap::new_from_names(
            &context,
            &names.rules,
            &names.model,
            &names.layout,
            &names.variant,
            options,
            flags,
        );
        Self::new(keymap.ok_or("xkb cannot make a keymap of that")?)
    }

    /// A keymap given as text, as a host compositor hands it over.
    pub fn from_text(text: String) -> Result<Self, String> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let (format, flags) = (xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_string(&context, text, format, flags);
        Self::new(keymap.ok_or("cannot compile the keymap")?)
    }

    /// A keymap a client hands over in a file, as a virtual keyboard
    /// does.
    pub fn from_file(fd: OwnedFd, size: u32) -> Result<Self, String> {
        if size > KEYMAP_LIMIT {
            return Err(format!("a keymap of {size} bytes is too large"));
        }
        let mut text = vec![0u8; size as usize];
        File::from(fd)
            .read_exact_at(&mut text, 0)
            .map_err(|err| format!("reading the keymap: {err}"))?;
        text.retain(|&byte| byte != 0);
        Self::from_text(String::from_utf8(text).map_err(|_| "the keymap is not UTF-8")?)
    }

    fn new(keymap: xkb::Keymap) -> Result<Self, String> {
        let text = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        let fd = memfd_create("oriel-keymap", MemfdFlags::CLOEXEC)
            .map_err(|err| format!("memfd_create: {err}"))?;
        let mut file = File::from(fd);
        file.write_all(text.as_bytes())
            .and_then(|()| file.write_all(&[0]))
            .map_err(|err| format!("writing the keymap: {err}"))?;
        Ok(Self {
            state: xkb::State::new(&keymap),
            keymap,
            file: Rc::new(KeymapFile {
                fd: file.into(),
                size: text.len() as u32 + 1,
                text,
            }),
            pressed: Vec::new(),
        })
    }

    /// Hands over the file of `other` if it says the same, so that a
    /// client that has the one needs not be given the other.
    pub fn share_file(&mut self, other: &Keyboard) {
        if self.file.text == other.file.text {
            self.file = other.file.clone();
        }
    }

    /// Records a key going down or up. Returns whether the modifier state
    /// changed.
    pub fn key(&mut self, code: u32, pressed: bool) -> bool {
        self.pressed.retain(|&other| other != code);
        let direction = if pressed {
            self.pressed.push(code);
            xkb::KeyDirection::Down
        } else {
            xkb::KeyDirection::Up
        };
        let changed = self.state.update_key((code + 8).into(), direction);
        changed & (xkb::STATE_MODS_EFFECTIVE | xkb::STATE_LAYOUT_EFFECTIVE) != 0
    }

    /// Takes over modifier state computed elsewhere.
    pub fn set_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        self.state
            .update_mask(depressed, latched, locked, 0, 0, group);
    }

    /// Depressed, latched and locked modifiers and the layout, as
    /// `wl_keyboard.modifiers` carries them.
    pub fn modifiers(&self) -> (u32, u32, u32, u32) {
        (
            self.state.serialize_mods(xkb::STATE_MODS_DEPRESSED),
            self.state.serialize_mods(xkb::STATE_MODS_LATCHED),
            self.state.serialize_mods(xkb::STATE_MODS_LOCKED),
            self.state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE),
        )
    }

    pub fn mods(&self) -> Mods {
        let active = |name| {
            self.state
                .mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE)
        };
        Mods {
            shift: active(xkb::MOD_NAME_SHIFT),
            ctrl: active(xkb::MOD_NAME_CTRL),
            alt: active(xkb::MOD_NAME_ALT),
            logo: active(xkb::MOD_NAME_LOGO),
        }
    }

    /// Whether a modifier is locked on, as Caps Lock and Num Lock can be.
    pub fn locked(&self, modifier: &str) -> bool {
        self.state
            .mod_name_is_active(modifier, xkb::STATE_MODS_LOCKED)
    }

    /// Which lights are to be lit.
    pub fn leds(&self) -> Leds {
        let lit = |name| self.state.led_name_is_active(name);
        Leds {
            caps: lit(xkb::LED_NAME_CAPS),
            num: lit(xkb::LED_NAME_NUM),
            scroll: lit(xkb::LED_NAME_SCROLL),
        }
    }

    /// What the layout in use is called.
    pub fn layout_name(&self) -> &str {
        self.keymap.layout_get_name(self.layout())
    }

    /// Which of the layouts is in use, counted from 0.
    pub fn layout(&self) -> u32 {
        self.state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE)
    }

    pub fn layout_count(&self) -> u32 {
        self.keymap.num_layouts()
    }

    /// Turns to another of the layouts, as a key that switches them
    /// does; the modifiers stay as they are.
    pub fn set_layout(&mut self, layout: u32) {
        let (depressed, latched, locked, _) = self.modifiers();
        self.set_modifiers(
            depressed,
            latched,
            locked,
            layout % self.layout_count().max(1),
        );
    }

    /// What a key types with the modifiers as they are: the symbol, and
    /// the text if it is one that writes something.
    pub fn typed(&self, code: u32) -> (u32, String) {
        let key = (code + 8).into();
        (
            self.state.key_get_one_sym(key).raw(),
            self.state.key_get_utf8(key),
        )
    }

    /// The symbol a key produces without any modifier, which bindings
    /// match on so that Shift does not turn `1` into `!`. Where the layout
    /// in use writes a letter of another script than Latin there, it is
    /// the Latin letter of the first layout that has one, as on most
    /// desktops: with `us,ru`, Super+V is the same key in either.
    pub fn base_sym(&self, code: u32) -> u32 {
        let layout = self.state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE);
        let sym = self.sym_in(code, layout);
        if xkb::keysym_to_utf32(sym.into()) < 0x80 {
            return sym;
        }
        let latin = |sym: &u32| (0x21..0x7f).contains(&xkb::keysym_to_utf32((*sym).into()));
        let layouts = 0..self.keymap.num_layouts();
        let mut syms = layouts.map(|layout| self.sym_in(code, layout));
        syms.find(latin).unwrap_or(sym)
    }

    /// The symbol a key produces without any modifier in a layout.
    fn sym_in(&self, code: u32, layout: u32) -> u32 {
        let syms = self
            .keymap
            .key_get_syms_by_level((code + 8).into(), layout, 0);
        syms.first().map_or(0, |sym| sym.raw())
    }

    /// The key that produces a symbol without any modifier, and in which
    /// layout: the one in use if it has the symbol, else the first that
    /// has.
    pub fn code_of(&self, sym: u32) -> Option<(u32, u32)> {
        let (first, last) = (
            self.keymap.min_keycode().raw(),
            self.keymap.max_keycode().raw(),
        );
        let current = self.state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE);
        let mut layouts = std::iter::once(current).chain(0..self.keymap.num_layouts());
        layouts.find_map(|layout| {
            let mut codes = first.max(8) - 8..=last - 8;
            let code = codes.find(|&code| self.sym_in(code, layout) == sym)?;
            Some((code, layout))
        })
    }

    /// The key of the layout in use that types a symbol, and whether
    /// Shift is to be held for it: alone or with Shift are the ways
    /// tried.
    pub fn typing(&self, sym: u32) -> Option<(u32, bool)> {
        let (first, last) = (
            self.keymap.min_keycode().raw(),
            self.keymap.max_keycode().raw(),
        );
        let layout = self.state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE);
        let types = |code: u32, level| {
            let syms = self
                .keymap
                .key_get_syms_by_level((code + 8).into(), layout, level);
            syms.iter().any(|other| other.raw() == sym)
        };
        [(0, false), (1, true)]
            .into_iter()
            .find_map(|(level, shift)| {
                let mut codes = first.max(8) - 8..=last - 8;
                Some((codes.find(|&code| types(code, level))?, shift))
            })
    }

    /// The modifiers as `wl_keyboard.modifiers` carries them, depressed.
    pub fn mask(&self, mods: Mods) -> u32 {
        let names = [
            (mods.shift, xkb::MOD_NAME_SHIFT),
            (mods.ctrl, xkb::MOD_NAME_CTRL),
            (mods.alt, xkb::MOD_NAME_ALT),
            (mods.logo, xkb::MOD_NAME_LOGO),
        ];
        let held = names.into_iter().filter(|(held, _)| *held);
        let indices = held.map(|(_, name)| self.keymap.mod_get_index(name));
        indices
            .filter(|&index| index < 32)
            .fold(0, |mask, index| mask | 1 << index)
    }
}

/// The name a keyboard is known by, made of what it calls itself the way
/// Hyprland makes it: in small letters, with dashes for spaces.
pub fn device_name(name: &str) -> String {
    let words = name.split_whitespace().map(str::to_lowercase);
    words.collect::<Vec<_>>().join("-")
}
