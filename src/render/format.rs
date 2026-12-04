//! The pixel formats there are, and what is known of each: the one place
//! that says which formats clients may bring, which of them have an
//! alpha channel and how their pixels are handed to GL.

use super::egl::GL_BGRA_EXT;

/// One way of laying out a pixel.
#[derive(Debug)]
pub struct PixelFormat {
    /// Its DRM code, which is how dmabufs name it.
    pub fourcc: u32,
    pub alpha: bool,
    /// How many bits each of red, green and blue has, or each of what
    /// stands in for them.
    pub depth: u8,
    /// For video: the pixels hold brightness and two differences of
    /// colour instead of red, green and blue, which are had from those
    /// by a [`Yuv`]. Brightness is in one plane and the differences, for
    /// every four pixels, in another; each plane is a picture of its
    /// own, of the formats named here.
    pub planes: Option<[u32; 2]>,
    /// How many bytes a pixel takes.
    pub bytes: i32,
    /// How pixels that lie in memory are handed to GL: the internal
    /// format, the format and the type. Formats without this can only
    /// come as dmabufs.
    pub upload: Option<[u32; 3]>,
    /// The format a buffer of this one is drawn into as, where GL will
    /// not draw into it as it is: the same layout, the bits that go
    /// unused taken for alpha. What is drawn into an output is opaque
    /// everywhere, so those bits come out the same either way.
    pub drawn_as: Option<&'static PixelFormat>,
}

/// The numbers by which brightness is made of red, green and blue, and
/// so the way back from brightness and differences of colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum YuvMatrix {
    /// Television before high definition.
    Bt601,
    /// High definition, and what video is taken for when nothing says.
    #[default]
    Bt709,
    /// Ultra high definition and HDR.
    Bt2020,
    /// Two that came before high definition settled on its own.
    Smpte240,
    Fcc,
}

impl YuvMatrix {
    /// How much of brightness is red, and how much is blue; the rest is
    /// green.
    fn weights(self) -> (f32, f32) {
        match self {
            YuvMatrix::Bt601 => (0.299, 0.114),
            YuvMatrix::Bt709 => (0.2126, 0.0722),
            YuvMatrix::Bt2020 => (0.2627, 0.0593),
            YuvMatrix::Smpte240 => (0.212, 0.087),
            YuvMatrix::Fcc => (0.30, 0.11),
        }
    }
}

/// How red, green and blue are had from a picture that holds brightness
/// and two differences of colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Yuv {
    pub matrix: YuvMatrix,
    /// The numbers use all of their range. Otherwise black is a little
    /// above nothing and white a little below everything, as broadcasts
    /// have it and as video is taken to be when nothing says.
    pub full: bool,
    /// Where the colour of four pixels was measured: between the two
    /// columns instead of on the left one, and between the two rows
    /// instead of on the upper one. When nothing says, on the left
    /// column and between the rows, which is what most video does.
    pub between: (bool, bool),
}

impl Yuv {
    /// What a picture is taken for when its client says nothing.
    pub const UNSAID: Self = Self {
        matrix: YuvMatrix::Bt709,
        full: false,
        between: (false, true),
    };

    /// What to add to the three samples of a pixel of a format, as GL
    /// hands them over, and the matrix, in columns, that then makes red,
    /// green and blue of them.
    pub fn to_rgb(&self, format: &PixelFormat) -> ([f32; 3], [f32; 9]) {
        // The standards count in the steps of eight bits, more bits
        // being steps between those. GL hands samples over as parts of
        // all their bits can say, of which ten out of sixteen say less.
        let steps = f32::from(1u16 << (format.depth - 8));
        let most = (f32::from(1u16 << format.depth) - 1.0) / steps;
        let unit = match format.depth {
            8 => 255.0,
            depth => 65535.0 / f32::from(1u16 << (16 - depth)) / steps,
        };
        let (black, bright, coloured) = match self.full {
            true => (0.0, most, most),
            false => (16.0, 219.0, 224.0),
        };
        let offset = [-black / unit, -128.0 / unit, -128.0 / unit];
        let (y, c) = (unit / bright, unit / coloured);
        let (red, blue) = self.matrix.weights();
        let green = 1.0 - red - blue;
        let (to_red, to_blue) = (2.0 * (1.0 - red), 2.0 * (1.0 - blue));
        let matrix = [
            // Brightness is in all three alike.
            y,
            y,
            y,
            // The difference that is of blue.
            0.0,
            -blue * to_blue / green * c,
            to_blue * c,
            // The difference that is of red.
            to_red * c,
            -red * to_red / green * c,
            0.0,
        ];
        (offset, matrix)
    }

    /// How far from where a pixel is its colour is to be looked up, in
    /// parts of the distance between two measurements of colour: none
    /// where colour was measured between the pixels, a quarter where it
    /// was measured on the first of them.
    pub fn shift(&self) -> (f32, f32) {
        let quarter = |between: bool| if between { 0.0 } else { 0.25 };
        (quarter(self.between.0), quarter(self.between.1))
    }
}

const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}

/// In memory blue comes first, which GL has a name for.
const BGRA: Option<[u32; 3]> = Some([GL_BGRA_EXT, GL_BGRA_EXT, glow::UNSIGNED_BYTE]);

pub static ARGB8888: PixelFormat = PixelFormat {
    fourcc: fourcc(b"AR24"),
    alpha: true,
    depth: 8,
    planes: None,
    bytes: 4,
    upload: BGRA,
    drawn_as: None,
};
pub static XRGB8888: PixelFormat = PixelFormat {
    fourcc: fourcc(b"XR24"),
    alpha: false,
    depth: 8,
    planes: None,
    bytes: 4,
    upload: BGRA,
    drawn_as: None,
};
pub static ABGR8888: PixelFormat = PixelFormat {
    fourcc: fourcc(b"AB24"),
    alpha: true,
    depth: 8,
    planes: None,
    bytes: 4,
    upload: None,
    drawn_as: None,
};
pub static XBGR8888: PixelFormat = PixelFormat {
    fourcc: fourcc(b"XB24"),
    alpha: false,
    depth: 8,
    planes: None,
    bytes: 4,
    upload: None,
    drawn_as: None,
};

/// Ten bits to each of red, green and blue: what a signal with more
/// steps than eight bits have is carried in.
pub static ARGB2101010: PixelFormat = PixelFormat {
    fourcc: fourcc(b"AR30"),
    alpha: true,
    depth: 10,
    planes: None,
    bytes: 4,
    upload: None,
    drawn_as: None,
};
pub static XRGB2101010: PixelFormat = PixelFormat {
    fourcc: fourcc(b"XR30"),
    alpha: false,
    depth: 10,
    planes: None,
    bytes: 4,
    upload: None,
    drawn_as: Some(&ARGB2101010),
};
/// With red in the lowest bits, which is the order GL packs ten bits in.
const PACKED: Option<[u32; 3]> = Some([
    glow::RGB10_A2,
    glow::RGBA,
    glow::UNSIGNED_INT_2_10_10_10_REV,
]);
pub static ABGR2101010: PixelFormat = PixelFormat {
    fourcc: fourcc(b"AB30"),
    alpha: true,
    depth: 10,
    planes: None,
    bytes: 4,
    upload: PACKED,
    drawn_as: None,
};
pub static XBGR2101010: PixelFormat = PixelFormat {
    fourcc: fourcc(b"XB30"),
    alpha: false,
    depth: 10,
    planes: None,
    bytes: 4,
    upload: PACKED,
    drawn_as: Some(&ABGR2101010),
};

/// Sixteen bits to a channel as floating point numbers, which can tell
/// of more than 1 and of less than 0: what scRGB comes in.
const HALVES: Option<[u32; 3]> = Some([glow::RGBA16F, glow::RGBA, glow::HALF_FLOAT]);
pub static ABGR16161616F: PixelFormat = PixelFormat {
    fourcc: fourcc(b"AB4H"),
    alpha: true,
    depth: 16,
    planes: None,
    bytes: 8,
    upload: HALVES,
    drawn_as: None,
};
pub static XBGR16161616F: PixelFormat = PixelFormat {
    fourcc: fourcc(b"XB4H"),
    alpha: false,
    depth: 16,
    planes: None,
    bytes: 8,
    upload: HALVES,
    drawn_as: None,
};

/// What video is decoded into: brightness for every pixel, and the two
/// differences of colour for every four, in a plane of their own. Such
/// buffers only come as dmabufs, and are never drawn into.
pub static NV12: PixelFormat = PixelFormat {
    fourcc: fourcc(b"NV12"),
    alpha: false,
    depth: 8,
    planes: Some([fourcc(b"R8  "), fourcc(b"GR88")]),
    bytes: 0,
    upload: None,
    drawn_as: None,
};
/// The same with ten bits, in the upper end of sixteen: HDR video.
pub static P010: PixelFormat = PixelFormat {
    fourcc: fourcc(b"P010"),
    alpha: false,
    depth: 10,
    planes: Some([fourcc(b"R16 "), fourcc(b"GR32")]),
    bytes: 0,
    upload: None,
    drawn_as: None,
};

/// Every format a client may bring.
pub static ALL: [&PixelFormat; 12] = [
    &ARGB8888,
    &XRGB8888,
    &ABGR8888,
    &XBGR8888,
    &ARGB2101010,
    &XRGB2101010,
    &ABGR2101010,
    &XBGR2101010,
    &ABGR16161616F,
    &XBGR16161616F,
    &NV12,
    &P010,
];

impl PartialEq for PixelFormat {
    fn eq(&self, other: &Self) -> bool {
        self.fourcc == other.fourcc
    }
}

impl PixelFormat {
    /// The format with a DRM code, if it is one of those there are.
    pub fn of(fourcc: u32) -> Option<&'static Self> {
        ALL.into_iter().find(|format| format.fourcc == fourcc)
    }

    /// What `wl_shm` calls it: the DRM code, but for the two formats that
    /// were there before `wl_shm` took those codes over.
    pub fn shm(&self) -> u32 {
        match self.fourcc {
            code if code == ARGB8888.fourcc => 0,
            code if code == XRGB8888.fourcc => 1,
            code => code,
        }
    }

    /// The format `wl_shm` calls by a number, if its pixels can be taken
    /// from memory.
    pub fn of_shm(code: u32) -> Option<&'static Self> {
        Self::in_memory().find(|format| format.shm() == code)
    }

    /// Whether two formats hold the same, in whatever order: as many
    /// bits to a channel, alpha or none, and colours the same way.
    pub fn like(&self, other: &Self) -> bool {
        let those = (other.alpha, other.depth, other.is_video());
        (self.alpha, self.depth, self.is_video()) == those
    }

    /// Whether the format is one of video.
    pub fn is_video(&self) -> bool {
        self.planes.is_some()
    }

    /// Every format whose pixels can be taken from memory.
    pub fn in_memory() -> impl Iterator<Item = &'static Self> {
        ALL.into_iter().filter(|format| format.upload.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Red, green and blue of three samples, by what [`Yuv::to_rgb`] says.
    fn rgb(yuv: Yuv, format: &PixelFormat, samples: [f32; 3]) -> [f32; 3] {
        let (offset, m) = yuv.to_rgb(format);
        let [y, u, v] = [0, 1, 2].map(|at| samples[at] + offset[at]);
        [0, 1, 2].map(|row| m[row] * y + m[3 + row] * u + m[6 + row] * v)
    }

    fn close(a: [f32; 3], b: [f32; 3]) {
        for (a, b) in a.iter().zip(b) {
            assert!((a - b).abs() < 2e-4, "{a} is not {b}");
        }
    }

    #[test]
    fn black_white_and_the_primaries_come_out_of_video_as_themselves() {
        // In eight bits, as broadcasts have them: black at 16, white at
        // 235, no colour at 128; and full red of high definition.
        let part = |codes: [f32; 3]| codes.map(|code| code / 255.0);
        close(
            rgb(Yuv::UNSAID, &NV12, part([16.0, 128.0, 128.0])),
            [0.0; 3],
        );
        close(
            rgb(Yuv::UNSAID, &NV12, part([235.0, 128.0, 128.0])),
            [1.0; 3],
        );
        let red = part([16.0 + 219.0 * 0.2126, 128.0 - 224.0 * 0.1146, 128.0 + 112.0]);
        close(rgb(Yuv::UNSAID, &NV12, red), [1.0, 0.0, 0.0]);

        // In ten bits out of sixteen, the same four times over: 64, 940
        // and 512, moved up by six bits.
        let part = |codes: [f32; 3]| codes.map(|code| code * 64.0 / 65535.0);
        let hdr = Yuv {
            matrix: YuvMatrix::Bt2020,
            ..Yuv::UNSAID
        };
        close(rgb(hdr, &P010, part([64.0, 512.0, 512.0])), [0.0; 3]);
        close(rgb(hdr, &P010, part([940.0, 512.0, 512.0])), [1.0; 3]);

        // Over all of the range, nothing is black and everything white.
        let full = Yuv { full: true, ..hdr };
        close(rgb(full, &P010, part([0.0, 512.0, 512.0])), [0.0; 3]);
        close(rgb(full, &P010, part([1023.0, 512.0, 512.0])), [1.0; 3]);
        let full = Yuv {
            matrix: YuvMatrix::Bt601,
            full: true,
            ..Yuv::UNSAID
        };
        // Full blue of old television.
        let blue = [0.114, 128.0 / 255.0 + 0.5, 128.0 / 255.0 - 0.0813];
        close(rgb(full, &NV12, blue), [0.0, 0.0, 1.0]);
    }

    #[test]
    fn colour_is_looked_up_where_it_was_measured() {
        assert_eq!(Yuv::UNSAID.shift(), (0.25, 0.0));
        let centred = Yuv {
            between: (true, true),
            ..Yuv::UNSAID
        };
        assert_eq!(centred.shift(), (0.0, 0.0));
    }

    #[test]
    fn formats_are_found_by_either_name() {
        for format in ALL {
            assert_eq!(PixelFormat::of(format.fourcc), Some(format));
        }
        assert_eq!(PixelFormat::of_shm(0), Some(&ARGB8888));
        assert_eq!(PixelFormat::of_shm(1), Some(&XRGB8888));
        // Not by its DRM code: `wl_shm` has another name for it.
        assert_eq!(PixelFormat::of_shm(XRGB8888.fourcc), None);
        // Known, but not from memory.
        assert_eq!(PixelFormat::of_shm(ABGR8888.fourcc), None);
        // Those `wl_shm` came to later it calls what DRM does.
        assert_eq!(PixelFormat::of_shm(ABGR2101010.fourcc), Some(&ABGR2101010));
        assert_eq!(PixelFormat::of(fourcc(b"YUYV")), None);
    }
}
