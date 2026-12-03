use super::error::{EngineError, IoCtx, Result};
use super::paths::guard;
use super::progress::{Cancel, Phase, Progress, ProgressFn};
use super::snapshot::{Kind, Snapshot, kind_of};
use rayon::prelude::*;
use std::{
    fs,
    io,
    os::unix::{fs::{PermissionsExt, symlink}, io::AsRawFd},
    path::{Path, PathBuf},
    sync::{Mutex, atomic::{AtomicU64, Ordering}},
    time::{Duration, UNIX_EPOCH},
};

/// Hermano temporal `.<nombre>.penapp-tmp`.
fn tmp_path(dst: &Path) -> PathBuf {
    let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    dst.with_file_name(format!(".{name}.penapp-tmp"))
}

fn remove_leftover(tmp: &Path) {
    let _ = fs::remove_file(tmp);
}

fn write_file(src: &Path, tmp: &Path, dst: &Path, mtime_s: i64, mtime_ns: u32, mode: u32, durable: bool) -> io::Result<()> {
    remove_leftover(tmp);
    fs::copy(src, tmp)?;
    // fs::copy copia el modo del origen (puede ser 0o444): hay que poder escribir para fijar mtime.
    fs::set_permissions(tmp, fs::Permissions::from_mode(0o600))?;
    let f = fs::File::options().write(true).open(tmp)?;
    let t = if mtime_s >= 0 {
        UNIX_EPOCH + Duration::new(mtime_s as u64, mtime_ns)
    } else {
        UNIX_EPOCH - Duration::new(mtime_s.unsigned_abs(), 0) + Duration::new(0, mtime_ns)
    };
    f.set_times(fs::FileTimes::new().set_modified(t))?;
    if durable {
        // fsync simple: File::sync_all haría F_FULLFSYNC por archivo (muy lento por USB).
        // SAFETY: fd válido mientras `f` vive.
        if unsafe { libc::fsync(f.as_raw_fd()) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    drop(f);
    fs::set_permissions(tmp, fs::Permissions::from_mode(mode))?;
    fs::rename(tmp, dst)
}

pub fn write_entry(src: &Path, dst: &Path, kind: &Kind, durable: bool) -> Result<()> {
    let dst_is_dir = fs::symlink_metadata(dst).map(|m| m.is_dir()).unwrap_or(false);
    let dst_exists = fs::symlink_metadata(dst).is_ok();
    match kind {
        Kind::Dir if dst_exists && !dst_is_dir => {
            return Err(EngineError::Guard(format!("{} existe y no es una carpeta", dst.display())));
        }
        Kind::File { .. } | Kind::Symlink { .. } if dst_is_dir => {
            return Err(EngineError::Guard(format!("{} existe y es una carpeta", dst.display())));
        }
        _ => {}
    }
    match kind {
        Kind::Dir => match fs::create_dir(dst) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && dst_is_dir => Ok(()),
            r => r.at(dst),
        },
        Kind::Symlink { target } => {
            let tmp = tmp_path(dst);
            remove_leftover(&tmp);
            let res = symlink(target, &tmp).and_then(|()| fs::rename(&tmp, dst));
            if res.is_err() {
                remove_leftover(&tmp);
            }
            res.at(dst)
        }
        Kind::File { mtime_s, mtime_ns, mode, .. } => {
            let tmp = tmp_path(dst);
            let res = write_file(src, &tmp, dst, *mtime_s, *mtime_ns, *mode, durable);
            if res.is_err() {
                remove_leftover(&tmp);
            }
            res.at(dst)
        }
    }
}

pub fn copy_all(
    src_root: &Path,
    dst_root: &Path,
    snap: &mut Snapshot,
    paths: &[String],
    durable: bool,
    progress: ProgressFn,
    cancel: &Cancel,
) -> Result<()> {
    for p in paths {
        if !snap.contains_key(p) {
            return Err(EngineError::Guard(format!("bug: {p} no está en la foto")));
        }
    }
    // No se recrea una raíz de destino desaparecida (pendrive/carpeta perdidos).
    if !dst_root.is_dir() {
        return Err(EngineError::Io {
            path: dst_root.to_path_buf(),
            source: io::Error::new(io::ErrorKind::NotFound, "la carpeta de destino no existe"),
        });
    }
    let mut sorted: Vec<&String> = paths.iter().collect();
    sorted.sort();
    for p in &sorted {
        if matches!(snap[*p], Kind::Dir) {
            cancel.check()?;
            write_entry(&src_root.join(p), &dst_root.join(p), &Kind::Dir, durable)?;
        }
    }
    let items: Vec<(&String, &Kind)> =
        paths.iter().map(|p| (p, &snap[p])).filter(|(_, k)| !matches!(k, Kind::Dir)).collect();
    let files_total = items.len() as u64;
    let bytes_total: u64 = items.iter().map(|(_, k)| if let Kind::File { size, .. } = k { *size } else { 0 }).sum();
    let (files_done, bytes_done) = (AtomicU64::new(0), AtomicU64::new(0));
    let emit = |fd: u64, bd: u64| {
        progress(&Progress { phase: Phase::Copying, files_done: fd, files_total, bytes_done: bd, bytes_total });
    };
    let updated: Mutex<Vec<(String, Kind)>> = Mutex::new(Vec::new());
    items.par_iter().try_for_each(|(p, kind)| -> Result<()> {
        cancel.check()?;
        let (src, dst) = (src_root.join(p), dst_root.join(p));
        write_entry(&src, &dst, kind, durable)?;
        let mut final_kind = (*kind).clone();
        if matches!(kind, Kind::File { .. }) {
            let now = kind_of(&src)?;
            if now != **kind {
                write_entry(&src, &dst, &now, durable)?;
                if kind_of(&src)? != now {
                    return Err(EngineError::ChangedDuringCopy((*p).clone()));
                }
                updated.lock().map_err(|_| EngineError::Guard("bug: mutex envenenado".into()))?.push(((*p).clone(), now.clone()));
                final_kind = now;
            }
        }
        let size = if let Kind::File { size, .. } = final_kind { size } else { 0 };
        let fd = files_done.fetch_add(1, Ordering::SeqCst) + 1;
        let bd = bytes_done.fetch_add(size, Ordering::SeqCst) + size;
        emit(fd, bd);
        Ok(())
    })?;
    for (p, k) in updated.into_inner().unwrap_or_default() {
        snap.insert(p, k);
    }
    // Los callbacks paralelos pueden llegar desordenados: este último garantiza el estado completo.
    emit(files_total, bytes_done.load(Ordering::SeqCst));
    Ok(())
}

pub fn remove_path(path: &Path, root: &Path) -> Result<()> {
    guard(path, root)?;
    let md = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).at(path),
    };
    if md.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }.at(path)
}

pub fn full_fsync(path: &Path) -> Result<()> {
    let f = fs::File::open(path).at(path)?;
    // SAFETY: fd válido mientras `f` vive.
    if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_FULLFSYNC) } == -1 {
        // SAFETY: sync() no tiene precondiciones.
        unsafe { libc::sync() };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::testutil::{noop_progress, write};
    use std::{fs, path::Path, sync::Mutex, time::{Duration, UNIX_EPOCH}};
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn root() -> (tempfile::TempDir, std::path::PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let r = t.path().canonicalize().unwrap();
        (t, r)
    }
    fn set_mtime(p: &Path, s: u64, ns: u32) {
        let f = fs::File::options().write(true).open(p).unwrap();
        f.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::new(s, ns))).unwrap();
    }

    #[test] fn write_entry_copies_content_mode_and_exact_mtime() {
        let (_t, r) = root();
        let (src, dst) = (r.join("a.txt"), r.join("b.txt"));
        fs::write(&src, "hola").unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o640)).unwrap();
        set_mtime(&src, 1_700_000_000, 123_456_789);
        write_entry(&src, &dst, &kind_of(&src).unwrap(), true).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), fs::read(&src).unwrap());
        assert_eq!(kind_of(&dst).unwrap(), kind_of(&src).unwrap());
    }
    #[test] fn write_entry_replaces_read_only_destination() {
        let (_t, r) = root();
        let (src, dst) = (r.join("s"), r.join("d"));
        fs::write(&dst, "viejo").unwrap();
        fs::set_permissions(&dst, fs::Permissions::from_mode(0o444)).unwrap();
        fs::write(&src, "nuevo").unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o444)).unwrap();
        write_entry(&src, &dst, &kind_of(&src).unwrap(), true).unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), "nuevo");
        assert!(matches!(kind_of(&dst).unwrap(), Kind::File { mode: 0o444, .. }));
    }
    #[test] fn write_entry_copies_symlinks_without_following() {
        let (_t, r) = root();
        for (i, target) in ["/etc/hosts", "../fuera", "a.txt"].iter().enumerate() {
            let (src, dst) = (r.join(format!("l{i}")), r.join(format!("m{i}")));
            symlink(target, &src).unwrap();
            write_entry(&src, &dst, &kind_of(&src).unwrap(), false).unwrap();
            assert_eq!(fs::read_link(&dst).unwrap(), Path::new(target));
        }
    }
    #[test] fn write_entry_leaves_no_tmp_files() {
        let (_t, r) = root();
        fs::create_dir_all(r.join("d")).unwrap();
        for n in ["x", "y", "z"] {
            write(&r, n, n);
            write_entry(&r.join(n), &r.join("d").join(n), &kind_of(&r.join(n)).unwrap(), true).unwrap();
        }
        let names: Vec<_> = fs::read_dir(r.join("d")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 3);
        assert!(names.iter().all(|n| !n.ends_with(".penapp-tmp")));
    }
    #[test] fn write_entry_rejects_type_mismatch() {
        let (_t, r) = root();
        write(&r, "f", "x");
        fs::create_dir(r.join("d")).unwrap();
        assert!(matches!(write_entry(&r.join("f"), &r.join("d"), &kind_of(&r.join("f")).unwrap(), false), Err(EngineError::Guard(_))));
        assert!(matches!(write_entry(&r.join("d"), &r.join("f"), &Kind::Dir, false), Err(EngineError::Guard(_))));
    }
    #[test] fn copy_all_creates_empty_dirs_and_reports_progress() {
        let (_t, r) = root();
        let (s, d) = (r.join("s"), r.join("d"));
        fs::create_dir_all(&d).unwrap();
        write(&s, "a/1.txt", "uno");
        write(&s, "2.txt", "dos");
        fs::create_dir_all(s.join("vacia")).unwrap();
        let mut snap = Snapshot::new();
        let paths: Vec<String> = ["a", "a/1.txt", "2.txt", "vacia"].iter().map(|p| p.to_string()).collect();
        for p in &paths { snap.insert(p.clone(), kind_of(&s.join(p)).unwrap()); }
        let last = Mutex::new(None);
        let cb = |p: &Progress| { *last.lock().unwrap() = Some(p.clone()); };
        copy_all(&s, &d, &mut snap, &paths, true, &cb, &Cancel::default()).unwrap();
        assert!(d.join("vacia").is_dir());
        assert_eq!(fs::read_to_string(d.join("a/1.txt")).unwrap(), "uno");
        let p = last.lock().unwrap().clone().unwrap();
        assert_eq!((p.files_done, p.files_total, p.bytes_done, p.bytes_total), (2, 2, 6, 6));
        let _ = noop_progress();
    }
    #[test] fn copy_all_recopies_and_updates_snapshot_when_source_differs() {
        let (_t, r) = root();
        let (s, d) = (r.join("s"), r.join("d"));
        fs::create_dir_all(&d).unwrap();
        write(&s, "f.txt", "contenido real");
        set_mtime(&s.join("f.txt"), 1_700_000_000, 5);
        let real = kind_of(&s.join("f.txt")).unwrap();
        let Kind::File { mode, .. } = real else { panic!("no es archivo") };
        let mut snap = Snapshot::new();
        snap.insert("f.txt".into(), Kind::File { size: 1, mtime_s: 42, mtime_ns: 0, mode });
        copy_all(&s, &d, &mut snap, &["f.txt".to_string()], true, &noop_progress(), &Cancel::default()).unwrap();
        assert_eq!(snap["f.txt"], real);
        assert_eq!(kind_of(&d.join("f.txt")).unwrap(), real);
        assert_eq!(fs::read(d.join("f.txt")).unwrap(), fs::read(s.join("f.txt")).unwrap());
    }
    #[test] fn copy_all_rejects_path_missing_from_snapshot() {
        let (_t, r) = root();
        let mut snap = Snapshot::new();
        let res = copy_all(&r, &r.join("d"), &mut snap, &["x".to_string()], false, &noop_progress(), &Cancel::default());
        assert!(matches!(res, Err(EngineError::Guard(_))));
    }
    #[test] fn remove_path_guards_and_removes() {
        let (_t, r) = root();
        write(&r, "t/a/b", "x");
        assert!(remove_path(&r, &r).is_err());
        remove_path(&r.join("t"), &r).unwrap();
        assert!(!r.join("t").exists());
        remove_path(&r.join("t"), &r).unwrap();
    }
    #[test] fn full_fsync_works_on_file_and_dir() {
        let (_t, r) = root();
        write(&r, "f", "x");
        full_fsync(&r.join("f")).unwrap();
        full_fsync(&r).unwrap();
        assert!(full_fsync(&r.join("nada")).is_err());
    }
}
