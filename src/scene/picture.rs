//! Pictures: the icons of applications as textures, by the numbers they
//! are known by among the [`Icons`]. One is decoded and made a texture
//! the first time something is about to show it. And the one picture
//! the switcher may have behind its windows.

use std::collections::HashMap;
use std::path::Path;

use crate::icons::{self, Icons};
use crate::render::{Renderer, Texture};

#[derive(Default)]
pub struct Pictures {
    textures: HashMap<u64, Texture>,
    /// The switcher's picture, once it was tried: none if the file
    /// could not be read.
    background: Option<Option<Texture>>,
}

/// How many pixels wide the switcher's picture is made, if a drawing.
const BACKGROUND_WIDE: u32 = 2048;

impl Pictures {
    /// Makes textures of the pictures the frame being prepared shows:
    /// those of the windows in the switcher. Those let go of among the
    /// icons are let go of here too.
    pub fn want(&mut self, renderer: &mut Renderer, icons: &Icons, wanted: &[u64]) {
        self.textures.retain(|id, _| icons.get(*id).is_some());
        for id in wanted {
            if self.textures.contains_key(id) {
                continue;
            }
            let decoded = icons.get(*id).and_then(|icon| icon.decode());
            let texture =
                decoded.and_then(|(size, pixels)| renderer.upload_picture(&pixels, size).ok());
            if let Some(texture) = texture {
                self.textures.insert(*id, texture);
            }
        }
    }

    /// Makes a texture of the switcher's picture, the first time it is
    /// wanted.
    pub fn want_background(&mut self, renderer: &mut Renderer, path: &Path) {
        if self.background.is_some() {
            return;
        }
        let decoded = icons::decode_file(path, BACKGROUND_WIDE);
        let texture =
            decoded.and_then(|(size, pixels)| renderer.upload_picture(&pixels, size).ok());
        if texture.is_none() {
            tracing::warn!("cannot show {} behind the switcher", path.display());
        }
        self.background = Some(texture);
    }

    /// The switcher's picture, if there is one.
    pub fn background(&self) -> Option<&Texture> {
        self.background.as_ref()?.as_ref()
    }

    /// The texture of a picture, if it was made one.
    pub fn get(&self, id: u64) -> Option<&Texture> {
        self.textures.get(&id)
    }
}
