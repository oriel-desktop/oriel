//! The overview: the workspace a screen shows drawn back into its card,
//! as when it turns, and further, its windows laid out side by side in
//! it so that none covers another, as are those of the workspaces on
//! either side in theirs. A click on a window gives it the focus and
//! goes back to the desktop, as does a click anywhere else, or Escape,
//! without it; a click beside the card in the middle, the wheel and the
//! arrows turn to the workspace beside.
//!
//! A modal dialog is not a window of its own there: it is laid out
//! together with what it is for, as one, where it is on that window, and
//! picked up, carried and closed with it. Only the window it is for has
//! a title and a button that closes it; a click on either gives the
//! focus to the dialog, as it does on the desktop.
//!
//! A window is dragged out of where it is laid out once the pointer has
//! gone a little way with the button held on it, and one dragged on the
//! desktop when the overview opens is taken into it: either way it is
//! drawn as small as it was laid out, by the point it was taken by. Over
//! the overview a window is only carried from one workspace to another,
//! and keeps its place and size on the screen as they were: it neither
//! moves with the pointer, as on the desktop, nor snaps to an edge. Let
//! go of beside the card in the middle, it goes to the workspace that
//! way; anywhere else, it stays on the one the screen shows; and held
//! there for a moment, the row turns that way, taking it along.
//!
//! While it is open, none of the windows has the keyboard: what is typed
//! goes to a part of the desktop in front of it that takes it, or to
//! nobody, and the window that had it gets it back as the overview goes.
//!
//! How far along it is is one number, its depth: 0 is the desktop, 1
//! the workspace drawn back into its card, 2 the windows laid out. Three
//! fingers pushed up far enough on a touchpad take it there
//! ([`crate::input`]), holding it wherever they are, down as well as
//! up; let go of, it springs to 2 or back to 0 from where it was and as
//! fast as it was going, and fingers that come down again take it from
//! where it has got to. So it never jumps, whatever it is in the middle
//! of.
//!
//! Going back to the desktop, the two steps are not one after the other:
//! the windows go back to their places while the screen comes forward,
//! each on a spring of its own, so that both slow down as they get
//! there and neither stops short for the other to begin.
//!
//! Like turning to a workspace, this exists only in what is drawn:
//! windows keep their places and sizes, and their clients are told
//! nothing of it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::Scene;
use super::animation::{blend, ease_in_out, ease_out, map_rect};
use super::label::LabelKey;
use super::transition::{USUAL, progress};
use super::turn::{GAP, LENGTH, Look, ZOOM, ZOOMING, stretched, unstretched};
use crate::backend::Scroll;
use crate::geometry::{Point, Rect};
use crate::input::{BUTTON_LEFT, Grab, Hit};
use crate::render::Element;
use crate::state::State;
use crate::symbol::Symbol;
use crate::wm::{Place, Screen, ScreenId, Window, WindowId};

/// How far in from the edges of a card windows are laid out, and how
/// far apart, as the screen measures them before the card is made
/// small.
const PADDING: i32 = 48;
const SPACE: i32 = 32;
/// How far apart rows are, which leaves room for the titles below them.
const ROWS_APART: i32 = 72;
/// How large the button that closes a window is, which has its middle
/// on the window's top right corner, and how large the cross on it.
const CLOSE: i32 = 28;
const CLOSE_SYMBOL: u32 = 14;
/// How many columns a card lays out windows in at most, and how tall a
/// row has to be at least, as the screen measures it before the card is
/// made small: so a card lays out as many windows as fill four columns
/// of as many rows as its height has room for, those in front, and the
/// others are not shown.
const COLUMNS: usize = 4;
const ROW_HEIGHT: i32 = 200;
/// How far below a window its title is, and how much room there is
/// around the words on it, across and up and down.
const TITLE_GAP: i32 = 10;
const TITLE_PAD: (i32, i32) = (10, 4);
/// The titles and the close buttons, with the number of the window from
/// bit 4 on and which of them below that.
const MARK_KEYS: u64 = 1 << 59;
/// How stiff the spring is that takes the depth where it goes once let
/// go of, when windows glide as long as is usual: it is critically
/// damped, and gets there in about a third of a second.
const STIFFNESS: f64 = 20.0;
/// Near enough to where it goes, and slow enough, to be there, which is
/// then where it is: no more than a pixel or two away.
const THERE: f64 = 0.004;
/// How far ahead the depth is looked at, in seconds of how fast it was
/// going, to choose where it springs to when let go of.
const AHEAD: f64 = 0.12;
/// How fast it may be going at most, in depth a second, as far as the
/// spring is concerned: a flick is not a throw.
const FASTEST: f64 = 12.0;
/// How long the row of cards takes to slide its card back to the middle
/// once fingers no longer hold it sideways, or to another workspace.
const SLIDE: Duration = Duration::from_millis(360);
/// How long a window takes to go where the overview lays it out anew.
const RESLOT: Duration = Duration::from_millis(300);
/// How far along fingers scrolling sideways have to pull the row of
/// cards, in cards, to turn to the workspace beside when they let go.
const TURN: f64 = 0.25;
/// How far the pointer has to go with the button held on a window in an
/// overview for the window to be picked up rather than clicked: a
/// little, for a hand that moves as it clicks not to drag.
const PICK_UP: i32 = 12;
/// How long a window carried over an overview has to be held beside the
/// card in the middle for the row to turn that way.
const DWELL: Duration = Duration::from_millis(500);
/// The overview of a screen, from when it begins until it is gone.
struct Overview {
    /// The depth when it was last held or let go of, and how fast it was
    /// going then, in depth a second.
    from: f64,
    speed: f64,
    since: Instant,
    /// Where it springs to, 2 or 0; none while fingers hold it at `from`.
    to: Option<f64>,
    /// How far the screen was drawn back when this began, and since when:
    /// it draws back the rest of the way by itself, as when it turns,
    /// whatever the depth says.
    zoomed: f64,
    begun: Instant,
    /// How many cards right of its place the card of the workspace it
    /// shows was, and since when it slides back.
    offset: f64,
    moved: Instant,
    /// How far fingers scrolling sideways have pulled its row of cards,
    /// in cards right of its place, which is not where it is drawn past
    /// either end ([`stretched`]), how fast they pulled it, in cards a
    /// second, and when they last did.
    row: Option<(f64, f64, Instant)>,
    /// How much further the windows are on their way to where they are
    /// laid out than the depth says, and the screen as much less drawn
    /// back: as it sets out for the desktop, where both go at once; or
    /// as it was taken from on its way there, since when that wears off.
    aside: f64,
    turned: Instant,
}

/// How far a screen is drawn back at a depth, and how far its windows
/// are laid out: the one, then the other.
fn parts(depth: f64) -> (f64, f64) {
    (depth.clamp(0.0, 1.0), (depth - 1.0).clamp(0.0, 1.0))
}

/// Where a window shown in an overview is laid out: where it was laid
/// out before, where it is now, and since when it goes from the one to
/// the other, as windows come and go and the others make room.
#[derive(Clone, Copy)]
struct Slot {
    from: Rect,
    to: Rect,
    since: Instant,
}

/// The screens that have an overview, where the windows they show are
/// laid out, and what the pointer does with those windows.
#[derive(Default)]
pub struct Overviews {
    screens: HashMap<ScreenId, Overview>,
    slots: HashMap<WindowId, Slot>,
    /// The window the left button went down on in an open overview, and
    /// where: let go of there, it is clicked; dragged far enough, it is
    /// picked up.
    pressed: Option<(WindowId, Point)>,
    /// How large the window carried over an overview is drawn, to its
    /// size, before the card is made small: as large as it is laid out
    /// among the others when it is taken. That stays as it is while it
    /// is carried, for it not to change size as it goes along to other
    /// workspaces.
    lifted: Option<(WindowId, f64)>,
    /// Which way from the card in the middle the window carried over an
    /// overview is held, -1 left and 1 right, and since when.
    held: Option<(i32, Instant)>,
    /// Where the windows of each place are laid out, worked out once
    /// for the whole of a scene while it is built, rather than again for
    /// every window drawn: there is none while no scene is built, as
    /// the windows may be laid out otherwise by the next one.
    laid: RefCell<Option<KeptLaid>>,
}

/// Where the windows of each place on each screen are laid out.
type KeptLaid = HashMap<(ScreenId, Place), Rc<Laid>>;

/// Where the windows of a place are laid out in an overview, before the
/// card is made small, each with its modal dialogs, and how much of the
/// screen each of those groups takes where it is.
struct Laid {
    slots: Vec<(WindowId, Rect)>,
    groups: HashMap<WindowId, Rect>,
}

impl Overviews {
    /// Keeps where windows are laid out from now on, while a scene is
    /// built, or forgets it and keeps it no longer, once it is.
    pub(super) fn keep_laid(&self, keep: bool) {
        *self.laid.borrow_mut() = keep.then(HashMap::new);
    }

    /// Where the windows of a place on a screen are laid out, if that is
    /// kept already.
    fn kept(&self, key: (ScreenId, Place)) -> Option<Rc<Laid>> {
        self.laid.borrow().as_ref()?.get(&key).cloned()
    }
}

/// Where a critically damped spring is that set out `gap` from where it
/// goes, at `speed`, by `time` later, and how fast it is going then.
fn spring(gap: f64, speed: f64, time: f64) -> (f64, f64) {
    let push = speed + STIFFNESS * gap;
    let left = (-STIFFNESS * time).exp();
    (
        (gap + push * time) * left,
        (speed - STIFFNESS * push * time) * left,
    )
}

/// Where the button that closes a window is, on where the overview
/// draws the window.
fn close_button(tile: Rect) -> Rect {
    Rect::new(tile.right() - CLOSE / 2, tile.y - CLOSE / 2, CLOSE, CLOSE)
}

/// How many rows of windows an area has room for, each as tall as a row
/// has to be at least.
fn rows_in(area: Rect) -> usize {
    ((area.h + ROWS_APART) / (ROW_HEIGHT + ROWS_APART)).max(1) as usize
}

/// Windows of one size and another laid out in rows in an area, none on
/// another and none larger than it is, in rows from the top down and
/// left to right in each row as they were, so that they move as little
/// as can be. The rows are as many as makes them largest, but no more
/// than the area has room for.
pub fn lay_out(area: Rect, windows: &[(WindowId, Rect)]) -> Vec<(WindowId, Rect)> {
    let count = windows.len();
    if count == 0 || area.w <= 0 || area.h <= 0 {
        return Vec::new();
    }
    // Each cell of a grid of so many rows: how large it is.
    let cell = |rows: usize| {
        let columns = count.div_ceil(rows) as i32;
        let rows = rows as i32;
        let w = (area.w - SPACE * (columns - 1)) / columns;
        let h = (area.h - ROWS_APART * (rows - 1)) / rows;
        (w.max(1), h.max(1))
    };
    let fit = |rect: Rect, (w, h): (i32, i32)| {
        let by = f64::from(w) / f64::from(rect.w.max(1));
        by.min(f64::from(h) / f64::from(rect.h.max(1))).min(1.0)
    };
    // How large the smallest of them is drawn, for so many rows.
    let smallest = |rows: usize| {
        let cell = cell(rows);
        windows
            .iter()
            .map(|&(_, rect)| fit(rect, cell))
            .fold(f64::MAX, f64::min)
    };
    // No more columns than there are to be, nor rows.
    let fewest = count.div_ceil(COLUMNS);
    let rows = (fewest..=count.min(rows_in(area)).max(fewest))
        .max_by(|&a, &b| smallest(a).total_cmp(&smallest(b)).then(b.cmp(&a)))
        .unwrap_or(1);
    let (w, h) = cell(rows);
    let columns = count.div_ceil(rows);
    let middle = |rect: Rect| (rect.y + rect.h / 2, rect.x + rect.w / 2);
    let mut order: Vec<(WindowId, Rect)> = windows.to_vec();
    order.sort_by_key(|&(_, rect)| middle(rect));
    let mut laid = Vec::with_capacity(count);
    // The rows may be fewer than asked for; those there are fill the
    // area from the middle.
    let used = count.div_ceil(columns) as i32;
    let top = area.y + (area.h - used * h - (used - 1) * ROWS_APART) / 2;
    for (row, chunk) in order.chunks_mut(columns).enumerate() {
        chunk.sort_by_key(|&(_, rect)| rect.x + rect.w / 2);
        // A row that is not full is in the middle.
        let n = chunk.len() as i32;
        let left = area.x + (area.w - n * w - (n - 1) * SPACE) / 2;
        for (column, &(id, rect)) in chunk.iter().enumerate() {
            let by = fit(rect, (w, h));
            let (sw, sh) = (
                (f64::from(rect.w) * by).round() as i32,
                (f64::from(rect.h) * by).round() as i32,
            );
            let x = left + column as i32 * (w + SPACE) + (w - sw) / 2;
            let y = top + row as i32 * (h + ROWS_APART) + (h - sh) / 2;
            laid.push((id, Rect::new(x, y, sw, sh)));
        }
    }
    laid
}

impl State {
    /// How many times faster than real time springs move, as long as
    /// windows glide; none when nothing takes any time.
    fn pace(&self) -> Option<f64> {
        let glide = self.clock.glide();
        (!glide.is_zero()).then(|| USUAL.as_secs_f64() / glide.as_secs_f64())
    }

    /// The depth of an overview by the frame being drawn, how fast it is
    /// going in depth a second, and whether it has got where it goes.
    fn depth(&self, overview: &Overview, now: Instant) -> (f64, f64, bool) {
        let Some(to) = overview.to else {
            return (overview.from, overview.speed, false);
        };
        let Some(pace) = self.pace() else {
            return (to, 0.0, true);
        };
        let time = now.saturating_duration_since(overview.since).as_secs_f64() * pace;
        let (gap, speed) = spring(overview.from - to, overview.speed / pace, time);
        // Thrown hard enough, it would go past the desktop or the windows
        // laid out, where there is nothing more to draw: it is there once
        // it gets there.
        let past = if to > 1.0 { gap >= 0.0 } else { gap <= 0.0 };
        if past || gap.abs() < THERE && speed.abs() < THERE * STIFFNESS {
            return (to, 0.0, true);
        }
        (to + gap, speed * pace, false)
    }

    /// How far the screen of an overview is drawn back at a moment, and
    /// how far its windows are laid out. Held, or on its way open, that is
    /// by its depth. On its way back to the desktop each goes there on a
    /// spring of its own from where it was, the one that was moving as
    /// fast as it was: together they are as deep as the depth says, which
    /// springs the same way.
    fn parted(&self, overview: &Overview, now: Instant) -> (f64, f64) {
        let (depth, _, there) = self.depth(overview, now);
        let (zoom, tiled) = if overview.to != Some(0.0) {
            let worn = ease_out(progress(overview.turned, now, self.span(RESLOT)));
            let aside = overview.aside * (1.0 - worn);
            let (zoom, tiled) = parts(depth);
            (zoom - aside, tiled + aside)
        } else if let Some(pace) = self.pace().filter(|_| !there) {
            let time = now.saturating_duration_since(overview.since).as_secs_f64() * pace;
            let speed = overview.speed / pace;
            let (laying, drawing) = match overview.from > 1.0 {
                true => (speed, 0.0),
                false => (0.0, speed),
            };
            let (zoom, tiled) = parts(overview.from);
            (
                spring(zoom - overview.aside, drawing, time).0,
                spring(tiled + overview.aside, laying, time).0,
            )
        } else {
            (0.0, 0.0)
        };
        (zoom.clamp(0.0, 1.0), tiled.clamp(0.0, 1.0))
    }

    /// How a screen that has an overview is drawn by the frame being
    /// drawn, if it has one.
    pub(super) fn overview_look(&self, screen: ScreenId) -> Option<Look> {
        let overview = self.overviews.screens.get(&screen)?;
        let (zoom, tiled) = self.parted(overview, self.clock.now);
        let drawn = self.along(overview.begun, LENGTH) / ZOOMING;
        let drawn = overview.zoomed + (1.0 - overview.zoomed) * ease_in_out(drawn);
        let slid = ease_out(self.along(overview.moved, SLIDE));
        let offset = overview.offset * (1.0 - slid);
        let found = self.wm.screen(screen);
        let ends = found.map_or((0.0, 0.0), |s| self.row_ends(s));
        let look = Look {
            offset: overview
                .row
                .map_or(offset, |(pulled, _, _)| stretched(pulled, ends)),
            zoom: zoom.min(drawn),
            tiled,
            filled: false,
        };
        Some(found.map_or(look, |found| self.filling(found, look)))
    }

    /// The workspaces either side of the one a screen shows, each with
    /// how many cards right of its card it lies, while it has an
    /// overview. A screen other than the primary one shows no workspace,
    /// and has its own card alone.
    pub(super) fn overview_beside(&self, screen: &Screen) -> Option<Vec<(usize, i32)>> {
        self.overviews.screens.get(&screen.id)?;
        let Place::Workspace(shown) = self.wm.shown(screen.id) else {
            return Some(Vec::new());
        };
        let count = self.wm.workspace_count();
        let beside = [(shown.wrapping_sub(1), -1), (shown + 1, 1)];
        Some(beside.into_iter().filter(|&(w, _)| w < count).collect())
    }

    /// Has the overview of a screen, if it has one, slide to the card of
    /// the workspace it shows now from where it is drawn, `way` cards
    /// further along than it was. Returns whether it has one.
    pub(super) fn overview_turns(&mut self, screen: ScreenId, way: f64) -> bool {
        let Some(look) = self.overview_look(screen) else {
            return false;
        };
        let overview = self.overviews.screens.get_mut(&screen).expect("looked at");
        overview.offset = look.offset + way;
        overview.moved = Instant::now();
        overview.row = None;
        true
    }

    /// The windows of a place that are minimized, which show in the
    /// overview too.
    fn minimized_on(&self, place: Place) -> impl Iterator<Item = &Window> + '_ {
        let minimized = self.wm.minimized();
        minimized.filter(move |window| window.place == place)
    }

    /// A window that no modal dialog is, with the modal dialogs for it
    /// (and theirs): what the overview lays out as one.
    fn modal_group<'a>(&'a self, head: &Window) -> impl Iterator<Item = &'a Window> + 'a {
        let (place, head) = (head.place, head.id);
        let all = self.wm.on(place).chain(self.minimized_on(place));
        all.filter(move |window| self.wm.modal_start(window.id) == head)
    }

    /// How much of the screen a window and its modal dialogs take
    /// together, where they are, or where they are drawn.
    fn group_rect(&self, head: &Window, drawn: bool) -> Rect {
        let rect = |window: &Window| match drawn {
            true => self.drawn_at(window.id, window.rect),
            false => window.rect,
        };
        let group = self.modal_group(head);
        group.fold(Rect::default(), |all, window| all.union(rect(window)))
    }

    /// What [`Self::group_rect`] says of every window of a place that no
    /// modal dialog is, all at once: going through the windows once
    /// rather than once for each.
    fn group_rects(&self, place: Place, drawn: bool) -> HashMap<WindowId, Rect> {
        let mut groups: HashMap<WindowId, Rect> = HashMap::new();
        for window in self.wm.on(place).chain(self.minimized_on(place)) {
            let rect = match drawn {
                true => self.drawn_at(window.id, window.rect),
                false => window.rect,
            };
            let group = groups.entry(self.wm.modal_start(window.id)).or_default();
            *group = group.union(rect);
        }
        groups
    }

    /// Where windows are laid out in the overview, on the screen that
    /// shows them, before the card they are on is made small: those that
    /// are minimized among the others, and each with its modal dialogs,
    /// which are not laid out of their own. While a scene is built, that
    /// is worked out once for it.
    fn laid_out(&self, screen: &Screen, place: Place) -> Rc<Laid> {
        let key = (screen.id, place);
        if let Some(laid) = self.overviews.kept(key) {
            return laid;
        }
        let (inner, windows) = self.to_lay_out(screen, place);
        let laid = Rc::new(Laid {
            slots: lay_out(inner, &windows),
            groups: windows.into_iter().collect(),
        });
        if let Some(kept) = self.overviews.laid.borrow_mut().as_mut() {
            kept.insert(key, laid.clone());
        }
        laid
    }

    /// Where on a screen the windows of a place are laid out, before the
    /// card is made small, and which of them are: those in front first,
    /// then those minimized, as many as there is room for, but not the
    /// one being carried.
    fn to_lay_out(&self, screen: &Screen, place: Place) -> (Rect, Vec<(WindowId, Rect)>) {
        let carried = self.carried();
        let area = screen.usable;
        let inner = Rect::new(
            area.x + PADDING,
            area.y + PADDING,
            area.w - 2 * PADDING,
            area.h - 2 * PADDING,
        );
        let groups = self.group_rects(place, false);
        let group = |window: &Window| groups.get(&window.id).copied().unwrap_or_default();
        let shown: Vec<&Window> = self.wm.on(place).collect();
        let windows: Vec<(WindowId, Rect)> = shown
            .into_iter()
            .rev()
            .chain(self.minimized_on(place))
            .filter(|window| Some(window.id) != carried)
            .filter(|window| self.wm.modal_start(window.id) == window.id)
            .take(COLUMNS * rows_in(inner))
            .map(|window| (window.id, group(window)))
            .collect();
        (inner, windows)
    }

    /// The window being moved by the pointer over a screen whose
    /// overview is open, which carries it there rather than moving it,
    /// with the point it is taken by, from its corner, and the screen.
    fn carried_over(&self) -> Option<(WindowId, Point, Screen)> {
        let Grab::Move { window, offset } = self.seat.grab else {
            return None;
        };
        let screen = *self.wm.screen_at(self.seat.pointer_point());
        self.overview_open(screen.id)
            .then_some((window, offset, screen))
    }

    /// Follows the pointer moving a window, when that is over an open
    /// overview: the window is drawn small from then on, and held beside
    /// the card in the middle, it turns the row that way in a while.
    /// Returns whether the overview carries it, which leaves it where it
    /// is on the screen.
    pub(crate) fn carry_over_overview(&mut self) -> bool {
        let Some((window, _, screen)) = self.carried_over() else {
            self.overviews.held = None;
            return false;
        };
        self.lift(window, &screen);
        let point = self.seat.pointer_point();
        let way = self.beside_middle(&screen, point).map(|(_, way)| way);
        self.overviews.held = match (way, self.overviews.held) {
            (Some(way), Some((was, since))) if way == was => Some((way, since)),
            (Some(way), _) => Some((way, Instant::now())),
            (None, _) => None,
        };
        true
    }

    /// Has the window carried over an overview drawn as large as it
    /// would be laid out there among the others, unless it is already.
    fn lift(&mut self, window: WindowId, screen: &Screen) {
        if self
            .overviews
            .lifted
            .is_some_and(|(lifted, _)| lifted == window)
        {
            return;
        }
        let Some(rect) = self
            .wm
            .get(window)
            .map(|found| self.group_rect(found, false))
        else {
            return;
        };
        let (inner, mut windows) = self.to_lay_out(screen, self.wm.shown(screen.id));
        windows.retain(|&(id, _)| id != window);
        windows.push((window, rect));
        let laid = lay_out(inner, &windows);
        let laid = laid.iter().find(|&&(id, _)| id == window);
        let by = laid.map_or(1.0, |(_, laid)| {
            f64::from(laid.w) / f64::from(rect.w.max(1))
        });
        self.overviews.lifted = Some((window, by));
    }

    /// The workspace beside the card in the middle of a screen's open
    /// overview that a point is on that side of, and which way that is,
    /// -1 left and 1 right: the cards beside show only a little at the
    /// edges, so all that is left or right of the middle one counts.
    fn beside_middle(&self, screen: &Screen, point: Point) -> Option<(usize, i32)> {
        let beside = self.overview_beside(screen)?;
        // Where the card is once it has got there.
        let there = Look {
            zoom: 1.0,
            ..Look::default()
        };
        let middle = Self::card(screen, 0.0, there);
        let way = match point.x {
            x if x < middle.x => -1,
            x if x >= middle.right() => 1,
            _ => return None,
        };
        beside.into_iter().find(|&(_, at)| at == way)
    }

    /// When the row of the overview turns, under a window held beside
    /// its middle card, if one is.
    pub fn overview_deadline(&self) -> Option<Instant> {
        self.overviews.held.map(|(_, since)| since + DWELL)
    }

    /// The time has come to turn the row of an overview under the window
    /// held beside its middle card: it turns that way, the window going
    /// along, and held there still, it turns on again in as long.
    pub(crate) fn wake_overview(&mut self, now: Instant) {
        let Some((way, since)) = self.overviews.held else {
            return;
        };
        if now < since + DWELL {
            return;
        }
        self.overviews.held = None;
        let point = self.seat.pointer_point();
        let Some((_, _, screen)) = self.carried_over() else {
            return;
        };
        let Some((workspace, _)) = self
            .beside_middle(&screen, point)
            .filter(|&(_, w)| w == way)
        else {
            return;
        };
        self.show_workspace(workspace);
        if self
            .beside_middle(&screen, point)
            .is_some_and(|(_, w)| w == way)
        {
            self.overviews.held = Some((way, now));
        }
    }

    /// Where the window carried over an overview is drawn there, as large
    /// as it was lifted and with the card made as small as it looks now,
    /// the point it is taken by under the pointer.
    fn carried_tile(&self, window: &Window, offset: Point, screen: &Screen, look: Look) -> Rect {
        let lifted = self.overviews.lifted.filter(|&(id, _)| id == window.id);
        let card = Self::card(screen, 0.0, look);
        let by = lifted.map_or(1.0, |(_, by)| by) * f64::from(card.w)
            / f64::from(Self::whole(screen, look).w.max(1));
        let point = self.seat.pointer_point();
        let scaled = |value: i32| (f64::from(value) * by).round() as i32;
        let rect = window.rect;
        Rect::new(
            point.x - scaled(offset.x),
            point.y - scaled(offset.y),
            scaled(rect.w),
            scaled(rect.h),
        )
    }

    /// Takes what was added to a scene from some place on for the window
    /// being moved, or a modal dialog for it, to where an overview under
    /// the pointer draws it, as far as that has gone. One that is
    /// minimized shows only as far as that, as the others minimized do
    /// there, and nobody is told that it was shown.
    pub(super) fn push_carried(&self, window: &Window, from: usize, out: &mut Scene) {
        let Grab::Move {
            offset,
            window: head,
        } = self.seat.grab
        else {
            return;
        };
        let Some(head) = self.wm.get(head) else {
            return;
        };
        let screen = self.wm.screen_at(self.seat.pointer_point());
        let look = self.overview_look(screen.id);
        let Some(look) = look.filter(|look| look.tiled > 0.0) else {
            if window.minimized {
                out.truncate(from);
            }
            return;
        };
        if window.minimized {
            let shown = look.tiled.min(1.0) as f32;
            for (element, surface) in &mut out[from..] {
                *element = element.clone().faded(element.opacity * shown);
                *surface = None;
            }
        }
        let frame = self.drawn_at(window.id, window.rect);
        let tile = self.carried_tile(head, offset, screen, look);
        let tile = map_rect(window.rect, head.rect, tile);
        let to = blend(frame, tile, look.tiled.min(1.0));
        let by = to.w as f32 / frame.w.max(1) as f32;
        for (element, _) in &mut out[from..] {
            *element = element.clone().mapped(|rect| map_rect(rect, frame, to), by);
        }
    }

    /// Lets go of the window being moved, if it is over an open overview:
    /// beside the card in the middle, it goes to the workspace that way,
    /// as it was; anywhere else, it stays on the one the screen shows.
    /// Either way it goes from where it was drawn to where it is laid out
    /// among the others. Returns whether the overview took it.
    pub(crate) fn drop_in_overview(&mut self) -> bool {
        self.overviews.held = None;
        let carried = self.carried_over().and_then(|(window, offset, screen)| {
            let look = self.overview_look(screen.id)?;
            let found = self.wm.get(window)?;
            let drawn = self.carried_tile(found, offset, &screen, look);
            // With its modal dialogs, as they were carried along.
            let drawn = map_rect(self.group_rect(found, false), found.rect, drawn);
            Some((window, screen, look, drawn))
        });
        self.overviews.lifted = None;
        let Some((window, screen, look, drawn)) = carried else {
            return false;
        };
        let point = self.seat.pointer_point();
        let (place, at) = match self.beside_middle(&screen, point) {
            Some((workspace, way)) => (Place::Workspace(workspace), way),
            None => (self.wm.shown(screen.id), 0),
        };
        let changed = match place {
            Place::Workspace(workspace) => self.wm.move_to_workspace(window, workspace),
            Place::Screen(_) => {
                self.wm.move_to_screen(window, screen.id);
                Vec::new()
            }
        };
        self.refit_windows(changed);
        // From where it was drawn, on the card it went to.
        let card = Self::card(&screen, look.offset + f64::from(at), look);
        let from = map_rect(drawn, card, Self::whole(&screen, look));
        let slot = Slot {
            from,
            to: from,
            since: self.clock.now,
        };
        self.overviews.slots.insert(window, slot);
        true
    }

    /// Takes the window pressed on in an overview to be carried, once
    /// the pointer has gone far enough with the button held: by the point
    /// of it that was pressed on. Returns whether it did.
    pub(crate) fn pick_up_in_overview(&mut self) -> bool {
        let Some((window, at)) = self.overviews.pressed else {
            return false;
        };
        let point = self.seat.pointer_point();
        let (dx, dy) = (point.x - at.x, point.y - at.y);
        if dx * dx + dy * dy < PICK_UP * PICK_UP {
            return false;
        }
        self.overviews.pressed = None;
        let screen = *self.wm.screen_at(at);
        let Some(look) = self
            .overview_look(screen.id)
            .filter(|_| self.overview_open(screen.id))
        else {
            return false;
        };
        let tiles = self.tile_at(&screen, look, self.wm.shown(screen.id), 0.0);
        let tile = tiles.into_iter().find(|&(id, ..)| id == window);
        let (Some((_, tile, _)), Some(found)) = (tile, self.wm.get(window)) else {
            return false;
        };
        let along = |at: i32, start: i32, tiled: i32, size: i32| {
            let part = f64::from(at - start) / f64::from(tiled.max(1));
            (part.clamp(0.0, 1.0) * f64::from(size)).round() as i32
        };
        // Pressed on where the group is drawn, from the corner of the
        // window, which its dialogs may stick out of.
        let group = self.group_rect(found, false);
        let offset = Point::new(
            group.x - found.rect.x + along(at.x, tile.x, tile.w, group.w),
            group.y - found.rect.y + along(at.y, tile.y, tile.h, group.h),
        );
        self.carry(window, offset);
        self.lift(window, &screen);
        true
    }

    /// The left button comes up: on the window it went down on in an
    /// overview, without having dragged it, that window gets the focus
    /// and the overview goes. Returns whether it was that button.
    pub(crate) fn click_in_overview(&mut self, button: u32) -> bool {
        if button != BUTTON_LEFT {
            return false;
        }
        let Some((window, at)) = self.overviews.pressed.take() else {
            return false;
        };
        let there = self.wm.get(window).is_some();
        if there && self.overview_open(self.wm.screen_at(at).id) {
            self.focus_window(window);
        }
        true
    }

    /// Takes what was added to a scene from some place on for a window
    /// part of the way to where it is laid out, as far as the overview of
    /// its screen has gone.
    pub(super) fn tile(
        &self,
        screen: &Screen,
        window: &Window,
        tiled: f64,
        from: usize,
        out: &mut Scene,
    ) {
        let tiled = tiled.min(1.0);
        if tiled <= 0.0 {
            return;
        }
        let laid = self.laid_out(screen, window.place);
        let head = self.wm.modal_start(window.id);
        let found = laid.slots.iter().find(|(id, _)| *id == head);
        let (Some(&(_, slot)), Some(&group)) = (found, laid.groups.get(&head)) else {
            // One there is no room for goes as the others are laid out.
            for (element, _) in &mut out[from..] {
                *element = element
                    .clone()
                    .faded(element.opacity * (1.0 - tiled) as f32);
            }
            return;
        };
        // Where it is in the group laid out there.
        let slot = self.slot_at(head, slot);
        let slot = map_rect(window.rect, group, slot);
        let frame = self.drawn_at(window.id, window.rect);
        let to = blend(frame, slot, tiled);
        let by = to.w as f32 / frame.w.max(1) as f32;
        for (element, _) in &mut out[from..] {
            *element = element.clone().mapped(|rect| map_rect(rect, frame, to), by);
        }
    }

    /// Draws the windows of a place that are minimized where the overview
    /// lays them out, showing as much of themselves as far as it has
    /// gone. Nobody is told that they were shown.
    pub(super) fn push_minimized(
        &self,
        screen: &Screen,
        place: Place,
        tiled: f64,
        out: &mut Scene,
    ) {
        if tiled <= 0.0 {
            return;
        }
        let shown = tiled.min(1.0) as f32;
        let laid = self.laid_out(screen, place);
        let laid = |window: &&Window| {
            let head = self.wm.modal_start(window.id);
            laid.slots.iter().any(|(id, _)| *id == head)
        };
        for window in self.minimized_on(place).filter(laid) {
            let first = out.len();
            self.push_window(window, out);
            self.tile(screen, window, tiled, first, out);
            for (element, surface) in &mut out[first..] {
                *element = element.clone().faded(element.opacity * shown);
                *surface = None;
            }
        }
    }

    /// Whether a window is on a screen whose overview is open, or on its
    /// way there, where it is drawn already when it is brought back from
    /// being minimized. Going, the overview leaves it to come and go as
    /// it would on the desktop.
    pub(super) fn in_overview(&self, window: WindowId) -> bool {
        let screen = self.wm.screen_of(window);
        let near = |place: Place| match (place, self.wm.shown(screen.id)) {
            (Place::Workspace(w), Place::Workspace(shown)) => w.abs_diff(shown) <= 1,
            (place, shown) => place == shown,
        };
        let place = self.wm.get(window).map(|w| w.place);
        self.overview_open(screen.id) && place.is_some_and(near)
    }

    /// Opens the overview of the screen that has the focus, or springs
    /// it there from wherever it is; or has fingers hold it at a depth,
    /// taking the screen over from how it is drawn, in the middle of a
    /// turn they held. One screen has an overview at a time: another
    /// that has one closes it.
    pub(crate) fn open_overview(&mut self, held: Option<f64>) {
        let screen = *self.wm.current();
        if held.is_none() && self.overviews.screens.contains_key(&screen.id) {
            self.spring_overview(screen.id, Some(2.0));
            return;
        }
        self.close_overview();
        // What had the keyboard by being pressed on or by grabbing it
        // gives it up, as it would to a press anywhere else: a part of
        // the desktop behind the overview, or a menu of a window in it.
        self.seat.layer_focus = None;
        self.dismiss_popups();
        let look = self.look(&screen);
        self.turns.forget(screen.id);
        let now = Instant::now();
        let overview = Overview {
            // From what the screen shows now, drawn back as far as it is.
            from: held.unwrap_or(look.zoom),
            speed: 0.0,
            since: now,
            to: if held.is_some() { None } else { Some(2.0) },
            zoomed: if held.is_some() { look.zoom } else { 1.0 },
            begun: now,
            offset: look.offset,
            moved: now,
            row: None,
            aside: 0.0,
            turned: now,
        };
        self.overviews.screens.insert(screen.id, overview);
        // A window being dragged is carried by it from now on, and does
        // not snap.
        self.carry_over_overview();
        self.follow_snap();
    }

    /// Has the overview of a screen held at a depth, or spring from where
    /// it is to `to`, as fast as it is going, or as fast as it was pulled
    /// when it is let go of. One on its way back to the desktop that is
    /// sent there again goes on as it was.
    fn spring_overview(&mut self, screen: ScreenId, to: Option<f64>) {
        let now = Instant::now();
        let Some(overview) = self.overviews.screens.get(&screen) else {
            return;
        };
        if to == Some(0.0) && overview.to == to {
            return;
        }
        let (depth, speed, _) = self.depth(overview, now);
        // From how it is drawn, which is not always as the depth says.
        let (_, tiled) = self.parted(overview, now);
        let overview = self.overviews.screens.get_mut(&screen).expect("looked at");
        overview.aside = tiled - parts(depth).1;
        overview.turned = now;
        overview.from = depth;
        overview.speed = speed.clamp(-FASTEST, FASTEST);
        overview.since = now;
        overview.to = to;
    }

    /// Fingers hold the overview of a screen at a depth, from where it
    /// is: how fast they move it is kept, for it to go on as fast when
    /// they let go.
    pub(crate) fn hold_overview(&mut self, id: ScreenId, depth: f64) {
        if self
            .overviews
            .screens
            .get(&id)
            .is_some_and(|o| o.to.is_some())
        {
            self.spring_overview(id, None);
        }
        let Some(overview) = self.overviews.screens.get_mut(&id) else {
            return;
        };
        let now = Instant::now();
        let time = now.saturating_duration_since(overview.since).as_secs_f64();
        if time > 0.0 {
            // What they did a moment ago counts most; what they did
            // before a pause, not at all.
            let speed = (depth - overview.from) / time;
            let last = if time > 0.1 { 0.0 } else { overview.speed };
            overview.speed = 0.6 * speed + 0.4 * last;
        }
        overview.from = depth;
        overview.since = now;
    }

    /// The depth the overview of the screen that has the focus is at, if
    /// it has one, for fingers to take it from there.
    pub(crate) fn overview_depth(&self) -> Option<f64> {
        let overview = self.overviews.screens.get(&self.wm.current().id)?;
        Some(self.depth(overview, Instant::now()).0)
    }

    /// Fingers let go of the overview they held: it springs open, or
    /// back to the desktop, by where it was going. Fingers that count
    /// for nothing take it back. Whichever screen has the focus by now,
    /// none is left held.
    pub(crate) fn release_overview(&mut self, cancelled: bool) {
        let ahead =
            |overview: &Overview| overview.from + overview.speed.clamp(-FASTEST, FASTEST) * AHEAD;
        let held = self
            .overviews
            .screens
            .iter()
            .filter(|(_, o)| o.to.is_none());
        let held: Vec<(ScreenId, f64)> = held.map(|(&id, o)| (id, ahead(o))).collect();
        for (id, ahead) in held {
            let to = if !cancelled && ahead > 1.5 { 2.0 } else { 0.0 };
            self.spring_overview(id, Some(to));
        }
    }

    /// Closes the overview of every screen that has one.
    pub fn close_overview(&mut self) {
        let carried = self.carried_over();
        let screens: Vec<ScreenId> = self.overviews.screens.keys().copied().collect();
        for screen in screens {
            if let Some(look) = self.overview_look(screen) {
                // A row fingers hold slides back from there.
                let overview = self.overviews.screens.get_mut(&screen).expect("looked at");
                if overview.row.take().is_some() {
                    overview.offset = look.offset;
                    overview.moved = Instant::now();
                }
            }
            self.spring_overview(screen, Some(0.0));
        }
        // A window being dragged that it carried is moved with the
        // pointer again, from where that is.
        self.overviews.pressed = None;
        self.overviews.held = None;
        if let Some((window, offset, _)) = carried {
            self.drag_move(window, offset, self.seat.pointer_point());
        }
    }

    /// Whether a screen has an overview that is open or opening, which
    /// takes the pointer from the windows and the desktop under it.
    pub fn overview_open(&self, screen: ScreenId) -> bool {
        let overview = self.overviews.screens.get(&screen);
        overview.is_some_and(|overview| overview.to != Some(0.0))
    }

    /// Toggles the overview of the screen that has the focus.
    pub fn toggle_overview(&mut self, on: Option<bool>) {
        let open = self.overview_open(self.wm.current().id);
        match on.unwrap_or(!open) {
            true => self.open_overview(None),
            false => self.close_overview(),
        }
    }

    /// Where a window is in an open overview, on the screen: its card
    /// made small, and the window in it where it is laid out by then;
    /// and how wide it is once it is all the way there, which changes
    /// only when the windows are laid out anew.
    fn tile_at(
        &self,
        screen: &Screen,
        look: Look,
        place: Place,
        at: f64,
    ) -> Vec<(WindowId, Rect, i32)> {
        let card = Self::card(screen, look.offset + at, look);
        let whole = Self::whole(screen, look);
        let laid = self.laid_out(screen, place);
        let drawn = self.group_rects(place, true);
        let tiled = look.tiled.min(1.0);
        let place = |&(id, laid): &(WindowId, Rect)| {
            let frame = *drawn.get(&id)?;
            let slot = self.slot_at(id, laid);
            let rect = map_rect(blend(frame, slot, tiled), whole, card);
            let wide = (f64::from(laid.w) * ZOOM).round() as i32;
            Some((id, rect, wide))
        };
        // Front first, as a point would find them.
        laid.slots.iter().rev().filter_map(place).collect()
    }

    /// Takes a press on a screen that has an overview: while it is open,
    /// a press on a window of the workspace it shows waits to see whether
    /// it is a click, which gives the window the focus, or a drag, which
    /// picks it up; beside the card in the middle, it turns to the
    /// workspace that way; anywhere else it goes back to the desktop at
    /// once; while it goes, a press does nothing.
    /// Returns whether there was an overview to take it.
    pub(crate) fn press_overview(&mut self, button: u32) -> bool {
        let point = self.seat.pointer_point();
        let screen = *self.wm.screen_at(point);
        if !self.overview_shown(screen.id) {
            return false;
        }
        if button != BUTTON_LEFT || !self.overview_open(screen.id) {
            return true;
        }
        match self.overview_hovered(&screen) {
            // Closed, it goes, and the overview stays for the others.
            Some((window, tile)) if close_button(tile).contains(point.x, point.y) => {
                self.close_window(window);
                return true;
            }
            Some((window, _)) => self.overviews.pressed = Some((window, point)),
            // Beside the card in the middle, it turns to the workspace
            // whose card is that way, and the overview stays.
            None => match self.beside_middle(&screen, point) {
                Some((workspace, _)) => self.show_workspace(workspace),
                None => self.close_overview(),
            },
        }
        true
    }

    /// Whether the pointer is beside the card in the middle of an open
    /// overview, where there is a workspace that way to turn to with a
    /// press.
    pub(crate) fn on_overview_beside(&self) -> bool {
        let point = self.seat.pointer_point();
        let screen = self.wm.screen_at(point);
        self.overview_open(screen.id) && self.beside_middle(screen, point).is_some()
    }

    /// The window of the workspace a screen shows that the pointer is
    /// on in its overview, while that is open and nothing is carried
    /// over it, with where it is drawn.
    fn overview_hovered(&self, screen: &Screen) -> Option<(WindowId, Rect)> {
        let point = self.seat.pointer_point();
        let carrying = self.carried().is_some();
        if carrying || !self.overview_open(screen.id) || self.wm.screen_at(point).id != screen.id {
            return None;
        }
        let look = self.overview_look(screen.id)?;
        let tiles = self.tile_at(screen, look, self.wm.shown(screen.id), 0.0);
        // Its button is partly off it, and keeps it the one.
        let on = |tile: Rect| tile.contains(point.x, point.y);
        let tiles = tiles.into_iter().map(|(window, tile, _)| (window, tile));
        tiles
            .into_iter()
            .find(|&(_, tile)| on(tile) || on(close_button(tile)))
    }

    /// Whether the pointer is on the button that closes a window in an
    /// overview, which is to be pressed.
    pub(crate) fn on_overview_close(&self) -> bool {
        let point = self.seat.pointer_point();
        let screen = self.wm.screen_at(point);
        let hovered = self.overview_hovered(screen);
        hovered.is_some_and(|(_, tile)| close_button(tile).contains(point.x, point.y))
    }

    /// What the overview shows of its own over the windows: below each,
    /// its title, and on the one the pointer is on, a button that closes
    /// it, red while the pointer is on it. They come in as the windows
    /// are laid out, the last half of the way.
    pub(super) fn push_overview_marks(&self, out: &mut Scene) {
        for screen in self.wm.screens() {
            let Some(look) = self.overview_look(screen.id) else {
                continue;
            };
            let shown = ((look.tiled.min(1.0) - 0.5) * 2.0).clamp(0.0, 1.0) as f32;
            if shown <= 0.0 {
                continue;
            }
            let beside = self.overview_beside(screen).unwrap_or_default();
            let beside = beside.into_iter().map(|(w, at)| (Place::Workspace(w), at));
            let cards = [(self.wm.shown(screen.id), 0)].into_iter().chain(beside);
            let first = out.len();
            for (place, at) in cards {
                for (window, tile, wide) in self.tile_at(screen, look, place, f64::from(at)) {
                    self.push_title(window, tile, wide, out);
                }
            }
            if let Some((window, tile)) = self.overview_hovered(screen) {
                self.push_close(window, tile, out);
            }
            // As the cards they are on, none of it shows beyond what
            // they stand for: a card beside, or the one in the middle as
            // the row turns, reaches past its edges, onto the screen next
            // to it.
            let whole = Self::whole(screen, look);
            let within = |clip: Rect| clip.intersect(whole).unwrap_or_default();
            for (element, _) in &mut out[first..] {
                let mut faded = element.clone().faded(element.opacity * shown);
                faded.clip = Some(faded.clip.map_or(whole, within));
                *element = faded;
            }
        }
    }

    /// The title of a window below where the overview draws it, on a pane
    /// of the theme's surface, cut short to how wide the window is once
    /// laid out: not to how wide it is drawn, which changes from one
    /// frame to the next as it goes there, and with it the words would
    /// have to be drawn anew each time.
    fn push_title(&self, window: WindowId, tile: Rect, wide: i32, out: &mut Scene) {
        let Some(toplevel) = self.windows.get(&window) else {
            return;
        };
        let title = &self.toplevels[toplevel].title;
        if title.is_empty() {
            return;
        }
        let words = LabelKey::new(title.as_str(), self.theme.text.0, wide.max(CLOSE * 2));
        let Some(label) = self.label(&words) else {
            return;
        };
        let (across, down) = TITLE_PAD;
        let (w, h) = (label.size.w + 2 * across, label.size.h + 2 * down);
        let pane = Rect::new(tile.x + (tile.w - w) / 2, tile.bottom() + TITLE_GAP, w, h);
        let key = MARK_KEYS | window.0 << 4;
        let surface = self.theme.surface.alpha(0.85);
        out.push((Element::solid(key, pane, surface, h as f32 / 2.0), None));
        let origin = Point::new(pane.x + across, pane.y + down);
        self.push_label(key | 1, &words, origin, out);
    }

    /// The button that closes a window, in the top right corner of where
    /// the overview draws it: red with a white cross while the pointer is
    /// on it, of the theme's surface otherwise.
    fn push_close(&self, window: WindowId, tile: Rect, out: &mut Scene) {
        let button = close_button(tile);
        let point = self.seat.pointer_point();
        let on = button.contains(point.x, point.y);
        let (fill, cross) = match on {
            true => (self.theme.danger.alpha(1.0), [0xff; 3]),
            false => (self.theme.surface.alpha(0.9), self.theme.text.0),
        };
        let key = MARK_KEYS | window.0 << 4;
        out.push((
            Element::solid(key | 2, button, fill, CLOSE as f32 / 2.0),
            None,
        ));
        let symbol = LabelKey::symbol(Symbol::Dismiss, CLOSE_SYMBOL, cross);
        let Some(label) = self.label(&symbol) else {
            return;
        };
        let origin = Point::new(
            button.x + (button.w - label.size.w) / 2,
            button.y + (button.h - label.size.h) / 2,
        );
        self.push_label(key | 3, &symbol, origin, out);
    }

    /// Fingers scrolling over the overview of the screen under the
    /// pointer, while it is open, and not over a part of the desktop in
    /// front of it: sideways they hold its row of cards and
    /// pull it along as far as they scrolled, as three fingers do a
    /// screen that turns, the way what they scroll in a window would go;
    /// lifted, it turns on to the workspace beside, if they pulled it far
    /// enough or fast enough that way, or slides back. A wheel turns a
    /// workspace on for each whole step, down the row for down. Returns
    /// whether there was an overview to take it.
    pub(crate) fn scroll_overview(&mut self, scroll: &Scroll, wheel: i32) -> bool {
        if scroll.stopped.0 || scroll.stopped.1 {
            // Wherever the pointer went meanwhile, and whatever it is on.
            let screens: Vec<Screen> = self.wm.screens().to_vec();
            for screen in &screens {
                self.release_row(screen);
            }
        }
        let point = self.seat.pointer_point();
        let screen = *self.wm.screen_at(point);
        // What is in front of it, as a bar, scrolls as it would anywhere.
        let on_it = matches!(self.hit_test(point.x, point.y), Hit::Nothing);
        if !self.overview_shown(screen.id) || !on_it {
            return false;
        }
        if !self.overview_open(screen.id) {
            return true;
        }
        if scroll.steps != (0, 0) {
            // Only the primary screen has a row of cards to go along.
            let Place::Workspace(here) = self.wm.shown(screen.id) else {
                return true;
            };
            let last = self.wm.workspace_count().saturating_sub(1) as i64;
            let to = (here as i64 + i64::from(wheel)).clamp(0, last) as usize;
            if to != here {
                self.show_workspace(to);
            }
            return true;
        }
        let pitch = f64::from(screen.usable.w) * ZOOM + GAP;
        if scroll.pixels.0 != 0.0 {
            self.hold_row(&screen, -scroll.pixels.0 / pitch.max(1.0));
        }
        true
    }

    /// How far the row of cards of a screen may be pulled each way: to
    /// the card beside, where there is one.
    fn row_ends(&self, screen: &Screen) -> (f64, f64) {
        let Place::Workspace(here) = self.wm.shown(screen.id) else {
            return (0.0, 0.0);
        };
        let next = here + 1 < self.wm.workspace_count();
        let low = if next { -1.0 } else { 0.0 };
        let high = if here > 0 { 1.0 } else { 0.0 };
        (low, high)
    }

    /// Pulls the row of cards of a screen's overview further along by so
    /// many cards, from where it is drawn if nothing held it yet; how
    /// fast it is pulled is kept, for it to go on that way when let go.
    /// Past an end it is held back ([`stretched`]).
    fn hold_row(&mut self, screen: &Screen, by: f64) {
        let Some(look) = self.overview_look(screen.id) else {
            return;
        };
        let ends = self.row_ends(screen);
        let now = Instant::now();
        let overview = self
            .overviews
            .screens
            .get_mut(&screen.id)
            .expect("looked at");
        let (at, speed) = match overview.row {
            Some((at, speed, when)) => {
                let time = now.saturating_duration_since(when).as_secs_f64();
                let last = if time > 0.1 { 0.0 } else { speed };
                let fast = if time > 0.0 { by / time } else { last };
                (at, 0.6 * fast + 0.4 * last)
            }
            None => (unstretched(look.offset, ends), 0.0),
        };
        overview.row = Some((at + by, speed, now));
    }

    /// Lets go of the row of cards of a screen's overview: it turns on to
    /// the workspace beside from where it was let go, if it was pulled
    /// far enough that way by then, or slides back, past an end as well.
    fn release_row(&mut self, screen: &Screen) {
        let ends = self.row_ends(screen);
        let Some(overview) = self.overviews.screens.get_mut(&screen.id) else {
            return;
        };
        let Some((pulled, speed, _)) = overview.row.take() else {
            return;
        };
        let at = stretched(pulled, ends);
        overview.offset = at;
        overview.moved = Instant::now();
        let ahead = at + speed.clamp(-FASTEST, FASTEST) * AHEAD;
        let Place::Workspace(here) = self.wm.shown(screen.id) else {
            return;
        };
        let to = match ahead {
            _ if ahead <= -TURN => Some(here + 1),
            _ if ahead >= TURN => here.checked_sub(1),
            _ => None,
        };
        if let Some(to) = to.filter(|&to| to < self.wm.workspace_count()) {
            self.show_workspace(to);
        }
    }

    /// What a key does while the overview of the screen that has the
    /// focus is open: one goes back to the desktop (`None`), another
    /// turns to the workspace after the one shown, or before it, where
    /// that is the primary screen; on another, which has no row of
    /// cards, it does nothing.
    pub(crate) fn overview_key(&mut self, step: Option<bool>) {
        let here = self.wm.active_workspace();
        let primary = self.wm.current().id == self.wm.primary().id;
        match step {
            None => self.close_overview(),
            Some(_) if !primary => {}
            Some(true) if here > 0 => self.show_workspace(here - 1),
            Some(false) if here + 1 < self.wm.workspace_count() => self.show_workspace(here + 1),
            Some(_) => {}
        }
    }

    /// Whether a screen has an overview at all, open or on its way: until
    /// it is gone, what is drawn of the windows is not where they are, so
    /// the pointer is kept from them.
    pub(crate) fn overview_shown(&self, screen: ScreenId) -> bool {
        self.overviews.screens.contains_key(&screen)
    }

    /// Whether a point is on a screen that has an overview, which keeps
    /// it from everything below what is over the windows.
    pub(crate) fn on_overview(&self, point: Point) -> bool {
        let screen = self.wm.screen_containing(point);
        screen.is_some_and(|screen| self.overview_shown(screen.id))
    }

    /// Forgets the overviews that are closed by the frame being drawn,
    /// and those of screens that are gone. The session being locked
    /// closes them at once.
    pub(super) fn settle_overviews(&mut self) {
        let now = self.clock.now;
        let locked = self.locked();
        let mut overviews = std::mem::take(&mut self.overviews);
        overviews.screens.retain(|&screen, overview| {
            let (_, _, there) = self.depth(overview, now);
            let closed = overview.to == Some(0.0) && there;
            !locked && !closed && self.wm.screen(screen).is_some()
        });
        self.overviews = overviews;
        if self.carried().is_none() {
            self.overviews.lifted = None;
        }
        self.settle_slots();
    }

    /// Where a window is drawn in an overview by the frame being drawn,
    /// laid out where it is now: on its way there from where it was laid
    /// out before, if it is.
    fn slot_at(&self, window: WindowId, laid: Rect) -> Rect {
        match self.overviews.slots.get(&window) {
            Some(slot) if slot.to == laid => {
                let along = ease_out(self.along(slot.since, RESLOT));
                blend(slot.from, slot.to, along)
            }
            _ => laid,
        }
    }

    /// Sees where the overviews lay their windows out by the frame being
    /// drawn: a window laid out elsewhere than before goes there from
    /// where it is drawn, and one laid out for the first time is there
    /// at once. Those no overview shows are forgotten.
    fn settle_slots(&mut self) {
        let mut laid = HashMap::new();
        for screen in self.wm.screens() {
            let Some(beside) = self.overview_beside(screen) else {
                continue;
            };
            let beside = beside.iter().map(|&(w, _)| Place::Workspace(w));
            for place in beside.chain([self.wm.shown(screen.id)]) {
                laid.extend(self.laid_out(screen, place).slots.iter().copied());
            }
        }
        let now = self.clock.now;
        let mut slots = std::mem::take(&mut self.overviews.slots);
        slots.retain(|window, _| laid.contains_key(window));
        for (window, to) in laid {
            let from = match slots.get(&window) {
                Some(slot) if slot.to == to => continue,
                Some(slot) => {
                    let along = ease_out(self.along(slot.since, RESLOT));
                    blend(slot.from, slot.to, along)
                }
                None => to,
            };
            slots.insert(
                window,
                Slot {
                    from,
                    to,
                    since: now,
                },
            );
        }
        self.overviews.slots = slots;
    }

    /// Whether an overview is on its way, or held by fingers.
    pub fn overviews_moving(&self) -> bool {
        let now = self.clock.now;
        let moving = |overview: &Overview| {
            let slid = self.along(overview.moved, SLIDE) < 1.0;
            let drawn = self.along(overview.begun, LENGTH) < ZOOMING;
            slid || drawn || overview.row.is_some() || !self.depth(overview, now).2
        };
        let reslotting = |slot: &Slot| slot.from != slot.to && self.along(slot.since, RESLOT) < 1.0;
        self.overviews.screens.values().any(moving) || self.overviews.slots.values().any(reslotting)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spring_gets_there_without_going_past_it() {
        let (gap, _) = spring(1.0, 0.0, 0.0);
        assert_eq!(gap, 1.0);
        let mut last = 1.0;
        for step in 1..40 {
            let (gap, _) = spring(1.0, 0.0, f64::from(step) * 0.02);
            assert!(gap <= last && gap >= 0.0, "{gap} after {last}");
            last = gap;
        }
        assert!(last < THERE);
        // Thrown away from where it goes, it turns and comes back.
        let (gap, speed) = spring(0.0, 4.0, 0.05);
        assert!(gap > 0.0 && speed < 4.0);
        assert!(spring(0.0, 4.0, 1.0).0.abs() < THERE);
    }

    #[test]
    fn windows_are_laid_out_apart_in_the_area_and_no_larger() {
        let area = Rect::new(0, 0, 1000, 600);
        let small = Rect::new(500, 300, 200, 100);
        assert_eq!(
            lay_out(area, &[(WindowId(1), small)]),
            [(WindowId(1), Rect::new(400, 250, 200, 100))]
        );
        let big = |x| Rect::new(x, 0, 1200, 800);
        let windows: Vec<_> = (0..5).map(|n| (WindowId(n), big(n as i32 * 10))).collect();
        let laid = lay_out(area, &windows);
        assert_eq!(laid.len(), 5);
        for (n, &(_, a)) in laid.iter().enumerate() {
            assert!(area.contains(a.x, a.y) && a.right() <= 1000 && a.bottom() <= 600);
            // As tall to wide as the window.
            assert!(
                (f64::from(a.w) / f64::from(a.h) - 1.5).abs() < 0.05,
                "{a:?}"
            );
            for &(_, b) in &laid[n + 1..] {
                assert!(a.intersect(b).is_none(), "{a:?} on {b:?}");
            }
        }
        // Left to right as they were, in each row.
        let first_row: Vec<_> = laid.iter().filter(|(_, r)| r.y < 300).collect();
        assert!(first_row.windows(2).all(|pair| pair[0].1.x < pair[1].1.x));
        assert!(lay_out(area, &[]).is_empty());
    }

    #[test]
    fn a_taller_area_has_room_for_more_rows_and_no_more_are_laid_out() {
        // A screen 800, 1080 and 1440 high, less the padding.
        let rows = |h| rows_in(Rect::new(0, 0, 1000, h - 2 * PADDING));
        assert_eq!((rows(800), rows(1080), rows(1440)), (2, 3, 5));
        assert_eq!(rows(300), 1);
        // Tall windows would be larger in more rows than there is room
        // for, and are not.
        let area = Rect::new(0, 0, 1600, 704);
        let tall = |x| Rect::new(x, 0, 300, 1000);
        let windows: Vec<_> = (0..8).map(|n| (WindowId(n), tall(n as i32 * 10))).collect();
        let mut tops: Vec<_> = lay_out(area, &windows).iter().map(|(_, r)| r.y).collect();
        tops.sort();
        tops.dedup();
        assert_eq!(tops.len(), 2, "{tops:?}");
    }
}
