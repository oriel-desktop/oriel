use super::*;

const OUTPUT: Rect = Rect::new(0, 0, 1280, 800);
/// A strip along the top, as a bar keeps to itself.
const TOP: Insets = Insets {
    top: 28,
    right: 0,
    bottom: 0,
    left: 0,
};

fn id(n: u64) -> WindowId {
    WindowId(n)
}

fn stack(wm: &Wm) -> Vec<u64> {
    wm.visible().map(|window| window.id.0).collect()
}

/// What must hold after any sequence of operations.
fn check(wm: &Wm) {
    let workspaces = wm.workspaces.iter().enumerate();
    let mut places: Vec<(Place, &Vec<WindowId>)> = workspaces
        .map(|(index, stack)| (Place::Workspace(index), stack))
        .collect();
    places.extend(
        wm.fixed
            .iter()
            .map(|(&id, stack)| (Place::Screen(id), stack)),
    );
    let mut all = Vec::new();
    for (place, stack) in places {
        // Only a screen there, other than the primary one, has windows of
        // its own.
        assert!(stack.is_empty() || place.workspace().is_some() || wm.shows(place));
        for (position, window) in stack.iter().enumerate() {
            let window = &wm.windows[window];
            assert_eq!(window.place, place);
            if let Some(parent) = window.parent {
                // A child is above its parent, in the same place, and
                // never visible while the parent is minimized.
                let below = stack.iter().position(|&w| w == parent);
                assert!(below.is_some_and(|below| below < position));
                assert!(window.minimized || !wm.windows[&parent].minimized);
                // A modal one shows exactly when its parent does.
                if window.modal {
                    assert_eq!(window.minimized, wm.windows[&parent].minimized);
                }
            }
            // It can be got hold of on the screen it is on, or for what
            // belongs to another window, on any.
            let reachable = |screen: &Screen| {
                window.rect.y >= screen.usable.y && window.rect.intersect(screen.usable).is_some()
            };
            if window.mode == Mode::Normal {
                let anywhere = window.parent.is_some() && wm.screens.iter().any(reachable);
                assert!(reachable(wm.screen_for(place)) || anywhere);
            }
        }
        all.extend(stack.iter().copied());
    }
    // No window is lost or duplicated, and the history has each once.
    all.sort();
    let count = all.len();
    all.dedup();
    assert_eq!((all.len(), count), (wm.windows.len(), wm.windows.len()));
    let mut history = wm.history.clone();
    history.sort();
    assert_eq!(history, all);
    if let Some(focused) = wm.focused() {
        let window = &wm.windows[&focused];
        assert!(!window.minimized && wm.shows(window.place));
        assert_eq!(
            wm.modal_child(focused),
            None,
            "the focus is with the dialog"
        );
    }
    assert!(wm.current < wm.screens.len() && wm.active < wm.workspaces.len());
}

#[test]
fn new_windows_cascade_and_take_the_focus() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    let a = wm.add(id(1), Size::new(400, 300), None, None);
    let b = wm.add(id(2), Size::new(400, 300), None, None);
    let start = CASCADE_START * CASCADE_STEP;
    assert_eq!((a.x, a.y), (start, start));
    assert_eq!((b.x, b.y), (start + CASCADE_STEP, start + CASCADE_STEP));
    assert_eq!(stack(&wm), [1, 2]);
    assert_eq!(wm.focused(), Some(id(2)));
}

#[test]
fn the_cascade_starts_again_further_right_at_an_edge_and_afresh_after_a_while() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    let size = Size::new(400, 300);
    let mut last = Rect::default();
    let mut opened = 0;
    for n in 1.. {
        opened = n;
        let rect = wm.add(id(n), size, None, None);
        assert!(rect.right() <= OUTPUT.right() && rect.bottom() <= OUTPUT.bottom());
        if rect.y < last.y {
            // At the top again, a little further right.
            assert_eq!((rect.x, rect.y), (CASCADE_SHIFT, 0));
            break;
        }
        last = rect;
    }
    // A minute later, with those windows gone, it starts afresh.
    for n in 1..=opened {
        wm.remove(id(n));
    }
    wm.set_now(wm.now + CASCADE_MEMORY + Duration::from_secs(1));
    let afresh = wm.add(id(100), size, None, None);
    let start = CASCADE_START * CASCADE_STEP;
    assert_eq!((afresh.x, afresh.y), (start, start));
    check(&wm);
}

#[test]
fn the_cascade_passes_over_where_a_window_already_stands() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    let size = Size::new(400, 300);
    let first = wm.add(id(1), size, None, None);
    wm.set_now(wm.now + CASCADE_MEMORY + Duration::from_secs(1));
    // Started afresh, the place of the first window is taken.
    let second = wm.add(id(2), size, None, None);
    assert_eq!(
        (second.x, second.y),
        (first.x + CASCADE_STEP, first.y + CASCADE_STEP)
    );
    check(&wm);
}

#[test]
fn a_window_put_where_another_stood_lands_there_on_the_usable_area() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    wm.reserve(ScreenId(0), TOP);
    wm.add(id(1), Size::new(400, 300), None, None);
    wm.set_rect(id(1), Rect::new(500, 200, 400, 300));
    // Maximized, it is where it goes back to that counts.
    wm.set_mode(id(1), Mode::Maximized);
    let at = wm.placement(id(1)).unwrap();
    assert_eq!(at, Rect::new(500, 200 - TOP.top, 400, 300));
    let at = at.origin();
    wm.remove(id(1));
    let again = wm.add(id(2), Size::new(400, 300), None, Some(at));
    assert_eq!((again.x, again.y), (500, 200));
    // Even if the screen has shrunk since, it stays within reach.
    let far = wm.add(
        id(3),
        Size::new(400, 300),
        None,
        Some(Point::new(5000, 5000)),
    );
    assert!(far.x < OUTPUT.right() && far.y < OUTPUT.bottom());
    check(&wm);
}

#[test]
fn a_dialog_is_centred_on_its_parent_and_stays_above_it() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    let parent = wm.add(id(1), Size::new(600, 400), None, None);
    wm.add(id(2), Size::new(300, 300), None, None);
    let dialog = wm.add(id(3), Size::new(200, 100), Some(id(1)), None);
    assert_eq!((dialog.x, dialog.y), (parent.x + 200, parent.y + 150));
    // The whole tree came to the front.
    assert_eq!(stack(&wm), [2, 1, 3]);
    // Raising the parent keeps the dialog above it.
    wm.focus(id(2));
    wm.focus(id(1));
    assert_eq!(stack(&wm), [2, 1, 3]);
    check(&wm);
}

#[test]
fn a_modal_dialog_takes_the_focus_of_its_parent_and_goes_out_of_sight_with_it() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    wm.add(id(1), Size::new(600, 400), None, None);
    wm.add(id(2), Size::new(200, 100), Some(id(1)), None);
    wm.set_modal(id(2), true);
    wm.add(id(3), Size::new(300, 300), None, None);
    assert_eq!(wm.focused(), Some(id(3)));
    wm.focus(id(1));
    assert_eq!(wm.focused(), Some(id(2)));
    // A dialog of the dialog takes it in turn.
    wm.add(id(4), Size::new(100, 100), Some(id(2)), None);
    wm.set_modal(id(4), true);
    wm.focus(id(3));
    wm.focus(id(1));
    assert_eq!(wm.focused(), Some(id(4)));
    // Minimizing a dialog minimizes what it is for, and bringing that
    // back brings the dialogs back.
    wm.set_minimized(id(4), true);
    assert!(wm.get(id(1)).unwrap().minimized);
    assert_eq!(wm.focused(), Some(id(3)));
    wm.set_minimized(id(1), false);
    assert!(!wm.get(id(4)).unwrap().minimized);
    // No longer modal, the dialog leaves its parent be.
    wm.set_modal(id(4), false);
    wm.set_modal(id(2), false);
    wm.focus(id(1));
    assert_eq!(wm.focused(), Some(id(1)));
    check(&wm);
}

#[test]
fn focus_falls_back_to_the_previous_window() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    for n in 1..=3 {
        wm.add(id(n), Size::new(300, 200), None, None);
    }
    wm.focus(id(1));
    assert_eq!(wm.focused(), Some(id(1)));
    wm.set_minimized(id(1), true);
    assert_eq!(wm.focused(), Some(id(3)));
    wm.remove(id(3));
    assert_eq!(wm.focused(), Some(id(2)));
    // Focusing a minimized window restores it.
    wm.focus(id(1));
    assert!(!wm.get(id(1)).unwrap().minimized);
    assert_eq!(stack(&wm), [2, 1]);
}

#[test]
fn maximize_and_fullscreen_remember_the_normal_rectangle() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    let normal = wm.add(id(1), Size::new(400, 300), None, None);
    let rect = wm.set_mode(id(1), Mode::Maximized).unwrap();
    assert_eq!(rect, OUTPUT);
    wm.set_rect(id(1), rect);
    // Going on to fullscreen must not overwrite what was saved.
    let rect = wm.set_mode(id(1), Mode::Fullscreen).unwrap();
    wm.set_rect(id(1), rect);
    assert_eq!(wm.set_mode(id(1), Mode::Normal), Some(normal));
}

#[test]
fn leaving_fullscreen_goes_back_to_maximized() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    wm.reserve(ScreenId(0), TOP);
    let normal = wm.add(id(1), Size::new(400, 300), None, None);
    let maximized = wm.set_mode(id(1), Mode::Maximized).unwrap();
    wm.set_rect(id(1), maximized);
    let full = wm.set_mode(id(1), Mode::Fullscreen).unwrap();
    wm.set_rect(id(1), full);
    let beneath = wm.get(id(1)).unwrap().beneath;
    assert_eq!(beneath, Mode::Maximized);
    assert_eq!(wm.set_mode(id(1), beneath), Some(maximized));
    // The rectangle saved before maximizing is still there.
    assert_eq!(wm.set_mode(id(1), Mode::Normal), Some(normal));
}

#[test]
fn the_halves_share_the_usable_area_and_remember_the_normal_rectangle() {
    let mut wm = Wm::new(ScreenId(0), Rect::new(0, 0, 1281, 800), 4);
    wm.reserve(ScreenId(0), TOP);
    let normal = wm.add(id(1), Size::new(400, 300), None, None);
    let left = wm.set_mode(id(1), Mode::Half(Side::Left)).unwrap();
    assert_eq!(left, Rect::new(0, 28, 640, 772));
    wm.set_rect(id(1), left);
    // An odd pixel goes to the right half; nothing is left between them.
    let right = wm.set_mode(id(1), Mode::Half(Side::Right)).unwrap();
    assert_eq!(right, Rect::new(640, 28, 641, 772));
    wm.set_rect(id(1), right);
    // The halves follow the output.
    assert_eq!(
        wm.set_screens(&[(ScreenId(0), Rect::new(0, 0, 1000, 600))]),
        [id(1)]
    );
    assert_eq!(wm.get(id(1)).unwrap().rect, Rect::new(500, 28, 500, 572));
    assert_eq!(wm.set_mode(id(1), Mode::Normal), Some(normal));
}

#[test]
fn workspaces_keep_their_windows_apart() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    wm.add(id(1), Size::new(300, 200), None, None);
    wm.add(id(2), Size::new(300, 200), Some(id(1)), None);
    wm.add(id(3), Size::new(300, 200), None, None);
    wm.move_to_workspace(id(2), 1); // takes its parent along
    assert_eq!(stack(&wm), [3]);
    wm.switch_workspace(1);
    assert_eq!(stack(&wm), [1, 2]);
    assert!(wm.focused().is_some());
    check(&wm);
}

#[test]
fn a_window_cannot_be_moved_out_of_reach() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    wm.add(id(1), Size::new(400, 300), None, None);
    wm.move_to(id(1), Point::new(5000, -200));
    let rect = wm.get(id(1)).unwrap().rect;
    assert_eq!((rect.x, rect.y), (1280 - MIN_VISIBLE, 0));
    wm.move_to(id(1), Point::new(-5000, 5000));
    let rect = wm.get(id(1)).unwrap().rect;
    assert_eq!((rect.x, rect.y), (MIN_VISIBLE - 400, 800 - MIN_VISIBLE));
}

#[test]
fn a_window_smaller_than_what_is_kept_in_reach_goes_up_to_the_edges() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    wm.add(id(1), Size::new(10, 15), None, None);
    wm.move_to(id(1), Point::new(0, 0));
    let rect = wm.get(id(1)).unwrap().rect;
    assert_eq!((rect.x, rect.y), (0, 0));
    wm.move_to(id(1), Point::new(1270, 785));
    let rect = wm.get(id(1)).unwrap().rect;
    assert_eq!((rect.x, rect.y), (1270, 785));
    // Out of reach it goes no further than for a large one.
    wm.move_to(id(1), Point::new(-5000, 5000));
    let rect = wm.get(id(1)).unwrap().rect;
    assert_eq!((rect.x, rect.y), (0, 785));
}

#[test]
fn invariants_hold_after_random_operations() {
    // A small xorshift generator keeps the test free of dependencies.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut random = |bound: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % bound
    };
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 3);
    let mut next = 0;
    for _ in 0..5000 {
        let ids: Vec<WindowId> = wm.windows.keys().copied().collect();
        let pick = |n: u64| ids.get(n as usize % ids.len().max(1)).copied();
        let target = pick(random(64)).unwrap_or(id(0));
        match random(18) {
            0 | 1 if ids.len() < 12 => {
                next += 1;
                let parent = pick(random(64)).filter(|_| random(3) == 0);
                let size = Size::new(100 + random(900) as i32, 100 + random(600) as i32);
                wm.add(id(next), size, parent, None);
            }
            2 => wm.remove(target),
            3 => wm.focus(target),
            4 => wm.raise(target),
            5 => {
                // Like a real minimize: a window that is shown is asked for.
                wm.set_minimized(target, true);
            }
            6 => {
                let modes = [
                    Mode::Normal,
                    Mode::Maximized,
                    Mode::Fullscreen,
                    Mode::Half(Side::Left),
                    Mode::Half(Side::Right),
                ];
                let mode = modes[random(5) as usize];
                if let Some(rect) = wm.set_mode(target, mode) {
                    wm.set_rect(target, rect);
                }
            }
            7 => {
                let origin = Point::new(random(4000) as i32 - 2000, random(3000) as i32 - 1500);
                wm.move_to(target, origin);
            }
            8 => wm.switch_workspace(random(3) as usize),
            9 => drop(wm.move_to_workspace(target, random(3) as usize)),
            // The screens come, go, change, take turns being the primary
            // one and having the focus.
            10 => wm.add_screen(ScreenId(1), Rect::new(1280, 0, 1920, 1080)),
            11 => drop(wm.remove_screen(ScreenId(random(2) as u32))),
            15 => drop(wm.bring_back(ScreenId(random(2) as u32), ScreenId(random(2) as u32))),
            12 => {
                let (first, second) = (ScreenId(0), ScreenId(1));
                let other = Rect::new(1280, 100, 800, 600);
                drop(match random(2) {
                    0 => wm.set_screens(&[(first, OUTPUT), (second, other)]),
                    _ => wm.set_screens(&[(second, other), (first, OUTPUT)]),
                });
            }
            13 => wm.set_modal(target, random(2) == 0),
            14 => wm.set_parent(target, pick(random(64)).filter(|_| random(2) == 0)),
            16 => {
                // As when its program has it fill a screen: the focus
                // stays where it is, if it is anywhere.
                let focused = wm.focused();
                wm.put_on_screen(target, ScreenId(random(2) as u32));
                assert!(focused.is_none() || wm.focused() == focused);
                if let Some(rect) = wm.set_mode(target, Mode::Fullscreen) {
                    wm.set_rect(target, rect);
                }
            }
            _ => wm.set_current(ScreenId(random(2) as u32)),
        }
        check(&wm);
    }
}

#[test]
fn what_is_kept_free_along_the_edges_is_not_for_windows_that_fill_the_area() {
    let mut wm = Wm::new(ScreenId(0), Rect::new(0, 0, 1280, 800), 4);
    wm.reserve(ScreenId(0), TOP);
    wm.add(id(1), Size::new(400, 300), None, None);
    let whole = wm.set_mode(id(1), Mode::Maximized).unwrap();
    assert_eq!(whole, Rect::new(0, 28, 1280, 772));
    wm.set_rect(id(1), whole);
    // The window that filled the area makes room, and is the one that
    // changed.
    let both = Insets { bottom: 80, ..TOP };
    assert_eq!(wm.reserve(ScreenId(0), both), [id(1)]);
    assert_eq!(wm.current().usable, Rect::new(0, 28, 1280, 692));
    assert_eq!(wm.get(id(1)).unwrap().rect, Rect::new(0, 28, 1280, 692));
    // Filling the screen is filling all of it.
    assert_eq!(
        wm.set_mode(id(1), Mode::Fullscreen),
        Some(Rect::new(0, 0, 1280, 800))
    );
    // A strip that is given back.
    wm.set_mode(id(1), Mode::Maximized);
    wm.reserve(ScreenId(0), TOP);
    assert_eq!(wm.current().usable, Rect::new(0, 28, 1280, 772));
    // Along the sides too, and nothing changes when nothing does.
    let sides = Insets {
        left: 48,
        right: 16,
        ..TOP
    };
    wm.reserve(ScreenId(0), sides);
    assert_eq!(wm.current().usable, Rect::new(48, 28, 1216, 772));
    assert!(wm.reserve(ScreenId(0), sides).is_empty());
}

#[test]
fn an_edge_draws_in_and_holds_a_window_and_lets_it_go_smoothly() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    wm.reserve(ScreenId(0), TOP);
    wm.add(id(1), Size::new(400, 300), None, None);
    let mut drag = |x: i32, y: i32| {
        wm.drag_to(id(1), Point::new(x, y), Point::new(640, 400));
        wm.get(id(1)).unwrap().rect.origin()
    };
    // Far from the edges it goes where it is dragged.
    assert_eq!(drag(100, 100), Point::new(100, 100));
    // Near one it is there before the pointer is, and a little past it
    // stays there but for a pixel or two.
    assert_eq!(drag(10, 100), Point::new(1, 100));
    assert_eq!(drag(-24, 100), Point::new(-2, 100));
    assert_eq!(drag(880 + 24, 100), Point::new(882, 100));
    assert_eq!(drag(100, 500 + 24), Point::new(100, 502));
    // A corner holds it both ways.
    assert_eq!(drag(890, 510), Point::new(881, 501));
    // Farther, it is out where it is dragged.
    assert_eq!(drag(-48, 100), Point::new(-48, 100));
    assert_eq!(drag(928, 100), Point::new(928, 100));
    assert_eq!(drag(100, 548), Point::new(100, 548));
    // All the way across an edge it never goes back nor leaps.
    let sweep = |drag: &mut dyn FnMut(i32) -> i32, from: i32, to: i32| {
        let shown: Vec<i32> = (from..=to).map(&mut *drag).collect();
        assert_eq!((shown[0], shown[shown.len() - 1]), (from, to));
        for pair in shown.windows(2) {
            assert!((0..=4).contains(&(pair[1] - pair[0])), "{shown:?}");
        }
    };
    sweep(&mut |x| -drag(-x, 100).x, -60, 60);
    sweep(&mut |x| drag(x, 100).x, 820, 940);
    sweep(&mut |y| drag(100, y).y, 440, 560);
    // The top lets nothing past, and holds nothing short of it.
    assert_eq!(drag(100, 20), Point::new(100, 28));
    assert_eq!(drag(100, 40), Point::new(100, 40));
}

const SECOND: Rect = Rect::new(1280, 0, 1920, 1080);

/// Two screens side by side, the first of them the primary one.
fn two_screens() -> Wm {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 4);
    wm.add_screen(ScreenId(1), SECOND);
    wm
}

#[test]
fn another_screen_shows_what_is_on_it_whatever_workspace_shows() {
    let mut wm = two_screens();
    wm.add(id(1), Size::new(400, 300), None, None);
    assert_eq!(wm.shown(ScreenId(0)), Place::Workspace(0));
    assert_eq!(wm.shown(ScreenId(1)), Place::Screen(ScreenId(1)));
    // A new window goes where the focus is.
    wm.set_current(ScreenId(1));
    let placed = wm.add(id(2), Size::new(400, 300), None, None);
    assert!(SECOND.contains(placed.x, placed.y));
    assert_eq!(wm.get(id(2)).unwrap().place, Place::Screen(ScreenId(1)));
    assert_eq!(wm.get(id(2)).unwrap().workspace(), None);
    assert_eq!(wm.focused(), Some(id(2)));
    // Both are to be seen, and each is in front where it is.
    assert_eq!(stack(&wm), [1, 2]);
    assert_eq!(wm.front(ScreenId(0)), Some(id(1)));
    assert_eq!(wm.front(ScreenId(1)), Some(id(2)));
    // Another workspace shows on the primary screen alone, and the
    // window on the other one keeps the focus.
    wm.switch_workspace(1);
    assert_eq!(stack(&wm), [2]);
    assert_eq!(wm.focused(), Some(id(2)));
    assert_eq!(wm.current().id, ScreenId(1));
    // Turning to a window turns to its workspace and its screen.
    wm.focus(id(1));
    assert_eq!((wm.active_workspace(), wm.current().id), (0, ScreenId(0)));
    assert_eq!(stack(&wm), [2, 1]);
    // A window that fills the screen fills the one it is on.
    wm.focus(id(2));
    assert_eq!(wm.set_mode(id(2), Mode::Fullscreen), Some(SECOND));
    check(&wm);
}

#[test]
fn a_window_dragged_to_another_screen_is_in_what_that_shows() {
    let mut wm = two_screens();
    wm.add(id(1), Size::new(400, 300), None, None);
    wm.add(id(2), Size::new(200, 100), Some(id(1)), None);
    // Most of it still on the first screen: nothing changes.
    wm.move_to(id(1), Point::new(1000, 100));
    assert_eq!(wm.get(id(1)).unwrap().place, Place::Workspace(0));
    // Its middle across: it, what belongs to it, and the focus go along.
    wm.move_to(id(1), Point::new(1200, 100));
    assert_eq!(wm.get(id(1)).unwrap().rect, Rect::new(1200, 100, 400, 300));
    let fixed = Place::Screen(ScreenId(1));
    assert_eq!(wm.get(id(1)).unwrap().place, fixed);
    assert_eq!(wm.get(id(2)).unwrap().place, fixed);
    assert_eq!(wm.current().id, ScreenId(1));
    assert_eq!(wm.focused(), Some(id(2)));
    // There it stays whatever workspace shows, and back on the primary
    // screen it is on the one that does.
    wm.switch_workspace(2);
    assert_eq!(stack(&wm), [1, 2]);
    wm.move_to(id(1), Point::new(100, 100));
    assert_eq!(wm.get(id(1)).unwrap().place, Place::Workspace(2));
    assert_eq!(wm.get(id(2)).unwrap().place, Place::Workspace(2));
    assert_eq!(wm.current().id, ScreenId(0));
    check(&wm);
}

#[test]
fn a_window_put_on_a_screen_without_the_focus_covers_nothing_that_matters() {
    let places = |wm: &Wm| {
        let on = |screen| wm.on(wm.shown(ScreenId(screen))).map(|w| w.id.0).collect();
        let [first, second]: [Vec<u64>; 2] = [0, 1].map(on);
        (first, second)
    };
    let size = Size::new(400, 300);
    // Window 1 is the one put, with its dialog, 5. On the second screen
    // are 2, then 3, and 4 in front; the focus is on 6, on the first.
    let windows = |full: &[u64]| {
        let mut wm = two_screens();
        for n in [2, 3, 4] {
            wm.set_current(ScreenId(1));
            wm.add(id(n), size, None, None);
        }
        wm.set_current(ScreenId(0));
        wm.add(id(1), size, None, None);
        wm.add(id(5), size, Some(id(1)), None);
        wm.add(id(6), size, None, None);
        for &n in full {
            wm.set_mode(id(n), Mode::Fullscreen);
        }
        check(&wm);
        wm
    };
    let put = |wm: &mut Wm| {
        wm.put_on_screen(id(1), ScreenId(1));
        assert_eq!(wm.set_mode(id(1), Mode::Fullscreen), Some(SECOND));
        wm.set_rect(id(1), SECOND);
        check(wm);
    };

    // With nothing there that fills the screen, it is in front there, and
    // the focus stays where it is.
    let mut wm = windows(&[]);
    put(&mut wm);
    assert_eq!(places(&wm), (vec![6], vec![2, 3, 4, 1, 5]));
    assert_eq!(wm.focused(), Some(id(6)));
    assert_eq!(wm.front(ScreenId(1)), Some(id(5)));

    // Behind one that does, whatever is in front of that, and the focus
    // comes to it in the same order.
    let mut wm = windows(&[3]);
    put(&mut wm);
    assert_eq!(places(&wm), (vec![6], vec![2, 1, 5, 3, 4]));
    assert_eq!(wm.focused(), Some(id(6)));
    for (gone, next) in [(4, 3), (3, 5), (5, 1), (1, 2)] {
        assert_eq!(wm.front(ScreenId(1)), Some(id(gone)));
        wm.remove(id(gone));
        assert_eq!(wm.front(ScreenId(1)), Some(id(next)));
    }

    // One that is out of sight fills nothing.
    let mut wm = windows(&[3]);
    wm.set_minimized(id(3), true);
    put(&mut wm);
    assert_eq!(places(&wm).1, [2, 4, 1, 5]);

    // Behind the one that has the focus there.
    let mut wm = windows(&[]);
    wm.focus(id(4));
    put(&mut wm);
    assert_eq!(places(&wm).1, [2, 3, 1, 5, 4]);
    assert_eq!(wm.focused(), Some(id(4)));

    // From a workspace that does not show, though it had the focus there
    // after the one that has it now.
    let mut wm = windows(&[6]);
    wm.add_workspace();
    wm.move_to_workspace(id(1), 1);
    wm.focus(id(1));
    wm.switch_workspace(0);
    assert_eq!(wm.focused(), Some(id(6)));
    put(&mut wm);
    assert_eq!(wm.focused(), Some(id(6)));
    assert_eq!(wm.front(ScreenId(1)), Some(id(1)));

    // Out of sight, it stays so.
    let mut wm = windows(&[]);
    wm.set_minimized(id(1), true);
    put(&mut wm);
    assert_eq!(places(&wm), (vec![6], vec![2, 3, 4]));
    assert_eq!(wm.get(id(1)).unwrap().place, Place::Screen(ScreenId(1)));

    // With the focus, it is moved as by the user, and keeps it.
    let mut wm = windows(&[3]);
    wm.focus(id(1));
    put(&mut wm);
    assert_eq!(places(&wm), (vec![6], vec![2, 3, 4, 1, 5]));
    assert_eq!(wm.focused(), Some(id(1)));
}

#[test]
fn a_window_on_another_screen_moved_to_a_workspace_goes_to_the_primary_one() {
    let mut wm = two_screens();
    wm.set_current(ScreenId(1));
    let placed = wm.add(id(1), Size::new(400, 300), None, None);
    assert_eq!(wm.move_to_workspace(id(1), 1), [id(1)]);
    let window = wm.get(id(1)).unwrap();
    assert_eq!(window.place, Place::Workspace(1));
    assert_eq!(window.rect, placed.translate(-1280, 0));
    assert!(stack(&wm).is_empty());
    // From one workspace to another, it stays where it is.
    assert!(wm.move_to_workspace(id(1), 0).is_empty());
    assert_eq!(stack(&wm), [1]);
    check(&wm);
}

#[test]
fn an_edge_another_screen_begins_at_holds_nothing() {
    let mut wm = two_screens();
    wm.add(id(1), Size::new(400, 300), None, None);
    let mut drag = |x: i32, y: i32, pointer: Point| {
        wm.drag_to(id(1), Point::new(x, y), pointer);
        wm.get(id(1)).unwrap().rect.origin()
    };
    // On the way to the second screen, and back from it.
    assert_eq!(drag(890, 100, Point::new(1000, 110)), Point::new(890, 100));
    assert_eq!(
        drag(1270, 100, Point::new(1380, 110)),
        Point::new(1270, 100)
    );
    // The sides nothing is beyond hold as ever.
    assert_eq!(drag(-10, 100, Point::new(100, 110)), Point::new(-1, 100));
    assert_eq!(
        drag(2810, 100, Point::new(2900, 110)),
        Point::new(2801, 100)
    );
    // Below the first screen there is nothing, though the second goes on.
    assert_eq!(drag(100, 510, Point::new(200, 520)), Point::new(100, 501));
}

#[test]
fn what_was_on_a_screen_that_goes_is_on_the_active_workspace() {
    let mut wm = two_screens();
    wm.add(id(1), Size::new(400, 300), None, None);
    wm.set_current(ScreenId(1));
    wm.add(id(2), Size::new(400, 300), None, None);
    let maximized = wm.set_mode(id(2), Mode::Maximized).unwrap();
    wm.set_rect(id(2), maximized);
    // The screen with the focus goes: what was on it is on the primary
    // one, fitted to it, and that has the focus.
    assert_eq!(wm.remove_screen(ScreenId(1)), [id(2)]);
    assert_eq!(wm.screens().len(), 1);
    assert_eq!(wm.current().id, ScreenId(0));
    assert_eq!(wm.get(id(2)).unwrap().place, Place::Workspace(0));
    assert_eq!(wm.get(id(2)).unwrap().rect, OUTPUT);
    assert_eq!(stack(&wm), [1, 2]);
    // The last screen stays whatever is asked.
    assert!(wm.remove_screen(ScreenId(0)).is_empty());
    assert_eq!(wm.screens().len(), 1);
    // The primary one goes: the workspaces go along to the one left.
    wm.add_screen(ScreenId(1), SECOND);
    let first = wm.get(id(1)).unwrap().rect;
    assert_eq!(wm.remove_screen(ScreenId(0)), [id(1), id(2)]);
    assert_eq!(wm.primary().id, ScreenId(1));
    assert_eq!(wm.get(id(1)).unwrap().rect, first.translate(1280, 0));
    assert_eq!(wm.get(id(2)).unwrap().rect, SECOND);
    check(&wm);
}

#[test]
fn what_left_a_screen_goes_back_when_it_comes_back() {
    let mut wm = two_screens();
    wm.add(id(1), Size::new(400, 300), None, None);
    wm.set_current(ScreenId(1));
    let placed = wm.add(id(2), Size::new(400, 300), None, None);
    wm.add(id(3), Size::new(400, 300), None, None);
    let maximized = wm.set_mode(id(3), Mode::Maximized).unwrap();
    wm.set_rect(id(3), maximized);
    wm.add(id(4), Size::new(400, 300), None, None);
    wm.remove_screen(ScreenId(1));
    // Meanwhile one is put on another workspace, and another has a
    // dialog, which is where it is.
    wm.move_to_workspace(id(4), 1);
    wm.add(id(5), Size::new(200, 100), Some(id(2)), None);
    // The monitor comes back, told of as another screen, a little
    // further right than before.
    let back = SECOND.translate(100, 0);
    wm.add_screen(ScreenId(7), back);
    wm.set_screens(&[(ScreenId(0), OUTPUT), (ScreenId(7), back)]);
    assert_eq!(
        wm.bring_back(ScreenId(1), ScreenId(7)),
        [id(2), id(3), id(5)]
    );
    let fixed = Place::Screen(ScreenId(7));
    let window = |n| wm.get(id(n)).unwrap();
    assert_eq!(window(2).rect, placed.translate(100, 0));
    assert_eq!((window(2).place, window(5).place), (fixed, fixed));
    assert_eq!((window(3).place, window(3).rect), (fixed, back));
    assert!(back.contains(window(5).rect.x, window(5).rect.y));
    // What was elsewhere stays, and so does what was put elsewhere.
    assert_eq!(window(1).place, Place::Workspace(0));
    assert_eq!(window(4).place, Place::Workspace(1));
    // The dialog had the focus, and its screen has it again.
    assert_eq!((wm.focused(), wm.current().id), (Some(id(5)), ScreenId(7)));
    // Only once.
    assert!(wm.bring_back(ScreenId(1), ScreenId(7)).is_empty());
    check(&wm);
}

#[test]
fn the_primary_screen_coming_back_takes_its_workspaces_back() {
    let mut wm = two_screens();
    let shown = wm.add(id(1), Size::new(400, 300), None, None);
    wm.switch_workspace(1);
    let hidden = wm.add(id(2), Size::new(400, 300), None, None);
    wm.switch_workspace(0);
    wm.set_current(ScreenId(1));
    let fixed = wm.add(id(3), Size::new(400, 300), None, None);
    // The primary one goes: everything is on the one left, which is the
    // primary one now.
    wm.remove_screen(ScreenId(0));
    assert_eq!(wm.get(id(3)).unwrap().place, Place::Workspace(0));
    // It comes back as the primary one.
    wm.add_screen(ScreenId(5), OUTPUT);
    wm.set_screens(&[(ScreenId(5), OUTPUT), (ScreenId(1), SECOND)]);
    wm.bring_back(ScreenId(0), ScreenId(5));
    let window = |n| wm.get(id(n)).unwrap();
    assert_eq!(
        (window(1).place, window(1).rect),
        (Place::Workspace(0), shown)
    );
    assert_eq!(
        (window(2).place, window(2).rect),
        (Place::Workspace(1), hidden)
    );
    assert_eq!(window(3).place, Place::Screen(ScreenId(1)));
    assert_eq!(window(3).rect, fixed);
    check(&wm);
}

#[test]
fn another_primary_screen_takes_the_workspaces_over() {
    let mut wm = two_screens();
    let shown = wm.add(id(1), Size::new(400, 300), None, None);
    wm.switch_workspace(1);
    let hidden = wm.add(id(2), Size::new(400, 300), None, None);
    wm.switch_workspace(0);
    wm.set_current(ScreenId(1));
    let fixed = wm.add(id(3), Size::new(400, 300), None, None);
    let changed = wm.set_screens(&[(ScreenId(1), SECOND), (ScreenId(0), OUTPUT)]);
    assert_eq!(wm.primary().id, ScreenId(1));
    // What shows stays where it is: what was on the screen that is the
    // primary one now is on the workspace, and what showed on the other
    // is on that one.
    assert_eq!(wm.get(id(1)).unwrap().place, Place::Screen(ScreenId(0)));
    assert_eq!(wm.get(id(3)).unwrap().place, Place::Workspace(0));
    assert_eq!(wm.get(id(1)).unwrap().rect, shown);
    assert_eq!(wm.get(id(3)).unwrap().rect, fixed);
    // What does not show goes along to the primary screen.
    assert_eq!(changed, [id(2)]);
    assert_eq!(wm.get(id(2)).unwrap().rect, hidden.translate(1280, 0));
    assert_eq!(wm.get(id(2)).unwrap().place, Place::Workspace(1));
    assert_eq!(wm.current().id, ScreenId(1));
    check(&wm);
}

#[test]
fn each_screen_keeps_its_own_edges_free() {
    let mut wm = two_screens();
    wm.reserve(ScreenId(0), Insets { bottom: 80, ..TOP });
    wm.reserve(ScreenId(1), TOP);
    assert_eq!(
        wm.screen(ScreenId(0)).unwrap().usable,
        Rect::new(0, 28, 1280, 692)
    );
    assert_eq!(
        wm.screen(ScreenId(1)).unwrap().usable,
        Rect::new(1280, 28, 1920, 1052)
    );
    // Points between and beyond the screens belong to the nearest.
    assert_eq!(wm.screen_at(Point::new(-50, 2000)).id, ScreenId(0));
    assert_eq!(wm.screen_at(Point::new(5000, 10)).id, ScreenId(1));
    assert!(wm.screen_containing(Point::new(100, 900)).is_none());
}

#[test]
fn workspaces_come_and_go_at_the_end() {
    let mut wm = Wm::new(ScreenId(0), OUTPUT, 1);
    // The last one there is stays.
    assert!(!wm.remove_workspace());
    wm.add_workspace();
    wm.add_workspace();
    assert_eq!(wm.workspace_count(), 3);
    wm.add(id(1), Size::new(400, 300), None, None);
    wm.switch_workspace(2);
    wm.add(id(2), Size::new(400, 300), None, None);
    // The one that shows goes: the screen shows the one before it, with
    // the windows of both.
    assert!(wm.remove_workspace());
    assert_eq!((wm.workspace_count(), wm.active_workspace()), (2, 1));
    assert_eq!(wm.get(id(2)).unwrap().place, Place::Workspace(1));
    assert_eq!(stack(&wm), [2]);
    // One that does not show gives its windows to the one before it.
    wm.switch_workspace(0);
    assert!(wm.remove_workspace());
    assert_eq!(wm.workspace_count(), 1);
    assert_eq!(stack(&wm), [1, 2]);
    // However many screens there are.
    wm.add_screen(ScreenId(1), SECOND);
    wm.add_workspace();
    assert!(wm.remove_workspace());
    check(&wm);
}
