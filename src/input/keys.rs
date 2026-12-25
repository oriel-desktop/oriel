//! The keys: which of them the compositor keeps for itself, and where the
//! others go.

use protocols::wayland::wl_keyboard::{KeyState, KeymapFormat};
use protocols::wayland::{WlKeyboard, WlSurface};
use std::os::fd::AsFd;
use std::rc::Rc;
use xkbcommon::xkb::Keysym;

use super::bindings::{self, Action, Chord};
use super::keyboard::{KeymapFile, Mods};
use crate::scene::menu::MenuKey;
use crate::state::State;
use crate::wm::Mode;

const KEY_ESC: u32 = 1;
const KEY_ENTER: u32 = 28;
const KEY_UP: u32 = 103;
const KEY_LEFT: u32 = 105;
const KEY_RIGHT: u32 = 106;
const KEY_DOWN: u32 = 108;

impl State {
    pub(crate) fn keyboards_of(&self, surface: &WlSurface) -> Vec<WlKeyboard> {
        let client = surface.client().id();
        let owned =
            |keyboard: &&WlKeyboard| keyboard.client().id() == client && keyboard.is_alive();
        let keyboards = self.seat.keyboards.iter().map(|(keyboard, _)| keyboard);
        keyboards.filter(owned).cloned().collect()
    }

    /// Gives those of `keyboards` that were last given another keymap
    /// than `file` this one, which keys from somewhere else are read
    /// with. Returns whether any had to be: the modifiers of those start
    /// afresh with it, and need telling again.
    pub(crate) fn give_keymap(&mut self, keyboards: &[WlKeyboard], file: &Rc<KeymapFile>) -> bool {
        let mut given = false;
        for (keyboard, had) in &mut self.seat.keyboards {
            if !Rc::ptr_eq(had, file) && keyboards.contains(keyboard) {
                keyboard.keymap(KeymapFormat::XkbV1, file.fd.as_fd(), file.size);
                *had = file.clone();
                given = true;
            }
        }
        given
    }

    pub(crate) fn send_modifiers(&self, keyboards: &[WlKeyboard]) {
        let (depressed, latched, locked, group) = self.seat.keyboard.modifiers();
        let serial = self.server.next_serial();
        for keyboard in keyboards {
            keyboard.modifiers(serial, depressed, latched, locked, group);
        }
    }

    /// Announces the keyboard focus to keyboards of the focused client.
    pub fn send_keyboard_enter(&mut self, keyboards: &[WlKeyboard], surface: &WlSurface) {
        let file = self.seat.keyboard.file.clone();
        self.give_keymap(keyboards, &file);
        let keys = &self.seat.keyboard.pressed;
        let keys: Vec<u8> = keys.iter().flat_map(|key| key.to_ne_bytes()).collect();
        let serial = self.server.next_serial();
        for keyboard in keyboards {
            keyboard.enter(serial, surface, &keys);
        }
        self.send_modifiers(keyboards);
    }

    /// Whether a surface can be given the keyboard: it is there, and
    /// behind a lock nothing has the keyboard but the lock.
    pub(crate) fn may_have_keyboard(&self, surface: &WlSurface) -> bool {
        surface.is_alive() && (!self.locked() || self.is_lock_surface(surface))
    }

    pub fn set_keyboard_focus(&mut self, surface: Option<WlSurface>) {
        let surface = surface.filter(|surface| self.may_have_keyboard(surface));
        if self.seat.keyboard_focus == surface {
            return;
        }
        // The user went on to something else, whose keys are its own.
        self.give_up_reading();
        if let Some(old) = self.seat.keyboard_focus.take().filter(|old| old.is_alive()) {
            self.text_input_leave(&old);
            let serial = self.server.next_serial();
            for keyboard in self.keyboards_of(&old) {
                keyboard.leave(serial, &old);
            }
        }
        self.seat.keyboard_focus = surface.clone();
        if let Some(surface) = &surface {
            // The clipboard is announced before the focus itself.
            self.send_selection();
            self.send_keyboard_enter(&self.keyboards_of(surface), surface);
            self.text_input_enter(surface);
        }
        self.sync_pads();
        self.sync_input_method();
    }

    /// A key going down or up, by its evdev code.
    pub fn keyboard_key(&mut self, time: u32, code: u32, pressed: bool) {
        // It goes where things stand after what came before it.
        self.settle();
        let already = self.seat.keyboard.pressed.contains(&code);
        if pressed == already {
            return;
        }
        if pressed {
            self.dismiss_tip();
            self.ping_focused();
        }
        // A key that finds the screen dark only brings it back.
        let woken = self.note_input();
        let sym = self.seat.keyboard.base_sym(code);
        let held = self.seat.keyboard.mods();
        let mods_changed = self.seat.keyboard.key(code, pressed);
        let mods = self.seat.keyboard.mods();
        // Modifiers are tapped when the first key to move after one of
        // them went down is one that comes up.
        let tapped = self.seat.tap.take().filter(|_| !pressed);
        // The surface that has the keyboard asked for the keys that are
        // kept here: it gets them, all but the way to another console,
        // which is the way out whatever a program does.
        let inhibited = self.shortcuts_inhibited();
        if woken {
            if !pressed {
                self.seat.swallowed.retain(|&key| key != code);
            } else {
                // Its release is nobody's either, whatever happens until
                // then.
                self.seat.swallowed.push(code);
            }
            return;
        }
        if pressed && mods != held {
            self.seat.tap = Some(mods);
        }
        match tapped {
            Some(mods) if self.reading_keys() => self.keys_read(Chord { mods, sym: None }),
            Some(mods) if !inhibited => self.shortcut_tap(mods),
            _ => {}
        }
        if self.locked() {
            // The keys are those of the program that locks, all but the
            // way to another console; the way out of the desktop would
            // lead past the lock.
            let bound = bindings::lookup(mods, false, code, sym).filter(|_| pressed);
            if let Some(Action::SwitchVt(vt)) = bound {
                self.seat.swallowed.push(code);
                self.backend.switch_vt(vt);
            } else if self.shortcut_key(code, pressed, mods, sym) {
                // Told to the program it is a shortcut of.
            } else if let Some(index) = self.seat.swallowed.iter().position(|&key| key == code) {
                self.seat.swallowed.remove(index);
            } else {
                self.forward_key(time, code, pressed, mods_changed);
            }
            return;
        }
        // Keys that are read do nothing else, whatever they are for, but
        // for the way to another console. The modifiers held with them
        // are what they always are.
        if pressed && self.reading_keys() && !Keysym::new(sym).is_modifier_key() {
            self.seat.swallowed.push(code);
            match bindings::lookup(mods, false, code, sym) {
                Some(Action::SwitchVt(vt)) => self.backend.switch_vt(vt),
                _ => self.keys_read(Chord {
                    mods,
                    sym: Some(sym),
                }),
            }
            return;
        }
        // What a program is to be told is told whatever else the keys
        // would do here, but for what the compositor keeps for itself. A
        // key that went down as a shortcut comes up as one.
        let own = bindings::lookup(mods, self.seat.main_modifier(), code, sym).is_some();
        if !(pressed && (inhibited || own)) && self.shortcut_key(code, pressed, mods, sym) {
            return;
        }

        // An open menu takes the keys, all but those that only change
        // what other keys mean.
        if pressed && self.menu.is_some() && !mods_changed {
            self.seat.swallowed.push(code);
            let key = match code {
                KEY_ESC => Some(MenuKey::Close),
                KEY_UP => Some(MenuKey::Up),
                KEY_DOWN => Some(MenuKey::Down),
                KEY_LEFT => Some(MenuKey::Out),
                KEY_RIGHT => Some(MenuKey::In),
                KEY_ENTER => Some(MenuKey::Choose),
                _ => None,
            };
            if let Some(key) = key {
                self.menu_key(key);
            }
            return;
        }
        // While the overview is open, and nothing in front of it has the
        // keyboard, Escape and Enter leave it and the arrows turn to the
        // workspace beside, whatever else they do. The windows do not
        // have it then.
        let current = self.wm.current().id;
        let free = self.seat.keyboard_focus.is_none();
        if pressed && !mods_changed && free && self.overview_open(current) {
            let step = match code {
                KEY_ESC | KEY_ENTER => Some(None),
                KEY_LEFT | KEY_RIGHT => Some(Some(code == KEY_LEFT)),
                _ => None,
            };
            if let Some(step) = step {
                self.seat.swallowed.push(code);
                self.overview_key(step);
                return;
            }
        }
        if pressed {
            // While the switcher is open, the arrows move along its row,
            // whatever else they are bound to.
            if self.switcher_open() && matches!(code, KEY_LEFT | KEY_RIGHT) {
                self.seat.swallowed.push(code);
                self.step_switcher(code == KEY_LEFT);
                return;
            }
            let main = self.seat.main_modifier();
            let switching = self.seat.switching;
            let kept = |action: &Action| match action {
                Action::SwitchVt(_) => true,
                Action::SwitchWindow { .. } => switching && !inhibited,
                _ => !inhibited,
            };
            if let Some(action) = bindings::lookup(mods, main, code, sym).filter(kept) {
                self.seat.swallowed.push(code);
                self.run(action);
                return;
            }
        } else if let Some(index) = self.seat.swallowed.iter().position(|&key| key == code) {
            self.seat.swallowed.remove(index);
            return;
        }
        if self.switcher_open() && !mods.alt {
            // Letting go of Alt settles on the window that was reached.
            self.choose_switcher();
        }

        // An input method that wants the keys has them, and decides what
        // the application gets to see.
        self.fit_grab();
        if let Some(grab) = self.keyboard_grab() {
            let state = match pressed {
                true => KeyState::Pressed,
                false => KeyState::Released,
            };
            grab.key(self.server.next_serial(), time, code, state);
            if mods_changed {
                self.send_grab_modifiers();
            }
            return;
        }
        self.forward_key(time, code, pressed, mods_changed);
    }

    /// Hands a key to the surface that has the keyboard.
    fn forward_key(&mut self, time: u32, code: u32, pressed: bool, mods_changed: bool) {
        let state = match pressed {
            true => KeyState::Pressed,
            false => KeyState::Released,
        };
        let Some(surface) = self.seat.keyboard_focus.clone() else {
            return;
        };
        let keyboards = self.keyboards_of(&surface);
        let file = self.seat.keyboard.file.clone();
        if self.give_keymap(&keyboards, &file) {
            self.send_modifiers(&keyboards);
        }
        let serial = self.server.next_serial();
        for keyboard in &keyboards {
            keyboard.key(serial, time, code, state);
        }
        if mods_changed {
            self.send_modifiers(&keyboards);
        }
    }

    /// Tells the surface that has the keyboard that a key was pressed and
    /// let go with these modifiers held, though none of it was: how
    /// something else has a program paste, say. The key is one of the
    /// layout that has the symbol, which the surface is told is in use
    /// meanwhile. Nobody else sees it, and the modifiers are back to what
    /// they are after it.
    pub fn send_shortcut(&mut self, mods: Mods, sym: u32) -> Result<(), String> {
        let surface = self.seat.keyboard_focus.clone();
        let surface = surface.ok_or("nothing has the keyboard")?;
        let keyboard = &self.seat.keyboard;
        let (code, group) = keyboard
            .code_of(sym)
            .ok_or("no key in the layouts makes that")?;
        let (_, _, locked, _) = keyboard.modifiers();
        let held = keyboard.mask(mods);
        let file = keyboard.file.clone();
        let keyboards = self.keyboards_of(&surface);
        self.give_keymap(&keyboards, &file);
        let time = self.time_ms();
        for state in [KeyState::Pressed, KeyState::Released] {
            let serial = self.server.next_serial();
            for keyboard in &keyboards {
                keyboard.modifiers(serial, held, 0, locked, group);
                keyboard.key(serial, time, code, state);
            }
        }
        self.send_modifiers(&keyboards);
        Ok(())
    }

    /// Takes over modifier state from a host compositor, which also sees
    /// the keys pressed while this one did not have the focus.
    pub fn keyboard_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        self.seat
            .keyboard
            .set_modifiers(depressed, latched, locked, group);
        self.tell_modifiers();
    }

    /// Tells where the modifiers of the keyboard in use stand to the
    /// input method that has the keys, or else to the application that
    /// has the keyboard, with its keymap if it has another one.
    pub(crate) fn tell_modifiers(&mut self) {
        if self.keyboard_grab().is_some() {
            if !self.fit_grab() {
                self.send_grab_modifiers();
            }
        } else if let Some(surface) = self.seat.keyboard_focus.clone() {
            let keyboards = self.keyboards_of(&surface);
            let file = self.seat.keyboard.file.clone();
            self.give_keymap(&keyboards, &file);
            self.send_modifiers(&keyboards);
        }
    }

    /// Does what a key is bound to, or what is asked for in the same
    /// words some other way.
    pub fn run(&mut self, action: Action) {
        let focused = self.wm.focused();
        match (action, focused) {
            (Action::SwitchWindow { backwards }, _) => self.switch_window(backwards),
            (Action::SwitchVt(vt), _) => self.backend.switch_vt(vt),
            (Action::Quit, _) => {
                tracing::info!("quitting on request");
                self.running = false;
            }
            // A window being dragged is not sent away from under the
            // pointer: the pointer goes along with it.
            (Action::MoveToWorkspace(workspace), _) if self.carried().is_some() => {
                self.show_workspace(workspace);
            }
            (Action::Workspace(workspace), _) => {
                self.show_workspace(workspace);
            }
            (Action::NextWorkspace { backwards }, _) => {
                let count = self.wm.workspace_count();
                let step = if backwards { count - 1 } else { 1 };
                self.show_workspace((self.wm.active_workspace() + step) % count);
            }
            (Action::Close, Some(window)) => self.close_window(window),
            (Action::ToggleMaximize, Some(window)) => self.toggle_maximize(window),
            (Action::Maximize, Some(window)) => self.set_window_mode(window, Mode::Maximized),
            (Action::Lower, Some(window)) => match self.wm.get(window).map(|window| window.mode) {
                Some(Mode::Normal) => self.minimize_window(window),
                _ => self.set_window_mode(window, Mode::Normal),
            },
            (Action::Snap(side), Some(window)) => {
                // From the other half the way there leads through the
                // window's own size.
                let mode = match self.wm.get(window).map(|window| window.mode) {
                    Some(Mode::Half(other)) if other != side => Mode::Normal,
                    _ => Mode::Half(side),
                };
                self.set_window_mode(window, mode);
            }
            (Action::ToggleFullscreen, Some(window)) => {
                let mode = match self.wm.get(window) {
                    Some(w) if w.mode == Mode::Fullscreen => w.beneath,
                    _ => Mode::Fullscreen,
                };
                self.set_window_mode(window, mode);
            }
            (Action::Minimize, Some(window)) => self.minimize_window(window),
            (Action::MoveToWorkspace(workspace), Some(window)) => {
                self.move_along(window, workspace);
            }
            (_, None) => {}
        }
    }
}
