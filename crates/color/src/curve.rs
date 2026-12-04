//! How the numbers stored in a picture relate to amounts of light.

/// A transfer function. Stored numbers run from 0 to 1; so do amounts of
/// light, 1 being the most the curve can tell of. What that is in candela
/// per square metre is for [`crate::Luminance`] to say.
///
/// The curves that are powers go on beyond 1 the way they run up to it,
/// and treat what is below 0 as the mirror image of what is above: values
/// out of range are colours out of range, and come back as what they were.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Curve {
    /// The numbers are the amounts.
    Linear,
    /// The amount is the number to this power: 2.2 for what screens have
    /// always done, 2.4 for BT.1886.
    Power(f32),
    /// The curve the sRGB standard writes down, straight near black.
    Srgb,
    /// SMPTE ST 2084, the perceptual quantizer of HDR10. Its 1 is 10000
    /// candela per square metre.
    Pq,
}

/// What the perceptual quantizer's 1 stands for, in candela per square
/// metre.
pub const PQ_PEAK: f32 = 10000.0;

const PQ_M1: f32 = 2610.0 / 16384.0;
const PQ_M2: f32 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f32 = 3424.0 / 4096.0;
const PQ_C2: f32 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f32 = 2392.0 / 4096.0 * 32.0;

/// The same curve on both sides of zero.
fn mirrored(value: f32, curve: impl Fn(f32) -> f32) -> f32 {
    curve(value.abs()).copysign(value)
}

pub(crate) fn pq_decode(stored: f32) -> f32 {
    let p = stored.clamp(0.0, 1.0).powf(1.0 / PQ_M2);
    ((p - PQ_C1).max(0.0) / (PQ_C2 - PQ_C3 * p)).powf(1.0 / PQ_M1)
}

pub(crate) fn pq_encode(light: f32) -> f32 {
    let p = light.clamp(0.0, 1.0).powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * p) / (1.0 + PQ_C3 * p)).powf(PQ_M2)
}

impl Curve {
    /// The amount of light a stored number stands for.
    pub fn decode(self, stored: f32) -> f32 {
        match self {
            Curve::Linear => stored,
            Curve::Power(power) => mirrored(stored, |v| v.powf(power)),
            Curve::Srgb => mirrored(stored, |v| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            }),
            Curve::Pq => pq_decode(stored),
        }
    }

    /// The number an amount of light is stored as.
    pub fn encode(self, light: f32) -> f32 {
        match self {
            Curve::Linear => light,
            Curve::Power(power) => mirrored(light, |v| v.powf(1.0 / power)),
            Curve::Srgb => mirrored(light, |v| {
                if v <= 0.0031308 {
                    v * 12.92
                } else {
                    1.055 * v.powf(1.0 / 2.4) - 0.055
                }
            }),
            Curve::Pq => pq_encode(light),
        }
    }

    /// The number a shader knows the curve by, and its power where it is
    /// one. The shader is [`crate::GLSL`].
    pub fn code(self) -> (i32, f32) {
        match self {
            Curve::Linear => (0, 1.0),
            Curve::Power(power) => (1, power),
            Curve::Srgb => (2, 1.0),
            Curve::Pq => (3, 1.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Curve; 5] = [
        Curve::Linear,
        Curve::Power(2.2),
        Curve::Power(2.4),
        Curve::Srgb,
        Curve::Pq,
    ];

    #[test]
    fn encoding_undoes_decoding() {
        for curve in ALL {
            for step in 0..=1000 {
                let stored = step as f32 / 1000.0;
                let back = curve.encode(curve.decode(stored));
                assert!(
                    (back - stored).abs() < 2e-4,
                    "{curve:?}: {stored} came back {back}"
                );
            }
        }
    }

    #[test]
    fn the_ends_stay_where_they_are() {
        for curve in ALL {
            assert_eq!(curve.decode(0.0), 0.0, "{curve:?}");
            assert!((curve.decode(1.0) - 1.0).abs() < 1e-5, "{curve:?}");
        }
    }

    #[test]
    fn powers_go_on_out_of_range() {
        for curve in [Curve::Power(2.2), Curve::Srgb] {
            assert!(curve.decode(1.5) > 1.0);
            assert_eq!(curve.decode(-0.5), -curve.decode(0.5));
            let back = curve.encode(curve.decode(-0.5));
            assert!((back + 0.5).abs() < 1e-5);
        }
    }

    #[test]
    fn pq_is_the_published_curve() {
        // Luminance in candela per square metre and the signal for it.
        for (nits, signal) in [
            (0.0, 0.0),
            (100.0, 0.5081),
            (203.0, 0.5807),
            (1000.0, 0.7518),
        ] {
            let encoded = Curve::Pq.encode(nits / PQ_PEAK);
            assert!((encoded - signal).abs() < 2e-4, "{nits}: {encoded}");
        }
        assert_eq!(Curve::Pq.encode(1.0), 1.0);
    }

    #[test]
    fn srgb_is_the_published_curve() {
        assert!((Curve::Srgb.decode(0.5) - 0.21404).abs() < 1e-4);
        assert!((Curve::Power(2.2).decode(0.5) - 0.21764).abs() < 1e-4);
    }
}
