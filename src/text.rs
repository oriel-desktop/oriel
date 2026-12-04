//! Text: the words the compositor draws itself, each run of them into a
//! picture.
//!
//! The work is cosmic-text's: it finds the system's fonts, falls back
//! from one to another for characters a font lacks, shapes the text, and
//! cuts it short or breaks it into lines where it has no more room. What
//! comes out of here is a picture of the text in the colour it is to
//! have, for the renderer to make a texture of.

use std::sync::Arc;

use cosmic_text::{
    Attrs, Buffer, Color, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, Metrics, Shaping,
    SwashCache, Weight, Wrap, fontdb,
};

use crate::geometry::Size;
use crate::symbol;

/// How high a line is, in font sizes.
const LINE_HEIGHT: f32 = 1.4;

/// Some text and how it is to look.
#[derive(Clone, Copy, Debug)]
pub struct Run<'a> {
    pub text: &'a str,
    /// The font size, in logical pixels.
    pub size: f32,
    /// How heavy the strokes are: 400 for regular, 700 for bold. A font
    /// that has no such weight is used in the nearest it has.
    pub weight: u16,
    pub color: [u8; 3],
    /// The room it has across, in logical pixels, if that is limited.
    pub limit: Option<f32>,
    /// With a limit: whether text that does not fit goes on in lines
    /// below. Otherwise it stays on one line and ends in an ellipsis.
    pub wrap: bool,
    /// Symbols of the icon font ([`crate::symbol`]) rather than words.
    /// They fill a square as high as the font size.
    pub symbols: bool,
}

/// A picture of text: red, green, blue and alpha a byte each, the colours
/// multiplied by the alpha, in physical pixels.
pub struct Picture {
    pub size: Size,
    pub pixels: Vec<u8>,
}

/// The fonts of the system, the icon font beside them, and the glyphs
/// drawn from them so far.
pub struct Fonts {
    system: FontSystem,
    /// Holds the icon font only, so that a symbol it lacks is not looked
    /// for in other fonts, which may have something else in its place.
    symbols: FontSystem,
    cache: SwashCache,
}

impl Default for Fonts {
    fn default() -> Self {
        Self::new()
    }
}

impl Fonts {
    /// Finds the fonts, which takes a while.
    pub fn new() -> Self {
        Self {
            system: FontSystem::new(),
            symbols: symbol_system(),
            cache: SwashCache::new(),
        }
    }

    /// Draws a run of text for an output of `scale` physical pixels to
    /// the logical one. The picture is as wide as the text came out and
    /// as high as its lines, of which text that says nothing has one.
    pub fn draw(&mut self, run: &Run<'_>, scale: f32) -> Picture {
        let size = run.size.max(1.0) * scale;
        let height = if run.symbols { 1.0 } else { LINE_HEIGHT };
        let line = (run.size.max(1.0) * height).round() * scale;
        let mut buffer = Buffer::new_empty(Metrics::new(size, line));
        let (wrap, end) = match run.wrap {
            true => (Wrap::WordOrGlyph, Ellipsize::None),
            false => (Wrap::None, Ellipsize::End(EllipsizeHeightLimit::Lines(1))),
        };
        buffer.set_wrap(wrap);
        buffer.set_ellipsize(end);
        let (attrs, fonts) = match run.symbols {
            true => (
                Attrs::new().family(Family::Name(symbol::FAMILY)),
                &mut self.symbols,
            ),
            false => (Attrs::new().weight(Weight(run.weight)), &mut self.system),
        };
        buffer.set_text(run.text, &attrs, Shaping::Advanced, None);
        // Whole pixels, so that the same room breaks the lines the same
        // way every time.
        let limit = run.limit.map(|limit| (limit * scale).ceil());
        buffer.set_size(limit, None);
        buffer.shape_until_scroll(fonts, false);
        let (mut width, mut height) = (0.0f32, line);
        for row in buffer.layout_runs() {
            width = width.max(row.line_w);
            height = height.max(row.line_top + row.line_height);
        }
        let (w, h) = (
            (width.ceil() as usize).max(1),
            (height.ceil() as usize).max(1),
        );
        let mut pixels = vec![0u8; w * h * 4];
        let [red, green, blue] = run.color;
        let ink = Color::rgb(red, green, blue);
        buffer.draw(fonts, &mut self.cache, ink, |x, y, width, height, color| {
            // A run of pixels in one colour, over what is there.
            let [r, g, b, a] = color.as_rgba().map(u32::from);
            let source = [r * a / 255, g * a / 255, b * a / 255, a];
            let across = (0..width as i32).map(|dx| x + dx);
            let spots = (0..height as i32).flat_map(|dy| across.clone().map(move |x| (x, y + dy)));
            for (x, y) in spots {
                if x < 0 || y < 0 || x as usize >= w || y as usize >= h {
                    continue;
                }
                let pixel = &mut pixels[(y as usize * w + x as usize) * 4..][..4];
                for (channel, source) in pixel.iter_mut().zip(source) {
                    *channel = (source + u32::from(*channel) * (255 - a) / 255).min(255) as u8;
                }
            }
        });
        Picture {
            size: Size::new(w as i32, h as i32),
            pixels,
        }
    }
}

/// A font system that knows of the icon font and nothing else.
pub(crate) fn symbol_system() -> FontSystem {
    let mut db = fontdb::Database::new();
    db.load_font_source(fontdb::Source::Binary(Arc::new(symbol::FONT)));
    FontSystem::new_with_locale_and_db("en".into(), db)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, limit: Option<f32>, wrap: bool) -> Run<'_> {
        Run {
            text,
            size: 13.0,
            weight: 400,
            color: [255, 255, 255],
            limit,
            wrap,
            symbols: false,
        }
    }

    #[test]
    fn a_line_is_as_wide_as_its_text_or_as_its_room() {
        let mut fonts = Fonts::new();
        let title = "a window with a long title";
        let whole = fonts.draw(&run(title, None, false), 2.0);
        let short = fonts.draw(&run("a window", None, false), 2.0);
        assert!(short.size.w < whole.size.w);
        // One line, at the density of the screen.
        assert_eq!((whole.size.h, short.size.h), (36, 36));
        let cut = fonts.draw(&run(title, Some(60.0), false), 2.0);
        assert!(cut.size.w <= 120 && cut.size.h == 36);
        assert!(cut.pixels.iter().any(|&byte| byte != 0));
    }

    #[test]
    fn text_that_may_goes_on_below_where_it_has_no_more_room() {
        let mut fonts = Fonts::new();
        let words = "one two three four five six seven eight nine ten";
        let broken = fonts.draw(&run(words, Some(80.0), true), 1.0);
        assert!(broken.size.w <= 80 && broken.size.h >= 2 * 18);
        // Text that says nothing still takes a line.
        let empty = fonts.draw(&run("", None, false), 1.0);
        assert_eq!(empty.size, Size::new(1, 18));
    }

    #[test]
    fn a_symbol_fills_a_square_as_high_as_the_font_size() {
        let mut fonts = Fonts::new();
        let text = crate::symbol::Symbol::Dismiss.char().to_string();
        let run = Run {
            size: 16.0,
            symbols: true,
            ..run(&text, None, false)
        };
        let drawn = fonts.draw(&run, 2.0);
        assert_eq!(drawn.size, Size::new(32, 32));
        assert!(drawn.pixels.iter().any(|&byte| byte != 0));
    }
}
