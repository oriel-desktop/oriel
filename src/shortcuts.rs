//! Shortcuts: a program names what it can be told to do, on the
//! compositor's own socket (`bind-shortcut`), and is told there when the
//! key for it goes down and when it comes up, whatever has the keyboard.
//! That is how oriel-desk hears the keys for what is playing, and
//! oriel-desk-lock the one that locks.
//!
//! The program says which keys, each written as a [`Chord`] is, and one
//! that starts again asks again; but the user may choose others for a
//! shortcut, by its name, and then it is on those whatever its program
//! asks for. Those are not kept here either: the interface, which has
//! them from the settings, says what they are when the session begins and
//! when they change (`set-shortcuts`). What programs ask for and what the
//! user chose is told to whoever asks (`shortcuts`), and the keys the
//! user presses to choose some are read here (`read-keys`), where it is
//! known what a key is whatever Shift and the layout make of it.
//!
//! A key is the shortcut's the user chose it for, or else the one's that
//! asked for it last, while that is there, those that yield coming after
//! all others; a key no program has asked for is a key like any other. A
//! key that types is refused unless Ctrl, Alt or Super is held with it
//! ([`bindings::may_be_shortcut`]): it would be taken from whatever is
//! typed into. Those the compositor keeps for itself
//! ([`bindings::lookup`]), as Alt+Tab and the way to another console, no
//! program has: they are refused when asked for, and when a layout hides
//! one, still not told of when pressed.
//!
//! A shortcut may be of modifiers by themselves: held and let go with
//! nothing done in between. Those keys are what they always are, to
//! whatever has the keyboard; the program is told once they are up
//! again, that the shortcut went down and came up.
//!
//! Behind a lock only the program that locks is told, of shortcuts of
//! its own: whatever else there is has nothing to do until the session
//! is open again.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::input::bindings::{self, Chord};
use crate::input::keyboard::Mods;
use crate::ipc::Own;
use crate::state::State;

/// A shortcut as a connection asks for it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    /// The program, a colon, and its name for what is to be done.
    shortcut: String,
    #[serde(default)]
    keys: Vec<String>,
    /// What it does, in words for people.
    title: Option<String>,
    /// Whatever else asks for its keys has them.
    #[serde(default)]
    yields: bool,
}

/// A shortcut a connection asked to be told of.
#[derive(Clone)]
pub struct Shortcut {
    name: String,
    title: Option<String>,
    /// The keys its program asked for, which it is on unless the user
    /// chose others.
    asked: Vec<Chord>,
    yields: bool,
    to: Own,
    /// The process that asked, which may be the one that locks.
    pid: Option<i32>,
}

/// The keys the user chose for shortcuts, by the shortcuts' names; none
/// for one that is to be on no key.
pub(crate) type UserKeys = BTreeMap<String, Vec<Chord>>;

/// What there is of shortcuts, as far as it is told when it changes: each
/// one's name, title and keys asked for, and whether it yields; and the
/// keys the user chose.
pub(crate) type Kept = (Vec<(String, Option<String>, Vec<Chord>, bool)>, UserKeys);

impl Shortcut {
    fn tell(&self, pressed: bool) {
        let about = json!({ "shortcut": self.name, "pressed": pressed });
        self.to.tell("shortcut", about);
    }
}

/// Whether a name is one a shortcut can have.
fn named(name: &str) -> Result<(), String> {
    match name.split_once(':') {
        Some((program, what)) if !program.is_empty() && !what.is_empty() => Ok(()),
        _ => Err(format!("`{name}` is not `program:name`")),
    }
}

impl State {
    /// Makes sense of keys a shortcut is to be on, each once.
    fn chords(&self, keys: &[String]) -> Result<Vec<Chord>, String> {
        let mut chords: Vec<Chord> = Vec::new();
        for keys in keys {
            let chord = Chord::parse(keys).map_err(|err| format!("{keys}: {err}"))?;
            if let Some((_, why)) = bindings::refused(chord, self.seat.alt_is_main) {
                return Err(why);
            }
            if !chords.contains(&chord) {
                chords.push(chord);
            }
        }
        Ok(chords)
    }

    /// The shortcuts that are there, in the order they were asked for.
    fn bound(&self) -> impl Iterator<Item = &Shortcut> {
        self.shortcuts.iter().filter(|bound| !bound.to.is_gone())
    }

    /// The keys a shortcut is on.
    fn keys_of<'a>(&'a self, shortcut: &'a Shortcut) -> &'a [Chord] {
        let chosen = self.chosen_keys.get(&shortcut.name);
        chosen.unwrap_or(&shortcut.asked)
    }

    /// The shortcut a key is for, of those whose programs may be told
    /// now.
    fn shortcut_of(&self, chord: Chord) -> Option<&Shortcut> {
        let on = |shortcut: &&Shortcut| {
            self.keys_of(shortcut).contains(&chord) && self.may_reach_process(shortcut.pid)
        };
        // Of those that come out alike, the last.
        self.bound().filter(on).max_by_key(|shortcut| {
            let chosen = self.chosen_keys.contains_key(&shortcut.name);
            (chosen, !shortcut.yields)
        })
    }

    /// Those of some keys that another shortcut has than the one of a
    /// name.
    fn lost(&self, name: &str, keys: &[Chord]) -> Vec<Chord> {
        let lost = |chord: &Chord| {
            let having = self.shortcut_of(*chord);
            having.is_some_and(|having| having.name != name)
        };
        keys.iter().copied().filter(lost).collect()
    }

    /// Tells the program a key is a shortcut of that the key went down,
    /// or that it came up after that. Whether the key was one of those:
    /// then it is nobody else's.
    pub(crate) fn shortcut_key(&mut self, code: u32, pressed: bool, mods: Mods, sym: u32) -> bool {
        if pressed {
            let sym = Some(sym);
            let Some(shortcut) = self.shortcut_of(Chord { mods, sym }).cloned() else {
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
    /// keys is pressed, while it is there; answered with the keys it has.
    /// A name is one connection's at a time: the last to ask for it, as
    /// an interface that starts over asks before the one it takes the
    /// place of is gone. When that one goes, the one before has it again:
    /// a second interface started by hand and closed leaves the first its
    /// keys, which it would not ask for again.
    pub(crate) fn bind_shortcut(
        &mut self,
        asked: Asked,
        to: Own,
        pid: Option<i32>,
    ) -> Result<Vec<Chord>, String> {
        let name = asked.shortcut;
        named(&name)?;
        let chords = self.chords(&asked.keys)?;
        let kept = |shortcut: &Shortcut| {
            !(shortcut.name == name && shortcut.to.is(&to)) && !shortcut.to.is_gone()
        };
        self.shortcuts.retain(kept);
        let shortcut = Shortcut {
            name,
            title: asked.title,
            asked: chords,
            yields: asked.yields,
            to,
            pid,
        };
        self.shortcuts.push(shortcut.clone());
        let mut keys = self.keys_of(&shortcut).to_vec();
        let lost = self.lost(&shortcut.name, &keys);
        keys.retain(|chord| !lost.contains(chord));
        Ok(keys)
    }

    /// The connection is no longer told of a shortcut. Whether it was:
    /// a key of it that is down still comes up for it.
    pub(crate) fn unbind_shortcut(&mut self, name: &str, of: &Own) -> bool {
        let before = self.shortcuts.len();
        let other = |shortcut: &Shortcut| shortcut.name != name || !shortcut.to.is(of);
        self.shortcuts.retain(other);
        self.shortcuts.len() != before
    }

    /// Takes the keys the user chose for shortcuts, by their names,
    /// whatever their programs ask for and whether they are there or not;
    /// those of a shortcut that is left out are its program's to say. One
    /// that cannot have its keys is left out too, the rest being as
    /// chosen, and the first of those is said to be wrong.
    pub(crate) fn set_shortcuts(
        &mut self,
        shortcuts: BTreeMap<String, Vec<String>>,
    ) -> Result<(), String> {
        let mut chosen = UserKeys::new();
        let mut wrong = Ok(());
        for (name, keys) in shortcuts {
            match named(&name).and_then(|()| self.chords(&keys)) {
                Ok(chords) => drop(chosen.insert(name, chords)),
                Err(why) => wrong = wrong.and(Err(format!("{name}: {why}"))),
            }
        }
        self.chosen_keys = chosen;
        wrong
    }

    /// Every shortcut a program asked for and every one the user chose
    /// keys for, by name: its `title`, if its program gave it one, the
    /// `keys` it is on, those of them another has instead (`lost`),
    /// whether the user `chose` them, and the keys its program `asked`
    /// for, `null` for one whose program is not there.
    pub(crate) fn ipc_shortcuts(&self) -> Value {
        let chosen = &self.chosen_keys;
        let mut all: BTreeMap<&str, Option<&Shortcut>> = BTreeMap::new();
        all.extend(chosen.keys().map(|name| (name.as_str(), None)));
        // The last to ask for a name has it.
        all.extend(self.bound().map(|bound| (bound.name.as_str(), Some(bound))));
        let told = all.into_iter().map(|(name, bound)| {
            let asked = bound.map(|bound| &bound.asked);
            let keys = chosen.get(name).or(asked).map_or(&[][..], Vec::as_slice);
            json!({
                "shortcut": name,
                "title": bound.and_then(|bound| bound.title.as_ref()),
                "keys": keys,
                "lost": self.lost(name, keys),
                "chose": chosen.contains_key(name),
                "asked": asked,
            })
        });
        told.collect()
    }

    pub(crate) fn shortcuts_kept(&self) -> Kept {
        let bound = self.bound().map(|bound| {
            let (name, title) = (bound.name.clone(), bound.title.clone());
            (name, title, bound.asked.clone(), bound.yields)
        });
        (bound.collect(), self.chosen_keys.clone())
    }

    /// Has the next keys pressed together told to a connection rather
    /// than do anything. One connection has them read at a time, the
    /// last to ask; behind a lock none has, as they may be the password.
    pub(crate) fn read_keys(&mut self, to: Own) -> Result<(), String> {
        if self.locked() {
            return Err("the session is locked".into());
        }
        if !self.seat.reading.as_ref().is_some_and(|had| had.is(&to)) {
            self.give_up_reading();
        }
        self.seat.reading = Some(to);
        Ok(())
    }

    pub(crate) fn reading_keys(&self) -> bool {
        let reading = self.seat.reading.as_ref();
        reading.is_some_and(|to| !to.is_gone())
    }

    /// Tells the connection that has keys read which were pressed, and
    /// why they can be no shortcut, if they can not.
    pub(crate) fn keys_read(&mut self, chord: Chord) {
        if let Some(to) = self.seat.reading.take() {
            let refused = bindings::refused(chord, self.seat.alt_is_main);
            let refused = refused.map(|(word, _)| word);
            to.tell("keys", json!({ "keys": chord, "refused": refused }));
        }
    }

    /// Nothing is read any more, and whoever waited for it is told.
    pub(crate) fn give_up_reading(&mut self) {
        if let Some(to) = self.seat.reading.take() {
            to.tell("keys", json!({ "keys": null, "refused": null }));
        }
    }
}
