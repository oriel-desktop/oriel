//! `presentation-time`: a client hears when what it committed came to be
//! on the screen, which is what it times video and animations by.
//!
//! Whoever asks is kept with the commit asked about. The frame of the
//! output that shows the commit takes them along, and when the backend
//! says that frame is on the screen they are told. A commit that is
//! replaced before any frame showed it is never seen, and they are told
//! that instead.

use std::time::Duration;

use protocols::presentation_time::wp_presentation_feedback::Kind;
use protocols::presentation_time::{WpPresentation, WpPresentationFeedback, wp_presentation};
use protocols::wayland::WlSurface;
use rustix::time::{ClockId, clock_gettime};
use wire::{Bind, GlobalName};

use crate::backend::Flip;
use crate::protocol::output::OutputId;
use crate::state::State;

/// The clock all times are told by: `CLOCK_MONOTONIC`.
const CLOCK: u32 = 1;

/// The time by that clock.
pub fn clock() -> Duration {
    let now = clock_gettime(ClockId::Monotonic);
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

impl State {
    /// Whether anyone waits to hear of what one of these surfaces shows.
    pub fn feedback_wanted(&self, shown: &[WlSurface]) -> bool {
        let wanted = |surface: &WlSurface| {
            let surface = self.surfaces.get(surface);
            surface.is_some_and(|surface| !surface.feedback.is_empty())
        };
        shown.iter().any(wanted)
    }

    /// A frame of an output that shows these surfaces is on its way to
    /// the screen: those waiting to hear of them go with it.
    pub fn frame_sent(&mut self, id: OutputId, shown: &[WlSurface]) {
        let mut waiting = Vec::new();
        for surface in shown {
            if let Some(surface) = self.surfaces.get_mut(surface) {
                waiting.append(&mut surface.feedback);
            }
        }
        if let Some(output) = self.output_mut(id) {
            output.presenting.append(&mut waiting);
        }
        if self.backend.shows_at_once() {
            self.frame_shown(id, None);
        }
    }

    /// The frame last sent to an output is on the screen. `flip` is what
    /// the hardware says of that; without it, now is as good a time as is
    /// known.
    pub fn frame_shown(&mut self, id: OutputId, flip: Option<Flip>) {
        let Some(output) = self.output_mut(id) else {
            return;
        };
        // A frame that tore is not on the screen at a refresh.
        let refreshed = flip.as_ref().is_none_or(|flip| flip.vsync);
        let (time, sequence, flags) = match flip {
            Some(flip) => {
                let flags = match flip.vsync {
                    true => Kind::VSYNC | Kind::HW_CLOCK | Kind::HW_COMPLETION,
                    false => Kind::HW_CLOCK | Kind::HW_COMPLETION,
                };
                (flip.time, flip.sequence, flags)
            }
            None => (clock(), 0, Kind(0)),
        };
        if refreshed {
            // What is to be on the screen at some time goes by this.
            output.last_shown = Some(time);
        }
        // The output is told of in mHz; they want nanoseconds a picture.
        let refresh = 1_000_000_000_000 / output.refresh.max(1) as u64;
        let seconds = time.as_secs();
        for feedback in std::mem::take(&mut output.presenting) {
            let client = feedback.client().id();
            let handles = output.handles.iter();
            for handle in handles.filter(|handle| handle.client().id() == client) {
                feedback.sync_output(handle);
            }
            feedback.presented(
                (seconds >> 32) as u32,
                seconds as u32,
                time.subsec_nanos(),
                refresh as u32,
                (sequence >> 32) as u32,
                sequence as u32,
                flags,
            );
        }
    }
}

impl Bind<WpPresentation> for State {
    fn bind(&mut self, this: &WpPresentation, _global: GlobalName) -> wire::Result {
        this.clock_id(CLOCK);
        Ok(())
    }
}

impl wp_presentation::Requests for State {
    fn feedback(
        &mut self,
        _: &WpPresentation,
        surface: WlSurface,
        callback: WpPresentationFeedback,
    ) -> wire::Result {
        self.surfaces[&surface].want_feedback(callback);
        Ok(())
    }
}
