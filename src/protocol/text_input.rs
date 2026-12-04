//! `text-input-v3`: text that does not come from keys one at a time, but
//! from an input method that composes it.
//!
//! This is the side of it that faces applications. A text input is where
//! an application says "the user is in a text field here": it enables it,
//! describes the field, and from then on is sent text to insert, text
//! being composed to show, and text to delete. Where that text comes from
//! is not part of this protocol: it is an input method, which is told of
//! the field and changes it through [`super::input_method`]. The ways in
//! are [`State::text_input`] to see the field and [`State::edit_text`] to
//! change it.
//!
//! Text inputs follow the keyboard focus. What an application said about a
//! field is forgotten when the focus leaves it.

use protocols::text_input_v3::zwp_text_input_v3::{ChangeCause, ContentHint, ContentPurpose};
use protocols::text_input_v3::{
    ZwpTextInputManagerV3, ZwpTextInputV3, zwp_text_input_manager_v3, zwp_text_input_v3,
};
use protocols::wayland::{WlSeat, WlSurface};
use wire::Bind;

use crate::geometry::Rect;
use crate::state::State;

/// The protocol allows this many bytes of surrounding text.
const SURROUNDING_LIMIT: usize = 4000;

/// The text around the cursor, as much of it as the application sent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Surrounding {
    pub text: String,
    /// Where in the text the cursor is, in bytes.
    pub cursor: usize,
    /// Where the selection starts that ends at the cursor; the same place
    /// when nothing is selected.
    pub anchor: usize,
}

/// What an application said about the text field the user is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// `None` when the application does not tell.
    pub surrounding: Option<Surrounding>,
    /// Who last changed the text.
    pub cause: ChangeCause,
    pub hint: ContentHint,
    pub purpose: ContentPurpose,
    /// Where the cursor is drawn, relative to the surface; `None` when the
    /// application does not tell.
    pub cursor: Option<Rect>,
}

impl Default for Field {
    fn default() -> Self {
        Self {
            surrounding: None,
            cause: ChangeCause::InputMethod,
            hint: ContentHint::default(),
            purpose: ContentPurpose::Normal,
            cursor: None,
        }
    }
}

/// What was asked for since the last commit.
#[derive(Default)]
struct Pending {
    /// Enabling or disabling, whichever came last.
    enable: Option<bool>,
    surrounding: Option<Surrounding>,
    cause: Option<ChangeCause>,
    content: Option<(ContentHint, ContentPurpose)>,
    cursor: Option<Rect>,
}

#[derive(Default)]
pub struct TextInput {
    pending: Pending,
    /// The field, while the text input is enabled.
    field: Option<Field>,
    /// How many times the application has committed. Text sent to it
    /// names the count it was meant for, so that the application can tell
    /// what it had said by then.
    commits: u32,
    /// The surface with the keyboard focus, while that is one of the
    /// application's.
    entered: Option<WlSurface>,
}

/// What an input method does to the text of a field, all at once. The
/// application applies it in this order: what was being composed goes,
/// text around the cursor is deleted, text is inserted, and new text
/// being composed is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edit {
    /// How many bytes to delete before and after the cursor.
    pub delete: Option<(u32, u32)>,
    /// Text to insert for good.
    pub commit: Option<String>,
    /// Text being composed, and where in it the cursor is shown, from and
    /// to, in bytes; a negative place hides the cursor. Without it,
    /// nothing is being composed any more.
    pub preedit: Option<(String, i32, i32)>,
}

/// The nearest place at or before `at` where a character starts.
fn boundary(text: &str, at: i32) -> usize {
    let mut at = (at.max(0) as usize).min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

impl Bind<ZwpTextInputManagerV3> for State {}

impl State {
    fn text_inputs_of(&self, surface: &WlSurface) -> Vec<ZwpTextInputV3> {
        let client = surface.client().id();
        let owned = |input: &ZwpTextInputV3| input.client().id() == client && input.is_alive();
        let mut inputs = self.text_inputs.handles();
        inputs.retain(owned);
        inputs
    }

    /// The keyboard focus is on this surface now.
    pub fn text_input_enter(&mut self, surface: &WlSurface) {
        for input in self.text_inputs_of(surface) {
            input.enter(surface);
            self.text_inputs[&input].entered = Some(surface.clone());
        }
    }

    /// The keyboard focus has left this surface. Whatever was said about a
    /// text field there no longer holds.
    pub fn text_input_leave(&mut self, surface: &WlSurface) {
        for input in self.text_inputs_of(surface) {
            let data = &mut self.text_inputs[&input];
            if data.entered.take().is_some() {
                input.leave(surface);
            }
            data.field = None;
            data.pending = Pending::default();
        }
    }

    /// The text input the user is typing into: the enabled one of the
    /// application that has the keyboard.
    fn active_text_input(&self) -> Option<ZwpTextInputV3> {
        let focus = self.seat.keyboard_focus.as_ref()?;
        let active = |input: &ZwpTextInputV3| {
            let data = &self.text_inputs[input];
            data.field.is_some() && data.entered.as_ref() == Some(focus)
        };
        self.text_inputs_of(focus).into_iter().find(active)
    }

    /// The text input the field the user is in is on.
    pub fn text_input_object(&self) -> Option<ZwpTextInputV3> {
        self.active_text_input()
    }

    /// The text field the user is in, if an application has said that
    /// there is one, with the surface it is on.
    pub fn text_input(&self) -> Option<(&Field, &WlSurface)> {
        let data = self.text_inputs.get(&self.active_text_input()?)?;
        Some((data.field.as_ref()?, data.entered.as_ref()?))
    }

    /// Changes the text of the field the user is in. Returns whether
    /// there was a field to change.
    pub fn edit_text(&mut self, edit: &Edit) -> bool {
        let Some(input) = self.active_text_input() else {
            return false;
        };
        if let Some((text, begin, end)) = &edit.preedit {
            let text = Some(text.as_str()).filter(|text| !text.is_empty());
            input.preedit_string(text, *begin, *end);
        }
        if let Some(text) = &edit.commit {
            input.commit_string(Some(text));
        }
        if let Some((before, after)) = edit.delete {
            input.delete_surrounding_text(before, after);
        }
        input.done(self.text_inputs[&input].commits);
        true
    }
}

impl zwp_text_input_manager_v3::Requests for State {
    fn get_text_input(
        &mut self,
        _: &ZwpTextInputManagerV3,
        id: ZwpTextInputV3,
        _seat: WlSeat,
    ) -> wire::Result {
        let mut data = TextInput::default();
        // An application that already has the keyboard learns of it now.
        let focus = self.seat.keyboard_focus.as_ref();
        if let Some(focus) = focus.filter(|focus| focus.client().id() == id.client().id()) {
            id.enter(focus);
            data.entered = Some(focus.clone());
        }
        self.text_inputs.insert(&id, data);
        Ok(())
    }
}

impl zwp_text_input_v3::Requests for State {
    fn enable(&mut self, this: &ZwpTextInputV3) -> wire::Result {
        // Everything said before is void.
        self.text_inputs[this].pending = Pending {
            enable: Some(true),
            ..Pending::default()
        };
        Ok(())
    }

    fn disable(&mut self, this: &ZwpTextInputV3) -> wire::Result {
        self.text_inputs[this].pending.enable = Some(false);
        Ok(())
    }

    fn set_surrounding_text(
        &mut self,
        this: &ZwpTextInputV3,
        text: &str,
        cursor: i32,
        anchor: i32,
    ) -> wire::Result {
        // More than the protocol allows, or a place inside a character,
        // is a mistake of the application's that is put right, not punished.
        let text = &text[..boundary(text, SURROUNDING_LIMIT as i32)];
        self.text_inputs[this].pending.surrounding = Some(Surrounding {
            text: text.to_string(),
            cursor: boundary(text, cursor),
            anchor: boundary(text, anchor),
        });
        Ok(())
    }

    fn set_text_change_cause(&mut self, this: &ZwpTextInputV3, cause: ChangeCause) -> wire::Result {
        self.text_inputs[this].pending.cause = Some(cause);
        Ok(())
    }

    fn set_content_type(
        &mut self,
        this: &ZwpTextInputV3,
        hint: ContentHint,
        purpose: ContentPurpose,
    ) -> wire::Result {
        self.text_inputs[this].pending.content = Some((hint, purpose));
        Ok(())
    }

    fn set_cursor_rectangle(
        &mut self,
        this: &ZwpTextInputV3,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> wire::Result {
        self.text_inputs[this].pending.cursor = Some(Rect::new(x, y, width, height));
        Ok(())
    }

    fn commit(&mut self, this: &ZwpTextInputV3) -> wire::Result {
        let data = &mut self.text_inputs[this];
        // Counted whether or not it changes anything.
        data.commits = data.commits.wrapping_add(1);
        let pending = std::mem::take(&mut data.pending);
        if data.entered.is_none() {
            // Without the focus there is no field to speak of.
            return Ok(());
        }
        match pending.enable {
            Some(true) => data.field = Some(Field::default()),
            Some(false) => data.field = None,
            None => {}
        }
        if let Some(field) = &mut data.field {
            if pending.surrounding.is_some() {
                field.surrounding = pending.surrounding;
            }
            if let Some((hint, purpose)) = pending.content {
                (field.hint, field.purpose) = (hint, purpose);
            }
            if pending.cursor.is_some() {
                field.cursor = pending.cursor;
            }
            // Said anew with every change, or else the input method's.
            field.cause = pending.cause.unwrap_or(ChangeCause::InputMethod);
        }
        self.sync_input_method();
        Ok(())
    }

    // Version 2, which is not announced.

    fn set_available_actions(&mut self, _: &ZwpTextInputV3, _actions: &[u8]) -> wire::Result {
        Ok(())
    }

    fn show_input_panel(&mut self, _: &ZwpTextInputV3) -> wire::Result {
        Ok(())
    }

    fn hide_input_panel(&mut self, _: &ZwpTextInputV3) -> wire::Result {
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwpTextInputV3) {
        self.text_inputs.remove(this);
        self.sync_input_method();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_in_text_fall_where_characters_start() {
        assert_eq!(boundary("héllo", 0), 0);
        assert_eq!(boundary("héllo", 2), 1);
        assert_eq!(boundary("héllo", 3), 3);
        assert_eq!(boundary("héllo", 99), 6);
        assert_eq!(boundary("héllo", -5), 0);
        assert_eq!(boundary("中文", 4), 3);
    }
}
