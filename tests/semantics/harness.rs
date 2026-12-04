//! What every test of the semantics starts from: a compositor state and a
//! client of it in the same process, and what is asked of both most often.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;

use protocols::color_management_v1::client::Event as ColorEvent;
use protocols::color_representation_v1::client::Event as RepresentationEvent;
use protocols::ext_background_effect_v1::client::Event as EffectEvent;
use protocols::ext_data_control_v1::client::Event as ControlEvent;
use protocols::ext_foreign_toplevel_list_v1::client::Event as ToplevelEvent;
use protocols::ext_idle_notify_v1::client::Event as IdleEvent;
use protocols::ext_image_copy_capture_v1::client::Event as CaptureEvent;
use protocols::ext_session_lock_v1::client::Event as LockEvent;
use protocols::ext_workspace_v1::client::Event as WorkspaceEvent;
use protocols::fractional_scale_v1::client::Event as FractionalEvent;
use protocols::hyprland_toplevel_export_v1::client::Event as ExportEvent;
use protocols::input_method_v2::client::Event as MethodEvent;
use protocols::keyboard_shortcuts_inhibit_v1::client::Event as InhibitEvent;
use protocols::pointer_constraints_v1::client::Event as ConstraintEvent;
use protocols::pointer_gestures_v1::client::Event as GestureEvent;
use protocols::presentation_time::client::Event as PresentationEvent;
use protocols::primary_selection_v1::client::Event as PrimaryEvent;
use protocols::relative_pointer_v1::client::Event as RelativeEvent;
use protocols::text_input_v3::client::Event as TextEvent;
use protocols::wayland::client::{
    Event as WaylandEvent, WlBuffer, WlCompositor, WlDisplay, WlOutput, WlRegistry, WlShm,
    WlSurface, wl_keyboard, wl_registry,
};
use protocols::wayland::wl_keyboard::KeyState;
use protocols::wayland::wl_shm::Format;
use protocols::wlr_foreign_toplevel_management_v1::client::Event as ManagedEvent;
use protocols::wlr_gamma_control_v1::client::Event as GammaEvent;
use protocols::wlr_layer_shell_v1::client::Event as LayerEvent;
use protocols::xdg_activation_v1::client::Event as ActivationEvent;
use protocols::xdg_decoration::client::Event as DecorationEvent;
use protocols::xdg_foreign_v1::client::Event as ForeignV1Event;
use protocols::xdg_foreign_v2::client::Event as ForeignEvent;
use protocols::xdg_output_v1::client::Event as OutputEvent;
use protocols::xdg_shell::client::{
    Event as XdgEvent, XdgSurface, XdgToplevel, XdgWmBase, xdg_surface, xdg_toplevel,
};
use protocols::xdg_toplevel_icon_v1::client::Event as IconEvent;
use rustix::fs::{MemfdFlags, memfd_create};
pub use wire::Trust;
use wire::{Connection, ConnectionError, ProxyType, Server};
use xkbcommon::xkb;

use oriel::backend::{Backend, HEADLESS_OUTPUT, Head};
use oriel::config::Config;
use oriel::effect::Chosen;
use oriel::geometry::{Rect, Scale};
use oriel::input::{Cursor, Grab};
use oriel::protocol::compositor::Surface;
use oriel::protocol::output::OutputId;
use oriel::protocol::xdg_shell::Toplevel;
use oriel::scene::menu::Menu;
use oriel::scene::snap::Preview;
use oriel::settings::Settings;
use oriel::state::{DEFAULT_SIZE, State};
use oriel::theme::Theme;
use protocols::tablet_v2::client::Event as TabletEvent;

/// The output there is unless a test makes more.
pub const ONLY: OutputId = OutputId(1);

/// An event of any protocol the test client speaks.
#[derive(Debug)]
pub enum Event {
    Wayland(WaylandEvent),
    Xdg(XdgEvent),
    Text(TextEvent),
    Method(MethodEvent),
    Capture(CaptureEvent),
    Toplevel(ToplevelEvent),
    Output(OutputEvent),
    Color(ColorEvent),
    Representation(RepresentationEvent),
    Presentation(PresentationEvent),
    Effect(EffectEvent),
    Layer(LayerEvent),
    Lock(LockEvent),
    Idle(IdleEvent),
    Managed(ManagedEvent),
    Workspace(WorkspaceEvent),
    Activation(ActivationEvent),
    Primary(PrimaryEvent),
    Control(ControlEvent),
    Relative(RelativeEvent),
    Fractional(FractionalEvent),
    Inhibit(InhibitEvent),
    Constraint(ConstraintEvent),
    Gesture(GestureEvent),
    Export(ExportEvent),
    ForeignV1(ForeignV1Event),
    Foreign(ForeignEvent),
    Gamma(GammaEvent),
    Decoration(DecorationEvent),
    Icon(IconEvent),
    Tablet(TabletEvent),
}

pub struct Session {
    pub server: Server<State>,
    pub state: State,
    /// The server's view of the client.
    pub peer: wire::Client,
    pub server_socket: UnixStream,
    pub conn: Connection,
    pub client_socket: UnixStream,
    pub registry: WlRegistry,
    pub globals: Vec<(u32, String, u32)>,
    pub error: Option<ConnectionError>,
    /// How many windows `open_window` has opened.
    pub opened: i32,
}

/// A window of the test client.
pub struct Window {
    pub surface: WlSurface,
    pub xdg_surface: XdgSurface,
    pub toplevel: XdgToplevel,
}

impl Session {
    pub fn new() -> Self {
        Self::with_scale(1)
    }

    /// A session on an output of the default size and the given scale.
    pub fn with_scale(scale: i32) -> Self {
        // Windows that are there at once and gone at once: what the
        // tests look at does not wait for them to come and go.
        let mut session = Self::with_config(scale, Config::default());
        session.state.set_effects(Chosen {
            open: None,
            close: None,
            minimize: None,
            restore: None,
            menu: None,
            ..Chosen::default()
        });
        session
    }

    /// A session in which what comes and goes does so as is chosen.
    pub fn with_effects(chosen: Chosen) -> Self {
        let mut session = Self::with_config(1, Config::default());
        session.state.set_effects(chosen);
        session
    }

    /// A session with a configuration that is not the built-in one.
    pub fn with_config(scale: i32, config: Config) -> Self {
        Self::start(scale, config, Settings::default(), Trust::Full)
    }

    /// A session in which something is decided for the outputs from the
    /// start, as the file it is kept in has it.
    pub fn with_settings(settings: &str) -> Self {
        let settings = Settings::parse(settings).unwrap();
        Self::start(1, Config::default(), settings, Trust::Full)
    }

    /// A session whose client is trusted only so far: as a program in a
    /// sandbox is, or one that is asked about.
    pub fn trusting(trust: Trust) -> Self {
        Self::start(1, Config::default(), Settings::default(), trust)
    }

    fn start(scale: i32, config: Config, settings: Settings, trust: Trust) -> Self {
        let server = Server::new();
        server.set_debug(false);
        let backend = Backend::None;
        let head = Head::of(HEADLESS_OUTPUT, 1, DEFAULT_SIZE, Scale::whole(scale));
        let state = State::with_config(&server, None, backend, vec![head], config, settings);
        let peer = server.add_client_with(trust);
        let (server_socket, client_socket) = UnixStream::pair().unwrap();
        let conn = Connection::new();
        conn.set_debug(false);
        let registry = WlDisplay::from_proxy(conn.display()).get_registry();
        let mut session = Self {
            server,
            state,
            peer,
            server_socket,
            conn,
            client_socket,
            registry,
            globals: Vec::new(),
            error: None,
            opened: 0,
        };
        for event in session.pump() {
            let Event::Wayland(WaylandEvent::WlRegistry(_, global)) = event else {
                panic!("unexpected event {event:?}");
            };
            let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = global
            else {
                panic!("unexpected event {global:?}");
            };
            session.globals.push((name, interface, version));
        }
        // The compositor starts with one workspace; the tests have four,
        // as the interface would ask for.
        for _ in 1..4 {
            session.state.wm.add_workspace();
        }
        session
    }

    /// Carries bytes in both directions until both sides are idle, drawing
    /// a frame whenever the compositor would. Returns the events the client
    /// received.
    pub fn pump(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        loop {
            let mut progress = false;
            self.conn.flush(&self.client_socket).unwrap();
            while read(|| self.peer.recv(&self.server_socket)) {
                self.server.dispatch(&self.peer, &mut self.state);
                progress = true;
            }
            self.state.render();
            self.peer.flush(&self.server_socket).unwrap();
            while read(|| self.conn.recv(&self.client_socket)) {
                progress = true;
                while self.error.is_none() {
                    match self.conn.next_event() {
                        Ok(Some(raw)) => events.push(decode(&raw)),
                        Ok(None) => break,
                        Err(error) => self.error = Some(error),
                    }
                }
            }
            let pending = self.conn.pending_output() + self.peer.pending_output();
            if !progress && pending == 0 {
                return events;
            }
        }
    }

    pub fn bind<T: ProxyType>(&self, version: u32) -> T {
        let wanted = T::interface().name;
        let global = self.globals.iter().find(|global| global.1 == wanted);
        let (name, ..) = global.unwrap_or_else(|| panic!("no global {wanted}"));
        self.registry.bind(*name, version)
    }

    /// The protocol error the client was sent, as (object id, code).
    pub fn protocol_error(&self) -> Option<(u32, u32)> {
        match &self.error {
            Some(ConnectionError::Protocol(error)) => Some((error.object_id, error.code)),
            _ => None,
        }
    }

    /// A buffer of the given size and format in memory of its own.
    pub fn buffer(&self, width: i32, height: i32, format: Format) -> WlBuffer {
        let shm: WlShm = self.bind(1);
        let size = width * height * 4;
        let fd = memfd_create("test-buffer", MemfdFlags::CLOEXEC).unwrap();
        let file = File::from(fd);
        file.set_len(size as u64).unwrap();
        let pool = shm.create_pool(file.as_fd(), size);
        let buffer = pool.create_buffer(0, width, height, width * 4, format);
        pool.destroy();
        buffer
    }

    /// Attaches a buffer of the given size and commits.
    pub fn draw(&self, surface: &WlSurface, width: i32, height: i32) {
        let buffer = self.buffer(width, height, Format::Argb8888);
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        buffer.destroy();
    }

    /// Opens a window the way a client does: an empty commit, then content
    /// once the first configure arrives.
    pub fn open_window(&mut self, width: i32, height: i32) -> Window {
        self.open_window_at(5, width, height)
    }

    /// Opens a window through this version of `xdg_wm_base`.
    pub fn open_window_at(&mut self, version: u32, width: i32, height: i32) -> Window {
        let compositor: WlCompositor = self.bind(6);
        let wm_base: XdgWmBase = self.bind(version);
        let surface = compositor.create_surface();
        let xdg_surface = wm_base.get_xdg_surface(&surface);
        let toplevel = xdg_surface.get_toplevel();
        surface.commit();
        let window = Window {
            surface,
            xdg_surface,
            toplevel,
        };
        let events = self.pump();
        let serial = last_configure(&events).expect("an initial configure");
        window.xdg_surface.ack_configure(serial);
        self.draw(&window.surface, width, height);
        self.pump();
        // The tests reckon from the top left of the screen a window opens
        // on, each window a step down and to the right of the one opened
        // before it, so that is where it is put, and what is under the
        // pointer is heard of as it is then.
        let id = oriel::wm::WindowId(self.state.next_window - 1);
        let usable = self.state.wm.screen_of(id).usable;
        let step = 32 * self.opened;
        let at = oriel::geometry::Point::new(usable.x + step, usable.y + step);
        self.state.wm.move_to(id, at);
        self.state.update_pointer_focus(0);
        self.pump();
        self.opened += 1;
        window
    }

    /// The frames of the mapped windows, front to back.
    pub fn frames(&self) -> Vec<Rect> {
        self.state
            .wm
            .visible()
            .rev()
            .map(|window| window.rect)
            .collect()
    }
}

pub fn read(mut recv: impl FnMut() -> std::io::Result<usize>) -> bool {
    match recv() {
        Ok(read) => read > 0,
        Err(err) if err.kind() == ErrorKind::WouldBlock => false,
        Err(err) => panic!("read failed: {err}"),
    }
}

pub fn decode(raw: &wire::RawEvent) -> Event {
    if let Some(event) = WaylandEvent::decode(raw).unwrap() {
        return Event::Wayland(event);
    }
    if let Some(event) = XdgEvent::decode(raw).unwrap() {
        return Event::Xdg(event);
    }
    if let Some(event) = TextEvent::decode(raw).unwrap() {
        return Event::Text(event);
    }
    if let Some(event) = MethodEvent::decode(raw).unwrap() {
        return Event::Method(event);
    }
    if let Some(event) = CaptureEvent::decode(raw).unwrap() {
        return Event::Capture(event);
    }
    if let Some(event) = ToplevelEvent::decode(raw).unwrap() {
        return Event::Toplevel(event);
    }
    if let Some(event) = OutputEvent::decode(raw).unwrap() {
        return Event::Output(event);
    }
    if let Some(event) = ColorEvent::decode(raw).unwrap() {
        return Event::Color(event);
    }
    if let Some(event) = RepresentationEvent::decode(raw).unwrap() {
        return Event::Representation(event);
    }
    if let Some(event) = EffectEvent::decode(raw).unwrap() {
        return Event::Effect(event);
    }
    if let Some(event) = LayerEvent::decode(raw).unwrap() {
        return Event::Layer(event);
    }
    if let Some(event) = LockEvent::decode(raw).unwrap() {
        return Event::Lock(event);
    }
    if let Some(event) = IdleEvent::decode(raw).unwrap() {
        return Event::Idle(event);
    }
    if let Some(event) = ManagedEvent::decode(raw).unwrap() {
        return Event::Managed(event);
    }
    if let Some(event) = WorkspaceEvent::decode(raw).unwrap() {
        return Event::Workspace(event);
    }
    if let Some(event) = ActivationEvent::decode(raw).unwrap() {
        return Event::Activation(event);
    }
    if let Some(event) = PrimaryEvent::decode(raw).unwrap() {
        return Event::Primary(event);
    }
    if let Some(event) = ControlEvent::decode(raw).unwrap() {
        return Event::Control(event);
    }
    if let Some(event) = FractionalEvent::decode(raw).unwrap() {
        return Event::Fractional(event);
    }
    if let Some(event) = InhibitEvent::decode(raw).unwrap() {
        return Event::Inhibit(event);
    }
    if let Some(event) = RelativeEvent::decode(raw).unwrap() {
        return Event::Relative(event);
    }
    if let Some(event) = ConstraintEvent::decode(raw).unwrap() {
        return Event::Constraint(event);
    }
    if let Some(event) = GestureEvent::decode(raw).unwrap() {
        return Event::Gesture(event);
    }
    if let Some(event) = ExportEvent::decode(raw).unwrap() {
        return Event::Export(event);
    }
    if let Some(event) = ForeignV1Event::decode(raw).unwrap() {
        return Event::ForeignV1(event);
    }
    if let Some(event) = ForeignEvent::decode(raw).unwrap() {
        return Event::Foreign(event);
    }
    if let Some(event) = GammaEvent::decode(raw).unwrap() {
        return Event::Gamma(event);
    }
    if let Some(event) = DecorationEvent::decode(raw).unwrap() {
        return Event::Decoration(event);
    }
    if let Some(event) = IconEvent::decode(raw).unwrap() {
        return Event::Icon(event);
    }
    if let Some(event) = TabletEvent::decode(raw).unwrap() {
        return Event::Tablet(event);
    }
    Event::Presentation(
        PresentationEvent::decode(raw)
            .unwrap()
            .expect("a known interface"),
    )
}

/// The serial of the last `xdg_surface.configure` among some events.
pub fn last_configure(events: &[Event]) -> Option<u32> {
    let serial = |event: &Event| match event {
        Event::Xdg(XdgEvent::XdgSurface(_, xdg_surface::Event::Configure { serial })) => {
            Some(*serial)
        }
        _ => None,
    };
    events.iter().filter_map(serial).next_back()
}

/// The size and states of the last `xdg_toplevel.configure` among some
/// events.
pub fn last_toplevel_configure(events: &[Event]) -> Option<(i32, i32, Vec<u32>)> {
    let configure = |event: &Event| match event {
        Event::Xdg(XdgEvent::XdgToplevel(
            _,
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            },
        )) => {
            let states = states.chunks_exact(4);
            let states = states.map(|state| u32::from_ne_bytes(state.try_into().unwrap()));
            Some((*width, *height, states.collect()))
        }
        _ => None,
    };
    events.iter().filter_map(configure).next_back()
}

pub const MAXIMIZED: u32 = 1;

pub const TILED_LEFT: u32 = 5;

pub const ACTIVATED: u32 = 4;

/// The keys a keyboard of the test client was sent.
pub fn keys(events: &[Event]) -> Vec<(u32, KeyState)> {
    let key = |event: &Event| match event {
        Event::Wayland(WaylandEvent::WlKeyboard(_, wl_keyboard::Event::Key { key, state, .. })) => {
            Some((*key, *state))
        }
        _ => None,
    };
    events.iter().filter_map(key).collect()
}

/// A keymap with a layout, in a file as a client hands one over; that
/// of the environment for "".
pub fn keymap_file(layout: &str) -> (OwnedFd, u32) {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let flags = xkb::KEYMAP_COMPILE_NO_FLAGS;
    let keymap = xkb::Keymap::new_from_names(&context, "", "", layout, "", None, flags);
    let mut text = keymap.unwrap().get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
    text.push('\0');
    let mut file = File::from(memfd_create("test-keymap", MemfdFlags::CLOEXEC).unwrap());
    file.write_all(text.as_bytes()).unwrap();
    (file.into(), text.len() as u32)
}

/// What the first layout of a keymap in a file is called.
pub fn keymap_layout(fd: OwnedFd, size: u32) -> String {
    let mut text = vec![0; size as usize];
    File::from(fd).read_exact_at(&mut text, 0).unwrap();
    text.retain(|&byte| byte != 0);
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let (format, flags) = (xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS);
    let text = String::from_utf8(text).unwrap();
    let keymap = xkb::Keymap::new_from_string(&context, text, format, flags).unwrap();
    keymap.layout_get_name(0).to_string()
}

/// Presses a key and lets go of it.
pub fn tap(session: &mut Session, code: u32) {
    session.state.keyboard_key(0, code, true);
    session.state.keyboard_key(0, code, false);
}

/// What a request on the compositor's own socket comes to: what its
/// answer has under `ok`, or under `err`. What is done over time is done
/// at once.
pub fn ask(
    state: &mut State,
    request: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    let mut context = oriel::ipc::Context::default();
    let answer = oriel::ipc::answer(state, &request.to_string(), &mut context);
    for (_, later) in context.later.drain(..) {
        later(state);
    }
    let mut answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
    match answer.get("err") {
        Some(err) => Err(err.clone()),
        None => Ok(answer["ok"].take()),
    }
}

/// What those that listen on the compositor's own socket were told
/// since it was last looked at, after a round.
pub fn heard(session: &mut Session, queue: &oriel::ipc::Queue) -> Vec<serde_json::Value> {
    session.pump();
    let mut told = Vec::new();
    while let Some(events) = queue.pop() {
        let lines = events
            .lines()
            .map(|line| serde_json::from_str(line).unwrap());
        told.extend(lines);
    }
    told
}

/// Another output, of a size and a scale of its own, which the client
/// binds as it hears of it. It goes to the right of the first.
pub fn second_output(session: &mut Session, scale: i32) -> (OutputId, WlOutput) {
    let size = oriel::geometry::Size::new(1920, 1080);
    let head = Head::of(HEADLESS_OUTPUT, 2, size, Scale::whole(scale));
    let id = head.id;
    session.state.add_output(head);
    let mut bound = None;
    for event in session.pump() {
        if let Event::Wayland(WaylandEvent::WlRegistry(
            _,
            wl_registry::Event::Global {
                name, interface, ..
            },
        )) = event
            && interface == "wl_output"
        {
            bound = Some(session.registry.bind(name, 4));
        }
    }
    (id, bound.expect("a new output is a new global"))
}

/// What the tests ask of the state that it has no question for. This is
/// the one place among them that knows where the state keeps what; the
/// parts of it that are asked through questions of their own, like the
/// window manager, are reached as they are.
pub trait Inside {
    /// The surfaces there are, in the order they were made.
    fn surfaces(&self) -> impl Iterator<Item = &Surface>;
    /// Which of the surfaces ever made one is: the first is 1.
    fn uid(&self, surface: &protocols::wayland::WlSurface) -> u64;
    fn toplevels(&self) -> impl Iterator<Item = &Toplevel>;
    fn toplevels_mut(&mut self) -> impl Iterator<Item = &mut Toplevel>;
    fn regions_are_gone(&self) -> bool;
    fn windows_are_gone(&self) -> bool;
    fn output_count(&self) -> usize;
    fn grab(&self) -> Grab;
    fn cursor(&self) -> Cursor;
    /// Where the pointer is.
    fn pointer(&self) -> (f64, f64);
    /// How many buttons are down.
    fn buttons(&self) -> u32;
    fn keyboard_focus(&self) -> Option<&protocols::wayland::WlSurface>;
    fn layer_focus(&self) -> Option<&protocols::wlr_layer_shell_v1::ZwlrLayerSurfaceV1>;
    /// Makes Alt the main modifier, or Super.
    fn main_is_alt(&mut self, alt: bool);
    fn menu(&self) -> Option<&Menu>;
    fn snap(&self) -> Option<&Preview>;
    fn theme(&self) -> &Theme;
    fn chosen(&self) -> &Chosen;
}

impl Inside for State {
    fn surfaces(&self) -> impl Iterator<Item = &Surface> {
        let mut surfaces: Vec<&Surface> = self.surfaces.values().collect();
        surfaces.sort_by_key(|surface| surface.uid);
        surfaces.into_iter()
    }

    fn uid(&self, surface: &protocols::wayland::WlSurface) -> u64 {
        self.surfaces[surface].uid
    }

    fn toplevels(&self) -> impl Iterator<Item = &Toplevel> {
        self.toplevels.values()
    }

    fn toplevels_mut(&mut self) -> impl Iterator<Item = &mut Toplevel> {
        self.toplevels.values_mut()
    }

    fn regions_are_gone(&self) -> bool {
        self.regions.is_empty()
    }

    fn windows_are_gone(&self) -> bool {
        self.windows.is_empty()
    }

    fn output_count(&self) -> usize {
        self.outputs.len()
    }

    fn grab(&self) -> Grab {
        self.seat.grab
    }

    fn cursor(&self) -> Cursor {
        self.seat.cursor.clone()
    }

    fn pointer(&self) -> (f64, f64) {
        self.seat.position
    }

    fn buttons(&self) -> u32 {
        self.seat.buttons
    }

    fn keyboard_focus(&self) -> Option<&protocols::wayland::WlSurface> {
        self.seat.keyboard_focus.as_ref()
    }

    fn layer_focus(&self) -> Option<&protocols::wlr_layer_shell_v1::ZwlrLayerSurfaceV1> {
        self.seat.layer_focus.as_ref()
    }

    fn main_is_alt(&mut self, alt: bool) {
        self.seat.alt_is_main = alt;
    }

    fn menu(&self) -> Option<&Menu> {
        self.menu.as_ref()
    }

    fn snap(&self) -> Option<&Preview> {
        self.snap.as_ref()
    }

    fn theme(&self) -> &Theme {
        &self.theme
    }

    fn chosen(&self) -> &Chosen {
        &self.chosen
    }
}

/// Fingers swiping on a touchpad that moved by so much, before and
/// after anything sped it up.
pub fn swiped(dx: f64, dy: f64) -> oriel::backend::Gesture {
    oriel::backend::Gesture::Update(oriel::backend::GestureMotion {
        moved: (dx, dy),
        unaccelerated: (dx, dy),
        scale: 1.0,
        rotation: 0.0,
    })
}
