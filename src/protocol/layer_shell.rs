//! `wlr-layer-shell`: surfaces that are part of the desktop rather than
//! windows on it. A bar, a dock, a wallpaper, a launcher or what shows a
//! notification is each a client that puts a surface into one of four
//! layers of an output, against some of its edges.
//!
//! From the back: the background and the bottom layer are behind the
//! windows, the top and the overlay layer are in front of them. A surface
//! may keep a strip along the edge it is against to itself, which the
//! windows of that output then stay out of ([`crate::wm::Insets`]).
//!
//! How large a surface gets is settled in a round trip, as for a window:
//! the client says what it would like, commits without a buffer, is told
//! the size, acknowledges that, and only then attaches a buffer. What it
//! says of itself is double-buffered and takes effect with a commit.
//! Whenever anything about the surfaces of an output or the output itself
//! changes, all of them are placed anew ([`State::arrange_layers`]).

use std::collections::VecDeque;

use protocols::wayland::{WlOutput, WlSurface};
use protocols::wlr_layer_shell_v1::zwlr_layer_shell_v1::{self, Layer};
use protocols::wlr_layer_shell_v1::zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity};
use protocols::wlr_layer_shell_v1::{ZwlrLayerShellV1, ZwlrLayerSurfaceV1};
use protocols::xdg_shell::XdgPopup;
use wire::Bind;

use crate::geometry::{Point, Rect, Size};
use crate::protocol::compositor::Role;
use crate::protocol::output::OutputId;
use crate::scene::Scene;
use crate::scene::coming::{Depth, Subject};
use crate::scene::stack::Root;
use crate::state::State;
use crate::wm::Insets;

/// The layers, front to back.
const LAYERS: [Layer; 4] = [Layer::Overlay, Layer::Top, Layer::Bottom, Layer::Background];
const EDGES: [Anchor; 4] = [Anchor::TOP, Anchor::BOTTOM, Anchor::LEFT, Anchor::RIGHT];

/// How far a surface keeps from the edges it is against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Margin {
    top: i32,
    right: i32,
    bottom: i32,
    left: i32,
}

/// What a client says of its surface. It takes effect with a commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asked {
    /// Zero across or down leaves that to the compositor, for a surface
    /// that is against both edges that way.
    size: Size,
    anchor: Anchor,
    /// How wide a strip along its edge is its own; -1 for a surface that
    /// does not make way for the strips of others either.
    zone: i32,
    margin: Margin,
    keyboard: KeyboardInteractivity,
    layer: Layer,
    /// The edge its strip is along, where the edges it is against do not
    /// say; none when empty.
    edge: Anchor,
}

impl Asked {
    /// The one edge the strip of the surface is along, if it has one.
    fn strip_edge(&self) -> Option<Anchor> {
        if self.edge != Anchor(0) {
            return Some(self.edge);
        }
        let against = |edge: Anchor| self.anchor.contains(edge);
        let (across, down) = (
            against(Anchor::LEFT) && against(Anchor::RIGHT),
            against(Anchor::TOP) && against(Anchor::BOTTOM),
        );
        // Against one edge, or against one and both of those beside it.
        let alone = |edge: Anchor, opposite: Anchor, beside: bool| {
            against(edge) && !against(opposite) && (beside || self.anchor == edge)
        };
        let edges = [
            (Anchor::TOP, Anchor::BOTTOM, across),
            (Anchor::BOTTOM, Anchor::TOP, across),
            (Anchor::LEFT, Anchor::RIGHT, down),
            (Anchor::RIGHT, Anchor::LEFT, down),
        ];
        let mut edges = edges.into_iter();
        edges.find_map(|(edge, opposite, beside)| alone(edge, opposite, beside).then_some(edge))
    }

    /// Where the surface goes in the area it has.
    fn place(&self, bounds: Rect) -> Rect {
        let against = |edge: Anchor| self.anchor.contains(edge);
        let margin = self.margin;
        // One way at a time: where the area starts and how long it is,
        // how long the surface would be, whether it is against the near
        // edge and the far one, and how far it keeps from each.
        let along =
            |start: i32, room: i32, asked: i32, near: bool, far: bool, gaps: (i32, i32)| match (
                asked, near, far,
            ) {
                (0, ..) => (start + gaps.0, (room - gaps.0 - gaps.1).max(1)),
                (_, true, false) => (start + gaps.0, asked),
                (_, false, true) => (start + room - asked - gaps.1, asked),
                _ => (start + (room - asked) / 2, asked),
            };
        let (left, right) = (against(Anchor::LEFT), against(Anchor::RIGHT));
        let (top, bottom) = (against(Anchor::TOP), against(Anchor::BOTTOM));
        let across = (margin.left, margin.right);
        let (x, w) = along(bounds.x, bounds.w, self.size.w, left, right, across);
        let down = (margin.top, margin.bottom);
        let (y, h) = along(bounds.y, bounds.h, self.size.h, top, bottom, down);
        Rect::new(x, y, w, h)
    }

    /// What is left of an area for the others once the strip of this
    /// surface is taken off it.
    fn carve(&self, area: Rect) -> Rect {
        let (Some(edge), true) = (self.strip_edge(), self.zone > 0) else {
            return area;
        };
        let margin = self.margin;
        let (mut x, mut y, mut w, mut h) = (area.x, area.y, area.w, area.h);
        match edge {
            Anchor::TOP => {
                let strip = (self.zone + margin.top).min(h);
                (y, h) = (y + strip, h - strip);
            }
            Anchor::BOTTOM => h -= (self.zone + margin.bottom).min(h),
            Anchor::LEFT => {
                let strip = (self.zone + margin.left).min(w);
                (x, w) = (x + strip, w - strip);
            }
            _ => w -= (self.zone + margin.right).min(w),
        }
        Rect::new(x, y, w, h)
    }
}

pub struct LayerSurface {
    pub surface: WlSurface,
    /// The output it is on, which it stays on.
    pub output: OutputId,
    /// What kind of thing the client says it is: `panel`, `dock` and so
    /// on. How it comes and goes is chosen by it ([`crate::effect`]).
    pub namespace: String,
    pending: Asked,
    current: Asked,
    /// The first commit came, and was answered with a size.
    initial: bool,
    /// The serials of the sizes it was told and has not acknowledged.
    sent: VecDeque<u32>,
    /// The size it was last told.
    told: Option<Size>,
    /// It has acknowledged a size, and may attach a buffer.
    acked: bool,
    /// It shows.
    pub mapped: bool,
    /// Where it is among the outputs.
    pub rect: Rect,
    /// Its output is gone, and it was told so. Nothing more comes of it.
    closed: bool,
}

impl LayerSurface {
    pub fn layer(&self) -> Layer {
        self.current.layer
    }

    /// Whether it can have the keyboard at all.
    fn takes_keys(&self) -> bool {
        self.mapped && self.current.keyboard != KeyboardInteractivity::None
    }

    /// Whether it has the keyboard for as long as it shows: one that
    /// asks for that in front of the windows. Behind them, asking for it
    /// is no more than taking it when pressed on.
    fn holds_keys(&self) -> bool {
        let front = matches!(self.current.layer, Layer::Top | Layer::Overlay);
        self.mapped && front && self.current.keyboard == KeyboardInteractivity::Exclusive
    }
}

impl State {
    /// The surfaces of a layer that show, back to front.
    pub(crate) fn shown_layers(
        &self,
        layer: Layer,
    ) -> impl DoubleEndedIterator<Item = &ZwlrLayerSurfaceV1> {
        self.layer_order.iter().filter(move |handle| {
            let data = &self.layers[*handle];
            data.mapped && data.current.layer == layer && self.layer_visible(data)
        })
    }

    /// Whether a surface that shows is to be seen. The top layer of an
    /// output makes way for a window that fills the screen there.
    pub(crate) fn layer_visible(&self, data: &LayerSurface) -> bool {
        data.current.layer != Layer::Top || self.top_layer_visible(data.output)
    }

    /// Places every layer surface of an output and tells those whose
    /// size is another now. The strips they keep to themselves are what
    /// the windows of that output stay out of from here on.
    pub fn arrange_layers(&mut self, id: OutputId) {
        let Some(all) = self.output(id).map(|output| output.rect()) else {
            return;
        };
        // Those that keep a strip go first, front to back, so that the
        // others are placed in what is left.
        let mut order = Vec::new();
        for strips in [true, false] {
            for layer in LAYERS {
                let wanted = |handle: &&ZwlrLayerSurfaceV1| {
                    let data = &self.layers[*handle];
                    let here = data.output == id && data.initial && !data.closed;
                    here && data.current.layer == layer && (data.current.zone > 0) == strips
                };
                order.extend(self.layer_order.iter().filter(wanted).cloned());
            }
        }
        let mut usable = all;
        for handle in order {
            let data = &mut self.layers[&handle];
            let asked = data.current;
            let bounds = if asked.zone == -1 { all } else { usable };
            let rect = asked.place(bounds);
            usable = asked.carve(usable);
            if data.rect != rect {
                data.rect = rect;
            }
            if data.told != Some(rect.size()) {
                data.told = Some(rect.size());
                let serial = self.server.next_serial();
                data.sent.push_back(serial);
                handle.configure(serial, rect.w.max(0) as u32, rect.h.max(0) as u32);
            }
        }
        let insets = Insets {
            top: usable.y - all.y,
            right: all.right() - usable.right(),
            bottom: all.bottom() - usable.bottom(),
            left: usable.x - all.x,
        };
        let changed = self.wm.reserve(id, insets);
        self.refit_windows(changed);
    }

    /// The same for every output, after the outputs themselves changed.
    pub fn arrange_all_layers(&mut self) {
        let outputs: Vec<OutputId> = self.outputs.iter().map(|output| output.id).collect();
        for output in outputs {
            self.arrange_layers(output);
        }
    }

    /// An output is gone: what was on it is told that it is closed, and
    /// shows no more.
    pub fn layers_output_removed(&mut self, id: OutputId) {
        for handle in self.layer_order.clone() {
            let data = &mut self.layers[&handle];
            if data.output == id && !data.closed {
                (data.closed, data.mapped) = (true, false);
                handle.closed();
                self.layer_unmapped(&handle);
            }
        }
    }

    /// The surface of a layer surface is going away before the layer
    /// surface is: nothing more comes of that one.
    pub fn layer_surface_destroyed(&mut self, surface: &WlSurface) {
        let layer = self
            .surfaces
            .get(surface)
            .and_then(|data| data.layer.clone());
        let Some(layer) = layer.filter(|layer| self.layers.contains(layer)) else {
            return;
        };
        self.layer_goes(&layer);
        let data = &mut self.layers[&layer];
        (data.closed, data.mapped) = (true, false);
        let output = data.output;
        self.layer_unmapped(&layer);
        self.arrange_layers(output);
    }

    /// A layer surface no longer shows: its popups go, and the keyboard
    /// if it had it.
    fn layer_unmapped(&mut self, handle: &ZwlrLayerSurfaceV1) {
        for popup in self.popup_order.clone().iter().rev() {
            if self.popup_layer(popup).as_ref() == Some(handle) {
                self.seat.popup_grab.retain(|grabbing| grabbing != popup);
                self.end_popup(popup);
            }
        }
        if self.seat.layer_focus.as_ref() == Some(handle) {
            self.seat.layer_focus = None;
        }
    }

    /// What the client asks of a layer surface as of now.
    pub(crate) fn layer_asked(&self, handle: &ZwlrLayerSurfaceV1) -> Option<Asked> {
        self.layers.get(handle).map(|data| data.pending)
    }

    /// Called when a commit of the surface of a layer surface takes
    /// effect, with what the client asked of it by then.
    pub fn layer_committed(&mut self, handle: &ZwlrLayerSurfaceV1, asked: Asked) -> wire::Result {
        use zwlr_layer_surface_v1::Error;
        let Some(data) = self.layers.get(handle).filter(|data| !data.closed) else {
            return Ok(());
        };
        let against = |edge: Anchor| asked.anchor.contains(edge);
        let across = against(Anchor::LEFT) && against(Anchor::RIGHT);
        let down = against(Anchor::TOP) && against(Anchor::BOTTOM);
        if (asked.size.w == 0 && !across) || (asked.size.h == 0 && !down) {
            let reason = "a size of zero takes being against both edges that way";
            return Err(handle.error(Error::InvalidSize, reason));
        }
        if asked.edge != Anchor(0) && !against(asked.edge) {
            let reason = "the surface is not against the edge its strip is to be along";
            return Err(handle.error(Error::InvalidExclusiveEdge, reason));
        }
        let has_content = self.surfaces[&data.surface].has_content();
        if has_content && !data.acked {
            let reason = "a buffer was attached before a size was acknowledged";
            return Err(handle.error(Error::InvalidSurfaceState, reason));
        }
        let data = &mut self.layers[handle];
        let output = data.output;
        let changed = std::mem::replace(&mut data.current, asked) != asked;
        let (was_mapped, was_initial, was) = (data.mapped, data.initial, data.rect);
        data.mapped = has_content;
        if was_mapped && !has_content {
            // Withdrawn: it is as it was when it was made, keeps no strip
            // and is told nothing until it commits again, which is its
            // first commit once more.
            (data.initial, data.acked, data.told) = (false, false, None);
            data.sent.clear();
        } else {
            data.initial = true;
        }
        if changed || was_mapped != has_content || !was_initial {
            self.arrange_layers(output);
        }
        // One that showed and still does glides to where it is now, if
        // its client said it would.
        let data = &self.layers[handle];
        let surface = &self.surfaces[&data.surface];
        let (uid, coming) = (surface.uid, surface.coming);
        if coming.glide && was_mapped && has_content && data.rect != was {
            self.glide_layer(uid, was);
        }
        if !was_mapped && has_content {
            self.comes(Subject::Layer(uid), coming.open);
        }
        if was_mapped && !has_content {
            self.layer_unmapped(handle);
        }
        Ok(())
    }

    /// The layer surface a popup ultimately belongs to, if it belongs to
    /// one.
    pub fn popup_layer(&self, popup: &XdgPopup) -> Option<ZwlrLayerSurfaceV1> {
        let mut data = self.popups.get(popup)?;
        loop {
            match (&data.layer, &data.parent) {
                (Some(layer), _) => return Some(layer.clone()),
                (None, Some(parent)) => data = self.popups.get(&self.popup_of(parent)?)?,
                (None, None) => return None,
            }
        }
    }

    /// The layer of the layer surface a popup ultimately belongs to, if it
    /// belongs to one.
    pub fn popup_layer_kind(&self, popup: &XdgPopup) -> Option<Layer> {
        let handle = self.popup_layer(popup)?;
        Some(self.layers.get(&handle)?.current.layer)
    }

    /// Whether a popup of a part of the desktop behind the windows, or of
    /// one that makes way for a window that fills the screen, is
    /// drawn and reached in front of them and of the bar, below the
    /// overlay layer: one that holds a grab, a menu say, or came out of
    /// one that does. Such a popup goes as soon as something else is
    /// pressed, so it never stays over the windows; one that holds no
    /// grab, such as a tooltip, stays with its surface.
    fn popup_lifted(&self, popup: &XdgPopup) -> bool {
        let layer = self.popup_layer(popup);
        let layer = layer.and_then(|handle| self.layers.get(&handle));
        let behind = layer.is_some_and(|data| match data.current.layer {
            Layer::Background | Layer::Bottom => true,
            _ => !self.layer_visible(data),
        });
        // A popup that grabs comes out of one that grabs, or of the
        // surface itself; so the popups above one are enough to look at.
        let grabs = |popup: XdgPopup| self.seat.popup_grab.contains(&popup);
        behind && self.popup_line(popup).any(grabs)
    }

    /// Whether a press on a surface, or on none, takes down the popups
    /// that are in front of the windows for now. Anything but one of
    /// them does, even another surface of the same client: the client
    /// is told of such a press and may keep its popups up, as menus of
    /// a window do while their window is pressed, but these are over
    /// the bar and the windows, and a menu of the desktop left up while
    /// the bar is used is in the way.
    pub fn press_leaves_lifted(&self, surface: Option<&WlSurface>) -> bool {
        let grabbing = self.seat.popup_grab.last();
        if !grabbing.is_some_and(|popup| self.popup_lifted(popup)) {
            return false;
        }
        let root = surface.map(|surface| self.root_surface(surface));
        let on = |popup: &XdgPopup| {
            let data = self.popups.get(popup).filter(|data| !data.dismissed);
            let shown = data.map(|data| &self.xdg_surfaces[&data.xdg].surface);
            shown.is_some() && shown == root.as_ref() && self.popup_lifted(popup)
        };
        !self.popup_order.iter().any(on)
    }

    /// The popups of a layer surface that show, back to front, each with
    /// the surface it is and where that starts: those drawn with it, or
    /// with `lifted`, those drawn in front of the windows instead.
    fn layer_popups(
        &self,
        handle: &ZwlrLayerSurfaceV1,
        lifted: bool,
    ) -> impl DoubleEndedIterator<Item = (WlSurface, Point)> {
        let shown = self.popup_order.iter().filter_map(move |popup| {
            let data = self.popups.get(popup).filter(|data| !data.dismissed)?;
            if self.popup_layer(popup).as_ref() != Some(handle) {
                return None;
            }
            if self.popup_lifted(popup) != lifted {
                return None;
            }
            let origin = self.xdg_surface_origin(&data.xdg)?;
            Some((self.xdg_surfaces[&data.xdg].surface.clone(), origin))
        });
        shown.collect::<Vec<_>>().into_iter()
    }

    /// The popups of the parts of the desktop behind the windows that are
    /// in front of them for now ([`Self::popup_lifted`]), back to front.
    pub(crate) fn lifted_roots(&self) -> Vec<Root> {
        // Those of the top layer may make way for a window just now, and
        // are looked through all the same.
        let of = |layer: Layer| {
            self.layer_order.iter().filter(move |handle| {
                let data = &self.layers[*handle];
                data.mapped && data.current.layer == layer
            })
        };
        let behind = [Layer::Background, Layer::Bottom, Layer::Top].into_iter();
        let handles = behind.flat_map(of);
        let popups = handles.flat_map(|handle| {
            let popups = self.layer_popups(handle, true);
            popups.map(move |(surface, origin)| Root {
                layer: Some(handle.clone()),
                ..Root::alone(surface, origin)
            })
        });
        popups.collect()
    }

    /// A surface of a layer, with its popups on top of it but for those
    /// that are in front of the windows instead.
    pub(crate) fn layer_roots(&self, handle: &ZwlrLayerSurfaceV1) -> Vec<Root> {
        let data = &self.layers[handle];
        let own = (data.surface.clone(), data.rect.origin());
        let roots = [own].into_iter().chain(self.layer_popups(handle, false));
        let root = |(surface, origin)| Root {
            layer: Some(handle.clone()),
            ..Root::alone(surface, origin)
        };
        roots.map(root).collect()
    }

    /// The layer surface that has the keyboard instead of a window: one
    /// in front of the windows that asks for it for as long as it shows,
    /// the one furthest in front if there are several, or else the one
    /// that was pressed on and takes it then.
    pub fn layer_with_keys(&self) -> Option<&LayerSurface> {
        let held = self.layer_holding_keys().map(|handle| &self.layers[handle]);
        let pressed = self.seat.layer_focus.as_ref();
        let pressed = pressed.and_then(|handle| self.layers.get(handle));
        held.or(pressed.filter(|data| data.takes_keys()))
    }

    /// The layer surface that has the keyboard for as long as it shows,
    /// if one does: the one furthest in front of those that ask for it
    /// in front of the windows.
    pub fn layer_holding_keys(&self) -> Option<&ZwlrLayerSurfaceV1> {
        let holding = |layer: Layer| {
            let mut shown = self.shown_layers(layer).rev();
            shown.find(|handle| self.layers[*handle].holds_keys())
        };
        holding(Layer::Overlay).or_else(|| holding(Layer::Top))
    }

    /// A button went down on a layer surface, or with `None` on anything
    /// else: the keyboard goes to it if it takes it when pressed on, and
    /// from the one that had it that way if a window or nothing at all
    /// was pressed on. A press on a part of the desktop that never takes
    /// the keyboard, such as a bar, leaves it where it is: taking it
    /// there would be for nothing, and Qt calls off a press in one
    /// window of a program when another of its windows loses the
    /// keyboard, so a bar and a desktop of the same shell would miss a
    /// click.
    pub fn press_layer(&mut self, handle: Option<&ZwlrLayerSurfaceV1>) {
        let taking = match handle {
            Some(handle) if !self.layers[handle].takes_keys() => return,
            handle => handle,
        };
        self.seat.layer_focus = taking.cloned();
    }

    /// A surface of a layer that shows, with its popups on top of it,
    /// in the effect it shows in if it is in the middle of one.
    pub(crate) fn push_layer(&self, handle: &ZwlrLayerSurfaceV1, out: &mut Scene) {
        let first = out.len();
        self.push_layer_surface(handle, out);
        let data = &self.layers[handle];
        let surface = &self.surfaces[&data.surface];
        let (uid, real) = (
            surface.uid,
            Rect::from_parts(data.rect.origin(), surface.size()),
        );
        self.draw_gliding_layer(uid, data.rect, real, out, first);
        let subject = Subject::Layer(uid);
        if let Some(effect) = self.coming(subject, data.rect) {
            for (element, _) in &mut out[first..] {
                *element = element.clone().with_effect(effect);
            }
        }
        // The top layer coming back over a fullscreen window drawn back
        // into its card fades in as far as it is drawn back.
        let shown = match data.current.layer {
            Layer::Top => self.top_layer_shown(data.output) as f32,
            _ => 1.0,
        };
        if shown < 1.0 {
            for (element, _) in &mut out[first..] {
                *element = element.clone().faded(element.opacity * shown);
            }
        }
    }

    /// One surface of a layer with its popups on top of it, as it is.
    fn push_layer_surface(&self, handle: &ZwlrLayerSurfaceV1, out: &mut Scene) {
        for root in self.layer_roots(handle) {
            self.push_layer_root(&root, out);
        }
    }

    /// A surface of a layer or one of its popups, in the effect the
    /// popup is still coming in if it is one.
    pub(crate) fn push_layer_root(&self, root: &Root, out: &mut Scene) {
        let first = out.len();
        self.push_tree(&root.surface, root.origin, out);
        if let Some(effect) = self.popup_coming(&root.surface) {
            for (element, _) in &mut out[first..] {
                *element = element.clone().with_effect(effect);
            }
        }
    }

    /// A surface of a layer that showed is about to no longer show, and
    /// can still be drawn: what it looks like is kept for the effect its
    /// client said it goes in.
    pub fn layer_goes(&mut self, handle: &ZwlrLayerSurfaceV1) {
        let Some(data) = self.layers.get(handle).filter(|data| data.mapped) else {
            return;
        };
        let surface = &self.surfaces[&data.surface];
        let (uid, effect) = (surface.uid, surface.coming.close);
        let subject = Subject::Layer(uid);
        // What was in front of the windows stays where it was; what was
        // behind them is left over them for the moment it takes.
        let depth = match data.current.layer {
            Layer::Overlay => Depth::Overlay,
            Layer::Top => Depth::Top,
            _ => Depth::Windows,
        };
        let rect = data.rect;
        let mut out: Scene = Vec::new();
        if effect.is_some() && self.layer_visible(data) {
            self.push_layer_surface(handle, &mut out);
        }
        let elements = out.into_iter().map(|(element, _)| element).collect();
        self.goes(subject, elements, rect, effect, depth);
        self.layer_stops(uid);
    }
}

impl Bind<ZwlrLayerShellV1> for State {}

impl zwlr_layer_shell_v1::Requests for State {
    fn get_layer_surface(
        &mut self,
        this: &ZwlrLayerShellV1,
        id: ZwlrLayerSurfaceV1,
        surface: WlSurface,
        output: Option<WlOutput>,
        layer: Layer,
        namespace: &str,
    ) -> wire::Result {
        use zwlr_layer_shell_v1::Error;
        let taken = self.surfaces[&surface].layer.is_some();
        if taken || !self.set_role(&surface, Role::Layer) {
            return Err(this.error(Error::Role, "the surface already has a role"));
        }
        if self.surfaces[&surface].has_content() {
            let reason = "the surface has a buffer already";
            return Err(this.error(Error::AlreadyConstructed, reason));
        }
        // Without an output named, it is the one that has the focus. One
        // that is named and gone leaves the surface closed from the start.
        let named = output.as_ref().map(|output| self.output_of(output));
        let on = match named {
            Some(output) => output.map(|output| output.id),
            None => Some(self.current_output().id),
        };
        self.surfaces[&surface].layer = Some(id.clone());
        let asked = Asked {
            size: Size::default(),
            anchor: Anchor(0),
            zone: 0,
            margin: Margin::default(),
            keyboard: KeyboardInteractivity::None,
            layer,
            edge: Anchor(0),
        };
        let data = LayerSurface {
            surface,
            output: on.unwrap_or(self.primary().id),
            namespace: namespace.to_string(),
            pending: asked,
            current: asked,
            initial: false,
            sent: VecDeque::new(),
            told: None,
            acked: false,
            mapped: false,
            rect: Rect::default(),
            closed: on.is_none(),
        };
        if data.closed {
            id.closed();
        }
        self.layers.insert(&id, data);
        self.layer_order.push(id);
        Ok(())
    }
}

impl zwlr_layer_surface_v1::Requests for State {
    fn set_size(&mut self, this: &ZwlrLayerSurfaceV1, width: u32, height: u32) -> wire::Result {
        let (Ok(width), Ok(height)) = (i32::try_from(width), i32::try_from(height)) else {
            let error = zwlr_layer_surface_v1::Error::InvalidSize;
            return Err(this.error(error, "the size is beyond all measure"));
        };
        self.layers[this].pending.size = Size::new(width, height);
        Ok(())
    }

    fn set_anchor(&mut self, this: &ZwlrLayerSurfaceV1, anchor: Anchor) -> wire::Result {
        if EDGES.iter().fold(anchor.0, |rest, edge| rest & !edge.0) != 0 {
            let error = zwlr_layer_surface_v1::Error::InvalidAnchor;
            return Err(this.error(error, "there is no such edge to be against"));
        }
        self.layers[this].pending.anchor = anchor;
        Ok(())
    }

    fn set_exclusive_zone(&mut self, this: &ZwlrLayerSurfaceV1, zone: i32) -> wire::Result {
        // Anything below -1 means what -1 does.
        self.layers[this].pending.zone = zone.max(-1);
        Ok(())
    }

    fn set_margin(
        &mut self,
        this: &ZwlrLayerSurfaceV1,
        top: i32,
        right: i32,
        bottom: i32,
        left: i32,
    ) -> wire::Result {
        self.layers[this].pending.margin = Margin {
            top,
            right,
            bottom,
            left,
        };
        Ok(())
    }

    fn set_keyboard_interactivity(
        &mut self,
        this: &ZwlrLayerSurfaceV1,
        keyboard_interactivity: KeyboardInteractivity,
    ) -> wire::Result {
        // Taking the keyboard when pressed on came with version 4.
        let known =
            this.version() >= 4 || keyboard_interactivity != KeyboardInteractivity::OnDemand;
        if !known {
            let error = zwlr_layer_surface_v1::Error::InvalidKeyboardInteractivity;
            return Err(this.error(error, "this version knows no such way with the keyboard"));
        }
        self.layers[this].pending.keyboard = keyboard_interactivity;
        Ok(())
    }

    fn get_popup(&mut self, this: &ZwlrLayerSurfaceV1, popup: XdgPopup) -> wire::Result {
        // Only one that was made without a parent, for this.
        if self.popups[&popup].parent.is_none() {
            self.popups[&popup].layer = Some(this.clone());
            self.replace_popup(&popup);
        }
        Ok(())
    }

    fn ack_configure(&mut self, this: &ZwlrLayerSurfaceV1, serial: u32) -> wire::Result {
        let data = &mut self.layers[this];
        if data.closed {
            return Ok(());
        }
        if !data.sent.contains(&serial) {
            let error = zwlr_layer_surface_v1::Error::InvalidSurfaceState;
            return Err(this.error(error, "no size was told with that serial"));
        }
        // Acknowledging one covers all that were sent before it.
        data.sent.retain(|&sent| sent > serial);
        data.acked = true;
        Ok(())
    }

    fn set_layer(&mut self, this: &ZwlrLayerSurfaceV1, layer: Layer) -> wire::Result {
        self.layers[this].pending.layer = layer;
        Ok(())
    }

    fn set_exclusive_edge(&mut self, this: &ZwlrLayerSurfaceV1, edge: Anchor) -> wire::Result {
        if edge != Anchor(0) && !EDGES.contains(&edge) {
            let error = zwlr_layer_surface_v1::Error::InvalidExclusiveEdge;
            return Err(this.error(error, "a strip is along one edge"));
        }
        self.layers[this].pending.edge = edge;
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwlrLayerSurfaceV1) {
        // While what it looks like is still known.
        self.layer_goes(this);
        self.layer_order.retain(|handle| handle != this);
        self.layer_unmapped(this);
        let Some(data) = self.layers.remove(this) else {
            return;
        };
        if let Some(surface) = self.surfaces.get_mut(&data.surface) {
            surface.layer = None;
        }
        self.arrange_layers(data.output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(anchor: Anchor, size: Size, zone: i32) -> Asked {
        Asked {
            size,
            anchor,
            zone,
            margin: Margin::default(),
            keyboard: KeyboardInteractivity::None,
            layer: Layer::Top,
            edge: Anchor(0),
        }
    }

    #[test]
    fn a_surface_goes_against_its_edges_and_fills_what_is_between_two() {
        let output = Rect::new(100, 0, 1280, 800);
        let across = Anchor::LEFT | Anchor::RIGHT;
        let bar = asked(Anchor::TOP | across, Size::new(0, 28), 28);
        assert_eq!(bar.place(output), Rect::new(100, 0, 1280, 28));
        let dock = asked(Anchor::BOTTOM, Size::new(400, 76), 0);
        assert_eq!(dock.place(output), Rect::new(540, 724, 400, 76));
        let corner = asked(Anchor::TOP | Anchor::RIGHT, Size::new(360, 200), 0);
        assert_eq!(corner.place(output), Rect::new(1020, 0, 360, 200));
        // Against nothing, or against both edges with a size of its
        // own, it is in the middle.
        let middle = asked(Anchor(0), Size::new(600, 400), 0);
        assert_eq!(middle.place(output), Rect::new(440, 200, 600, 400));
        let band = asked(across, Size::new(600, 400), 0);
        assert_eq!(band.place(output), Rect::new(440, 200, 600, 400));
        let mut apart = asked(Anchor::TOP | across, Size::new(0, 28), 28);
        apart.margin = Margin {
            top: 4,
            right: 8,
            bottom: 0,
            left: 8,
        };
        assert_eq!(apart.place(output), Rect::new(108, 4, 1264, 28));
    }

    #[test]
    fn a_strip_is_taken_off_the_edge_the_surface_is_against() {
        let area = Rect::new(0, 0, 1280, 800);
        let across = Anchor::LEFT | Anchor::RIGHT;
        let top = asked(Anchor::TOP | across, Size::new(0, 28), 28);
        assert_eq!(top.carve(area), Rect::new(0, 28, 1280, 772));
        let bottom = asked(Anchor::BOTTOM, Size::new(400, 76), 80);
        assert_eq!(bottom.carve(area), Rect::new(0, 0, 1280, 720));
        let down = Anchor::TOP | Anchor::BOTTOM;
        let left = asked(Anchor::LEFT | down, Size::new(48, 0), 48);
        assert_eq!(left.carve(area), Rect::new(48, 0, 1232, 800));
        // In a corner there is no telling along which edge, unless the
        // surface says.
        let mut corner = asked(Anchor::TOP | Anchor::RIGHT, Size::new(48, 48), 48);
        assert_eq!(corner.carve(area), area);
        corner.edge = Anchor::RIGHT;
        assert_eq!(corner.carve(area), Rect::new(0, 0, 1232, 800));
        // Nor is anything taken off for one that keeps no strip.
        let none = asked(Anchor::TOP | across, Size::new(0, 28), 0);
        assert_eq!(none.carve(area), area);
        let over = asked(Anchor::TOP | across, Size::new(0, 28), -1);
        assert_eq!(over.carve(area), area);
    }
}
