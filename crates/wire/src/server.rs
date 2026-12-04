use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::Rc;

use crate::client::{Client, ClientId, Kind, Trust};
use crate::codec::Reader;
use crate::desc::{self, Interface};
use crate::error::{Error, Result, display_error};
use crate::{Handles, log};

/// The name under which a global is advertised in `wl_registry`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct GlobalName(pub u32);

/// Called when a client binds a global of interface `I`. This is the place
/// to send the initial events of the new object.
pub trait Bind<I>: 'static {
    fn bind(&mut self, this: &I, global: GlobalName) -> Result {
        let _ = (this, global);
        Ok(())
    }
}

type BindFn = Rc<dyn Fn(&mut dyn Any, &Client, u32, u32, GlobalName) -> Result>;

struct Global {
    name: GlobalName,
    interface: &'static Interface,
    version: u32,
    /// Those trusted less are not told of it, and cannot bind it.
    for_trust: Trust,
    bind: BindFn,
}

impl Global {
    fn seen_by(&self, client: &Client) -> bool {
        client.trust() >= self.for_trust
    }
}

struct Inner {
    globals: Vec<Global>,
    next_global: u32,
    clients: HashMap<ClientId, Client>,
    next_client: u64,
    serial: u32,
    debug: bool,
}

/// The set of clients and globals, for a compositor whose state type is `S`.
///
/// This is a cheaply clonable handle, so the state can keep one to add and
/// remove globals while the main loop uses another to dispatch.
pub struct Server<S> {
    inner: Rc<RefCell<Inner>>,
    _marker: PhantomData<fn(&mut S)>,
}

impl<S> Clone for Server<S> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            _marker: PhantomData,
        }
    }
}

impl<S: 'static> Default for Server<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: 'static> Server<S> {
    pub fn new() -> Self {
        Self {
            inner: Rc::new(RefCell::new(Inner {
                globals: Vec::new(),
                next_global: 1,
                clients: HashMap::new(),
                next_client: 1,
                serial: 0,
                debug: log::enabled_by_env("server"),
            })),
            _marker: PhantomData,
        }
    }

    /// Turns wire logging on or off for clients connecting from now on.
    pub fn set_debug(&self, debug: bool) {
        self.inner.borrow_mut().debug = debug;
    }

    pub fn next_serial(&self) -> u32 {
        let mut inner = self.inner.borrow_mut();
        inner.serial = inner.serial.wrapping_add(1);
        inner.serial
    }

    /// Advertises a global. Clients may bind it at any version up to `version`.
    pub fn add_global<I>(&self, version: u32) -> GlobalName
    where
        I: Handles<S>,
        S: Bind<I>,
    {
        self.add_global_for::<I>(version, Trust::Sandboxed)
    }

    /// Advertises a global to the clients trusted at least so far; for
    /// the others it is not there at all.
    pub fn add_global_for<I>(&self, version: u32, for_trust: Trust) -> GlobalName
    where
        I: Handles<S>,
        S: Bind<I>,
    {
        let interface = I::interface();
        assert!(
            (1..=interface.version).contains(&version),
            "{} has no version {version}",
            interface.name
        );
        let bind: BindFn = Rc::new(|state, client, id, version, name| {
            let object = client.register(id, I::interface(), version, Kind::User(I::vtable()))?;
            let state = state.downcast_mut::<S>().expect("state type mismatch");
            state.bind(&I::from_object(object), name)
        });
        let mut inner = self.inner.borrow_mut();
        let name = GlobalName(inner.next_global);
        inner.next_global += 1;
        let global = Global {
            name,
            interface,
            version,
            for_trust,
            bind,
        };
        for client in inner
            .clients
            .values()
            .filter(|client| global.seen_by(client))
        {
            let mut conn = client.0.conn.borrow_mut();
            for registry in conn.registries.clone() {
                conn.write_message(client.id(), &desc::REGISTRY, registry, 0, |m| {
                    m.uint(name.0);
                    m.string(Some(interface.name));
                    m.uint(version);
                });
            }
        }
        inner.globals.push(global);
        name
    }

    pub fn remove_global(&self, name: GlobalName) {
        let mut inner = self.inner.borrow_mut();
        let Some(at) = inner.globals.iter().position(|global| global.name == name) else {
            return;
        };
        let global = inner.globals.remove(at);
        for client in inner
            .clients
            .values()
            .filter(|client| global.seen_by(client))
        {
            let mut conn = client.0.conn.borrow_mut();
            for registry in conn.registries.clone() {
                conn.write_message(client.id(), &desc::REGISTRY, registry, 1, |m| {
                    m.uint(name.0)
                });
            }
        }
    }

    pub fn add_client(&self) -> Client {
        self.add_client_with(Trust::Full)
    }

    /// Adds a client trusted only so far.
    pub fn add_client_with(&self, trust: Trust) -> Client {
        let mut inner = self.inner.borrow_mut();
        let id = ClientId(inner.next_client);
        inner.next_client += 1;
        let client = Client::new(id, trust, inner.debug);
        inner.clients.insert(id, client.clone());
        client
    }

    pub fn client(&self, id: ClientId) -> Option<Client> {
        self.inner.borrow().clients.get(&id).cloned()
    }

    /// Destroys every object of the client, newest first, running the
    /// `destroyed` hooks, and forgets the client.
    pub fn remove_client(&self, client: &Client, state: &mut S) {
        self.inner.borrow_mut().clients.remove(&client.id());
        let mut objects: Vec<_> = {
            let mut conn = client.0.conn.borrow_mut();
            conn.closing = true;
            conn.registries.clear();
            conn.io.in_fds.clear();
            let ids: Vec<u32> = conn.objects.keys().copied().collect();
            ids.into_iter()
                .filter_map(|id| {
                    conn.objects
                        .remove(&id)
                        .map(|entry| (client.make_object(id, &entry), entry))
                })
                .collect()
        };
        objects.sort_by_key(|(_, entry)| std::cmp::Reverse(entry.sequence));
        for (object, entry) in objects {
            if let Kind::User(vtable) = entry.kind {
                (vtable.destroyed)(state, &object);
            }
        }
    }

    /// Decodes and handles every complete request the client has buffered.
    /// A protocol error is posted to the client and ends processing.
    pub fn dispatch(&self, client: &Client, state: &mut S) {
        loop {
            let result = match client.take_message() {
                Ok(None) => return,
                Ok(Some((id, opcode, body))) => self.dispatch_one(client, state, id, opcode, &body),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                client.post_error(error);
                return;
            }
        }
    }

    fn dispatch_one(
        &self,
        client: &Client,
        state: &mut S,
        id: u32,
        opcode: u16,
        body: &[u8],
    ) -> Result {
        let found = {
            let conn = client.0.conn.borrow();
            conn.objects
                .get(&id)
                .map(|entry| (client.make_object(id, entry), entry.kind))
        };
        let Some((object, kind)) = found else {
            return Err(Error {
                object_id: 1,
                code: display_error::INVALID_OBJECT,
                message: format!("invalid object {id}"),
            });
        };
        let interface = object.interface();
        let desc = interface
            .requests
            .get(usize::from(opcode))
            .filter(|desc| desc.since <= object.version());
        let Some(desc) = desc else {
            return Err(object.invalid_method(opcode));
        };
        if client.debug() {
            let lookup = |id| client.interface_name(id);
            log::message(Some(client.id()), false, interface, id, desc, body, &lookup);
        }
        let mut args = Reader::new(client, id, body);
        match kind {
            Kind::Dead => client.discard(&object, desc, body),
            Kind::User(vtable) => (vtable.dispatch)(state, &object, opcode, &mut args),
            Kind::Display => self.display_request(client, opcode, &mut args),
            Kind::Registry => self.registry_bind(client, state, id, &mut args),
        }
    }

    fn display_request(&self, client: &Client, opcode: u16, args: &mut Reader<'_>) -> Result {
        let new_id = args.uint()?;
        args.finish()?;
        if opcode == 0 {
            // sync: the callback fires at once and is destroyed by doing so,
            // so it never needs an entry in the object table.
            client.check_new_id(new_id)?;
            let serial = self.next_serial();
            let mut conn = client.0.conn.borrow_mut();
            conn.write_message(client.id(), &desc::CALLBACK, new_id, 0, |m| m.uint(serial));
            conn.write_message(client.id(), &desc::DISPLAY, 1, 1, |m| m.uint(new_id));
        } else {
            client.register(new_id, &desc::REGISTRY, 1, Kind::Registry)?;
            let inner = self.inner.borrow();
            let mut conn = client.0.conn.borrow_mut();
            conn.registries.push(new_id);
            for global in inner.globals.iter().filter(|global| global.seen_by(client)) {
                conn.write_message(client.id(), &desc::REGISTRY, new_id, 0, |m| {
                    m.uint(global.name.0);
                    m.string(Some(global.interface.name));
                    m.uint(global.version);
                });
            }
        }
        Ok(())
    }

    fn registry_bind(
        &self,
        client: &Client,
        state: &mut S,
        registry: u32,
        args: &mut Reader<'_>,
    ) -> Result {
        let name = args.uint()?;
        let interface = args.str()?;
        let version = args.uint()?;
        let new_id = args.uint()?;
        args.finish()?;
        let error = |message: String| Error {
            object_id: registry,
            code: 0,
            message,
        };
        let bind = {
            let inner = self.inner.borrow();
            let found = inner.globals.iter().find(|global| global.name.0 == name);
            let Some(global) = found.filter(|global| global.seen_by(client)) else {
                return Err(error(format!("invalid global {interface} ({name})")));
            };
            if global.interface.name != interface {
                return Err(error(format!(
                    "invalid interface for global {name}: have {}, wanted {interface}",
                    global.interface.name
                )));
            }
            if version == 0 || version > global.version {
                return Err(error(format!(
                    "invalid version for global {interface} ({name}): have {}, wanted {version}",
                    global.version
                )));
            }
            global.bind.clone()
        };
        bind(state, client, new_id, version, GlobalName(name))
    }
}
