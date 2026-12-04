//! `wlr-gamma-control-unstable-v1`: a program sets the gamma table of an
//! output, which every value on its way to the screen is passed
//! through. Programs that make the screen warmer at night, like
//! gammastep and wlsunset, do it this way.
//!
//! One program at a time has the table of an output; whoever asks for it
//! while another has it is told that it failed. When the one that has it
//! lets go, or goes away, the output is without a table again. The table
//! is the backend's to set (see [`crate::backend::Backend::set_gamma`]),
//! on the monitor itself, so what is drawn and what is copied of the
//! screen stay as they were.

use std::os::fd::OwnedFd;

use protocols::wayland::WlOutput;
use protocols::wlr_gamma_control_v1::{
    ZwlrGammaControlManagerV1, ZwlrGammaControlV1, zwlr_gamma_control_manager_v1,
    zwlr_gamma_control_v1,
};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use wire::Bind;

use crate::protocol::output::OutputId;
use crate::state::State;

impl State {
    /// Gives an output a table, or none, and has it drawn again for the
    /// table to be set with the frame. Returns whether the backend took
    /// it.
    fn put_gamma(&mut self, output: OutputId, table: Option<&[u16]>) -> bool {
        let taken = self.backend.set_gamma(output, table);
        if let Some(output) = self.output_mut(output) {
            output.tracker.reset();
        }
        taken
    }

    /// Takes an output's table from the one that has it, and tells it so.
    fn gamma_failed(&mut self, control: &ZwlrGammaControlV1) {
        if let Some(output) = self.gamma_controls.remove(control) {
            self.put_gamma(output, None);
        }
        control.failed();
    }

    /// An output is gone, and with it what had its table.
    pub(crate) fn gamma_output_removed(&mut self, output: OutputId) {
        for control in self.gamma_controls.handles() {
            if self.gamma_controls[&control] == output {
                self.gamma_controls.remove(&control);
                control.failed();
            }
        }
    }
}

/// What a client hands over: the values for red, then those for green,
/// then those for blue, as many of each as the output has. A pipe or
/// the like that has nothing to read yet is not waited for.
fn read_table(fd: &OwnedFd, size: usize) -> rustix::io::Result<Vec<u16>> {
    let flags = fcntl_getfl(fd)?;
    fcntl_setfl(fd, flags | OFlags::NONBLOCK)?;
    let mut bytes = vec![0u8; size * 3 * 2];
    let read = rustix::io::pread(fd, &mut bytes, 0)?;
    bytes.truncate(read);
    let pairs = bytes.chunks_exact(2);
    Ok(pairs
        .map(|pair| u16::from_ne_bytes([pair[0], pair[1]]))
        .collect())
}

impl Bind<ZwlrGammaControlManagerV1> for State {}

impl zwlr_gamma_control_manager_v1::Requests for State {
    fn get_gamma_control(
        &mut self,
        _this: &ZwlrGammaControlManagerV1,
        id: ZwlrGammaControlV1,
        output: WlOutput,
    ) -> wire::Result {
        let output = self.output_of(&output).map(|output| output.id);
        let size = output.and_then(|output| self.backend.gamma_size(output));
        let taken = |output| self.gamma_controls.values().any(|&had| had == output);
        match output.zip(size) {
            Some((output, size)) if !taken(output) => {
                self.gamma_controls.insert(&id, output);
                id.gamma_size(size);
            }
            _ => id.failed(),
        }
        Ok(())
    }
}

impl zwlr_gamma_control_v1::Requests for State {
    fn set_gamma(&mut self, this: &ZwlrGammaControlV1, fd: OwnedFd) -> wire::Result {
        // One that failed is there to be destroyed, and no more.
        let Some(&output) = self.gamma_controls.get(this) else {
            return Ok(());
        };
        let Some(size) = self.backend.gamma_size(output) else {
            self.gamma_failed(this);
            return Ok(());
        };
        let size = size as usize;
        let table = match read_table(&fd, size) {
            Ok(table) => table,
            Err(err) => {
                tracing::debug!("cannot read a gamma table: {err}");
                self.gamma_failed(this);
                return Ok(());
            }
        };
        if table.len() != size * 3 {
            let error = zwlr_gamma_control_v1::Error::InvalidGamma;
            return Err(this.error(error, "the gamma table is not three times the gamma size"));
        }
        if !self.put_gamma(output, Some(&table)) {
            self.gamma_failed(this);
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &ZwlrGammaControlV1) {
        if let Some(output) = self.gamma_controls.remove(this) {
            self.put_gamma(output, None);
        }
    }
}
