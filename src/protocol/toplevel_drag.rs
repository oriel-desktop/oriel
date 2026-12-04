//! `xdg-toplevel-drag-v1`: a window that goes along with a drag, so that
//! a tab pulled out of a window can be a window on its way to another.
//!
//! The drag itself stays what it is, in [`super::data_device`]. All this
//! adds is a window that is carried as one being moved is: to the edges
//! it snaps to, and let go the same way
//! whether the drag was dropped or not. What is under the pointer is
//! looked for behind it, or it would only ever be dragged over itself.

use protocols::wayland::WlDataSource;
use protocols::xdg_shell::XdgToplevel;
use protocols::xdg_toplevel_drag_v1::xdg_toplevel_drag_manager_v1::Error as ManagerError;
use protocols::xdg_toplevel_drag_v1::xdg_toplevel_drag_v1::Error;
use protocols::xdg_toplevel_drag_v1::{
    XdgToplevelDragManagerV1, XdgToplevelDragV1, xdg_toplevel_drag_manager_v1, xdg_toplevel_drag_v1,
};
use wire::{Bind, ObjectMap};

use crate::geometry::Point;
use crate::state::State;
use crate::wm::WindowId;

/// A source that is to carry a window, and which one.
pub struct ToplevelDrag {
    manager: XdgToplevelDragManagerV1,
    source: WlDataSource,
    /// The window, mapped or still to be, with where the pointer is on
    /// it, from the corner of what the client calls its geometry.
    attached: Option<(XdgToplevel, Point)>,
}

pub type ToplevelDrags = ObjectMap<XdgToplevelDragV1, ToplevelDrag>;

impl State {
    /// What the drag in progress carries, with its offset.
    fn carrying(&self) -> Option<&(XdgToplevel, Point)> {
        let source = self.data.dragged_source()?;
        let drags = self.toplevel_drags.handles();
        let drag = drags.iter().map(|drag| &self.toplevel_drags[drag]);
        let mut drag = drag.filter(|drag| drag.source == *source);
        drag.find_map(|drag| drag.attached.as_ref())
    }

    /// The window the drag in progress carries, once it is mapped.
    pub(crate) fn dragged_window(&self) -> Option<WindowId> {
        let (toplevel, _) = self.carrying()?;
        self.toplevels.get(toplevel)?.window
    }

    /// The window the drag in progress carries, with how far the corner
    /// of its frame is from the pointer.
    pub(super) fn dragged_offset(&self) -> Option<(WindowId, Point)> {
        let (toplevel, offset) = self.carrying()?;
        let window = self.toplevels.get(toplevel)?.window?;
        let extents = self.toplevel_extents(toplevel);
        let offset = offset.offset(extents.left, extents.top);
        Some((window, offset))
    }

    /// Takes up the window the drag in progress is to carry, now that
    /// there are both: it goes in front and to the pointer.
    pub(super) fn start_carrying(&mut self) {
        let Some(window) = self.dragged_window() else {
            return;
        };
        self.focus_window(window);
        self.drag_motion(self.time_ms());
    }

    /// A window was unmapped: it has to be attached anew if it is to be
    /// carried again.
    pub(crate) fn toplevel_drag_unmapped(&mut self, toplevel: &XdgToplevel) {
        for drag in self.toplevel_drags.handles() {
            let drag = &mut self.toplevel_drags[&drag];
            if drag.attached.as_ref().is_some_and(|(on, _)| on == toplevel) {
                drag.attached = None;
            }
        }
    }

    /// A source that carries a window is for dragging and nothing else.
    pub(super) fn only_for_dragging(&self, source: &WlDataSource) -> wire::Result {
        let drags = self.toplevel_drags.handles();
        let used = drags.iter().map(|drag| &self.toplevel_drags[drag]);
        let mut used = used.filter(|drag| drag.source == *source);
        match used.find(|drag| drag.manager.is_alive()) {
            Some(drag) => Err(drag.manager.error(
                ManagerError::InvalidSource,
                "the source is for a drag that carries a window",
            )),
            None => Ok(()),
        }
    }
}

impl Bind<XdgToplevelDragManagerV1> for State {}

impl xdg_toplevel_drag_manager_v1::Requests for State {
    fn get_xdg_toplevel_drag(
        &mut self,
        this: &XdgToplevelDragManagerV1,
        id: XdgToplevelDragV1,
        data_source: WlDataSource,
    ) -> wire::Result {
        let drags = self.toplevel_drags.handles();
        if drags
            .iter()
            .any(|drag| self.toplevel_drags[drag].source == data_source)
        {
            let error = ManagerError::InvalidSource;
            return Err(this.error(error, "the source carries a window already"));
        }
        let drag = ToplevelDrag {
            manager: this.clone(),
            source: data_source,
            attached: None,
        };
        self.toplevel_drags.insert(&id, drag);
        Ok(())
    }
}

impl xdg_toplevel_drag_v1::Requests for State {
    fn attach(
        &mut self,
        this: &XdgToplevelDragV1,
        toplevel: XdgToplevel,
        x_offset: i32,
        y_offset: i32,
    ) -> wire::Result {
        let attached = self.toplevel_drags[this].attached.as_ref();
        if attached.is_some_and(|(on, _)| self.toplevels.get(on).is_some()) {
            return Err(this.error(Error::ToplevelAttached, "a window is attached already"));
        }
        let offset = Point::new(x_offset, y_offset);
        self.toplevel_drags[this].attached = Some((toplevel, offset));
        self.start_carrying();
        Ok(())
    }

    fn destroy(&mut self, this: &XdgToplevelDragV1) -> wire::Result {
        let source = &self.toplevel_drags[this].source;
        if self.data.dragged_source() == Some(source) {
            return Err(this.error(Error::OngoingDrag, "the drag has not ended"));
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &XdgToplevelDragV1) {
        self.toplevel_drags.remove(this);
    }
}
