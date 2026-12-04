//! `xdg-toplevel-icon-v1`: a window gives itself an icon, by its name in
//! the icon theme or as pixels, which the task switcher shows rather than
//! the icon of its desktop entry.
//!
//! A name is looked for first, as it can be drawn as large as needed;
//! when the theme has no such icon, the pixels are taken that come
//! nearest to the size the switcher shows icons at. The icon is found
//! when it is set on a window, and kept among the [`Icons`] from then on,
//! so the buffers it came in are not needed any more. Only pixels in the
//! two formats every client can send are read; others are passed over.
//!
//! The desktop's own programs are told of it too, with the windows on the
//! compositor's own socket ([`Icons::told`]).
//!
//! [`Icons::told`]: crate::icons::Icons::told
//!
//! [`Icons`]: crate::icons::Icons

use protocols::wayland::WlBuffer;
use protocols::xdg_shell::XdgToplevel;
use protocols::xdg_toplevel_icon_v1::xdg_toplevel_icon_v1::Error;
use protocols::xdg_toplevel_icon_v1::{
    XdgToplevelIconManagerV1, XdgToplevelIconV1, xdg_toplevel_icon_manager_v1, xdg_toplevel_icon_v1,
};
use wire::{Bind, GlobalName};

use crate::apps::ICON_SIZE;
use crate::geometry::Size;
use crate::icons::{Icon, find_icon_sized};
use crate::protocol::shm::{Buffer, ShmBuffer};
use crate::render::format::{ARGB8888, XRGB8888};
use crate::state::State;

/// An icon as it is being made, before it is set on a window.
#[derive(Default)]
pub struct ToplevelIcon {
    name: String,
    /// The pixels it was given, each in a square buffer.
    buffers: Vec<ShmBuffer>,
    /// It was set on a window, and can be changed no more.
    set: bool,
}

impl ToplevelIcon {
    /// The picture to show: the icon of the theme by its name, or else
    /// the buffer of the size nearest to that wanted, the smallest of
    /// those not smaller if there are any.
    fn find(&self) -> Option<Icon> {
        // A path would have any file of the user's read.
        let named = (!self.name.contains('/')).then(|| find_icon_sized(&self.name, "", ICON_SIZE));
        if let Some(icon) = named.flatten() {
            return Some(icon);
        }
        let large_enough = |buffer: &&ShmBuffer| buffer.width >= ICON_SIZE;
        let smallest = self
            .buffers
            .iter()
            .filter(large_enough)
            .min_by_key(|b| b.width);
        let buffer = smallest.or_else(|| self.buffers.iter().max_by_key(|b| b.width))?;
        let pixels = buffer.with_bytes(|bytes| rgba(buffer, bytes))??;
        let size = Size::new(buffer.width, buffer.height);
        Some(Icon::Pixels {
            size,
            pixels: pixels.into(),
        })
    }
}

/// The pixels of a buffer as [`Icon::decode`] gives them: red, green,
/// blue and alpha a byte each, the colours multiplied by the alpha, which
/// they are already in a buffer. `None` for a format not read here.
fn rgba(buffer: &ShmBuffer, bytes: &[u8]) -> Option<Vec<u8>> {
    let opaque = match buffer.format.fourcc {
        code if code == ARGB8888.fourcc => false,
        code if code == XRGB8888.fourcc => true,
        _ => return None,
    };
    let (wide, stride) = (buffer.width as usize, buffer.stride as usize);
    let mut pixels = Vec::with_capacity(wide * buffer.height as usize * 4);
    for row in bytes.chunks_exact(stride) {
        // Blue, green, red and alpha, the bytes of a little-endian word.
        for pixel in row[..wide * 4].chunks_exact(4) {
            let alpha = if opaque { 255 } else { pixel[3] };
            pixels.extend([pixel[2], pixel[1], pixel[0], alpha]);
        }
    }
    Some(pixels)
}

impl State {
    /// Sets the icon a window is to have from its next commit on, 0 for
    /// that of its desktop entry. One set before and not yet taken is let
    /// go of.
    fn set_toplevel_icon(&mut self, toplevel: &XdgToplevel, icon: u64) {
        let Some(data) = self.toplevels.get_mut(toplevel) else {
            self.icons.remove(icon);
            return;
        };
        if let Some(before) = data.pending_icon.replace(icon) {
            self.icons.remove(before);
        }
    }

    /// The icon of an icon object, which must not have been set on a
    /// window yet to be changed.
    fn unset_icon(&mut self, this: &XdgToplevelIconV1) -> Result<&mut ToplevelIcon, wire::Error> {
        let icon = &mut self.toplevel_icons[this];
        if icon.set {
            return Err(this.error(Error::Immutable, "the icon was set on a window already"));
        }
        Ok(icon)
    }
}

impl Bind<XdgToplevelIconManagerV1> for State {
    fn bind(&mut self, this: &XdgToplevelIconManagerV1, _global: GlobalName) -> wire::Result {
        // As large as the switcher shows icons, on an output of twice
        // the density.
        this.icon_size(ICON_SIZE / 2);
        this.done();
        Ok(())
    }
}

impl xdg_toplevel_icon_manager_v1::Requests for State {
    fn create_icon(&mut self, _: &XdgToplevelIconManagerV1, id: XdgToplevelIconV1) -> wire::Result {
        self.toplevel_icons.insert(&id, ToplevelIcon::default());
        Ok(())
    }

    fn set_icon(
        &mut self,
        _: &XdgToplevelIconManagerV1,
        toplevel: XdgToplevel,
        icon: Option<XdgToplevelIconV1>,
    ) -> wire::Result {
        let icon = icon.and_then(|icon| self.toplevel_icons.get_mut(&icon));
        let found = icon.and_then(|icon| {
            icon.set = true;
            Some((icon.find()?, icon.name.clone()))
        });
        let number = found.map_or(0, |(icon, name)| self.icons.put_told(icon, &name));
        self.set_toplevel_icon(&toplevel, number);
        Ok(())
    }
}

impl xdg_toplevel_icon_v1::Requests for State {
    fn set_name(&mut self, this: &XdgToplevelIconV1, icon_name: &str) -> wire::Result {
        self.unset_icon(this)?.name = icon_name.to_string();
        Ok(())
    }

    fn add_buffer(
        &mut self,
        this: &XdgToplevelIconV1,
        buffer: WlBuffer,
        _scale: i32,
    ) -> wire::Result {
        let Some(Buffer::Shm(shm)) = self.buffers.get(&buffer).cloned() else {
            return Err(this.error(Error::InvalidBuffer, "the buffer is not in shared memory"));
        };
        if shm.width != shm.height {
            return Err(this.error(Error::InvalidBuffer, "the buffer is not square"));
        }
        let icon = self.unset_icon(this)?;
        // One of the same size stands in for the one before.
        icon.buffers.retain(|other| other.width != shm.width);
        icon.buffers.push(shm);
        Ok(())
    }

    fn destroyed(&mut self, this: &XdgToplevelIconV1) {
        self.toplevel_icons.remove(this);
    }
}
