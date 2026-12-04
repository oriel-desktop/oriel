//! `xdg-activation`: a program hands the focus on to a window of another,
//! as a terminal does to the browser that opens a link pressed on in it.
//! The one that has the user's attention asks for a token and passes it
//! on, in whichever way; the other shows it along with the window it
//! wants focused.
//!
//! A token gives the focus if the client that asked for it had the
//! keyboard or the pointer at that moment, and only once, and not for
//! long. Any other is made up all the same, as one has to be, and gives
//! nothing: a program in the background cannot bring a window to the
//! front. Those that listen on the compositor's own socket are told
//! that its window wants the user's attention, for the bar to show it;
//! so it is not lost when the program that was handed a token does not
//! pass it on to the window, as Nautilus does not when it shows a file
//! in a window it has already.

use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::time::{Duration, Instant};

use protocols::wayland::{WlSeat, WlSurface};
use protocols::xdg_activation_v1::{
    XdgActivationTokenV1, XdgActivationV1, xdg_activation_token_v1, xdg_activation_v1,
};
use serde_json::json;
use wire::{Bind, ObjectMap};

use crate::state::State;

/// The tokens that are remembered at a time; the oldest go first.
const KEPT: usize = 32;
/// How long a token gives the focus.
const VALID: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Activation {
    /// Each request for a token with whether it was answered.
    requests: ObjectMap<XdgActivationTokenV1, bool>,
    /// The tokens that give the focus, each with when it was made.
    tokens: VecDeque<(String, Instant)>,
}

impl Bind<XdgActivationV1> for State {}

impl xdg_activation_v1::Requests for State {
    fn get_activation_token(
        &mut self,
        _: &XdgActivationV1,
        id: XdgActivationTokenV1,
    ) -> wire::Result {
        self.activation.requests.insert(&id, false);
        Ok(())
    }

    fn activate(&mut self, _: &XdgActivationV1, token: &str, surface: WlSurface) -> wire::Result {
        let tokens = &mut self.activation.tokens;
        let known = tokens.iter().position(|(known, _)| known == token);
        let made = known.and_then(|index| tokens.remove(index));
        let root = self.root_surface(&surface);
        let of_root = self.toplevels.values().find(|data| data.surface == root);
        let Some(window) = of_root.and_then(|data| data.window) else {
            return Ok(());
        };
        if made.is_some_and(|(_, made)| made.elapsed() < VALID) {
            self.focus_window(window);
        } else if self.active_window != Some(window) {
            self.ipc.tell("attention", json!({ "window": window.0 }));
        }
        Ok(())
    }
}

impl xdg_activation_token_v1::Requests for State {
    // What the client says of how it came to ask is not looked at: who
    // has the keyboard and the pointer is known here without it.
    fn set_serial(
        &mut self,
        _: &XdgActivationTokenV1,
        _serial: u32,
        _seat: WlSeat,
    ) -> wire::Result {
        Ok(())
    }

    fn set_app_id(&mut self, _: &XdgActivationTokenV1, _app_id: &str) -> wire::Result {
        Ok(())
    }

    fn set_surface(&mut self, _: &XdgActivationTokenV1, _surface: WlSurface) -> wire::Result {
        Ok(())
    }

    fn commit(&mut self, this: &XdgActivationTokenV1) -> wire::Result {
        if std::mem::replace(&mut self.activation.requests[this], true) {
            let error = xdg_activation_token_v1::Error::AlreadyUsed;
            return Err(this.error(error, "the token was asked for before"));
        }
        // Not to be guessed: each of these hashes with a key of its own,
        // which starts out random.
        let token = format!("{:016x}", RandomState::new().hash_one(0));
        let client = this.client().id();
        let keyboard = self.seat.keyboard_focus.as_ref();
        let pointer = self.seat.focus.as_ref().map(|focus| &focus.surface);
        if [keyboard, pointer]
            .into_iter()
            .flatten()
            .any(|surface| surface.client().id() == client)
        {
            let tokens = &mut self.activation.tokens;
            tokens.truncate(KEPT - 1);
            tokens.push_front((token.clone(), Instant::now()));
        }
        this.done(&token);
        Ok(())
    }

    fn destroyed(&mut self, this: &XdgActivationTokenV1) {
        self.activation.requests.remove(this);
    }
}
