//! Server-side window decorations: how big they are, which part is under
//! a point, and what to draw.
//!
//! The buttons of a title bar are three wide ones the height of the bar
//! with a symbol on each, as on Windows 10, of which the one the pointer
//! is over is lit.

use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::Shape;

use crate::geometry::{Point, Rect, Size};
use crate::render::Element;
use crate::symbol::Symbol;
use crate::theme::{Rgb, Theme};
use crate::wm::Mode;

pub const TITLE_HEIGHT: i32 = 30;
pub const BORDER: i32 = 3;
/// How far outside the frame a resize can still be started.
pub const GRIP: i32 = 6;
/// Within this distance of two edges, a resize moves both.
const CORNER: i32 = 18;
/// How wide a button is, and how large its symbol.
const BUTTON: i32 = 46;
const BUTTON_SYMBOL: u32 = 16;
/// What lights the close button up.
const CLOSE_LIT: u32 = 0xe81123;
const TITLE_PADDING: i32 = 12;

pub const EDGE_TOP: u32 = 1;
pub const EDGE_BOTTOM: u32 = 2;
pub const EDGE_LEFT: u32 = 4;
pub const EDGE_RIGHT: u32 = 8;

/// How far the frame extends beyond the window content on each side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extents {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Title,
    Close,
    Maximize,
    Minimize,
    /// With the edges that move.
    Resize(u32),
}

pub fn extents(mode: Mode) -> Extents {
    match mode {
        // A half stands beside the rest of the desktop, and keeps its
        // borders to stand apart from it.
        Mode::Normal | Mode::Half(_) => Extents {
            left: BORDER,
            top: TITLE_HEIGHT,
            right: BORDER,
            bottom: BORDER,
        },
        // A window that fills the area keeps its title bar and loses its
        // borders.
        Mode::Maximized => Extents {
            top: TITLE_HEIGHT,
            ..Extents::default()
        },
        Mode::Fullscreen => Extents::default(),
    }
}

/// The three buttons, right to left: close, maximize, minimize.
fn buttons(frame: Rect) -> [(Part, Rect); 3] {
    let rect = |index: i32| {
        let x = frame.right() - (index + 1) * BUTTON;
        Rect::new(x, frame.y, BUTTON, TITLE_HEIGHT)
    };
    [
        (Part::Close, rect(0)),
        (Part::Maximize, rect(1)),
        (Part::Minimize, rect(2)),
    ]
}

/// A symbol on a button: the room it is centred in, which it is, how
/// large and in what colour.
pub struct ButtonSymbol {
    pub room: Rect,
    pub symbol: Symbol,
    pub size: u32,
    pub color: [u8; 3],
}

/// The symbols on the buttons of a window.
pub fn symbols(
    frame: Rect,
    mode: Mode,
    focused: bool,
    theme: &Theme,
    hovered: Option<Part>,
) -> Vec<ButtonSymbol> {
    if mode == Mode::Fullscreen {
        return Vec::new();
    }
    let symbol = |part| match (part, mode) {
        (Part::Close, _) if hovered == Some(Part::Close) => (Symbol::Dismiss, Some(0xffffff)),
        (Part::Close, _) => (Symbol::Dismiss, None),
        (Part::Maximize, Mode::Maximized) => (Symbol::SquareMultiple, None),
        (Part::Maximize, _) => (Symbol::Maximize, None),
        _ => (Symbol::Subtract, None),
    };
    let text = match focused {
        true => theme.text,
        false => theme.text_faint,
    };
    let all = buttons(frame).into_iter();
    all.map(|(part, room)| {
        let (symbol, color) = symbol(part);
        // Without a colour of its own, in that of the title.
        let color = color.map_or(text, Rgb::hex);
        ButtonSymbol {
            room,
            symbol,
            size: BUTTON_SYMBOL,
            color: color.0,
        }
    })
    .collect()
}

/// Where one of the three buttons of a window is, and what it says it
/// does when the pointer rests on it, in English ([`crate::words`]).
pub fn button(frame: Rect, mode: Mode, part: Part) -> Option<(Rect, &'static str)> {
    let says = match (part, mode) {
        (Part::Close, _) => "Close",
        (Part::Maximize, Mode::Maximized) => "Restore",
        (Part::Maximize, _) => "Maximize",
        (Part::Minimize, _) => "Minimize",
        (Part::Title | Part::Resize(_), _) => return None,
    };
    let (_, rect) = buttons(frame)
        .into_iter()
        .find(|(button, _)| *button == part)?;
    Some((rect, says))
}

/// The decoration part at a point, or `None` when the point is on the
/// content or away from the window.
pub fn hit(frame: Rect, mode: Mode, x: i32, y: i32) -> Option<Part> {
    if mode == Mode::Fullscreen {
        return None;
    }
    if matches!(mode, Mode::Normal | Mode::Half(_)) {
        if !frame.outset(GRIP, GRIP, GRIP, GRIP).contains(x, y) {
            return None;
        }
        let (left, right) = (x - frame.x, frame.right() - 1 - x);
        let (top, bottom) = (y - frame.y, frame.bottom() - 1 - y);
        if left < BORDER || right < BORDER || top < BORDER || bottom < BORDER {
            let mut edges = 0;
            let reach = |distance: i32, other_on_edge: bool| {
                distance < BORDER || (other_on_edge && distance < CORNER)
            };
            let (horizontal, vertical) = (
                left < BORDER || right < BORDER,
                top < BORDER || bottom < BORDER,
            );
            if reach(left, vertical) {
                edges |= EDGE_LEFT;
            } else if reach(right, vertical) {
                edges |= EDGE_RIGHT;
            }
            if reach(top, horizontal) {
                edges |= EDGE_TOP;
            } else if reach(bottom, horizontal) {
                edges |= EDGE_BOTTOM;
            }
            return Some(Part::Resize(edges));
        }
    }
    if !frame.contains(x, y) || y >= frame.y + TITLE_HEIGHT {
        return None;
    }
    let button = buttons(frame)
        .into_iter()
        .find(|(_, rect)| rect.contains(x, y));
    Some(button.map_or(Part::Title, |(part, _)| part))
}

/// The cursor that shows which way the given edges move: a corner moves
/// two at once, along a diagonal.
pub fn resize_shape(edges: u32) -> Shape {
    let vertical = edges & (EDGE_TOP | EDGE_BOTTOM);
    let horizontal = edges & (EDGE_LEFT | EDGE_RIGHT);
    match (vertical, horizontal) {
        (0, _) => Shape::EwResize,
        (_, 0) => Shape::NsResize,
        (EDGE_TOP, EDGE_LEFT) | (EDGE_BOTTOM, EDGE_RIGHT) => Shape::NwseResize,
        _ => Shape::NeswResize,
    }
}

/// The space left of the buttons that a title can use.
pub fn title_room(frame: Rect) -> i32 {
    let [.., (_, leftmost)] = buttons(frame);
    leftmost.x - frame.x - 2 * TITLE_PADDING
}

/// Where a title of the given size goes: at the left of the title bar,
/// centred vertically.
pub fn title_origin(frame: Rect, size: Size) -> Point {
    Point::new(
        frame.x + TITLE_PADDING,
        frame.y + (TITLE_HEIGHT - size.h) / 2,
    )
}

/// The shadow a window casts. The focused window stands higher above the
/// rest: its shadow is wider, darker and falls further down.
pub fn shadow(key: u64, frame: Rect, focused: bool) -> Element {
    let (blur, alpha, drop) = if focused {
        (40, 0.55, 12)
    } else {
        (20, 0.35, 5)
    };
    let color = [0.0, 0.0, 0.0, alpha];
    // None of it under the window, which may be translucent.
    Element::shadow(key, frame.translate(0, drop), color, 6.0, blur).holed(frame)
}

fn rgb(hex: u32) -> [f32; 4] {
    let channel = |shift: u32| ((hex >> shift) & 0xff) as f32 / 255.0;
    [channel(16), channel(8), channel(0), 1.0]
}

/// Appends what there is to draw around a window, back to front. `key`
/// identifies the window; its low four bits must be free for the parts.
/// `hovered` is the button the pointer is over, if it is over one. The
/// symbols on the buttons are not drawn here but as labels; see
/// [`symbols`].
pub fn elements(
    key: u64,
    frame: Rect,
    mode: Mode,
    focused: bool,
    theme: &Theme,
    hovered: Option<Part>,
    out: &mut Vec<Element>,
) {
    if mode == Mode::Fullscreen {
        return;
    }
    let chrome = match focused {
        true => theme.frame.alpha(1.0),
        false => theme.frame_inactive.alpha(1.0),
    };
    let mut part = 0;
    let mut solid = |rect: Rect, color: [f32; 4], radius: f32| {
        part += 1;
        out.push(Element::solid(key | part, rect, color, radius));
    };
    solid(
        Rect::new(frame.x, frame.y, frame.w, TITLE_HEIGHT),
        chrome,
        0.0,
    );
    if matches!(mode, Mode::Normal | Mode::Half(_)) {
        let below_title = frame.h - TITLE_HEIGHT;
        let (side_y, bottom_y) = (frame.y + TITLE_HEIGHT, frame.bottom() - BORDER);
        solid(Rect::new(frame.x, side_y, BORDER, below_title), chrome, 0.0);
        let right = frame.right() - BORDER;
        solid(Rect::new(right, side_y, BORDER, below_title), chrome, 0.0);
        solid(Rect::new(frame.x, bottom_y, frame.w, BORDER), chrome, 0.0);
    }
    for (button, rect) in buttons(frame) {
        if hovered == Some(button) {
            let color = match button {
                Part::Close => rgb(CLOSE_LIT),
                _ => theme.overlay().alpha(0.1),
            };
            solid(rect, color, 0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buttons_are_wide_and_against_the_right_edge() {
        let frame = Rect::new(100, 50, 600, 400);
        // The whole height of the bar, up to the edge.
        let top_right = (frame.right() - 1, frame.y + TITLE_HEIGHT - 1);
        assert_eq!(
            hit(frame, Mode::Maximized, top_right.0, top_right.1),
            Some(Part::Close)
        );
        let left_of = frame.right() - 3 * BUTTON - 1;
        assert_eq!(
            hit(frame, Mode::Maximized, left_of, frame.y + 10),
            Some(Part::Title)
        );
        assert_eq!(title_room(frame), 600 - 3 * BUTTON - 2 * TITLE_PADDING);
        // Their symbols are always there, and say what they do.
        let theme = Theme::dark();
        assert_eq!(symbols(frame, Mode::Normal, true, &theme, None).len(), 3);
        let shown = symbols(frame, Mode::Maximized, true, &theme, None);
        assert_eq!(shown[1].symbol, Symbol::SquareMultiple);
    }
}
