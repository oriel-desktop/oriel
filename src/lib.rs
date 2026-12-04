//! The compositor as a library, so that tests and fuzz targets can drive
//! its state without a socket. The binary in `main.rs` only starts it.

pub mod apps;
pub mod backend;
pub mod config;
pub mod decoration;
pub mod effect;
pub mod event;
pub mod geometry;
pub mod icons;
pub mod input;
pub mod ipc;
pub mod lock;
pub mod menus;
pub mod protocol;
pub mod render;
pub mod scene;
pub mod settings;
pub mod shell;
pub mod shortcuts;
pub mod socket;
pub mod state;
pub mod symbol;
pub mod text;
pub mod theme;
pub mod wm;
pub mod words;
