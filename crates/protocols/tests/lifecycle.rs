//! Object lifetimes as seen from both ends of a connection, driven through
//! the generated client and server code.

mod common;

use common::oriel_test::client::oriel_test::Event as TestEvent;
use common::oriel_test::client::{self, Event as AnyTestEvent};
use common::{Event, Msg, Pair, event_msgs, send_event, send_request};
use protocols::wayland::client::{Event as WaylandEvent, wl_callback, wl_registry};
use wire::{ConnectionError, Resource, display_error};

const SERVER_IDS: u32 = 0xff00_0000;

/// Asks the server to create a child and returns the client's handle.
fn spawn(pair: &mut Pair, test: &client::OrielTest) -> client::OrielTestChild {
    test.spawn();
    let mut events = pair.pump_test();
    match events.pop() {
        Some(AnyTestEvent::OrielTest(_, TestEvent::Spawned { id, .. })) => id,
        other => panic!("expected spawned, got {other:?}"),
    }
}

#[test]
fn globals_fetched_bound_and_waited_for() {
    let (server_socket, socket) = std::os::unix::net::UnixStream::pair().unwrap();
    let server = std::thread::spawn(move || common::serve(server_socket));
    let conn = wire::Connection::new();
    conn.set_debug(false);
    let globals = wire::Globals::fetch(&conn, &socket).unwrap();
    let offered: Vec<_> = globals
        .offered()
        .iter()
        .map(|g| (g.name, g.interface.as_str(), g.version))
        .collect();
    assert_eq!(offered, [(1, "oriel_test", 3)]);
    assert!(globals.bind::<client::OrielTest>(4..=5).is_none());
    let test: client::OrielTest = globals.bind(1..=5).unwrap();
    assert_eq!(test.version(), 3);

    // What comes before the answer is handed over; the answer is not.
    test.spawn();
    let mut spawned = 0;
    conn.roundtrip(&socket, |raw| {
        match client::Event::decode(&raw)? {
            Some(AnyTestEvent::OrielTest(_, TestEvent::Spawned { .. })) => spawned += 1,
            other => panic!("unexpected event: {other:?}"),
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(spawned, 1);
    assert!(conn.next_event().unwrap().is_none());
    drop(socket);
    server.join().unwrap();
}

#[test]
fn registry_lists_globals_and_sync_completes() {
    let mut pair = Pair::new();
    let callback = pair.display.sync();
    let events = pair.pump();
    let [
        Event::Wayland(WaylandEvent::WlRegistry(registry, global)),
        Event::Wayland(WaylandEvent::WlCallback(done, wl_callback::Event::Done { .. })),
    ] = &events[..]
    else {
        panic!("unexpected events: {events:?}");
    };
    assert_eq!(registry, &pair.registry);
    assert_eq!(done, &callback);
    let wl_registry::Event::Global {
        name,
        interface,
        version,
    } = global
    else {
        panic!("unexpected event: {global:?}");
    };
    assert_eq!((*name, interface.as_str(), *version), (1, "oriel_test", 3));

    // The callback is gone on both sides and its id is free again.
    assert!(!callback.is_alive());
    assert_eq!(pair.display.sync().id(), callback.id());
}

#[test]
fn one_message_of_each_kind_in_both_directions() {
    use common::oriel_test::oriel_test::{Flags, Mode};
    let (mut pair, test, resource) = Pair::bound(3);
    let msgs = [
        Msg::Numbers(-5, u32::MAX, -384),
        Msg::Text("héllo".into(), None, vec![1, 2, 3]),
        Msg::Text(String::new(), Some(String::new()), Vec::new()),
        Msg::Choose(Mode::Fancy, Flags::A | Flags::C, Mode::Plain),
        Msg::Descriptors(2, 77, 0),
    ];
    for msg in &msgs {
        send_request(&test, &pair.state.files, msg);
        send_event(&resource, &pair.state.files, msg);
    }
    let events = pair.pump_test();
    assert_eq!(pair.error, None);
    assert_eq!(pair.state.received, msgs);
    assert_eq!(event_msgs(&pair.state.files, events), msgs);
}

#[test]
fn many_descriptors_in_one_flush_stay_with_their_messages() {
    let (mut pair, test, resource) = Pair::bound(3);
    let msgs: Vec<Msg> = (0..100)
        .map(|n| Msg::Descriptors(n % 4, n as u32, (n / 4) % 4))
        .collect();
    for msg in &msgs {
        send_request(&test, &pair.state.files, msg);
        send_event(&resource, &pair.state.files, msg);
    }
    let events = pair.pump_test();
    assert_eq!(pair.error, None);
    assert_eq!(pair.state.received, msgs);
    assert_eq!(event_msgs(&pair.state.files, events), msgs);
}

#[test]
fn messages_newer_than_the_bound_version_do_not_pass() {
    let (mut pair, test, resource) = Pair::bound(1);
    resource.newer(5); // an event since version 3: skipped
    assert!(pair.pump_test().is_empty());
    test.newer(5); // a request since version 2: refused
    pair.pump();
    let expected = (test.id(), display_error::INVALID_METHOD);
    assert_eq!(pair.protocol_error(), Some(expected));
    assert!(pair.state.log.is_empty());
}

#[test]
fn a_protocol_error_ends_the_connection_for_the_client() {
    let (mut pair, test, _) = Pair::bound(3);
    test.refuse();
    test.numbers(1, 2, wire::Fixed::from_int(3)); // not processed any more
    pair.pump();
    let Some(ConnectionError::Protocol(error)) = &pair.error else {
        panic!("expected a protocol error, got {:?}", pair.error);
    };
    assert_eq!((error.object_id, error.code), (test.id(), 0));
    assert_eq!(error.message, "refused");
    assert!(pair.state.received.is_empty());
    // Every handle is dead from here on and sends nothing.
    assert!(!test.is_alive() && !pair.display.is_alive());
    test.numbers(1, 2, wire::Fixed::from_int(3));
    assert_eq!(pair.conn.pending_output(), 0);
    assert_eq!(pair.conn.next_event().unwrap_err(), pair.error.unwrap());
}

#[test]
fn destroyed_handles_are_inert() {
    let (mut pair, test, _) = Pair::bound(3);
    let child = test.create_child(1);
    child.destroy();
    pair.pump();
    assert!(!child.is_alive());
    let sibling = child.create_sibling();
    child.retire();
    assert!(!sibling.is_alive());
    assert_eq!(pair.conn.pending_output(), 0);
    assert_eq!(
        pair.state.log,
        [
            "create_child oriel_test_child#4 1",
            "destroyed oriel_test_child#4"
        ]
    );
    // The id was freed by delete_id and names a new object now.
    let again = test.create_child(2);
    assert_eq!(again.id(), child.id());
    assert!(again.is_alive() && again != child);
}

#[test]
fn late_requests_to_an_object_the_server_ended_are_discarded() {
    let (mut pair, test, _) = Pair::bound(3);
    let child = spawn(&mut pair, &test);
    assert_eq!(child.id(), SERVER_IDS);
    pair.state.log.clear();

    // Everything below is sent before the client learns that `retire` ended
    // the object.
    let files = common::Files::open();
    child.retire();
    child.poke(1, files.get(2));
    let sibling = child.create_sibling();
    sibling.poke(2, files.get(3));
    sibling.destroy();
    child.destroy();
    test.descriptors(files.get(0), 9, files.get(1));
    let events = pair.pump_test();

    assert_eq!(pair.error, None);
    // Only `retire` reached a handler, and the descriptors of the discarded
    // requests did not shift onto the request that followed them.
    assert_eq!(pair.state.log, ["retire oriel_test_child#4278190080"]);
    assert_eq!(pair.state.received, [Msg::Descriptors(0, 9, 1)]);
    // `gone` was meant for an object the client had destroyed by then.
    assert!(events.is_empty());
    assert!(!child.is_alive() && !sibling.is_alive());

    // Both ids are free again on both sides.
    assert_eq!(test.create_child(0).id(), sibling.id());
    let respawned = spawn(&mut pair, &test);
    assert_eq!(respawned.id(), SERVER_IDS);
    assert!(respawned.is_alive() && respawned != child);
    assert_eq!(pair.error, None);
}

#[test]
fn an_id_the_server_retired_is_not_reused_while_requests_may_be_in_flight() {
    let (mut pair, test, _) = Pair::bound(3);
    let child = spawn(&mut pair, &test);
    let resource = pair.state.children[0].clone();
    pair.state.log.clear();

    resource.object().destroy(&mut pair.state);
    assert!(!resource.is_alive());
    assert_eq!(pair.state.log, ["destroyed oriel_test_child#4278190080"]);
    resource.poked(1, pair.state.files.get(0)); // a dead handle sends nothing
    assert_eq!(pair.peer.pending_output(), 0);

    // The client has not been told, so its requests are still legal.
    let files = common::Files::open();
    child.poke(1, files.get(1));
    let other = spawn(&mut pair, &test);
    assert_eq!(pair.error, None);
    assert_eq!(other.id(), SERVER_IDS + 1);
    assert_eq!(pair.state.log.len(), 2, "{:?}", pair.state.log);

    // Once the client destroys its side, the id can go round again.
    child.destroy();
    assert_eq!(spawn(&mut pair, &test).id(), SERVER_IDS);
    assert_eq!(pair.error, None);
}

#[test]
fn events_for_an_object_the_client_destroyed_are_dropped() {
    let (mut pair, test, resource) = Pair::bound(3);
    let child = test.create_child(1);
    pair.pump();
    let child_resource = pair.state.children[0].clone();

    // The events are on their way when the client destroys the object.
    child_resource.poked(1, pair.state.files.get(2));
    resource.refer(&child_resource, None);
    resource.descriptors(pair.state.files.get(0), 7, pair.state.files.get(1));
    child.destroy();
    let mut events = pair.pump_test();

    assert_eq!(pair.error, None);
    assert_eq!(events.len(), 2, "{events:?}");
    let descriptors = vec![events.pop().unwrap()];
    let msgs = event_msgs(&pair.state.files, descriptors);
    assert_eq!(msgs, [Msg::Descriptors(0, 7, 1)]);
    // An event that merely mentions the object still arrives, with a handle
    // that is equal to the destroyed one.
    let Some(AnyTestEvent::OrielTest(_, TestEvent::Refer { child: seen, other })) = events.pop()
    else {
        panic!("expected refer");
    };
    assert!(seen == child && !seen.is_alive() && other.is_none());
}

#[test]
fn an_object_announced_to_a_destroyed_object_is_never_seen() {
    let (mut pair, test, resource) = Pair::bound(3);
    // The server creates a child on `test` while the client destroys `test`.
    let orphan = resource.spawned::<common::TestState>(1);
    orphan.poked(2, pair.state.files.get(3));
    test.destroy();
    let events = pair.pump();
    assert_eq!(pair.error, None);
    assert!(events.is_empty(), "{events:?}");
}

#[test]
fn nothing_is_kept_for_an_object_made_for_a_client_that_is_on_its_way_out() {
    let (mut pair, test, resource) = Pair::bound(3);
    let mut kept = wire::ObjectMap::new();
    let child = resource.spawned::<common::TestState>(1);
    kept.insert(&child, ());
    assert_eq!(kept.len(), 1);

    // After a protocol error the client is still there until the round
    // ends, and what is made for it by then is dead from the start: no
    // hook would ever take it out again.
    test.refuse();
    pair.pump();
    let late = resource.spawned::<common::TestState>(2);
    assert!(!late.is_alive());
    kept.insert(&late, ());
    assert_eq!(kept.len(), 1);
    assert!(!kept.contains(&late));
}
