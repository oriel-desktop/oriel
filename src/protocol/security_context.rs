//! `security-context`: what shuts a program in a sandbox hands over a
//! socket it listens on, with a few words about that program. Whoever
//! connects through the socket is a client like any other, and is known
//! from the start to be that program, whatever it says of itself.
//!
//! Such a client is restricted: the privileged globals are kept from it
//! ([`super::advertise`]), this one among them, since a context of its
//! own would let it pass for another program, and what may be let it the
//! user is asked for ([`crate::permission`]), with the application the
//! sandbox names. What else is known of the sandbox is kept, and nothing
//! more is made of it yet.
//!
//! The state waits on no descriptors. A context that was committed is
//! left for the main loop to pick up and accept connections for.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixListener;
use std::rc::{Rc, Weak};

use protocols::security_context_v1::{
    WpSecurityContextManagerV1, WpSecurityContextV1, wp_security_context_manager_v1,
    wp_security_context_v1,
};
use rustix::net::{AddressFamily, sockopt};
use wire::{Bind, ClientId, ObjectMap};

use crate::state::State;

/// The contexts there are at a time, each with a socket and whatever
/// connected through it; one that would be more is not listened for.
/// A client can see to it that a context outlives it, so there is an
/// end to how many descriptors that can cost.
const KEPT: usize = 64;

/// What a sandbox engine says of the program it has shut in.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sandbox {
    /// What shut it in, as `org.flatpak`.
    pub engine: Option<String>,
    /// Which application it is, in the words of that engine.
    pub app_id: Option<String>,
    /// Which of the running instances of that application.
    pub instance_id: Option<String>,
}

/// A context that is being described.
struct Draft {
    sandbox: Sandbox,
    /// Where its clients will connect, and what hangs up when no more
    /// are to. Gone once it is committed.
    sockets: Option<(UnixListener, OwnedFd)>,
}

/// A socket the clients of a sandbox connect to, until the engine lets
/// go of the other end of `close`.
pub struct Listener {
    pub socket: UnixListener,
    pub close: OwnedFd,
    pub sandbox: Rc<Sandbox>,
}

#[derive(Default)]
pub struct SecurityContexts {
    drafts: ObjectMap<WpSecurityContextV1, Draft>,
    /// Those that were committed and are not listened for yet.
    committed: Vec<Listener>,
    /// Those that are still listened for or have clients.
    live: Vec<Weak<Sandbox>>,
    /// The sandbox behind each connection that came through one.
    pub clients: HashMap<ClientId, Rc<Sandbox>>,
}

impl SecurityContexts {
    /// The sockets to begin accepting connections on.
    pub fn take_committed(&mut self) -> Vec<Listener> {
        std::mem::take(&mut self.committed)
    }
}

impl State {
    /// Sets one of the things a context says, which each can be said
    /// once and before the context is committed.
    fn describe_sandbox(
        &mut self,
        context: &WpSecurityContextV1,
        field: fn(&mut Sandbox) -> &mut Option<String>,
        value: &str,
    ) -> wire::Result {
        let draft = &mut self.security.drafts[context];
        if draft.sockets.is_none() {
            let error = wp_security_context_v1::Error::AlreadyUsed;
            return Err(context.error(error, "the context was committed before"));
        }
        let said = field(&mut draft.sandbox);
        if said.is_some() {
            let error = wp_security_context_v1::Error::AlreadySet;
            return Err(context.error(error, "this was said of the context before"));
        }
        *said = Some(value.to_owned());
        Ok(())
    }
}

impl Bind<WpSecurityContextManagerV1> for State {}

impl wp_security_context_manager_v1::Requests for State {
    fn create_listener(
        &mut self,
        this: &WpSecurityContextManagerV1,
        id: WpSecurityContextV1,
        listen_fd: OwnedFd,
        close_fd: OwnedFd,
    ) -> wire::Result {
        let listening = sockopt::socket_acceptconn(&listen_fd).is_ok_and(|listening| listening)
            && sockopt::socket_domain(&listen_fd).is_ok_and(|family| family == AddressFamily::UNIX);
        if !listening {
            let error = wp_security_context_manager_v1::Error::InvalidListenFd;
            return Err(this.error(error, "not a Unix socket that is listened on"));
        }
        let draft = Draft {
            sandbox: Sandbox::default(),
            sockets: Some((UnixListener::from(listen_fd), close_fd)),
        };
        self.security.drafts.insert(&id, draft);
        Ok(())
    }
}

impl wp_security_context_v1::Requests for State {
    fn set_sandbox_engine(&mut self, this: &WpSecurityContextV1, name: &str) -> wire::Result {
        self.describe_sandbox(this, |sandbox| &mut sandbox.engine, name)
    }

    fn set_app_id(&mut self, this: &WpSecurityContextV1, app_id: &str) -> wire::Result {
        self.describe_sandbox(this, |sandbox| &mut sandbox.app_id, app_id)
    }

    fn set_instance_id(&mut self, this: &WpSecurityContextV1, instance_id: &str) -> wire::Result {
        self.describe_sandbox(this, |sandbox| &mut sandbox.instance_id, instance_id)
    }

    fn commit(&mut self, this: &WpSecurityContextV1) -> wire::Result {
        let draft = &mut self.security.drafts[this];
        let Some((socket, close)) = draft.sockets.take() else {
            let error = wp_security_context_v1::Error::AlreadyUsed;
            return Err(this.error(error, "the context was committed before"));
        };
        let sandbox = Rc::new(std::mem::take(&mut draft.sandbox));
        let live = &mut self.security.live;
        live.retain(|sandbox| sandbox.strong_count() > 0);
        if live.len() >= KEPT {
            // There is no error to answer this with: what connects to
            // the socket finds nobody there.
            tracing::warn!(?sandbox, "too many sandboxes, not listening for this one");
            return Ok(());
        }
        tracing::info!(?sandbox, "listening for the clients of a sandbox");
        live.push(Rc::downgrade(&sandbox));
        self.security.committed.push(Listener {
            socket,
            close,
            sandbox,
        });
        Ok(())
    }

    fn destroyed(&mut self, this: &WpSecurityContextV1) {
        self.security.drafts.remove(this);
    }
}
