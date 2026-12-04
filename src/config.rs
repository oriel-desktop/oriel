//! The configuration file: what the user has decided about how the
//! compositor looks and behaves, as TOML. It is named on the command
//! line and read once, when the compositor starts; without one,
//! everything is as it is built in.
//!
//! What the file may say is the structs here that are read from it, each
//! with its defaults. A key that is not known is an error, not something
//! to skip: a misspelt setting would otherwise do nothing, quietly.
//!
//! The colours are not among it, nor is what comes and goes in which
//! effect: those are told while it runs ([`crate::theme`],
//! [`crate::effect`]). Nor is anything about the outputs, which changes
//! while it runs and is kept in a file of its own ([`crate::settings`]).

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::settings::within;

/// The cursor the compositor draws. What is not said here is taken from
/// `XCURSOR_THEME` and `XCURSOR_SIZE`, as other programs do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Cursor {
    pub theme: Option<String>,
    /// In logical pixels.
    pub size: Option<i32>,
}

/// How a key that is held types again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Keyboard {
    /// Times a second.
    pub repeat_rate: i32,
    /// Milliseconds before the first time.
    pub repeat_delay: i32,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            repeat_rate: 25,
            repeat_delay: 600,
        }
    }
}

/// The task switcher.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Switcher {
    /// A picture, SVG or PNG, shown faintly on the band behind the
    /// windows, covering all of it.
    pub background: Option<PathBuf>,
}

/// Which graphics card the compositor works on: the one that draws the
/// desktop and drives the monitors connected to it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Gpu {
    /// The card, by the name of its driver (`nvidia`, `i915`, `amdgpu`…),
    /// its PCI address (`0000:01:00.0`) or a device file of it
    /// (`/dev/dri/by-path/pci-0000:01:00.0-card`). It is tried before the
    /// others; the first one with a monitor connected is taken when it is
    /// not said, or when it has none.
    pub card: Option<String>,
}

/// The file as it is written.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct File {
    cursor: Cursor,
    keyboard: Keyboard,
    switcher: Switcher,
    gpu: Gpu,
}

/// Everything the file decides, made sense of.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub cursor: Cursor,
    pub keyboard: Keyboard,
    pub switcher: Switcher,
    pub gpu: Gpu,
}

impl Config {
    /// Reads a file. The error says what is wrong and where.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
        Self::parse(&text)
    }

    /// Makes sense of the text of a file.
    pub fn parse(text: &str) -> Result<Self, String> {
        // The error of the parser names the line and shows it.
        let file: File = toml::from_str(text).map_err(|err| err.to_string())?;
        within("keyboard.repeat_rate", file.keyboard.repeat_rate, (1, 100))?;
        within(
            "keyboard.repeat_delay",
            file.keyboard.repeat_delay,
            (100, 5000),
        )?;
        if let Some(size) = file.cursor.size {
            within("cursor.size", size, (8, 512))?;
        }
        Ok(Self {
            cursor: file.cursor,
            keyboard: file.keyboard,
            switcher: file.switcher,
            gpu: file.gpu,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Config, String> {
        Config::parse(text)
    }

    #[test]
    fn an_empty_file_decides_nothing() {
        assert_eq!(parse("").unwrap(), Config::default());
    }

    #[test]
    fn the_example_is_a_file_that_can_be_read() {
        let text = include_str!("../oriel.example.toml");
        parse(text).unwrap();
    }

    #[test]
    fn the_parts_have_settings_of_their_own() {
        let text = r#"
            [cursor]
            theme = "Adwaita"
            size = 32

            [keyboard]
            repeat_rate = 40
            repeat_delay = 250

        "#;
        let config = parse(text).unwrap();
        // The compositor locks nothing by itself any more, has no menu
        // of its own for the desktop, and hears from the interface when
        // the screen goes dark.
        assert!(parse("[lock]\nafter = 300").is_err());
        assert!(parse("[lock]\nscreen_off_after = 600").is_err());
        assert!(parse("[menu]\napps = []").is_err());
        assert_eq!(config.cursor.theme.as_deref(), Some("Adwaita"));
        assert_eq!(Config::default().gpu.card, None);
        let nvidia = parse("[gpu]\ncard = \"nvidia\"").unwrap();
        assert_eq!(nvidia.gpu.card.as_deref(), Some("nvidia"));
        assert_eq!(config.cursor.size, Some(32));
        assert_eq!(
            (config.keyboard.repeat_rate, config.keyboard.repeat_delay),
            (40, 250)
        );
        // The compositor shows no picture behind the windows any more.
        assert!(parse("wallpaper = \"/usr/share/wall.png\"").is_err());
    }

    #[test]
    fn what_makes_no_sense_is_said_and_where() {
        let error = |text: &str| parse(text).unwrap_err();
        // A key nobody knows, with the line it is on.
        let unknown = error("[keyboard]\nrepeat_rtae = 40\n");
        assert!(
            unknown.contains("repeat_rtae") && unknown.contains("line 2"),
            "{unknown}"
        );
        // The bar and the dock are no longer the compositor's to decide.
        assert!(error("[bar]\nshow_output = true").contains("bar"));
        assert!(error("[dock]\nmode = \"fixed\"").contains("dock"));
        // Nor are the colours: those are told while it runs.
        assert!(error("[appearance]\nmode = \"light\"").contains("appearance"));
        assert!(error("[themes.x]\nsurface = \"#000000\"").contains("themes"));
        assert!(error("[animations]\nopen = \"zoom\"").contains("animations"));
        assert!(error("[effects.burn]\nshader = \"burn.glsl\"").contains("effects"));
        // Nor is anything about the outputs, which is in a file of its
        // own.
        assert!(error("[outputs.DP-1]\nscale = 2").contains("outputs"));
        assert!(error("scale = 2").contains("scale"));
        assert!(error("[hdr]\nenabled = true").contains("hdr"));
        // Nor how many workspaces there are, which the interface asks
        // for while it runs.
        assert!(error("[workspaces]\ncount = 4").contains("workspaces"));
        assert!(error("[keyboard]\nrepeat_rate = 0").contains("keyboard.repeat_rate"));
    }
}
