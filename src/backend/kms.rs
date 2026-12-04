//! Atomic mode setting: what a monitor shows is a set of properties of
//! three objects in the kernel, and showing something is saying what
//! those properties are to be, all at once.
//!
//! The three are the connector the monitor is plugged into, the CRTC that
//! makes the signal for it, and the plane the CRTC reads its picture
//! from. Setting the mode, showing the next buffer and telling the
//! monitor what the signal means are all the same call with other
//! properties in it. So is the gamma table, which the CRTC passes each
//! pixel through on its way out: the colours of the screen are changed
//! there without drawing anything again.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

use color::{Curve, Description, Primaries};
use drm::control::atomic::AtomicModeReq;
use drm::control::{
    AtomicCommitFlags, Device as ControlDevice, Mode, ResourceHandle, connector, crtc, framebuffer,
    plane, property,
};
use drm::{ClientCapability, DriverCapability};

/// One of the kernel's objects with its properties by name, each as what
/// the kernel says of it and its value when it was looked at.
struct Object<H> {
    handle: H,
    props: HashMap<String, (property::Info, u64)>,
}

impl<H: ResourceHandle> Object<H> {
    fn new(card: &impl ControlDevice, handle: H) -> io::Result<Self> {
        let set = card.get_properties(handle)?;
        let (ids, values) = set.as_props_and_values();
        let mut props = HashMap::new();
        for (&id, &value) in ids.iter().zip(values) {
            let info = card.get_property(id)?;
            let name = info.name().to_string_lossy().into_owned();
            props.insert(name, (info, value));
        }
        Ok(Self { handle, props })
    }

    fn has(&self, name: &str) -> bool {
        self.props.contains_key(name)
    }

    /// What a property was when the object was looked at.
    fn value(&self, name: &str) -> Option<u64> {
        self.props.get(name).map(|(_, value)| *value)
    }

    /// The number that stands for one of the named values of a property.
    fn variant(&self, name: &str, variant: &str) -> Option<u64> {
        let property::ValueType::Enum(values) = self.props.get(name)?.0.value_type() else {
            return None;
        };
        let (_, values) = values.values();
        let named = |value: &&property::EnumValue| value.name().to_bytes() == variant.as_bytes();
        values.iter().find(named).map(|value| value.value())
    }

    /// The least and the most a property that is a number can be.
    fn range(&self, name: &str) -> Option<(u64, u64)> {
        match self.props.get(name)?.0.value_type() {
            property::ValueType::UnsignedRange(low, high) => Some((low, high)),
            _ => None,
        }
    }

    /// Asks for a property to have a value.
    fn set(&self, request: &mut AtomicModeReq, name: &str, value: u64) -> io::Result<()> {
        let (info, _) = self
            .props
            .get(name)
            .ok_or_else(|| io::Error::other(format!("the driver has no property {name}")))?;
        request.add_raw_property(self.handle.into(), info.handle(), value);
        Ok(())
    }
}

/// What a monitor is told of an HDR signal: `struct hdr_output_metadata`
/// of the kernel, which is the HDR infoframe of CTA-861.
#[repr(C)]
struct HdrMetadata {
    /// Zero: the one kind of metadata there is, the static one.
    kind: u32,
    /// Two is the perceptual quantizer.
    curve: u8,
    /// Zero again, for the infoframe's own kind.
    frame_kind: u8,
    /// Red, green and blue, then white, as x and y in units of 0.00002.
    primaries: [[u16; 2]; 3],
    white: [u16; 2],
    /// The brightest, in candela per square metre, and the darkest, in
    /// ten-thousandths of one, of the screen the picture was made for.
    brightest: u16,
    darkest: u16,
    /// The brightest pixel there is, and the brightest a whole frame is
    /// on average; zero for not known.
    brightest_pixel: u16,
    brightest_frame: u16,
    _unused: u16,
}

impl HdrMetadata {
    /// The picture is made for the very screen it is sent to, so the
    /// screen has nothing left to bring down.
    fn of(color: &Description) -> Self {
        let Primaries {
            red,
            green,
            blue,
            white,
        } = color.primaries;
        let point = |xy: [f32; 2]| xy.map(|part| (part / 0.00002).round() as u16);
        let whole = |value: f32| value.round().clamp(0.0, f32::from(u16::MAX)) as u16;
        Self {
            kind: 0,
            curve: 2,
            frame_kind: 0,
            primaries: [point(red), point(green), point(blue)],
            white: point(white),
            brightest: whole(color.peak),
            darkest: whole(color.luminance.min * 10_000.0),
            brightest_pixel: whole(color.peak),
            brightest_frame: 0,
            _unused: 0,
        }
    }
}

/// A monitor and what drives it.
pub struct Pipeline {
    connector: Object<connector::Handle>,
    crtc: Object<crtc::Handle>,
    plane: Object<plane::Handle>,
    /// The other planes the CRTC can read from, a cursor's and overlays.
    /// Nothing is shown on them, and what was there before must go.
    unused: Vec<Object<plane::Handle>>,
    mode: Mode,
    /// The mode as the kernel keeps it.
    mode_blob: u64,
    /// The driver can show a buffer in the middle of a refresh.
    tears: bool,
    /// What the monitor was last told of an HDR signal, as the kernel
    /// keeps it; `None` while it is sent a plain one.
    hdr_blob: Option<u64>,
    /// The gamma table the CRTC is to have, as the kernel keeps it; zero
    /// for none, which leaves every value as it is.
    gamma_blob: u64,
    /// That table is yet to be set, which the next frame does.
    gamma_due: bool,
}

fn blob<T>(card: &impl ControlDevice, data: &T) -> io::Result<u64> {
    let made = card.create_property_blob(data)?;
    made.as_blob()
        .ok_or_else(|| io::Error::other("the kernel made no blob"))
}

impl Pipeline {
    /// Looks up everything about a connector, a CRTC and the plane that
    /// is the CRTC's picture.
    pub fn new(
        card: &impl ControlDevice,
        connector: connector::Handle,
        crtc: crtc::Handle,
        mode: Mode,
    ) -> io::Result<Self> {
        // Without this, planes are not there to be seen.
        card.set_client_capability(ClientCapability::UniversalPlanes, true)?;
        card.set_client_capability(ClientCapability::Atomic, true)
            .map_err(|err| io::Error::other(format!("no atomic mode setting: {err}")))?;
        let tearing = DriverCapability::AtomicASyncPageFlip;
        let resources = card.resource_handles()?;
        let mut primary = None;
        let mut unused = Vec::new();
        for handle in card.plane_handles()? {
            let info = card.get_plane(handle)?;
            if !resources
                .filter_crtcs(info.possible_crtcs())
                .contains(&crtc)
            {
                continue;
            }
            let plane = Object::new(card, handle)?;
            let kind = plane.value("type");
            if kind.is_some() && kind == plane.variant("type", "Primary") {
                // Another primary plane is another CRTC's picture.
                primary.get_or_insert(plane);
            } else {
                unused.push(plane);
            }
        }
        Ok(Self {
            connector: Object::new(card, connector)?,
            crtc: Object::new(card, crtc)?,
            plane: primary.ok_or_else(|| io::Error::other("the CRTC has no primary plane"))?,
            unused,
            mode,
            mode_blob: blob(card, &mode)?,
            tears: card
                .get_driver_capability(tearing)
                .is_ok_and(|can| can == 1),
            hdr_blob: None,
            gamma_blob: 0,
            gamma_due: false,
        })
    }

    /// How many values each of red, green and blue has in the gamma
    /// table of the CRTC, if the driver lets it have one.
    pub fn gamma_size(&self) -> Option<u32> {
        let size = self.crtc.value("GAMMA_LUT_SIZE").filter(|&size| size > 0);
        size.filter(|_| self.crtc.has("GAMMA_LUT"))
            .and_then(|size| u32::try_from(size).ok())
    }

    /// Has the CRTC pass what it sends through another gamma table from
    /// the next frame on, or through none. The table is the values for
    /// red, then those for green, then those for blue, each as many as
    /// [`Self::gamma_size`] says. With `check`, the driver is asked
    /// first whether it would take the table, and if not, nothing
    /// changes.
    pub fn set_gamma(
        &mut self,
        card: &impl ControlDevice,
        table: Option<&[u16]>,
        check: bool,
    ) -> io::Result<()> {
        let blob = match table {
            Some(table) => gamma_blob(card, table)?,
            None => 0,
        };
        if check && blob != 0 {
            let mut request = AtomicModeReq::new();
            self.crtc.set(&mut request, "GAMMA_LUT", blob)?;
            let tested = card.atomic_commit(AtomicCommitFlags::TEST_ONLY, request);
            if let Err(err) = tested {
                let _ = card.destroy_property_blob(blob);
                return Err(err);
            }
        }
        let old = std::mem::replace(&mut self.gamma_blob, blob);
        if old != 0 {
            // The CRTC keeps what it shows until it is told otherwise.
            let _ = card.destroy_property_blob(old);
        }
        self.gamma_due = true;
        Ok(())
    }

    /// Asks for the gamma table to be set, if it is due and the CRTC
    /// can have one.
    fn put_gamma(&self, request: &mut AtomicModeReq) -> io::Result<()> {
        if self.gamma_due && self.crtc.has("GAMMA_LUT") {
            self.crtc.set(request, "GAMMA_LUT", self.gamma_blob)?;
        }
        Ok(())
    }

    /// Has the monitor driven in another mode from the next time
    /// everything is set.
    pub fn set_mode(&mut self, card: &impl ControlDevice, mode: Mode) -> io::Result<()> {
        let old = std::mem::replace(&mut self.mode_blob, blob(card, &mode)?);
        self.mode = mode;
        let _ = card.destroy_property_blob(old);
        Ok(())
    }

    /// What the monitor says of itself, as the kernel read it.
    pub fn edid(&self, card: &impl ControlDevice) -> Option<Vec<u8>> {
        let id = self.connector.value("EDID").filter(|&id| id != 0)?;
        card.get_property_blob(id).ok()
    }

    /// Whether the monitor can be told that what it is sent is HDR10.
    pub fn takes_hdr(&self) -> bool {
        let wide = self.connector.variant("Colorspace", "BT2020_RGB");
        self.connector.has("HDR_OUTPUT_METADATA") && wide.is_some()
    }

    /// Asks for the monitor to be told what the signal means: HDR10 with
    /// what goes with it, or nothing in particular.
    fn describe(
        &mut self,
        card: &impl ControlDevice,
        request: &mut AtomicModeReq,
        color: &Description,
    ) -> io::Result<()> {
        let hdr = color.curve == Curve::Pq;
        let old = self.hdr_blob.take();
        if hdr {
            let metadata = blob(card, &HdrMetadata::of(color))?;
            self.hdr_blob = Some(metadata);
            self.connector
                .set(request, "HDR_OUTPUT_METADATA", metadata)?;
            let wide = self.connector.variant("Colorspace", "BT2020_RGB");
            let wide = wide.ok_or_else(|| io::Error::other("the driver has no BT.2020"))?;
            self.connector.set(request, "Colorspace", wide)?;
            // The curve needs ten bits to a channel on the wire too,
            // which is not what every driver starts with.
            if let Some((low, high)) = self.connector.range("max bpc") {
                self.connector
                    .set(request, "max bpc", 10.clamp(low, high))?;
            }
        } else {
            if self.connector.has("HDR_OUTPUT_METADATA") {
                self.connector.set(request, "HDR_OUTPUT_METADATA", 0)?;
            }
            if let Some(plain) = self.connector.variant("Colorspace", "Default") {
                self.connector.set(request, "Colorspace", plain)?;
            }
        }
        if let Some(old) = old {
            let _ = card.destroy_property_blob(old);
        }
        Ok(())
    }

    /// Sets everything from scratch: the mode, what is connected to what,
    /// the buffer to show and what the signal means. The buffer is on
    /// screen when this returns. With `test`, nothing is set: the answer
    /// only says whether it could be.
    pub fn set(
        &mut self,
        card: &impl ControlDevice,
        buffer: framebuffer::Handle,
        color: &Description,
        test: bool,
    ) -> io::Result<()> {
        let mut request = AtomicModeReq::new();
        let (crtc, buffer) = (u32::from(self.crtc.handle), u32::from(buffer));
        self.connector
            .set(&mut request, "CRTC_ID", u64::from(crtc))?;
        self.crtc.set(&mut request, "MODE_ID", self.mode_blob)?;
        self.crtc.set(&mut request, "ACTIVE", 1)?;
        let (width, height) = self.mode.size();
        let (width, height) = (u64::from(width), u64::from(height));
        // The part of the buffer that is shown is told in sixteenths of
        // sixteenths of a pixel.
        let plane = [
            ("FB_ID", u64::from(buffer)),
            ("CRTC_ID", u64::from(crtc)),
            ("SRC_X", 0),
            ("SRC_Y", 0),
            ("SRC_W", width << 16),
            ("SRC_H", height << 16),
            ("CRTC_X", 0),
            ("CRTC_Y", 0),
            ("CRTC_W", width),
            ("CRTC_H", height),
        ];
        for (name, value) in plane {
            self.plane.set(&mut request, name, value)?;
        }
        // Whoever had the screen before, a greeter mostly, may have left
        // its cursor on a plane of its own, which would stay on top.
        for plane in &self.unused {
            plane.set(&mut request, "FB_ID", 0)?;
            plane.set(&mut request, "CRTC_ID", 0)?;
        }
        self.describe(card, &mut request, color)?;
        // Whoever had the screen before may have left a table of its own.
        if self.crtc.has("GAMMA_LUT") {
            self.crtc.set(&mut request, "GAMMA_LUT", self.gamma_blob)?;
        }
        let mut flags = AtomicCommitFlags::ALLOW_MODESET;
        flags.set(AtomicCommitFlags::TEST_ONLY, test);
        card.atomic_commit(flags, request)?;
        if !test {
            self.gamma_due = false;
        }
        Ok(())
    }

    /// Whether the driver can be handed a buffer the GPU is still drawing
    /// with a sync file that says when it is done, and wait for that
    /// itself.
    pub fn fences(&self) -> bool {
        self.plane.has("IN_FENCE_FD")
    }

    /// Shows another buffer; an event tells when it is on screen. That
    /// is at the next refresh, or with `tear` at once, in the middle of
    /// one, where the driver can do that. A buffer that comes with a
    /// `fence` is shown once that is readable too. Returns whether it is
    /// at once.
    pub fn flip(
        &mut self,
        card: &impl ControlDevice,
        buffer: framebuffer::Handle,
        tear: bool,
        fence: Option<BorrowedFd<'_>>,
    ) -> io::Result<bool> {
        let mut request = AtomicModeReq::new();
        let buffer = u64::from(u32::from(buffer));
        self.plane.set(&mut request, "FB_ID", buffer)?;
        if let Some(fence) = fence {
            self.plane
                .set(&mut request, "IN_FENCE_FD", fence.as_raw_fd() as u64)?;
        }
        self.put_gamma(&mut request)?;
        let flags = AtomicCommitFlags::PAGE_FLIP_EVENT | AtomicCommitFlags::NONBLOCK;
        // A frame shown at once changes nothing but the buffer: a new
        // table waits for one that is not.
        if tear && self.tears && !self.gamma_due {
            // A driver that can may still not want to this time: after
            // the mode was set, say, or from one kind of buffer to another.
            let torn = flags | AtomicCommitFlags::PAGE_FLIP_ASYNC;
            match card.atomic_commit(torn, request.clone()) {
                Ok(()) => return Ok(true),
                Err(err) => tracing::trace!("the driver will not tear: {err}"),
            }
        }
        card.atomic_commit(flags, request)?;
        self.gamma_due = false;
        Ok(false)
    }

    /// Stops sending the monitor anything, which lets it turn itself
    /// off. Setting everything from scratch brings it back.
    pub fn sleep(&self, card: &impl ControlDevice) -> io::Result<()> {
        let mut request = AtomicModeReq::new();
        self.crtc.set(&mut request, "ACTIVE", 0)?;
        card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, request)
    }

    /// Tells the monitor that what comes next is a plain signal again,
    /// with no gamma table. Whoever shows something after this, a
    /// console or another session, may not know that the monitor was
    /// told anything else. The table is set again with everything else
    /// when the monitor is taken back.
    pub fn release(&mut self, card: &impl ControlDevice) {
        if self.hdr_blob.is_none() && self.gamma_blob == 0 {
            return;
        }
        let mut request = AtomicModeReq::new();
        let mut described = self.describe(card, &mut request, &Description::SRGB);
        if self.gamma_blob != 0 {
            described = described.and_then(|()| self.crtc.set(&mut request, "GAMMA_LUT", 0));
            self.gamma_due = true;
        }
        let done =
            described.and_then(|()| card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, request));
        if let Err(err) = done {
            tracing::debug!("the monitor stays as it was: {err}");
        }
    }
}

/// A gamma table as the kernel keeps it: `struct drm_color_lut` for
/// each step, its red, green and blue together and then two bytes
/// that mean nothing.
fn gamma_blob(card: &impl ControlDevice, table: &[u16]) -> io::Result<u64> {
    let size = table.len() / 3;
    let (red, rest) = table.split_at(size);
    let (green, blue) = rest.split_at(size);
    let mut data = Vec::with_capacity(size * 8);
    for ((red, green), blue) in red.iter().zip(green).zip(blue) {
        for value in [*red, *green, *blue, 0] {
            data.extend_from_slice(&value.to_ne_bytes());
        }
    }
    let made = drm_ffi::mode::create_property_blob(card.as_fd(), &mut data)?;
    Ok(u64::from(made.blob_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_metadata_is_laid_out_as_the_kernel_reads_it() {
        assert_eq!(size_of::<HdrMetadata>(), 32);
        let metadata = HdrMetadata::of(&Description::hdr10(203.0, 617.0, 0.005));
        assert_eq!((metadata.kind, metadata.curve), (0, 2));
        // Red of BT.2020, and the white of daylight.
        assert_eq!(metadata.primaries[0], [35400, 14600]);
        assert_eq!(metadata.white, [15635, 16450]);
        assert_eq!((metadata.brightest, metadata.darkest), (617, 50));
    }
}
