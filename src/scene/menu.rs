//! Menus: lists of things to choose from, which open where they are asked
//! for and close when something is chosen or the user turns away. The
//! menu of a window is the one there is.
//!
//! A menu is drawn by the compositor itself, of what the scene is made
//! of anyway: boxes in the colours of the theme and its words as labels,
//! which are lines of text set with cosmic-text. It looks as the menus
//! oriel-desk draws do, in the manner of macOS: nearly opaque, with a
//! fine rim, and the entry the pointer is on filled with the accent from
//! edge to edge. An entry may have a symbol before what it says, in the
//! column where the mark of one that is switched on goes, and after it a
//! few pale words, which are for the keys that do the same. The symbols
//! and the signs of entries that open menus come from the icon font
//! ([`crate::symbol`]), and from nothing else; the mark is a dot.
//!
//! An entry may open a menu of its own beside it, and that one again.
//! While a menu is open it has the pointer and the keyboard: nothing
//! under it is reached, though a button held on a surface when it
//! opened still comes up there. What a choice means is not known here:
//! the entry, or that the menu went without one, is told back to the
//! window's menu ([`crate::menus`]), which does it.

use super::coming::{Depth, Subject};
use super::label::{Label, LabelKey};
use super::{Scene, UI_KEYS};
use protocols::wlr_layer_shell_v1::ZwlrLayerSurfaceV1;

use crate::geometry::{Point, Rect, Size};
use crate::protocol::output::OutputId;
use crate::render::Element;
use crate::state::State;
use crate::symbol::Symbol;
use crate::wm::{Mode, WindowId};

/// How high an entry is, and a line between entries with the room on
/// either side of it.
const ROW: i32 = 22;
const LINE: i32 = 11;
/// The room above and below the entries of a menu; they reach from one
/// side of it to the other.
const PADDING: i32 = 5;
/// Where the column of marks and symbols is, left of what an entry says,
/// and how wide; then the room between it and the words.
const MARK_X: i32 = 6;
const MARK: i32 = 16;
const LEFT: i32 = MARK_X + MARK + GAP;
const GAP: i32 = 4;
/// The room right of what an entry says, and where the pale words after
/// it end.
const RIGHT: i32 = 22;
const END: i32 = 14;
/// The sign that an entry opens a menu: how large, and how far from the
/// right edge.
const ARROW: i32 = 12;
const ARROW_X: i32 = 8;
/// How large symbols are, the dot that marks an entry switched on, and
/// what entries say.
const ICON: i32 = 16;
const DOT: i32 = 6;
const TEXT: u32 = 14;
/// The room between what an entry says and the pale words after it.
const HINT_GAP: i32 = 24;
/// No menu is narrower or wider than this.
const WIDTH: (i32, i32) = (180, 420);
const CORNER: f32 = 5.0;
/// What an entry the pointer is on says is drawn in this, on the accent.
const LIT: [u8; 3] = [255, 255, 255];
/// Menus within menus are told apart by this many keys each.
const LEVEL_KEYS: u64 = 1 << 12;
const MENU_KEYS: u64 = UI_KEYS | (1 << 24);

/// A mark left of an entry that is switched on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    None,
    Radio,
}

/// One thing to choose, or a line between such.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// What whoever opened the menu knows it by.
    pub id: i32,
    pub label: String,
    /// One that is not cannot be chosen, and says so by being pale.
    pub enabled: bool,
    pub separator: bool,
    pub mark: Mark,
    /// The symbol before what it says.
    pub icon: Option<Symbol>,
    /// A few words after what it says, paler: the keys that do the same.
    pub hint: String,
    /// The entries of the menu it opens, if it opens one.
    pub children: Vec<Item>,
}

impl Item {
    pub fn new(id: i32, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            enabled: true,
            separator: false,
            mark: Mark::None,
            icon: None,
            hint: String::new(),
            children: Vec::new(),
        }
    }

    /// With a symbol before what it says.
    pub fn icon(mut self, icon: Symbol) -> Self {
        self.icon = Some(icon);
        self
    }

    /// With a few pale words after what it says.
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    /// With a mark that it is switched on.
    pub fn marked(mut self, mark: Mark) -> Self {
        self.mark = mark;
        self
    }

    /// Opening a menu of these entries. One that would open an empty
    /// menu cannot be chosen.
    pub fn opening(mut self, children: Vec<Item>) -> Self {
        self.enabled &= !children.is_empty();
        self.children = children;
        self
    }

    /// A line between entries.
    pub fn separator() -> Self {
        Self {
            separator: true,
            enabled: false,
            ..Self::new(0, "")
        }
    }

    /// An entry that only says something.
    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    /// Whether it is something to choose or to open.
    pub fn usable(&self) -> bool {
        self.enabled && !self.separator
    }
}

/// The menu that is open.
pub struct Menu {
    /// The window it is the menu of: what is chosen is done to it.
    pub window: WindowId,
    items: Vec<Item>,
    /// Where it was asked for.
    anchor: Point,
    /// The entries whose menus are open, outermost first: each an entry
    /// of the menu the one before opened.
    path: Vec<usize>,
    /// The entry the pointer or the keys are on: how deep, and which.
    at: Option<(usize, usize)>,
    /// A button went down on it and is not up yet.
    pressed: bool,
    /// The fullscreen window in front on its screen when it opened, if
    /// one was: another one coming there puts the menu away.
    under: Option<WindowId>,
    /// The part of the desktop that had the keyboard for as long as it
    /// shows when it opened, if one had: another one taking it puts the
    /// menu away.
    keys: Option<ZwlrLayerSurfaceV1>,
}

impl Menu {
    pub fn new(window: WindowId, items: Vec<Item>, anchor: Point) -> Self {
        Self {
            window,
            items,
            anchor,
            path: Vec::new(),
            at: None,
            pressed: false,
            under: None,
            keys: None,
        }
    }

    /// The entries of the menu so deep in, 0 being the menu itself.
    fn level(&self, depth: usize) -> Option<&[Item]> {
        let mut items = &self.items[..];
        for &index in self.path.get(..depth)? {
            items = &items.get(index)?.children;
        }
        Some(items)
    }

    fn item(&self, (depth, index): (usize, usize)) -> Option<&Item> {
        self.level(depth)?.get(index)
    }

    /// Puts the pointer or the keys on an entry, or on none. An entry
    /// that opens a menu opens it, and every menu further in than the
    /// entry closes.
    fn point_at(&mut self, at: Option<(usize, usize)>) {
        self.at = at;
        let Some((depth, index)) = at else {
            return;
        };
        self.path.truncate(depth);
        if self
            .item((depth, index))
            .is_some_and(|item| item.usable() && !item.children.is_empty())
        {
            self.path.push(index);
        }
    }

    /// Goes into the menu that the entry the keys are on opens, onto its
    /// first entry. Returns whether the entry opens one.
    fn enter(&mut self) -> bool {
        let opens = |item: &Item| item.usable() && !item.children.is_empty();
        let Some(at) = self.at.filter(|at| self.item(*at).is_some_and(opens)) else {
            return false;
        };
        self.point_at(Some(at));
        self.at = None;
        let first = self.step(false);
        self.point_at(first.or(Some(at)));
        true
    }

    /// The entry a step up or down from where the keys are, among those
    /// that can be chosen; around the end to the other.
    fn step(&self, back: bool) -> Option<(usize, usize)> {
        // Without a place yet, the keys start in the innermost menu.
        let (depth, from) = match self.at {
            Some((depth, index)) => (depth, Some(index)),
            None => (self.path.len(), None),
        };
        let items = self.level(depth)?;
        let count = items.len() as i32;
        let start = match (from, back) {
            (Some(index), _) => index as i32,
            (None, false) => -1,
            (None, true) => count,
        };
        let step = if back { -1 } else { 1 };
        let steps = (1..=count).map(|n| (start + n * step).rem_euclid(count.max(1)) as usize);
        let found = steps.into_iter().find(|&index| items[index].usable())?;
        Some((depth, found))
    }
}

/// A menu as it is laid out: where it is, and where each of its entries
/// is, by its number.
struct Laid {
    rect: Rect,
    rows: Vec<(usize, Rect)>,
}

/// What a key does to a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey {
    Up,
    Down,
    /// Into the menu an entry opens, and back out of it.
    In,
    Out,
    Choose,
    Close,
}

impl State {
    /// Opens a menu, in place of the one that is open if one is. One
    /// without anything to choose is not opened.
    pub fn open_menu(&mut self, mut menu: Menu) {
        self.dismiss_tip();
        menu.under = self.fullscreen_in_front(self.wm.screen_at(menu.anchor).id);
        menu.keys = self.layer_holding_keys().cloned();
        // One that takes the place of another is there at once.
        let old = self.menu.take();
        let fresh = old.is_none();
        self.menu = menu.items.iter().any(Item::usable).then_some(menu);
        if fresh && self.menu.is_some() {
            self.comes(Subject::Menu, self.chosen.menu);
        }
        if let Some(old) = old {
            self.menu_closed(old.window, None);
        }
        // The surface under the pointer no longer has it, unless a
        // button held on it is yet to come up there.
        self.update_pointer_focus(self.time_ms());
    }

    /// Closes the menu, if one is open, without anything chosen.
    pub fn close_menu(&mut self) {
        self.end_menu(None);
    }

    /// Closes the menu if a window has come to fill the screen it is on
    /// since it opened, or a part of the desktop to have the keyboard for
    /// as long as it shows, or the window it is the menu of is gone or no
    /// longer shows, as when its screen turns to another workspace, or
    /// the overview of its screen is open: a game or a film that comes up
    /// is not to be covered by it, and neither it nor what the user
    /// chooses a piece of the screen with, a launcher or a question is to
    /// have its first click and keys taken by it; in the overview the
    /// window is not where the menu points to, and has no keyboard.
    pub fn check_menu(&mut self) {
        let Some(menu) = &self.menu else {
            return;
        };
        let gone = !self.wm.visible().any(|window| window.id == menu.window);
        let screen = self.wm.screen_at(menu.anchor).id;
        let full = self.fullscreen_in_front(screen);
        let keys = self.layer_holding_keys();
        let came_keys = keys.is_some() && keys != menu.keys.as_ref();
        let overview = self.overview_open(screen);
        if gone || (full.is_some() && full != menu.under) || came_keys || overview {
            self.close_menu();
        }
    }

    /// The window in front on a screen, if it fills it.
    pub(crate) fn fullscreen_in_front(&self, screen: OutputId) -> Option<WindowId> {
        let front = self.wm.front(screen)?;
        self.wm
            .get(front)
            .filter(|window| window.mode == Mode::Fullscreen)
            .map(|window| window.id)
    }

    /// The menu goes, in the effect menus have, and what was chosen in
    /// it is done to its window.
    fn end_menu(&mut self, chosen: Option<i32>) {
        let (parts, frame) = self.menu_parts();
        let Some(menu) = self.menu.take() else {
            return;
        };
        let effect = self.chosen.menu;
        self.goes(Subject::Menu, parts, frame, effect, Depth::Overlay);
        // What is under the pointer has it again.
        if self.seat.buttons == 0 {
            self.update_pointer_focus(self.time_ms());
        }
        self.menu_closed(menu.window, chosen);
    }

    /// The colour of what an entry says, and of its symbols: pale when
    /// it cannot be chosen, and on the accent when the pointer is on it.
    fn menu_ink(&self, item: &Item, lit: bool) -> [u8; 3] {
        match (item.enabled, lit) {
            (false, _) => self.theme.text_faint.0,
            (true, true) => LIT,
            (true, false) => self.theme.text.0,
        }
    }

    /// What an entry says, as the label it is drawn with.
    fn menu_label(&self, item: &Item, lit: bool) -> LabelKey {
        let max = WIDTH.1 - LEFT - RIGHT;
        LabelKey::new(item.label.as_str(), self.menu_ink(item, lit), max).size(TEXT)
    }

    /// The pale words after what an entry says, as the label they are
    /// drawn with.
    fn menu_hint(&self, item: &Item, lit: bool) -> LabelKey {
        let color = match lit {
            true => LIT,
            false => self.theme.text_faint.0,
        };
        LabelKey::new(item.hint.as_str(), color, 0).size(TEXT)
    }

    /// The room right of what an entry says: the pale words after it and
    /// the sign that it opens a menu, as far as it has them.
    fn menu_tail(&self, item: &Item) -> i32 {
        let sign = match item.children.is_empty() {
            true => 0,
            false => ARROW_X + ARROW + GAP,
        };
        if item.hint.is_empty() {
            return if sign > 0 { sign } else { RIGHT };
        }
        let hint = self.label(&self.menu_hint(item, false));
        let hint = hint.map_or(0, |label| label.size.w);
        HINT_GAP + hint + if sign > 0 { sign } else { END }
    }

    /// Where the open menus and their entries are, outermost first. A
    /// menu is as wide as its widest entry needs; one that would not fit
    /// on the output where it was asked for goes where it does fit.
    fn menu_layout(&self) -> Vec<Laid> {
        let Some(menu) = &self.menu else {
            return Vec::new();
        };
        let output = self.wm.screen_at(menu.anchor).rect;
        let mut laid: Vec<Laid> = Vec::new();
        for depth in 0..=menu.path.len() {
            let Some(items) = menu.level(depth) else {
                break;
            };
            // As wide as what its widest entry says, with the pale words
            // after it, which are known once they were drawn; those are
            // room on top of what a menu may be wide.
            let said = |item: &Item| {
                let label = self.label(&self.menu_label(item, false));
                label.map_or(0, |label| label.size.w)
            };
            let tails = items.iter().map(|item| self.menu_tail(item));
            let widest = items
                .iter()
                .zip(tails.clone())
                .map(|(item, tail)| LEFT + said(item) + tail)
                .max()
                .unwrap_or(0);
            let beside = tails.max().unwrap_or(0) - RIGHT;
            let width = widest.clamp(WIDTH.0, WIDTH.1 + beside.max(0));
            let rows: i32 = items
                .iter()
                .map(|item| if item.separator { LINE } else { ROW })
                .sum();
            let size = Size::new(width, rows + 2 * PADDING);
            let origin = match laid.last() {
                // The first one below and right of where it was asked
                // for, or above when there is no room below.
                None => {
                    let below = menu.anchor.y + size.h <= output.bottom();
                    let y = if below {
                        menu.anchor.y
                    } else {
                        menu.anchor.y - size.h
                    };
                    Point::new(menu.anchor.x, y)
                }
                // One an entry opens beside that entry, on the other
                // side when there is no room on this one.
                Some(parent) => {
                    let entry = parent.rows[menu.path[depth - 1]].1;
                    let right = parent.rect.right();
                    let fits = right + size.w <= output.right();
                    let x = if fits { right } else { parent.rect.x - size.w };
                    Point::new(x, entry.y - PADDING)
                }
            };
            let x = origin
                .x
                .clamp(output.x, (output.right() - size.w).max(output.x));
            let y = origin
                .y
                .clamp(output.y, (output.bottom() - size.h).max(output.y));
            let rect = Rect::new(x, y, size.w, size.h);
            let mut top = rect.y + PADDING;
            let rows = items.iter().enumerate().map(|(index, item)| {
                let height = if item.separator { LINE } else { ROW };
                let row = Rect::new(rect.x, top, width, height);
                top += height;
                (index, row)
            });
            laid.push(Laid {
                rect,
                rows: rows.collect(),
            });
        }
        laid
    }

    /// The entry at a point, in the innermost menu that is there, and
    /// whether the point is on a menu at all.
    fn menu_at(&self, point: Point) -> (Option<(usize, usize)>, bool) {
        let laid = self.menu_layout();
        let on = |laid: &(usize, &Laid)| laid.1.rect.contains(point.x, point.y);
        let Some((depth, laid)) = laid.iter().enumerate().rev().find(on) else {
            return (None, false);
        };
        let row = laid
            .rows
            .iter()
            .find(|(_, row)| row.contains(point.x, point.y));
        (row.map(|(index, _)| (depth, *index)), true)
    }

    /// The pointer moved while a menu is open. Returns whether one is,
    /// which is whether the pointer is the menu's.
    pub fn menu_motion(&mut self) -> bool {
        if self.menu.is_none() {
            return false;
        }
        let (at, _) = self.menu_at(self.seat.pointer_point());
        let usable = |menu: &Menu| at.filter(|at| menu.item(*at).is_some_and(Item::usable));
        if let Some(menu) = &mut self.menu {
            // Off the entries, the menus that are open stay open.
            let at = usable(menu);
            if at.is_some() || menu.at.is_some_and(|(depth, _)| depth >= menu.path.len()) {
                menu.point_at(at);
            }
        }
        true
    }

    /// A button went down or up while a menu is open. Down anywhere else
    /// closes the menu; up on an entry it went down on chooses it. The
    /// button that opened the menu coming up means nothing. Returns
    /// whether a menu is open, which is whether the button was its.
    pub fn menu_button(&mut self, pressed: bool) -> bool {
        if self.menu.is_none() {
            return false;
        }
        let (at, on_menu) = self.menu_at(self.seat.pointer_point());
        let Some(menu) = &mut self.menu else {
            return false;
        };
        match (pressed, on_menu) {
            (true, true) => menu.pressed = true,
            (true, false) => self.close_menu(),
            (false, _) if std::mem::take(&mut menu.pressed) => {
                if let Some(at) = at {
                    self.choose_in_menu(at);
                }
            }
            (false, _) => {}
        }
        true
    }

    /// A key that means something to a menu went down while one is open.
    pub fn menu_key(&mut self, key: MenuKey) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        match key {
            MenuKey::Close => self.close_menu(),
            MenuKey::Up | MenuKey::Down => {
                let at = menu.step(key == MenuKey::Up);
                if at.is_some() {
                    menu.point_at(at);
                }
            }
            MenuKey::In => drop(menu.enter()),
            MenuKey::Out => {
                let depth = menu.at.map_or(menu.path.len(), |(depth, _)| depth);
                if let Some(depth) = depth.checked_sub(1) {
                    let index = menu.path[depth];
                    menu.path.truncate(depth);
                    menu.at = Some((depth, index));
                }
            }
            // An entry that opens a menu is chosen by going into it.
            MenuKey::Choose => {
                if let (false, Some(at)) = (menu.enter(), menu.at) {
                    self.choose_in_menu(at);
                }
            }
        }
    }

    /// An entry was chosen: one that opens a menu has it open, any
    /// other closes the menu and is told to whoever the menu is for.
    fn choose_in_menu(&mut self, at: (usize, usize)) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        let Some(item) = menu.item(at).filter(|item| item.usable()) else {
            return;
        };
        if !item.children.is_empty() {
            menu.point_at(Some(at));
            return;
        }
        let id = item.id;
        self.end_menu(Some(id));
    }

    /// The open menus, over everything but the cursor, in the effect
    /// they came in while that lasts.
    pub(super) fn push_menu(&self, out: &mut Scene) {
        let (parts, frame) = self.menu_parts();
        let effect = self.coming(Subject::Menu, frame);
        out.extend(parts.into_iter().map(|part| match effect {
            Some(effect) => (part.with_effect(effect), None),
            None => (part, None),
        }));
    }

    /// What the open menus are drawn of, back to front, and where the
    /// first of them is: what an effect on all of them is about.
    fn menu_parts(&self) -> (Vec<Element>, Rect) {
        let Some(menu) = &self.menu else {
            return (Vec::new(), Rect::default());
        };
        let theme = &self.theme;
        let layout = self.menu_layout();
        let frame = layout.first().map_or(Rect::default(), |laid| laid.rect);
        let mut parts = Vec::new();
        let overlay = theme.overlay();
        let (shadow, rim, rule) = match theme.dark {
            true => (0.45, 0.12, 0.12),
            false => (0.28, 0.14, 0.1),
        };
        for (depth, laid) in layout.iter().enumerate() {
            let key = MENU_KEYS | (depth as u64 * LEVEL_KEYS);
            let lowered = laid.rect.translate(0, 6);
            let shadow = [0.0, 0.0, 0.0, shadow];
            parts.push(Element::shadow(key, lowered, shadow, CORNER, 20));
            let surface = theme.surface.alpha(0.97);
            parts.push(Element::solid(key | 2, laid.rect, surface, CORNER));
            let items = menu.level(depth).unwrap_or_default();
            for (index, row) in &laid.rows {
                let item = &items[*index];
                // Eight keys to an entry: what is behind it, what it
                // says, its mark, its sign, its symbol and the pale
                // words after it.
                let key = key | ((*index as u64 + 1) << 3);
                if item.separator {
                    let line = Rect::new(row.x, row.y + row.h / 2, row.w, 1);
                    parts.push(Element::solid(key, line, overlay.alpha(rule), 0.0));
                    continue;
                }
                // The entry the pointer is on, and the ones that led to
                // the menus that are open.
                let open = menu.path.get(depth) == Some(index);
                let lit = item.usable() && (menu.at == Some((depth, *index)) || open);
                if lit {
                    parts.push(Element::solid(key, *row, theme.accent.alpha(1.0), 0.0));
                }
                let centred = |size: Size| row.y + (row.h - size.h) / 2;
                let image = |part: u64, x: i32, label: Option<Label>| {
                    let label = label?;
                    let rect = Rect::from_parts(Point::new(x, centred(label.size)), label.size);
                    Some(Element::image(key | part, label.id, rect, label.texture))
                };
                let said = self.label(&self.menu_label(item, lit));
                parts.extend(image(1, row.x + LEFT, said));
                // The column of marks: the dot of one switched on, or
                // else its symbol.
                let ink = self.menu_ink(item, lit);
                if item.mark == Mark::Radio {
                    let at = (MARK - DOT) / 2;
                    let dot = Rect::new(row.x + MARK_X + at, row.y + (row.h - DOT) / 2, DOT, DOT);
                    // As bright as the words of one that can be chosen.
                    let ink = if lit { LIT } else { theme.text.0 };
                    let color = crate::theme::Rgb(ink).alpha(1.0);
                    parts.push(Element::solid(key | 2, dot, color, DOT as f32 / 2.0));
                } else if let Some(symbol) = item.icon {
                    let label = self.label(&LabelKey::symbol(symbol, ICON as u32, ink));
                    let x = |w: i32| row.x + MARK_X + (MARK - w) / 2;
                    let x = label.as_ref().map_or(0, |label| x(label.size.w));
                    parts.extend(image(4, x, label));
                }
                let opens = !item.children.is_empty();
                if !item.hint.is_empty() {
                    // Against the right edge, left of the sign if any.
                    let end = match opens {
                        true => ARROW_X + ARROW + GAP,
                        false => END,
                    };
                    let label = self.label(&self.menu_hint(item, lit));
                    let w = label.as_ref().map_or(0, |label| label.size.w);
                    parts.extend(image(5, row.right() - end - w, label));
                }
                if opens {
                    let sign = LabelKey::symbol(Symbol::ChevronRight, ARROW as u32, ink);
                    let label = self.label(&sign);
                    let w = label.as_ref().map_or(0, |label| label.size.w);
                    parts.extend(image(3, row.right() - ARROW_X - w, label));
                }
            }
            // The rim, over the entries that reach to it.
            parts.push(Element::ring(
                key | 3,
                laid.rect,
                overlay.alpha(rim),
                CORNER,
                1.0,
            ));
        }
        (parts, frame)
    }
}
