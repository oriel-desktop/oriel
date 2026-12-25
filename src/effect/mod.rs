//! Effects: what something does for a moment as it comes or goes. A
//! window that opens may grow into place, a menu or a panel of the
//! interface may fade.
//!
//! An effect is a record: a name, how long it takes, how far it can
//! carry what it happens to, and a few lines of shader that say what it
//! looks like at each moment. All of them are built in, and nothing else
//! in the compositor knows one effect from another.
//!
//! Which of them is used for what is not the compositor's to decide
//! either. For windows, its own menus and what a lock showed it has what
//! is usual ([`Chosen`]), and the interface says otherwise on the
//! compositor's own socket ([`crate::ipc`]), as it does where its bar is,
//! which is where a window goes when it is minimized. A layer surface or
//! a popup says for itself how it comes and goes, through
//! `oriel-surface-effect-v1` ([`crate::protocol::surface_effect`]), and
//! without that it comes and goes at once.
//!
//! # What the shader of an effect is
//!
//! GLSL ES 3.00 that defines two functions and uses nothing but what it
//! is handed, since the same text is part of both the vertex and the
//! fragment shader of whatever is drawn in the effect:
//!
//! ```glsl
//! // How what comes or goes is shaped at a moment. `t` runs from 0 to
//! // 1; `leaving` says that it is going instead of coming. `size`
//! // scales it about its middle, `shift` moves it, in logical pixels,
//! // and `shown` is how much of it shows, from 0 to 1. They start out
//! // as 1, 0 and 1: nothing happening.
//! void effect_shape(float t, bool leaving,
//!                   inout vec2 size, inout vec2 shift, inout float shown);
//!
//! // How much of one pixel shows, from 0 to 1. `shown` is what
//! // effect_shape said; `at` is where the pixel is, in logical pixels
//! // from the top left corner of what comes or goes.
//! float effect_pixel(float shown, vec2 at);
//! ```
//!
//! [`PRELUDE`] comes before it, with what effects have in common.
//!
//! All the parts of what an effect happens to (the shadow, the title,
//! every surface of a window) are drawn with it one by one, each moved
//! and faded the same way; they are not put together into one picture
//! first. So an effect costs nothing beyond drawing those parts, and
//! cannot do what takes the whole picture: blur it, bend it, burn it.

use std::time::Duration;

use protocols::oriel_surface_effect_v1::oriel_surface_effect_manager_v1::Effect;
use serde::Deserialize;

use crate::scene::transition::USUAL;
use crate::state::State;

/// Tells the effects apart: the place of one among those there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EffectId(pub u16);

/// One effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectDef {
    pub name: &'static str,
    /// The two functions, as GLSL.
    pub shader: &'static str,
    /// How long it takes, in milliseconds, when windows glide as long as
    /// is usual.
    pub length_ms: u64,
    /// The most it makes anything larger, in hundredths of its size, and
    /// the furthest it moves anything, in logical pixels. What is drawn
    /// anew around something in the effect goes by these: an effect that
    /// goes beyond them leaves traces.
    pub growth: u32,
    pub shift: u32,
}

impl EffectDef {
    pub fn length(&self) -> Duration {
        Duration::from_millis(self.length_ms)
    }
}

/// What comes before the shader of every effect.
pub const PRELUDE: &str = "
// How much of the way in something is at a moment: quick at first when
// coming, slow at first when going.
float effect_near(float t, bool leaving) {
    return leaving ? 1.0 - t * t : 1.0 - pow(1.0 - t, 3.0);
}
";

const fn record(
    name: &'static str,
    shader: &'static str,
    length_ms: u64,
    growth: u32,
    shift: u32,
) -> EffectDef {
    EffectDef {
        name,
        shader,
        length_ms,
        growth,
        shift,
    }
}

/// Sliding in from an edge of the screen and out towards it, which is
/// one shader told which way that is.
macro_rules! slide {
    ($name:literal, $towards:literal) => {
        record(
            $name,
            concat!(
                "const vec2 TOWARDS = ",
                $towards,
                ";\n",
                include_str!("slide.glsl")
            ),
            260,
            0,
            24,
        )
    };
}

/// The effects there are.
pub const BUILTIN: &[EffectDef] = &[
    // Long enough to swing back and forth and come to rest.
    record("jelly", include_str!("jelly.glsl"), 520, 20, 0),
    record("zoom", include_str!("zoom.glsl"), 220, 0, 0),
    record("fade", include_str!("fade.glsl"), 200, 0, 0),
    record("dissolve", include_str!("dissolve.glsl"), 420, 0, 0),
    slide!("slide-bottom", "vec2(0.0, 1.0)"),
    slide!("slide-top", "vec2(0.0, -1.0)"),
    slide!("slide-left", "vec2(-1.0, 0.0)"),
    slide!("slide-right", "vec2(1.0, 0.0)"),
    // Showier ones, for trying out what effects can do; nothing chooses
    // them unless told to.
    record("pop", include_str!("pop.glsl"), 380, 6, 0),
    record("flip", include_str!("flip.glsl"), 360, 8, 0),
    record("crt", include_str!("crt.glsl"), 420, 0, 0),
    record("drop", include_str!("drop.glsl"), 520, 0, 80),
    // What a lock showed goes so as it is unlocked, unless told otherwise.
    record("rise", include_str!("rise.glsl"), 360, 0, 160),
];

/// The effect that is known by a place among the effects.
pub fn get(id: EffectId) -> Option<&'static EffectDef> {
    BUILTIN.get(usize::from(id.0))
}

/// The effect of a name: `None` for the name that means no effect, an
/// error for a name that is nobody's.
pub fn named(name: &str) -> Result<Option<EffectId>, String> {
    if name == "none" {
        return Ok(None);
    }
    let at = BUILTIN.iter().position(|effect| effect.name == name);
    let at = at.ok_or_else(|| format!("there is no effect called `{name}`"))?;
    Ok(Some(EffectId(at as u16)))
}

/// The effect the protocol's number for one stands for: those of the
/// protocol are the effects there are, in their order, after `none`.
pub fn of_protocol(effect: Effect) -> Option<EffectId> {
    let at = effect.raw().checked_sub(1)?;
    Some(EffectId(at as u16)).filter(|&id| get(id).is_some())
}

/// Windows gliding to where they go, and what comes and goes doing so
/// in an effect, or with `None` at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    /// How long a window takes to glide to a new place and size; zero
    /// for not at all. Everything else that takes a moment takes longer
    /// or shorter along with it.
    pub duration_ms: u64,
    /// What a window does when it opens, and when it closes.
    pub open: Option<EffectId>,
    pub close: Option<EffectId>,
    /// What a window does when it is minimized, and when it is brought
    /// back.
    pub minimize: Option<EffectId>,
    pub restore: Option<EffectId>,
    /// What a menu does when it opens and when it closes.
    pub menu: Option<EffectId>,
    /// What a locked screen does when it is unlocked.
    pub unlock: Option<EffectId>,
}

/// How a surface of a layer or a popup comes and goes, each in an effect
/// or with `None` at once, as its client says, and, for one of a layer,
/// whether it glides when it moves or changes size while it shows, as
/// windows do, rather than being somewhere else at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Coming {
    pub open: Option<EffectId>,
    pub close: Option<EffectId>,
    pub glide: bool,
}

/// What is chosen as it is told: any of it, the effects by their names.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Told {
    duration_ms: Option<u64>,
    open: Option<String>,
    close: Option<String>,
    minimize: Option<String>,
    restore: Option<String>,
    menu: Option<String>,
    unlock: Option<String>,
}

impl Default for Chosen {
    /// What is usual: windows grow a little as they fade in, sink out
    /// of sight towards the bottom of the screen and rise back, a menu
    /// fades, and what a lock showed rises away.
    fn default() -> Self {
        let named = |name: &str| named(name).expect("an effect there is");
        Self {
            duration_ms: USUAL.as_millis() as u64,
            open: named("zoom"),
            close: named("zoom"),
            minimize: named("slide-bottom"),
            restore: named("slide-bottom"),
            menu: named("fade"),
            unlock: named("rise"),
        }
    }
}

impl Chosen {
    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.duration_ms)
    }

    /// Makes sense of what is chosen written as JSON, like
    /// `{"minimize": "slide-top", "restore": "slide-top"}`. What it does
    /// not say is as is usual. The error says what is wrong with it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let told: Told = serde_json::from_str(text).map_err(|err| err.to_string())?;
        let usual = Self::default();
        let duration_ms = told.duration_ms.unwrap_or(usual.duration_ms);
        if duration_ms > 5000 {
            return Err(format!(
                "durationMs is {duration_ms}, and has to be from 0 to 5000"
            ));
        }
        let effect = |what: &str, name: Option<String>, usual: Option<EffectId>| match name {
            Some(name) => named(&name).map_err(|err| format!("{what}: {err}")),
            None => Ok(usual),
        };
        Ok(Self {
            duration_ms,
            open: effect("open", told.open, usual.open)?,
            close: effect("close", told.close, usual.close)?,
            minimize: effect("minimize", told.minimize, usual.minimize)?,
            restore: effect("restore", told.restore, usual.restore)?,
            menu: effect("menu", told.menu, usual.menu)?,
            unlock: effect("unlock", told.unlock, usual.unlock)?,
        })
    }
}

impl State {
    /// What comes and goes from now on does so the way that is chosen.
    /// What is in the middle of an effect finishes it.
    pub fn set_effects(&mut self, chosen: Chosen) {
        if self.chosen != chosen {
            tracing::debug!(?chosen, "told what comes and goes in which effect");
            self.clock.set_glide(chosen.duration());
            self.chosen = chosen;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_chosen_is_as_usual_where_nothing_else_is_said() {
        let usual = Chosen::default();
        assert_eq!(Chosen::parse("{}"), Ok(usual.clone()));
        assert_eq!(
            (usual.open, usual.menu),
            (named("zoom").unwrap(), named("fade").unwrap())
        );
        assert!(usual.open.is_some() && named("none") == Ok(None));
        let told = r#"{"durationMs": 0, "minimize": "slide-top", "restore": "slide-top", "close": "none"}"#;
        let top = named("slide-top").unwrap();
        let expected = Chosen {
            duration_ms: 0,
            close: None,
            minimize: top,
            restore: top,
            ..usual.clone()
        };
        assert_eq!(Chosen::parse(told), Ok(expected.clone()));
        assert!(expected.duration().is_zero());
        let error = |text: &str| Chosen::parse(text).unwrap_err();
        assert!(
            error(r#"{"open": "explode"}"#).contains("open: there is no effect called `explode`")
        );
        assert!(error(r#"{"opne": "zoom"}"#).contains("opne"));
        assert!(error(r#"{"durationMs": 60000}"#).contains("durationMs"));
        // Layers say how they come and go for themselves now.
        assert!(error(r#"{"layers": {}}"#).contains("layers"));
    }

    /// The protocol's effects are the effects there are, each by the same
    /// name, so that one added here and not there, or put in another
    /// place, is caught.
    #[test]
    fn the_protocol_names_every_effect_in_its_place() {
        assert_eq!(of_protocol(Effect::None), None);
        let kebab = |name: String| {
            let mut out = String::new();
            for c in name.chars() {
                if c.is_uppercase() && !out.is_empty() {
                    out.push('-');
                }
                out.push(c.to_ascii_lowercase());
            }
            out
        };
        for (at, effect) in BUILTIN.iter().enumerate() {
            let told = Effect::from_raw(at as u32 + 1).expect("the protocol has it");
            assert_eq!(kebab(format!("{told:?}")), effect.name);
            assert_eq!(of_protocol(told), Some(EffectId(at as u16)));
        }
        assert_eq!(Effect::from_raw(BUILTIN.len() as u32 + 1), None);
    }

    #[test]
    fn each_effect_has_a_name_of_its_own() {
        for (at, effect) in BUILTIN.iter().enumerate() {
            assert_eq!(named(effect.name), Ok(Some(EffectId(at as u16))));
        }
    }
}
