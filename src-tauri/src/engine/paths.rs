use super::error::{EngineError, Result};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug)]
pub struct RepoPaths {
    pub mac_root: PathBuf,
    pub drive_root: PathBuf,
    pub mac: PathBuf,
    pub drive: PathBuf,
}

pub fn check_rel(rel: &str) -> Result<()> {
    let bad = rel.is_empty()
        || rel.starts_with('/')
        || rel.contains('\0')
        || Path::new(rel).components().any(|c| matches!(c, Component::ParentDir));
    if bad { Err(EngineError::Guard(format!("ruta relativa inválida: {rel:?}"))) } else { Ok(()) }
}

pub fn join_rel(base: &Path, rel: &str) -> PathBuf {
    if rel == "." { base.to_path_buf() } else { base.join(rel) }
}

impl RepoPaths {
    pub fn new(mac_root: &Path, drive_root: &Path, project_dir: &str, repo_path: &str) -> Result<RepoPaths> {
        check_rel(project_dir)?;
        check_rel(repo_path)?;
        if project_dir == "." {
            return Err(EngineError::Guard("el proyecto debe ser una subcarpeta".into()));
        }
        let rel = join_rel(Path::new(project_dir), repo_path);
        Ok(RepoPaths {
            mac_root: mac_root.to_path_buf(),
            drive_root: drive_root.to_path_buf(),
            mac: mac_root.join(&rel),
            drive: drive_root.join(&rel),
        })
    }
}

/// `path` debe ser absoluta, sin `.`/`..` y estrictamente dentro de `root` (absoluta).
pub fn guard(path: &Path, root: &Path) -> Result<()> {
    let ok = path.is_absolute()
        && root.is_absolute()
        && !path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        && path != root
        && path.starts_with(root);
    if ok { Ok(()) } else { Err(EngineError::Guard(format!("{} no está dentro de {}", path.display(), root.display()))) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    #[test] fn guard_rejects_root_parent_relative_and_outside() {
        let r = Path::new("/tmp/r");
        assert!(guard(Path::new("/tmp/r"), r).is_err());
        assert!(guard(Path::new("/tmp/r/a/../b"), r).is_err());
        assert!(guard(Path::new("/tmp/other/a"), r).is_err());
        assert!(guard(Path::new("/tmp/rr/a"), r).is_err());
        assert!(guard(Path::new("a/b"), r).is_err());
        assert!(guard(Path::new("/tmp/r/a/b"), r).is_ok());
    }
    #[test] fn repo_paths_maps_both_sides() {
        let p = RepoPaths::new(Path::new("/m"), Path::new("/d"), "Lemipay", "core").unwrap();
        assert_eq!(p.mac, Path::new("/m/Lemipay/core"));
        assert_eq!(p.drive, Path::new("/d/Lemipay/core"));
        assert_eq!(RepoPaths::new(Path::new("/m"), Path::new("/d"), "Praxis", ".").unwrap().mac, Path::new("/m/Praxis"));
        for (proj, repo) in [("", "core"), ("Lemipay", "../x"), ("Lemipay", "/abs"), ("..", "core"), ("Lemipay", ""), (".", "core")] {
            assert!(RepoPaths::new(Path::new("/m"), Path::new("/d"), proj, repo).is_err(), "{proj}/{repo}");
        }
    }
}
