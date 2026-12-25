//! Key bindings. Those of the compositor itself are hard-wired, and no
//! program can have them; a [`Chord`] is how a program writes a key it
//! is to be told of: see [`crate::shortcuts`].

use std::fmt;

use serde::Serialize;
use xkbcommon::xkb::{self, keysyms as key};

use super::keyboard::Mods;
use crate::wm::Side;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Step through the windows, most recently used first.
    SwitchWindow {
        backwards: bool,
    },
    Close,
    ToggleMaximize,
    Maximize,
    /// One step down: from filling the area, the screen or a half of
    /// it to the window's own size, and from that out of sight.
    Lower,
    /// Towards a half of the screen: into it, or out of the other one.
    Snap(Side),
    ToggleFullscreen,
    Minimize,
    Workspace(usize),
    /// The workspace after the one that shows, or the one before it;
    /// around the end to the other.
    NextWorkspace {
        backwards: bool,
    },
    MoveToWorkspace(usize),
    /// Switch to another virtual terminal, counted from 1.
    SwitchVt(i32),
    /// Leave the compositor.
    Quit,
}

/// The evdev codes of the keys 1 and 9 of the row of numbers.
const KEY_1: u32 = 2;
const KEY_9: u32 = 10;

/// The action bound to a key, given its evdev code and the symbol it
/// produces unmodified.
///
/// `main` says whether the main modifier is held: Super on real hardware,
/// Alt when running nested, where the host keeps Super for itself.
pub fn lookup(mods: Mods, main: bool, code: u32, sym: u32) -> Option<Action> {
    if mods.ctrl && mods.alt {
        // The way out that works whatever state the desktop is in.
        match sym {
            key::KEY_F1..=key::KEY_F12 => {
                return Some(Action::SwitchVt((sym - key::KEY_F1) as i32 + 1));
            }
            key::KEY_BackSpace => return Some(Action::Quit),
            _ => {}
        }
    }
    if mods.alt && !mods.ctrl && !mods.logo {
        match sym {
            key::KEY_Tab => {
                return Some(Action::SwitchWindow {
                    backwards: mods.shift,
                });
            }
            key::KEY_F4 => return Some(Action::Close),
            _ => {}
        }
    }
    if !main || mods.ctrl {
        return None;
    }
    // Workspaces go by where the key is in the row of numbers, whatever
    // the layout writes with it: French writes `&` with the first.
    let workspace = match code {
        KEY_1..=KEY_9 => Some((code - KEY_1) as usize),
        _ => None,
    };
    match (sym, workspace, mods.shift) {
        (_, Some(workspace), false) => Some(Action::Workspace(workspace)),
        (_, Some(workspace), true) => Some(Action::MoveToWorkspace(workspace)),
        (key::KEY_Tab, _, backwards) => Some(Action::NextWorkspace { backwards }),
        (key::KEY_Page_Up, _, false) => Some(Action::ToggleMaximize),
        (key::KEY_Up, _, false) => Some(Action::Maximize),
        (key::KEY_Down, _, false) => Some(Action::Lower),
        (key::KEY_Left, _, false) => Some(Action::Snap(Side::Left)),
        (key::KEY_Right, _, false) => Some(Action::Snap(Side::Right)),
        (key::KEY_Page_Down, _, false) => Some(Action::Minimize),
        (key::KEY_F11, _, false) => Some(Action::ToggleFullscreen),
        _ => None,
    }
}

/// The symbols of the keys that are XF86's, the vendors': those for the
/// sound, what plays, the brightness, the launchers and the like.
const VENDOR: std::ops::RangeInclusive<u32> = 0x1008_0000..=0x1008_ffff;

/// Whether a key may be a shortcut: held with Ctrl, Alt or Super, or one
/// that types nothing in the first place, the function keys, those of
/// the vendors (the sound, what plays…), and Print, Pause, Scroll Lock.
/// Any other key by itself, or with Shift only, is for typing with, and
/// would be taken from whatever is typed into.
pub fn may_be_shortcut(chord: Chord) -> bool {
    let Mods {
        ctrl, alt, logo, ..
    } = chord.mods;
    if ctrl || alt || logo {
        return true;
    }
    chord.sym.is_some_and(|sym| {
        let set_apart = [
            key::KEY_Print,
            key::KEY_Sys_Req,
            key::KEY_Pause,
            key::KEY_Break,
            key::KEY_Scroll_Lock,
        ];
        (key::KEY_F1..=key::KEY_F35).contains(&sym)
            || VENDOR.contains(&sym)
            || set_apart.contains(&sym)
    })
}

/// Whether the compositor keeps a key for itself ([`lookup`]), with
/// Alt as the main modifier or Super. The row of numbers is known by
/// what a US layout writes on it; on others, a key of it may be told
/// apart here and still be the compositor's when it is pressed.
pub fn taken(chord: Chord, alt_is_main: bool) -> bool {
    let Some(sym) = chord.sym else {
        return false;
    };
    let code = match sym {
        key::KEY_1..=key::KEY_9 => KEY_1 + (sym - key::KEY_1),
        _ => 0,
    };
    let main = if alt_is_main {
        chord.mods.alt
    } else {
        chord.mods.logo
    };
    lookup(chord.mods, main, code, sym).is_some()
}

/// Why a key can be no shortcut of a program's, if it can not be: a word
/// for programs, and what to say to people.
pub fn refused(chord: Chord, alt_is_main: bool) -> Option<(&'static str, String)> {
    if !may_be_shortcut(chord) {
        let why = format!("{chord} is for typing: hold Ctrl, Alt or Super with it");
        return Some(("typing", why));
    }
    taken(chord, alt_is_main).then(|| ("taken", format!("{chord} is the compositor's own")))
}

/// A key with the modifiers that are held with it. Written with `+`
/// between them, the key last and by the name of its symbol:
/// `XF86AudioMute`, `Super+Shift+s`. Modifiers with no key after them,
/// `Super`, are those modifiers by themselves: pressed and let go again
/// with nothing done in between.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(into = "String")]
pub struct Chord {
    pub mods: Mods,
    /// The symbol the key produces unmodified; `None` for the modifiers
    /// by themselves.
    pub sym: Option<u32>,
}

impl Chord {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut mods = Mods::default();
        let mut modifier = |name: &str| {
            match name.to_ascii_lowercase().as_str() {
                "shift" => mods.shift = true,
                "ctrl" | "control" => mods.ctrl = true,
                "alt" => mods.alt = true,
                "super" => mods.logo = true,
                _ => return false,
            }
            true
        };
        let mut names: Vec<&str> = text.split('+').map(str::trim).collect();
        let name = names.pop().unwrap_or_default();
        let sym = match modifier(name) {
            true => None,
            false => Some(xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE).raw()),
        };
        if sym == Some(key::KEY_NoSymbol) {
            return Err(format!("there is no key called `{name}`"));
        }
        for name in names {
            if !modifier(name) {
                return Err(format!("there is no modifier called `{name}`"));
            }
        }
        Ok(Self { mods, sym })
    }
}

impl From<Chord> for String {
    fn from(chord: Chord) -> Self {
        chord.to_string()
    }
}

/// Written as it is parsed, the modifiers in one order whatever order
/// they were written in, and the key by the name xkb gives its symbol.
impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Mods {
            logo,
            ctrl,
            alt,
            shift,
        } = self.mods;
        let held = [
            (logo, "Super"),
            (ctrl, "Ctrl"),
            (alt, "Alt"),
            (shift, "Shift"),
        ];
        let held = held.into_iter().filter(|(held, _)| *held);
        let mut names: Vec<String> = held.map(|(_, name)| name.to_string()).collect();
        if let Some(sym) = self.sym {
            names.push(xkb::keysym_get_name(xkb::Keysym::new(sym)));
        }
        f.write_str(&names.join("+"))
    }
}
