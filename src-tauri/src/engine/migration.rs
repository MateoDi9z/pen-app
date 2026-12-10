//! Primitiva de movimiento; no invocar sin registrar primero una transacción recuperable.
use super::error::{EngineError, IoCtx, Result};
use std::{ffi::CString, fs, os::{fd::{AsRawFd, FromRawFd}, unix::{ffi::OsStrExt, fs::MetadataExt}}, path::{Path, PathBuf}};

/// En producción el descriptor debe apuntar al montaje, no al directorio vacío bajo /Volumes.
pub fn check_mount(fd: &fs::File, volume: &Path) -> Result<()> {
    if volume.parent() != Some(Path::new("/Volumes")) { return Ok(()); }
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: fd está abierto y stat apunta a memoria válida.
    if unsafe { libc::fstatfs(fd.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error()).at(volume);
    }
    // SAFETY: fstatfs inicializó stat al devolver cero.
    let stat = unsafe { stat.assume_init() };
    // SAFETY: f_mntonname es un string NUL-terminated provisto por fstatfs.
    let mounted = unsafe { std::ffi::CStr::from_ptr(stat.f_mntonname.as_ptr()) };
    if mounted.to_bytes() != volume.as_os_str().as_bytes() {
        return Err(EngineError::Invalid("El pendrive ya no está montado.".into()));
    }
    Ok(())
}

/// Mueve la raíz completa sin reemplazar el destino. El llamador coordina trabajos,
/// worktrees y persistencia antes de invocar esta primitiva.
pub fn move_root(volume: &Path, old: &Path) -> Result<PathBuf> {
    let invalid = |msg: &str| EngineError::Guard(msg.to_string());
    if !volume.is_absolute() || !old.is_absolute()
        || volume.canonicalize().at(volume)? != volume
        || old.canonicalize().at(old)? != old
        || old == volume || !old.starts_with(volume)
    {
        return Err(invalid("La raíz anterior debe ser una carpeta real dentro del volumen."));
    }
    let parent = volume.join("penapp");
    let dest = parent.join("workdir");
    if parent.starts_with(old) || old.starts_with(&dest) {
        return Err(invalid("La raíz anterior se superpone con el nuevo destino."));
    }
    let volume_meta = fs::metadata(volume).at(volume)?;
    let old_meta = fs::metadata(old).at(old)?;
    if !volume_meta.is_dir() || !old_meta.is_dir() || volume_meta.dev() != old_meta.dev() {
        return Err(invalid("La raíz anterior debe estar en el mismo volumen."));
    }
    let vol_fd = fs::File::open(volume).at(volume)?;
    check_mount(&vol_fd, volume)?;
    let old_parent = old.parent().ok_or_else(|| invalid("Origen inválido."))?;
    let old_fd = fs::File::open(old_parent).at(old_parent)?;
    if vol_fd.metadata().at(volume)?.dev() != volume_meta.dev() || old_fd.metadata().at(old_parent)?.dev() != volume_meta.dev() {
        return Err(invalid("El volumen cambió durante la migración."));
    }
    // SAFETY: el descriptor ancla la creación al volumen abierto, incluso si se desmonta.
    if unsafe { libc::mkdirat(vol_fd.as_raw_fd(), c"penapp".as_ptr(), 0o755) } != 0 {
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::AlreadyExists { return Err(e).at(&parent); }
    }
    vol_fd.sync_all().at(volume)?;
    // SAFETY: openat no sigue enlaces y devuelve un descriptor propio.
    let raw = unsafe { libc::openat(vol_fd.as_raw_fd(), c"penapp".as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW) };
    if raw < 0 { return Err(std::io::Error::last_os_error()).at(&parent); }
    // SAFETY: raw proviene de openat y no tiene otro dueño.
    let parent_fd = unsafe { fs::File::from_raw_fd(raw) };
    if parent_fd.metadata().at(&parent)?.dev() != volume_meta.dev() {
        return Err(invalid("La carpeta penapp no es una carpeta real del volumen."));
    }
    // SAFETY: parent_fd ancla la creación al volumen abierto.
    if unsafe { libc::mkdirat(parent_fd.as_raw_fd(), c"vault".as_ptr(), 0o755) } != 0 {
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::AlreadyExists { return Err(e).at(&parent.join("vault")); }
    }
    // SAFETY: se exige un directorio real, sin seguir enlaces.
    let vault = unsafe { libc::openat(parent_fd.as_raw_fd(), c"vault".as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW) };
    if vault < 0 { return Err(std::io::Error::last_os_error()).at(&parent.join("vault")); }
    // SAFETY: vault es un descriptor nuevo devuelto por openat.
    let vault_fd = unsafe { fs::File::from_raw_fd(vault) };
    if vault_fd.metadata().at(&parent.join("vault"))?.dev() != volume_meta.dev() {
        return Err(invalid("La carpeta vault está en otro volumen."));
    }
    parent_fd.sync_all().at(&parent)?;
    let from = CString::new(old.file_name().ok_or_else(|| invalid("Origen inválido."))?.as_bytes())
        .map_err(|_| invalid("Ruta de origen inválida."))?;
    // SAFETY: los descriptores anclan ambos padres y RENAME_EXCL impide reemplazar el destino.
    if unsafe { libc::renameatx_np(old_fd.as_raw_fd(), from.as_ptr(), parent_fd.as_raw_fd(), c"workdir".as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(std::io::Error::last_os_error()).at(&dest);
    }
    old_fd.sync_all().at(old_parent)?;
    parent_fd.sync_all().at(&parent)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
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
