//! Protocol semantics of the compositor state, exercised by an in-process
//! client that uses the generated client code. No display, no event loop,
//! no renderer.
//!
//! One module for each part of what the compositor does; `harness` is what
//! they all start from.

mod capture;
mod color;
mod data;
mod desktop;
mod fullscreen;
mod gamma;
mod harness;
mod icon;
mod input;
mod interface;
mod ipc;
mod keymap;
mod layer;
mod lock;
mod outputs;
mod sandbox;
mod surface;
mod tablet;
mod text;
mod timing;
mod toplevel_drag;
mod window;
