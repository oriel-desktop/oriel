//! Pictures that come from elsewhere than the compositor's own files: the
//! icons of applications.
//!
//! A desktop entry or a window names an icon, which is then looked for the
//! way icon themes are laid out on disk; or a window hands over its pixels
//! (see `xdg_toplevel_icon`). What is found is kept in a table under a
//! number. Whatever shows such a picture names it by its number, and the
//! file is decoded when something first does.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::geometry::Size;

/// A picture as it came.
#[derive(Clone, PartialEq, Eq)]
pub enum Icon {
    /// A file found on disk, as it is there.
    File {
        /// A drawing, not a PNG.
        svg: bool,
        /// How many pixels large a drawing is made.
        size: i32,
        /// Drawn in one dark colour, to be painted in the colour of the
        /// text around it.
        symbolic: bool,
        bytes: Rc<[u8]>,
    },
    /// Pixels as [`Icon::decode`] gives them.
    Pixels { size: Size, pixels: Rc<[u8]> },
}

/// The colour symbolic icons are painted in: that of text on a dark
/// surface.
const INK: [u8; 3] = [0xee, 0xee, 0xee];

impl Icon {
    /// The pixels of the picture: red, green, blue and alpha a byte each,
    /// the colours multiplied by the alpha. A drawing is made as large as
    /// it was looked for.
    pub fn decode(&self) -> Option<(Size, Vec<u8>)> {
        let (size, mut pixels) = match self {
            Icon::File {
                svg: true,
                bytes,
                size,
                ..
            } => draw(bytes, *size)?,
            Icon::File { bytes, .. } => {
                let picture = image::load_from_memory(bytes).ok()?.into_rgba8();
                let size = Size::new(picture.width() as i32, picture.height() as i32);
                (size, multiplied(picture.into_raw()))
            }
            Icon::Pixels { size, pixels } => (*size, pixels.to_vec()),
        };
        if let Icon::File { symbolic: true, .. } = self {
            // Only its shape is kept.
            for pixel in pixels.chunks_exact_mut(4) {
                let alpha = u32::from(pixel[3]);
                let ink = INK.map(|c| (u32::from(c) * alpha / 255) as u8);
                pixel[..3].copy_from_slice(&ink);
            }
        }
        Some((size, pixels))
    }
}

/// Renders a drawing so many pixels large. What comes out has its
/// colours multiplied by the alpha already.
fn draw(svg: &[u8], size: i32) -> Option<(Size, Vec<u8>)> {
    let tree = resvg::usvg::Tree::from_data(svg, &Default::default()).ok()?;
    let side = size.clamp(1, 1024) as u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(side, side)?;
    let drawn = tree.size();
    let scale = (side as f32 / drawn.width()).min(side as f32 / drawn.height());
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some((Size::new(side as i32, side as i32), pixmap.take()))
}

/// The pixels of a picture in a file, as [`Icon::decode`] gives them. A
/// drawing is made so many pixels wide, as tall as its proportions say.
pub fn decode_file(path: &Path, wide: u32) -> Option<(Size, Vec<u8>)> {
    let bytes = std::fs::read(path).ok()?;
    if path.extension().is_some_and(|ext| ext == "svg") {
        let tree = resvg::usvg::Tree::from_data(&bytes, &Default::default()).ok()?;
        let drawn = tree.size();
        let scale = wide as f32 / drawn.width();
        let high = (drawn.height() * scale).round().max(1.0) as u32;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(wide, high)?;
        let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        return Some((Size::new(wide as i32, high as i32), pixmap.take()));
    }
    let picture = image::load_from_memory(&bytes).ok()?.into_rgba8();
    let size = Size::new(picture.width() as i32, picture.height() as i32);
    Some((size, multiplied(picture.into_raw())))
}

/// Multiplies the colours of pixels by their alpha.
fn multiplied(mut pixels: Vec<u8>) -> Vec<u8> {
    for pixel in pixels.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        pixel[..3]
            .iter_mut()
            .for_each(|c| *c = (u32::from(*c) * alpha / 255) as u8);
    }
    pixels
}

/// Takes the alpha out of colours that were multiplied by it, as a PNG
/// has them.
fn divided(mut pixels: Vec<u8>) -> Vec<u8> {
    for pixel in pixels.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]).max(1);
        pixel[..3]
            .iter_mut()
            .for_each(|c| *c = (u32::from(*c) * 255 / alpha).min(255) as u8);
    }
    pixels
}

/// The table of pictures, kept by the compositor: what finds them puts
/// them in, what shows them looks them up.
#[derive(Default)]
pub struct Icons {
    last: u64,
    pictures: HashMap<u64, Icon>,
    /// Where the pixels windows hand over are written, for those outside
    /// to read; without one they are not told of.
    dir: Option<PathBuf>,
    /// What those outside are told of the pictures windows gave
    /// themselves: the name in the theme, or the file the pixels are in.
    told: HashMap<u64, String>,
}

impl Icons {
    /// Takes a picture in and returns the number it is found under from
    /// now on. No number is given out twice.
    pub fn put(&mut self, icon: Icon) -> u64 {
        self.last += 1;
        self.pictures.insert(self.last, icon);
        self.last
    }

    /// Has the pixels windows hand over written into a directory, which
    /// is emptied of what one that ran before left there.
    pub fn write_into(&mut self, dir: PathBuf) {
        let _ = std::fs::remove_dir_all(&dir);
        self.dir = std::fs::create_dir_all(&dir).is_ok().then_some(dir);
    }

    /// Takes in a picture a window gave itself, looked for by a name, and
    /// keeps what to tell those outside of it: the name if the theme had
    /// it, as they can then draw it as large as they like, or else a
    /// file its pixels are written into. No two pictures share a file, so
    /// one that is shown is never another than it was.
    pub fn put_told(&mut self, icon: Icon, name: &str) -> u64 {
        let number = self.put(icon);
        let told = match &self.pictures[&number] {
            Icon::File { .. } => Some(name.to_string()),
            Icon::Pixels { size, pixels } => self.dir.as_ref().and_then(|dir| {
                let path = dir.join(format!("{number}.png"));
                let (wide, high) = (size.w as u32, size.h as u32);
                let pixels = divided(pixels.to_vec());
                image::save_buffer(&path, &pixels, wide, high, image::ColorType::Rgba8).ok()?;
                Some(path.to_str()?.to_string())
            }),
        };
        self.told.extend(told.map(|told| (number, told)));
        number
    }

    pub fn get(&self, number: u64) -> Option<&Icon> {
        self.pictures.get(&number)
    }

    /// What those outside are told of a picture: a name in the icon
    /// theme, or the path of a file, which begins with a slash. `None`
    /// for one no window gave itself.
    pub fn told(&self, number: u64) -> Option<&str> {
        self.told.get(&number).map(String::as_str)
    }

    /// Lets a picture go that nothing is to show any more, and the file
    /// it was written into. 0, which is no picture, may be given too.
    pub fn remove(&mut self, number: u64) {
        self.pictures.remove(&number);
        if let Some(told) = self.told.remove(&number)
            && told.starts_with('/')
        {
            let _ = std::fs::remove_file(told);
        }
    }
}

/// How well a file in a directory with this name suits an icon of a
/// size: the higher the better, `None` for not at all.
fn suitability(directory: &str, wanted: i32) -> Option<i32> {
    if directory.starts_with("scalable") || directory.starts_with("symbolic") {
        return Some(900);
    }
    let size = directory.split(['x', '@']).next()?.parse::<i32>().ok()?;
    Some(match size >= wanted {
        // Large enough, and the nearer the better.
        true => 800 - (size - wanted).min(700),
        false => size,
    })
}

/// Whether an icon is of the kind drawn in one dark colour, to be painted
/// in the colour of the text around it. The name says so.
pub fn is_symbolic(name: &str) -> bool {
    name.ends_with("-symbolic")
}

/// The best file for an icon in a directory laid out the way icon themes
/// are: the files two levels down, in directories named after a size and
/// after what the icons are for, in either order.
fn search_theme(theme: &Path, name: &str, wanted: i32) -> Option<(i32, PathBuf)> {
    let directories = |path: &Path| {
        let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
        entries
            .filter(|entry| entry.path().is_dir())
            .collect::<Vec<_>>()
    };
    let mut best: Option<(i32, PathBuf)> = None;
    for outer in directories(theme) {
        for inner in directories(&outer.path()) {
            let names = [outer.file_name(), inner.file_name()];
            let sized = names
                .iter()
                .filter_map(|name| suitability(name.to_str()?, wanted));
            let Some(score) = sized.max() else {
                continue;
            };
            for extension in ["svg", "png"] {
                let file = inner.path().join(format!("{name}.{extension}"));
                if file.is_file() && best.as_ref().is_none_or(|(old, _)| score > *old) {
                    best = Some((score, file));
                }
            }
        }
    }
    best
}

/// The directories shared data is in, the user's own first: where icon
/// themes and desktop entries are looked for.
pub fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let data_home = data_home.or(home.map(|home| home.join(".local/share")));
    let shared = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let shared = match shared.is_empty() {
        true => "/usr/local/share:/usr/share".to_string(),
        false => shared,
    };
    let mut dirs: Vec<PathBuf> = data_home.into_iter().collect();
    dirs.extend(shared.split(':').map(PathBuf::from));
    dirs
}

/// The directories icon themes are in, most particular first.
fn theme_roots() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut roots: Vec<PathBuf> = home.iter().map(|home| home.join(".icons")).collect();
    roots.extend(data_dirs().into_iter().map(|data| data.join("icons")));
    roots
}

/// Finds the file of an icon by its name, for showing it so many pixels
/// large. `own` is a directory the application says its icons are in, if
/// it says.
pub fn find_icon_sized(name: &str, own: &str, wanted: i32) -> Option<Icon> {
    /// Applications install their icons into the first; the others are
    /// where the common ones are.
    const THEMES: [&str; 4] = ["hicolor", "breeze-dark", "Adwaita", "breeze"];
    let read = |file: &Path| {
        let svg = match file.extension()?.to_str()? {
            "png" => false,
            "svg" => true,
            _ => return None,
        };
        Some(Icon::File {
            svg,
            size: wanted,
            symbolic: is_symbolic(name),
            bytes: std::fs::read(file).ok()?.into(),
        })
    };
    if name.is_empty() || name.contains("..") {
        return None;
    }
    if name.starts_with('/') {
        return read(Path::new(name));
    }
    if name.contains('/') {
        return None;
    }
    if !own.is_empty() {
        let own = Path::new(own);
        // Either the files themselves or a theme of its own.
        let flat = ["svg", "png"].map(|extension| own.join(format!("{name}.{extension}")));
        let found = flat.into_iter().find(|file| file.is_file());
        let found = found.or_else(|| search_theme(own, name, wanted).map(|(_, file)| file));
        let found = found.or_else(|| Some(search_theme(&own.join("hicolor"), name, wanted)?.1));
        if let Some(icon) = found.and_then(|file| read(&file)) {
            return Some(icon);
        }
    }
    let roots = theme_roots();
    for theme in THEMES {
        for root in &roots {
            if let Some((_, file)) = search_theme(&root.join(theme), name, wanted) {
                return read(&file);
            }
        }
    }
    let pixmaps = Path::new("/usr/share/pixmaps");
    let flat = ["svg", "png"].map(|extension| pixmaps.join(format!("{name}.{extension}")));
    flat.into_iter().find_map(|file| read(&file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_size_that_is_large_enough_wins() {
        let score = |directory| suitability(directory, 32).unwrap();
        assert!(score("32x32") > score("48x48"));
        assert!(score("48x48") > score("24x24"));
        assert!(score("48") > score("22"));
        assert!(score("scalable") > score("32x32"));
        assert!(score("32x32@2") > score("16x16"));
        assert!(score("symbolic") > score("32x32"));
        assert!(is_symbolic("input-keyboard-symbolic") && !is_symbolic("firefox"));
        assert_eq!(suitability("apps", 32), None);
    }

    #[test]
    fn numbers_are_not_given_out_twice() {
        let mut icons = Icons::default();
        let icon = |size: i32| Icon::File {
            svg: true,
            size,
            symbolic: false,
            bytes: Rc::from(&b"<svg/>"[..]),
        };
        let (first, second) = (icons.put(icon(16)), icons.put(icon(32)));
        assert_ne!(first, second);
        assert!(icons.get(first) == Some(&icon(16)));
        assert!(icons.get(second) == Some(&icon(32)));
        assert!(icons.get(second + 1).is_none());
    }
}
