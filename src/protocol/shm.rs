//! `wl_shm`, `wl_shm_pool` and `wl_buffer`: pixels in shared memory.

use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Once, OnceLock};

use protocols::wayland::wl_shm::{Error, Format};
use protocols::wayland::{WlBuffer, WlShm, WlShmPool, wl_buffer, wl_shm, wl_shm_pool};
use rustix::mm::{MapFlags, ProtFlags, mmap, mmap_anonymous, munmap};
use wire::{Bind, GlobalName, Resource};

use crate::geometry::Size;
use crate::render::{PixelFormat, Texture};
use crate::state::State;

/// The mapping that is being read or written right now: where it starts,
/// how long it is, with a length of zero while none is, and what may be
/// done with its memory.
///
/// A client can make its file shorter after it was mapped, and what is
/// read beyond the new end is answered with SIGBUS. That is taken here
/// while a mapping is gone through: memory with nothing in it is put in
/// the mapping's place, the read goes on, and whoever was reading learns
/// afterwards that what it read is worth nothing.
static START: AtomicUsize = AtomicUsize::new(0);
static LEN: AtomicUsize = AtomicUsize::new(0);
static ACCESS: AtomicU32 = AtomicU32::new(0);
/// The mapping was not all there, and is memory with nothing in it now.
static FAULTED: AtomicBool = AtomicBool::new(false);
/// What was done about SIGBUS before, which is done again for one that
/// is not about a client's memory.
static BEFORE: OnceLock<libc::sigaction> = OnceLock::new();

extern "C" fn bus_error(signal: c_int, info: *mut libc::siginfo_t, _: *mut c_void) {
    // SAFETY: the kernel hands a handler that asked for it what the
    // signal is about.
    let at = unsafe { (*info).si_addr() } as usize;
    let (start, len) = (START.load(Ordering::SeqCst), LEN.load(Ordering::SeqCst));
    if len > 0 && (start..start + len).contains(&at) {
        let access = ProtFlags::from_bits_retain(ACCESS.load(Ordering::SeqCst));
        let flags = MapFlags::PRIVATE | MapFlags::FIXED;
        // SAFETY: the range is a mapping of a client's file, which
        // nothing is kept in; only a system call is made, which a signal
        // handler may do.
        let replaced = unsafe { mmap_anonymous(start as *mut c_void, len, access, flags) };
        if replaced.is_ok() {
            FAULTED.store(true, Ordering::SeqCst);
            return;
        }
    }
    // Not one of these: it happens again on return, with whatever was
    // done about it before.
    if let Some(before) = BEFORE.get() {
        // SAFETY: an action that was in place is put back.
        unsafe { libc::sigaction(signal, before, std::ptr::null_mut()) };
    }
}

/// Has SIGBUS taken by [`bus_error`], once.
fn take_bus_errors() {
    static TAKEN: Once = Once::new();
    TAKEN.call_once(|| {
        // SAFETY: all of an action may be zero, the handler has the
        // signature that `SA_SIGINFO` asks for, and does nothing but
        // what a handler may.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = bus_error as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            libc::sigemptyset(&mut action.sa_mask);
            let mut before: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(libc::SIGBUS, &action, &mut before) == 0 {
                let _ = BEFORE.set(before);
            }
        }
    });
}

/// A mapping while it is gone through; see [`START`].
struct Reading;

impl Reading {
    fn of(ptr: *mut c_void, len: usize, access: ProtFlags) -> Self {
        take_bus_errors();
        debug_assert_eq!(LEN.load(Ordering::SeqCst), 0, "one mapping at a time");
        START.store(ptr as usize, Ordering::SeqCst);
        ACCESS.store(access.bits(), Ordering::SeqCst);
        FAULTED.store(false, Ordering::SeqCst);
        LEN.store(len, Ordering::SeqCst);
        Self
    }

    /// Whether all of it was there, now that it has been gone through.
    fn whole(self) -> bool {
        !FAULTED.load(Ordering::SeqCst)
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        LEN.store(0, Ordering::SeqCst);
    }
}

/// A client's shared memory file, mapped read-only. Only what is captured
/// is ever written to one, through a mapping made for the occasion.
pub struct Pool {
    fd: OwnedFd,
    map: Cell<(*mut c_void, usize)>,
}

impl Pool {
    fn new(fd: OwnedFd, len: usize) -> Option<Self> {
        let map = Cell::new((Self::map(&fd, len, ProtFlags::READ)?, len));
        Some(Self { fd, map })
    }

    fn map(fd: &OwnedFd, len: usize, access: ProtFlags) -> Option<*mut c_void> {
        // A mapping beyond the end of the file would fault when read.
        let file_len = rustix::fs::fstat(fd).ok()?.st_size;
        if len == 0 || (file_len as u64) < len as u64 {
            return None;
        }
        // SAFETY: a fresh mapping, only ever reached through `with_bytes`
        // and `with_bytes_mut`.
        unsafe { mmap(std::ptr::null_mut(), len, access, MapFlags::SHARED, fd, 0).ok() }
    }

    fn len(&self) -> usize {
        self.map.get().1
    }

    /// Pools can only grow.
    fn resize(&self, len: usize) -> bool {
        let Some(ptr) = Self::map(&self.fd, len, ProtFlags::READ) else {
            return false;
        };
        let (old_ptr, old_len) = self.map.replace((ptr, len));
        // SAFETY: nothing keeps a reference into the old mapping.
        let _ = unsafe { munmap(old_ptr, old_len) };
        true
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let (ptr, len) = self.map.get();
        // SAFETY: the mapping is not referenced any more.
        let _ = unsafe { munmap(ptr, len) };
    }
}

#[derive(Clone)]
pub struct ShmBuffer {
    pool: Rc<Pool>,
    offset: usize,
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pub format: &'static PixelFormat,
}

impl ShmBuffer {
    /// Runs `f` on the buffer's pixels. `None` when they are not there,
    /// as when the client has made its file shorter since: then `f` was
    /// given nothing where they were missing.
    pub fn with_bytes<R>(&self, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        let (ptr, len) = self.pool.map.get();
        let size = self.stride as usize * self.height as usize;
        if self.offset.checked_add(size)? > len {
            return None;
        }
        // SAFETY: the range was just checked against the mapping, which
        // lives as long as the pool this buffer keeps alive.
        let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>().add(self.offset), size) };
        let reading = Reading::of(ptr, len, ProtFlags::READ);
        let result = f(bytes);
        if !reading.whole() {
            tracing::warn!("a client's shared memory is shorter than it said");
            return None;
        }
        Some(result)
    }

    /// Runs `f` on the buffer's pixels to have them changed. `None` when
    /// the client's file cannot be written to, or not all of it.
    ///
    /// The file is mapped once more for as long as this takes: most
    /// buffers are never written to, and a file that can only be read
    /// has to go on working for them.
    pub fn with_bytes_mut<R>(&self, f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
        let size = self.stride as usize * self.height as usize;
        let end = self.offset.checked_add(size)?;
        if end > self.pool.len() {
            return None;
        }
        let access = ProtFlags::READ | ProtFlags::WRITE;
        let ptr = Pool::map(&self.pool.fd, end, access)?;
        // SAFETY: the range lies within the mapping just made, which
        // nothing else knows of and which lives until the end of this.
        let bytes =
            unsafe { std::slice::from_raw_parts_mut(ptr.cast::<u8>().add(self.offset), size) };
        let reading = Reading::of(ptr, end, access);
        let result = f(bytes);
        let whole = reading.whole();
        // SAFETY: `bytes` is not used any more.
        let _ = unsafe { munmap(ptr, end) };
        whole.then_some(result)
    }
}

#[derive(Clone)]
pub struct DmabufBuffer {
    /// `None` when there is no renderer or the import failed.
    pub texture: Option<Texture>,
    pub size: Size,
    pub format: &'static PixelFormat,
}

/// What a `wl_buffer` stands for.
#[derive(Clone)]
pub enum Buffer {
    Shm(ShmBuffer),
    Dmabuf(DmabufBuffer),
    /// One pixel of a colour, as red, green, blue and alpha, each a
    /// part of all that 32 bits can say; see
    /// [`crate::protocol::single_pixel_buffer`].
    Pixel([u32; 4]),
}

impl Bind<WlShm> for State {
    fn bind(&mut self, this: &WlShm, _global: GlobalName) -> wire::Result {
        for format in PixelFormat::in_memory() {
            if let Some(format) = Format::from_raw(format.shm()) {
                this.format(format);
            }
        }
        Ok(())
    }
}

impl wl_shm::Requests for State {
    fn create_pool(&mut self, this: &WlShm, id: WlShmPool, fd: OwnedFd, size: i32) -> wire::Result {
        let pool = usize::try_from(size)
            .ok()
            .and_then(|size| Pool::new(fd, size));
        let Some(pool) = pool else {
            return Err(this.error(Error::InvalidFd, "cannot map the pool"));
        };
        self.pools.insert(&id, Rc::new(pool));
        Ok(())
    }
}

impl wl_shm_pool::Requests for State {
    fn create_buffer(
        &mut self,
        this: &WlShmPool,
        id: WlBuffer,
        offset: i32,
        width: i32,
        height: i32,
        stride: i32,
        format: Format,
    ) -> wire::Result {
        let error = |code, message: &str| Err(this.object().error(code as u32, message));
        let Some(format) = PixelFormat::of_shm(format.raw()) else {
            return error(Error::InvalidFormat, "unsupported format");
        };
        let pool = self.pools[this].clone();
        let fits = || {
            let end = (stride as usize)
                .checked_mul(height as usize)?
                .checked_add(offset as usize)?;
            Some(end <= pool.len())
        };
        let valid = offset >= 0 && width > 0 && height > 0 && stride / format.bytes >= width;
        if !valid || fits() != Some(true) {
            return error(Error::InvalidStride, "the buffer does not fit the pool");
        }
        let buffer = ShmBuffer {
            pool,
            offset: offset as usize,
            width,
            height,
            stride,
            format,
        };
        self.buffers.insert(&id, Buffer::Shm(buffer));
        Ok(())
    }

    fn resize(&mut self, this: &WlShmPool, size: i32) -> wire::Result {
        let pool = &self.pools[this];
        let grown = usize::try_from(size).is_ok_and(|size| size >= pool.len() && pool.resize(size));
        if !grown {
            let error = Error::InvalidFd as u32;
            return Err(this.object().error(error, "cannot resize the pool"));
        }
        Ok(())
    }

    fn destroyed(&mut self, this: &WlShmPool) {
        // Buffers keep the mapping alive on their own.
        self.pools.remove(this);
    }
}

impl wl_buffer::Requests for State {
    fn destroyed(&mut self, this: &WlBuffer) {
        self.buffers.remove(this);
    }
}

#[cfg(test)]
mod tests {
    use rustix::fs::{MemfdFlags, ftruncate, memfd_create};

    use super::*;
    use crate::render::format::ARGB8888;

    /// A buffer of 64 by 64 pixels in a file of its own, all of them 7.
    fn buffer() -> ShmBuffer {
        let fd = memfd_create("pixels", MemfdFlags::CLOEXEC).unwrap();
        let len = 64 * 64 * 4;
        rustix::io::write(&fd, &vec![7; len]).unwrap();
        ShmBuffer {
            pool: Rc::new(Pool::new(fd, len).unwrap()),
            offset: 0,
            width: 64,
            height: 64,
            stride: 64 * 4,
            format: &ARGB8888,
        }
    }

    // One test, since what is being read is known in one place for all
    // threads: the compositor reads on one.
    #[test]
    fn a_file_made_shorter_under_a_mapping_is_survived_and_noticed() {
        let sum = |bytes: &[u8]| bytes.iter().map(|byte| u64::from(*byte)).sum::<u64>();
        let shm = buffer();
        assert_eq!(shm.with_bytes(sum), Some(7 * 64 * 64 * 4));

        // Read: there is nothing where the pixels were, which is told.
        ftruncate(&shm.pool.fd, 0).unwrap();
        assert_eq!(shm.with_bytes(sum), None);
        // What is in the mapping's place stays there.
        assert_eq!(shm.with_bytes(sum), Some(0));

        // Written: the file is long enough when it is mapped, and not
        // any more when it is written to.
        let shm = buffer();
        let written = shm.with_bytes_mut(|bytes| {
            ftruncate(&shm.pool.fd, 0).unwrap();
            bytes.fill(1);
        });
        assert_eq!(written, None);
        // And cannot be mapped for writing at all from then on.
        assert_eq!(shm.with_bytes_mut(|bytes| bytes.fill(1)), None);
    }
}
