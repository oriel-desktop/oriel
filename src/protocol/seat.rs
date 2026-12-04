//! `wl_seat`, `wl_pointer`, `wl_keyboard` and `wl_touch`. Where events go is decided in
//! [`crate::input`]; this is only the bookkeeping of the protocol objects.

use std::os::fd::AsFd;

use protocols::wayland::wl_keyboard::KeymapFormat;
use protocols::wayland::{
    WlKeyboard, WlPointer, WlSeat, WlSurface, WlTouch, wl_keyboard, wl_pointer, wl_seat, wl_touch,
};
use wire::{Bind, GlobalName};

use crate::geometry::Point;
use crate::input::Cursor;
use crate::protocol::compositor::Role;
use crate::state::State;

impl Bind<WlSeat> for State {
    fn bind(&mut self, this: &WlSeat, _global: GlobalName) -> wire::Result {
        this.capabilities(self.seat.capabilities());
        this.name("seat0");
        self.seat.seats.push(this.clone());
        Ok(())
    }
}

impl wl_seat::Requests for State {
    fn get_pointer(&mut self, _: &WlSeat, id: WlPointer) -> wire::Result {
        self.seat.pointers.push(id);
        Ok(())
    }

    fn get_keyboard(&mut self, _: &WlSeat, id: WlKeyboard) -> wire::Result {
        let file = self.seat.keyboard.file.clone();
        id.keymap(KeymapFormat::XkbV1, file.fd.as_fd(), file.size);
        let keyboard = self.config.keyboard;
        id.repeat_info(keyboard.repeat_rate, keyboard.repeat_delay);
        self.seat.keyboards.push((id.clone(), file));
        // A client that already has the focus learns about it right away.
        if let Some(focus) = self.seat.keyboard_focus.clone()
            && focus.client().id() == id.client().id()
        {
            self.send_keyboard_enter(&[id], &focus);
        }
        Ok(())
    }

    fn get_touch(&mut self, _: &WlSeat, id: WlTouch) -> wire::Result {
        // Without a touch screen it never hears of anything.
        self.seat.touches.push(id);
        Ok(())
    }

    fn destroyed(&mut self, this: &WlSeat) {
        self.seat.seats.retain(|seat| seat != this);
    }
}

impl wl_pointer::Requests for State {
    fn set_cursor(
        &mut self,
        this: &WlPointer,
        _serial: u32,
        surface: Option<WlSurface>,
        hotspot_x: i32,
        hotspot_y: i32,
    ) -> wire::Result {
        // Only the client under the pointer decides what the cursor is.
        let focused = self.seat.focus.as_ref();
        if focused.is_none_or(|focus| focus.surface.client().id() != this.client().id()) {
            return Ok(());
        }
        self.seat.cursor = match surface {
            None => Cursor::Hidden,
            Some(surface) => {
                if !self.set_role(&surface, Role::Cursor) {
                    let error = wl_pointer::Error::Role;
                    return Err(this.error(error, "the surface already has another role"));
                }
                Cursor::Surface {
                    surface,
                    hotspot: Point::new(hotspot_x, hotspot_y),
                }
            }
        };
        Ok(())
    }

    fn destroyed(&mut self, this: &WlPointer) {
        self.seat.pointers.retain(|pointer| pointer != this);
    }
}

impl wl_keyboard::Requests for State {
    fn destroyed(&mut self, this: &WlKeyboard) {
        self.seat.keyboards.retain(|(keyboard, _)| keyboard != this);
    }
}

impl wl_touch::Requests for State {
    fn destroyed(&mut self, this: &WlTouch) {
        self.seat.touches.retain(|touch| touch != this);
    }
}
