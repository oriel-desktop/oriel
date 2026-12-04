//! Labels: the text the compositor draws itself, which is the titles of
//! windows and what its menus, its tooltips and the task switcher say.
//! Each is drawn into a texture ([`crate::text`]) when it is first asked
//! for and kept for as long as frames show it.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::geometry::{Scale, Size};
use crate::render::{Renderer, Texture};
use crate::state::State;
use crate::symbol::Symbol;
use crate::text::{Fonts, Run};

pub const TEXT_SIZE: u32 = 13;

/// What a label says and how. Labels with the same key share a texture.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LabelKey {
    pub text: String,
    /// Font size in logical pixels.
    pub size: u32,
    pub color: [u8; 3],
    /// How heavy its strokes are: 400 for regular, 700 for bold.
    pub weight: u16,
    /// The text is cut short to fit this many logical pixels; zero for no
    /// limit.
    pub max_width: i32,
    /// Instead of being cut short, the text goes on in lines below.
    pub wrap: bool,
    /// The text is symbols of the icon font.
    pub symbols: bool,
}

impl LabelKey {
    pub fn new(text: impl Into<String>, color: [u8; 3], max_width: i32) -> Self {
        Self {
            text: text.into(),
            size: TEXT_SIZE,
            color,
            weight: 400,
            max_width: max_width.max(0),
            wrap: false,
            symbols: false,
        }
    }

    /// A symbol of the icon font, filling a square so many logical
    /// pixels large.
    pub fn symbol(symbol: Symbol, size: u32, color: [u8; 3]) -> Self {
        Self {
            size,
            symbols: true,
            ..Self::new(symbol.char(), color, 0)
        }
    }

    /// The same in another font size.
    pub fn size(mut self, size: u32) -> Self {
        self.size = size;
        self
    }

    /// The same in as many lines as it takes to fit its room.
    pub fn wrapped(mut self) -> Self {
        self.wrap = true;
        self
    }

    /// The same in strokes of another weight.
    pub fn weight(mut self, weight: u16) -> Self {
        self.weight = weight;
        self
    }
}

/// A line of text ready to be drawn.
#[derive(Clone)]
pub struct Label {
    pub texture: Texture,
    /// In logical pixels.
    pub size: Size,
    /// Unique to this texture: serves as the version of what shows it.
    pub id: u64,
}

/// The labels there are. One is drawn when it is first asked for, which
/// is while a scene is built or laid out, with nothing to change: so
/// what is kept is changed from within.
#[derive(Default)]
pub struct Labels(RefCell<Kept>);

struct Kept {
    /// Each label, and whether it was asked for since the last frame
    /// began.
    labels: HashMap<LabelKey, (Label, bool)>,
    next_id: u64,
    /// The output scale the labels were drawn for.
    scale: Scale,
    /// Found when the first label is drawn, which takes a while.
    fonts: Option<Fonts>,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            labels: HashMap::new(),
            next_id: 1,
            scale: Scale::ONE,
            fonts: None,
        }
    }
}

impl Labels {
    /// Starts a frame for an output scale: the labels nothing asked for
    /// since the last one began are dropped, and all of them when they
    /// were drawn for another scale.
    pub fn begin(&mut self, scale: Scale) {
        let kept = self.0.get_mut();
        if scale != kept.scale {
            kept.scale = scale;
            kept.labels.clear();
        }
        kept.labels.retain(|_, (_, used)| std::mem::take(used));
    }

    /// A label, drawn now if it was not yet. Without a renderer there
    /// is none.
    pub fn get(&self, renderer: Option<&Renderer>, key: &LabelKey) -> Option<Label> {
        let renderer = renderer.filter(|_| !key.text.is_empty())?;
        let kept = &mut *self.0.borrow_mut();
        if let Some((label, used)) = kept.labels.get_mut(key) {
            *used = true;
            return Some(label.clone());
        }
        let run = Run {
            text: &key.text,
            size: key.size as f32,
            weight: key.weight,
            color: key.color,
            limit: (key.max_width > 0).then_some(key.max_width as f32),
            wrap: key.wrap,
            symbols: key.symbols,
        };
        // Drawn at the output's scale, so that it is sharp there.
        let scale = kept.scale;
        let fonts = kept.fonts.get_or_insert_with(Fonts::new);
        let picture = fonts.draw(&run, scale.as_f32());
        let pixels = picture.size;
        let texture = renderer.upload_picture(&picture.pixels, pixels).ok()?;
        let size = scale.logical(pixels);
        let id = kept.next_id;
        kept.next_id += 1;
        let label = Label { texture, size, id };
        kept.labels.insert(key.clone(), (label.clone(), true));
        Some(label)
    }
}

impl State {
    /// A label as the frames show it ([`Labels::get`]).
    pub(crate) fn label(&self, key: &LabelKey) -> Option<Label> {
        self.labels.get(self.renderer.as_ref(), key)
    }
}
