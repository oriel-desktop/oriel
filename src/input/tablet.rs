//! Drawing tablets: where a tool goes, and what a pad's buttons are to.
//!
//! A tool that comes near over a surface of a client that asked for
//! tablets is that surface's, and moves on to the next one under it. If
//! its tip is down, or a button on it, it stays until those let go.
//! Anywhere else it stands in for the pointer, with the tip for the left
//! button: on the frame of a window, on a menu, and on the surface of a
//! client that knows the pointer only. That way a pen does there what
//! the mouse does, as a finger does.
//!
//! There is one cursor. It goes where the tool goes, and while a tool is
//! on a surface the pointer is on none, so that a client does not hear
//! of one movement twice. The mouse takes it back by moving.
//!
//! A pad has no place of its own: its buttons go where the keys go.
//!
//! The objects clients have are in [`crate::protocol::tablet`].

use protocols::tablet_v2::zwp_tablet_tool_v2::ButtonState;
use protocols::tablet_v2::{
    ZwpTabletPadGroupV2, ZwpTabletPadRingV2, ZwpTabletPadStripV2, ZwpTabletPadV2, ZwpTabletSeatV2,
    ZwpTabletToolV2, ZwpTabletV2, zwp_tablet_pad_ring_v2, zwp_tablet_pad_strip_v2,
    zwp_tablet_pad_v2,
};
use protocols::wayland::WlSurface;
use wire::{ClientId, Fixed};

use super::{BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT, Cursor, Grab, Hit};
use crate::backend::{Pad, PadInput, Scroll, Tablet, TabletEvent, Tool, ToolAxes, ToolChange};
use crate::geometry::Point;
use crate::state::State;

/// The two buttons on the side of a pen, by their evdev codes.
const BUTTON_STYLUS: u32 = 0x14b;
const BUTTON_STYLUS2: u32 = 0x14c;

/// What the tablet objects of a seat hear from, by what is plugged in.
#[derive(Default)]
pub struct Tablets {
    /// The objects clients asked for, which hear what there is.
    pub(crate) seats: Vec<ZwpTabletSeatV2>,
    pub(crate) tablets: Vec<KnownTablet>,
    pub(crate) tools: Vec<KnownTool>,
    pub(crate) pads: Vec<KnownPad>,
}

impl Tablets {
    /// A tool has the cursor, on a surface of some client.
    pub(crate) fn tool_on_surface(&self) -> bool {
        let on = |tool: &KnownTool| matches!(tool.target, Target::Surface { .. });
        self.tools.iter().any(on)
    }

    /// The tablet a client knows through this object of a seat.
    fn tablet_of(&self, id: u32, seat: &ZwpTabletSeatV2) -> Option<ZwpTabletV2> {
        let tablet = self.tablets.iter().find(|tablet| tablet.device.id == id)?;
        tablet.handle(seat).cloned()
    }

    /// The tablet a pad is built into.
    fn tablet_with(&self, pad: &Pad) -> Option<u32> {
        let same = |tablet: &&KnownTablet| tablet.device.device == pad.device;
        self.tablets
            .iter()
            .find(same)
            .map(|tablet| tablet.device.id)
    }
}

pub(crate) struct KnownTablet {
    pub(crate) device: Tablet,
    /// What it is to each object of a seat.
    pub(crate) handles: Vec<(ZwpTabletSeatV2, ZwpTabletV2)>,
}

impl KnownTablet {
    fn handle(&self, seat: &ZwpTabletSeatV2) -> Option<&ZwpTabletV2> {
        let found = self.handles.iter().find(|handle| handle.0 == *seat);
        found
            .map(|handle| &handle.1)
            .filter(|handle| handle.is_alive())
    }
}

/// What a tool is to now.
#[derive(Clone, PartialEq)]
enum Target {
    /// It is away from every tablet, or what it was on is gone.
    Nothing,
    /// A surface, which starts at a place on the outputs.
    Surface {
        surface: WlSurface,
        origin: Point,
    },
    Pointer,
}

pub(crate) struct KnownTool {
    pub(crate) device: Tool,
    pub(crate) handles: Vec<(ZwpTabletSeatV2, ZwpTabletToolV2)>,
    target: Target,
    /// The tablet it is over.
    tablet: u32,
    tip: bool,
    /// The buttons on it that are down.
    buttons: Vec<u32>,
    /// What the surface it is on was told last, or nothing yet.
    told: Option<ToolAxes>,
}

impl KnownTool {
    fn new(device: Tool) -> Self {
        Self {
            device,
            handles: Vec::new(),
            target: Target::Nothing,
            tablet: 0,
            tip: false,
            buttons: Vec::new(),
            told: None,
        }
    }

    fn held(&self) -> bool {
        self.tip || !self.buttons.is_empty()
    }

    /// Its objects of a client.
    fn handles_of(&self, client: ClientId) -> Vec<ZwpTabletToolV2> {
        let handles = self.handles.iter().map(|handle| &handle.1);
        let owned = handles.filter(|tool| tool.client().id() == client && tool.is_alive());
        owned.cloned().collect()
    }

    /// Its objects of the client that has it now.
    fn target_handles(&self) -> Vec<ZwpTabletToolV2> {
        match &self.target {
            // Even as the surface goes, when it is told it has let go.
            Target::Surface { surface, .. } => self.handles_of(surface.client().id()),
            _ => Vec::new(),
        }
    }

    /// Tells what is different from what was told, as far as the tool
    /// can tell that at all.
    fn tell_axes(&mut self, handles: &[ZwpTabletToolV2], axes: &ToolAxes) {
        let Target::Surface { origin, .. } = self.target else {
            return;
        };
        let was = self.told.replace(*axes);
        let changed = |of: &dyn Fn(&ToolAxes) -> (f64, f64)| {
            was.as_ref().is_none_or(|was| of(was) != of(axes))
        };
        let scaled = |value: f64| (value * 65535.0).round() as u32;
        let device = &self.device;
        let moved = changed(&|axes| (axes.x, axes.y));
        let pressure = device.pressure && changed(&|axes| (axes.pressure, 0.0));
        let distance = device.distance && changed(&|axes| (axes.distance, 0.0));
        let tilt = device.tilt && changed(&|axes| axes.tilt);
        let rotation = device.rotation && changed(&|axes| (axes.rotation, 0.0));
        let slider = device.slider && changed(&|axes| (axes.slider, 0.0));
        let (x, y) = (axes.x - f64::from(origin.x), axes.y - f64::from(origin.y));
        for handle in handles {
            if moved {
                handle.motion(Fixed::from_f64(x), Fixed::from_f64(y));
            }
            if pressure {
                handle.pressure(scaled(axes.pressure));
            }
            if distance {
                handle.distance(scaled(axes.distance));
            }
            if tilt {
                handle.tilt(Fixed::from_f64(axes.tilt.0), Fixed::from_f64(axes.tilt.1));
            }
            if rotation {
                handle.rotation(Fixed::from_f64(axes.rotation));
            }
            if slider {
                handle.slider((axes.slider * 65535.0).round() as i32);
            }
        }
    }
}

/// A ring or a strip of a pad, to one client.
pub(crate) struct GroupHandle {
    pub(crate) group: ZwpTabletPadGroupV2,
    pub(crate) rings: Vec<(u32, ZwpTabletPadRingV2)>,
    pub(crate) strips: Vec<(u32, ZwpTabletPadStripV2)>,
}

/// A pad, to one client.
pub(crate) struct PadHandle {
    pub(crate) seat: ZwpTabletSeatV2,
    pub(crate) pad: ZwpTabletPadV2,
    pub(crate) groups: Vec<GroupHandle>,
}

pub(crate) struct KnownPad {
    pub(crate) device: Pad,
    pub(crate) handles: Vec<PadHandle>,
    /// The surface its client was told it is on.
    on: Option<WlSurface>,
}

impl KnownPad {
    fn handles_of(&self, client: ClientId) -> impl Iterator<Item = &PadHandle> {
        let owned =
            move |handle: &&PadHandle| handle.pad.client().id() == client && handle.pad.is_alive();
        self.handles.iter().filter(owned)
    }

    /// Whom what is used of the pad is for, with the surface they are on.
    fn focused(&self) -> impl Iterator<Item = &PadHandle> {
        let client = self.on.as_ref().map(|surface| surface.client().id());
        let owned = move |handle: &&PadHandle| {
            Some(handle.pad.client().id()) == client && handle.pad.is_alive()
        };
        self.handles.iter().filter(owned)
    }
}

impl State {
    /// Applies what a backend said of a tablet.
    pub fn tablet_event(&mut self, time: u32, event: TabletEvent) {
        // It goes where things stand after what came before it.
        self.settle();
        match event {
            TabletEvent::Added(tablet) => self.tablet_added(tablet),
            TabletEvent::Removed(id) => self.tablet_removed(id),
            TabletEvent::ToolAdded(tool) => self.tool_added(tool),
            TabletEvent::ToolRemoved(id) => self.tool_removed(time, id),
            TabletEvent::Tool {
                tool,
                tablet,
                change,
                axes,
            } => self.tool_changed(time, tool, tablet, change, axes),
            TabletEvent::PadAdded(pad) => self.pad_added(pad),
            TabletEvent::PadRemoved(id) => self.pad_removed(id),
            TabletEvent::Pad {
                pad,
                group,
                mode,
                input,
            } => self.pad_used(time, pad, group, mode, input),
        }
    }

    fn tablet_added(&mut self, device: Tablet) {
        let mut tablet = KnownTablet {
            device,
            handles: Vec::new(),
        };
        for seat in self.tablets.seats.clone() {
            Self::announce_tablet(&mut tablet, &seat);
        }
        self.tablets.tablets.push(tablet);
        self.sync_pads();
    }

    fn tablet_removed(&mut self, id: u32) {
        let tablets = &mut self.tablets.tablets;
        let index = tablets.iter().position(|tablet| tablet.device.id == id);
        let Some(tablet) = index.map(|index| tablets.remove(index)) else {
            return;
        };
        for (_, handle) in tablet.handles.iter().filter(|handle| handle.1.is_alive()) {
            handle.removed();
        }
        self.sync_pads();
    }

    fn tool_added(&mut self, device: Tool) {
        let mut tool = KnownTool::new(device);
        for seat in self.tablets.seats.clone() {
            Self::announce_tool(&mut tool, &seat);
        }
        self.tablets.tools.push(tool);
    }

    fn tool_removed(&mut self, time: u32, id: u32) {
        let Some(index) = self.tool_index(id) else {
            return;
        };
        self.tool_away(time, index);
        for (_, handle) in &self.tablets.tools[index].handles {
            if handle.is_alive() {
                handle.removed();
            }
        }
        self.tablets.tools.remove(index);
    }

    fn pad_added(&mut self, device: Pad) {
        let mut pad = KnownPad {
            device,
            handles: Vec::new(),
            on: None,
        };
        for seat in self.tablets.seats.clone() {
            Self::announce_pad(&mut pad, &seat);
        }
        self.tablets.pads.push(pad);
        self.sync_pads();
    }

    fn pad_removed(&mut self, id: u32) {
        let pads = &mut self.tablets.pads;
        let index = pads.iter().position(|pad| pad.device.id == id);
        let Some(pad) = index.map(|index| pads.remove(index)) else {
            return;
        };
        let serial = self.server.next_serial();
        for handle in pad.handles.iter().filter(|handle| handle.pad.is_alive()) {
            if let Some(surface) = pad.on.as_ref().filter(|surface| surface.is_alive())
                && surface.client().id() == handle.pad.client().id()
            {
                handle.pad.leave(serial, surface);
            }
            handle.pad.removed();
        }
    }

    fn tool_index(&self, id: u32) -> Option<usize> {
        let tools = &self.tablets.tools;
        tools.iter().position(|tool| tool.device.id == id)
    }

    /// A tool did something, at a place on an output.
    fn tool_changed(
        &mut self,
        time: u32,
        tool: u32,
        tablet: u32,
        change: ToolChange,
        mut axes: ToolAxes,
    ) {
        let Some(index) = self.tool_index(tool) else {
            return;
        };
        if change == ToolChange::Near(false) {
            self.tool_away(time, index);
            return;
        }
        (axes.x, axes.y) = self.seen_at(axes.output, (axes.x, axes.y));
        // A tip that finds the screen dark only brings it back.
        let woken = self.note_input();
        self.tablets.tools[index].tablet = tablet;
        if !self.tablets.tools[index].held() {
            self.aim_tool(time, index, (axes.x, axes.y));
        }
        match self.tablets.tools[index].target {
            Target::Surface { .. } => self.tool_on_surface(time, index, change, &axes, woken),
            Target::Pointer => self.tool_as_pointer(time, index, change, &axes),
            Target::Nothing => {}
        }
    }

    /// Decides what a tool that nothing holds down is to, and tells
    /// those it left and came to.
    fn aim_tool(&mut self, time: u32, index: usize, (x, y): (f64, f64)) {
        let free = self.seat.grab == Grab::None && self.menu.is_none() && self.seat.buttons == 0;
        let hit = self.hit_test(x.floor() as i32, y.floor() as i32);
        let tool = &mut self.tablets.tools[index];
        let wanted = match hit {
            Hit::Surface {
                surface, origin, ..
            } if free && !tool.handles_of(surface.client().id()).is_empty() => {
                Target::Surface { surface, origin }
            }
            _ => Target::Pointer,
        };
        match (&mut tool.target, wanted) {
            (
                Target::Surface { surface, origin },
                Target::Surface {
                    surface: new,
                    origin: moved,
                },
            ) if *surface == new => *origin = moved,
            (Target::Pointer, Target::Pointer) => {}
            (_, wanted) => {
                self.tool_leave(time, index);
                self.tool_enter(index, wanted);
            }
        }
    }

    /// Tells a client a tool is off its surface, with all that was down
    /// lifted.
    fn tool_leave(&mut self, time: u32, index: usize) {
        let handles = self.tablets.tools[index].target_handles();
        let tool = &mut self.tablets.tools[index];
        let target = std::mem::replace(&mut tool.target, Target::Nothing);
        let (tip, buttons) = (
            std::mem::take(&mut tool.tip),
            std::mem::take(&mut tool.buttons),
        );
        match target {
            Target::Surface { .. } => {
                let serial = self.server.next_serial();
                for handle in &handles {
                    for &button in &buttons {
                        handle.button(serial, button, ButtonState::Released);
                    }
                    if tip {
                        handle.up();
                    }
                    handle.proximity_out();
                    handle.frame(time);
                }
                self.seat.cursor = Cursor::Default;
            }
            Target::Pointer => {
                if tip {
                    self.pointer_button(time, BUTTON_LEFT, false);
                }
                for button in buttons {
                    self.pointer_button(time, pointer_button(button), false);
                }
            }
            Target::Nothing => {}
        }
    }

    /// Gives a tool to what it is to now.
    fn tool_enter(&mut self, index: usize, target: Target) {
        if let Target::Surface { surface, .. } = &target {
            self.release_pointer_focus();
            let serial = self.server.next_serial();
            let tool = &self.tablets.tools[index];
            let client = surface.client().id();
            for (seat, handle) in tool
                .handles
                .iter()
                .filter(|handle| handle.1.client().id() == client && handle.1.is_alive())
            {
                if let Some(tablet) = self.tablets.tablet_of(tool.tablet, seat) {
                    handle.proximity_in(serial, &tablet, surface);
                }
            }
        }
        let tool = &mut self.tablets.tools[index];
        tool.target = target;
        tool.told = None;
    }

    /// A tool went away from the tablet.
    fn tool_away(&mut self, time: u32, index: usize) {
        self.tool_leave(time, index);
        if !self.tablets.tool_on_surface() {
            self.sync_pointer();
        }
    }

    /// A tool that is on a surface did something.
    fn tool_on_surface(
        &mut self,
        time: u32,
        index: usize,
        change: ToolChange,
        axes: &ToolAxes,
        woken: bool,
    ) {
        // The mouse took the cursor back: it is the tool's again.
        if self.seat.focus.is_some() && self.seat.forwarded.is_empty() {
            self.release_pointer_focus();
        }
        self.seat.position = (axes.x, axes.y);
        let handles = self.tablets.tools[index].target_handles();
        self.tablets.tools[index].tell_axes(&handles, axes);
        let tool = &mut self.tablets.tools[index];
        match change {
            ToolChange::Tip(true) if !woken && !tool.tip => {
                tool.tip = true;
                let point = Point::new(axes.x.floor() as i32, axes.y.floor() as i32);
                self.dismiss_tip();
                self.ping_focused();
                let hit = self.hit_test(point.x, point.y);
                self.mean_output(point);
                if !self.locked() {
                    self.attend(&hit);
                }
                let serial = self.server.next_serial();
                handles.iter().for_each(|handle| handle.down(serial));
            }
            ToolChange::Tip(false) if tool.tip => {
                tool.tip = false;
                handles.iter().for_each(|handle| handle.up());
            }
            ToolChange::Button(button, pressed) if pressed != tool.buttons.contains(&button) => {
                match pressed {
                    true => tool.buttons.push(button),
                    false => tool.buttons.retain(|&other| other != button),
                }
                let state = match pressed {
                    true => ButtonState::Pressed,
                    false => ButtonState::Released,
                };
                let serial = self.server.next_serial();
                for handle in &handles {
                    handle.button(serial, button, state);
                }
            }
            ToolChange::Moved if axes.wheel != (0.0, 0) => {
                let degrees = Fixed::from_f64(axes.wheel.0);
                for handle in &handles {
                    handle.wheel(degrees, axes.wheel.1);
                }
            }
            _ => {}
        }
        handles.iter().for_each(|handle| handle.frame(time));
    }

    /// A tool that stands in for the pointer did something.
    fn tool_as_pointer(&mut self, time: u32, index: usize, change: ToolChange, axes: &ToolAxes) {
        self.pointer_motion(time, axes.x, axes.y);
        let tool = &mut self.tablets.tools[index];
        match change {
            ToolChange::Tip(pressed) if pressed != tool.tip => {
                tool.tip = pressed;
                self.pointer_button(time, BUTTON_LEFT, pressed);
            }
            ToolChange::Button(button, pressed) if pressed != tool.buttons.contains(&button) => {
                match pressed {
                    true => tool.buttons.push(button),
                    false => tool.buttons.retain(|&other| other != button),
                }
                self.pointer_button(time, pointer_button(button), pressed);
            }
            ToolChange::Moved if axes.wheel.1 != 0 => {
                self.pointer_axis(time, Scroll::wheel(0, axes.wheel.1 * 120));
            }
            _ => {}
        }
    }

    /// A client whose surface a tool is pressed on asks for what goes
    /// with the pointer only: to have a window moved or resized, or
    /// something dragged out of it. The tool becomes the pointer with its
    /// left button held, and the client hears no more of it. Whether
    /// there was such a tool, and the pointer was free for it.
    pub(crate) fn tool_to_pointer(&mut self, client: ClientId) -> bool {
        let its = |tool: &KnownTool| {
            tool.tip
                && matches!(&tool.target, Target::Surface { surface, .. }
                    if surface.client().id() == client)
        };
        let found = self.tablets.tools.iter().position(its);
        let (Some(index), 0) = (found, self.seat.buttons) else {
            return false;
        };
        let time = self.time_ms();
        let handles = self.tablets.tools[index].target_handles();
        for handle in &handles {
            handle.up();
            handle.proximity_out();
            handle.frame(time);
        }
        let (x, y) = self.tablets.tools[index]
            .told
            .map_or(self.seat.position, |told| (told.x, told.y));
        let tool = &mut self.tablets.tools[index];
        tool.target = Target::Pointer;
        tool.buttons.clear();
        self.seat.cursor = Cursor::Default;
        self.pointer_motion(time, x, y);
        // As if it had been pressed where the tool is.
        self.seat.buttons += 1;
        true
    }

    /// Whether a tool is on a surface of a client, which then says what
    /// its cursor looks like.
    pub(crate) fn tool_over(&self, handle: &ZwpTabletToolV2) -> bool {
        let client = handle.client().id();
        let over = |tool: &KnownTool| {
            tool.handles.iter().any(|(_, known)| known == handle)
                && matches!(&tool.target, Target::Surface { surface, .. }
                    if surface.client().id() == client)
        };
        self.tablets.tools.iter().any(over)
    }

    /// Forgets a surface that is going away: tools on it are nobody's,
    /// and its client hears them lifted, or it would wait for them.
    pub(super) fn tablet_surface_destroyed(&mut self, surface: &WlSurface) {
        let time = self.time_ms();
        for index in 0..self.tablets.tools.len() {
            let tool = &self.tablets.tools[index];
            if matches!(&tool.target, Target::Surface { surface: on, .. } if on == surface) {
                self.tool_leave(time, index);
            }
        }
        self.sync_pads();
    }

    /// Tells the pads where the keyboard is: that is where they are.
    pub(crate) fn sync_pads(&mut self) {
        let focus = self.seat.keyboard_focus.clone();
        for index in 0..self.tablets.pads.len() {
            let pad = &self.tablets.pads[index];
            // A pad with no tablet yet has nothing to come in with.
            let wanted = focus
                .clone()
                .filter(|_| self.tablets.tablet_with(&pad.device).is_some());
            if pad.on == wanted {
                continue;
            }
            if let Some(old) = pad.on.as_ref().filter(|old| old.is_alive()) {
                let serial = self.server.next_serial();
                for handle in pad.handles_of(old.client().id()) {
                    handle.pad.leave(serial, old);
                }
            }
            self.tablets.pads[index].on = wanted;
            self.pad_enter(index, None);
        }
    }

    /// Tells a client a pad is on its surface, and the modes it is in.
    /// With `only`, tells that object of a seat, which has just heard of
    /// the pad.
    pub(crate) fn pad_enter(&mut self, index: usize, only: Option<&ZwpTabletSeatV2>) {
        let pad = &self.tablets.pads[index];
        let (Some(surface), Some(tablet)) = (&pad.on, self.tablets.tablet_with(&pad.device)) else {
            return;
        };
        let (time, serial) = (self.time_ms(), self.server.next_serial());
        for handle in pad.focused() {
            if only.is_some_and(|seat| *seat != handle.seat) {
                continue;
            }
            let Some(tablet) = self.tablets.tablet_of(tablet, &handle.seat) else {
                continue;
            };
            handle.pad.enter(serial, &tablet, surface);
            for (group, about) in handle.groups.iter().zip(&pad.device.groups) {
                if group.group.is_alive() {
                    group.group.mode_switch(time, serial, about.mode);
                }
            }
        }
    }

    /// Whether a pad is on a surface of the client of an object of a
    /// seat, which was just told of the pad.
    pub(crate) fn pad_is_with(&self, index: usize, seat: &ZwpTabletSeatV2) -> bool {
        let on = self.tablets.pads[index].on.as_ref();
        on.is_some_and(|surface| surface.client().id() == seat.client().id())
    }

    /// Something of a pad was used.
    fn pad_used(&mut self, time: u32, id: u32, group: u32, mode: u32, input: PadInput) {
        let pads = &mut self.tablets.pads;
        let Some(pad) = pads.iter_mut().find(|pad| pad.device.id == id) else {
            return;
        };
        let group = group as usize;
        if let Some(about) = pad.device.groups.get_mut(group)
            && about.mode != mode
        {
            about.mode = mode;
            let serial = self.server.next_serial();
            for handle in pad.focused() {
                let group = handle.groups.get(group);
                if let Some(group) = group.filter(|group| group.group.is_alive()) {
                    group.group.mode_switch(time, serial, mode);
                }
            }
        }
        for handle in pad.focused() {
            match input {
                PadInput::Button(button, pressed) => {
                    let state = match pressed {
                        true => zwp_tablet_pad_v2::ButtonState::Pressed,
                        false => zwp_tablet_pad_v2::ButtonState::Released,
                    };
                    handle.pad.button(time, button, state);
                }
                PadInput::Ring(number, place) => {
                    let rings = handle.groups.iter().flat_map(|group| &group.rings);
                    let ring = rings.filter(|ring| ring.0 == number && ring.1.is_alive());
                    for (_, ring) in ring {
                        match place {
                            Some(degrees) => {
                                ring.source(zwp_tablet_pad_ring_v2::Source::Finger);
                                ring.angle(Fixed::from_f64(degrees));
                            }
                            None => ring.stop(),
                        }
                        ring.frame(time);
                    }
                }
                PadInput::Strip(number, place) => {
                    let strips = handle.groups.iter().flat_map(|group| &group.strips);
                    let strip = strips.filter(|strip| strip.0 == number && strip.1.is_alive());
                    for (_, strip) in strip {
                        match place {
                            Some(position) => {
                                strip.source(zwp_tablet_pad_strip_v2::Source::Finger);
                                strip.position((position * 65535.0).round() as u32);
                            }
                            None => strip.stop(),
                        }
                        strip.frame(time);
                    }
                }
            }
        }
    }
}

/// What a button of a tool is as a button of the pointer: those on the
/// side of a pen are what programs know, and any other goes as it is.
fn pointer_button(button: u32) -> u32 {
    match button {
        BUTTON_STYLUS => BUTTON_RIGHT,
        BUTTON_STYLUS2 => BUTTON_MIDDLE,
        other => other,
    }
}
