//! Sandboxes: connections that come out of one, as it was described.

use std::os::fd::AsFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener};

use protocols::security_context_v1::client::{WpSecurityContextManagerV1, WpSecurityContextV1};
use protocols::security_context_v1::{wp_security_context_manager_v1, wp_security_context_v1};
use protocols::wlr_layer_shell_v1::client::ZwlrLayerShellV1;

use oriel::protocol::security_context::Sandbox;

use crate::harness::*;

/// A session with a context of a sandbox that has yet to be described.
fn sandbox_session(name: &str) -> (Session, WpSecurityContextManagerV1, WpSecurityContextV1) {
    let session = Session::new();
    let manager: WpSecurityContextManagerV1 = session.bind(1);
    // A name of its own for each, and nothing left lying about after.
    let name = format!("oriel-{}-{name}", std::process::id());
    let address = SocketAddr::from_abstract_name(name).unwrap();
    let listener = UnixListener::bind_addr(&address).unwrap();
    let (close, _engine) = std::io::pipe().unwrap();
    let context = manager.create_listener(listener.as_fd(), close.as_fd());
    (session, manager, context)
}

#[test]
fn a_sandbox_is_listened_for_as_it_was_described_when_it_is_committed() {
    let (mut session, _, context) = sandbox_session("committed");
    context.set_sandbox_engine("org.flatpak");
    context.set_app_id("org.mozilla.firefox");
    session.pump();
    assert!(session.state.security.take_committed().is_empty());
    context.commit();
    context.destroy();
    session.pump();
    assert_eq!(session.protocol_error(), None);
    let committed = session.state.security.take_committed();
    let [listener] = &committed[..] else {
        panic!("{} listeners", committed.len());
    };
    let expected = Sandbox {
        engine: Some("org.flatpak".to_string()),
        app_id: Some("org.mozilla.firefox".to_string()),
        instance_id: None,
    };
    assert_eq!(*listener.sandbox, expected);
    // Once, however often it is asked for.
    assert!(session.state.security.take_committed().is_empty());

    // One that is given up before that is not.
    let (mut session, _, context) = sandbox_session("given-up");
    context.destroy();
    session.pump();
    assert!(session.state.security.take_committed().is_empty());
}

#[test]
fn what_a_sandbox_must_not_be_asked_is_a_protocol_error() {
    let (mut session, _, context) = sandbox_session("twice");
    context.set_instance_id("1");
    context.set_instance_id("2");
    session.pump();
    let expected = (
        context.id(),
        wp_security_context_v1::Error::AlreadySet.raw(),
    );
    assert_eq!(session.protocol_error(), Some(expected));

    let used = wp_security_context_v1::Error::AlreadyUsed.raw();
    let (mut session, _, context) = sandbox_session("described-late");
    context.commit();
    context.set_app_id("late");
    session.pump();
    assert_eq!(session.protocol_error(), Some((context.id(), used)));

    let (mut session, _, context) = sandbox_session("committed-twice");
    context.commit();
    context.commit();
    session.pump();
    assert_eq!(session.protocol_error(), Some((context.id(), used)));
    assert_eq!(session.state.security.take_committed().len(), 1);

    // A socket nobody can connect to.
    let mut session = Session::new();
    let manager: WpSecurityContextManagerV1 = session.bind(1);
    let (close, _engine) = std::io::pipe().unwrap();
    manager.create_listener(session.client_socket.as_fd(), close.as_fd());
    session.pump();
    let error = wp_security_context_manager_v1::Error::InvalidListenFd;
    assert_eq!(session.protocol_error(), Some((manager.id(), error.raw())));
}

#[test]
fn a_restricted_client_is_not_told_of_the_privileged_globals_nor_can_bind_them() {
    let open = Session::new();
    let mut shut = Session::trusting(Trust::Sandboxed);
    let names = |session: &Session| -> Vec<String> {
        session
            .globals
            .iter()
            .map(|global| global.1.clone())
            .collect()
    };
    let (open_names, shut_names) = (names(&open), names(&shut));
    for kept in [
        "wp_security_context_manager_v1",
        "zwlr_layer_shell_v1",
        "ext_data_control_manager_v1",
        "zwp_virtual_keyboard_manager_v1",
        "ext_image_copy_capture_manager_v1",
        "ext_output_image_capture_source_manager_v1",
    ] {
        assert!(open_names.iter().any(|name| name == kept), "{kept}");
        assert!(!shut_names.iter().any(|name| name == kept), "{kept}");
    }
    for seen in ["wl_compositor", "xdg_wm_base", "wl_seat"] {
        assert!(shut_names.iter().any(|name| name == seen), "{seen}");
    }

    // Asking for one by the name it has for others is asking for nothing.
    let (name, ..) = open
        .globals
        .iter()
        .find(|global| global.1 == "zwlr_layer_shell_v1")
        .unwrap();
    let _: ZwlrLayerShellV1 = shut.registry.bind(*name, 1);
    shut.pump();
    assert_eq!(shut.protocol_error(), Some((shut.registry.id(), 0)));
}
