//! The pictures of the cursor: the shapes of the cursor theme, by their
//! names, and a built-in arrow for when the theme lacks one.

use std::collections::HashMap;

use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::Shape;
use xcursor::CursorTheme;
use xcursor::parser::parse_xcursor;

use crate::config;
use crate::geometry::{Point, Scale, Size};
use crate::render::{Renderer, Texture, format};

/// Name the cursor theme, and say how large its cursors are to be in
/// logical pixels, as they do for every program that draws cursors.
const THEME_ENV: &str = "XCURSOR_THEME";
const SIZE_ENV: &str = "XCURSOR_SIZE";
const DEFAULT_SIZE: i32 = 24;

/// `#` is the black outline, `.` the white fill.
const ARROW: [&str; 19] = [
    "#           ",
    "##          ",
    "#.#         ",
    "#..#        ",
    "#...#       ",
    "#....#      ",
    "#.....#     ",
    "#......#    ",
    "#.......#   ",
    "#........#  ",
    "#.........# ",
    "#......#####",
    "#...#..#    ",
    "#..# #..#   ",
    "#.#  #..#   ",
    "##    #..#  ",
    "#     #..#  ",
    "       ##   ",
    "            ",
];

/// A cursor ready to be drawn.
#[derive(Clone)]
pub struct Picture {
    pub texture: Texture,
    /// How large it is drawn, in logical pixels.
    pub size: Size,
    /// The point of it that is where the pointer is.
    pub hotspot: Point,
}

/// The names a shape goes by in cursor themes: the one CSS gave it, which
/// is also what the protocol calls it, and for the most common shapes the
/// one older themes have.
fn names(shape: Shape) -> Vec<String> {
    // `NeswResize` is `nesw-resize`.
    let mut name = String::new();
    for c in format!("{shape:?}").chars() {
        if c.is_ascii_uppercase() && !name.is_empty() {
            name.push('-');
        }
        name.push(c.to_ascii_lowercase());
    }
    let older = match shape {
        Shape::Default => Some("left_ptr"),
        Shape::Pointer => Some("hand2"),
        Shape::Text => Some("xterm"),
        Shape::Wait => Some("watch"),
        _ => None,
    };
    std::iter::once(name)
        .chain(older.map(str::to_string))
        .collect()
}

/// The built-in arrow.
fn arrow(renderer: &mut Renderer) -> Option<Picture> {
    let size = Size::new(ARROW[0].len() as i32, ARROW.len() as i32);
    let pixel = |c: u8| match c {
        b'#' => [0, 0, 0, 255],
        b'.' => [255, 255, 255, 255],
        _ => [0, 0, 0, 0],
    };
    let pixels: Vec<u8> = ARROW
        .iter()
        .flat_map(|row| row.bytes().flat_map(pixel))
        .collect();
    let texture = renderer
        .upload(None, &format::ARGB8888, &pixels, size, size.w * 4)
        .ok()?;
    let hotspot = Point::default();
    Some(Picture {
        texture,
        size,
        hotspot,
    })
}

/// The cursors drawn so far. A shape is read from the theme when it is
/// first shown; one that moves is shown as its first picture.
#[derive(Default)]
pub struct Cursors {
    /// What the configuration says of the theme and the size.
    config: config::Cursor,
    /// Looked up when the first cursor is.
    theme: Option<CursorTheme>,
    /// The output scale the pictures were made for.
    scale: Scale,
    shapes: HashMap<Shape, Option<Picture>>,
}

impl Cursors {
    pub fn new(config: config::Cursor) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    /// Makes sure the picture of a shape exists for a frame on an output
    /// of this scale.
    pub fn prepare(&mut self, renderer: &mut Renderer, shape: Shape, scale: Scale) {
        if scale != self.scale {
            self.scale = scale;
            self.shapes.clear();
        }
        if !self.shapes.contains_key(&shape) {
            let picture = self.load(renderer, shape).or_else(|| arrow(renderer));
            self.shapes.insert(shape, picture);
        }
    }

    pub fn get(&self, shape: Shape) -> Option<&Picture> {
        self.shapes.get(&shape)?.as_ref()
    }

    /// Reads a shape from the theme: of the sizes it comes in, the one
    /// nearest to what the output needs, drawn as large as was asked for.
    fn load(&mut self, renderer: &mut Renderer, shape: Shape) -> Option<Picture> {
        // What the configuration leaves open, the environment decides.
        let theme = self.theme.get_or_insert_with(|| {
            let name = self.config.theme.clone();
            let name = name.or_else(|| std::env::var(THEME_ENV).ok());
            let name = name.filter(|name| !name.is_empty());
            CursorTheme::load(name.as_deref().unwrap_or("default"))
        });
        let size = std::env::var(SIZE_ENV).ok();
        let size = size.and_then(|size| size.parse().ok());
        let size = self.config.size.or(size);
        let size = size.filter(|size| (1..=512).contains(size));
        let size = size.unwrap_or(DEFAULT_SIZE);
        let file = names(shape).iter().find_map(|name| theme.load_icon(name))?;
        let images = parse_xcursor(&std::fs::read(file).ok()?)?;
        let wanted = self.scale.length(size) as u32;
        let image = images
            .iter()
            .min_by_key(|image| image.size.abs_diff(wanted))?;
        let pixels = Size::new(image.width as i32, image.height as i32);
        let texture = renderer.upload_picture(&image.pixels_rgba, pixels).ok()?;
        let logical = |length: u32| (length as i32 * size) / (image.size as i32).max(1);
        Some(Picture {
            texture,
            size: Size::new(logical(image.width), logical(image.height)),
            hotspot: Point::new(logical(image.xhot), logical(image.yhot)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_go_by_their_css_names() {
        assert_eq!(names(Shape::Default), ["default", "left_ptr"]);
        assert_eq!(names(Shape::NeswResize), ["nesw-resize"]);
        assert_eq!(names(Shape::EResize), ["e-resize"]);
        assert_eq!(names(Shape::ContextMenu), ["context-menu"]);
        assert_eq!(names(Shape::DndAsk), ["dnd-ask"]);
    }
}
