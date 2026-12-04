//! `ext-foreign-toplevel-list-v1`: a client is told which windows there
//! are, its own and everybody else's, each with its title and the name
//! of its program. Task bars and window pickers are made of this.
//!
//! A window is listed from when it is mapped until it is unmapped.

use std::time::{SystemTime, UNIX_EPOCH};

use protocols::ext_foreign_toplevel_list_v1::{
    ExtForeignToplevelHandleV1, ExtForeignToplevelListV1, ext_foreign_toplevel_handle_v1,
    ext_foreign_toplevel_list_v1,
};
use wire::{Bind, GlobalName, ObjectMap};

use crate::state::State;
use crate::wm::WindowId;

pub struct ForeignToplevels {
    /// The lists that still want to hear of new windows.
    lists: Vec<ExtForeignToplevelListV1>,
    handles: ObjectMap<ExtForeignToplevelHandleV1, Handle>,
    /// Sets the names of this run's windows apart from those of any
    /// other: when it began.
    run: u32,
}

/// A handle, with what it was told last.
struct Handle {
    list: ExtForeignToplevelListV1,
    /// The window it stands for, until that is unmapped.
    window: Option<WindowId>,
    /// Its title and the name of its program; `None` until it is told
    /// anything.
    told: Option<(String, String)>,
}

impl Default for ForeignToplevels {
    fn default() -> Self {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        Self {
            lists: Vec::new(),
            handles: ObjectMap::new(),
            run: now.map_or(0, |now| now.as_secs() as u32),
        }
    }
}

impl State {
    /// The window a handle stands for, while that is mapped.
    pub fn foreign_window(&self, handle: &ExtForeignToplevelHandleV1) -> Option<WindowId> {
        let window = self.foreign.handles.get(handle)?.window?;
        self.windows.contains_key(&window).then_some(window)
    }

    /// What a window is called in the lists of windows: a name no other
    /// window of this run or of another has. The compositor's own socket
    /// says it too, for what the user chooses there to be found here.
    pub fn toplevel_identifier(&self, window: WindowId) -> String {
        format!("{:08x}-{}", self.foreign.run, window.0)
    }

    /// Tells the lists of the windows there are now: each list gets a
    /// handle for a window it has not heard of, and each handle hears
    /// what changed of its window since, or that it is gone.
    pub fn sync_foreign(&mut self) {
        if self.foreign.lists.is_empty() && self.foreign.handles.is_empty() {
            return;
        }
        // In the order they were mapped.
        let mut windows: Vec<WindowId> = self.windows.keys().copied().collect();
        windows.sort_by_key(|window| window.0);
        for list in self.foreign.lists.clone() {
            for &window in &windows {
                let known = |handle: &Handle| handle.list == list && handle.window == Some(window);
                if self.foreign.handles.values().any(known) {
                    continue;
                }
                let handle = list.toplevel::<State>();
                // Windows are numbered as they are mapped, and no number
                // is given twice.
                handle.identifier(&self.toplevel_identifier(window));
                let window = Some(window);
                let told = None;
                self.foreign.handles.insert(
                    &handle,
                    Handle {
                        list: list.clone(),
                        window,
                        told,
                    },
                );
            }
        }
        // In the order the windows were mapped: a client lists them in
        // the order it hears of them.
        let mut handles = self.foreign.handles.handles();
        handles.sort_by_cached_key(|handle| self.foreign.handles[handle].window);
        for handle in handles {
            let Some(window) = self.foreign.handles[&handle].window else {
                continue;
            };
            let Some(toplevel) = self.windows.get(&window).map(|t| &self.toplevels[t]) else {
                // Its handle stays until its client destroys it, and
                // stands for nothing.
                handle.closed();
                self.foreign.handles[&handle].window = None;
                continue;
            };
            let now = (toplevel.title.clone(), toplevel.app_id.clone());
            let data = &mut self.foreign.handles[&handle];
            let old = data.told.clone().unwrap_or_default();
            if data.told.as_ref() == Some(&now) {
                continue;
            }
            if old.0 != now.0 {
                handle.title(&now.0);
            }
            if old.1 != now.1 {
                handle.app_id(&now.1);
            }
            handle.done();
            data.told = Some(now);
        }
    }
}

impl Bind<ExtForeignToplevelListV1> for State {
    fn bind(&mut self, this: &ExtForeignToplevelListV1, _global: GlobalName) -> wire::Result {
        self.foreign.lists.push(this.clone());
        self.sync_foreign();
        Ok(())
    }
}

impl ext_foreign_toplevel_list_v1::Requests for State {
    fn stop(&mut self, this: &ExtForeignToplevelListV1) -> wire::Result {
        let listening = self.foreign.lists.len();
        self.foreign.lists.retain(|list| list != this);
        if self.foreign.lists.len() < listening {
            this.finished();
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &ExtForeignToplevelListV1) {
        self.foreign.lists.retain(|list| list != this);
    }
}

impl ext_foreign_toplevel_handle_v1::Requests for State {
    fn destroyed(&mut self, this: &ExtForeignToplevelHandleV1) {
        self.foreign.handles.remove(this);
    }
}
