//! A server and a client in one process, joined by a socket pair and speaking
//! the made-up `oriel_test` protocol.

#![allow(dead_code)]

use std::collections::HashMap;
use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;

use protocols::wayland::client::{WlDisplay, WlRegistry};
use wire::{Bind, Connection, ConnectionError, Fixed, GlobalName, ProxyType, Server};

pub mod oriel_test {
    include!(concat!(env!("OUT_DIR"), "/oriel_test.rs"));
}

use oriel_test::oriel_test::{Error, Flags, Mode};
use oriel_test::{OrielTest, OrielTestChild, client};

/// The messages that exist both as a request and as an event, in a form
/// that can be compared after a trip over the wire.
#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// The fixed-point number as its raw value.
    Numbers(i32, u32, i32),
    Text(String, Option<String>, Vec<u8>),
    Choose(Mode, Flags, Mode),
    /// File descriptors as indices into [`Files`].
    Descriptors(usize, u32, usize),
}

/// A few distinguishable files to pass around as descriptors.
pub struct Files {
    files: Vec<File>,
    by_inode: HashMap<u64, usize>,
}

impl Files {
    pub const COUNT: usize = 4;

    pub fn open() -> Self {
        let paths = ["/dev/null", "/dev/zero", "/dev/full", "/dev/urandom"];
        let files: Vec<File> = paths.iter().map(|path| File::open(path).unwrap()).collect();
        let by_inode = files
            .iter()
            .enumerate()
            .map(|(index, file)| (file.metadata().unwrap().ino(), index))
            .collect();
        Self { files, by_inode }
    }

    pub fn get(&self, index: usize) -> BorrowedFd<'_> {
        self.files[index].as_fd()
    }

    /// Which of the files a received descriptor refers to.
    pub fn identify(&self, fd: OwnedFd) -> usize {
        let inode = File::from(fd).metadata().unwrap().ino();
        self.by_inode[&inode]
    }
}

pub struct TestState {
    pub files: Files,
    /// Round-trip messages received on any `oriel_test`.
    pub received: Vec<Msg>,
    /// Everything else that happened, in order.
    pub log: Vec<String>,
    pub tests: Vec<OrielTest>,
    pub children: Vec<OrielTestChild>,
}

impl TestState {
    pub fn new() -> Self {
        Self {
            files: Files::open(),
            received: Vec::new(),
            log: Vec::new(),
            tests: Vec::new(),
            children: Vec::new(),
        }
    }
}

impl Bind<OrielTest> for TestState {
    fn bind(&mut self, this: &OrielTest, _global: GlobalName) -> wire::Result {
        self.tests.push(this.clone());
        Ok(())
    }
}

impl oriel_test::oriel_test::Requests for TestState {
    fn numbers(&mut self, _: &OrielTest, i: i32, u: u32, f: Fixed) -> wire::Result {
        self.received.push(Msg::Numbers(i, u, f.raw()));
        Ok(())
    }

    fn text(&mut self, _: &OrielTest, s: &str, o: Option<&str>, a: &[u8]) -> wire::Result {
        let msg = Msg::Text(s.to_string(), o.map(str::to_string), a.to_vec());
        self.received.push(msg);
        Ok(())
    }

    fn choose(
        &mut self,
        _: &OrielTest,
        mode: Mode,
        flags: Flags,
        signed_mode: Mode,
    ) -> wire::Result {
        self.received.push(Msg::Choose(mode, flags, signed_mode));
        Ok(())
    }

    fn descriptors(
        &mut self,
        _: &OrielTest,
        first: OwnedFd,
        tag: u32,
        second: OwnedFd,
    ) -> wire::Result {
        let first = self.files.identify(first);
        let second = self.files.identify(second);
        self.received.push(Msg::Descriptors(first, tag, second));
        Ok(())
    }

    fn create_child(&mut self, _: &OrielTest, id: OrielTestChild, tag: u32) -> wire::Result {
        self.log.push(format!("create_child {id:?} {tag}"));
        self.children.push(id);
        Ok(())
    }

    fn refer(
        &mut self,
        _: &OrielTest,
        child: OrielTestChild,
        other: Option<OrielTestChild>,
    ) -> wire::Result {
        self.log.push(format!("refer {child:?} {other:?}"));
        Ok(())
    }

    fn spawn(&mut self, this: &OrielTest) -> wire::Result {
        let child = this.spawned::<Self>(self.children.len() as u32);
        self.log.push(format!("spawn {child:?}"));
        self.children.push(child);
        Ok(())
    }

    fn refuse(&mut self, this: &OrielTest) -> wire::Result {
        Err(this.error(Error::Refused, "refused"))
    }

    fn newer(&mut self, _: &OrielTest, u: u32) -> wire::Result {
        self.log.push(format!("newer {u}"));
        Ok(())
    }

    fn destroyed(&mut self, this: &OrielTest) {
        self.log.push(format!("destroyed {this:?}"));
    }
}

impl oriel_test::oriel_test_child::Requests for TestState {
    fn poke(&mut self, this: &OrielTestChild, tag: u32, fd: OwnedFd) -> wire::Result {
        let file = self.files.identify(fd);
        self.log.push(format!("poke {this:?} {tag} file{file}"));
        Ok(())
    }

    fn create_sibling(&mut self, this: &OrielTestChild, id: OrielTestChild) -> wire::Result {
        self.log.push(format!("create_sibling {this:?} {id:?}"));
        self.children.push(id);
        Ok(())
    }

    fn retire(&mut self, this: &OrielTestChild) -> wire::Result {
        self.log.push(format!("retire {this:?}"));
        this.gone();
        Ok(())
    }

    fn destroyed(&mut self, this: &OrielTestChild) {
        self.log.push(format!("destroyed {this:?}"));
    }
}

/// Sends `msg` as a request.
pub fn send_request(test: &client::OrielTest, files: &Files, msg: &Msg) {
    match msg {
        Msg::Numbers(i, u, f) => test.numbers(*i, *u, Fixed::from_raw(*f)),
        Msg::Text(s, o, a) => test.text(s, o.as_deref(), a),
        Msg::Choose(mode, flags, signed) => test.choose(*mode, *flags, *signed),
        Msg::Descriptors(first, tag, second) => {
            test.descriptors(files.get(*first), *tag, files.get(*second))
        }
    }
}

/// Sends `msg` as an event.
pub fn send_event(test: &OrielTest, files: &Files, msg: &Msg) {
    match msg {
        Msg::Numbers(i, u, f) => test.numbers(*i, *u, Fixed::from_raw(*f)),
        Msg::Text(s, o, a) => test.text(s, o.as_deref(), a),
        Msg::Choose(mode, flags, signed) => test.choose(*mode, *flags, *signed),
        Msg::Descriptors(first, tag, second) => {
            test.descriptors(files.get(*first), *tag, files.get(*second))
        }
    }
}

/// The round-trip message an event corresponds to, if any.
pub fn event_msg(
    files: &Files,
    event: client::oriel_test::Event,
) -> Result<Msg, client::oriel_test::Event> {
    use client::oriel_test::Event;
    Ok(match event {
        Event::Numbers { i, u, f } => Msg::Numbers(i, u, f.raw()),
        Event::Text { s, o, a } => Msg::Text(s, o, a),
        Event::Choose {
            mode,
            flags,
            signed_mode,
        } => Msg::Choose(mode, flags, signed_mode),
        Event::Descriptors { first, tag, second } => {
            Msg::Descriptors(files.identify(first), tag, files.identify(second))
        }
        other => return Err(other),
    })
}

/// The round-trip messages a list of events stands for. Panics on any other
/// event.
pub fn event_msgs(files: &Files, events: Vec<client::Event>) -> Vec<Msg> {
    let msg = |event| match event {
        client::Event::OrielTest(_, event) => event_msg(files, event).unwrap(),
        other => panic!("not a round-trip message: {other:?}"),
    };
    events.into_iter().map(msg).collect()
}

/// An event of either protocol the test client speaks.
#[derive(Debug)]
pub enum Event {
    Wayland(protocols::wayland::client::Event),
    Test(client::Event),
}

pub fn decode(raw: &wire::RawEvent) -> Result<Event, ConnectionError> {
    if let Some(event) = protocols::wayland::client::Event::decode(raw)? {
        return Ok(Event::Wayland(event));
    }
    let event = client::Event::decode(raw)?;
    Ok(Event::Test(
        event.expect("an interface of one of the two protocols"),
    ))
}

pub struct Pair {
    pub server: Server<TestState>,
    pub state: TestState,
    /// The server's view of the client.
    pub peer: wire::Client,
    server_socket: UnixStream,
    pub conn: Connection,
    client_socket: UnixStream,
    pub display: WlDisplay,
    pub registry: WlRegistry,
    /// The first error the client ran into; nothing is read after it.
    pub error: Option<ConnectionError>,
}

impl Pair {
    /// A connected pair; the server offers `oriel_test` as global 1.
    pub fn new() -> Self {
        let server = Server::new();
        server.set_debug(false);
        server.add_global::<OrielTest>(3);
        let peer = server.add_client();
        let (server_socket, client_socket) = UnixStream::pair().unwrap();
        let conn = Connection::new();
        conn.set_debug(false);
        let display = WlDisplay::from_proxy(conn.display());
        let registry = display.get_registry();
        Self {
            server,
            state: TestState::new(),
            peer,
            server_socket,
            conn,
            client_socket,
            display,
            registry,
            error: None,
        }
    }

    /// A pair whose client has bound `oriel_test` at `version`. Returns the
    /// client's and the server's handle of the object.
    pub fn bound(version: u32) -> (Self, client::OrielTest, OrielTest) {
        let mut pair = Self::new();
        let test: client::OrielTest = pair.registry.bind(1, version);
        pair.pump();
        let resource = pair.state.tests[0].clone();
        (pair, test, resource)
    }

    /// Carries bytes and file descriptors in both directions until both
    /// sides are idle. Returns the events the client received.
    pub fn pump(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        loop {
            let mut progress = false;
            self.conn.flush(&self.client_socket).unwrap();
            // Like the compositor: decode after every read.
            while read(|| self.peer.recv(&self.server_socket)) {
                self.server.dispatch(&self.peer, &mut self.state);
                progress = true;
            }
            self.peer.flush(&self.server_socket).unwrap();
            while read(|| self.conn.recv(&self.client_socket)) {
                progress = true;
                while self.error.is_none() {
                    match self.conn.next_event() {
                        Ok(Some(raw)) => events.push(decode(&raw).unwrap()),
                        Ok(None) => break,
                        Err(error) => self.error = Some(error),
                    }
                }
            }
            let pending = self.conn.pending_output() + self.peer.pending_output();
            if !progress && pending == 0 {
                return events;
            }
        }
    }

    /// Like [`Pair::pump`], keeping only `oriel_test` events.
    pub fn pump_test(&mut self) -> Vec<client::Event> {
        let events = self.pump().into_iter();
        events
            .filter_map(|event| match event {
                Event::Test(event) => Some(event),
                Event::Wayland(_) => None,
            })
            .collect()
    }

    /// The protocol error the client was sent, as (object id, code).
    pub fn protocol_error(&self) -> Option<(u32, u32)> {
        match &self.error {
            Some(ConnectionError::Protocol(error)) => Some((error.object_id, error.code)),
            _ => None,
        }
    }
}

/// Runs one non-blocking read; `false` when there was nothing to read.
fn read(mut recv: impl FnMut() -> std::io::Result<usize>) -> bool {
    match recv() {
        Ok(read) => read > 0,
        Err(err) if err.kind() == ErrorKind::WouldBlock => false,
        Err(err) => panic!("read failed: {err}"),
    }
}

/// Runs a server offering `oriel_test` (as [`Pair::new`] has it) on
/// `socket` until the client hangs up, for a client that waits on its
/// socket and so cannot be pumped from the same thread.
pub fn serve(socket: UnixStream) {
    let server = Server::new();
    server.set_debug(false);
    server.add_global::<OrielTest>(3);
    let peer = server.add_client();
    let mut state = TestState::new();
    loop {
        match peer.recv(&socket) {
            Ok(0) => return,
            Ok(_) => server.dispatch(&peer, &mut state),
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => panic!("read failed: {err}"),
        }
        peer.flush(&socket).unwrap();
    }
}
