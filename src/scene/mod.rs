//! What is on the output: the layers clients put parts of the desktop
//! into, windows with their decorations, what the compositor shows of
//! its own, and the cursor, as a list of things to draw.

pub mod animation;
pub mod ask;
pub mod coming;
pub mod cursor;
pub mod hint;
pub mod label;
pub mod menu;
pub mod overview;
pub mod picture;
pub mod snap;
pub mod stack;
pub mod switcher;
pub mod tooltip;
pub mod transition;
pub mod turn;

use color::Description;
use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::Shape;
use protocols::wayland::WlSurface;
use protocols::xdg_shell::XdgPopup;

use self::animation::map_rect;
use self::coming::Subject;
use self::label::LabelKey;
use crate::decoration::{self, ButtonSymbol, Part};
use crate::geometry::{Point, Rect, Size};
use crate::input::{Cursor, Grab, Hit};
use crate::protocol::output::{Output, OutputId};
use crate::render::{Element, ElementKind, Mask, backdrop_reach, damage};
use crate::state::State;
use crate::wm::{Mode, Window, WindowId};

/// Keys of surface elements are small numbers; these bits keep the keys of
/// everything else apart from them.
const CURSOR_KEY: u64 = 1 << 63;
const WINDOW_KEYS: u64 = 1 << 62;
/// A surface drawn a second time, as a preview in the task switcher.
const PREVIEW_KEYS: u64 = 1 << 61;
pub(crate) const UI_KEYS: u64 = 1 << 60;
/// What is blurred behind a surface because its client asked for it: the
/// surface's number, then which of the rectangles it is.
const BLUR_KEYS: u64 = 1 << 58;
/// What is behind the windows, the wallpaper among it, drawn a second
/// time on a card a screen draws back into, with the workspace of the
/// card from bit 48 on.
const DESKTOP_KEYS: u64 = 1 << 55;

/// Parts of a window, in the low bits of its key. The decoration takes
/// the numbers from 1.
const PART_BACKDROP: u64 = 0;
/// The symbols on the buttons, from here on.
const PART_SYMBOLS: u64 = 11;
const PART_TITLE: u64 = 14;
const PART_SHADOW: u64 = 15;

/// How much what is behind the compositor's own glass is blurred: under
/// what is raised over the windows, such as a menu, and under the thin
/// band of the task switcher.
const GLASS_BLUR: f32 = 48.0;
const THIN_GLASS_BLUR: f32 = 16.0;
/// How much what is behind a surface is blurred where its client asks
/// for that. Such a place is taken apart into rectangles, and those into
/// panes of glass, each blurred by itself: of more rectangles than this
/// only the one they all fit in is left, and more panes are made one.
const SURFACE_BLUR: f32 = 24.0;
const SURFACE_BLUR_PARTS: usize = 256;
const SURFACE_BLURS: usize = 16;
/// All there is of a screen that is dark.
const DARK_KEY: u64 = UI_KEYS | 15;
/// How opaque what the compositor draws of the theme's surface is.
const SURFACE_ALPHA: f32 = 0.94;

/// Elements back to front, each with the surface it shows, if any.
pub type Scene = Vec<(Element, Option<WlSurface>)>;

impl State {
    /// The colour and the room a window's title has, if it shows one.
    fn title_key(&self, window: &Window, frame: Rect) -> Option<LabelKey> {
        let data = &self.toplevels[self.windows.get(&window.id)?];
        if !data.ssd || window.mode == Mode::Fullscreen {
            return None;
        }
        let theme = &self.theme;
        let color = match self.looks_active(window.id) {
            true => theme.text.0,
            false => theme.text_faint.0,
        };
        let room = decoration::title_room(frame);
        (room > 0).then(|| LabelKey::new(data.title.as_str(), color, room))
    }

    /// The symbols on the buttons of a window's title bar, if its title
    /// bar has symbols, each as a label with the room it is centred in.
    fn button_symbols(&self, window: &Window, frame: Rect) -> Vec<(Rect, LabelKey)> {
        let ssd = self
            .windows
            .get(&window.id)
            .map(|toplevel| self.toplevels[toplevel].ssd);
        if ssd != Some(true) {
            return Vec::new();
        }
        let hovered = self.over_button.filter(|(over, _)| *over == window.id);
        let hovered = hovered.map(|(_, part)| part);
        let focused = self.looks_active(window.id);
        let symbols = decoration::symbols(frame, window.mode, focused, &self.theme, hovered);
        let label = |shown: ButtonSymbol| {
            let key = LabelKey::symbol(shown.symbol, shown.size, shown.color);
            (shown.room, key)
        };
        symbols.into_iter().map(label).collect()
    }

    /// Whether the top layer of an output is showing, which is where
    /// bars and docks are: always, except under a fullscreen window that
    /// is in front there, while the screen is not drawn back.
    pub fn top_layer_visible(&self, output: OutputId) -> bool {
        self.top_layer_shown(output) > 0.0
    }

    /// How much of the top layer of an output shows, from 0 to 1. It
    /// gives way to a window in front that fills the screen, as far as
    /// the card that window is on stands for the whole screen
    /// ([`State::whole`]): drawn back into the overview, it is as large
    /// as any other card, and the bars and docks are there as they are
    /// over those.
    pub fn top_layer_shown(&self, output: OutputId) -> f64 {
        let Some(screen) = self.wm.screen(output) else {
            return 1.0;
        };
        let look = self.look(screen);
        match look.filled {
            true => look.zoom.clamp(0.0, 1.0),
            false => 1.0,
        }
    }

    /// The shape of the cursor, when the compositor is the one to draw it.
    /// Over something of its own to press it is the hand, unless a menu
    /// or a grab has the pointer to itself; on the edge of a frame, and
    /// while a window is resized, it shows which way the edges move.
    pub fn cursor_shape(&self) -> Option<Shape> {
        let free = self.menu.is_none() && self.seat.grab == Grab::None && !self.locked();
        let pressable = || {
            matches!(self.ask_at(self.seat.pointer_point()), Some(Some(_)))
                || self.on_overview_close()
                || self.on_overview_beside()
        };
        match self.seat.cursor {
            Cursor::Default if free && pressable() => Some(Shape::Pointer),
            Cursor::Default => Some(
                self.resizing_edges(free)
                    .map_or(Shape::Default, decoration::resize_shape),
            ),
            Cursor::Shape(shape) => Some(shape),
            Cursor::Hidden | Cursor::Surface { .. } => None,
        }
    }

    /// The edges a resize moves, or would move if the button were pressed
    /// where the pointer is.
    fn resizing_edges(&self, free: bool) -> Option<u32> {
        if let Grab::Resize { edges, .. } = self.seat.grab {
            return Some(edges);
        }
        let point = self.seat.pointer_point();
        match self.hit_test(point.x, point.y) {
            Hit::Decoration {
                part: Part::Resize(edges),
                ..
            } if free => Some(edges),
            _ => None,
        }
    }

    /// Fixes the time of the next frame, forgets what is over by then and
    /// gets its pictures and its cursor ready. The labels are drawn as
    /// the scene asks for them ([`label`]).
    pub fn prepare_scene(&mut self) {
        self.clock.tick();
        self.settle_animations();
        self.settle_minimized();
        self.settle_effects();
        self.settle_turns();
        self.settle_overviews();
        self.prepare_backdrops();
        self.settle_snap();
        self.settle_switcher();
        self.settle_hints();
        // What all outputs show is drawn once, for the densest of them.
        let scale = self.largest_scale();
        self.labels.begin(scale);
        let icons = self.switcher_icons();
        if let Some(renderer) = &mut self.renderer {
            self.pictures.want(renderer, &self.icons, &icons);
            let background = self.config.switcher.background.as_deref();
            if let Some(path) = background.filter(|_| self.seat.switcher.is_some()) {
                self.pictures.want_background(renderer, path);
            }
        }
        let shape = self.cursor_shape();
        if let (Some(renderer), Some(shape)) = (&mut self.renderer, shape) {
            self.cursors.prepare(renderer, shape, scale);
        }
    }

    pub(crate) fn push_tree(&self, root: &WlSurface, origin: Point, out: &mut Scene) {
        let mut tree = Vec::new();
        self.surface_tree(root, origin, &mut tree);
        for (surface, origin) in tree {
            let data = &self.surfaces[&surface];
            let rect = Rect::from_parts(origin, data.size());
            let Some(content) = &data.current.content else {
                continue;
            };
            let opaque = match &data.current.opaque_region {
                _ if content.opaque => Some(rect),
                Some(region) => region
                    .largest_rect()
                    .and_then(|opaque| opaque.translate(origin.x, origin.y).intersect(rect)),
                None => None,
            };
            // Under the surface, so that what of it lets through shows
            // what is behind it blurred.
            let mut blurred = data.blurred();
            if blurred.len() > SURFACE_BLUR_PARTS {
                blurred = vec![damage::bounding(&blurred)];
            }
            let placed = |part: Rect| part.translate(origin.x, origin.y);
            let blurred: Vec<Rect> = blurred.into_iter().map(placed).collect();
            for (index, (all, parts)) in panes(blurred).into_iter().enumerate() {
                let key = BLUR_KEYS | (data.uid << 5) | index as u64;
                let glass = Element::blurred(key, all, SURFACE_BLUR);
                out.push((glass.in_parts(parts), None));
            }
            let damage = data.damage.iter();
            let element = Element {
                key: data.uid,
                version: data.serial,
                rect,
                opaque,
                damage: damage
                    .map(|part| part.translate(origin.x, origin.y))
                    .collect(),
                opacity: 1.0,
                clip: None,
                effect: None,
                mask: Mask::default(),
                // Without a renderer the element still stands for the
                // surface, so that frame callbacks follow the same rules.
                kind: match &content.texture {
                    Some(texture) => ElementKind::Texture {
                        texture: texture.clone(),
                        opaque: content.opaque,
                        crop: data.crop(),
                        color: data.current.color.unwrap_or(Description::SRGB),
                        yuv: data.current.representation.yuv(),
                    },
                    None => ElementKind::Solid {
                        color: [0.0; 4],
                        radius: 0.0,
                        blur: 0.0,
                        ring: 0.0,
                        hole: None,
                    },
                },
            };
            out.push((element, Some(surface)));
            self.push_hints(data.uid, origin, out);
        }
    }

    /// The content of a window as it really is, and the same rectangle
    /// inside another frame.
    fn content_rects(&self, window: &Window, frame: Rect) -> Option<(Rect, Rect)> {
        let extents = self.toplevel_extents(self.windows.get(&window.id)?);
        let inset = |rect: Rect| {
            let (width, height) = (extents.left + extents.right, extents.top + extents.bottom);
            Rect::new(
                rect.x + extents.left,
                rect.y + extents.top,
                rect.w - width,
                rect.h - height,
            )
        };
        Some((inset(window.rect), inset(frame)))
    }

    /// Takes the glass out of what was added to a scene from some place
    /// on: where a surface is drawn by itself or a second time, nothing
    /// that could be blurred is behind it.
    fn drop_glass(out: &mut Scene, from: usize) {
        let glass = |element: &Element| matches!(element.kind, ElementKind::Backdrop { .. });
        let kept: Vec<_> = out.drain(from..).filter(|(part, _)| !glass(part)).collect();
        out.extend(kept);
    }

    fn push_label(&self, key: u64, label: &LabelKey, origin: Point, out: &mut Scene) {
        if let Some(label) = self.label(label) {
            let rect = Rect::from_parts(origin, label.size);
            let element = Element::image(key, label.id, rect, label.texture.clone());
            out.push((element, None));
        }
    }

    fn push_window(&self, window: &Window, out: &mut Scene) {
        let Some(toplevel) = self.windows.get(&window.id) else {
            return;
        };
        let data = &self.toplevels[toplevel];
        // While a window is on its way to a new size, everything about it
        // is drawn in the frame it has reached so far.
        let frame = self.drawn_at(window.id, window.rect);
        let focused = self.looks_active(window.id);
        let key = WINDOW_KEYS | (window.id.0 << 4);
        let own = out.len();
        if window.mode == Mode::Fullscreen {
            // Whatever the content leaves uncovered is black.
            let black = [0.0, 0.0, 0.0, 1.0];
            out.push((Element::solid(key | PART_BACKDROP, frame, black, 0.0), None));
        }
        if data.ssd {
            if window.mode == Mode::Normal {
                out.push((decoration::shadow(key | PART_SHADOW, frame, focused), None));
            }
            let mut parts = Vec::new();
            let theme = &self.theme;
            let hovered = self.over_button.filter(|(over, _)| *over == window.id);
            let hovered = hovered.map(|(_, part)| part);
            decoration::elements(key, frame, window.mode, focused, theme, hovered, &mut parts);
            out.extend(parts.into_iter().map(|part| (part, None)));
            for (index, (room, symbol)) in self.button_symbols(window, frame).iter().enumerate() {
                let Some(label) = self.label(symbol) else {
                    continue;
                };
                let origin = Point::new(
                    room.x + (room.w - label.size.w) / 2,
                    room.y + (room.h - label.size.h) / 2,
                );
                self.push_label(key | (PART_SYMBOLS + index as u64), symbol, origin, out);
            }
            if let Some(title) = self.title_key(window, frame)
                && let Some(label) = self.label(&title)
            {
                let origin = decoration::title_origin(frame, label.size);
                self.push_label(key | PART_TITLE, &title, origin, out);
            }
        }
        for root in self.window_roots(window.id) {
            let first = out.len();
            self.push_tree(&root.surface, root.origin, out);
            if root.surface == data.surface
                && frame != window.rect
                && let Some((real, shown)) = self.content_rects(window, frame)
            {
                // The content has its final size already and is squeezed
                // into the frame.
                let map = |rect| map_rect(rect, real, shown);
                for (element, _) in &mut out[first..] {
                    *element = element.clone().mapped(map, 1.0);
                }
            }
            // A popup still coming in is in its own effect.
            if let Some(effect) = self.popup_coming(&root.surface) {
                for (element, _) in &mut out[first..] {
                    *element = element.clone().with_effect(effect);
                }
            }
        }
        // All of it is in whatever the window is in the middle of.
        if let Some(effect) = self.coming(Subject::Window(window.id), frame) {
            for (element, _) in &mut out[own..] {
                *element = element.clone().with_effect(effect);
            }
        }
    }

    /// Where on the output what a window shows is, which is the window
    /// without its frame. `None` when there is no such window.
    pub fn window_content(&self, window: WindowId) -> Option<Rect> {
        let window = self.wm.get(window)?;
        Some(self.content_rects(window, window.rect)?.0)
    }

    /// Whether the pointer is on a window or on one of its popups.
    pub fn pointer_on_window(&self, window: WindowId) -> bool {
        let (Some(focus), Some(toplevel)) = (&self.seat.focus, self.windows.get(&window)) else {
            return false;
        };
        let root = self.root_surface(&focus.surface);
        let of_popup = |popup: &XdgPopup| {
            let data = self.popups.get(popup);
            data.is_some_and(|data| self.xdg_surfaces[&data.xdg].surface == root)
                && self.popup_toplevel(popup).as_ref() == Some(toplevel)
        };
        root == self.toplevels[toplevel].surface || self.popup_order.iter().any(of_popup)
    }

    /// A window by itself, as if the output were as large as what it
    /// shows and showed nothing else, and the size of that. Its popups
    /// are with it as far as they are on it, and so is the cursor if it
    /// is wanted and the pointer is on the window. It does not matter
    /// whether the window can be seen.
    pub fn window_alone(&self, window: WindowId, cursor: bool) -> Option<(Vec<Element>, Size)> {
        let content = self.window_content(window)?;
        let toplevel = self.windows.get(&window)?;
        self.xdg_surface_origin(&self.toplevels[toplevel].xdg)?;
        let mut out: Scene = Vec::new();
        for root in self.window_roots(window) {
            self.push_tree(&root.surface, root.origin, &mut out);
        }
        Self::drop_glass(&mut out, 0);
        if cursor && self.pointer_on_window(window) {
            self.push_cursor(&mut out);
        }
        let moved = |(element, _): (Element, _)| element.moved(-content.x, -content.y);
        Some((out.into_iter().map(moved).collect(), content.size()))
    }

    /// Where the picture of the cursor is on the output, and which point
    /// of the picture is where the pointer is. `None` while no cursor shows.
    pub fn cursor_rect(&self) -> Option<(Rect, Point)> {
        let (size, hotspot) = match &self.seat.cursor {
            Cursor::Hidden => return None,
            Cursor::Default | Cursor::Shape(_) => {
                let picture = self.cursors.get(self.cursor_shape()?)?;
                (picture.size, picture.hotspot)
            }
            Cursor::Surface { surface, hotspot } => {
                let data = self.surfaces.get(surface)?;
                (data.size(), *hotspot)
            }
        };
        let position = Point::new(self.seat.position.0 as i32, self.seat.position.1 as i32);
        let origin = position.offset(-hotspot.x, -hotspot.y);
        (!size.is_empty()).then(|| (Rect::from_parts(origin, size), hotspot))
    }

    fn push_cursor(&self, out: &mut Scene) {
        let Some((rect, _)) = self.cursor_rect() else {
            return;
        };
        match &self.seat.cursor {
            Cursor::Hidden => {}
            Cursor::Default | Cursor::Shape(_) => {
                let shape = self.cursor_shape().unwrap_or(Shape::Default);
                if let Some(picture) = self.cursors.get(shape) {
                    let texture = picture.texture.clone();
                    let element = Element::image(CURSOR_KEY, shape as u64, rect, texture);
                    out.push((element, None));
                }
            }
            Cursor::Surface { surface, .. } => self.push_tree(surface, rect.origin(), out),
        }
    }

    /// The cursor by itself, as if the output were as large as its picture
    /// and showed nothing else, and the size of that picture.
    pub fn cursor_alone(&self) -> Option<(Vec<Element>, Size)> {
        let (rect, _) = self.cursor_rect()?;
        let mut out: Scene = Vec::new();
        self.push_cursor(&mut out);
        let moved = |(element, _): (Element, _)| element.moved(-rect.x, -rect.y);
        Some((out.into_iter().map(moved).collect(), rect.size()))
    }

    /// Everything on the outputs that can be seen, back to front, and the
    /// surfaces among it. What is completely covered by something opaque
    /// is left out of both.
    pub fn scene(&self) -> (Vec<Element>, Vec<WlSurface>) {
        let (mut elements, mut shown) = (Vec::new(), Vec::new());
        for (element, surface) in self.build_scene(true) {
            shown.extend(surface);
            elements.push(element);
        }
        (elements, shown)
    }

    /// What an output shows without the cursor, for those that record
    /// the output and draw the cursor themselves.
    pub fn scene_without_cursor(&self, output: OutputId) -> Vec<Element> {
        self.output_frame(&self.build_scene(false), output).0
    }

    /// The scene in the space all outputs share, back to front, each
    /// element with the surface it shows if it shows one. What is
    /// completely covered by something opaque is left out.
    pub fn build_scene(&self, cursor: bool) -> Scene {
        if self.screen_dark() {
            // Where a screen cannot be turned off, it is black.
            let black = |output: &Output| {
                let key = DARK_KEY | u64::from(output.id.0) << 8;
                (
                    Element::solid(key, output.rect(), [0.0, 0.0, 0.0, 1.0], 0.0),
                    None,
                )
            };
            return self.outputs.iter().map(black).collect();
        }
        let mut out: Scene = Vec::new();
        // Where an overview lays windows out is the same for every one
        // of them drawn.
        self.overviews.keep_laid(true);
        for item in self.stack() {
            self.draw(&item, &mut out);
        }
        self.overviews.keep_laid(false);
        if cursor {
            self.push_cursor(&mut out);
        }
        damage::cull(out)
    }
}

/// Takes the rectangles behind which a surface has everything blurred
/// together into panes of glass, each the rectangle that is blurred and
/// the parts of it that show. Rectangles near enough for what is blurred
/// behind one to lie behind the other are of one pane, so that it is
/// blurred once for both; too many panes are one as well.
fn panes(parts: Vec<Rect>) -> Vec<(Rect, Vec<Rect>)> {
    let reach = backdrop_reach(SURFACE_BLUR);
    let zone = |all: Rect| all.outset(reach, reach, reach, reach);
    let mut panes: Vec<(Rect, Vec<Rect>)> = Vec::new();
    for part in parts {
        let mut pane = (part, vec![part]);
        // What it is near joins it, and then what the two are near.
        let near = |pane: &(Rect, Vec<Rect>), other: &(Rect, Vec<Rect>)| {
            zone(pane.0).intersect(zone(other.0)).is_some()
        };
        while let Some(index) = panes.iter().position(|other| near(&pane, other)) {
            let (all, parts) = panes.swap_remove(index);
            pane.0 = damage::bounding(&[pane.0, all]);
            pane.1.extend(parts);
        }
        panes.push(pane);
    }
    if panes.len() > SURFACE_BLURS {
        let parts: Vec<Rect> = panes.into_iter().flat_map(|(_, parts)| parts).collect();
        panes = vec![(damage::bounding(&parts), parts)];
    }
    panes
}
