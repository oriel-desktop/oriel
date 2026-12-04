//! `xdg-toplevel-tag`: a window says which of its program's windows it
//! is, in a way that stays the same from one run to the next, so that
//! what is remembered of it could be found again. The words are kept on
//! the window, and nothing is done with them yet.

use protocols::xdg_shell::XdgToplevel;
use protocols::xdg_toplevel_tag_v1::{XdgToplevelTagManagerV1, xdg_toplevel_tag_manager_v1};
use wire::Bind;

use crate::state::State;

impl Bind<XdgToplevelTagManagerV1> for State {}

impl xdg_toplevel_tag_manager_v1::Requests for State {
    fn set_toplevel_tag(
        &mut self,
        _: &XdgToplevelTagManagerV1,
        toplevel: XdgToplevel,
        tag: &str,
    ) -> wire::Result {
        self.toplevels[&toplevel].tag = tag.to_string();
        Ok(())
    }

    fn set_toplevel_description(
        &mut self,
        _: &XdgToplevelTagManagerV1,
        toplevel: XdgToplevel,
        description: &str,
    ) -> wire::Result {
        self.toplevels[&toplevel].description = description.to_string();
        Ok(())
    }
}
