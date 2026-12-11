use super::error::{EngineError, Result};
use std::{fs, io};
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
        || rel.split('/').any(|name| name == ".." || invalid_component(name));
    if bad { Err(EngineError::Guard(format!("ruta relativa inválida: {rel:?}"))) } else { Ok(()) }
}

fn invalid_component(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end_matches(' ').to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
    let trailing = name != "." && name.ends_with(['.', ' ']);
    device || trailing || name.contains(['\\', ':', '\0'])
        || (cfg!(windows) && name.chars().any(|c| c < ' ' || matches!(c, '<' | '>' | '"' | '|' | '?' | '*')))
}

pub(super) fn check_key(rel: &str) -> Result<()> {
    check_rel(rel)?;
    if rel.split('/').any(|c| c.is_empty() || c == ".") {
        return Err(EngineError::Guard(format!("ruta de entrada inválida: {rel:?}")));
    }
    Ok(())
}

/// Revisa todos los componentes que existen sin atravesar enlaces ni uniones.
pub(super) fn real_ancestors(path: &Path) -> Result<()> {
    use super::error::IoCtx;
    let mut dirs: Vec<_> = path.ancestors().filter(|p| !p.as_os_str().is_empty()).collect();
    dirs.reverse();
    for dir in dirs {
        // Windows expone el prefijo de unidad como ancestro aunque no sea una ruta al directorio raíz.
        if !dir.is_absolute() { continue; }
        match fs::symlink_metadata(dir) {
            Ok(md) if super::platform::real_directory(&md) => {}
            #[cfg(target_os = "macos")]
            Ok(md) if md.file_type().is_symlink()
                && ["/tmp", "/var", "/etc"].iter().any(|name| {
                    dir == Path::new(name)
                        && fs::read_link(dir).is_ok_and(|p| p == Path::new("private").join(&name[1..]))
                }) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(e).at(dir),
            _ => return Err(EngineError::Guard(format!("no es una carpeta real: {}", dir.display()))),
        }
    }
    Ok(())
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
    if !ok {
        return Err(EngineError::Guard(format!("{} no está dentro de {}", path.display(), root.display())));
    }
    real_ancestors(path.parent().unwrap_or(root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_windows_paths_on_every_platform() {
        for path in [r"..\outside", r"\\server\share", "C:repo", "dir/NUL.txt", "COM¹", "file. ", "dir/a:b"] {
            assert!(check_rel(path).is_err(), "{path}");
        }
    }
    use std::path::Path;
    #[test] fn guard_rejects_root_parent_relative_and_outside() {
        let base = Path::new(if cfg!(windows) { r"C:\tmp" } else { "/tmp" });
        let r = &base.join("r");
        assert!(guard(r, r).is_err());
        assert!(guard(&r.join("a/../b"), r).is_err());
        assert!(guard(&base.join("other/a"), r).is_err());
        assert!(guard(&base.join("rr/a"), r).is_err());
        assert!(guard(Path::new("a/b"), r).is_err());
        assert!(guard(&r.join("a/b"), r).is_ok());
    }
    #[test] fn repo_paths_maps_both_sides() {
        let p = RepoPaths::new(Path::new("/m"), Path::new("/d"), "Acme", "core").unwrap();
        assert_eq!(p.mac, Path::new("/m/Acme/core"));
        assert_eq!(p.drive, Path::new("/d/Acme/core"));
        assert_eq!(RepoPaths::new(Path::new("/m"), Path::new("/d"), "Praxis", ".").unwrap().mac, Path::new("/m/Praxis"));
        for (proj, repo) in [("", "core"), ("Acme", "../x"), ("Acme", "/abs"), ("..", "core"), ("Acme", ""), (".", "core")] {
            assert!(RepoPaths::new(Path::new("/m"), Path::new("/d"), proj, repo).is_err(), "{proj}/{repo}");
        }
    }
}
