//! Colours: what the numbers in a picture mean, and how to get from one
//! meaning to another.
//!
//! A [`Description`] says what a picture's numbers mean: which red, green
//! and blue they are amounts of, how numbers relate to light, and how
//! bright that light is. A [`Transform`] takes numbers that mean one
//! thing to numbers that mean the same under another description.
//!
//! Nothing here touches a GPU. A transform can be worked out for a single
//! colour right here, which is what solid colours are converted with and
//! what the shader in [`GLSL`], which does the same to whole pictures, is
//! checked against.

mod curve;
mod primaries;

pub use curve::{Curve, PQ_PEAK};
pub use primaries::{Matrix, Primaries};

/// How bright a picture is, in candela per square metre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Luminance {
    /// The darkest there is. It says how deep black is and takes no part
    /// in the arithmetic: black stays black from one description to the
    /// next.
    pub min: f32,
    /// What the curve's 1 stands for.
    pub max: f32,
    /// How bright plain white is: a page, a window's background. What is
    /// brighter than this is a highlight. From one description to the
    /// next it is this that stays the same.
    pub reference: f32,
}

/// What the numbers in a picture mean.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Description {
    pub primaries: Primaries,
    pub curve: Curve,
    pub luminance: Luminance,
    /// The brightest the picture really gets, or that the screen it is
    /// for can show, which may be far less than what the curve could
    /// tell of.
    pub peak: f32,
}

impl Description {
    /// What a picture means when nothing says otherwise, and what a screen
    /// that knows nothing of HDR shows.
    pub const SRGB: Self = Self {
        primaries: Primaries::SRGB,
        curve: Curve::Power(2.2),
        luminance: Luminance {
            min: 0.2,
            max: 80.0,
            reference: 80.0,
        },
        peak: 80.0,
    };

    /// An HDR10 signal: BT.2020 primaries and the perceptual quantizer,
    /// with plain white at `reference` and nothing brighter than `peak`.
    pub fn hdr10(reference: f32, peak: f32, min: f32) -> Self {
        Self {
            primaries: Primaries::BT2020,
            curve: Curve::Pq,
            luminance: Luminance {
                min,
                max: PQ_PEAK,
                reference,
            },
            peak,
        }
    }

    /// What pictures are mixed in on their way to a screen with this
    /// description: the primaries and the curve interfaces are designed
    /// on, and plain white at 1. Highlights lie above 1, and colours that
    /// sRGB has no numbers for have one below 0.
    ///
    /// Things that show through each other come out differently
    /// depending on what they are mixed in: half a red over a picture is
    /// one colour mixed as sRGB and visibly another mixed as BT.2020.
    /// Mixed like this, an interface looks the same on every screen. For
    /// a screen that knows nothing of HDR this is its own description,
    /// and what was mixed is what is shown.
    pub fn blending(&self) -> Self {
        Self {
            primaries: Primaries::SRGB,
            curve: Curve::Power(2.2),
            luminance: Luminance {
                max: self.luminance.reference,
                ..self.luminance
            },
            peak: self.peak,
        }
    }

    /// Whether the arithmetic can be done on it at all.
    pub fn valid(&self) -> bool {
        let Luminance {
            min,
            max,
            reference,
        } = self.luminance;
        let positive = |value: f32| value.is_finite() && value > 0.0;
        self.primaries.valid()
            && positive(max)
            && positive(reference)
            && positive(self.peak)
            && (0.0..max).contains(&min)
            && !matches!(self.curve, Curve::Power(power) if !(1.0..=10.0).contains(&power))
    }

    /// The brightest there is, with plain white as 1.
    fn headroom(&self) -> f32 {
        self.peak / self.luminance.reference
    }
}

/// Bringing highlights down to what the destination can show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tone {
    /// The brightest that comes in and the brightest that may go out,
    /// with plain white as 1.
    pub from: f32,
    pub to: f32,
    /// Plain white as the perceptual quantizer counts light, which is
    /// what the curve is bent in.
    pub white: f32,
}

impl Tone {
    /// The curve of BT.2390: what is well below the limit is left alone,
    /// what is near it or above is eased in under it.
    fn apply(&self, value: f32) -> f32 {
        let top = curve::pq_encode(self.from * self.white);
        let stored = (curve::pq_encode(value * self.white) / top).min(1.0);
        let limit = curve::pq_encode(self.to * self.white) / top;
        let knee = 1.5 * limit - 0.5;
        if stored <= knee {
            return value;
        }
        let t = (stored - knee) / (1.0 - knee);
        let (t2, t3) = (t * t, t * t * t);
        let eased = (2.0 * t3 - 3.0 * t2 + 1.0) * knee
            + (t3 - 2.0 * t2 + t) * (1.0 - knee)
            + (-2.0 * t3 + 3.0 * t2) * limit;
        curve::pq_decode(eased * top) / self.white
    }
}

/// How to get from one description to another, a step at a time: from
/// stored numbers to light, from one set of primaries to the other with
/// plain white at 1, highlights down to what the destination can show,
/// and back to stored numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub decode: Curve,
    /// In rows.
    pub matrix: [[f32; 3]; 3],
    pub tone: Option<Tone>,
    /// What plain white is of the destination curve's 1.
    pub gain: f32,
    pub encode: Curve,
}

impl Transform {
    /// From what `from` describes to what `to` does. `None` when there is
    /// nothing to do, which leaves the numbers exactly as they are.
    pub fn between(from: &Description, to: &Description) -> Option<Self> {
        if from == to {
            return None;
        }
        let white = f64::from(from.luminance.max / from.luminance.reference);
        let matrix = from.primaries.to(&to.primaries).scaled(white);
        let tone = (from.headroom() > to.headroom() * 1.001).then(|| Tone {
            from: from.headroom(),
            to: to.headroom(),
            white: to.luminance.reference / PQ_PEAK,
        });
        let transform = Self {
            decode: from.curve,
            matrix: matrix.to_f32(),
            tone,
            gain: to.luminance.reference / to.luminance.max,
            encode: to.curve,
        };
        let nothing = transform.decode == transform.encode
            && transform.matrix == Matrix::IDENTITY.to_f32()
            && transform.tone.is_none()
            && transform.gain == 1.0;
        (!nothing).then_some(transform)
    }

    /// One colour, as red, green and blue.
    pub fn apply(&self, color: [f32; 3]) -> [f32; 3] {
        let light = color.map(|stored| self.decode.decode(stored));
        let mut light = self
            .matrix
            .map(|row| row[0] * light[0] + row[1] * light[1] + row[2] * light[2]);
        if let Some(tone) = &self.tone {
            // The brightest of the three is what is brought down, and the
            // others with it by as much: the colour stays the colour.
            let most = light[0].max(light[1]).max(light[2]);
            if most > 1e-6 {
                let by = tone.apply(most) / most;
                light = light.map(|channel| channel * by);
            }
        }
        light.map(|channel| self.encode.encode(channel * self.gain))
    }

    /// The matrix in columns, as shaders take it.
    pub fn columns(&self) -> [f32; 9] {
        let m = &self.matrix;
        [
            m[0][0], m[1][0], m[2][0], m[0][1], m[1][1], m[2][1], m[0][2], m[1][2], m[2][2],
        ]
    }
}

/// [`Transform::apply`] as a piece of a fragment shader: `color_convert`
/// does to a colour what `apply` does, by what these uniforms say.
///
/// - `color_decode`, `color_encode`: [`Curve::code`] of the two curves;
///   a negative `color_decode` means there is nothing to do.
/// - `color_decode_power`, `color_encode_power`: their powers.
/// - `color_matrix`: [`Transform::columns`].
/// - `color_tone`: the three numbers of [`Tone`], the first of them 0
///   when there is none.
/// - `color_gain`: [`Transform::gain`].
pub const GLSL: &str = "
uniform int color_decode;
uniform float color_decode_power;
uniform mat3 color_matrix;
uniform vec3 color_tone;
uniform float color_gain;
uniform int color_encode;
uniform float color_encode_power;

float color_pq_light(float stored) {
    float p = pow(clamp(stored, 0.0, 1.0), 1.0 / 78.84375);
    return pow(max(p - 0.8359375, 0.0) / (18.8515625 - 18.6875 * p), 1.0 / 0.1593017578125);
}

float color_pq_stored(float light) {
    float p = pow(clamp(light, 0.0, 1.0), 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), 78.84375);
}

float color_light(int curve, float power, float stored) {
    if (curve == 0) return stored;
    if (curve == 3) return color_pq_light(stored);
    float v = abs(stored);
    if (curve == 1) v = pow(v, power);
    else v = v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4);
    return stored < 0.0 ? -v : v;
}

float color_stored(int curve, float power, float light) {
    if (curve == 0) return light;
    if (curve == 3) return color_pq_stored(light);
    float v = abs(light);
    if (curve == 1) v = pow(v, 1.0 / power);
    else v = v <= 0.0031308 ? v * 12.92 : 1.055 * pow(v, 1.0 / 2.4) - 0.055;
    return light < 0.0 ? -v : v;
}

float color_tone_down(float value) {
    float top = color_pq_stored(color_tone.x * color_tone.z);
    float stored = min(color_pq_stored(value * color_tone.z) / top, 1.0);
    float limit = color_pq_stored(color_tone.y * color_tone.z) / top;
    float knee = 1.5 * limit - 0.5;
    if (stored <= knee) return value;
    float t = (stored - knee) / (1.0 - knee);
    float t2 = t * t;
    float t3 = t2 * t;
    float eased = (2.0 * t3 - 3.0 * t2 + 1.0) * knee
        + (t3 - 2.0 * t2 + t) * (1.0 - knee)
        + (-2.0 * t3 + 3.0 * t2) * limit;
    return color_pq_light(eased * top) / color_tone.z;
}

vec3 color_convert(vec3 color) {
    if (color_decode < 0) return color;
    vec3 light = color_matrix * vec3(
        color_light(color_decode, color_decode_power, color.r),
        color_light(color_decode, color_decode_power, color.g),
        color_light(color_decode, color_decode_power, color.b));
    if (color_tone.x > 0.0) {
        float most = max(light.r, max(light.g, light.b));
        if (most > 1e-6) light *= color_tone_down(most) / most;
    }
    light *= color_gain;
    return vec3(
        color_stored(color_encode, color_encode_power, light.r),
        color_stored(color_encode, color_encode_power, light.g),
        color_stored(color_encode, color_encode_power, light.b));
}
";

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3], within: f32) {
        for (a, b) in a.iter().zip(b) {
            assert!((a - b).abs() < within, "{a} is not {b}");
        }
    }

    /// A screen that takes HDR10 and shows up to 600 candela per square
    /// metre, with plain white at 200.
    fn screen() -> Description {
        Description::hdr10(200.0, 600.0, 0.005)
    }

    #[test]
    fn the_same_description_needs_nothing() {
        assert_eq!(
            Transform::between(&Description::SRGB, &Description::SRGB),
            None
        );
        assert_eq!(Transform::between(&screen(), &screen()), None);
        // A screen without HDR shows what was mixed for it.
        assert_eq!(Description::SRGB.blending(), Description::SRGB);
    }

    #[test]
    fn a_dimmer_picture_in_the_same_terms_needs_nothing() {
        let dim = Description {
            peak: 40.0,
            ..Description::SRGB
        };
        assert_eq!(Transform::between(&dim, &Description::SRGB), None);
    }

    #[test]
    fn plain_white_comes_out_at_the_reference() {
        let transform = Transform::between(&Description::SRGB, &screen()).unwrap();
        let signal = Curve::Pq.encode(200.0 / PQ_PEAK);
        close(transform.apply([1.0, 1.0, 1.0]), [signal; 3], 1e-4);
        close(transform.apply([0.0, 0.0, 0.0]), [0.0; 3], 1e-6);
    }

    #[test]
    fn there_and_back_is_nothing() {
        // A screen with more colours and no more brightness.
        let wide = Description {
            primaries: Primaries::BT2020,
            ..Description::SRGB
        };
        let there = Transform::between(&Description::SRGB, &wide).unwrap();
        let back = Transform::between(&wide, &Description::SRGB).unwrap();
        for color in [
            [0.1, 0.5, 0.9],
            [1.0, 0.0, 0.0],
            [0.3, 0.3, 0.3],
            [0.0, 1.0, 1.0],
        ] {
            // Next to nothing of light is a good deal more as a stored
            // number, near black; still below a step of ten bits.
            close(back.apply(there.apply(color)), color, 1e-3);
        }
    }

    #[test]
    fn plain_pictures_are_mixed_as_they_are() {
        // Whatever the screen, what is not HDR goes in untouched.
        assert_eq!(
            Transform::between(&Description::SRGB, &screen().blending()),
            None
        );
    }

    #[test]
    fn grey_stays_grey_between_primaries() {
        let wide = Description {
            primaries: Primaries::BT2020,
            ..Description::SRGB
        };
        let transform = Transform::between(&Description::SRGB, &wide).unwrap();
        // The curve and the brightness of white are the same on both
        // sides, so greys are not touched at all.
        close(transform.apply([0.5, 0.5, 0.5]), [0.5; 3], 1e-5);
        // Full red of sRGB is well inside BT.2020.
        let [r, g, b] = transform.apply([1.0, 0.0, 0.0]);
        assert!(r < 1.0 && g > 0.0 && b > 0.0, "{r} {g} {b}");
    }

    #[test]
    fn colours_beyond_srgb_are_mixed_below_zero_and_come_back() {
        let content = Description::hdr10(200.0, 600.0, 0.005);
        let stored = Curve::Pq.encode(200.0 / PQ_PEAK);
        // Full green of BT.2020, as bright as plain white.
        let green = [0.0, stored, 0.0];
        let mixed = Transform::between(&content, &screen().blending())
            .unwrap()
            .apply(green);
        assert!(
            mixed[0] < 0.0 && mixed[2] < 0.0 && mixed[1] > 1.0,
            "{mixed:?}"
        );
        let out = Transform::between(&screen().blending(), &screen()).unwrap();
        close(out.apply(mixed), green, 2e-3);
    }

    #[test]
    fn highlights_lie_above_one_where_things_are_mixed() {
        let content = Description::hdr10(200.0, 600.0, 0.005);
        let transform = Transform::between(&content, &screen().blending()).unwrap();
        assert_eq!(transform.tone, None);
        let peak = Curve::Pq.encode(600.0 / PQ_PEAK);
        let mixed = transform.apply([peak; 3]);
        close(mixed, [3.0f32.powf(1.0 / 2.2); 3], 1e-3);
        // And they come out again as they went in.
        let out = Transform::between(&screen().blending(), &screen()).unwrap();
        close(out.apply(mixed), [peak; 3], 1e-4);
    }

    #[test]
    fn highlights_are_brought_down_to_what_can_be_shown() {
        let content = Description::hdr10(203.0, 4000.0, 0.005);
        let to = Description::SRGB;
        let transform = Transform::between(&content, &to).unwrap();
        let tone = transform
            .tone
            .expect("the content is brighter than the screen");
        let stored = |nits: f32| Curve::Pq.encode(nits / PQ_PEAK);
        // The brightest there is lands on the brightest that can be shown.
        close(transform.apply([stored(4000.0); 3]), [1.0; 3], 1e-3);
        // What is brighter still does too, and nothing goes beyond.
        close(transform.apply([1.0; 3]), [1.0; 3], 1e-3);
        // Brighter in is never darker out.
        let mut last = 0.0;
        for step in 0..=2000 {
            let value = step as f32 / 2000.0 * tone.from;
            let out = tone.apply(value);
            assert!(out >= last - 1e-5, "{value}: {out} after {last}");
            assert!(out <= tone.to * 1.001, "{value}: {out}");
            last = out;
        }
    }

    #[test]
    fn what_is_dark_is_left_alone() {
        // A screen with room to spare above white bends only the top.
        let content = Description::hdr10(200.0, 1000.0, 0.005);
        let tone = Transform::between(&content, &screen())
            .unwrap()
            .tone
            .unwrap();
        for value in [0.0, 0.01, 0.1, 0.5, 1.0] {
            assert_eq!(tone.apply(value), value);
        }
        assert!(tone.apply(tone.from) < tone.from);
    }

    #[test]
    fn the_colour_stays_the_colour_when_brought_down() {
        let content = Description {
            primaries: Primaries::SRGB,
            ..Description::hdr10(100.0, 1000.0, 0.005)
        };
        let to = Description {
            curve: Curve::Linear,
            ..Description::SRGB
        };
        let transform = Transform::between(&content, &to).unwrap();
        let stored = |nits: f32| Curve::Pq.encode(nits / PQ_PEAK);
        let [r, g, b] = transform.apply([stored(800.0), stored(400.0), stored(200.0)]);
        assert!(r <= 1.0);
        assert!(
            (g / r - 0.5).abs() < 1e-2 && (b / r - 0.25).abs() < 1e-2,
            "{r} {g} {b}"
        );
    }

    #[test]
    fn descriptions_that_make_no_sense_are_told_apart() {
        assert!(Description::SRGB.valid());
        assert!(screen().valid());
        assert!(screen().blending().valid());
        let dark = Description {
            luminance: Luminance {
                reference: 0.0,
                ..Description::SRGB.luminance
            },
            ..Description::SRGB
        };
        assert!(!dark.valid());
        let steep = Description {
            curve: Curve::Power(0.0),
            ..Description::SRGB
        };
        assert!(!steep.valid());
    }

    #[test]
    fn the_matrix_is_handed_over_in_columns() {
        let transform = Transform::between(&Description::SRGB, &screen()).unwrap();
        let columns = transform.columns();
        assert_eq!(columns[1], transform.matrix[1][0]);
        assert_eq!(columns[3], transform.matrix[0][1]);
    }
}
