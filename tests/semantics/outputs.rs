//! Outputs: how clients are told of them, their scale, and what becomes of
//! what one showed when it goes.

use protocols::fractional_scale_v1::client::{
    Event as FractionalEvent, WpFractionalScaleManagerV1,
    wp_fractional_scale_v1 as fractional_scale,
};
use protocols::fractional_scale_v1::wp_fractional_scale_manager_v1;
use protocols::viewporter::client::WpViewporter;
use protocols::wayland::client::{
    Event as WaylandEvent, WlCompositor, WlOutput, wl_output, wl_registry,
    wl_surface as client_surface,
};
use protocols::xdg_output_v1::client::{
    Event as OutputEvent, ZxdgOutputManagerV1, zxdg_output_v1 as logical_output,
};

use serde_json::json;

use oriel::backend::{HEADLESS_OUTPUT, Head};
use oriel::geometry::{Point, Rect, Scale};
use oriel::input::BUTTON_LEFT;

use crate::harness::*;
use oriel::wm::Place;

#[test]
fn globals_are_announced() {
    let session = Session::new();
    let globals: Vec<_> = session
        .globals
        .iter()
        .map(|(_, interface, version)| (interface.as_str(), *version))
        .collect();
    assert_eq!(
        globals,
        [
            ("wl_compositor", 6),
            ("wl_subcompositor", 1),
            ("wl_shm", 1),
            ("xdg_wm_base", 7),
            ("wl_seat", 8),
            ("zxdg_decoration_manager_v1", 1),
            ("wl_data_device_manager", 3),
            ("zwp_text_input_manager_v3", 1),
            ("wp_cursor_shape_manager_v1", 2),
            ("zxdg_output_manager_v1", 3),
            ("wp_viewporter", 1),
            ("wp_fractional_scale_manager_v1", 1),
            ("wp_presentation", 2),
            ("wp_color_manager_v1", 1),
            ("wp_color_representation_manager_v1", 1),
            ("ext_background_effect_manager_v1", 1),
            ("oriel_surface_effect_manager_v1", 1),
            ("zwp_idle_inhibit_manager_v1", 1),
            ("ext_idle_notifier_v1", 2),
            ("wp_single_pixel_buffer_manager_v1", 1),
            ("xdg_activation_v1", 1),
            ("zxdg_exporter_v1", 1),
            ("zxdg_importer_v1", 1),
            ("zxdg_exporter_v2", 1),
            ("zxdg_importer_v2", 1),
            ("xdg_wm_dialog_v1", 1),
            ("xdg_toplevel_icon_manager_v1", 1),
            ("xdg_toplevel_drag_manager_v1", 1),
            ("xdg_toplevel_tag_manager_v1", 1),
            ("xdg_system_bell_v1", 1),
            ("zwp_primary_selection_device_manager_v1", 1),
            ("zwp_relative_pointer_manager_v1", 1),
            ("zwp_tablet_manager_v2", 2),
            ("zwp_pointer_constraints_v1", 1),
            ("zwp_pointer_gestures_v1", 3),
            ("wp_tearing_control_manager_v1", 1),
            ("wp_fifo_manager_v1", 1),
            ("wp_commit_timing_manager_v1", 1),
            // Those kept from programs in a sandbox.
            ("zwp_input_method_manager_v2", 1),
            ("zwp_virtual_keyboard_manager_v1", 1),
            ("zwp_keyboard_shortcuts_inhibit_manager_v1", 1),
            ("ext_foreign_toplevel_image_capture_source_manager_v1", 1),
            ("hyprland_toplevel_export_manager_v1", 2),
            ("ext_foreign_toplevel_list_v1", 1),
            ("zwlr_foreign_toplevel_manager_v1", 3),
            ("ext_workspace_manager_v1", 1),
            ("zwlr_layer_shell_v1", 5),
            ("ext_session_lock_manager_v1", 1),
            ("zwlr_gamma_control_manager_v1", 1),
            ("ext_data_control_manager_v1", 1),
            ("wp_security_context_manager_v1", 1),
            // And those it may have when the user lets it.
            ("ext_output_image_capture_source_manager_v1", 1),
            ("ext_image_copy_capture_manager_v1", 1),
            // One for each output, which there is one of.
            ("wl_output", 4),
        ]
    );
}

#[test]
fn an_output_describes_itself_when_bound() {
    let mut session = Session::new();
    let output: WlOutput = session.bind(4);
    let events = session.pump();
    let names: Vec<_> = events
        .iter()
        .map(|event| match event {
            Event::Wayland(WaylandEvent::WlOutput(target, event)) => {
                assert_eq!(target, &output);
                match event {
                    wl_output::Event::Geometry { .. } => "geometry",
                    wl_output::Event::Mode { .. } => "mode",
                    wl_output::Event::Done => "done",
                    wl_output::Event::Scale { .. } => "scale",
                    wl_output::Event::Name { .. } => "name",
                    wl_output::Event::Description { .. } => "description",
                }
            }
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(
        names,
        ["geometry", "mode", "scale", "name", "description", "done"]
    );
}

#[test]
fn an_old_client_gets_only_the_output_events_of_its_version() {
    let mut session = Session::new();
    let _output: WlOutput = session.bind(1);
    let events = session.pump();
    assert_eq!(events.len(), 2, "{events:?}"); // geometry and mode
}

#[test]
fn a_scaled_output_tells_clients_and_measures_windows_in_logical_pixels() {
    let mut session = Session::with_scale(2);
    let output: WlOutput = session.bind(4);
    let window = session.open_window(300, 200);
    let events = session.pump();
    assert!(events.is_empty(), "{events:?}");

    // What the client was told while the window came up.
    let compositor: WlCompositor = session.bind(6);
    let surface = compositor.create_surface();
    let told: Vec<String> = session
        .pump()
        .into_iter()
        .map(|event| match event {
            Event::Wayland(WaylandEvent::WlSurface(target, event)) => {
                assert_eq!(target, surface);
                match event {
                    client_surface::Event::PreferredBufferScale { factor } => {
                        format!("preferred scale {factor}")
                    }
                    client_surface::Event::Enter { output: entered } => {
                        assert_eq!(entered, output);
                        "enter".to_string()
                    }
                    other => format!("{other:?}"),
                }
            }
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(told, ["preferred scale 2", "enter"]);

    // A buffer with twice the pixels is the same window on screen.
    window.surface.set_buffer_scale(2);
    session.draw(&window.surface, 600, 400);
    session.pump();
    assert_eq!(session.error, None);
    assert_eq!(session.frames(), [Rect::new(0, 0, 300, 200)]);

    // A new scale reaches the output object and every surface.
    session.state.set_output_scale(ONLY, Scale::ONE);
    let mut seen = Vec::new();
    for event in session.pump() {
        match event {
            Event::Wayland(WaylandEvent::WlOutput(_, wl_output::Event::Scale { factor })) => {
                seen.push(format!("output scale {factor}"));
            }
            Event::Wayland(WaylandEvent::WlOutput(_, wl_output::Event::Mode { width, .. })) => {
                seen.push(format!("mode width {width}"));
            }
            Event::Wayland(WaylandEvent::WlSurface(
                _,
                client_surface::Event::PreferredBufferScale { factor },
            )) => seen.push(format!("preferred scale {factor}")),
            _ => {}
        }
    }
    seen.sort();
    assert_eq!(
        seen,
        [
            "mode width 1280",
            "output scale 1",
            "preferred scale 1",
            "preferred scale 1"
        ]
    );
}

#[test]
fn a_scale_that_is_no_whole_number_is_told_as_it_is_to_those_who_ask() {
    let mut session = Session::new();
    let window = session.open_window(300, 200);
    let manager: WpFractionalScaleManagerV1 = session.bind(1);
    let told = manager.get_fractional_scale(&window.surface);
    // In 120ths, and what a surface is told as a whole number besides.
    let scales = |events: Vec<Event>| -> Vec<String> {
        let scale = |event: Event| match event {
            Event::Fractional(FractionalEvent::WpFractionalScaleV1(
                _,
                fractional_scale::Event::PreferredScale { scale },
            )) => Some(format!("scale {scale}")),
            Event::Wayland(WaylandEvent::WlSurface(
                _,
                client_surface::Event::PreferredBufferScale { factor },
            )) => Some(format!("whole scale {factor}")),
            Event::Wayland(WaylandEvent::WlOutput(_, wl_output::Event::Scale { factor })) => {
                Some(format!("output scale {factor}"))
            }
            Event::Wayland(WaylandEvent::WlOutput(_, wl_output::Event::Mode { width, .. })) => {
                Some(format!("mode width {width}"))
            }
            _ => None,
        };
        events.into_iter().filter_map(scale).collect()
    };
    assert_eq!(scales(session.pump()), ["scale 120"]);

    // One and a half: the output has half as many pixels again, and a
    // client that knows whole scales only draws at the next one.
    let _output: WlOutput = session.bind(4);
    session.pump();
    session.state.set_output_scale(ONLY, "1.5".parse().unwrap());
    assert_eq!(
        scales(session.pump()),
        [
            "whole scale 2",
            "scale 180",
            "mode width 1920",
            "output scale 2"
        ]
    );
    // From there to two is news only to those who hear it as it is.
    session.state.set_output_scale(ONLY, Scale::whole(2));
    let seen = scales(session.pump());
    assert_eq!(seen[0], "scale 240");
    assert!(!seen.contains(&"whole scale 2".to_string()), "{seen:?}");

    // The window is as large as its viewport says, whatever the buffer.
    session.state.set_output_scale(ONLY, "1.5".parse().unwrap());
    let viewporter: WpViewporter = session.bind(1);
    let viewport = viewporter.get_viewport(&window.surface);
    viewport.set_destination(300, 200);
    session.draw(&window.surface, 450, 300);
    session.pump();
    assert_eq!(session.error, None);
    assert_eq!(session.frames(), [Rect::new(0, 0, 300, 200)]);

    // Once it is no longer listened to, nothing is told.
    told.destroy();
    session.pump();
    session.state.set_output_scale(ONLY, Scale::ONE);
    assert_eq!(scales(session.pump())[0], "whole scale 1");

    manager.get_fractional_scale(&window.surface);
    manager.get_fractional_scale(&window.surface);
    session.pump();
    let error = wp_fractional_scale_manager_v1::Error::FractionalScaleExists;
    assert_eq!(session.protocol_error(), Some((manager.id(), error.raw())));
}

#[test]
fn an_output_is_told_of_in_logical_pixels_too() {
    let mut session = Session::with_scale(2);
    let output: WlOutput = session.bind(4);
    session.pump();
    let manager: ZxdgOutputManagerV1 = session.bind(3);
    manager.get_xdg_output(&output);
    let name = |event| match event {
        Event::Output(OutputEvent::ZxdgOutputV1(_, event)) => match event {
            logical_output::Event::LogicalPosition { x, y } => format!("at {x},{y}"),
            logical_output::Event::LogicalSize { width, height } => format!("{width}x{height}"),
            logical_output::Event::Name { name } => name,
            logical_output::Event::Description { .. } => "description".to_string(),
            logical_output::Event::Done => "done".to_string(),
        },
        // From version 3 the output itself says when all was told.
        Event::Wayland(WaylandEvent::WlOutput(_, wl_output::Event::Done)) => {
            "output done".to_string()
        }
        other => format!("{other:?}"),
    };
    let events: Vec<String> = session.pump().into_iter().map(name).collect();
    assert_eq!(
        events,
        [
            "at 0,0",
            "1280x800",
            "HEADLESS-1",
            "description",
            "output done"
        ]
    );

    session
        .state
        .resize_output(ONLY, oriel::geometry::Size::new(800, 600));
    let events: Vec<String> = session.pump().into_iter().map(name).collect();
    assert_eq!(events[..2], ["at 0,0", "800x600"]);
    assert_eq!(events.last().map(String::as_str), Some("output done"));
}

#[test]
fn each_output_is_told_of_with_its_place_among_the_others() {
    let mut session = Session::new();
    let _first: WlOutput = session.bind(4);
    session.pump();
    let (_, second) = second_output(&mut session, 2);
    let manager: ZxdgOutputManagerV1 = session.bind(3);
    let _logical = manager.get_xdg_output(&second);
    let told: Vec<String> = session
        .pump()
        .into_iter()
        .filter_map(|event| match event {
            Event::Wayland(WaylandEvent::WlOutput(output, event)) => {
                assert_eq!(output, second);
                Some(match event {
                    wl_output::Event::Geometry { x, y, .. } => format!("at {x},{y}"),
                    // Physical pixels: twice the logical ones each way.
                    wl_output::Event::Mode { width, height, .. } => {
                        format!("mode {width}x{height}")
                    }
                    wl_output::Event::Scale { factor } => format!("scale {factor}"),
                    wl_output::Event::Name { name } => name,
                    wl_output::Event::Description { .. } => "description".to_string(),
                    wl_output::Event::Done => "done".to_string(),
                })
            }
            Event::Output(OutputEvent::ZxdgOutputV1(_, event)) => match event {
                logical_output::Event::LogicalPosition { x, y } => {
                    Some(format!("logically at {x},{y}"))
                }
                logical_output::Event::LogicalSize { width, height } => {
                    Some(format!("logically {width}x{height}"))
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        told,
        [
            "at 1280,0",
            "mode 3840x2160",
            "scale 2",
            "HEADLESS-2",
            "description",
            "done",
            "logically at 1280,0",
            "logically 1920x1080",
            "done",
        ]
    );
}

/// What a surface was told of outputs and scales, in the order it was.
fn surface_told(events: Vec<Event>, outputs: [&WlOutput; 2]) -> Vec<String> {
    let which = |output: &WlOutput| match outputs.iter().position(|known| *known == output) {
        Some(0) => "first",
        Some(_) => "second",
        None => "unknown",
    };
    let told = |event| match event {
        Event::Wayland(WaylandEvent::WlSurface(_, event)) => match event {
            client_surface::Event::Enter { output } => Some(format!("enter {}", which(&output))),
            client_surface::Event::Leave { output } => Some(format!("leave {}", which(&output))),
            client_surface::Event::PreferredBufferScale { factor } => {
                Some(format!("scale {factor}"))
            }
            _ => None,
        },
        _ => None,
    };
    events.into_iter().filter_map(told).collect()
}

#[test]
fn a_surface_hears_which_outputs_it_is_on_and_the_scale_of_the_densest() {
    let mut session = Session::new();
    let first: WlOutput = session.bind(4);
    let window = session.open_window(400, 300);
    let (_, second) = second_output(&mut session, 2);
    session.pump();
    let id = session.state.wm.focused().unwrap();
    let move_to = |session: &mut Session, x: i32| {
        session.state.wm.move_to(id, Point::new(x, 100));
        surface_told(session.pump(), [&first, &second])
    };
    // All of it on the other output: it has left the one and entered
    // the other, where pixels are twice as dense.
    assert_eq!(
        move_to(&mut session, 1400),
        ["leave first", "enter second", "scale 2"]
    );
    // Across the edge between them it is on both, and best drawn for
    // the denser one.
    assert_eq!(move_to(&mut session, 1100), ["enter first"]);
    // Back where it was.
    assert_eq!(move_to(&mut session, 100), ["leave second", "scale 1"]);
    drop(window);
}

#[test]
fn a_press_says_which_output_is_meant_and_only_the_primary_one_turns() {
    let mut session = Session::new();
    let on_first = session.open_window(400, 300);
    let (id, _) = second_output(&mut session, 1);
    assert_eq!(session.state.wm.shown(id), Place::Screen(id));
    let first = session.frames()[0];

    // Pressed on, the other output is where the next window opens.
    session.state.pointer_motion(0, 2000.0, 500.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(session.state.wm.current().id, id);
    let on_second = session.open_window(400, 300);
    let second = session.frames()[0];
    // A step on from where the last one opened, as windows do.
    assert_eq!((second.x, second.y), (1280 + 32, 32));
    assert_eq!(
        session
            .state
            .wm
            .focused()
            .map(|w| session.state.wm.screen_of(w).id),
        Some(id)
    );

    // Another workspace shows on the primary output, whichever has the
    // focus; what is on the other stays.
    session.state.show_workspace(2);
    session.pump();
    assert_eq!(session.state.wm.active_workspace(), 2);
    assert_eq!(session.frames(), [second]);
    session.state.show_workspace(0);
    session.pump();
    assert_eq!(session.frames(), [second, first]);
    drop((on_first, on_second));
}

#[test]
fn an_output_that_goes_leaves_what_was_on_it_to_the_other() {
    let mut session = Session::new();
    let first: WlOutput = session.bind(4);
    let (id, second) = second_output(&mut session, 1);
    session.state.wm.set_current(id);
    let window = session.open_window(400, 300);
    assert!(session.frames()[0].x >= 1280);
    let entered = surface_told(session.pump(), [&first, &second]);
    assert!(entered.is_empty(), "{entered:?}");

    session.state.remove_output(id);
    let events = session.pump();
    let removed = events.iter().any(|event| {
        matches!(
            event,
            Event::Wayland(WaylandEvent::WlRegistry(
                _,
                wl_registry::Event::GlobalRemove { .. }
            ))
        )
    });
    assert!(removed, "the client hears that the output is gone");
    // Its window is on the output that is left, on the workspace that
    // shows.
    assert_eq!(session.state.output_count(), 1);
    assert_eq!(session.state.wm.active_workspace(), 0);
    assert_eq!(session.frames(), [Rect::new(0, 0, 400, 300)]);
    let told = surface_told(events, [&first, &second]);
    assert_eq!(told, ["leave second", "enter first"]);
    // The last output stays.
    session.state.remove_output(ONLY);
    assert_eq!(session.state.output_count(), 1);
    drop(window);
}

#[test]
fn a_monitor_plugged_in_again_gets_its_windows_back() {
    let mut session = Session::new();
    let (id, _) = second_output(&mut session, 1);
    session.state.wm.set_current(id);
    let window = session.open_window(400, 300);
    let [was] = session.frames()[..] else {
        panic!("one window")
    };
    session.state.remove_output(id);
    assert_eq!(session.frames(), [Rect::new(0, 0, 400, 300)]);
    // The monitor comes back, as a backend tells of one that is new: by
    // another id, under the same key.
    let size = oriel::geometry::Size::new(1920, 1080);
    let mut head = Head::of(HEADLESS_OUTPUT, 3, size, Scale::whole(1));
    head.key = format!("{HEADLESS_OUTPUT}-2");
    let back = head.id;
    session.state.add_output(head);
    session.pump();
    assert_eq!(session.frames(), [was]);
    let shown = session.state.wm.visible().next().map(|w| w.place);
    assert_eq!(shown, Some(Place::Screen(back)));
    drop(window);
}

#[test]
fn the_primary_monitor_plugged_in_again_is_the_primary_one_again() {
    let mut session = Session::new();
    let _ = second_output(&mut session, 1);
    let window = session.open_window(400, 300);
    let [was] = session.frames()[..] else {
        panic!("one window")
    };
    let outputs = [
        "HEADLESS-1 at 0,0 1280x800 scale 1.0",
        "HEADLESS-2 at 1280,0 1920x1080 scale 1.0",
    ];
    let outputs = outputs.map(String::from).to_vec();
    assert_eq!(settled(&mut session).0, outputs);
    session.state.remove_output(ONLY);
    assert_eq!(
        settled(&mut session).0,
        ["HEADLESS-2 at 0,0 1920x1080 scale 1.0"]
    );
    // Back, by another id: first again, as it was found first, and its
    // workspaces with it.
    let size = oriel::geometry::Size::new(1280, 800);
    let mut head = Head::of(HEADLESS_OUTPUT, 3, size, Scale::whole(1));
    head.key = format!("{HEADLESS_OUTPUT}-1");
    let back = head.id;
    session.state.add_output(head);
    session.pump();
    let outputs: Vec<String> = outputs
        .iter()
        .map(|o| o.replace("HEADLESS-1", "HEADLESS-3"))
        .collect();
    assert_eq!(settled(&mut session).0, outputs);
    assert_eq!(session.state.wm.primary().id, back);
    assert_eq!(session.frames(), [was]);
    let shown = session.state.wm.visible().next().map(|w| w.place);
    assert_eq!(shown, Some(Place::Workspace(0)));
    drop(window);
}

/// Every output as `outputs` tells of it, each as its name, where it is,
/// how large and its scale, and for how long what is tried still stays.
fn settled(session: &mut Session) -> (Vec<String>, Option<u64>) {
    let answer = ask(&mut session.state, json!({"do": "outputs"})).unwrap();
    let told = |output: &serde_json::Value| {
        let name = output["name"].as_str().unwrap();
        let rect = &output["rect"];
        let (x, y, width, height) = (&rect[0], &rect[1], &rect[2], &rect[3]);
        format!(
            "{name} at {x},{y} {width}x{height} scale {}",
            output["scale"]
        )
    };
    let outputs = answer["outputs"].as_array().unwrap();
    (
        outputs.iter().map(told).collect(),
        answer["trying"].as_u64(),
    )
}

#[test]
fn what_is_decided_for_an_output_holds_from_the_moment_it_comes() {
    let decided = r#"
        [outputs.HEADLESS-1]
        scale = 2
        position = [1920, 0]

        [outputs.HEADLESS-2]
        position = [0, 0]
        primary = true
        hdr.enabled = true
    "#;
    let mut session = Session::with_settings(decided);
    let first: WlOutput = session.bind(4);
    let told = |events: Vec<Event>| -> Vec<String> {
        let told = events.into_iter().filter_map(|event| match event {
            Event::Wayland(WaylandEvent::WlOutput(_, event)) => match event {
                wl_output::Event::Geometry { x, y, .. } => Some(format!("at {x},{y}")),
                wl_output::Event::Mode { width, height, .. } => {
                    Some(format!("mode {width}x{height}"))
                }
                wl_output::Event::Scale { factor } => Some(format!("scale {factor}")),
                _ => None,
            },
            _ => None,
        });
        told.collect()
    };
    // The one that was there from the start was never anything else.
    // Alone it is at the top left of the desktop, wherever it is to be
    // among others.
    assert_eq!(
        told(session.pump()),
        ["at 0,0", "mode 2560x1600", "scale 2"]
    );
    let (id, second) = second_output(&mut session, 1);
    let outputs = [
        "HEADLESS-2 at 0,0 1920x1080 scale 1.0",
        "HEADLESS-1 at 1920,0 1280x800 scale 2.0",
    ];
    assert_eq!(
        settled(&mut session),
        (outputs.map(String::from).to_vec(), None)
    );
    let answer = ask(&mut session.state, json!({"do": "outputs"})).unwrap();
    assert_eq!(answer["outputs"][0]["hdr"]["enabled"], true);
    assert_eq!(answer["outputs"][0]["decided"]["primary"], true);
    assert_eq!(answer["outputs"][1]["decided"]["scale"], 2.0);
    // The one at the left gone, the other is where the desktop starts
    // again, as it was decided to be.
    session.state.remove_output(id);
    let alone = ["HEADLESS-1 at 0,0 1280x800 scale 2.0"];
    assert_eq!(
        settled(&mut session),
        (alone.map(String::from).to_vec(), None)
    );
    let answer = ask(&mut session.state, json!({"do": "outputs"})).unwrap();
    assert_eq!(
        answer["outputs"][0]["decided"]["position"],
        json!([1920, 0])
    );
    drop((first, second));
}

#[test]
fn what_is_tried_for_an_output_stays_only_if_it_is_kept() {
    let mut session = Session::new();
    let first: WlOutput = session.bind(4);
    let (_, second) = second_output(&mut session, 1);
    let listening = session.state.subscribe();
    heard(&mut session, &listening);
    let settings = |trying: bool| vec![json!({"event": "output-settings", "trying": trying})];
    // The primary output is the one that shows the workspaces: where
    // another is, it shows the one that showed, and the other none.
    let primary = |output: &str, other: &str, trying: bool| {
        let shows = |output: &str, workspace| json!({"event": "workspace", "output": output, "workspace": workspace});
        let mut heard = vec![shows(output, json!(0)), shows(other, json!(null))];
        heard.extend(settings(trying));
        heard
    };
    let as_found = [
        "HEADLESS-1 at 0,0 1280x800 scale 1.0",
        "HEADLESS-2 at 1280,0 1920x1080 scale 1.0",
    ];
    let as_found = (as_found.map(String::from).to_vec(), None);
    assert_eq!(settled(&mut session), as_found);
    let later = || std::time::Instant::now() + oriel::settings::TRIAL;

    // Both at once: the second is the first now and to the left, and
    // the other is denser.
    let both = |state: &mut oriel::state::State| {
        let second = json!({"position": [0, 0], "primary": true});
        let first = json!({"scale": 1.5, "position": [1920, 0]});
        for (output, settings) in [("HEADLESS-2", second), ("HEADLESS-1", first)] {
            let tried = json!({"do": "try-output", "output": output, "settings": settings});
            assert_eq!(ask(state, tried), Ok(json!(null)));
        }
    };
    both(&mut session.state);
    let tried = [
        "HEADLESS-2 at 0,0 1920x1080 scale 1.0",
        "HEADLESS-1 at 1920,0 1280x800 scale 1.5",
    ];
    let tried = tried.map(String::from).to_vec();
    assert_eq!(settled(&mut session), (tried.clone(), Some(15)));
    let told = primary("HEADLESS-2", "HEADLESS-1", true);
    assert_eq!(heard(&mut session, &listening), told);
    // Nobody says it is to stay: when the time is up it is as it was.
    session.state.wake(later());
    assert_eq!(settled(&mut session), as_found);
    let told = primary("HEADLESS-1", "HEADLESS-2", false);
    assert_eq!(heard(&mut session, &listening), told);

    // Tried again and given up by whoever tried.
    both(&mut session.state);
    assert_eq!(
        ask(&mut session.state, json!({"do": "revert-outputs"})),
        Ok(json!(null))
    );
    assert_eq!(settled(&mut session), as_found);
    // And kept: no time is up any more, and there is nothing to give up.
    both(&mut session.state);
    assert_eq!(
        ask(&mut session.state, json!({"do": "keep-outputs"})),
        Ok(json!(null))
    );
    session.state.wake(later());
    assert_eq!(
        ask(&mut session.state, json!({"do": "revert-outputs"})),
        Ok(json!(null))
    );
    assert_eq!(settled(&mut session), (tried, None));
    let told = primary("HEADLESS-2", "HEADLESS-1", false);
    assert_eq!(heard(&mut session, &listening), told);
    // What is left out is not decided any more: the scale is the one it
    // came with, and it stands where there is room.
    let forgotten = json!({"do": "try-output", "output": "HEADLESS-1"});
    assert_eq!(ask(&mut session.state, forgotten), Ok(json!(null)));
    let (outputs, _) = settled(&mut session);
    assert_eq!(outputs[1], "HEADLESS-1 at 1920,0 1280x800 scale 1.0");

    // What cannot be is said, and changes nothing.
    let mut tried = |output: &str, settings| {
        let request = json!({"do": "try-output", "output": output, "settings": settings});
        let err = ask(&mut session.state, request).unwrap_err();
        err["message"].as_str().unwrap().to_string()
    };
    assert_eq!(tried("DP-7", json!({})), "there is no such output");
    assert!(tried("HEADLESS-1", json!({"scale": 9})).contains("scale is 9"));
    assert!(tried("HEADLESS-1", json!({"scael": 2})).contains("scael"));
    assert_eq!(settled(&mut session).0, outputs);
    drop((first, second));
}

#[test]
fn a_turned_output_is_seen_on_its_side() {
    let mut session = Session::new();
    let _output: WlOutput = session.bind(4);
    session.pump();
    let tried = json!({"do": "try-output", "output": "HEADLESS-1", "settings": {"rotation": 90}});
    assert_eq!(ask(&mut session.state, tried), Ok(json!(null)));

    // Clients hear that it is turned, and of the monitor's own pixels.
    let told: Vec<String> = (session.pump().into_iter())
        .filter_map(|event| match event {
            Event::Wayland(WaylandEvent::WlOutput(_, event)) => match event {
                wl_output::Event::Geometry { transform, .. } => Some(format!("{transform:?}")),
                wl_output::Event::Mode { width, height, .. } => Some(format!("{width}x{height}")),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(told, ["_90", "1280x800"]);
    // Everything else sees it standing.
    let output = session.state.output(ONLY).unwrap();
    assert_eq!(output.rect(), Rect::new(0, 0, 800, 1280));
    let outputs = ask(&mut session.state, json!({"do": "outputs"})).unwrap();
    let told = &outputs["outputs"][0];
    assert_eq!(
        (&told["pixels"], &told["rotation"]),
        (&json!([800, 1280]), &json!(90))
    );
    assert_eq!(told["decided"]["rotation"], json!(90));

    // The top right corner of the monitor is the top left of what is
    // seen, and its bottom right the top right.
    for ((x, y), seen) in [
        ((1270.0, 10.0), (10.0, 10.0)),
        ((1270.0, 790.0), (790.0, 10.0)),
    ] {
        let moved = oriel::backend::BackendEvent::Motion { output: ONLY, x, y };
        session.state.backend_events(vec![moved]);
        assert_eq!(session.state.seat.position, seen);
    }

    // Upside down it is as wide as it was, and only so far round.
    for (rotation, rect) in [
        (180, Rect::new(0, 0, 1280, 800)),
        (270, Rect::new(0, 0, 800, 1280)),
    ] {
        let tried =
            json!({"do": "try-output", "output": "HEADLESS-1", "settings": {"rotation": rotation}});
        assert_eq!(ask(&mut session.state, tried), Ok(json!(null)));
        assert_eq!(session.state.output(ONLY).unwrap().rect(), rect);
    }
    let tried = json!({"do": "try-output", "output": "HEADLESS-1", "settings": {"rotation": 45}});
    let err = ask(&mut session.state, tried).unwrap_err();
    assert!(
        err["message"].as_str().unwrap().contains("rotation is 45"),
        "{err}"
    );
}
