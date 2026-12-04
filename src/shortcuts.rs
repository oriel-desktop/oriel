//! Shortcuts: a program names what it can be told to do, on the
//! compositor's own socket (`bind-shortcut`), and is told there when the
//! key for it goes down and when it comes up, whatever has the keyboard.
//! That is how oriel-desk hears the keys for what is playing, and
//! oriel-desk-lock the one that locks.
//!
//! The program says which keys, each written as a [`Chord`] is: oriel
//! keeps none of its own, and a program that starts again asks again. A
//! key is the shortcut's that asked for it last, while that is there; a
//! key no program has asked for is a key like any other. A key that
//! types is refused unless Ctrl, Alt or Super is held with it
//! ([`bindings::may_be_shortcut`]): it would be taken from whatever is
//! typed into. Those the
//! compositor keeps for itself ([`bindings::lookup`]), as Alt+Tab and the
//! way to another console, no program has: they are refused when asked
//! for, and when a layout hides one, still not told of when pressed.
//!
//! A shortcut may be of modifiers by themselves: held and let go with
//! nothing done in between. Those keys are what they always are, to
//! whatever has the keyboard; the program is told once they are up
//! again, that the shortcut went down and came up.
//!
//! Behind a lock only the program that locks is told, of shortcuts of
//! its own: whatever else there is has nothing to do until the session
//! is open again.

use serde_json::json;

use crate::input::bindings::{self, Chord};
use crate::input::keyboard::Mods;
use crate::ipc::Own;
use crate::state::State;

/// A shortcut a connection asked to be told of.
#[derive(Clone)]
pub struct Shortcut {
    /// The program, a colon, and its name for what is to be done.
    name: String,
    keys: Vec<Chord>,
    to: Own,
    /// The process that asked, which may be the one that locks.
    pid: Option<i32>,
}

impl Shortcut {
    fn tell(&self, pressed: bool) {
        let about = json!({ "shortcut": self.name, "pressed": pressed });
        self.to.tell("shortcut", about);
    }
}

impl State {
    /// The shortcut a key is for, if a program asked for it and may be
    /// told now.
    fn shortcut_of(&self, chord: Chord) -> Option<Shortcut> {
        let mut bound = self.shortcuts.iter().rev();
        let shortcut =
            bound.find(|shortcut| shortcut.keys.contains(&chord) && !shortcut.to.is_gone())?;
        self.may_reach_process(shortcut.pid)
            .then(|| shortcut.clone())
    }

    /// Tells the program a key is a shortcut of that the key went down,
    /// or that it came up after that. Whether the key was one of those:
    /// then it is nobody else's.
    pub(crate) fn shortcut_key(&mut self, code: u32, pressed: bool, mods: Mods, sym: u32) -> bool {
        if pressed {
            let sym = Some(sym);
            let Some(shortcut) = self.shortcut_of(Chord { mods, sym }) else {
                return false;
            };
            shortcut.tell(true);
            self.seat.shortcuts.push((code, shortcut));
            return true;
        }
        let held = &mut self.seat.shortcuts;
        let Some(index) = held.iter().position(|(key, _)| *key == code) else {
            return false;
        };
        let (_, shortcut) = held.remove(index);
        shortcut.tell(false);
        true
    }

    /// Tells the program modifiers by themselves are a shortcut of that
    /// they were held and let go with nothing done in between.
    pub(crate) fn shortcut_tap(&mut self, mods: Mods) {
        if let Some(shortcut) = self.shortcut_of(Chord { mods, sym: None }) {
            shortcut.tell(true);
            shortcut.tell(false);
        }
    }

    /// Has a connection told of a shortcut from now on, when one of its
    /// keys is pressed, while it is there; answered with the keys as
    /// oriel writes them. A name is one connection's at a time: the last
    /// to ask for it, as an interface that starts over asks before the
    /// one it takes the place of is gone. When that one goes, the one
    /// before has it again: a second interface started by hand and closed
    /// leaves the first its keys, which it would not ask for again.
    pub(crate) fn bind_shortcut(
        &mut self,
        name: String,
        keys: &[String],
        to: Own,
        pid: Option<i32>,
    ) -> Result<Vec<String>, String> {
        match name.split_once(':') {
            Some((program, what)) if !program.is_empty() && !what.is_empty() => {}
            _ => return Err(format!("`{name}` is not `program:name`")),
        }
        let mut chords: Vec<Chord> = Vec::new();
        for keys in keys {
            let chord = Chord::parse(keys).map_err(|err| format!("{keys}: {err}"))?;
            if !bindings::may_be_shortcut(chord) {
                return Err(format!(
                    "{chord} is for typing: hold Ctrl, Alt or Super with it"
                ));
            }
            if bindings::taken(chord, self.seat.alt_is_main) {
                return Err(format!("{chord} is the compositor's own"));
            }
            if !chords.contains(&chord) {
                chords.push(chord);
            }
        }
        let kept = |shortcut: &Shortcut| {
            !(shortcut.name == name && shortcut.to.is(&to)) && !shortcut.to.is_gone()
        };
        self.shortcuts.retain(kept);
        let written = chords.iter().map(Chord::to_string).collect();
        let keys = chords;
        self.shortcuts.push(Shortcut {
            name,
            keys,
            to,
            pid,
        });
        Ok(written)
    }

    /// The connection is no longer told of a shortcut. Whether it was:
    /// a key of it that is down still comes up for it.
    pub(crate) fn unbind_shortcut(&mut self, name: &str, of: &Own) -> bool {
        let before = self.shortcuts.len();
        let other = |shortcut: &Shortcut| shortcut.name != name || !shortcut.to.is(of);
        self.shortcuts.retain(other);
        self.shortcuts.len() != before
    }
}
