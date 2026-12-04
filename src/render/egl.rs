//! EGL setup and the extension entry points the bindings do not cover.

use std::ffi::c_void;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use gbm::AsRaw;
use khronos_egl as egl;

use super::MOD_INVALID;
use crate::geometry::Size;

pub const GL_BGRA_EXT: u32 = 0x80E1;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const PLATFORM_GBM: egl::Enum = 0x31D7;
const LINUX_DMA_BUF: egl::Enum = 0x3270;
const LINUX_DRM_FOURCC: usize = 0x3271;
const IMAGE_PRESERVED: usize = 0x30D2;
/// `EGL_SYNC_NATIVE_FENCE_ANDROID`: a sync object that is a sync file.
const SYNC_NATIVE_FENCE: egl::Enum = 0x3144;
/// Per plane: fd, offset, pitch, modifier low and high word.
const PLANE_ATTRIBS: [[usize; 5]; 4] = [
    [0x3272, 0x3273, 0x3274, 0x3443, 0x3444],
    [0x3275, 0x3276, 0x3277, 0x3445, 0x3446],
    [0x3278, 0x3279, 0x327A, 0x3447, 0x3448],
    [0x3440, 0x3441, 0x3442, 0x3449, 0x344A],
];

/// What `eglGetProcAddress` returns.
type Untyped = extern "system" fn();
type ImageTargetTexture = unsafe extern "system" fn(u32, *const c_void);
type QueryFormats = unsafe extern "system" fn(*mut c_void, i32, *mut i32, *mut i32) -> u32;
type QueryModifiers =
    unsafe extern "system" fn(*mut c_void, i32, i32, *mut u64, *mut u32, *mut i32) -> u32;
type CreateSync = unsafe extern "system" fn(*mut c_void, egl::Enum, *const egl::Int) -> *mut c_void;
type DestroySync = unsafe extern "system" fn(*mut c_void, *mut c_void) -> u32;
type DupFence = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;

pub struct DmabufPlane<'a> {
    pub fd: BorrowedFd<'a>,
    pub offset: u32,
    pub stride: u32,
}

/// An `EGLImage`, destroyed on drop.
pub struct Image {
    raw: egl::Image,
    display: egl::Display,
}

impl Drop for Image {
    fn drop(&mut self) {
        let _ = egl::Instance::new(egl::Static).destroy_image(self.display, self.raw);
    }
}

pub struct Egl {
    instance: egl::Instance<egl::Static>,
    display: egl::Display,
    image_target_texture: ImageTargetTexture,
    /// What makes a sync file of what the GPU was given, where the
    /// driver can (`EGL_ANDROID_native_fence_sync`).
    fences: Option<(CreateSync, DestroySync, DupFence)>,
    pub device: u64,
}

/// The first DRM render node, of the card `wanted` names if it has one.
pub fn render_node(wanted: Option<&str>) -> Result<File, String> {
    let nodes = nodes("renderD", wanted).map_err(|err| format!("/dev/dri: {err}"))?;
    let path = nodes.first().ok_or("no DRM render node")?;
    let node = File::options().read(true).write(true).open(path);
    node.map_err(|err| format!("{}: {err}", path.display()))
}

/// The DRM nodes whose names start with `kind` (`card`, `renderD`) in
/// order, those of the card `wanted` names first. A name that fits no
/// card is said, and changes nothing.
pub fn nodes(kind: &str, wanted: Option<&str>) -> io::Result<Vec<PathBuf>> {
    let mut nodes: Vec<PathBuf> = fs::read_dir("/dev/dri")?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            let name = path.file_name().and_then(|name| name.to_str());
            name.is_some_and(|name| name.starts_with(kind))
        })
        .collect();
    nodes.sort();
    if let Some(wanted) = wanted {
        // A stable sort keeps the rest in order.
        nodes.sort_by_key(|node| !is_card(node, wanted));
        if !nodes.first().is_some_and(|node| is_card(node, wanted)) {
            tracing::warn!("no graphics card is `{wanted}`");
        }
    }
    Ok(nodes)
}

/// Whether a DRM node belongs to the card `wanted` names: by the name of
/// its driver, its PCI address (with or without the domain) or a device
/// file of the same card.
pub fn is_card(node: &Path, wanted: &str) -> bool {
    // What the kernel knows of the card a node is of.
    let device = |node: &Path| {
        let name = fs::canonicalize(node).ok()?.file_name()?.to_owned();
        fs::canonicalize(Path::new("/sys/class/drm").join(name).join("device")).ok()
    };
    let Some(card) = device(node) else {
        return false;
    };
    let driver = fs::read_link(card.join("driver")).ok();
    let address = card.file_name().and_then(|name| name.to_str());
    driver.is_some_and(|driver| driver.file_name().is_some_and(|name| name == wanted))
        || address.is_some_and(|address| {
            address == wanted || address.strip_prefix("0000:") == Some(wanted)
        })
        || device(Path::new(wanted)).is_some_and(|other| other == card)
}

impl Egl {
    pub fn new(gbm: &gbm::Device<File>) -> Result<Self, String> {
        let instance = egl::Instance::new(egl::Static);
        let error = |what: &'static str| move |err: egl::Error| format!("{what}: {err}");
        let native = gbm.as_raw() as *mut c_void;
        let display =
            unsafe { instance.get_platform_display(PLATFORM_GBM, native, &[egl::ATTRIB_NONE]) }
                .map_err(error("eglGetPlatformDisplay"))?;
        instance
            .initialize(display)
            .map_err(error("eglInitialize"))?;
        let extensions = instance
            .query_string(Some(display), egl::EXTENSIONS)
            .map_err(error("eglQueryString"))?
            .to_string_lossy();
        for needed in [
            "EGL_KHR_surfaceless_context",
            "EGL_EXT_image_dma_buf_import",
        ] {
            if !extensions.split(' ').any(|have| have == needed) {
                return Err(format!("EGL lacks {needed}"));
            }
        }
        instance
            .bind_api(egl::OPENGL_ES_API)
            .map_err(error("eglBindAPI"))?;
        let config_attribs = [egl::RENDERABLE_TYPE, egl::OPENGL_ES3_BIT, egl::NONE];
        let config = instance
            .choose_first_config(display, &config_attribs)
            .map_err(error("eglChooseConfig"))?
            .ok_or("no EGL config for GLES 3")?;
        let context_attribs = [egl::CONTEXT_MAJOR_VERSION, 3, egl::NONE];
        let context = instance
            .create_context(display, config, None, &context_attribs)
            .map_err(error("eglCreateContext"))?;
        instance
            .make_current(display, None, None, Some(context))
            .map_err(error("eglMakeCurrent"))?;
        let image_target_texture = instance
            .get_proc_address("glEGLImageTargetTexture2DOES")
            .ok_or("GLES lacks OES_EGL_image")?;
        let device = gbm_device_number(gbm)?;
        let has = |name: &str| extensions.split(' ').any(|have| have == name);
        let fences = (has("EGL_KHR_fence_sync") && has("EGL_ANDROID_native_fence_sync"))
            .then(|| {
                let function = |name| instance.get_proc_address(name);
                let functions = (
                    function("eglCreateSyncKHR")?,
                    function("eglDestroySyncKHR")?,
                    function("eglDupNativeFenceFDANDROID")?,
                );
                // SAFETY: the signatures are the ones the extensions specify.
                Some(unsafe {
                    (
                        std::mem::transmute::<Untyped, CreateSync>(functions.0),
                        std::mem::transmute::<Untyped, DestroySync>(functions.1),
                        std::mem::transmute::<Untyped, DupFence>(functions.2),
                    )
                })
            })
            .flatten();
        if fences.is_none() {
            tracing::info!("EGL makes no sync files: each frame is waited for");
        }
        Ok(Self {
            instance,
            display,
            // SAFETY: the signature is the one the extension specifies.
            image_target_texture: unsafe {
                std::mem::transmute::<Untyped, ImageTargetTexture>(image_target_texture)
            },
            fences,
            device,
        })
    }

    pub fn gl(&self) -> glow::Context {
        let loader = |name: &str| match self.instance.get_proc_address(name) {
            Some(function) => function as *const c_void,
            None => std::ptr::null(),
        };
        unsafe { glow::Context::from_loader_function(loader) }
    }

    /// A sync file that becomes readable once the GPU is done with what
    /// it was given so far, which `flush` hands it: none where the driver
    /// cannot make one.
    pub fn fence(&self, flush: impl FnOnce()) -> Option<OwnedFd> {
        let (create, destroy, dup) = self.fences?;
        let display = self.display.as_ptr();
        // SAFETY: the display is initialized and a context is current;
        // the sync object is made, read and destroyed here.
        unsafe {
            let sync = create(display, SYNC_NATIVE_FENCE, [egl::NONE].as_ptr());
            if sync.is_null() {
                return None;
            }
            // The file is made once the commands before it are flushed.
            flush();
            let fd = dup(display, sync);
            destroy(display, sync);
            (fd >= 0).then(|| OwnedFd::from_raw_fd(fd))
        }
    }

    /// Attaches an image to the texture bound to `GL_TEXTURE_2D`.
    pub fn bind_image(&self, image: &Image) {
        unsafe { (self.image_target_texture)(GL_TEXTURE_2D, image.raw.as_ptr()) };
    }

    pub fn import(
        &self,
        size: Size,
        format: u32,
        modifier: u64,
        planes: &[DmabufPlane<'_>],
    ) -> Result<Image, String> {
        let mut attribs = vec![
            egl::WIDTH as usize,
            size.w as usize,
            egl::HEIGHT as usize,
            size.h as usize,
            LINUX_DRM_FOURCC,
            format as usize,
            IMAGE_PRESERVED,
            1,
        ];
        for (plane, names) in planes.iter().zip(PLANE_ATTRIBS) {
            attribs.extend([names[0], plane.fd.as_raw_fd() as usize]);
            attribs.extend([names[1], plane.offset as usize]);
            attribs.extend([names[2], plane.stride as usize]);
            if modifier != MOD_INVALID {
                attribs.extend([names[3], (modifier & 0xffff_ffff) as usize]);
                attribs.extend([names[4], (modifier >> 32) as usize]);
            }
        }
        attribs.push(egl::ATTRIB_NONE);
        // SAFETY: dmabuf import takes no context and no client buffer.
        let (context, buffer) = unsafe {
            (
                egl::Context::from_ptr(egl::NO_CONTEXT),
                egl::ClientBuffer::from_ptr(std::ptr::null_mut()),
            )
        };
        let raw = self
            .instance
            .create_image(self.display, context, LINUX_DMA_BUF, buffer, &attribs)
            .map_err(|err| format!("dmabuf import: {err}"))?;
        Ok(Image {
            raw,
            display: self.display,
        })
    }

    /// The formats there are, with the modifiers that can be sampled as
    /// an ordinary 2D texture. A format of video is sampled a plane at a
    /// time, each as a picture of its own: it comes with the modifiers
    /// that it and the formats of both its planes have.
    pub fn dmabuf_formats(&self) -> Vec<(u32, u64)> {
        let wanted = super::format::ALL;
        let functions = (
            self.instance.get_proc_address("eglQueryDmaBufFormatsEXT"),
            self.instance.get_proc_address("eglQueryDmaBufModifiersEXT"),
        );
        let (Some(query_formats), Some(query_modifiers)) = functions else {
            // Without the modifier extension only implicit modifiers work.
            return wanted.map(|format| (format.fourcc, MOD_INVALID)).to_vec();
        };
        // SAFETY: the signatures are the ones the extension specifies.
        let query_formats = unsafe { std::mem::transmute::<Untyped, QueryFormats>(query_formats) };
        let query_modifiers =
            unsafe { std::mem::transmute::<Untyped, QueryModifiers>(query_modifiers) };
        let display = self.display.as_ptr();
        let mut formats = vec![0i32; 256];
        let mut count = 0;
        unsafe { query_formats(display, 256, formats.as_mut_ptr(), &mut count) };
        formats.truncate(count.max(0) as usize);

        // The modifiers a format can have, where it is known at all;
        // `plain` leaves out those GL has to be shown how to read.
        let modifiers = |format: u32, plain: bool| {
            if !formats.contains(&(format as i32)) {
                return None;
            }
            let mut modifiers = vec![0u64; 64];
            let mut external = vec![0u32; 64];
            let mut count = 0;
            unsafe {
                let (modifiers, external) = (modifiers.as_mut_ptr(), external.as_mut_ptr());
                query_modifiers(display, format as i32, 64, modifiers, external, &mut count);
            }
            let listed = (0..count.max(0) as usize).filter(|&index| !plain || external[index] == 0);
            let mut all = vec![MOD_INVALID];
            all.extend(listed.map(|index| modifiers[index]));
            Some(all)
        };
        let mut out = Vec::new();
        for format in wanted {
            let usable = match format.planes {
                None => modifiers(format.fourcc, true),
                Some([first, second]) => (|| {
                    let (first, second) = (modifiers(first, true)?, modifiers(second, true)?);
                    let mut whole = modifiers(format.fourcc, false)?;
                    whole.retain(|modifier| first.contains(modifier) && second.contains(modifier));
                    Some(whole)
                })(),
            };
            let usable = usable.unwrap_or_default();
            out.extend(usable.into_iter().map(|modifier| (format.fourcc, modifier)));
        }
        out
    }
}

fn gbm_device_number(gbm: &gbm::Device<File>) -> Result<u64, String> {
    let file: &File = gbm;
    let metadata = file.metadata().map_err(|err| format!("fstat: {err}"))?;
    Ok(metadata.rdev())
}
