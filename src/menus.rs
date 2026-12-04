//! The menu that is the compositor's own: that of a window, on the title
//! bar the compositor draws for it. What it shows is put together here,
//! and what is chosen in it is done here; showing it is
//! [`crate::scene::menu`].

use crate::decoration::{EDGE_BOTTOM, EDGE_RIGHT};
use crate::geometry::Point;
use crate::scene::menu::{Item, Mark, Menu};
use crate::state::State;
use crate::symbol::Symbol;
use crate::wm::{Mode, WindowId};

/// What the entries of a window's menu are known by.
const RESTORE: i32 = 1;
const MOVE: i32 = 2;
const SIZE: i32 = 3;
const MINIMIZE: i32 = 4;
const MAXIMIZE: i32 = 5;
const CLOSE: i32 = 6;
/// The entries that move a window to a workspace are known by this and
/// the workspace's number after it.
const WORKSPACE: i32 = 100;

impl State {
    /// The menu of a window, on its title bar: back to its own size,
    /// moving and resizing it, out of sight, filling the area, onto
    /// another workspace, and closing it. What makes no sense as the
    /// window is cannot be chosen. It says so in the words it was told
    /// ([`crate::words`]).
    pub fn open_window_menu(&mut self, window: WindowId, anchor: Point) {
        let Some((mode, here)) = self.wm.get(window).map(|w| (w.mode, w.workspace())) else {
            return;
        };
        let main = self.seat.main_key();
        let entry = |id, label, enabled| match enabled {
            true => Item::new(id, self.say(label)),
            false => Item::new(id, self.say(label)).disabled(),
        };
        let items = vec![
            entry(RESTORE, "Restore", mode != Mode::Normal).icon(Symbol::SquareMultiple),
            entry(MOVE, "Move", mode == Mode::Normal),
            entry(SIZE, "Size", mode == Mode::Normal),
            entry(MINIMIZE, "Minimize", true)
                .icon(Symbol::Subtract)
                .hint(format!("{main}+PageDown")),
            entry(MAXIMIZE, "Maximize", mode != Mode::Maximized)
                .icon(Symbol::Maximize)
                .hint(format!("{main}+Up")),
            Item::separator(),
            self.workspace_entry(here),
            Item::separator(),
            entry(CLOSE, "Close", true)
                .icon(Symbol::Dismiss)
                .hint("Alt+F4"),
        ];
        self.open_menu(Menu::new(window, items, anchor));
    }

    /// The entry that opens a menu of the workspaces, to move the window
    /// to one: the one it is on is marked and cannot be chosen, and the
    /// first nine say the keys that do the same. With one workspace
    /// there is nowhere to go, unless the window is on a screen of its
    /// own.
    fn workspace_entry(&self, here: Option<usize>) -> Item {
        let main = self.seat.main_key();
        let count = self.wm.workspace_count();
        let workspaces = (0..count).map(|workspace| {
            let number = workspace + 1;
            let label = self.say("Workspace %1").replace("%1", &number.to_string());
            let item = Item::new(WORKSPACE + workspace as i32, label);
            let item = match number {
                1..=9 => item.hint(format!("{main}+Shift+{number}")),
                _ => item,
            };
            match Some(workspace) == here {
                true => item.marked(Mark::Radio).disabled(),
                false => item,
            }
        });
        let entry = Item::new(0, self.say("Move to Workspace")).opening(workspaces.collect());
        match count > 1 || here.is_none() {
            true => entry,
            false => entry.disabled(),
        }
    }

    /// A menu went, with an entry chosen in it or none: does what the
    /// entry stands for in the menu it was in.
    pub fn menu_closed(&mut self, window: WindowId, chosen: Option<i32>) {
        let Some(id) = chosen else {
            return;
        };
        match id {
            // Gone since, perhaps.
            _ if self.wm.get(window).is_none() => {}
            RESTORE => self.set_window_mode(window, Mode::Normal),
            // Without a button held, the window follows the pointer
            // until the next one is let go.
            MOVE => self.start_move(window),
            SIZE => self.start_resize(window, EDGE_RIGHT | EDGE_BOTTOM),
            MINIMIZE => self.minimize_window(window),
            MAXIMIZE => self.set_window_mode(window, Mode::Maximized),
            CLOSE => self.close_window(window),
            WORKSPACE.. => {
                let changed = self.wm.move_to_workspace(window, (id - WORKSPACE) as usize);
                self.refit_windows(changed);
            }
            _ => {}
        }
    }
}
