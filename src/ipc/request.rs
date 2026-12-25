//! What can be asked for, and what each request comes to.
//!
//! What there is to know: `hello` (which protocol this is, the
//! compositor and its version, and the backend), `windows`, `workspaces`, `outputs`, `layers`,
//! `keyboards` and `pointers` ([`super::query`]), `shortcuts`
//! ([`crate::shortcuts`]), `lock` (whether the
//! session is `locked`, the screen `dark`, after how many seconds
//! without input it goes dark, `idle`, and who keeps it awake by
//! `inhibit`, each with `who` and `why`), and `cursor` (where the pointer
//! is on the desktop, `x` and `y`). `surfaces` is every surface there
//! is, or only those of a `window` ([`super::query`]). `subscribe` has the connection told what
//! happens ([`super::events`]).
//!
//! What there is to be done, to the window that has the focus where
//! `window` is left out:
//!
//! - `add-workspace` puts another workspace after the others, and
//!   `remove-workspace` takes the last away, unless it is the only one:
//!   its windows go to the one before it, which shows instead if it
//!   showed. There is one when the compositor starts; how many there
//!   are to be is the interface's to keep;
//! - `workspace` shows a `workspace` on the primary output, the one
//!   that shows the workspaces, whichever output has the focus;
//!   `focus-window` brings a `window` forward with its workspace;
//!   `focus-output` gives the focus to an `output`, and the overview
//!   of another goes; `cycle` gives it to
//!   the window after the one in front, or the one at the back with
//!   `backwards`;
//! - `move-to-workspace` takes a `window` to a `workspace`, and goes
//!   after it unless `follow` is false; `close` asks a `window` to
//!   close; `set-mode` has it fill the screen in a `mode`, `normal`,
//!   `maximized`, `fullscreen`, `left-half` or `right-half`, and brings
//!   one that comes to be maximized or fullscreen forward; `minimize`
//!   takes it out of sight;
//! - `leave-fullscreen` has the window in front on an `output`, or on the
//!   one that has the focus, go back to how it was before it was
//!   `fullscreen`; if it is not, nothing happens;
//! - `quit` ends the compositor; `screen` turns the screens `on` or off;
//!   `idle` is how many `seconds` without input there are before they go
//!   dark, zero for never; `overview` opens the overview of the output
//!   that has the focus (`on`), closes it (`on` false), or, with `on`
//!   left out, does whichever it is not ([`crate::scene::overview`]);
//!   `switcher` has Alt+Tab open the task
//!   switcher (`on`) or be left to the programs, as it is when the
//!   compositor starts; `live-wallpaper` says whether the wallpaper
//!   moves (`on`): what is behind the cards of a screen that turns or
//!   shows the overview is blurred once and stays so, or, moving, is
//!   blurred again ten times a second. It does not move when the
//!   compositor starts; `pointer-move` puts the pointer at `x` and
//!   `y`, or takes it there over a `duration` in milliseconds the way a
//!   hand would, which is answered once there, in a minute at most;
//! - `theme` has what the compositor draws itself in the colours of a
//!   `theme` ([`crate::theme`]), and `effects` what comes and goes in
//!   which of the `effects` ([`crate::effect`]); `words` says what the
//!   English `words` of what it draws itself are in the user's language,
//!   each by its English, and those left out are said in English
//!   ([`crate::words`]);
//! - `try-output` decides what `settings` say for an `output`, as the
//!   settings file has it, for a while: what they leave out is no longer
//!   decided. `keep-outputs` keeps what is tried and `revert-outputs`
//!   gives it up, which happens by itself when neither is asked in time
//!   ([`crate::settings`]);
//! - `set-keyboard` decides the `layouts` of every keyboard, or of the
//!   `keyboard` of a name, in the names xkb has for them; `null` for one
//!   to mean what every keyboard does again. `switch-layout` turns a
//!   `keyboard` (`current`, the default, `all` or a name) `to` another
//!   layout: `next`, `prev` or its number. `set-touchpad` and
//!   `set-mouse` decide what every `touchpad` or every `mouse` does;
//! - `set-shortcuts` says which keys the user chose for `shortcuts`, each
//!   by its name with its keys as `bind-shortcut` has them, whatever its
//!   program asks for: with none it is on no key, and one left out is on
//!   its program's. It is all of them every time, and the interface's to
//!   keep: there are none when the compositor starts. One whose keys are
//!   wrong is left out, and refused once the others are as they say;
//! - `read-keys` has the next keys pressed together told to the
//!   connection, as `bind-shortcut` writes them, rather than do anything:
//!   that is how the user is asked which keys a shortcut is to be on. One
//!   `keys` event tells it, and that is all that is read; hanging up
//!   before that gives it up, as does the keyboard going to another
//!   window;
//! - `send-shortcut` has the window that has the keyboard told that
//!   `keys` were pressed together, as `ctrl+v`; `edit-text` changes the
//!   text field the user is in the way an input method does: deleting
//!   bytes before and after the cursor (`delete`, two numbers),
//!   putting in text for good (`commit`), and showing text being
//!   composed (`preedit`). That is how the interface pastes;
//! - `damage-hint` shows where a `surface` (by its number in `surfaces`)
//!   says it changed, or every surface where that is left out, those to
//!   come too: told to those that listen as `damage` events (`log`), and
//!   tinted on the screen for a moment (`show`), each `true` or `false`,
//!   and as it was where it is left out. For every surface it is for
//!   those asked about by themselves too. It answers what the surface,
//!   or every one, gets now, `log` and `show`
//!   ([`crate::scene::hint`]);
//! - `inhibit` keeps the screen from locking and going dark by itself,
//!   saying `who` asks and `why`, and answers a number, until
//!   `uninhibit` is told that number as `inhibit` on the same
//!   connection, or the connection is gone; it stays open for it
//!   meanwhile. Unlike the rest, any program may ask this: any client
//!   of the compositor can keep the screen awake through `idle-inhibit`
//!   as well ([`crate::lock`]);
//! - `bind-shortcut` has the connection told when one of the `keys` of
//!   a `shortcut`, as `program:name`, goes down and comes up, whatever
//!   has the keyboard, for as long as it is there or until
//!   `unbind-shortcut` ([`crate::shortcuts`]): `shortcut` events, told to
//!   it alone, which it listens to from then on as though it had asked
//!   to `subscribe`. Each key is written as `Super+Shift+space`, the key
//!   by the name xkb gives its symbol; one that types needs Ctrl, Alt or
//!   Super with it. It may have a `title`, what it does in words for
//!   people. It is answered with the keys it is on, as oriel writes them:
//!   those asked for, or those the user chose for it. A
//!   name is one connection's at a time, and a key one shortcut's: one
//!   the user chose it for, or else the last that asked for it while that
//!   is there, then the one before; one that `yields`, as those of the
//!   portal do, has of the keys it asks for only those nothing else does.
//!
//! What does what the user does, as tests, scripts and a remote desktop
//! want: `pointer-by` moves the pointer by `dx` and `dy`, as a mouse
//! does, which programs that follow the mouse itself are told of too;
//! `pointer-button` with a `button` (`left`, `right` or `middle`, or
//! any by its evdev code) `pressed` or not, `click` at `x` and `y` with a `button`, held for
//! `hold` milliseconds (80 unless it says, as a finger does) and
//! answered once let go of, `scroll` by
//! `dx` and `dy` pixels: of a wheel (the `source` unless it says
//! `finger` or `continuous`), whose `steps` may be given instead, two
//! numbers in 120ths of a step, or of fingers or something else that
//! scrolls smoothly, which `stop` along both when it is over;
//! `touch-down` of a `finger` (a number) at `x` and `y`, `touch-motion`
//! of it to another place and `touch-up`; `key` with a `key` (a name, or an evdev code as a number),
//! or the `keysym` it is to type on the layout in use (with Shift,
//! held just while it goes down, if it needs it), `pressed` or not,
//! from the keyboard numbered `keyboard` if it is
//! given, `keys` pressed in order and let go of in reverse, as
//! `alt+tab`, and `type` of `text` on a US layout, a key every
//! `interval` milliseconds (80 unless it says), give or take up to
//! `jitter` at random as a person's are (none unless it says, and no
//! more than the interval), and answered once the last is let go of;
//! `keyboard-add` of one
//! with an `id` and a `name`, and `keyboard-remove`; `output-add` of
//! one `width` by `height` at a `scale`, which answers its name, and
//! `output-remove`; `screenshot` of an `output` into a binary PPM file at
//! `path`, with the cursor unless `cursor` is `false`; and
//! `check-damage`, which holds what each output shows against what
//! drawing it from scratch gives: the number of `pixels`
//! that differ and the `area` around them, or `null` while a frame is
//! still due; with `dump`, both are written next to that path.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, RandomState};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Context, Later};
use crate::backend::{Backend, Scroll, ScrollSource, WHEEL_STEP};
use crate::effect::Chosen;
use crate::geometry::{Scale, Size};
use crate::input::bindings::{Action, Chord};
use crate::input::{BUTTON_LEFT, BUTTON_MIDDLE, BUTTON_RIGHT};
use crate::protocol::output::{Output, OutputId};
use crate::protocol::text_input::Edit;
use crate::settings::{self, Mouse, Touchpad};
use crate::shortcuts::Asked;
use crate::state::{State, ppm};
use crate::theme::Theme;
use crate::wm::{Mode, Side, WindowId};

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case", deny_unknown_fields)]
enum Request {
    Hello,
    Subscribe,
    Windows,
    Workspaces,
    Outputs,
    Layers,
    Keyboards,
    Pointers,
    Shortcuts,
    Lock,
    Cursor,
    Surfaces {
        window: Option<u64>,
    },
    DamageHint {
        surface: Option<u64>,
        log: Option<bool>,
        show: Option<bool>,
    },
    AddWorkspace,
    RemoveWorkspace,
    Workspace {
        workspace: usize,
    },
    FocusWindow {
        window: u64,
    },
    FocusOutput {
        output: String,
    },
    Cycle {
        #[serde(default)]
        backwards: bool,
    },
    MoveToWorkspace {
        window: Option<u64>,
        workspace: usize,
        #[serde(default = "yes")]
        follow: bool,
    },
    Close {
        window: Option<u64>,
    },
    SetMode {
        window: Option<u64>,
        mode: ModeName,
    },
    Minimize {
        window: Option<u64>,
    },
    LeaveFullscreen {
        output: Option<String>,
    },
    Quit,
    Screen {
        on: bool,
    },
    Overview {
        on: Option<bool>,
    },
    Idle {
        seconds: u64,
    },
    Switcher {
        on: bool,
    },
    LiveWallpaper {
        on: bool,
    },
    Theme {
        theme: Value,
    },
    Effects {
        effects: Value,
    },
    Words {
        words: HashMap<String, String>,
    },
    TryOutput {
        output: String,
        #[serde(default)]
        settings: settings::Output,
    },
    KeepOutputs,
    RevertOutputs,
    SetKeyboard {
        keyboard: Option<String>,
        layouts: Option<settings::Keyboard>,
    },
    SwitchLayout {
        keyboard: Option<String>,
        to: Step,
    },
    SetTouchpad {
        touchpad: Touchpad,
    },
    SetMouse {
        mouse: Mouse,
    },
    SetShortcuts {
        shortcuts: BTreeMap<String, Vec<String>>,
    },
    ReadKeys,
    SendShortcut {
        keys: String,
    },
    EditText {
        delete: Option<(u32, u32)>,
        commit: Option<String>,
        preedit: Option<String>,
    },
    PointerMove {
        x: f64,
        y: f64,
        duration: Option<u64>,
    },
    PointerButton {
        button: Button,
        pressed: bool,
    },
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        button: Button,
        #[serde(default = "click_hold")]
        hold: u64,
    },
    PointerBy {
        dx: f64,
        dy: f64,
    },
    Scroll {
        #[serde(default)]
        dx: f64,
        #[serde(default)]
        dy: f64,
        #[serde(default)]
        source: Source,
        steps: Option<(i32, i32)>,
        #[serde(default)]
        stop: bool,
    },
    Key {
        key: Option<KeyName>,
        keysym: Option<u32>,
        pressed: bool,
        keyboard: Option<u32>,
    },
    Keys {
        keys: String,
    },
    Type {
        text: String,
        #[serde(default = "type_interval")]
        interval: u64,
        #[serde(default)]
        jitter: u64,
    },
    TouchDown {
        finger: i32,
        x: f64,
        y: f64,
    },
    TouchMotion {
        finger: i32,
        x: f64,
        y: f64,
    },
    TouchUp {
        finger: i32,
    },
    KeyboardAdd {
        id: u32,
        name: String,
    },
    KeyboardRemove {
        id: u32,
    },
    OutputAdd {
        width: i32,
        height: i32,
        scale: Option<Scale>,
    },
    OutputRemove {
        output: String,
    },
    Screenshot {
        path: String,
        output: Option<String>,
        cursor: Option<bool>,
    },
    CheckDamage {
        dump: Option<String>,
    },
    Inhibit {
        who: String,
        #[serde(default)]
        why: String,
    },
    Uninhibit {
        inhibit: u64,
    },
    BindShortcut(Asked),
    UnbindShortcut {
        shortcut: String,
    },
}

fn yes() -> bool {
    true
}

/// How long typing takes from one key to the next, in milliseconds:
/// about as long as it takes one who types quickly.
fn type_interval() -> u64 {
    80
}

/// How long a click holds the button down, in milliseconds: about as
/// long as a finger does.
fn click_hold() -> u64 {
    80
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ModeName {
    Normal,
    Maximized,
    Fullscreen,
    LeftHalf,
    RightHalf,
}

/// Where a layout is turned to: a word or a number.
#[derive(Deserialize)]
#[serde(untagged)]
enum Step {
    Number(u32),
    Word(String),
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Button {
    #[default]
    Left,
    Right,
    Middle,
    /// Any other, by its evdev code, as `BTN_SIDE` (275).
    #[serde(untagged)]
    Code(u32),
}

impl Button {
    fn code(self) -> u32 {
        match self {
            Button::Left => BUTTON_LEFT,
            Button::Right => BUTTON_RIGHT,
            Button::Middle => BUTTON_MIDDLE,
            Button::Code(code) => code,
        }
    }
}

/// A key by its name, or by its evdev code as a number: `"2"` is the
/// key that types 2, and `2` is the one of evdev code 2, which types 1.
#[derive(Deserialize)]
#[serde(untagged)]
enum KeyName {
    Code(u32),
    Name(String),
}

/// What scrolls: a wheel, which turns in steps, fingers on a touchpad,
/// or something else that scrolls smoothly.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Source {
    #[default]
    Wheel,
    Finger,
    Continuous,
}

/// How often a pointer that is moved over time is moved, in
/// milliseconds: about as often as a mouse tells where it is.
const GLIDE_STEP: u64 = 8;
/// The longest anything done over time may take, in milliseconds.
const LONGEST: u64 = 60_000;

/// The way a hand takes the pointer from one place to another in so many
/// milliseconds: along a shallow arc rather than a straight line, slow to
/// start and slow to stop (the minimum-jerk profile of reaching for
/// something). Each place on the way, with when it is reached.
fn glide(from: (f64, f64), to: (f64, f64), duration: u64) -> Vec<(f64, f64, u64)> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    // The arc bows out to one side by a tenth of the way.
    let bend = (from.0 + dx / 2.0 - dy / 10.0, from.1 + dy / 2.0 + dx / 10.0);
    let steps = (duration / GLIDE_STEP).max(1);
    let place = |step: u64| {
        let t = step as f64 / steps as f64;
        let s = t * t * t * (10.0 - 15.0 * t + 6.0 * t * t);
        let along = |a: f64, b: f64, c: f64| {
            (1.0 - s) * (1.0 - s) * a + 2.0 * (1.0 - s) * s * b + s * s * c
        };
        let when = duration * step / steps;
        (
            along(from.0, bend.0, to.0),
            along(from.1, bend.1, to.1),
            when,
        )
    };
    (1..=steps).map(place).collect()
}

/// Has the pointer go through each place on a path when it says, after
/// the request is answered.
fn follow(path: Vec<(f64, f64, u64)>, context: &mut Context) {
    for (x, y, ms) in path {
        let motion = move |state: &mut State| {
            let time = state.time_ms();
            state.pointer_motion(time, x, y);
        };
        let after = Duration::from_millis(ms);
        context.later.push((after, Box::new(motion)));
    }
}

/// Has a button go down or up, when the time comes.
fn press(button: Button, pressed: bool) -> Later {
    Box::new(move |state: &mut State| {
        let time = state.time_ms();
        state.pointer_button(time, button.code(), pressed);
    })
}

/// What went wrong: a code for programs, and words for people.
struct Fail {
    code: &'static str,
    message: String,
}

fn fail(code: &'static str, message: impl ToString) -> Fail {
    let message = message.to_string();
    Fail { code, message }
}

impl From<String> for Fail {
    fn from(message: String) -> Self {
        fail("failed", message)
    }
}

impl From<&str> for Fail {
    fn from(message: &str) -> Self {
        fail("failed", message)
    }
}

/// Answers a line written to the socket, as a line without its end.
pub fn answer(state: &mut State, line: &str, context: &mut Context) -> String {
    let mut reply = Map::new();
    let done = match serde_json::from_str(line) {
        Ok(Value::Object(mut request)) => {
            if let Some(id) = request.remove("id") {
                reply.insert("id".into(), id);
            }
            match Request::deserialize(Value::Object(request)) {
                Ok(request) => state.ipc_do(request, context),
                Err(err) => Err(fail("bad-request", err)),
            }
        }
        Ok(_) => Err(fail("bad-request", "a request is a JSON object")),
        Err(err) => Err(fail("bad-request", err)),
    };
    match done {
        Ok(answer) => reply.insert("ok".into(), answer),
        Err(Fail { code, message }) => {
            let err = json!({ "code": code, "message": message });
            reply.insert("err".into(), err)
        }
    };
    Value::Object(reply).to_string()
}

impl State {
    fn ipc_do(&mut self, request: Request, context: &mut Context) -> Result<Value, Fail> {
        let time = self.time_ms();
        match request {
            Request::Hello => {
                return Ok(json!({
                    "protocol": super::PROTOCOL,
                    "compositor": "oriel",
                    "version": env!("CARGO_PKG_VERSION"),
                    "backend": match self.backend {
                        Backend::Drm(_) => "drm",
                        Backend::Nested(_) => "nested",
                        Backend::Headless(_) => "headless",
                        Backend::None => "none",
                    },
                }));
            }
            Request::Subscribe => {
                if context.events.is_none() {
                    context.events = Some(self.subscribe());
                }
            }
            Request::Windows => return Ok(self.ipc_windows()),
            Request::Workspaces => return Ok(self.ipc_workspaces()),
            Request::Outputs => return Ok(self.ipc_outputs()),
            Request::Layers => return Ok(self.ipc_layers()),
            Request::Surfaces { window } => {
                let window = window.map(|window| self.ipc_window(Some(window)));
                return Ok(self.ipc_surfaces(window.transpose()?));
            }
            Request::Keyboards => return Ok(self.ipc_keyboards()),
            Request::Pointers => return Ok(self.ipc_pointers()),
            Request::Shortcuts => return Ok(self.ipc_shortcuts()),
            Request::Lock => {
                return Ok(json!({
                    "locked": self.locked(),
                    "dark": self.screen_dark(),
                    "idle": self.screen_off_after(),
                    "inhibit": self.held_awake().iter().map(|hold| {
                        json!({ "who": hold.who, "why": hold.why })
                    }).collect::<Vec<_>>(),
                }));
            }
            Request::Cursor => {
                let (x, y) = self.seat.position;
                return Ok(json!({ "x": x, "y": y }));
            }
            Request::DamageHint { surface, log, show } => {
                let known = |uid| self.surfaces.values().any(|data| data.uid == uid);
                if let Some(uid) = surface.filter(|&uid| !known(uid)) {
                    return Err(fail("not-found", format!("there is no surface {uid}")));
                }
                let hint = self.hints.set(surface, log, show);
                return Ok(json!({ "log": hint.log, "show": hint.show }));
            }
            Request::AddWorkspace => self.wm.add_workspace(),
            Request::RemoveWorkspace => {
                if !self.turning(|state| state.wm.remove_workspace()) {
                    return Err("there is only one workspace".into());
                }
            }
            Request::Workspace { workspace } => {
                self.ipc_workspace(workspace)?;
                self.run(Action::Workspace(workspace));
            }
            Request::FocusWindow { window } => {
                let window = self.ipc_window(Some(window))?;
                self.focus_window(window);
            }
            Request::FocusOutput { output } => {
                let (id, _) = self.ipc_output(Some(&output))?;
                self.focus_output(id);
            }
            Request::Cycle { backwards } => {
                // The one before the one in front is the one at the back.
                let order: Vec<WindowId> = self.wm.focus_order().skip(1).collect();
                let next = match backwards {
                    true => order.last(),
                    false => order.first(),
                };
                if let Some(&window) = next {
                    self.focus_window(window);
                }
            }
            Request::MoveToWorkspace {
                window,
                workspace,
                follow,
            } => {
                let window = self.ipc_window(window)?;
                self.ipc_workspace(workspace)?;
                let changed = self.wm.move_to_workspace(window, workspace);
                self.refit_windows(changed);
                if follow {
                    self.focus_window(window);
                }
            }
            Request::Close { window } => {
                let window = self.ipc_window(window)?;
                self.close_window(window);
            }
            Request::SetMode { window, mode } => {
                let window = self.ipc_window(window)?;
                let mode = match mode {
                    ModeName::Normal => Mode::Normal,
                    ModeName::Maximized => Mode::Maximized,
                    ModeName::Fullscreen => Mode::Fullscreen,
                    ModeName::LeftHalf => Mode::Half(Side::Left),
                    ModeName::RightHalf => Mode::Half(Side::Right),
                };
                self.set_window_mode(window, mode);
            }
            Request::Minimize { window } => {
                let window = self.ipc_window(window)?;
                self.minimize_window(window);
            }
            Request::LeaveFullscreen { output } => {
                let screen = match output {
                    Some(name) => self.ipc_output(Some(&name))?.0,
                    None => self.wm.current().id,
                };
                self.leave_fullscreen(screen);
            }
            Request::Quit => self.run(Action::Quit),
            Request::Screen { on } => self.set_screen(on),
            Request::Overview { on } => self.toggle_overview(on),
            Request::Idle { seconds } => self.set_screen_off_after(seconds)?,
            Request::Inhibit { who, why } => {
                let id = self.hold_awake(who, why);
                context.held.push(id);
                return Ok(id.into());
            }
            Request::Uninhibit { inhibit } => {
                let Some(at) = context.held.iter().position(|&id| id == inhibit) else {
                    let message = format!("this connection holds no inhibit {inhibit}");
                    return Err(fail("not-found", message));
                };
                self.let_sleep(context.held.remove(at));
            }
            Request::BindShortcut(asked) => {
                let events = context.events.get_or_insert_with(|| self.subscribe());
                let keys = self.bind_shortcut(asked, events.own(), context.pid)?;
                return Ok(json!(keys));
            }
            Request::UnbindShortcut { shortcut } => {
                let own = context.events.as_ref().map(|events| events.own());
                if !own.is_some_and(|own| self.unbind_shortcut(&shortcut, &own)) {
                    let message = format!("this connection has no shortcut `{shortcut}`");
                    return Err(fail("not-found", message));
                }
            }
            Request::Switcher { on } => self.set_switching(on),
            Request::LiveWallpaper { on } => self.live_wallpaper = on,
            Request::Theme { theme } => self.set_theme(Theme::parse(&theme.to_string())?),
            Request::Effects { effects } => {
                self.set_effects(Chosen::parse(&effects.to_string())?);
            }
            Request::Words { words } => self.set_words(words),
            Request::TryOutput { output, settings } => {
                self.ipc_output(Some(&output))?;
                self.try_output(&output, settings)?;
            }
            Request::KeepOutputs => self.keep_outputs()?,
            Request::RevertOutputs => self.revert_outputs(),
            Request::SetKeyboard { keyboard, layouts } => {
                self.set_keyboard(keyboard.as_deref(), layouts)?;
            }
            Request::SwitchLayout { keyboard, to } => {
                let to = match to {
                    Step::Number(number) => number.to_string(),
                    Step::Word(word) => word,
                };
                self.switch_layout(keyboard.as_deref().unwrap_or("current"), &to)?;
            }
            Request::SetTouchpad { touchpad } => {
                let mut pointers = self.settings.pointers().clone();
                pointers.touchpad = touchpad;
                self.set_pointers(pointers)?;
            }
            Request::SetMouse { mouse } => {
                let mut pointers = self.settings.pointers().clone();
                pointers.mouse = mouse;
                self.set_pointers(pointers)?;
            }
            Request::SetShortcuts { shortcuts } => self.set_shortcuts(shortcuts)?,
            Request::ReadKeys => {
                let events = context.events.get_or_insert_with(|| self.subscribe());
                self.read_keys(events.own())?;
            }
            Request::SendShortcut { keys } => {
                let chord = Chord::parse(&keys)?;
                self.send_shortcut(chord.mods, chord.sym.ok_or("no key")?)?;
            }
            Request::EditText {
                delete,
                commit,
                preedit,
            } => {
                let edit = Edit {
                    delete,
                    commit,
                    // The cursor after what is being composed.
                    preedit: preedit.map(|text| {
                        let end = text.len() as i32;
                        (text, end, end)
                    }),
                };
                if !self.edit_text(&edit) {
                    return Err("no text field".into());
                }
            }
            Request::PointerMove { x, y, duration } => match duration {
                None | Some(0) => self.pointer_motion(time, x, y),
                // Before the way there is worked out, step by step.
                Some(duration) if duration > LONGEST => {
                    return Err(fail("bad-request", "a move takes a minute at most"));
                }
                Some(duration) => follow(glide(self.seat.position, (x, y), duration), context),
            },
            Request::PointerButton { button, pressed } => {
                self.pointer_button(time, button.code(), pressed);
            }
            Request::Click { x, y, button, hold } => {
                if hold > LONGEST {
                    return Err(fail("bad-request", "a click is held a minute at most"));
                }
                self.pointer_motion(time, x, y);
                self.pointer_button(time, button.code(), true);
                let after = Duration::from_millis(hold);
                context.later.push((after, press(button, false)));
            }
            Request::PointerBy { dx, dy } => {
                self.pointer_relative(time, (dx, dy), (dx, dy));
            }
            Request::Scroll {
                dx,
                dy,
                source,
                steps,
                stop,
            } => {
                let scroll = match source {
                    // A wheel, turned by so many 120ths of a step, or by
                    // so many pixels' worth of them.
                    Source::Wheel => {
                        let wheel = |pixels: f64| (pixels / WHEEL_STEP * 120.0).round() as i32;
                        let (h, v) = steps.unwrap_or((wheel(dx), wheel(dy)));
                        Scroll::wheel(h, v)
                    }
                    Source::Finger | Source::Continuous => Scroll {
                        source: Some(match source {
                            Source::Finger => ScrollSource::Finger,
                            _ => ScrollSource::Continuous,
                        }),
                        pixels: (dx, dy),
                        steps: (0, 0),
                        stopped: (stop, stop),
                    },
                };
                self.pointer_axis(time, scroll);
            }
            Request::Key {
                key,
                keysym,
                pressed,
                keyboard,
            } => self.ipc_key(key, keysym, pressed, keyboard)?,
            Request::TouchDown { finger, x, y } => {
                self.touch_down(time, finger, x, y);
                self.touch_frame();
            }
            Request::TouchMotion { finger, x, y } => {
                self.touch_motion(time, finger, x, y);
                self.touch_frame();
            }
            Request::TouchUp { finger } => {
                self.touch_up(time, finger);
                self.touch_frame();
            }
            Request::Keys { keys } => {
                let codes: Result<Vec<u32>, Fail> = keys.split('+').map(key_code).collect();
                let codes = codes?;
                for &code in &codes {
                    self.keyboard_key(time, code, true);
                }
                for &code in codes.iter().rev() {
                    self.keyboard_key(time, code, false);
                }
            }
            Request::Type {
                text,
                interval,
                jitter,
            } => {
                let keys: Result<Vec<_>, Fail> = text
                    .chars()
                    .map(|c| char_key(c).ok_or(format!("cannot type `{c}`").into()))
                    .collect();
                let keys = keys?;
                if jitter > interval {
                    return Err(fail(
                        "bad-request",
                        "the jitter is no more than the interval",
                    ));
                }
                let longest = (keys.len() as u64).saturating_mul(interval.saturating_add(jitter));
                if longest > LONGEST {
                    return Err(fail("bad-request", "typing takes a minute at most"));
                }
                let random = RandomState::new();
                let mut down = 0;
                for (at, (code, shift)) in (0..).zip(keys) {
                    let press = move |state: &mut State| {
                        let time = state.time_ms();
                        if shift {
                            state.keyboard_key(time, SHIFT, true);
                        }
                        state.keyboard_key(time, code, true);
                    };
                    let release = move |state: &mut State| {
                        let time = state.time_ms();
                        state.keyboard_key(time, code, false);
                        if shift {
                            state.keyboard_key(time, SHIFT, false);
                        }
                    };
                    // Until the next key, the interval give or take the
                    // jitter; the key is held for half of that.
                    let gap = interval - jitter + random.hash_one(at) % (2 * jitter + 1);
                    let up = down + gap / 2;
                    context
                        .later
                        .push((Duration::from_millis(down), Box::new(press)));
                    context
                        .later
                        .push((Duration::from_millis(up), Box::new(release)));
                    down += gap;
                }
            }
            Request::KeyboardAdd { id, name } => self.keyboard_added(id, &name),
            Request::KeyboardRemove { id } => self.keyboard_removed(id),
            Request::OutputAdd {
                width,
                height,
                scale,
            } => return self.add_headless(Size::new(width, height), scale.unwrap_or(Scale::ONE)),
            Request::OutputRemove { output } => self.remove_headless(&output)?,
            Request::Screenshot {
                path,
                output,
                cursor,
            } => {
                let (id, _) = self.ipc_output(output.as_deref())?;
                let (size, rgba) = self.screenshot_of(id, cursor.unwrap_or(true))?;
                std::fs::write(&path, ppm(size, &rgba)).map_err(|err| format!("{path}: {err}"))?;
            }
            Request::CheckDamage { dump } => {
                let differing = self.compare_damage(dump.as_deref())?;
                return Ok(match differing {
                    Some((0, _)) => json!({ "pixels": 0, "area": null }),
                    Some((count, area)) => json!({
                        "pixels": count,
                        "area": [area.x, area.y, area.w, area.h],
                    }),
                    None => Value::Null,
                });
            }
        }
        Ok(Value::Null)
    }

    /// The window of a number, or the one that has the focus.
    fn ipc_window(&self, window: Option<u64>) -> Result<WindowId, Fail> {
        let Some(window) = window else {
            return self
                .wm
                .focused()
                .ok_or(fail("not-found", "no window has the focus"));
        };
        let window = WindowId(window);
        match self.windows.contains_key(&window) {
            true => Ok(window),
            false => Err(fail(
                "not-found",
                format!("there is no window {}", window.0),
            )),
        }
    }

    fn ipc_workspace(&self, workspace: usize) -> Result<(), Fail> {
        match workspace < self.wm.workspace_count() {
            true => Ok(()),
            false => Err(format!("there is no workspace {workspace}").into()),
        }
    }

    /// The output of a name, or the primary one without a name.
    fn ipc_output(&self, name: Option<&str>) -> Result<(OutputId, &Output), Fail> {
        let named = |output: &&Output| name.is_none_or(|name| output.name == name);
        let output = self.outputs.iter().find(named);
        let output = output.ok_or_else(|| fail("not-found", "there is no such output"))?;
        Ok((output.id, output))
    }

    /// Another output, where the backend can make one up.
    fn add_headless(&mut self, size: Size, scale: Scale) -> Result<Value, Fail> {
        if size.is_empty() {
            return Err("no such size".into());
        }
        let Backend::Headless(headless) = &mut self.backend else {
            return Err("only outputs that show nothing can be made up".into());
        };
        let head = headless.add(size, scale);
        let name = head.name.clone();
        self.add_output(head);
        Ok(name.into())
    }

    /// A key going down or up, named, or by the symbol it is to type:
    /// the key of the layout in use that types it, with Shift if it
    /// takes Shift. Shift is held down only while the key goes down, so
    /// that it is typed as it is asked to be however the program reads
    /// it, and is left alone when it is down already.
    fn ipc_key(
        &mut self,
        key: Option<KeyName>,
        keysym: Option<u32>,
        pressed: bool,
        keyboard: Option<u32>,
    ) -> Result<(), Fail> {
        let (code, shift) = match (key, keysym) {
            (Some(KeyName::Code(code)), None) => (code, false),
            (Some(KeyName::Name(key)), None) => (key_code(&key)?, false),
            (None, Some(sym)) => self
                .seat
                .keyboard
                .typing(sym)
                .ok_or("no key of the layout in use types that")?,
            _ => return Err(fail("bad-request", "a `key` or a `keysym`, one of them")),
        };
        let shift = shift && pressed && !self.seat.keyboard.mods().shift;
        let key = |state: &mut State, code, pressed| {
            let time = state.time_ms();
            match keyboard {
                Some(device) => state.device_key(device, time, code, pressed),
                None => state.keyboard_key(time, code, pressed),
            }
        };
        if shift {
            key(self, SHIFT, true);
        }
        key(self, code, pressed);
        if shift {
            key(self, SHIFT, false);
        }
        Ok(())
    }

    fn remove_headless(&mut self, name: &str) -> Result<(), Fail> {
        let (id, _) = self.ipc_output(Some(name))?;
        if self.outputs.len() == 1 {
            return Err("the last output stays".into());
        }
        let Backend::Headless(headless) = &mut self.backend else {
            return Err("only outputs that show nothing can be taken away".into());
        };
        headless.remove(id);
        self.remove_output(id);
        Ok(())
    }
}

const SHIFT: u32 = 42;

/// The evdev code of a named key, or of one given by its code.
fn key_code(name: &str) -> Result<u32, Fail> {
    const ROWS: [(&str, u32); 4] = [
        ("1234567890-=", 2),
        ("qwertyuiop[]", 16),
        ("asdfghjkl;'`", 30),
        ("zxcvbnm,./", 44),
    ];
    let named = match name {
        "esc" => 1,
        "backspace" => 14,
        "tab" => 15,
        "enter" => 28,
        "ctrl" => 29,
        "shift" => SHIFT,
        "\\" => 43,
        "alt" => 56,
        "space" => 57,
        "f11" => 87,
        "f12" => 88,
        "home" => 102,
        "up" => 103,
        "pageup" => 104,
        "left" => 105,
        "right" => 106,
        "end" => 107,
        "down" => 108,
        "pagedown" => 109,
        "delete" => 111,
        "super" => 125,
        _ => 0,
    };
    let function = name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok());
    let mut chars = name.chars();
    let code = match (named, function, chars.next(), chars.next()) {
        (0, Some(number @ 1..=10), _, _) => Some(58 + number),
        (0, _, Some(c), None) => ROWS.iter().find_map(|(row, first)| {
            let index = row.chars().position(|other| other == c)?;
            Some(first + index as u32)
        }),
        (0, _, _, _) => name.parse().ok(),
        (named, _, _, _) => Some(named),
    };
    code.ok_or_else(|| format!("there is no key `{name}`").into())
}

/// The key and whether Shift is needed to type a character on a US layout.
fn char_key(c: char) -> Option<(u32, bool)> {
    const SHIFTED: &str = "!@#$%^&*()_+QWERTYUIOP{}ASDFGHJKL:\"~ZXCVBNM<>?|";
    const PLAIN: &str = "1234567890-=qwertyuiop[]asdfghjkl;'`zxcvbnm,./\\";
    let (c, shift) = match SHIFTED.chars().position(|other| other == c) {
        Some(index) => (PLAIN.chars().nth(index)?, true),
        None => (c, false),
    };
    let name = match c {
        ' ' => "space".to_string(),
        '\n' => "enter".to_string(),
        '\t' => "tab".to_string(),
        c => c.to_string(),
    };
    Some((key_code(&name).ok()?, shift))
}
