//! Primitiva de movimiento; no invocar sin registrar primero una transacción recuperable.
use super::{anchored::Dir, error::{EngineError, IoCtx, Result}, paths, platform};
use std::{ffi::OsStr, fs, path::{Path, PathBuf}};

pub fn open_volume(volume: &Path) -> Result<fs::File> {
    paths::real_ancestors(volume)?;
    let file = platform::open_dir(volume).at(volume)?;
    check_mount(&file, volume)?;
    Ok(file)
}

/// En producción el descriptor debe apuntar al montaje, no al directorio vacío bajo /Volumes.
pub fn check_mount(fd: &fs::File, volume: &Path) -> Result<()> {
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

/// Mueve la raíz completa sin reemplazar el destino. El llamador coordina trabajos,
/// worktrees y persistencia antes de invocar esta primitiva.
pub fn move_root(volume: &Path, old: &Path) -> Result<PathBuf> {
    paths::guard(old, volume)?;
    let fd = open_volume(volume)?;
    let old_dir = Dir::open(old)?;
    move_root_anchored(volume, &fd, old, old_dir)
}

pub(crate) fn move_root_anchored(volume: &Path, fd: &fs::File, old: &Path, old_dir: Dir) -> Result<PathBuf> {
    let invalid = |msg: &str| EngineError::Guard(msg.to_string());
    paths::guard(old, volume)?;
    if old_dir.path() != old { return Err(invalid("El origen ya no coincide con la carpeta abierta.")); }
    let parent = volume.join("penapp");
    let dest = parent.join("workdir");
    if parent.starts_with(old) || old.starts_with(&dest) {
        return Err(invalid("La raíz anterior se superpone con el nuevo destino."));
    }
    let mount = Dir::open(volume)?;
    check_mount(fd, volume)?;
    if mount.volume()? != old_dir.volume()? {
        return Err(invalid("La raíz anterior debe estar en el mismo volumen."));
    }
    let from = Dir::parent(old)?;
    if mount.volume()? != from.volume()? {
        return Err(invalid("El volumen cambió durante la migración."));
    }
    let penapp = OsStr::new("penapp");
    mount.mkdir(penapp, 0o755, true)?;
    mount.sync()?;
    let parent = mount.child(penapp)?;
    let vault = OsStr::new("vault");
    parent.mkdir(vault, 0o755, true)?;
    parent.child(vault)?.sync()?;
    parent.sync()?;
    check_mount(fd, volume)?;
    old_dir.check()?;
    drop(old_dir);
    from.rename(old.file_name().ok_or_else(|| invalid("Origen inválido."))?, &parent, OsStr::new("workdir"))?;
    from.sync()?;
    parent.sync()?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[test]
    fn moves_the_complete_root_without_overwriting() {
        let t = tempfile::tempdir().unwrap();
        let volume = t.path().canonicalize().unwrap();
        let old = volume.join("proyectos");
        fs::create_dir(&old).unwrap();
        fs::write(old.join(".env"), "secreto").unwrap();
        fs::create_dir(old.join(".penapp")).unwrap();
        fs::write(old.join(".penapp/estado"), "datos").unwrap();
        let new = move_root(&volume, &old).unwrap();
        assert_eq!(new, volume.join("penapp/workdir"));
        assert_eq!(fs::read_to_string(new.join(".env")).unwrap(), "secreto");
        assert_eq!(fs::read_to_string(new.join(".penapp/estado")).unwrap(), "datos");
        assert!(!old.exists());
    }

    #[test]
    fn refuses_existing_destination_without_touching_either_tree() {
        let t = tempfile::tempdir().unwrap();
        let volume = t.path().canonicalize().unwrap();
        let old = volume.join("proyectos");
        fs::create_dir(&old).unwrap();
        fs::write(old.join("origen"), "a").unwrap();
        fs::create_dir_all(volume.join("penapp/workdir")).unwrap();
        fs::write(volume.join("penapp/workdir/destino"), "b").unwrap();
        assert!(move_root(&volume, &old).is_err());
        assert_eq!(fs::read_to_string(old.join("origen")).unwrap(), "a");
        assert_eq!(fs::read_to_string(volume.join("penapp/workdir/destino")).unwrap(), "b");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_volume_root_and_symlinked_source() {
        let t = tempfile::tempdir().unwrap();
        let volume = t.path().canonicalize().unwrap();
        assert!(move_root(&volume, &volume).is_err());
        fs::create_dir(volume.join("real")).unwrap();
        symlink(volume.join("real"), volume.join("enlace")).unwrap();
        assert!(move_root(&volume, &volume.join("enlace")).is_err());
        assert!(volume.join("real").is_dir());
    }
}
