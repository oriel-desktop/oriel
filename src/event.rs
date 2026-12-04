//! The main loop: the only place that touches [`State`], and the only
//! one that waits. What it waits on is descriptors, all on one epoll,
//! and the next time something is due.

use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rustix::buffer::spare_capacity;
use rustix::event::Timespec;
use rustix::event::epoll::{self, EventData, EventFlags};
use rustix::io::Errno;
use rustix::process::Pid;
use signal_hook::consts::{SIGINT, SIGTERM};
use wire::{Client, ClientId, Server, Trust};

use crate::apps::Apps;
use crate::backend::drm::{self, Drm};
use crate::backend::nested::Nested;
use crate::backend::{Backend, Headless};
use crate::config::Config;
use crate::geometry::{Scale, Size};
use crate::ipc::{self, Peer};
use crate::protocol::security_context::{Listener, Sandbox};
use crate::render::Renderer;
use crate::settings::Settings;
use crate::state::State;

/// A client that lets this much output pile up unread is disconnected.
const MAX_PENDING_OUTPUT: usize = 4 << 20;
/// The refresh interval of the headless backend.
const HEADLESS_REFRESH: Duration = Duration::from_micros(16_667);
/// How long a socket is left alone after a connection to it could not
/// be taken.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum BackendKind {
    /// No window anywhere; frames are drawn and thrown away.
    Headless,
    /// A window on the compositor named by `WAYLAND_DISPLAY`.
    Nested,
    /// A monitor, from a text console.
    Drm,
}

pub struct Options {
    pub backend: BackendKind,
    /// The size of each output in logical pixels, where the backend
    /// leaves a choice.
    pub size: Size,
    /// How many outputs there are, where the backend makes them up.
    pub outputs: u32,
    /// Stop on its own after this many seconds: a way back when trying the
    /// compositor on real hardware goes wrong.
    pub exit_after: Option<u64>,
    /// What the configuration file decides.
    pub config: Config,
    /// What is decided for each output, with the scale the command line
    /// has for all of them where it has one.
    pub settings: Settings,
    /// The name of the socket clients connect to.
    pub display: Option<String>,
}

/// What a connection made to a socket is.
#[derive(Clone)]
enum Accepts {
    /// A Wayland client, in the sandbox whose socket it is, if it is
    /// one's.
    Client(Option<Rc<Sandbox>>),
    /// One to the compositor's own socket.
    Ipc,
}

/// Something that is waited on.
enum Source {
    Listener(UnixListener, Accepts),
    /// Tells, by anything at all happening to it, that the sandbox
    /// whose socket is waited on under the key is done.
    SandboxEnd {
        _close: OwnedFd,
        listening: u64,
    },
    Client(ClientId),
    /// The host compositor of the nested backend.
    Host,
    /// A descriptor of the DRM backend.
    Device {
        _fd: OwnedFd,
        source: drm::Source,
    },
    /// Written to when a signal to stop arrives.
    Signal {
        _read: UnixStream,
    },
    /// Where the kernel says that points of timelines that commits wait
    /// for are reached; the descriptor is the state's.
    Points,
    /// A connection that is not Wayland, and what it waits for.
    Peer(Peer, EventFlags),
}

/// Something that is done at a time.
enum Timer {
    Exit,
    /// One refresh interval of the headless backend has passed.
    Tick,
    /// A socket that was left alone is listened on again.
    Resume(u64),
    /// A connection to the compositor's own socket has something to do
    /// over time, and the time for the next of it has come.
    Peer(u64),
}

/// Everything the loop waits on.
struct Waits {
    epoll: OwnedFd,
    /// What each key the epoll hands back stands for. A key is never
    /// used twice, so one that outlives its source finds nothing.
    sources: HashMap<u64, Source>,
    keys: u64,
    timers: Vec<(Instant, Timer)>,
}

impl Waits {
    fn new() -> io::Result<Self> {
        Ok(Self {
            epoll: epoll::create(epoll::CreateFlags::CLOEXEC)?,
            sources: HashMap::new(),
            keys: 0,
            timers: Vec::new(),
        })
    }

    /// Waits on a descriptor, under the key returned. The waiting ends
    /// with the descriptor.
    fn watch(&mut self, fd: impl AsFd, flags: EventFlags) -> io::Result<u64> {
        self.keys += 1;
        epoll::add(&self.epoll, fd, EventData::new_u64(self.keys), flags)?;
        Ok(self.keys)
    }

    fn listen(&mut self, socket: UnixListener, accepts: Accepts) -> io::Result<u64> {
        socket.set_nonblocking(true)?;
        let key = self.watch(&socket, EventFlags::IN)?;
        self.sources.insert(key, Source::Listener(socket, accepts));
        Ok(key)
    }

    /// Listens for the clients of a sandbox, until the descriptor that
    /// tells when it is done hangs up.
    fn listen_sandboxed(&mut self, listener: Listener) -> io::Result<()> {
        let Listener {
            socket,
            close,
            sandbox,
        } = listener;
        let listening = self.listen(socket, Accepts::Client(Some(sandbox)))?;
        // Nothing is ever to be sent over it, so anything at all that
        // happens to it is the end.
        match self.watch(&close, EventFlags::IN) {
            Ok(key) => {
                let end = Source::SandboxEnd {
                    _close: close,
                    listening,
                };
                self.sources.insert(key, end);
            }
            Err(err) => {
                self.sources.remove(&listening);
                return Err(err);
            }
        }
        Ok(())
    }

    /// Has SIGINT and SIGTERM written to a socket that is waited on.
    fn signals(&mut self) -> io::Result<()> {
        let (read, write) = UnixStream::pair()?;
        for signal in [SIGINT, SIGTERM] {
            signal_hook::low_level::pipe::register(signal, write.try_clone()?)?;
        }
        let key = self.watch(&read, EventFlags::IN)?;
        self.sources.insert(key, Source::Signal { _read: read });
        Ok(())
    }

    fn after(&mut self, delay: Duration, timer: Timer) {
        self.timers.push((Instant::now() + delay, timer));
    }
}

/// Asks for something else of a descriptor that is waited on.
fn rewatch(epoll: &OwnedFd, fd: impl AsFd, key: u64, flags: EventFlags) {
    if let Err(err) = epoll::modify(epoll, fd, EventData::new_u64(key), flags) {
        tracing::warn!("cannot change what is waited for: {err}");
    }
}

/// The process that made a connection, as the kernel tells it.
fn peer_pid(stream: &UnixStream) -> Option<Pid> {
    let peer = rustix::net::sockopt::socket_peercred(stream).ok()?;
    Some(peer.pid)
}

struct Connection {
    client: Client,
    stream: UnixStream,
    key: u64,
    /// Its socket was full, and is waited on for room.
    blocked: bool,
}

struct MainLoop {
    waits: Waits,
    server: Server<State>,
    state: State,
    connections: HashMap<ClientId, Connection>,
}

/// Tells systemd, where it started the compositor as a service of
/// `Type=notify`, that it is ready: the sockets listen and the outputs
/// are there, so what is to start after it can connect now. Elsewhere
/// there is no one to tell.
fn tell_systemd_ready() {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    // A name that starts with @ is in the abstract namespace.
    let addr = match path.as_bytes().strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name),
        None => SocketAddr::from_pathname(&path),
    };
    let told = addr.and_then(|addr| UnixDatagram::unbound()?.send_to_addr(b"READY=1", &addr));
    if let Err(err) = told {
        tracing::warn!("could not tell systemd the compositor is ready: {err}");
    }
}

pub fn run(listener: UnixListener, options: Options) -> io::Result<()> {
    let mut waits = Waits::new()?;
    waits.listen(listener, Accepts::Client(None))?;
    waits.signals()?;

    let server = Server::new();
    // The DRM backend decides which device the renderer works on.
    let card = options.config.gpu.card.as_deref();
    let mut drm = match options.backend {
        BackendKind::Drm => Some(Drm::open(card)?),
        _ => None,
    };
    let renderer = match drm.as_mut().map(|(_, device)| device.try_clone()) {
        Some(device) => Renderer::on_device(device?),
        None => Renderer::new(card),
    };
    let renderer = match renderer {
        Ok(renderer) => Some(renderer),
        Err(err) if options.backend == BackendKind::Headless => {
            tracing::warn!("no renderer, nothing will be drawn: {err}");
            None
        }
        Err(err) => return Err(io::Error::other(format!("no renderer: {err}"))),
    };
    let (backend, heads) = match options.backend {
        BackendKind::Headless => {
            waits.after(HEADLESS_REFRESH, Timer::Tick);
            let mut headless = Headless::default();
            let mut heads = Vec::new();
            for _ in 0..options.outputs.max(1) {
                heads.push(headless.add(options.size, Scale::ONE));
            }
            (Backend::Headless(headless), heads)
        }
        BackendKind::Nested => {
            let nested = Nested::connect(options.size, options.outputs.max(1), &options.settings)?;
            let key = waits.watch(nested.stream(), EventFlags::IN)?;
            waits.sources.insert(key, Source::Host);
            let heads = nested.heads();
            (Backend::Nested(Box::new(nested)), heads)
        }
        BackendKind::Drm => {
            let (drm, _) = drm.take().expect("opened above");
            for source in drm.sources() {
                // The descriptor is shared with a library that may rely
                // on it being blocking, so its mode is left alone: it
                // is only ever waited on here.
                let fd = drm.watch(source)?;
                let key = waits.watch(&fd, EventFlags::IN)?;
                waits
                    .sources
                    .insert(key, Source::Device { _fd: fd, source });
            }
            let heads = drm.heads();
            (Backend::Drm(Box::new(drm)), heads)
        }
    };
    if let Some(seconds) = options.exit_after {
        waits.after(Duration::from_secs(seconds), Timer::Exit);
    }
    let socket = options.display.as_deref().and_then(ipc::path);
    let socket = socket.filter(|path| match ipc::listen(path) {
        Ok(listener) => waits.listen(listener, Accepts::Ipc).is_ok(),
        Err(err) => {
            tracing::warn!("{}: {err}", path.display());
            false
        }
    });
    let (config, settings) = (options.config.clone(), options.settings.clone());
    let mut state = State::with_config(&server, renderer, backend, heads, config, settings);
    state.apps = Apps::of_system();
    if let Some(socket) = &socket {
        // Beside the socket those who read them ask at.
        state.icons.write_into(socket.with_extension("icons"));
    }
    // On a host compositor Super belongs to the host.
    state.seat.alt_is_main = !matches!(state.backend, Backend::Drm(_));
    let mut main = MainLoop {
        waits,
        server,
        state,
        connections: HashMap::new(),
    };
    if let Some(wakeup) = main.state.syncobjs.wakeup() {
        let key = main.waits.watch(wakeup, EventFlags::IN)?;
        main.waits.sources.insert(key, Source::Points);
    }
    // The devices libinput found while starting up are waiting to be
    // announced, without its descriptor saying so.
    main.device(drm::Source::Input);
    tell_systemd_ready();
    let ended = main.run();
    if let Some(path) = &socket {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir_all(path.with_extension("icons"));
    }
    ended
}

impl MainLoop {
    fn run(&mut self) -> io::Result<()> {
        let mut ready = Vec::with_capacity(64);
        self.end_round();
        while self.state.running {
            self.wait(&mut ready)?;
            // One round: what is due and everything that is ready, then
            // a single frame and a single flush for all clients.
            self.wake(Instant::now());
            for event in ready.drain(..) {
                self.ready(event.data.u64(), event.flags);
            }
            self.end_round();
        }
        Ok(())
    }

    /// Waits until something that is waited on is ready, or the state
    /// or a timer wants to be looked at.
    fn wait(&self, ready: &mut Vec<epoll::Event>) -> io::Result<()> {
        let timers = self.waits.timers.iter().map(|(at, _)| *at).min();
        let deadline = [self.state.deadline(), timers].into_iter().flatten().min();
        let timeout = deadline.map(|at| at.saturating_duration_since(Instant::now()));
        let timeout = timeout.and_then(|timeout| Timespec::try_from(timeout).ok());
        match epoll::wait(&self.waits.epoll, spare_capacity(ready), timeout.as_ref()) {
            // A signal, which its own socket tells of.
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// Does what the time has come for.
    fn wake(&mut self, now: Instant) {
        if self.state.deadline().is_some_and(|at| at <= now) {
            self.state.wake(now);
        }
        let due = |(at, _): &mut (Instant, Timer)| *at <= now;
        let due: Vec<_> = self.waits.timers.extract_if(.., due).collect();
        for (at, timer) in due {
            match timer {
                Timer::Exit => {
                    tracing::info!("asked to stop");
                    self.state.running = false;
                }
                Timer::Tick => {
                    if let Backend::Headless(headless) = &mut self.state.backend {
                        headless.tick();
                    }
                    // Those missed while something took long are not
                    // made up for.
                    let next = (at + HEADLESS_REFRESH).max(now);
                    self.waits.timers.push((next, Timer::Tick));
                }
                Timer::Resume(key) => {
                    if let Some(Source::Listener(socket, _)) = self.waits.sources.get(&key) {
                        rewatch(&self.waits.epoll, socket, key, EventFlags::IN);
                    }
                }
                Timer::Peer(key) => self.step(key, EventFlags::empty()),
            }
        }
    }

    fn ready(&mut self, key: u64, flags: EventFlags) {
        match self.waits.sources.get(&key) {
            Some(Source::Listener(socket, accepts)) => match socket.accept() {
                Ok((stream, _)) => {
                    let accepts = accepts.clone();
                    self.accept(stream, accepts);
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) => {
                    // Typically out of file descriptors; back off instead of spinning.
                    tracing::warn!("accept failed: {err}");
                    rewatch(&self.waits.epoll, socket, key, EventFlags::empty());
                    self.waits.after(ACCEPT_BACKOFF, Timer::Resume(key));
                }
            },
            Some(&Source::SandboxEnd { listening, .. }) => {
                self.waits.sources.remove(&listening);
                self.waits.sources.remove(&key);
            }
            // Room to write is made use of when the round ends.
            Some(&Source::Client(id)) if flags != EventFlags::OUT => self.read_client(id),
            Some(Source::Client(_)) => {}
            Some(Source::Host) => {
                let Backend::Nested(nested) = &mut self.state.backend else {
                    return;
                };
                match nested.read() {
                    Ok(events) => self.state.backend_events(events),
                    Err(err) => {
                        tracing::error!("the host compositor: {err}");
                        self.state.running = false;
                    }
                }
            }
            Some(&Source::Device { source, .. }) => self.device(source),
            Some(Source::Signal { .. }) => {
                tracing::info!("asked to stop");
                self.state.running = false;
            }
            Some(Source::Peer(..)) => self.step(key, flags),
            Some(Source::Points) => self.state.points_reached(),
            // It went earlier in the round.
            None => {}
        }
    }

    fn accept(&mut self, stream: UnixStream, accepts: Accepts) {
        let peer = match accepts {
            Accepts::Client(sandbox) => return self.add_client(stream, sandbox),
            Accepts::Ipc => {
                let context = ipc::Context {
                    pid: peer_pid(&stream).map(|pid| pid.as_raw_nonzero().get()),
                    ..Default::default()
                };
                Peer::new(stream, context)
            }
        };
        let watched = peer.and_then(|peer| {
            let key = self.waits.watch(peer.stream(), EventFlags::IN)?;
            self.waits
                .sources
                .insert(key, Source::Peer(peer, EventFlags::IN));
            Ok(())
        });
        if let Err(err) = watched {
            tracing::warn!("a connection is not taken: {err}");
        }
    }

    /// Lets a connection that is not Wayland go on as far as it can.
    fn step(&mut self, key: u64, ready: EventFlags) {
        let Waits {
            epoll,
            sources,
            timers,
            ..
        } = &mut self.waits;
        let Some(Source::Peer(peer, waited)) = sources.get_mut(&key) else {
            return;
        };
        let step = peer.step(&mut self.state, ready);
        timers.retain(|(_, timer)| !matches!(timer, Timer::Peer(peer) if *peer == key));
        if let Some(at) = peer.due() {
            timers.push((at, Timer::Peer(key)));
        }
        match step {
            Some(waits) if waits == *waited => {}
            Some(waits) => {
                *waited = waits;
                rewatch(epoll, peer.stream(), key, waits);
            }
            None => {
                if let Some(Source::Peer(peer, _)) = sources.remove(&key) {
                    for &id in peer.held() {
                        self.state.let_sleep(id);
                    }
                }
            }
        }
    }

    /// Moves bytes from the socket into the client's input buffer and
    /// decodes them. Once a round, so that one that never stops sending
    /// leaves the others their turn.
    fn read_client(&mut self, id: ClientId) {
        let Some(connection) = self.connections.get(&id) else {
            return;
        };
        match connection.client.recv(&connection.stream) {
            Ok(0) => self.remove_client(id),
            Ok(_) => self.server.dispatch(&connection.client, &mut self.state),
            Err(err) if err.kind() == ErrorKind::WouldBlock => {}
            Err(_) => self.remove_client(id),
        }
    }

    /// Handles what a descriptor of the DRM backend became readable for.
    fn device(&mut self, source: drm::Source) {
        let Backend::Drm(drm) = &mut self.state.backend else {
            return;
        };
        let events = drm.dispatch(source);
        self.state.backend_events(events);
    }

    fn add_client(&mut self, stream: UnixStream, sandbox: Option<Rc<Sandbox>>) {
        let key = match self.waits.watch(&stream, EventFlags::IN) {
            Ok(key) => key,
            Err(err) => return tracing::warn!("a client is not taken: {err}"),
        };
        let pid = peer_pid(&stream);
        let trust = match sandbox {
            Some(_) => Trust::Sandboxed,
            None => Trust::Full,
        };
        let client = self.server.add_client_with(trust);
        // Whose connection it is, for when the process has to be ended.
        if let Some(pid) = pid {
            let pid = pid.as_raw_nonzero().get();
            self.state.pids.insert(client.id(), pid);
        }
        if let Some(sandbox) = sandbox {
            tracing::debug!(client = ?client.id(), ?sandbox, "the client is in a sandbox");
            self.state.security.clients.insert(client.id(), sandbox);
        }
        tracing::debug!(client = ?client.id(), "client connected");
        self.waits.sources.insert(key, Source::Client(client.id()));
        self.connections.insert(
            client.id(),
            Connection {
                client,
                stream,
                key,
                blocked: false,
            },
        );
    }

    fn remove_client(&mut self, id: ClientId) {
        self.state.pids.remove(&id);
        self.state.security.clients.remove(&id);
        if let Some(connection) = self.connections.remove(&id) {
            self.waits.sources.remove(&connection.key);
            self.server
                .remove_client(&connection.client, &mut self.state);
            tracing::debug!(client = ?id, "client disconnected");
        }
    }

    /// Begins accepting connections for the sandboxes that were made
    /// known in this round.
    fn listen_for_sandboxes(&mut self) {
        for listener in self.state.security.take_committed() {
            if let Err(err) = self.waits.listen_sandboxed(listener) {
                tracing::warn!("cannot listen for a sandbox: {err}");
            }
        }
    }

    /// Writes those that are told what happens on the compositor's own
    /// socket what the round came to.
    fn tell_listeners(&mut self) {
        let listens = |source: &Source| matches!(source, Source::Peer(peer, _) if peer.listens());
        let sources = self.waits.sources.iter();
        let listening: Vec<u64> = sources
            .filter(|(_, source)| listens(source))
            .map(|(key, _)| *key)
            .collect();
        for key in listening {
            self.step(key, EventFlags::empty());
        }
    }

    fn end_round(&mut self) {
        self.listen_for_sandboxes();
        self.state.render();
        self.tell_listeners();
        let mut dead = Vec::new();
        for (&id, connection) in &mut self.connections {
            let client = &connection.client;
            let blocked = match client.flush(&connection.stream) {
                Ok(true) => false,
                Ok(false) if client.pending_output() > MAX_PENDING_OUTPUT => {
                    tracing::warn!(client = ?id, "client is not reading, disconnecting");
                    dead.push(id);
                    continue;
                }
                // The socket is full: the rest goes out in the round
                // that its having room again begins.
                Ok(false) => true,
                Err(_) => {
                    dead.push(id);
                    continue;
                }
            };
            if blocked != connection.blocked {
                connection.blocked = blocked;
                let room = if blocked {
                    EventFlags::OUT
                } else {
                    EventFlags::empty()
                };
                let flags = EventFlags::IN | room;
                rewatch(&self.waits.epoll, &connection.stream, connection.key, flags);
            }
            if client.is_closing() {
                // A protocol error was posted and flushed as far as possible.
                dead.push(id);
            }
        }
        for id in dead {
            self.remove_client(id);
        }
        if let Backend::Nested(nested) = &self.state.backend {
            nested.flush();
        }
    }
}
