//! The renderer: GLES 3.0 on a surfaceless EGL context of a GBM device.
//!
//! Everything is drawn into framebuffers backed by GBM buffers, so what a
//! backend gets is always a dmabuf: the nested backend hands it to the host
//! compositor, the DRM backend puts it on screen.

pub mod damage;
mod egl;
mod element;
pub mod format;
pub mod glass;
mod shaders;

pub use self::egl::{is_card, nodes as drm_nodes};

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::mem::ManuallyDrop;
use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;
use std::slice;

use color::{Description, Transform};
use glow::HasContext;
use protocols::wayland::wl_output;

use crate::geometry::{Rect, Scale, Size};

pub use self::egl::DmabufPlane;
pub use self::element::{
    Crop, Effect, Element, ElementKind, Mask, Tint, backdrop_reach, sideways, turned, undone,
    upright,
};
pub use self::format::{PixelFormat, Yuv, YuvMatrix};
use self::glass::Glasses;
use self::shaders::{
    BLUR, EFFECT_FRAGMENT, EFFECT_VERTEX, FROSTED, HEADER, MASK, PLAIN_FRAGMENT, PLAIN_VERTEX,
    SOLID, TEXTURED, VERTEX,
};
use crate::effect::{EffectId, PRELUDE};

/// `DRM_FORMAT_MOD_INVALID`: the modifier is not known.
pub const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// What an output is sent: how the pixels of its buffers are laid out,
/// and what they mean.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Signal {
    pub format: &'static PixelFormat,
    pub color: Description,
}

impl Signal {
    /// What every output takes: eight bits to a channel, meaning what
    /// they always have.
    pub const SDR: Self = Self {
        format: &format::XRGB8888,
        color: Description::SRGB,
    };

    /// HDR10, for a screen that shows up to `peak` candela per square
    /// metre and no less than `min`, with plain white at `white`. Ten
    /// bits to a channel, which is the least the curve needs.
    pub fn hdr10(white: f32, peak: f32, min: f32) -> Self {
        Self {
            format: &format::XRGB2101010,
            color: Description::hdr10(white, peak.max(white), min),
        }
    }
}

/// The same pixels with red and blue the other way round, for a driver
/// that makes buffers of the one and not of the other: NVIDIA's gbm has
/// no XRGB2101010, but has XBGR2101010.
fn swapped(format: &PixelFormat) -> Option<&'static PixelFormat> {
    (*format == format::XRGB2101010).then_some(&format::XBGR2101010)
}

struct TextureInner {
    gl: Rc<glow::Context>,
    id: glow::Texture,
    size: Size,
    /// How GL keeps the pixels that were uploaded to it, where it was
    /// said: pixels of another kind take another texture.
    kept_as: Cell<Option<u32>>,
    /// The EGL image a dmabuf texture samples from.
    image: Option<egl::Image>,
    /// For video: a second texture with the image it samples from. The
    /// first holds how bright each pixel is, this one the two differences
    /// of colour for every four of them.
    chroma: Option<(glow::Texture, egl::Image)>,
    /// For video: the format the two together are.
    video: Option<&'static PixelFormat>,
}

impl Drop for TextureInner {
    fn drop(&mut self) {
        // There is one context and it is always current.
        unsafe {
            self.gl.delete_texture(self.id);
            if let Some((chroma, _)) = &self.chroma {
                self.gl.delete_texture(*chroma);
            }
        }
    }
}

/// A texture; freed when the last clone is dropped.
#[derive(Clone)]
pub struct Texture(Rc<TextureInner>);

impl Texture {
    pub fn size(&self) -> Size {
        self.0.size
    }
}

/// A texture that can be drawn into. Everything the renderer draws, it
/// draws into one of these.
struct Canvas {
    texture: Texture,
    framebuffer: glow::Framebuffer,
}

impl Canvas {
    fn size(&self) -> Size {
        self.texture.0.size
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe { self.texture.0.gl.delete_framebuffer(self.framebuffer) };
    }
}

/// A buffer to draw into, and its description as a dmabuf.
pub struct Target {
    /// The buffer behind it, for backends that hand it to the kernel.
    pub bo: gbm::BufferObject<()>,
    canvas: Canvas,
    /// The frame it was last drawn in; zero for never.
    pub frame: Cell<u64>,
    pub size: Size,
    pub format: &'static PixelFormat,
    /// What its pixels mean.
    pub color: Description,
    pub modifier: u64,
    pub fd: OwnedFd,
    pub stride: u32,
    pub offset: u32,
}

/// Somewhere to draw what is only read back: it has an alpha channel, and
/// no buffer behind it that another process could be handed.
pub struct Offscreen(Canvas);

/// Where the picture for an output is put together when that cannot be
/// done in the output's own buffers: those hold the signal a monitor is
/// sent, and things do not mix in a signal the way an interface is
/// designed to. It has room above 1 for what is brighter than plain
/// white, and below 0 for colours sRGB has none for. What is in it is
/// turned into the signal last, a buffer at a time. The picture of an
/// output that is turned is put together in one as well, the way round
/// it is seen, and turned last.
pub struct Mixer {
    canvas: Canvas,
    /// What its pixels mean: [`Description::blending`] of the signal.
    pub color: Description,
    /// It has that room, which one only there to turn the picture in
    /// does without.
    pub deep: bool,
    /// The frame it was last drawn in; zero for never.
    pub frame: Cell<u64>,
}

impl Mixer {
    pub fn size(&self) -> Size {
        self.canvas.size()
    }
}

/// Backdrops are blurred at a fraction of the resolution, which makes a
/// wide blur cheap and is invisible in the result.
const BLUR_DOWNSCALE: i32 = 4;
/// A blur is made of passes, each along one axis and then the other, and
/// of no more of them than this.
const BLUR_PASSES: usize = 5;
/// How far one pass spreads a point, in texels, when its samples are next
/// to each other: the standard deviation of the kernel in [`BLUR`].
const BLUR_SIGMA: f32 = 1.75;

/// How far apart the samples of each pass of a blur are, in texels, for
/// the passes together to spread a point with the standard deviation
/// `sigma`. The first pass samples neighbours, so that nothing is skipped;
/// what it leaves is smooth enough for the later ones to reach further.
fn blur_spreads(sigma: f32) -> Vec<f32> {
    let mut left = (sigma / BLUR_SIGMA).powi(2);
    let mut spreads = Vec::new();
    while left > 0.05 {
        let pass = spreads.len() + 1;
        let widest = if pass == BLUR_PASSES {
            f32::MAX
        } else {
            pass as f32
        };
        let spread = left.sqrt().min(widest);
        spreads.push(spread);
        left -= spread * spread;
    }
    spreads
}

/// What a picture that is being drawn is made up in.
struct Mix<'a> {
    /// What its colours mean.
    to: &'a Description,
    /// How to get the theme's colours there, when they are not there as
    /// they are.
    theme: Option<&'a Transform>,
}

/// How a backdrop is drawn.
#[derive(Clone, Copy)]
struct Glass {
    radius: f32,
    tint: Tint,
    corner: f32,
    opacity: f32,
    mask: Mask,
    /// Where it shows, if it is cut off: nothing beyond that is taken in
    /// either, in physical pixels.
    within: Option<Rect>,
}

/// An off-screen buffer for the passes of a blur.
struct Scratch {
    framebuffer: glow::Framebuffer,
    texture: glow::Texture,
    size: Size,
}

struct Program {
    id: glow::Program,
    rect: Option<glow::UniformLocation>,
    screen: Option<glow::UniformLocation>,
    /// `opaque` for the texture program, `color` for the solid one.
    extra: Option<glow::UniformLocation>,
    radius: Option<glow::UniformLocation>,
    blur: Option<glow::UniformLocation>,
    ring: Option<glow::UniformLocation>,
    hole: Option<glow::UniformLocation>,
    /// How much of a texture shows.
    alpha: Option<glow::UniformLocation>,
    /// The part of the texture to draw, as x, y, width and height in
    /// texture coordinates.
    uv_map: Option<glow::UniformLocation>,
    /// How to get from what a texture's colours mean to what those of
    /// the picture drawn into do: the uniforms of [`color::GLSL`], in the
    /// order it lists them. The texture program only.
    color: [Option<glow::UniformLocation>; 7],
    /// For video: whether the texture is one, what to add to its
    /// samples, the matrix that makes red, green and blue of them, and
    /// how far from a pixel its colour is looked up. The texture program
    /// only.
    yuv: [Option<glow::UniformLocation>; 4],
    /// What something that comes or goes is in the middle of: how far
    /// along, whether it is going, what it is as a whole and the pixels
    /// to the logical one. Those programs only that draw in an effect.
    effect: [Option<glow::UniformLocation>; 4],
    /// What cuts what is drawn: the box, its corners, and the band it
    /// fades out towards the ends of. See [`Mask`].
    mask: [Option<glow::UniformLocation>; 3],
}

pub struct Renderer {
    gl: Rc<glow::Context>,
    egl: egl::Egl,
    /// Never destroyed: textures and output buffers made on the device are
    /// spread all over the compositor state and may be dropped after the
    /// renderer, and destroying an image on a dead device crashes.
    gbm: ManuallyDrop<gbm::Device<File>>,
    textured: Program,
    solid: Program,
    /// One axis of a Gaussian blur; `extra` is the step between samples.
    blurring: Program,
    /// What is behind frosted glass, of the picture [`Self::blurring`]
    /// made; `extra` is its tint.
    frosted: Program,
    /// The same two programs as `textured` and `solid` for drawing in
    /// an effect, one pair for each effect that was compiled, by its
    /// place among the effects.
    effects: Vec<Option<[Program; 2]>>,
    scratch: [Option<Scratch>; 2],
    _quad: glow::VertexArray,
    /// (fourcc, modifier) pairs clients may send as dmabufs.
    formats: Vec<(u32, u64)>,
    /// The sync file of the frame last handed over without waiting for
    /// the GPU, which may still be drawing it ([`Renderer::fence`]).
    drawing: Rc<RefCell<Option<OwnedFd>>>,
}

impl Renderer {
    /// Opens the first render node, of the card `wanted` names if it has
    /// one ([`crate::config::Gpu`]), and sets up a context on it.
    pub fn new(wanted: Option<&str>) -> Result<Self, String> {
        Self::on_device(egl::render_node(wanted)?)
    }

    /// Sets up a context on a given DRM device.
    pub fn on_device(node: File) -> Result<Self, String> {
        let gbm = gbm::Device::new(node).map_err(|err| format!("gbm: {err}"))?;
        let egl = egl::Egl::new(&gbm)?;
        let gl = Rc::new(egl.gl());
        let formats = egl.dmabuf_formats();
        unsafe {
            let quad = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(quad));
            let buffer = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
            let corners: [f32; 8] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0];
            let bytes: Vec<u8> = corners.iter().flat_map(|f| f.to_ne_bytes()).collect();
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);
            gl.enable(glow::BLEND);
            // Client buffers and everything drawn here is premultiplied.
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            let textured = program(&gl, None, &[color::GLSL, TEXTURED].concat(), "opaque")?;
            let solid = program(&gl, None, SOLID, "fill")?;
            let blurring = program(&gl, None, BLUR, "offset")?;
            let frosted = program(&gl, None, FROSTED, "tint")?;
            Ok(Self {
                gl,
                egl,
                gbm: ManuallyDrop::new(gbm),
                textured,
                solid,
                blurring,
                frosted,
                effects: Vec::new(),
                scratch: [None, None],
                _quad: quad,
                formats,
                drawing: Rc::default(),
            })
        }
    }

    /// Makes what it takes to draw things in an effect, of the shader
    /// that says what the effect looks like ([`crate::effect`]). The
    /// error says what is wrong with the shader; without the programs
    /// what is in the effect is drawn as if it were in none.
    pub fn compile_effect(&mut self, id: EffectId, shader: &str) -> Result<(), String> {
        let at = usize::from(id.0);
        if self.effects.len() <= at {
            self.effects.resize_with(at + 1, || None);
        }
        let gl = &self.gl;
        let textured = &[color::GLSL, TEXTURED].concat();
        // SAFETY: the context is current on this thread, as for all of
        // the renderer.
        let made = unsafe {
            let textured = program(gl, Some(shader), textured, "opaque")?;
            [textured, program(gl, Some(shader), SOLID, "fill")?]
        };
        self.effects[at] = Some(made);
        Ok(())
    }

    pub fn dmabuf_formats(&self) -> &[(u32, u64)] {
        &self.formats
    }

    /// The DRM device it draws on, opened once more: for what is asked
    /// of the device itself, such as its synchronisation objects.
    pub fn open_device(&self) -> std::io::Result<OwnedFd> {
        self.gbm.as_fd().try_clone_to_owned()
    }

    /// The device number of the DRM node in use.
    pub fn device(&self) -> u64 {
        self.egl.device
    }

    fn new_texture(&self, size: Size, image: Option<egl::Image>) -> Result<Texture, String> {
        let gl = &self.gl;
        unsafe {
            let id = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(id));
            smooth(gl);
            if let Some(image) = &image {
                self.egl.bind_image(image);
            }
            Ok(Texture(Rc::new(TextureInner {
                gl: gl.clone(),
                id,
                size,
                kept_as: Cell::new(None),
                image,
                chroma: None,
                video: None,
            })))
        }
    }

    /// Uploads pixels that lie in memory in a format that can be taken
    /// from there. `old` is reused when it has the right size.
    pub fn upload(
        &mut self,
        old: Option<Texture>,
        format: &PixelFormat,
        pixels: &[u8],
        size: Size,
        stride: i32,
    ) -> Result<Texture, String> {
        let bytes = format.bytes;
        let [internal, format, ty] = format.upload.ok_or("not a format for memory")?;
        if !fills(pixels, size, stride, bytes) {
            return Err("fewer pixels than the picture has".into());
        }
        let reusable = old.filter(|old| {
            old.0.size == size && old.0.image.is_none() && old.0.kept_as.get() == Some(internal)
        });
        let fresh = reusable.is_none();
        let texture = match reusable {
            Some(texture) => texture,
            None => self.new_texture(size, None)?,
        };
        let gl = &self.gl;
        let data = glow::PixelUnpackData::Slice(Some(pixels));
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(texture.0.id));
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, stride / bytes);
            if fresh {
                texture.0.kept_as.set(Some(internal));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    internal as i32,
                    size.w,
                    size.h,
                    0,
                    format,
                    ty,
                    data,
                );
            } else {
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, size.w, size.h, format, ty, data);
            }
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        }
        Ok(texture)
    }

    /// Makes a texture that samples straight from a client's dmabuf.
    /// The two planes of video are taken as a picture each.
    pub fn import_dmabuf(
        &mut self,
        size: Size,
        format: &'static PixelFormat,
        modifier: u64,
        planes: &[DmabufPlane<'_>],
    ) -> Result<Texture, String> {
        let Some([first, second]) = format.planes else {
            let image = self.egl.import(size, format.fourcc, modifier, planes)?;
            return self.new_texture(size, Some(image));
        };
        let [bright, coloured] = planes else {
            return Err("video comes in two planes".into());
        };
        // Colour is told for every second pixel of every second row.
        let half = Size::new((size.w + 1) / 2, (size.h + 1) / 2);
        let bright = self
            .egl
            .import(size, first, modifier, slice::from_ref(bright))?;
        let coloured = self
            .egl
            .import(half, second, modifier, slice::from_ref(coloured))?;
        let gl = &self.gl;
        let chroma = unsafe {
            let id = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(id));
            smooth(gl);
            self.egl.bind_image(&coloured);
            id
        };
        let texture = self.new_texture(size, Some(bright))?;
        // Nothing else holds a texture that was just made.
        let Texture(mut inner) = texture;
        match Rc::get_mut(&mut inner) {
            Some(inner) => (inner.chroma, inner.video) = (Some((chroma, coloured)), Some(format)),
            None => unreachable!("a texture that was just made is held elsewhere"),
        }
        Ok(Texture(inner))
    }

    /// Allocates a buffer to render into, for an output that is sent
    /// `signal`.
    pub fn create_target(&mut self, size: Size, signal: Signal) -> Result<Target, String> {
        self.allocate(size, signal, gbm::BufferObjectFlags::RENDERING)
    }

    /// Allocates a buffer to render into that a display controller can
    /// show directly.
    pub fn create_scanout_target(&mut self, size: Size, signal: Signal) -> Result<Target, String> {
        let flags = gbm::BufferObjectFlags::RENDERING | gbm::BufferObjectFlags::SCANOUT;
        self.allocate(size, signal, flags)
    }

    fn allocate(
        &mut self,
        size: Size,
        signal: Signal,
        flags: gbm::BufferObjectFlags,
    ) -> Result<Target, String> {
        let Signal { mut format, color } = signal;
        let (w, h) = (size.w as u32, size.h as u32);
        let create = |format: &PixelFormat| {
            let layout = gbm::Format::try_from(format.fourcc)
                .map_err(|_| format!("gbm does not know the format {:#x}", format.fourcc))?;
            self.gbm
                .create_buffer_object::<()>(w, h, layout, flags)
                .map_err(|err| format!("gbm_bo_create: {err}"))
        };
        let bo = match (create(format), swapped(format)) {
            (Err(_), Some(other)) => {
                format = other;
                create(other)?
            }
            (bo, _) => bo?,
        };
        let fd = bo.fd().map_err(|err| format!("gbm_bo_get_fd: {err}"))?;
        let modifier: u64 = bo.modifier().into();
        let (stride, offset) = (bo.stride(), bo.offset(0));
        let canvas = |renderer: &mut Self, drawn_as: &'static PixelFormat| {
            let planes = [DmabufPlane {
                fd: fd.as_fd(),
                offset,
                stride,
            }];
            let texture = renderer.import_dmabuf(size, drawn_as, modifier, &planes)?;
            renderer.canvas(texture)
        };
        let canvas = match (canvas(self, format), format.drawn_as) {
            (Err(_), Some(other)) => canvas(self, other)?,
            (canvas, _) => canvas?,
        };
        Ok(Target {
            bo,
            canvas,
            frame: Cell::new(0),
            size,
            format,
            color,
            modifier,
            fd,
            stride,
            offset,
        })
    }

    /// Makes a texture one that can be drawn into, if it is of a kind
    /// that can.
    fn canvas(&self, texture: Texture) -> Result<Canvas, String> {
        let gl = &self.gl;
        unsafe {
            let framebuffer = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            let attachment = glow::COLOR_ATTACHMENT0;
            let id = Some(texture.0.id);
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, attachment, glow::TEXTURE_2D, id, 0);
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            if status != glow::FRAMEBUFFER_COMPLETE {
                gl.delete_framebuffer(framebuffer);
                return Err(format!("framebuffer incomplete: {status:#x}"));
            }
            Ok(Canvas {
                texture,
                framebuffer,
            })
        }
    }

    /// Draws the elements back to front, without waiting for the GPU:
    /// [`Renderer::fence`] or [`Renderer::finish`] has to come before the
    /// buffer goes elsewhere. `scale` is the number of target pixels per logical pixel. Only the
    /// parts in `damage` are drawn, which are [`damage::fringed`]; `None`
    /// draws everything. With `kept`, what is behind glass is blurred
    /// only where those say, and their pictures show elsewhere.
    pub fn render(
        &mut self,
        target: &Target,
        scale: Scale,
        background: [f32; 3],
        elements: &[Element],
        damage: Option<&[Rect]>,
        kept: Option<&Glasses>,
    ) {
        let [r, g, b] = background;
        let (canvas, to) = (&target.canvas, &target.color);
        self.paint(canvas, to, scale, [r, g, b, 1.0], elements, damage, kept);
    }

    /// Allocates what the picture for an output that is sent `signal` is
    /// put together in, where the output's buffers will not do for that:
    /// where things do not mix in the signal, or where the picture is
    /// `turned` on its way into them. `size` is the picture's, the way
    /// round it is seen.
    pub fn create_mixer(
        &mut self,
        size: Size,
        signal: Signal,
        turned: bool,
    ) -> Result<Option<Mixer>, String> {
        let color = signal.color.blending();
        let deep = color != signal.color;
        if !deep && !turned {
            return Ok(None);
        }
        let texture = self.new_texture(size, None)?;
        unsafe { self.allocate_pixels(size, deep) };
        let canvas = self.canvas(texture);
        let canvas = canvas.map_err(|err| format!("no room above white to draw into: {err}"))?;
        Ok(Some(Mixer {
            canvas,
            color,
            deep,
            frame: Cell::new(0),
        }))
    }

    /// Draws the elements into a mixer as [`Renderer::render`] does into
    /// a buffer, without waiting for the GPU.
    pub fn mix(
        &mut self,
        mixer: &Mixer,
        scale: Scale,
        background: [f32; 3],
        elements: &[Element],
        damage: Option<&[Rect]>,
        kept: Option<&Glasses>,
    ) {
        let [r, g, b] = background;
        let (canvas, to) = (&mixer.canvas, &mixer.color);
        self.paint(canvas, to, scale, [r, g, b, 1.0], elements, damage, kept);
    }

    /// Turns what is in a mixer into the signal a buffer holds, without
    /// waiting for the GPU, as [`Renderer::render`] does, and the way
    /// round the buffer holds it: turned as `transform` says. Only the
    /// parts in `damage` are; `None` is everything.
    pub fn encode(
        &mut self,
        mixer: &Mixer,
        target: &Target,
        scale: Scale,
        damage: Option<&[Rect]>,
        transform: wl_output::Transform,
    ) {
        let whole = Rect::new(0, 0, target.size.w, target.size.h);
        // The mixer is to the buffer what a surface is to a buffer the
        // client turned the other way.
        let back = undone(transform);
        let parts: Vec<Rect> = match damage {
            Some(damage) => (damage.iter())
                .map(|part| turned(back, mixer.size(), scale.rect(*part)))
                .collect(),
            None => vec![whole],
        };
        let conversion = Transform::between(&mixer.color, &target.color);
        let gl = &self.gl;
        let program = &self.textured;
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.canvas.framebuffer));
            gl.viewport(0, 0, whole.w, whole.h);
            gl.enable(glow::SCISSOR_TEST);
            gl.use_program(Some(program.id));
            let (w, h) = (whole.w as f32, whole.h as f32);
            gl.uniform_2_f32(program.screen.as_ref(), w, h);
            gl.uniform_4_f32(program.rect.as_ref(), 0.0, 0.0, w, h);
            let uv_map = upright(back).columns();
            gl.uniform_matrix_3x2_f32_slice(program.uv_map.as_ref(), false, &uv_map);
            gl.uniform_1_f32(program.extra.as_ref(), 1.0);
            gl.uniform_1_f32(program.alpha.as_ref(), 1.0);
            self.mask(program, scale, &Mask::default());
            self.convert(program, conversion.as_ref());
            gl.uniform_1_f32(program.yuv[0].as_ref(), 0.0);
            gl.bind_texture(glow::TEXTURE_2D, Some(mixer.canvas.texture.0.id));
            for part in parts {
                gl.scissor(part.x, part.y, part.w.max(0), part.h.max(0));
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            }
            gl.disable(glow::SCISSOR_TEST);
        }
    }

    /// Waits until the GPU is done. A buffer goes to another process
    /// next, which knows nothing of when the GPU is: it has to be
    /// complete by then.
    pub fn finish(&self) {
        unsafe { self.gl.finish() };
        self.drawing.borrow_mut().take();
    }

    /// Hands the GPU what it was given, and returns a sync file that
    /// becomes readable once it is done: a buffer can go to the screen
    /// with it, and the display controller waits for it rather than the
    /// compositor. Where the driver makes no such files, waits until the
    /// GPU is done, as [`Renderer::finish`], and there is none.
    pub fn fence(&self) -> Option<OwnedFd> {
        // SAFETY: the context is current on this thread.
        let Some(fence) = self.egl.fence(|| unsafe { self.gl.flush() }) else {
            self.finish();
            return None;
        };
        *self.drawing.borrow_mut() = fence.try_clone().ok();
        Some(fence)
    }

    /// Where the sync file of the frame last handed over without waiting
    /// is kept: what was read in drawing it, client buffers, is given
    /// back once that file is readable ([`crate::protocol::drm_syncobj`]).
    pub fn drawing(&self) -> Rc<RefCell<Option<OwnedFd>>> {
        self.drawing.clone()
    }

    /// Gives the texture that is bound pixels with nothing in them yet:
    /// eight bits to a channel, or, `deep`, sixteen as floating point
    /// numbers, which can tell of more than 1.
    unsafe fn allocate_pixels(&self, size: Size, deep: bool) {
        let (internal, ty) = match deep {
            true => (glow::RGBA16F, glow::HALF_FLOAT),
            false => (glow::RGBA8, glow::UNSIGNED_BYTE),
        };
        let none = glow::PixelUnpackData::Slice(None);
        unsafe {
            self.gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                internal as i32,
                size.w,
                size.h,
                0,
                glow::RGBA,
                ty,
                none,
            );
        }
    }

    /// Tells the texture program whether the texture it draws next is
    /// video, and if so how red, green and blue are had from it; and
    /// puts the second plane of video where the program looks for it.
    unsafe fn read_video(&self, program: &Program, texture: &Texture, yuv: &Yuv) {
        let gl = &self.gl;
        let [is, offset, matrix, shift] = &program.yuv;
        unsafe {
            let (Some((chroma, _)), Some(format)) = (&texture.0.chroma, texture.0.video) else {
                gl.uniform_1_f32(is.as_ref(), 0.0);
                return;
            };
            let ([y, u, v], columns) = yuv.to_rgb(format);
            gl.uniform_1_f32(is.as_ref(), 1.0);
            gl.uniform_3_f32(offset.as_ref(), y, u, v);
            gl.uniform_matrix_3_f32_slice(matrix.as_ref(), false, &columns);
            // In parts of the second plane, which has half as many
            // pixels each way as the picture.
            let (across, down) = yuv.shift();
            let size = texture.0.size;
            let (w, h) = (
                (size.w as f32 / 2.0).max(1.0),
                (size.h as f32 / 2.0).max(1.0),
            );
            gl.uniform_2_f32(shift.as_ref(), across / w, down / h);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(*chroma));
            gl.active_texture(glow::TEXTURE0);
        }
    }

    /// Tells the texture program how to get from what the colours of the
    /// texture it draws next mean to what those of the picture do.
    /// `None` leaves them as they are.
    unsafe fn convert(&self, program: &Program, transform: Option<&Transform>) {
        let gl = &self.gl;
        let [
            decode,
            decode_power,
            matrix,
            tone,
            gain,
            encode,
            encode_power,
        ] = &program.color;
        unsafe {
            let Some(transform) = transform else {
                gl.uniform_1_i32(decode.as_ref(), -1);
                return;
            };
            let (curve, power) = transform.decode.code();
            gl.uniform_1_i32(decode.as_ref(), curve);
            gl.uniform_1_f32(decode_power.as_ref(), power);
            gl.uniform_matrix_3_f32_slice(matrix.as_ref(), false, &transform.columns());
            let [from, to, white] = match transform.tone {
                Some(tone) => [tone.from, tone.to, tone.white],
                None => [0.0; 3],
            };
            gl.uniform_3_f32(tone.as_ref(), from, to, white);
            gl.uniform_1_f32(gain.as_ref(), transform.gain);
            let (curve, power) = transform.encode.code();
            gl.uniform_1_i32(encode.as_ref(), curve);
            gl.uniform_1_f32(encode_power.as_ref(), power);
        }
    }

    /// Allocates something to draw into and read back.
    pub fn create_offscreen(&mut self, size: Size) -> Result<Offscreen, String> {
        let texture = self.new_texture(size, None)?;
        unsafe { self.allocate_pixels(size, false) };
        Ok(Offscreen(self.canvas(texture)?))
    }

    /// Draws all of the elements over a background, which is premultiplied
    /// and need not be opaque, and returns the picture as tightly packed
    /// RGBA rows, top row first. The picture is one for a screen that
    /// knows nothing of HDR, whatever the elements are.
    pub fn render_offscreen(
        &mut self,
        picture: &Offscreen,
        scale: Scale,
        background: [f32; 4],
        elements: &[Element],
    ) -> Vec<u8> {
        let to = &Description::SRGB;
        self.paint(&picture.0, to, scale, background, elements, None, None);
        self.read(&picture.0)
    }

    /// Makes a texture with nothing in it yet that can be drawn into
    /// ([`Renderer::render_texture`]): a picture the compositor makes
    /// for itself.
    pub fn create_texture(&mut self, size: Size) -> Result<Texture, String> {
        let texture = self.new_texture(size, None)?;
        unsafe { self.allocate_pixels(size, false) };
        Ok(texture)
    }

    /// Draws all of the elements into a texture, which has to be one that
    /// can be drawn into; one that samples from a dmabuf then has that
    /// buffer hold the picture, which is one for a screen that knows
    /// nothing of HDR. The background is premultiplied.
    pub fn render_texture(
        &mut self,
        texture: &Texture,
        scale: Scale,
        background: [f32; 4],
        elements: &[Element],
    ) -> Result<(), String> {
        let canvas = self.canvas(texture.clone())?;
        let to = &Description::SRGB;
        self.paint(&canvas, to, scale, background, elements, None, None);
        self.finish();
        Ok(())
    }

    /// Draws the elements into something whose colours mean what `to`
    /// says. The background is premultiplied; it and every other colour
    /// that is not a picture's is one of the theme's, which are sRGB.
    /// Without `kept`, all glass is blurred as it is drawn.
    #[allow(clippy::too_many_arguments)]
    fn paint(
        &mut self,
        target: &Canvas,
        to: &Description,
        scale: Scale,
        background: [f32; 4],
        elements: &[Element],
        damage: Option<&[Rect]>,
        kept: Option<&Glasses>,
    ) {
        let theme = Transform::between(&Description::SRGB, to);
        let background = match (&theme, background) {
            (Some(theme), [r, g, b, a]) if a > 0.0 => {
                let [r, g, b] = theme.apply([r / a, g / a, b / a]);
                [r * a, g * a, b * a, a]
            }
            _ => background,
        };
        let mix = Mix {
            to,
            theme: theme.as_ref(),
        };
        // Each part as the scissor box in target pixels and, for choosing
        // what to draw, in logical pixels. The box ends where what lies
        // next to the part begins: see [`damage::fringed`].
        let scaled = |part: &Rect| (scale.rect(*part), Some(*part));
        let everything = (Rect::new(0, 0, target.size().w, target.size().h), None);
        let parts: Vec<(Rect, Option<Rect>)> = match damage {
            Some(damage) => damage.iter().map(scaled).collect(),
            None => vec![everything],
        };
        let gl = self.gl.clone();
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
            gl.viewport(0, 0, target.size().w, target.size().h);
            gl.enable(glow::SCISSOR_TEST);
            let [r, g, b, a] = background;
            gl.clear_color(r, g, b, a);
        }
        for (scissor, part) in parts {
            // Row 0 is the top row here, so there is no flip for the
            // scissor box either.
            unsafe {
                gl.scissor(scissor.x, scissor.y, scissor.w.max(0), scissor.h.max(0));
                gl.clear(glow::COLOR_BUFFER_BIT);
            }
            for element in elements {
                if part.is_some_and(|part| element.reach().intersect(part).is_none()) {
                    continue;
                }
                // An element that is cut off is drawn in what is left of
                // the box when its own is taken into account.
                let cut = element
                    .clip
                    .map(|clip| scale.rect(clip).intersect(scissor).unwrap_or_default());
                if cut.is_some_and(|cut| cut.is_empty()) {
                    continue;
                }
                if let Some(cut) = cut {
                    unsafe { gl.scissor(cut.x, cut.y, cut.w, cut.h) };
                }
                match element.kind {
                    ElementKind::Backdrop {
                        radius,
                        tint,
                        corner,
                        ref parts,
                    } => {
                        let glass = Glass {
                            radius,
                            tint,
                            corner,
                            opacity: element.opacity,
                            mask: element.mask,
                            within: element.clip.map(|clip| scale.rect(clip)),
                        };
                        let kept = kept.map(|kept| (kept, element.key));
                        self.draw_backdrop(target, scale, element.rect, parts, glass, kept);
                    }
                    _ => self.draw(target, &mix, scale, element),
                }
                if cut.is_some() {
                    unsafe { gl.scissor(scissor.x, scissor.y, scissor.w.max(0), scissor.h.max(0)) };
                }
            }
        }
        unsafe { gl.disable(glow::SCISSOR_TEST) };
    }

    fn draw(&self, target: &Canvas, mix: &Mix<'_>, scale: Scale, element: &Element) {
        let gl = &self.gl;
        // In an effect it is drawn by the programs made for that
        // effect; one that could not be made is as good as none.
        let effect = element.effect.and_then(|effect| {
            let made = self.effects.get(usize::from(effect.id.0))?.as_ref()?;
            Some((effect, made))
        });
        let program = match (&element.kind, effect) {
            (ElementKind::Texture { .. }, None) => &self.textured,
            (ElementKind::Texture { .. }, Some((_, made))) => &made[0],
            (_, None) => &self.solid,
            (_, Some((_, made))) => &made[1],
        };
        // On whole pixels of the target, so that a picture made for
        // them is shown as it is.
        let Rect { x, y, w, h } = scale.rect(element.rect);
        let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
        unsafe {
            gl.use_program(Some(program.id));
            let screen = (target.size().w as f32, target.size().h as f32);
            gl.uniform_2_f32(program.screen.as_ref(), screen.0, screen.1);
            gl.uniform_4_f32(program.rect.as_ref(), x, y, w, h);
            gl.uniform_matrix_3x2_f32_slice(program.uv_map.as_ref(), false, &Crop::ALL.columns());
            self.mask(program, scale, &element.mask);
            if let Some((effect, _)) = effect {
                let [time, out, frame, unit] = &program.effect;
                let leaving = if effect.leaving { 1.0 } else { 0.0 };
                let Rect { x, y, w, h } = scale.rect(effect.frame);
                let [x, y, w, h] = [x, y, w, h].map(|side| side as f32);
                gl.uniform_1_f32(time.as_ref(), effect.time);
                gl.uniform_1_f32(out.as_ref(), leaving);
                gl.uniform_4_f32(frame.as_ref(), x, y, w, h);
                gl.uniform_1_f32(unit.as_ref(), scale.as_f32());
            }
            match &element.kind {
                ElementKind::Texture {
                    texture,
                    opaque,
                    crop,
                    color,
                    yuv,
                } => {
                    let map = program.uv_map.as_ref();
                    gl.uniform_matrix_3x2_f32_slice(map, false, &crop.columns());
                    self.convert(program, Transform::between(color, mix.to).as_ref());
                    self.read_video(program, texture, yuv);
                    gl.bind_texture(glow::TEXTURE_2D, Some(texture.0.id));
                    let opaque = if *opaque { 1.0 } else { 0.0 };
                    gl.uniform_1_f32(program.extra.as_ref(), opaque);
                    gl.uniform_1_f32(program.alpha.as_ref(), element.opacity);
                }
                ElementKind::Solid {
                    color,
                    radius,
                    blur,
                    ring,
                    hole,
                } => {
                    let [r, g, b, a] = *color;
                    let [r, g, b] = match mix.theme {
                        Some(theme) => theme.apply([r, g, b]),
                        None => [r, g, b],
                    };
                    gl.uniform_4_f32(program.extra.as_ref(), r, g, b, a * element.opacity);
                    gl.uniform_1_f32(program.blur.as_ref(), *blur * scale.as_f32());
                    gl.uniform_1_f32(program.radius.as_ref(), *radius * scale.as_f32());
                    gl.uniform_1_f32(program.ring.as_ref(), *ring * scale.as_f32());
                    // The shader measures the hole from the element's own corner.
                    let hole = hole.map_or(Rect::default(), |hole| {
                        let hole = scale.rect(hole);
                        Rect {
                            x: hole.x - x as i32,
                            y: hole.y - y as i32,
                            ..hole
                        }
                    });
                    let [x, y, w, h] = [hole.x, hole.y, hole.w, hole.h].map(|side| side as f32);
                    gl.uniform_4_f32(program.hole.as_ref(), x, y, w, h);
                }
                ElementKind::Backdrop { .. } => return,
            }
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }
    }

    /// Tells a program in use what cuts what it draws next.
    fn mask(&self, program: &Program, scale: Scale, mask: &Mask) {
        let gl = &self.gl;
        let [cut, corner, fade] = &program.mask;
        let (round, by) = mask.round.unwrap_or_default();
        let Rect { x, y, w, h } = scale.rect(round);
        let (band, reach) = mask.fade.unwrap_or_default();
        let band = scale.rect(band);
        let (left, right) = (band.x as f32, band.right() as f32);
        unsafe {
            gl.uniform_4_f32(cut.as_ref(), x as f32, y as f32, w as f32, h as f32);
            gl.uniform_1_f32(corner.as_ref(), by * scale.as_f32());
            gl.uniform_3_f32(fade.as_ref(), left, right, reach * scale.as_f32());
        }
    }

    /// Makes sure a scratch buffer of the given size exists.
    fn scratch(&mut self, index: usize, size: Size) -> Option<(glow::Framebuffer, glow::Texture)> {
        if let Some(old) = self.scratch[index].take_if(|old| old.size != size) {
            unsafe {
                self.gl.delete_framebuffer(old.framebuffer);
                self.gl.delete_texture(old.texture);
            }
        }
        if self.scratch[index].is_none() {
            let gl = &self.gl;
            unsafe {
                let texture = gl.create_texture().ok()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                smooth(gl);
                // Eight bits will do: what is behind glass is cut off at
                // plain white, and at what sRGB has colours for, anyway.
                self.allocate_pixels(size, false);
                let framebuffer = gl.create_framebuffer().ok()?;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
                let attachment = glow::COLOR_ATTACHMENT0;
                let id = Some(texture);
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, attachment, glow::TEXTURE_2D, id, 0);
                self.scratch[index] = Some(Scratch {
                    framebuffer,
                    texture,
                    size,
                });
            }
        }
        let scratch = self.scratch[index].as_ref()?;
        Some((scratch.framebuffer, scratch.texture))
    }

    /// Makes a picture of what is in a part of the target, blurred, at a
    /// fraction of its size: `radius` is how far, in pixels of the
    /// target. With `kept` and the key of an element the picture is
    /// kept for it, in place of the one there was. The scissor box and
    /// blending are off after this, and the target is not what is drawn
    /// into.
    fn blur(
        &mut self,
        target: &Canvas,
        source: Rect,
        radius: f32,
        kept: Option<(&Glasses, u64)>,
    ) -> Option<glow::Texture> {
        let size = Size::new(
            (source.w / BLUR_DOWNSCALE).max(1),
            (source.h / BLUR_DOWNSCALE).max(1),
        );
        // A picture that is kept is blurred where it is kept: the last
        // pass leaves it in the first of the two it goes between.
        let old = kept.and_then(|(kept, key)| kept.take(key));
        let canvas = old.and_then(|old| {
            let fits = old.filter(|old| old.size() == size);
            fits.or_else(|| self.blur_canvas(size))
        });
        let first = match &canvas {
            Some(canvas) => Some((canvas.framebuffer, canvas.texture.0.id)),
            None => self.scratch(0, size),
        };
        let (first, second) = (first?, self.scratch(1, size)?);
        let gl = &self.gl;
        let program = &self.blurring;
        // The radius is two standard deviations: nearly all of what a
        // point is spread over lies within it.
        let sigma = (radius / 2.0 / BLUR_DOWNSCALE as f32).max(BLUR_SIGMA);
        // SAFETY: the context is current on this thread, as for all of
        // the renderer.
        unsafe {
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(target.framebuffer));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(first.0));
            let (x0, y0, x1, y1) = (source.x, source.y, source.right(), source.bottom());
            let (mask, filter) = (glow::COLOR_BUFFER_BIT, glow::LINEAR);
            gl.blit_framebuffer(x0, y0, x1, y1, 0, 0, size.w, size.h, mask, filter);

            gl.viewport(0, 0, size.w, size.h);
            let (w, h) = (size.w as f32, size.h as f32);
            gl.use_program(Some(program.id));
            gl.uniform_2_f32(program.screen.as_ref(), w, h);
            gl.uniform_4_f32(program.rect.as_ref(), 0.0, 0.0, w, h);
            gl.uniform_matrix_3x2_f32_slice(program.uv_map.as_ref(), false, &Crop::ALL.columns());
            for spread in blur_spreads(sigma) {
                for (from, to, offset) in [
                    (first, second, (spread / w, 0.0)),
                    (second, first, (0.0, spread / h)),
                ] {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(to.0));
                    gl.bind_texture(glow::TEXTURE_2D, Some(from.1));
                    gl.uniform_2_f32(program.extra.as_ref(), offset.0, offset.1);
                    gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                }
            }
        }
        if let (Some((kept, key)), Some(canvas)) = (kept, canvas) {
            kept.keep(key, canvas, source);
        }
        Some(first.1)
    }

    /// Something to keep a blurred picture in. Eight bits will do, as
    /// for [`Self::scratch`].
    fn blur_canvas(&self, size: Size) -> Option<Canvas> {
        let texture = self.new_texture(size, None).ok()?;
        unsafe { self.allocate_pixels(size, false) };
        self.canvas(texture).ok()
    }

    /// Draws what is in the target behind a rectangle back into it,
    /// blurred, over what is there by as much as `opacity` says: in the
    /// given parts of the rectangle, or in all of it when there are none.
    /// The scissor box in force is kept. With `kept` and the key of the
    /// element, the blurred picture is the one kept for it while that
    /// stands, and the one made here is kept ([`glass`]).
    fn draw_backdrop(
        &mut self,
        target: &Canvas,
        scale: Scale,
        rect: Rect,
        parts: &[Rect],
        glass: Glass,
        kept: Option<(&Glasses, u64)>,
    ) {
        let Glass {
            radius,
            tint,
            corner,
            opacity,
            mask: cut,
            within,
        } = glass;
        let whole = Rect::new(0, 0, target.size().w, target.size().h);
        let bounds = within.map_or(Some(whole), |within| within.intersect(whole));
        let Some(bounds) = bounds else {
            return;
        };
        let scaled = |rect: &Rect| scale.rect(*rect);
        let physical = scaled(&rect);
        // What is read: the rectangle and as far around it as the blur
        // reaches, so that its edges take in what lies beyond them; but
        // nothing of where it is cut off, which is no part of the
        // picture it is in.
        let reach = backdrop_reach(radius) * scale.ceil();
        let (Some(_), Some(source)) = (
            physical.intersect(bounds),
            physical
                .outset(reach, reach, reach, reach)
                .intersect(bounds),
        ) else {
            // Nothing of it shows: no picture of it is kept either.
            kept.and_then(|(kept, key)| kept.take(key));
            return;
        };
        let shown = if parts.is_empty() {
            slice::from_ref(&rect)
        } else {
            parts
        };
        let standing = kept.and_then(|(kept, key)| kept.picture(key, source));
        let sigma = radius * scale.as_f32();
        let Some(picture) = standing.or_else(|| self.blur(target, source, sigma, kept)) else {
            return;
        };
        let gl = &self.gl;
        // SAFETY: the context is current on this thread, as for all of
        // the renderer.
        unsafe {
            // Back to the target: of the blurred picture, what was behind
            // each part goes where that part is.
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
            gl.viewport(0, 0, target.size().w, target.size().h);
            gl.enable(glow::SCISSOR_TEST);
            gl.enable(glow::BLEND);
            let program = &self.frosted;
            gl.use_program(Some(program.id));
            gl.uniform_2_f32(program.screen.as_ref(), whole.w as f32, whole.h as f32);
            gl.uniform_1_f32(program.alpha.as_ref(), opacity);
            let tint = match tint {
                Tint::Clear => 0.0,
                Tint::Dark => 1.0,
                Tint::Light => 2.0,
            };
            gl.uniform_1_f32(program.extra.as_ref(), tint);
            gl.uniform_1_f32(program.radius.as_ref(), corner * scale.as_f32());
            self.mask(program, scale, &cut);
            gl.bind_texture(glow::TEXTURE_2D, Some(picture));
            for part in shown
                .iter()
                .filter_map(|part| scaled(part).intersect(whole))
            {
                let (x, y, w, h) = (part.x as f32, part.y as f32, part.w as f32, part.h as f32);
                gl.uniform_4_f32(program.rect.as_ref(), x, y, w, h);
                let (sw, sh) = (source.w as f32, source.h as f32);
                let (u, v) = ((x - source.x as f32) / sw, (y - source.y as f32) / sh);
                let part = Crop::ALL.part([u, v, w / sw, h / sh]);
                gl.uniform_matrix_3x2_f32_slice(program.uv_map.as_ref(), false, &part.columns());
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            }
        }
    }

    /// Uploads a picture given as tightly packed RGBA rows, with smaller
    /// copies of itself for when it is drawn much smaller than it is.
    pub fn upload_picture(&self, pixels: &[u8], size: Size) -> Result<Texture, String> {
        if !fills(pixels, size, size.w.saturating_mul(4), 4) {
            return Err("fewer pixels than the picture has".into());
        }
        let texture = self.new_texture(size, None)?;
        let gl = &self.gl;
        let data = glow::PixelUnpackData::Slice(Some(pixels));
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(texture.0.id));
            let (format, ty) = (glow::RGBA, glow::UNSIGNED_BYTE);
            let internal = glow::RGBA8 as i32;
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                internal,
                size.w,
                size.h,
                0,
                format,
                ty,
                data,
            );
            gl.generate_mipmap(glow::TEXTURE_2D);
            let filter = glow::LINEAR_MIPMAP_LINEAR as i32;
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, filter);
        }
        Ok(texture)
    }

    /// Reads a target back as tightly packed RGBA rows, top row first.
    pub fn read_pixels(&mut self, target: &Target) -> Vec<u8> {
        self.read(&target.canvas)
    }

    fn read(&self, target: &Canvas) -> Vec<u8> {
        let mut pixels = vec![0u8; (target.size().w * target.size().h * 4) as usize];
        let gl = &self.gl;
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.framebuffer));
            let data = glow::PixelPackData::Slice(Some(&mut pixels));
            let (w, h) = (target.size().w, target.size().h);
            gl.read_pixels(0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, data);
        }
        pixels
    }
}

/// Whether there are as many pixels as are read of a picture of that
/// size, whose rows are `stride` bytes apart and whose pixels are `bytes`
/// long. What reads them takes its word for where they end.
fn fills(pixels: &[u8], size: Size, stride: i32, bytes: i32) -> bool {
    let [w, h, stride, bytes] = [size.w, size.h, stride, bytes].map(|n| n.max(0) as usize);
    if w == 0 || h == 0 {
        return true;
    }
    // The last row ends with its last pixel, not with its stride.
    let row = w.checked_mul(bytes);
    let all = row.and_then(|row| (h - 1).checked_mul(stride)?.checked_add(row));
    row.is_some_and(|row| row <= stride) && all.is_some_and(|all| all <= pixels.len())
}

/// Makes the texture that is bound one that is sampled smoothly and does
/// not repeat.
unsafe fn smooth(gl: &glow::Context) {
    for (name, value) in [
        (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
        (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
    ] {
        unsafe { gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32) };
    }
}

/// Makes a program of a fragment shader. With the shader of an effect
/// it is one that draws in that effect; without, one that draws things
/// as they are.
unsafe fn program(
    gl: &glow::Context,
    effect: Option<&str>,
    fragment: &str,
    extra: &str,
) -> Result<Program, String> {
    unsafe {
        let id = gl.create_program()?;
        let sources = match effect {
            Some(effect) => [
                (
                    glow::VERTEX_SHADER,
                    vec![HEADER, PRELUDE, effect, EFFECT_VERTEX, VERTEX],
                ),
                (
                    glow::FRAGMENT_SHADER,
                    vec![HEADER, PRELUDE, effect, EFFECT_FRAGMENT, MASK, fragment],
                ),
            ],
            None => [
                (glow::VERTEX_SHADER, vec![HEADER, PLAIN_VERTEX, VERTEX]),
                (
                    glow::FRAGMENT_SHADER,
                    vec![HEADER, PLAIN_FRAGMENT, MASK, fragment],
                ),
            ],
        };
        for (kind, source) in sources {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, &source.concat());
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                return Err(format!("shader: {}", gl.get_shader_info_log(shader)));
            }
            gl.attach_shader(id, shader);
        }
        gl.link_program(id);
        if !gl.get_program_link_status(id) {
            return Err(format!("program: {}", gl.get_program_info_log(id)));
        }
        Ok(Program {
            id,
            rect: gl.get_uniform_location(id, "rect"),
            screen: gl.get_uniform_location(id, "screen"),
            extra: gl.get_uniform_location(id, extra),
            radius: gl.get_uniform_location(id, "radius"),
            blur: gl.get_uniform_location(id, "blur"),
            ring: gl.get_uniform_location(id, "ring"),
            hole: gl.get_uniform_location(id, "hole"),
            alpha: gl.get_uniform_location(id, "alpha"),
            uv_map: gl.get_uniform_location(id, "uv_map"),
            yuv: {
                // The second plane is always looked for in the same place.
                gl.use_program(Some(id));
                let second = gl.get_uniform_location(id, "tex_chroma");
                gl.uniform_1_i32(second.as_ref(), 1);
                ["yuv", "yuv_offset", "yuv_matrix", "yuv_shift"]
                    .map(|name| gl.get_uniform_location(id, name))
            },
            color: [
                "color_decode",
                "color_decode_power",
                "color_matrix",
                "color_tone",
                "color_gain",
                "color_encode",
                "color_encode_power",
            ]
            .map(|name| gl.get_uniform_location(id, name)),
            effect: ["effect_time", "effect_out", "effect_box", "effect_unit"]
                .map(|name| gl.get_uniform_location(id, name)),
            mask: ["cut", "cut_corner", "fade"].map(|name| gl.get_uniform_location(id, name)),
        })
    }
}

#[cfg(test)]
mod tests;
