//! `ext-data-control`: a client is told what the clipboard and the
//! primary selection hold whenever that changes, and sets them, without
//! having the keyboard or a window at all. A clipboard manager keeps
//! what was copied that way, past the end of the program it was copied
//! in. What holds the two is in [`super::selection`].

use std::os::fd::{AsFd, OwnedFd};

use protocols::ext_data_control_v1::{
    ExtDataControlDeviceV1, ExtDataControlManagerV1, ExtDataControlOfferV1, ExtDataControlSourceV1,
    ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1,
    ext_data_control_source_v1,
};
use protocols::wayland::WlSeat;
use wire::{Bind, ObjectMap};

use super::selection::{Holder, Which};
use crate::state::State;

#[derive(Default)]
struct Source {
    mimes: Vec<String>,
    /// It was set as one of the two, which a source is once.
    used: bool,
}

#[derive(Default)]
pub struct ControlState {
    devices: Vec<ExtDataControlDeviceV1>,
    sources: ObjectMap<ExtDataControlSourceV1, Source>,
    /// Each offer with the source it stands for.
    offers: ObjectMap<ExtDataControlOfferV1, Holder>,
}

impl ControlState {
    pub(super) fn mimes(&self, source: &ExtDataControlSourceV1) -> &[String] {
        let source = self.sources.get(source);
        source.map_or(&[], |source| source.mimes.as_slice())
    }
}

impl State {
    /// Tells all that follow the two what one of them holds now.
    pub(super) fn tell_controls(&mut self, which: Which) {
        for device in self.control.devices.clone() {
            self.tell_control(&device, which);
        }
    }

    fn tell_control(&mut self, device: &ExtDataControlDeviceV1, which: Which) {
        let offer = self.selection(which).map(|holder| {
            let offer = device.data_offer::<State>();
            for mime in self.mimes_of(&holder) {
                offer.offer(&mime);
            }
            self.control.offers.insert(&offer, holder);
            offer
        });
        match which {
            Which::Clipboard => device.selection(offer.as_ref()),
            Which::Primary => device.primary_selection(offer.as_ref()),
        }
    }

    fn control_select(
        &mut self,
        device: &ExtDataControlDeviceV1,
        which: Which,
        source: Option<ExtDataControlSourceV1>,
    ) -> wire::Result {
        if let Some(source) = &source {
            let source = &mut self.control.sources[source];
            if std::mem::replace(&mut source.used, true) {
                let error = ext_data_control_device_v1::Error::UsedSource;
                return Err(device.error(error, "the source was set before"));
            }
        }
        self.select(which, source.map(Holder::Control));
        Ok(())
    }
}

impl Bind<ExtDataControlManagerV1> for State {}

impl ext_data_control_manager_v1::Requests for State {
    fn create_data_source(
        &mut self,
        _: &ExtDataControlManagerV1,
        id: ExtDataControlSourceV1,
    ) -> wire::Result {
        self.control.sources.insert(&id, Source::default());
        Ok(())
    }

    fn get_data_device(
        &mut self,
        _: &ExtDataControlManagerV1,
        id: ExtDataControlDeviceV1,
        _seat: WlSeat,
    ) -> wire::Result {
        self.tell_control(&id, Which::Clipboard);
        self.tell_control(&id, Which::Primary);
        self.control.devices.push(id);
        Ok(())
    }
}

impl ext_data_control_source_v1::Requests for State {
    fn offer(&mut self, this: &ExtDataControlSourceV1, mime_type: &str) -> wire::Result {
        let source = &mut self.control.sources[this];
        if source.used {
            let error = ext_data_control_source_v1::Error::InvalidOffer;
            return Err(this.error(error, "the source is set, and offers what it offers"));
        }
        source.mimes.push(mime_type.to_string());
        Ok(())
    }

    fn destroyed(&mut self, this: &ExtDataControlSourceV1) {
        self.control.sources.remove(this);
        self.source_gone(&Holder::Control(this.clone()));
    }
}

impl ext_data_control_device_v1::Requests for State {
    fn set_selection(
        &mut self,
        this: &ExtDataControlDeviceV1,
        source: Option<ExtDataControlSourceV1>,
    ) -> wire::Result {
        self.control_select(this, Which::Clipboard, source)
    }

    fn set_primary_selection(
        &mut self,
        this: &ExtDataControlDeviceV1,
        source: Option<ExtDataControlSourceV1>,
    ) -> wire::Result {
        self.control_select(this, Which::Primary, source)
    }

    fn destroyed(&mut self, this: &ExtDataControlDeviceV1) {
        self.control.devices.retain(|device| device != this);
    }
}

impl ext_data_control_offer_v1::Requests for State {
    fn receive(
        &mut self,
        this: &ExtDataControlOfferV1,
        mime_type: &str,
        fd: OwnedFd,
    ) -> wire::Result {
        if let Some(holder) = self.control.offers.get(this) {
            holder.send(mime_type, fd.as_fd());
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &ExtDataControlOfferV1) {
        self.control.offers.remove(this);
    }
}
