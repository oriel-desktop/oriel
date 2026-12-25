//! Coming and going: what something does for a moment when it appears,
//! and what is left of it for a moment when it is gone.
//!
//! What an effect looks like is its shader's business
//! ([`crate::effect`]). Here is what is in the middle of one and how far
//! along. Anything that is drawn as a group of things with a box around
//! them can be: a window with its frame, its title and its surfaces, a
//! menu, a surface of a layer with its popups, or a popup, of a layer
//! or a window, by itself. Every part of it is drawn with the same effect, about the
//! whole.
//!
//! What comes is drawn as it is, changes and all, with the effect on
//! top. What goes has nothing left to draw, so what it last looked like
//! is kept, as the things that were drawn of it, until the effect is
//! over.
//!
//! A window that is minimized goes as one that closes does, and one
//! that is brought back comes as one that opens does, each in an
//! effect of its own. There are many ways to either, so none of them
//! says so: each frame, the windows that are minimized are held against
//! those that were at the last.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use super::Scene;
use crate::effect::{self, EffectId};
use crate::geometry::Rect;
use crate::render::{Effect, Element};
use crate::state::State;
use crate::wm::{Window, WindowId};

/// What can come and go with an effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Subject {
    Window(WindowId),
    Menu,
    /// A surface of a layer, by the number of its surface.
    Layer(u64),
    /// A popup, of a surface of a layer or of a window, by the number of
    /// its surface.
    Popup(u64),
    /// What a locked session showed, as it is unlocked.
    Lock,
}

/// Where among the rest of the desktop what is left of something that
/// went is drawn: where it was itself, so that what was in front of it
/// stays so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// Over the windows and under the bar: a window, or a part of the
    /// desktop behind the windows, left over them for the moment it takes.
    Windows,
    /// Over the windows and the bar, under the overlay layer: a part of
    /// the desktop in the top layer, or a popup of anything but the
    /// overlay layer, so that what asks the user something there, or
    /// shows a screen still to choose an area of, hides it as it goes.
    Top,
    /// Over all of it: a part of the overlay layer or a popup of one, and
    /// the compositor's own menu.
    Overlay,
}

/// What is left of something that went.
struct Ghost {
    /// What was drawn of it last, back to front.
    elements: Vec<Element>,
    frame: Rect,
    since: Instant,
    effect: EffectId,
    /// Where it was, and is drawn.
    depth: Depth,
}

/// What is coming, each with since when and in which effect, and what
/// is left of what went.
#[derive(Default)]
pub struct Effects {
    coming: HashMap<Subject, (Instant, EffectId)>,
    ghosts: Vec<Ghost>,
    /// The windows that were minimized by the last frame.
    minimized: HashSet<WindowId>,
}

impl State {
    /// An effect that began at a moment, as it is by the frame being
    /// drawn. `None` when it is over, or there is no such effect.
    fn effect_at(
        &self,
        id: EffectId,
        since: Instant,
        leaving: bool,
        frame: Rect,
    ) -> Option<Effect> {
        let known = effect::get(id)?;
        let time = self.along(since, known.length());
        (time < 1.0).then_some(Effect {
            id,
            time: time as f32,
            leaving,
            frame,
            growth: known.growth,
            shift: known.shift,
        })
    }

    /// Something appears, in an effect if it is given one.
    pub fn comes(&mut self, subject: Subject, effect: Option<EffectId>) {
        if let Some(effect) = effect {
            self.effects
                .coming
                .insert(subject, (Instant::now(), effect));
        }
    }

    /// The effect something that appeared is still in the middle of.
    /// `frame` is where all of it is now.
    pub(crate) fn coming(&self, subject: Subject, frame: Rect) -> Option<Effect> {
        let (since, effect) = *self.effects.coming.get(&subject)?;
        self.effect_at(effect, since, false, frame)
    }

    /// Something is gone, and this is what was drawn of it last: it is
    /// drawn for a moment more, at `depth`, going in an effect if it is
    /// given one.
    pub fn goes(
        &mut self,
        subject: Subject,
        elements: Vec<Element>,
        frame: Rect,
        effect: Option<EffectId>,
        depth: Depth,
    ) {
        self.effects.coming.remove(&subject);
        if let Some(effect) = effect.filter(|_| !elements.is_empty()) {
            self.effects.ghosts.push(Ghost {
                elements,
                frame,
                since: Instant::now(),
                effect,
                depth,
            });
        }
    }

    /// A window was mapped.
    pub fn window_opened(&mut self, window: WindowId) {
        self.comes(Subject::Window(window), self.chosen.open);
    }

    /// A window is about to go for good, and can still be drawn: what
    /// it looks like is kept for the effect.
    pub fn window_closing(&mut self, id: WindowId) {
        if self.wm.visible().any(|window| window.id == id) {
            self.window_goes(id, self.chosen.close);
        }
    }

    /// A window that showed is out of sight, and can still be drawn:
    /// what it looks like is kept for the effect it is given.
    fn window_goes(&mut self, id: WindowId, effect: Option<EffectId>) {
        let subject = Subject::Window(id);
        // As it is, not as far as it had come.
        self.effects.coming.remove(&subject);
        let (Some(window), Some(_)) = (self.wm.get(id), effect) else {
            return;
        };
        // In an overview it is not where it is drawn, and the others take
        // its place there instead.
        if self.in_overview(id) {
            return;
        }
        let frame = self.drawn_at(id, window.rect);
        let mut out: Scene = Vec::new();
        self.push_window(window, &mut out);
        let elements = out.into_iter().map(|(element, _)| element).collect();
        self.goes(subject, elements, frame, effect, Depth::Windows);
    }

    /// Sees which windows were minimized and which were brought back
    /// since the last frame: the former go and the latter come, where a
    /// screen shows them.
    pub(super) fn settle_minimized(&mut self) {
        let now: Vec<&Window> = self.wm.minimized().collect();
        let shows = |window: &Window| self.wm.shows(window.place);
        let before = &self.effects.minimized;
        let gone = now.iter().filter(|window| !before.contains(&window.id));
        let gone = gone.filter(|window| shows(window)).map(|window| window.id);
        let gone: Vec<WindowId> = gone.collect();
        let now: HashSet<WindowId> = now.iter().map(|window| window.id).collect();
        let back = before.difference(&now).copied();
        let back: Vec<WindowId> = back.filter(|&id| self.wm.get(id).is_some()).collect();
        self.effects.minimized = now;
        for id in gone {
            self.window_goes(id, self.chosen.minimize);
        }
        // What the overview shows already does not come again.
        let back: Vec<WindowId> = back
            .into_iter()
            .filter(|&id| !self.in_overview(id))
            .collect();
        for id in back {
            self.comes(Subject::Window(id), self.chosen.restore);
        }
    }

    /// What is left of what went: of the windows over those that are
    /// there, and of what was in front of them where that was.
    pub(super) fn push_ghosts(&self, depth: Depth, out: &mut Scene) {
        for ghost in self.effects.ghosts.iter().filter(|g| g.depth == depth) {
            let effect = self.effect_at(ghost.effect, ghost.since, true, ghost.frame);
            let Some(effect) = effect else {
                continue;
            };
            let parts = ghost.elements.iter().cloned();
            out.extend(parts.map(|part| (part.with_effect(effect), None)));
        }
    }

    /// Forgets the effects that are over by the frame being drawn.
    pub(super) fn settle_effects(&mut self) {
        let over = |state: &State, effect: EffectId, since: Instant| {
            let known = effect::get(effect);
            known.is_none_or(|known| state.along(since, known.length()) >= 1.0)
        };
        let mut effects = std::mem::take(&mut self.effects);
        effects
            .coming
            .retain(|_, (since, effect)| !over(self, *effect, *since));
        effects
            .ghosts
            .retain(|ghost| !over(self, ghost.effect, ghost.since));
        self.effects = effects;
    }

    /// Has `draw` done without what is left of what went, which is put
    /// back after: a picture of the screen is of what is there, and not
    /// of a window that closed a moment ago, as the dialog that let it be
    /// taken often has.
    pub(crate) fn without_ghosts<T>(&mut self, draw: impl FnOnce(&mut Self) -> T) -> T {
        let mut ghosts = std::mem::take(&mut self.effects.ghosts);
        let drawn = draw(self);
        // What went meanwhile goes after what went before.
        ghosts.append(&mut self.effects.ghosts);
        self.effects.ghosts = ghosts;
        drawn
    }

    /// Whether anything is coming or going.
    pub fn effects_running(&self) -> bool {
        !self.effects.coming.is_empty() || !self.effects.ghosts.is_empty()
    }
}
