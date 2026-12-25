//! Stacking window management: which windows exist, where they are, which
//! one is in front and which one has the focus.
//!
//! This is pure logic. It knows nothing about Wayland; windows are opaque
//! ids with a rectangle, and whoever owns the real windows asks questions
//! and applies the answers.
//!
//! There is one row of workspaces and any number of screens, as GNOME
//! has them. The primary screen shows one workspace at a time, the
//! active one; every other screen shows what is on it whichever that
//! is. A window is in one place, a workspace or one of the other
//! screens, and stays there until it is moved: one that is dragged with
//! its middle onto another screen is in the place that screen shows
//! from then on. Every window is where its rectangle says, in
//! coordinates all screens share, and may reach across screens all the
//! same; those of a workspace are where the primary screen has them,
//! whether it shows or not.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::geometry::{Point, Rect, Size};

#[cfg(test)]
mod tests;

/// How far each new window is placed from the previous one.
const CASCADE_STEP: i32 = 32;
/// How many steps from the top left the first new window is placed.
const CASCADE_START: i32 = 5;
/// How much further right the windows go each time they have come to an
/// edge and start again from the top left, so as not to stand just where
/// the first ones did.
const CASCADE_SHIFT: i32 = 16;
/// How long the cascade goes on from where it is: after that long with no
/// window placed by it, it starts afresh.
const CASCADE_MEMORY: Duration = Duration::from_secs(60);
/// How much of a window has to stay reachable inside the usable area.
const MIN_VISIBLE: i32 = 48;
/// How an edge of the usable area takes a dragged window. Short of it by
/// `REACH` the window starts being drawn in, by `AHEAD` it is there; past
/// it the edge holds it for `HOLD`, then lets it catch up with the pointer
/// over `BACK`. While held it still gives a little, `GIVE` of what the
/// pointer moves, so that it feels heavy rather than stuck.
const REACH: f64 = 48.0;
const AHEAD: f64 = 12.0;
const HOLD: f64 = 24.0;
const BACK: f64 = 24.0;
const GIVE: f64 = 0.08;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct WindowId(pub u64);

/// Tells the screens apart, by a number whoever has them gives each.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct ScreenId(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Placed and sized by the user.
    Normal,
    /// Fills the usable area.
    Maximized,
    /// Fills the screen, without decorations.
    Fullscreen,
    /// Fills one half of the usable area.
    Half(Side),
}

impl Mode {
    /// Whether a window that was in another mode comes to fill the screen
    /// by this one: maximized or fullscreen, but not maximized again after
    /// having been fullscreen, which is filling less of it than before.
    pub fn fills_after(self, before: Mode) -> bool {
        match self {
            Mode::Fullscreen => true,
            Mode::Maximized => before != Mode::Fullscreen,
            Mode::Normal | Mode::Half(_) => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Left,
    Right,
}

/// Where a window is, as far as which of them show goes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Place {
    /// On a workspace, which shows on the primary screen when it is the
    /// active one.
    Workspace(usize),
    /// On a screen other than the primary one, which shows it whichever
    /// workspace is active.
    Screen(ScreenId),
}

impl Place {
    /// The workspace, for a window on one.
    pub fn workspace(self) -> Option<usize> {
        match self {
            Place::Workspace(workspace) => Some(workspace),
            Place::Screen(_) => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Window {
    pub id: WindowId,
    /// The window frame: content plus server-side decorations.
    pub rect: Rect,
    pub mode: Mode,
    pub minimized: bool,
    /// The rectangle to return to when the window is in the user's hands
    /// again.
    pub restore: Option<Rect>,
    /// What the window goes back to when it stops being fullscreen: how
    /// it was before, or what it was asked to be while fullscreen.
    pub beneath: Mode,
    pub place: Place,
    pub parent: Option<WindowId>,
    /// A dialog that has to be dealt with before its parent can be used
    /// again: the parent passes the focus on to it and takes no input.
    pub modal: bool,
}

impl Window {
    /// The workspace it is on, unless it is on a screen of its own.
    pub fn workspace(&self) -> Option<usize> {
        self.place.workspace()
    }
}

/// How wide the strips along the edges of a screen are that windows keep
/// out of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Insets {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

/// One output, as far as placing windows goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screen {
    pub id: ScreenId,
    /// All of it, among the other screens.
    pub rect: Rect,
    /// That minus what is kept free along its edges.
    pub usable: Rect,
    /// The strips along its edges that windows keep out of.
    reserved: Insets,
}

pub struct Wm {
    windows: HashMap<WindowId, Window>,
    /// Where each window that had to leave a screen when it went was on
    /// it, for it to go back if the screen comes back and the window
    /// has not been put anywhere else meanwhile.
    left: HashMap<WindowId, Left>,
    /// The windows of each workspace, back to front.
    workspaces: Vec<Vec<WindowId>>,
    /// Those of each screen other than the primary one, back to front.
    fixed: HashMap<ScreenId, Vec<WindowId>>,
    /// Every window, the one that had the focus most recently first.
    history: Vec<WindowId>,
    /// Never none; the primary one first.
    screens: Vec<Screen>,
    /// Which of them has the focus: new windows open there.
    current: usize,
    /// The workspace the primary screen shows.
    active: usize,
    cascade: Cascade,
    /// The time now, as last told: how long ago the cascade was last used
    /// is reckoned from it.
    now: Instant,
}

/// Where a window was on a screen that went.
#[derive(Clone, Copy, Debug)]
struct Left {
    screen: ScreenId,
    place: Place,
    /// Its rectangle, and the one it returns to, from the top left of
    /// that screen.
    rect: Rect,
    restore: Option<Rect>,
}

/// Where the next window that has no place of its own goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Cascade {
    /// Steps down and to the right of the top left of the usable area.
    step: i32,
    /// How far right of that, from the times it started again.
    shift: i32,
    /// When it last placed a window.
    last: Option<Instant>,
}

impl Cascade {
    const START: Self = Self {
        step: CASCADE_START,
        shift: 0,
        last: None,
    };
}

/// The screen among some that a place is on: the primary one, the
/// first, for a workspace or a screen that is not among them.
fn screen_for(screens: &[Screen], place: Place) -> &Screen {
    let on = |id: ScreenId| screens.iter().find(|screen| screen.id == id);
    match place {
        Place::Screen(id) => on(id).unwrap_or(&screens[0]),
        Place::Workspace(_) => &screens[0],
    }
}

impl Wm {
    /// With one screen, which shows the first workspace.
    pub fn new(screen: ScreenId, output: Rect, workspaces: usize) -> Self {
        let mut wm = Self {
            windows: HashMap::new(),
            left: HashMap::new(),
            workspaces: vec![Vec::new(); workspaces.max(1)],
            fixed: HashMap::new(),
            history: Vec::new(),
            screens: Vec::new(),
            current: 0,
            active: 0,
            cascade: Cascade::START,
            now: Instant::now(),
        };
        wm.add_screen(screen, output);
        wm
    }

    /// The primary one first.
    pub fn screens(&self) -> &[Screen] {
        &self.screens
    }

    /// The screen that has the focus.
    pub fn current(&self) -> &Screen {
        &self.screens[self.current]
    }

    /// The screen that shows the workspaces.
    pub fn primary(&self) -> &Screen {
        &self.screens[0]
    }

    pub fn screen(&self, id: ScreenId) -> Option<&Screen> {
        self.screens.iter().find(|screen| screen.id == id)
    }

    fn index(&self, id: ScreenId) -> Option<usize> {
        self.screens.iter().position(|screen| screen.id == id)
    }

    /// The screen a point is on, if it is on any.
    pub fn screen_containing(&self, point: Point) -> Option<&Screen> {
        let on = |screen: &&Screen| screen.rect.contains(point.x, point.y);
        self.screens.iter().find(on)
    }

    /// The screen a point is on, or the one it is nearest to.
    pub fn screen_at(&self, point: Point) -> &Screen {
        let away = |screen: &&Screen| {
            let rect = screen.rect;
            let across = (rect.x - point.x).max(point.x - rect.right() + 1).max(0);
            let down = (rect.y - point.y).max(point.y - rect.bottom() + 1).max(0);
            i64::from(across) + i64::from(down)
        };
        let nearest = self.screens.iter().min_by_key(away);
        nearest.expect("there is always a screen")
    }

    /// What a screen shows: the active workspace on the primary one, and
    /// what is on it on any other.
    pub fn shown(&self, screen: ScreenId) -> Place {
        match self.primary().id == screen {
            true => Place::Workspace(self.active),
            false => Place::Screen(screen),
        }
    }

    /// Whether a place shows on a screen.
    pub fn shows(&self, place: Place) -> bool {
        match place {
            Place::Workspace(workspace) => workspace == self.active,
            Place::Screen(id) => id != self.primary().id && self.index(id).is_some(),
        }
    }

    /// The screen the windows of a place are on: the primary one for a
    /// workspace, whether it shows or not.
    pub fn screen_for(&self, place: Place) -> &Screen {
        screen_for(&self.screens, place)
    }

    /// What the windows of a place may fill.
    pub fn area(&self, place: Place) -> Rect {
        self.screen_for(place).usable
    }

    /// The screen a window is on, or for one there is not, the one that
    /// has the focus.
    pub fn screen_of(&self, id: WindowId) -> &Screen {
        match self.windows.get(&id) {
            Some(window) => self.screen_for(window.place),
            None => self.current(),
        }
    }

    /// Gives the focus to a screen, and with it to the window that last
    /// had it there.
    pub fn set_current(&mut self, id: ScreenId) {
        self.current = self.index(id).unwrap_or(self.current);
    }

    /// The windows of a place, back to front.
    fn stack(&self, place: Place) -> &[WindowId] {
        let stack = match place {
            Place::Workspace(workspace) => self.workspaces.get(workspace),
            Place::Screen(id) => self.fixed.get(&id),
        };
        stack.map_or(&[], Vec::as_slice)
    }

    fn stack_mut(&mut self, place: Place) -> &mut Vec<WindowId> {
        match place {
            Place::Workspace(workspace) => &mut self.workspaces[workspace],
            Place::Screen(id) => self.fixed.entry(id).or_default(),
        }
    }

    /// Puts windows in front of the others of a place.
    fn put(&mut self, ids: Vec<WindowId>, place: Place) {
        for id in &ids {
            self.windows
                .get_mut(id)
                .expect("stacked windows exist")
                .place = place;
        }
        self.stack_mut(place).extend(ids);
    }

    /// Works out the area of a screen that windows have to themselves.
    fn settle(&mut self, index: usize) {
        let screen = &mut self.screens[index];
        let (rect, kept) = (screen.rect, screen.reserved);
        let top = kept.top.clamp(0, rect.h);
        let bottom = kept.bottom.clamp(0, rect.h - top);
        let left = kept.left.clamp(0, rect.w);
        let right = kept.right.clamp(0, rect.w - left);
        screen.usable = Rect::new(
            rect.x + left,
            rect.y + top,
            rect.w - left - right,
            rect.h - top - bottom,
        );
    }

    /// After the screens were `old`: the windows of a screen that is gone
    /// are on the active workspace, and where another screen is the
    /// primary one, what was on it is too, while what showed on the
    /// primary one before is on that one now, if it is still there.
    /// Every window then goes along with the screen it was on, to the
    /// one it is on now, and is fitted to it: those of the workspaces
    /// stay with the primary one, whichever it is. Returns the windows
    /// that moved or changed size.
    fn follow(&mut self, old: &[Screen]) -> Vec<WindowId> {
        let was: HashMap<WindowId, Place> =
            self.windows.iter().map(|(&id, w)| (id, w.place)).collect();
        let active = Place::Workspace(self.active);
        let (before, now) = (old[0].id, self.primary().id);
        let mut gone: Vec<ScreenId> = self.fixed.keys().copied().collect();
        gone.retain(|&id| id == now || self.index(id).is_none());
        gone.sort();
        if before != now && self.index(before).is_some() {
            let shown = std::mem::take(&mut self.workspaces[self.active]);
            self.put(shown, Place::Screen(before));
        }
        for id in gone {
            let stack = self.fixed.remove(&id).unwrap_or_default();
            self.put(stack, active);
        }
        let present: Vec<ScreenId> = self.screens.iter().map(|screen| screen.id).collect();
        let mut changed = Vec::new();
        for window in self.windows.values_mut() {
            let from = screen_for(old, was[&window.id]);
            let to = screen_for(&self.screens, window.place);
            // Where it was on a screen that went, unless it had already
            // left another that is still to come back.
            if !present.contains(&from.id) && !self.left.contains_key(&window.id) {
                let (x, y) = (-from.rect.x, -from.rect.y);
                let left = Left {
                    screen: from.id,
                    place: was[&window.id],
                    rect: window.rect.translate(x, y),
                    restore: window.restore.map(|rect| rect.translate(x, y)),
                };
                self.left.insert(window.id, left);
            }
            let (dx, dy) = (to.rect.x - from.rect.x, to.rect.y - from.rect.y);
            window.restore = window.restore.map(|rect| rect.translate(dx, dy));
            let rect = match mode_rect(to, window.mode) {
                Some(rect) => rect,
                None => keep_reachable(window.rect.translate(dx, dy), to.usable),
            };
            if rect != window.rect {
                window.rect = rect;
                changed.push(window.id);
            }
        }
        changed.sort();
        changed
    }

    /// Another screen, after the others. Nothing is on it until it is
    /// put among them ([`Wm::set_screens`]).
    pub fn add_screen(&mut self, id: ScreenId, rect: Rect) {
        if self.index(id).is_some() {
            return;
        }
        self.screens.push(Screen {
            id,
            rect,
            usable: rect,
            reserved: Insets::default(),
        });
        self.settle(self.screens.len() - 1);
    }

    /// A screen is gone, unless it is the last. What was on it is on the
    /// active workspace, and the primary one has the focus if it had.
    /// Returns the windows that moved or changed size.
    pub fn remove_screen(&mut self, id: ScreenId) -> Vec<WindowId> {
        let Some(index) = self.index(id).filter(|_| self.screens.len() > 1) else {
            return Vec::new();
        };
        let old = self.screens.clone();
        let current = self.current().id;
        self.screens.remove(index);
        self.current = 0;
        self.set_current(current);
        self.follow(&old)
    }

    /// Puts the screens where they are and makes them as large, the first
    /// of them the primary one. Returns the windows that moved or
    /// changed size because of it.
    pub fn set_screens(&mut self, screens: &[(ScreenId, Rect)]) -> Vec<WindowId> {
        let old = self.screens.clone();
        let current = self.current().id;
        for &(id, rect) in screens {
            if let Some(index) = self.index(id) {
                self.screens[index].rect = rect;
                self.settle(index);
            }
        }
        if let Some(index) = screens.first().and_then(|&(id, _)| self.index(id)) {
            let primary = self.screens.remove(index);
            self.screens.insert(0, primary);
        }
        self.set_current(current);
        if self.screens == old {
            return Vec::new();
        }
        self.follow(&old)
    }

    /// A screen that went is back, as `back` (a monitor plugged in again
    /// is told of as one that is new). What had to leave it, and has
    /// not been put anywhere else since, goes back to where it was on
    /// it, with what belongs to it: what was on a screen of its own to
    /// what `back` shows, and what was on a workspace to that workspace
    /// if `back` is the primary one again. Returns the windows that
    /// moved or changed size.
    pub fn bring_back(&mut self, gone: ScreenId, back: ScreenId) -> Vec<WindowId> {
        let Some(screen) = self.screen(back).copied() else {
            return Vec::new();
        };
        let primary = self.primary().id == back;
        let stacks = self.workspaces.iter().chain(self.fixed.values());
        let order: Vec<WindowId> = stacks.flatten().copied().collect();
        let (mut moved, mut changed) = (Vec::new(), Vec::new());
        for id in order {
            let Some(left) = self.left.get(&id).copied() else {
                continue;
            };
            if left.screen != gone {
                continue;
            }
            // A dialog goes along with its parent rather than by itself.
            let root = self.root(id);
            let place = match left.place {
                _ if root != id => continue,
                Place::Screen(_) => self.shown(back),
                Place::Workspace(workspace) if primary && workspace < self.workspaces.len() => {
                    Place::Workspace(workspace)
                }
                Place::Workspace(_) => {
                    self.left.remove(&id);
                    continue;
                }
            };
            let was = self.windows[&id].rect;
            let tree: Vec<WindowId> = match self.windows[&id].place == place {
                true => self.stack(place).to_vec(),
                false => self.transfer(id, place),
            };
            let tree: Vec<_> = tree
                .into_iter()
                .filter(|&o| self.is_descendant(o, id))
                .collect();
            moved.extend(&tree);
            let (x, y) = (screen.rect.x, screen.rect.y);
            let rect = left.rect.translate(x, y);
            let (dx, dy) = (rect.x - was.x, rect.y - was.y);
            for member in tree {
                let left = self.left.remove(&member).filter(|left| left.screen == gone);
                let window = self.windows.get_mut(&member).expect("moved windows exist");
                let (rect, restore) = match left {
                    Some(left) => (
                        left.rect.translate(x, y),
                        left.restore.map(|rect| rect.translate(x, y)),
                    ),
                    None => (
                        window.rect.translate(dx, dy),
                        window.restore.map(|rect| rect.translate(dx, dy)),
                    ),
                };
                window.restore = restore;
                let rect = mode_rect(&screen, window.mode)
                    .unwrap_or_else(|| keep_reachable(rect, screen.usable));
                if rect != window.rect {
                    window.rect = rect;
                    changed.push(member);
                }
            }
        }
        // The focus goes along with a window that has it.
        if let Some(focused) = self.focused().filter(|focused| moved.contains(focused)) {
            self.focus(focused);
        }
        changed.sort();
        changed
    }

    /// Keeps windows out of strips along the edges of a screen, which is
    /// where bars and docks are. Returns the windows that moved or
    /// changed size because of it.
    pub fn reserve(&mut self, id: ScreenId, insets: Insets) -> Vec<WindowId> {
        let Some(index) = self.index(id) else {
            return Vec::new();
        };
        if self.screens[index].reserved == insets {
            return Vec::new();
        }
        let old = self.screens.clone();
        self.screens[index].reserved = insets;
        self.settle(index);
        self.follow(&old)
    }

    /// The rectangle a window in a mode takes on a screen, unless that
    /// is up to the user.
    pub fn mode_rect(&self, screen: ScreenId, mode: Mode) -> Option<Rect> {
        mode_rect(self.screen(screen)?, mode)
    }

    pub fn get(&self, id: WindowId) -> Option<&Window> {
        self.windows.get(&id)
    }

    pub fn len(&self) -> usize {
        self.windows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    /// The workspace the primary screen shows.
    pub fn active_workspace(&self) -> usize {
        self.active
    }

    pub fn workspace_count(&self) -> usize {
        self.workspaces.len()
    }

    /// Another workspace, after the others.
    pub fn add_workspace(&mut self) {
        self.workspaces.push(Vec::new());
    }

    /// Takes the last workspace away, unless it is the only one. Its
    /// windows go to the one before it, which shows instead if it
    /// showed. Returns whether it went.
    pub fn remove_workspace(&mut self) -> bool {
        let last = self.workspaces.len() - 1;
        if last == 0 {
            return false;
        }
        let stack = self.workspaces.pop().expect("more than one");
        self.put(stack, Place::Workspace(last - 1));
        self.active = self.active.min(last - 1);
        true
    }

    /// Adds a window of the given frame size, in front of everything and
    /// focused. Returns where it was placed: with its parent, or on the
    /// screen that has the focus, at `at` from the top left of its usable
    /// area if given (as [`Wm::placement`] said of an earlier window).
    pub fn add(
        &mut self,
        id: WindowId,
        size: Size,
        parent: Option<WindowId>,
        at: Option<Point>,
    ) -> Rect {
        let parent = parent.filter(|parent| self.windows.contains_key(parent));
        let parent_window = parent.and_then(|parent| self.windows.get(&parent));
        let place = parent_window.map_or(self.shown(self.current().id), |parent| parent.place);
        let usable = self.area(place);
        let rect = match parent_window {
            Some(parent) => {
                // A dialog: centred on its parent.
                let x = parent.rect.x + (parent.rect.w - size.w) / 2;
                let y = parent.rect.y + (parent.rect.h - size.h) / 2;
                Rect::new(x, y, size.w, size.h)
            }
            None => match at {
                Some(at) => Rect::new(usable.x + at.x, usable.y + at.y, size.w, size.h),
                None => self.cascade_rect(place, size),
            },
        };
        let rect = keep_reachable(rect, usable);
        self.windows.insert(
            id,
            Window {
                id,
                rect,
                mode: Mode::Normal,
                minimized: false,
                restore: None,
                beneath: Mode::Normal,
                place,
                parent,
                modal: false,
            },
        );
        self.stack_mut(place).push(id);
        self.history.insert(0, id);
        // A dialog showing up brings a minimized parent back.
        self.set_minimized(id, false);
        self.raise(id);
        rect
    }

    /// Tells the time, for the cascade to know whether it has been used
    /// lately.
    pub fn set_now(&mut self, now: Instant) {
        self.now = now;
    }

    /// Places a window that has no place of its own: a step down and to
    /// the right of the one placed before, unless it would reach past an
    /// edge, and then at the top again, a little further right. Where a
    /// window of the place already stands, the next place is taken, so
    /// as not to hide it.
    fn cascade_rect(&mut self, place: Place, size: Size) -> Rect {
        let stale = self
            .cascade
            .last
            .is_none_or(|last| self.now.saturating_duration_since(last) > CASCADE_MEMORY);
        if stale {
            self.cascade = Cascade::START;
        }
        let usable = self.area(place);
        let stack = self.stack(place).iter();
        let standing: Vec<Point> = stack.map(|id| self.windows[id].rect.origin()).collect();
        let taken = |rect: Rect| standing.contains(&rect.origin());
        // However full the screen is, it ends: after this many places,
        // the next one is taken all the same.
        let mut tries = 64;
        loop {
            let Cascade { step, shift, .. } = self.cascade;
            let rect = Rect::new(
                usable.x + shift + step * CASCADE_STEP,
                usable.y + step * CASCADE_STEP,
                size.w,
                size.h,
            );
            let beyond = rect.right() > usable.right() || rect.bottom() > usable.bottom();
            if beyond && (step, shift) != (0, 0) {
                // Back to the top, a little further right; and from the
                // very top left once even that would reach past an edge.
                self.cascade.step = 0;
                self.cascade.shift = shift + CASCADE_SHIFT;
                if self.cascade.shift + size.w > usable.w || step == 0 {
                    self.cascade.shift = 0;
                }
                continue;
            }
            self.cascade.step = step + 1;
            tries -= 1;
            if tries == 0 || !taken(rect) {
                self.cascade.last = Some(self.now);
                return rect;
            }
        }
    }

    /// Where a window stands in its normal state, and how large it is
    /// then, from the top left of the usable area of the screen it is on:
    /// what a window that takes its place later is put at, and the size it
    /// goes back to if it opens maximized.
    pub fn placement(&self, id: WindowId) -> Option<Rect> {
        let window = self.windows.get(&id)?;
        let rect = match window.mode {
            Mode::Normal => window.rect,
            _ => window.restore.unwrap_or(window.rect),
        };
        let usable = self.area(window.place);
        Some(rect.translate(-usable.x, -usable.y))
    }

    /// Removes a window. Its children become children of its parent.
    pub fn remove(&mut self, id: WindowId) {
        let Some(window) = self.windows.remove(&id) else {
            return;
        };
        let mut orphans = Vec::new();
        for other in self.windows.values_mut() {
            if other.parent == Some(id) {
                other.parent = window.parent;
                orphans.push(other.id);
            }
        }
        self.stack_mut(window.place).retain(|&other| other != id);
        self.history.retain(|&other| other != id);
        self.left.remove(&id);
        for orphan in orphans {
            self.follow_parent(orphan);
        }
    }

    /// The outermost ancestor of a window.
    pub fn root(&self, mut id: WindowId) -> WindowId {
        while let Some(parent) = self.windows.get(&id).and_then(|window| window.parent) {
            id = parent;
        }
        id
    }

    fn is_descendant(&self, mut id: WindowId, ancestor: WindowId) -> bool {
        loop {
            if id == ancestor {
                return true;
            }
            match self.windows.get(&id).and_then(|window| window.parent) {
                Some(parent) => id = parent,
                None => return false,
            }
        }
    }

    /// Brings a window to the front, together with the tree of parents and
    /// children it belongs to. Within the tree children stay above parents.
    pub fn raise(&mut self, id: WindowId) {
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        let place = window.place;
        let root = self.root(id);
        let stack = std::mem::take(self.stack_mut(place));
        let (tree, mut rest): (Vec<_>, Vec<_>) = stack
            .into_iter()
            .partition(|&other| self.is_descendant(other, root));
        // Within the tree, the window itself and its children go on top.
        let (front, back): (Vec<_>, Vec<_>) = tree
            .into_iter()
            .partition(|&other| self.is_descendant(other, id));
        rest.extend(back);
        rest.extend(front);
        *self.stack_mut(place) = rest;
    }

    /// Gives a window the focus: shows its workspace on the primary
    /// screen if it is on one, turns to the screen it is on, restores the
    /// window if it was minimized and brings it to the front.
    pub fn focus(&mut self, id: WindowId) {
        let id = self.modal_end(id);
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        let place = window.place;
        if let Place::Workspace(workspace) = place {
            self.active = workspace;
        }
        let screen = self.screen_for(place).id;
        self.set_current(screen);
        self.set_minimized(id, false);
        self.raise(id);
        self.history.retain(|&other| other != id);
        self.history.insert(0, id);
    }

    /// The window that has the keyboard focus.
    pub fn focused(&self) -> Option<WindowId> {
        // Which a dialog that came later may have taken from it.
        self.focus_order().next().map(|id| self.modal_end(id))
    }

    /// Whether a window shows and has the focus, or one it belongs
    /// together with does.
    pub fn has_focus(&self, id: WindowId) -> bool {
        let shows = self
            .windows
            .get(&id)
            .is_some_and(|window| !window.minimized);
        let first = self.focus_order().next();
        shows && first.is_some_and(|first| self.root(first) == self.root(id))
    }

    /// The modal dialog of a window, the one in front if there are
    /// several, whether it shows or not.
    pub fn modal_child(&self, id: WindowId) -> Option<WindowId> {
        let stack = self.stack(self.windows.get(&id)?.place);
        let modal = |other: &&WindowId| {
            let other = &self.windows[*other];
            other.modal && other.parent == Some(id)
        };
        stack.iter().rev().find(modal).copied()
    }

    /// Where the focus goes when a window is to have it: to its modal
    /// dialog, and that dialog's own, and so on.
    fn modal_end(&self, mut id: WindowId) -> WindowId {
        while let Some(child) = self.modal_child(id) {
            id = child;
        }
        id
    }

    /// The window a modal dialog is for, and the one that is for, and so
    /// on: what goes out of sight with it, and what the overview shows it
    /// with. A window that is no modal dialog is its own.
    pub fn modal_start(&self, mut id: WindowId) -> WindowId {
        while let Some(window) = self.windows.get(&id)
            && let (true, Some(parent)) = (window.modal, window.parent)
        {
            id = parent;
        }
        id
    }

    /// Makes a dialog modal or not. A modal one shows whenever its
    /// parent does.
    pub fn set_modal(&mut self, id: WindowId, modal: bool) {
        let Some(window) = self.windows.get_mut(&id) else {
            return;
        };
        window.modal = modal;
        self.follow_parent(id);
        self.raise(id);
    }

    /// After a window got another parent or became modal: a modal one
    /// shows exactly when its parent does, and a window that shows has
    /// its parents showing too.
    fn follow_parent(&mut self, id: WindowId) {
        let window = &self.windows[&id];
        let parent = window.parent.and_then(|parent| self.windows.get(&parent));
        let minimized = match parent {
            Some(parent) if window.modal => parent.minimized,
            _ => window.minimized,
        };
        // Out of sight, the window and what belongs to it are already.
        if !(minimized && window.minimized) {
            self.set_minimized(id, minimized);
        }
    }

    /// The window in front on a screen: the one that had the focus there
    /// last.
    pub fn front(&self, screen: ScreenId) -> Option<WindowId> {
        self.screen(screen)?;
        self.front_of(self.shown(screen))
    }

    /// The window in front of a place, whether or not it shows.
    pub fn front_of(&self, place: Place) -> Option<WindowId> {
        let on = |id: &&WindowId| {
            let window = &self.windows[id];
            window.place == place && !window.minimized
        };
        self.history.iter().find(on).copied()
    }

    /// The windows that can take the focus, of every place that shows,
    /// most recently focused first.
    pub fn focus_order(&self) -> impl Iterator<Item = WindowId> + '_ {
        let shown = |id: &WindowId| {
            let window = &self.windows[id];
            !window.minimized && self.shows(window.place)
        };
        self.history.iter().copied().filter(shown)
    }

    /// Every window of the places that show, most recently focused first,
    /// minimized ones included.
    pub fn switcher_order(&self) -> Vec<WindowId> {
        let shown = |id: &&WindowId| self.shows(self.windows[*id].place);
        self.history.iter().filter(shown).copied().collect()
    }

    /// The windows to draw, back to front: those of every place that
    /// shows, the screen that has the focus in front.
    pub fn visible(&self) -> impl DoubleEndedIterator<Item = &Window> + '_ {
        let others = (0..self.screens.len()).filter(|&index| index != self.current);
        let screens = others.chain([self.current]);
        let stacks = screens.map(|index| self.stack(self.shown(self.screens[index].id)));
        let windows = stacks.flatten().map(|id| &self.windows[id]);
        let shown: Vec<&Window> = windows.filter(|window| !window.minimized).collect();
        shown.into_iter()
    }

    /// The windows of a place that are not out of sight, back to front,
    /// whether it shows or not.
    pub fn on(&self, place: Place) -> impl Iterator<Item = &Window> + '_ {
        let windows = self.stack(place).iter().map(|id| &self.windows[id]);
        windows.filter(|window| !window.minimized)
    }

    /// The windows that are minimized, wherever they are, back to front
    /// on each place.
    pub fn minimized(&self) -> impl Iterator<Item = &Window> + '_ {
        let mut fixed: Vec<&ScreenId> = self.fixed.keys().collect();
        fixed.sort();
        let fixed = fixed.into_iter().map(|id| &self.fixed[id]);
        let stacks = self.workspaces.iter().chain(fixed).flatten();
        let windows = stacks.map(|id| &self.windows[id]);
        windows.filter(|window| window.minimized)
    }

    /// Minimizes or restores a window. Minimizing takes the children
    /// along, and a modal dialog takes what it is for along; restoring
    /// takes the parents along, and with each window its modal dialogs.
    pub fn set_minimized(&mut self, id: WindowId, minimized: bool) {
        let ids: Vec<WindowId> = self.windows.keys().copied().collect();
        if minimized {
            let id = self.modal_start(id);
            let hidden: Vec<WindowId> = ids
                .into_iter()
                .filter(|&other| self.is_descendant(other, id))
                .collect();
            for other in hidden {
                self.windows.get_mut(&other).unwrap().minimized = true;
                // Out of sight, back of the queue.
                self.history.retain(|&entry| entry != other);
                self.history.push(other);
            }
            return;
        }
        let mut shown: Vec<WindowId> = ids
            .iter()
            .copied()
            .filter(|&other| self.is_descendant(id, other))
            .collect();
        let mut index = 0;
        while let Some(&parent) = shown.get(index) {
            let dialog = |other: &WindowId| {
                let other = &self.windows[other];
                other.modal && other.parent == Some(parent)
            };
            let dialogs: Vec<WindowId> = ids.iter().copied().filter(dialog).collect();
            shown.extend(dialogs);
            index += 1;
        }
        for other in shown {
            self.windows.get_mut(&other).unwrap().minimized = false;
        }
    }

    /// Changes how a window fills the screen it is on. Returns the
    /// rectangle the window should take.
    pub fn set_mode(&mut self, id: WindowId, mode: Mode) -> Option<Rect> {
        let filled = mode_rect(self.screen_of(id), mode);
        let window = self.windows.get_mut(&id)?;
        if window.mode == Mode::Normal && mode != Mode::Normal {
            window.restore = Some(window.rect);
        }
        if mode == Mode::Fullscreen && window.mode != Mode::Fullscreen {
            window.beneath = window.mode;
        }
        let rect = match filled {
            Some(rect) => rect,
            None => window.restore.take().unwrap_or(window.rect),
        };
        window.mode = mode;
        Some(rect)
    }

    /// Sets what a fullscreen window goes back to when it stops being
    /// fullscreen.
    pub fn set_beneath(&mut self, id: WindowId, mode: Mode) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.beneath = mode;
        }
    }

    /// Overrides the rectangle a window returns to when it leaves maximized
    /// or fullscreen.
    pub fn set_restore(&mut self, id: WindowId, rect: Rect) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.restore = Some(rect);
        }
    }

    /// Makes a window the child of another one in the same place, or of
    /// none. A request that would create a cycle is ignored.
    pub fn set_parent(&mut self, id: WindowId, parent: Option<WindowId>) {
        let parent = parent.filter(|&parent| {
            let same_place = match (self.windows.get(&id), self.windows.get(&parent)) {
                (Some(window), Some(parent)) => window.place == parent.place,
                _ => false,
            };
            same_place && !self.is_descendant(parent, id)
        });
        let Some(window) = self.windows.get_mut(&id) else {
            return;
        };
        window.parent = parent;
        // Re-establish "children above parents" and "no child of a
        // minimized parent is showing".
        self.follow_parent(id);
        self.raise(id);
    }

    /// Sets the rectangle of a window as it really is on screen. A
    /// window that is up to the user, shows, and has its middle on
    /// another screen than before is in the place that screen shows from
    /// then on, with the windows that belong to it.
    pub fn set_rect(&mut self, id: WindowId, rect: Rect) {
        self.settle_rect(id, rect, Self::put_on_screen);
    }

    /// Sets the rectangle of a window, which is put on another screen, if
    /// it is on another then, in the way given.
    fn settle_rect(&mut self, id: WindowId, rect: Rect, put: fn(&mut Self, WindowId, ScreenId)) {
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        if window.mode != Mode::Normal {
            self.windows.get_mut(&id).expect("just found").rect = rect;
            return;
        }
        let mut screen = *self.screen_for(window.place);
        // What belongs to another window stays with that one.
        if self.shows(window.place) {
            let middle = Point::new(rect.x + rect.w / 2, rect.y + rect.h / 2);
            screen = self.screen_containing(middle).copied().unwrap_or(screen);
            if window.parent.is_none() {
                put(self, id, screen.id);
            }
        }
        let window = self.windows.get_mut(&id).expect("just found");
        window.rect = keep_reachable(rect, screen.usable);
    }

    pub fn move_to(&mut self, id: WindowId, origin: Point) {
        if let Some(window) = self.windows.get(&id) {
            let rect = Rect::from_parts(origin, window.rect.size());
            self.set_rect(id, rect);
        }
    }

    /// Moves a window that is dragged by a pointer. The left, right and
    /// bottom edges of the screen the pointer is on draw the window in as
    /// it comes near and hold it for a little before it goes out past
    /// them; an edge another screen begins at is on the way there, and
    /// does neither.
    pub fn drag_to(&mut self, id: WindowId, origin: Point, pointer: Point) {
        let Some(window) = self.windows.get(&id) else {
            return;
        };
        let screen = self.screen_at(pointer);
        let (rect, area) = (screen.rect, screen.usable);
        let outer = |x: i32, y: i32| self.screen_containing(Point::new(x, y)).is_none();
        let mut frame = Rect::from_parts(origin, window.rect.size());
        // Of the left and right edges, the one that moves it more.
        let left = if outer(rect.x - 1, pointer.y) {
            let past = area.x - frame.x;
            past - pull(past)
        } else {
            0
        };
        let right = if outer(rect.right(), pointer.y) {
            let past = frame.right() - area.right();
            pull(past) - past
        } else {
            0
        };
        frame.x += if left.abs() >= right.abs() {
            left
        } else {
            right
        };
        if outer(pointer.x, rect.bottom()) {
            let past = frame.bottom() - area.bottom();
            frame.y += pull(past) - past;
        }
        self.settle_rect(id, frame, Self::move_to_screen);
    }

    /// Shows a workspace on the primary screen. The other screens go on
    /// showing what they do.
    pub fn switch_workspace(&mut self, workspace: usize) {
        if workspace < self.workspaces.len() {
            self.active = workspace;
        }
    }

    /// Puts a window, with its whole tree, in another place, where it is
    /// in front of the others. Where it is on screen stays as it is.
    fn transfer(&mut self, id: WindowId, place: Place) -> Vec<WindowId> {
        let root = self.root(id);
        let from = self.windows[&id].place;
        let stack = std::mem::take(self.stack_mut(from));
        let (tree, rest): (Vec<_>, Vec<_>) = stack
            .into_iter()
            .partition(|&other| self.is_descendant(other, root));
        *self.stack_mut(from) = rest;
        self.put(tree.clone(), place);
        tree
    }

    /// Windows the user put somewhere stay there, whatever screen comes
    /// back.
    fn forget_left(&mut self, ids: &[WindowId]) {
        for id in ids {
            self.left.remove(id);
        }
    }

    /// Moves a window, with its whole tree, to another workspace. One
    /// that was on a screen of its own goes to the same place on the
    /// primary one. Returns the windows that moved or changed size.
    pub fn move_to_workspace(&mut self, id: WindowId, workspace: usize) -> Vec<WindowId> {
        let Some(from) = self.windows.get(&id).map(|window| window.place) else {
            return Vec::new();
        };
        let place = Place::Workspace(workspace);
        if workspace >= self.workspaces.len() || from == place {
            return Vec::new();
        }
        let tree = self.transfer(id, place);
        self.forget_left(&tree);
        let (old, new) = (*self.screen_for(from), *self.primary());
        if old.id == new.id {
            return Vec::new();
        }
        let (dx, dy) = (new.rect.x - old.rect.x, new.rect.y - old.rect.y);
        let mut changed = Vec::new();
        for member in tree {
            let window = self.windows.get_mut(&member).expect("moved windows exist");
            window.restore = window.restore.map(|rect| rect.translate(dx, dy));
            let rect = mode_rect(&new, window.mode)
                .unwrap_or_else(|| keep_reachable(window.rect.translate(dx, dy), new.usable));
            if rect != window.rect {
                window.rect = rect;
                changed.push(member);
            }
        }
        changed.sort();
        changed
    }

    /// Puts a window in the place a screen shows, where it is. The focus
    /// goes along with a window that has it.
    pub fn move_to_screen(&mut self, id: WindowId, screen: ScreenId) {
        let (Some(window), Some(_)) = (self.windows.get(&id), self.screen(screen)) else {
            return;
        };
        let place = self.shown(screen);
        if window.place == place {
            return;
        }
        let focused = self.focused();
        let tree = self.transfer(id, place);
        self.forget_left(&tree);
        if let Some(focused) = focused.filter(|focused| tree.contains(focused)) {
            self.focus(focused);
        }
    }

    /// Puts a window in the place a screen shows because its program
    /// would have it there, which is not to get in the user's way. One
    /// that has the focus is moved as by the user. Any other goes in
    /// front of what is there, but for a window that fills the screen and
    /// the one that has the focus: it goes behind those, and the focus
    /// comes to it after them.
    pub fn put_on_screen(&mut self, id: WindowId, screen: ScreenId) {
        if self.has_focus(id) {
            return self.move_to_screen(id, screen);
        }
        let (Some(window), Some(_)) = (self.windows.get(&id), self.screen(screen)) else {
            return;
        };
        let place = self.shown(screen);
        if window.place == place {
            return;
        }
        let first = self.focus_order().next();
        let stack = self.stack(place);
        let fills = |other: &&WindowId| {
            let other = &self.windows[*other];
            other.mode == Mode::Fullscreen && !other.minimized
        };
        let kept = [stack.iter().rfind(fills).copied(), first];
        // Where the windows begin that one of these belongs together with.
        let begins = |kept: WindowId| {
            let root = self.root(kept);
            stack.iter().position(|&other| self.root(other) == root)
        };
        let at = kept.into_iter().flatten().filter_map(begins).min();
        let at = at.unwrap_or(stack.len());

        let tree = self.transfer(id, place);
        self.forget_left(&tree);
        self.stack_mut(place)[at..].rotate_right(tree.len());
        let shows = |id: &WindowId| !self.windows[id].minimized;
        let above = self.stack(place)[at + tree.len()..].iter().copied();
        let ahead: Vec<WindowId> = above.filter(shows).chain(first).collect();
        let (moved, mut history): (Vec<_>, Vec<_>) = self
            .history
            .iter()
            .partition(|id| tree.contains(id) && shows(id));
        let last = history.iter().rposition(|id| ahead.contains(id));
        let turn = last.map_or(0, |last| last + 1);
        history.splice(turn..turn, moved);
        self.history = history;
    }
}

fn mode_rect(screen: &Screen, mode: Mode) -> Option<Rect> {
    let usable = screen.usable;
    let half = usable.w / 2;
    match mode {
        Mode::Normal => None,
        Mode::Maximized => Some(usable),
        Mode::Fullscreen => Some(screen.rect),
        Mode::Half(Side::Left) => Some(Rect::new(usable.x, usable.y, half, usable.h)),
        Mode::Half(Side::Right) => {
            let x = usable.x + half;
            Some(Rect::new(x, usable.y, usable.w - half, usable.h))
        }
    }
}

/// How far past an edge a window shows that is dragged this far past it
/// (short of it when less than nothing). The pieces meet at the same
/// place and slope, and the curves between are ones that never turn
/// back, so the window neither leaps nor shakes on the way.
fn pull(past: i32) -> i32 {
    let past = f64::from(past);
    let shown = if past <= -REACH || past >= HOLD + BACK {
        past
    } else if past < -AHEAD {
        hermite(past, (-REACH, -REACH, 1.0), (-AHEAD, -GIVE * AHEAD, GIVE))
    } else if past <= HOLD {
        GIVE * past
    } else {
        hermite(
            past,
            (HOLD, GIVE * HOLD, GIVE),
            (HOLD + BACK, HOLD + BACK, 1.0),
        )
    };
    shown.round() as i32
}

/// The cubic from one point to another, leaving the first and coming to
/// the second at the slopes given with them.
fn hermite(x: f64, (x0, y0, m0): (f64, f64, f64), (x1, y1, m1): (f64, f64, f64)) -> f64 {
    let length = x1 - x0;
    let t = (x - x0) / length;
    let (t2, t3) = (t * t, t * t * t);
    (2.0 * t3 - 3.0 * t2 + 1.0) * y0
        + (t3 - 2.0 * t2 + t) * length * m0
        + (3.0 * t2 - 2.0 * t3) * y1
        + (t3 - t2) * length * m1
}

/// Moves a rectangle so that its top edge is inside the area and a piece of
/// it remains inside horizontally: the title bar can always be grabbed. Of
/// one smaller than that piece, all of it is the piece.
fn keep_reachable(mut rect: Rect, area: Rect) -> Rect {
    let (wide, high) = (MIN_VISIBLE.min(rect.w), MIN_VISIBLE.min(rect.h));
    rect.y = rect.y.clamp(area.y, (area.bottom() - high).max(area.y));
    let min_x = area.x + wide - rect.w;
    let max_x = area.right() - wide;
    rect.x = rect.x.clamp(min_x.min(max_x), max_x.max(min_x));
    rect
}
