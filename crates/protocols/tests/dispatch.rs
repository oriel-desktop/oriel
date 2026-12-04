//! Drives the wire layer and the generated bindings with raw bytes, without
//! a socket.

use protocols::wayland::{
    WlCallback, WlCompositor, WlOutput, WlRegion, WlSurface, wl_compositor, wl_output, wl_region,
    wl_surface,
};
use wire::{Bind, Client, GlobalName, Server};

#[derive(Default)]
struct State {
    log: Vec<String>,
}

impl Bind<WlCompositor> for State {}

impl wl_compositor::Requests for State {
    fn create_surface(&mut self, _this: &WlCompositor, id: WlSurface) -> wire::Result {
        self.log.push(format!("create {id:?}"));
        Ok(())
    }

    fn create_region(&mut self, _this: &WlCompositor, id: WlRegion) -> wire::Result {
        self.log.push(format!("create {id:?}"));
        Ok(())
    }
}

impl wl_region::Requests for State {
    fn add(&mut self, _: &WlRegion, _: i32, _: i32, _: i32, _: i32) -> wire::Result {
        Ok(())
    }

    fn subtract(&mut self, _: &WlRegion, _: i32, _: i32, _: i32, _: i32) -> wire::Result {
        Ok(())
    }

    fn destroyed(&mut self, this: &WlRegion) {
        self.log.push(format!("destroyed {this:?}"));
    }
}

impl wl_surface::Requests for State {
    fn attach(
        &mut self,
        _: &WlSurface,
        _: Option<protocols::wayland::WlBuffer>,
        _: i32,
        _: i32,
    ) -> wire::Result {
        Ok(())
    }

    fn damage(&mut self, _: &WlSurface, _: i32, _: i32, _: i32, _: i32) -> wire::Result {
        Ok(())
    }

    fn frame(&mut self, _: &WlSurface, callback: WlCallback) -> wire::Result {
        callback.done(7);
        Ok(())
    }

    fn set_opaque_region(&mut self, _: &WlSurface, region: Option<WlRegion>) -> wire::Result {
        self.log.push(format!("opaque {region:?}"));
        Ok(())
    }

    fn set_input_region(&mut self, _: &WlSurface, _: Option<WlRegion>) -> wire::Result {
        Ok(())
    }

    fn commit(&mut self, _: &WlSurface) -> wire::Result {
        Ok(())
    }

    fn set_buffer_transform(
        &mut self,
        _: &WlSurface,
        transform: wl_output::Transform,
    ) -> wire::Result {
        self.log.push(format!("transform {transform:?}"));
        Ok(())
    }

    fn set_buffer_scale(&mut self, this: &WlSurface, scale: i32) -> wire::Result {
        if scale < 1 {
            return Err(this.error(wl_surface::Error::InvalidScale, "bad scale"));
        }
        Ok(())
    }

    fn damage_buffer(&mut self, _: &WlSurface, _: i32, _: i32, _: i32, _: i32) -> wire::Result {
        Ok(())
    }

    fn offset(&mut self, _: &WlSurface, _: i32, _: i32) -> wire::Result {
        Ok(())
    }

    fn destroyed(&mut self, this: &WlSurface) {
        self.log.push(format!("destroyed {this:?}"));
    }
}

impl Bind<WlOutput> for State {
    fn bind(&mut self, this: &WlOutput, _global: GlobalName) -> wire::Result {
        this.scale(2); // since version 2
        this.name("out"); // since version 4
        this.done(); // since version 2
        Ok(())
    }
}

impl wl_output::Requests for State {}

// --- helpers ---------------------------------------------------------------

fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_ne_bytes())
        .collect()
}

fn string(text: &str) -> Vec<u8> {
    let len = text.len() + 1;
    let mut out = words(&[len as u32]);
    out.extend_from_slice(text.as_bytes());
    out.resize(4 + len.next_multiple_of(4), 0);
    out
}

fn request(object: u32, opcode: u16, body: &[u8]) -> Vec<u8> {
    let size = 8 + body.len() as u32;
    let mut out = words(&[object, (size << 16) | u32::from(opcode)]);
    out.extend_from_slice(body);
    out
}

/// Splits output bytes into (object, opcode, body).
fn events(mut bytes: &[u8]) -> Vec<(u32, u16, Vec<u8>)> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let object = u32::from_ne_bytes(bytes[0..4].try_into().unwrap());
        let word = u32::from_ne_bytes(bytes[4..8].try_into().unwrap());
        let size = (word >> 16) as usize;
        out.push((object, word as u16, bytes[8..size].to_vec()));
        bytes = &bytes[size..];
    }
    out
}

struct Harness {
    server: Server<State>,
    state: State,
    client: Client,
}

impl Harness {
    fn new() -> Self {
        let server = Server::new();
        server.set_debug(false);
        server.add_global::<WlCompositor>(6); // name 1
        server.add_global::<WlOutput>(4); // name 2
        let client = server.add_client();
        Self {
            server,
            state: State::default(),
            client,
        }
    }

    fn send(&mut self, bytes: &[u8]) -> Vec<(u32, u16, Vec<u8>)> {
        self.client.feed(bytes);
        self.server.dispatch(&self.client, &mut self.state);
        events(&self.client.take_output())
    }

    /// get_registry as object 2, then bind wl_compositor as object 3.
    fn with_compositor() -> Self {
        let mut harness = Self::new();
        harness.send(&request(1, 1, &words(&[2])));
        let mut bind = words(&[1]);
        bind.extend(string("wl_compositor"));
        bind.extend(words(&[6, 3]));
        assert!(harness.send(&request(2, 0, &bind)).is_empty());
        harness
    }

    fn assert_error(&self, events: &[(u32, u16, Vec<u8>)], object: u32, code: u32) {
        let (target, opcode, body) = events.last().expect("an error event");
        assert_eq!((*target, *opcode), (1, 0), "last event is wl_display.error");
        assert_eq!(body[0..8], words(&[object, code])[..]);
        assert!(self.client.is_closing());
    }
}

// --- tests -----------------------------------------------------------------

#[test]
fn sync_fires_callback_and_frees_its_id() {
    let mut h = Harness::new();
    let out = h.send(&request(1, 0, &words(&[2])));
    assert_eq!(out.len(), 2);
    assert_eq!((out[0].0, out[0].1), (2, 0)); // wl_callback#2.done
    assert_eq!(out[1], (1, 1, words(&[2]))); // wl_display.delete_id(2)
    // The id can be reused right away.
    assert_eq!(h.send(&request(1, 0, &words(&[2]))).len(), 2);
}

#[test]
fn registry_lists_globals() {
    let mut h = Harness::new();
    let out = h.send(&request(1, 1, &words(&[2])));
    let mut expected = words(&[1]);
    expected.extend(string("wl_compositor"));
    expected.extend(words(&[6]));
    assert_eq!(out[0], (2, 0, expected));
    assert_eq!(out.len(), 2);
}

#[test]
fn message_split_across_reads() {
    let mut h = Harness::new();
    let bytes = request(1, 0, &words(&[2]));
    assert!(h.send(&bytes[..5]).is_empty());
    assert!(h.send(&bytes[5..11]).is_empty());
    assert_eq!(h.send(&bytes[11..]).len(), 2);
}

#[test]
fn requests_reach_the_handler() {
    let mut h = Harness::with_compositor();
    h.send(&request(3, 0, &words(&[4]))); // create_surface -> 4
    h.send(&request(3, 1, &words(&[5]))); // create_region -> 5
    h.send(&request(4, 4, &words(&[5]))); // set_opaque_region(region 5)
    h.send(&request(4, 4, &words(&[0]))); // set_opaque_region(null)
    h.send(&request(4, 7, &words(&[3]))); // set_buffer_transform(270)
    assert_eq!(
        h.state.log,
        [
            "create wl_surface#4",
            "create wl_region#5",
            "opaque Some(wl_region#5)",
            "opaque None",
            "transform _270"
        ]
    );
}

#[test]
fn destructor_request_frees_id_and_runs_hook() {
    let mut h = Harness::with_compositor();
    h.send(&request(3, 0, &words(&[4])));
    let out = h.send(&request(4, 0, &[])); // wl_surface.destroy
    assert_eq!(out, [(1, 1, words(&[4]))]);
    assert_eq!(h.state.log.last().unwrap(), "destroyed wl_surface#4");
    // The object is gone: a further request is an error.
    let out = h.send(&request(4, 6, &[]));
    h.assert_error(&out, 1, wire::display_error::INVALID_OBJECT);
}

#[test]
fn destructor_event_frees_the_object() {
    let mut h = Harness::with_compositor();
    h.send(&request(3, 0, &words(&[4])));
    let out = h.send(&request(4, 3, &words(&[5]))); // frame -> callback 5
    assert_eq!(out, [(5, 0, words(&[7])), (1, 1, words(&[5]))]);
}

#[test]
fn handler_error_becomes_protocol_error() {
    let mut h = Harness::with_compositor();
    h.send(&request(3, 0, &words(&[4])));
    let out = h.send(&request(4, 8, &words(&[0]))); // set_buffer_scale(0)
    h.assert_error(&out, 4, wl_surface::Error::InvalidScale.raw());
    // Nothing more is processed for this client.
    assert!(h.send(&request(1, 0, &words(&[9]))).is_empty());
}

#[test]
fn disconnect_destroys_objects_newest_first() {
    let mut h = Harness::with_compositor();
    h.send(&request(3, 0, &words(&[4])));
    h.send(&request(3, 1, &words(&[5])));
    h.state.log.clear();
    h.server.remove_client(&h.client, &mut h.state);
    assert_eq!(
        h.state.log,
        ["destroyed wl_region#5", "destroyed wl_surface#4"]
    );
}

#[test]
fn events_newer_than_the_bound_version_are_skipped() {
    let mut h = Harness::new();
    h.send(&request(1, 1, &words(&[2])));
    let mut bind = words(&[2]);
    bind.extend(string("wl_output"));
    bind.extend(words(&[2, 3])); // version 2
    let out = h.send(&request(2, 0, &bind));
    let opcodes: Vec<u16> = out.iter().map(|event| event.1).collect();
    assert_eq!(opcodes, [3, 2]); // scale, done; no name
}

#[test]
fn stale_handles_do_not_reach_a_reused_id() {
    let mut h = Harness::with_compositor();
    h.send(&request(3, 0, &words(&[4])));
    let old = h.client.object(4).unwrap();
    h.send(&request(4, 0, &[]));
    h.send(&request(3, 0, &words(&[4]))); // id 4 again, a new surface
    let new = h.client.object(4).unwrap();
    assert!(!old.is_alive() && new.is_alive() && old != new);
    old.send(0, |m| m.uint(0));
    assert!(h.client.take_output().is_empty());
}

#[test]
fn malformed_input_is_rejected() {
    let invalid_object = wire::display_error::INVALID_OBJECT;
    let invalid_method = wire::display_error::INVALID_METHOD;
    let bind = |name: u32, interface: &str, version: u32| {
        let mut body = words(&[name]);
        body.extend(string(interface));
        body.extend(words(&[version, 3]));
        request(2, 0, &body)
    };
    // (requests after get_registry, object named in the error, error code)
    let cases: Vec<(Vec<u8>, u32, u32)> = vec![
        (request(77, 0, &[]), 1, invalid_object), // unknown object
        (request(1, 9, &words(&[3])), 1, invalid_method), // unknown opcode
        (words(&[1, 4 << 16]), 1, invalid_method), // size below header size
        (words(&[1, 10 << 16, 0]), 1, invalid_method), // size not word-aligned
        (request(1, 0, &[]), 1, invalid_method),  // missing argument
        (request(1, 0, &words(&[3, 3])), 1, invalid_method), // trailing bytes
        (request(1, 0, &words(&[0])), 1, invalid_object), // new id 0
        (request(1, 0, &words(&[2])), 1, invalid_object), // new id already in use
        (request(1, 0, &words(&[0xff00_0000])), 1, invalid_object), // new id in the server range
        (bind(9, "wl_compositor", 1), 2, 0),      // no such global
        (bind(1, "wl_output", 1), 2, 0),          // wrong interface
        (bind(1, "wl_compositor", 7), 2, 0),      // version too high
        (bind(1, "wl_compositor", 0), 2, 0),      // version zero
    ];
    for (index, (bytes, object, code)) in cases.into_iter().enumerate() {
        let mut h = Harness::new();
        h.send(&request(1, 1, &words(&[2])));
        let out = h.send(&bytes);
        assert!(!out.is_empty(), "case {index}: expected an error");
        h.assert_error(&out, object, code);
    }
}

#[test]
fn bad_arguments_are_rejected() {
    let cases: Vec<(Vec<u8>, u32, u32)> = vec![
        // set_opaque_region with an object of the wrong interface
        (
            request(4, 4, &words(&[3])),
            1,
            wire::display_error::INVALID_OBJECT,
        ),
        // set_opaque_region with an object that does not exist
        (
            request(4, 4, &words(&[99])),
            1,
            wire::display_error::INVALID_OBJECT,
        ),
        // set_buffer_transform with a value outside the enum
        (
            request(4, 7, &words(&[42])),
            4,
            wire::display_error::INVALID_METHOD,
        ),
    ];
    for (index, (bytes, object, code)) in cases.into_iter().enumerate() {
        let mut h = Harness::with_compositor();
        h.send(&request(3, 0, &words(&[4])));
        let out = h.send(&bytes);
        assert!(!out.is_empty(), "case {index}: expected an error");
        h.assert_error(&out, object, code);
    }
}
