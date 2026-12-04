//! `commit-timing-v1`: a client says when what a commit shows is to be
//! on the screen, and not before. Games and video say so to have each
//! frame shown at the refresh it was made for.
//!
//! What is said takes effect with the next commit of the surface, in
//! [`crate::protocol::compositor`], which holds the commit back until
//! the frame of its output that is drawn next would be on the screen
//! about then. The time is by the clock of
//! [`crate::protocol::presentation`].

use std::time::Duration;

use protocols::commit_timing_v1::{
    WpCommitTimerV1, WpCommitTimingManagerV1, wp_commit_timer_v1, wp_commit_timing_manager_v1,
};
use protocols::wayland::WlSurface;
use wire::Bind;

use crate::state::State;

impl Bind<WpCommitTimingManagerV1> for State {}

impl wp_commit_timing_manager_v1::Requests for State {
    fn get_timer(
        &mut self,
        this: &WpCommitTimingManagerV1,
        id: WpCommitTimerV1,
        surface: WlSurface,
    ) -> wire::Result {
        let data = &mut self.surfaces[&surface];
        if data.commit_timer.is_some() {
            let error = wp_commit_timing_manager_v1::Error::CommitTimerExists;
            return Err(this.error(error, "the surface has a commit timer"));
        }
        data.commit_timer = Some(id.clone());
        self.commit_timers.insert(&id, surface);
        Ok(())
    }
}

impl wp_commit_timer_v1::Requests for State {
    fn set_timestamp(
        &mut self,
        this: &WpCommitTimerV1,
        tv_sec_hi: u32,
        tv_sec_lo: u32,
        tv_nsec: u32,
    ) -> wire::Result {
        use wp_commit_timer_v1::Error;
        if tv_nsec >= 1_000_000_000 {
            return Err(this.error(Error::InvalidTimestamp, "tv_nsec is a second or more"));
        }
        let surface = self.commit_timers.get(this);
        let Some(surface) = surface.and_then(|surface| self.surfaces.get_mut(surface)) else {
            return Err(this.error(Error::SurfaceDestroyed, "the surface is gone"));
        };
        let seconds = u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo);
        if !surface.set_timestamp(Duration::new(seconds, tv_nsec)) {
            let error = Error::TimestampExists;
            return Err(this.error(error, "the next commit has a time already"));
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &WpCommitTimerV1) {
        // The time of the next commit stays said.
        let surface = self.commit_timers.remove(this);
        if let Some(surface) = surface.and_then(|surface| self.surfaces.get_mut(&surface)) {
            surface.commit_timer = None;
        }
    }
}
