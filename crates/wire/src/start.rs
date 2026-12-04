//! What every client does: connecting to the compositor the environment
//! names, finding out what it offers, sending what it asks and reading
//! what comes, and waiting for the compositor to have answered. Nothing
//! here knows of any protocol beyond `wl_display` and `wl_registry`,
//! which every connection has.

use std::io;
use std::ops::RangeInclusive;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use rustix::event::{PollFd, PollFlags, poll};

use crate::connection::{Connection, ConnectionError, Proxy, ProxyType, RawEvent};
use crate::desc;

/// Connects to the compositor `WAYLAND_DISPLAY` names (`wayland-0` when
/// it is not set): the socket at that path when it is a whole one, else
/// the one of that name in `XDG_RUNTIME_DIR`, as libwayland finds it.
///
/// A socket handed over in `WAYLAND_SOCKET` is not taken: nothing that
/// uses this is started so.
pub fn connect() -> io::Result<UnixStream> {
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
    let mut path = PathBuf::from(&display);
    if !path.is_absolute() {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is not set"))?;
        path = PathBuf::from(runtime).join(display);
    }
    UnixStream::connect(path)
}

impl From<ConnectionError> for io::Error {
    fn from(error: ConnectionError) -> Self {
        io::Error::other(error)
    }
}

impl Connection {
    /// Sends everything queued, then hands `handle` whatever comes until
    /// the compositor has answered all of it. It waits on the socket, so
    /// it is for when nothing else is waiting on the program: while it
    /// starts, or finds something out before going on.
    ///
    /// What comes after the answer stays queued, for
    /// [`Connection::next_event`] to give.
    pub fn roundtrip(
        &self,
        socket: impl AsFd,
        mut handle: impl FnMut(RawEvent) -> io::Result<()>,
    ) -> io::Result<()> {
        let socket = socket.as_fd();
        let display = self.display();
        let done = display.create(&desc::CALLBACK, 1);
        display.send(0, |m| m.new_id(done.id()));
        self.send_all(socket)?;
        loop {
            while let Some(raw) = self.next_event()? {
                if *raw.proxy() == done {
                    return Ok(());
                }
                handle(raw)?;
            }
            wait(socket, PollFlags::IN)?;
            self.read(socket)?;
        }
    }

    /// Writes everything queued, waiting while the socket is full. What a
    /// client asks is little, and what was asked and not sent would never
    /// be answered.
    pub fn send_all(&self, socket: impl AsFd) -> io::Result<()> {
        let socket = socket.as_fd();
        while !self.flush(socket)? {
            wait(socket, PollFlags::OUT)?;
        }
        Ok(())
    }

    /// Reads what has come, without waiting: nothing having come is not
    /// an error, the compositor having closed the connection is.
    pub fn read(&self, socket: impl AsFd) -> io::Result<()> {
        match self.recv(socket) {
            Ok(0) => {
                let closed = "the compositor closed the connection";
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, closed))
            }
            Ok(_) => Ok(()),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

/// Waits until the socket is ready as `flags` say, or a signal came.
fn wait(socket: impl AsFd, flags: PollFlags) -> io::Result<()> {
    match poll(&mut [PollFd::new(&socket, flags)], None) {
        Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// A global the compositor offers: its name, interface and version.
#[derive(Clone, Debug)]
pub struct Global {
    pub name: u32,
    pub interface: String,
    pub version: u32,
}

/// The globals the compositor offered when asked, with the registry they
/// are bound through. Those it offers or takes back later come as
/// `wl_registry` events on [`Globals::registry`], like any others.
pub struct Globals {
    registry: Proxy,
    offered: Vec<Global>,
}

impl Globals {
    /// Asks the compositor for its globals, and waits for all of them.
    pub fn fetch(conn: &Connection, socket: impl AsFd) -> io::Result<Self> {
        let display = conn.display();
        let registry = display.create(&desc::REGISTRY, 1);
        display.send(1, |m| m.new_id(registry.id()));
        let mut offered = Vec::new();
        // Nothing but the registry has been made, so nothing else speaks.
        conn.roundtrip(socket, |raw| {
            if *raw.proxy() == registry && raw.opcode() == 0 {
                let mut args = raw.args();
                offered.push(Global {
                    name: args.uint()?,
                    interface: args.string()?,
                    version: args.uint()?,
                });
            }
            Ok(())
        })?;
        Ok(Self { registry, offered })
    }

    pub fn registry(&self) -> &Proxy {
        &self.registry
    }

    pub fn offered(&self) -> &[Global] {
        &self.offered
    }

    /// Binds the first global of `T`'s interface at the highest of
    /// `versions` it has; `None` when there is none, or only older ones.
    pub fn bind<T: ProxyType>(&self, versions: RangeInclusive<u32>) -> Option<T> {
        let global = self.offered.iter().find(|g| self.fits::<T>(g, &versions))?;
        Some(self.bind_global(global, *versions.end()))
    }

    /// Binds every global of `T`'s interface that has one of `versions`,
    /// each with its name, to know it by when it is taken back.
    pub fn bind_all<T: ProxyType>(&self, versions: RangeInclusive<u32>) -> Vec<(u32, T)> {
        let fitting = self.offered.iter().filter(|g| self.fits::<T>(g, &versions));
        let bound = fitting.map(|g| (g.name, self.bind_global(g, *versions.end())));
        bound.collect()
    }

    fn fits<T: ProxyType>(&self, global: &Global, versions: &RangeInclusive<u32>) -> bool {
        global.interface == T::interface().name && global.version >= *versions.start()
    }

    /// Binds `global` at `most`, or at its own version where that is lower.
    fn bind_global<T: ProxyType>(&self, global: &Global, most: u32) -> T {
        let interface = T::interface();
        let version = global.version.min(most);
        let created = self.registry.create(interface, version);
        self.registry.send(0, |m| {
            m.uint(global.name);
            m.string(Some(interface.name));
            m.uint(version);
            m.new_id(created.id());
        });
        T::from_proxy(created)
    }
}
