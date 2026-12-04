use std::collections::VecDeque;
use std::os::fd::{BorrowedFd, OwnedFd};

use crate::client::{Client, Kind, Object};
use crate::desc::{ArgKind, Interface};
use crate::error::{Error, Result, display_error};
use crate::{Fixed, Handles, Resource};

/// Why a message body could not be decoded.
pub(crate) type Malformed = &'static str;

/// Reads the wire encoding of arguments out of a message body. Shared by
/// both directions; knows nothing about objects or file descriptors.
pub(crate) struct Cursor<'a> {
    body: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(body: &'a [u8]) -> Self {
        Self { body, pos: 0 }
    }

    fn bytes(&mut self, len: usize) -> std::result::Result<&'a [u8], Malformed> {
        let padded = len.checked_next_multiple_of(4).ok_or("length overflow")?;
        let end = self
            .pos
            .checked_add(padded)
            .filter(|&end| end <= self.body.len())
            .ok_or("message too short")?;
        let bytes = &self.body[self.pos..self.pos + len];
        self.pos = end;
        Ok(bytes)
    }

    pub fn uint(&mut self) -> std::result::Result<u32, Malformed> {
        let bytes = self.bytes(4)?;
        Ok(u32::from_ne_bytes(bytes.try_into().unwrap()))
    }

    pub fn opt_str(&mut self) -> std::result::Result<Option<&'a str>, Malformed> {
        let len = self.uint()? as usize;
        if len == 0 {
            return Ok(None);
        }
        let bytes = self.bytes(len)?;
        let Some((0, text)) = bytes.split_last() else {
            return Err("string not NUL-terminated");
        };
        match std::str::from_utf8(text) {
            Ok(text) if !text.contains('\0') => Ok(Some(text)),
            Ok(_) => Err("string contains NUL"),
            Err(_) => Err("string is not UTF-8"),
        }
    }

    pub fn array(&mut self) -> std::result::Result<&'a [u8], Malformed> {
        let len = self.uint()? as usize;
        self.bytes(len)
    }

    /// Fails unless every byte of the message has been consumed.
    pub fn finish(&self) -> std::result::Result<(), Malformed> {
        if self.pos == self.body.len() {
            Ok(())
        } else {
            Err("trailing bytes")
        }
    }
}

/// What a message carries besides plain data.
pub(crate) struct Scan {
    pub fds: usize,
    pub new_ids: Vec<(u32, Option<&'static Interface>)>,
}

/// Checks a message body against its signature without interpreting it.
/// This is all that is needed to discard a message correctly.
pub(crate) fn scan(signature: &[ArgKind], body: &[u8]) -> std::result::Result<Scan, Malformed> {
    let mut cursor = Cursor::new(body);
    let mut found = Scan {
        fds: 0,
        new_ids: Vec::new(),
    };
    for kind in signature {
        match kind {
            ArgKind::Int | ArgKind::Uint | ArgKind::Fixed | ArgKind::Object => {
                cursor.uint()?;
            }
            ArgKind::String => {
                cursor.opt_str()?;
            }
            ArgKind::Array => {
                cursor.array()?;
            }
            ArgKind::Fd => found.fds += 1,
            ArgKind::NewId(interface) => found.new_ids.push((cursor.uint()?, *interface)),
        }
    }
    cursor.finish()?;
    Ok(found)
}

/// Decodes the arguments of one request.
pub struct Reader<'a> {
    client: &'a Client,
    object_id: u32,
    cursor: Cursor<'a>,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(client: &'a Client, object_id: u32, body: &'a [u8]) -> Self {
        Self {
            client,
            object_id,
            cursor: Cursor::new(body),
        }
    }

    fn malformed(&self, what: &str) -> Error {
        Error {
            object_id: self.object_id,
            code: display_error::INVALID_METHOD,
            message: format!("malformed message: {what}"),
        }
    }

    fn invalid_object(&self, id: u32, why: &str) -> Error {
        Error {
            object_id: 1,
            code: display_error::INVALID_OBJECT,
            message: format!("invalid object {id}: {why}"),
        }
    }

    pub fn invalid_enum(&self, arg: &str, value: u32) -> Error {
        self.malformed(&format!("invalid value {value} for argument {arg}"))
    }

    pub fn uint(&mut self) -> Result<u32> {
        self.cursor.uint().map_err(|what| self.malformed(what))
    }

    pub fn int(&mut self) -> Result<i32> {
        Ok(self.uint()? as i32)
    }

    pub fn fixed(&mut self) -> Result<Fixed> {
        Ok(Fixed::from_raw(self.int()?))
    }

    pub fn opt_str(&mut self) -> Result<Option<&'a str>> {
        self.cursor.opt_str().map_err(|what| self.malformed(what))
    }

    pub fn str(&mut self) -> Result<&'a str> {
        self.opt_str()?
            .ok_or_else(|| self.malformed("unexpected null string"))
    }

    pub fn array(&mut self) -> Result<&'a [u8]> {
        self.cursor.array().map_err(|what| self.malformed(what))
    }

    pub fn fd(&mut self) -> Result<OwnedFd> {
        let fd = self.client.0.conn.borrow_mut().io.in_fds.pop_front();
        fd.ok_or_else(|| self.malformed("missing file descriptor"))
    }

    /// An object argument whose interface is not fixed by the protocol.
    pub fn opt_any_object(&mut self) -> Result<Option<Object>> {
        let id = self.uint()?;
        if id == 0 {
            return Ok(None);
        }
        let object = self.client.object(id);
        object
            .map(Some)
            .ok_or_else(|| self.invalid_object(id, "no such object"))
    }

    pub fn any_object(&mut self) -> Result<Object> {
        self.opt_any_object()?
            .ok_or_else(|| self.malformed("unexpected null object"))
    }

    pub fn opt_object<T: Resource>(&mut self) -> Result<Option<T>> {
        let Some(object) = self.opt_any_object()? else {
            return Ok(None);
        };
        if object.interface().name != T::interface().name {
            let why = format!(
                "expected {}, got {}",
                T::interface().name,
                object.interface().name
            );
            return Err(self.invalid_object(object.id(), &why));
        }
        Ok(Some(T::from_object(object)))
    }

    pub fn object<T: Resource>(&mut self) -> Result<T> {
        self.opt_object()?
            .ok_or_else(|| self.malformed("unexpected null object"))
    }

    /// A `new_id` argument: creates the object and returns its handle.
    pub fn new_id<S, T: Handles<S>>(&mut self, version: u32) -> Result<T> {
        let id = self.uint()?;
        let kind = Kind::User(T::vtable());
        let object = self.client.register(id, T::interface(), version, kind)?;
        Ok(T::from_object(object))
    }

    /// Fails unless every byte of the message has been consumed.
    pub fn finish(&self) -> Result {
        self.cursor.finish().map_err(|what| self.malformed(what))
    }
}

/// Encodes the arguments of one message.
pub struct Writer<'a> {
    pub(crate) buf: &'a mut Vec<u8>,
    pub(crate) fds: &'a mut VecDeque<(u64, OwnedFd)>,
    /// Stream offset of the message being written.
    pub(crate) offset: u64,
}

impl Writer<'_> {
    pub fn uint(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_ne_bytes());
    }

    pub fn int(&mut self, value: i32) {
        self.uint(value as u32);
    }

    pub fn fixed(&mut self, value: Fixed) {
        self.int(value.raw());
    }

    pub fn object(&mut self, id: Option<u32>) {
        self.uint(id.unwrap_or(0));
    }

    pub fn new_id(&mut self, id: u32) {
        self.uint(id);
    }

    fn padded(&mut self, bytes: &[u8], terminator: bool) {
        let len = bytes.len() + usize::from(terminator);
        self.uint(len as u32);
        self.buf.extend_from_slice(bytes);
        self.buf
            .resize(self.buf.len() + len.next_multiple_of(4) - bytes.len(), 0);
    }

    pub fn string(&mut self, value: Option<&str>) {
        match value {
            Some(value) => self.padded(value.as_bytes(), true),
            None => self.uint(0),
        }
    }

    pub fn array(&mut self, value: &[u8]) {
        self.padded(value, false);
    }

    /// Queues a duplicate of `fd`; the caller keeps ownership of the original.
    pub fn fd(&mut self, fd: BorrowedFd<'_>) {
        match fd.try_clone_to_owned() {
            Ok(fd) => self.fds.push_back((self.offset, fd)),
            Err(err) => eprintln!("wire: failed to duplicate fd for sending: {err}"),
        }
    }
}
