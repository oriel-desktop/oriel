//! The words of what the compositor draws itself, such as the menu of a
//! window. They are written here in English, and the interface, which
//! knows the user's language, may tell the compositor what each is in
//! that language, on its own socket ([`crate::ipc`]). What it has not
//! told stays in English.

use std::collections::HashMap;

use crate::state::State;

impl State {
    /// What English words are in the language the interface told, or
    /// as they are where it has not told.
    pub fn say<'a>(&'a self, english: &'a str) -> &'a str {
        self.words.get(english).map_or(english, String::as_str)
    }

    /// From now on the words are these, each by its English: those that
    /// are not among them are said in English again.
    pub fn set_words(&mut self, words: HashMap<String, String>) {
        tracing::debug!(count = words.len(), "told the words to say");
        self.words = words;
    }
}
