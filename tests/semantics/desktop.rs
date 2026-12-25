//! What programs that show the desktop are told: the windows there are,
//! their state, the workspaces, and who may be given the focus.

use protocols::ext_foreign_toplevel_list_v1::client::{
    Event as ToplevelEvent, ExtForeignToplevelListV1, ext_foreign_toplevel_handle_v1 as handle,
    ext_foreign_toplevel_list_v1 as toplevel_list,
};
use protocols::ext_workspace_v1::client::{
    Event as WorkspaceEvent, ExtWorkspaceHandleV1, ExtWorkspaceManagerV1,
    ext_workspace_group_handle_v1 as workspace_group, ext_workspace_handle_v1 as workspace_handle,
    ext_workspace_manager_v1 as workspace_manager,
};
use protocols::wayland::client::{WlCompositor, WlOutput, WlSeat};
use protocols::wlr_foreign_toplevel_management_v1::client::{
    Event as ManagedEvent, ZwlrForeignToplevelHandleV1, ZwlrForeignToplevelManagerV1,
    zwlr_foreign_toplevel_handle_v1 as managed_handle,
    zwlr_foreign_toplevel_manager_v1 as managed_manager,
};
use protocols::xdg_activation_v1::client::{
    Event as ActivationEvent, XdgActivationV1, xdg_activation_token_v1 as activation_token,
};
use protocols::xdg_activation_v1::xdg_activation_token_v1;
use protocols::xdg_shell::client::{Event as XdgEvent, XdgWmBase, xdg_toplevel};
use protocols::xdg_system_bell_v1::client::XdgSystemBellV1;
use protocols::xdg_toplevel_tag_v1::client::XdgToplevelTagManagerV1;

use oriel::geometry::Rect;
use serde_json::json;

use crate::harness::*;
use oriel::wm::{Mode, Place, WindowId};

/// What a list of windows and its handles were told, in words; each
/// handle goes by its place in `handles`, where new ones are added, also
/// those that were announced among events nobody looked at.
fn toplevel_events(events: Vec<Event>, handles: &mut Vec<u32>) -> Vec<String> {
    let mut names = Vec::new();
    for event in events {
        match event {
            Event::Toplevel(ToplevelEvent::ExtForeignToplevelListV1(_, event)) => match event {
                toplevel_list::Event::Toplevel { toplevel } => {
                    handles.push(toplevel.id());
                    names.push(format!("new {}", handles.len() - 1));
                }
                toplevel_list::Event::Finished => names.push("finished".to_string()),
            },
            Event::Toplevel(ToplevelEvent::ExtForeignToplevelHandleV1(target, event)) => {
                let known = handles.iter().position(|id| *id == target.id());
                let index = known.unwrap_or_else(|| {
                    handles.push(target.id());
                    handles.len() - 1
                });
                names.push(match event {
                    handle::Event::Identifier { .. } => format!("{index} identifier"),
                    handle::Event::Title { title } => format!("{index} title {title}"),
                    handle::Event::AppId { app_id } => format!("{index} app {app_id}"),
                    handle::Event::Done => format!("{index} done"),
                    handle::Event::Closed => format!("{index} closed"),
                });
            }
            _ => {}
        }
    }
    names
}

#[test]
fn the_windows_there_are_are_listed_with_what_they_are_called() {
    let mut session = Session::new();
    let first = session.open_window(400, 300);
    first.toplevel.set_title("One");
    first.toplevel.set_app_id("org.example.one");
    session.pump();

    // Those that are there already, then those that come.
    let list: ExtForeignToplevelListV1 = session.bind(1);
    let mut handles = Vec::new();
    let events = toplevel_events(session.pump(), &mut handles);
    assert_eq!(
        events,
        [
            "new 0",
            "0 identifier",
            "0 title One",
            "0 app org.example.one",
            "0 done"
        ]
    );
    list.destroy();
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_list_of_windows_follows_them_until_it_is_told_to_stop() {
    let mut session = Session::new();
    let list: ExtForeignToplevelListV1 = session.bind(1);
    let mut handles = Vec::new();
    assert!(toplevel_events(session.pump(), &mut handles).is_empty());

    // A window is listed once it is mapped, not before.
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    toplevel.set_title("Draft");
    surface.commit();
    let events = session.pump();
    let serial = last_configure(&events).expect("an initial configure");
    assert!(toplevel_events(events, &mut handles).is_empty());
    xdg_surface.ack_configure(serial);
    session.draw(&surface, 300, 200);
    let events = toplevel_events(session.pump(), &mut handles);
    assert_eq!(events, ["new 0", "0 identifier", "0 title Draft", "0 done"]);

    // A new name is told, the same one again is not.
    toplevel.set_title("Final");
    toplevel.set_title("Final");
    let events = toplevel_events(session.pump(), &mut handles);
    assert_eq!(events, ["0 title Final", "0 done"]);

    // No two windows are known by the same identifier.
    let other = session.open_window(200, 100);
    let identifiers = |events: &[Event]| -> Vec<String> {
        let identifier = |event: &Event| match event {
            Event::Toplevel(ToplevelEvent::ExtForeignToplevelHandleV1(
                _,
                handle::Event::Identifier { identifier },
            )) => Some(identifier.clone()),
            _ => None,
        };
        events.iter().filter_map(identifier).collect()
    };
    let again: ExtForeignToplevelListV1 = session.bind(1);
    let listed = identifiers(&session.pump());
    assert_eq!(listed.len(), 2);
    assert_ne!(listed[0], listed[1]);
    let printable = |name: &String| name.bytes().all(|byte| byte.is_ascii_graphic());
    assert!(
        listed
            .iter()
            .all(|name| !name.is_empty() && name.len() <= 32 && printable(name))
    );
    // The compositor's own socket calls them the same, for a window chosen
    // there to be captured by its name.
    let windows = ask(&mut session.state, json!({"do": "windows"})).unwrap();
    let mut told: Vec<String> = windows
        .as_array()
        .unwrap()
        .iter()
        .map(|window| window["identifier"].as_str().unwrap().to_owned())
        .collect();
    let mut listed = listed.clone();
    told.sort();
    listed.sort();
    assert_eq!(told, listed);
    again.destroy();

    // A window that goes away is closed for those that knew it.
    other.toplevel.destroy();
    other.xdg_surface.destroy();
    toplevel.destroy();
    // The handles of a list outlive it, so those of the second hear too.
    let mut events = toplevel_events(session.pump(), &mut handles);
    events.sort();
    assert_eq!(events, ["0 closed", "1 closed", "2 closed", "3 closed"]);

    // Told to stop, the list says it has, and hears of nothing new.
    list.stop();
    let events = toplevel_events(session.pump(), &mut handles);
    assert_eq!(events, ["finished"]);
    session.open_window(200, 100);
    assert!(toplevel_events(session.pump(), &mut handles).is_empty());
    assert!(session.protocol_error().is_none());
}

/// What a client that follows the windows was told among some events,
/// each as a word or two, with the handle it is about.
pub(crate) fn managed_told(events: Vec<Event>) -> Vec<(ZwlrForeignToplevelHandleV1, String)> {
    let said = |event: Event| match event {
        Event::Managed(ManagedEvent::ZwlrForeignToplevelManagerV1(
            _,
            managed_manager::Event::Toplevel { toplevel },
        )) => Some((toplevel, "new".to_string())),
        Event::Managed(ManagedEvent::ZwlrForeignToplevelHandleV1(handle, event)) => {
            let said = match event {
                managed_handle::Event::Title { title } => format!("title {title}"),
                managed_handle::Event::AppId { app_id } => format!("app {app_id}"),
                managed_handle::Event::OutputEnter { .. } => "enter".to_string(),
                managed_handle::Event::OutputLeave { .. } => "leave".to_string(),
                managed_handle::Event::State { state } => {
                    let flags = state.chunks_exact(4);
                    let flags = flags.map(|flag| u32::from_ne_bytes(flag.try_into().unwrap()));
                    format!("state {:?}", flags.collect::<Vec<u32>>())
                }
                managed_handle::Event::Done => "done".to_string(),
                managed_handle::Event::Closed => "closed".to_string(),
                managed_handle::Event::Parent { parent } => {
                    format!("parent {}", parent.is_some())
                }
            };
            Some((handle, said))
        }
        _ => None,
    };
    events.into_iter().filter_map(said).collect()
}

#[test]
fn a_task_bar_is_told_of_the_windows_and_their_state_and_can_change_it() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _output: WlOutput = session.bind(4);
    session.pump();
    let first = session.open_window(400, 300);
    first.toplevel.set_title("First");
    first.toplevel.set_app_id("org.example.First");
    session.pump();
    let (maximized, minimized, activated, fullscreen) = (0, 1, 2, 3);

    // The windows there are, each with all that is known of it.
    let manager: ZwlrForeignToplevelManagerV1 = session.bind(3);
    let told = managed_told(session.pump());
    let words: Vec<&str> = told.iter().map(|(_, said)| said.as_str()).collect();
    let all = [
        "new",
        "title First",
        "app org.example.First",
        "enter",
        "state [2]",
        "done",
    ];
    assert_eq!(words, all);
    let one = told[0].0.clone();
    // And those that come, which take the focus from the one before.
    // (Opened step by step, so that nothing it is told on the way is
    // lost.)
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let toplevel = xdg_surface.get_toplevel();
    surface.commit();
    let mut events = session.pump();
    xdg_surface.ack_configure(last_configure(&events).unwrap());
    session.draw(&surface, 300, 200);
    events.extend(session.pump());
    let second = Window {
        surface,
        xdg_surface,
        toplevel,
    };
    let told = managed_told(events);
    let two = told[0].0.clone();
    let of = |told: &[(ZwlrForeignToplevelHandleV1, String)],
              handle: &ZwlrForeignToplevelHandleV1| {
        let own = told.iter().filter(|(of, _)| of == handle);
        own.map(|(_, said)| said.clone()).collect::<Vec<String>>()
    };
    assert_eq!(of(&told, &two), ["new", "enter", "state [2]", "done"]);
    assert_eq!(of(&told, &one), ["state []", "done"]);
    // Nothing is said while nothing is different.
    session.state.pointer_motion(0, 900.0, 600.0);
    assert!(managed_told(session.pump()).is_empty());

    // What the bar asks for is done, and it hears what came of it.
    let windows: Vec<_> = session.state.wm.visible().map(|window| window.id).collect();
    one.activate(&seat);
    let told = managed_told(session.pump());
    assert_eq!(session.state.wm.focused(), Some(windows[0]));
    assert_eq!(
        of(&told, &one),
        [format!("state [{activated}]"), "done".to_string()]
    );
    assert_eq!(of(&told, &two), ["state []", "done"]);
    two.set_minimized();
    let told = managed_told(session.pump());
    assert_eq!(
        of(&told, &two),
        [format!("state [{minimized}]"), "done".to_string()]
    );
    assert_eq!(session.state.wm.visible().count(), 1);
    two.unset_minimized();
    session.pump();
    assert_eq!(session.state.wm.visible().count(), 2);
    // (The window follows whatever it is asked for; what the bar hears
    // on the way is kept.)
    let follow = |session: &mut Session| {
        let mut events = session.pump();
        let size = last_toplevel_configure(&events).map(|c| (c.0, c.1));
        first
            .xdg_surface
            .ack_configure(last_configure(&events).unwrap());
        session.draw(&first.surface, 1280, 800);
        events.extend(session.pump());
        (size, managed_told(events))
    };
    one.set_maximized();
    let (size, told) = follow(&mut session);
    assert_eq!(size, Some((1280, 800)));
    let state = format!("state [{maximized}, {activated}]");
    assert!(of(&told, &one).contains(&state), "{told:?}");
    one.unset_maximized();
    one.set_fullscreen(None);
    let (_, told) = follow(&mut session);
    let state = format!("state [{activated}, {fullscreen}]");
    assert!(of(&told, &one).contains(&state), "{told:?}");

    // On another workspace it is on no output; and a title that changes
    // is told.
    session.state.show_workspace(1);
    let told = managed_told(session.pump());
    assert!(of(&told, &two).contains(&"leave".to_string()), "{told:?}");
    second.toplevel.set_title("Second");
    assert_eq!(
        of(&managed_told(session.pump()), &two),
        ["title Second", "done"]
    );
    // Asked to close, the window is; gone, its handle stands for
    // nothing, and what is asked of it comes to nothing.
    two.close();
    let closing = session.pump().iter().any(|event| {
        matches!(
            event,
            Event::Xdg(XdgEvent::XdgToplevel(_, xdg_toplevel::Event::Close))
        )
    });
    assert!(closing);
    second.toplevel.destroy();
    second.xdg_surface.destroy();
    second.surface.destroy();
    assert_eq!(of(&managed_told(session.pump()), &two), ["closed"]);
    two.activate(&seat);
    two.destroy();
    // One that has heard enough hears of no more windows.
    manager.stop();
    let finished = session.pump().iter().any(|event| {
        matches!(
            event,
            Event::Managed(ManagedEvent::ZwlrForeignToplevelManagerV1(
                _,
                managed_manager::Event::Finished
            ))
        )
    });
    assert!(finished);
    let _third = session.open_window(200, 100);
    assert!(
        managed_told(session.pump())
            .iter()
            .all(|(of, _)| *of == one)
    );
    assert!(session.protocol_error().is_none());
}

/// What a client that follows the workspaces has heard so far.
#[derive(Default)]
struct Heard {
    handles: Vec<ExtWorkspaceHandleV1>,
    names: Vec<String>,
    /// Whether each shows, as it was last told.
    active: Vec<bool>,
    groups: u32,
    /// Outputs and workspaces that were said to be in the group.
    outputs: u32,
    entered: u32,
    done: u32,
    finished: bool,
}

impl Heard {
    fn hear(&mut self, events: Vec<Event>) {
        for event in events {
            let Event::Workspace(event) = event else {
                continue;
            };
            match event {
                WorkspaceEvent::ExtWorkspaceManagerV1(_, event) => match event {
                    workspace_manager::Event::WorkspaceGroup { .. } => self.groups += 1,
                    workspace_manager::Event::Workspace { workspace } => {
                        self.handles.push(workspace);
                        self.active.push(false);
                    }
                    workspace_manager::Event::Done => self.done += 1,
                    workspace_manager::Event::Finished => self.finished = true,
                },
                WorkspaceEvent::ExtWorkspaceGroupHandleV1(_, event) => match event {
                    workspace_group::Event::OutputEnter { .. } => self.outputs += 1,
                    workspace_group::Event::OutputLeave { .. } => self.outputs -= 1,
                    workspace_group::Event::WorkspaceEnter { .. } => self.entered += 1,
                    _ => {}
                },
                WorkspaceEvent::ExtWorkspaceHandleV1(handle, event) => match event {
                    workspace_handle::Event::Name { name } => self.names.push(name),
                    workspace_handle::Event::State { state } => {
                        let at = self.handles.iter().position(|known| *known == handle);
                        self.active[at.expect("a workspace that was told of")] = state.0 & 1 != 0;
                    }
                    _ => {}
                },
            }
        }
    }
}

#[test]
fn the_workspaces_are_told_with_which_of_them_show_and_one_is_shown_when_asked_for() {
    let mut session = Session::new();
    let _output: WlOutput = session.bind(4);
    session.pump();
    let manager: ExtWorkspaceManagerV1 = session.bind(1);
    let mut heard = Heard::default();

    // One group of all the workspaces, on the output there is; the
    // first of them shows.
    heard.hear(session.pump());
    assert_eq!(
        (heard.groups, heard.outputs, heard.entered, heard.done),
        (1, 1, 4, 1)
    );
    assert_eq!(heard.names, ["1", "2", "3", "4"]);
    assert_eq!(heard.active, [true, false, false, false]);
    // Turned to another by other means, the client hears of both, once.
    session.state.show_workspace(2);
    heard.hear(session.pump());
    assert_eq!(heard.active, [false, false, true, false]);
    assert_eq!(heard.done, 2);
    session.state.pointer_motion(0, 300.0, 300.0);
    heard.hear(session.pump());
    assert_eq!(heard.done, 2);

    // What it asks for happens when it says that it means it.
    heard.handles[1].activate();
    session.pump();
    assert_eq!(session.state.wm.active_workspace(), 2);
    manager.commit();
    heard.hear(session.pump());
    assert_eq!(session.state.wm.active_workspace(), 1);
    assert_eq!(heard.active, [false, true, false, false]);
    // What a workspace cannot do comes to nothing.
    heard.handles[1].deactivate();
    heard.handles[3].remove();
    manager.commit();
    heard.hear(session.pump());
    assert_eq!(heard.active, [false, true, false, false]);

    // Another output is in no group, showing no workspace; one asked
    // for while it has the focus shows on the primary output.
    let (second, _bound) = second_output(&mut session, 1);
    heard.hear(session.pump());
    assert_eq!(heard.outputs, 1);
    assert_eq!(session.state.wm.shown(second), Place::Screen(second));
    session.state.wm.set_current(second);
    session.state.show_workspace(3);
    heard.hear(session.pump());
    assert_eq!(heard.active, [false, false, false, true]);
    session.state.remove_output(second);
    heard.hear(session.pump());
    assert_eq!(heard.outputs, 1);

    // One that has heard enough hears no more.
    manager.stop();
    heard.hear(session.pump());
    assert!(heard.finished);
    let done = heard.done;
    session.state.show_workspace(0);
    heard.hear(session.pump());
    assert_eq!(heard.done, done);
    assert!(session.protocol_error().is_none());
}

/// Asks for a token to hand the focus on with.
fn activation_token(session: &mut Session, activation: &XdgActivationV1) -> String {
    let request = activation.get_activation_token();
    request.commit();
    let token = session.pump().into_iter().find_map(|event| match event {
        Event::Activation(ActivationEvent::XdgActivationTokenV1(
            _,
            activation_token::Event::Done { token },
        )) => Some(token),
        _ => None,
    });
    request.destroy();
    token.expect("a token")
}

#[test]
fn a_task_bar_that_has_a_window_fill_a_screen_brings_it_forward_there() {
    let mut session = Session::new();
    let (second, output) = second_output(&mut session, 1);
    let _windows = [(); 2].map(|()| session.open_window(400, 300));
    let [back, front] = [1, 2].map(WindowId);
    session.state.wm.move_to_screen(front, second);
    session.state.set_window_mode(front, Mode::Fullscreen);
    let _manager: ZwlrForeignToplevelManagerV1 = session.bind(3);
    let told = managed_told(session.pump());
    let news = told.iter().filter(|(_, said)| said == "new");
    let handles: Vec<_> = news.map(|(handle, _)| handle.clone()).collect();
    assert_eq!(session.state.wm.focused(), Some(front));

    // What is seen there and what has the keyboard are the same window,
    // also when that fills a screen already.
    let there = |session: &Session| {
        let wm = &session.state.wm;
        let on = wm.on(Place::Screen(second)).last();
        (on.map(|window| window.id), wm.focused())
    };
    for full in [false, true] {
        if full {
            session.state.wm.move_to_workspace(back, 0);
            session.state.focus_window(front);
            assert_eq!(there(&session), (Some(front), Some(front)));
        }
        let mode = session.state.wm.get(back).unwrap().mode;
        assert_eq!(mode == Mode::Fullscreen, full);
        handles[0].set_fullscreen(Some(&output));
        let events = session.pump();
        assert_eq!(there(&session), (Some(back), Some(back)));
        let (width, height, _) = last_toplevel_configure(&events).unwrap();
        assert_eq!((width, height), (1920, 1080));
    }
    // So does having it maximized.
    session.state.set_window_mode(back, Mode::Normal);
    session.state.focus_window(front);
    assert_eq!(there(&session), (Some(front), Some(front)));
    handles[0].set_maximized();
    session.pump();
    assert_eq!(there(&session), (Some(back), Some(back)));
}

#[test]
fn a_token_of_the_program_the_user_is_with_gives_a_window_the_focus_once() {
    let mut session = Session::new();
    let activation: XdgActivationV1 = session.bind(1);
    session.state.pointer_motion(0, 1000.0, 700.0);
    // Asked for by a client that has neither the keyboard nor the
    // pointer: a token like any other, which gives nothing.
    let idle = activation_token(&mut session, &activation);
    let back = session.open_window(400, 300);
    let front = session.open_window(400, 300);
    let (behind, ahead) = (Rect::new(0, 0, 400, 300), Rect::new(32, 32, 400, 300));
    assert_eq!(session.frames()[0], ahead);
    let told = session.state.subscribe();
    heard(&mut session, &told);
    activation.activate(&idle, &back.surface);
    activation.activate("made up", &back.surface);
    // Its window is only said to want the user's attention, each time.
    let attention = json!({"event": "attention", "window": 1});
    assert_eq!(heard(&mut session, &told), [attention.clone(), attention]);
    assert_eq!(session.frames()[0], ahead);

    let token = activation_token(&mut session, &activation);
    assert_ne!(token, idle);
    activation.activate(&token, &back.surface);
    session.pump();
    assert_eq!(session.frames()[0], behind, "raised and focused");
    let back_id = session.state.wm.focused();

    // It was used.
    activation.activate(&token, &front.surface);
    session.pump();
    assert_eq!(session.state.wm.focused(), back_id);

    let request = activation.get_activation_token();
    request.commit();
    request.commit();
    session.pump();
    let expected = (
        request.id(),
        xdg_activation_token_v1::Error::AlreadyUsed.raw(),
    );
    assert_eq!(session.protocol_error(), Some(expected));
}

#[test]
fn a_bell_is_told_with_the_window_it_is_for() {
    let mut session = Session::new();
    let bell: XdgSystemBellV1 = session.bind(1);
    let compositor: WlCompositor = session.bind(6);
    let window = session.open_window(400, 300);
    let told = session.state.subscribe();
    heard(&mut session, &told);

    bell.ring(Some(&window.surface));
    bell.ring(None);
    // A surface that is no window's says nothing of which one it is for.
    bell.ring(Some(&compositor.create_surface()));
    assert_eq!(
        heard(&mut session, &told),
        [
            json!({"event": "bell", "window": 1}),
            json!({"event": "bell", "window": null}),
            json!({"event": "bell", "window": null}),
        ]
    );
}

#[test]
fn a_window_keeps_its_tag_and_description() {
    let mut session = Session::new();
    let tags: XdgToplevelTagManagerV1 = session.bind(1);
    let window = session.open_window(400, 300);
    tags.set_toplevel_tag(&window.toplevel, "settings");
    tags.set_toplevel_description(&window.toplevel, "设置");
    tags.set_toplevel_tag(&window.toplevel, "main window");
    session.pump();
    let id = session.state.wm.focused().unwrap();
    let data = &session.state.toplevels[&session.state.toplevel_of(id).unwrap()];
    assert_eq!(data.tag, "main window");
    assert_eq!(data.description, "设置");
    assert_eq!(session.protocol_error(), None);
}
