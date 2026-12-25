//! Everything the compositor knows, and how a frame comes about.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use protocols::color_representation_v1::WpColorRepresentationSurfaceV1;
use protocols::commit_timing_v1::WpCommitTimerV1;
use protocols::cursor_shape_v1::WpCursorShapeDeviceV1;
use protocols::ext_background_effect_v1::ExtBackgroundEffectSurfaceV1;
use protocols::ext_idle_notify_v1::ExtIdleNotificationV1;
use protocols::ext_session_lock_v1::ExtSessionLockSurfaceV1;
use protocols::fifo_v1::WpFifoV1;
use protocols::idle_inhibit_v1::ZwpIdleInhibitorV1;
use protocols::keyboard_shortcuts_inhibit_v1::ZwpKeyboardShortcutsInhibitorV1;
use protocols::tearing_control_v1::WpTearingControlV1;
use protocols::text_input_v3::ZwpTextInputV3;
use protocols::viewporter::WpViewport;
use protocols::virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use protocols::wayland::wl_output::Transform;
use protocols::wayland::{WlBuffer, WlRegion, WlShmPool, WlSubsurface, WlSurface};
use protocols::wlr_gamma_control_v1::ZwlrGammaControlV1;
use protocols::wlr_layer_shell_v1::ZwlrLayerSurfaceV1;
use protocols::xdg_decoration::ZxdgToplevelDecorationV1;
use protocols::xdg_shell::{XdgPopup, XdgPositioner, XdgSurface, XdgToplevel, XdgWmBase};
use protocols::xdg_toplevel_icon_v1::XdgToplevelIconV1;
use wire::{ClientId, ObjectMap, Server};

use crate::apps::Apps;
use crate::backend::{self, Backend, BackendEvent, Frame, Head};
use crate::config::Config;
use crate::decoration::Part;
use crate::effect::{self, Chosen, EffectId};
use crate::geometry::{Point, Rect, Scale, Size};
use crate::icons::Icons;
use crate::input::Seat;
use crate::input::keyboard::Keyboard;
use crate::input::tablet::Tablets;
use crate::ipc::Ipc;
use crate::lock::LockState;
use crate::protocol::color_management::ColorManagement;
use crate::protocol::compositor::{Region, Surface};
use crate::protocol::cursor_shape::CursorDevice;
use crate::protocol::data_control::ControlState;
use crate::protocol::data_device::DataState;
use crate::protocol::dmabuf::DmabufState;
use crate::protocol::drm_syncobj::Syncobjs;
use crate::protocol::foreign_toplevel::ForeignToplevels;
use crate::protocol::image_capture::CaptureState;
use crate::protocol::input_method::InputMethod;
use crate::protocol::layer_shell::LayerSurface;
use crate::protocol::output::{Output, OutputId};
use crate::protocol::ping::Ping;
use crate::protocol::pointer_constraints::Constraint;
use crate::protocol::primary_selection::PrimaryState;
use crate::protocol::security_context::SecurityContexts;
use crate::protocol::selection::Selections;
use crate::protocol::session_lock::LockSurface;
use crate::protocol::shm::{Buffer, Pool};
use crate::protocol::text_input::TextInput;
use crate::protocol::toplevel_drag::ToplevelDrags;
use crate::protocol::toplevel_export::ExportState;
use crate::protocol::toplevel_icon::ToplevelIcon;
use crate::protocol::toplevel_management::ToplevelManagement;
use crate::protocol::workspace::Workspaces;
use crate::protocol::xdg_activation::Activation;
use crate::protocol::xdg_dialog::Dialogs;
use crate::protocol::xdg_foreign::Foreign;
use crate::protocol::xdg_popup::{Popup, Positioner};
use crate::protocol::xdg_shell::{Toplevel, XdgSurfaceData};
use crate::protocol::{self, idle_notify::IdleNote};
use crate::render::damage::{self, DamageTracker};
use crate::render::{Element, Mixer, Renderer, Signal};
use crate::scene::Scene;
use crate::scene::animation::Animations;
use crate::scene::coming::Effects;
use crate::scene::cursor::Cursors;
use crate::scene::hint::Hints;
use crate::scene::label::Labels;
use crate::scene::menu::Menu;
use crate::scene::overview::Overviews;
use crate::scene::picture::Pictures;
use crate::scene::snap::Preview;
use crate::scene::tooltip::Tooltips;
use crate::scene::transition::Clock;
use crate::scene::turn::{Backdrops, Turns};
use crate::settings::{Hdr, Settings};
use crate::shortcuts::{Shortcut, UserKeys};
use crate::theme::Theme;
use crate::wm::{WindowId, Wm};

pub const DEFAULT_SIZE: Size = Size::new(1280, 800);

/// All compositor state. Owned by the main task and handed to every request
/// handler as `&mut self`.
pub struct State {
    pub server: Server<State>,
    pub start: Instant,
    /// What the user has decided about how it looks and behaves.
    pub config: Config,
    /// What is decided for each output, which changes while it runs.
    pub settings: Settings,
    /// The colours of what is drawn here, as they were last told.
    pub theme: Theme,
    /// What the words of what is drawn here are in the user's language,
    /// each by its English, as they were last told ([`crate::words`]).
    pub words: HashMap<String, String>,

    pub surfaces: ObjectMap<WlSurface, Surface>,
    pub regions: ObjectMap<WlRegion, Region>,
    /// Each subsurface object with the surface it turns into a subsurface.
    pub subsurfaces: ObjectMap<WlSubsurface, WlSurface>,
    pub pools: ObjectMap<WlShmPool, Rc<Pool>>,
    pub buffers: ObjectMap<WlBuffer, Buffer>,
    /// The outputs there are, the primary one first. Never none.
    pub outputs: Vec<Output>,
    /// Each output that went, by what is decided for it is kept under,
    /// with where it came among the others, for it to come there again
    /// when it is plugged in again, as another, and the windows that had
    /// to leave it to go back to it.
    pub gone_outputs: HashMap<String, (OutputId, u32)>,

    pub xdg_surfaces: ObjectMap<XdgSurface, XdgSurfaceData>,
    pub toplevels: ObjectMap<XdgToplevel, Toplevel>,
    pub popups: ObjectMap<XdgPopup, Popup>,
    /// Popups in the order they were created, which is back to front.
    pub popup_order: Vec<XdgPopup>,
    pub positioners: ObjectMap<XdgPositioner, Positioner>,
    /// The parts of the desktop that clients put into the layers of the
    /// outputs: bars, docks and the like.
    pub layers: ObjectMap<ZwlrLayerSurfaceV1, LayerSurface>,
    /// Those in the order they were created, which within a layer is
    /// back to front.
    pub layer_order: Vec<ZwlrLayerSurfaceV1>,
    pub text_inputs: ObjectMap<ZwpTextInputV3, TextInput>,
    /// The program that composes text, when one has asked to be it.
    pub input_method: Option<InputMethod>,
    /// What is known of whether each program with windows answers, by
    /// the `xdg_wm_base` it is asked through.
    pub pings: ObjectMap<XdgWmBase, Ping>,
    /// The process behind each connection, where that is known.
    pub pids: HashMap<ClientId, i32>,
    /// The sandboxes that programs are shut in, and which connections
    /// came out of one.
    pub security: SecurityContexts,
    pub decorations: ObjectMap<ZxdgToplevelDecorationV1, XdgToplevel>,
    /// The keyboards programs press keys on, each with what its keys
    /// mean once it has said.
    pub virtual_keyboards: ObjectMap<ZwpVirtualKeyboardV1, Option<Keyboard>>,
    /// Each object that sets the cursor by its shape, with the pointer
    /// it does that for.
    pub cursor_shapes: ObjectMap<WpCursorShapeDeviceV1, CursorDevice>,
    /// Each icon a window may be given, as it is being made.
    pub toplevel_icons: ObjectMap<XdgToplevelIconV1, ToplevelIcon>,
    /// Each viewport with the surface it is of.
    pub viewports: ObjectMap<WpViewport, WlSurface>,
    /// The surface each of these says of how its buffers are read.
    pub representations: ObjectMap<WpColorRepresentationSurfaceV1, WlSurface>,
    /// The surface each of these says of where what is behind it is
    /// blurred.
    pub background_effects: ObjectMap<ExtBackgroundEffectSurfaceV1, WlSurface>,
    /// The surface each of these says of whether what it shows may tear.
    pub tearing_controls: ObjectMap<WpTearingControlV1, WlSurface>,
    /// The surface each of these says of which of its commits wait for
    /// a refresh, and which for a time.
    pub fifos: ObjectMap<WpFifoV1, WlSurface>,
    pub commit_timers: ObjectMap<WpCommitTimerV1, WlSurface>,
    /// Each object that has the gamma table of an output, with that
    /// output: one for an output at most.
    pub gamma_controls: ObjectMap<ZwlrGammaControlV1, OutputId>,
    /// What programs asked to be told to do by a key.
    pub shortcuts: Vec<Shortcut>,
    /// The keys the user chose for some of them, as the interface says.
    pub(crate) chosen_keys: UserKeys,
    /// Those that keep the screen from locking and going dark by itself,
    /// each with the surface it does that for while it is to be seen.
    pub inhibitors: ObjectMap<ZwpIdleInhibitorV1, WlSurface>,
    /// Each object a client asked for the compositor's shortcuts
    /// through, with the surface that has them while it has the
    /// keyboard.
    pub shortcut_inhibitors: ObjectMap<ZwpKeyboardShortcutsInhibitorV1, WlSurface>,
    /// Those that wait to hear that the user has done nothing for a
    /// while.
    pub idle_notes: ObjectMap<ExtIdleNotificationV1, IdleNote>,
    /// Those that have what is on the output copied into their buffers.
    pub capture: CaptureState,
    pub export: ExportState,
    /// Those that are told which windows there are.
    pub foreign: ForeignToplevels,
    /// Those that are told what state the windows are in too, and can
    /// change it.
    pub managed: ToplevelManagement,
    /// Those that are told which workspaces there are and which show.
    pub workspaces: Workspaces,
    /// Those that are told what happens on the compositor's own socket.
    pub ipc: Ipc,

    /// The mapped windows.
    pub windows: HashMap<WindowId, XdgToplevel>,
    pub next_window: u64,
    /// Where the last window of each program (by app id) stood when it
    /// went away, and how large it was, in its normal state, for its next
    /// one to stand there too: a program closed to its tray icon and opened
    /// again comes back where it was, and one that opens maximized goes
    /// back to that size when it stops being so.
    pub placements: HashMap<String, Rect>,
    pub wm: Wm,
    /// The window that is shown as active, which follows the focus.
    pub active_window: Option<WindowId>,
    pub seat: Seat,
    /// The drawing tablets, their tools and their pads.
    pub tablets: Tablets,
    /// The drags that are to carry a window.
    pub toplevel_drags: ToplevelDrags,
    /// What clients keep the pointer in place or within a part of a
    /// surface by, of which one holds at a time at most.
    pub constraints: Vec<Constraint>,
    pub data: DataState,
    /// What the clipboard and the primary selection hold.
    pub selections: Selections,
    pub primary: PrimaryState,
    /// Those that follow the two and set them without having the focus.
    pub control: ControlState,
    /// What programs hand the focus on to one another by.
    pub activation: Activation,
    /// Windows exported for other programs to put theirs under.
    pub xdg_foreign: Foreign,
    /// Which windows are dialogs, and the one that blinks.
    pub dialogs: Dialogs,

    pub renderer: Option<Renderer>,
    /// Present when the renderer can import dmabufs.
    pub dmabuf: Option<DmabufState>,
    /// The timelines clients synchronise their buffers by.
    pub syncobjs: Syncobjs,
    pub backend: Backend,
    /// The pictures of the cursor, by its shapes.
    pub cursors: Cursors,
    /// What clients said and were told of what colours mean.
    pub color: ColorManagement,
    /// The text the compositor draws itself, as textures.
    pub labels: Labels,
    /// The icons of applications, as textures.
    pub pictures: Pictures,
    /// The time of the frame being drawn, and how long windows glide.
    pub clock: Clock,
    /// The windows that are on their way to a new place and size.
    pub animations: Animations,
    /// What comes and goes in which effect, as it was last told.
    pub chosen: Chosen,
    /// The windows that are in the middle of coming or going.
    pub effects: Effects,
    /// The screens that are turning to another workspace.
    pub turns: Turns,
    /// What is behind the cards of the screens that are drawn back.
    pub backdrops: Backdrops,
    /// The wallpaper moves, as the interface or whoever shows one says
    /// (`live-wallpaper` on the compositor's own socket): what is behind
    /// the cards of a screen that is drawn back is then blurred again
    /// ten times a second, where otherwise it is blurred once.
    pub live_wallpaper: bool,
    /// The screens that show the overview, or are on their way to it
    /// or back.
    pub overviews: Overviews,
    /// Where the window being dragged lands, while it is against an edge.
    pub snap: Option<Preview>,
    /// The menu that is open, which has the pointer and the keyboard.
    pub menu: Option<Menu>,
    /// What there is to say about what the pointer rests on.
    pub tooltips: Tooltips,
    /// Which surfaces show where they changed, and what of that shows.
    pub hints: Hints,
    /// The button of a title bar the pointer is over, which some looks
    /// light up.
    pub over_button: Option<(WindowId, Part)>,

    /// The applications of the system, for the task switcher. None
    /// until they are read.
    pub apps: Apps,
    /// The pictures of those applications, by their numbers.
    pub icons: Icons,

    /// The lock, and the screen going dark.
    pub lock: LockState,
    /// What the program that locks the session shows, on each output.
    pub lock_surfaces: ObjectMap<ExtSessionLockSurfaceV1, LockSurface>,

    /// Counts the surfaces ever created.
    pub next_surface: u64,
    /// Cleared to make the main loop exit.
    pub running: bool,
}

impl State {
    /// A state without a renderer or a backend: nothing is drawn, and frame
    /// callbacks fire as soon as [`State::render`] is called.
    pub fn new(server: &Server<State>) -> Self {
        let head = Head::of(backend::HEADLESS_OUTPUT, 1, DEFAULT_SIZE, Scale::ONE);
        let (config, settings) = (Config::default(), Settings::default());
        Self::with_config(server, None, Backend::None, vec![head], config, settings)
    }

    /// `heads` are the outputs there are to begin with, as the backend
    /// tells of them, of which there has to be one. They get the numbers
    /// the window manager knows its screens by.
    pub fn with_config(
        server: &Server<State>,
        renderer: Option<Renderer>,
        backend: Backend,
        heads: Vec<Head>,
        config: Config,
        settings: Settings,
    ) -> Self {
        let mut backend = backend;
        backend.set_pointers(settings.pointers());
        let names = settings.keyboard(None).cloned().unwrap_or_default();
        let keyboard = Keyboard::from_names(&names)
            .inspect_err(|err| tracing::warn!("the layouts of the keyboards: {err}"))
            .or_else(|_| Keyboard::from_environment())
            .expect("the default keymap compiles");
        let dmabuf = renderer.as_ref().and_then(DmabufState::new);
        let syncobjs = Syncobjs::new(renderer.as_ref());
        protocol::advertise(server, dmabuf.is_some(), syncobjs.supported());
        let chosen = Chosen::default();
        let mut heads = heads.into_iter();
        let first = heads.next().expect("a backend has an output");
        let mut state = Self {
            server: server.clone(),
            start: Instant::now(),
            surfaces: ObjectMap::new(),
            regions: ObjectMap::new(),
            subsurfaces: ObjectMap::new(),
            pools: ObjectMap::new(),
            buffers: ObjectMap::new(),
            outputs: Vec::new(),
            gone_outputs: HashMap::new(),
            xdg_surfaces: ObjectMap::new(),
            toplevels: ObjectMap::new(),
            popups: ObjectMap::new(),
            popup_order: Vec::new(),
            positioners: ObjectMap::new(),
            layers: ObjectMap::new(),
            layer_order: Vec::new(),
            text_inputs: ObjectMap::new(),
            input_method: None,
            lock: LockState::default(),
            lock_surfaces: ObjectMap::new(),
            pings: ObjectMap::new(),
            pids: HashMap::new(),
            security: SecurityContexts::default(),
            capture: CaptureState::default(),
            export: ExportState::default(),
            foreign: ForeignToplevels::default(),
            managed: ToplevelManagement::default(),
            workspaces: Workspaces::default(),
            ipc: Ipc::default(),
            windows: HashMap::new(),
            next_window: 1,
            placements: HashMap::new(),
            wm: Wm::new(first.id, Rect::from_parts(Point::default(), first.size), 1),
            active_window: None,
            seat: Seat::new(keyboard, names),
            tablets: Tablets::default(),
            toplevel_drags: ObjectMap::new(),
            constraints: Vec::new(),
            data: DataState::default(),
            selections: Selections::default(),
            primary: PrimaryState::default(),
            control: ControlState::default(),
            activation: Activation::default(),
            xdg_foreign: Foreign::default(),
            dialogs: Dialogs::default(),
            renderer,
            dmabuf,
            syncobjs,
            backend,
            cursors: Cursors::new(config.cursor.clone()),
            color: ColorManagement::default(),
            labels: Labels::default(),
            pictures: Pictures::default(),
            clock: Clock::new(chosen.duration()),
            animations: Animations::default(),
            chosen,
            effects: Effects::default(),
            turns: Turns::default(),
            backdrops: Backdrops::default(),
            live_wallpaper: false,
            overviews: Overviews::default(),
            snap: None,
            menu: None,
            tooltips: Tooltips::default(),
            hints: Hints::default(),
            over_button: None,
            decorations: ObjectMap::new(),
            virtual_keyboards: ObjectMap::new(),
            cursor_shapes: ObjectMap::new(),
            toplevel_icons: ObjectMap::new(),
            viewports: ObjectMap::new(),
            representations: ObjectMap::new(),
            background_effects: ObjectMap::new(),
            tearing_controls: ObjectMap::new(),
            fifos: ObjectMap::new(),
            commit_timers: ObjectMap::new(),
            gamma_controls: ObjectMap::new(),
            shortcuts: Vec::new(),
            chosen_keys: UserKeys::new(),
            inhibitors: ObjectMap::new(),
            shortcut_inhibitors: ObjectMap::new(),
            idle_notes: ObjectMap::new(),
            apps: Apps::default(),
            icons: Icons::default(),
            next_surface: 0,
            running: true,
            config,
            settings,
            theme: Theme::dark(),
            words: HashMap::new(),
        };
        state.compile_effects();
        let first = state.new_output(first);
        let id = first.id;
        state.outputs.push(first);
        state.settle_output(id);
        for head in heads {
            state.add_output(head);
        }
        state.arrange_outputs();
        state
    }

    /// Has the renderer make what it takes to draw in each effect there
    /// is. One whose shader is not right is said so of: what would come
    /// or go in it is drawn as if it were in none.
    fn compile_effects(&mut self) {
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        for (at, known) in effect::BUILTIN.iter().enumerate() {
            if let Err(err) = renderer.compile_effect(EffectId(at as u16), known.shader) {
                tracing::error!("the effect `{}` cannot be used: {err}", known.name);
            }
        }
    }

    /// The colour behind the windows.
    pub fn background(&self) -> [f32; 3] {
        let [red, green, blue, _] = self.theme.background.alpha(1.0);
        [red, green, blue]
    }

    /// Milliseconds since startup, the clock of input events and frame
    /// callbacks.
    pub fn time_ms(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    /// When the state wants to be looked at again although nothing has
    /// happened by then: when a tooltip is due, a program has taken too
    /// long to answer, the user has done nothing for long enough, a
    /// dialog blinks, or a window carried over the overview is to turn
    /// its row.
    pub fn deadline(&self) -> Option<Instant> {
        let deadlines = [
            self.tip_deadline(),
            self.ping_deadline(),
            self.idle_deadline(),
            self.outputs_deadline(),
            self.blink_deadline(),
            self.timing_deadline(),
            self.overview_deadline(),
            self.glass_deadline(),
        ];
        deadlines.into_iter().flatten().min()
    }

    /// When what changed behind glass shows blurred, where that waits
    /// for the picture there is to be old enough: nothing is done then
    /// but to draw.
    fn glass_deadline(&self) -> Option<Instant> {
        let now = Instant::now();
        let due = |output: &Output| output.glass.deadline(now);
        self.outputs.iter().filter_map(due).min()
    }

    /// The time has come to that, or past it.
    pub fn wake(&mut self, now: Instant) {
        self.wake_tip(now);
        self.wake_pings(now);
        self.wake_idle(now);
        self.wake_outputs(now);
        self.wake_blink(now);
        self.wake_overview(now);
    }

    /// Draws a frame for each output on which something may have changed
    /// and whose backend can take one. Only the parts of an output that
    /// look different are drawn again, and when none do, nothing is
    /// drawn at all.
    pub fn render(&mut self) {
        self.settle();
        // Once a round, whatever changed in it: those that follow the
        // windows and the workspaces hear what is different now.
        self.sync_foreign();
        self.sync_toplevels();
        self.sync_workspaces();
        self.sync_ipc();
        self.sync_leds();
        #[cfg(debug_assertions)]
        if let Err(broken) = self.invariants() {
            panic!("{broken}");
        }
        // What is ready by the frame about to be drawn is in it.
        self.latch();
        self.sync_popups();
        // Windows also move, open and close without a commit.
        self.sync_pointer();
        // Nobody says that something looks different now: every output
        // whose backend can take a frame is looked at, and what it is to
        // show is held against what it shows.
        let due = |output: &&Output| self.backend.ready(output.id);
        let due: Vec<OutputId> = self.outputs.iter().filter(due).map(|o| o.id).collect();
        if self.screen_dark() {
            // A dark output may take no frames to find that out by.
            self.sync_suspended(&Vec::new());
        }
        if due.is_empty() {
            return;
        }
        self.prepare_scene();
        let scene = self.build_scene(true);
        self.update_surface_outputs(&scene);
        self.sync_suspended(&scene);
        for id in due {
            self.render_output(id, &scene);
        }
        // What waited for those frames, or is out of sight now, need not
        // wait any more.
        self.latch();
    }

    /// Whether an output is to show something else than was last drawn
    /// on it.
    fn frame_due(&mut self) -> bool {
        self.prepare_scene();
        let scene = self.build_scene(true);
        self.outputs.iter().any(|output| {
            let (elements, _) = self.output_frame(&scene, output.id);
            output.tracker.fresh() || !output.tracker.diff(&elements).is_empty()
        })
    }

    /// What of a scene is on an output, as that output sees it: from its
    /// own top left corner. With it the surfaces that are due their
    /// frame callbacks along with a frame of this output, which each
    /// surface is with one output only: the one most of it is on.
    pub(crate) fn output_frame(
        &self,
        scene: &Scene,
        id: OutputId,
    ) -> (Vec<Element>, Vec<WlSurface>) {
        let Some(output) = self.output(id) else {
            return (Vec::new(), Vec::new());
        };
        let all = output.rect();
        let (mut elements, mut shown) = (Vec::new(), Vec::new());
        for (element, surface) in scene {
            let Some(part) = element.reach().intersect(all) else {
                continue;
            };
            let mut seen = element.clone().moved(-all.x, -all.y);
            if part != element.reach() {
                // What reaches past the output is on another as well,
                // which may draw it at another time: which parts of it
                // changed since this one drew it, nobody keeps.
                seen.damage.clear();
            }
            elements.push(seen);
            if self.home(element.rect) == Some(id) {
                shown.extend(surface.clone());
            }
        }
        (elements, shown)
    }

    /// The output something in a place is shown with, as far as frame
    /// callbacks and refreshes go: the one whose screen has its middle,
    /// or else the first it is on.
    pub(crate) fn home(&self, rect: Rect) -> Option<OutputId> {
        let middle = Point::new(rect.x + rect.w / 2, rect.y + rect.h / 2);
        let home = self.wm.screen_containing(middle).map(|screen| screen.id);
        let first = || {
            let on = |other: &&Output| rect.intersect(other.rect()).is_some();
            self.outputs.iter().find(on).map(|other| other.id)
        };
        home.or_else(first)
    }

    /// One frame of one output.
    fn render_output(&mut self, id: OutputId, scene: &Scene) {
        let (elements, shown) = self.output_frame(scene, id);
        let Some(output) = self.output_mut(id) else {
            return;
        };
        if output.tracker.fresh() {
            // The pictures behind glass were of what is no more.
            output.glass.clear();
        }
        // What is behind glass is blurred again at most so often, and
        // only for what changed behind it; it changes as a whole when it
        // is.
        let mut changes = output.tracker.changes(&elements);
        let zones = output.glass.plan(&elements, &mut changes, Instant::now());
        let damage = changes.into_iter().map(|(_, part)| part).collect();
        let mut damage = damage::widen(damage::simplify(damage), &zones);
        if output.tracker.fresh() {
            // The first frame is all of the output, also where it shows
            // nothing but what is behind everything.
            damage = vec![Rect::from_parts(Point::default(), output.size)];
        }
        if damage.is_empty() {
            let waiting = |surface: &WlSurface| {
                let surface = self.surfaces.get(surface);
                surface.is_some_and(|surface| !surface.frame_callbacks.is_empty())
            };
            let wanted = shown.iter().any(waiting) || self.feedback_wanted(&shown);
            if wanted || self.transitions_running() || self.refresh_wanted(id, &shown) {
                // The next refresh is waited for all the same, so that
                // the output is looked at again then.
                self.backend.pace(id);
                self.refreshed(&shown);
            }
            if wanted {
                // A client wants to hear when to draw next although nothing
                // changed. It is told now, and the next frame has to wait
                // one refresh interval like any other; when that is over,
                // what it committed counts as shown.
                self.send_frame_callbacks(&shown);
                self.frame_sent(id, &shown);
            }
            // A copy of the output may have been asked for all the same.
            self.capture(id, &elements);
            return;
        }
        self.fit_mixer(id);
        let background = self.background();
        let Some(output) = self.outputs.iter().find(|output| output.id == id) else {
            return;
        };
        let frame = Frame {
            scale: output.scale,
            background,
            elements: &elements,
            damage: &damage,
            tracker: &output.tracker,
            glass: Some(&output.glass),
            mixer: output.mixer.as_ref(),
            transform: output.transform,
            tear: self.tears(id),
        };
        let presented = match &mut self.renderer {
            Some(renderer) => self.backend.present(id, renderer, &frame),
            None => true,
        };
        if !presented {
            // Not this time; it is tried again when the backend can.
            return;
        }
        self.capture(id, &elements);
        if let Some(output) = self.output_mut(id) {
            output.tracker.commit(&elements, damage);
        }
        self.forget_damage(id, scene);
        self.refreshed(&shown);
        self.send_frame_callbacks(&shown);
        self.frame_sent(id, &shown);
    }

    /// An output has drawn what changed of the surfaces on it: that is
    /// forgotten, except of surfaces that are all on another output,
    /// which has yet to draw it.
    fn forget_damage(&mut self, id: OutputId, scene: &Scene) {
        let others: Vec<Rect> = self
            .outputs
            .iter()
            .filter(|o| o.id != id)
            .map(Output::rect)
            .collect();
        let elsewhere = |(element, surface): &(Element, Option<WlSurface>)| {
            let inside = |other: &Rect| other.intersect(element.rect) == Some(element.rect);
            surface.clone().filter(|_| others.iter().any(inside))
        };
        let kept: Vec<WlSurface> = scene.iter().filter_map(elsewhere).collect();
        for handle in self.surfaces.handles() {
            if !kept.contains(&handle) {
                self.surfaces[&handle].damage.clear();
            }
        }
    }

    /// Sees to it that there is something to put an output's picture
    /// together in, where its buffers will not do for that, and nothing
    /// where they do.
    fn fit_mixer(&mut self, id: OutputId) {
        self.follow_output_color(id);
        let signal = self.backend.signal(id);
        let Some(output) = self.outputs.iter_mut().find(|output| output.id == id) else {
            return;
        };
        let size = output.pixels;
        let wanted = signal.color.blending();
        let (deep, turned) = (
            wanted != signal.color,
            output.transform != Transform::Normal,
        );
        let fits = |mixer: &&mut Mixer| mixer.size() == size && mixer.deep == deep;
        if !deep && !turned {
            output.mixer = None;
        } else if let Some(mixer) = output.mixer.as_mut().filter(fits) {
            // What is in it may mean something else from now on, as when
            // plain white is brighter than it was.
            mixer.color = wanted;
        } else {
            let renderer = self.renderer.as_mut();
            let made = renderer.map(|renderer| renderer.create_mixer(size, signal, turned));
            output.mixer = match made {
                Some(Ok(mixer)) => mixer,
                Some(Err(err)) => {
                    // What follows is drawn straight into the signal:
                    // all there, mixed not quite as it should be and not
                    // turned.
                    tracing::error!("{err}");
                    None
                }
                None => None,
            };
        }
    }

    /// Changes what is asked for of an output as far as HDR goes: whether
    /// it is sent it, and how bright plain white is then. Whether the
    /// output is sent it after this is for the backend to say.
    pub fn set_hdr(&mut self, id: OutputId, hdr: Hdr) {
        let Some(output) = self.output_mut(id).filter(|output| output.hdr != hdr) else {
            return;
        };
        output.hdr = hdr;
        // Whatever was drawn was drawn for another signal.
        output.tracker.reset();
        self.backend.set_hdr(id, &hdr);
        // Clients hear of it now, whether or not anything is drawn soon.
        self.follow_output_color(id);
    }

    /// Draws what the primary output shows into a fresh buffer and
    /// returns its size in physical pixels and its pixels as RGBA rows:
    /// a picture for a screen that knows nothing of HDR, whatever the
    /// output is sent.
    pub fn screenshot(&mut self) -> Result<(Size, Vec<u8>), String> {
        self.screenshot_of(self.primary().id, true)
    }

    /// The same of any output, with the cursor in it or not. Windows
    /// that are closing are not in it, though they still show going.
    pub fn screenshot_of(&mut self, id: OutputId, cursor: bool) -> Result<(Size, Vec<u8>), String> {
        self.without_ghosts(|state| state.draw_fresh(id, Signal::SDR, cursor, false, false))
    }

    /// Draws what an output shows from scratch, the way a frame for an
    /// output that is sent `signal` is drawn, and returns the size of the
    /// buffer and what is in it, read as eight bits to a channel. What
    /// is behind glass is blurred for it, or, `kept`, is the pictures
    /// the output keeps, as old as they are there. It is the way round
    /// it is seen, or, `turned`, the way the output's buffers hold it.
    fn draw_fresh(
        &mut self,
        id: OutputId,
        signal: Signal,
        cursor: bool,
        kept: bool,
        turned: bool,
    ) -> Result<(Size, Vec<u8>), String> {
        self.prepare_scene();
        let scene = self.build_scene(cursor);
        let (elements, _) = self.output_frame(&scene, id);
        let output = self.output(id).ok_or("there is no such output")?;
        let (pixels, scale) = (output.pixels, output.scale);
        let (size, transform) = match turned {
            true => (output.mode(), output.transform),
            false => (pixels, Transform::Normal),
        };
        let background = self.background();
        let renderer = self.renderer.as_mut().ok_or("there is no renderer")?;
        let target = renderer.create_target(size, signal)?;
        let turns = transform != Transform::Normal;
        let mixer = renderer.create_mixer(pixels, signal, turns)?;
        // Nothing was drawn before, so everything is now.
        let tracker = DamageTracker::default();
        let glass = self.outputs.iter().find(|output| output.id == id);
        let frame = Frame {
            scale,
            background,
            elements: &elements,
            damage: &[],
            tracker: &tracker,
            glass: glass.filter(|_| kept).map(|output| &output.glass),
            mixer: mixer.as_ref(),
            transform,
            tear: false,
        };
        frame.draw(renderer, &target);
        Ok((size, renderer.read_pixels(&target)))
    }

    /// Compares what is in the buffer of each output, which was built up
    /// from partial redraws, with what the output shows drawn from
    /// scratch. Returns the number of pixels that differ, which should
    /// be none, and the box around those of the first output that has
    /// any; `None` while a frame is still due. With a path, both
    /// pictures of each output are also written next to it for a closer
    /// look.
    pub fn compare_damage(&mut self, dump: Option<&str>) -> Result<Option<(usize, Rect)>, String> {
        if self.frame_due() {
            return Ok(None);
        }
        let (mut total, mut first) = (0, Rect::default());
        let outputs: Vec<(OutputId, String)> = self
            .outputs
            .iter()
            .map(|o| (o.id, o.name.clone()))
            .collect();
        for (id, name) in outputs {
            let (size, fresh) = self.draw_fresh(id, self.backend.signal(id), true, true, true)?;
            let renderer = self.renderer.as_mut().ok_or("there is no renderer")?;
            let target = self
                .backend
                .target(id)
                .ok_or("the backend keeps no buffer")?;
            let shown = renderer.read_pixels(target);
            if let Some(path) = dump {
                for (kind, pixels) in [("fresh", &fresh), ("shown", &shown)] {
                    let file = format!("{path}.{name}.{kind}.ppm");
                    std::fs::write(file, ppm(size, pixels)).map_err(|err| err.to_string())?;
                }
            }
            let pixels = fresh.chunks_exact(4).zip(shown.chunks_exact(4));
            let differing = pixels.enumerate().filter(|(_, (a, b))| a[..3] != b[..3]);
            // Where they are, in physical pixels: the smallest box around them.
            let (mut count, mut low, mut high) = (0, (i32::MAX, i32::MAX), (0, 0));
            for (index, _) in differing {
                let (x, y) = ((index as i32) % size.w, (index as i32) / size.w);
                count += 1;
                low = (low.0.min(x), low.1.min(y));
                high = (high.0.max(x + 1), high.1.max(y + 1));
            }
            if count > 0 && total == 0 {
                first = Rect::new(low.0, low.1, high.0 - low.0, high.1 - low.1);
            }
            total += count;
        }
        Ok(Some((total, first)))
    }

    /// Applies what the backend reported.
    pub fn backend_events(&mut self, events: Vec<BackendEvent>) {
        let time = self.time_ms();
        for event in events {
            match event {
                BackendEvent::Added(head) => self.add_output(head),
                BackendEvent::Removed(id) => self.remove_output(id),
                BackendEvent::Resize(id, size) => self.resize_output(id, size),
                BackendEvent::Scale(id, scale) => self.set_output_scale(id, scale),
                // The frame that was waiting for this is drawn at the end
                // of the round.
                BackendEvent::Frame(id, flip) => self.frame_shown(id, flip),
                BackendEvent::Redraw => self.redraw_all(),
                BackendEvent::RelativeMotion {
                    dx,
                    dy,
                    unaccelerated,
                } => self.pointer_relative(time, (dx, dy), unaccelerated),
                BackendEvent::Close => {
                    tracing::info!("the output was closed");
                    self.running = false;
                }
                BackendEvent::Motion { output, x, y } => {
                    let (x, y) = self.seen_at(output, (x, y));
                    self.pointer_absolute(time, x, y);
                }
                BackendEvent::Button { button, pressed } => {
                    self.pointer_button(time, button, pressed);
                }
                BackendEvent::Axis(scroll) => self.pointer_axis(time, scroll),
                BackendEvent::Gesture(gesture) => self.pointer_gesture(gesture),
                BackendEvent::HasTouch(there) => self.set_touch(there),
                BackendEvent::Touch {
                    output,
                    id,
                    x,
                    y,
                    down,
                } => {
                    let (x, y) = self.seen_at(output, (x, y));
                    match down {
                        true => self.touch_down(time, id, x, y),
                        false => self.touch_motion(time, id, x, y),
                    }
                }
                BackendEvent::TouchUp(id) => self.touch_up(time, id),
                BackendEvent::TouchFrame => self.touch_frame(),
                BackendEvent::TouchCancel => self.touch_cancel(),
                BackendEvent::Key {
                    keyboard: Some(keyboard),
                    code,
                    pressed,
                } => self.device_key(keyboard, time, code, pressed),
                BackendEvent::Key {
                    keyboard: None,
                    code,
                    pressed,
                } => self.keyboard_key(time, code, pressed),
                BackendEvent::KeyboardAdded { keyboard, name } => {
                    self.keyboard_added(keyboard, &name);
                }
                BackendEvent::KeyboardRemoved(keyboard) => self.keyboard_removed(keyboard),
                BackendEvent::Modifiers {
                    depressed,
                    latched,
                    locked,
                    group,
                } => self.keyboard_modifiers(depressed, latched, locked, group),
                BackendEvent::Tablet(event) => self.tablet_event(time, event),
                BackendEvent::Keymap(text) => match Keyboard::from_text(text) {
                    Ok(keyboard) => self.set_keymap(keyboard),
                    Err(err) => tracing::warn!("ignoring the host's keymap: {err}"),
                },
                BackendEvent::KeyboardLeave => {
                    // Keys held when the host took the keyboard away will
                    // never be reported as released.
                    for code in self.seat.keyboard.pressed.clone() {
                        self.keyboard_key(time, code, false);
                    }
                }
            }
        }
    }
}

/// A picture given as RGBA rows, as a binary PPM file.
pub fn ppm(size: Size, rgba: &[u8]) -> Vec<u8> {
    let mut file = format!("P6\n{} {}\n255\n", size.w, size.h).into_bytes();
    file.extend(rgba.chunks_exact(4).flat_map(|pixel| &pixel[..3]));
    file
}
