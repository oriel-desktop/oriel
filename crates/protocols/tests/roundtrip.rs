//! Property tests: whatever goes in on one side comes out the same on the
//! other, and nothing that arrives can bring either side down.

mod common;

use common::oriel_test::oriel_test::{Flags, Mode};
use common::{Files, Msg, Pair, decode, event_msgs, send_event, send_request};
use proptest::collection::vec;
use proptest::prelude::*;

fn text() -> impl Strategy<Value = String> {
    // Up to 800 bytes; NUL cannot be represented on the wire.
    vec(any::<char>(), 0..200).prop_map(|chars| chars.into_iter().filter(|&c| c != '\0').collect())
}

fn mode() -> impl Strategy<Value = Mode> {
    prop_oneof![Just(Mode::Plain), Just(Mode::Fancy)]
}

/// A message without file descriptors, which can travel as plain bytes.
fn plain_msg() -> impl Strategy<Value = Msg> {
    prop_oneof![
        any::<(i32, u32, i32)>().prop_map(|(i, u, f)| Msg::Numbers(i, u, f)),
        (
            text(),
            proptest::option::of(text()),
            vec(any::<u8>(), 0..600)
        )
            .prop_map(|(s, o, a)| Msg::Text(s, o, a)),
        (mode(), any::<u32>(), mode()).prop_map(|(m, f, s)| Msg::Choose(m, Flags(f), s)),
    ]
}

fn msg() -> impl Strategy<Value = Msg> {
    let file = 0..Files::COUNT;
    prop_oneof![
        3 => plain_msg(),
        1 => (file.clone(), any::<u32>(), file).prop_map(|(a, tag, b)| Msg::Descriptors(a, tag, b)),
    ]
}

/// Sizes to cut a byte stream into.
fn cuts() -> impl Strategy<Value = Vec<usize>> {
    vec(1usize..200, 1..40)
}

fn chunks<'a>(bytes: &'a [u8], cuts: &'a [usize]) -> impl Iterator<Item = &'a [u8]> {
    let mut rest = bytes;
    cuts.iter().cycle().map_while(move |&cut| {
        let (chunk, tail) = rest.split_at(cut.min(rest.len()));
        rest = tail;
        (!chunk.is_empty()).then_some(chunk)
    })
}

/// Requests that exercise object creation and destruction, as bytes.
fn lifecycle_bytes(pair: &mut Pair, test: &common::oriel_test::client::OrielTest) -> Vec<u8> {
    let child = test.create_child(1);
    let sibling = child.create_sibling();
    test.refer(&child, Some(&sibling));
    test.spawn();
    child.retire();
    sibling.destroy();
    test.newer(3);
    pair.display.sync();
    pair.conn.take_output()
}

proptest! {
    #[test]
    fn requests_survive_the_socket(msgs in vec(msg(), 0..150)) {
        let (mut pair, test, _) = Pair::bound(3);
        for msg in &msgs {
            send_request(&test, &pair.state.files, msg);
        }
        pair.pump();
        prop_assert_eq!(&pair.error, &None);
        prop_assert_eq!(&pair.state.received, &msgs);
    }

    #[test]
    fn events_survive_the_socket(msgs in vec(msg(), 0..150)) {
        let (mut pair, _, resource) = Pair::bound(3);
        for msg in &msgs {
            send_event(&resource, &pair.state.files, msg);
        }
        let events = pair.pump_test();
        prop_assert_eq!(&pair.error, &None);
        prop_assert_eq!(event_msgs(&pair.state.files, events), msgs);
    }

    #[test]
    fn requests_decode_the_same_however_the_bytes_are_cut(
        msgs in vec(plain_msg(), 0..40),
        cuts in cuts(),
    ) {
        let (mut pair, test, _) = Pair::bound(3);
        for msg in &msgs {
            send_request(&test, &pair.state.files, msg);
        }
        let bytes = pair.conn.take_output();
        for chunk in chunks(&bytes, &cuts) {
            pair.peer.feed(chunk);
            pair.server.dispatch(&pair.peer, &mut pair.state);
        }
        prop_assert!(!pair.peer.is_closing());
        prop_assert_eq!(&pair.state.received, &msgs);
    }

    #[test]
    fn events_decode_the_same_however_the_bytes_are_cut(
        msgs in vec(plain_msg(), 0..40),
        cuts in cuts(),
    ) {
        let (pair, _, resource) = Pair::bound(3);
        for msg in &msgs {
            send_event(&resource, &pair.state.files, msg);
        }
        let bytes = pair.peer.take_output();
        let mut events = Vec::new();
        for chunk in chunks(&bytes, &cuts) {
            pair.conn.feed(chunk);
            while let Some(raw) = pair.conn.next_event().unwrap() {
                match decode(&raw).unwrap() {
                    common::Event::Test(event) => events.push(event),
                    other => panic!("unexpected event {other:?}"),
                }
            }
        }
        prop_assert_eq!(event_msgs(&pair.state.files, events), msgs);
    }

    /// A valid stream with a few bytes changed: the server may answer with a
    /// protocol error, but must not panic, and cleans up afterwards.
    #[test]
    fn a_damaged_request_stream_does_not_panic_the_server(
        msgs in vec(plain_msg(), 0..8),
        damage in vec((any::<prop::sample::Index>(), any::<u8>()), 0..4),
        cuts in cuts(),
    ) {
        let (mut pair, test, _) = Pair::bound(3);
        let mut bytes = lifecycle_bytes(&mut pair, &test);
        for msg in &msgs {
            send_request(&test, &pair.state.files, msg);
        }
        bytes.extend(pair.conn.take_output());
        for (index, value) in damage {
            let index = index.index(bytes.len());
            bytes[index] = value;
        }
        for chunk in chunks(&bytes, &cuts) {
            pair.peer.feed(chunk);
            pair.server.dispatch(&pair.peer, &mut pair.state);
        }
        pair.server.remove_client(&pair.peer, &mut pair.state);
        prop_assert!(pair.state.children.iter().all(|child| !child.is_alive()));
    }

    #[test]
    fn arbitrary_bytes_do_not_panic_the_server(bytes in vec(any::<u8>(), 0..2000)) {
        let (mut pair, _, _) = Pair::bound(3);
        pair.peer.feed(&bytes);
        pair.server.dispatch(&pair.peer, &mut pair.state);
        pair.server.remove_client(&pair.peer, &mut pair.state);
    }

    /// The same for the client: a damaged event stream ends in an error at
    /// worst.
    #[test]
    fn a_damaged_event_stream_does_not_panic_the_client(
        msgs in vec(plain_msg(), 0..8),
        damage in vec((any::<prop::sample::Index>(), any::<u8>()), 0..4),
        cuts in cuts(),
    ) {
        let (mut pair, test, resource) = Pair::bound(3);
        let child = test.create_child(1);
        pair.pump();
        let child_resource = pair.state.children[0].clone();
        resource.refer(&child_resource, None);
        resource.spawned::<common::TestState>(2);
        child_resource.gone();
        for msg in &msgs {
            send_event(&resource, &pair.state.files, msg);
        }
        let mut bytes = pair.peer.take_output();
        for (index, value) in damage {
            let index = index.index(bytes.len());
            bytes[index] = value;
        }
        child.retire();
        'feed: for chunk in chunks(&bytes, &cuts) {
            pair.conn.feed(chunk);
            loop {
                match pair.conn.next_event() {
                    Ok(Some(raw)) => drop(decode(&raw)),
                    Ok(None) => break,
                    Err(_) => break 'feed,
                }
            }
        }
    }

    #[test]
    fn arbitrary_bytes_do_not_panic_the_client(bytes in vec(any::<u8>(), 0..2000)) {
        let (pair, _, _) = Pair::bound(3);
        pair.conn.feed(&bytes);
        while let Ok(Some(raw)) = pair.conn.next_event() {
            drop(decode(&raw));
        }
    }
}
