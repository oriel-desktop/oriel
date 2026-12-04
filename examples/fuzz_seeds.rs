//! Writes a starting corpus for the fuzz targets: one well-formed session,
//! as the bytes each side sent. Usage: `fuzz_seeds <directory>`.

use std::path::PathBuf;
use std::{env, fs};

use oriel::state::State;
use protocols::wayland::client::{WlCompositor, WlDisplay, WlOutput};
use protocols::wayland::wl_output::Transform;
use wire::{Connection, ProxyType, Server};

fn main() -> std::io::Result<()> {
    let dir = PathBuf::from(env::args().nth(1).expect("usage: fuzz_seeds <directory>"));

    let conn = Connection::new();
    conn.set_debug(false);
    // The same first objects as the `client` fuzz target creates.
    let display = WlDisplay::from_proxy(conn.display());
    let registry = display.get_registry();
    display.sync();
    let compositor: WlCompositor = registry.bind(1, 6);
    let output: WlOutput = registry.bind(2, 4);
    let surface = compositor.create_surface();
    surface.frame();
    let region = compositor.create_region();
    region.add(0, 0, 640, 480);
    region.subtract(10, 10, 20, 20);
    surface.set_opaque_region(Some(&region));
    surface.set_input_region(None);
    region.destroy();
    surface.set_buffer_scale(2);
    surface.set_buffer_transform(Transform::Flipped90);
    surface.damage(0, 0, 10, 10);
    surface.damage_buffer(0, 0, 10, 10);
    surface.attach(None, 0, 0);
    surface.offset(1, 1);
    surface.commit();
    surface.destroy();
    output.release();
    display.sync();
    let requests = conn.take_output();

    let server = Server::new();
    server.set_debug(false);
    let mut state = State::new(&server);
    let client = server.add_client();
    client.feed(&requests);
    server.dispatch(&client, &mut state);
    assert!(!client.is_closing(), "the session must be valid");
    let events = client.take_output();

    // Both targets take the chunk size from the first byte.
    for (target, bytes) in [("server", requests), ("client", events)] {
        let dir = dir.join(target);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("session"), [&[255u8][..], &bytes].concat())?;
        fs::write(dir.join("session-bytewise"), [&[0u8][..], &bytes].concat())?;
    }
    Ok(())
}
