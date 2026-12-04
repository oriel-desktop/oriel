//! The compositor's own socket, for the interface and for scripts: what
//! there is to know, what there is to be done, and what happens.
//!
//! It is at `$XDG_RUNTIME_DIR/oriel/<display>.sock`, the display being
//! the name of the Wayland socket, and programs the compositor starts
//! are told where in `ORIEL_SOCKET`.
//!
//! What is said over it is lines of JSON, one object to a line, in
//! UTF-8. A request names what it asks for under `do`, with what that
//! takes beside it, and may have an `id` of any kind, which its answer
//! has as well. Each is answered in turn, with what it comes to under
//! `ok` or with what went wrong under `err`:
//!
//! ```text
//! → {"id": 1, "do": "close", "window": 3}
//! ← {"id": 1, "ok": null}
//! → {"do": "workspace", "workspace": 40}
//! ← {"err": {"code": "failed", "message": "there is no workspace 40"}}
//! ```
//!
//! Whoever can connect may ask for anything: the socket is in the user's
//! runtime directory, which nobody else can enter, as the Wayland socket
//! is.
//!
//! The codes are `bad-request` for what makes no sense, `not-found` for
//! a window or an output that is not there, and `failed` for the rest. What a request does not
//! know of is no request; a line with nothing on it is not answered.
//!
//! After `subscribe`, a connection is also told what happens, each
//! thing a line with its name under `event`. The first are what there
//! is at that moment, told as though it had all just come; after that,
//! what changes. They come between the answers, never inside one.
//!
//! A request may do what it does over time, as a hand would: moving the
//! pointer along a path, say. It is answered once all of it is done, and
//! what comes after it on the same connection waits until then.
//!
//! What is asked for and what each answers is in `request.rs` and
//! `query.rs`; what is told in `events.rs`. Windows are known by their
//! number, workspaces by where they are in the row, counted from 0, and
//! outputs by their names.

mod events;
mod query;
mod request;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use rustix::event::epoll::EventFlags;

use crate::state::State;

pub use request::answer;

/// Which version of what is said here this is. It goes up when what was
/// said before means something else, not when more is said.
pub const PROTOCOL: u32 = 1;
/// How many times something may happen without one who listens reading
/// of it. Past that it is not listened to any more.
pub const QUEUE: usize = 64;
/// A request is no longer than this.
pub const REQUEST_LIMIT: usize = 1 << 20;

/// What is told of a connection that nothing more can be written to.
const HUNG: EventFlags = EventFlags::HUP.union(EventFlags::ERR);

/// Where the socket of a display is.
pub fn path(display: &str) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(
        PathBuf::from(runtime)
            .join("oriel")
            .join(format!("{display}.sock")),
    )
}

/// Listens at a path, taking it from one that had it before.
pub fn listen(path: &Path) -> io::Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(path);
    UnixListener::bind(path)
}

/// What one who listens is yet to be written. The state has one end and
/// puts in it what happens; the connection has the other and writes it
/// out. Either lets go of its end to be done with the other.
#[derive(Clone, Default)]
pub struct Queue(Rc<RefCell<VecDeque<Rc<str>>>>);

impl Queue {
    /// Puts in what happened, unless too much is unread already.
    fn push(&self, events: Rc<str>) -> bool {
        let mut queue = self.0.borrow_mut();
        let room = queue.len() < QUEUE;
        if room {
            queue.push_back(events);
        }
        room
    }

    /// What is to be written next.
    pub fn pop(&self) -> Option<Rc<str>> {
        self.0.borrow_mut().pop_front()
    }

    pub fn len(&self) -> usize {
        self.0.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The other end was let go of.
    pub fn is_closed(&self) -> bool {
        Rc::strong_count(&self.0) == 1
    }

    /// The queue as a way to tell its connection alone of something.
    pub fn own(&self) -> Own {
        Own(Rc::downgrade(&self.0))
    }
}

/// A way to tell one connection that listens of what is for it alone,
/// which does not keep it: once neither end has the queue, it is gone.
#[derive(Clone)]
pub struct Own(Weak<RefCell<VecDeque<Rc<str>>>>);

impl Own {
    /// Tells it of something that happened, after what it was told
    /// already, unless it is gone.
    pub fn tell(&self, event: &str, mut about: serde_json::Value) {
        if let Some(queue) = self.0.upgrade() {
            about["event"] = event.into();
            Queue(queue).push(format!("{about}\n").into());
        }
    }

    /// Whether the connection is gone, or no longer listens: one end
    /// of the queue is let go of.
    pub fn is_gone(&self) -> bool {
        self.0.strong_count() < 2
    }

    /// Whether it is the same connection's.
    pub fn is(&self, other: &Own) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

/// What the state keeps for the socket.
#[derive(Default)]
pub struct Ipc {
    /// Those that are told what happens, each by a queue of its own.
    listeners: Vec<Queue>,
    /// How things were when they were last told; nothing while nobody
    /// listens.
    told: Option<events::Told>,
    /// What happened that is no change in how things are, as the damage
    /// of a surface: the lines that tell of it, until the round is over.
    news: String,
}

impl Ipc {
    /// Whether anyone listens.
    pub fn listening(&self) -> bool {
        self.listeners.iter().any(|listener| !listener.is_closed())
    }

    /// Tells those that listen of something that happened, once the
    /// round of the main loop is over.
    pub fn tell(&mut self, event: &str, mut about: serde_json::Value) {
        if self.listeners.is_empty() {
            return;
        }
        about["event"] = event.into();
        self.news.push_str(&about.to_string());
        self.news.push('\n');
    }
}

/// Something a request does a while after it was asked.
pub type Later = Box<dyn FnOnce(&mut State)>;

/// What one connection has asked for.
#[derive(Default)]
pub struct Context {
    /// The process that connected, when that is known.
    pub pid: Option<i32>,
    /// What happens, once it asked to be told.
    pub events: Option<Queue>,
    /// What it keeps from locking and going dark ([`crate::lock`]),
    /// each by its number, until it lets go or is gone.
    pub held: Vec<u64>,
    /// What the request just answered is still to do, each thing with
    /// how long after it was asked, soonest first.
    pub later: Vec<(Duration, Later)>,
}

/// A connection to the socket. It is taken as far as it goes without
/// waiting, and then says what it waits for.
pub struct Peer {
    stream: UnixStream,
    context: Context,
    /// What was read and is no whole line yet.
    unread: Vec<u8>,
    /// What is yet to be written to it.
    out: Vec<u8>,
    /// The other end is done sending.
    ended: bool,
    /// What a request is still to do over time, each thing with when,
    /// and its answer, which waits for all of it.
    doing: VecDeque<(Instant, Later)>,
    held: Option<String>,
}

impl Peer {
    pub fn new(stream: UnixStream, context: Context) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            context,
            unread: Vec::new(),
            out: Vec::new(),
            ended: false,
            doing: VecDeque::new(),
            held: None,
        })
    }

    pub fn stream(&self) -> &UnixStream {
        &self.stream
    }

    /// Whether it is told what happens, and so is gone on with when
    /// something has, not only when it is ready.
    pub fn listens(&self) -> bool {
        self.context.events.is_some()
    }

    /// What it keeps awake, to be let go of once it is gone.
    pub fn held(&self) -> &[u64] {
        &self.context.held
    }

    /// When it has something to do next, though nothing is ready.
    pub fn due(&self) -> Option<Instant> {
        self.doing.front().map(|(at, _)| *at)
    }

    /// Goes on as far as it can without waiting, given what it was
    /// found ready for. What it waits for then, or nothing once it is
    /// done with.
    pub fn step(&mut self, state: &mut State, ready: EventFlags) -> Option<EventFlags> {
        let mut stream = &self.stream;
        let mut chunk = [0; 4096];
        loop {
            while !self.out.is_empty() {
                match stream.write(&self.out) {
                    Ok(0) => return None,
                    Ok(written) => drop(self.out.drain(..written)),
                    Err(err) if err.kind() == ErrorKind::WouldBlock => {
                        return Some(EventFlags::OUT);
                    }
                    Err(err) if err.kind() == ErrorKind::Interrupted => {}
                    Err(_) => return None,
                }
            }
            // What happened goes out before anything else is answered.
            if let Some(queue) = &self.context.events {
                if let Some(events) = queue.pop() {
                    self.out.extend_from_slice(events.as_bytes());
                    continue;
                }
                if queue.is_closed() {
                    return None;
                }
            }
            // What a request does over time is done before it is
            // answered, and before anything after it is read.
            let now = Instant::now();
            while let Some((_, later)) = self.doing.pop_front_if(|(at, _)| *at <= now) {
                later(state);
            }
            if !self.doing.is_empty() {
                return Some(EventFlags::empty());
            }
            if let Some(answer) = self.held.take() {
                self.out.extend_from_slice(answer.as_bytes());
                self.out.push(b'\n');
                continue;
            }
            let line = match self.unread.iter().position(|byte| *byte == b'\n') {
                Some(end) => {
                    let mut line: Vec<u8> = self.unread.drain(..=end).collect();
                    line.pop();
                    line
                }
                // What came before the end without one is a line too.
                None if self.ended => std::mem::take(&mut self.unread),
                None if self.unread.len() > REQUEST_LIMIT => return None,
                None => {
                    match stream.read(&mut chunk) {
                        Ok(0) => self.ended = true,
                        Ok(read) => self.unread.extend_from_slice(&chunk[..read]),
                        Err(err) if err.kind() == ErrorKind::WouldBlock => {
                            return Some(EventFlags::IN);
                        }
                        Err(err) if err.kind() == ErrorKind::Interrupted => {}
                        Err(_) => return None,
                    }
                    continue;
                }
            };
            let line = String::from_utf8_lossy(&line);
            if !line.trim().is_empty() {
                let answer = answer(state, &line, &mut self.context);
                let start = Instant::now();
                let later = self.context.later.drain(..);
                self.doing = later.map(|(after, later)| (start + after, later)).collect();
                self.held = Some(answer);
                continue;
            }
            if !self.ended || !self.unread.is_empty() {
                continue;
            }
            // Nothing more is asked: one that listens is still told what
            // happens, and one that keeps the screen awake keeps it so,
            // until it hangs up.
            let stays = self.listens() || !self.context.held.is_empty();
            return match stays && !ready.intersects(HUNG) {
                true => Some(EventFlags::empty()),
                false => None,
            };
        }
    }
}
