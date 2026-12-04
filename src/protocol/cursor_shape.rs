//! `cursor-shape-v1`: a client says which cursor it wants by the name of
//! its shape, and the compositor draws it from the cursor theme. The
//! pictures are in [`crate::scene::cursor`].
//!
//! There is one cursor, which a pointer or a tool of a tablet asks for
//! while it is on a surface of its client.

use protocols::cursor_shape_v1::wp_cursor_shape_device_v1::{Error, Shape};
use protocols::cursor_shape_v1::{
    WpCursorShapeDeviceV1, WpCursorShapeManagerV1, wp_cursor_shape_device_v1,
    wp_cursor_shape_manager_v1,
};
use protocols::tablet_v2::ZwpTabletToolV2;
use protocols::wayland::WlPointer;
use wire::Bind;

use crate::input::Cursor;
use crate::state::State;

/// What a device asks for the cursor of.
pub enum CursorDevice {
    Pointer(WlPointer),
    Tool(ZwpTabletToolV2),
}

impl Bind<WpCursorShapeManagerV1> for State {}

impl wp_cursor_shape_manager_v1::Requests for State {
    fn get_pointer(
        &mut self,
        _: &WpCursorShapeManagerV1,
        id: WpCursorShapeDeviceV1,
        pointer: WlPointer,
    ) -> wire::Result {
        self.cursor_shapes
            .insert(&id, CursorDevice::Pointer(pointer));
        Ok(())
    }

    fn get_tablet_tool_v2(
        &mut self,
        _: &WpCursorShapeManagerV1,
        id: WpCursorShapeDeviceV1,
        tool: ZwpTabletToolV2,
    ) -> wire::Result {
        self.cursor_shapes.insert(&id, CursorDevice::Tool(tool));
        Ok(())
    }
}

impl wp_cursor_shape_device_v1::Requests for State {
    fn set_shape(
        &mut self,
        this: &WpCursorShapeDeviceV1,
        _serial: u32,
        shape: Shape,
    ) -> wire::Result {
        if matches!(shape, Shape::DndAsk | Shape::AllResize) && this.version() < 2 {
            return Err(this.error(Error::InvalidShape, "the shape came with version 2"));
        }
        // Only the client under the pointer or the tool decides what the
        // cursor is.
        let focused = self.seat.focus.as_ref();
        let under = focused.is_some_and(|focus| focus.surface.client().id() == this.client().id());
        let may = match self.cursor_shapes.get(this) {
            Some(CursorDevice::Pointer(pointer)) => under && pointer.is_alive(),
            Some(CursorDevice::Tool(tool)) => tool.is_alive() && self.tool_over(tool),
            None => false,
        };
        if may {
            self.seat.cursor = Cursor::Shape(shape);
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &WpCursorShapeDeviceV1) {
        self.cursor_shapes.remove(this);
    }
}
