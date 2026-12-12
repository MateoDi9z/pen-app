use std::fs::{self, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

pub(super) type Stream = UnixStream;

#[derive(Clone)]
pub(super) struct Endpoint(PathBuf);

impl Endpoint {
    pub fn new(data: &Path) -> io::Result<Self> {
        Ok(Self(directory(data)?.join("socket")))
    }

    pub fn connect(&self) -> io::Result<Stream> {
        UnixStream::connect(&self.0)
    }

    pub fn cleanup(&self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub(super) struct Listener {
    socket: UnixListener,
    endpoint: Endpoint,
}

impl Listener {
    pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        match fs::remove_file(&endpoint.0) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let socket = UnixListener::bind(&endpoint.0)?;
        fs::set_permissions(&endpoint.0, fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            socket,
            endpoint: endpoint.clone(),
        })
    }

    pub fn accept(&mut self) -> io::Result<Stream> {
        self.socket.accept().map(|(stream, _)| stream)
    }

    pub fn wake(&self) -> impl FnOnce() + Send + Sync + 'static {
        let endpoint = self.endpoint.clone();
        move || {
            let _ = endpoint.connect();
        }
    }

    pub fn stop_accepting(&self) {
        self.endpoint.cleanup();
        let _ = self.socket.set_nonblocking(true);
    }
}

pub(super) fn directory(data: &Path) -> io::Result<PathBuf> {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    dunce::canonicalize(data)?.hash(&mut hash);
    // SAFETY: geteuid no recibe punteros y no modifica memoria.
    let uid = unsafe { libc::geteuid() };
    let dir = PathBuf::from(format!("/tmp/penapp-{uid}-{:016x}", hash.finish()));
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other("El directorio IPC no es privado."));
    }
    Ok(dir)
}

pub(super) fn lock_file(data: &Path, wait: bool) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(data.join("runtime.lock"))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("El lock no es un archivo regular."));
    }
    let mode = libc::LOCK_EX | if wait { 0 } else { libc::LOCK_NB };
    // SAFETY: el descriptor permanece abierto hasta soltar el dueño.
    if unsafe { libc::flock(file.as_raw_fd(), mode) } != 0 {
        let e = io::Error::last_os_error();
        if !wait && e.kind() == io::ErrorKind::WouldBlock {
            return Ok(None);
        }
        return Err(e);
    }
    Ok(Some(file))
}
