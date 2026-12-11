//! Operaciones sobre hijos directos de un directorio abierto.
use super::{error::{EngineError, IoCtx, Result}, paths, platform};
use std::{ffi::OsStr, fs::File, io, path::{Component, Path, PathBuf}};
#[cfg(windows)]
use std::fs;
#[cfg(unix)]
use std::{ffi::CString, os::{fd::{AsRawFd, FromRawFd}, unix::ffi::OsStrExt}};

pub(crate) struct Dir {
    file: File,
    path: PathBuf,
}

impl Dir {
    pub(super) fn path(&self) -> &Path { &self.path }

    pub fn open(path: &Path) -> Result<Self> {
        paths::real_ancestors(path)?;
        Ok(Self { file: platform::open_dir(path).at(path)?, path: path.to_path_buf() })
    }

    pub fn parent(path: &Path) -> Result<Self> {
        Self::open(path.parent().ok_or_else(|| EngineError::Guard(format!("ruta sin padre: {}", path.display())))?)
    }

    pub fn volume(&self) -> Result<u64> {
        Ok(platform::identity(&self.file).at(&self.path)?.volume)
    }

    pub fn check(&self) -> Result<()> {
        paths::real_ancestors(&self.path)?;
        let current = platform::open_dir(&self.path).at(&self.path)?;
        if platform::identity(&current).at(&self.path)? != platform::identity(&self.file).at(&self.path)? {
            return Err(EngineError::Guard(format!("cambió la carpeta: {}", self.path.display())));
        }
        Ok(())
    }

    pub fn sync(&self) -> Result<()> {
        platform::sync_dir(&self.file).at(&self.path)
    }

    pub fn set_mode(&self, mode: u32) -> Result<()> {
        platform::set_mode(&self.file, mode).at(&self.path)
    }

    fn path_of(&self, name: &OsStr) -> Result<PathBuf> {
        let mut parts = Path::new(name).components();
        if !matches!(parts.next(), Some(Component::Normal(n)) if n == name) || parts.next().is_some() {
            return Err(EngineError::Guard(format!("nombre inválido: {name:?}")));
        }
        Ok(self.path.join(name))
    }

    pub fn descend(&self, path: &Path) -> Result<Self> {
        let mut dir = Self { file: self.file.try_clone().at(&self.path)?, path: self.path.clone() };
        for c in path.components() {
            let Component::Normal(part) = c else { return Err(EngineError::Guard(format!("ruta inválida: {}", path.display()))); };
            dir = dir.child(part)?;
        }
        Ok(dir)
    }

    pub fn child(&self, name: &OsStr) -> Result<Self> {
        let path = self.path_of(name)?;
        #[cfg(unix)]
        let file = self.open_at(name, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW, &path)?;
        #[cfg(windows)]
        let file = {
            self.check()?;
            platform::open_dir(&path).at(&path)?
        };
        if platform::identity(&file).at(&path)?.volume != self.volume()? {
            return Err(EngineError::Guard(format!("la carpeta está en otro volumen: {}", path.display())));
        }
        Ok(Self { file, path })
    }

    #[cfg(unix)]
    fn open_at(&self, name: &OsStr, flags: libc::c_int, path: &Path) -> Result<File> {
        let name = c(name, path)?;
        // SAFETY: el descriptor y el nombre son válidos; el archivo creado usa modo inicial 0600.
        let fd = unsafe { libc::openat(self.file.as_raw_fd(), name.as_ptr(), flags | libc::O_CLOEXEC, 0o600 as libc::c_int) };
        if fd < 0 { return Err(io::Error::last_os_error()).at(path); }
        // SAFETY: openat devolvió un descriptor nuevo con un solo dueño.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub fn open_file(&self, name: &OsStr) -> Result<File> {
        let path = self.path_of(name)?;
        #[cfg(unix)]
        let file = self.open_at(name, libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK, &path)?;
        #[cfg(windows)]
        let file = { self.check()?; platform::open_file(&path).at(&path)? };
        if !file.metadata().at(&path)?.is_file() || platform::identity(&file).at(&path)?.volume != self.volume()? {
            return Err(EngineError::Guard(format!("no es un archivo normal del volumen: {}", path.display())));
        }
        Ok(file)
    }

    pub fn create(&self, name: &OsStr) -> Result<File> {
        let path = self.path_of(name)?;
        #[cfg(unix)]
        { self.open_at(name, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW, &path) }
        #[cfg(windows)]
        {
            self.check()?;
            File::options().read(true).write(true).create_new(true).open(&path).at(&path)
        }
    }

    pub fn mkdir(&self, name: &OsStr, mode: u32, existing: bool) -> Result<()> {
        let path = self.path_of(name)?;
        #[cfg(unix)]
        let result = {
            let name = c(name, &path)?;
            // SAFETY: el descriptor y el nombre son válidos.
            let rc = unsafe { libc::mkdirat(self.file.as_raw_fd(), name.as_ptr(), mode as libc::mode_t) };
            if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
        };
        #[cfg(windows)]
        let result = { let _ = mode; self.check()?; fs::create_dir(&path) };
        match result {
            Err(e) if existing && e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            other => other.at(&path),
        }
    }

    pub fn link(&self, name: &OsStr, target: &str) -> Result<()> {
        let path = self.path_of(name)?;
        #[cfg(unix)]
        {
            let name = c(name, &path)?;
            let target = c(OsStr::new(target), &path)?;
            // SAFETY: el descriptor y los dos nombres permanecen válidos.
            if unsafe { libc::symlinkat(target.as_ptr(), self.file.as_raw_fd(), name.as_ptr()) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error()).at(&path)
            }
        }
        #[cfg(windows)]
        { self.check()?; platform::create_link(target, &path).at(&path) }
    }

    pub fn rename(&self, name: &OsStr, other: &Dir, dest: &OsStr) -> Result<()> {
        let source = self.path_of(name)?;
        let target = other.path_of(dest)?;
        self.check()?;
        other.check()?;
        #[cfg(unix)]
        platform::rename_at(&self.file, &c(name, &source)?, &other.file, &c(dest, &target)?).at(&target)?;
        #[cfg(windows)]
        platform::publish(&source, &target)?;
        Ok(())
    }

    pub fn unlink(&self, name: &OsStr, dir: bool) -> Result<()> {
        let path = self.path_of(name)?;
        #[cfg(unix)]
        {
            let name = c(name, &path)?;
            let flags = if dir { libc::AT_REMOVEDIR } else { 0 };
            // SAFETY: descriptor y nombre válidos; unlinkat no sigue el enlace final.
            if unsafe { libc::unlinkat(self.file.as_raw_fd(), name.as_ptr(), flags) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error()).at(&path)
            }
        }
        #[cfg(windows)]
        {
            self.check()?;
            if dir { fs::remove_dir(&path).at(&path) } else { fs::remove_file(&path).at(&path) }
        }
    }
}

#[cfg(unix)]
fn c(name: &OsStr, path: &Path) -> Result<CString> {
    CString::new(name.as_bytes()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e)).at(path)
}
