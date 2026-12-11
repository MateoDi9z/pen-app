use super::error::{EngineError, IoCtx, Result};
use super::progress::{Cancel, Phase, Progress, ProgressFn};
use super::snapshot::{Kind, Snapshot, kind_of};
use super::{fsutil::unique_name, paths, platform};
use rayon::prelude::*;
use std::{
    fs,
    io,
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Mutex, atomic::{AtomicU64, Ordering}},
    time::{Duration, UNIX_EPOCH},
};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

fn tmp_path(dst: &Path) -> PathBuf {
    dst.with_file_name(format!(".{}.penapp-tmp", unique_name()))
}

fn create_temp(path: &Path) -> io::Result<fs::File> {
    let mut opts = fs::File::options();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    opts.open(path)
}

fn write_file(src: &Path, mut f: fs::File, mtime_s: i64, mtime_ns: u32, mode: u32, durable: bool) -> io::Result<()> {
    io::copy(&mut platform::open_file(src)?, &mut f)?;
    let t = if mtime_s >= 0 {
        UNIX_EPOCH + Duration::new(mtime_s as u64, mtime_ns)
    } else {
        UNIX_EPOCH - Duration::new(mtime_s.unsigned_abs(), 0) + Duration::new(0, mtime_ns)
    };
    f.set_times(fs::FileTimes::new().set_modified(t))?;
    platform::set_mode(&f, mode)?;
    if durable {
        platform::sync_file(&f)?;
    }
    Ok(())
}

pub fn write_entry(src: &Path, dst: &Path, kind: &Kind, durable: bool) -> Result<()> {
    if let Some(parent) = src.parent() { paths::real_ancestors(parent)?; }
    if let Some(parent) = dst.parent() { paths::real_ancestors(parent)?; }
    let dst_is_dir = match fs::symlink_metadata(dst) {
        Ok(md) => Some(platform::real_directory(&md)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).at(dst),
    };
    if dst_is_dir.is_some_and(|dir| dir != kind.dir_mode().is_some()) {
        return Err(EngineError::Guard(format!("tipo de entrada incompatible: {}", dst.display())));
    }
    match kind {
        Kind::Dir | Kind::DirMode { .. } => ensure_dir(dst, dst_is_dir == Some(true)),
        Kind::Symlink { target } => {
            let tmp = tmp_path(dst);
            platform::create_link(target, &tmp).at(dst)?;
            let res = platform::replace(&tmp, dst);
            if res.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            res.at(dst)
        }
        Kind::File { mtime_s, mtime_ns, mode, .. } => {
            let tmp = tmp_path(dst);
            let file = create_temp(&tmp).at(dst)?;
            let res = write_file(src, file, *mtime_s, *mtime_ns, *mode, durable)
                .and_then(|()| platform::replace(&tmp, dst));
            if res.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            res.at(dst)
        }
    }
}

fn ensure_dir(path: &Path, exists: bool) -> Result<()> {
    if !exists { fs::create_dir(path).at(path)?; }
    Ok(())
}

pub(super) fn set_dir_mode(path: &Path, mode: u32, durable: bool) -> Result<()> {
    let dir = platform::open_dir(path).at(path)?;
    platform::set_mode(&dir, mode).at(path)?;
    if durable { platform::sync_dir(&dir).at(path)?; }
    Ok(())
}

/// Crea nombres exactos en el volumen de destino antes de modificar el repo.
/// También representa las entradas antiguas: un cambio de grafía puede ser un alias,
/// aun si el plan iba a borrar ese nombre.
pub(super) fn probe(
    volume: &Path, target: &Path, incoming: &Snapshot, existing: &Snapshot, root_mode: u32,
    check: &(dyn Fn() -> Result<()> + Sync),
) -> Result<()> {
    check()?;
    let scratch = volume.join(format!(".penapp-probe-{}", unique_name()));
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(&scratch).at(&scratch)?;
    #[cfg(windows)]
    fs::create_dir(&scratch).at(&scratch)?;
    let result = (|| {
        let probe_entry = |path: &Path, mode: Option<u32>| -> Result<()> {
            if let Some(mode) = mode {
                fs::create_dir(path).at(path)?;
                set_dir_mode(path, mode, false)?;
            } else {
                create_temp(path).at(path)?;
            }
            Ok(())
        };
        probe_entry(&scratch.join("root-mode"), Some(root_mode)).map_err(|e| {
            EngineError::Guard(format!("no se puede reproducir el modo de {}: {e}", target.display()))
        })?;
        let tree = scratch.join("tree");
        fs::create_dir(&tree).at(&tree)?;
        let keys: BTreeSet<_> = incoming.keys().chain(existing.keys()).collect();
        let mut file_modes = BTreeSet::new();
        let mut dir_modes = BTreeSet::new();
        for key in keys {
            check()?;
            paths::check_key(key)?;
            let path = tree.join(key);
            let actual = target.join(key);
            // Incluye alias con entradas del destino que el recorrido omitió.
            if incoming.contains_key(key) && fs::symlink_metadata(&actual).is_ok() {
                let parent = actual.parent().ok_or_else(|| EngineError::Guard(key.clone()))?;
                let mut exact = false;
                for entry in fs::read_dir(parent).at(parent)? {
                    exact |= Some(entry.at(parent)?.file_name().as_os_str()) == actual.file_name();
                }
                if !exact {
                    return Err(EngineError::Guard(format!("colisión con una entrada existente: {}", actual.display())));
                }
            }
            let a = incoming.get(key);
            let b = existing.get(key);
            let is_dir = [a, b].into_iter().flatten().any(|k| k.dir_mode().is_some());
            let creation = if is_dir { fs::create_dir(&path) } else { create_temp(&path).map(drop) };
            if let Err(e) = creation {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    return Err(EngineError::Guard(format!("colisión de nombres: {}", actual.display())));
                }
                return Err(e).at(&actual);
            }
            if let Some(k) = a {
                match k {
                    Kind::Symlink { target: link } => {
                        let trial = scratch.join(unique_name());
                        platform::create_link(link, &trial).at(&actual)?;
                    }
                    Kind::File { mode, .. } if file_modes.insert(*mode) => {
                        let trial = scratch.join(unique_name());
                        let f = create_temp(&trial).at(&actual)?;
                        platform::set_mode(&f, *mode).at(&actual)?;
                        // Windows no puede eliminar normalmente un temporal con READONLY.
                        #[cfg(windows)]
                        platform::set_mode(&f, 0o644).at(&actual)?;
                    }
                    k if k.dir_mode().is_some_and(|mode| dir_modes.insert(mode)) => {
                        let trial = scratch.join(unique_name());
                        fs::create_dir(&trial).at(&actual)?;
                        set_dir_mode(&trial, k.dir_mode().unwrap_or(0o755), false)?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    })();
    let cleanup = check().and_then(|()| remove_path(&scratch, volume));
    result.and(cleanup)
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
    validate_paths(snap, paths)?;
    let source = platform::Root::open(src_root)?;
    let target = platform::Root::open(dst_root)?;
    copy_checked(src_root, dst_root, snap, paths, durable, progress, cancel, &|| {
        source.check()?;
        target.check()
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn copy_checked(
    src_root: &Path, dst_root: &Path, snap: &mut Snapshot, paths: &[String], durable: bool,
    progress: ProgressFn, cancel: &Cancel, check: &(dyn Fn() -> Result<()> + Sync),
) -> Result<()> {
    validate_paths(snap, paths)?;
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
        if snap[*p].dir_mode().is_some() {
            cancel.check()?;
            check()?;
            write_entry(&src_root.join(p), &dst_root.join(p), &snap[*p], durable)?;
        }
    }
    let items: Vec<(&String, &Kind)> =
        paths.iter().map(|p| (p, &snap[p])).filter(|(_, k)| k.dir_mode().is_none()).collect();
    let files_total = items.len() as u64;
    let bytes_total: u64 = items.iter().map(|(_, k)| if let Kind::File { size, .. } = k { *size } else { 0 }).sum();
    let (files_done, bytes_done) = (AtomicU64::new(0), AtomicU64::new(0));
    let emit = |fd: u64, bd: u64| {
        progress(&Progress { phase: Phase::Copying, files_done: fd, files_total, bytes_done: bd, bytes_total });
    };
    let updated: Mutex<Vec<(String, Kind)>> = Mutex::new(Vec::new());
    items.par_iter().try_for_each(|(p, kind)| -> Result<()> {
        cancel.check()?;
        check()?;
        let (src, dst) = (src_root.join(p), dst_root.join(p));
        write_entry(&src, &dst, kind, durable)?;
        let mut final_kind = (*kind).clone();
        if matches!(kind, Kind::File { .. }) {
            let now = kind_of(&src)?;
            if now != **kind {
                check()?;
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
    for p in sorted.into_iter().rev() {
        if let Some(mode) = snap[p].dir_mode() {
            cancel.check()?;
            check()?;
            set_dir_mode(&dst_root.join(p), mode, durable)?;
        }
    }
    // Los callbacks paralelos pueden llegar desordenados: este último garantiza el estado completo.
    emit(files_total, bytes_done.load(Ordering::SeqCst));
    Ok(())
}

fn validate_paths(snap: &Snapshot, keys: &[String]) -> Result<()> {
    for p in keys {
        paths::check_key(p)?;
        if !snap.contains_key(p) {
            return Err(EngineError::Guard(format!("bug: {p} no está en la foto")));
        }
    }
    Ok(())
}

pub fn remove_path(path: &Path, root: &Path) -> Result<()> {
    super::clean::remove_tree(path, root, &Cancel::default())
}

pub fn full_fsync(path: &Path) -> Result<()> {
    platform::sync_final(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::testutil::{noop_progress, write};
    use std::{fs, path::Path, sync::Mutex, time::{Duration, UNIX_EPOCH}};
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn root() -> (tempfile::TempDir, std::path::PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let r = dunce::canonicalize(t.path()).unwrap();
        (t, r)
    }
    fn set_mtime(p: &Path, s: u64, ns: u32) {
        let f = fs::File::options().write(true).open(p).unwrap();
        f.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::new(s, ns))).unwrap();
    }

    #[cfg(unix)]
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
    #[cfg(unix)]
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
    #[cfg(unix)]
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
        snap.insert("f.txt".into(), Kind::File { size: 1, mtime_s: 42, mtime_ns: 0, mode, digest: None });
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
