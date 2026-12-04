//! `xdg-system-bell`: a program rings the bell, as a terminal does for a
//! `\a`. How that sounds or looks is the desktop's to decide, so all that
//! happens here is that those who listen on the compositor's own socket
//! are told of it (`bell`), with the window it is for, if any.

use protocols::wayland::WlSurface;
use protocols::xdg_system_bell_v1::{XdgSystemBellV1, xdg_system_bell_v1};
use serde_json::json;
use wire::Bind;

use crate::state::State;

impl Bind<XdgSystemBellV1> for State {}

impl xdg_system_bell_v1::Requests for State {
    fn ring(&mut self, _: &XdgSystemBellV1, surface: Option<WlSurface>) -> wire::Result {
        // The surface is meant to be that of a window, but one inside it
        // says as much, and any other, or one not shown yet, says nothing.
        let root = surface.map(|surface| self.root_surface(&surface));
        let toplevel = root.and_then(|root| self.toplevel_of_surface(&root));
        let window = toplevel.and_then(|toplevel| self.toplevels[&toplevel].window);
        self.ipc
            .tell("bell", json!({ "window": window.map(|window| window.0) }));
        Ok(())
    }
}
