//! What those that listen are told: a line of JSON for each thing that
//! happens, with its name under `event`.
//!
//! - `window`: a window came, or its app, title, workspace (none for
//!   one on an output other than the primary one), the output it is on,
//!   mode, whether it is minimized or the icon it gave itself changed;
//!   with all of those, and what `ext-foreign-toplevel-list` calls it
//!   (`identifier`), by which it can be captured (`window`).
//!   `window-closed`: it went (`id`).
//! - `focus`: another window has the focus, or none (`window`).
//!   `fullscreen`: another window fills an output, in front of the rest
//!   there, or none does any longer (`output`, `window`, which is `null`
//!   then). One that is fullscreen behind another, minimized or on a
//!   workspace that does not show fills nothing; its `mode` says what it
//!   is all the same.
//! - `output`: an output came (`id`, `name`, `description`); `output-removed`:
//!   it went (`name`). `output-focus`: another output has the focus
//!   (`output`). `workspace`: an output shows another workspace
//!   (`output`, `workspace`): the primary output shows one, and the
//!   others none (`null`). `workspaces`: there are more or fewer
//!   workspaces (`count`).
//! - `output-settings`: what can be decided for an output is different,
//!   or what is decided stays or stays no longer (`trying`, whether
//!   something is only tried).
//! - `layout`: the keyboard in use is turned to another layout, or keys
//!   come from one in another (`keyboard`, its name or `null`, and
//!   `layout`). `caps-lock`: Caps Lock is turned on or off (`on`).
//! - `keyboards`: a keyboard is plugged in or pulled out, or what is kept
//!   of the layouts changes; `pointers`: the same of the touchpads and
//!   the mice; `shortcuts`: what there is of shortcuts, or the keys they
//!   are on. All three say nothing more: what is so is asked for.
//! - `layer`: a part of the desktop shows (`namespace`); `layer-closed`:
//!   it no longer does.
//! - `lock`: the session is locked or unlocked, or the screen goes dark
//!   or comes back (`locked`, `dark`).
//! - `overview`: the overview of an output opens or begins to go
//!   (`output`, `open`) ([`crate::scene::overview`]). It is open from
//!   when it begins to open, by fingers too, until it begins to go.
//! - `damage`: a surface whose damage is asked to be told of
//!   (`damage-hint`) was committed with parts that changed: its number
//!   (`surface`), its `size`, and the parts (`rects`, each
//!   `[x, y, width, height]`), in its own coordinates and inside it.
//!   Unlike the rest it is no change in how things are, and is told of
//!   every time; what a surface was asked for is told to everyone who
//!   listens.
//! - `attention`: a window asked for the focus and was not given it
//!   ([`crate::protocol::xdg_activation`]), or came to be maximized or
//!   fullscreen of its own without having it, and wants the user's
//!   attention (`window`). Like `damage`, it is told every time that
//!   happens; it is for the listener to keep until the window has the
//!   focus.
//! - `bell`: a program rang the bell ([`crate::protocol::system_bell`]),
//!   for a window (`window`) or for none (`null`). Like `damage`, it is
//!   told every time. What comes of it is for the listener to decide.
//! - `shortcut`: the key for a `shortcut` a connection asked for
//!   (`bind-shortcut`) went down or came up (`pressed`). Unlike the rest
//!   it is told only to that connection, and every time. `keys`: the
//!   keys a connection asked to have read (`read-keys`), told only to it
//!   too: `keys`, or `null` when they are read no longer, and why they
//!   can be no shortcut, if they can not (`refused`, `typing` or `taken`).
//!
//! As with the protocols that tell of the windows and the workspaces
//! ([`crate::protocol::toplevel_management`]), nothing that changes
//! anything says so here. How things were when the listeners were last
//! told is kept, and once a round of the main loop that is held against
//! how they are now.

use std::collections::BTreeMap;
use std::rc::Rc;

use serde_json::{Value, json};
use xkbcommon::xkb;

use super::Queue;
use super::query::mode_name;
use crate::backend::Pointer;
use crate::geometry::{Rect, Scale};
use crate::input::Device;
use crate::protocol::output::OutputId;
use crate::settings::{self, Hdr};
use crate::shortcuts::Kept;
use crate::state::State;
use crate::wm::WindowId;

/// A window as far as it is told of.
#[derive(PartialEq)]
struct Window {
    id: WindowId,
    app: String,
    title: String,
    workspace: Option<usize>,
    output: Option<String>,
    mode: &'static str,
    minimized: bool,
    /// What is told of the icon it gave itself, if it gave one.
    icon: Option<String>,
    identifier: String,
}

/// All that the events are about.
#[derive(Default, PartialEq)]
pub(super) struct Told {
    /// The outputs: what each is known by, called and described as.
    outputs: Vec<(OutputId, String, String)>,
    /// What each output is that something can be decided of, the first
    /// one first, and whether what is decided is only tried.
    settled: Vec<(OutputId, Rect, Scale, i32, Hdr)>,
    trying: bool,
    /// The output that has the focus, and the workspace each shows: only
    /// the primary one shows one.
    current: Option<OutputId>,
    screens: Vec<(OutputId, Option<usize>)>,
    /// How many workspaces there are.
    workspaces: usize,
    /// In the order they were mapped.
    windows: Vec<Window>,
    active: Option<WindowId>,
    /// The window that fills each output that one fills.
    fullscreen: BTreeMap<OutputId, WindowId>,
    /// What each part of the desktop that shows says it is.
    layers: Vec<String>,
    /// The layout the keyboard in use is turned to, and the name of the
    /// keyboard.
    layout: (String, Option<String>),
    caps_lock: bool,
    /// The keyboards plugged in, whether each was typed on, and what is
    /// kept of the layouts of every keyboard and of those that have
    /// their own.
    keyboards: Vec<Device>,
    layouts: Option<settings::Keyboard>,
    own_layouts: BTreeMap<String, settings::Keyboard>,
    /// The touchpads and the mice plugged in, and what they are to do.
    pointers: (Vec<Pointer>, Option<settings::Pointers>),
    shortcuts: Kept,
    /// Whether the session is locked, and whether the screen is dark.
    lock: (bool, bool),
    /// The outputs whose overview is open.
    overviews: Vec<OutputId>,
}

impl Told {
    fn output(&self, id: OutputId) -> &str {
        let output = self.outputs.iter().find(|output| output.0 == id);
        output.map_or("", |output| &output.1)
    }

    fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.iter().find(|window| window.id == id)
    }
}

impl State {
    fn ipc_now(&self) -> Told {
        let windows = self.windows.iter().filter_map(|(&id, toplevel)| {
            let (data, window) = (&self.toplevels[toplevel], self.wm.get(id)?);
            Some(Window {
                id,
                app: data.app_id.clone(),
                title: data.title.clone(),
                workspace: window.workspace(),
                output: self
                    .output(self.wm.screen_of(id).id)
                    .map(|output| output.name.clone()),
                mode: mode_name(window.mode),
                minimized: window.minimized,
                icon: self.icons.told(data.icon).map(str::to_string),
                identifier: self.toplevel_identifier(id),
            })
        });
        let mut windows: Vec<Window> = windows.collect();
        windows.sort_by_key(|window| window.id);
        let settled = |output: &crate::protocol::output::Output| {
            let (rect, scale) = (output.rect(), output.scale);
            (output.id, rect, scale, output.refresh, output.hdr)
        };
        let screens = self.outputs.iter().filter_map(|output| {
            let screen = self.wm.screen(output.id)?;
            Some((output.id, self.wm.shown(screen.id).workspace()))
        });
        let fullscreen = self.outputs.iter().filter_map(|output| {
            let window = self.fullscreen_in_front(output.id)?;
            Some((output.id, window))
        });
        let layers = self.layer_order.iter().map(|handle| &self.layers[handle]);
        let keyboard = &self.seat.keyboard;
        let mut devices = self.seat.devices.iter();
        let device = devices.find(|device| Some(device.id) == self.seat.last_device);
        Told {
            outputs: self
                .outputs
                .iter()
                .map(|output| (output.id, output.name.clone(), output.description.clone()))
                .collect(),
            settled: self.outputs.iter().map(settled).collect(),
            trying: self.settings.trying().is_some(),
            current: Some(self.wm.current().id),
            screens: screens.collect(),
            workspaces: self.wm.workspace_count(),
            windows,
            active: self.active_window,
            fullscreen: fullscreen.collect(),
            layers: layers
                .filter(|layer| layer.mapped)
                .map(|layer| layer.namespace.clone())
                .collect(),
            layout: (
                keyboard.layout_name().to_string(),
                device.map(|device| device.name.clone()),
            ),
            caps_lock: keyboard.locked(xkb::MOD_NAME_CAPS),
            keyboards: self.seat.devices.clone(),
            layouts: self.settings.keyboard(None).cloned(),
            own_layouts: self.settings.own_keyboards().clone(),
            pointers: (
                self.backend.pointers(),
                Some(self.settings.pointers().clone()),
            ),
            shortcuts: self.shortcuts_kept(),
            lock: (self.locked(), self.screen_dark()),
            overviews: self
                .outputs
                .iter()
                .filter(|output| self.overview_open(output.id))
                .map(|output| output.id)
                .collect(),
        }
    }

    /// Tells those that listen what is different since they were last
    /// told.
    pub fn sync_ipc(&mut self) {
        let ipc = &mut self.ipc;
        ipc.listeners.retain(|listener| !listener.is_closed());
        if ipc.listeners.is_empty() {
            // The next to come is told everything anyway.
            ipc.told = None;
            ipc.news.clear();
            return;
        }
        let now = self.ipc_now();
        let old = self.ipc.told.replace(now);
        let now = self.ipc.told.as_ref().expect("put there just now");
        let mut events = match old {
            Some(old) if old != *now => events(&old, now),
            _ => String::new(),
        };
        events.push_str(&std::mem::take(&mut self.ipc.news));
        if events.is_empty() {
            // As when only another keyboard is in use, of the same layout.
            return;
        }
        let events: Rc<str> = events.into();
        // One that does not read what it is written is one less.
        let listeners = &mut self.ipc.listeners;
        listeners.retain(|listener| listener.push(events.clone()));
    }

    /// Another one to tell what happens from now on, told first of what
    /// there is.
    pub fn subscribe(&mut self) -> Queue {
        // Those that listen already hear of what they have not yet, so
        // that what is kept is how things are now.
        self.sync_ipc();
        let now = self.ipc_now();
        let queue = Queue::default();
        queue.push(events(&Told::default(), &now).into());
        self.ipc.told = Some(now);
        self.ipc.listeners.push(queue.clone());
        queue
    }
}

/// The lines that tell how things got from one state to another.
fn events(old: &Told, now: &Told) -> String {
    let mut lines = String::new();
    let mut say = |event: &str, mut about: Value| {
        about["event"] = event.into();
        lines.push_str(&about.to_string());
        lines.push('\n');
    };
    for (id, name, description) in &now.outputs {
        if !old.outputs.iter().any(|other| other.0 == *id) {
            say(
                "output",
                json!({ "id": id.0, "name": name, "description": description }),
            );
        }
    }
    // Before what is on them and what shows them.
    if old.workspaces != now.workspaces {
        say("workspaces", json!({ "count": now.workspaces }));
    }
    for window in &now.windows {
        if old.window(window.id) != Some(window) {
            let about = json!({
                "id": window.id.0,
                "app": window.app,
                "title": window.title,
                "workspace": window.workspace,
                "output": window.output,
                "mode": window.mode,
                "minimized": window.minimized,
                "icon": window.icon,
                "identifier": window.identifier,
            });
            say("window", json!({ "window": about }));
        }
    }
    for &(output, workspace) in &now.screens {
        if !old.screens.contains(&(output, workspace)) {
            let output = now.output(output);
            say(
                "workspace",
                json!({ "output": output, "workspace": workspace }),
            );
        }
    }
    if old.current != now.current
        && let Some(current) = now.current
    {
        say("output-focus", json!({ "output": now.output(current) }));
    }
    if old.active != now.active {
        say("focus", json!({ "window": now.active.map(|id| id.0) }));
    }
    // An output that went is told of as gone, and not as filled by nothing.
    for (output, name, _) in &now.outputs {
        let window = now.fullscreen.get(output);
        if old.fullscreen.get(output) != window {
            let window = window.map(|id| id.0);
            say("fullscreen", json!({ "output": name, "window": window }));
        }
    }
    for window in old.windows.iter().filter(|w| now.window(w.id).is_none()) {
        say("window-closed", json!({ "id": window.id.0 }));
    }
    for (id, name, _) in &old.outputs {
        if !now.outputs.iter().any(|other| other.0 == *id) {
            say("output-removed", json!({ "name": name }));
        }
    }
    if (&old.settled, old.trying) != (&now.settled, now.trying) {
        say("output-settings", json!({ "trying": now.trying }));
    }
    // Another keyboard that is turned to the same layout as the one
    // before is not told of.
    if old.layout.0 != now.layout.0 {
        let (layout, keyboard) = &now.layout;
        say("layout", json!({ "keyboard": keyboard, "layout": layout }));
    }
    if old.caps_lock != now.caps_lock {
        say("caps-lock", json!({ "on": now.caps_lock }));
    }
    if (&old.keyboards, &old.layouts, &old.own_layouts)
        != (&now.keyboards, &now.layouts, &now.own_layouts)
    {
        say("keyboards", json!({}));
    }
    if old.pointers != now.pointers {
        say("pointers", json!({}));
    }
    if old.shortcuts != now.shortcuts {
        say("shortcuts", json!({}));
    }
    // Two may say they are the same thing: each that is there now is
    // held against one that was.
    let mut gone: Vec<&String> = old.layers.iter().collect();
    for layer in &now.layers {
        match gone.iter().position(|other| *other == layer) {
            Some(same) => drop(gone.swap_remove(same)),
            None => say("layer", json!({ "namespace": layer })),
        }
    }
    for layer in gone {
        say("layer-closed", json!({ "namespace": layer }));
    }
    if old.lock != now.lock {
        let (locked, dark) = now.lock;
        say("lock", json!({ "locked": locked, "dark": dark }));
    }
    for (outputs, open, told) in [(&now.overviews, true, old), (&old.overviews, false, now)] {
        for &output in outputs.iter().filter(|id| !told.overviews.contains(id)) {
            // One whose output went is not told of: the output is gone.
            if now.outputs.iter().any(|other| other.0 == output) {
                say(
                    "overview",
                    json!({ "output": now.output(output), "open": open }),
                );
            }
        }
    }
    lines
}
