//! `input-method-v2` and `virtual-keyboard-v1`: the half of the input
//! method protocols that faces the program composing the text, such as
//! fcitx5.
//!
//! The other half is [`super::text_input`], where an application says
//! which text field the user is in. That field is described to the input
//! method here, and what the input method makes of the user's typing goes
//! back to the field. To see the typing at all, the input method grabs
//! the keyboard: from then on the keys go to it and not to the
//! application. A key it has no use for it presses again itself, on a
//! virtual keyboard, which reaches the application directly.
//!
//! An input method shows what it offers in a surface of its own, a popup
//! that the compositor puts next to the cursor of the text field.
//!
//! There is one input method at a time. Any program can ask to be it, and
//! one that is sees every key pressed; this is how the protocol is, and
//! the compositor does not yet tell programs apart to restrict it.
//!
//! Behind a lock there is no input method to speak of: it is told of no
//! text field, so that the password is not shown to it and nothing it
//! sends reaches the field, and the keys go past it. A virtual keyboard
//! reaches what has the keyboard then only if the program that locks
//! has it; any other could type into the lock.

use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;

use protocols::input_method_v2::zwp_input_method_v2::Error;
use protocols::input_method_v2::{
    ZwpInputMethodKeyboardGrabV2, ZwpInputMethodManagerV2, ZwpInputMethodV2,
    ZwpInputPopupSurfaceV2, zwp_input_method_keyboard_grab_v2, zwp_input_method_manager_v2,
    zwp_input_method_v2, zwp_input_popup_surface_v2,
};
use protocols::text_input_v3::ZwpTextInputV3;
use protocols::virtual_keyboard_v1::{
    ZwpVirtualKeyboardManagerV1, ZwpVirtualKeyboardV1, zwp_virtual_keyboard_manager_v1,
    zwp_virtual_keyboard_v1,
};
use protocols::wayland::wl_keyboard::{KeyState, KeymapFormat};
use protocols::wayland::{WlKeyboard, WlSeat, WlSurface};
use wire::Bind;

use crate::geometry::{Point, Rect};
use crate::input::keyboard::{Keyboard, KeymapFile};
use crate::protocol::compositor::Role;
use crate::protocol::text_input::{Edit, Field};
use crate::state::State;

/// The input method there is.
pub struct InputMethod {
    object: ZwpInputMethodV2,
    /// The text field it was last told about, with the text input the
    /// field is on; `None` while it is not active.
    told: Option<(ZwpTextInputV3, Field)>,
    /// How many times it was told that what it knows is complete. It
    /// names the count with what it does, and what was meant for an
    /// earlier state of things is dropped.
    dones: u32,
    /// What it asked for since its last commit.
    pending: Edit,
    /// Where the keys go while it wants them, with the keymap it was
    /// given last.
    grab: Option<(ZwpInputMethodKeyboardGrabV2, Rc<KeymapFile>)>,
    /// The surfaces it shows next to the cursor.
    popups: Vec<(ZwpInputPopupSurfaceV2, WlSurface)>,
}

impl Bind<ZwpInputMethodManagerV2> for State {}
impl Bind<ZwpVirtualKeyboardManagerV1> for State {}

impl State {
    /// The input method, if `object` is the one there is.
    fn input_method_of(&mut self, object: &ZwpInputMethodV2) -> Option<&mut InputMethod> {
        self.input_method
            .as_mut()
            .filter(|method| method.object == *object)
    }

    /// Tells the input method about the text field the user is in, when
    /// that is another one than it knows of or something about it is new.
    pub fn sync_input_method(&mut self) {
        let Some(method) = &self.input_method else {
            return;
        };
        let field = self.text_input_object().zip(self.text_input());
        let field = field.map(|(input, (field, _))| (input, field.clone()));
        // Behind a lock the field is a password.
        let field = field.filter(|_| !self.locked());
        if field == method.told {
            return;
        }
        let object = method.object.clone();
        let other_input = match (&method.told, &field) {
            (Some((old, _)), Some((new, _))) => old != new,
            _ => false,
        };
        let mut dones = 0;
        if method.told.is_some() && (field.is_none() || other_input) {
            object.deactivate();
            object.done();
            dones += 1;
        }
        if let Some((_, new)) = &field {
            if method.told.is_none() || other_input {
                object.activate();
            }
            if let Some(surrounding) = &new.surrounding {
                let (cursor, anchor) = (surrounding.cursor as u32, surrounding.anchor as u32);
                object.surrounding_text(&surrounding.text, cursor, anchor);
            }
            object.text_change_cause(new.cause);
            object.content_type(new.hint, new.purpose);
            object.done();
            dones += 1;
        }
        if let Some(method) = &mut self.input_method {
            method.told = field;
            method.dones = method.dones.wrapping_add(dones);
            // Whatever it was in the middle of was for the field as it was.
            method.pending = Edit::default();
        }
        self.place_input_popups();
    }

    /// Where the cursor of the text field is on the output, as far as the
    /// application said.
    fn text_cursor(&self) -> Option<Rect> {
        let (field, surface) = self.text_input()?;
        let data = self.surfaces.get(surface)?;
        let origin = match (&data.xdg, &data.layer) {
            (Some(xdg), _) => self.xdg_surface_origin(xdg)?,
            (None, Some(layer)) => self.layers.get(layer)?.rect.origin(),
            (None, None) => return None,
        };
        let cursor = field.cursor.unwrap_or_default();
        Some(cursor.translate(origin.x, origin.y))
    }

    /// Where the cursor of the text field is on the output, only if the
    /// application said where it is in the field.
    pub fn text_caret(&self) -> Option<Rect> {
        self.text_input()?.0.cursor?;
        self.text_cursor()
    }

    /// Where a popup of the input method goes: below the cursor of the
    /// text field, or above it where there is no room below, and never
    /// off the output sideways. `None` while there is nothing to show.
    fn input_popup_origin(&self, surface: &WlSurface) -> Option<Point> {
        self.input_method.as_ref()?.told.as_ref()?;
        let cursor = self.text_cursor()?;
        let size = self.surfaces.get(surface)?.size();
        let output = self.wm.screen_at(cursor.origin()).rect;
        let x = cursor.x.min(output.right() - size.w).max(output.x);
        let below = cursor.bottom();
        let y = match below + size.h > output.bottom() {
            true => (cursor.y - size.h).max(output.y),
            false => below,
        };
        Some(Point::new(x, y))
    }

    /// The popups of the input method that show, each with where it is.
    pub fn input_popups(&self) -> Vec<(WlSurface, Point)> {
        let popups = self.input_method.iter().flat_map(|method| &method.popups);
        let placed = popups.filter_map(|(_, surface)| {
            let has_content = self.surfaces.get(surface)?.current.content.is_some();
            let origin = self.input_popup_origin(surface)?;
            has_content.then(|| (surface.clone(), origin))
        });
        placed.collect()
    }

    /// Tells the popups where the cursor of the text field is, seen from
    /// where they are.
    fn place_input_popups(&self) {
        let Some(cursor) = self.text_cursor() else {
            return;
        };
        for (popup, surface) in self.input_method.iter().flat_map(|method| &method.popups) {
            if let Some(origin) = self.input_popup_origin(surface) {
                let seen = cursor.translate(-origin.x, -origin.y);
                popup.text_input_rectangle(seen.x, seen.y, seen.w, seen.h);
            }
        }
    }

    /// Where the keys go instead of to the application, while the input
    /// method wants them; behind a lock, nowhere.
    pub fn keyboard_grab(&self) -> Option<&ZwpInputMethodKeyboardGrabV2> {
        if self.locked() {
            return None;
        }
        let grab = self.input_method.as_ref()?.grab.as_ref();
        grab.map(|(grab, _)| grab)
    }

    /// Hands the grab the keymap in use if it was given another one,
    /// and then where the modifiers stand, which start afresh with it.
    /// Returns whether it had to be.
    pub fn fit_grab(&mut self) -> bool {
        let file = &self.seat.keyboard.file;
        let grab = self
            .input_method
            .as_mut()
            .and_then(|method| method.grab.as_mut());
        let Some((grab, had)) = grab.filter(|(_, had)| !Rc::ptr_eq(had, file)) else {
            return false;
        };
        grab.keymap(KeymapFormat::XkbV1, file.fd.as_fd(), file.size);
        *had = file.clone();
        self.send_grab_modifiers();
        true
    }

    /// Sends the grab the state of the modifiers.
    pub fn send_grab_modifiers(&self) {
        if let Some(grab) = self.keyboard_grab() {
            let (depressed, latched, locked, group) = self.seat.keyboard.modifiers();
            grab.modifiers(self.server.next_serial(), depressed, latched, locked, group);
        }
    }

    /// A surface is gone, which may have been a popup of the input method.
    pub fn input_method_surface_destroyed(&mut self, surface: &WlSurface) {
        if let Some(method) = &mut self.input_method {
            method.popups.retain(|(_, popup)| popup != surface);
        }
    }
}

impl zwp_input_method_manager_v2::Requests for State {
    fn get_input_method(
        &mut self,
        _: &ZwpInputMethodManagerV2,
        _seat: WlSeat,
        input_method: ZwpInputMethodV2,
    ) -> wire::Result {
        if self.input_method.is_some() {
            // There is one already. This one stays, and is of no use.
            input_method.unavailable();
            return Ok(());
        }
        self.input_method = Some(InputMethod {
            object: input_method,
            told: None,
            dones: 0,
            pending: Edit::default(),
            grab: None,
            popups: Vec::new(),
        });
        self.sync_input_method();
        Ok(())
    }
}

impl zwp_input_method_v2::Requests for State {
    fn commit_string(&mut self, this: &ZwpInputMethodV2, text: &str) -> wire::Result {
        if let Some(method) = self.input_method_of(this) {
            method.pending.commit = Some(text.to_string());
        }
        Ok(())
    }

    fn set_preedit_string(
        &mut self,
        this: &ZwpInputMethodV2,
        text: &str,
        cursor_begin: i32,
        cursor_end: i32,
    ) -> wire::Result {
        if let Some(method) = self.input_method_of(this) {
            method.pending.preedit = Some((text.to_string(), cursor_begin, cursor_end));
        }
        Ok(())
    }

    fn delete_surrounding_text(
        &mut self,
        this: &ZwpInputMethodV2,
        before_length: u32,
        after_length: u32,
    ) -> wire::Result {
        if let Some(method) = self.input_method_of(this) {
            method.pending.delete = Some((before_length, after_length));
        }
        Ok(())
    }

    fn commit(&mut self, this: &ZwpInputMethodV2, serial: u32) -> wire::Result {
        let Some(method) = self.input_method_of(this) else {
            return Ok(());
        };
        let edit = std::mem::take(&mut method.pending);
        // Meant for a field that has changed since, or for none at all.
        if serial == method.dones && method.told.is_some() {
            self.edit_text(&edit);
        }
        Ok(())
    }

    fn get_input_popup_surface(
        &mut self,
        this: &ZwpInputMethodV2,
        id: ZwpInputPopupSurfaceV2,
        surface: WlSurface,
    ) -> wire::Result {
        if !self.set_role(&surface, Role::InputPopup) {
            return Err(this.error(Error::Role, "the surface already has another role"));
        }
        if let Some(method) = self.input_method_of(this) {
            method.popups.push((id, surface));
            self.place_input_popups();
        }
        Ok(())
    }

    fn grab_keyboard(
        &mut self,
        this: &ZwpInputMethodV2,
        keyboard: ZwpInputMethodKeyboardGrabV2,
    ) -> wire::Result {
        if self.input_method_of(this).is_none() {
            return Ok(());
        }
        let file = &self.seat.keyboard.file;
        keyboard.keymap(KeymapFormat::XkbV1, file.fd.as_fd(), file.size);
        let repeat = self.config.keyboard;
        keyboard.repeat_info(repeat.repeat_rate, repeat.repeat_delay);
        let file = self.seat.keyboard.file.clone();
        if let Some(method) = self.input_method_of(this) {
            method.grab = Some((keyboard, file));
        }
        self.send_grab_modifiers();
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwpInputMethodV2) {
        let Some(method) = self.input_method_of(this) else {
            return;
        };
        let composing = method.told.is_some();
        self.input_method = None;
        if composing {
            // Nobody is left to finish what it was composing, which the
            // field would go on showing.
            let preedit = Some((String::new(), 0, 0));
            self.edit_text(&Edit {
                preedit,
                ..Edit::default()
            });
        }
    }
}

impl zwp_input_popup_surface_v2::Requests for State {
    fn destroyed(&mut self, this: &ZwpInputPopupSurfaceV2) {
        if let Some(method) = &mut self.input_method {
            method.popups.retain(|(popup, _)| popup != this);
        }
    }
}

impl zwp_input_method_keyboard_grab_v2::Requests for State {
    fn destroyed(&mut self, this: &ZwpInputMethodKeyboardGrabV2) {
        if let Some(method) = &mut self.input_method
            && method.grab.as_ref().is_some_and(|(grab, _)| grab == this)
        {
            method.grab = None;
        }
    }
}

impl zwp_virtual_keyboard_manager_v1::Requests for State {
    fn create_virtual_keyboard(
        &mut self,
        _: &ZwpVirtualKeyboardManagerV1,
        _seat: WlSeat,
        id: ZwpVirtualKeyboardV1,
    ) -> wire::Result {
        self.virtual_keyboards.insert(&id, None);
        Ok(())
    }
}

impl State {
    /// The keyboards of the application that has the focus, given the
    /// keymap of a virtual keyboard and where its modifiers stand: what
    /// its keys and modifiers go to. With them whether they had to be
    /// given it, and so were told its modifiers.
    fn virtual_target(
        &mut self,
        this: &ZwpVirtualKeyboardV1,
        what: &str,
    ) -> Result<Option<(Vec<WlKeyboard>, bool)>, wire::Error> {
        let Some(Some(keyboard)) = self.virtual_keyboards.get(this) else {
            let error = zwp_virtual_keyboard_v1::Error::NoKeymap;
            return Err(this.error(error, format!("{what} before there is a keymap")));
        };
        let file = keyboard.file.clone();
        let Some(surface) = self.seat.keyboard_focus.clone() else {
            return Ok(None);
        };
        if !self.may_reach(this.client()) {
            return Ok(None);
        }
        let keyboards = self.keyboards_of(&surface);
        let given = self.give_keymap(&keyboards, &file);
        if given {
            self.send_virtual_modifiers(this, &keyboards);
        }
        Ok(Some((keyboards, given)))
    }

    fn send_virtual_modifiers(&self, this: &ZwpVirtualKeyboardV1, keyboards: &[WlKeyboard]) {
        if let Some(Some(keyboard)) = self.virtual_keyboards.get(this) {
            let (depressed, latched, locked, group) = keyboard.modifiers();
            let serial = self.server.next_serial();
            for keyboard in keyboards {
                keyboard.modifiers(serial, depressed, latched, locked, group);
            }
        }
    }
}

impl zwp_virtual_keyboard_v1::Requests for State {
    /// The keys of a virtual keyboard are read with the keymap it gives,
    /// which the application is handed before them where it has another
    /// one. An input method most often gives the one the keyboard has,
    /// and then nothing needs handing.
    fn keymap(
        &mut self,
        this: &ZwpVirtualKeyboardV1,
        _format: KeymapFormat,
        fd: OwnedFd,
        size: u32,
    ) -> wire::Result {
        let keyboard = Keyboard::from_file(fd, size).map(|mut keyboard| {
            keyboard.share_file(&self.seat.keyboard);
            keyboard
        });
        // A keymap that is no use leaves the keyboard without one, and its
        // keys are then refused.
        let keyboard = keyboard
            .inspect_err(|err| tracing::warn!("a virtual keyboard's keymap: {err}"))
            .ok();
        self.virtual_keyboards.insert(this, keyboard);
        Ok(())
    }

    /// The key goes to the application that has the keyboard as it is:
    /// past the input method, whose key it most likely is, and past the
    /// compositor's own bindings.
    fn key(
        &mut self,
        this: &ZwpVirtualKeyboardV1,
        time: u32,
        key: u32,
        state: u32,
    ) -> wire::Result {
        let pressed = state != 0;
        let changed = match self.virtual_keyboards.get_mut(this) {
            Some(Some(keyboard)) => keyboard.key(key, pressed),
            _ => false,
        };
        let Some((keyboards, _)) = self.virtual_target(this, "a key")? else {
            return Ok(());
        };
        let state = match pressed {
            false => KeyState::Released,
            true => KeyState::Pressed,
        };
        let serial = self.server.next_serial();
        for keyboard in &keyboards {
            keyboard.key(serial, time, key, state);
        }
        if changed {
            self.send_virtual_modifiers(this, &keyboards);
        }
        Ok(())
    }

    fn modifiers(
        &mut self,
        this: &ZwpVirtualKeyboardV1,
        mods_depressed: u32,
        mods_latched: u32,
        mods_locked: u32,
        group: u32,
    ) -> wire::Result {
        if let Some(Some(keyboard)) = self.virtual_keyboards.get_mut(this) {
            keyboard.set_modifiers(mods_depressed, mods_latched, mods_locked, group);
        }
        let Some((keyboards, told)) = self.virtual_target(this, "modifiers")? else {
            return Ok(());
        };
        if !told {
            self.send_virtual_modifiers(this, &keyboards);
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwpVirtualKeyboardV1) {
        self.virtual_keyboards.remove(this);
    }
}
