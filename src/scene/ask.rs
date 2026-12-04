//! The question what to do about a window whose program does not answer:
//! go on waiting for it, or close it by force. It shows over the middle
//! of that window while the window has the focus, and is the
//! compositor's own drawing: glass, labels and two boxes to press.
//!
//! Which window that is, and what either answer does, is in
//! [`crate::protocol::ping`].

use super::label::LabelKey;
use super::{GLASS_BLUR, Scene, UI_KEYS};
use crate::geometry::{Point, Rect, Size};
use crate::render::Element;
use crate::scene::tooltip::Tip;
use crate::state::State;

const KEYS: u64 = UI_KEYS | (1 << 27);
/// How wide the question is, and the room around what it says.
const WIDTH: i32 = 380;
const PADDING: i32 = 16;
const GAP: i32 = 8;
/// The room around what an answer says, and between the answers.
const BUTTON_PADDING: Size = Size::new(16, 4);
const BUTTON_CORNER: f32 = 4.0;
const TEXT_SIZE: u32 = 14;
/// The title of the window it is about is cut to this many characters.
const TITLE_LIMIT: usize = 28;
/// How much of the theme's surface is laid on the glass.
const TINT: f32 = 0.45;
const SHADOW: [f32; 4] = [0.0, 0.0, 0.0, 0.5];

/// What can be answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Go on waiting for the program.
    Wait,
    /// End the program.
    Kill,
}

impl Choice {
    const ALL: [Choice; 2] = [Choice::Wait, Choice::Kill];

    fn label(self) -> &'static str {
        match self {
            Choice::Wait => "Wait",
            Choice::Kill => "Force Quit",
        }
    }

    fn tip(self) -> &'static str {
        match self {
            Choice::Wait => "Leave it for now and ask again later",
            Choice::Kill => "End this program",
        }
    }
}

/// Where everything of the question is.
struct Layout {
    all: Rect,
    title: Point,
    body: Point,
    /// Each answer with the box to press for it.
    buttons: [(Choice, Rect); 2],
}

impl State {
    /// What the question says: about which window, and what the choice
    /// is. `None` while there is no window to ask about.
    fn ask_words(&self) -> Option<(LabelKey, LabelKey)> {
        let window = self.hung_window()?;
        let data = &self.toplevels[self.windows.get(&window)?];
        // A window without a title goes by the name of its program.
        let name = [
            data.title.as_str(),
            data.app_id.as_str(),
            self.say("This window"),
        ];
        let name = name.into_iter().find(|name| !name.is_empty())?;
        let mut short: String = name.chars().take(TITLE_LIMIT).collect();
        if name.chars().nth(TITLE_LIMIT).is_some() {
            short.push('…');
        }
        let theme = &self.theme;
        let room = WIDTH - 2 * PADDING;
        let title = self.say("“%1” is not responding").replace("%1", &short);
        let title = LabelKey::new(title, theme.text.0, room);
        let body = self.say(
            "You can wait a little longer, or force it to quit. What it has not saved is then lost.",
        );
        let body = LabelKey::new(body, theme.text_dim.0, room);
        Some((
            title.size(TEXT_SIZE).weight(700),
            body.size(TEXT_SIZE).wrapped(),
        ))
    }

    fn ask_button(&self, choice: Choice) -> LabelKey {
        let color = match choice {
            Choice::Wait => self.theme.text.0,
            Choice::Kill => [0xff; 3],
        };
        LabelKey::new(self.say(choice.label()), color, 0).size(TEXT_SIZE)
    }

    /// How large a label is. One that was not drawn yet, as none is
    /// without a renderer, is taken to be a line of so many characters.
    fn ask_size(&self, key: &LabelKey) -> Size {
        let drawn = self.label(key).map(|label| label.size);
        let line = (key.size as f32 * 1.4).round() as i32;
        let guessed = key.text.chars().count() as i32 * key.size as i32;
        let guessed = match key.max_width > 0 {
            true => guessed.min(key.max_width),
            false => guessed,
        };
        drawn.unwrap_or(Size::new(guessed, line))
    }

    /// Where the question is: in the middle of the window it is about,
    /// as far as that is on the output the window is on.
    fn ask_layout(&self) -> Option<Layout> {
        let (title, body) = self.ask_words()?;
        let window = self.wm.get(self.hung_window()?)?.rect;
        let (title, body) = (self.ask_size(&title), self.ask_size(&body));
        let sizes = Choice::ALL.map(|choice| {
            let words = self.ask_size(&self.ask_button(choice));
            Size::new(
                words.w + 2 * BUTTON_PADDING.w,
                words.h + 2 * BUTTON_PADDING.h,
            )
        });
        let row = sizes.iter().map(|size| size.h).max().unwrap_or(0);
        let height = PADDING + title.h + GAP + body.h + 2 * GAP + row + PADDING;
        let middle = Point::new(window.x + window.w / 2, window.y + window.h / 2);
        let output = self.output_at(middle).rect();
        let (width, height) = (WIDTH.min(output.w), height.min(output.h));
        let x = window.x + (window.w - width) / 2;
        let y = window.y + (window.h - height) / 2;
        let right = (output.right() - width).max(output.x);
        let bottom = (output.bottom() - height).max(output.y);
        let all = Rect::new(
            x.clamp(output.x, right),
            y.clamp(output.y, bottom),
            width,
            height,
        );
        // The answers are in a row at the bottom right, the last of them
        // against the edge.
        let mut edge = all.right() - PADDING;
        let mut place = |size: Size| {
            edge -= size.w;
            let rect = Rect::new(edge, all.bottom() - PADDING - row, size.w, row);
            edge -= GAP;
            rect
        };
        let kill = place(sizes[1]);
        let wait = place(sizes[0]);
        let inside = Point::new(all.x + PADDING, all.y + PADDING);
        Some(Layout {
            all,
            title: inside,
            body: inside.offset(0, title.h + GAP),
            buttons: [(Choice::Wait, wait), (Choice::Kill, kill)],
        })
    }

    /// What of the question is at a point: `None` when it is not there,
    /// an answer when the point is on one.
    pub fn ask_at(&self, point: Point) -> Option<Option<Choice>> {
        let layout = self.ask_layout()?;
        if !layout.all.contains(point.x, point.y) {
            return None;
        }
        let on = |(_, rect): &&(Choice, Rect)| rect.contains(point.x, point.y);
        Some(layout.buttons.iter().find(on).map(|&(choice, _)| choice))
    }

    /// What there is to say about an answer the pointer is over.
    pub fn ask_tip(&self, choice: Choice) -> Option<Tip> {
        let layout = self.ask_layout()?;
        let (_, anchor) = layout.buttons.into_iter().find(|(c, _)| *c == choice)?;
        Some(Tip {
            // Told apart from the tooltips of windows, which are small
            // numbers.
            key: KEYS | choice as u64,
            text: self.say(choice.tip()).to_string(),
            anchor,
        })
    }

    /// Does what was answered.
    pub fn answer(&mut self, choice: Choice) {
        match choice {
            Choice::Wait => self.wait_for_hung(),
            Choice::Kill => self.kill_hung(),
        }
    }

    /// The question, over the windows.
    pub(super) fn push_ask(&self, out: &mut Scene) {
        let (Some(layout), Some((title, body))) = (self.ask_layout(), self.ask_words()) else {
            return;
        };
        let theme = &self.theme;
        let all = layout.all;
        let mut parts = vec![
            Element::shadow(KEYS, all, SHADOW, 0.0, 24),
            Element::backdrop(KEYS | 1, all, GLASS_BLUR, !theme.dark),
            Element::solid(KEYS | 2, all, theme.surface.alpha(TINT), 0.0),
        ];
        let mut words = |key: u64, label: &LabelKey, origin: Point| {
            if let Some(label) = self.label(label) {
                let rect = Rect::from_parts(origin, label.size);
                parts.push(Element::image(key, label.id, rect, label.texture.clone()));
            }
        };
        words(KEYS | 3, &title, layout.title);
        words(KEYS | 4, &body, layout.body);
        // An answer the pointer is on stands out, unless a menu has the
        // pointer to itself.
        let pointer = self.seat.pointer_point();
        for (index, (choice, rect)) in layout.buttons.into_iter().enumerate() {
            let over = self.menu.is_none() && rect.contains(pointer.x, pointer.y);
            let color = match (choice, over) {
                (Choice::Wait, false) => theme.overlay().alpha(0.10),
                (Choice::Wait, true) => theme.overlay().alpha(0.25),
                (Choice::Kill, false) => theme.danger.alpha(0.70),
                (Choice::Kill, true) => theme.danger.alpha(1.0),
            };
            let key = KEYS | (8 + 2 * index as u64);
            parts.push(Element::solid(key, rect, color, BUTTON_CORNER));
            let label = self.ask_button(choice);
            let size = self.ask_size(&label);
            let origin = Point::new(
                rect.x + (rect.w - size.w) / 2,
                rect.y + (rect.h - size.h) / 2,
            );
            if let Some(label) = self.label(&label) {
                let rect = Rect::from_parts(origin, label.size);
                parts.push(Element::image(
                    key | 1,
                    label.id,
                    rect,
                    label.texture.clone(),
                ));
            }
        }
        out.extend(parts.into_iter().map(|part| (part, None)));
    }
}
