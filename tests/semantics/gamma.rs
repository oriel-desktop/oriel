//! Gamma tables: one program at a time has the table of an output, and
//! hands it over in a file of the size it was told.

use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;

use protocols::wayland::client::WlOutput;
use protocols::wlr_gamma_control_v1::client::{
    Event as GammaEvent, ZwlrGammaControlManagerV1, ZwlrGammaControlV1, zwlr_gamma_control_v1,
};
use protocols::wlr_gamma_control_v1::zwlr_gamma_control_v1::Error;
use rustix::fs::{MemfdFlags, memfd_create};

use oriel::backend::GAMMA_SIZE;

use crate::harness::*;

/// What each control was told, in order: its size, or that it failed.
fn told(events: Vec<Event>) -> Vec<(ZwlrGammaControlV1, Option<u32>)> {
    let said = |event| match event {
        Event::Gamma(GammaEvent::ZwlrGammaControlV1(control, event)) => Some(match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => (control, Some(size)),
            zwlr_gamma_control_v1::Event::Failed => (control, None),
        }),
        _ => None,
    };
    events.into_iter().filter_map(said).collect()
}

/// A table of so many steps for each of red, green and blue.
fn table(steps: u32) -> File {
    let mut file = File::from(memfd_create("test-gamma", MemfdFlags::CLOEXEC).unwrap());
    let ramp = (0..steps).map(|step| (step * 0xffff / (steps - 1).max(1)) as u16);
    let bytes: Vec<u8> = ramp
        .cycle()
        .take(steps as usize * 3)
        .flat_map(u16::to_ne_bytes)
        .collect();
    file.write_all(&bytes).unwrap();
    file
}

#[test]
fn one_program_at_a_time_has_the_table_of_an_output() {
    let mut session = Session::new();
    let output: WlOutput = session.bind(4);
    let manager: ZwlrGammaControlManagerV1 = session.bind(1);
    let first = manager.get_gamma_control(&output);
    assert_eq!(told(session.pump()), [(first.clone(), Some(GAMMA_SIZE))]);

    let second = manager.get_gamma_control(&output);
    assert_eq!(told(session.pump()), [(second.clone(), None)]);
    second.destroy();

    // Once the first lets go, it is free.
    first.destroy();
    let third = manager.get_gamma_control(&output);
    assert_eq!(told(session.pump()), [(third, Some(GAMMA_SIZE))]);
}

#[test]
fn a_table_of_the_size_told_is_taken() {
    let mut session = Session::new();
    let output: WlOutput = session.bind(4);
    let manager: ZwlrGammaControlManagerV1 = session.bind(1);
    let control = manager.get_gamma_control(&output);
    session.pump();
    control.set_gamma(table(GAMMA_SIZE).as_fd());
    control.set_gamma(table(GAMMA_SIZE).as_fd());
    assert_eq!(told(session.pump()), []);
    assert_eq!(session.protocol_error(), None);
}

#[test]
fn a_table_of_another_size_is_an_error() {
    let mut session = Session::new();
    let output: WlOutput = session.bind(4);
    let manager: ZwlrGammaControlManagerV1 = session.bind(1);
    let control = manager.get_gamma_control(&output);
    session.pump();
    control.set_gamma(table(GAMMA_SIZE / 2).as_fd());
    session.pump();
    let error = Error::InvalidGamma as u32;
    assert_eq!(session.protocol_error(), Some((control.id(), error)));
}

#[test]
fn the_table_of_an_output_that_goes_is_had_by_nobody() {
    let mut session = Session::new();
    let manager: ZwlrGammaControlManagerV1 = session.bind(1);
    let (id, second) = second_output(&mut session, 1);
    let control = manager.get_gamma_control(&second);
    session.pump();
    session.state.remove_output(id);
    assert_eq!(told(session.pump()), [(control.clone(), None)]);
    // What it is told after that, it ignores.
    control.set_gamma(table(GAMMA_SIZE).as_fd());
    assert_eq!(told(session.pump()), []);
    assert_eq!(session.protocol_error(), None);
}
