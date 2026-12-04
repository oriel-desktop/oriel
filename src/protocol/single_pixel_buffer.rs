//! `single-pixel-buffer`: a buffer that is one pixel of a colour the
//! client names, and takes no memory to share. With a viewport it fills
//! a surface of any size, which is how programs show a plain background.
//!
//! Such a buffer is attached like any other; what becomes of it then is
//! in [`crate::protocol::compositor`].

use protocols::single_pixel_buffer_v1::{
    WpSinglePixelBufferManagerV1, wp_single_pixel_buffer_manager_v1,
};
use protocols::wayland::WlBuffer;
use wire::Bind;

use crate::protocol::shm::Buffer;
use crate::state::State;

impl Bind<WpSinglePixelBufferManagerV1> for State {}

impl wp_single_pixel_buffer_manager_v1::Requests for State {
    fn create_u32_rgba_buffer(
        &mut self,
        _this: &WpSinglePixelBufferManagerV1,
        id: WlBuffer,
        r: u32,
        g: u32,
        b: u32,
        a: u32,
    ) -> wire::Result {
        self.buffers.insert(&id, Buffer::Pixel([r, g, b, a]));
        Ok(())
    }
}
