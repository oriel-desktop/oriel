use std::fmt;

/// A protocol error: sent to the client as `wl_display.error`, after which
/// the client is disconnected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub object_id: u32,
    pub code: u32,
    pub message: String,
}

pub type Result<T = ()> = std::result::Result<T, Error>;

/// Error codes of `wl_display.error`.
pub mod display_error {
    pub const INVALID_OBJECT: u32 = 0;
    pub const INVALID_METHOD: u32 = 1;
    pub const NO_MEMORY: u32 = 2;
    pub const IMPLEMENTATION: u32 = 3;
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "object {} error {}: {}",
            self.object_id, self.code, self.message
        )
    }
}

impl std::error::Error for Error {}
