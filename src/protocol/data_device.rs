//! `wl_data_device_manager` and friends: the clipboard, and dragging things
//! from one client to another.
//!
//! Either way the compositor only brings the two sides together: it says
//! who offers what, and hands the pipe the receiver opened to the source,
//! which writes the data into it. What the clipboard holds may have come
//! through another protocol; that is in [`super::selection`].
//!
//! A drag takes the pointer for as long as a button is held. Instead of
//! pointer events, the client under the pointer gets `enter`, `motion` and
//! `leave` on its data devices, and the two sides settle on a MIME type
//! and on an action. Letting go over a client that accepted is a drop.

use std::os::fd::{AsFd, OwnedFd};

use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::Shape;
use protocols::wayland::wl_data_device_manager::DndAction;
use protocols::wayland::{
    WlDataDevice, WlDataDeviceManager, WlDataOffer, WlDataSource, WlSeat, WlSurface,
    wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
};
use wire::{Bind, ClientId, ObjectMap};

use super::selection::{Holder, Which};
use crate::geometry::Point;
use crate::input::{Cursor, Grab, Hit};
use crate::state::State;

/// What a client offers, for the clipboard or for a drag.
#[derive(Default)]
struct Source {
    mimes: Vec<String>,
    /// What may happen to the data when it is dropped.
    actions: DndAction,
}

/// A drag in progress.
pub struct Drag {
    /// Without one the drag stays inside the client that started it, which
    /// knows itself what is being dragged.
    source: Option<WlDataSource>,
    origin: ClientId,
    /// Drawn at the pointer.
    icon: Option<WlSurface>,
    /// The surface under the pointer, which is told about the drag.
    focus: Option<WlSurface>,
    /// What that surface's client was offered, once per data device.
    offers: Vec<WlDataOffer>,
    /// The target named a MIME type it takes.
    accepted: bool,
    /// The actions the target can do and the one it would rather.
    wanted: (DndAction, DndAction),
    /// What both sides can agree on.
    action: DndAction,
}

#[derive(Default)]
pub struct DataState {
    devices: Vec<WlDataDevice>,
    sources: ObjectMap<WlDataSource, Source>,
    /// Each offer with the source it stands for.
    offers: ObjectMap<WlDataOffer, Holder>,
    drag: Option<Drag>,
    /// Offers that were dropped: their sources are waiting to hear that
    /// the target is done.
    dropped: Vec<(WlDataOffer, WlDataSource)>,
}

impl DataState {
    /// The source of the drag in progress, if it has one.
    pub(super) fn dragged_source(&self) -> Option<&WlDataSource> {
        self.drag.as_ref()?.source.as_ref()
    }

    /// The icon of the drag in progress.
    pub fn drag_icon(&self) -> Option<&WlSurface> {
        self.drag.as_ref()?.icon.as_ref()
    }

    pub(super) fn mimes(&self, source: &WlDataSource) -> &[String] {
        let source = self.sources.get(source);
        source.map_or(&[], |source| source.mimes.as_slice())
    }
}

/// The cursor of a drag that carries data: what letting go here would do
/// with it, which is for the two sides to agree on and for whoever is
/// dragging to know.
fn drag_cursor(action: DndAction) -> Cursor {
    Cursor::Shape(match action {
        DndAction::COPY => Shape::Copy,
        DndAction::MOVE => Shape::Move,
        DndAction::ASK => Shape::DndAsk,
        _ => Shape::NoDrop,
    })
}

/// The action for a drop, given what the source allows, what the target
/// can do and what it would rather do.
fn choose_action(source: DndAction, target: DndAction, preferred: DndAction) -> DndAction {
    let both = DndAction(source.0 & target.0);
    let order = [preferred, DndAction::COPY, DndAction::MOVE, DndAction::ASK];
    let possible = |action: &DndAction| *action != DndAction::NONE && both.contains(*action);
    order.into_iter().find(possible).unwrap_or(DndAction::NONE)
}

impl State {
    /// Tells a client what the clipboard holds.
    pub(super) fn send_clipboard(&mut self, client: ClientId) {
        let holder = self.selection(Which::Clipboard);
        for device in self.data_devices_of(client) {
            let offer = holder.as_ref().map(|holder| self.offer(&device, holder));
            device.selection(offer.as_ref());
        }
    }

    fn data_devices_of(&self, client: ClientId) -> Vec<WlDataDevice> {
        let owned = |device: &&WlDataDevice| device.client().id() == client && device.is_alive();
        self.data.devices.iter().filter(owned).cloned().collect()
    }

    /// Announces what a source has to one data device.
    fn offer(&mut self, device: &WlDataDevice, source: &Holder) -> WlDataOffer {
        let offer = device.data_offer::<State>();
        for mime in self.mimes_of(source) {
            offer.offer(&mime);
        }
        self.data.offers.insert(&offer, source.clone());
        offer
    }

    /// Follows the pointer during a drag: tells the surface under it, and
    /// the one it left.
    pub fn drag_motion(&mut self, time: u32) {
        let point = self.seat.pointer_point();
        if let Some((window, offset)) = self.dragged_offset() {
            self.drag_move(window, offset, point);
            self.follow_snap();
        }
        let Some(drag) = &self.data.drag else {
            return;
        };
        let target = match self.hit_test(point.x, point.y) {
            // A drag without a source means something only to its client.
            Hit::Surface {
                surface, origin, ..
            } if drag.source.is_some() || surface.client().id() == drag.origin => {
                Some((surface, origin))
            }
            _ => None,
        };
        let surface = target.as_ref().map(|(surface, _)| surface);
        if surface != drag.focus.as_ref() {
            self.drag_leave();
            if let Some((surface, origin)) = target {
                self.drag_enter(surface, origin);
            }
        } else if let Some((surface, origin)) = target {
            let (x, y) = self.surface_position(origin);
            for device in self.data_devices_of(surface.client().id()) {
                device.motion(time, x, y);
            }
        }
    }

    fn drag_enter(&mut self, surface: WlSurface, origin: Point) {
        let Some(source) = self.data.drag.as_ref().map(|drag| drag.source.clone()) else {
            return;
        };
        let actions = source
            .as_ref()
            .and_then(|source| self.data.sources.get(source));
        let actions = actions.map_or(DndAction::NONE, |source| source.actions);
        let (x, y) = self.surface_position(origin);
        let serial = self.server.next_serial();
        let mut offers = Vec::new();
        for device in self.data_devices_of(surface.client().id()) {
            let offer = source.as_ref().map(|source| {
                let offer = self.offer(&device, &Holder::Data(source.clone()));
                offer.source_actions(actions);
                offer
            });
            device.enter(serial, &surface, x, y, offer.as_ref());
            offers.extend(offer);
        }
        if let Some(drag) = &mut self.data.drag {
            drag.focus = Some(surface);
            drag.offers = offers;
        }
    }

    /// The pointer is no longer over the surface that was told about the
    /// drag, and whatever was agreed with it is off.
    fn drag_leave(&mut self) {
        let Some(drag) = &mut self.data.drag else {
            return;
        };
        let focus = drag.focus.take().filter(|focus| focus.is_alive());
        drag.offers.clear();
        drag.wanted = (DndAction::NONE, DndAction::NONE);
        if std::mem::take(&mut drag.accepted)
            && let Some(source) = &drag.source
        {
            source.target(None);
        }
        self.negotiate();
        if let Some(focus) = focus {
            for device in self.data_devices_of(focus.client().id()) {
                device.leave();
            }
        }
    }

    /// Settles on an action again and tells both sides if it is a new one.
    fn negotiate(&mut self) {
        let Some(drag) = &mut self.data.drag else {
            return;
        };
        let Some(source) = &drag.source else {
            return;
        };
        let allowed = self.data.sources.get(source);
        let allowed = allowed.map_or(DndAction::NONE, |source| source.actions);
        let action = choose_action(allowed, drag.wanted.0, drag.wanted.1);
        if action != drag.action {
            drag.action = action;
            source.action(action);
            for offer in &drag.offers {
                offer.action(action);
            }
            self.seat.cursor = drag_cursor(action);
        }
    }

    /// The buttons are up: a drop, if the target under the pointer takes
    /// what is dragged, and the end of the drag either way.
    pub fn end_drag(&mut self) {
        let Some(mut drag) = self.data.drag.take() else {
            return;
        };
        self.seat.cursor = Cursor::Default;
        let focus = drag.focus.take().filter(|focus| focus.is_alive());
        let devices = match &focus {
            Some(focus) => self.data_devices_of(focus.client().id()),
            None => Vec::new(),
        };
        // Targets from before version 3 do not choose an action.
        let old = drag.offers.iter().any(|offer| offer.version() < 3);
        let agreed = drag.accepted && (drag.action != DndAction::NONE || old);
        match &drag.source {
            Some(source) if focus.is_some() && agreed => {
                for device in &devices {
                    device.drop();
                }
                source.dnd_drop_performed();
                let dropped = drag.offers.drain(..).map(|offer| (offer, source.clone()));
                self.data.dropped.extend(dropped);
            }
            Some(source) => source.cancelled(),
            None => {
                for device in &devices {
                    device.drop();
                }
            }
        }
        for device in &devices {
            device.leave();
        }
    }

    /// Gives up a drag whose source is gone.
    fn cancel_drag(&mut self) {
        self.drag_leave();
        self.data.drag = None;
        self.seat.cursor = Cursor::Default;
        if self.seat.grab == Grab::Drag {
            self.seat.grab = Grab::None;
            self.update_pointer_focus(self.time_ms());
        }
    }

    /// Forgets a surface that is going away.
    pub fn data_surface_destroyed(&mut self, surface: &WlSurface) {
        let Some(drag) = &mut self.data.drag else {
            return;
        };
        if drag.icon.as_ref() == Some(surface) {
            drag.icon = None;
        }
        if drag.focus.as_ref() == Some(surface) {
            // Nobody is left to hear that the pointer went, but the source
            // has to know that nothing is agreed any more.
            drag.focus = None;
            self.drag_leave();
        }
    }
}

impl Bind<WlDataDeviceManager> for State {}

impl wl_data_device_manager::Requests for State {
    fn create_data_source(&mut self, _: &WlDataDeviceManager, id: WlDataSource) -> wire::Result {
        self.data.sources.insert(&id, Source::default());
        Ok(())
    }

    fn get_data_device(
        &mut self,
        _: &WlDataDeviceManager,
        id: WlDataDevice,
        _seat: WlSeat,
    ) -> wire::Result {
        let client = id.client().id();
        self.data.devices.push(id);
        // A client that already has the focus learns of it right away.
        let focus = self.seat.keyboard_focus.as_ref();
        if focus.is_some_and(|focus| focus.client().id() == client) {
            self.send_clipboard(client);
        }
        Ok(())
    }
}

impl wl_data_source::Requests for State {
    fn offer(&mut self, this: &WlDataSource, mime_type: &str) -> wire::Result {
        self.data.sources[this].mimes.push(mime_type.to_string());
        Ok(())
    }

    fn set_actions(&mut self, this: &WlDataSource, actions: DndAction) -> wire::Result {
        self.data.sources[this].actions = actions;
        Ok(())
    }

    fn destroyed(&mut self, this: &WlDataSource) {
        self.data.sources.remove(this);
        self.data.dropped.retain(|(_, source)| source != this);
        let dragged = |drag: &Drag| drag.source.as_ref() == Some(this);
        if self.data.drag.as_ref().is_some_and(dragged) {
            self.cancel_drag();
        }
        self.source_gone(&Holder::Data(this.clone()));
    }
}

impl wl_data_device::Requests for State {
    fn start_drag(
        &mut self,
        _: &WlDataDevice,
        source: Option<WlDataSource>,
        origin: WlSurface,
        icon: Option<WlSurface>,
        _serial: u32,
    ) -> wire::Result {
        // Only what the user is holding can be dragged: with a button,
        // or with a finger, which is the pointer from then on.
        let client = origin.client().id();
        let free = self.seat.grab == Grab::None;
        let held = self.holds_pointer(client)
            || self.touch_to_pointer(client)
            || self.tool_to_pointer(client);
        if !free || !held {
            if let Some(source) = source {
                source.cancelled();
            }
            return Ok(());
        }
        if let Some(icon) = icon.as_ref().and_then(|icon| self.surfaces.get_mut(icon)) {
            // The icon starts with its corner at the pointer.
            icon.offset = Point::default();
        }
        self.release_pointer_focus();
        if source.is_some() {
            self.seat.cursor = drag_cursor(DndAction::NONE);
        }
        self.seat.grab = Grab::Drag;
        self.data.drag = Some(Drag {
            source,
            origin: client,
            icon,
            focus: None,
            offers: Vec::new(),
            accepted: false,
            wanted: (DndAction::NONE, DndAction::NONE),
            action: DndAction::NONE,
        });
        self.drag_motion(self.time_ms());
        self.start_carrying();
        Ok(())
    }

    fn set_selection(
        &mut self,
        _: &WlDataDevice,
        source: Option<WlDataSource>,
        _serial: u32,
    ) -> wire::Result {
        if let Some(source) = &source {
            self.only_for_dragging(source)?;
        }
        self.select(Which::Clipboard, source.map(Holder::Data));
        Ok(())
    }

    fn destroyed(&mut self, this: &WlDataDevice) {
        self.data.devices.retain(|device| device != this);
    }
}

impl wl_data_offer::Requests for State {
    fn accept(
        &mut self,
        this: &WlDataOffer,
        _serial: u32,
        mime_type: Option<&str>,
    ) -> wire::Result {
        if let Some(drag) = &mut self.data.drag
            && drag.offers.contains(this)
        {
            drag.accepted = mime_type.is_some();
            if let Some(source) = &drag.source {
                source.target(mime_type);
            }
        }
        Ok(())
    }

    fn receive(&mut self, this: &WlDataOffer, mime_type: &str, fd: OwnedFd) -> wire::Result {
        // The source writes straight into the pipe the receiver opened.
        if let Some(source) = self.data.offers.get(this) {
            source.send(mime_type, fd.as_fd());
        }
        Ok(())
    }

    fn finish(&mut self, this: &WlDataOffer) -> wire::Result {
        let dropped = &mut self.data.dropped;
        if let Some(index) = dropped.iter().position(|(offer, _)| offer == this) {
            let (_, source) = dropped.remove(index);
            source.dnd_finished();
        }
        Ok(())
    }

    fn set_actions(
        &mut self,
        this: &WlDataOffer,
        actions: DndAction,
        preferred: DndAction,
    ) -> wire::Result {
        let one_of = preferred.0.count_ones() <= 1 && actions.contains(preferred);
        if actions.0 > 7 || !one_of {
            return Err(this.error(
                wl_data_offer::Error::InvalidAction,
                "the preferred action must be one of the actions",
            ));
        }
        if let Some(drag) = &mut self.data.drag
            && drag.offers.contains(this)
        {
            drag.wanted = (actions, preferred);
            self.negotiate();
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &WlDataOffer) {
        self.data.offers.remove(this);
        let dropped = &mut self.data.dropped;
        if let Some(index) = dropped.iter().position(|(offer, _)| offer == this) {
            // Dropped, and thrown away without saying that it went well.
            let (offer, source) = dropped.remove(index);
            if offer.version() >= 3 {
                source.cancelled();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_action_is_the_preferred_one_where_both_sides_allow_it() {
        let (copy, moving, ask) = (DndAction::COPY, DndAction::MOVE, DndAction::ASK);
        let none = DndAction::NONE;
        assert_eq!(choose_action(copy | moving, copy | moving, moving), moving);
        // Not allowed by the source: the next best thing.
        assert_eq!(choose_action(copy, copy | moving, moving), copy);
        assert_eq!(choose_action(moving | ask, moving | ask, none), moving);
        assert_eq!(choose_action(copy, moving, moving), none);
        assert_eq!(choose_action(copy | moving, none, none), none);
    }
}
