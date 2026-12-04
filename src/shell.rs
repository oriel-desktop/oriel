//! The glue between windows as the window manager sees them and windows as
//! clients see them: focus, the actions on a window, and what to draw.

use protocols::wayland::WlSurface;
use protocols::wlr_layer_shell_v1::ZwlrLayerSurfaceV1;
use protocols::xdg_shell::XdgPopup;

use crate::input::Grab;
use crate::state::State;
use crate::wm::{Mode, ScreenId, WindowId};

impl State {
    /// Brings what follows from the rest of the state back in line with
    /// it: what an action changes is only its own part, and the rest is
    /// worked out here from how things are, rather than each action
    /// minding what else it touches. It is done at the end of every
    /// round, and before any input is handed out, so that a key or a
    /// click goes where things stand after what came before it.
    pub fn settle(&mut self) {
        // What holds on to a window or an output that is gone lets go.
        self.forget_gone_windows();
        self.forget_gone_captures();
        self.sync_focus();
    }

    /// Brings the keyboard focus and the "activated" look of windows in
    /// line with the window manager.
    fn sync_focus(&mut self) {
        // What is in front may have come to fill the screen a menu is on,
        // or the window it is for may be gone.
        self.check_menu();
        self.check_popups();
        let focused = self.wm.focused();
        if focused != self.active_window {
            let old = std::mem::replace(&mut self.active_window, focused);
            for window in [old, focused].into_iter().flatten() {
                self.reconfigure_window(window);
            }
            // Whoever the user turns to had better be there.
            self.ping_focused();
        }
        self.set_keyboard_focus(self.keyboard_target());
        // What is under the pointer may have changed without it moving.
        self.sync_pointer();
    }

    /// The surface that is to have the keyboard, as things are.
    fn keyboard_target(&self) -> Option<WlSurface> {
        // A popup that grabbed the keyboard keeps it.
        let popup = self
            .seat
            .popup_grab
            .last()
            .and_then(|popup| self.popups.get(popup));
        let surface = match popup {
            // Locked, only what the locked screen shows has it.
            _ if self.locked() => self.lock_focus(),
            Some(popup) => Some(self.xdg_surfaces[&popup.xdg].surface.clone()),
            // A part of the desktop may have the keyboard instead of a
            // window.
            None => match self.layer_with_keys() {
                Some(layer) => Some(layer.surface.clone()),
                // While the overview is open the windows are only
                // pictures of themselves: none of them has the keyboard
                // until it goes.
                None if self.overview_open(self.wm.current().id) => None,
                None => {
                    let focused = self.wm.focused();
                    let toplevel = focused.and_then(|window| self.toplevel_of(window));
                    toplevel.map(|toplevel| self.toplevels[&toplevel].surface.clone())
                }
            },
        };
        surface.filter(|surface| self.may_have_keyboard(surface))
    }

    /// Whether the keyboard is with whom it is to be with and the window
    /// that shows as active is the one that has the focus: whether
    /// [`Self::settle`] was called after the last thing that it brings
    /// in line. Every round ends so, which the tests hold it to.
    pub fn focus_settled(&self) -> bool {
        // What a client that is on its way out had is taken from it when
        // its surfaces go, which is after the round it went wrong in.
        let held = self.seat.keyboard_focus.as_ref();
        let held = held.filter(|surface| surface.is_alive());
        self.wm.focused() == self.active_window && held == self.keyboard_target().as_ref()
    }

    /// What is to hold of the state whatever happened, once it is
    /// settled: what refers to a window, a popup or a part of the
    /// desktop refers to one that is there, and the windows as the
    /// window manager knows them are the windows as clients made them.
    /// A debug build holds every round to it, and so the tests do; what
    /// does not hold is said.
    pub fn invariants(&self) -> Result<(), String> {
        let check = |holds: bool, what: &str| match holds {
            true => Ok(()),
            false => Err(what.to_string()),
        };
        check(self.focus_settled(), "the focus was left behind")?;
        // Every mapped window is the window manager's, and its toplevel's.
        for (&window, toplevel) in &self.windows {
            let managed = self.wm.get(window).is_some();
            check(managed, "a mapped window is not managed")?;
            let mapped = self.toplevels.get(toplevel).and_then(|data| data.window);
            check(
                mapped == Some(window),
                "a mapped window is not its toplevel's",
            )?;
        }
        let all = self.windows.len() == self.wm.len();
        check(all, "a managed window is not mapped")?;
        let there = |window: WindowId| self.wm.get(window).is_some();
        if let Some(menu) = &self.menu {
            check(there(menu.window), "a menu is of a window that is gone")?;
        }
        if let Grab::Move { window, .. } | Grab::Resize { window, .. } = self.seat.grab {
            check(there(window), "a window that is gone is held")?;
        }
        if let Some(switcher) = &self.seat.switcher {
            let all = switcher.entries.iter().all(|entry| there(entry.window));
            check(all, "the task switcher shows a window that is gone")?;
        }
        // Popups and layers are in their orders, once each.
        let popup = |popup: &XdgPopup| self.popups.get(popup).is_some();
        let layer = |layer: &ZwlrLayerSurfaceV1| self.layers.get(layer).is_some();
        let grabs = self.seat.popup_grab.iter().all(popup);
        check(grabs, "a popup that is gone grabs")?;
        let ordered = self.popup_order.iter().all(popup);
        let ordered = ordered && self.popup_order.len() == self.popups.len();
        check(ordered, "the popups are out of order")?;
        let ordered = self.layer_order.iter().all(layer);
        let ordered = ordered && self.layer_order.len() == self.layers.len();
        check(ordered, "the layers are out of order")?;
        let focus = self.seat.layer_focus.as_ref().is_none_or(layer);
        check(focus, "a layer that is gone has the keyboard")?;
        check(self.captures_there(), "what is captured is gone")
    }

    /// Tells a window what has changed of its state, if anything has.
    pub fn reconfigure_window(&mut self, window: WindowId) {
        if let Some(toplevel) = self.toplevel_of(window) {
            self.configure_toplevel(&toplevel, None);
        }
    }

    /// Tells the windows that the window manager moved or made another
    /// size where they are now.
    pub fn refit_windows(&mut self, changed: Vec<WindowId>) {
        for window in changed {
            let rect = self.wm.get(window).map(|window| window.rect);
            if let (Some(toplevel), Some(rect)) = (self.toplevel_of(window), rect) {
                self.configure_toplevel(&toplevel, Some(rect));
            }
        }
    }

    /// Gives the focus to an output. An overview is of the output that
    /// has the focus, and goes when another one has it.
    pub fn focus_output(&mut self, screen: ScreenId) {
        if screen != self.wm.current().id {
            self.close_overview();
        }
        self.wm.set_current(screen);
    }

    /// Shows a workspace on the primary output, whichever has the
    /// focus. A window being dragged goes along if it is on the primary
    /// output, and stays where it is on it.
    pub fn show_workspace(&mut self, workspace: usize) {
        let carried = self.carried();
        let screen = self.wm.screen_at(self.seat.pointer_point()).id;
        self.turning(|state| {
            state.wm.switch_workspace(workspace);
            if let Some(window) = carried {
                state.wm.move_to_screen(window, screen);
            }
        });
    }

    pub fn focus_window(&mut self, window: WindowId) {
        // Which may be on a workspace that does not show.
        self.turning(|state| state.wm.focus(window));
        // A window that is asked for is there to be used: the overview
        // goes, as when the window is clicked in it.
        self.close_overview();
        // A window that is asked for takes the keyboard from a part of
        // the desktop that was pressed on.
        self.seat.layer_focus = None;
    }

    /// Takes a window off the screen for good. Where it stood is kept for
    /// the next window of the same program, by its app id, unless it is a
    /// dialog, which goes with its parent wherever that is.
    pub fn unmap_window(&mut self, window: WindowId, app_id: &str) {
        let main = self.wm.get(window).is_some_and(|w| w.parent.is_none());
        if let Some(at) = self.wm.placement(window)
            && main
            && !app_id.is_empty()
        {
            self.placements.insert(app_id.to_string(), at);
        }
        if let Some(toplevel) = self.windows.remove(&window) {
            self.dismiss_popups_of(&toplevel);
            self.toplevel_drag_unmapped(&toplevel);
            if let Some(data) = self.toplevels.get_mut(&toplevel) {
                data.window = None;
                data.resize = None;
            }
        }
        self.wm.remove(window);
    }

    pub fn close_window(&mut self, window: WindowId) {
        if let Some(toplevel) = self.toplevel_of(window) {
            toplevel.close();
            // Closing is up to the program, which may not be listening.
            self.ping_window(window);
        }
    }

    pub fn minimize_window(&mut self, window: WindowId) {
        self.wm.set_minimized(window, true);
    }

    pub fn toggle_maximize(&mut self, window: WindowId) {
        let Some(mode) = self.wm.get(window).map(|window| window.mode) else {
            return;
        };
        let mode = match mode {
            Mode::Normal | Mode::Half(_) => Mode::Maximized,
            Mode::Maximized | Mode::Fullscreen => Mode::Normal,
        };
        self.set_window_mode(window, mode);
    }

    /// Called before a surface is forgotten.
    pub fn surface_destroyed(&mut self, surface: &WlSurface) {
        self.input_surface_destroyed(surface);
        self.layer_surface_destroyed(surface);
        self.input_method_surface_destroyed(surface);
        self.data_surface_destroyed(surface);
        self.constraint_surface_destroyed(surface);
    }

    /// Tells the clients whose surfaces were just shown that now is a good
    /// time to draw the next frame.
    pub fn send_frame_callbacks(&mut self, shown: &[WlSurface]) {
        let time = self.time_ms();
        for surface in shown {
            if let Some(surface) = self.surfaces.get_mut(surface) {
                for callback in surface.frame_callbacks.drain(..) {
                    callback.done(time);
                }
            }
        }
    }
}
