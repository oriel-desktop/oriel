//! When commits take effect: after what an earlier one showed has been
//! on the screen for a refresh (fifo-v1), and no sooner than a time
//! (commit-timing-v1).

use std::time::Duration;

use protocols::commit_timing_v1::client::{WpCommitTimerV1, WpCommitTimingManagerV1};
use protocols::commit_timing_v1::{wp_commit_timer_v1, wp_commit_timing_manager_v1};
use protocols::fifo_v1::client::{WpFifoManagerV1, WpFifoV1};
use protocols::fifo_v1::{wp_fifo_manager_v1, wp_fifo_v1};
use rustix::time::{ClockId, clock_gettime};

use oriel::backend::{Backend, Headless};
use oriel::geometry::{Scale, Size};
use oriel::state::DEFAULT_SIZE;

use crate::harness::*;

/// A session with a window whose frames are drawn at refreshes the
/// test says, and how large what the window shows is.
fn start() -> (Session, Window) {
    let mut session = Session::new();
    let window = session.open_window(100, 100);
    let mut headless = Headless::default();
    assert_eq!(headless.add(DEFAULT_SIZE, Scale::ONE).id, ONLY);
    session.state.backend = Backend::Headless(headless);
    session.pump();
    (session, window)
}

/// How large what the only window shows is, whether it can be seen or
/// not.
fn shown(session: &Session) -> Size {
    let toplevel = session.state.toplevels().next().unwrap();
    session.state.surfaces[&toplevel.surface].size()
}

/// The output waits for its next refresh, as it does once it was sent a
/// frame: nothing is drawn on it until that has come.
fn busy(session: &mut Session) {
    session.state.backend.pace(ONLY);
}

/// The refresh the output waited for comes.
fn refresh(session: &mut Session) {
    let Backend::Headless(headless) = &mut session.state.backend else {
        unreachable!();
    };
    headless.tick();
    session.pump();
}

/// The time by the clock of the presentation, so far ahead.
fn ahead(by: Duration) -> (u32, u32, u32) {
    let now = clock_gettime(ClockId::Monotonic);
    let now = Duration::new(now.tv_sec as u64, now.tv_nsec as u32) + by;
    let seconds = now.as_secs();
    ((seconds >> 32) as u32, seconds as u32, now.subsec_nanos())
}

#[test]
fn a_commit_that_waits_for_the_barrier_takes_effect_after_a_refresh() {
    let (mut session, window) = start();
    let fifo = session.bind::<WpFifoManagerV1>(1).get_fifo(&window.surface);
    busy(&mut session);
    fifo.set_barrier();
    session.draw(&window.surface, 120, 120);
    fifo.wait_barrier();
    session.draw(&window.surface, 140, 140);
    session.pump();
    // The first is there, and has yet to be on the screen.
    assert_eq!(shown(&session), Size::new(120, 120));
    // A frame shows it, and the second takes effect for the next one.
    refresh(&mut session);
    assert_eq!(shown(&session), Size::new(140, 140));
    // A commit that does not wait does not, barrier or not.
    busy(&mut session);
    fifo.set_barrier();
    session.draw(&window.surface, 160, 160);
    session.draw(&window.surface, 180, 180);
    session.pump();
    assert_eq!(shown(&session), Size::new(180, 180));
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn a_barrier_that_shows_nothing_new_still_takes_a_refresh() {
    let (mut session, window) = start();
    let fifo = session.bind::<WpFifoManagerV1>(1).get_fifo(&window.surface);
    session.pump();
    // A commit that changes nothing on the screen leaves the output be.
    window.surface.commit();
    session.pump();
    assert!(session.state.backend.ready(ONLY));
    // With a barrier the output waits for its next refresh all the
    // same, which is the one that passes for the barrier: what waits
    // for that takes effect, to be drawn after it.
    fifo.set_barrier();
    window.surface.commit();
    session.pump();
    assert!(!session.state.backend.ready(ONLY));
    fifo.wait_barrier();
    session.draw(&window.surface, 120, 120);
    session.pump();
    assert_eq!(shown(&session), Size::new(120, 120));
    assert!(!session.state.backend.ready(ONLY));
}

#[test]
fn what_cannot_be_seen_waits_for_no_refresh() {
    let (mut session, window) = start();
    let fifo = session.bind::<WpFifoManagerV1>(1).get_fifo(&window.surface);
    session.state.show_workspace(1);
    session.pump();
    std::thread::sleep(Duration::from_millis(400));
    session.pump();
    busy(&mut session);
    fifo.set_barrier();
    session.draw(&window.surface, 120, 120);
    fifo.wait_barrier();
    session.draw(&window.surface, 140, 140);
    session.pump();
    assert_eq!(shown(&session), Size::new(140, 140));
}

#[test]
fn a_commit_with_a_time_takes_effect_no_sooner_and_those_after_it_wait() {
    let (mut session, window) = start();
    let timer = session
        .bind::<WpCommitTimingManagerV1>(1)
        .get_timer(&window.surface);
    session.pump();
    let (hi, lo, nsec) = ahead(Duration::from_millis(150));
    timer.set_timestamp(hi, lo, nsec);
    session.draw(&window.surface, 120, 120);
    session.draw(&window.surface, 140, 140);
    session.pump();
    assert_eq!(shown(&session), Size::new(100, 100));
    // It is looked at again in time.
    assert!(session.state.deadline().is_some());
    std::thread::sleep(Duration::from_millis(160));
    session.pump();
    assert_eq!(shown(&session), Size::new(140, 140));
    // A time gone by is no reason to wait.
    let (hi, lo, nsec) = ahead(Duration::ZERO);
    timer.set_timestamp(hi, lo, nsec);
    session.draw(&window.surface, 160, 160);
    session.pump();
    assert_eq!(shown(&session), Size::new(160, 160));
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn what_is_said_wrongly_about_refreshes_and_times_is_a_protocol_error() {
    let error = |session: &mut Session, id: u32, code: u32| {
        session.pump();
        assert_eq!(session.protocol_error(), Some((id, code)));
    };
    let (mut session, window) = start();
    let manager: WpFifoManagerV1 = session.bind(1);
    manager.get_fifo(&window.surface);
    manager.get_fifo(&window.surface);
    let exists = wp_fifo_manager_v1::Error::AlreadyExists as u32;
    error(&mut session, manager.id(), exists);

    let (mut session, window) = start();
    let fifo: WpFifoV1 = session.bind::<WpFifoManagerV1>(1).get_fifo(&window.surface);
    window.toplevel.destroy();
    window.xdg_surface.destroy();
    window.surface.destroy();
    fifo.set_barrier();
    let gone = wp_fifo_v1::Error::SurfaceDestroyed as u32;
    error(&mut session, fifo.id(), gone);

    let (mut session, window) = start();
    let manager: WpCommitTimingManagerV1 = session.bind(1);
    manager.get_timer(&window.surface);
    manager.get_timer(&window.surface);
    let exists = wp_commit_timing_manager_v1::Error::CommitTimerExists as u32;
    error(&mut session, manager.id(), exists);

    let (mut session, window) = start();
    let timer: WpCommitTimerV1 = session
        .bind::<WpCommitTimingManagerV1>(1)
        .get_timer(&window.surface);
    timer.set_timestamp(0, 1, 1_000_000_000);
    let invalid = wp_commit_timer_v1::Error::InvalidTimestamp as u32;
    error(&mut session, timer.id(), invalid);

    let (mut session, window) = start();
    let timer: WpCommitTimerV1 = session
        .bind::<WpCommitTimingManagerV1>(1)
        .get_timer(&window.surface);
    timer.set_timestamp(0, 1, 0);
    timer.set_timestamp(0, 2, 0);
    let twice = wp_commit_timer_v1::Error::TimestampExists as u32;
    error(&mut session, timer.id(), twice);
}
