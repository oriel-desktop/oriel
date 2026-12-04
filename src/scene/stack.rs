//! What the desktop is made of, back to front, said once: a frame is
//! drawn by going through it from the back, and what is under a point is
//! found by going through it from the front. What is in front of
//! something on the screen is therefore what takes a press meant for it.

use protocols::wayland::WlSurface;
use protocols::wlr_layer_shell_v1::ZwlrLayerSurfaceV1;
use protocols::wlr_layer_shell_v1::zwlr_layer_shell_v1::Layer;

use super::Scene;
use super::coming::Depth;
use crate::decoration;
use crate::geometry::Point;
use crate::input::Hit;
use crate::state::State;
use crate::wm::{Window, WindowId};

/// One of the things the desktop is made of, all of it at one depth.
pub(crate) enum Item<'a> {
    /// A locked session: black, and what the program that locks shows.
    Lock,
    /// A part of the desktop in a layer, with the popups that stay
    /// with it.
    Layer(&'a ZwlrLayerSurfaceV1),
    /// The cards of the workspaces a screen is turning away from.
    Behind,
    /// The titles of the windows in an overview, and the button that
    /// closes the one the pointer is on.
    OverviewMarks,
    /// A window with its frame and its popups.
    Window(&'a Window),
    /// What is left of what went, of what was at that depth.
    Ghosts(Depth),
    Switcher,
    /// The popups of what is behind the windows that are in front of
    /// them for now, as a menu of the desktop is.
    LiftedPopups,
    /// What an input method shows next to a text field.
    InputPopups,
    /// The question about a window whose program does not answer.
    Ask,
    Menu,
    Tip,
    /// What a drag carries under the cursor.
    DragIcon,
}

/// A tree of surfaces as it is on the desktop: its root, where that
/// starts, and what it is of.
pub(crate) struct Root {
    pub surface: WlSurface,
    pub origin: Point,
    pub window: Option<WindowId>,
    pub layer: Option<ZwlrLayerSurfaceV1>,
}

impl Root {
    /// One that is of neither a window nor a part of the desktop.
    pub(crate) fn alone(surface: WlSurface, origin: Point) -> Self {
        Self {
            surface,
            origin,
            window: None,
            layer: None,
        }
    }
}

impl State {
    /// Everything there is on the desktop, back to front, but the
    /// cursor, which is over all of it and under nothing.
    pub(crate) fn stack<'a>(&'a self) -> Vec<Item<'a>> {
        if self.locked() {
            // Nothing of the session is in it.
            return vec![Item::Lock];
        }
        let mut stack = Vec::new();
        let layer = |layer: Layer, stack: &mut Vec<Item<'a>>| {
            stack.extend(self.shown_layers(layer).map(Item::Layer));
        };
        layer(Layer::Background, &mut stack);
        layer(Layer::Bottom, &mut stack);
        stack.push(Item::Behind);
        // The window being dragged is over the others and the titles an
        // overview puts below them, for it is in the hand and on none of
        // them.
        let carried = self.carried();
        let (carried, windows): (Vec<_>, Vec<_>) =
            (self.wm.visible()).partition(|window| Some(window.id) == carried);
        stack.extend(windows.into_iter().map(Item::Window));
        stack.push(Item::OverviewMarks);
        stack.extend(carried.into_iter().map(Item::Window));
        // One that is minimized is among none of those, and shows only
        // as an overview carries it, as the others minimized show there.
        let minimized = self.carried().and_then(|window| self.wm.get(window));
        let over = self.on_overview(self.seat.pointer_point());
        stack.extend(
            minimized
                .filter(|window| window.minimized && over)
                .map(Item::Window),
        );
        stack.push(Item::Ghosts(Depth::Windows));
        stack.push(Item::Switcher);
        layer(Layer::Top, &mut stack);
        // A menu of the desktop is over the windows and the bar, but not
        // over what asks the user something in the overlay layer.
        stack.push(Item::LiftedPopups);
        // What went from there goes under the overlay layer, which may be
        // showing the screen still as it was before it went.
        stack.push(Item::Ghosts(Depth::Top));
        layer(Layer::Overlay, &mut stack);
        // The text field may be in a layer, so what an input method shows
        // is over the layers too.
        stack.push(Item::InputPopups);
        stack.extend([Item::Ask, Item::Menu, Item::Ghosts(Depth::Overlay)]);
        stack.extend([Item::Tip, Item::DragIcon]);
        stack
    }

    /// The trees of surfaces one of those shows, back to front. It is
    /// these that are drawn of it and these that are pointed at, so
    /// that neither is of something the other leaves out.
    pub(crate) fn roots(&self, item: &Item<'_>) -> Vec<Root> {
        match *item {
            Item::Lock => self.lock_roots(),
            Item::Layer(handle) => self.layer_roots(handle),
            Item::Window(window) => self.window_roots(window.id),
            Item::LiftedPopups => self.lifted_roots(),
            Item::InputPopups => {
                let popups = self.input_popups().into_iter();
                popups
                    .map(|(surface, origin)| Root::alone(surface, origin))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// What a window shows, and its popups over that.
    pub(crate) fn window_roots(&self, window: WindowId) -> Vec<Root> {
        let Some(toplevel) = self.windows.get(&window) else {
            return Vec::new();
        };
        let data = &self.toplevels[toplevel];
        let own = self.xdg_surface_origin(&data.xdg);
        let own = own.map(|origin| (data.surface.clone(), origin));
        let popups = self.popup_order.iter().filter_map(|popup| {
            let popup_data = self.popups.get(popup).filter(|data| !data.dismissed)?;
            if self.popup_toplevel(popup).as_ref() != Some(toplevel) {
                return None;
            }
            let origin = self.xdg_surface_origin(&popup_data.xdg)?;
            Some((self.xdg_surfaces[&popup_data.xdg].surface.clone(), origin))
        });
        let roots = own.into_iter().chain(popups);
        let root = |(surface, origin)| Root {
            window: Some(window),
            ..Root::alone(surface, origin)
        };
        roots.map(root).collect()
    }

    /// Draws one of the things the desktop is made of.
    pub(super) fn draw(&self, item: &Item<'_>, out: &mut Scene) {
        match *item {
            Item::Lock => self.push_lock(out),
            Item::Layer(handle) => self.push_layer(handle, out),
            Item::Behind => self.push_behind(out),
            Item::OverviewMarks => self.push_overview_marks(out),
            Item::Window(window) => {
                self.push_snap(window.id, out);
                self.push_turned(window, out);
            }
            Item::Ghosts(depth) => self.push_ghosts(depth, out),
            Item::Switcher => self.push_switcher(out),
            Item::LiftedPopups => {
                for root in self.roots(item) {
                    self.push_layer_root(&root, out);
                }
            }
            Item::InputPopups => {
                for root in self.roots(item) {
                    self.push_tree(&root.surface, root.origin, out);
                }
            }
            Item::Ask => self.push_ask(out),
            Item::Menu => self.push_menu(out),
            Item::Tip => self.push_tip(out),
            Item::DragIcon => {
                let Some(icon) = self.data.drag_icon() else {
                    return;
                };
                // It follows the pointer, drawn as it is.
                let moved = self.surfaces.get(icon);
                let moved = moved.map_or(Point::default(), |surface| surface.offset);
                let position = self.seat.pointer_point();
                self.push_tree(icon, position.offset(moved.x, moved.y), out);
            }
        }
    }

    /// What of one of those is at a point, if the point is on it: which
    /// keeps the point from what is behind, even where it is nothing
    /// that could be pressed.
    fn hit(&self, item: &Item<'_>, x: i32, y: i32) -> Option<Hit> {
        match *item {
            Item::Ask => return self.ask_at(Point::new(x, y)).map(Hit::Ask),
            // The overview of a screen takes the pointer from what is in
            // it, the windows and what is behind them.
            Item::Behind => return self.on_overview(Point::new(x, y)).then_some(Hit::Nothing),
            Item::Window(window) => {
                if self.overview_shown(self.wm.screen_of(window.id).id) {
                    return None;
                }
                // What a drag carries is not what it can be dropped on.
                if self.dragged_window() == Some(window.id) {
                    return None;
                }
                let data = &self.toplevels[self.windows.get(&window.id)?];
                let roots = self.roots(item);
                let own = |root: &&Root| root.surface == data.surface;
                let (own, popups): (Vec<&Root>, Vec<&Root>) = roots.iter().partition(own);
                let mut popups = popups.into_iter().rev();
                let popup = popups.find_map(|root| self.root_hit(root, x, y));
                // The edges of a frame are a little over what is in it.
                let frame = || {
                    let part = decoration::hit(window.rect, window.mode, x, y);
                    let window = window.id;
                    let part = part.filter(|_| data.ssd)?;
                    Some(Hit::Decoration { window, part })
                };
                let own = || self.root_hit(own.first()?, x, y);
                return popup.or_else(frame).or_else(own);
            }
            _ => {}
        }
        let roots = self.roots(item);
        roots
            .iter()
            .rev()
            .find_map(|root| self.root_hit(root, x, y))
    }

    /// The surface of a tree that takes input at a point.
    fn root_hit(&self, root: &Root, x: i32, y: i32) -> Option<Hit> {
        let (surface, origin) = self.surface_at(&root.surface, root.origin, x, y)?;
        Some(Hit::Surface {
            surface,
            origin,
            window: root.window,
            layer: root.layer.clone(),
        })
    }

    /// What is under a point: the first thing from the front that the
    /// point is on.
    pub(crate) fn hit_at(&self, x: i32, y: i32) -> Hit {
        let stack = self.stack();
        let mut front = stack.iter().rev();
        front
            .find_map(|item| self.hit(item, x, y))
            .unwrap_or(Hit::Nothing)
    }
}
