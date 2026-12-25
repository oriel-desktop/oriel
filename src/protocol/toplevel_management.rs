//! `wlr-foreign-toplevel-management`: a client is told which windows
//! there are and what state each is in, and can do to them what a task
//! bar does: turn to one, close it, have it fill the screen or go out of
//! sight.
//!
//! Nothing that changes a window says so here. What each handle was last
//! told is kept with it, and once a round of the main loop that is held
//! against how things are now ([`State::sync_toplevels`]); what differs is
//! told. A window is listed from when it is mapped until it is unmapped,
//! wherever it is and whether or not it shows.

use protocols::wayland::{WlOutput, WlSeat, WlSurface};
use protocols::wlr_foreign_toplevel_management_v1::zwlr_foreign_toplevel_handle_v1::State as Flag;
use protocols::wlr_foreign_toplevel_management_v1::{
    ZwlrForeignToplevelHandleV1, ZwlrForeignToplevelManagerV1, zwlr_foreign_toplevel_handle_v1,
    zwlr_foreign_toplevel_manager_v1,
};
use wire::{Bind, ObjectMap};

use crate::state::State;
use crate::wm::{Mode, WindowId};

/// What a client knows of a window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Told {
    title: String,
    app_id: String,
    flags: Vec<Flag>,
    /// The objects the client knows the outputs it is on by.
    outputs: Vec<WlOutput>,
    parent: Option<WindowId>,
}

struct Handle {
    manager: ZwlrForeignToplevelManagerV1,
    /// The window it stands for, while that is mapped.
    window: Option<WindowId>,
    /// What the client was last told of it; nothing yet of a new one.
    told: Option<Told>,
}

#[derive(Default)]
pub struct ToplevelManagement {
    /// Those that still want to hear of new windows.
    managers: Vec<ZwlrForeignToplevelManagerV1>,
    handles: ObjectMap<ZwlrForeignToplevelHandleV1, Handle>,
}

impl State {
    /// What there is to tell a client of a window now.
    fn toplevel_told(&self, window: WindowId, to: &ZwlrForeignToplevelHandleV1) -> Option<Told> {
        let data = &self.toplevels[self.windows.get(&window)?];
        let placed = self.wm.get(window)?;
        let flags = [
            (Flag::Maximized, placed.mode == Mode::Maximized),
            (Flag::Minimized, placed.minimized),
            (Flag::Activated, self.active_window == Some(window)),
            // Not known to those that came first.
            (
                Flag::Fullscreen,
                placed.mode == Mode::Fullscreen && to.version() >= 2,
            ),
        ];
        // On the output that shows it, if one does, as the client knows
        // that output.
        let shown = self.wm.shows(placed.place);
        let on = shown.then(|| self.output(self.wm.screen_for(placed.place).id));
        let on = on.flatten().into_iter();
        let client = to.client().id();
        let known = on.flat_map(|output| output.handles.iter());
        let known = known.filter(|output| output.client().id() == client);
        Some(Told {
            title: data.title.clone(),
            app_id: data.app_id.clone(),
            flags: flags
                .into_iter()
                .filter_map(|(flag, on)| on.then_some(flag))
                .collect(),
            outputs: known.cloned().collect(),
            parent: placed.parent,
        })
    }

    /// The handle a client has for a window.
    fn toplevel_handle(
        &self,
        manager: &ZwlrForeignToplevelManagerV1,
        window: WindowId,
    ) -> Option<ZwlrForeignToplevelHandleV1> {
        let mut handles = self.managed.handles.handles().into_iter();
        handles.find(|handle| {
            let data = &self.managed.handles[handle];
            data.manager == *manager && data.window == Some(window)
        })
    }

    /// Tells those that follow the windows what is new of them: which
    /// there are, and what is different about each since it was last
    /// told.
    pub fn sync_toplevels(&mut self) {
        if self.managed.managers.is_empty() && self.managed.handles.is_empty() {
            return;
        }
        // In the order they were mapped, so that a window is known
        // before those it is the parent of.
        let mut windows: Vec<WindowId> = self.windows.keys().copied().collect();
        windows.sort_by_key(|window| window.0);
        for manager in self.managed.managers.clone() {
            for &window in &windows {
                if self.toplevel_handle(&manager, window).is_none() {
                    let handle = Handle {
                        manager: manager.clone(),
                        window: Some(window),
                        told: None,
                    };
                    let created = manager.toplevel::<State>();
                    self.managed.handles.insert(&created, handle);
                }
            }
        }
        // In the order the windows were mapped: a client lists them in
        // the order it hears of them.
        let mut handles = self.managed.handles.handles();
        handles.sort_by_cached_key(|handle| self.managed.handles[handle].window);
        for handle in handles {
            let data = &self.managed.handles[&handle];
            let Some(window) = data.window else {
                continue;
            };
            let Some(now) = self.toplevel_told(window, &handle) else {
                // Unmapped: the handle stands for nothing from here on.
                handle.closed();
                self.managed.handles[&handle].window = None;
                continue;
            };
            if data.told.as_ref() == Some(&now) {
                continue;
            }
            // Of a new one everything is told, as far as there is any.
            let fresh = data.told.is_none();
            let old = data.told.clone().unwrap_or_default();
            if old.title != now.title {
                handle.title(&now.title);
            }
            if old.app_id != now.app_id {
                handle.app_id(&now.app_id);
            }
            for output in old.outputs.iter().filter(|o| !now.outputs.contains(o)) {
                if output.is_alive() {
                    handle.output_leave(output);
                }
            }
            for output in now.outputs.iter().filter(|o| !old.outputs.contains(o)) {
                handle.output_enter(output);
            }
            if fresh || old.flags != now.flags {
                let flags = now.flags.iter().flat_map(|flag| flag.raw().to_ne_bytes());
                handle.state(&flags.collect::<Vec<u8>>());
            }
            if old.parent != now.parent {
                let parent = now.parent;
                let parent = parent.and_then(|parent| self.toplevel_handle(&data.manager, parent));
                handle.parent(parent.as_ref());
            }
            handle.done();
            self.managed.handles[&handle].told = Some(now);
        }
    }

    /// The window a handle stands for, while that is mapped.
    pub(super) fn managed_window(&self, handle: &ZwlrForeignToplevelHandleV1) -> Option<WindowId> {
        let window = self.managed.handles.get(handle)?.window?;
        self.wm.get(window).map(|window| window.id)
    }

    /// Has a window fill something or not, as a handle of it asks.
    fn managed_mode(&mut self, handle: &ZwlrForeignToplevelHandleV1, mode: Mode, on: bool) {
        let Some(window) = self.managed_window(handle) else {
            return;
        };
        let Some(now) = self.wm.get(window) else {
            return;
        };
        // Leaving fullscreen goes back to how the window was before.
        let off = match now.mode {
            Mode::Fullscreen => now.beneath,
            _ => Mode::Normal,
        };
        match (on, now.mode == mode) {
            (true, false) => self.set_window_mode(window, mode),
            (false, true) => self.set_window_mode(window, off),
            _ => {}
        }
    }
}

impl Bind<ZwlrForeignToplevelManagerV1> for State {
    fn bind(&mut self, this: &ZwlrForeignToplevelManagerV1, _: wire::GlobalName) -> wire::Result {
        self.managed.managers.push(this.clone());
        self.sync_toplevels();
        Ok(())
    }
}

impl zwlr_foreign_toplevel_manager_v1::Requests for State {
    fn stop(&mut self, this: &ZwlrForeignToplevelManagerV1) -> wire::Result {
        let listening = self.managed.managers.len();
        self.managed.managers.retain(|manager| manager != this);
        if self.managed.managers.len() < listening {
            this.finished();
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwlrForeignToplevelManagerV1) {
        self.managed.managers.retain(|manager| manager != this);
    }
}

impl zwlr_foreign_toplevel_handle_v1::Requests for State {
    fn set_maximized(&mut self, this: &ZwlrForeignToplevelHandleV1) -> wire::Result {
        self.managed_mode(this, Mode::Maximized, true);
        Ok(())
    }

    fn unset_maximized(&mut self, this: &ZwlrForeignToplevelHandleV1) -> wire::Result {
        self.managed_mode(this, Mode::Maximized, false);
        Ok(())
    }

    fn set_minimized(&mut self, this: &ZwlrForeignToplevelHandleV1) -> wire::Result {
        if let Some(window) = self.managed_window(this) {
            self.minimize_window(window);
        }
        Ok(())
    }

    fn unset_minimized(&mut self, this: &ZwlrForeignToplevelHandleV1) -> wire::Result {
        // Back in sight, where it was among the others: only turning to
        // it brings it to the front.
        if let Some(window) = self.managed_window(this) {
            self.wm.set_minimized(window, false);
        }
        Ok(())
    }

    fn activate(&mut self, this: &ZwlrForeignToplevelHandleV1, _seat: WlSeat) -> wire::Result {
        if let Some(window) = self.managed_window(this) {
            self.focus_window(window);
        }
        Ok(())
    }

    fn close(&mut self, this: &ZwlrForeignToplevelHandleV1) -> wire::Result {
        if let Some(window) = self.managed_window(this) {
            self.close_window(window);
        }
        Ok(())
    }

    fn set_rectangle(
        &mut self,
        this: &ZwlrForeignToplevelHandleV1,
        _surface: WlSurface,
        _x: i32,
        _y: i32,
        width: i32,
        height: i32,
    ) -> wire::Result {
        // Where a window goes when it is put out of sight: nothing here
        // moves towards such a place, so nothing is made of it.
        if width < 0 || height < 0 {
            let error = zwlr_foreign_toplevel_handle_v1::Error::InvalidRectangle;
            return Err(this.error(error, "the rectangle must not be negative"));
        }
        Ok(())
    }

    fn set_fullscreen(
        &mut self,
        this: &ZwlrForeignToplevelHandleV1,
        output: Option<WlOutput>,
    ) -> wire::Result {
        let asked = output.and_then(|output| Some(self.output_of(&output)?.id));
        if let Some(window) = self.managed_window(this) {
            if let Some(output) = asked {
                self.wm.move_to_screen(window, output);
            }
            // Asked by the user, in a bar, who is to see it.
            self.focus_window(window);
            self.fill(window, Mode::Fullscreen);
        }
        Ok(())
    }

    fn unset_fullscreen(&mut self, this: &ZwlrForeignToplevelHandleV1) -> wire::Result {
        self.managed_mode(this, Mode::Fullscreen, false);
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwlrForeignToplevelHandleV1) {
        self.managed.handles.remove(this);
    }
}
