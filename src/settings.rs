//! What is decided for each output: its scale, how often it shows a new
//! picture, which way round it is turned, whether it is sent HDR, where
//! it is among the others and whether it is the first of them.
//!
//! Unlike the configuration ([`crate::config`]), this changes while the
//! compositor runs, and the compositor is the one that writes it down:
//! the file is named on the command line, read before the first monitor
//! is lit and written whenever what it holds is to be kept. Whoever
//! changes anything, the interface mostly, changes it for a while first
//! ([`TRIAL`]): a monitor that shows nothing in what it was asked for
//! leaves nobody able to take the change back, so what is not said to be
//! kept by then is as it was again.
//!
//! An output is known by what the monitor says it is, so that a monitor
//! keeps what was decided for it whichever connector it is on, and by
//! its name where the monitor says nothing or the file was written by
//! hand: `eDP-1`, `DP-1`.
//!
//! The layouts of the keyboards are kept here too: those of every
//! keyboard, and those of any keyboard that has layouts of its own, by
//! its name. They are not tried first, since a keyboard that types
//! something else is no reason to be unable to go back: what is
//! decided of them is kept at once.
//!
//! So are those of the touchpads and of the mice: one set for every
//! touchpad and one for every other mouse, in the words libinput has for
//! what it can be asked. A device that cannot do something does what it
//! does anyway.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use protocols::wayland::wl_output::Transform;
use serde::{Deserialize, Serialize};

use crate::geometry::Scale;

/// How long what is tried stays without being said to be kept.
pub const TRIAL: Duration = Duration::from_secs(15);

/// What an output that can show HDR is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Hdr {
    /// Whether it is sent HDR at all.
    pub enabled: bool,
    /// How bright plain white is then, in candela per square metre:
    /// everything that is not a highlight is as bright as this makes it.
    pub white: u32,
}

impl Hdr {
    /// The dimmest and the brightest plain white can be asked to be, in
    /// candela per square metre.
    pub const WHITE: (u32, u32) = (80, 1000);
}

impl Default for Hdr {
    fn default() -> Self {
        Self {
            enabled: false,
            // What BT.2408 puts plain white at.
            white: 203,
        }
    }
}

/// What is decided for one output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Output {
    /// Physical pixels to the logical one, where the backend leaves a
    /// choice. Without it, what the backend picks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<Scale>,
    /// How many times a second the monitor shows a new picture, of the
    /// rates it has at its size: the closest to this. Without it, what
    /// the monitor prefers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh: Option<u32>,
    /// How far the picture is turned clockwise on the monitor, in
    /// degrees, for one that stands on its side or upside down: 0, 90,
    /// 180 or 270.
    #[serde(skip_serializing_if = "is_zero")]
    pub rotation: u16,
    pub hdr: Hdr,
    /// Where its top left corner is among the outputs, in logical
    /// pixels. Without it, to the right of the others.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<[i32; 2]>,
    /// It is the first of the outputs, which is the one that is meant
    /// where none is. Without one that says so, the first to be found.
    pub primary: bool,
}

/// A number that has to be in a range, or the error that says so.
pub fn within<T: PartialOrd + std::fmt::Display>(
    name: &str,
    value: T,
    (low, high): (T, T),
) -> Result<(), String> {
    match value >= low && value <= high {
        true => Ok(()),
        false => Err(format!(
            "{name} is {value}, and has to be from {low} to {high}"
        )),
    }
}

impl Output {
    /// Whether every number is one that can be: the error names the
    /// output and what is wrong with it.
    pub fn check(&self, name: &str) -> Result<(), String> {
        if let Some(scale) = self.scale {
            within(&format!("outputs.{name}.scale"), scale, Scale::RANGE)?;
        }
        if let Some(refresh) = self.refresh {
            within(&format!("outputs.{name}.refresh"), refresh, (1, 1000))?;
        }
        if !matches!(self.rotation, 0 | 90 | 180 | 270) {
            let rotation = self.rotation;
            return Err(format!(
                "outputs.{name}.rotation is {rotation}, and has to be 0, 90, 180 or 270"
            ));
        }
        let white = format!("outputs.{name}.hdr.white");
        within(&white, self.hdr.white, Hdr::WHITE)
    }

    /// Which way round what is drawn for it is put in its buffers, as
    /// `wl_output` says it.
    pub fn transform(&self) -> Transform {
        match self.rotation {
            90 => Transform::_90,
            180 => Transform::_180,
            270 => Transform::_270,
            _ => Transform::Normal,
        }
    }
}

fn is_zero(rotation: &u16) -> bool {
    *rotation == 0
}

/// What the keys of a keyboard mean, in the names xkb has for it. Each
/// that is left empty is what the environment says (`XKB_DEFAULT_RULES`
/// and so on), and failing that what xkb takes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Keyboard {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub rules: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// The layouts, with commas between: `us,ru`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub layout: String,
    /// A variant for each of the layouts, in the same order: `,phonetic`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub variant: String,
    /// The options, with commas between: `grp:alt_shift_toggle`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub options: String,
}

impl Keyboard {
    /// The names as they hold, with what the environment says for
    /// those left empty.
    pub fn in_effect(&self) -> Self {
        let or_asked = |said: &str, name: &str| match said {
            "" => std::env::var(name).unwrap_or_default(),
            said => said.to_string(),
        };
        Self {
            rules: or_asked(&self.rules, "XKB_DEFAULT_RULES"),
            model: or_asked(&self.model, "XKB_DEFAULT_MODEL"),
            layout: or_asked(&self.layout, "XKB_DEFAULT_LAYOUT"),
            variant: or_asked(&self.variant, "XKB_DEFAULT_VARIANT"),
            options: or_asked(&self.options, "XKB_DEFAULT_OPTIONS"),
        }
    }
}

/// How the pointer speeds up as the hand moves faster.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Accel {
    /// The faster the hand, the further the pointer goes for the same
    /// distance.
    Adaptive,
    /// The same distance for the same distance, however fast.
    Flat,
}

/// What on a touchpad scrolls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scrolling {
    /// Two fingers moving together.
    TwoFinger,
    /// One finger along the right or the bottom edge.
    Edge,
}

/// Which button a touchpad that is pressed down as a whole clicks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Clicking {
    /// The one under the finger: the bottom right corner is the right
    /// button, the middle of the bottom edge the middle one.
    ButtonAreas,
    /// The one for as many fingers as are on it: two are the right
    /// button, three the middle one.
    Clickfinger,
}

/// Whether a touchpad is listened to at all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SendEvents {
    #[default]
    Enabled,
    Disabled,
    /// Not while a mouse is plugged in.
    DisabledOnExternalMouse,
}

/// What every touchpad does. What is left out of the file is what the
/// touchpad does by itself, but for tapping and natural scrolling, which
/// are on.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Touchpad {
    /// A tap is a click: one finger the left button, two the right one
    /// and three the middle one.
    pub tap: bool,
    /// A tap with the finger left on the touchpad holds the button down
    /// while the finger moves, to drag.
    pub tap_drag: bool,
    /// What is scrolled follows the fingers, as on a phone.
    pub natural_scroll: bool,
    /// How fast the pointer goes, from -1 to 1; 0 is what libinput takes.
    pub speed: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accel: Option<Accel>,
    /// The touchpad is not listened to for a moment after a key is typed,
    /// so that a palm on it does not move the pointer.
    pub disable_while_typing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scroll: Option<Scrolling>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub click: Option<Clicking>,
    pub send_events: SendEvents,
}

impl Default for Touchpad {
    fn default() -> Self {
        Self {
            tap: true,
            tap_drag: true,
            natural_scroll: true,
            speed: 0.0,
            accel: None,
            disable_while_typing: true,
            scroll: None,
            click: None,
            send_events: SendEvents::Enabled,
        }
    }
}

/// What every mouse does, and everything else that moves the pointer
/// and is not a touchpad: a trackball, the stick in a keyboard.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Mouse {
    /// How fast the pointer goes, from -1 to 1.
    pub speed: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accel: Option<Accel>,
    /// The wheel scrolls the other way: what is scrolled follows it.
    pub natural_scroll: bool,
    /// The buttons are the other way round, for the left hand.
    pub left_handed: bool,
}

/// What the touchpads and the mice do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pointers {
    pub touchpad: Touchpad,
    pub mouse: Mouse,
}

impl Pointers {
    /// Whether every number is one that can be.
    pub fn check(&self) -> Result<(), String> {
        within("touchpad.speed", self.touchpad.speed, (-1.0, 1.0))?;
        within("mouse.speed", self.mouse.speed, (-1.0, 1.0))
    }
}

/// The file as it is written.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
struct File {
    outputs: BTreeMap<String, Output>,
    #[serde(skip_serializing_if = "is_default")]
    keyboard: Keyboard,
    /// Keyboards with layouts of their own, by their names.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    keyboards: BTreeMap<String, Keyboard>,
    #[serde(skip_serializing_if = "is_default")]
    touchpad: Touchpad,
    #[serde(skip_serializing_if = "is_default")]
    mouse: Mouse,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// What is decided for every output anything is decided for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// The file it is kept in, if it is kept anywhere.
    path: Option<PathBuf>,
    /// The scale the command line has for every output, which comes
    /// before what is decided for each and is never written down.
    scale: Option<Scale>,
    /// What is kept: what the file says.
    kept: BTreeMap<String, Output>,
    /// What holds now, which is the same unless something is tried.
    now: BTreeMap<String, Output>,
    /// When what is tried is given up, while anything is.
    until: Option<Instant>,
    /// What the keys of every keyboard mean.
    keyboard: Keyboard,
    /// What those of keyboards that are not like the others mean, by
    /// their names.
    keyboards: BTreeMap<String, Keyboard>,
    pointers: Pointers,
}

impl Settings {
    /// Reads the file, which need not be there yet: it is where what is
    /// kept goes from then on. The error says what is wrong and where.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(err.to_string()),
        };
        let mut settings = Self::parse(&text)?;
        settings.path = Some(path.to_path_buf());
        Ok(settings)
    }

    /// Makes sense of the text of a file.
    pub fn parse(text: &str) -> Result<Self, String> {
        // The error of the parser names the line and shows it.
        let file: File = toml::from_str(text).map_err(|err| err.to_string())?;
        for (name, output) in &file.outputs {
            output.check(name)?;
        }
        let pointers = Pointers {
            touchpad: file.touchpad,
            mouse: file.mouse,
        };
        pointers.check()?;
        Ok(Self {
            now: file.outputs.clone(),
            kept: file.outputs,
            keyboard: file.keyboard,
            keyboards: file.keyboards,
            pointers,
            ..Self::default()
        })
    }

    /// The same with a scale that every output has whatever is decided
    /// for it.
    pub fn with_scale(self, scale: Option<Scale>) -> Self {
        Self { scale, ..self }
    }

    /// What is decided for an output: what is said of the monitor it
    /// is, or else of its name, or else nothing.
    pub fn of(&self, key: &str, name: &str) -> Output {
        let said = self.now.get(key).or_else(|| self.now.get(name));
        let decided = said.copied().unwrap_or_default();
        Output {
            scale: self.scale.or(decided.scale),
            ..decided
        }
    }

    /// Decides something else for an output, for a while. Only one
    /// output is the first.
    pub fn try_out(&mut self, key: &str, decided: Output) {
        if decided.primary {
            for other in self.now.values_mut() {
                other.primary = false;
            }
        }
        self.now.insert(key.to_string(), decided);
        self.until = Some(Instant::now() + TRIAL);
    }

    /// How long what is tried still stays, if anything is.
    pub fn trying(&self) -> Option<Duration> {
        let until = self.until?;
        Some(until.saturating_duration_since(Instant::now()))
    }

    /// When what is tried is given up.
    pub fn deadline(&self) -> Option<Instant> {
        self.until
    }

    /// What is tried is as it was again. Returns whether anything was.
    pub fn revert(&mut self) -> bool {
        self.now.clone_from(&self.kept);
        self.until.take().is_some()
    }

    /// What holds now is what is kept, and is written down where there
    /// is a file for it. It holds whether or not that could be done.
    pub fn keep(&mut self) -> Result<(), String> {
        self.kept.clone_from(&self.now);
        self.until = None;
        self.write()
    }

    /// What the keys of a keyboard mean: of the one by that name if it
    /// has layouts of its own, of every keyboard for `None`.
    pub fn keyboard(&self, name: Option<&str>) -> Option<&Keyboard> {
        match name {
            None => Some(&self.keyboard),
            Some(name) => self.keyboards.get(name),
        }
    }

    /// The keyboards that have layouts of their own, by their names.
    pub fn own_keyboards(&self) -> &BTreeMap<String, Keyboard> {
        &self.keyboards
    }

    /// Decides what the keys of a keyboard mean, or for one by name that
    /// it means what every keyboard does again with `None`; kept at once,
    /// as far as that can be done.
    pub fn set_keyboard(
        &mut self,
        name: Option<&str>,
        keyboard: Option<Keyboard>,
    ) -> Result<(), String> {
        match (name, keyboard) {
            (None, keyboard) => self.keyboard = keyboard.unwrap_or_default(),
            (Some(name), Some(keyboard)) => drop(self.keyboards.insert(name.to_string(), keyboard)),
            (Some(name), None) => drop(self.keyboards.remove(name)),
        }
        self.write()
    }

    /// What the touchpads and the mice do.
    pub fn pointers(&self) -> &Pointers {
        &self.pointers
    }

    /// Decides what the touchpads and the mice do, if it can be; kept at
    /// once, as far as that can be done.
    pub fn set_pointers(&mut self, pointers: Pointers) -> Result<(), String> {
        pointers.check()?;
        self.pointers = pointers;
        self.write()
    }

    /// Writes down what is kept, where there is a file for it.
    fn write(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let file = File {
            outputs: self.kept.clone(),
            keyboard: self.keyboard.clone(),
            keyboards: self.keyboards.clone(),
            touchpad: self.pointers.touchpad.clone(),
            mouse: self.pointers.mouse.clone(),
        };
        let text = toml::to_string(&file).map_err(|err| err.to_string())?;
        // Whole or not at all: one that reads it while it is written
        // reads the one before.
        let beside = path.with_extension("toml.new");
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&beside, text))
            .and_then(|()| std::fs::rename(&beside, path));
        written.map_err(|err| format!("{}: {err}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Settings {
        Settings::parse(text).unwrap()
    }

    #[test]
    fn the_example_is_a_file_that_can_be_read() {
        let settings = parse(include_str!("../outputs.example.toml"));
        assert!(settings.of("eDP-1", "eDP-1").hdr.enabled);
        assert_eq!(settings.of("DP-1", "DP-1").refresh, Some(144));
        assert_eq!(settings.keyboard(None).unwrap().layout, "us,ru");
        assert_eq!(settings.own_keyboards().len(), 1);
        let pointers = settings.pointers();
        assert_eq!(pointers.touchpad.click, Some(Clicking::Clickfinger));
        assert_eq!(
            pointers.touchpad.send_events,
            SendEvents::DisabledOnExternalMouse
        );
        assert_eq!(pointers.mouse.accel, Some(Accel::Flat));
    }

    #[test]
    fn each_output_has_a_scale_a_rate_and_hdr_of_its_own() {
        let text = r#"
            [outputs.eDP-1]
            scale = 2

            [outputs.DP-1]
            refresh = 144

            [outputs.DP-1.hdr]
            enabled = true
            white = 250

            [outputs.HDMI-A-1]
            hdr.enabled = true
            position = [-1920, 0]
            primary = true
        "#;
        let settings = parse(text);
        let of = |name: &str| settings.of(name, name);
        let inner = of("eDP-1");
        assert_eq!(
            (inner.scale, inner.hdr),
            (Some(Scale::whole(2)), Hdr::default())
        );
        // The monitor is left to what it prefers.
        assert_eq!(inner.refresh, None);
        let outer = of("DP-1");
        assert_eq!((outer.scale, outer.refresh), (None, Some(144)));
        assert_eq!(
            outer.hdr,
            Hdr {
                enabled: true,
                white: 250
            }
        );
        // On its own it is as bright as the standard says.
        let left = of("HDMI-A-1");
        assert_eq!(left.hdr.white, 203);
        // Where it is among the others, and that it is the first. The
        // others go where there is room, and none of them is the one.
        assert_eq!((left.position, left.primary), (Some([-1920, 0]), true));
        assert_eq!((outer.position, outer.primary), (None, false));
        // One the file says nothing of has nothing decided for it: HDR is
        // off until asked for.
        assert_eq!(of("DP-2"), Output::default());
        assert!(!parse("").of("eDP-1", "eDP-1").hdr.enabled);
    }

    #[test]
    fn a_monitor_is_known_by_what_it_says_it_is_before_its_name() {
        let text = r#"
            [outputs."DEL U2720Q 7XK"]
            scale = 1.5

            [outputs.DP-1]
            scale = 2
        "#;
        let settings = parse(text);
        assert_eq!(
            settings.of("DEL U2720Q 7XK", "DP-1").scale,
            "1.5".parse().ok()
        );
        // Another monitor on the same connector, and the same monitor
        // on another.
        assert_eq!(
            settings.of("AOC 2490 1", "DP-1").scale,
            Some(Scale::whole(2))
        );
        assert_eq!(
            settings.of("DEL U2720Q 7XK", "DP-2").scale,
            "1.5".parse().ok()
        );
        // The scale of the command line comes before either.
        let forced = settings.with_scale(Some(Scale::ONE));
        assert_eq!(forced.of("DEL U2720Q 7XK", "DP-1").scale, Some(Scale::ONE));
        assert_eq!(forced.of("LEN 40A0", "eDP-1").scale, Some(Scale::ONE));
    }

    #[test]
    fn what_makes_no_sense_is_said_and_where() {
        let error = |text: &str| Settings::parse(text).unwrap_err();
        assert!(error("[outputs.DP-1]\nscale = 0").contains("outputs.DP-1.scale is 0"));
        assert!(error("[outputs.DP-1]\nrefresh = 0").contains("outputs.DP-1.refresh is 0"));
        assert!(error("[outputs.DP-1.hdr]\nwhite = 20").contains("outputs.DP-1.hdr.white"));
        assert!(error("[outputs.DP-1]\nscael = 2").contains("scael"));
        // Nothing is said for all of them at once, and nothing else is
        // in this file.
        assert!(error("scale = 2").contains("scale"));
        assert!(error("[workspaces]\ncount = 4").contains("workspaces"));
        assert!(error("[keyboard]\nlayuot = \"us\"").contains("layuot"));
        assert!(error("[touchpad]\nspeed = 1.5").contains("touchpad.speed is 1.5"));
        assert!(error("[mouse]\naccel = \"fast\"").contains("fast"));
    }

    #[test]
    fn the_pointers_are_kept_at_once() {
        let dir = std::env::temp_dir().join(format!("oriel-pointers-{}", std::process::id()));
        let path = dir.join("outputs.toml");
        let mut settings = Settings::load(&path).unwrap();
        // Unless the file says otherwise, a tap is a click and what is
        // scrolled follows the fingers; a mouse is as libinput has it.
        let touchpad = &settings.pointers().touchpad;
        assert!(touchpad.tap && touchpad.natural_scroll);
        assert_eq!(settings.pointers().mouse, Mouse::default());

        let pointers = Pointers {
            touchpad: Touchpad {
                tap: false,
                scroll: Some(Scrolling::Edge),
                ..Touchpad::default()
            },
            mouse: Mouse {
                speed: -0.5,
                left_handed: true,
                ..Mouse::default()
            },
        };
        settings.set_pointers(pointers.clone()).unwrap();
        // What cannot be is not decided.
        let mut faster = pointers.clone();
        faster.mouse.speed = 2.0;
        assert!(settings.set_pointers(faster).is_err());
        assert_eq!(Settings::load(&path).unwrap().pointers(), &pointers);
        // As built in, they are not written down.
        settings.set_pointers(Pointers::default()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("touchpad") && !text.contains("mouse"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_keyboards_are_kept_at_once() {
        let dir = std::env::temp_dir().join(format!("oriel-keyboards-{}", std::process::id()));
        let path = dir.join("outputs.toml");
        let mut settings = Settings::load(&path).unwrap();
        assert_eq!(settings.keyboard(None), Some(&Keyboard::default()));
        assert_eq!(settings.keyboard(Some("usb-keyboard")), None);

        let russian = Keyboard {
            layout: "us,ru".to_string(),
            options: "grp:alt_shift_toggle".to_string(),
            ..Keyboard::default()
        };
        let german = Keyboard {
            layout: "de".to_string(),
            ..Keyboard::default()
        };
        settings.set_keyboard(None, Some(russian.clone())).unwrap();
        settings
            .set_keyboard(Some("usb-keyboard"), Some(german.clone()))
            .unwrap();
        // While an output is only tried, what is written of the outputs
        // is what was kept of them.
        settings.try_out(
            "DP-1",
            Output {
                primary: true,
                ..Output::default()
            },
        );
        settings
            .set_keyboard(Some("other-keyboard"), Some(german.clone()))
            .unwrap();
        settings.set_keyboard(Some("other-keyboard"), None).unwrap();

        let read = Settings::load(&path).unwrap();
        assert_eq!(read.keyboard(None), Some(&russian));
        assert_eq!(read.keyboard(Some("usb-keyboard")), Some(&german));
        assert_eq!(read.own_keyboards().len(), 1);
        assert!(!read.of("DP-1", "DP-1").primary);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_is_tried_is_kept_only_when_that_is_said() {
        let dir = std::env::temp_dir().join(format!("oriel-settings-{}", std::process::id()));
        let path = dir.join("deeper").join("outputs.toml");
        // No file yet: nothing is decided, and this is where it goes.
        let mut settings = Settings::load(&path).unwrap();
        assert_eq!(settings.of("DP-1", "DP-1"), Output::default());
        assert_eq!(settings.trying(), None);

        let wanted = Output {
            scale: "1.25".parse().ok(),
            refresh: Some(144),
            primary: true,
            ..Output::default()
        };
        settings.try_out("DEL U2720Q 7XK", wanted);
        assert_eq!(settings.of("DEL U2720Q 7XK", "DP-1"), wanted);
        assert!(settings.trying().is_some_and(|left| left <= TRIAL));
        assert!(!path.exists());
        // Given up, it is as it was.
        assert!(settings.revert());
        assert_eq!(settings.of("DEL U2720Q 7XK", "DP-1"), Output::default());
        assert!(settings.trying().is_none() && !settings.revert());

        settings.try_out("DEL U2720Q 7XK", wanted);
        settings.keep().unwrap();
        assert_eq!(settings.trying(), None);
        // Another one that is the first leaves this one not to be, and
        // going back from that goes back to what was kept.
        let other = Output {
            primary: true,
            position: Some([-1280, 0]),
            ..Output::default()
        };
        settings.try_out("eDP-1", other);
        assert!(!settings.of("DEL U2720Q 7XK", "DP-1").primary);
        settings.revert();
        assert_eq!(settings.of("DEL U2720Q 7XK", "DP-1"), wanted);
        assert_eq!(settings.of("eDP-1", "eDP-1"), Output::default());

        // What was kept is what the next one to start reads.
        let read = Settings::load(&path).unwrap();
        assert_eq!(read.of("DEL U2720Q 7XK", "DP-3"), wanted);
        assert_eq!(read, settings);
        let _ = std::fs::remove_dir_all(dir);
    }
}
