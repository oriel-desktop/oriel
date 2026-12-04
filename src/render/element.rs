//! The things a frame is made of.

use color::Description;
use protocols::wayland::wl_output::Transform;

use super::{Texture, Yuv};
use crate::effect::EffectId;
use crate::geometry::{Point, Rect, Size};

/// Something on its way in or out, as far as drawing a part of it goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Effect {
    /// Which of the effects there are.
    pub id: EffectId,
    /// How far along it is, from 0 to 1.
    pub time: f32,
    /// Going instead of coming.
    pub leaving: bool,
    /// What it happens to as one, all of whose parts are drawn with it.
    pub frame: Rect,
    /// The most it makes anything larger, in hundredths, and the
    /// furthest it moves anything, in logical pixels.
    pub growth: u32,
    pub shift: u32,
}

/// What frosted glass does to what shows through it, besides blurring it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    /// It darkens it, for light text to be read on the glass.
    Dark,
    /// It lightens it, for dark text.
    Light,
    /// Nothing: whoever draws over the glass sees to the rest.
    Clear,
}

/// One thing to draw. Coordinates are logical pixels, top-left origin; the
/// renderer multiplies them by the output scale.
#[derive(Clone)]
pub struct Element {
    /// Identifies the same thing from one frame to the next.
    pub key: u64,
    /// Changes whenever the element looks different.
    pub version: u64,
    pub rect: Rect,
    /// A part that lets nothing behind it show through.
    pub opaque: Option<Rect>,
    /// The parts that changed with the latest version. Empty means all.
    pub damage: Vec<Rect>,
    /// How much of it shows: from 0, nothing, to 1, all of it.
    pub opacity: f32,
    /// Where it shows: outside this rectangle none of it is drawn.
    pub clip: Option<Rect>,
    /// What it is in the middle of, with the window it belongs to, which
    /// moves it from where its rectangle says.
    pub effect: Option<Effect>,
    /// What cuts it more softly than `clip` does.
    pub mask: Mask,
    pub kind: ElementKind,
}

/// Whether a buffer shows lying on its side, as wide as it is high.
pub fn sideways(transform: Transform) -> bool {
    use Transform::{Flipped90, Flipped270};
    matches!(
        transform,
        Transform::_90 | Transform::_270 | Flipped90 | Flipped270
    )
}

/// A buffer the way round it shows: where in it the top left corner of
/// what shows is, and where the sides lead from there. The transform
/// names what the client did to the picture before it drew it; this is
/// that undone.
pub fn upright(transform: Transform) -> Crop {
    let (corner, across, down) = match transform {
        Transform::Normal => ([0.0, 0.0], [1.0, 0.0], [0.0, 1.0]),
        Transform::_90 => ([1.0, 0.0], [0.0, 1.0], [-1.0, 0.0]),
        Transform::_180 => ([1.0, 1.0], [-1.0, 0.0], [0.0, -1.0]),
        Transform::_270 => ([0.0, 1.0], [0.0, -1.0], [1.0, 0.0]),
        Transform::Flipped => ([1.0, 0.0], [-1.0, 0.0], [0.0, 1.0]),
        Transform::Flipped90 => ([0.0, 0.0], [0.0, 1.0], [1.0, 0.0]),
        Transform::Flipped180 => ([0.0, 1.0], [1.0, 0.0], [0.0, -1.0]),
        Transform::Flipped270 => ([1.0, 1.0], [0.0, -1.0], [-1.0, 0.0]),
    };
    Crop {
        corner,
        across,
        down,
    }
}

/// What undoes a transform: turning the other way, or the same flip.
pub fn undone(transform: Transform) -> Transform {
    match transform {
        Transform::_90 => Transform::_270,
        Transform::_270 => Transform::_90,
        other => other,
    }
}

/// Where a part of a buffer of some size is once the buffer is the way
/// round it shows, both in buffer pixels.
pub fn turned(transform: Transform, size: Size, rect: Rect) -> Rect {
    let Some(Rect { x, y, w, h }) = rect.intersect(Rect::from_parts(Point::default(), size)) else {
        return Rect::default();
    };
    let (right, bottom) = (size.w - x - w, size.h - y - h);
    match transform {
        Transform::Normal => Rect::new(x, y, w, h),
        Transform::_90 => Rect::new(y, right, h, w),
        Transform::_180 => Rect::new(right, bottom, w, h),
        Transform::_270 => Rect::new(bottom, x, h, w),
        Transform::Flipped => Rect::new(right, y, w, h),
        Transform::Flipped90 => Rect::new(y, x, h, w),
        Transform::Flipped180 => Rect::new(x, bottom, w, h),
        Transform::Flipped270 => Rect::new(bottom, right, h, w),
    }
}

/// What cuts an element beyond its own rectangle, in logical pixels:
/// a box with corners round by so much, outside which none of it shows,
/// and one towards whose left and right sides it fades out, over so far
/// in from them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mask {
    pub round: Option<(Rect, f32)>,
    pub fade: Option<(Rect, f32)>,
}

/// The part of a texture that is drawn and which way round: where in
/// the texture the top left corner of what is drawn is, and where the
/// sides that go across and down from there lead, all in fractions of
/// the texture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crop {
    pub corner: [f32; 2],
    pub across: [f32; 2],
    pub down: [f32; 2],
}

impl Crop {
    /// All of the texture, the way it is.
    pub const ALL: Crop = Crop {
        corner: [0.0, 0.0],
        across: [1.0, 0.0],
        down: [0.0, 1.0],
    };

    /// A part of this, as x, y, width and height in fractions of it.
    pub fn part(self, [x, y, w, h]: [f32; 4]) -> Crop {
        let along =
            |index: usize| self.corner[index] + self.across[index] * x + self.down[index] * y;
        Crop {
            corner: [along(0), along(1)],
            across: self.across.map(|side| side * w),
            down: self.down.map(|side| side * h),
        }
    }

    /// As the columns of the matrix that takes a place in what is drawn
    /// to one in the texture.
    pub(super) fn columns(&self) -> [f32; 6] {
        let [across, down, corner] = [self.across, self.down, self.corner];
        [across[0], across[1], down[0], down[1], corner[0], corner[1]]
    }
}

#[derive(Clone)]
pub enum ElementKind {
    Texture {
        texture: Texture,
        /// Ignore the alpha channel (`XRGB` content).
        opaque: bool,
        /// The part of the texture that is drawn.
        crop: Crop,
        /// What its colours mean.
        color: Description,
        /// How red, green and blue are had from it, where it is video.
        yuv: Yuv,
    },
    Solid {
        /// Not premultiplied.
        color: [f32; 4],
        /// Corner radius; half the size makes a circle.
        radius: f32,
        /// How far the edge is smeared, inwards and outwards. With a blur
        /// the shape is a shadow: its sharp outline lies this far inside
        /// the element's rectangle.
        blur: f32,
        /// Above nought, only a band this wide along the outline is
        /// drawn: a border. Below it, all of the rectangle but the shape
        /// is: with a blur, a shadow cast inwards from the edges.
        ring: f32,
        /// A box, in the same place as the element's rectangle, where none
        /// of it is drawn: the window a shadow is cast by, so that what is
        /// translucent about the window does not show the shadow through.
        hole: Option<Rect>,
    },
    /// Whatever has been drawn behind the rectangle so far, blurred:
    /// glass. The radius is in logical pixels, and the corners of the
    /// glass are round by so much. What is behind all of the rectangle is
    /// blurred once, and shows in `parts` of it; none means all of it.
    /// An output keeps the blurred picture from frame to frame
    /// ([`super::glass`]).
    Backdrop {
        radius: f32,
        tint: Tint,
        corner: f32,
        parts: Vec<Rect>,
    },
}

impl Element {
    pub fn solid(key: u64, rect: Rect, color: [f32; 4], radius: f32) -> Self {
        // The colour is the only thing about it that can change.
        let bits = color.map(|channel| u64::from((channel * 255.0) as u8));
        let version = bits
            .iter()
            .fold(radius as u64, |all, bits| (all << 8) | bits);
        Self {
            key,
            version,
            rect,
            opaque: (color[3] >= 1.0 && radius == 0.0).then_some(rect),
            damage: Vec::new(),
            opacity: 1.0,
            clip: None,
            effect: None,
            mask: Mask::default(),
            kind: ElementKind::Solid {
                color,
                radius,
                blur: 0.0,
                ring: 0.0,
                hole: None,
            },
        }
    }

    /// The outline of a rounded rectangle, `width` wide inside it.
    pub fn ring(key: u64, rect: Rect, color: [f32; 4], radius: f32, width: f32) -> Self {
        let mut element = Self::solid(key, rect, color, radius);
        element.version = (element.version << 8) | width as u64;
        element.opaque = None;
        element.kind = ElementKind::Solid {
            color,
            radius,
            blur: 0.0,
            ring: width,
            hole: None,
        };
        element
    }

    /// A shadow cast inwards from the edges of a rectangle, as if it were
    /// sunk: darkest at them, and gone so far in from them.
    pub fn inner_shadow(key: u64, rect: Rect, color: [f32; 4], radius: f32, reach: f32) -> Self {
        let blur = reach / 2.0;
        let mut element = Self::solid(key, rect, color, radius);
        element.version = (element.version << 8) | (reach as u64) << 1 | 1;
        element.opaque = None;
        element.kind = ElementKind::Solid {
            color,
            radius: (radius - blur).max(0.0),
            blur,
            ring: -1.0,
            hole: None,
        };
        element
    }

    /// The shadow of a rounded rectangle. `rect` is the shape casting it;
    /// the element reaches `blur` further out on every side.
    pub fn shadow(key: u64, rect: Rect, color: [f32; 4], radius: f32, blur: i32) -> Self {
        let mut element = Self::solid(key, rect.outset(blur, blur, blur, blur), color, radius);
        element.version = (element.version << 8) | blur as u64;
        element.opaque = None;
        element.kind = ElementKind::Solid {
            color,
            radius,
            blur: blur as f32,
            ring: 0.0,
            hole: None,
        };
        element
    }

    /// A blurred view of everything behind a rectangle, through glass as
    /// light or dark as the theme.
    pub fn backdrop(key: u64, rect: Rect, radius: f32, light: bool) -> Self {
        let tint = if light { Tint::Light } else { Tint::Dark };
        Self::glass(key, rect, radius, tint)
    }

    /// A blurred view of everything behind a rectangle, and nothing more
    /// done to it.
    pub fn blurred(key: u64, rect: Rect, radius: f32) -> Self {
        Self::glass(key, rect, radius, Tint::Clear)
    }

    fn glass(key: u64, rect: Rect, radius: f32, tint: Tint) -> Self {
        Self {
            key,
            version: (radius as u64) << 2 | tint as u64,
            rect,
            opaque: None,
            damage: Vec::new(),
            opacity: 1.0,
            clip: None,
            effect: None,
            mask: Mask::default(),
            kind: ElementKind::Backdrop {
                radius,
                tint,
                corner: 0.0,
                parts: Vec::new(),
            },
        }
    }

    /// The same backdrop showing only in some parts of its rectangle.
    pub fn in_parts(mut self, shown: Vec<Rect>) -> Self {
        if let ElementKind::Backdrop { parts, .. } = &mut self.kind {
            for part in &shown {
                let sides = [part.x, part.y, part.w, part.h];
                let mixed = sides.iter().fold(self.version, |all, side| {
                    all.wrapping_mul(0x100_0000_01b3) ^ *side as u64
                });
                self.version = mixed;
            }
            *parts = shown;
        }
        self
    }

    /// The same backdrop with corners that are round by so much.
    pub fn rounded(mut self, round: f32) -> Self {
        if let ElementKind::Backdrop { corner, .. } = &mut self.kind {
            *corner = round;
            self.version = (self.version << 8) ^ round as u64;
        }
        self
    }

    /// The same shadow, or other solid, with none of it drawn where
    /// `hole` is: what casts a shadow covers it, and where that is
    /// translucent the shadow would darken what shows through it.
    pub fn holed(mut self, rect: Rect) -> Self {
        if let ElementKind::Solid { hole, .. } = &mut self.kind {
            *hole = Some(rect);
            self.opaque = None;
            self.version = mixed(self.version, rect, 0.0);
        }
        self
    }

    /// The same element showing none of itself outside a box whose
    /// corners are round by so much.
    pub fn cut_round(mut self, rect: Rect, corner: f32) -> Self {
        self.mask.round = Some((rect, corner));
        self.opaque = None;
        self.version = mixed(self.version, rect, corner);
        self
    }

    /// The same element fading out towards the left and right sides of
    /// a box, over so far in from them.
    pub fn fading(mut self, rect: Rect, reach: f32) -> Self {
        self.mask.fade = Some((rect, reach));
        self.opaque = None;
        self.version = mixed(self.version, rect, reach);
        self
    }

    /// The area whose content a backdrop depends on: its rectangle and as
    /// far around it as the blur reaches. A change anywhere in there
    /// changes how all of the backdrop looks.
    pub fn backdrop_zone(&self) -> Option<Rect> {
        let ElementKind::Backdrop { radius, .. } = self.kind else {
            return None;
        };
        let reach = backdrop_reach(radius);
        Some(self.rect.outset(reach, reach, reach, reach))
    }

    /// The same element showing only so much of itself, between 0 and 1.
    pub fn faded(mut self, opacity: f32) -> Self {
        self.opacity = opacity.clamp(0.0, 1.0);
        if self.opacity < 1.0 {
            self.opaque = None;
        }
        // Another opacity is another look.
        self.version = (self.version << 8) ^ u64::from((self.opacity * 255.0) as u8);
        self
    }

    /// The same element in the middle of an effect. It looks different
    /// with every moment of that, and covers nothing for sure.
    pub fn with_effect(mut self, effect: Effect) -> Self {
        if let ElementKind::Backdrop { .. } = self.kind {
            // Glass does not move with what is drawn over it: it stays
            // where it is and comes or goes by showing more or less.
            let time = effect.time.clamp(0.0, 1.0);
            let shown = if effect.leaving { 1.0 - time } else { time };
            let opacity = self.opacity;
            return self.faded(opacity * shown);
        }
        self.effect = Some(effect);
        self.opaque = None;
        self.damage.clear();
        let moment = (effect.time.clamp(0.0, 1.0) * 65535.0) as u64;
        self.version = (self.version << 17) ^ (moment << 1) ^ u64::from(effect.leaving);
        self
    }

    /// Everywhere the element may be drawn: as much of its rectangle as
    /// it shows, or as far around that as an effect can take it.
    pub fn reach(&self) -> Rect {
        let Some(effect) = &self.effect else {
            let shown = self.clip.map(|clip| self.rect.intersect(clip));
            return shown.map_or(self.rect, Option::unwrap_or_default);
        };
        let (rect, frame) = (self.rect, effect.frame);
        // Growing is away from the middle of what the effect happens to.
        let (x, y) = (frame.x + frame.w / 2, frame.y + frame.h / 2);
        let growth = f64::from(effect.growth) / 100.0;
        let far = |from: i32, to: i32| (f64::from((to - from).abs()) * growth).ceil() as i32;
        let shift = effect.shift as i32 + 1;
        let across = far(x, rect.x).max(far(x, rect.right())) + shift;
        let down = far(y, rect.y).max(far(y, rect.bottom())) + shift;
        rect.outset(across, down, across, down)
    }

    /// The same picture, its colours meaning something else than what
    /// they do when nothing is said.
    pub fn described(mut self, meaning: Description) -> Self {
        if let ElementKind::Texture { color, .. } = &mut self.kind {
            *color = meaning;
        }
        self
    }

    /// The same picture of video, read another way than video is when
    /// nothing is said.
    pub fn read_as(mut self, way: Yuv) -> Self {
        if let ElementKind::Texture { yuv, .. } = &mut self.kind {
            *yuv = way;
        }
        self
    }

    /// The same element somewhere else.
    pub fn moved(mut self, dx: i32, dy: i32) -> Self {
        self.rect = self.rect.translate(dx, dy);
        self.opaque = self.opaque.map(|opaque| opaque.translate(dx, dy));
        self.clip = self.clip.map(|clip| clip.translate(dx, dy));
        if let Some(effect) = &mut self.effect {
            effect.frame = effect.frame.translate(dx, dy);
        }
        // What cuts it goes along, or an element on an output away from
        // the desktop's corner is cut where it is not.
        let mask = &mut self.mask;
        mask.round = mask
            .round
            .map(|(rect, corner)| (rect.translate(dx, dy), corner));
        mask.fade = mask
            .fade
            .map(|(rect, reach)| (rect.translate(dx, dy), reach));
        for part in &mut self.damage {
            *part = part.translate(dx, dy);
        }
        match &mut self.kind {
            ElementKind::Solid {
                hole: Some(hole), ..
            } => *hole = hole.translate(dx, dy),
            ElementKind::Backdrop { parts, .. } => {
                for part in parts {
                    *part = part.translate(dx, dy);
                }
            }
            _ => {}
        }
        self
    }

    /// The same element where a box it is in is taken to another, `by`
    /// times as large: whatever is round or soft about it shrinks or
    /// grows along, and what it covered it covers no more for sure.
    pub fn mapped(mut self, map: impl Fn(Rect) -> Rect, by: f32) -> Self {
        self.rect = map(self.rect);
        self.opaque = None;
        self.damage.clear();
        self.clip = self.clip.map(&map);
        if let Some(effect) = &mut self.effect {
            effect.frame = map(effect.frame);
        }
        let mask = &mut self.mask;
        mask.round = mask.round.map(|(rect, corner)| (map(rect), corner * by));
        mask.fade = mask.fade.map(|(rect, reach)| (map(rect), reach * by));
        match &mut self.kind {
            ElementKind::Solid {
                radius,
                blur,
                ring,
                hole,
                ..
            } => {
                *radius *= by;
                *blur *= by;
                *ring *= by;
                *hole = hole.map(&map);
            }
            ElementKind::Backdrop {
                radius,
                corner,
                parts,
                ..
            } => {
                *radius *= by;
                *corner *= by;
                for part in parts {
                    *part = map(*part);
                }
            }
            ElementKind::Texture { .. } => {}
        }
        // Smaller, it looks different where it is as well.
        self.version = (self.version << 8) ^ u64::from((by * 255.0) as u8);
        self
    }

    /// A texture drawn into a rectangle. `version` has to change whenever
    /// the texture's content does.
    pub fn image(key: u64, version: u64, rect: Rect, texture: Texture) -> Self {
        Self {
            key,
            version,
            rect,
            opaque: None,
            damage: Vec::new(),
            opacity: 1.0,
            clip: None,
            effect: None,
            mask: Mask::default(),
            kind: ElementKind::Texture {
                texture,
                opaque: false,
                crop: Crop::ALL,
                color: Description::SRGB,
                yuv: Yuv::UNSAID,
            },
        }
    }
}

/// A version mixed with a rectangle and a number, for one more thing
/// about how an element looks.
fn mixed(version: u64, rect: Rect, by: f32) -> u64 {
    let all = [rect.x, rect.y, rect.w, rect.h, by as i32];
    all.iter().fold(version, |all, side| {
        all.wrapping_mul(0x100_0000_01b3) ^ *side as u64
    })
}

/// How far outside its rectangle a backdrop looks, in logical pixels:
/// three standard deviations of the blur, its radius being two. What
/// lies further out weighs too little to be seen.
pub fn backdrop_reach(radius: f32) -> i32 {
    (radius * 1.5).ceil() as i32
}
