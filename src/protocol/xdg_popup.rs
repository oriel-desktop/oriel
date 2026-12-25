//! `xdg_positioner` and `xdg_popup`: menus, tooltips and the like.

use protocols::wayland::{WlSeat, WlSurface};
use protocols::wlr_layer_shell_v1::ZwlrLayerSurfaceV1;
use protocols::wlr_layer_shell_v1::zwlr_layer_shell_v1::Layer;
use protocols::xdg_shell::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity};
use protocols::xdg_shell::{
    XdgPopup, XdgPositioner, XdgSurface, XdgToplevel, xdg_popup, xdg_positioner,
};

use crate::geometry::{Point, Rect, Size};
use crate::protocol::xdg_shell::XdgRole;
use crate::render::Effect;
use crate::scene::Scene;
use crate::scene::coming::{Depth, Subject};
use crate::state::State;

/// The rules a client gives for placing a popup next to its parent.
#[derive(Clone, Debug)]
pub struct Positioner {
    size: Size,
    anchor_rect: Rect,
    anchor: Anchor,
    gravity: Gravity,
    adjustment: ConstraintAdjustment,
    offset: Point,
    /// Placed anew whenever what it is placed against moves.
    reactive: bool,
}

impl Default for Positioner {
    fn default() -> Self {
        Self {
            size: Size::default(),
            anchor_rect: Rect::default(),
            anchor: Anchor::None,
            gravity: Gravity::None,
            adjustment: ConstraintAdjustment::NONE,
            offset: Point::default(),
            reactive: false,
        }
    }
}

/// -1, 0 or 1 on each axis: towards the left or top, centred, or towards
/// the right or bottom.
fn anchor_direction(anchor: Anchor) -> (i32, i32) {
    match anchor {
        Anchor::None => (0, 0),
        Anchor::Top => (0, -1),
        Anchor::Bottom => (0, 1),
        Anchor::Left => (-1, 0),
        Anchor::Right => (1, 0),
        Anchor::TopLeft => (-1, -1),
        Anchor::BottomLeft => (-1, 1),
        Anchor::TopRight => (1, -1),
        Anchor::BottomRight => (1, 1),
    }
}

fn gravity_direction(gravity: Gravity) -> (i32, i32) {
    match gravity {
        Gravity::None => (0, 0),
        Gravity::Top => (0, -1),
        Gravity::Bottom => (0, 1),
        Gravity::Left => (-1, 0),
        Gravity::Right => (1, 0),
        Gravity::TopLeft => (-1, -1),
        Gravity::BottomLeft => (-1, 1),
        Gravity::TopRight => (1, -1),
        Gravity::BottomRight => (1, 1),
    }
}

impl Positioner {
    /// One axis of the placement: the popup's start given where on the
    /// anchor rectangle it hangs and which way it extends.
    fn axis(start: i32, length: i32, size: i32, anchor: i32, gravity: i32, offset: i32) -> i32 {
        let point = start + (anchor + 1) * length / 2;
        point + offset + (gravity - 1) * size / 2
    }

    /// One axis of where the popup goes and how long it is there. Where
    /// it is asked for leaves `low..high`, it is flipped, slid or cut
    /// down, in that order, as far as the client lets it. `at` is where
    /// it starts as asked (1) or flipped (-1).
    fn fit(
        at: impl Fn(i32) -> i32,
        size: i32,
        (low, high): (i32, i32),
        [flip, slide, resize]: [bool; 3],
    ) -> (i32, i32) {
        let fits = |start: i32, size: i32| start >= low && start + size <= high;
        let mut start = at(1);
        if fits(start, size) {
            return (start, size);
        }
        if flip && fits(at(-1), size) {
            return (at(-1), size);
        }
        if slide {
            start = start.min(high - size).max(low);
        }
        let (from, to) = (start.max(low), (start + size).min(high));
        match resize && to > from {
            true => (from, to - from),
            false => (start, size),
        }
    }

    /// Where the popup goes, relative to the parent's window geometry.
    /// `bounds` is the area it should stay inside, in the same coordinates.
    fn place(&self, bounds: Rect) -> Rect {
        use ConstraintAdjustment as Adjust;
        let (anchor, gravity) = (
            anchor_direction(self.anchor),
            gravity_direction(self.gravity),
        );
        let (rect, size, offset) = (self.anchor_rect, self.size, self.offset);
        let adjust = |flags: [Adjust; 3]| flags.map(|flag| self.adjustment.contains(flag));
        let at_x = |way: i32| {
            let (anchor, gravity, offset) = (way * anchor.0, way * gravity.0, way * offset.x);
            Self::axis(rect.x, rect.w, size.w, anchor, gravity, offset)
        };
        let at_y = |way: i32| {
            let (anchor, gravity, offset) = (way * anchor.1, way * gravity.1, way * offset.y);
            Self::axis(rect.y, rect.h, size.h, anchor, gravity, offset)
        };
        let flags_x = adjust([Adjust::FLIP_X, Adjust::SLIDE_X, Adjust::RESIZE_X]);
        let flags_y = adjust([Adjust::FLIP_Y, Adjust::SLIDE_Y, Adjust::RESIZE_Y]);
        let (x, w) = Self::fit(at_x, size.w, (bounds.x, bounds.right()), flags_x);
        let (y, h) = Self::fit(at_y, size.h, (bounds.y, bounds.bottom()), flags_y);
        Rect::new(x, y, w, h)
    }
}

pub struct Popup {
    pub xdg: XdgSurface,
    pub parent: Option<XdgSurface>,
    /// The layer surface it is a popup of, for one that was made without
    /// a parent and then given to one.
    pub layer: Option<ZwlrLayerSurfaceV1>,
    /// The rules it was last placed by.
    positioner: Positioner,
    /// Relative to the parent's window geometry, or to the layer surface.
    pub rect: Rect,
    /// The client was told to take the popup down.
    pub dismissed: bool,
    /// It has had something to show, and came then.
    pub shown: bool,
    /// The part of the desktop that held the keyboard when it grabbed,
    /// if one did: another that comes to hold it takes the grab down.
    keys: Option<ZwlrLayerSurfaceV1>,
}

impl State {
    /// Where the window geometry of a popup starts on the output.
    pub fn popup_position(&self, popup: &XdgPopup) -> Option<Point> {
        let data = self.popups.get(popup)?;
        let parent = self.popup_parent_origin(data.parent.as_ref(), data.layer.as_ref())?;
        Some(parent.offset(data.rect.x, data.rect.y))
    }

    /// Where what a popup is placed against starts on the output: the
    /// window geometry of its parent, or the layer surface it is of.
    fn popup_parent_origin(
        &self,
        parent: Option<&XdgSurface>,
        layer: Option<&ZwlrLayerSurfaceV1>,
    ) -> Option<Point> {
        match (parent, layer) {
            (Some(parent), _) => self.xdg_origin(parent),
            (None, Some(layer)) => {
                let layer = self.layers.get(layer).filter(|layer| layer.mapped)?;
                Some(layer.rect.origin())
            }
            (None, None) => None,
        }
    }

    /// The popup an xdg surface is, if it is one.
    pub fn popup_of(&self, xdg: &XdgSurface) -> Option<XdgPopup> {
        match &self.xdg_surfaces.get(xdg)?.role {
            XdgRole::Popup(popup) => Some(popup.clone()),
            _ => None,
        }
    }

    /// The toplevel a popup ultimately belongs to.
    pub fn popup_toplevel(&self, popup: &XdgPopup) -> Option<XdgToplevel> {
        let mut parent = self.popups.get(popup)?.parent.clone()?;
        loop {
            match self.xdg_surfaces.get(&parent)?.role.clone() {
                XdgRole::Toplevel(toplevel) => return Some(toplevel),
                XdgRole::Popup(popup) => parent = self.popups.get(&popup)?.parent.clone()?,
                XdgRole::None => return None,
            }
        }
    }

    fn place_popup(
        &self,
        parent: Option<&XdgSurface>,
        layer: Option<&ZwlrLayerSurfaceV1>,
        positioner: &Positioner,
    ) -> Rect {
        // The output the popup is asked for on, seen from what it is
        // placed against.
        let origin = self.popup_parent_origin(parent, layer);
        let origin = origin.unwrap_or_default();
        let anchor = positioner.anchor_rect;
        let asked = origin.offset(anchor.x + anchor.w / 2, anchor.y + anchor.h / 2);
        // A window's popup stays out of the strips the bar and dock keep,
        // as the window does, unless they make way for a window that fills
        // the screen. A layer's popup, and one that came out of it, may go
        // anywhere on it: one of the desktop behind the windows is drawn
        // in front of the bar while it grabs.
        let of_layer = layer.is_some()
            || parent
                .and_then(|parent| self.popup_of(parent))
                .is_some_and(|parent| self.popup_layer(&parent).is_some());
        let screen = self.wm.screen_at(asked);
        let output = match !of_layer && self.top_layer_visible(screen.id) {
            true => screen.usable,
            false => screen.rect,
        };
        let bounds = output.translate(-origin.x, -origin.y);
        positioner.place(bounds)
    }

    pub fn create_popup(
        &mut self,
        xdg: &XdgSurface,
        id: XdgPopup,
        parent: Option<XdgSurface>,
        positioner: &XdgPositioner,
    ) {
        let positioner = self.positioners[positioner].clone();
        let rect = self.place_popup(parent.as_ref(), None, &positioner);
        self.xdg_surfaces[xdg].role = XdgRole::Popup(id.clone());
        let popup = Popup {
            xdg: xdg.clone(),
            parent,
            layer: None,
            positioner,
            rect,
            dismissed: false,
            shown: false,
            keys: None,
        };
        self.popups.insert(&id, popup);
        self.popup_order.push(id);
    }

    /// Places a popup anew by the rules it has, after what it is placed
    /// against became known or changed.
    pub fn replace_popup(&mut self, popup: &XdgPopup) {
        let data = &self.popups[popup];
        let rect = self.place_popup(data.parent.as_ref(), data.layer.as_ref(), &data.positioner);
        self.popups[popup].rect = rect;
    }

    fn configure_popup(&mut self, popup: &XdgPopup) {
        let data = &self.popups[popup];
        let rect = data.rect;
        popup.configure(rect.x, rect.y, rect.w, rect.h);
        data.xdg.configure(self.server.next_serial());
    }

    /// Places the popups that asked for it anew, where what they are
    /// placed against has moved, and tells their clients where.
    pub fn sync_popups(&mut self) {
        let reactive = |popup: &&XdgPopup| {
            let data = &self.popups[*popup];
            data.positioner.reactive && !data.dismissed
        };
        let popups: Vec<XdgPopup> = self.popup_order.iter().filter(reactive).cloned().collect();
        for popup in popups {
            let old = self.popups[&popup].rect;
            self.replace_popup(&popup);
            if self.popups[&popup].rect != old {
                self.configure_popup(&popup);
            }
        }
    }

    pub fn popup_committed(&mut self, popup: &XdgPopup) {
        let xdg = self.popups[popup].xdg.clone();
        let data = &mut self.xdg_surfaces[&xdg];
        if !data.initial_sent {
            data.initial_sent = true;
            self.configure_popup(popup);
        }
        // The first time it has something to show, it comes, in the
        // effect its client said, or at once.
        let surface = &self.surfaces[&self.xdg_surfaces[&xdg].surface];
        let (uid, has_content, open) = (surface.uid, surface.has_content(), surface.coming.open);
        if has_content && !std::mem::replace(&mut self.popups[popup].shown, true) {
            self.comes(Subject::Popup(uid), open);
        }
    }

    /// Whether what a popup is of shows: the surface of a layer, or a
    /// window that is not minimized on a workspace a screen shows.
    fn popup_parent_shows(&self, popup: &XdgPopup) -> bool {
        if let Some(layer) = self.popup_layer(popup) {
            let layer = self.layers.get(&layer);
            return layer.is_some_and(|layer| layer.mapped && self.layer_visible(layer));
        }
        self.popup_toplevel(popup)
            .is_some_and(|toplevel| self.toplevel_shows(&toplevel))
    }

    /// Whether a window shows: not minimized, on a workspace a screen
    /// shows.
    fn toplevel_shows(&self, toplevel: &XdgToplevel) -> bool {
        let window = self.toplevels.get(toplevel).and_then(|data| data.window);
        window.is_some_and(|id| self.wm.visible().any(|window| window.id == id))
    }

    /// Where all of a popup is on the output, by its window geometry.
    fn popup_frame(&self, popup: &XdgPopup) -> Option<Rect> {
        let size = self.popups.get(popup)?.rect.size();
        Some(Rect::from_parts(self.popup_position(popup)?, size))
    }

    /// The effect a surface is still in the middle of coming in, if it is
    /// a popup that is.
    pub(crate) fn popup_coming(&self, surface: &WlSurface) -> Option<Effect> {
        let data = self.surfaces.get(surface)?;
        let XdgRole::Popup(popup) = &self.xdg_surfaces.get(data.xdg.as_ref()?)?.role else {
            return None;
        };
        self.coming(Subject::Popup(data.uid), self.popup_frame(popup)?)
    }

    /// A popup that shows is about to no longer: what it looks like is
    /// kept for the effect its client said it goes in, while what it is
    /// of stays to be seen.
    fn popup_goes(&mut self, popup: &XdgPopup) {
        let Some(data) = self.popups.get(popup).filter(|d| d.shown && !d.dismissed) else {
            return;
        };
        let surface = self.xdg_surfaces[&data.xdg].surface.clone();
        let Some(own) = self.surfaces.get(&surface) else {
            return;
        };
        let (uid, effect) = (own.uid, own.coming.close);
        let shows = self.popup_parent_shows(popup);
        let origin = self.xdg_surface_origin(&data.xdg);
        let (Some(origin), Some(frame)) = (origin, self.popup_frame(popup)) else {
            return;
        };
        let mut out: Scene = Vec::new();
        if effect.is_some() && shows {
            self.push_tree(&surface, origin, &mut out);
        }
        let elements = out.into_iter().map(|(element, _)| element).collect();
        // In front of what it is of, and those of the parts behind the
        // windows that go are mostly menus that were lifted over them; but
        // under the overlay layer, unless it is of that.
        let depth = match self.popup_layer_kind(popup) {
            Some(Layer::Overlay) => Depth::Overlay,
            _ => Depth::Top,
        };
        self.goes(Subject::Popup(uid), elements, frame, effect, depth);
    }

    /// A popup, the one it came out of if it came out of one, and so on.
    pub(crate) fn popup_line(&self, popup: &XdgPopup) -> impl Iterator<Item = XdgPopup> {
        std::iter::successors(Some(popup.clone()), |popup| {
            self.popup_of(self.popups.get(popup)?.parent.as_ref()?)
        })
    }

    /// Takes down every popup that holds a grab, innermost first.
    pub fn dismiss_popups(&mut self) {
        while let Some(popup) = self.seat.popup_grab.pop() {
            self.dismiss_popup(&popup);
        }
    }

    /// Takes down a popup, which goes in its effect.
    pub(crate) fn dismiss_popup(&mut self, popup: &XdgPopup) {
        self.popup_goes(popup);
        self.end_popup(popup);
    }

    /// Takes down a popup with no effect of its own: what it is of goes,
    /// and it with that.
    pub(crate) fn end_popup(&mut self, popup: &XdgPopup) {
        if let Some(data) = self.popups.get_mut(popup)
            && !data.dismissed
        {
            data.dismissed = true;
            popup.popup_done();
            // Nor is it coming any more.
            let surface = self.xdg_surfaces.get(&data.xdg).map(|xdg| &xdg.surface);
            if let Some(uid) = surface.and_then(|surface| self.surfaces.get(surface)) {
                let subject = Subject::Popup(uid.uid);
                self.goes(subject, Vec::new(), Rect::default(), None, Depth::Top);
            }
        }
    }

    /// Takes down the popups that grabbed the pointer and the keys and
    /// are to keep them no longer: all of them when a part of the
    /// desktop in front of the windows has come to hold the keyboard
    /// since, and those of a window that no longer shows.
    pub fn check_popups(&mut self) {
        // The part of the desktop, such as a screen shown still to choose
        // an area of, would otherwise have neither, and its first press
        // would only take them down, as their client heard it.
        let holding = self.layer_holding_keys();
        let grabs = self.seat.popup_grab.iter();
        let mut grabs = grabs.filter_map(|popup| self.popups.get(popup));
        if holding.is_some() && grabs.any(|data| data.keys.as_ref() != holding) {
            self.dismiss_popups();
        }
        // A window moved to a workspace no screen shows, or minimized:
        // what was opened over it would keep the keys from everything
        // else, unseen.
        let grabbed = self.seat.popup_grab.iter();
        let mut hidden: Vec<XdgToplevel> = grabbed
            .filter_map(|popup| self.popup_toplevel(popup))
            .filter(|toplevel| !self.toplevel_shows(toplevel))
            .collect();
        hidden.dedup();
        for toplevel in hidden {
            self.dismiss_popups_of(&toplevel);
        }
    }

    /// Takes down the popups of a window that is going away.
    pub fn dismiss_popups_of(&mut self, toplevel: &XdgToplevel) {
        let popups: Vec<XdgPopup> = self.popup_order.clone();
        for popup in popups.iter().rev() {
            if self.popup_toplevel(popup).as_ref() == Some(toplevel) {
                self.seat.popup_grab.retain(|grabbing| grabbing != popup);
                self.dismiss_popup(popup);
            }
        }
    }
}

impl xdg_positioner::Requests for State {
    fn set_size(&mut self, this: &XdgPositioner, width: i32, height: i32) -> wire::Result {
        if width <= 0 || height <= 0 {
            let error = xdg_positioner::Error::InvalidInput;
            return Err(this.error(error, "the size must be positive"));
        }
        self.positioners[this].size = Size::new(width, height);
        Ok(())
    }

    fn set_anchor_rect(
        &mut self,
        this: &XdgPositioner,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> wire::Result {
        if width < 0 || height < 0 {
            let error = xdg_positioner::Error::InvalidInput;
            return Err(this.error(error, "the anchor rectangle must not be negative"));
        }
        self.positioners[this].anchor_rect = Rect::new(x, y, width, height);
        Ok(())
    }

    fn set_anchor(&mut self, this: &XdgPositioner, anchor: Anchor) -> wire::Result {
        self.positioners[this].anchor = anchor;
        Ok(())
    }

    fn set_gravity(&mut self, this: &XdgPositioner, gravity: Gravity) -> wire::Result {
        self.positioners[this].gravity = gravity;
        Ok(())
    }

    fn set_constraint_adjustment(
        &mut self,
        this: &XdgPositioner,
        adjustment: ConstraintAdjustment,
    ) -> wire::Result {
        self.positioners[this].adjustment = adjustment;
        Ok(())
    }

    fn set_offset(&mut self, this: &XdgPositioner, x: i32, y: i32) -> wire::Result {
        self.positioners[this].offset = Point::new(x, y);
        Ok(())
    }

    fn set_reactive(&mut self, this: &XdgPositioner) -> wire::Result {
        self.positioners[this].reactive = true;
        Ok(())
    }

    fn set_parent_size(&mut self, _: &XdgPositioner, _: i32, _: i32) -> wire::Result {
        Ok(())
    }

    fn set_parent_configure(&mut self, _: &XdgPositioner, _serial: u32) -> wire::Result {
        Ok(())
    }

    fn destroyed(&mut self, this: &XdgPositioner) {
        self.positioners.remove(this);
    }
}

impl xdg_popup::Requests for State {
    fn grab(&mut self, this: &XdgPopup, _seat: WlSeat, _serial: u32) -> wire::Result {
        if !self.seat.popup_grab.contains(this) {
            // Those it did not come out of make way for it. A press that
            // opens one takes them down by itself, but a key may open one
            // too.
            let line: Vec<_> = self.popup_line(this).collect();
            while let Some(last) = self.seat.popup_grab.pop_if(|last| !line.contains(last)) {
                self.dismiss_popup(&last);
            }
            // So does the compositor's own menu, which would have the keys
            // and the first press before it.
            self.close_menu();
            self.seat.popup_grab.push(this.clone());
            self.popups[this].keys = self.layer_holding_keys().cloned();
        }
        Ok(())
    }

    fn reposition(
        &mut self,
        this: &XdgPopup,
        positioner: XdgPositioner,
        token: u32,
    ) -> wire::Result {
        self.popups[this].positioner = self.positioners[&positioner].clone();
        self.replace_popup(this);
        this.repositioned(token);
        self.configure_popup(this);
        Ok(())
    }

    fn destroyed(&mut self, this: &XdgPopup) {
        self.popup_goes(this);
        self.popup_order.retain(|popup| popup != this);
        self.seat.popup_grab.retain(|popup| popup != this);
        if let Some(data) = self.popups.remove(this)
            && let Some(xdg) = self.xdg_surfaces.get_mut(&data.xdg)
        {
            xdg.role = XdgRole::None;
            xdg.initial_sent = false;
        }
    }
}
