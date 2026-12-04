//! The task switcher as it is drawn: a band of glass across the middle
//! of the output, the windows in a row on it, each with the icon of its
//! application below. What marks the selected window stays in the middle
//! of the band, and it is the row that slides under it.
//!
//! Like the gliding of windows this is only in what is drawn: the
//! selection moves at once, and the row is drawn on its way there.

use std::time::Duration;

use super::animation::{ease_out, map_rect};
use super::label::LabelKey;
use super::{PREVIEW_KEYS, Scene, THIN_GLASS_BLUR, UI_KEYS};
use crate::geometry::{Point, Rect, Size};
use crate::render::{Crop, Element, ElementKind};
use crate::state::State;
use crate::wm::WindowId;

/// The band and the words on it; the entries have the keys from
/// [`ENTRY_KEYS`] on, sixteen each.
const BAND_KEY: u64 = UI_KEYS | (1 << 16);
const ENTRY_KEYS: u64 = 1 << 4;
const PART_GLASS: u64 = 1;
const PART_SURFACE: u64 = 2;
const PART_BACKGROUND: u64 = 3;
const PART_TITLE: u64 = 5;
/// Of an entry: what its preview casts, its icon, and its border.
const PART_ICON: u64 = 1;
const PART_BORDER: u64 = 2;

/// The box the preview of the selected window is fitted into, and how
/// far the middle of one entry is from that of the next.
const CARD: Size = Size::new(264, 166);
const PITCH: f64 = 288.0;
/// How large the icon of the selected window is, and how far below its
/// preview.
const ICON: f64 = 48.0;
const ICON_GAP: f64 = 12.0;
/// The room below the icons for the title of the selected window.
const TITLE: f64 = 34.0;
/// Between the entries and the edge of the band, and between the band
/// and the edges of the output at least.
const PADDING: f64 = 20.0;
const MARGIN: i32 = 48;
/// How many entries show on either side of the selected one, where the
/// output is wide enough for them.
const BESIDE: usize = 2;
/// How wide the band is at least, with only a window or two: as for one
/// entry on either side of the selected one, for it to fade out well
/// away from the windows instead of over them.
const LEAST_WIDE: f64 = 3.0 * PITCH + 2.0 * PADDING;
/// How wide the border that marks the entry in the middle is, around
/// its preview; and how much of the glass shows and of the band's own
/// colour over it: little, for the band to be no more than a hint
/// behind the windows.
const BORDER: i32 = 3;
const GLASS_ALPHA: f32 = 0.85;
const BAND_ALPHA: f32 = 0.05;
/// How much shows of the picture the band may have, over the glass.
const BACKGROUND_ALPHA: f32 = 0.45;
/// How round the corners of a preview are, and how far in from its ends
/// all of the band fades out, for it to melt into what is beside it
/// instead of ending there.
const PREVIEW_CORNER: f32 = 6.0;
const FADE: f32 = 160.0;
/// The entries that are not selected are smaller and paler by so much.
const BESIDE_SIZE: f64 = 0.8;
const BESIDE_OPACITY: f64 = 0.7;

/// How long the switcher takes to come, the row to slide from one entry
/// to the next, and the switcher to go, when windows glide as long as is
/// usual.
const OPEN: Duration = Duration::from_millis(220);
const SLIDE: Duration = Duration::from_millis(340);
const CLOSE: Duration = Duration::from_millis(180);
/// It comes growing from this much smaller, and goes growing or
/// shrinking by that much: towards the window that was chosen, or away
/// when none was.
const OPEN_GROWTH: f64 = 0.08;
const CLOSE_GROWTH: f64 = 0.06;

/// Fast at first, then a little past the end and back to it: what makes
/// the row swing into place.
fn overshoot(t: f64) -> f64 {
    let rest = t.clamp(0.0, 1.0) - 1.0;
    1.0 + 2.4 * rest * rest * rest + 1.4 * rest * rest
}

/// The middle part of a picture with the proportions of a box, for the
/// picture to cover all of the box without being stretched.
fn covering(picture: Size, area: Size) -> Crop {
    let (pw, ph) = (picture.w.max(1) as f32, picture.h.max(1) as f32);
    let (aw, ah) = (area.w.max(1) as f32, area.h.max(1) as f32);
    let (w, h) = match pw / ph > aw / ah {
        true => ((aw / ah) / (pw / ph), 1.0),
        false => (1.0, (pw / ph) / (aw / ah)),
    };
    Crop::ALL.part([(1.0 - w) / 2.0, (1.0 - h) / 2.0, w, h])
}

/// An entry of the switcher as one frame has it.
struct Card {
    window: WindowId,
    icon: u64,
    /// The box its preview is fitted into, and the one of its icon.
    preview: Rect,
    picture: Rect,
    /// How near it is to being the selected one, from 0 to 1.
    near: f64,
}

/// Where everything of the switcher is in one frame.
struct Layout {
    band: Rect,
    /// The middle of the line the title is written on.
    title: Point,
    cards: Vec<Card>,
}

impl State {
    /// Which entry is in the middle of the row in the frame being drawn:
    /// a number between two of them while the row slides.
    pub(crate) fn switcher_position(&self) -> f64 {
        let Some(switcher) = &self.seat.switcher else {
            return 0.0;
        };
        let target = switcher.index as f64;
        let time = self.along(switcher.moved, SLIDE);
        switcher.from + (target - switcher.from) * overshoot(time)
    }

    /// Whether the switcher is coming, going or sliding by the frame
    /// being drawn.
    pub(super) fn switcher_moving(&self) -> bool {
        self.seat.switcher.as_ref().is_some_and(|switcher| {
            switcher.closed.is_some()
                || self.along(switcher.opened, OPEN) < 1.0
                || self.along(switcher.moved, SLIDE) < 1.0
        })
    }

    /// Forgets a switcher that has gone by the frame being drawn.
    pub(super) fn settle_switcher(&mut self) {
        let closed = self.seat.switcher.as_ref().and_then(|s| s.closed);
        if closed.is_some_and(|(since, _)| self.along(since, CLOSE) >= 1.0) {
            self.seat.switcher = None;
        }
    }

    /// The switcher with a given entry in the middle of the row, all of
    /// it so many times its size about the middle of the output.
    fn switcher_layout(&self, position: f64, grow: f64) -> Option<Layout> {
        let switcher = self.seat.switcher.as_ref()?;
        // On the output whose windows it steps through.
        let output = self.wm.current().rect;
        let middle = (
            f64::from(output.x) + f64::from(output.w) / 2.0,
            f64::from(output.y) + f64::from(output.h) / 2.0,
        );
        // A rectangle by its size and by how far its middle is from that
        // of the output.
        let place = |dx: f64, dy: f64, w: f64, h: f64| {
            let x = middle.0 + (dx - w / 2.0) * grow;
            let y = middle.1 + (dy - h / 2.0) * grow;
            let (right, bottom) = (x + w * grow, y + h * grow);
            let (x, y) = (x.round() as i32, y.round() as i32);
            Rect::new(x, y, right.round() as i32 - x, bottom.round() as i32 - y)
        };
        let card = (f64::from(CARD.w), f64::from(CARD.h));
        // Top to bottom: the previews, the icons, the title.
        let entry = card.1 + ICON_GAP + ICON;
        let top = -(entry + TITLE) / 2.0;
        let beside = switcher.entries.len().saturating_sub(1).min(BESIDE);
        let wide = (2 * beside + 1) as f64 * PITCH + 2.0 * PADDING;
        let wide = wide.max(LEAST_WIDE);
        let wide = wide.min(f64::from(output.w - 2 * MARGIN));
        let band = place(0.0, 0.0, wide, entry + TITLE + 2.0 * PADDING);
        let title = place(0.0, top + entry + TITLE / 2.0 + 4.0, 0.0, 0.0).origin();
        let cards = switcher.entries.iter().enumerate().map(|(index, entry)| {
            let away = index as f64 - position;
            let near = (1.0 - away.abs()).clamp(0.0, 1.0);
            let size = BESIDE_SIZE + (1.0 - BESIDE_SIZE) * near;
            let (dx, dy) = (away * PITCH, top + card.1 / 2.0);
            // The icon keeps its distance from a preview that is smaller.
            let below = (card.1 / 2.0 + ICON_GAP + ICON / 2.0) * size;
            Card {
                window: entry.window,
                icon: entry.icon,
                preview: place(dx, dy, card.0 * size, card.1 * size),
                picture: place(dx, dy + below, ICON * size, ICON * size),
                near,
            }
        });
        Some(Layout {
            band,
            title,
            cards: cards.collect(),
        })
    }

    /// The entries of the task switcher while it is open: each window
    /// with the box its preview is in once the row has come to rest,
    /// left to right in the order of the row.
    pub fn switcher_entries(&self) -> Vec<(WindowId, Rect)> {
        let switcher = self.seat.switcher.as_ref();
        let Some(switcher) = switcher.filter(|switcher| switcher.closed.is_none()) else {
            return Vec::new();
        };
        let laid = self.switcher_layout(switcher.index as f64, 1.0);
        let cards = laid.into_iter().flat_map(|laid| laid.cards);
        cards.map(|card| (card.window, card.preview)).collect()
    }

    /// The title of the selected window, as the label it is drawn with.
    pub(super) fn switcher_title(&self) -> Option<LabelKey> {
        let switcher = self.seat.switcher.as_ref()?;
        let entry = switcher.entries.get(switcher.index)?;
        let data = &self.toplevels[self.windows.get(&entry.window)?];
        // Windows without a title are known by the name of their program.
        let text = match data.title.is_empty() {
            true => data.app_id.as_str(),
            false => data.title.as_str(),
        };
        let color = self.theme.text.0;
        Some(LabelKey::new(text, color, CARD.w))
    }

    /// The pictures the switcher shows, by their numbers.
    pub(super) fn switcher_icons(&self) -> Vec<u64> {
        let entries = self.seat.switcher.iter().flat_map(|s| &s.entries);
        let icons = entries.map(|entry| entry.icon);
        icons.filter(|&icon| icon != 0).collect()
    }

    /// Where a window's content is, and the box its preview takes in
    /// another: as large as fits without changing the proportions,
    /// centred.
    fn fit_preview(&self, window: WindowId, area: Rect) -> Option<(Rect, Rect)> {
        let window = self.wm.get(window)?;
        let (content, _) = self.content_rects(window, window.rect)?;
        if content.is_empty() || area.is_empty() {
            return None;
        }
        let scale = f64::min(
            f64::from(area.w) / f64::from(content.w),
            f64::from(area.h) / f64::from(content.h),
        );
        let (w, h) = (
            (f64::from(content.w) * scale) as i32,
            (f64::from(content.h) * scale) as i32,
        );
        let fitted = Rect::new(area.x + (area.w - w) / 2, area.y + (area.h - h) / 2, w, h);
        Some((content, fitted))
    }

    /// A small copy of a window's content with round corners, fitted
    /// into a box, over the shadow it casts; the box it is in, if it is
    /// drawn. Only so much of it shows, and none of it outside `clip`,
    /// towards whose sides it fades out.
    fn push_preview(
        &self,
        card: &Card,
        key: u64,
        opacity: f32,
        clip: Rect,
        out: &mut Scene,
    ) -> Option<Rect> {
        let (content, fitted) = self.fit_preview(card.window, card.preview)?;
        let data = &self.toplevels[self.windows.get(&card.window)?];
        let origin = self.xdg_surface_origin(&data.xdg)?;
        let shadow = [0.0, 0.0, 0.0, 0.45];
        let cast = Element::shadow(key, fitted.translate(0, 6), shadow, PREVIEW_CORNER, 16);
        let mut cast = cast.fading(clip, FADE);
        cast.clip = Some(clip);
        out.push((cast.faded(opacity), None));
        let first = out.len();
        self.push_tree(&data.surface, origin, out);
        Self::drop_glass(out, first);
        let parts: Vec<_> = out.drain(first..).collect();
        out.extend(parts.into_iter().map(|(mut element, _)| {
            element.key |= PREVIEW_KEYS;
            element.rect = map_rect(element.rect, content, fitted);
            // What it covered where the window is, it does not cover
            // here: everything behind the switcher still shows.
            element.opaque = None;
            element.damage.clear();
            element.clip = Some(clip);
            let element = element.cut_round(fitted, PREVIEW_CORNER).fading(clip, FADE);
            // Being previewed is not being shown: no frame callbacks.
            (element.faded(opacity), None)
        }));
        Some(fitted)
    }

    /// The switcher, over the windows and under what clients put in
    /// front of them.
    pub(super) fn push_switcher(&self, out: &mut Scene) {
        let Some(switcher) = &self.seat.switcher else {
            return;
        };
        let came = ease_out(self.along(switcher.opened, OPEN));
        let (shown, grow) = match switcher.closed {
            None => (came, 1.0 - OPEN_GROWTH * (1.0 - came)),
            Some((since, chosen)) => {
                let gone = ease_out(self.along(since, CLOSE));
                let growth = if chosen { CLOSE_GROWTH } else { -CLOSE_GROWTH };
                (came * (1.0 - gone), 1.0 + growth * gone)
            }
        };
        let position = self.switcher_position();
        let Some(laid) = self.switcher_layout(position, grow) else {
            return;
        };
        let shown = shown as f32;
        // How far the row has come to rest on the selected entry.
        let rested = self.along(switcher.moved, SLIDE) as f32;
        let theme = &self.theme;
        // It fades out at its ends, so the band needs neither round
        // corners nor a shadow.
        let glass = Element::backdrop(
            BAND_KEY | PART_GLASS,
            laid.band,
            THIN_GLASS_BLUR,
            !theme.dark,
        );
        let surface = theme.surface.alpha(BAND_ALPHA);
        let surface = Element::solid(BAND_KEY | PART_SURFACE, laid.band, surface, 0.0);
        let mut parts = vec![(glass, GLASS_ALPHA)];
        if let Some(texture) = self.pictures.background() {
            let key = BAND_KEY | PART_BACKGROUND;
            // What part of it shows depends on how large the band is.
            let size = laid.band.size();
            let version = (size.w as u64) << 32 | size.h as u64;
            let mut picture = Element::image(key, version, laid.band, texture.clone());
            if let ElementKind::Texture { crop, .. } = &mut picture.kind {
                *crop = covering(texture.size(), size);
            }
            parts.push((picture, BACKGROUND_ALPHA));
        }
        parts.push((surface, 1.0));
        for (part, opacity) in parts {
            out.push((part.fading(laid.band, FADE).faded(shown * opacity), None));
        }
        // The border is of the accent, made paler.
        let pale = theme.accent.pale().alpha(0.9);
        for (index, card) in laid.cards.iter().enumerate() {
            if card.preview.intersect(laid.band).is_none() {
                continue;
            }
            let key = BAND_KEY | ((index as u64 + 1) * ENTRY_KEYS);
            let opacity = BESIDE_OPACITY + (1.0 - BESIDE_OPACITY) * card.near;
            let opacity = shown * opacity as f32;
            // The entry in the middle has a border around its preview,
            // which comes as it gets there.
            let fitted = self.push_preview(card, key, opacity, laid.band, out);
            let middle = (2.0 * card.near - 1.0).max(0.0) as f32;
            if let Some(fitted) = fitted
                && middle > 0.0
            {
                let around = fitted.outset(BORDER, BORDER, BORDER, BORDER);
                let corner = PREVIEW_CORNER + BORDER as f32;
                let border = Element::ring(key | PART_BORDER, around, pale, corner, BORDER as f32);
                out.push((border.fading(laid.band, FADE).faded(shown * middle), None));
            }
            let mut icon = match self.pictures.get(card.icon) {
                Some(texture) => {
                    Element::image(key | PART_ICON, card.icon, card.picture, texture.clone())
                }
                // A window of no application that is known has a plain
                // tile where the icon would be.
                None => {
                    let tile = theme.text_faint.alpha(0.35);
                    let round = card.picture.w as f32 / 4.0;
                    Element::solid(key | PART_ICON, card.picture, tile, round)
                }
            };
            icon.clip = Some(laid.band);
            out.push((icon.fading(laid.band, FADE).faded(opacity), None));
        }
        // The title comes with the window it is of.
        if let Some(title) = self.switcher_title()
            && let Some(label) = self.label(&title)
        {
            let origin = laid.title.offset(-label.size.w / 2, -label.size.h / 2);
            let rect = Rect::from_parts(origin, label.size);
            let words =
                Element::image(BAND_KEY | PART_TITLE, label.id, rect, label.texture.clone());
            out.push((words.faded(shown * (0.2 + 0.8 * rested)), None));
        }
    }
}
