//! The listening socket, named and locked the same way libwayland does it.

use std::fs::{self, File};
use std::io;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, flock};

/// Removes the socket and its lock file when dropped.
pub struct SocketGuard {
    name: String,
    path: PathBuf,
    lock_path: PathBuf,
    _lock: File,
}

impl SocketGuard {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_file(&self.lock_path);
    }
}

/// Binds the socket of that name in `$XDG_RUNTIME_DIR`, or without one
/// the first free `wayland-N`. A name another compositor holds is an
/// error.
pub fn bind(name: Option<&str>) -> io::Result<(UnixListener, SocketGuard)> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR is not set"))?;
    if let Some(name) = name {
        return bind_in(&dir, name)?
            .ok_or_else(|| io::Error::other(format!("{name} belongs to another compositor")));
    }
    for n in 0..32 {
        if let Some(bound) = bind_in(&dir, &format!("wayland-{n}"))? {
            return Ok(bound);
        }
    }
    Err(io::Error::other("no free wayland-N socket name"))
}

/// Binds one name, unless another compositor holds its lock.
fn bind_in(dir: &Path, name: &str) -> io::Result<Option<(UnixListener, SocketGuard)>> {
    if name.is_empty() || name.contains('/') {
        return Err(io::Error::other(format!("{name:?} is not a socket name")));
    }
    let path = dir.join(name);
    let lock_path = dir.join(format!("{name}.lock"));
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)?;
    if flock(&lock, FlockOperation::NonBlockingLockExclusive).is_err() {
        return Ok(None);
    }
    // We hold the lock, so a socket file left here is stale.
    match fs::remove_file(&path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let listener = UnixListener::bind(&path)?;
    Ok(Some((
        listener,
        SocketGuard {
            name: name.to_owned(),
            path,
            lock_path,
            _lock: lock,
        },
    )))
}
