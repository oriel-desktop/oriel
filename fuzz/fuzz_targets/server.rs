//! Bytes from a client, through the decoder and the compositor's request
//! handlers. Nothing a client sends may panic the compositor, nor leave
//! its state broken at the end of a round ([`State::invariants`]).

#![no_main]

use libfuzzer_sys::fuzz_target;
use wire::Server;
use oriel::state::State;

fuzz_target!(|data: &[u8]| {
    // The first byte decides how the stream is cut up, so that reassembly
    // across reads is covered as well.
    let Some((&cut, bytes)) = data.split_first() else {
        return;
    };
    let server = Server::new();
    server.set_debug(false);
    let mut state = State::new(&server);
    let client = server.add_client();
    for chunk in bytes.chunks(usize::from(cut) + 1) {
        client.feed(chunk);
        server.dispatch(&client, &mut state);
        state.render();
        assert_eq!(state.invariants(), Ok(()));
        client.take_output();
    }
    server.remove_client(&client, &mut state);
    state.render();
    assert_eq!(state.invariants(), Ok(()));
    assert!(state.surfaces.is_empty() && state.regions.is_empty());
});
