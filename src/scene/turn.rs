//! Turning to another workspace: the workspace a screen showed draws
//! back from it into a card among the others, which lie in a row, the
//! first leftmost; the row slides along until the card of the one it
//! shows now is in the middle, and that comes forward to fill the screen
//! again. A card is the windows of a workspace over a dark pane with
//! round corners, cut off where the screen would end; the layers of the
//! desktop stay as they are. The three steps overlap, so that the turn
//! keeps moving.
//! Fingers swiping on a touchpad can hold a screen part of the way
//! there, the workspaces beside it showing as far as they pulled it,
//! and let go of it to turn or to go back.
//!
//! Like windows that glide, this exists only in what is drawn: the
//! screen shows the other workspace at once. It is none of the effects
//! of [`super::coming`], and nothing about it is for the configuration
//! to say.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use protocols::wlr_layer_shell_v1::zwlr_layer_shell_v1::Layer;

use super::animation::{blend, ease_in_out, ease_out, map_rect};
use super::{DESKTOP_KEYS, GLASS_BLUR, Scene, UI_KEYS};
use crate::geometry::{Rect, Size};
use crate::render::{Element, Texture};
use crate::state::State;
use crate::wm::{Mode, Place, Screen, ScreenId, Window, WindowId};

/// How long a turn takes when windows glide as long as is usual.
pub(super) const LENGTH: Duration = Duration::from_millis(420);
/// How large a card is, to what windows have of its screen, whether the
/// screen turns or shows the overview: the cards beside it show at the
/// edges, a little.
pub const ZOOM: f64 = 0.9;
/// The part of a turn the screen takes to draw back, and the part it
/// takes to come forward again.
pub(super) const ZOOMING: f64 = 0.3;
/// When in a turn the row starts sliding, unless the screen was drawn
/// back already, and when it stops.
const SLIDE_FROM: f64 = 0.15;
const SLIDE_TO: f64 = 0.85;
/// How far apart the cards are, in logical pixels, and how round their
/// corners.
pub const GAP: f64 = 48.0;
const CORNER: f32 = 18.0;
/// How dark the shadow is that a card has inside its edges when the
/// screen is drawn back all the way, faint whatever the theme, and how
/// far in it reaches.
const SHADE: f32 = 0.18;
const SHADE_REACH: f32 = 20.0;
/// How dark the pane of a card is, when there is no wallpaper to be
/// behind its windows, with the screen drawn back all the way.
const PANE: f32 = 0.35;
/// The shadows of the cards, with the number of the screen from bit 8
/// on and the workspace below that, and their panes.
const SHADE_KEYS: u64 = UI_KEYS | (1 << 29);
const PANE_KEYS: u64 = SHADE_KEYS | (1 << 7);
/// What is behind the cards, blurred, with the number of the screen
/// from bit 8 on.
const BACKDROP_KEYS: u64 = UI_KEYS | (1 << 28);
/// How long the picture of what is behind the cards is good for while
/// the wallpaper is said to move ([`State::live_wallpaper`]).
const LIVE: Duration = Duration::from_millis(100);

/// Past an end of the row of workspaces, whether fingers hold a screen
/// turning or the row of cards of its overview: how far they can pull
/// it at most, in cards, however far they go, and how much of what they
/// pull it goes along at first: less and less the further they go, as
/// if on a band that holds it back. Let go of, it slides back.
const STRETCH: f64 = 0.2;
const GIVE: f64 = 0.55;

/// Where the row of cards is drawn that fingers have pulled `pulled`
/// cards along, between its ends: as far, or past them, held back the
/// further it is.
pub(super) fn stretched(pulled: f64, (low, high): (f64, f64)) -> f64 {
    let past = |by: f64| STRETCH * GIVE * by / (STRETCH + GIVE * by);
    match pulled {
        _ if pulled < low => low - past(low - pulled),
        _ if pulled > high => high + past(pulled - high),
        _ => pulled,
    }
}

/// How far fingers have pulled the row of cards that is drawn at `at`:
/// what [`stretched`] makes `at` of, for fingers that take it up again
/// on its way back.
pub(super) fn unstretched(at: f64, (low, high): (f64, f64)) -> f64 {
    let pulled = |shown: f64| {
        let shown = shown.min(STRETCH * 0.999);
        STRETCH * shown / (GIVE * (STRETCH - shown))
    };
    match at {
        _ if at < low => low - pulled(low - at),
        _ if at > high => high + pulled(at - high),
        _ => at,
    }
}

/// A screen in the middle of turning to the workspace it shows.
struct Turn {
    /// The workspaces it turned away from that may still show, or while
    /// fingers hold it those beside it, each with how many cards right
    /// of the card of the workspace it shows it lies: one to either side
    /// for the last it turned away from, further for those it was
    /// turning away from already.
    away: Vec<(usize, i32)>,
    since: Instant,
    /// How far right of their places the windows it turned to began, in
    /// cards: one, to either side, unless it was in the middle of a
    /// turn already. Where fingers hold the screen, how far they would
    /// have pulled it to where they took it from, which past an end is
    /// further than it is drawn ([`stretched`]).
    start: f64,
    /// How far the screen was drawn back when this began: from 0, not
    /// at all, to 1, as far as it goes.
    zoomed: f64,
    /// Where fingers that hold the screen have the card of the workspace
    /// it shows, in cards right of its place: it stays there until they
    /// let go. It is kept where it may go as they pull it, while the
    /// workspaces beside are those of the workspace it shows then, and
    /// not when they let go, by which time it may show another.
    held: Option<f64>,
    /// How far fingers pushing up have the windows on their way to where
    /// the overview lays them out ([`super::overview`]): a little, as
    /// they push against how far it takes to get there. Let go of, it
    /// goes back as the screen comes forward.
    lift: f64,
    /// The window taken along to the workspace it shows, with its
    /// dialogs, by the outermost of them: it draws back and comes
    /// forward with the screen, but stays where it is while the row
    /// slides under it.
    taken: Option<WindowId>,
}

/// How a screen's workspaces are drawn by the frame being drawn.
#[derive(Clone, Copy, Default)]
pub(super) struct Look {
    /// How far right of its place the card of the workspace it shows
    /// is, in cards, each with the gap after it.
    pub offset: f64,
    /// How far the screen is drawn back, from 0 to 1.
    pub zoom: f64,
    /// How far the windows are on their way to where the overview lays
    /// them out in their cards, from 0 to 1.
    pub tiled: f64,
    /// Whether the window in front of the workspace whose card is in the
    /// middle fills the screen ([`State::whole`]).
    pub filled: bool,
}

/// The screens that are turning.
#[derive(Default)]
pub struct Turns(HashMap<ScreenId, Turn>);

/// What is behind the cards of a screen, blurred, as a picture: it is
/// made when the screen begins to draw back and shown until it has come
/// forward again, so that nothing has to be blurred, or drawn in whole,
/// for what goes on in the cards meanwhile.
struct Backdrop {
    texture: Texture,
    /// In physical pixels of the screen.
    size: Size,
    made: Instant,
    /// Counts the times it was made, for telling one from the next.
    version: u64,
}

/// The screens that are drawn back, each with its picture.
#[derive(Default)]
pub struct Backdrops(HashMap<ScreenId, Backdrop>);

impl Turns {
    /// Forgets the turn of a screen, which something else draws now.
    pub(super) fn forget(&mut self, screen: ScreenId) {
        self.0.remove(&screen);
    }
}

impl State {
    /// Does what may have the primary screen show another workspace than
    /// it does, and has it turn to that if it then does. The popups that grabbed
    /// the pointer and the keys go, as they would at a press anywhere
    /// else: what they were opened over is no longer there.
    pub fn turning<R>(&mut self, change: impl FnOnce(&mut Self) -> R) -> R {
        let shown = |state: &Self| {
            let screens = state.wm.screens().iter();
            let shown = screens.map(|screen| (screen.id, state.wm.shown(screen.id)));
            shown.collect::<Vec<_>>()
        };
        let before = shown(self);
        let result = change(self);
        if shown(self) != before {
            self.dismiss_popups();
        }
        for (id, gone) in before {
            let (Some(screen), Place::Workspace(gone)) = (self.wm.screen(id).copied(), gone) else {
                continue;
            };
            let Place::Workspace(shown) = self.wm.shown(id) else {
                continue;
            };
            if shown == gone {
                continue;
            }
            let way = if shown > gone { 1 } else { -1 };
            // An overview slides its own row of cards along.
            if self.overview_turns(id, f64::from(way)) {
                continue;
            }
            // From where what it showed is drawn now, so that nothing
            // jumps when one turn follows another.
            let look = self.look(&screen);
            let earlier = self.turns.0.remove(&id).map(|turn| turn.away);
            // What it was turning away from already keeps going the way
            // it went, a card further from what comes now; whatever
            // what comes now takes the place of is gone.
            let mut away: Vec<(usize, i32)> = earlier.unwrap_or_default();
            for (_, place) in &mut away {
                *place -= way;
            }
            away.retain(|&(workspace, place)| workspace != shown && place != 0 && place != -way);
            away.push((gone, -way));
            let turn = Turn {
                away,
                since: Instant::now(),
                start: look.offset + f64::from(way),
                zoomed: look.zoom,
                held: None,
                lift: look.tiled,
                taken: None,
            };
            self.turns.0.insert(id, turn);
        }
        result
    }

    /// How a screen's workspaces are drawn by the frame being drawn.
    pub(super) fn look(&self, screen: &Screen) -> Look {
        if let Some(look) = self.overview_look(screen.id) {
            return look;
        }
        let look = self.turn_look(screen);
        self.filling(screen, look)
    }

    /// How a screen is drawn as it turns, or as it is when it does not,
    /// but for [`Look::filled`].
    fn turn_look(&self, screen: &Screen) -> Look {
        let Some(turn) = self.turns.0.get(&screen.id) else {
            return Look::default();
        };
        let along = self.along(turn.since, LENGTH);
        let back = turn.zoomed + (1.0 - turn.zoomed) * ease_in_out(along / ZOOMING);
        if let Some(offset) = turn.held {
            let tiled = turn.lift;
            return Look {
                offset,
                zoom: back,
                tiled,
                filled: false,
            };
        }
        let forward = ease_in_out((1.0 - along) / ZOOMING);
        // A row that is moving already goes on at once, slowing down;
        // one that is not starts slowly, as the screen draws back.
        let from = SLIDE_FROM * (1.0 - turn.zoomed);
        let slid = (along - from) / (SLIDE_TO - from);
        let curve = if turn.zoomed < 1.0 {
            ease_in_out
        } else {
            ease_out
        };
        Look {
            offset: turn.start * (1.0 - curve(slid)),
            zoom: back.min(forward),
            tiled: turn.lift * (1.0 - ease_out(along / ZOOMING)),
            filled: false,
        }
    }

    /// A look with whether the window in front of the workspace whose
    /// card is in the middle fills the screen. As the row turns, which
    /// card that is changes while the screen is drawn back, and the one
    /// it shows is in the middle again before it comes forward.
    pub(super) fn filling(&self, screen: &Screen, look: Look) -> Look {
        let way = -look.offset.round() as i32;
        let middle = match way {
            0 => Some(self.wm.shown(screen.id)),
            _ => {
                let turn = self.turns.0.get(&screen.id);
                let away = turn.map(|turn| turn.away.clone());
                let away = away.or_else(|| self.overview_beside(screen));
                let found = away.into_iter().flatten().find(|&(_, at)| at == way);
                found.map(|(workspace, _)| Place::Workspace(workspace))
            }
        };
        let front = middle.and_then(|place| self.wm.front_of(place));
        let front = front.and_then(|window| self.wm.get(window));
        Look {
            filled: front.is_some_and(|window| window.mode == Mode::Fullscreen),
            ..look
        }
    }

    /// Has fingers hold the primary screen, whichever has the focus, drawn
    /// back and pulled sideways by so many cards since they took it, the
    /// workspaces beside the one it shows coming in after it, and the
    /// windows lifted so far towards the overview. They take it from
    /// where it is drawn, which in the middle of a turn is part of the
    /// way. Past the workspace beside, or where there is none, it goes
    /// only a little, held back ([`stretched`]), and slides back when let
    /// go of.
    pub fn hold_turn(&mut self, pulled: f64, lift: f64) {
        let screen = self.wm.primary();
        let (id, shown) = (screen.id, self.wm.active_workspace());
        let count = self.wm.workspace_count();
        // As far as the workspace beside, and past it, or towards where
        // there is none, only a little, held back.
        let low = if shown + 1 < count { -1.0 } else { 0.0 };
        let high = if shown > 0 { 1.0 } else { 0.0 };
        let at = |start: f64| Some(stretched(start + pulled, (low, high)));
        if let Some(turn) = self.turns.0.get_mut(&id).filter(|turn| turn.held.is_some()) {
            turn.held = at(turn.start);
            turn.lift = lift;
            return;
        }
        let look = self.look(screen);
        // Those two away show a little as well, past the one beside.
        let beside = [-2, -1, 1, 2].map(|place| (shown.wrapping_add_signed(place), place as i32));
        let start = unstretched(look.offset, (low, high));
        let turn = Turn {
            away: beside.into_iter().filter(|&(w, _)| w < count).collect(),
            since: Instant::now(),
            start,
            zoomed: look.zoom,
            held: at(start),
            lift,
            taken: None,
        };
        self.turns.0.insert(id, turn);
    }

    /// Moves a window, with its dialogs, to another workspace and turns
    /// to that with it, giving it the focus: rather than going out of
    /// sight, it draws back with the screen, stays where it is while the
    /// row of cards slides under it to the workspace, and comes forward
    /// with that.
    pub(crate) fn move_along(&mut self, window: WindowId, workspace: usize) {
        let changed = self.wm.move_to_workspace(window, workspace);
        self.refit_windows(changed);
        self.focus_window(window);
        let screen = self.wm.screen_of(window).id;
        let root = self.wm.root(window);
        if let Some(turn) = self.turns.0.get_mut(&screen) {
            turn.taken = Some(root);
        }
    }

    /// Lets go of the screen fingers hold: it turns on to a workspace
    /// beside from where they left it, or else goes back to where it was.
    pub fn release_turn(&mut self, to: Option<usize>) {
        if let Some(workspace) = to {
            self.show_workspace(workspace);
        }
        // Not turned, it goes back from where it is drawn.
        let screens = self.wm.screens();
        for screen in screens {
            let look = self.look(screen);
            if let Some(turn) = self.turns.0.get_mut(&screen.id)
                && turn.held.is_some()
            {
                turn.held = None;
                turn.since = Instant::now();
                turn.start = look.offset;
                turn.zoomed = look.zoom;
            }
        }
    }

    /// What a card of a screen stands for, drawn as it looks: what
    /// windows have of the screen, which bars and docks of the desktop
    /// leave them. A window in front that fills the screen has all of
    /// it, though, and makes them give way: then the card stands for the
    /// whole screen drawn forward, and for what windows have of it drawn
    /// back, so that the cards are all as large in the overview, and that
    /// window grows back to fill the screen without being cut to what
    /// the others have on the way.
    pub(super) fn whole(screen: &Screen, look: Look) -> Rect {
        match look.filled {
            true => blend(screen.rect, screen.usable, look.zoom.min(1.0)),
            false => screen.usable,
        }
    }

    /// Where the card of a workspace is that lies so many cards right
    /// of the middle of a screen drawn as it looks: what it stands for,
    /// made smaller.
    pub(super) fn card(screen: &Screen, at: f64, look: Look) -> Rect {
        let (zoom, whole) = (look.zoom, Self::whole(screen, look));
        let scale = 1.0 - (1.0 - ZOOM) * zoom;
        let (w, h) = (f64::from(whole.w) * scale, f64::from(whole.h) * scale);
        let x = f64::from(whole.x) + (f64::from(whole.w) - w) / 2.0 + at * (w + GAP * zoom);
        let y = f64::from(whole.y) + (f64::from(whole.h) - h) / 2.0;
        let (left, top) = (x.round() as i32, y.round() as i32);
        let (right, bottom) = ((x + w).round() as i32, (y + h).round() as i32);
        Rect::new(left, top, right - left, bottom - top)
    }

    /// Takes what was added to a scene from some place on from what a
    /// card stands for on a screen to the card, none of it showing beyond
    /// the card or that, and with the card's corners as round as the
    /// screen is drawn back.
    pub(super) fn into_card(screen: &Screen, card: Rect, look: Look, from: usize, out: &mut Scene) {
        let whole = Self::whole(screen, look);
        if card == whole {
            return;
        }
        let by = card.w as f32 / whole.w.max(1) as f32;
        let shown = card.intersect(whole).unwrap_or_default();
        let zoom = look.zoom;
        for (element, _) in &mut out[from..] {
            let map = |rect| map_rect(rect, whole, card);
            let mut moved = element.clone().mapped(map, by);
            let within = |clip: Rect| clip.intersect(shown).unwrap_or_default();
            moved.clip = Some(moved.clip.map_or(shown, within));
            if zoom > 0.0 && moved.mask.round.is_none() {
                moved = moved.cut_round(card, CORNER * zoom as f32);
            }
            *element = moved;
        }
    }

    /// A window that shows, where its screen has it by now. One being
    /// dragged stays under the pointer, out of the cards, as small over
    /// an overview as the overview has it, and one taken
    /// along to the workspace stays in the middle of the screen while
    /// the cards slide.
    pub(super) fn push_turned(&self, window: &Window, out: &mut Scene) {
        let from = out.len();
        self.push_window(window, out);
        // A modal dialog goes along with what it is for.
        if self.carried() == Some(self.wm.modal_start(window.id)) {
            self.push_carried(window, from, out);
            return;
        }
        let screen = self.wm.screen_of(window.id);
        let look = self.look(screen);
        self.tile(screen, window, look.tiled, from, out);
        let taken = self.turns.0.get(&screen.id).and_then(|turn| turn.taken);
        let at = match taken == Some(self.wm.root(window.id)) {
            true => 0.0,
            false => look.offset,
        };
        let card = Self::card(screen, at, look);
        Self::into_card(screen, card, look, from, out);
    }

    /// The shadow a card has inside its edges, behind the windows, as if
    /// it were sunk into what is around it, while there is a card at all.
    fn push_shade(screen: &Screen, place: Place, card: Rect, look: Look, out: &mut Scene) {
        let zoom = look.zoom;
        if zoom <= 0.0 {
            return;
        }
        let key = SHADE_KEYS | u64::from(screen.id.0) << 8 | card_key(place);
        let dark = [0.0, 0.0, 0.0, SHADE * zoom as f32];
        let corner = CORNER * zoom as f32;
        let shade = Element::inner_shadow(key, card, dark, corner, SHADE_REACH);
        let mut shade = shade.cut_round(card, corner);
        shade.clip = card.intersect(Self::whole(screen, look));
        out.push((shade, None));
    }

    /// What is behind the windows of a card: what is behind them on the
    /// screen, the wallpaper among it, as much of it as is where windows
    /// go, or with nothing there a dark pane that shows some of what is
    /// behind it.
    fn push_card_back(
        &self,
        screen: &Screen,
        place: Place,
        card: Rect,
        look: Look,
        out: &mut Scene,
    ) {
        let zoom = look.zoom;
        if zoom <= 0.0 || self.push_card_desktop(screen, place, card, look, out) {
            return;
        }
        let key = PANE_KEYS | u64::from(screen.id.0) << 8 | card_key(place);
        let dark = [0.0, 0.0, 0.0, PANE * zoom as f32];
        let mut pane = Element::solid(key, card, dark, CORNER * zoom as f32);
        pane.clip = card.intersect(Self::whole(screen, look));
        out.push((pane, None));
    }

    /// The layers of a screen below its windows, the wallpaper among
    /// them, as they are on the screen now, without what they blur
    /// behind themselves.
    fn push_desktop(&self, screen: &Screen, out: &mut Scene) {
        let first = out.len();
        for layer in [Layer::Background, Layer::Bottom] {
            let shown = self.shown_layers(layer);
            for handle in shown.filter(|handle| self.layers[*handle].output == screen.id) {
                self.push_layer(handle, out);
            }
        }
        Self::drop_glass(out, first);
    }

    /// Those layers drawn again on a card of a workspace, as much of
    /// them as is where windows go. Returns whether there were any.
    fn push_card_desktop(
        &self,
        screen: &Screen,
        place: Place,
        card: Rect,
        look: Look,
        out: &mut Scene,
    ) -> bool {
        let first = out.len();
        self.push_desktop(screen, out);
        if out.len() == first {
            return false;
        }
        let whole = Self::whole(screen, look);
        let within = |clip: Rect| clip.intersect(whole).unwrap_or_default();
        for (element, surface) in &mut out[first..] {
            element.key |= DESKTOP_KEYS | card_key(place) << 48;
            element.clip = Some(element.clip.map_or(whole, within));
            // Being shown again small is not being shown: no frame
            // callbacks.
            *surface = None;
        }
        Self::into_card(screen, card, look, first, out);
        true
    }

    /// Makes the picture of what is behind the cards of each screen that
    /// is drawn back, and lets go of those of the others. A picture is
    /// made once and stays as it is, whatever the wallpaper does, unless
    /// the wallpaper is said to move: then it is made again when it is
    /// [`LIVE`] old.
    pub(super) fn prepare_backdrops(&mut self) {
        let screens = self.wm.screens().to_vec();
        let back = |screen: &Screen| {
            self.turns.0.contains_key(&screen.id) || self.overview_look(screen.id).is_some()
        };
        let back: Vec<ScreenId> = screens.iter().filter(|s| back(s)).map(|s| s.id).collect();
        self.backdrops.0.retain(|id, _| back.contains(id));
        for screen in screens.iter().filter(|screen| back.contains(&screen.id)) {
            let Some((size, scale)) = self.output(screen.id).map(|o| (o.pixels, o.scale)) else {
                continue;
            };
            let old = self
                .backdrops
                .0
                .get(&screen.id)
                .filter(|old| old.size == size);
            if old.is_some_and(|old| !self.live_wallpaper || old.made.elapsed() < LIVE) {
                continue;
            }
            let mut desktop = Scene::new();
            self.push_desktop(screen, &mut desktop);
            let Rect { x, y, w, h } = screen.rect;
            let moved = |(element, _): (Element, _)| element.moved(-x, -y);
            let mut elements: Vec<Element> = desktop.into_iter().map(moved).collect();
            elements.push(Element::blurred(0, Rect::new(0, 0, w, h), GLASS_BLUR));
            let [r, g, b] = self.background();
            let (texture, version) = match old {
                Some(old) => (Some(old.texture.clone()), old.version + 1),
                None => (None, 0),
            };
            let Some(renderer) = &mut self.renderer else {
                return;
            };
            let Some(texture) = texture.or_else(|| renderer.create_texture(size).ok()) else {
                continue;
            };
            if renderer
                .render_texture(&texture, scale, [r, g, b, 1.0], &elements)
                .is_ok()
            {
                let made = Instant::now();
                let backdrop = Backdrop {
                    texture,
                    size,
                    made,
                    version,
                };
                self.backdrops.0.insert(screen.id, backdrop);
            }
        }
    }

    /// What is behind the cards of a screen, the desktop's wallpaper,
    /// blurred, showing the more the further the screen is drawn back:
    /// the picture made of it, or without one, blurred as it is drawn.
    fn push_blur(&self, screen: &Screen, zoom: f64, out: &mut Scene) {
        if zoom <= 0.0 {
            return;
        }
        let key = BACKDROP_KEYS | u64::from(screen.id.0) << 8;
        let Some(backdrop) = self.backdrops.0.get(&screen.id) else {
            let blur = Element::blurred(key, screen.rect, GLASS_BLUR * zoom as f32);
            out.push((blur, None));
            return;
        };
        let texture = backdrop.texture.clone();
        let picture = Element::image(key, backdrop.version, screen.rect, texture);
        let mut picture = picture.faded(zoom as f32);
        // A wallpaper that stays as it is need not be drawn behind its
        // picture; one that moves is, so that it is told to go on.
        if zoom >= 1.0 && !self.live_wallpaper {
            picture.opaque = Some(screen.rect);
        }
        out.push((picture, None));
    }

    /// What is behind the windows a screen shows while it turns or has
    /// an overview: the cards of the workspaces it turned away from, or
    /// of those beside, as far as they are on the screen still, and the
    /// pane of the card of what it shows.
    pub(super) fn push_behind(&self, out: &mut Scene) {
        let screens = self.wm.screens();
        for screen in screens {
            let turn = self.turns.0.get(&screen.id);
            let Some(away) = turn
                .map(|turn| turn.away.clone())
                .or_else(|| self.overview_beside(screen))
            else {
                continue;
            };
            let look = self.look(screen);
            let here = Self::card(screen, look.offset, look);
            let away: Vec<(usize, Rect)> = away
                .into_iter()
                .map(|(w, place)| (w, Self::card(screen, look.offset + f64::from(place), look)))
                .filter(|&(_, card)| card.intersect(Self::whole(screen, look)).is_some())
                .collect();
            self.push_blur(screen, look.zoom, out);
            for (workspace, card) in away {
                let place = Place::Workspace(workspace);
                self.push_card_back(screen, place, card, look, out);
                Self::push_shade(screen, place, card, look, out);
                let from = out.len();
                for window in self.wm.on(place) {
                    let first = out.len();
                    self.push_window(window, out);
                    self.tile(screen, window, look.tiled, first, out);
                }
                self.push_minimized(screen, place, look.tiled, out);
                // Nobody is told that these were shown.
                for (_, surface) in &mut out[from..] {
                    *surface = None;
                }
                Self::into_card(screen, card, look, from, out);
            }
            let shown = self.wm.shown(screen.id);
            self.push_card_back(screen, shown, here, look, out);
            Self::push_shade(screen, shown, here, look, out);
            let from = out.len();
            self.push_minimized(screen, shown, look.tiled, out);
            Self::into_card(screen, here, look, from, out);
        }
    }

    /// Forgets the turns that are over by the frame being drawn.
    pub(super) fn settle_turns(&mut self) {
        let mut turns = std::mem::take(&mut self.turns);
        turns
            .0
            .retain(|_, turn| turn.held.is_some() || self.along(turn.since, LENGTH) < 1.0);
        self.turns = turns;
    }

    /// Whether a screen is turning.
    pub fn turns_running(&self) -> bool {
        !self.turns.0.is_empty()
    }
}

/// What tells the card of a place apart from those of others on the same
/// screen, in seven bits: the number of a workspace, or all of them for
/// what a screen other than the primary one has.
fn card_key(place: Place) -> u64 {
    match place {
        Place::Workspace(workspace) => workspace as u64 & 0x7f,
        Place::Screen(_) => 0x7f,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn past_an_end_the_row_is_held_back_more_the_further_it_is_pulled() {
        let ends = (-1.0, 0.0);
        // Between the ends it is where it is pulled.
        assert_eq!(stretched(-0.5, ends), -0.5);
        // Past them it goes along a little at first, and less and less,
        // never as far as the band lets it.
        let mut last = 0.0;
        for step in 1..200 {
            let pulled = f64::from(step) * 0.05;
            let past = stretched(pulled, ends);
            assert!(past > last && past < STRETCH, "{past} after {last}");
            assert!(past - last <= GIVE * 0.05 + 1e-9);
            last = past;
            let back = stretched(-1.0 - pulled, ends);
            assert!((back + 1.0 + past).abs() < 1e-9);
            // Taken up again where it is drawn, it is pulled as far.
            assert!((unstretched(past, ends) - pulled).abs() < 1e-6);
        }
        assert!(last > STRETCH * 0.9);
    }
}
