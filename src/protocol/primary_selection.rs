//! `primary-selection`: what was selected last is there to paste without
//! having been copied, by the middle button. It goes the way the
//! clipboard does, by objects of its own; what holds it is in
//! [`super::selection`].

use std::os::fd::{AsFd, OwnedFd};

use protocols::primary_selection_v1::{
    ZwpPrimarySelectionDeviceManagerV1, ZwpPrimarySelectionDeviceV1, ZwpPrimarySelectionOfferV1,
    ZwpPrimarySelectionSourceV1, zwp_primary_selection_device_manager_v1,
    zwp_primary_selection_device_v1, zwp_primary_selection_offer_v1,
    zwp_primary_selection_source_v1,
};
use protocols::wayland::WlSeat;
use wire::{Bind, ClientId, ObjectMap};

use super::selection::{Holder, Which};
use crate::state::State;

#[derive(Default)]
pub struct PrimaryState {
    devices: Vec<ZwpPrimarySelectionDeviceV1>,
    /// Each source with the MIME types it offers.
    sources: ObjectMap<ZwpPrimarySelectionSourceV1, Vec<String>>,
    /// Each offer with the source it stands for.
    offers: ObjectMap<ZwpPrimarySelectionOfferV1, Holder>,
}

impl PrimaryState {
    pub(super) fn mimes(&self, source: &ZwpPrimarySelectionSourceV1) -> &[String] {
        self.sources.get(source).map_or(&[], Vec::as_slice)
    }
}

impl State {
    /// Tells a client what the primary selection holds.
    pub(super) fn send_primary(&mut self, client: ClientId) {
        let holder = self.selection(Which::Primary);
        let owned = |device: &&ZwpPrimarySelectionDeviceV1| {
            device.client().id() == client && device.is_alive()
        };
        let devices: Vec<_> = self.primary.devices.iter().filter(owned).cloned().collect();
        for device in devices {
            let offer = holder.as_ref().map(|holder| {
                let offer = device.data_offer::<State>();
                for mime in self.mimes_of(holder) {
                    offer.offer(&mime);
                }
                self.primary.offers.insert(&offer, holder.clone());
                offer
            });
            device.selection(offer.as_ref());
        }
    }
}

impl Bind<ZwpPrimarySelectionDeviceManagerV1> for State {}

impl zwp_primary_selection_device_manager_v1::Requests for State {
    fn create_source(
        &mut self,
        _: &ZwpPrimarySelectionDeviceManagerV1,
        id: ZwpPrimarySelectionSourceV1,
    ) -> wire::Result {
        self.primary.sources.insert(&id, Vec::new());
        Ok(())
    }

    fn get_device(
        &mut self,
        _: &ZwpPrimarySelectionDeviceManagerV1,
        id: ZwpPrimarySelectionDeviceV1,
        _seat: WlSeat,
    ) -> wire::Result {
        let client = id.client().id();
        self.primary.devices.push(id);
        // A client that already has the focus learns of it right away.
        let focus = self.seat.keyboard_focus.as_ref();
        if focus.is_some_and(|focus| focus.client().id() == client) {
            self.send_primary(client);
        }
        Ok(())
    }
}

impl zwp_primary_selection_source_v1::Requests for State {
    fn offer(&mut self, this: &ZwpPrimarySelectionSourceV1, mime_type: &str) -> wire::Result {
        self.primary.sources[this].push(mime_type.to_string());
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwpPrimarySelectionSourceV1) {
        self.primary.sources.remove(this);
        self.source_gone(&Holder::Primary(this.clone()));
    }
}

impl zwp_primary_selection_device_v1::Requests for State {
    fn set_selection(
        &mut self,
        _: &ZwpPrimarySelectionDeviceV1,
        source: Option<ZwpPrimarySelectionSourceV1>,
        _serial: u32,
    ) -> wire::Result {
        self.select(Which::Primary, source.map(Holder::Primary));
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwpPrimarySelectionDeviceV1) {
        self.primary.devices.retain(|device| device != this);
    }
}

impl zwp_primary_selection_offer_v1::Requests for State {
    fn receive(
        &mut self,
        this: &ZwpPrimarySelectionOfferV1,
        mime_type: &str,
        fd: OwnedFd,
    ) -> wire::Result {
        if let Some(holder) = self.primary.offers.get(this) {
            holder.send(mime_type, fd.as_fd());
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwpPrimarySelectionOfferV1) {
        self.primary.offers.remove(this);
    }
}
