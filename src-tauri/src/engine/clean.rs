use super::error::{EngineError, IoCtx, Result};
use super::paths::{RepoPaths, check_rel, guard};
use super::platform::{Root, real_directory, remove_leaf};
use super::progress::Cancel;
use super::walk::Excludes;
use std::{fs, io, path::{Path, PathBuf}};

/// Borra `path` (dentro de `root`) sin seguir symlinks: archivos primero, cada carpeta después de su
/// contenido. Cancelable cada 256 entradas; una pasada parcial se completa en la siguiente llamada.
pub fn remove_tree(path: &Path, root: &Path, cancel: &Cancel) -> Result<()> {
    guard(path, root)?;
    let identity = Root::open(root)?;
    remove_tree_checked(path, &identity, cancel)
}

pub(super) fn remove_tree_checked(path: &Path, identity: &Root<'_>, cancel: &Cancel) -> Result<()> {
    identity.check()?;
    let md = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).at(path),
    };
    if !real_directory(&md) {
        return remove_leaf(path, &md).at(path);
    }
    if Root::open(path)?.volume() != identity.volume() {
        return Err(EngineError::Guard(format!("no se borra otro volumen: {}", path.display())));
    }
    cancel.check()?;
    let mut removed = 0u32;
    // (carpeta, ya expandida)
    let mut stack: Vec<(PathBuf, bool)> = vec![(path.to_path_buf(), false)];
    while let Some((dir, expanded)) = stack.pop() {
        identity.check()?;
        super::paths::real_ancestors(&dir)?;
        if expanded {
            fs::remove_dir(&dir).at(&dir)?;
        } else {
            stack.push((dir.clone(), true));
            for entry in fs::read_dir(&dir).at(&dir)? {
                let entry = entry.at(&dir)?;
                let p = entry.path();
                let md = entry.metadata().at(&p)?;
                if real_directory(&md) {
                    if Root::open(&p)?.volume() != identity.volume() {
                        return Err(EngineError::Guard(format!("no se borra otro volumen: {}", p.display())));
                    }
                    stack.push((p, false));
                } else {
                    remove_leaf(&p, &md).at(&p)?;
                    removed += 1;
                    if removed.is_multiple_of(256) {
                        cancel.check()?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Borra del pendrive solo las carpetas regenerables listadas (nombre ∈ `ex.dirs`) dentro del repo.
pub fn clean_regen(p: &RepoPaths, ex: &Excludes, regen_dirs: &[String], cancel: &Cancel) -> Result<()> {
    let drive = Root::open(&p.drive_root)?;
    let repo = Root::open(&p.drive)?;
    if drive.volume() != repo.volume() { return Err(EngineError::Guard("el repo está en otro volumen".into())); }
    for rel in regen_dirs {
        check_rel(rel)?;
        let name_ok = Path::new(rel).file_name().and_then(|n| n.to_str()).is_some_and(|n| ex.dirs.iter().any(|d| d == n));
        if rel == "." || !name_ok {
            return Err(EngineError::Guard(format!("no es una carpeta regenerable: {rel:?}")));
        }
        drive.check()?;
        let path = p.drive.join(rel);
        guard(&path, &p.drive)?;
        remove_tree_checked(&path, &repo, cancel)?;
    }
    Ok(())
}

/// Vacía `dir` (que se queda); lo que no existe se saltea.
pub fn purge_dir_contents(dir: &Path, root: &Path) -> Result<()> {
    guard(dir, root)?;
    super::paths::real_ancestors(dir)?;
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).at(dir),
    };
    for entry in rd {
        remove_tree(&entry.at(dir)?.path(), dir, &Cancel::default())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn removal_rejects_symlinked_ancestor() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        fs::create_dir_all(root.join("outside/tree")).unwrap();
        fs::write(root.join("outside/tree/file"), "conservar").unwrap();
        std::os::unix::fs::symlink(root.join("outside"), root.join("link")).unwrap();
        assert!(remove_tree(&root.join("link/tree"), &root, &Cancel::default()).is_err());
        assert_eq!(fs::read(root.join("outside/tree/file")).unwrap(), b"conservar");
    }
    use crate::engine::testutil::{env, write};
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    fn names(v: &[&str]) -> Vec<String> { v.iter().map(|s| s.to_string()).collect() }

    fn fixture() -> crate::engine::testutil::Env {
        let e = env("Proj", "repo");
        let d = &e.paths.drive;
        write(d, "node_modules/a", "x");
        write(d, "target/b", "x");
        write(d, "src/c", "x");
        e
    }

    #[test] fn clean_removes_only_listed_regen_dirs() {
        let e = fixture();
        let d = &e.paths.drive;
        clean_regen(&e.paths, &Excludes::default(), &names(&["node_modules", "target"]), &Cancel::default()).unwrap();
        assert!(!d.join("node_modules").exists() && !d.join("target").exists() && d.join("src/c").exists());
    }
    #[test] fn clean_refuses_non_regen_names() {
        let e = fixture();
        let r = clean_regen(&e.paths, &Excludes::default(), &names(&["src"]), &Cancel::default());
        assert!(matches!(r, Err(EngineError::Guard(_))));
        assert!(e.paths.drive.join("src/c").exists());
        assert!(clean_regen(&e.paths, &Excludes::default(), &names(&["."]), &Cancel::default()).is_err());
    }
    #[test] fn clean_refuses_paths_outside_repo() {
        let e = fixture();
        write(e.paths.drive.parent().unwrap(), "otro/node_modules/z", "x");
        assert!(clean_regen(&e.paths, &Excludes::default(), &names(&["../otro/node_modules"]), &Cancel::default()).is_err());
        assert!(e.paths.drive.parent().unwrap().join("otro/node_modules/z").exists());
    }
    #[test] fn clean_resumes_after_cancel() {
        let e = fixture();
        let d = &e.paths.drive;
        let c = Cancel::default();
        c.cancel();
        let regen = names(&["node_modules"]);
        assert!(matches!(clean_regen(&e.paths, &Excludes::default(), &regen, &c), Err(EngineError::Cancelled)));
        clean_regen(&e.paths, &Excludes::default(), &regen, &Cancel::default()).unwrap();
        assert!(!d.join("node_modules").exists());
    }
    #[test] fn clean_fails_when_drive_repo_missing() {
        let e = env("Proj", "repo");
        let r = clean_regen(&e.paths, &Excludes::default(), &names(&["node_modules"]), &Cancel::default());
        assert!(matches!(r, Err(EngineError::Io { .. })));
    }
    #[cfg(unix)]
    #[test] fn remove_tree_does_not_follow_symlinks() {
        let e = fixture();
        let d = &e.paths.drive;
        let out = d.parent().unwrap().join("fuera");
        write(&out, "keep", "x");
        symlink(&out, d.join("node_modules/link")).unwrap();
        clean_regen(&e.paths, &Excludes::default(), &names(&["node_modules"]), &Cancel::default()).unwrap();
        assert!(!d.join("node_modules").exists());
        assert!(out.join("keep").exists());
    }
    #[cfg(unix)]
    #[test] fn remove_tree_removes_symlink_root_and_many_files() {
        let e = fixture();
        let d = &e.paths.drive;
        for i in 0..600 { write(d, &format!("node_modules/p{}/f{i}", i % 7), "x"); }
        remove_tree(&d.join("node_modules"), d, &Cancel::default()).unwrap();
        assert!(!d.join("node_modules").exists());
        symlink(d.join("src"), d.join("ln")).unwrap();
        remove_tree(&d.join("ln"), d, &Cancel::default()).unwrap();
        assert!(d.join("src/c").exists() && fs::symlink_metadata(d.join("ln")).is_err());
    }
    #[test] fn purge_dir_contents_empties_but_keeps_dir() {
        let e = env("Proj", "repo");
        let root = &e.paths.drive_root;
        write(root, "trash/x/1", "x");
        write(root, "trash/y", "x");
        purge_dir_contents(&root.join("trash"), root).unwrap();
        assert!(root.join("trash").is_dir() && fs::read_dir(root.join("trash")).unwrap().next().is_none());
        purge_dir_contents(&root.join("nada"), root).unwrap();
    }
}
