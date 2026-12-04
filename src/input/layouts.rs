//! Keyboard layouts: which keymap the keys of each keyboard are read
//! with, and turning from one of its layouts to another.
//!
//! Keyboards come in groups whose keys mean the same: every keyboard is
//! in one, but for those that the settings give layouts of their own
//! ([`crate::settings`]), each of which is a group by itself. Each group
//! has a keymap and a state of its own: the modifiers held on one
//! keyboard of it count for the others, and the layout one turns to is
//! that of all of them. The group the last key came from is the one in
//! use ([`super::Seat::keyboard`]); a key from another one makes that
//! the one in use, and the application that has the keyboard is handed
//! its keymap before the key.

use std::mem;

use protocols::wayland::WlKeyboard;

use super::keyboard::{Keyboard, Leds, device_name};
use super::{Device, Group};
use crate::settings;
use crate::state::State;

impl State {
    /// A key of a keyboard the backend tells apart from the others,
    /// read with the keymap of its group.
    pub fn device_key(&mut self, device: u32, time: u32, code: u32, pressed: bool) {
        let mut devices = self.seat.devices.iter_mut();
        if let Some(plugged) = devices.find(|plugged| plugged.id == device) {
            plugged.typed |= writes(code);
            let name = plugged.name.clone();
            self.seat.last_device = Some(device);
            self.use_group(self.group_of(&name));
        }
        self.keyboard_key(time, code, pressed);
    }

    /// The group of a keyboard by its name, or that of every keyboard
    /// for `None`, with its keymap.
    pub(crate) fn group(&self, name: Option<&str>) -> (&Group, &Keyboard) {
        let of = name.and_then(|name| self.group_of(name));
        let mut others = self.seat.others.iter();
        match others.find(|(group, _)| group.of == of && self.seat.group.of != of) {
            Some((group, keyboard)) => (group, keyboard),
            None => (&self.seat.group, &self.seat.keyboard),
        }
    }

    /// Which group a keyboard is in, by its name.
    fn group_of(&self, name: &str) -> Option<String> {
        let own = self.seat.others.iter().map(|(group, _)| group);
        let groups = std::iter::once(&self.seat.group).chain(own);
        groups
            .filter_map(|group| group.of.clone())
            .find(|of| of == name)
    }

    /// Makes a group the one in use, which it is until keys come from
    /// another. Those that hear of keys are handed its keymap when they
    /// next do.
    fn use_group(&mut self, of: Option<String>) {
        if self.seat.group.of == of {
            return;
        }
        let others = self.seat.others.iter();
        if let Some(index) = others
            .map(|(group, _)| &group.of)
            .position(|other| *other == of)
        {
            self.swap_in(index);
        }
    }

    /// Makes one of the other groups the one in use, and the one that
    /// was one of the others.
    fn swap_in(&mut self, index: usize) {
        let (group, keyboard) = &mut self.seat.others[index];
        mem::swap(group, &mut self.seat.group);
        mem::swap(keyboard, &mut self.seat.keyboard);
    }

    pub fn keyboard_added(&mut self, device: u32, name: &str) {
        let name = device_name(name);
        tracing::debug!("keyboard {device}: {name}");
        let typed = false;
        self.seat.devices.push(Device {
            id: device,
            name,
            typed,
        });
        self.sync_keyboards();
    }

    pub fn keyboard_removed(&mut self, device: u32) {
        self.seat.devices.retain(|plugged| plugged.id != device);
        if self.seat.last_device == Some(device) {
            self.seat.last_device = None;
        }
        self.sync_keyboards();
    }

    /// The lights each keyboard is to have lit, by its number: those
    /// the keymap of its group says are. Caps Lock turned on on one
    /// lights it on those that are read the same, and not on the others.
    pub fn leds(&self) -> Vec<(u32, Leds)> {
        let devices = self.seat.devices.iter();
        let lit = |device: &Device| (device.id, self.group(Some(&device.name)).1.leds());
        devices.map(lit).collect()
    }

    /// Has each keyboard light the lights it is to.
    pub fn sync_leds(&mut self) {
        for (device, leds) in self.leds() {
            self.backend.set_leds(device, leds);
        }
    }

    /// Decides what the keys of every keyboard mean, or of one by its
    /// name, and has them mean that from now on. `None` has the one
    /// mean what every keyboard does again. What xkb can make no keymap
    /// of is refused.
    pub fn set_keyboard(
        &mut self,
        name: Option<&str>,
        names: Option<settings::Keyboard>,
    ) -> Result<(), String> {
        if let Some(names) = &names {
            Keyboard::from_names(names)?;
        }
        let written = self.settings.set_keyboard(name, names);
        self.sync_keyboards();
        written
    }

    /// Makes the groups what the settings and the keyboards plugged in
    /// have them be. A group that is as it was stays as it is, with the
    /// layout it is turned to.
    pub fn sync_keyboards(&mut self) {
        let mut wanted = vec![Group {
            of: None,
            names: self.settings.keyboard(None).cloned().unwrap_or_default(),
        }];
        for Device { name, .. } in &self.seat.devices {
            let Some(names) = self.settings.keyboard(Some(name)) else {
                continue;
            };
            if !wanted.iter().any(|group| group.of.as_ref() == Some(name)) {
                let (of, names) = (Some(name.clone()), names.clone());
                wanted.push(Group { of, names });
            }
        }
        self.seat.others.retain(|(group, _)| wanted.contains(group));
        let in_use = self.seat.group.clone();
        for group in wanted.iter().filter(|group| **group != in_use) {
            if self.seat.others.iter().any(|(other, _)| other == group) {
                continue;
            }
            let keyboard = Keyboard::from_names(&group.names).or_else(|err| {
                tracing::warn!("the layouts of {:?}: {err}", group.of);
                // Every keyboard has a keymap; one of its own it can do
                // without.
                match group.of {
                    None => Keyboard::from_environment(),
                    Some(_) => Err(err),
                }
            });
            if let Ok(keyboard) = keyboard {
                self.seat.others.push((group.clone(), keyboard));
            }
        }
        if wanted.contains(&in_use) {
            return;
        }
        // The group in use is no more, or not as it was: the keys of its
        // keyboard are read as its group says now, or as every
        // keyboard's are.
        let others = self.seat.others.iter();
        let mut index = others.clone().position(|(group, _)| group.of == in_use.of);
        index = index.or_else(|| others.clone().position(|(group, _)| group.of.is_none()));
        if let Some(index) = index {
            self.swap_in(index);
            self.seat.others.swap_remove(index);
            self.keymap_changed();
        }
    }

    /// Replaces the keymap in use, as a host compositor does.
    pub fn set_keymap(&mut self, mut keyboard: Keyboard) {
        keyboard.pressed = mem::take(&mut self.seat.keyboard.pressed);
        self.seat.keyboard = keyboard;
        self.keymap_changed();
    }

    /// Hands the keymap in use to every keyboard, and to the input
    /// method that has the keys. The keys that are down stay down.
    fn keymap_changed(&mut self) {
        let file = self.seat.keyboard.file.clone();
        let keyboards = self.seat.keyboards.iter();
        let keyboards: Vec<WlKeyboard> = keyboards.map(|(keyboard, _)| keyboard.clone()).collect();
        self.give_keymap(&keyboards, &file);
        if let Some(surface) = self.seat.keyboard_focus.clone() {
            self.send_modifiers(&self.keyboards_of(&surface));
        }
        self.fit_grab();
    }

    /// Turns keyboards to another of their layouts: `next`, `prev` or
    /// one by its number, counted from 0. Which keyboards: `current`,
    /// those of the group in use; `all`; or the group of one by name.
    pub fn switch_layout(&mut self, which: &str, to: &str) -> Result<(), String> {
        let turn = |keyboard: &mut Keyboard| -> Result<(), String> {
            let (layout, count) = (keyboard.layout(), keyboard.layout_count());
            let layout = match to {
                "next" => (layout + 1) % count,
                "prev" => (layout + count - 1) % count,
                number => match number.parse() {
                    Ok(number) if number < count => number,
                    _ => return Err(format!("there is no layout `{to}`")),
                },
            };
            keyboard.set_layout(layout);
            Ok(())
        };
        match which {
            "current" => turn(&mut self.seat.keyboard)?,
            "all" => {
                turn(&mut self.seat.keyboard)?;
                for (_, keyboard) in &mut self.seat.others {
                    turn(keyboard)?;
                }
            }
            name => {
                let mut devices = self.seat.devices.iter();
                if !devices.any(|device| device.name == name) {
                    return Err(format!("there is no keyboard `{name}`"));
                }
                let of = self.group_of(name);
                match self
                    .seat
                    .others
                    .iter_mut()
                    .find(|(group, _)| group.of == of)
                {
                    Some((_, keyboard)) => return turn(keyboard),
                    None => turn(&mut self.seat.keyboard)?,
                }
            }
        }
        self.tell_modifiers();
        Ok(())
    }
}

/// Whether a key writes a letter, a digit or a space, by its evdev code,
/// in whatever layout: those of the rows of letters and of digits.
fn writes(code: u32) -> bool {
    matches!(code, 2..=11 | 16..=25 | 30..=38 | 44..=50 | 57)
}
