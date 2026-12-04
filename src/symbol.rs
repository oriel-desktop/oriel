//! Symbols: the small pictures the compositor draws beside its words,
//! such as those of its menus. All of them come from one icon font that
//! is part of the program, Fluent UI System Icons (Regular, MIT, from
//! github.com/microsoft/fluentui-system-icons at a347af9), and from
//! nothing else: not from the system's fonts, not from files on disk.
//! So they look the same wherever the compositor runs.
//!
//! The font is kept whole, every one of its nearly ten thousand symbols,
//! so that one the compositor comes to use is there already; those here
//! are the ones it uses now. Each is drawn as text in that font, in one
//! colour, by [`crate::text`].

/// The font, as it was released, and its family name.
pub const FONT: &[u8] = include_bytes!("../assets/fluent/FluentSystemIcons-Regular.ttf");
pub const FAMILY: &str = "FluentSystemIcons-Regular";

/// A symbol of the font, named the way the font names it, without the
/// size and style. Those of 16 pixels are taken where the font has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Symbol {
    ChevronRight,
    /// Windows over one another: a window back to its own size.
    SquareMultiple,
    /// A line low down: a window out of sight.
    Subtract,
    Maximize,
    Dismiss,
}

/// Every symbol, with where the font keeps it.
const ALL: [(Symbol, u32); 5] = [
    (Symbol::ChevronRight, 0xf2af),
    (Symbol::SquareMultiple, 0xeb95),
    (Symbol::Subtract, 0xebcf),
    (Symbol::Maximize, 0xf533),
    (Symbol::Dismiss, 0xf368),
];

impl Symbol {
    /// Where the font keeps it.
    pub fn char(self) -> char {
        let code = ALL
            .iter()
            .find(|entry| entry.0 == self)
            .map_or(0, |entry| entry.1);
        char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic_text::Weight;

    #[test]
    fn every_symbol_is_in_the_font() {
        let mut system = crate::text::symbol_system();
        let face = system.db().faces().next().expect("the font is read").id;
        let font = system.get_font(face, Weight::NORMAL).unwrap();
        let charmap = font.as_swash().charmap();
        for (symbol, _) in ALL {
            let glyph = charmap.map(symbol.char());
            assert_ne!(glyph, 0, "{symbol:?} is not in the font");
        }
    }
}
