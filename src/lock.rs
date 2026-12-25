//! Keeping others out while nobody is there: the lock, and the screen
//! going dark.
//!
//! The compositor has no lock of its own to show. A program does that,
//! through `ext-session-lock` ([`crate::protocol::session_lock`]): it asks
//! for the session to be locked, shows a surface on every output, takes
//! the password and says when the session is open again. What is here is
//! what a lock means to everything else. Locked, nothing of the session
//! shows and nothing of it is reached: the scene is black and the
//! surfaces of the program that locks, and only those have the pointer
//! and the keyboard. No other program types into them either: the input
//! method is told of no text field and given no keys, and the keys of a
//! virtual keyboard reach them only from the program that locks. Should
//! that program go without unlocking, the session stays locked until
//! another takes its place.
//!
//! When to lock is that program's to decide as well: the compositor
//! starts nothing and locks nothing by itself. A program that wants to
//! lock when nothing was done for long enough hears of that through
//! `ext-idle-notify` ([`crate::protocol::idle_notify`]).
//!
//! Without a key, a button or the pointer moving for long enough, the
//! screen goes dark; locked, it goes dark soon. The first input after
//! that only brings it back. A client can ask through `idle-inhibit` for
//! that not to happen while a window of its is to be seen, as players of
//! films do; a program on the compositor's own socket can ask the same
//! for as long as it holds it, whatever is to be seen
//! ([`State::hold_awake`]). That is how what programs ask of D-Bus, the
//! portal and the screensaver, reaches the compositor. How long is long enough is the interface's to say, as its
//! settings have it ([`State::set_screen_off_after`]).

use std::time::{Duration, Instant};

use protocols::ext_session_lock_v1::ExtSessionLockV1;

use crate::geometry::Rect;
use crate::input::Grab;
use crate::scene::Scene;
use crate::scene::coming::{Depth, Subject};
use crate::settings::within;
use crate::state::State;

/// A locked screen goes dark this long after the last input, if it goes
/// dark by itself at all, and no later than an unlocked one would.
const LOCKED_SCREEN_OFF: Duration = Duration::from_secs(30);

pub struct LockState {
    /// Since when the session is locked, if it is.
    locked: Option<Instant>,
    /// The lock of the program that holds it. None while the session is
    /// locked and that program is gone.
    pub(crate) holder: Option<ExtSessionLockV1>,
    /// The screen is dark.
    dark: bool,
    /// Seconds without any input before the screen goes dark; zero for
    /// never.
    screen_off_after: u64,
    /// When the user last did anything.
    pub(crate) touched: Instant,
    /// The same, or when a client last kept the screen from locking and
    /// going dark, if that is later: what is counted from.
    pub(crate) last_input: Instant,
    /// What keeps the screen from locking and going dark for as long as
    /// it is held, asked for on the compositor's own socket.
    held: Vec<Hold>,
    /// The number of the last of those.
    holds: u64,
}

/// One who asked on the compositor's own socket that the screen neither
/// lock nor go dark, and why.
pub struct Hold {
    pub id: u64,
    pub who: String,
    pub why: String,
}

impl Default for LockState {
    fn default() -> Self {
        Self {
            locked: None,
            holder: None,
            dark: false,
            // Until the interface says otherwise.
            screen_off_after: 600,
            touched: Instant::now(),
            last_input: Instant::now(),
            held: Vec::new(),
            holds: 0,
        }
    }
}

impl State {
    pub fn locked(&self) -> bool {
        self.lock.locked.is_some()
    }

    /// Whether what a client does reaches the session: always, unless it
    /// is locked, and then only for the program that holds the lock.
    pub(crate) fn may_reach(&self, client: &wire::Client) -> bool {
        let holder = self.lock.holder.as_ref();
        !self.locked() || holder.is_some_and(|lock| lock.client().id() == client.id())
    }

    /// The same of a process, as one on the compositor's own socket is
    /// known: it is the one that locks if a client of it holds the lock.
    pub(crate) fn may_reach_process(&self, pid: Option<i32>) -> bool {
        let holder = self.lock.holder.as_ref();
        let holds = |lock: &ExtSessionLockV1| {
            pid.is_some() && self.pids.get(&lock.client().id()).copied() == pid
        };
        !self.locked() || holder.is_some_and(holds)
    }

    /// Whether the screen is dark.
    pub fn screen_dark(&self) -> bool {
        self.lock.dark
    }

    /// The session is locked from here on. Whatever the user was in the
    /// middle of is over: menus, drags and popups.
    pub(crate) fn begin_lock(&mut self) {
        if self.locked() {
            return;
        }
        tracing::info!("the session is locked");
        self.close_menu();
        self.close_switcher();
        self.close_overview();
        self.dismiss_tip();
        self.give_up_reading();
        if self.seat.grab != Grab::None {
            self.end_grab(self.time_ms());
        }
        self.dismiss_popups();
        self.release_pointer_focus();
        // From here on only the program that locks is given the keyboard
        // and the pointer, at once rather than at the end of the round:
        // what is asked after it in the same round, such as text to
        // paste, is not to reach the window that had the keyboard.
        self.lock.locked = Some(Instant::now());
        self.settle();
        self.redraw_all();
    }

    /// Lets the user back in. What the lock showed, the program that
    /// locks can show no longer, and it is gone from one frame to the
    /// next; so the compositor keeps it for a moment, going in the effect
    /// chosen for it over the session that is back under it. Each output
    /// goes by itself, about its own middle.
    pub(crate) fn end_lock(&mut self) {
        if !self.locked() {
            return;
        }
        let shown = self.outputs.iter().map(|output| {
            let mut out: Scene = Vec::new();
            self.push_lock_on(output, &mut out);
            (out, output.rect())
        });
        let shown: Vec<(Scene, Rect)> = shown.collect();
        for (out, frame) in shown {
            let elements = out.into_iter().map(|(element, _)| element).collect();
            let effect = self.chosen.unlock;
            self.goes(Subject::Lock, elements, frame, effect, Depth::Overlay);
        }
        self.lock.locked = None;
        tracing::info!("the session is unlocked");
        self.lock.holder = None;
        self.lock.last_input = Instant::now();
        // An input method that wants the keys has them again, and is to
        // know where the modifiers stand after all that was typed meanwhile.
        self.tell_modifiers();
        self.redraw_all();
    }

    /// The user did something. Returns `true` when all that is to come of
    /// it is that the screen is no longer dark.
    pub(crate) fn note_input(&mut self) -> bool {
        self.lock.last_input = Instant::now();
        self.lock.touched = self.lock.last_input;
        self.idle_resumed();
        let woken = self.lock.dark;
        self.set_screen(true);
        woken
    }

    /// How long nothing is to be done before the screen goes dark, in
    /// seconds, or zero for never. Up to a day; sooner than ten seconds
    /// it would go dark under the hands.
    pub fn set_screen_off_after(&mut self, seconds: u64) -> Result<(), String> {
        if seconds != 0 {
            within("idle", seconds, (10, 86_400))?;
        }
        self.lock.screen_off_after = seconds;
        Ok(())
    }

    /// After how many seconds without input the screen goes dark.
    pub fn screen_off_after(&self) -> u64 {
        self.lock.screen_off_after
    }

    /// Lets the screen go dark, or brings it back.
    pub fn set_screen(&mut self, on: bool) {
        if self.lock.dark != on {
            return;
        }
        tracing::info!("the screen goes {}", if on { "on" } else { "dark" });
        self.lock.dark = !on;
        self.backend.set_power(on);
        // Whatever was drawn, the screens show none of it now.
        self.redraw_all();
    }

    /// Whether a client keeps the screen from locking and going dark: one
    /// that holds that on the compositor's own socket, or one that asked
    /// for it about a window that is to be seen.
    pub fn idle_inhibited(&self) -> bool {
        if self.locked() {
            return false;
        }
        if !self.lock.held.is_empty() {
            return true;
        }
        self.inhibitors.values().any(|surface| {
            let root = self.root_surface(surface);
            let mut toplevels = self.toplevels.values();
            let window =
                toplevels.find_map(|toplevel| toplevel.window.filter(|_| toplevel.surface == root));
            window.is_some_and(|window| self.wm.visible().any(|shown| shown.id == window))
        })
    }

    /// When the screen goes dark by itself, if it does.
    fn darkens_at(&self) -> Option<Instant> {
        let seconds = self.lock.screen_off_after;
        if seconds == 0 || self.lock.dark {
            return None;
        }
        let (after, last) = (Duration::from_secs(seconds), self.lock.last_input);
        Some(match self.lock.locked {
            Some(since) => last.max(since) + after.min(LOCKED_SCREEN_OFF),
            None => last + after,
        })
    }

    /// When the state wants to be looked at for that, or for a client
    /// that waits to hear that nothing is being done.
    pub fn idle_deadline(&self) -> Option<Instant> {
        let times = [self.darkens_at(), self.idle_notes_deadline()];
        times.into_iter().flatten().min()
    }

    /// Lets the screen go dark if it is time.
    pub fn wake_idle(&mut self, now: Instant) {
        self.wake_idle_notes(now);
        if self.darkens_at().is_none_or(|at| now < at) {
            return;
        }
        if self.idle_inhibited() {
            // Looked at again when it would be time had the user done
            // something now.
            self.lock.last_input = now;
            return;
        }
        self.set_screen(false);
    }

    /// A client no longer keeps the screen from locking and going dark.
    /// What it kept from happening is as far off as if the user had done
    /// something now: a film that ends does not lock the screen.
    pub(crate) fn inhibitor_gone(&mut self) {
        if !self.lock.dark {
            self.lock.last_input = Instant::now();
        }
    }

    /// Keeps the screen from locking and going dark until
    /// [`State::let_sleep`] is told the number this answers.
    pub fn hold_awake(&mut self, who: String, why: String) -> u64 {
        self.lock.holds += 1;
        let id = self.lock.holds;
        tracing::info!("{who} keeps the screen awake: {why}");
        self.lock.held.push(Hold { id, who, why });
        id
    }

    /// Lets go of what [`State::hold_awake`] answered with a number.
    /// Returns whether it was held.
    pub fn let_sleep(&mut self, id: u64) -> bool {
        let Some(at) = self.lock.held.iter().position(|hold| hold.id == id) else {
            return false;
        };
        let hold = self.lock.held.remove(at);
        tracing::info!("{} no longer keeps the screen awake", hold.who);
        self.inhibitor_gone();
        true
    }

    /// What keeps the screen awake for as long as it is held.
    pub fn held_awake(&self) -> &[Hold] {
        &self.lock.held
    }
}
