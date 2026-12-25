//! The pointer: what is under it, which surface it belongs to, and what a
//! button does where.

use protocols::relative_pointer_v1::ZwpRelativePointerV1;
use protocols::wayland::wl_pointer::{Axis, AxisSource, ButtonState};
use protocols::wayland::{WlPointer, WlSurface};
use wire::Fixed;

use super::{BUTTON_LEFT, BUTTON_RIGHT, Cursor, Grab, Hit, PointerFocus};
use crate::backend::{Scroll, ScrollSource};
use crate::decoration::{self, EDGE_BOTTOM, EDGE_LEFT, EDGE_RIGHT, EDGE_TOP, Part};
use crate::geometry::{Point, Rect};
use crate::scene::tooltip::Tip;
use crate::settings::Pointers;
use crate::state::State;
use crate::wm::{Mode, WindowId};

/// Two presses on a title bar within this many milliseconds maximize.
const DOUBLE_CLICK_MS: u32 = 400;
/// The smallest content a window can be resized to by dragging.
const MIN_CONTENT: i32 = 64;

impl State {
    /// Decides what the touchpads and the mice do, and has them do it
    /// from now on. A speed that cannot be is refused.
    pub fn set_pointers(&mut self, pointers: Pointers) -> Result<(), String> {
        let written = self.settings.set_pointers(pointers);
        self.backend.set_pointers(self.settings.pointers());
        written
    }

    /// Finds what is under a point, front to back as it is drawn
    /// ([`crate::scene::stack`]). What is of a window that has a modal
    /// dialog is not reached, only found.
    pub fn hit_test(&self, x: i32, y: i32) -> Hit {
        let hit = self.hit_at(x, y);
        let window = match &hit {
            Hit::Surface {
                window: Some(window),
                ..
            }
            | Hit::Decoration { window, .. } => *window,
            _ => return hit,
        };
        match self.wm.modal_child(window) {
            Some(_) => Hit::Blocked(window),
            None => hit,
        }
    }

    /// What there is to say about what is under the pointer: what the
    /// buttons of a window do, and the answers to a question.
    fn tip_of(&self, hit: &Hit) -> Option<Tip> {
        let (window, part) = match *hit {
            Hit::Decoration { window, part } => (window, part),
            Hit::Ask(choice) => return self.ask_tip(choice?),
            Hit::Nothing | Hit::Surface { .. } | Hit::Blocked(_) => return None,
        };
        let window = self.wm.get(window)?;
        let (anchor, says) = decoration::button(window.rect, window.mode, part)?;
        let index = [Part::Close, Part::Maximize, Part::Minimize]
            .iter()
            .position(|button| *button == part)?;
        Some(Tip {
            key: (window.id.0 << 2) | index as u64,
            text: self.say(says).to_string(),
            anchor,
        })
    }

    fn pointers_of(&self, surface: &WlSurface) -> Vec<WlPointer> {
        let client = surface.client().id();
        let owned = |pointer: &&WlPointer| pointer.client().id() == client && pointer.is_alive();
        self.seat.pointers.iter().filter(owned).cloned().collect()
    }

    fn pointer_frame(pointers: &[WlPointer]) {
        for pointer in pointers {
            pointer.frame();
        }
    }

    pub(crate) fn surface_position(&self, origin: Point) -> (Fixed, Fixed) {
        let (x, y) = self.seat.position;
        (
            Fixed::from_f64(x - f64::from(origin.x)),
            Fixed::from_f64(y - f64::from(origin.y)),
        )
    }

    /// Moves the pointer focus to the surface under the pointer and reports
    /// the position to it.
    pub fn update_pointer_focus(&mut self, time: u32) {
        let point = self.seat.pointer_point();
        // An open menu has the pointer, once no button held on a
        // surface is yet to come up there.
        let hit = match self.menu.is_some() && self.seat.forwarded.is_empty() {
            true => Hit::Nothing,
            false => self.hit_test(point.x, point.y),
        };
        self.hover_tip(self.tip_of(&hit));
        self.over_button = match hit {
            Hit::Decoration { window, part } if !matches!(part, Part::Title | Part::Resize(_)) => {
                Some((window, part))
            }
            _ => None,
        };
        let target = match hit {
            Hit::Surface {
                surface,
                origin,
                window,
                ..
            } => Some(PointerFocus {
                offset: self.tree_offset(&surface),
                surface,
                origin,
                window,
                reported: self.surface_position(origin),
            }),
            _ => None,
        };
        let old = self.seat.focus.as_ref().map(|focus| focus.surface.clone());
        let new = target.as_ref().map(|focus| focus.surface.clone());
        if old == new {
            // Same surface: report the position if it is a new one.
            let before = self.seat.focus.as_ref().map(|focus| focus.reported);
            if let Some(target) = target.filter(|target| Some(target.reported) != before) {
                let (x, y) = target.reported;
                let pointers = self.pointers_of(&target.surface);
                for pointer in &pointers {
                    pointer.motion(time, x, y);
                }
                Self::pointer_frame(&pointers);
                self.seat.focus = Some(target);
            }
            // The window it is on may have got the focus, or lost it.
            self.sync_constraint();
            return;
        }
        if let Some(old) = old.filter(|old| old.is_alive()) {
            let pointers = self.pointers_of(&old);
            let serial = self.server.next_serial();
            for pointer in &pointers {
                pointer.leave(serial, &old);
            }
            Self::pointer_frame(&pointers);
        }
        // Until the new client sets a cursor, the arrow is shown.
        self.seat.cursor = Cursor::Default;
        if let Some(target) = &target {
            let (x, y) = self.surface_position(target.origin);
            let pointers = self.pointers_of(&target.surface);
            let serial = self.server.next_serial();
            for pointer in &pointers {
                pointer.enter(serial, &target.surface, x, y);
            }
            Self::pointer_frame(&pointers);
        }
        self.seat.focus = target;
        self.sync_constraint();
    }

    /// What is under the pointer may have changed without it moving: a
    /// surface came or went, moved, changed size or took another input
    /// region. The pointer is on what is there now, unless a button held
    /// down keeps it where it was, or a tool of a tablet has the cursor.
    pub fn sync_pointer(&mut self) {
        let free = self.seat.grab == Grab::None && self.seat.buttons == 0;
        if free && !self.tablets.tool_on_surface() {
            self.update_pointer_focus(self.time_ms());
        }
    }

    /// The pointer was moved by this much, as a mouse or a touchpad
    /// reports it.
    pub fn pointer_relative(&mut self, time: u32, moved: (f64, f64), unaccelerated: (f64, f64)) {
        self.send_relative(moved, unaccelerated);
        let (x, y) = self.seat.position;
        self.pointer_motion(time, x + moved.0, y + moved.1);
    }

    /// Tells the client the pointer is on how far the mouse was moved,
    /// as it came out of the acceleration and as it went in.
    fn send_relative(&self, moved: (f64, f64), unaccelerated: (f64, f64)) {
        let Some(focus) = &self.seat.focus else {
            return;
        };
        let client = focus.surface.client().id();
        let owned = |pointer: &&ZwpRelativePointerV1| pointer.client().id() == client;
        let mut told = self.seat.relative.iter().filter(owned).peekable();
        if told.peek().is_none() {
            return;
        }
        let time = self.start.elapsed().as_micros() as u64;
        let [dx, dy, raw_x, raw_y] =
            [moved.0, moved.1, unaccelerated.0, unaccelerated.1].map(Fixed::from_f64);
        for pointer in told {
            pointer.relative_motion((time >> 32) as u32, time as u32, dx, dy, raw_x, raw_y);
        }
        // Whether or not the pointer goes anywhere after this, which a
        // client would wait to hear the end of.
        Self::pointer_frame(&self.pointers_of(&focus.surface));
    }

    /// The pointer was put at a place, by a device that says where it is
    /// and not how far it went: that is how far it is from where it was
    /// put last.
    pub fn pointer_absolute(&mut self, time: u32, x: f64, y: f64) {
        if let Some(last) = self.seat.placed.replace((x, y)) {
            let moved = (x - last.0, y - last.1);
            self.send_relative(moved, moved);
        }
        self.pointer_motion(time, x, y);
    }

    /// Moves the pointer to a place, or as near to it as it may go.
    pub fn pointer_motion(&mut self, time: u32, x: f64, y: f64) {
        // It goes where things stand after what came before it.
        self.settle();
        let Some((x, y)) = self.constrained(x, y) else {
            // A client keeps it where it is; the user is there all the
            // same.
            self.note_input();
            return;
        };
        // Off every output, it stops at the edge of the nearest.
        let output = self
            .wm
            .screen_at(Point::new(x.floor() as i32, y.floor() as i32))
            .rect;
        let x = x.clamp(f64::from(output.x), f64::from(output.right() - 1));
        let y = y.clamp(f64::from(output.y), f64::from(output.bottom() - 1));
        self.seat.position = (x, y);
        if self.note_input() {
            return;
        }
        // An open menu has the pointer to itself.
        if self.menu_motion() {
            return;
        }
        let point = self.seat.pointer_point();
        match self.seat.grab {
            Grab::Drag => self.drag_motion(time),
            Grab::Move { window, offset } => {
                if !self.carry_over_overview() {
                    self.drag_move(window, offset, point);
                }
                self.follow_snap();
            }
            Grab::Resize {
                window,
                edges,
                start,
                pointer,
            } => self.drag_resize(window, edges, start, point.offset(-pointer.x, -pointer.y)),
            Grab::None if !self.seat.forwarded.is_empty() => {
                // A button is held on a surface: it keeps the pointer.
                // The client may have moved the surface within its tree
                // since, as one dragging a subsurface around does.
                let offset = self
                    .seat
                    .focus
                    .as_ref()
                    .map(|f| self.tree_offset(&f.surface));
                if let (Some(offset), Some(focus)) = (offset, &mut self.seat.focus) {
                    let moved = (offset.x - focus.offset.x, offset.y - focus.offset.y);
                    focus.origin = focus.origin.offset(moved.0, moved.1);
                    focus.offset = offset;
                }
                let position = self.seat.focus.as_ref().map(|focus| focus.origin);
                let position = position.map(|origin| self.surface_position(origin));
                if let (Some((x, y)), Some(focus)) = (position, &mut self.seat.focus) {
                    focus.reported = (x, y);
                    let surface = focus.surface.clone();
                    let pointers = self.pointers_of(&surface);
                    for pointer in &pointers {
                        pointer.motion(time, x, y);
                    }
                    Self::pointer_frame(&pointers);
                }
            }
            Grab::None => {
                // A window pressed on in an overview is picked up once the
                // pointer has gone far enough.
                if !self.pick_up_in_overview() {
                    self.update_pointer_focus(time);
                }
            }
        }
    }

    pub(crate) fn drag_move(&mut self, window: WindowId, offset: Point, point: Point) {
        let Some(current) = self.wm.get(window) else {
            return;
        };
        if current.mode != Mode::Normal {
            // Dragging a window that fills the area or half of it pulls
            // it loose: it shrinks back and stays under the pointer, held
            // by the point of it it was held by, as far along and, out of
            // its title bar, as far down. That is by where it is held,
            // not where the pointer is, which over an overview is on the
            // window drawn small, nowhere near where it is.
            let old = current.rect;
            let Some(toplevel) = self.toplevel_of(window) else {
                return;
            };
            let Some(restored) = self.wm.set_mode(window, Mode::Normal) else {
                return;
            };
            let along = |at: i32, old: i32, new: i32| {
                let part = f64::from(at) / f64::from(old.max(1));
                (part.clamp(0.0, 1.0) * f64::from(new)) as i32
            };
            let title = decoration::TITLE_HEIGHT;
            let grab_y = match offset.y < title {
                true => offset.y.min(title / 2),
                false => along(offset.y, old.h, restored.h),
            };
            let offset = Point::new(along(offset.x, old.w, restored.w), grab_y);
            let origin = Point::new(point.x - offset.x, point.y - offset.y);
            self.wm
                .set_rect(window, Rect::from_parts(origin, old.size()));
            // It glides out of the place it filled, from where it is
            // drawn now; carried over an overview, it is drawn small by
            // the pointer instead, and grows from there.
            if !self.overview_shown(self.wm.screen_at(point).id) {
                self.glide(window, old);
            }
            self.configure_toplevel(&toplevel, Some(Rect::from_parts(origin, restored.size())));
            // A drag that carries it goes on as it was.
            if matches!(self.seat.grab, Grab::Move { .. }) {
                self.seat.grab = Grab::Move { window, offset };
            }
            return;
        }
        let origin = Point::new(point.x - offset.x, point.y - offset.y);
        self.wm.drag_to(window, origin, point);
    }

    fn drag_resize(&mut self, window: WindowId, edges: u32, start: Rect, delta: Point) {
        let Some(toplevel) = self.toplevel_of(window) else {
            return;
        };
        let extents = self.toplevel_extents(&toplevel);
        let data = &self.toplevels[&toplevel];
        let (pad_w, pad_h) = (extents.left + extents.right, extents.top + extents.bottom);
        let limit = |value: i32, min: i32, max: i32, pad: i32| {
            let low = min.max(MIN_CONTENT) + pad;
            let high = if max > 0 {
                (max + pad).max(low)
            } else {
                i32::MAX
            };
            value.clamp(low, high)
        };
        let mut frame = start;
        if edges & EDGE_LEFT != 0 {
            frame.w = limit(start.w - delta.x, data.min.w, data.max.w, pad_w);
            frame.x = start.right() - frame.w;
        } else if edges & EDGE_RIGHT != 0 {
            frame.w = limit(start.w + delta.x, data.min.w, data.max.w, pad_w);
        }
        if edges & EDGE_TOP != 0 {
            frame.h = limit(start.h - delta.y, data.min.h, data.max.h, pad_h);
            frame.y = start.bottom() - frame.h;
        } else if edges & EDGE_BOTTOM != 0 {
            frame.h = limit(start.h + delta.y, data.min.h, data.max.h, pad_h);
        }
        self.resize_toplevel(&toplevel, frame);
    }

    pub fn start_move(&mut self, window: WindowId) {
        let Some(rect) = self.wm.get(window).map(|window| window.rect) else {
            return;
        };
        let point = self.seat.pointer_point();
        self.carry(window, Point::new(point.x - rect.x, point.y - rect.y));
    }

    /// Has the pointer carry a window by a point of it, so far from its
    /// corner.
    pub(crate) fn carry(&mut self, window: WindowId, offset: Point) {
        self.release_pointer_focus();
        self.seat.grab = Grab::Move { window, offset };
    }

    /// The window being dragged, which goes along to another workspace.
    pub(crate) fn carried(&self) -> Option<WindowId> {
        match self.seat.grab {
            Grab::Move { window, .. } => Some(window),
            Grab::Drag => self.dragged_window(),
            _ => None,
        }
    }

    pub fn start_resize(&mut self, window: WindowId, edges: u32) {
        let Some(current) = self.wm.get(window) else {
            return;
        };
        let (Some(toplevel), Mode::Normal | Mode::Half(_)) =
            (self.toplevel_of(window), current.mode)
        else {
            return;
        };
        let start = current.rect;
        if edges == 0 {
            return;
        }
        // Resizing a half pulls it loose where it is: the size it has now
        // is the one it goes on from, and the one it had before is
        // forgotten.
        let loose = current.mode != Mode::Normal;
        if loose {
            self.wm.set_mode(window, Mode::Normal);
        }
        self.release_pointer_focus();
        self.seat.grab = Grab::Resize {
            window,
            edges,
            start,
            pointer: self.seat.pointer_point(),
        };
        self.toplevels[&toplevel].resize = Some((edges, start));
        self.configure_toplevel(&toplevel, loose.then_some(start));
    }

    /// Takes the pointer away from the client for the duration of a grab.
    pub(crate) fn release_pointer_focus(&mut self) {
        self.seat.forwarded.clear();
        if let Some(focus) = self
            .seat
            .focus
            .take()
            .filter(|focus| focus.surface.is_alive())
        {
            let pointers = self.pointers_of(&focus.surface);
            let serial = self.server.next_serial();
            for pointer in &pointers {
                pointer.leave(serial, &focus.surface);
            }
            Self::pointer_frame(&pointers);
        }
        self.seat.cursor = Cursor::Default;
        self.sync_constraint();
    }

    /// Whether a client holds the pointer with a button it was sent.
    pub fn holds_pointer(&self, client: wire::ClientId) -> bool {
        let focus = self.seat.focus.as_ref();
        !self.seat.forwarded.is_empty()
            && focus.is_some_and(|focus| focus.surface.client().id() == client)
    }

    /// Ends a move, a resize or a drag.
    pub fn end_grab(&mut self, time: u32) {
        let moved = self.carried();
        if self.seat.grab == Grab::Drag {
            self.end_drag();
        }
        if let Grab::Resize { window, .. } = self.seat.grab
            && let Some(toplevel) = self.toplevel_of(window)
        {
            self.toplevels[&toplevel].resize = None;
            self.configure_toplevel(&toplevel, None);
        }
        // A window let go over an overview goes to the workspace it is
        // over there; one let go at an edge of the output snaps to it.
        let carried = self.drop_in_overview();
        if let (Some(window), Some((mode, screen)), false) = (moved, self.take_snap(), carried) {
            self.wm.move_to_screen(window, screen);
            self.set_window_mode(window, mode);
        }
        // The window let go of is the one being worked with, even if
        // Alt+Tab brought another forward while it was held. It is on a
        // place that shows, as it went along with the pointer.
        if let (Some(window), false) = (moved, carried) {
            self.wm.focus(window);
        }
        self.seat.grab = Grab::None;
        self.update_pointer_focus(time);
    }

    pub fn pointer_button(&mut self, time: u32, button: u32, pressed: bool) {
        // It goes where things stand after what came before it.
        self.settle();
        self.seat.tap = None;
        if pressed {
            self.dismiss_tip();
            self.ping_focused();
        }
        self.seat.buttons = match pressed {
            true => self.seat.buttons + 1,
            false => self.seat.buttons.saturating_sub(1),
        };
        // A button that finds the screen dark only brings it back.
        if pressed && self.note_input() {
            return;
        }
        if self.seat.grab != Grab::None {
            if !pressed && self.seat.buttons == 0 {
                self.end_grab(time);
            }
            return;
        }
        // An open menu has the buttons to itself, and a press that is
        // not on it does no more than close it. A button that went down
        // on a surface before it opened comes up there all the same.
        let held = !pressed && self.seat.forwarded.contains(&button);
        if !held && self.menu_button(pressed) {
            return;
        }
        if pressed && self.press(time, button) {
            return;
        }
        if !pressed && self.seat.buttons == 0 && self.click_in_overview(button) {
            return;
        }
        if !pressed && !self.seat.forwarded.contains(&button) {
            return;
        }
        let Some(surface) = self.seat.focus.as_ref().map(|focus| focus.surface.clone()) else {
            return;
        };
        let state = match pressed {
            true => {
                self.seat.forwarded.push(button);
                ButtonState::Pressed
            }
            false => {
                self.seat.forwarded.retain(|&other| other != button);
                ButtonState::Released
            }
        };
        let pointers = self.pointers_of(&surface);
        let serial = self.server.next_serial();
        for pointer in &pointers {
            pointer.button(serial, time, button, state);
        }
        Self::pointer_frame(&pointers);
        if !pressed && self.seat.forwarded.is_empty() {
            // The implicit grab is over; the pointer may be elsewhere now.
            self.update_pointer_focus(time);
        }
    }

    /// The output that is pressed on, or touched, is the one that is
    /// meant from here on: where windows open, and whose workspace keys
    /// change.
    pub(super) fn mean_output(&mut self, point: Point) {
        self.focus_output(self.wm.screen_at(point).id);
    }

    /// Turns to what was pressed on, or touched: who has the keyboard
    /// and which window is in front follow from it. Returns the window
    /// it is of, if it is of one.
    pub(super) fn attend(&mut self, hit: &Hit) -> Option<WindowId> {
        // A part of the desktop that is pressed on takes the keyboard if
        // it takes it that way, and a press on a window or on nothing
        // takes it from one that had.
        let layer = match hit {
            Hit::Surface { layer, .. } => layer.clone(),
            _ => None,
        };
        self.press_layer(layer.as_ref());
        let (window, hit_client) = match hit {
            Hit::Nothing | Hit::Ask(_) => (None, None),
            Hit::Surface {
                surface, window, ..
            } => (*window, Some(surface.client().id())),
            Hit::Decoration { window, .. } | Hit::Blocked(window) => (Some(*window), None),
        };
        // A press outside the client that holds a popup grab ends the
        // grab, and so does one beside a menu of the desktop.
        let surface = match hit {
            Hit::Surface { surface, .. } => Some(surface),
            _ => None,
        };
        if let Some(grabbing) = self.seat.popup_grab.last()
            && (hit_client != Some(grabbing.client().id()) || self.press_leaves_lifted(surface))
        {
            self.dismiss_popups();
        }
        if let Some(window) = window
            && self.seat.popup_grab.is_empty()
        {
            self.focus_window(window);
        }
        // What was pressed has the keyboard before it hears of the press.
        self.settle();
        window
    }

    /// Handles a button press. Returns `true` when the compositor used it
    /// and the client must not see it.
    fn press(&mut self, time: u32, button: u32) -> bool {
        let point = self.seat.pointer_point();
        let hit = self.hit_test(point.x, point.y);
        self.mean_output(point);
        // Locked, a press is the lock's or nobody's, and does nothing
        // else.
        if self.locked() {
            return matches!(hit, Hit::Nothing);
        }
        // A surface that holds the pointer with one button gets the others.
        if let (Hit::Ask(choice), true) = (&hit, self.seat.forwarded.is_empty()) {
            if !self.seat.popup_grab.is_empty() {
                self.dismiss_popups();
            }
            if let (Some(choice), BUTTON_LEFT) = (*choice, button) {
                self.answer(choice);
            }
            return true;
        }
        if matches!(hit, Hit::Nothing) && self.press_overview(button) {
            return true;
        }
        let window = self.attend(&hit);
        // Its modal dialog was given the focus instead, and shows it.
        if matches!(hit, Hit::Blocked(_)) {
            self.blink_focused();
            return true;
        }
        if let Some(window) = window
            && self.seat.main_modifier()
        {
            match button {
                BUTTON_LEFT => self.start_move(window),
                BUTTON_RIGHT => {
                    // The quarter of the window under the pointer decides
                    // which corner moves.
                    let rect = self.wm.get(window).map_or(Rect::default(), |w| w.rect);
                    let horizontal = if point.x < rect.x + rect.w / 2 {
                        EDGE_LEFT
                    } else {
                        EDGE_RIGHT
                    };
                    let vertical = if point.y < rect.y + rect.h / 2 {
                        EDGE_TOP
                    } else {
                        EDGE_BOTTOM
                    };
                    self.start_resize(window, horizontal | vertical);
                }
                _ => return false,
            }
            return true;
        }
        let Hit::Decoration { window, part } = hit else {
            // Re-evaluate: focusing may have raised another surface.
            if self.seat.forwarded.is_empty() {
                self.update_pointer_focus(time);
            }
            return false;
        };
        // The button that asks for a menu, on the bar that is the
        // window's: what can be done with the window.
        if button == BUTTON_RIGHT && !matches!(part, Part::Resize(_)) {
            self.open_window_menu(window, point);
        }
        if button != BUTTON_LEFT {
            return true;
        }
        match part {
            Part::Close => self.close_window(window),
            Part::Maximize => self.toggle_maximize(window),
            Part::Minimize => self.minimize_window(window),
            Part::Resize(edges) => self.start_resize(window, edges),
            Part::Title => {
                let double = self.seat.last_title_click.take().is_some_and(|(at, on)| {
                    on == window && time.wrapping_sub(at) < DOUBLE_CLICK_MS
                });
                if double {
                    self.toggle_maximize(window);
                } else {
                    self.seat.last_title_click = Some((time, window));
                    self.start_move(window);
                }
            }
        }
        true
    }

    /// Scrolling. What is under the pointer is told all that is known
    /// of it, as far as its version of the protocol has words for that:
    /// what it comes from, how far it goes in pixels and, for a wheel, in
    /// steps, and that it is over. The steps of a wheel are told in
    /// 120ths from version 8 and in whole ones before, each time enough
    /// has come together to make one.
    pub fn pointer_axis(&mut self, time: u32, scroll: Scroll) {
        // It goes where things stand after what came before it.
        self.settle();
        self.seat.tap = None;
        if self.note_input() {
            return;
        }
        // Whole steps of the wheel, of what it turned now and before.
        let whole = |rest: &mut i32, steps: i32| {
            *rest += steps;
            let whole = *rest / 120;
            *rest -= whole * 120;
            whole
        };
        let rest = &mut self.seat.wheel_rest;
        let whole = (
            whole(&mut rest.0, scroll.steps.0),
            whole(&mut rest.1, scroll.steps.1),
        );
        // Over an overview, the wheel turns to another workspace.
        if self.scroll_overview(&scroll, whole.1) {
            return;
        }
        let Some(surface) = self.seat.focus.as_ref().map(|focus| focus.surface.clone()) else {
            return;
        };
        let source = scroll.source.map(|source| match source {
            ScrollSource::Wheel => AxisSource::Wheel,
            ScrollSource::Finger => AxisSource::Finger,
            ScrollSource::Continuous => AxisSource::Continuous,
        });
        let (pixels, steps, stopped) = (scroll.pixels, scroll.steps, scroll.stopped);
        let axes = [
            (Axis::VerticalScroll, pixels.1, steps.1, whole.1, stopped.1),
            (
                Axis::HorizontalScroll,
                pixels.0,
                steps.0,
                whole.0,
                stopped.0,
            ),
        ];
        let pointers = self.pointers_of(&surface);
        for pointer in &pointers {
            if let Some(source) = source {
                pointer.axis_source(source);
            }
            for (axis, pixels, steps, whole, stopped) in axes {
                // One or the other: whole steps are not told to those
                // that are told of their parts.
                if pointer.version() >= 8 {
                    if steps != 0 {
                        pointer.axis_value120(axis, steps);
                    }
                } else if whole != 0 {
                    pointer.axis_discrete(axis, whole);
                }
                if pixels != 0.0 {
                    pointer.axis(time, axis, Fixed::from_f64(pixels));
                }
                if stopped {
                    pointer.axis_stop(time, axis);
                }
            }
        }
        Self::pointer_frame(&pointers);
    }
}
