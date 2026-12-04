//! `tablet-v2`: drawing tablets, their tools and their pads, as clients
//! hear of them. Where what they do goes is decided in
//! [`crate::input::tablet`]; this is only the bookkeeping of the protocol
//! objects.
//!
//! A client that asks for the tablets of a seat is told of all there
//! are, and of each that comes after. Nothing it can say to a pad is
//! shown yet: what its buttons are for is the client's own to know.

use protocols::tablet_v2::zwp_tablet_tool_v2::{Capability, Error, Type};
use protocols::tablet_v2::{
    ZwpTabletManagerV2, ZwpTabletPadDialV2, ZwpTabletPadRingV2, ZwpTabletPadStripV2,
    ZwpTabletPadV2, ZwpTabletSeatV2, ZwpTabletToolV2, ZwpTabletV2, zwp_tablet_manager_v2,
    zwp_tablet_pad_dial_v2, zwp_tablet_pad_group_v2, zwp_tablet_pad_ring_v2,
    zwp_tablet_pad_strip_v2, zwp_tablet_pad_v2, zwp_tablet_seat_v2, zwp_tablet_tool_v2,
    zwp_tablet_v2,
};
use protocols::wayland::{WlSeat, WlSurface};
use wire::Bind;

use crate::backend::ToolKind;
use crate::geometry::Point;
use crate::input::Cursor;
use crate::input::tablet::{GroupHandle, KnownPad, KnownTablet, KnownTool, PadHandle};
use crate::protocol::compositor::Role;
use crate::state::State;

impl State {
    /// Tells an object of a seat of a tablet.
    pub(crate) fn announce_tablet(tablet: &mut KnownTablet, seat: &ZwpTabletSeatV2) {
        let handle = seat.tablet_added::<State>();
        let device = &tablet.device;
        handle.name(&device.name);
        handle.send_id(device.vendor, device.product);
        handle.path(&device.path);
        handle.done();
        tablet.handles.push((seat.clone(), handle));
    }

    /// Tells an object of a seat of a tool.
    pub(crate) fn announce_tool(tool: &mut KnownTool, seat: &ZwpTabletSeatV2) {
        let handle = seat.tool_added::<State>();
        let device = &tool.device;
        handle.r#type(match device.kind {
            ToolKind::Pen => Type::Pen,
            ToolKind::Eraser => Type::Eraser,
            ToolKind::Brush => Type::Brush,
            ToolKind::Pencil => Type::Pencil,
            ToolKind::Airbrush => Type::Airbrush,
            ToolKind::Mouse => Type::Mouse,
            ToolKind::Lens => Type::Lens,
        });
        if let Some(serial) = device.serial {
            handle.hardware_serial((serial >> 32) as u32, serial as u32);
        }
        if device.model != 0 {
            handle.hardware_id_wacom((device.model >> 32) as u32, device.model as u32);
        }
        let capabilities = [
            (device.tilt, Capability::Tilt),
            (device.pressure, Capability::Pressure),
            (device.distance, Capability::Distance),
            (device.rotation, Capability::Rotation),
            (device.slider, Capability::Slider),
            (device.wheel, Capability::Wheel),
        ];
        for (_, capability) in capabilities.into_iter().filter(|can| can.0) {
            handle.capability(capability);
        }
        handle.done();
        tool.handles.push((seat.clone(), handle));
    }

    /// Tells an object of a seat of a pad and all that is on it.
    pub(crate) fn announce_pad(pad: &mut KnownPad, seat: &ZwpTabletSeatV2) {
        let handle = seat.pad_added::<State>();
        let device = &pad.device;
        handle.path(&device.path);
        handle.buttons(device.buttons);
        let mut groups = Vec::new();
        for about in &device.groups {
            let group = handle.group::<State>();
            let buttons: Vec<u8> = about.buttons.iter().flat_map(|b| b.to_ne_bytes()).collect();
            group.buttons(&buttons);
            let rings = about
                .rings
                .iter()
                .map(|&ring| (ring, group.ring::<State>()));
            let rings = rings.collect();
            let strips = about.strips.iter();
            let strips = strips.map(|&strip| (strip, group.strip::<State>()));
            let strips = strips.collect();
            group.modes(about.modes);
            group.done();
            groups.push(GroupHandle {
                group,
                rings,
                strips,
            });
        }
        handle.done();
        pad.handles.push(PadHandle {
            seat: seat.clone(),
            pad: handle,
            groups,
        });
    }
}

impl Bind<ZwpTabletManagerV2> for State {}

impl zwp_tablet_manager_v2::Requests for State {
    fn get_tablet_seat(
        &mut self,
        _: &ZwpTabletManagerV2,
        id: ZwpTabletSeatV2,
        _seat: WlSeat,
    ) -> wire::Result {
        for tablet in &mut self.tablets.tablets {
            Self::announce_tablet(tablet, &id);
        }
        for tool in &mut self.tablets.tools {
            Self::announce_tool(tool, &id);
        }
        for pad in &mut self.tablets.pads {
            Self::announce_pad(pad, &id);
        }
        self.tablets.seats.push(id.clone());
        for index in 0..self.tablets.pads.len() {
            if self.pad_is_with(index, &id) {
                self.pad_enter(index, Some(&id));
            }
        }
        Ok(())
    }
}

impl zwp_tablet_seat_v2::Requests for State {
    fn destroyed(&mut self, this: &ZwpTabletSeatV2) {
        self.tablets.seats.retain(|seat| seat != this);
    }
}

impl zwp_tablet_v2::Requests for State {
    fn destroyed(&mut self, this: &ZwpTabletV2) {
        for tablet in &mut self.tablets.tablets {
            tablet.handles.retain(|handle| handle.1 != *this);
        }
    }
}

impl zwp_tablet_tool_v2::Requests for State {
    fn set_cursor(
        &mut self,
        this: &ZwpTabletToolV2,
        _serial: u32,
        surface: Option<WlSurface>,
        hotspot_x: i32,
        hotspot_y: i32,
    ) -> wire::Result {
        if !self.tool_over(this) {
            return Ok(());
        }
        self.seat.cursor = match surface {
            None => Cursor::Hidden,
            Some(surface) => {
                if !self.set_role(&surface, Role::Cursor) {
                    return Err(this.error(Error::Role, "the surface already has another role"));
                }
                Cursor::Surface {
                    surface,
                    hotspot: Point::new(hotspot_x, hotspot_y),
                }
            }
        };
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwpTabletToolV2) {
        for tool in &mut self.tablets.tools {
            tool.handles.retain(|handle| handle.1 != *this);
        }
    }
}

impl zwp_tablet_pad_v2::Requests for State {
    fn set_feedback(&mut self, _: &ZwpTabletPadV2, _: u32, _: &str, _: u32) -> wire::Result {
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwpTabletPadV2) {
        for pad in &mut self.tablets.pads {
            pad.handles.retain(|handle| handle.pad != *this);
        }
    }
}

impl zwp_tablet_pad_group_v2::Requests for State {}

impl zwp_tablet_pad_ring_v2::Requests for State {
    fn set_feedback(&mut self, _: &ZwpTabletPadRingV2, _: &str, _: u32) -> wire::Result {
        Ok(())
    }
}

impl zwp_tablet_pad_strip_v2::Requests for State {
    fn set_feedback(&mut self, _: &ZwpTabletPadStripV2, _: &str, _: u32) -> wire::Result {
        Ok(())
    }
}

impl zwp_tablet_pad_dial_v2::Requests for State {
    fn set_feedback(&mut self, _: &ZwpTabletPadDialV2, _: &str, _: u32) -> wire::Result {
        Ok(())
    }
}
