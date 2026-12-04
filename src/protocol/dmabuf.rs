//! `linux-dmabuf`: buffers that live on the GPU, shared without copying.

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, OwnedFd};

use protocols::linux_dmabuf::zwp_linux_buffer_params_v1::{Error, Flags};
use protocols::linux_dmabuf::zwp_linux_dmabuf_feedback_v1::TrancheFlags;
use protocols::linux_dmabuf::{
    ZwpLinuxBufferParamsV1, ZwpLinuxDmabufFeedbackV1, ZwpLinuxDmabufV1, zwp_linux_buffer_params_v1,
    zwp_linux_dmabuf_feedback_v1, zwp_linux_dmabuf_v1,
};
use protocols::wayland::{WlBuffer, WlSurface};
use rustix::fs::{MemfdFlags, memfd_create};
use wire::{Bind, GlobalName, ObjectMap};

use crate::geometry::Size;
use crate::protocol::shm::{Buffer, DmabufBuffer};
use crate::render::{DmabufPlane, MOD_INVALID, PixelFormat, Renderer};
use crate::state::State;

struct Plane {
    fd: OwnedFd,
    index: u32,
    offset: u32,
    stride: u32,
    modifier: u64,
}

/// What clients are told about the formats the renderer can import.
pub struct DmabufState {
    formats: Vec<(u32, u64)>,
    /// The same list as a file of (format, padding, modifier) records.
    table: OwnedFd,
    table_size: u32,
    /// The DRM device, as the bytes of its `dev_t`.
    device: [u8; 8],
    params: ObjectMap<ZwpLinuxBufferParamsV1, Vec<Plane>>,
}

impl DmabufState {
    pub fn new(renderer: &Renderer) -> Option<Self> {
        let formats = renderer.dmabuf_formats().to_vec();
        let mut bytes = Vec::with_capacity(formats.len() * 16);
        for (format, modifier) in &formats {
            bytes.extend(format.to_ne_bytes());
            bytes.extend([0; 4]);
            bytes.extend(modifier.to_ne_bytes());
        }
        let fd = memfd_create("oriel-dmabuf-formats", MemfdFlags::CLOEXEC).ok()?;
        let mut file = File::from(fd);
        file.write_all(&bytes).ok()?;
        (!formats.is_empty()).then(|| Self {
            formats,
            table: file.into(),
            table_size: bytes.len() as u32,
            device: renderer.device().to_ne_bytes(),
            params: ObjectMap::new(),
        })
    }
}

impl DmabufState {
    /// The DRM device buffers have to be of, as the bytes of its `dev_t`.
    pub fn device(&self) -> &[u8] {
        &self.device
    }

    /// The formats that are laid out like another but for the order of
    /// their channels, each with its modifiers as the bytes of 64-bit
    /// numbers.
    pub fn modifiers(&self, like: &PixelFormat) -> Vec<(u32, Vec<u8>)> {
        let mut out: Vec<(u32, Vec<u8>)> = Vec::new();
        for &(format, modifier) in &self.formats {
            if !PixelFormat::of(format).is_some_and(|known| known.like(like)) {
                continue;
            }
            if out.last().is_none_or(|last| last.0 != format) {
                out.push((format, Vec::new()));
            }
            let last = out.last_mut().expect("pushed above");
            last.1.extend(modifier.to_ne_bytes());
        }
        out
    }
}

impl State {
    fn send_feedback(&self, feedback: &ZwpLinuxDmabufFeedbackV1) {
        let Some(dmabuf) = &self.dmabuf else {
            return;
        };
        // One tranche with everything: there is a single device.
        let indices: Vec<u8> = (0..dmabuf.formats.len() as u16)
            .flat_map(|index| index.to_ne_bytes())
            .collect();
        feedback.format_table(dmabuf.table.as_fd(), dmabuf.table_size);
        // From version 6 the device is told by the tranche that says it
        // samples from buffers, and no flag means nothing before that.
        let sampling = feedback.version() >= 6;
        if !sampling {
            feedback.main_device(&dmabuf.device);
        }
        feedback.tranche_target_device(&dmabuf.device);
        feedback.tranche_formats(&indices);
        feedback.tranche_flags(match sampling {
            true => TrancheFlags::SAMPLING,
            false => TrancheFlags(0),
        });
        feedback.tranche_done();
        feedback.done();
    }

    /// From version 4 a client has been told what it can ask for, so
    /// asking for anything else is its mistake and not one of those that
    /// may happen to a buffer. Which modifier it asks for is only known
    /// together with the format, on making the buffer.
    fn check_offered(&self, params: &ZwpLinuxBufferParamsV1, format: u32) -> wire::Result {
        let Some(dmabuf) = &self.dmabuf else {
            return Ok(());
        };
        let first = dmabuf.params.get(params).and_then(|planes| planes.first());
        let Some(modifier) = first.map(|plane| plane.modifier) else {
            return Ok(());
        };
        if params.version() >= 4 && !dmabuf.formats.contains(&(format, modifier)) {
            let what = format!("format {format:#x} with modifier {modifier:#x} was not offered");
            return Err(params.error(Error::InvalidFormat, what));
        }
        Ok(())
    }

    /// Turns the planes collected by a params object into a buffer.
    fn import(
        &mut self,
        params: &ZwpLinuxBufferParamsV1,
        size: Size,
        format: u32,
    ) -> Result<Buffer, String> {
        let dmabuf = self.dmabuf.as_mut().ok_or("dmabufs are not supported")?;
        let mut planes = dmabuf.params.remove(params).unwrap_or_default();
        planes.sort_by_key(|plane| plane.index);
        let modifier = planes.first().map_or(MOD_INVALID, |plane| plane.modifier);
        let known = PixelFormat::of(format);
        let offered = !planes.is_empty() && dmabuf.formats.contains(&(format, modifier));
        let Some(known) = known.filter(|_| offered) else {
            return Err(format!(
                "unsupported format {format:#x} with modifier {modifier:#x}"
            ));
        };
        let planes: Vec<DmabufPlane<'_>> = planes
            .iter()
            .map(|plane| DmabufPlane {
                fd: plane.fd.as_fd(),
                offset: plane.offset,
                stride: plane.stride,
            })
            .collect();
        let renderer = self.renderer.as_mut().ok_or("there is no renderer")?;
        let texture = renderer.import_dmabuf(size, known, modifier, &planes)?;
        Ok(Buffer::Dmabuf(DmabufBuffer {
            texture: Some(texture),
            size,
            format: known,
        }))
    }
}

impl Bind<ZwpLinuxDmabufV1> for State {
    fn bind(&mut self, this: &ZwpLinuxDmabufV1, _global: GlobalName) -> wire::Result {
        // Before version 4 the formats are listed in events; from then on
        // clients ask for feedback objects.
        if this.version() >= 4 {
            return Ok(());
        }
        for &(format, modifier) in self.dmabuf.iter().flat_map(|dmabuf| &dmabuf.formats) {
            this.modifier(format, (modifier >> 32) as u32, modifier as u32);
        }
        Ok(())
    }
}

impl zwp_linux_dmabuf_v1::Requests for State {
    fn create_params(&mut self, _: &ZwpLinuxDmabufV1, id: ZwpLinuxBufferParamsV1) -> wire::Result {
        if let Some(dmabuf) = &mut self.dmabuf {
            dmabuf.params.insert(&id, Vec::new());
        }
        Ok(())
    }

    fn get_default_feedback(
        &mut self,
        _: &ZwpLinuxDmabufV1,
        id: ZwpLinuxDmabufFeedbackV1,
    ) -> wire::Result {
        self.send_feedback(&id);
        Ok(())
    }

    fn get_surface_feedback(
        &mut self,
        _: &ZwpLinuxDmabufV1,
        id: ZwpLinuxDmabufFeedbackV1,
        _surface: WlSurface,
    ) -> wire::Result {
        self.send_feedback(&id);
        Ok(())
    }
}

impl zwp_linux_dmabuf_feedback_v1::Requests for State {}

impl zwp_linux_buffer_params_v1::Requests for State {
    fn add(
        &mut self,
        this: &ZwpLinuxBufferParamsV1,
        fd: OwnedFd,
        plane_idx: u32,
        offset: u32,
        stride: u32,
        modifier_hi: u32,
        modifier_lo: u32,
    ) -> wire::Result {
        let planes = self
            .dmabuf
            .as_mut()
            .and_then(|dmabuf| dmabuf.params.get_mut(this));
        let Some(planes) = planes else {
            return Err(this.error(Error::AlreadyUsed, "the parameters were used already"));
        };
        if plane_idx >= 4 || planes.iter().any(|plane| plane.index == plane_idx) {
            return Err(this.error(Error::PlaneIdx, "invalid or repeated plane index"));
        }
        let modifier = (u64::from(modifier_hi) << 32) | u64::from(modifier_lo);
        if this.version() >= 5 && planes.iter().any(|plane| plane.modifier != modifier) {
            return Err(this.error(Error::InvalidFormat, "the planes differ in their modifier"));
        }
        planes.push(Plane {
            fd,
            index: plane_idx,
            offset,
            stride,
            modifier,
        });
        Ok(())
    }

    fn create(
        &mut self,
        this: &ZwpLinuxBufferParamsV1,
        width: i32,
        height: i32,
        format: u32,
        _flags: Flags,
    ) -> wire::Result {
        self.check_offered(this, format)?;
        let size = Size::new(width, height);
        match self.import(this, size, format) {
            Ok(imported) => {
                let buffer = this.created::<State>();
                self.buffers.insert(&buffer, imported);
            }
            Err(err) => {
                tracing::debug!("dmabuf import failed: {err}");
                this.failed();
            }
        }
        Ok(())
    }

    fn create_immed(
        &mut self,
        this: &ZwpLinuxBufferParamsV1,
        buffer_id: WlBuffer,
        width: i32,
        height: i32,
        format: u32,
        _flags: Flags,
    ) -> wire::Result {
        self.check_offered(this, format)?;
        let size = Size::new(width, height);
        let imported = self
            .import(this, size, format)
            .map_err(|err| this.error(Error::InvalidWlBuffer, err))?;
        self.buffers.insert(&buffer_id, imported);
        Ok(())
    }

    fn set_sampling_device(
        &mut self,
        this: &ZwpLinuxBufferParamsV1,
        device: &[u8],
    ) -> wire::Result {
        if device.len() != size_of::<u64>() {
            return Err(this.error(Error::InvalidDevTSize, "a device is the size of a dev_t"));
        }
        // There is one device, whichever is named.
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwpLinuxBufferParamsV1) {
        if let Some(dmabuf) = &mut self.dmabuf {
            dmabuf.params.remove(this);
        }
    }
}
