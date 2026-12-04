//! `pointer-constraints` and `relative-pointer`: a client keeps the
//! pointer where it is, or within a part of a surface, and is told how
//! far the mouse was moved rather than where the pointer went. A game
//! turns its view that way, and a program that draws its own handles
//! keeps the pointer on them.
//!
//! A constraint is asked for at any time and holds when the compositor
//! lets it: while the pointer is on the surface, within the part named,
//! and the window the surface belongs to has the focus. Turning to
//! another window ends it, which is how the user gets the pointer back
//! from a program that would not let go. How the pointer moves under a
//! constraint is in [`crate::input`].

use protocols::pointer_constraints_v1::zwp_pointer_constraints_v1::{Error, Lifetime};
use protocols::pointer_constraints_v1::{
    ZwpConfinedPointerV1, ZwpLockedPointerV1, ZwpPointerConstraintsV1, zwp_confined_pointer_v1,
    zwp_locked_pointer_v1, zwp_pointer_constraints_v1,
};
use protocols::relative_pointer_v1::{
    ZwpRelativePointerManagerV1, ZwpRelativePointerV1, zwp_relative_pointer_manager_v1,
    zwp_relative_pointer_v1,
};
use protocols::wayland::{WlPointer, WlRegion, WlSurface};
use wire::{Bind, Fixed};

use crate::geometry::{Point, Rect};
use crate::protocol::compositor::Region;
use crate::state::State;

/// The object a constraint was asked for through, which says what kind
/// it is.
#[derive(Clone, PartialEq)]
enum Handle {
    /// The pointer stays where it is.
    Locked(ZwpLockedPointerV1),
    /// The pointer stays within a part of the surface.
    Confined(ZwpConfinedPointerV1),
}

pub struct Constraint {
    handle: Handle,
    surface: WlSurface,
    /// The part of the surface it is about; `None` is all of it.
    region: Option<Region>,
    /// Where the client shows the pointer while it is locked, which is
    /// where it is put when the client lets go.
    hint: Option<(f64, f64)>,
    /// What the client said of those two since the surface was last
    /// committed.
    pending_region: Option<Option<Region>>,
    pending_hint: Option<(f64, f64)>,
    /// It holds again after it ended, whenever it can.
    persistent: bool,
    active: bool,
}

/// What a commit of its surface makes so of a constraint.
#[derive(Default)]
pub(crate) struct ConstraintCommit {
    region: Option<Option<Region>>,
    hint: Option<(f64, f64)>,
}

impl ConstraintCommit {
    /// Adds a later commit on top of this one.
    pub(crate) fn merge(&mut self, later: Self) {
        let Self { region, hint } = later;
        self.region = region.or(self.region.take());
        self.hint = hint.or(self.hint);
    }
}

/// The place in some rectangles that is nearest to a point.
fn nearest(rects: &[Rect], x: f64, y: f64) -> Option<(f64, f64)> {
    let within = |rect: &Rect| {
        (
            x.clamp(f64::from(rect.x), f64::from(rect.right() - 1)),
            y.clamp(f64::from(rect.y), f64::from(rect.bottom() - 1)),
        )
    };
    let away = |&(near_x, near_y): &(f64, f64)| (near_x - x).powi(2) + (near_y - y).powi(2);
    let places = rects.iter().filter(|rect| !rect.is_empty()).map(within);
    places.min_by(|a, b| away(a).total_cmp(&away(b)))
}

impl State {
    /// Where the pointer goes when it is moved to a place: there, or as
    /// near to it as the constraint that holds lets it. `None` when it is
    /// to stay where it is.
    pub(crate) fn constrained(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let active = self.constraints.iter().find(|constraint| constraint.active);
        let (Some(constraint), Some(focus)) = (active, &self.seat.focus) else {
            return Some((x, y));
        };
        if matches!(constraint.handle, Handle::Locked(_)) {
            return None;
        }
        let origin = (f64::from(focus.origin.x), f64::from(focus.origin.y));
        let (x, y) = nearest(&self.reach(constraint), x - origin.0, y - origin.1)?;
        Some((x + origin.0, y + origin.1))
    }

    /// The part of its surface a constraint is about, where the surface
    /// takes input, as rectangles that do not overlap.
    fn reach(&self, constraint: &Constraint) -> Vec<Rect> {
        let Some(surface) = self.surfaces.get(&constraint.surface) else {
            return Vec::new();
        };
        let all = Rect::from_parts(Point::default(), surface.size());
        let input = match &surface.current.input_region {
            Some(region) => region.rects(all),
            None => vec![all],
        };
        match &constraint.region {
            Some(region) => input.iter().flat_map(|part| region.rects(*part)).collect(),
            None => input,
        }
    }

    /// Lets the constraint hold that can, and ends the one that no longer
    /// can, after the pointer went elsewhere, the focus did, or a client
    /// said something new.
    pub(crate) fn sync_constraint(&mut self) {
        let focused = self.wm.focused();
        let on = self.seat.focus.as_ref();
        let on = on.filter(|focus| focus.window.is_some() && focus.window == focused);
        let wanted = on.and_then(|focus| {
            let of_surface = |constraint: &&Constraint| constraint.surface == focus.surface;
            let constraint = self.constraints.iter().find(of_surface)?;
            // One that holds goes on holding; one that does not begins
            // with the pointer in the part it is about.
            let point = self.seat.pointer_point();
            let (x, y) = (point.x - focus.origin.x, point.y - focus.origin.y);
            let inside = || {
                self.reach(constraint)
                    .iter()
                    .any(|rect| rect.contains(x, y))
            };
            (constraint.active || inside()).then(|| constraint.handle.clone())
        });
        let active = |constraint: &Constraint| constraint.active;
        let held = self.constraints.iter().position(active);
        if wanted.as_ref() == held.map(|index| &self.constraints[index].handle) {
            return;
        }
        if let Some(index) = held {
            let constraint = &mut self.constraints[index];
            constraint.active = false;
            match &constraint.handle {
                Handle::Locked(locked) => locked.unlocked(),
                Handle::Confined(confined) => confined.unconfined(),
            }
            if !constraint.persistent {
                // The object is of no more use to its client.
                self.constraints.remove(index);
            }
        }
        let of_wanted = |constraint: &&mut Constraint| Some(&constraint.handle) == wanted.as_ref();
        if let Some(constraint) = self.constraints.iter_mut().find(of_wanted) {
            constraint.active = true;
            match &constraint.handle {
                Handle::Locked(locked) => locked.locked(),
                Handle::Confined(confined) => confined.confined(),
            }
        }
    }

    /// What the client said of the constraint on a surface since the
    /// surface was last committed, for the commit there is now.
    pub(crate) fn take_constraint(&mut self, surface: &WlSurface) -> ConstraintCommit {
        let of_surface = |constraint: &&mut Constraint| constraint.surface == *surface;
        let constraint = self.constraints.iter_mut().find(of_surface);
        constraint.map_or_else(ConstraintCommit::default, |constraint| ConstraintCommit {
            region: constraint.pending_region.take(),
            hint: constraint.pending_hint.take(),
        })
    }

    /// A commit of the surface takes effect: what it says of the
    /// constraint on it is so from now on.
    pub(crate) fn constraint_committed(&mut self, surface: &WlSurface, commit: ConstraintCommit) {
        let of_surface = |constraint: &&mut Constraint| constraint.surface == *surface;
        let Some(constraint) = self.constraints.iter_mut().find(of_surface) else {
            return;
        };
        if let Some(hint) = commit.hint {
            constraint.hint = Some(hint);
        }
        if let Some(region) = commit.region {
            constraint.region = region;
            self.sync_constraint();
        }
    }

    /// Forgets a surface that is going away.
    pub(crate) fn constraint_surface_destroyed(&mut self, surface: &WlSurface) {
        self.constraints
            .retain(|constraint| constraint.surface != *surface);
    }

    fn constrain(
        &mut self,
        manager: &ZwpPointerConstraintsV1,
        handle: Handle,
        surface: WlSurface,
        region: Option<WlRegion>,
        lifetime: Lifetime,
    ) -> wire::Result {
        let of_surface = |constraint: &Constraint| constraint.surface == surface;
        if self.constraints.iter().any(of_surface) {
            let message = "the pointer is constrained on the surface already";
            return Err(manager.error(Error::AlreadyConstrained, message));
        }
        self.constraints.push(Constraint {
            handle,
            surface,
            // The region is copied, as those of the surface itself are.
            region: region.map(|region| self.regions[&region].clone()),
            hint: None,
            pending_region: None,
            pending_hint: None,
            persistent: lifetime == Lifetime::Persistent,
            active: false,
        });
        self.sync_constraint();
        Ok(())
    }

    fn constraint_mut(&mut self, handle: &Handle) -> Option<&mut Constraint> {
        let of_handle = |constraint: &&mut Constraint| constraint.handle == *handle;
        self.constraints.iter_mut().find(of_handle)
    }

    fn set_constraint_region(&mut self, handle: &Handle, region: Option<WlRegion>) {
        let region = region.map(|region| self.regions[&region].clone());
        if let Some(constraint) = self.constraint_mut(handle) {
            constraint.pending_region = Some(region);
        }
    }

    /// The client gave a constraint up. Out of a lock the pointer shows
    /// again where the client had it shown, if it said where.
    fn constraint_gone(&mut self, handle: &Handle) {
        let of_handle = |constraint: &Constraint| constraint.handle == *handle;
        let Some(index) = self.constraints.iter().position(of_handle) else {
            return;
        };
        let gone = self.constraints.remove(index);
        if !gone.active {
            return;
        }
        let on =
            |rect: &Rect, (x, y): (f64, f64)| rect.contains(x.floor() as i32, y.floor() as i32);
        if let (Some(hint), Some(focus)) = (gone.hint, &self.seat.focus)
            && self.reach(&gone).iter().any(|rect| on(rect, hint))
        {
            let (x, y) = hint;
            let origin = focus.origin;
            self.seat.position = (f64::from(origin.x) + x, f64::from(origin.y) + y);
        }
        self.update_pointer_focus(self.time_ms());
    }
}

impl Bind<ZwpPointerConstraintsV1> for State {}

impl zwp_pointer_constraints_v1::Requests for State {
    fn lock_pointer(
        &mut self,
        this: &ZwpPointerConstraintsV1,
        id: ZwpLockedPointerV1,
        surface: WlSurface,
        _pointer: WlPointer,
        region: Option<WlRegion>,
        lifetime: Lifetime,
    ) -> wire::Result {
        self.constrain(this, Handle::Locked(id), surface, region, lifetime)
    }

    fn confine_pointer(
        &mut self,
        this: &ZwpPointerConstraintsV1,
        id: ZwpConfinedPointerV1,
        surface: WlSurface,
        _pointer: WlPointer,
        region: Option<WlRegion>,
        lifetime: Lifetime,
    ) -> wire::Result {
        self.constrain(this, Handle::Confined(id), surface, region, lifetime)
    }
}

impl zwp_locked_pointer_v1::Requests for State {
    fn set_cursor_position_hint(
        &mut self,
        this: &ZwpLockedPointerV1,
        surface_x: Fixed,
        surface_y: Fixed,
    ) -> wire::Result {
        if let Some(constraint) = self.constraint_mut(&Handle::Locked(this.clone())) {
            constraint.pending_hint = Some((surface_x.to_f64(), surface_y.to_f64()));
        }
        Ok(())
    }

    fn set_region(&mut self, this: &ZwpLockedPointerV1, region: Option<WlRegion>) -> wire::Result {
        self.set_constraint_region(&Handle::Locked(this.clone()), region);
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwpLockedPointerV1) {
        self.constraint_gone(&Handle::Locked(this.clone()));
    }
}

impl zwp_confined_pointer_v1::Requests for State {
    fn set_region(
        &mut self,
        this: &ZwpConfinedPointerV1,
        region: Option<WlRegion>,
    ) -> wire::Result {
        self.set_constraint_region(&Handle::Confined(this.clone()), region);
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwpConfinedPointerV1) {
        self.constraint_gone(&Handle::Confined(this.clone()));
    }
}

impl Bind<ZwpRelativePointerManagerV1> for State {}

impl zwp_relative_pointer_manager_v1::Requests for State {
    fn get_relative_pointer(
        &mut self,
        _: &ZwpRelativePointerManagerV1,
        id: ZwpRelativePointerV1,
        _pointer: WlPointer,
    ) -> wire::Result {
        self.seat.relative.push(id);
        Ok(())
    }
}

impl zwp_relative_pointer_v1::Requests for State {
    fn destroyed(&mut self, this: &ZwpRelativePointerV1) {
        self.seat.relative.retain(|pointer| pointer != this);
    }
}
