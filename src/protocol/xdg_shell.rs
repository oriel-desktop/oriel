//! `xdg_wm_base`, `xdg_surface` and `xdg_toplevel`: application windows.

use std::collections::VecDeque;
use std::time::Instant;

use protocols::wayland::{WlOutput, WlSeat, WlSurface};
use protocols::xdg_decoration::ZxdgToplevelDecorationV1;
use protocols::xdg_decoration::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use protocols::xdg_shell::xdg_toplevel::{ResizeEdge, State as ToplevelState, WmCapabilities};
use protocols::xdg_shell::{
    XdgPopup, XdgPositioner, XdgSurface, XdgToplevel, XdgWmBase, xdg_surface, xdg_toplevel,
    xdg_wm_base,
};
use serde_json::json;
use wire::{Bind, GlobalName};

use crate::decoration::{self, EDGE_LEFT, EDGE_TOP, Extents};
use crate::geometry::{Point, Rect, Size};
use crate::input::Grab;
use crate::protocol::compositor::Role;
use crate::protocol::layer_shell::Asked;
use crate::protocol::output::OutputId;
use crate::protocol::ping::Ping;
use crate::protocol::xdg_popup::Positioner;
use crate::scene::Scene;
use crate::state::State;
use crate::wm::{Mode, Screen, Side, WindowId};

#[derive(Clone)]
pub enum XdgRole {
    None,
    Toplevel(XdgToplevel),
    Popup(XdgPopup),
}

/// What a commit makes so of what its surface is used for.
#[derive(Default)]
pub enum RoleCommit {
    #[default]
    None,
    Xdg(XdgCommit),
    /// What the client asks of its layer surface.
    Layer(Asked),
    /// The size the client of a lock surface had acknowledged.
    Lock(Option<Size>),
}

/// What a commit makes so of an xdg surface, and of the toplevel it may
/// be.
#[derive(Default)]
pub struct XdgCommit {
    geometry: Option<Rect>,
    /// A configure was acknowledged, with the frame position it came with.
    acked: Option<Option<Point>>,
    ssd_ending: bool,
    min: Option<Size>,
    max: Option<Size>,
    /// The number of the icon it gave itself (see `toplevel_icon`).
    icon: Option<u64>,
}

pub struct XdgSurfaceData {
    pub surface: WlSurface,
    /// What it was made through, which its program is asked through
    /// whether it is there.
    pub base: XdgWmBase,
    pub role: XdgRole,
    /// The part of the surface that is the window, without shadows, as
    /// the client set it. `None` means it never did.
    pub geometry: Option<Rect>,
    pending_geometry: Option<Rect>,
    /// What stands for the window while the client sets none: the whole
    /// surface with every subsurface shown on it, as the protocol says.
    /// Taken at each commit of the surface, so a subsurface that moves
    /// on its own (desynchronized) moves the window only with the next.
    bounds: Rect,
    /// The first configure went out, or the window came with content
    /// before it was told anything: a buffer may be attached, and the
    /// client is told what is to be of it, from now on.
    pub initial_sent: bool,
}

/// What a client was last told about its window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Configure {
    /// Size of the window content; zero leaves it to the client.
    size: Size,
    mode: Mode,
    activated: bool,
    resizing: bool,
    server_decorated: bool,
    suspended: bool,
}

/// How a window that is not there yet is to start out, as its client asks
/// before it is.
#[derive(Clone, Copy)]
struct Start {
    mode: Mode,
    /// What it goes back to when it is fullscreen no more.
    beneath: Mode,
    /// The output it named to be fullscreen on.
    screen: Option<OutputId>,
}

impl Start {
    const PLAIN: Self = Self {
        mode: Mode::Normal,
        beneath: Mode::Normal,
        screen: None,
    };
}

pub struct Toplevel {
    pub xdg: XdgSurface,
    pub surface: WlSurface,
    pub title: String,
    pub app_id: String,
    /// Which of its program's windows it says it is, the same in every
    /// language, and that in the user's (see `toplevel_tag`).
    pub tag: String,
    pub description: String,
    pub parent: Option<XdgToplevel>,
    /// The parent cannot be used while this is there (see `xdg_dialog`).
    pub modal: bool,
    /// Zero means no limit.
    pub min: Size,
    pub max: Size,
    pending_min: Option<Size>,
    pending_max: Option<Size>,
    /// The number of the icon it gave itself among the [`Icons`], or 0
    /// for none: then its desktop entry's is shown.
    ///
    /// [`Icons`]: crate::icons::Icons
    pub icon: u64,
    pub pending_icon: Option<u64>,
    /// Set while the window is mapped.
    pub window: Option<WindowId>,
    pub decoration: Option<ZxdgToplevelDecorationV1>,
    /// The compositor draws the title bar and borders.
    pub ssd: bool,
    /// And stops doing so with the next commit: the client gave up its
    /// say in the matter, which takes effect then.
    pub ssd_ending: bool,
    sent: Option<Configure>,
    /// Configures not yet acknowledged, each with the frame position that
    /// takes effect together with it.
    pending: VecDeque<(u32, Option<Point>)>,
    /// Acknowledged and waiting for the next commit, which applies it.
    acked: Option<Option<Point>>,
    start: Start,
    /// An interactive resize in progress: the moving edges and the frame
    /// when it started.
    pub resize: Option<(u32, Rect)>,
    /// A size the resize wants but could not ask for yet.
    resize_wanted: Option<Rect>,
    /// It shows nowhere, and was told it need not draw.
    suspended: bool,
}

impl State {
    pub fn toplevel_of(&self, window: WindowId) -> Option<XdgToplevel> {
        self.windows.get(&window).cloned()
    }

    /// A buffer is attached to a surface. One of an xdg surface that is
    /// not yet a toplevel or a popup can never be configured. Before the
    /// first configure of one that is, the protocol has it an error too;
    /// that is let pass, as it is in Mir and as wlcs relies on.
    pub(crate) fn xdg_buffer_attached(&self, surface: &WlSurface) -> wire::Result {
        let Some(xdg) = &self.surfaces[surface].xdg else {
            return Ok(());
        };
        let data = self.xdg_surfaces.get(xdg);
        if data.is_some_and(|data| matches!(data.role, XdgRole::None)) {
            let error = xdg_surface::Error::UnconfiguredBuffer;
            return Err(xdg.error(error, "a buffer was attached before a role was given"));
        }
        Ok(())
    }

    /// The toplevel a surface is the window of, if it is one.
    pub fn toplevel_of_surface(&self, surface: &WlSurface) -> Option<XdgToplevel> {
        let data = self
            .xdg_surfaces
            .values()
            .find(|data| data.surface == *surface)?;
        match &data.role {
            XdgRole::Toplevel(toplevel) => Some(toplevel.clone()),
            _ => None,
        }
    }

    /// Makes one window belong to another, which may be of another
    /// program (see `xdg_foreign`), or to none.
    pub fn set_toplevel_parent(&mut self, toplevel: &XdgToplevel, parent: Option<XdgToplevel>) {
        let parent_window = parent
            .as_ref()
            .and_then(|parent| self.toplevels.get(parent));
        let parent_window = parent_window.and_then(|parent| parent.window);
        let data = &mut self.toplevels[toplevel];
        data.parent = parent;
        if let Some(window) = data.window {
            self.wm.set_parent(window, parent_window);
        }
    }

    fn toplevel_mode(&self, toplevel: &XdgToplevel) -> Mode {
        let data = &self.toplevels[toplevel];
        let window = data.window.and_then(|window| self.wm.get(window));
        window.map_or(data.start.mode, |window| window.mode)
    }

    /// How far the frame extends beyond the content of a toplevel.
    pub fn toplevel_extents(&self, toplevel: &XdgToplevel) -> Extents {
        match self.toplevels[toplevel].ssd {
            true => decoration::extents(self.toplevel_mode(toplevel)),
            false => Extents::default(),
        }
    }

    /// The window part of an xdg surface, in surface coordinates.
    pub fn xdg_geometry(&self, xdg: &XdgSurface) -> Rect {
        let data = &self.xdg_surfaces[xdg];
        data.geometry.unwrap_or(data.bounds)
    }

    /// What a surface and the subsurfaces shown on it cover, in its own
    /// coordinates.
    fn tree_bounds(&self, surface: &WlSurface) -> Rect {
        let mut tree = Vec::new();
        self.surface_tree(surface, Point::default(), &mut tree);
        tree.iter()
            .fold(Rect::default(), |bounds, (surface, origin)| {
                bounds.union(Rect::from_parts(*origin, self.surfaces[surface].size()))
            })
    }

    /// Where on the output the window geometry of an xdg surface starts.
    pub fn xdg_origin(&self, xdg: &XdgSurface) -> Option<Point> {
        match self.xdg_surfaces.get(xdg)?.role.clone() {
            XdgRole::None => None,
            XdgRole::Toplevel(toplevel) => {
                let window = self.toplevels.get(&toplevel)?.window?;
                let frame = self.wm.get(window)?.rect;
                let extents = self.toplevel_extents(&toplevel);
                Some(Point::new(frame.x + extents.left, frame.y + extents.top))
            }
            XdgRole::Popup(popup) => self.popup_position(&popup),
        }
    }

    /// Where on the output the surface of an xdg surface starts.
    pub fn xdg_surface_origin(&self, xdg: &XdgSurface) -> Option<Point> {
        let origin = self.xdg_origin(xdg)?;
        let geometry = self.xdg_geometry(xdg);
        Some(origin.offset(-geometry.x, -geometry.y))
    }

    /// Tells windows whether any of them shows in a scene, from version 6:
    /// one that is on another workspace, minimized or covered, or with
    /// the screen locked or dark, need not draw. What is shown of a
    /// window may be a subsurface, its own surface being covered by that.
    pub(crate) fn sync_suspended(&mut self, scene: &Scene) {
        let shown = scene.iter().filter_map(|(_, surface)| surface.as_ref());
        let shown: Vec<WlSurface> = shown.map(|surface| self.root_surface(surface)).collect();
        for toplevel in self.toplevels.handles() {
            let data = &self.toplevels[&toplevel];
            let unseen =
                toplevel.version() >= 6 && data.window.is_some() && !shown.contains(&data.surface);
            if data.suspended != unseen {
                self.toplevels[&toplevel].suspended = unseen;
                self.configure_toplevel(&toplevel, None);
            }
        }
    }

    /// Tells a toplevel its size and state, unless it already knows.
    /// `target` is the frame the window should take; without one the size
    /// stays as it was last requested.
    pub fn configure_toplevel(&mut self, toplevel: &XdgToplevel, target: Option<Rect>) {
        let Some(data) = self.toplevels.get(toplevel) else {
            return;
        };
        if !self.xdg_surfaces[&data.xdg].initial_sent {
            // Nothing is sent before the client's first commit.
            return;
        }
        let mode = self.toplevel_mode(toplevel);
        let extents = self.toplevel_extents(toplevel);
        let size = match (target, data.sent) {
            (Some(frame), _) => Size::new(
                (frame.w - extents.left - extents.right).max(1),
                (frame.h - extents.top - extents.bottom).max(1),
            ),
            (None, Some(sent)) => sent.size,
            (None, None) => Size::default(),
        };
        let configure = Configure {
            size,
            mode,
            activated: data.window.is_some_and(|window| self.looks_active(window)),
            resizing: data.resize.is_some(),
            server_decorated: data.ssd,
            suspended: data.suspended,
        };
        if data.sent == Some(configure) && target.is_none() {
            return;
        }
        let mut states = Vec::new();
        // A half touches three edges of what it could fill, which a client
        // that draws its own frame wants to know, from version 2.
        let half = |side| mode == Mode::Half(side) && toplevel.version() >= 2;
        let (left, right) = (half(Side::Left), half(Side::Right));
        // The edges that lie against the screen, from version 7: all but
        // the one between the halves, or all when the window fills it,
        // since nothing resizes it then.
        let filling = matches!(mode, Mode::Maximized | Mode::Fullscreen);
        let constrained_all = toplevel.version() >= 7 && (filling || matches!(mode, Mode::Half(_)));
        let constrained = |inner| constrained_all && mode != Mode::Half(inner);
        let flags = [
            (mode == Mode::Maximized, ToplevelState::Maximized),
            (mode == Mode::Fullscreen, ToplevelState::Fullscreen),
            (left, ToplevelState::TiledLeft),
            (right, ToplevelState::TiledRight),
            (left || right, ToplevelState::TiledTop),
            (left || right, ToplevelState::TiledBottom),
            (configure.resizing, ToplevelState::Resizing),
            (configure.activated, ToplevelState::Activated),
            (configure.suspended, ToplevelState::Suspended),
            (constrained(Side::Right), ToplevelState::ConstrainedLeft),
            (constrained(Side::Left), ToplevelState::ConstrainedRight),
            (constrained_all, ToplevelState::ConstrainedTop),
            (constrained_all, ToplevelState::ConstrainedBottom),
        ];
        for (_, state) in flags.iter().filter(|(set, _)| *set) {
            states.extend(state.raw().to_ne_bytes());
        }
        if let Some(decoration) = &data.decoration {
            decoration.configure(match data.ssd {
                true => DecorationMode::ServerSide,
                false => DecorationMode::ClientSide,
            });
        }
        toplevel.configure(size.w, size.h, &states);
        let serial = self.server.next_serial();
        data.xdg.configure(serial);
        let data = &mut self.toplevels[toplevel];
        data.sent = Some(configure);
        data.pending
            .push_back((serial, target.map(|frame| frame.origin())));
    }

    /// Called after every commit of a surface that is not held back.
    /// What the client said of what a surface is used for since the
    /// surface was last committed, for the commit there is now.
    pub fn take_role(&mut self, surface: &WlSurface) -> RoleCommit {
        let data = &self.surfaces[surface];
        if let Some(layer) = &data.layer {
            return self
                .layer_asked(layer)
                .map_or(RoleCommit::None, RoleCommit::Layer);
        }
        if let Some(lock) = &data.lock_surface {
            return RoleCommit::Lock(self.lock_surface_acked(lock));
        }
        let xdg = data.xdg.as_ref();
        let Some(data) = xdg.and_then(|xdg| self.xdg_surfaces.get_mut(xdg)) else {
            return RoleCommit::None;
        };
        let mut commit = XdgCommit {
            geometry: data.pending_geometry.take(),
            ..XdgCommit::default()
        };
        if let XdgRole::Toplevel(toplevel) = &data.role
            && let Some(data) = self.toplevels.get_mut(toplevel)
        {
            commit.acked = data.acked.take();
            commit.ssd_ending = std::mem::take(&mut data.ssd_ending);
            commit.min = data.pending_min.take();
            commit.max = data.pending_max.take();
            commit.icon = data.pending_icon.take();
        }
        RoleCommit::Xdg(commit)
    }

    /// Called when a commit of a surface that was not held back takes
    /// effect, with what it says of what the surface is used for. That
    /// may be something else by now, or nothing.
    pub fn surface_committed(&mut self, surface: &WlSurface, role: RoleCommit) -> wire::Result {
        let data = &self.surfaces[surface];
        let commit = match role {
            RoleCommit::None => return Ok(()),
            RoleCommit::Layer(asked) => match data.layer.clone() {
                Some(layer) => return self.layer_committed(&layer, asked),
                None => return Ok(()),
            },
            RoleCommit::Lock(acked) => match data.lock_surface.clone() {
                Some(lock) => return self.lock_surface_committed(&lock, acked),
                None => return Ok(()),
            },
            RoleCommit::Xdg(commit) => commit,
        };
        let xdg = data.xdg.as_ref();
        let bounds = self.tree_bounds(surface);
        let Some(data) = xdg.and_then(|xdg| self.xdg_surfaces.get_mut(xdg)) else {
            return Ok(());
        };
        if let Some(geometry) = commit.geometry {
            data.geometry = Some(geometry);
        }
        data.bounds = bounds;
        match data.role.clone() {
            XdgRole::None => {}
            XdgRole::Toplevel(toplevel) => self.toplevel_committed(&toplevel, &commit),
            XdgRole::Popup(popup) => self.popup_committed(&popup),
        }
        Ok(())
    }

    fn toplevel_committed(&mut self, toplevel: &XdgToplevel, commit: &XdgCommit) {
        let Some(data) = self.toplevels.get_mut(toplevel) else {
            return;
        };
        if commit.ssd_ending {
            data.ssd = false;
        }
        data.min = commit.min.unwrap_or(data.min);
        data.max = commit.max.unwrap_or(data.max);
        if let Some(icon) = commit.icon {
            let before = std::mem::replace(&mut data.icon, icon);
            self.icons.remove(before);
        }
        let (xdg, surface) = (data.xdg.clone(), data.surface.clone());
        if !self.surfaces[&surface].has_content() {
            // Either the first commit, or the window is being withdrawn.
            if let Some(window) = self.toplevels[toplevel].window.take() {
                let app_id = self.toplevels[toplevel].app_id.clone();
                self.unmap_window(window, &app_id);
                let data = &mut self.toplevels[toplevel];
                (data.sent, data.acked) = (None, None);
                data.start = Start::PLAIN;
                data.pending.clear();
                self.xdg_surfaces[&xdg].initial_sent = false;
            }
            if !self.xdg_surfaces[&xdg].initial_sent {
                self.xdg_surfaces[&xdg].initial_sent = true;
                let screen = *self.opening_on(toplevel);
                let usable = screen.usable;
                if toplevel.version() >= 4 {
                    let extents = self.toplevel_extents(toplevel);
                    let width = usable.w - extents.left - extents.right;
                    toplevel.configure_bounds(width, usable.h - extents.top - extents.bottom);
                }
                if toplevel.version() >= 5 {
                    let capabilities = [
                        WmCapabilities::Maximize,
                        WmCapabilities::Fullscreen,
                        WmCapabilities::Minimize,
                    ];
                    let bytes: Vec<u8> = capabilities
                        .iter()
                        .flat_map(|capability| capability.raw().to_ne_bytes())
                        .collect();
                    toplevel.wm_capabilities(&bytes);
                }
                let mode = self.toplevels[toplevel].start.mode;
                let target = self.wm.mode_rect(screen.id, mode);
                self.configure_toplevel(toplevel, target);
            }
            return;
        }

        let content = self.xdg_geometry(&xdg).size();
        let extents = self.toplevel_extents(toplevel);
        let size = Size::new(
            content.w + extents.left + extents.right,
            content.h + extents.top + extents.bottom,
        );
        let carried = self.carried();
        let data = &mut self.toplevels[toplevel];
        let acked = commit.acked;
        let Some(window) = data.window else {
            // One that did not wait for its first configure is told what
            // it is to be all the same, from now on.
            self.xdg_surfaces[&xdg].initial_sent = true;
            self.map_toplevel(toplevel, content);
            return;
        };
        let Some(old) = self.wm.get(window).map(|window| window.rect) else {
            return;
        };
        let mut origin = old.origin();
        // A frame position announced with a configure takes effect now,
        // unless the user is dragging the window somewhere else: then
        // only the size is taken.
        let moving = carried == Some(window);
        let mut placed = false;
        if let Some(Some(target)) = acked {
            if !moving {
                origin = target;
            }
            placed = true;
        }
        // While resizing, the edges that are not being dragged stay put.
        if let Some((edges, start)) = data.resize {
            if edges & EDGE_LEFT != 0 {
                origin.x = start.right() - size.w;
            }
            if edges & EDGE_TOP != 0 {
                origin.y = start.bottom() - size.h;
            }
        }
        let wanted = data.resize_wanted.take();
        let resizing = data.resize.is_some();
        self.wm.set_rect(window, Rect::from_parts(origin, size));
        // A frame the compositor chose, as when maximizing or restoring,
        // is reached in a glide from where the window is drawn now.
        let new = self.wm.get(window).map_or(old, |window| window.rect);
        if placed && !resizing && new != old {
            self.glide(window, old);
        }
        if let Some(wanted) = wanted {
            self.configure_toplevel(toplevel, Some(wanted));
        }
    }

    /// The output a window that is not there yet will open on: the one it
    /// named, if that is still there, or else the one that has the focus.
    fn opening_on(&self, toplevel: &XdgToplevel) -> &Screen {
        let named = self.toplevels[toplevel].start.screen;
        let named = named.and_then(|screen| self.wm.screen(screen));
        named.unwrap_or(self.wm.current())
    }

    fn map_toplevel(&mut self, toplevel: &XdgToplevel, content: Size) {
        let data = &self.toplevels[toplevel];
        let start = data.start;
        let mode = start.mode;
        let parent = data
            .parent
            .as_ref()
            .and_then(|parent| self.toplevels.get(parent));
        let parent = parent.and_then(|parent| parent.window);
        if parent.is_none() {
            // The window has the focus once it is there, and so has the
            // output it opens on.
            self.focus_output(self.opening_on(toplevel).id);
        }
        let window = WindowId(self.next_window);
        self.next_window += 1;
        self.windows.insert(window, toplevel.clone());
        self.toplevels[toplevel].window = Some(window);

        // The first window of a program stands where its last one did; a
        // second one beside it would hide it, so it is placed as any.
        let app_id = &self.toplevels[toplevel].app_id;
        let same = |other: &XdgToplevel| self.toplevels.get(other).map(|o| &o.app_id);
        let alone = !self
            .windows
            .values()
            .any(|other| other != toplevel && same(other) == Some(app_id));
        let last = self.placements.get(app_id).copied().filter(|_| alone);
        // The frame of the window in its normal state. A window that starts
        // out maximized has the maximized size now, so its normal size is
        // the one its program's last window had, or else made up.
        let normal = match (mode, self.toplevels[toplevel].ssd) {
            (Mode::Normal, ssd) => {
                let extents = if ssd {
                    decoration::extents(Mode::Normal)
                } else {
                    Extents::default()
                };
                Size::new(
                    content.w + extents.left + extents.right,
                    content.h + extents.top + extents.bottom,
                )
            }
            _ => {
                let usable = self.wm.current().usable;
                match last {
                    Some(last) => Size::new(last.w.min(usable.w), last.h.min(usable.h)),
                    None => Size::new(usable.w * 2 / 3, usable.h * 2 / 3),
                }
            }
        };
        let at = last.map(|last| last.origin());
        self.wm.set_now(Instant::now());
        let rect = self.wm.add(window, normal, parent, at);
        self.wm.set_modal(window, self.toplevels[toplevel].modal);
        if let Some(named) = start.screen {
            // A dialog opens where its parent is, and they both go to the
            // output it named.
            self.wm.put_on_screen(window, named);
        }
        if mode != Mode::Normal
            && let Some(target) = self.wm.set_mode(window, mode)
        {
            self.wm.set_beneath(window, start.beneath);
            self.wm.set_restore(window, rect);
            self.wm.set_rect(window, target);
            // What it fills may be another size than when it was told
            // one, as when a bar has come in between.
            self.configure_toplevel(toplevel, Some(target));
        }
        self.window_opened(window);
        self.start_carrying();
    }

    /// Changes how a window fills the screen, as the user would have it:
    /// not at all, all of it, or half.
    pub fn set_window_mode(&mut self, window: WindowId, mode: Mode) {
        let Some(found) = self.wm.get(window).filter(|found| found.mode != mode) else {
            return;
        };
        // A window out of sight that is told to fill the screen, or to
        // stop filling it, comes back to be seen doing so; and one behind
        // others comes to the front to be all there is to see.
        let behind = mode.fills_after(found.mode) && !self.wm.has_focus(window);
        if found.minimized || behind {
            self.focus_window(window);
        }
        self.fill(window, mode);
    }

    /// Has a window fill the screen it is on in a mode, wherever it is
    /// among the others, in sight or not.
    pub(super) fn fill(&mut self, window: WindowId, mode: Mode) {
        let Some(toplevel) = self.toplevel_of(window) else {
            return;
        };
        if let Some(target) = self.wm.set_mode(window, mode) {
            self.configure_toplevel(&toplevel, Some(target));
        }
        self.check_menu();
    }

    /// The window in front on a screen, if it is fullscreen, goes back to
    /// how it was before, and what made way for it is there again.
    pub fn leave_fullscreen(&mut self, screen: OutputId) {
        let window = self.fullscreen_in_front(screen);
        if let Some(window) = window.and_then(|window| self.wm.get(window)) {
            self.set_window_mode(window.id, window.beneath);
        }
    }

    /// Sets what a fullscreen toplevel goes back to when it stops being
    /// fullscreen.
    fn set_beneath(&mut self, toplevel: &XdgToplevel, mode: Mode) {
        let data = &mut self.toplevels[toplevel];
        match data.window {
            Some(window) => self.wm.set_beneath(window, mode),
            None => data.start.beneath = mode,
        }
    }

    /// Applies a mode a client asked for, mapped or not, on the screen
    /// the window is on, unless another is named.
    ///
    /// A window that does not have the focus is not brought forward by
    /// it, as a program in the background cannot do that by asking for
    /// the focus either ([`crate::protocol::xdg_activation`]): it stays
    /// behind what it is behind, on the workspace it is on, or out of
    /// sight, and only wants the user's attention if it comes to fill the
    /// screen.
    fn request_mode(&mut self, toplevel: &XdgToplevel, mode: Mode, screen: Option<OutputId>) {
        let window = self.toplevels[toplevel].window;
        let Some(found) = window.and_then(|window| self.wm.get(window)) else {
            let start = &mut self.toplevels[toplevel].start;
            if mode == Mode::Fullscreen && start.mode != Mode::Fullscreen {
                start.beneath = start.mode;
            }
            (start.mode, start.screen) = (mode, screen);
            let target = self.wm.mode_rect(self.opening_on(toplevel).id, mode);
            self.configure_toplevel(toplevel, target);
            return;
        };
        let (window, before) = (found.id, found.mode);
        let screen = screen.filter(|&screen| screen != self.wm.screen_of(window).id);
        if screen.is_none() && mode == before {
            return;
        }
        let focused = self.wm.has_focus(window);
        if let Some(screen) = screen {
            self.wm.put_on_screen(window, screen);
        }
        self.fill(window, mode);
        if focused || !mode.fills_after(before) {
            return;
        }
        if let Some(there) = screen.and_then(|screen| self.wm.mode_rect(screen, mode)) {
            // It is there at once, rather than glide over what the user
            // is looking at on the way.
            self.wm.set_rect(window, there);
        }
        self.ipc.tell("attention", json!({ "window": window.0 }));
    }

    /// Asks for a new frame during an interactive resize. Requests are not
    /// queued up: while one is unanswered, only the latest wish is kept.
    pub fn resize_toplevel(&mut self, toplevel: &XdgToplevel, frame: Rect) {
        let data = &mut self.toplevels[toplevel];
        if data.pending.is_empty() {
            self.configure_toplevel(toplevel, Some(frame));
        } else {
            data.resize_wanted = Some(frame);
        }
    }

    /// Whether a client may start a move or resize now: only in response
    /// to a button press on one of its surfaces, or to a finger or a
    /// tool of a tablet on one, which is the pointer from then on.
    fn may_grab(&mut self, toplevel: &XdgToplevel) -> Option<WindowId> {
        if self.seat.grab == Grab::None {
            let client = toplevel.client().id();
            let _ = self.touch_to_pointer(client) || self.tool_to_pointer(client);
        }
        let focus = self.seat.focus.as_ref()?;
        let same_client = focus.surface.client().id() == toplevel.client().id();
        let window = self.toplevels[toplevel].window?;
        (self.seat.buttons > 0 && same_client).then_some(window)
    }
}

impl Bind<XdgWmBase> for State {
    fn bind(&mut self, this: &XdgWmBase, _global: GlobalName) -> wire::Result {
        self.pings.insert(this, Ping::default());
        Ok(())
    }
}

impl xdg_wm_base::Requests for State {
    fn create_positioner(&mut self, _: &XdgWmBase, id: XdgPositioner) -> wire::Result {
        self.positioners.insert(&id, Positioner::default());
        Ok(())
    }

    fn get_xdg_surface(
        &mut self,
        this: &XdgWmBase,
        id: XdgSurface,
        surface: WlSurface,
    ) -> wire::Result {
        let taken = self.surfaces[&surface].xdg.is_some();
        if taken || !self.set_role(&surface, Role::Xdg) {
            return Err(this.error(xdg_wm_base::Error::Role, "the surface already has a role"));
        }
        if self.surfaces[&surface].has_buffer() {
            let error = xdg_wm_base::Error::InvalidSurfaceState;
            return Err(this.error(error, "the surface already has a buffer"));
        }
        self.surfaces[&surface].xdg = Some(id.clone());
        self.xdg_surfaces.insert(
            &id,
            XdgSurfaceData {
                surface,
                base: this.clone(),
                role: XdgRole::None,
                geometry: None,
                pending_geometry: None,
                bounds: Rect::default(),
                initial_sent: false,
            },
        );
        Ok(())
    }

    fn pong(&mut self, this: &XdgWmBase, serial: u32) -> wire::Result {
        self.ponged(this, serial);
        Ok(())
    }

    fn destroyed(&mut self, this: &XdgWmBase) {
        self.pings.remove(this);
    }
}

impl xdg_surface::Requests for State {
    fn get_toplevel(&mut self, this: &XdgSurface, id: XdgToplevel) -> wire::Result {
        let data = &mut self.xdg_surfaces[this];
        if !matches!(data.role, XdgRole::None) {
            let error = xdg_surface::Error::AlreadyConstructed;
            return Err(this.error(error, "the surface already has a role"));
        }
        data.role = XdgRole::Toplevel(id.clone());
        let toplevel = Toplevel {
            xdg: this.clone(),
            surface: data.surface.clone(),
            title: String::new(),
            app_id: String::new(),
            tag: String::new(),
            description: String::new(),
            parent: None,
            modal: false,
            min: Size::default(),
            max: Size::default(),
            pending_min: None,
            pending_max: None,
            icon: 0,
            pending_icon: None,
            window: None,
            decoration: None,
            ssd: false,
            ssd_ending: false,
            sent: None,
            pending: VecDeque::new(),
            acked: None,
            start: Start::PLAIN,
            resize: None,
            resize_wanted: None,
            suspended: false,
        };
        self.toplevels.insert(&id, toplevel);
        Ok(())
    }

    fn get_popup(
        &mut self,
        this: &XdgSurface,
        id: XdgPopup,
        parent: Option<XdgSurface>,
        positioner: XdgPositioner,
    ) -> wire::Result {
        if !matches!(self.xdg_surfaces[this].role, XdgRole::None) {
            let error = xdg_surface::Error::AlreadyConstructed;
            return Err(this.error(error, "the surface already has a role"));
        }
        self.create_popup(this, id, parent, &positioner);
        Ok(())
    }

    fn set_window_geometry(
        &mut self,
        this: &XdgSurface,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> wire::Result {
        if width <= 0 || height <= 0 {
            let error = xdg_surface::Error::InvalidSize;
            return Err(this.error(error, "window geometry must not be empty"));
        }
        self.xdg_surfaces[this].pending_geometry = Some(Rect::new(x, y, width, height));
        Ok(())
    }

    fn ack_configure(&mut self, this: &XdgSurface, serial: u32) -> wire::Result {
        let XdgRole::Toplevel(toplevel) = self.xdg_surfaces[this].role.clone() else {
            return Ok(());
        };
        let data = &mut self.toplevels[&toplevel];
        // Acknowledging a configure covers all the ones sent before it: one
        // that says nothing of where the window is to be, as when it only
        // has the focus now, leaves that at what was said last.
        while let Some(&(sent, target)) = data.pending.front() {
            if sent > serial {
                break;
            }
            data.pending.pop_front();
            data.acked = Some(target.or(data.acked.flatten()));
        }
        Ok(())
    }

    fn destroy(&mut self, this: &XdgSurface) -> wire::Result {
        if !matches!(self.xdg_surfaces[this].role, XdgRole::None) {
            let error = xdg_surface::Error::DefunctRoleObject;
            return Err(this.error(error, "the toplevel or popup must be destroyed first"));
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &XdgSurface) {
        if let Some(data) = self.xdg_surfaces.remove(this)
            && let Some(surface) = self.surfaces.get_mut(&data.surface)
        {
            surface.xdg = None;
        }
    }
}

impl xdg_toplevel::Requests for State {
    fn destroy(&mut self, this: &XdgToplevel) -> wire::Result {
        self.toplevel_undecorated(this)
    }

    fn set_parent(&mut self, this: &XdgToplevel, parent: Option<XdgToplevel>) -> wire::Result {
        // Up from the parent, the toplevel itself is never come to; no
        // further up than there are toplevels, for windows of other
        // programs (`xdg_foreign`) may go round among themselves.
        let mut above = parent.clone();
        for _ in 0..self.toplevels.len() {
            let Some(toplevel) = above else {
                break;
            };
            if toplevel == *this {
                let error = xdg_toplevel::Error::InvalidParent;
                return Err(this.error(error, "the parent is the toplevel or one of its own"));
            }
            above = self
                .toplevels
                .get(&toplevel)
                .and_then(|data| data.parent.clone());
        }
        self.set_toplevel_parent(this, parent);
        Ok(())
    }

    fn set_title(&mut self, this: &XdgToplevel, title: &str) -> wire::Result {
        self.toplevels[this].title = title.to_string();
        Ok(())
    }

    fn set_app_id(&mut self, this: &XdgToplevel, app_id: &str) -> wire::Result {
        self.toplevels[this].app_id = app_id.to_string();
        Ok(())
    }

    fn show_window_menu(
        &mut self,
        this: &XdgToplevel,
        _seat: WlSeat,
        _serial: u32,
        x: i32,
        y: i32,
    ) -> wire::Result {
        // Only for a window the user is at: by a button or a key that
        // went to its program.
        let client = this.client().id();
        let pointer = self.seat.focus.as_ref().map(|focus| &focus.surface);
        let at = [pointer, self.seat.keyboard_focus.as_ref()];
        let at = at.into_iter().flatten().any(|s| s.client().id() == client);
        let data = &self.toplevels[this];
        let (Some(window), true, Grab::None) = (data.window, at, self.seat.grab) else {
            return Ok(());
        };
        let (Some(origin), Some(frame)) = (
            self.xdg_surface_origin(&data.xdg),
            self.wm.get(window).map(|window| window.rect),
        ) else {
            return Ok(());
        };
        // Where the client says, as far as that is on the window.
        let anchor = Point::new(
            (origin.x + x).clamp(frame.x, frame.right() - 1),
            (origin.y + y).clamp(frame.y, frame.bottom() - 1),
        );
        // The menu has the pointer from here on, and the button that is
        // held with it.
        self.release_pointer_focus();
        self.open_window_menu(window, anchor);
        Ok(())
    }

    fn r#move(&mut self, this: &XdgToplevel, _seat: WlSeat, _serial: u32) -> wire::Result {
        if let Some(window) = self.may_grab(this) {
            self.start_move(window);
        }
        Ok(())
    }

    fn resize(
        &mut self,
        this: &XdgToplevel,
        _seat: WlSeat,
        _serial: u32,
        edges: ResizeEdge,
    ) -> wire::Result {
        // The protocol's edge values are a bit mask in the same layout.
        if let Some(window) = self.may_grab(this) {
            self.start_resize(window, edges.raw());
        }
        Ok(())
    }

    fn set_max_size(&mut self, this: &XdgToplevel, width: i32, height: i32) -> wire::Result {
        self.toplevels[this].pending_max = Some(Size::new(width.max(0), height.max(0)));
        Ok(())
    }

    fn set_min_size(&mut self, this: &XdgToplevel, width: i32, height: i32) -> wire::Result {
        self.toplevels[this].pending_min = Some(Size::new(width.max(0), height.max(0)));
        Ok(())
    }

    fn set_maximized(&mut self, this: &XdgToplevel) -> wire::Result {
        // A fullscreen window stays so, and is maximized afterwards: a
        // browser leaving fullscreen may say "maximized" again first.
        match self.toplevel_mode(this) {
            Mode::Fullscreen => self.set_beneath(this, Mode::Maximized),
            _ => self.request_mode(this, Mode::Maximized, None),
        }
        Ok(())
    }

    fn unset_maximized(&mut self, this: &XdgToplevel) -> wire::Result {
        match self.toplevel_mode(this) {
            Mode::Fullscreen => self.set_beneath(this, Mode::Normal),
            Mode::Maximized => self.request_mode(this, Mode::Normal, None),
            _ => {}
        }
        Ok(())
    }

    fn set_fullscreen(&mut self, this: &XdgToplevel, output: Option<WlOutput>) -> wire::Result {
        // On the output that is asked for, if one is.
        let asked = output.and_then(|output| Some(self.output_of(&output)?.id));
        self.request_mode(this, Mode::Fullscreen, asked);
        Ok(())
    }

    fn unset_fullscreen(&mut self, this: &XdgToplevel) -> wire::Result {
        if self.toplevel_mode(this) == Mode::Fullscreen {
            let data = &self.toplevels[this];
            let window = data.window.and_then(|window| self.wm.get(window));
            // Back to maximized, if it was so before.
            let beneath = window.map_or(data.start.beneath, |window| window.beneath);
            self.request_mode(this, beneath, None);
        }
        Ok(())
    }

    fn set_minimized(&mut self, this: &XdgToplevel) -> wire::Result {
        if let Some(window) = self.toplevels[this].window {
            self.minimize_window(window);
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &XdgToplevel) {
        // While everything about it is still known.
        if let Some(window) = self.toplevels.get(this).and_then(|data| data.window) {
            self.window_closing(window);
        }
        let Some(data) = self.toplevels.remove(this) else {
            return;
        };
        self.icons.remove(data.icon);
        self.icons.remove(data.pending_icon.unwrap_or(0));
        if let Some(window) = data.window {
            self.unmap_window(window, &data.app_id);
        }
        if let Some(xdg) = self.xdg_surfaces.get_mut(&data.xdg) {
            xdg.role = XdgRole::None;
            xdg.initial_sent = false;
        }
        for other in self.toplevels.values_mut() {
            if other.parent.as_ref() == Some(this) {
                other.parent = None;
            }
        }
        self.unexport(this);
    }
}
