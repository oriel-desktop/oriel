//! The client side of a connection: used to talk to a host compositor and by
//! in-process test clients.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;

use crate::client::SERVER_ID_START;
use crate::codec::{Cursor, Malformed, Writer, scan};
use crate::desc::{self, Interface, MessageDesc};
use crate::error::Error;
use crate::io::Io;
use crate::{Fixed, log};

/// Why a connection to a compositor stopped working.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionError {
    /// The compositor reported a protocol error.
    Protocol(Error),
    /// The compositor sent something that cannot be decoded.
    Malformed(String),
}

impl fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(error) => write!(f, "protocol error: {error}"),
            Self::Malformed(what) => write!(f, "malformed event: {what}"),
        }
    }
}

impl std::error::Error for ConnectionError {}

/// A typed handle to an object on the compositor, implemented by generated
/// code.
pub trait ProxyType: Clone + 'static {
    fn interface() -> &'static Interface;
    fn from_proxy(proxy: Proxy) -> Self;
    fn proxy(&self) -> &Proxy;
}

struct Entry {
    interface: &'static Interface,
    version: u32,
    sequence: u64,
    /// Destroyed on this side. The entry stays so that events still on
    /// their way can be discarded correctly.
    zombie: bool,
}

struct State {
    io: Io,
    objects: HashMap<u32, Entry>,
    next_sequence: u64,
    next_id: u32,
    free_ids: Vec<u32>,
    error: Option<ConnectionError>,
    debug: bool,
}

/// The client's end of a connection: its buffers and object table.
///
/// Like the server side it does not own the socket: reading and writing are
/// driven from outside through [`Connection::recv`] and [`Connection::flush`].
#[derive(Clone)]
pub struct Connection(Rc<RefCell<State>>);

impl Default for Connection {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    fn is_live(&self, id: u32, sequence: u64) -> bool {
        self.error.is_none()
            && self
                .objects
                .get(&id)
                .is_some_and(|entry| entry.sequence == sequence && !entry.zombie)
    }

    fn insert(&mut self, id: u32, interface: &'static Interface, version: u32, zombie: bool) {
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        let entry = Entry {
            interface,
            version,
            sequence,
            zombie,
        };
        self.objects.insert(id, entry);
    }

    /// Marks an object destroyed on this side. A client-allocated id stays
    /// reserved until the compositor confirms with `delete_id`; a
    /// server-allocated one until the compositor reuses it.
    fn bury(&mut self, id: u32) {
        if let Some(entry) = self.objects.get_mut(&id) {
            entry.zombie = true;
        }
    }
}

impl Connection {
    pub fn new() -> Self {
        let mut state = State {
            io: Io::default(),
            objects: HashMap::new(),
            next_sequence: 0,
            next_id: 2,
            free_ids: Vec::new(),
            error: None,
            debug: log::enabled_by_env("client"),
        };
        state.insert(1, &desc::DISPLAY, 1, false);
        Connection(Rc::new(RefCell::new(state)))
    }

    /// Turns wire logging on or off.
    pub fn set_debug(&self, debug: bool) {
        self.0.borrow_mut().debug = debug;
    }

    /// The `wl_display` object every connection starts with.
    pub fn display(&self) -> Proxy {
        self.proxy(1).expect("wl_display is never destroyed")
    }

    /// Number of bytes queued for sending.
    pub fn pending_output(&self) -> usize {
        self.0.borrow().io.pending_output()
    }

    /// Reads once from the socket without blocking. Returns the number of
    /// bytes read; zero means the compositor closed the connection.
    pub fn recv(&self, socket: impl AsFd) -> io::Result<usize> {
        self.0.borrow_mut().io.recv(socket)
    }

    /// Appends received bytes directly, bypassing the socket.
    pub fn feed(&self, bytes: &[u8]) {
        self.0.borrow_mut().io.feed(bytes);
    }

    /// Writes queued output without blocking. Returns `true` when everything
    /// was written, `false` when the socket would block.
    pub fn flush(&self, socket: impl AsFd) -> io::Result<bool> {
        self.0.borrow_mut().io.flush(socket)
    }

    /// Takes the queued output bytes, bypassing the socket.
    pub fn take_output(&self) -> Vec<u8> {
        self.0.borrow_mut().io.take_output()
    }

    fn proxy(&self, id: u32) -> Option<Proxy> {
        let state = self.0.borrow();
        state.objects.get(&id).map(|entry| Proxy {
            conn: self.clone(),
            id,
            version: entry.version,
            sequence: entry.sequence,
            interface: entry.interface,
        })
    }

    /// Returns the next buffered event, or `None` when more bytes are needed.
    ///
    /// `wl_display` events are handled here and never returned: `error`
    /// becomes [`ConnectionError::Protocol`], which like every error is
    /// permanent. Events for objects already destroyed on this side are
    /// dropped.
    pub fn next_event(&self) -> Result<Option<RawEvent>, ConnectionError> {
        let result = self.take_event();
        if let Err(error) = &result {
            self.0
                .borrow_mut()
                .error
                .get_or_insert_with(|| error.clone());
        }
        result
    }

    fn take_event(&self) -> Result<Option<RawEvent>, ConnectionError> {
        let malformed = |what: Malformed| ConnectionError::Malformed(what.to_string());
        loop {
            let mut state = self.0.borrow_mut();
            if let Some(error) = &state.error {
                return Err(error.clone());
            }
            let Some((id, opcode, body)) = state
                .io
                .take_message()
                .map_err(|bad| malformed_size(bad.size))?
            else {
                return Ok(None);
            };
            let Some(entry) = state.objects.get(&id) else {
                return Err(ConnectionError::Malformed(format!(
                    "event for unknown object {id}"
                )));
            };
            let (interface, version, zombie) = (entry.interface, entry.version, entry.zombie);
            let Some(desc) = interface.events.get(usize::from(opcode)) else {
                return Err(ConnectionError::Malformed(format!(
                    "unknown event {opcode} on {}#{id}",
                    interface.name
                )));
            };
            let found = scan(desc.signature, &body).map_err(malformed)?;
            if state.io.in_fds.len() < found.fds {
                return Err(malformed("missing file descriptor"));
            }
            let fds: VecDeque<OwnedFd> = state.io.in_fds.drain(..found.fds).collect();
            if state.debug {
                let objects = &state.objects;
                let lookup = |id| objects.get(&id).map(|entry| entry.interface.name);
                log::message(None, false, interface, id, desc, &body, &lookup);
            }
            if id == 1 {
                drop(state);
                self.display_event(opcode, &body)?;
                continue;
            }
            for (new_id, created) in found.new_ids {
                let created = created.ok_or_else(|| malformed("new id of unknown interface"))?;
                let taken = state.objects.get(&new_id).is_some_and(|old| !old.zombie);
                if new_id < SERVER_ID_START || taken {
                    return Err(ConnectionError::Malformed(format!(
                        "invalid new id {new_id}"
                    )));
                }
                // An object announced to a zombie can never be used here.
                state.insert(new_id, created, version, zombie);
            }
            drop(state);
            let proxy = self.proxy(id).expect("the entry was just looked up");
            if desc.destructor {
                self.0.borrow_mut().bury(id);
            }
            if !zombie {
                return Ok(Some(RawEvent {
                    proxy,
                    opcode,
                    body,
                    fds: RefCell::new(fds),
                }));
            }
        }
    }

    fn display_event(&self, opcode: u16, body: &[u8]) -> Result<(), ConnectionError> {
        let malformed = |what: Malformed| ConnectionError::Malformed(what.to_string());
        let mut cursor = Cursor::new(body);
        if opcode == 0 {
            let object_id = cursor.uint().map_err(malformed)?;
            let code = cursor.uint().map_err(malformed)?;
            let message = cursor.opt_str().map_err(malformed)?.unwrap_or_default();
            return Err(ConnectionError::Protocol(Error {
                object_id,
                code,
                message: message.to_string(),
            }));
        }
        // delete_id: the compositor has seen the destructor request, or has
        // destroyed the object itself, and the id may be used again.
        let id = cursor.uint().map_err(malformed)?;
        let mut state = self.0.borrow_mut();
        if id != 1 && id < SERVER_ID_START && state.objects.remove(&id).is_some() {
            state.free_ids.push(id);
        }
        Ok(())
    }
}

fn malformed_size(size: usize) -> ConnectionError {
    ConnectionError::Malformed(format!("invalid message size {size}"))
}

/// An untyped handle to an object on the compositor. Generated handle types
/// wrap this.
///
/// Handles stay valid as values after the object is destroyed; sending
/// requests through a dead handle does nothing.
#[derive(Clone)]
pub struct Proxy {
    conn: Connection,
    id: u32,
    version: u32,
    sequence: u64,
    interface: &'static Interface,
}

impl Proxy {
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn interface(&self) -> &'static Interface {
        self.interface
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn is_alive(&self) -> bool {
        self.conn.0.borrow().is_live(self.id, self.sequence)
    }

    /// Queues a request on this object. A destructor request also retires
    /// the object on this side.
    pub fn send(&self, opcode: u16, write: impl FnOnce(&mut Writer<'_>)) {
        let mut state = self.conn.0.borrow_mut();
        let state = &mut *state;
        if !state.is_live(self.id, self.sequence) {
            return;
        }
        let desc = &self.interface.requests[usize::from(opcode)];
        let Some(body) = state.io.write_message(self.id, opcode, write) else {
            eprintln!(
                "wire: dropping oversized request {}.{}",
                self.interface.name, desc.name
            );
            return;
        };
        if state.debug {
            let objects = &state.objects;
            let lookup = |id| objects.get(&id).map(|entry| entry.interface.name);
            log::message(None, true, self.interface, self.id, desc, body, &lookup);
        }
        if desc.destructor {
            state.bury(self.id);
        }
    }

    /// Allocates the id of an object that a request on this object is about
    /// to create. On a dead object the result is dead as well.
    pub fn create(&self, interface: &'static Interface, version: u32) -> Proxy {
        let mut state = self.conn.0.borrow_mut();
        let id = if state.is_live(self.id, self.sequence) {
            state.free_ids.pop().unwrap_or_else(|| {
                let id = state.next_id;
                state.next_id += 1;
                id
            })
        } else {
            0
        };
        let sequence = state.next_sequence;
        if id != 0 {
            state.insert(id, interface, version, false);
        } else {
            state.next_sequence += 1;
        }
        Proxy {
            conn: self.conn.clone(),
            id,
            version,
            sequence,
            interface,
        }
    }
}

impl PartialEq for Proxy {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.conn.0, &other.conn.0)
            && self.id == other.id
            && self.sequence == other.sequence
    }
}

impl Eq for Proxy {}

impl Hash for Proxy {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (Rc::as_ptr(&self.conn.0), self.id, self.sequence).hash(state);
    }
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.interface.name, self.id)
    }
}

/// One event as received: the target object, the opcode and the still
/// encoded arguments. Generated code turns it into a typed event.
pub struct RawEvent {
    proxy: Proxy,
    opcode: u16,
    body: Vec<u8>,
    fds: RefCell<VecDeque<OwnedFd>>,
}

impl RawEvent {
    pub fn proxy(&self) -> &Proxy {
        &self.proxy
    }

    pub fn opcode(&self) -> u16 {
        self.opcode
    }

    pub fn desc(&self) -> &'static MessageDesc {
        &self.proxy.interface.events[usize::from(self.opcode)]
    }

    /// Starts decoding the arguments. File descriptors are handed out only
    /// once, so an event that carries any can be decoded a single time.
    pub fn args(&self) -> EventReader<'_> {
        EventReader {
            event: self,
            cursor: Cursor::new(&self.body),
        }
    }
}

impl fmt::Debug for RawEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}.{}", self.proxy, self.desc().name)
    }
}

/// Decodes the arguments of one event.
pub struct EventReader<'a> {
    event: &'a RawEvent,
    cursor: Cursor<'a>,
}

impl EventReader<'_> {
    fn malformed(&self, what: &str) -> ConnectionError {
        ConnectionError::Malformed(format!("{:?}: {what}", self.event))
    }

    pub fn invalid_enum(&self, arg: &str, value: u32) -> ConnectionError {
        self.malformed(&format!("invalid value {value} for argument {arg}"))
    }

    pub fn uint(&mut self) -> Result<u32, ConnectionError> {
        self.cursor.uint().map_err(|what| self.malformed(what))
    }

    pub fn int(&mut self) -> Result<i32, ConnectionError> {
        Ok(self.uint()? as i32)
    }

    pub fn fixed(&mut self) -> Result<Fixed, ConnectionError> {
        Ok(Fixed::from_raw(self.int()?))
    }

    pub fn opt_string(&mut self) -> Result<Option<String>, ConnectionError> {
        let text = self.cursor.opt_str().map_err(|what| self.malformed(what))?;
        Ok(text.map(str::to_string))
    }

    pub fn string(&mut self) -> Result<String, ConnectionError> {
        self.opt_string()?
            .ok_or_else(|| self.malformed("unexpected null string"))
    }

    pub fn array(&mut self) -> Result<Vec<u8>, ConnectionError> {
        let bytes = self.cursor.array().map_err(|what| self.malformed(what))?;
        Ok(bytes.to_vec())
    }

    pub fn fd(&mut self) -> Result<OwnedFd, ConnectionError> {
        let fd = self.event.fds.borrow_mut().pop_front();
        fd.ok_or_else(|| self.malformed("file descriptor already taken"))
    }

    /// An object argument whose interface is not fixed by the protocol. The
    /// object may have been destroyed on this side in the meantime; the
    /// handle is then dead.
    pub fn opt_any_object(&mut self) -> Result<Option<Proxy>, ConnectionError> {
        let id = self.uint()?;
        if id == 0 {
            return Ok(None);
        }
        let proxy = self.event.proxy.conn.proxy(id);
        proxy
            .map(Some)
            .ok_or_else(|| self.malformed(&format!("unknown object {id}")))
    }

    pub fn any_object(&mut self) -> Result<Proxy, ConnectionError> {
        self.opt_any_object()?
            .ok_or_else(|| self.malformed("unexpected null object"))
    }

    pub fn opt_object<T: ProxyType>(&mut self) -> Result<Option<T>, ConnectionError> {
        let Some(proxy) = self.opt_any_object()? else {
            return Ok(None);
        };
        if proxy.interface.name != T::interface().name {
            let what = format!(
                "object {} is a {}, expected {}",
                proxy.id,
                proxy.interface.name,
                T::interface().name
            );
            return Err(self.malformed(&what));
        }
        Ok(Some(T::from_proxy(proxy)))
    }

    pub fn object<T: ProxyType>(&mut self) -> Result<T, ConnectionError> {
        self.opt_object()?
            .ok_or_else(|| self.malformed("unexpected null object"))
    }

    /// A `new_id` argument: the handle of the object the compositor created.
    pub fn new_id<T: ProxyType>(&mut self) -> Result<T, ConnectionError> {
        self.object()
    }

    /// Fails unless every byte of the event has been consumed.
    pub fn finish(&self) -> Result<(), ConnectionError> {
        self.cursor.finish().map_err(|what| self.malformed(what))
    }
}
