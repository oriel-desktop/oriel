//! The input devices of the DRM backend, by libinput: keyboards, mice,
//! touchpads, touch screens and drawing tablets, opened through the
//! session. What they
//! say is told as [`BackendEvent`]s; the monitors that what points at a
//! place lies on are the DRM backend's to say.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::rc::Rc;

use input::event::gesture::{
    GestureEndEvent, GestureEventCoordinates, GestureEventTrait, GestureHoldEvent,
    GesturePinchEvent, GesturePinchEventTrait, GestureSwipeEvent,
};
use input::event::keyboard::{KeyState, KeyboardEventTrait};
use input::event::pointer::{Axis, ButtonState, PointerScrollEvent};
use input::event::tablet_pad::{TabletPadEvent, TabletPadEventTrait};
use input::event::tablet_tool::{
    ProximityState, TabletTool, TabletToolEvent, TabletToolEventTrait, TabletToolType, TipState,
};
use input::event::touch::{TouchEventPosition, TouchEventSlot};
use input::event::{
    DeviceEvent, EventTrait, GestureEvent, KeyboardEvent, PointerEvent, TouchEvent,
};
use input::{
    AccelProfile, ClickMethod, DeviceCapability, DeviceGroup, Led, Libinput, LibinputInterface,
    ScrollMethod, SendEventsMode,
};
use libseat::Seat;

use super::{
    BackendEvent, Gesture, GestureKind, GestureMotion, Head, Pad, PadGroup, PadInput, Pointer,
    Scroll, ScrollSource, Tablet, TabletEvent, Tool, ToolAxes, ToolChange, ToolKind,
};
use crate::input::keyboard::Leds;
use crate::settings::{Accel, Clicking, Pointers, Scrolling, SendEvents};

/// Opens input devices for libinput through the session.
struct Devices {
    seat: Rc<RefCell<Seat>>,
    open: HashMap<RawFd, libseat::Device>,
}

impl LibinputInterface for Devices {
    fn open_restricted(&mut self, path: &Path, _flags: i32) -> Result<OwnedFd, i32> {
        let device = self.seat.borrow_mut().open_device(&path);
        let device = device.map_err(|errno| -(errno.0))?;
        // The session keeps its descriptor; libinput gets one of its own.
        let fd = device.as_fd().try_clone_to_owned();
        let fd = fd.map_err(|err| -err.raw_os_error().unwrap_or(1))?;
        self.open.insert(fd.as_raw_fd(), device);
        Ok(fd)
    }

    fn close_restricted(&mut self, fd: OwnedFd) {
        if let Some(device) = self.open.remove(&fd.as_raw_fd()) {
            // Telling the session lets the device go but leaves its
            // descriptor open, so it is closed here; otherwise each device
            // libinput turns down (a gamepad, its motion sensor) or that is
            // unplugged stays open for as long as the compositor runs.
            let session = device.as_fd().as_raw_fd();
            let _ = self.seat.borrow_mut().close_device(device);
            // SAFETY: the session gave this descriptor to us alone, and
            // nothing else holds it now that the device is let go of.
            drop(unsafe { OwnedFd::from_raw_fd(session) });
        }
    }
}

/// A keyboard plugged in.
struct Keyboard {
    /// The number its keys are told with.
    id: u32,
    device: input::Device,
    /// The lights it was last told to light; none since it was plugged
    /// in, when they may be as anything left them.
    leds: Option<Leds>,
}

pub struct Inputs {
    libinput: Libinput,
    /// How many of the input devices are touch screens.
    touch_screens: u32,
    /// The keyboards, by the names of their device nodes.
    keyboards: HashMap<String, Keyboard>,
    /// Counts the keyboards there ever were, which numbers them.
    keyboards_made: u32,
    /// The touchpads and the mice, each with what it can be asked to do
    /// and does: asking libinput that reads its quirks files every time,
    /// which is too slow for each round of the main loop, so it is asked
    /// when the device comes and when it is told what to do.
    pointers: Vec<(input::Device, Pointer)>,
    decided: Pointers,
    /// The tablets and the pads, by the names of their device nodes,
    /// with their numbers.
    tablets: HashMap<String, u32>,
    pads: HashMap<String, u32>,
    /// The tools seen so far, each with its number and the tablet it was
    /// first seen on. A tool that cannot be told from another of its
    /// kind goes with that tablet.
    tools: Vec<(TabletTool, u32, u32)>,
    /// Counts the tablets, tools and pads there ever were.
    tablet_things: u32,
    /// The physical devices tablets and pads are parts of: a pad and a
    /// tablet of the same one are told apart from their device nodes,
    /// and which may come first is not said.
    groups: Vec<DeviceGroup>,
}

impl AsFd for Inputs {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.libinput.as_fd()
    }
}

impl Inputs {
    /// Takes the input devices of the session's seat.
    pub fn open(seat: &Rc<RefCell<Seat>>) -> io::Result<Self> {
        let devices = Devices {
            seat: seat.clone(),
            open: HashMap::new(),
        };
        let mut libinput = Libinput::new_with_udev(devices);
        let name = seat.borrow_mut().name().to_string();
        libinput
            .udev_assign_seat(&name)
            .map_err(|()| io::Error::other("libinput found no seat"))?;
        Ok(Self {
            libinput,
            touch_screens: 0,
            keyboards: HashMap::new(),
            keyboards_made: 0,
            pointers: Vec::new(),
            decided: Pointers::default(),
            tablets: HashMap::new(),
            pads: HashMap::new(),
            tools: Vec::new(),
            tablet_things: 0,
            groups: Vec::new(),
        })
    }

    /// Lets go of the devices while the session is another's.
    pub fn suspend(&mut self) {
        self.libinput.suspend();
    }

    /// Takes the devices back.
    pub fn resume(&mut self) {
        if self.libinput.resume().is_err() {
            tracing::error!("libinput could not reopen its devices");
        }
    }

    /// A number of its own for a new tablet, tool or pad.
    fn next_tablet_thing(&mut self) -> u32 {
        self.tablet_things += 1;
        self.tablet_things
    }

    /// The number of the physical device something is a part of.
    fn group_of(&mut self, device: &input::Device) -> u32 {
        let group = device.device_group();
        let known = self.groups.iter().position(|other| *other == group);
        known.unwrap_or_else(|| {
            self.groups.push(group);
            self.groups.len() - 1
        }) as u32
    }

    /// Tells of a tablet or a pad that was plugged in.
    fn tablet_added(&mut self, device: &input::Device, out: &mut Vec<BackendEvent>) {
        let group = self.group_of(device);
        let path = format!("/dev/input/{}", device.sysname());
        let sysname = device.sysname().to_string();
        if device.has_capability(DeviceCapability::TabletTool) {
            let id = self.next_tablet_thing();
            self.tablets.insert(sysname.clone(), id);
            out.push(BackendEvent::Tablet(TabletEvent::Added(Tablet {
                id,
                device: group,
                name: device.name().to_string(),
                vendor: device.id_vendor(),
                product: device.id_product(),
                path: path.clone(),
            })));
        }
        if device.has_capability(DeviceCapability::TabletPad) {
            let id = self.next_tablet_thing();
            self.pads.insert(sysname, id);
            out.push(BackendEvent::Tablet(TabletEvent::PadAdded(Pad {
                id,
                device: group,
                path,
                buttons: device.tablet_pad_number_of_buttons().max(0) as u32,
                groups: pad_groups(device),
            })));
        }
    }

    /// Tells of a tablet or a pad that was unplugged, and of the tools
    /// that went with it.
    fn tablet_removed(&mut self, device: &input::Device, out: &mut Vec<BackendEvent>) {
        if let Some(id) = self.pads.remove(device.sysname()) {
            out.push(BackendEvent::Tablet(TabletEvent::PadRemoved(id)));
        }
        let Some(id) = self.tablets.remove(device.sysname()) else {
            return;
        };
        self.tools.retain(|(tool, number, tablet)| {
            let stays = *tablet != id || tool.is_unique();
            if !stays {
                out.push(BackendEvent::Tablet(TabletEvent::ToolRemoved(*number)));
            }
            stays
        });
        out.push(BackendEvent::Tablet(TabletEvent::Removed(id)));
    }

    /// The number of a tool, which is told of if it is new.
    fn tool_number(&mut self, tool: &TabletTool, tablet: u32, out: &mut Vec<BackendEvent>) -> u32 {
        if let Some((_, number, _)) = self.tools.iter().find(|(known, ..)| known == tool) {
            return *number;
        }
        let id = self.next_tablet_thing();
        self.tools.push((tool.clone(), id, tablet));
        out.push(BackendEvent::Tablet(TabletEvent::ToolAdded(describe_tool(
            tool, id,
        ))));
        id
    }

    /// Tells what a tool did.
    fn tool_event(&mut self, event: &TabletToolEvent, head: &Head, out: &mut Vec<BackendEvent>) {
        let Some(&tablet) = self.tablets.get(event.device().sysname()) else {
            return;
        };
        let tool = self.tool_number(&event.tool(), tablet, out);
        let change = match event {
            TabletToolEvent::Proximity(near) => {
                ToolChange::Near(near.proximity_state() == ProximityState::In)
            }
            TabletToolEvent::Tip(tip) => ToolChange::Tip(tip.tip_state() == TipState::Down),
            TabletToolEvent::Button(button) => ToolChange::Button(
                button.button(),
                button.button_state() == ButtonState::Pressed,
            ),
            TabletToolEvent::Axis(_) => ToolChange::Moved,
            _ => return,
        };
        let axes = tool_axes(event, head);
        out.push(BackendEvent::Tablet(TabletEvent::Tool {
            tool,
            tablet,
            change,
            axes,
        }));
    }

    /// Tells what was used of a pad.
    fn pad_event(&self, event: &TabletPadEvent, out: &mut Vec<BackendEvent>) {
        let Some(&pad) = self.pads.get(event.device().sysname()) else {
            return;
        };
        // Where a finger is, or less than nothing when it was lifted.
        let place = |position: f64| (position >= 0.0).then_some(position);
        let input = match event {
            TabletPadEvent::Button(button) => PadInput::Button(
                button.button_number(),
                button.button_state() == ButtonState::Pressed,
            ),
            TabletPadEvent::Ring(ring) => PadInput::Ring(ring.number(), place(ring.position())),
            TabletPadEvent::Strip(strip) => {
                PadInput::Strip(strip.number(), place(strip.position()))
            }
            _ => return,
        };
        out.push(BackendEvent::Tablet(TabletEvent::Pad {
            pad,
            group: event.mode_group().index(),
            mode: event.mode(),
            input,
        }));
    }

    /// Reads what the devices said. What points at a place points at
    /// `first`; a touch screen lies on `touched`.
    pub fn dispatch(&mut self, first: &Head, touched: &Head, out: &mut Vec<BackendEvent>) {
        if let Err(err) = self.libinput.dispatch() {
            tracing::error!("libinput: {err}");
            return;
        }
        let touch =
            |id: Option<u32>, at: &dyn TouchEventPosition, down: bool| BackendEvent::Touch {
                output: touched.id,
                id: id.unwrap_or(0) as i32,
                x: at.x_transformed(touched.size.w as u32),
                y: at.y_transformed(touched.size.h as u32),
                down,
            };
        let screens = self.touch_screens;
        let events: Vec<_> = (&mut self.libinput).collect();
        for event in events {
            match event {
                input::Event::Device(DeviceEvent::Added(added)) => {
                    let mut device = added.device();
                    tracing::debug!("input device: {}", device.name());
                    self.tablet_added(&device, out);
                    if device.has_capability(DeviceCapability::Pointer) {
                        configure(&mut device, &self.decided);
                        self.pointers.push((device.clone(), describe(&device)));
                    }
                    if device.has_capability(DeviceCapability::Touch) {
                        self.touch_screens += 1;
                    }
                    if device.has_capability(DeviceCapability::Keyboard) {
                        self.keyboards_made += 1;
                        let keyboard = self.keyboards_made;
                        self.keyboards.insert(
                            device.sysname().to_string(),
                            Keyboard {
                                id: keyboard,
                                device: device.clone(),
                                leds: None,
                            },
                        );
                        let name = device.name().to_string();
                        out.push(BackendEvent::KeyboardAdded { keyboard, name });
                    }
                }
                input::Event::Device(DeviceEvent::Removed(removed)) => {
                    let device = removed.device();
                    self.tablet_removed(&device, out);
                    self.pointers
                        .retain(|(pointer, _)| pointer.sysname() != device.sysname());
                    if device.has_capability(DeviceCapability::Touch) {
                        self.touch_screens = self.touch_screens.saturating_sub(1);
                    }
                    if let Some(keyboard) = self.keyboards.remove(device.sysname()) {
                        out.push(BackendEvent::KeyboardRemoved(keyboard.id));
                    }
                }
                input::Event::Tablet(tool) => self.tool_event(&tool, first, out),
                input::Event::TabletPad(pad) => self.pad_event(&pad, out),
                input::Event::Touch(TouchEvent::Down(down)) => {
                    out.push(touch(down.slot(), &down, true));
                }
                input::Event::Touch(TouchEvent::Motion(motion)) => {
                    out.push(touch(motion.slot(), &motion, false));
                }
                input::Event::Touch(TouchEvent::Up(up)) => {
                    out.push(BackendEvent::TouchUp(up.slot().unwrap_or(0) as i32));
                }
                input::Event::Touch(TouchEvent::Frame(_)) => out.push(BackendEvent::TouchFrame),
                input::Event::Touch(TouchEvent::Cancel(_)) => out.push(BackendEvent::TouchCancel),
                input::Event::Keyboard(KeyboardEvent::Key(key)) => {
                    // A key held on two keyboards at once is down once:
                    // it goes down with the first and up with the last.
                    let pressed = key.key_state() == KeyState::Pressed;
                    if key.seat_key_count() == u32::from(pressed) {
                        out.push(BackendEvent::Key {
                            keyboard: self
                                .keyboards
                                .get(key.device().sysname())
                                .map(|keyboard| keyboard.id),
                            code: key.key(),
                            pressed,
                        });
                    }
                }
                input::Event::Pointer(PointerEvent::Motion(motion)) => {
                    out.push(BackendEvent::RelativeMotion {
                        dx: motion.dx(),
                        dy: motion.dy(),
                        unaccelerated: (motion.dx_unaccelerated(), motion.dy_unaccelerated()),
                    });
                }
                input::Event::Pointer(PointerEvent::MotionAbsolute(motion)) => {
                    out.push(BackendEvent::Motion {
                        output: first.id,
                        x: motion.absolute_x_transformed(first.size.w as u32),
                        y: motion.absolute_y_transformed(first.size.h as u32),
                    });
                }
                input::Event::Pointer(PointerEvent::Button(button)) => {
                    out.push(BackendEvent::Button {
                        button: button.button(),
                        pressed: button.button_state() == ButtonState::Pressed,
                    });
                }
                input::Event::Pointer(PointerEvent::ScrollWheel(scroll)) => {
                    let steps = |axis| match scroll.has_axis(axis) {
                        true => scroll.scroll_value_v120(axis).round() as i32,
                        false => 0,
                    };
                    let scroll = Scroll::wheel(steps(Axis::Horizontal), steps(Axis::Vertical));
                    out.push(BackendEvent::Axis(scroll));
                }
                input::Event::Pointer(PointerEvent::ScrollFinger(scroll)) => {
                    out.push(smooth_scroll(&scroll, ScrollSource::Finger));
                }
                input::Event::Pointer(PointerEvent::ScrollContinuous(scroll)) => {
                    out.push(smooth_scroll(&scroll, ScrollSource::Continuous));
                }
                input::Event::Gesture(gesture) => {
                    let Some(gesture) = gesture_of(gesture) else {
                        continue;
                    };
                    out.push(BackendEvent::Gesture(gesture));
                }
                _ => {}
            }
        }
        if (self.touch_screens > 0) != (screens > 0) {
            out.push(BackendEvent::HasTouch(self.touch_screens > 0));
        }
    }

    /// Has the touchpads and the mice do what is decided for them, and
    /// those plugged in later as well.
    pub fn set_pointers(&mut self, pointers: &Pointers) {
        self.decided = pointers.clone();
        for (device, described) in &mut self.pointers {
            configure(device, pointers);
            *described = describe(device);
        }
    }

    pub fn pointers(&self) -> Vec<Pointer> {
        self.pointers
            .iter()
            .map(|(_, described)| described.clone())
            .collect()
    }

    /// Lights the lights of a keyboard, unless they are lit so already.
    pub fn set_leds(&mut self, id: u32, leds: Leds) {
        let mut keyboards = self.keyboards.values_mut();
        let Some(keyboard) = keyboards.find(|keyboard| keyboard.id == id) else {
            return;
        };
        if keyboard.leds.replace(leds) == Some(leds) {
            return;
        }
        let lights = [
            (leds.caps, Led::CAPSLOCK),
            (leds.num, Led::NUMLOCK),
            (leds.scroll, Led::SCROLLLOCK),
        ];
        let lit = lights.into_iter().filter(|(lit, _)| *lit);
        keyboard
            .device
            .led_update(lit.fold(Led::empty(), |all, (_, led)| all | led));
    }
}

/// The groups of buttons, rings and strips of a pad, each with the mode
/// it is in.
fn pad_groups(device: &input::Device) -> Vec<PadGroup> {
    let count = |number: i32| 0..number.max(0) as u32;
    let groups = count(device.tablet_pad_number_of_mode_groups());
    let groups = groups.filter_map(|index| device.tablet_pad_mode_group(index));
    groups
        .map(|group| PadGroup {
            buttons: count(device.tablet_pad_number_of_buttons())
                .filter(|&button| group.has_button(button))
                .collect(),
            rings: count(device.tablet_pad_number_of_rings())
                .filter(|&ring| group.has_ring(ring))
                .collect(),
            strips: count(device.tablet_pad_number_of_strips())
                .filter(|&strip| group.has_strip(strip))
                .collect(),
            modes: group.number_of_modes(),
            mode: group.mode(),
        })
        .collect()
}

/// What can be said of a tool from the start.
fn describe_tool(tool: &TabletTool, id: u32) -> Tool {
    Tool {
        id,
        kind: match tool.tool_type() {
            Some(TabletToolType::Eraser) => ToolKind::Eraser,
            Some(TabletToolType::Brush) => ToolKind::Brush,
            Some(TabletToolType::Pencil) => ToolKind::Pencil,
            Some(TabletToolType::Airbrush) => ToolKind::Airbrush,
            Some(TabletToolType::Mouse) => ToolKind::Mouse,
            Some(TabletToolType::Lens) => ToolKind::Lens,
            _ => ToolKind::Pen,
        },
        serial: tool.is_unique().then(|| tool.serial()),
        model: tool.tool_id(),
        tilt: tool.has_tilt(),
        pressure: tool.has_pressure(),
        distance: tool.has_distance(),
        rotation: tool.has_rotation(),
        slider: tool.has_slider(),
        wheel: tool.has_wheel(),
    }
}

/// Where a tool is and how it is held: on the whole of the output a
/// tablet stands for.
fn tool_axes(event: &TabletToolEvent, head: &Head) -> ToolAxes {
    ToolAxes {
        output: head.id,
        x: event.x_transformed(head.size.w as u32),
        y: event.y_transformed(head.size.h as u32),
        pressure: event.pressure(),
        distance: event.distance(),
        tilt: (event.tilt_x(), event.tilt_y()),
        rotation: event.rotation(),
        slider: event.slider_position(),
        wheel: (event.wheel_delta(), event.wheel_delta_discrete() as i32),
    }
}

/// A touchpad is what can be tapped.
fn is_touchpad(device: &input::Device) -> bool {
    device.config_tap_finger_count() > 0
}

/// Has a touchpad or a mouse do what is decided for it. What it cannot
/// do it is not asked; what is left to it is what it does by default.
fn configure(device: &mut input::Device, decided: &Pointers) {
    let (speed, accel, natural) = match is_touchpad(device) {
        true => {
            let pad = &decided.touchpad;
            let _ = device.config_tap_set_enabled(pad.tap);
            let _ = device.config_tap_set_drag_enabled(pad.tap_drag);
            let _ = device.config_dwt_set_enabled(pad.disable_while_typing);
            let scroll = pad.scroll.map(|scroll| match scroll {
                Scrolling::TwoFinger => ScrollMethod::TwoFinger,
                Scrolling::Edge => ScrollMethod::Edge,
            });
            if let Some(scroll) = scroll.or(device.config_scroll_default_method()) {
                let _ = device.config_scroll_set_method(scroll);
            }
            let click = pad.click.map(|click| match click {
                Clicking::ButtonAreas => ClickMethod::ButtonAreas,
                Clicking::Clickfinger => ClickMethod::Clickfinger,
            });
            if let Some(click) = click.or(device.config_click_default_method()) {
                let _ = device.config_click_set_method(click);
            }
            let _ = device.config_send_events_set_mode(match pad.send_events {
                SendEvents::Enabled => SendEventsMode::ENABLED,
                SendEvents::Disabled => SendEventsMode::DISABLED,
                SendEvents::DisabledOnExternalMouse => SendEventsMode::DISABLED_ON_EXTERNAL_MOUSE,
            });
            (pad.speed, pad.accel, pad.natural_scroll)
        }
        false => {
            let mouse = &decided.mouse;
            if device.config_left_handed_is_available() {
                let _ = device.config_left_handed_set(mouse.left_handed);
            }
            (mouse.speed, mouse.accel, mouse.natural_scroll)
        }
    };
    if device.config_accel_is_available() {
        let _ = device.config_accel_set_speed(speed);
        let accel = accel.map(|accel| match accel {
            Accel::Adaptive => AccelProfile::Adaptive,
            Accel::Flat => AccelProfile::Flat,
        });
        if let Some(accel) = accel.or(device.config_accel_default_profile()) {
            let _ = device.config_accel_set_profile(accel);
        }
    }
    if device.config_scroll_has_natural_scroll() {
        let _ = device.config_scroll_set_natural_scroll_enabled(natural);
    }
}

/// What a touchpad or a mouse can be asked to do, and does.
fn describe(device: &input::Device) -> Pointer {
    let touchpad = is_touchpad(device);
    let can = [
        ("tap", touchpad),
        ("tap_drag", touchpad),
        ("natural_scroll", device.config_scroll_has_natural_scroll()),
        ("speed", device.config_accel_is_available()),
        ("disable_while_typing", device.config_dwt_is_available()),
        (
            "left_handed",
            !touchpad && device.config_left_handed_is_available(),
        ),
    ];
    let accel = |profile| match profile {
        AccelProfile::Adaptive => Some(Accel::Adaptive),
        AccelProfile::Flat => Some(Accel::Flat),
        _ => None,
    };
    let scroll = |method| match method {
        ScrollMethod::TwoFinger => Some(Scrolling::TwoFinger),
        ScrollMethod::Edge => Some(Scrolling::Edge),
        _ => None,
    };
    let click = |method| match method {
        ClickMethod::ButtonAreas => Some(Clicking::ButtonAreas),
        ClickMethod::Clickfinger => Some(Clicking::Clickfinger),
        _ => None,
    };
    let modes = device.config_send_events_modes();
    let send_events = [
        (SendEvents::Enabled, true),
        (
            SendEvents::Disabled,
            modes.contains(SendEventsMode::DISABLED),
        ),
        (
            SendEvents::DisabledOnExternalMouse,
            modes.contains(SendEventsMode::DISABLED_ON_EXTERNAL_MOUSE),
        ),
    ];
    Pointer {
        name: device.name().to_string(),
        touchpad,
        can: can
            .into_iter()
            .filter(|can| can.1)
            .map(|can| can.0)
            .collect(),
        accels: device
            .config_accel_profiles()
            .into_iter()
            .filter_map(accel)
            .collect(),
        scrolls: device
            .config_scroll_methods()
            .into_iter()
            .filter_map(scroll)
            .collect(),
        clicks: device
            .config_click_methods()
            .into_iter()
            .filter_map(click)
            .collect(),
        send_events: match touchpad {
            true => send_events
                .into_iter()
                .filter(|mode| mode.1)
                .map(|mode| mode.0)
                .collect(),
            false => Vec::new(),
        },
        accel: device.config_accel_profile().and_then(accel),
        scroll: device.config_scroll_method().and_then(scroll),
        click: device.config_click_method().and_then(click),
    }
}

/// Scrolling from a touchpad or the like is reported in pixels already.
/// A scroll that is measured in pixels. An axis that is named and has
/// not moved is how the end of scrolling along it is told.
fn smooth_scroll(scroll: &impl PointerScrollEvent, source: ScrollSource) -> BackendEvent {
    let value = |axis| scroll.has_axis(axis).then(|| scroll.scroll_value(axis));
    let (horizontal, vertical) = (value(Axis::Horizontal), value(Axis::Vertical));
    BackendEvent::Axis(Scroll {
        source: Some(source),
        pixels: (horizontal.unwrap_or(0.0), vertical.unwrap_or(0.0)),
        steps: (0, 0),
        stopped: (horizontal == Some(0.0), vertical == Some(0.0)),
    })
}

/// A gesture as oriel takes it, or `None` for one of a kind libinput
/// came to know after this was written.
fn gesture_of(gesture: GestureEvent) -> Option<Gesture> {
    let begin = |kind, fingers: i32| Gesture::Begin(kind, fingers.max(0) as u32);
    fn motion(update: &impl GestureEventCoordinates, scale: f64, rotation: f64) -> Gesture {
        Gesture::Update(GestureMotion {
            moved: (update.dx(), update.dy()),
            unaccelerated: (update.dx_unaccelerated(), update.dy_unaccelerated()),
            scale,
            rotation,
        })
    }
    Some(match gesture {
        GestureEvent::Swipe(GestureSwipeEvent::Begin(event)) => {
            begin(GestureKind::Swipe, event.finger_count())
        }
        GestureEvent::Swipe(GestureSwipeEvent::Update(event)) => motion(&event, 1.0, 0.0),
        GestureEvent::Swipe(GestureSwipeEvent::End(event)) => Gesture::End(event.cancelled()),
        GestureEvent::Pinch(GesturePinchEvent::Begin(event)) => {
            begin(GestureKind::Pinch, event.finger_count())
        }
        GestureEvent::Pinch(GesturePinchEvent::Update(event)) => {
            motion(&event, event.scale(), event.angle_delta())
        }
        GestureEvent::Pinch(GesturePinchEvent::End(event)) => Gesture::End(event.cancelled()),
        GestureEvent::Hold(GestureHoldEvent::Begin(event)) => {
            begin(GestureKind::Hold, event.finger_count())
        }
        GestureEvent::Hold(GestureHoldEvent::End(event)) => Gesture::End(event.cancelled()),
        _ => return None,
    })
}
