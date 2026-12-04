//! The task switcher: the windows in a row to choose one from, there for
//! as long as Alt is held. Here is what it holds and what the keys do to
//! it; how it is drawn is in [`crate::scene::switcher`].

use std::time::Instant;

use crate::state::State;
use crate::wm::WindowId;

/// A window to choose in the task switcher.
pub struct Entry {
    pub window: WindowId,
    /// The number of the picture of its application among the icons, or
    /// 0 for none.
    pub icon: u64,
}

/// The task switcher from when it opens until the last of it is gone.
pub struct Switcher {
    /// The windows to choose from, in the order of the row.
    pub entries: Vec<Entry>,
    /// The one that is selected.
    pub index: usize,
    /// Since when it is there.
    pub opened: Instant,
    /// Where along the row the middle was when the selection last moved,
    /// counted in entries, and when that was: the row slides on from
    /// there.
    pub from: f64,
    pub moved: Instant,
    /// Since when it is going away, and whether a window was chosen. It
    /// is still drawn for a moment, and nothing more is done with it.
    pub closed: Option<(Instant, bool)>,
}

impl State {
    /// The windows the switcher lists: the one that has the focus first,
    /// then the others, most recently used first.
    fn switcher_order(&self) -> Vec<WindowId> {
        let mut order = self.wm.switcher_order();
        if let Some(focused) = self.wm.focused() {
            order.retain(|&window| window != focused);
            order.insert(0, focused);
        }
        order
    }

    /// Whether the switcher is open, which it is not any more while the
    /// last of it fades.
    pub fn switcher_open(&self) -> bool {
        let switcher = self.seat.switcher.as_ref();
        switcher.is_some_and(|switcher| switcher.closed.is_none())
    }

    /// One step of Alt+Tab: opens the switcher if need be and moves the
    /// selection. The window reached gets the focus when Alt is released.
    pub(super) fn switch_window(&mut self, backwards: bool) {
        if !self.switcher_open() {
            let order = self.switcher_order();
            if order.is_empty() {
                return;
            }
            let entry = |window| Entry {
                window,
                icon: self.window_icon(window),
            };
            let now = Instant::now();
            self.seat.switcher = Some(Switcher {
                entries: order.into_iter().map(entry).collect(),
                index: 0,
                opened: now,
                from: 0.0,
                moved: now,
                closed: None,
            });
        }
        self.step_switcher(backwards);
    }

    /// Moves the selection to the next entry or the one before, around
    /// the ends of the row.
    pub(super) fn step_switcher(&mut self, backwards: bool) {
        if !self.switcher_open() {
            return;
        }
        // The row goes on from wherever it has slid to.
        let from = self.switcher_position();
        if let Some(switcher) = &mut self.seat.switcher {
            let count = switcher.entries.len().max(1);
            let step = if backwards { count - 1 } else { 1 };
            switcher.index = (switcher.index + step) % count;
            switcher.from = from;
            switcher.moved = Instant::now();
        }
    }

    /// Starts the switcher on its way out and returns the window that
    /// was selected.
    fn leave_switcher(&mut self, chosen: bool) -> Option<WindowId> {
        let switcher = self.seat.switcher.as_mut()?;
        if switcher.closed.is_some() {
            return None;
        }
        switcher.closed = Some((Instant::now(), chosen));
        let entry = switcher.entries.get(switcher.index)?;
        Some(entry.window)
    }

    /// Has Alt+Tab open the switcher or not; one that is open goes.
    pub fn set_switching(&mut self, on: bool) {
        self.seat.switching = on;
        if !on {
            self.close_switcher();
        }
    }

    /// Closes the switcher without choosing a window.
    pub fn close_switcher(&mut self) {
        self.leave_switcher(false);
    }

    /// Closes the switcher and gives the selected window the focus.
    pub(super) fn choose_switcher(&mut self) {
        if let Some(window) = self.leave_switcher(true) {
            self.focus_window(window);
        }
    }
}
