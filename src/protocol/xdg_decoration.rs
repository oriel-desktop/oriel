//! `xdg-decoration`: agreeing on who draws the title bar and borders.
//!
//! A client that takes part gets server-side decorations unless it asks
//! for the opposite. A client that does not take part draws its own, which
//! is the default the protocol prescribes.

use protocols::xdg_decoration::zxdg_toplevel_decoration_v1::{Error, Mode};
use protocols::xdg_decoration::{
    ZxdgDecorationManagerV1, ZxdgToplevelDecorationV1, zxdg_decoration_manager_v1,
    zxdg_toplevel_decoration_v1,
};
use protocols::xdg_shell::XdgToplevel;
use wire::Bind;

use crate::state::State;

impl Bind<ZxdgDecorationManagerV1> for State {}

impl State {
    /// A toplevel is to be destroyed, which its decoration object must
    /// be first.
    pub(crate) fn toplevel_undecorated(&self, toplevel: &XdgToplevel) -> wire::Result {
        let decoration = self.toplevels.get(toplevel);
        match decoration.and_then(|data| data.decoration.as_ref()) {
            Some(decoration) => Err(decoration.error(
                Error::Orphaned,
                "the toplevel was destroyed before its decoration object",
            )),
            None => Ok(()),
        }
    }

    fn set_server_decorated(&mut self, decoration: &ZxdgToplevelDecorationV1, ssd: bool) {
        let Some(toplevel) = self.decorations.get(decoration).cloned() else {
            return;
        };
        if let Some(data) = self.toplevels.get_mut(&toplevel) {
            data.ssd = ssd;
            data.ssd_ending = false;
            self.configure_toplevel(&toplevel, None);
        }
    }
}

impl zxdg_decoration_manager_v1::Requests for State {
    fn get_toplevel_decoration(
        &mut self,
        _: &ZxdgDecorationManagerV1,
        id: ZxdgToplevelDecorationV1,
        toplevel: XdgToplevel,
    ) -> wire::Result {
        let data = &mut self.toplevels[&toplevel];
        if data.decoration.is_some() {
            return Err(id.error(
                Error::AlreadyConstructed,
                "the toplevel has a decoration object",
            ));
        }
        data.decoration = Some(id.clone());
        self.decorations.insert(&id, toplevel);
        self.set_server_decorated(&id, true);
        Ok(())
    }
}

impl zxdg_toplevel_decoration_v1::Requests for State {
    fn set_mode(&mut self, this: &ZxdgToplevelDecorationV1, mode: Mode) -> wire::Result {
        self.set_server_decorated(this, mode == Mode::ServerSide);
        Ok(())
    }

    fn unset_mode(&mut self, this: &ZxdgToplevelDecorationV1) -> wire::Result {
        self.set_server_decorated(this, true);
        Ok(())
    }

    fn destroyed(&mut self, this: &ZxdgToplevelDecorationV1) {
        let Some(toplevel) = self.decorations.remove(this) else {
            return;
        };
        // The window goes back to drawing its own with its next commit,
        // not before. One that is closing gives this up first and never
        // commits again, and keeps its title bar to the end.
        if let Some(data) = self.toplevels.get_mut(&toplevel) {
            data.decoration = None;
            data.ssd_ending = data.ssd;
        }
    }
}
