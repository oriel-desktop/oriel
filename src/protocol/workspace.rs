//! `ext-workspace`: a client is told which workspaces there are and
//! which of them show, and can ask for one to be shown. The row of
//! numbers on a bar is made of this.
//!
//! The workspaces here are one row that the primary output shows one of
//! at a time, while the others show what is on them whichever that is
//! ([`crate::wm`]). The protocol has workspaces in groups, a group being
//! some outputs that share theirs, so there is one group, with the
//! primary output and every workspace in it, and the other outputs in
//! none. A workspace is active while the primary output shows it.
//! Workspaces come and go at the end of the row, at the word of the
//! interface on the compositor's own socket, not of a client here.
//!
//! As with the windows ([`super::toplevel_management`]), what each client
//! was last told is kept and held against how things are once a round of
//! the main loop.

use protocols::ext_workspace_v1::ext_workspace_group_handle_v1::GroupCapabilities;
use protocols::ext_workspace_v1::ext_workspace_handle_v1::{
    State as WorkspaceState, WorkspaceCapabilities,
};
use protocols::ext_workspace_v1::{
    ExtWorkspaceGroupHandleV1, ExtWorkspaceHandleV1, ExtWorkspaceManagerV1,
    ext_workspace_group_handle_v1, ext_workspace_handle_v1, ext_workspace_manager_v1,
};
use protocols::wayland::WlOutput;
use wire::{Bind, GlobalName};

use crate::state::State;

/// One client that follows the workspaces, and what it knows of them.
struct Follower {
    manager: ExtWorkspaceManagerV1,
    group: ExtWorkspaceGroupHandleV1,
    /// The objects it knows the outputs by that it was told are in the
    /// group.
    outputs: Vec<WlOutput>,
    /// A handle for each workspace, in their order, with whether it was
    /// last told that the workspace shows.
    workspaces: Vec<(ExtWorkspaceHandleV1, bool)>,
    /// The workspace it asked for since it last said that it means what
    /// it asked.
    wanted: Option<usize>,
}

#[derive(Default)]
pub struct Workspaces {
    followers: Vec<Follower>,
}

impl State {
    /// Tells those that follow the workspaces what is new of them.
    pub fn sync_workspaces(&mut self) {
        if self.workspaces.followers.is_empty() {
            return;
        }
        let count = self.wm.workspace_count();
        let active = self.wm.active_workspace();
        let primary = self.wm.primary().id;
        let mut followers = std::mem::take(&mut self.workspaces.followers);
        for follower in &mut followers {
            let mut changed = false;
            let client = follower.manager.client().id();
            let showing = self.outputs.iter().filter(|output| output.id == primary);
            let known = showing.flat_map(|output| &output.handles);
            let known: Vec<WlOutput> = known
                .filter(|output| output.client().id() == client)
                .cloned()
                .collect();
            for output in follower.outputs.iter().filter(|o| !known.contains(o)) {
                if output.is_alive() {
                    follower.group.output_leave(output);
                }
                changed = true;
            }
            for output in known.iter().filter(|o| !follower.outputs.contains(o)) {
                follower.group.output_enter(output);
                changed = true;
            }
            follower.outputs = known;
            // Fewer workspaces than there were, or more, the last ones
            // being those that come and go.
            while follower.workspaces.len() > count {
                let (handle, _) = follower.workspaces.pop().expect("more than none");
                if handle.is_alive() {
                    follower.group.workspace_leave(&handle);
                    handle.removed();
                }
                changed = true;
            }
            for index in follower.workspaces.len()..count {
                let handle = follower.manager.workspace::<State>();
                let name = (index + 1).to_string();
                handle.send_id(&name);
                handle.name(&name);
                handle.coordinates(&(index as u32).to_ne_bytes());
                handle.capabilities(WorkspaceCapabilities::ACTIVATE);
                handle.state(WorkspaceState(0));
                follower.group.workspace_enter(&handle);
                follower.workspaces.push((handle, false));
                changed = true;
            }
            for (index, (handle, told)) in follower.workspaces.iter_mut().enumerate() {
                let shown = index == active;
                if *told != shown {
                    *told = shown;
                    handle.state(match shown {
                        true => WorkspaceState::ACTIVE,
                        false => WorkspaceState(0),
                    });
                    changed = true;
                }
            }
            if changed {
                follower.manager.done();
            }
        }
        self.workspaces.followers = followers;
    }

    fn follower(&mut self, manager: &ExtWorkspaceManagerV1) -> Option<&mut Follower> {
        let followers = self.workspaces.followers.iter_mut();
        followers.into_iter().find(|f| f.manager == *manager)
    }
}

impl Bind<ExtWorkspaceManagerV1> for State {
    fn bind(&mut self, this: &ExtWorkspaceManagerV1, _global: GlobalName) -> wire::Result {
        let group = this.workspace_group::<State>();
        // No workspaces are made or taken away at a client's word.
        group.capabilities(GroupCapabilities(0));
        self.workspaces.followers.push(Follower {
            manager: this.clone(),
            group,
            outputs: Vec::new(),
            workspaces: Vec::new(),
            wanted: None,
        });
        self.sync_workspaces();
        Ok(())
    }
}

impl ext_workspace_manager_v1::Requests for State {
    fn commit(&mut self, this: &ExtWorkspaceManagerV1) -> wire::Result {
        let wanted = self.follower(this).and_then(|f| f.wanted.take());
        if let Some(index) = wanted.filter(|&index| index < self.wm.workspace_count()) {
            // On the output that has the focus, which is the one that
            // was last pressed on.
            self.show_workspace(index);
        }
        Ok(())
    }

    fn stop(&mut self, this: &ExtWorkspaceManagerV1) -> wire::Result {
        let following = self.workspaces.followers.len();
        self.workspaces.followers.retain(|f| f.manager != *this);
        if self.workspaces.followers.len() < following {
            this.finished();
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &ExtWorkspaceManagerV1) {
        self.workspaces.followers.retain(|f| f.manager != *this);
    }
}

impl ext_workspace_group_handle_v1::Requests for State {
    fn create_workspace(&mut self, _: &ExtWorkspaceGroupHandleV1, _: &str) -> wire::Result {
        Ok(())
    }
}

impl ext_workspace_handle_v1::Requests for State {
    fn activate(&mut self, this: &ExtWorkspaceHandleV1) -> wire::Result {
        for follower in &mut self.workspaces.followers {
            let handles = follower.workspaces.iter();
            if let Some(index) = handles.into_iter().position(|(handle, _)| handle == this) {
                follower.wanted = Some(index);
            }
        }
        Ok(())
    }

    // What follows is not among what a workspace was said to be able to
    // do, and comes to nothing.
    fn deactivate(&mut self, _: &ExtWorkspaceHandleV1) -> wire::Result {
        Ok(())
    }

    fn assign(&mut self, _: &ExtWorkspaceHandleV1, _: ExtWorkspaceGroupHandleV1) -> wire::Result {
        Ok(())
    }

    fn remove(&mut self, _: &ExtWorkspaceHandleV1) -> wire::Result {
        Ok(())
    }
}
