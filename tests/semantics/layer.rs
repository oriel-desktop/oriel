//! The parts of the desktop that clients put into the layers of an output.

use protocols::oriel_surface_effect_v1::client::OrielSurfaceEffectManagerV1;
use protocols::oriel_surface_effect_v1::oriel_surface_effect_manager_v1::Effect;
use protocols::wayland::client::{
    Event as WaylandEvent, WlCompositor, WlKeyboard, WlOutput, WlPointer, WlSeat, WlSurface,
    wl_pointer,
};
use protocols::wayland::wl_keyboard::KeyState;
use protocols::wlr_layer_shell_v1::client::{
    Event as LayerEvent, ZwlrLayerShellV1, ZwlrLayerSurfaceV1,
    zwlr_layer_surface_v1 as layer_surface,
};
use protocols::wlr_layer_shell_v1::zwlr_layer_shell_v1::Layer;
use protocols::wlr_layer_shell_v1::zwlr_layer_surface_v1::{Anchor as Edge, KeyboardInteractivity};
use protocols::xdg_shell::client::{Event as XdgEvent, XdgPopup, XdgSurface, XdgWmBase, xdg_popup};
use protocols::xdg_shell::xdg_positioner::{Anchor, ConstraintAdjustment as Adjust, Gravity};

use oriel::backend::{Gesture, GestureKind};
use oriel::effect::{self, Chosen};
use oriel::geometry::{Point, Rect};
use oriel::input::BUTTON_LEFT;
use oriel::scene::transition::Clock;
use oriel::wm::Mode;

use serde_json::json;

use crate::harness::*;

/// A part of the desktop the test client puts into a layer.
pub(crate) struct Part {
    pub(crate) surface: WlSurface,
    pub(crate) layer: ZwlrLayerSurfaceV1,
}

/// The size a layer surface was last told among some events, with the
/// serial it was told with.
fn layer_size(events: &[Event], of: &ZwlrLayerSurfaceV1) -> Option<(u32, u32, u32)> {
    let configure = |event: &Event| match event {
        Event::Layer(LayerEvent::ZwlrLayerSurfaceV1(
            layer,
            layer_surface::Event::Configure {
                serial,
                width,
                height,
            },
        )) if layer == of => Some((*serial, *width, *height)),
        _ => None,
    };
    events.iter().filter_map(configure).next_back()
}

impl Session {
    /// Puts a surface into a layer of the only output the way a client
    /// does: what it would like, an empty commit, then content of the
    /// size it is told. `zone` is the strip it keeps to itself.
    pub(crate) fn open_part(
        &mut self,
        layer: Layer,
        edges: Edge,
        size: (u32, u32),
        zone: i32,
    ) -> Part {
        self.open_part_with(layer, edges, size, zone, KeyboardInteractivity::None)
    }

    pub(crate) fn open_part_with(
        &mut self,
        layer: Layer,
        edges: Edge,
        size: (u32, u32),
        zone: i32,
        keys: KeyboardInteractivity,
    ) -> Part {
        self.open_part_as(layer, edges, size, zone, keys, |_| {})
    }

    /// Opens a part of the desktop as `open_part_with` does, after `first`
    /// has said what it likes of its surface.
    pub(crate) fn open_part_as(
        &mut self,
        layer: Layer,
        edges: Edge,
        size: (u32, u32),
        zone: i32,
        keys: KeyboardInteractivity,
        first: impl FnOnce(&WlSurface),
    ) -> Part {
        let compositor: WlCompositor = self.bind(6);
        let shell: ZwlrLayerShellV1 = self.bind(5);
        let surface = compositor.create_surface();
        first(&surface);
        let part = shell.get_layer_surface(&surface, None, layer, "test");
        part.set_anchor(edges);
        part.set_size(size.0, size.1);
        part.set_exclusive_zone(zone);
        part.set_keyboard_interactivity(keys);
        surface.commit();
        let events = self.pump();
        let (serial, width, height) = layer_size(&events, &part).expect("a size");
        part.ack_configure(serial);
        self.draw(&surface, width as i32, height as i32);
        self.pump();
        Part {
            surface,
            layer: part,
        }
    }

    /// Where the surfaces that show are, back to front.
    pub(crate) fn shown(&self) -> Vec<Rect> {
        let scene = self.state.build_scene(false);
        let shown = scene.into_iter().filter(|(_, surface)| surface.is_some());
        shown.map(|(element, _)| element.rect).collect()
    }
}

pub(crate) const ACROSS: Edge = Edge(Edge::LEFT.0 | Edge::RIGHT.0);

#[test]
fn a_bar_is_told_its_size_and_keeps_a_strip_that_windows_stay_out_of() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    session.state.pointer_motion(0, 1000.0, 700.0);
    let window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    session.state.set_window_mode(id, Mode::Maximized);
    let serial = last_configure(&session.pump()).unwrap();
    window.xdg_surface.ack_configure(serial);
    session.draw(&window.surface, 1280, 800);
    session.pump();
    assert_eq!(session.frames(), [Rect::new(0, 0, 1280, 800)]);

    // Against the top and both sides: as wide as the output, and as
    // high as it says.
    let compositor: WlCompositor = session.bind(6);
    let shell: ZwlrLayerShellV1 = session.bind(5);
    let surface = compositor.create_surface();
    let bar = shell.get_layer_surface(&surface, None, Layer::Top, "panel");
    bar.set_anchor(Edge(Edge::TOP.0 | ACROSS.0));
    bar.set_size(0, 28);
    bar.set_exclusive_zone(28);
    surface.commit();
    let events = session.pump();
    let (serial, width, height) = layer_size(&events, &bar).expect("a size");
    assert_eq!((width, height), (1280, 28));
    // The window that filled the output makes way at once.
    assert_eq!(
        last_toplevel_configure(&events).map(|c| (c.0, c.1)),
        Some((1280, 772))
    );
    assert_eq!(
        session.state.wm.current().usable,
        Rect::new(0, 28, 1280, 772)
    );
    // Nothing of it shows before it has content.
    assert_eq!(session.shown().len(), 1);
    bar.ack_configure(serial);
    session.draw(&surface, 1280, 28);
    session.pump();
    assert_eq!(session.shown().last(), Some(&Rect::new(0, 0, 1280, 28)));

    // It is in front of the windows, and the pointer reaches it.
    session.state.pointer_motion(0, 100.0, 10.0);
    let entered = session.pump().into_iter().find_map(|event| match event {
        Event::Wayland(WaylandEvent::WlPointer(_, wl_pointer::Event::Enter { surface, .. })) => {
            Some(surface)
        }
        _ => None,
    });
    assert_eq!(entered, Some(surface.clone()));
    // A press on it leaves the keyboard where it is.
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    assert_eq!(session.state.wm.focused(), Some(id));
    assert!(session.state.layer_focus().is_none());

    // A window that fills the screen has all of it: the bar is not
    // there while that one is in front.
    session.state.set_window_mode(id, Mode::Fullscreen);
    session.pump();
    assert!(!session.shown().contains(&Rect::new(0, 0, 1280, 28)));
    session.state.set_window_mode(id, Mode::Maximized);
    session.pump();

    // Gone, it gives the strip back.
    bar.destroy();
    surface.destroy();
    session.pump();
    assert_eq!(
        session.state.wm.current().usable,
        Rect::new(0, 0, 1280, 800)
    );
    assert!(session.state.layers.is_empty() && session.state.layer_order.is_empty());
    assert!(session.protocol_error().is_none());
}

/// Where each layer surface is, in the order they were made.
fn places(session: &Session) -> Vec<Rect> {
    let order = session.state.layer_order.iter();
    order
        .map(|handle| session.state.layers[handle].rect)
        .collect()
}

#[test]
fn strips_along_the_same_edge_go_one_after_another() {
    let mut session = Session::new();
    let top = Edge(Edge::TOP.0 | ACROSS.0);
    let bottom = Edge(Edge::BOTTOM.0 | ACROSS.0);
    let down = Edge(Edge::TOP.0 | Edge::BOTTOM.0);
    // Two bars at the top of the same layer: the one made first is
    // against the edge, the other under it.
    let first = session.open_part(Layer::Top, top, (0, 28), 28);
    let second = session.open_part(Layer::Top, top, (0, 30), 30);
    // One in front of them is placed before them, against the edge.
    let _over = session.open_part(Layer::Overlay, top, (0, 10), 10);
    // Whichever of two edges side by side is placed first has the
    // corner: the layer in front, and of one layer the one made first.
    let _dock = session.open_part(Layer::Bottom, bottom, (0, 40), 40);
    let _side = session.open_part(Layer::Top, Edge(Edge::LEFT.0 | down.0), (50, 0), 50);
    // One that keeps no strip stays out of all of them; one that keeps
    // less than none fills the output whatever the others keep.
    let corner = Edge(Edge::TOP.0 | Edge::RIGHT.0);
    let _note = session.open_part(Layer::Overlay, corner, (300, 100), 0);
    let _wall = session.open_part(Layer::Background, Edge(down.0 | ACROSS.0), (0, 0), -1);
    assert_eq!(
        places(&session),
        [
            Rect::new(0, 10, 1280, 28),
            Rect::new(0, 38, 1280, 30),
            Rect::new(0, 0, 1280, 10),
            Rect::new(50, 760, 1230, 40),
            Rect::new(0, 68, 50, 732),
            Rect::new(980, 68, 300, 100),
            Rect::new(0, 0, 1280, 800),
        ]
    );
    assert_eq!(
        session.state.wm.current().usable,
        Rect::new(50, 68, 1230, 692)
    );

    // The first bar gone, the second takes its place, and what was
    // under them moves up.
    first.layer.destroy();
    first.surface.destroy();
    session.pump();
    assert_eq!(
        places(&session),
        [
            Rect::new(0, 10, 1280, 30),
            Rect::new(0, 0, 1280, 10),
            Rect::new(50, 760, 1230, 40),
            Rect::new(0, 40, 50, 760),
            Rect::new(980, 40, 300, 100),
            Rect::new(0, 0, 1280, 800),
        ]
    );
    assert_eq!(
        session.state.wm.current().usable,
        Rect::new(50, 40, 1230, 720)
    );

    // Withdrawn, a bar keeps no strip until it shows again.
    second.surface.attach(None, 0, 0);
    second.surface.commit();
    session.pump();
    assert_eq!(
        session.state.wm.current().usable,
        Rect::new(50, 10, 1230, 750)
    );
    second.surface.commit();
    let events = session.pump();
    let (serial, width, height) = layer_size(&events, &second.layer).expect("a size");
    assert_eq!((width, height), (1280, 30));
    second.layer.ack_configure(serial);
    session.draw(&second.surface, 1280, 30);
    session.pump();
    assert_eq!(
        session.state.wm.current().usable,
        Rect::new(50, 40, 1230, 720)
    );
    assert!(session.protocol_error().is_none());
}

#[test]
fn the_layers_are_behind_the_windows_and_in_front_of_them() {
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let down = Edge(Edge::TOP.0 | Edge::BOTTOM.0);
    // Later ones are placed in what the strips of the earlier leave.
    let _bar = session.open_part(Layer::Top, Edge(Edge::TOP.0 | ACROSS.0), (0, 30), 30);
    let _side = session.open_part(Layer::Bottom, Edge(Edge::LEFT.0 | down.0), (48, 0), 48);
    let _wall = session.open_part(Layer::Background, Edge(ACROSS.0 | down.0), (0, 0), -1);
    let _note = session.open_part(
        Layer::Overlay,
        Edge(Edge::TOP.0 | Edge::RIGHT.0),
        (300, 80),
        0,
    );
    assert_eq!(
        session.state.wm.current().usable,
        Rect::new(48, 30, 1232, 770)
    );
    let wall = Rect::new(0, 0, 1280, 800);
    let side = Rect::new(0, 30, 48, 770);
    let bar = Rect::new(0, 0, 1280, 30);
    let note = Rect::new(980, 30, 300, 80);
    let shown = session.shown();
    assert_eq!(shown.len(), 5, "{shown:?}");
    assert_eq!(shown[..2], [wall, side]);
    assert_eq!(shown[3..], [bar, note]);
    // The window was moved out from under the bar, where its title
    // could not be reached; beside the strip on the left it still can.
    assert_eq!(session.frames(), [Rect::new(0, 30, 400, 300)]);
    assert_eq!(shown[2], session.frames()[0]);
    drop(window);
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_part_of_the_desktop_has_the_keyboard_when_it_asks_for_it() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard: WlKeyboard = seat.get_keyboard();
    let window = session.open_window(400, 300);
    session.pump();
    let focus = |session: &Session| session.state.keyboard_focus().map(|s| s.id());
    assert_eq!(focus(&session), Some(window.surface.id()));

    // One that takes it when pressed on, and gives it back to the
    // window that is pressed on after.
    let bottom = Edge(Edge::BOTTOM.0 | ACROSS.0);
    let on_demand = KeyboardInteractivity::OnDemand;
    let dock = session.open_part_with(Layer::Top, bottom, (0, 60), 0, on_demand);
    assert_eq!(focus(&session), Some(window.surface.id()));
    let press = |session: &mut Session, x: f64, y: f64| {
        session.state.pointer_motion(0, x, y);
        session.state.pointer_button(0, BUTTON_LEFT, true);
        session.state.pointer_button(0, BUTTON_LEFT, false);
        session.pump();
    };
    press(&mut session, 600.0, 780.0);
    assert_eq!(focus(&session), Some(dock.surface.id()));
    // One that never takes it, pressed on, leaves it with the dock.
    let top = Edge(Edge::TOP.0 | ACROSS.0);
    let none = KeyboardInteractivity::None;
    let _bar = session.open_part_with(Layer::Top, top, (0, 30), 0, none);
    press(&mut session, 600.0, 10.0);
    assert_eq!(focus(&session), Some(dock.surface.id()));
    press(&mut session, 100.0, 100.0);
    assert_eq!(focus(&session), Some(window.surface.id()));

    // One over everything that asks for it has it for as long as it
    // shows, whatever is pressed on.
    let exclusive = KeyboardInteractivity::Exclusive;
    let launcher = session.open_part_with(Layer::Overlay, Edge(0), (400, 200), 0, exclusive);
    assert_eq!(focus(&session), Some(launcher.surface.id()));
    press(&mut session, 100.0, 100.0);
    assert_eq!(focus(&session), Some(launcher.surface.id()));
    // Withdrawn, it starts over: it is told nothing until it commits
    // again, and then its size anew.
    launcher.surface.attach(None, 0, 0);
    launcher.surface.commit();
    let events = session.pump();
    assert_eq!(focus(&session), Some(window.surface.id()));
    assert!(layer_size(&events, &launcher.layer).is_none());
    launcher.surface.commit();
    let events = session.pump();
    assert!(layer_size(&events, &launcher.layer).is_some());
    // Nothing of it has the keyboard behind a lock.
    let _lock = session.lock();
    assert_eq!(focus(&session), None);
    assert!(session.protocol_error().is_none());
}

#[test]
fn in_the_overview_no_window_has_the_keyboard_and_what_is_in_front_of_it_keeps_it() {
    const KEY_ESC: u32 = 1;
    const KEY_ENTER: u32 = 28;
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _keyboard: WlKeyboard = seat.get_keyboard();
    let window = session.open_window(400, 300);
    session.pump();
    let focus = |session: &Session| session.state.keyboard_focus().map(|s| s.id());
    let screen = session.state.wm.current().id;
    let open = |session: &Session| session.state.overview_open(screen);
    assert_eq!(focus(&session), Some(window.surface.id()));

    // Open, the window loses the keyboard and what is typed reaches
    // nobody; closed, it has it again.
    session.state.toggle_overview(Some(true));
    session.state.settle();
    session.pump();
    assert_eq!(focus(&session), None);
    tap(&mut session, 30);
    assert!(keys(&session.pump()).is_empty());
    tap(&mut session, KEY_ESC);
    assert!(!open(&session));
    session.pump();
    assert_eq!(focus(&session), Some(window.surface.id()));
    // Until it has gone, a press is the overview's.
    std::thread::sleep(std::time::Duration::from_millis(600));
    session.pump();

    // A part of the desktop pressed on behind the windows, as a desktop
    // with icons is, gives the keyboard up to the overview, which Escape
    // then closes.
    let all = Edge(Edge::TOP.0 | Edge::BOTTOM.0 | ACROSS.0);
    let on_demand = KeyboardInteractivity::OnDemand;
    let desktop = session.open_part_with(Layer::Background, all, (0, 0), 0, on_demand);
    session.state.pointer_motion(0, 900.0, 700.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    session.pump();
    assert_eq!(focus(&session), Some(desktop.surface.id()));
    session.state.toggle_overview(Some(true));
    tap(&mut session, KEY_ESC);
    assert!(!open(&session));

    // One in front of it that asks for the keyboard has it, Enter
    // included, and the overview stays.
    session.state.toggle_overview(Some(true));
    let exclusive = KeyboardInteractivity::Exclusive;
    let launcher = session.open_part_with(Layer::Overlay, Edge(0), (400, 200), 0, exclusive);
    assert_eq!(focus(&session), Some(launcher.surface.id()));
    session.pump();
    tap(&mut session, KEY_ENTER);
    assert!(open(&session));
    let typed = keys(&session.pump());
    assert_eq!(typed.len(), 2, "{typed:?}");
    assert!(session.protocol_error().is_none());
}

#[test]
fn in_the_overview_what_is_in_front_of_it_scrolls_as_ever() {
    use oriel::backend::{Scroll, ScrollSource};
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let _window = session.open_window(400, 300);
    let top = Edge(Edge::TOP.0 | ACROSS.0);
    let _bar = session.open_part(Layer::Top, top, (0, 30), 30);
    session.state.toggle_overview(Some(true));
    std::thread::sleep(std::time::Duration::from_millis(600));
    session.pump();
    let axes = |events: &[Event]| {
        let axis = |event: &&Event| {
            matches!(
                event,
                Event::Wayland(WaylandEvent::WlPointer(_, wl_pointer::Event::Axis { .. }))
            )
        };
        events.iter().filter(axis).count()
    };

    // On the bar, the wheel is the bar's.
    session.state.pointer_motion(0, 600.0, 10.0);
    session.pump();
    session.state.pointer_axis(0, Scroll::wheel(0, 120));
    assert_eq!(axes(&session.pump()), 1);
    assert_eq!(session.state.wm.active_workspace(), 0);
    // On the overview, it turns to the workspace beside.
    session.state.pointer_motion(0, 600.0, 400.0);
    session.state.pointer_axis(0, Scroll::wheel(0, 120));
    assert_eq!(axes(&session.pump()), 0);
    assert_eq!(session.state.wm.active_workspace(), 1);

    // Fingers that pull the row of cards and stop on the bar let go of
    // it there.
    let fingers = |pixels: f64, stopped: bool| Scroll {
        source: Some(ScrollSource::Finger),
        pixels: (pixels, 0.0),
        steps: (0, 0),
        stopped: (stopped, false),
    };
    session.state.pointer_axis(0, fingers(30.0, false));
    session.state.pointer_motion(0, 600.0, 10.0);
    session.state.pointer_axis(0, fingers(0.0, true));
    std::thread::sleep(std::time::Duration::from_millis(600));
    session.pump();
    assert!(!session.state.overviews_moving());
    assert!(session.state.overview_open(session.state.wm.current().id));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_fullscreen_window_draws_back_into_a_card_as_large_as_any_and_the_dock_comes_back_over_it() {
    let mut session = Session::new();
    session.state.clock = Clock::new(std::time::Duration::ZERO);
    let bottom = Edge(Edge::BOTTOM.0 | ACROSS.0);
    let dock = session.open_part(Layer::Top, bottom, (0, 60), 60);
    let window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    session.state.set_window_mode(id, Mode::Fullscreen);
    let serial = last_configure(&session.pump()).unwrap();
    window.xdg_surface.ack_configure(serial);
    session.draw(&window.surface, 1280, 800);
    session.pump();
    // What the window is cut to, and how much the dock shows, if they
    // are drawn.
    let drawn = |session: &Session| {
        let scene = session.state.build_scene(false);
        let of = |surface: &WlSurface| {
            let id = Some(surface.id());
            let own = scene
                .iter()
                .find(|(_, shows)| shows.as_ref().map(|s| s.id()) == id);
            own.map(|(element, _)| element.clone())
        };
        let cut = of(&window.surface).map(|element| element.clip);
        (cut, of(&dock.surface).map(|element| element.opacity))
    };
    // The window has all of the screen, and the dock makes way for it.
    let desktop = drawn(&session);
    assert!(desktop.0.is_some() && desktop.1.is_none());

    // In the overview its card is as large as any other: what windows
    // have of the screen beside the dock, made smaller; and the dock is
    // there, as it is over the others.
    session.state.toggle_overview(Some(true));
    let card = Rect::new(64, 37, 1152, 666);
    assert_eq!(drawn(&session), (Some(Some(card)), Some(1.0)));

    // Fingers take it halfway back: the card stands for more than the
    // others have, cut lower than the dock begins, and the dock is half
    // there; almost back, the card is almost all of the screen. Nothing
    // of the window is cut to what the dock leaves on the way.
    session
        .state
        .pointer_gesture(Gesture::Begin(GestureKind::Swipe, 3));
    session.state.pointer_gesture(swiped(0.0, 420.0));
    let (cut, shown) = drawn(&session);
    let cut = cut.flatten().expect("cut to its card");
    assert!(cut.bottom() > 740 && cut.bottom() < 800, "{cut:?}");
    assert!(
        shown.is_some_and(|shown| (shown - 0.5).abs() < 0.01),
        "{shown:?}"
    );
    session.state.pointer_gesture(swiped(0.0, 126.0));
    let cut = drawn(&session).0.flatten().expect("cut to its card");
    assert!(cut.bottom() > 790, "{cut:?}");

    // Let go, it goes back to filling the screen as it did.
    session.state.pointer_gesture(Gesture::End(true));
    assert_eq!(drawn(&session), desktop);
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_popup_of_a_part_of_the_desktop_is_placed_against_it() {
    let mut session = Session::new();
    let bottom = Edge(Edge::BOTTOM.0 | ACROSS.0);
    let dock = session.open_part(Layer::Top, bottom, (0, 60), 60);
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let positioner = wm_base.create_positioner();
    positioner.set_size(200, 100);
    positioner.set_anchor_rect(100, 0, 20, 20);
    positioner.set_anchor(Anchor::TopLeft);
    positioner.set_gravity(Gravity::TopRight);
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let popup = xdg_surface.get_popup(None, &positioner);
    dock.layer.get_popup(&popup);
    surface.commit();
    let events = session.pump();
    let serial = last_configure(&events).expect("a popup configure");
    xdg_surface.ack_configure(serial);
    session.draw(&surface, 200, 100);
    session.pump();
    // Above the dock, which is along the bottom of the output.
    assert_eq!(
        session.shown(),
        [Rect::new(0, 740, 1280, 60), Rect::new(100, 640, 200, 100)]
    );
    // With the dock, its popup goes.
    dock.layer.destroy();
    dock.surface.destroy();
    let done = session.pump().into_iter().any(|event| {
        matches!(
            event,
            Event::Xdg(XdgEvent::XdgPopup(_, xdg_popup::Event::PopupDone))
        )
    });
    assert!(done && session.shown().is_empty());
    assert!(session.protocol_error().is_none());
}

/// A popup the test client opens: what it is placed against, where and
/// how large it asks to be, and the seat it grabs, if it grabs. It shows
/// at once, as large as it asked.
struct Ask<'a> {
    parent: Option<&'a XdgSurface>,
    layer: Option<&'a ZwlrLayerSurfaceV1>,
    anchor: Rect,
    size: (i32, i32),
    gravity: Gravity,
    adjust: Adjust,
    grab: Option<&'a WlSeat>,
    /// What it comes and goes in, said before it first shows.
    coming: Option<(Effect, Effect)>,
}

struct Popup {
    surface: WlSurface,
    xdg_surface: XdgSurface,
    popup: XdgPopup,
}

fn open_popup(session: &mut Session, ask: Ask) -> Popup {
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let positioner = wm_base.create_positioner();
    positioner.set_size(ask.size.0, ask.size.1);
    let a = ask.anchor;
    positioner.set_anchor_rect(a.x, a.y, a.w, a.h);
    positioner.set_anchor(Anchor::TopLeft);
    positioner.set_gravity(ask.gravity);
    positioner.set_constraint_adjustment(ask.adjust);
    let surface = compositor.create_surface();
    if let Some((open, close)) = ask.coming {
        let effects: OrielSurfaceEffectManagerV1 = session.bind(1);
        effects.set_effect(&surface, open, close);
    }
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let popup = xdg_surface.get_popup(ask.parent, &positioner);
    if let Some(layer) = ask.layer {
        layer.get_popup(&popup);
    }
    if let Some(seat) = ask.grab {
        popup.grab(seat, 0);
    }
    surface.commit();
    let serial = last_configure(&session.pump()).expect("a popup configure");
    xdg_surface.ack_configure(serial);
    session.draw(&surface, ask.size.0, ask.size.1);
    session.pump();
    Popup {
        surface,
        xdg_surface,
        popup,
    }
}

/// Whether a point is on a surface the test client has.
fn hits(session: &Session, x: i32, y: i32, surface: &WlSurface) -> bool {
    let hit = session.state.hit_test(x, y);
    matches!(hit, oriel::input::Hit::Surface { surface: at, .. } if at.id() == surface.id())
}

#[test]
fn a_menu_of_the_desktop_is_in_front_of_the_windows_and_the_bar() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let all = Edge(Edge::TOP.0 | Edge::BOTTOM.0 | ACROSS.0);
    let desktop = session.open_part(Layer::Bottom, all, (0, 0), -1);
    let top = Edge(Edge::TOP.0 | ACROSS.0);
    let bar = session.open_part(Layer::Top, top, (0, 30), 30);
    let window = session.open_window(400, 300);
    let [frame] = session.frames()[..] else {
        panic!("one window");
    };
    let none = Adjust::NONE;

    // What only shows something, as a tooltip, stays behind the window.
    let tip = open_popup(
        &mut session,
        Ask {
            parent: None,
            layer: Some(&desktop.layer),
            anchor: Rect::new(frame.x + 10, frame.y + 10, 1, 1),
            size: (100, 50),
            gravity: Gravity::BottomRight,
            adjust: none,
            grab: None,
            coming: None,
        },
    );
    let tip_at = Rect::new(frame.x + 10, frame.y + 10, 100, 50);
    let shown = session.shown();
    let at = |rect: Rect| shown.iter().position(|shown| *shown == rect);
    assert!(at(tip_at) < at(frame), "{shown:?}");
    assert!(hits(&session, tip_at.x + 5, tip_at.y + 5, &window.surface));

    // A menu, which grabs, is over both the window and the bar: drawn
    // after them and reached first.
    let menu_at = Rect::new(frame.x + 50, 5, 200, frame.y + 50);
    let menu = open_popup(
        &mut session,
        Ask {
            parent: None,
            layer: Some(&desktop.layer),
            anchor: Rect::new(menu_at.x, menu_at.y, 1, 1),
            size: (menu_at.w, menu_at.h),
            gravity: Gravity::BottomRight,
            adjust: none,
            grab: Some(&seat),
            coming: None,
        },
    );
    let shown = session.shown();
    assert_eq!(shown.last(), Some(&menu_at), "{shown:?}");
    assert!(hits(&session, menu_at.x + 5, 10, &menu.surface));
    assert!(hits(&session, menu_at.x + 5, frame.y + 20, &menu.surface));
    // The tooltip is still where it was.
    assert!(hits(&session, tip_at.x + 5, tip_at.y + 5, &window.surface));
    // Beside the menu the bar is still the bar.
    assert!(hits(&session, menu_at.right() + 5, 10, &bar.surface));
    drop(tip);
    assert!(session.protocol_error().is_none());
}

/// Presses and lets go of the left button at a point, and says whether
/// a popup was taken down then.
fn press_ends(session: &mut Session, x: f64, y: f64, popup: &XdgPopup) -> bool {
    session.state.pointer_motion(0, x, y);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    session.pump().into_iter().any(|event| {
        matches!(
            event,
            Event::Xdg(XdgEvent::XdgPopup(done, xdg_popup::Event::PopupDone)) if done == *popup
        )
    })
}

#[test]
fn a_press_beside_a_menu_of_the_desktop_takes_it_down() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let all = Edge(Edge::TOP.0 | Edge::BOTTOM.0 | ACROSS.0);
    let desktop = session.open_part(Layer::Bottom, all, (0, 0), -1);
    let top = Edge(Edge::TOP.0 | ACROSS.0);
    let _bar = session.open_part(Layer::Top, top, (0, 30), 30);
    let menu = |session: &mut Session| {
        open_popup(
            session,
            Ask {
                parent: None,
                layer: Some(&desktop.layer),
                anchor: Rect::new(100, 100, 1, 1),
                size: (200, 200),
                gravity: Gravity::BottomRight,
                adjust: Adjust::NONE,
                grab: Some(&seat),
                coming: None,
            },
        )
    };
    // A press on the menu is the menu's.
    let first = menu(&mut session);
    assert!(!press_ends(&mut session, 150.0, 150.0, &first.popup));
    // A press on the bar, of the same client, takes it down: it would
    // be left over the bar otherwise.
    assert!(press_ends(&mut session, 600.0, 10.0, &first.popup));
    // So does one on the desktop it came out of.
    let second = menu(&mut session);
    assert!(press_ends(&mut session, 900.0, 600.0, &second.popup));

    // A menu of a window stays up while its window is pressed: that is
    // for its client to decide.
    let window = session.open_window(400, 300);
    let [frame] = session.frames()[..] else {
        panic!("one window");
    };
    let own = open_popup(
        &mut session,
        Ask {
            parent: Some(&window.xdg_surface),
            layer: None,
            anchor: Rect::new(10, 10, 1, 1),
            size: (100, 50),
            gravity: Gravity::BottomRight,
            adjust: Adjust::NONE,
            grab: Some(&seat),
            coming: None,
        },
    );
    let (x, y) = (frame.right() - 20, frame.bottom() - 20);
    assert!(!press_ends(&mut session, x as f64, y as f64, &own.popup));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_part_of_the_desktop_that_comes_to_hold_the_keyboard_takes_down_menus_that_grabbed() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let _keyboard: WlKeyboard = seat.get_keyboard();
    let focus = |session: &Session| session.state.keyboard_focus().map(|s| s.id());
    let bottom = Edge(Edge::BOTTOM.0 | ACROSS.0);
    let dock = session.open_part(Layer::Top, bottom, (0, 60), 60);
    let menu_of = |session: &mut Session, layer: &ZwlrLayerSurfaceV1, anchor| {
        open_popup(
            session,
            Ask {
                parent: None,
                layer: Some(layer),
                anchor,
                size: (200, 100),
                gravity: Gravity::TopRight,
                adjust: Adjust::NONE,
                grab: Some(&seat),
                coming: None,
            },
        )
    };
    let panel = menu_of(&mut session, &dock.layer, Rect::new(100, 0, 20, 20));
    assert_eq!(focus(&session), Some(panel.surface.id()));

    // A screen shown still over everything, of the same client, has the
    // keyboard at once, and the panel is told to go.
    let all = Edge(Edge::TOP.0 | Edge::BOTTOM.0 | ACROSS.0);
    let exclusive = KeyboardInteractivity::Exclusive;
    let still = session.open_part_with(Layer::Overlay, all, (0, 0), -1, exclusive);
    assert!(session.state.seat.popup_grab.is_empty());
    assert_eq!(focus(&session), Some(still.surface.id()));

    // A menu of its own, opened while it holds the keyboard, stays up.
    let own = menu_of(&mut session, &still.layer, Rect::new(400, 400, 20, 20));
    assert_eq!(focus(&session), Some(own.surface.id()));
    assert!(!press_ends(&mut session, 500.0, 350.0, &own.popup));
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn a_menu_of_the_bar_is_in_front_of_a_window_that_fills_the_screen() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let _keyboard: WlKeyboard = seat.get_keyboard();
    let bottom = Edge(Edge::BOTTOM.0 | ACROSS.0);
    let dock = session.open_part(Layer::Top, bottom, (0, 60), 60);
    let window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    session.state.set_window_mode(id, Mode::Fullscreen);
    session.pump();
    let menu = |session: &mut Session, grab| {
        open_popup(
            session,
            Ask {
                parent: None,
                layer: Some(&dock.layer),
                anchor: Rect::new(100, 0, 20, 20),
                size: (200, 100),
                gravity: Gravity::TopRight,
                adjust: Adjust::NONE,
                grab,
                coming: None,
            },
        )
    };
    let at = Rect::new(100, 800 - 60 - 100, 200, 100);
    // A tooltip makes way with the bar it is of; a menu, which a key may
    // have opened and which has the keyboard, would have it unseen.
    let _tip = menu(&mut session, None);
    assert!(!session.shown().contains(&at));
    let menu = menu(&mut session, Some(&seat));
    assert_eq!(session.shown().last(), Some(&at));
    assert!(hits(&session, at.x + 5, at.y + 5, &menu.surface));
    assert!(hits(&session, 50, 50, &window.surface));
    // A press beside it takes it down.
    assert!(press_ends(&mut session, 50.0, 50.0, &menu.popup));
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn a_menu_that_grabs_takes_the_place_of_one_it_did_not_come_out_of() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let bottom = Edge(Edge::BOTTOM.0 | ACROSS.0);
    let dock = session.open_part(Layer::Top, bottom, (0, 60), 60);
    let window = session.open_window(400, 300);
    let open = |session: &mut Session, parent, layer, x| {
        let ask = Ask {
            parent,
            layer,
            anchor: Rect::new(x, 10, 1, 1),
            size: (100, 50),
            gravity: Gravity::BottomRight,
            adjust: Adjust::NONE,
            grab: Some(&seat),
            coming: None,
        };
        open_popup(session, ask)
    };
    let up = |session: &Session| session.state.seat.popup_grab.len();
    // One that came out of another leaves that up.
    let first = open(&mut session, Some(&window.xdg_surface), None, 10);
    let _within = open(&mut session, Some(&first.xdg_surface), None, 20);
    assert_eq!(up(&session), 2);
    // One of the bar, as a key opens it, with nothing pressed that would
    // have taken them down.
    let panel = open(&mut session, None, Some(&dock.layer), 600);
    assert_eq!(up(&session), 1);
    assert_eq!(
        session.state.keyboard_focus().map(|s| s.id()),
        Some(panel.surface.id())
    );
    // And another of the same bar.
    open(&mut session, None, Some(&dock.layer), 100);
    assert_eq!(up(&session), 1);
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn a_menu_that_grabs_takes_the_place_of_the_menu_of_a_window() {
    const A: u32 = 30;
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let _keyboard: WlKeyboard = seat.get_keyboard();
    let bottom = Edge(Edge::BOTTOM.0 | ACROSS.0);
    let dock = session.open_part(Layer::Top, bottom, (0, 60), 60);
    let _window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    let open = |session: &mut Session, grab| {
        let ask = Ask {
            parent: None,
            layer: Some(&dock.layer),
            anchor: Rect::new(100, 0, 20, 20),
            size: (200, 100),
            gravity: Gravity::TopRight,
            adjust: Adjust::NONE,
            grab,
            coming: None,
        };
        open_popup(session, ask)
    };
    session.state.open_window_menu(id, Point::new(700, 300));
    session.state.settle();
    // One that does not grab, such as a tooltip, leaves it be.
    let _tip = open(&mut session, None);
    assert!(session.state.menu().is_some());
    // One that does, as a key opens the drawer of applications, with
    // nothing pressed that would have closed it, has the keys and the
    // first press for itself.
    let drawer = open(&mut session, Some(&seat));
    assert!(session.state.menu().is_none());
    let focus = session.state.keyboard_focus().map(|s| s.id());
    assert_eq!(focus, Some(drawer.surface.id()));
    session.state.keyboard_key(0, A, true);
    session.state.keyboard_key(0, A, false);
    let both = [(A, KeyState::Pressed), (A, KeyState::Released)];
    assert_eq!(keys(&session.pump()), both);
    session.state.pointer_motion(0, 150.0, 690.0);
    session.state.pointer_button(0, BUTTON_LEFT, true);
    session.state.pointer_button(0, BUTTON_LEFT, false);
    let button = |event: &Event| {
        let Event::Wayland(WaylandEvent::WlPointer(_, event)) = event else {
            return false;
        };
        matches!(event, wl_pointer::Event::Button { .. })
    };
    let buttons = session.pump().iter().filter(|event| button(event)).count();
    assert_eq!(buttons, 2);
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn menus_that_grabbed_go_when_the_screen_turns_to_another_workspace() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let _keyboard: WlKeyboard = seat.get_keyboard();
    let window = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    let all = Edge(Edge::TOP.0 | Edge::BOTTOM.0 | ACROSS.0);
    let desktop = session.open_part(Layer::Bottom, all, (0, 0), -1);
    let menu = |session: &mut Session, parent, layer| {
        let ask = Ask {
            parent,
            layer,
            anchor: Rect::new(10, 10, 1, 1),
            size: (100, 50),
            gravity: Gravity::BottomRight,
            adjust: Adjust::NONE,
            grab: Some(&seat),
            coming: None,
        };
        open_popup(session, ask).popup
    };
    let done = |events: &[Event], popup: &XdgPopup| {
        events.iter().any(|event| {
            matches!(
                event,
                Event::Xdg(XdgEvent::XdgPopup(done, xdg_popup::Event::PopupDone)) if done == popup
            )
        })
    };

    // A menu of a window, and one of a part of the desktop: both go,
    // and the keyboard is no longer theirs.
    let own = menu(&mut session, Some(&window.xdg_surface), None);
    session.state.show_workspace(1);
    let events = session.pump();
    assert!(done(&events, &own));
    assert_ne!(
        session.state.keyboard_focus().map(|s| s.id()),
        Some(window.surface.id())
    );
    session.state.show_workspace(0);
    session.pump();
    let desktops = menu(&mut session, None, Some(&desktop.layer));
    session.state.show_workspace(1);
    assert!(done(&session.pump(), &desktops));
    // As does the menu the compositor draws for a window that no longer
    // shows.
    session.state.show_workspace(0);
    session
        .state
        .open_window_menu(id, oriel::geometry::Point::new(100, 100));
    session.state.settle();
    assert!(session.state.menu().is_some());
    session.state.show_workspace(1);
    session.state.settle();
    assert!(session.state.menu().is_none());
    // Turning to where they are already takes nothing down.
    session.state.show_workspace(0);
    session.pump();
    let own = menu(&mut session, Some(&window.xdg_surface), None);
    session.state.show_workspace(0);
    assert!(!done(&session.pump(), &own));
    assert!(session.protocol_error().is_none());
}

#[test]
fn the_menus_of_a_window_that_grabbed_go_when_it_no_longer_shows() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let _keyboard: WlKeyboard = seat.get_keyboard();
    let window = session.open_window(400, 300);
    let other = session.open_window(400, 300);
    let id = session.state.wm.focused().unwrap();
    let menu = |session: &mut Session| {
        let ask = Ask {
            parent: Some(&other.xdg_surface),
            layer: None,
            anchor: Rect::new(10, 10, 1, 1),
            size: (100, 50),
            gravity: Gravity::BottomRight,
            adjust: Adjust::NONE,
            grab: Some(&seat),
            coming: None,
        };
        open_popup(session, ask).popup
    };
    let done = |events: &[Event], popup: &XdgPopup| {
        events.iter().any(|event| {
            matches!(
                event,
                Event::Xdg(XdgEvent::XdgPopup(done, xdg_popup::Event::PopupDone)) if done == popup
            )
        })
    };
    let focus = |session: &Session| session.state.keyboard_focus().map(|s| s.id());

    // Sent to another workspace, which the screen does not turn to: the
    // menu goes with it, and the keys go to the window left behind.
    let first = menu(&mut session);
    let moved = json!({"do": "move-to-workspace", "window": id.0, "workspace": 1, "follow": false});
    ask(&mut session.state, moved).unwrap();
    assert!(done(&session.pump(), &first));
    assert_eq!(focus(&session), Some(window.surface.id()));

    // Minimized, the same.
    let back = json!({"do": "move-to-workspace", "window": id.0, "workspace": 0, "follow": false});
    ask(&mut session.state, back).unwrap();
    session.state.focus_window(id);
    session.pump();
    let second = menu(&mut session);
    session.state.minimize_window(id);
    assert!(done(&session.pump(), &second));
    assert_eq!(focus(&session), Some(window.surface.id()));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_menu_of_the_desktop_and_the_one_it_opens_may_go_over_the_bar() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let all = Edge(Edge::TOP.0 | Edge::BOTTOM.0 | ACROSS.0);
    let desktop = session.open_part(Layer::Bottom, all, (0, 0), -1);
    let top = Edge(Edge::TOP.0 | ACROSS.0);
    let _bar = session.open_part(Layer::Top, top, (0, 30), 30);
    let menu = open_popup(
        &mut session,
        Ask {
            parent: None,
            layer: Some(&desktop.layer),
            anchor: Rect::new(100, 100, 1, 1),
            size: (200, 200),
            gravity: Gravity::BottomRight,
            adjust: Adjust::NONE,
            grab: Some(&seat),
            coming: None,
        },
    );
    // A line of it opens a further menu that would start above the
    // output: it slides down to the top of the output, not to below the
    // bar, since it is drawn over the bar.
    let further = open_popup(
        &mut session,
        Ask {
            parent: Some(&menu.xdg_surface),
            layer: None,
            anchor: Rect::new(200, 0, 1, 20),
            size: (150, 180),
            gravity: Gravity::TopRight,
            adjust: Adjust::SLIDE_Y,
            grab: Some(&seat),
            coming: None,
        },
    );
    let shown = session.shown();
    let further_at = Rect::new(300, 0, 150, 180);
    assert_eq!(shown.last(), Some(&further_at), "{shown:?}");
    assert!(hits(&session, 310, 10, &further.surface));
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_popup_of_a_window_stays_out_of_the_strip_of_a_dock() {
    let mut session = Session::new();
    let bottom = Edge(Edge::BOTTOM.0 | ACROSS.0);
    let _dock = session.open_part(Layer::Top, bottom, (0, 60), 60);
    let window = session.open_window(400, 300);
    let compositor: WlCompositor = session.bind(6);
    let wm_base: XdgWmBase = session.bind(5);
    let positioner = wm_base.create_positioner();
    positioner.set_size(200, 500);
    positioner.set_anchor_rect(100, 280, 1, 1);
    positioner.set_anchor(Anchor::TopLeft);
    positioner.set_gravity(Gravity::BottomRight);
    positioner.set_constraint_adjustment(Adjust::SLIDE_Y);
    let surface = compositor.create_surface();
    let xdg_surface = wm_base.get_xdg_surface(&surface);
    let _popup = xdg_surface.get_popup(Some(&window.xdg_surface), &positioner);
    surface.commit();
    let serial = last_configure(&session.pump()).expect("a popup configure");
    xdg_surface.ack_configure(serial);
    session.draw(&surface, 200, 500);
    session.pump();
    // Slid up until it ends where the dock begins, not at the bottom of
    // the output, behind the dock.
    let shown = session.shown();
    let popup = shown.iter().find(|rect| rect.h == 500).expect("the popup");
    assert_eq!(popup.bottom(), 740, "{shown:?}");
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_part_of_the_desktop_goes_with_its_output() {
    let mut session = Session::new();
    let _first: WlOutput = session.bind(4);
    let (id, second) = second_output(&mut session, 1);
    let compositor: WlCompositor = session.bind(6);
    let shell: ZwlrLayerShellV1 = session.bind(5);
    let surface = compositor.create_surface();
    let bar = shell.get_layer_surface(&surface, Some(&second), Layer::Top, "panel");
    bar.set_anchor(Edge(Edge::TOP.0 | ACROSS.0));
    bar.set_size(0, 28);
    bar.set_exclusive_zone(28);
    surface.commit();
    let (serial, width, _) = layer_size(&session.pump(), &bar).expect("a size");
    // As wide as the output it asked for, and on it.
    let all = session.state.output(id).unwrap().rect();
    assert_eq!(width as i32, all.w);
    bar.ack_configure(serial);
    session.draw(&surface, all.w, 28);
    session.pump();
    assert_eq!(session.shown(), [Rect::new(all.x, all.y, all.w, 28)]);
    let usable = |session: &Session, id| session.state.wm.screen(id).unwrap().usable;
    assert_eq!(usable(&session, id).y, 28);
    assert_eq!(usable(&session, ONLY), Rect::new(0, 0, 1280, 800));

    session.state.remove_output(id);
    let closed = session.pump().into_iter().any(|event| {
        matches!(
            event,
            Event::Layer(LayerEvent::ZwlrLayerSurfaceV1(
                _,
                layer_surface::Event::Closed
            ))
        )
    });
    assert!(closed && session.shown().is_empty());
    // What it says from here on comes to nothing.
    surface.commit();
    session.pump();
    assert!(session.protocol_error().is_none());
}

#[test]
fn a_part_of_the_desktop_that_breaks_the_rules_is_told_so() {
    // A size of zero only between two edges.
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let shell: ZwlrLayerShellV1 = session.bind(5);
    let surface = compositor.create_surface();
    let part = shell.get_layer_surface(&surface, None, Layer::Top, "test");
    part.set_anchor(Edge::TOP);
    part.set_size(0, 28);
    surface.commit();
    session.pump();
    assert_eq!(session.protocol_error(), Some((part.id(), 1)));

    // No buffer before the size was acknowledged.
    let mut session = Session::new();
    let compositor: WlCompositor = session.bind(6);
    let shell: ZwlrLayerShellV1 = session.bind(5);
    let surface = compositor.create_surface();
    let part = shell.get_layer_surface(&surface, None, Layer::Top, "test");
    part.set_size(100, 100);
    session.draw(&surface, 100, 100);
    session.pump();
    assert_eq!(session.protocol_error(), Some((part.id(), 0)));

    // A surface is one thing only.
    let mut session = Session::new();
    let window = session.open_window(400, 300);
    let shell: ZwlrLayerShellV1 = session.bind(5);
    let _part = shell.get_layer_surface(&window.surface, None, Layer::Top, "test");
    session.pump();
    assert_eq!(session.protocol_error(), Some((shell.id(), 0)));
}

#[test]
fn a_part_of_the_desktop_comes_and_goes_in_the_effects_its_client_says() {
    let mut session = Session::new();
    let (zoom, fade) = (
        effect::named("zoom").unwrap(),
        effect::named("fade").unwrap(),
    );
    let effects = |session: &Session| {
        let (elements, _) = session.state.scene();
        let effects = elements.into_iter().filter_map(|element| element.effect);
        let effects = effects.map(|effect| (Some(effect.id), effect.leaving, effect.frame));
        effects.collect::<Vec<_>>()
    };
    let edges = Edge(Edge::TOP.0 | Edge::LEFT.0);
    let place = Rect::new(0, 0, 300, 200);
    let effects_of: OrielSurfaceEffectManagerV1 = session.bind(1);
    let open = |session: &mut Session, layer| {
        let keys = KeyboardInteractivity::None;
        session.open_part_as(layer, edges, (300, 200), 0, keys, |surface| {
            effects_of.set_effect(surface, Effect::Zoom, Effect::Fade);
        })
    };

    // Shown, all of it comes in the effect, about the whole of it.
    let part = open(&mut session, Layer::Top);
    assert_eq!(effects(&session), [(zoom, false, place)]);

    // Withdrawn, what it last looked like goes, and is nothing to the
    // pointer any more.
    part.surface.attach(None, 0, 0);
    part.surface.commit();
    session.pump();
    assert_eq!(effects(&session), [(fade, true, place)]);
    assert!(matches!(
        session.state.hit_test(20, 20),
        oriel::input::Hit::Nothing
    ));
    std::thread::sleep(std::time::Duration::from_millis(300));
    session.pump();
    assert!(effects(&session).is_empty() && !session.state.effects_running());

    // Destroyed while it shows, it goes the same way.
    let part = open(&mut session, Layer::Overlay);
    std::thread::sleep(std::time::Duration::from_millis(300));
    session.pump();
    assert!(effects(&session).is_empty());
    part.layer.destroy();
    session.pump();
    assert_eq!(effects(&session), [(fade, true, place)]);

    // Those nothing is said of come and go at once, and so do those
    // told of no effect.
    let mut session = Session::new();
    let part = session.open_part(Layer::Top, edges, (300, 200), 0);
    assert!(effects(&session).is_empty());
    part.layer.destroy();
    session.pump();
    assert!(effects(&session).is_empty() && !session.state.effects_running());
    let effects_of: OrielSurfaceEffectManagerV1 = session.bind(1);
    let keys = KeyboardInteractivity::None;
    let part = session.open_part_as(Layer::Top, edges, (300, 200), 0, keys, |surface| {
        effects_of.set_effect(surface, Effect::None, Effect::None);
    });
    assert!(effects(&session).is_empty());
    part.layer.destroy();
    session.pump();
    assert!(effects(&session).is_empty() && !session.state.effects_running());
    assert_eq!(session.protocol_error(), None);

    // What it closes in may be said while it shows.
    let part = session.open_part(Layer::Top, edges, (300, 200), 0);
    effects_of.set_effect(&part.surface, Effect::None, Effect::Fade);
    part.layer.destroy();
    session.pump();
    assert_eq!(effects(&session), [(fade, true, place)]);

    assert_eq!(session.protocol_error(), None);
}

#[test]
fn a_popup_comes_and_goes_in_the_effects_its_client_says() {
    let mut session = Session::new();
    let seat: WlSeat = session.bind(7);
    let _pointer: WlPointer = seat.get_pointer();
    let (zoom, fade) = (
        effect::named("zoom").unwrap(),
        effect::named("fade").unwrap(),
    );
    let effects = |session: &Session| {
        let (elements, _) = session.state.scene();
        let effects = elements.into_iter().filter_map(|element| element.effect);
        let effects = effects.map(|effect| (Some(effect.id), effect.leaving, effect.frame));
        effects.collect::<Vec<_>>()
    };
    let bottom = Edge(Edge::BOTTOM.0 | ACROSS.0);
    let dock = session.open_part(Layer::Top, bottom, (0, 60), 60);
    assert!(effects(&session).is_empty());
    let ask = |grab| Ask {
        parent: None,
        layer: Some(&dock.layer),
        anchor: Rect::new(100, 0, 20, 20),
        size: (200, 100),
        gravity: Gravity::TopRight,
        adjust: Adjust::NONE,
        grab,
        coming: Some((Effect::Zoom, Effect::Fade)),
    };
    let place = Rect::new(100, 640, 200, 100);

    // Opened, the popup comes in the effect, about itself, while the
    // dock it is of is drawn as it is.
    let panel = open_popup(&mut session, ask(None));
    assert_eq!(effects(&session), [(zoom, false, place)]);
    // Closed by its client, what it last looked like goes.
    panel.popup.destroy();
    panel.xdg_surface.destroy();
    session.pump();
    assert_eq!(effects(&session), [(fade, true, place)]);

    // Taken down by a press beside it, it goes the same way, once.
    let menu = open_popup(&mut session, ask(Some(&seat)));
    std::thread::sleep(std::time::Duration::from_millis(300));
    session.pump();
    assert!(effects(&session).is_empty());
    assert!(press_ends(&mut session, 900.0, 300.0, &menu.popup));
    menu.popup.destroy();
    session.pump();
    assert_eq!(effects(&session), [(fade, true, place)]);

    // Taken down with the dock, it goes with the dock, which is told of
    // no effect, and so at once.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let _tip = open_popup(&mut session, ask(None));
    dock.layer.destroy();
    session.pump();
    assert!(effects(&session).is_empty() && !session.state.effects_running());

    // A popup of a window comes and goes the same way, when its client
    // says so, and at once when it does not.
    std::thread::sleep(std::time::Duration::from_millis(300));
    session.pump();
    let window = session.open_window(400, 300);
    let of_window = |coming| Ask {
        parent: Some(&window.xdg_surface),
        layer: None,
        anchor: Rect::new(10, 10, 20, 20),
        size: (100, 50),
        gravity: Gravity::BottomRight,
        adjust: Adjust::NONE,
        grab: None,
        coming,
    };
    let at_once = open_popup(&mut session, of_window(None));
    assert!(effects(&session).is_empty());
    at_once.popup.destroy();
    session.pump();
    assert!(effects(&session).is_empty());
    let menu = open_popup(&mut session, of_window(Some((Effect::Fade, Effect::Fade))));
    let opened: Vec<_> = effects(&session)
        .into_iter()
        .map(|(id, leaving, _)| (id, leaving))
        .collect();
    assert_eq!(opened, [(fade, false)]);
    std::thread::sleep(std::time::Duration::from_millis(300));
    session.pump();
    menu.popup.destroy();
    session.pump();
    let closed: Vec<_> = effects(&session)
        .into_iter()
        .map(|(id, leaving, _)| (id, leaving))
        .collect();
    assert_eq!(closed, [(fade, true)]);
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn what_goes_from_under_the_overlay_layer_goes_under_it() {
    let mut session = Session::new();
    let bottom = Edge(Edge::BOTTOM.0 | ACROSS.0);
    let dock = session.open_part(Layer::Top, bottom, (0, 60), 60);
    let panel = open_popup(
        &mut session,
        Ask {
            parent: None,
            layer: Some(&dock.layer),
            anchor: Rect::new(100, 0, 20, 20),
            size: (200, 100),
            gravity: Gravity::TopRight,
            adjust: Adjust::NONE,
            grab: None,
            coming: Some((Effect::None, Effect::Fade)),
        },
    );
    // The screen shown still over everything, to choose an area of, and
    // the panel of the dock closed meanwhile: it fades behind that.
    let all = Edge(Edge::TOP.0 | Edge::BOTTOM.0 | ACROSS.0);
    let still = session.open_part(Layer::Overlay, all, (0, 0), -1);
    panel.popup.destroy();
    panel.xdg_surface.destroy();
    session.pump();
    let scene = session.state.build_scene(false);
    let going = scene
        .iter()
        .position(|(element, _)| element.effect.is_some_and(|effect| effect.leaving));
    let over = scene
        .iter()
        .position(|(_, surface)| surface.as_ref().map(|s| s.id()) == Some(still.surface.id()));
    let (Some(going), Some(over)) = (going, over) else {
        panic!("the panel going and what is over it: {going:?} {over:?}");
    };
    assert!(going < over);
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn a_part_of_the_desktop_that_glides_gets_to_where_it_moves_gradually() {
    let mut session = Session::with_effects(Chosen::parse(r#"{"durationMs": 2000}"#).unwrap());
    let edges = Edge(Edge::TOP.0 | Edge::LEFT.0);
    let part = session.open_part(Layer::Top, edges, (300, 200), 0);
    let effects_of: OrielSurfaceEffectManagerV1 = session.bind(1);
    effects_of.set_glide(&part.surface, 1);
    let (was, now) = (Rect::new(0, 0, 300, 200), Rect::new(0, 0, 300, 100));
    // What is drawn of it, and whether anything else is drawn there:
    // nothing of what it looked like before is kept.
    let drawn = |session: &Session| {
        let scene = session.state.build_scene(false);
        let own = scene.iter().filter(|(_, surface)| surface.is_some());
        let own: Vec<Rect> = own.map(|(element, _)| element.rect).collect();
        let other = scene.iter().filter(|(element, surface)| {
            surface.is_none() && element.rect.intersect(was).is_some()
        });
        (own, other.count())
    };
    assert_eq!(drawn(&session), (vec![was], 0));

    // Told to be smaller, it first commits a buffer of the old size, as
    // Qt does, and then one of the new size. Whichever it shows is drawn
    // squeezed into where it has got to, as what a window shows is, and
    // what it showed at first stays where it was.
    let on_its_way = |session: &Session| {
        let (own, other) = drawn(session);
        assert_eq!(other, 0);
        let [rect] = own[..] else {
            panic!("drawn once: {own:?}")
        };
        assert!(rect.h > now.h && rect.h <= was.h, "on its way: {rect:?}");
    };
    part.layer.set_size(300, 100);
    part.surface.commit();
    let events = session.pump();
    on_its_way(&session);
    let (serial, width, height) = layer_size(&events, &part.layer).expect("a size");
    part.layer.ack_configure(serial);
    session.draw(&part.surface, width as i32, height as i32);
    session.pump();
    on_its_way(&session);
    // To the pointer it is where it goes at once.
    assert!(matches!(
        session.state.hit_test(20, 150),
        oriel::input::Hit::Nothing
    ));

    // Withdrawn, it goes where it is, and is not on its way any more.
    part.surface.attach(None, 0, 0);
    part.surface.commit();
    session.pump();
    assert!(drawn(&session).0.is_empty());

    // One nothing is said of moves at once.
    let mut session = Session::with_effects(Chosen::parse(r#"{"durationMs": 2000}"#).unwrap());
    let part = session.open_part(Layer::Top, edges, (300, 200), 0);
    part.layer.set_size(300, 100);
    part.surface.commit();
    let events = session.pump();
    let (serial, width, height) = layer_size(&events, &part.layer).expect("a size");
    part.layer.ack_configure(serial);
    session.draw(&part.surface, width as i32, height as i32);
    session.pump();
    assert_eq!(drawn(&session), (vec![now], 0));
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn while_a_screen_turns_the_layers_stay_blurred_and_each_card_shows_them_again_and_is_sunk() {
    use oriel::render::ElementKind;
    use oriel::scene::turn::ZOOM;
    let mut session = Session::new();
    let down = Edge(Edge::TOP.0 | Edge::BOTTOM.0);
    let _bar = session.open_part(Layer::Top, Edge(Edge::TOP.0 | ACROSS.0), (0, 30), 30);
    let wall_part = session.open_part(Layer::Background, Edge(ACROSS.0 | down.0), (0, 0), -1);
    let _window = session.open_window(400, 300);
    let (wall, bar) = (Rect::new(0, 0, 1280, 800), Rect::new(0, 0, 1280, 30));
    // A card is what the bar leaves of the screen, as small as it gets,
    // in the middle of that.
    let usable = Rect::new(0, 30, 1280, 770);
    assert_eq!(session.state.wm.current().usable, usable);
    let card = |rect: &Rect| {
        let size = |side: i32| (f64::from(side) * ZOOM).round() as i32;
        (rect.w - size(usable.w)).abs() <= 1
            && (rect.h - size(usable.h)).abs() <= 1
            && (rect.y + rect.h / 2 - (usable.y + usable.h / 2)).abs() <= 1
    };

    // In the middle of a turn, while the window is as small as it gets,
    // the background and the bar are where they are, once each.
    session.state.show_workspace(1);
    std::thread::sleep(std::time::Duration::from_millis(200));
    session.pump();
    let (elements, _) = session.state.scene();
    let rects: Vec<Rect> = elements.iter().map(|element| element.rect).collect();
    assert_eq!(rects.first(), Some(&wall), "{rects:?}");
    assert_eq!(rects.last(), Some(&bar), "{rects:?}");
    let glass = |e: &&oriel::render::Element| matches!(e.kind, ElementKind::Backdrop { .. });
    let solid = elements.iter().filter(|e| !glass(e));
    assert_eq!(solid.filter(|e| e.rect == wall).count(), 1);
    let layers = [&elements[0], &elements[elements.len() - 1]];
    assert!(layers.iter().all(|layer| layer.clip.is_none()));
    // Over the background, all of it is blurred.
    let blurred: Vec<_> = elements.iter().filter(glass).collect();
    let [blur] = blurred[..] else {
        panic!("one blur: {rects:?}");
    };
    let ElementKind::Backdrop { radius, parts, .. } = &blur.kind else {
        unreachable!();
    };
    assert!(*radius > 0.0 && parts.is_empty() && blur.rect == wall);
    // Between them, each card, that the window is on and that of the
    // workspace that shows now, has what is behind the windows drawn
    // again, small, as much of it as the bar leaves, with round corners;
    // and over that a shadow inside its edges.
    let copies: Vec<_> = elements.iter().filter(|e| e.key & (1 << 55) != 0).collect();
    assert_eq!(copies.len(), 2, "{rects:?}");
    let size = |side: i32| (f64::from(side) * ZOOM).round() as i32;
    for copy in &copies {
        assert!((copy.rect.w - size(wall.w)).abs() <= 1, "{:?}", copy.rect);
        let clip = copy.clip.expect("cut off at the card");
        // As tall as the card, and none of it off the screen.
        assert!((clip.h - size(usable.h)).abs() <= 1, "{clip:?}");
        assert_eq!(clip.intersect(usable), Some(clip));
        assert!(clip.y > copy.rect.y, "the bar's part is left out: {clip:?}");
        assert!(copy.mask.round.is_some_and(|(_, corner)| corner > 0.0));
    }
    let shades: Vec<_> = elements
        .iter()
        .filter(|e| !glass(e) && card(&e.rect))
        .collect();
    assert_eq!(shades.len(), 2, "{rects:?}");
    for shade in shades {
        let ElementKind::Solid {
            color, blur, ring, ..
        } = shade.kind
        else {
            panic!("a shadow is all one colour");
        };
        assert!(color[..3] == [0.0; 3] && color[3] > 0.0 && color[3] < 1.0);
        assert!(blur > 0.0 && ring < 0.0);
        let clip = shade.clip.expect("cut off where the bar is");
        assert_eq!(clip.intersect(usable), Some(clip));
    }
    let window = rects.iter().position(|rect| rect.w < 400);
    let copy = elements.iter().position(|e| e.key & (1 << 55) != 0);
    let shade = elements.iter().position(|e| !glass(&e) && card(&e.rect));
    assert!(copy < shade && shade < window, "{rects:?}");

    // When it is over, there are no shadows, and nothing is blurred.
    std::thread::sleep(std::time::Duration::from_millis(500));
    session.pump();
    let (elements, _) = session.state.scene();
    assert!(!elements.iter().any(|e| card(&e.rect)));
    assert!(!elements.iter().any(|e| glass(&e)));

    // With nothing behind the windows, a card has a dark pane instead,
    // that shows some of what is behind it.
    wall_part.layer.destroy();
    wall_part.surface.destroy();
    session.pump();
    session.state.show_workspace(0);
    std::thread::sleep(std::time::Duration::from_millis(200));
    session.pump();
    let (elements, _) = session.state.scene();
    assert!(!elements.iter().any(|e| e.key & (1 << 55) != 0));
    let panes: Vec<_> = elements
        .iter()
        .filter(|e| !glass(e) && card(&e.rect))
        .filter(|e| matches!(e.kind, ElementKind::Solid { ring, .. } if ring == 0.0))
        .collect();
    assert_eq!(
        panes.len(),
        2,
        "{:?}",
        elements.iter().map(|e| e.rect).collect::<Vec<_>>()
    );
    assert_eq!(session.error, None);
}
