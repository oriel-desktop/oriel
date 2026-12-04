//! Which red, green, blue and white a picture's numbers are amounts of.

/// A 3×3 matrix, in rows. Worked out in double precision; what is handed
/// to a shader is rounded once, at the end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix(pub [[f64; 3]; 3]);

impl Matrix {
    pub const IDENTITY: Self = Self([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);

    /// The matrix that does what `first` does and then what this one does.
    pub fn after(&self, first: &Matrix) -> Matrix {
        let mut out = [[0.0; 3]; 3];
        for (row, out) in out.iter_mut().enumerate() {
            for (column, out) in out.iter_mut().enumerate() {
                *out = (0..3).map(|k| self.0[row][k] * first.0[k][column]).sum();
            }
        }
        Matrix(out)
    }

    pub fn apply(&self, v: [f64; 3]) -> [f64; 3] {
        self.0
            .map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
    }

    /// Every entry times the same number.
    pub fn scaled(&self, by: f64) -> Matrix {
        Matrix(self.0.map(|row| row.map(|entry| entry * by)))
    }

    /// The matrix that undoes this one, where there is one.
    pub fn inverse(&self) -> Option<Matrix> {
        let m = &self.0;
        let minor = |r: usize, c: usize| {
            let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
            let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
            m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
        };
        let determinant: f64 = (0..3).map(|c| m[0][c] * minor(0, c)).sum();
        if determinant.abs() < 1e-6 {
            return None;
        }
        let mut out = [[0.0; 3]; 3];
        for (row, out) in out.iter_mut().enumerate() {
            for (column, out) in out.iter_mut().enumerate() {
                *out = minor(column, row) / determinant;
            }
        }
        Some(Matrix(out))
    }

    /// In single precision, as shaders take it.
    pub fn to_f32(&self) -> [[f32; 3]; 3] {
        self.0.map(|row| row.map(|entry| entry as f32))
    }
}

/// The colours of full red, green and blue and of white, each as the x
/// and y of CIE 1931.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Primaries {
    pub red: [f32; 2],
    pub green: [f32; 2],
    pub blue: [f32; 2],
    pub white: [f32; 2],
}

/// The white of daylight, which most of the named primaries share.
const D65: [f32; 2] = [0.3127, 0.3290];
/// The white of an overcast sky, which older standards took.
const C: [f32; 2] = [0.310, 0.316];

/// How the eye's three kinds of cone answer to a colour, by Bradford's
/// figures: what a change of white is worked out in.
const BRADFORD: Matrix = Matrix([
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
]);

impl Primaries {
    /// Those of sRGB and of BT.709: what a picture has when nothing says
    /// otherwise.
    pub const SRGB: Self = Self {
        red: [0.64, 0.33],
        green: [0.30, 0.60],
        blue: [0.15, 0.06],
        white: D65,
    };
    /// Those of BT.2020, which HDR signals are carried in.
    pub const BT2020: Self = Self {
        red: [0.708, 0.292],
        green: [0.170, 0.797],
        blue: [0.131, 0.046],
        white: D65,
    };
    pub const DISPLAY_P3: Self = Self {
        red: [0.680, 0.320],
        green: [0.265, 0.690],
        blue: [0.150, 0.060],
        white: D65,
    };
    /// The same on a cinema's projector, whose white is greener.
    pub const DCI_P3: Self = Self {
        white: [0.314, 0.351],
        ..Self::DISPLAY_P3
    };
    pub const ADOBE_RGB: Self = Self {
        red: [0.64, 0.33],
        green: [0.21, 0.71],
        blue: [0.15, 0.06],
        white: D65,
    };
    /// Television of 625 lines: BT.601 and BT.470 systems B and G.
    pub const PAL: Self = Self {
        red: [0.64, 0.33],
        green: [0.29, 0.60],
        blue: [0.15, 0.06],
        white: D65,
    };
    /// Television of 525 lines: BT.601 and SMPTE 170M.
    pub const NTSC: Self = Self {
        red: [0.630, 0.340],
        green: [0.310, 0.595],
        blue: [0.155, 0.070],
        white: D65,
    };
    /// The first colour television: BT.470 system M.
    pub const PAL_M: Self = Self {
        red: [0.67, 0.33],
        green: [0.21, 0.71],
        blue: [0.14, 0.08],
        white: C,
    };
    /// Film with colour filters, as H.273 has it.
    pub const GENERIC_FILM: Self = Self {
        red: [0.681, 0.319],
        green: [0.243, 0.692],
        blue: [0.145, 0.049],
        white: C,
    };

    /// Whether these can be colours at all: none of them without
    /// brightness, and red, green and blue not in one line.
    pub fn valid(&self) -> bool {
        let points = [self.red, self.green, self.blue, self.white];
        let side = |to: [f32; 2]| [to[0] - self.red[0], to[1] - self.red[1]];
        let (green, blue) = (side(self.green), side(self.blue));
        // Twice the area of the triangle they span.
        let area = green[0] * blue[1] - green[1] * blue[0];
        points.iter().all(|point| point[1] > 0.0) && area.abs() > 1e-3
    }

    /// From amounts of these primaries to CIE XYZ, where white, one of
    /// each, has the luminance 1.
    fn to_xyz(self) -> Option<Matrix> {
        let xyz = |[x, y]: [f32; 2]| {
            let (x, y) = (f64::from(x), f64::from(y));
            [x / y, 1.0, (1.0 - x - y) / y]
        };
        let (r, g, b) = (xyz(self.red), xyz(self.green), xyz(self.blue));
        let columns = Matrix([[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]]);
        // How much of each primary white is made of.
        let [sr, sg, sb] = columns.inverse()?.apply(xyz(self.white));
        Some(Matrix(
            columns.0.map(|row| [row[0] * sr, row[1] * sg, row[2] * sb]),
        ))
    }

    /// From amounts of these primaries to amounts of others that make the
    /// same colour. Where the whites differ, what was white stays white.
    pub fn to(&self, other: &Primaries) -> Matrix {
        if self == other {
            return Matrix::IDENTITY;
        }
        let (Some(from), Some(to)) = (self.to_xyz(), other.to_xyz()) else {
            return Matrix::IDENTITY;
        };
        let Some(back) = to.inverse() else {
            return Matrix::IDENTITY;
        };
        back.after(&adaptation(self.white, other.white))
            .after(&from)
    }
}

/// What turns colours seen under one white into those that look the same
/// under another, in XYZ.
fn adaptation(from: [f32; 2], to: [f32; 2]) -> Matrix {
    if from == to {
        return Matrix::IDENTITY;
    }
    let cones = |[x, y]: [f32; 2]| {
        let (x, y) = (f64::from(x), f64::from(y));
        BRADFORD.apply([x / y, 1.0, (1.0 - x - y) / y])
    };
    let (from, to) = (cones(from), cones(to));
    let scale = Matrix([
        [to[0] / from[0], 0.0, 0.0],
        [0.0, to[1] / from[1], 0.0],
        [0.0, 0.0, to[2] / from[2]],
    ]);
    let back = BRADFORD.inverse().unwrap_or(Matrix::IDENTITY);
    back.after(&scale).after(&BRADFORD)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: &Matrix, b: [[f64; 3]; 3], within: f64) {
        for (row, expected) in a.0.iter().zip(b) {
            for (entry, expected) in row.iter().zip(expected) {
                assert!((entry - expected).abs() < within, "{a:?} is not {b:?}");
            }
        }
    }

    #[test]
    fn srgb_to_xyz_is_the_published_matrix() {
        let expected = [
            [0.4124, 0.3576, 0.1805],
            [0.2126, 0.7152, 0.0722],
            [0.0193, 0.1192, 0.9505],
        ];
        close(&Primaries::SRGB.to_xyz().unwrap(), expected, 5e-4);
    }

    #[test]
    fn srgb_to_bt2020_is_the_published_matrix() {
        // BT.2087.
        let expected = [
            [0.6274, 0.3293, 0.0433],
            [0.0691, 0.9195, 0.0114],
            [0.0164, 0.0880, 0.8956],
        ];
        close(&Primaries::SRGB.to(&Primaries::BT2020), expected, 5e-4);
    }

    #[test]
    fn there_and_back_is_nothing() {
        let all = [Primaries::SRGB, Primaries::BT2020, Primaries::DISPLAY_P3];
        for from in all {
            for to in all {
                let both = to.to(&from).after(&from.to(&to));
                close(&both, Matrix::IDENTITY.0, 1e-9);
            }
        }
    }

    #[test]
    fn white_stays_white_under_another_white() {
        let warm = Primaries {
            white: [0.3457, 0.3585],
            ..Primaries::SRGB
        };
        let white = Primaries::SRGB.to(&warm).apply([1.0, 1.0, 1.0]);
        for channel in white {
            assert!((channel - 1.0).abs() < 1e-9, "{white:?}");
        }
    }

    #[test]
    fn primaries_in_a_line_are_not_valid() {
        let flat = Primaries {
            green: [0.395, 0.195],
            ..Primaries::SRGB
        };
        assert!(!flat.valid());
        assert!(Primaries::BT2020.valid());
    }
}
