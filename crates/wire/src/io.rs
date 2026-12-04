use std::collections::VecDeque;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};

use rustix::io::Errno;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};

use crate::codec::Writer;

/// Largest message accepted or produced, header included.
pub(crate) const MAX_MESSAGE_SIZE: usize = 4096;
/// Most file descriptors carried by one `sendmsg` / `recvmsg` call.
const MAX_FDS_PER_CALL: usize = 28;
/// A peer that sends this many file descriptors without sending the messages
/// that consume them is cut off.
const MAX_QUEUED_FDS: usize = 4 * MAX_FDS_PER_CALL;

/// A message header whose size field is impossible.
pub(crate) struct BadSize {
    pub id: u32,
    pub size: usize,
}

/// The byte and file descriptor queues of one end of a connection. Both the
/// server's view of a client and a client-side connection are built on this.
#[derive(Default)]
pub(crate) struct Io {
    inbuf: Vec<u8>,
    pub in_fds: VecDeque<OwnedFd>,
    out: Vec<u8>,
    /// Each descriptor with the stream offset of the message it belongs to.
    out_fds: VecDeque<(u64, OwnedFd)>,
    /// Stream offset of the first byte of `out`.
    out_base: u64,
}

impl Io {
    /// Reads once from the socket without blocking. Returns the number of
    /// bytes read; zero means the peer closed the connection.
    pub fn recv(&mut self, socket: impl AsFd) -> io::Result<usize> {
        let mut buf = [0u8; MAX_MESSAGE_SIZE];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS_PER_CALL))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let flags = RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC;
        let received = recvmsg(
            socket,
            &mut [IoSliceMut::new(&mut buf)],
            &mut control,
            flags,
        )?;
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                self.in_fds.extend(fds);
            }
        }
        if self.in_fds.len() > MAX_QUEUED_FDS {
            return Err(io::Error::other("too many unclaimed file descriptors"));
        }
        self.inbuf.extend_from_slice(&buf[..received.bytes]);
        Ok(received.bytes)
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.inbuf.extend_from_slice(bytes);
    }

    /// Writes queued output without blocking. Returns `true` when everything
    /// was written, `false` when the socket would block.
    pub fn flush(&mut self, socket: impl AsFd) -> io::Result<bool> {
        let socket = socket.as_fd();
        while !self.out.is_empty() {
            let fd_count = self.out_fds.len().min(MAX_FDS_PER_CALL);
            // A descriptor must not arrive after the message it belongs to,
            // so stop short of the first message whose descriptors do not
            // fit into this call.
            let limit = match self.out_fds.get(MAX_FDS_PER_CALL) {
                Some((offset, _)) => ((offset - self.out_base) as usize).max(1),
                None => self.out.len(),
            };
            let result = {
                let fds: Vec<_> = self
                    .out_fds
                    .iter()
                    .take(fd_count)
                    .map(|(_, fd)| fd.as_fd())
                    .collect();
                let mut space =
                    [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS_PER_CALL))];
                let mut control = SendAncillaryBuffer::new(&mut space);
                if !fds.is_empty() {
                    control.push(SendAncillaryMessage::ScmRights(&fds));
                }
                let flags = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
                sendmsg(
                    socket,
                    &[IoSlice::new(&self.out[..limit])],
                    &mut control,
                    flags,
                )
            };
            match result {
                Ok(written) => {
                    self.out.drain(..written);
                    self.out_base += written as u64;
                    self.out_fds.drain(..fd_count);
                }
                Err(Errno::INTR) => {}
                Err(Errno::AGAIN) => return Ok(false),
                Err(err) => return Err(err.into()),
            }
        }
        Ok(true)
    }

    pub fn pending_output(&self) -> usize {
        self.out.len()
    }

    /// Takes the queued output bytes, bypassing the socket. Queued file
    /// descriptors are closed.
    pub fn take_output(&mut self) -> Vec<u8> {
        self.out_fds.clear();
        self.out_base += self.out.len() as u64;
        std::mem::take(&mut self.out)
    }

    /// Appends one message and returns its body, or `None` when the message
    /// would exceed the size limit, in which case nothing is queued.
    pub fn write_message(
        &mut self,
        id: u32,
        opcode: u16,
        write: impl FnOnce(&mut Writer<'_>),
    ) -> Option<&[u8]> {
        let start = self.out.len();
        let fds_before = self.out_fds.len();
        self.out.extend_from_slice(&id.to_ne_bytes());
        self.out.extend_from_slice(&[0; 4]);
        write(&mut Writer {
            buf: &mut self.out,
            fds: &mut self.out_fds,
            offset: self.out_base + start as u64,
        });
        let size = self.out.len() - start;
        if size > MAX_MESSAGE_SIZE {
            self.out.truncate(start);
            self.out_fds.truncate(fds_before);
            return None;
        }
        let word = ((size as u32) << 16) | u32::from(opcode);
        self.out[start + 4..start + 8].copy_from_slice(&word.to_ne_bytes());
        Some(&self.out[start + 8..])
    }

    /// Removes the next complete message from the input buffer and returns
    /// its (object id, opcode, body).
    pub fn take_message(&mut self) -> Result<Option<(u32, u16, Vec<u8>)>, BadSize> {
        if self.inbuf.len() < 8 {
            return Ok(None);
        }
        let id = u32::from_ne_bytes(self.inbuf[0..4].try_into().unwrap());
        let word = u32::from_ne_bytes(self.inbuf[4..8].try_into().unwrap());
        let size = (word >> 16) as usize;
        let opcode = (word & 0xffff) as u16;
        if size < 8 || !size.is_multiple_of(4) || size > MAX_MESSAGE_SIZE {
            return Err(BadSize { id, size });
        }
        if self.inbuf.len() < size {
            return Ok(None);
        }
        let body = self.inbuf[8..size].to_vec();
        self.inbuf.drain(..size);
        Ok(Some((id, opcode, body)))
    }
}
