//! Comprobación de que el pendrive sigue montado donde se espera.
use super::{error::{EngineError, IoCtx, Result}, paths, platform};
use std::{fs, path::Path};

pub fn open_volume(volume: &Path) -> Result<fs::File> {
    paths::real_ancestors(volume)?;
    let file = platform::open_dir(volume).at(volume)?;
    check_mount(&file, volume)?;
    Ok(file)
}

/// En producción el descriptor debe apuntar al montaje, no al directorio vacío bajo /Volumes.
fn check_mount(fd: &fs::File, volume: &Path) -> Result<()> {
    if platform::identity(fd).at(volume)? != platform::identity(&platform::open_dir(volume).at(volume)?).at(volume)? {
        return Err(EngineError::Guard(format!("El volumen cambió: {}", volume.display())));
    }
    #[cfg(target_os = "macos")]
    if volume.parent() == Some(Path::new("/Volumes")) {
        use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: fd está abierto y stat apunta a memoria válida.
        if unsafe { libc::fstatfs(fd.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error()).at(volume);
        }
        // SAFETY: fstatfs inicializó stat y f_mntonname está terminado en NUL.
        let stat = unsafe { stat.assume_init() };
        let mounted = unsafe { std::ffi::CStr::from_ptr(stat.f_mntonname.as_ptr()) };
        if mounted.to_bytes() != volume.as_os_str().as_bytes() {
            return Err(EngineError::Invalid("El pendrive ya no está montado.".into()));
        }
    }
    Ok(())
}
