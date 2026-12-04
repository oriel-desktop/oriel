//! Integer geometry in logical pixels, and the scale that takes it to
//! physical ones.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    pub fn offset(self, dx: i32, dy: i32) -> Self {
        Self::new(self.x + dx, self.y + dy)
    }
}

impl std::fmt::Display for Size {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{}", self.w, self.h)
    }
}

impl Size {
    pub const fn new(w: i32, h: i32) -> Self {
        Self { w, h }
    }

    pub fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn from_parts(origin: Point, size: Size) -> Self {
        Self::new(origin.x, origin.y, size.w, size.h)
    }

    pub fn origin(self) -> Point {
        Point::new(self.x, self.y)
    }

    pub fn size(self) -> Size {
        Size::new(self.w, self.h)
    }

    pub fn right(self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    pub fn translate(self, dx: i32, dy: i32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    /// Grows the rectangle by the given amounts on each side.
    pub fn outset(self, left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self::new(
            self.x - left,
            self.y - top,
            self.w + left + right,
            self.h + top + bottom,
        )
    }

    pub fn intersect(self, other: Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        (right > x && bottom > y).then(|| Rect::new(x, y, right - x, bottom - y))
    }

    /// The smallest rectangle holding both; an empty one adds nothing.
    pub fn union(self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Rect::new(x, y, right - x, bottom - y)
    }
}

/// How many physical pixels a logical pixel is in each direction, in
/// 120ths: the unit `fractional-scale-v1` tells clients of it in, in
/// which every scale a monitor is likely to have is a whole number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Scale(u32);

impl Default for Scale {
    fn default() -> Self {
        Self::ONE
    }
}

impl Scale {
    pub const ONE: Self = Self(Self::UNIT as u32);
    /// The smallest and the largest there is.
    pub const RANGE: (Self, Self) = (Self::ONE, Self(8 * Self::UNIT as u32));

    const UNIT: i64 = 120;

    /// A whole number of physical pixels to the logical one.
    pub fn whole(pixels: i32) -> Self {
        Self(pixels.max(1) as u32 * Self::UNIT as u32)
    }

    /// The one nearest to a number, which for a number below nothing is
    /// none at all.
    pub fn nearest(scale: f64) -> Self {
        Self((scale * Self::UNIT as f64).round() as u32)
    }

    /// In 120ths, as clients are told.
    pub fn raw(self) -> u32 {
        self.0
    }

    pub fn as_f32(self) -> f32 {
        self.0 as f32 / Self::UNIT as f32
    }

    pub fn as_f64(self) -> f64 {
        f64::from(self.0) / Self::UNIT as f64
    }

    pub fn is_whole(self) -> bool {
        self.0.is_multiple_of(Self::UNIT as u32)
    }

    /// The next whole scale, which is what a client that knows of whole
    /// ones only draws at: its picture is made smaller, never larger.
    pub fn ceil(self) -> i32 {
        self.0.div_ceil(Self::UNIT as u32) as i32
    }

    /// Where a logical coordinate is in physical pixels, to the nearest
    /// one. An edge two rectangles share lands in the same place for
    /// both, so nothing shows between them.
    fn edge(self, at: i32) -> i32 {
        let scaled = i64::from(at) * i64::from(self.0) + Self::UNIT / 2;
        scaled.div_euclid(Self::UNIT) as i32
    }

    /// A rectangle in physical pixels, each edge at the nearest one.
    pub fn rect(self, rect: Rect) -> Rect {
        let (x, y) = (self.edge(rect.x), self.edge(rect.y));
        let (right, bottom) = (self.edge(rect.right()), self.edge(rect.bottom()));
        Rect::new(x, y, right - x, bottom - y)
    }

    /// The physical pixels a rectangle touches, however little of them:
    /// what has to be drawn anew when the rectangle changed.
    pub fn cover(self, rect: Rect) -> Rect {
        let (scale, unit) = (i64::from(self.0), Self::UNIT);
        let floor = |at: i32| (i64::from(at) * scale).div_euclid(unit) as i32;
        let ceil = |at: i32| -(-i64::from(at) * scale).div_euclid(unit) as i32;
        let (x, y) = (floor(rect.x), floor(rect.y));
        Rect::new(x, y, ceil(rect.right()) - x, ceil(rect.bottom()) - y)
    }

    /// A length in physical pixels, to the nearest one.
    pub fn length(self, length: i32) -> i32 {
        self.edge(length)
    }

    /// A size in physical pixels, which is how large the buffer of a
    /// client that draws at this scale is.
    pub fn size(self, size: Size) -> Size {
        Size::new(self.edge(size.w), self.edge(size.h))
    }

    pub fn point(self, point: Point) -> Point {
        Point::new(self.edge(point.x), self.edge(point.y))
    }

    /// The logical pixels it takes to hold so many physical ones: the
    /// last of them may reach beyond.
    pub fn logical(self, size: Size) -> Size {
        let logical = |length: i32| {
            let scaled = i64::from(length) * Self::UNIT;
            -(-scaled).div_euclid(i64::from(self.0)) as i32
        };
        Size::new(logical(size.w), logical(size.h))
    }
}

impl std::fmt::Display for Scale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_f64())
    }
}

/// As it is written: `2`, `1.5`. What is no whole number of 120ths
/// becomes the nearest one.
impl std::str::FromStr for Scale {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let scale: f64 = text.parse().map_err(|_| format!("{text} is no scale"))?;
        let (scale, (least, most)) = (Self::nearest(scale), Self::RANGE);
        (least..=most)
            .contains(&scale)
            .then_some(scale)
            .ok_or_else(|| format!("{text} is not within {least} to {most}"))
    }
}

/// A number, whole or not. Whether there is such a scale is for whoever
/// reads it to say, who knows what to call it.
impl<'de> serde::Deserialize<'de> for Scale {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        f64::deserialize(from).map(Self::nearest)
    }
}

/// As it is written, the other way around.
impl serde::Serialize for Scale {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_f64(self.as_f64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whole_scale_multiplies() {
        let scale = Scale::whole(2);
        let rect = Rect::new(-3, 5, 7, 9);
        assert_eq!(scale.rect(rect), Rect::new(-6, 10, 14, 18));
        assert_eq!(scale.cover(rect), Rect::new(-6, 10, 14, 18));
        assert_eq!(scale.size(rect.size()), Size::new(14, 18));
        assert_eq!(scale.logical(Size::new(14, 18)), rect.size());
        assert_eq!((scale.ceil(), scale.raw()), (2, 240));
    }

    #[test]
    fn neighbours_share_their_edge_at_any_scale() {
        for scale in ["1.25", "1.5", "1.75", "2.25"] {
            let scale: Scale = scale.parse().unwrap();
            for x in -9..9 {
                let (left, right) = (Rect::new(x, 0, 5, 1), Rect::new(x + 5, 0, 3, 1));
                assert_eq!(scale.rect(left).right(), scale.rect(right).x);
                // What is drawn of a rectangle is within what is drawn
                // anew for it.
                let (drawn, anew) = (scale.rect(left), scale.cover(left));
                assert_eq!(drawn.intersect(anew), Some(drawn));
            }
        }
    }

    #[test]
    fn a_scale_is_read_as_it_is_written() {
        let scale: Scale = "1.5".parse().unwrap();
        assert_eq!((scale.raw(), scale.ceil()), (180, 2));
        assert_eq!(scale.to_string(), "1.5");
        assert_eq!("2".parse(), Ok(Scale::whole(2)));
        assert_eq!(scale.size(Size::new(1707, 960)), Size::new(2561, 1440));
        assert_eq!(scale.logical(Size::new(2560, 1440)), Size::new(1707, 960));
        assert!("0.5".parse::<Scale>().is_err());
        assert!("9".parse::<Scale>().is_err());
        assert!("large".parse::<Scale>().is_err());
    }
}
