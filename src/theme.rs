//! The colours of what the compositor draws itself: title bars, menus,
//! tooltips, the task switcher. They are not the compositor's to decide:
//! the interface says which they are, on the compositor's own socket
//! ([`crate::ipc`]), so that what is drawn here and what it draws go
//! together. Until it has, they are the dark ones that are built in.

use serde::Deserialize;

use crate::state::State;

/// A colour: red, green and blue. Written `"#rrggbb"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Rgb(pub [u8; 3]);

impl TryFrom<String> for Rgb {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6);
        let value = hex.and_then(|hex| u32::from_str_radix(hex, 16).ok());
        let value = value.ok_or_else(|| format!("`{text}` is not a colour like \"#1e2026\""))?;
        Ok(Self::hex(value))
    }
}

impl Rgb {
    pub const fn hex(value: u32) -> Self {
        Self([(value >> 16) as u8, (value >> 8) as u8, value as u8])
    }

    /// As the renderer has colours: from 0 to 1, with how opaque it is.
    pub fn alpha(self, alpha: f32) -> [f32; 4] {
        let [red, green, blue] = self.0.map(|channel| f32::from(channel) / 255.0);
        [red, green, blue, alpha]
    }

    /// The same colour two fifths of the way to white, such as the
    /// accent made pale.
    pub fn pale(self) -> Self {
        Self(
            self.0
                .map(|channel| channel + ((255 - u16::from(channel)) * 2 / 5) as u8),
        )
    }
}

/// The colours everything the compositor draws itself is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    /// Light text on dark, or the other way around.
    pub dark: bool,
    /// Behind everything, where no window or wallpaper is yet: black in
    /// both built-in themes, so that a session starts in the dark the
    /// wallpaper comes out of, however light the rest of the theme.
    pub background: Rgb,
    /// What menus, tooltips and the task switcher are made of.
    pub surface: Rgb,
    pub text: Rgb,
    /// Text that matters less, and less still.
    pub text_dim: Rgb,
    pub text_faint: Rgb,
    /// What is chosen or switched on.
    pub accent: Rgb,
    /// Text that can be pressed.
    pub link: Rgb,
    /// What cannot be undone.
    pub danger: Rgb,
    /// The title bar and borders of the window that has the focus, and
    /// of the others.
    pub frame: Rgb,
    pub frame_inactive: Rgb,
}

impl Theme {
    pub const fn dark() -> Self {
        Self {
            dark: true,
            background: Rgb::hex(0x000000),
            surface: Rgb::hex(0x1e2026),
            text: Rgb::hex(0xeeeeee),
            text_dim: Rgb::hex(0xc8ccd6),
            text_faint: Rgb::hex(0x9aa0ad),
            accent: Rgb::hex(0x4d7ad9),
            link: Rgb::hex(0x7ab8ff),
            danger: Rgb::hex(0xe0605a),
            frame: Rgb::hex(0x2b303b),
            frame_inactive: Rgb::hex(0x23262e),
        }
    }

    pub const fn light() -> Self {
        Self {
            dark: false,
            background: Rgb::hex(0x000000),
            surface: Rgb::hex(0xf4f5f7),
            text: Rgb::hex(0x1d2026),
            text_dim: Rgb::hex(0x4a505c),
            text_faint: Rgb::hex(0x767d8c),
            accent: Rgb::hex(0x3b6fd6),
            link: Rgb::hex(0x1f5fd0),
            danger: Rgb::hex(0xd64540),
            frame: Rgb::hex(0xe5e8ee),
            frame_inactive: Rgb::hex(0xf0f2f5),
        }
    }

    /// What is laid over something to set it off a little: the colour
    /// that is further from the surface.
    pub fn overlay(&self) -> Rgb {
        match self.dark {
            true => Rgb::hex(0xffffff),
            false => Rgb::hex(0x000000),
        }
    }
}

/// A theme as it is told: whether it is dark, and any of the colours.
/// What it does not say it has from the built-in one that is as dark.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Told {
    dark: bool,
    background: Option<Rgb>,
    surface: Option<Rgb>,
    text: Option<Rgb>,
    text_dim: Option<Rgb>,
    text_faint: Option<Rgb>,
    accent: Option<Rgb>,
    link: Option<Rgb>,
    danger: Option<Rgb>,
    frame: Option<Rgb>,
    frame_inactive: Option<Rgb>,
}

impl Theme {
    /// Makes sense of a theme written as JSON, like
    /// `{"dark": false, "accent": "#2f7d6b"}`. The
    /// error says what is wrong with it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let told: Told = serde_json::from_str(text).map_err(|err| err.to_string())?;
        let base = match told.dark {
            true => Self::dark(),
            false => Self::light(),
        };
        Ok(Self {
            dark: told.dark,
            background: told.background.unwrap_or(base.background),
            surface: told.surface.unwrap_or(base.surface),
            text: told.text.unwrap_or(base.text),
            text_dim: told.text_dim.unwrap_or(base.text_dim),
            text_faint: told.text_faint.unwrap_or(base.text_faint),
            accent: told.accent.unwrap_or(base.accent),
            link: told.link.unwrap_or(base.link),
            danger: told.danger.unwrap_or(base.danger),
            frame: told.frame.unwrap_or(base.frame),
            frame_inactive: told.frame_inactive.unwrap_or(base.frame_inactive),
        })
    }
}

impl State {
    /// Everything the compositor draws itself is in these colours from
    /// now on.
    pub fn set_theme(&mut self, theme: Theme) {
        if self.theme == theme {
            return;
        }
        tracing::debug!(?theme, "told the colours to draw in");
        self.theme = theme;
        // The colour behind the windows is nothing a frame is compared by.
        for output in &mut self.outputs {
            output.tracker.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_theme_does_not_say_it_has_from_the_one_that_is_as_dark() {
        let paper =
            Theme::parse(r##"{"dark": false, "surface": "#ffffff", "textDim": "#000000"}"##);
        let expected = Theme {
            surface: Rgb::hex(0xffffff),
            text_dim: Rgb::hex(0),
            ..Theme::light()
        };
        assert_eq!(paper, Ok(expected));
        assert_eq!(Theme::parse(r#"{"dark": true}"#), Ok(Theme::dark()));
        // It is dark or it is light, and has to say which.
        assert!(Theme::parse("{}").unwrap_err().contains("dark"));
        let error = |text: &str| Theme::parse(text).unwrap_err();
        assert!(error(r#"{"dark": true, "surface": "blue"}"#).contains("not a colour"));
        assert!(error(r##"{"dark": true, "surfcae": "#000000"}"##).contains("surfcae"));
    }

    #[test]
    fn what_is_laid_over_a_surface_sets_it_off() {
        assert_eq!(Theme::dark().overlay(), Rgb::hex(0xffffff));
        // What is laid over a light surface darkens it.
        let light = Theme::light();
        assert_eq!(light.overlay(), Rgb::hex(0));
    }
}
