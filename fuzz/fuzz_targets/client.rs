//! Bytes from a compositor, through the client-side decoder and the
//! generated event types. The nested backend will read a host compositor
//! this way.

#![no_main]

use libfuzzer_sys::fuzz_target;
use protocols::wayland::client::{Event, WlCompositor, WlDisplay, WlOutput};
use wire::{Connection, ProxyType};

fuzz_target!(|data: &[u8]| {
    let Some((&cut, bytes)) = data.split_first() else {
        return;
    };
    let conn = Connection::new();
    conn.set_debug(false);
    // Some objects for the events to land on: ids 2 to 7.
    let display = WlDisplay::from_proxy(conn.display());
    let registry = display.get_registry();
    display.sync();
    let compositor: WlCompositor = registry.bind(1, 6);
    let _output: WlOutput = registry.bind(2, 4);
    let surface = compositor.create_surface();
    surface.frame();
    conn.take_output();
    'feed: for chunk in bytes.chunks(usize::from(cut) + 1) {
        conn.feed(chunk);
        loop {
            match conn.next_event() {
                Ok(Some(raw)) => drop(Event::decode(&raw)),
                Ok(None) => break,
                Err(_) => break 'feed,
            }
        }
    }
});
