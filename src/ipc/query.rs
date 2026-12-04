//! What the compositor answers when it is asked how things are. A place
//! and a size are `[x, y, width, height]` on the desktop, in logical
//! pixels, unless said otherwise.

use protocols::wayland::wl_output::Transform;
use serde_json::{Value, json};
use xkbcommon::xkb;

use crate::geometry::Rect;
use crate::input::Device;
use crate::protocol::compositor::Role;
use crate::protocol::xdg_shell::XdgRole;
use crate::state::State;
use crate::wm::{Mode, Place, Side, WindowId};

/// What a mode is called here.
pub(super) fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Normal => "normal",
        Mode::Maximized => "maximized",
        Mode::Fullscreen => "fullscreen",
        Mode::Half(Side::Left) => "left-half",
        Mode::Half(Side::Right) => "right-half",
    }
}

fn rect(rect: Rect) -> Value {
    json!([rect.x, rect.y, rect.w, rect.h])
}

impl State {
    /// Every window, by its number: `id`, `app`, `title`, `pid`, `rect`,
    /// `workspace` (none for one on an output other than the primary one,
    /// which shows it whichever workspace does), the `output` it is on,
    /// `mode`, whether it is
    /// `minimized` and `focused`, how long ago it had the focus
    /// (`recent`), whether its decorations are drawn here
    /// (`ssd`), whether the user is in a text field of it (`typing`, as
    /// far as it said so over text-input-v3) and where the cursor is in
    /// that field (`caret`), what `ext-foreign-toplevel-list` calls it
    /// (`identifier`), by which it can be captured, and the `icon` it
    /// gave itself over `xdg-toplevel-icon-v1`, if any: a name in the
    /// icon theme, or the path of a PNG file, which begins with a slash
    /// and is there for as long as the window has that icon.
    pub(super) fn ipc_windows(&self) -> Value {
        let mut ids: Vec<WindowId> = self.windows.keys().copied().collect();
        ids.sort();
        let focused = self.wm.focused();
        let recent = self.wm.switcher_order();
        let windows = ids.into_iter().filter_map(|id| {
            let toplevel = &self.windows[&id];
            let (data, window) = (&self.toplevels[toplevel], self.wm.get(id)?);
            let client = toplevel.client().id();
            let typing = self.text_input().is_some_and(|(_, surface)| {
                self.active_window == Some(id) && surface.client().id() == client
            });
            let caret = self.text_caret().filter(|_| typing).map(rect);
            let output = self.output(self.wm.screen_of(id).id);
            Some(json!({
                "id": id.0,
                "app": data.app_id,
                "title": data.title,
                "pid": self.pids.get(&client),
                "rect": rect(window.rect),
                // None on a screen other than the primary one.
                "workspace": window.workspace(),
                "output": output.map(|output| &output.name),
                "mode": mode_name(window.mode),
                "minimized": window.minimized,
                "focused": focused == Some(id),
                // How long ago it had the focus, among those that show:
                // 0 for the one that has it.
                "recent": recent.iter().position(|&other| other == id),
                "ssd": data.ssd,
                "typing": typing,
                "caret": caret,
                "identifier": self.toplevel_identifier(id),
                "icon": self.icons.told(data.icon),
            }))
        });
        windows.collect()
    }

    /// Every workspace of the row: the `output` it shows on, if any, how
    /// many `windows` it has, and the one in `front`.
    pub(super) fn ipc_workspaces(&self) -> Value {
        let workspaces = (0..self.wm.workspace_count()).map(|workspace| {
            let shown = workspace == self.wm.active_workspace();
            let showing = shown.then(|| self.output(self.wm.primary().id)).flatten();
            let windows = self.windows.keys().filter_map(|&id| self.wm.get(id));
            let count = windows.filter(|w| w.workspace() == Some(workspace)).count();
            let front = self.wm.front_of(Place::Workspace(workspace));
            json!({
                "output": showing.map(|output| &output.name),
                "windows": count,
                "front": front.map(|window| window.0),
            })
        });
        workspaces.collect()
    }

    /// Every output as it is, the first one first, what there is to
    /// choose from for it and what is decided for it, and for how many
    /// seconds what is tried still stays (`trying`).
    pub(super) fn ipc_outputs(&self) -> Value {
        let current = self.wm.current().id;
        let outputs = self.outputs.iter().map(|output| {
            let screen = self.wm.screen(output.id);
            let sent = self.backend.signal(output.id).color;
            let sent = (sent.curve == color::Curve::Pq).then_some(sent.luminance.reference);
            json!({
                "id": output.id.0,
                "name": output.name,
                "description": output.description,
                "rect": rect(output.rect()),
                // What the bars leave of it.
                "usable": rect(screen.map_or(output.rect(), |screen| screen.usable)),
                // The way round it is seen, and how far it is turned
                // clockwise to be seen so, in degrees.
                "pixels": [output.pixels.w, output.pixels.h],
                "rotation": rotation(output.transform),
                "scale": output.scale.as_f64(),
                // Whether another scale can be asked for at all, and
                // whether one leaves it with the pixels it has.
                "scales": self.backend.scales(),
                "fixed": self.backend.fixed_pixels(),
                "refresh": (f64::from(output.refresh) / 1000.0).round() as u32,
                "rates": self.backend.rates(output.id),
                // Only the primary one shows a workspace.
                "workspace": screen.and_then(|screen| self.wm.shown(screen.id).workspace()),
                "focused": output.id == current,
                "tearing": self.tears(output.id),
                "hdr": {
                    "available": self.backend.takes_hdr(output.id),
                    "enabled": output.hdr.enabled,
                    "white": output.hdr.white,
                    // How bright plain white is in what it is sent,
                    // while that is HDR.
                    "sent": sent,
                },
                "decided": self.settings.of(&output.key, &output.name),
            })
        });
        let outputs: Vec<Value> = outputs.collect();
        let trying = self
            .settings
            .trying()
            .map(|left| left.as_secs_f64().ceil() as u64);
        json!({ "trying": trying, "outputs": outputs })
    }

    /// The parts of the desktop, from the back to the front: `namespace`,
    /// `layer`, `output`, `rect`, whether it is `mapped`, and `pid`.
    pub(super) fn ipc_layers(&self) -> Value {
        const LAYERS: [&str; 4] = ["background", "bottom", "top", "overlay"];
        let layers = self.layer_order.iter().map(|handle| {
            let layer = &self.layers[handle];
            let level = LAYERS.get(layer.layer().raw() as usize);
            json!({
                "namespace": layer.namespace,
                "layer": level,
                "output": self.output(layer.output).map(|output| &output.name),
                "rect": rect(layer.rect),
                "mapped": layer.mapped,
                "pid": self.pids.get(&handle.client().id()),
            })
        });
        layers.collect()
    }

    /// Every surface, by its number, which no other surface ever has:
    /// `id`, what it is (`role`: `toplevel`, `popup`, `subsurface`,
    /// `layer`, `cursor`, `input-popup`, `lock` or `none`), the surface it
    /// is a subsurface of (`parent`), the `window` and the part of the
    /// desktop (`layer`, by its namespace) it belongs to, its `size`, where
    /// it shows on the desktop (`rect`, `null` where it does not), `pid`,
    /// and what is shown of its damage (`hint`: whether it is told of,
    /// `log`, and whether it shows, `show`). With a window, only the
    /// surfaces that belong to it.
    pub(super) fn ipc_surfaces(&self, only: Option<WindowId>) -> Value {
        let scene = self.build_scene(true);
        let mut surfaces: Vec<Value> = self
            .surfaces
            .handles()
            .into_iter()
            .map(|handle| {
                let data = &self.surfaces[&handle];
                let xdg = data.xdg.as_ref().map(|xdg| &self.xdg_surfaces[xdg].role);
                let role = match (&data.role, xdg) {
                    (Role::Xdg, Some(XdgRole::Toplevel(_))) => "toplevel",
                    (Role::Xdg, Some(XdgRole::Popup(_))) => "popup",
                    (Role::Subsurface, _) => "subsurface",
                    (Role::Layer, _) => "layer",
                    (Role::Cursor, _) => "cursor",
                    (Role::InputPopup, _) => "input-popup",
                    (Role::Lock, _) => "lock",
                    _ => "none",
                };
                let parent = data.sub.as_ref().and_then(|sub| sub.parent.as_ref());
                let parent = parent.and_then(|parent| self.surfaces.get(parent));
                // What it is part of is what the surface at the bottom of
                // its subsurfaces is part of.
                let mut root = data;
                while let Some(up) = root.sub.as_ref().and_then(|sub| sub.parent.as_ref()) {
                    match self.surfaces.get(up) {
                        Some(up) => root = up,
                        None => break,
                    }
                }
                let toplevel = match root.xdg.as_ref().map(|xdg| &self.xdg_surfaces[xdg].role) {
                    Some(XdgRole::Toplevel(toplevel)) => Some(toplevel.clone()),
                    Some(XdgRole::Popup(popup)) => self.popup_toplevel(popup),
                    _ => None,
                };
                let window = toplevel.and_then(|toplevel| {
                    let mut windows = self.windows.iter();
                    windows.find_map(|(id, other)| (*other == toplevel).then_some(id.0))
                });
                let layer = root.layer.as_ref().and_then(|layer| self.layers.get(layer));
                let shown = scene
                    .iter()
                    .find(|(_, surface)| surface.as_ref() == Some(&handle))
                    .map(|(element, _)| rect(element.rect));
                let size = data.size();
                let hint = self.hints.of(data.uid);
                json!({
                    "id": data.uid,
                    "role": role,
                    "parent": parent.map(|parent| parent.uid),
                    "window": window,
                    "layer": layer.map(|layer| &layer.namespace),
                    "size": [size.w, size.h],
                    "rect": shown,
                    "pid": self.pids.get(&handle.client().id()),
                    "hint": { "log": hint.log, "show": hint.show },
                })
            })
            .filter(|surface| only.is_none_or(|only| surface["window"] == only.0))
            .collect();
        surfaces.sort_by_key(|surface| surface["id"].as_u64());
        surfaces.into()
    }

    /// What the settings say the keys of every keyboard mean (`all`) and
    /// of each that has layouts of its own (`own`), by name, in the names
    /// xkb has for it; the keyboard in use (`current`); and each keyboard
    /// plugged in (`devices`). A backend that tells no keyboards apart
    /// has none plugged in, and one in use all the same.
    pub(super) fn ipc_keyboards(&self) -> Value {
        let keyboard = |device: Option<&Device>| {
            let (group, keyboard) = self.group(device.map(|device| device.name.as_str()));
            let mut told = json!({
                "names": group.names.in_effect(),
                "layout": keyboard.layout_name(),
                "layout_index": keyboard.layout(),
                "caps_lock": keyboard.locked(xkb::MOD_NAME_CAPS),
                "num_lock": keyboard.locked(xkb::MOD_NAME_NUM),
            });
            if let Some(device) = device {
                told["id"] = device.id.into();
                told["name"] = device.name.as_str().into();
                // It has layouts of its own, and whether it was typed
                // on, as a mouse or a headset with buttons that the
                // kernel takes for keys never is.
                told["own"] = group.of.is_some().into();
                told["typed"] = device.typed.into();
            }
            told
        };
        let devices = self.seat.devices.iter();
        let last = devices
            .clone()
            .find(|device| Some(device.id) == self.seat.last_device);
        json!({
            "all": self.settings.keyboard(None),
            "own": self.settings.own_keyboards(),
            "current": keyboard(last),
            "devices": devices.map(Some).map(keyboard).collect::<Vec<_>>(),
        })
    }

    /// What the settings say every touchpad and every mouse does, and
    /// the touchpads and the mice plugged in.
    pub(super) fn ipc_pointers(&self) -> Value {
        let pointers = self.settings.pointers();
        json!({
            "touchpad": pointers.touchpad,
            "mouse": pointers.mouse,
            "devices": self.backend.pointers(),
        })
    }
}

/// How far a transform turns the picture clockwise, in degrees.
fn rotation(transform: Transform) -> u16 {
    match transform {
        Transform::_90 => 90,
        Transform::_180 => 180,
        Transform::_270 => 270,
        _ => 0,
    }
}
