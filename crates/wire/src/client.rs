use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::io;
use std::os::fd::AsFd;
use std::rc::Rc;

use crate::codec::{Reader, Writer, scan};
use crate::desc::{self, Interface, MessageDesc};
use crate::error::{Error, Result, display_error};
use crate::io::Io;
use crate::log;

/// First object id of the range allocated by the server.
pub(crate) const SERVER_ID_START: u32 = 0xff00_0000;
/// How many ids of server-allocated objects destroyed by the server are held
/// back from reuse, so that requests still on their way can be told apart
/// from requests to a new object.
const MAX_DEAD_SERVER_IDS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ClientId(pub(crate) u64);

/// (client, object id, sequence): identifies one object even after its id is
/// reused. The sequence number counts the objects created on a connection.
pub(crate) type ObjectKey = (ClientId, u32, u64);

/// Type-erased entry points into the generated code of one interface.
#[derive(Clone, Copy)]
pub struct Vtable {
    pub dispatch:
        fn(state: &mut dyn Any, object: &Object, opcode: u16, args: &mut Reader<'_>) -> Result,
    pub destroyed: fn(state: &mut dyn Any, object: &Object),
}

impl Vtable {
    /// For interfaces that have no requests.
    pub const NO_REQUESTS: Vtable = Vtable {
        dispatch: |_, object, opcode, _| Err(object.invalid_method(opcode)),
        destroyed: |_, _| {},
    };
}

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Display,
    Registry,
    User(Vtable),
    /// The object no longer exists for the compositor, but the client may
    /// not know yet: requests to it are discarded instead of being errors.
    Dead,
}

pub(crate) struct Entry {
    pub interface: &'static Interface,
    pub version: u32,
    pub sequence: u64,
    pub kind: Kind,
}

pub(crate) struct Conn {
    pub io: Io,
    pub objects: HashMap<u32, Entry>,
    next_sequence: u64,
    next_server_id: u32,
    free_server_ids: Vec<u32>,
    dead_server_ids: VecDeque<u32>,
    pub registries: Vec<u32>,
    pub closing: bool,
    debug: bool,
}

/// How far a client is trusted, which decides the globals it is told
/// of: each is for those trusted at least so far.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Trust {
    /// In a sandbox: told of what every client is, and of what the
    /// compositor asks the user before it lets the client have.
    Sandboxed,
    /// Told of everything.
    Full,
}

pub(crate) struct ClientInner {
    id: ClientId,
    pub trust: Trust,
    pub conn: RefCell<Conn>,
}

/// One connected client: its buffers and object table.
///
/// Reading from and writing to the socket is driven from outside through
/// [`Client::recv`] and [`Client::flush`]; the client does not own the socket.
#[derive(Clone)]
pub struct Client(pub(crate) Rc<ClientInner>);

impl Conn {
    fn is_live(&self, id: u32, sequence: u64) -> bool {
        self.objects
            .get(&id)
            .is_some_and(|entry| entry.sequence == sequence && !matches!(entry.kind, Kind::Dead))
    }

    pub fn write_message(
        &mut self,
        client: ClientId,
        interface: &Interface,
        id: u32,
        opcode: u16,
        write: impl FnOnce(&mut Writer<'_>),
    ) {
        let desc = &interface.events[usize::from(opcode)];
        let Some(body) = self.io.write_message(id, opcode, write) else {
            eprintln!(
                "wire: dropping oversized event {}.{}",
                interface.name, desc.name
            );
            return;
        };
        if self.debug {
            let objects = &self.objects;
            let lookup = |id| objects.get(&id).map(|entry| entry.interface.name);
            log::message(Some(client), true, interface, id, desc, body, &lookup);
        }
    }

    /// Keeps a server-allocated id out of circulation for a while.
    fn quarantine(&mut self, id: u32) {
        self.dead_server_ids.push_back(id);
        if self.dead_server_ids.len() > MAX_DEAD_SERVER_IDS
            && let Some(oldest) = self.dead_server_ids.pop_front()
        {
            self.objects.remove(&oldest);
            self.free_server_ids.push(oldest);
        }
    }
}

impl Client {
    pub(crate) fn new(id: ClientId, trust: Trust, debug: bool) -> Self {
        let mut objects = HashMap::new();
        objects.insert(
            1,
            Entry {
                interface: &desc::DISPLAY,
                version: 1,
                sequence: 0,
                kind: Kind::Display,
            },
        );
        Client(Rc::new(ClientInner {
            id,
            trust,
            conn: RefCell::new(Conn {
                io: Io::default(),
                objects,
                next_sequence: 1,
                next_server_id: SERVER_ID_START,
                free_server_ids: Vec::new(),
                dead_server_ids: VecDeque::new(),
                registries: Vec::new(),
                closing: false,
                debug,
            }),
        }))
    }

    pub fn id(&self) -> ClientId {
        self.0.id
    }

    /// How far the client is trusted.
    pub fn trust(&self) -> Trust {
        self.0.trust
    }

    /// True once the client has been sent a protocol error or was removed.
    /// No further requests are dispatched and no further events are queued.
    pub fn is_closing(&self) -> bool {
        self.0.conn.borrow().closing
    }

    /// Number of bytes queued for sending.
    pub fn pending_output(&self) -> usize {
        self.0.conn.borrow().io.pending_output()
    }

    /// Reads once from the socket without blocking. Returns the number of
    /// bytes read; zero means the peer closed the connection.
    pub fn recv(&self, socket: impl AsFd) -> io::Result<usize> {
        self.0.conn.borrow_mut().io.recv(socket)
    }

    /// Appends received bytes directly, bypassing the socket.
    pub fn feed(&self, bytes: &[u8]) {
        self.0.conn.borrow_mut().io.feed(bytes);
    }

    /// Writes queued output without blocking. Returns `true` when everything
    /// was written, `false` when the socket would block.
    pub fn flush(&self, socket: impl AsFd) -> io::Result<bool> {
        self.0.conn.borrow_mut().io.flush(socket)
    }

    /// Takes the queued output bytes, bypassing the socket.
    pub fn take_output(&self) -> Vec<u8> {
        self.0.conn.borrow_mut().io.take_output()
    }

    /// Sends `wl_display.error` and stops processing this client. The caller
    /// is expected to flush and then drop the connection.
    pub fn post_error(&self, error: Error) {
        let mut conn = self.0.conn.borrow_mut();
        if conn.closing {
            return;
        }
        conn.write_message(self.0.id, &desc::DISPLAY, 1, 0, |m| {
            m.object(Some(error.object_id));
            m.uint(error.code);
            m.string(Some(&error.message));
        });
        conn.closing = true;
    }

    pub(crate) fn take_message(&self) -> Result<Option<(u32, u16, Vec<u8>)>> {
        let mut conn = self.0.conn.borrow_mut();
        if conn.closing {
            return Ok(None);
        }
        conn.io.take_message().map_err(|bad| Error {
            object_id: bad.id,
            code: display_error::INVALID_METHOD,
            message: format!("invalid message size {}", bad.size),
        })
    }

    pub(crate) fn interface_name(&self, id: u32) -> Option<&'static str> {
        let conn = self.0.conn.borrow();
        conn.objects.get(&id).map(|entry| entry.interface.name)
    }

    pub(crate) fn debug(&self) -> bool {
        self.0.conn.borrow().debug
    }

    pub(crate) fn make_object(&self, id: u32, entry: &Entry) -> Object {
        Object {
            client: self.clone(),
            id,
            version: entry.version,
            sequence: entry.sequence,
            interface: entry.interface,
        }
    }

    /// Looks up a live object by id.
    pub fn object(&self, id: u32) -> Option<Object> {
        let conn = self.0.conn.borrow();
        conn.objects
            .get(&id)
            .filter(|entry| !matches!(entry.kind, Kind::Dead))
            .map(|entry| self.make_object(id, entry))
    }

    /// Registers an object under an id chosen by the client.
    pub(crate) fn register(
        &self,
        id: u32,
        interface: &'static Interface,
        version: u32,
        kind: Kind,
    ) -> Result<Object> {
        let mut conn = self.0.conn.borrow_mut();
        if id == 0 || id >= SERVER_ID_START || conn.objects.contains_key(&id) {
            return Err(Error {
                object_id: 1,
                code: display_error::INVALID_OBJECT,
                message: format!("invalid new id {id}"),
            });
        }
        let sequence = conn.next_sequence;
        conn.next_sequence += 1;
        let entry = Entry {
            interface,
            version,
            sequence,
            kind,
        };
        let object = self.make_object(id, &entry);
        conn.objects.insert(id, entry);
        Ok(object)
    }

    /// Checks that a client-chosen id is free, without creating an object.
    pub(crate) fn check_new_id(&self, id: u32) -> Result {
        let conn = self.0.conn.borrow();
        if id == 0 || id >= SERVER_ID_START || conn.objects.contains_key(&id) {
            return Err(Error {
                object_id: 1,
                code: display_error::INVALID_OBJECT,
                message: format!("invalid new id {id}"),
            });
        }
        Ok(())
    }

    /// Takes an object out of use. `requested` says that the client asked
    /// for it with a destructor request, so both sides agree that the object
    /// is gone. Returns the entry if the object was live until now.
    fn release(&self, id: u32, sequence: u64, requested: bool) -> Option<Entry> {
        let mut conn = self.0.conn.borrow_mut();
        let entry = conn.objects.get(&id)?;
        if entry.sequence != sequence {
            return None;
        }
        let was_dead = matches!(entry.kind, Kind::Dead);
        if was_dead && !requested {
            return None;
        }
        if id >= SERVER_ID_START && !requested {
            // The client does not know yet and may still send requests.
            let entry = conn.objects.get_mut(&id)?;
            let kind = std::mem::replace(&mut entry.kind, Kind::Dead);
            let live = Entry { kind, ..*entry };
            conn.quarantine(id);
            return Some(live);
        }
        let entry = conn.objects.remove(&id)?;
        conn.registries.retain(|&registry| registry != id);
        if id >= SERVER_ID_START {
            conn.dead_server_ids.retain(|&dead| dead != id);
            conn.free_server_ids.push(id);
        } else if !conn.closing {
            conn.write_message(self.0.id, &desc::DISPLAY, 1, 1, |m| m.uint(id));
        }
        (!was_dead).then_some(entry)
    }

    /// Consumes a request sent to an object that is already dead: its file
    /// descriptors are closed and the objects it creates are born dead.
    pub(crate) fn discard(&self, object: &Object, desc: &MessageDesc, body: &[u8]) -> Result {
        let malformed = |what: &str| Error {
            object_id: object.id,
            code: display_error::INVALID_METHOD,
            message: format!("malformed message: {what}"),
        };
        let found = scan(desc.signature, body).map_err(malformed)?;
        {
            let mut conn = self.0.conn.borrow_mut();
            if conn.io.in_fds.len() < found.fds {
                return Err(malformed("missing file descriptor"));
            }
            conn.io.in_fds.drain(..found.fds);
        }
        for (id, interface) in found.new_ids {
            let interface = interface.ok_or_else(|| malformed("new id of unknown interface"))?;
            self.register(id, interface, object.version, Kind::Dead)?;
        }
        if desc.destructor {
            self.release(object.id, object.sequence, true);
        }
        Ok(())
    }
}

/// An untyped handle to a protocol object. Generated handle types wrap this.
///
/// Handles stay valid as values after the object is destroyed or the client
/// disconnects; sending events through a dead handle does nothing.
#[derive(Clone)]
pub struct Object {
    client: Client,
    id: u32,
    version: u32,
    sequence: u64,
    interface: &'static Interface,
}

impl Object {
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn interface(&self) -> &'static Interface {
        self.interface
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub(crate) fn key(&self) -> ObjectKey {
        (self.client.0.id, self.id, self.sequence)
    }

    pub fn is_alive(&self) -> bool {
        let conn = self.client.0.conn.borrow();
        !conn.closing && conn.is_live(self.id, self.sequence)
    }

    /// Queues an event on this object.
    pub fn send(&self, opcode: u16, write: impl FnOnce(&mut Writer<'_>)) {
        let mut conn = self.client.0.conn.borrow_mut();
        if conn.closing || !conn.is_live(self.id, self.sequence) {
            return;
        }
        conn.write_message(self.client.0.id, self.interface, self.id, opcode, write);
    }

    /// Destroys the object and runs its `destroyed` hook.
    ///
    /// The client is told at once when it allocated the id. For an object
    /// the server allocated the protocol has to tell it, usually with a
    /// destructor event; requests the client sends before it finds out are
    /// discarded.
    pub fn destroy(&self, state: &mut dyn Any) {
        self.finish(state, false);
    }

    /// Destroys the object after a destructor request. Used by generated code.
    pub fn destroy_requested(&self, state: &mut dyn Any) {
        self.finish(state, true);
    }

    fn finish(&self, state: &mut dyn Any, requested: bool) {
        if let Some(Entry {
            kind: Kind::User(vtable),
            ..
        }) = self.client.release(self.id, self.sequence, requested)
        {
            (vtable.destroyed)(state, self);
        }
    }

    /// Destroys the object without running its `destroyed` hook. Used after
    /// destructor events, where no state is at hand.
    pub fn destroy_silent(&self) {
        self.client.release(self.id, self.sequence, false);
    }

    /// Creates an object with a server-allocated id, to be announced to the
    /// client in an event on this object.
    pub fn create_server_object(&self, interface: &'static Interface, vtable: Vtable) -> Object {
        let mut conn = self.client.0.conn.borrow_mut();
        let id = conn.free_server_ids.pop().unwrap_or_else(|| {
            let id = conn.next_server_id;
            conn.next_server_id += 1;
            id
        });
        let sequence = conn.next_sequence;
        conn.next_sequence += 1;
        let entry = Entry {
            interface,
            version: self.version,
            sequence,
            kind: Kind::User(vtable),
        };
        let object = self.client.make_object(id, &entry);
        if !conn.closing {
            conn.objects.insert(id, entry);
        }
        object
    }

    /// A protocol error on this object.
    pub fn error(&self, code: u32, message: impl Into<String>) -> Error {
        Error {
            object_id: self.id,
            code,
            message: message.into(),
        }
    }

    pub fn invalid_method(&self, opcode: u16) -> Error {
        Error {
            object_id: self.id,
            code: display_error::INVALID_METHOD,
            message: format!(
                "invalid method {opcode} on {}#{}",
                self.interface.name, self.id
            ),
        }
    }
}

impl PartialEq for Object {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Object {}

impl Hash for Object {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

impl fmt::Debug for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.interface.name, self.id)
    }
}
