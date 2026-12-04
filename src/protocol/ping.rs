//! Finding out that a program does not answer, by `xdg_wm_base.ping`.
//!
//! A program is asked whether it is there when the user turns to one of
//! its windows: gives it the focus, presses a button or a key while it
//! has it, or asks for it to be closed. One that has not answered after
//! a while counts as not responding until it does. While the window that
//! has the focus is of such a program, the user is asked what to do
//! about it, which [`crate::scene::ask`] shows; the answers end up here.
//!
//! A window's program is asked through the `xdg_wm_base` its window was
//! made with, and what is known is kept for each of those. A program may
//! have more than one, and not answer on all of them: Godot's editor
//! binds one of its own for the game it shows, and passes on no ping
//! that comes to it.

use std::time::{Duration, Instant};

use protocols::xdg_shell::XdgWmBase;
use rustix::process::{Pid, Signal, kill_process};
use wire::display_error;

use crate::state::State;
use crate::wm::WindowId;

/// How long a program has to answer.
const PATIENCE: Duration = Duration::from_secs(5);
/// A program that answered is not asked again for this long.
const REST: Duration = Duration::from_secs(1);

/// What is known of whether a program answers through one `xdg_wm_base`.
#[derive(Default)]
pub struct Ping {
    /// The question it has not answered: its serial and when it was asked.
    asked: Option<(u32, Instant)>,
    answered: Option<Instant>,
    /// It took too long over a question, and has not answered since.
    hung: bool,
}

impl State {
    /// The `xdg_wm_base` a window was made through.
    fn base_of(&self, window: WindowId) -> Option<XdgWmBase> {
        let toplevel = self.toplevels.get(self.windows.get(&window)?)?;
        Some(self.xdg_surfaces.get(&toplevel.xdg)?.base.clone())
    }

    /// What is known of the program a window is of.
    fn ping_of(&mut self, window: WindowId) -> Option<&mut Ping> {
        let base = self.base_of(window)?;
        self.pings.get_mut(&base)
    }

    /// Asks the program of a window whether it is there, unless it was
    /// asked and has yet to answer, or answered a moment ago.
    pub fn ping_window(&mut self, window: WindowId) {
        let serial = self.server.next_serial();
        let now = Instant::now();
        let Some(base) = self.base_of(window).filter(|base| base.is_alive()) else {
            return;
        };
        let Some(ping) = self.pings.get_mut(&base) else {
            return;
        };
        let rested = ping.answered.is_none_or(|answered| now >= answered + REST);
        if ping.asked.is_none() && rested {
            base.ping(serial);
            ping.asked = Some((serial, now));
        }
    }

    /// The same for the window that has the focus.
    pub fn ping_focused(&mut self) {
        if let Some(window) = self.wm.focused() {
            self.ping_window(window);
        }
    }

    /// A program answered.
    pub fn ponged(&mut self, base: &XdgWmBase, serial: u32) {
        let Some(ping) = self.pings.get_mut(base) else {
            return;
        };
        if ping.asked.is_some_and(|(asked, _)| asked == serial) {
            ping.asked = None;
            ping.answered = Some(Instant::now());
            // Late is better than never.
            ping.hung = false;
        }
    }

    /// When the first of the programs that were asked has taken too long.
    pub fn ping_deadline(&self) -> Option<Instant> {
        let waiting = self.pings.values().filter(|ping| !ping.hung);
        let asked = waiting.filter_map(|ping| ping.asked);
        asked.map(|(_, at)| at + PATIENCE).min()
    }

    /// Takes note of the programs that have taken too long by now.
    pub fn wake_pings(&mut self, now: Instant) {
        for ping in self.pings.values_mut() {
            if !ping.hung && ping.asked.is_some_and(|(_, at)| now >= at + PATIENCE) {
                ping.hung = true;
            }
        }
    }

    /// The window the user is to be asked about: the one that has the
    /// focus, if its program does not answer.
    pub fn hung_window(&self) -> Option<WindowId> {
        let window = self.wm.focused()?;
        self.pings
            .get(&self.base_of(window)?)?
            .hung
            .then_some(window)
    }

    /// The user would rather wait: the program is taken to be there
    /// until it is asked again and takes too long again.
    pub fn wait_for_hung(&mut self) {
        if let Some(ping) = self.hung_window().and_then(|window| self.ping_of(window)) {
            (ping.hung, ping.asked) = (false, None);
        }
    }

    /// The user has had enough: the program is ended, as far as it is
    /// known which that is, and its windows go either way.
    pub fn kill_hung(&mut self) {
        let Some(toplevel) = self
            .hung_window()
            .and_then(|window| self.toplevel_of(window))
        else {
            return;
        };
        let client = toplevel.client().clone();
        let pid = self
            .pids
            .get(&client.id())
            .and_then(|&pid| Pid::from_raw(pid));
        if let Some(pid) = pid {
            tracing::info!("ending process {pid:?}, which does not respond");
            if let Err(err) = kill_process(pid, Signal::KILL) {
                tracing::warn!("cannot end process {pid:?}: {err}");
            }
        }
        // A program that is stuck would not notice its connection gone,
        // but the compositor does, and takes its windows away.
        client.post_error(wire::Error {
            object_id: 1,
            code: display_error::IMPLEMENTATION,
            message: "closed for not responding".into(),
        });
    }
}
