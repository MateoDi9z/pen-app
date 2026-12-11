//! Recuperación conservadora de una migración interrumpida.
use crate::{config::Config, engine::{self, EngineError, Result, fsutil, error::IoCtx}};
use serde::{Deserialize, Serialize};
use std::{fs, io::{self, Write}, os::{fd::{AsRawFd, FromRawFd}, unix::{ffi::OsStrExt, fs::MetadataExt}}, path::{Path, PathBuf}, process::Command};

const INTENT: &str = "migration.json";
const MARKER: &str = ".penapp-migration-token";

#[derive(Serialize, Deserialize)]
pub struct Intent {
    pub old: PathBuf,
    pub new: PathBuf,
    pub token: String,
    #[serde(default)]
    pub repos: Vec<RepoWorktrees>,
}

#[derive(Serialize, Deserialize, PartialEq)]
pub struct RepoWorktrees {
    pub path: String,
    pub worktrees: Vec<String>,
}

pub fn save_intent(data: &Path, intent: &Intent) -> Result<()> {
    fsutil::write_json_atomic(&data.join(INTENT), intent)?;
    fs::File::open(data).at(data)?.sync_all().at(data)
}

fn scan_repos(root: &Path) -> Result<Vec<RepoWorktrees>> {
    fn visit(root: &Path, dir: &Path, repos: &mut Vec<RepoWorktrees>) -> Result<()> {
        let git = dir.join(".git");
        if fs::symlink_metadata(&git).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(EngineError::Invalid(format!("El enlace {} no es seguro para migrar.", git.display())));
        }
        if git.is_dir() {
            let rel = dir.strip_prefix(root).map_err(|_| EngineError::Guard("Repo fuera de la raíz.".into()))?;
            let path = if rel.as_os_str().is_empty() { ".".into() } else {
                rel.to_str().ok_or_else(|| EngineError::Invalid("Ruta de repo no es UTF-8.".into()))?.to_string()
            };
            let out = Command::new("git").arg("-C").arg(dir).args(["worktree", "list", "--porcelain", "-z"]).output().at(dir)?;
            if !out.status.success() { return Err(EngineError::Git(String::from_utf8_lossy(&out.stderr).into_owned())); }
            let mut worktrees = Vec::new();
            for item in out.stdout.split(|b| *b == 0).filter_map(|line| line.strip_prefix(b"worktree ")) {
                let wt = Path::new(std::ffi::OsStr::from_bytes(item));
                // Worktree borrado a mano: git todavía lo lista (prunable), pero no hay nada que mover.
                let wt = match wt.canonicalize() {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    r => r.at(wt)?,
                };
                if wt == dir { continue; }
                let rel = wt.strip_prefix(dir).map_err(|_| EngineError::Invalid(format!("El worktree {} está fuera de {}.", wt.display(), dir.display())))?;
                worktrees.push(rel.to_str().ok_or_else(|| EngineError::Invalid("Ruta de worktree no es UTF-8.".into()))?.to_string());
            }
            repos.push(RepoWorktrees { path, worktrees });
        } else if git.is_file() {
            let text = fs::read_to_string(&git).at(&git)?;
            let link = text.lines().find_map(|l| l.strip_prefix("gitdir:")).ok_or_else(|| EngineError::Invalid(format!("Enlace Git inválido: {}", git.display())))?.trim();
            let link = Path::new(link);
            let resolved = if link.is_absolute() { link.to_path_buf() } else { dir.join(link) };
            let real = match resolved.canonicalize() {
                // Registro del worktree borrado: el enlace ya está roto, se mueve como una carpeta más.
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                r => Some(r.at(&resolved)?),
            };
            if real.as_ref().is_some_and(|r| !r.starts_with(root)) {
                return Err(EngineError::Invalid(format!("El enlace Git {} apunta fuera del árbol.", git.display())));
            }
            if link.is_absolute() && real.is_some() && !repos.iter().any(|repo| repo.worktrees.iter().any(|wt| engine::paths::join_rel(root, &repo.path).join(wt) == dir)) {
                return Err(EngineError::Invalid(format!("El enlace absoluto {} no es un worktree interno reconocido.", git.display())));
            }
        }
        for entry in fs::read_dir(dir).at(dir)? {
            let entry = entry.at(dir)?;
            if entry.file_name() == ".git" { continue; }
            if entry.file_type().at(&entry.path())?.is_dir() { visit(root, &entry.path(), repos)?; }
        }
        Ok(())
    }
    let mut repos = Vec::new();
    visit(root, root, &mut repos)?;
    Ok(repos)
}

pub fn prepare(data: &Path, cfg: &Config, volume: &Path) -> Result<Intent> {
    let old = cfg.drives.first().ok_or_else(|| EngineError::Invalid("No hay disco configurado.".into()))?.root.clone();
    let new = volume.join("penapp/workdir");
    if !volume.is_absolute() || volume.canonicalize().at(volume)? != volume
        || !old.is_absolute() || old.canonicalize().at(&old)? != old
        || !old.starts_with(volume) || old == volume || new.starts_with(&old) || old.starts_with(&new)
    {
        return Err(EngineError::Guard("La raíz anterior debe estar dentro del volumen y no superponerse con el destino.".into()));
    }
    match fs::symlink_metadata(&new) {
        Ok(_) => return Err(EngineError::DestinationExists(new)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).at(&new),
    }
    let volume_fd = fs::File::open(volume).at(volume)?;
    engine::migration::check_mount(&volume_fd, volume)?;
    let old_fd = fs::File::open(&old).at(&old)?;
    if volume_fd.metadata().at(volume)?.dev() != old_fd.metadata().at(&old)?.dev() {
        return Err(EngineError::Invalid("La raíz anterior está en otro volumen.".into()));
    }
    let repos = scan_repos(&old)?;
    let marker = old.join(MARKER);
    let existing: Option<Intent> = fsutil::read_json(&data.join(INTENT))?;
    let token = if let Some(intent) = existing {
        if intent.old != old || intent.new != new || intent.repos != repos || intent.token.is_empty() {
            return Err(EngineError::Invalid("La migración pendiente ya no coincide con el origen; no se movió nada.".into()));
        }
        intent.token
    } else {
        match fs::symlink_metadata(&marker) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => return Err(EngineError::Invalid("Ya existe el marcador reservado de migración.".into())),
            Err(e) => return Err(e).at(&marker),
        }
        fsutil::unique_name()
    };
    let intent = Intent { old, new, token, repos };
    save_intent(data, &intent)?;
    // SAFETY: old_fd ancla la creación al árbol abierto, sin seguir ni reemplazar enlaces.
    let raw = unsafe { libc::openat(old_fd.as_raw_fd(), c".penapp-migration-token".as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW, 0o600) };
    if raw < 0 {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::AlreadyExists || !fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file())
            || fs::read(&marker).ok().as_deref() != Some(intent.token.as_bytes())
        {
            return Err(e).at(&marker);
        }
    } else {
        // SAFETY: el descriptor fue creado por openat y tiene un único dueño.
        let mut file = unsafe { fs::File::from_raw_fd(raw) };
        file.write_all(intent.token.as_bytes()).at(&marker)?;
        file.sync_all().at(&marker)?;
    }
    old_fd.sync_all().at(&intent.old)?;
    Ok(intent)
}

pub fn migrate(data: &Path, cfg: &mut Config, volume: &Path) -> Result<()> {
    let intent = prepare(data, cfg, volume)?;
    engine::migration::move_root(volume, &intent.old)?;
    recover(data, cfg)?;
    Ok(())
}

/// Retoma solo cuando el marcador demuestra que el árbol movido es el esperado.
/// Ante cualquier duda conserva el intent y la configuración anterior.
pub fn recover(data: &Path, cfg: &mut Config) -> Result<bool> {
    let Some(intent): Option<Intent> = fsutil::read_json(&data.join(INTENT))? else { return Ok(false) };
    let invalid = |m: &str| EngineError::Invalid(m.to_string());
    let parent = intent.new.parent().ok_or_else(|| invalid("Destino de migración inválido."))?;
    let volume = parent.parent().ok_or_else(|| invalid("Volumen de migración inválido."))?;
    if intent.token.is_empty() || parent.file_name().is_none_or(|n| n != "penapp")
        || intent.new.file_name().is_none_or(|n| n != "workdir")
        || !intent.old.is_absolute() || !intent.new.is_absolute()
        || !intent.old.starts_with(volume) || intent.old == volume || parent.starts_with(&intent.old)
    {
        return Err(invalid("El registro de migración tiene rutas inválidas."));
    }
    let volume_fd = fs::File::open(volume).at(volume)?;
    engine::migration::check_mount(&volume_fd, volume)?;
    match fs::symlink_metadata(&intent.old) {
        Ok(_) => return Err(invalid("La carpeta anterior sigue presente; no se adoptó el destino.")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(invalid(&format!("No pude verificar el origen: {e}"))),
    }
    if intent.new.canonicalize().map_err(|e| invalid(&format!("No pude verificar el destino: {e}")))? != intent.new {
        return Err(invalid("El destino de migración no es una ruta real."));
    }
    if fs::metadata(&intent.new).at(&intent.new)?.dev() != volume_fd.metadata().at(volume)?.dev() {
        return Err(invalid("El destino está en otro volumen."));
    }
    let marker = intent.new.join(MARKER);
    if !fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file())
        || fs::read(&marker).ok().as_deref() != Some(intent.token.as_bytes())
    {
        return Err(invalid("El destino no tiene la identidad de la migración; no se adoptó."));
    }
    let drive = cfg.drives.iter().position(|d| d.root == intent.old || d.root == intent.new)
        .ok_or_else(|| invalid("La configuración ya no corresponde a la migración pendiente."))?;
    for repo in &intent.repos {
        engine::paths::check_rel(&repo.path)?;
        let path = engine::paths::join_rel(&intent.new, &repo.path);
        if path.canonicalize().at(&path)? != path {
            return Err(invalid("El repo de la migración no es una ruta real."));
        }
        for wt in &repo.worktrees {
            engine::paths::check_rel(wt)?;
            let wt_path = path.join(wt);
            if wt_path.canonicalize().at(&wt_path)? != wt_path {
                return Err(invalid("El worktree de la migración no es una ruta real."));
            }
            let link = wt_path.join(".git");
            if !fs::symlink_metadata(&link).at(&link)?.file_type().is_file() {
                return Err(invalid("El enlace del worktree no es un archivo real."));
            }
            let text = fs::read_to_string(&link).at(&link)?;
            let gitdir = text.lines().find_map(|l| l.strip_prefix("gitdir:")).map(str::trim)
                .ok_or_else(|| invalid("El enlace del worktree es inválido."))?;
            if Path::new(gitdir).is_absolute() {
                let id = Path::new(gitdir).file_name().ok_or_else(|| invalid("El enlace del worktree es inválido."))?;
                let admin = path.join(".git/worktrees").join(id);
                if admin.canonicalize().at(&admin)? != admin {
                    return Err(invalid("El registro del worktree no es una ruta real."));
                }
            }
        }
        // Cada escritura exige el mismo montaje: si el pendrive desaparece, no se escribe en otro lado.
        let still_here = || {
            engine::migration::check_mount(&volume_fd, volume)?;
            if fs::File::open(&path).at(&path)?.metadata().at(&path)?.dev() != volume_fd.metadata().at(volume)?.dev() {
                return Err(invalid("El repo ya no está en el volumen de la migración."));
            }
            Ok(())
        };
        engine::git::repair_worktrees_with(&path, &repo.worktrees, &still_here)?;
    }
    let mut next = cfg.clone();
    next.drives[drive].root = intent.new;
    next.save(data)?;
    fs::File::open(data).at(data)?.sync_all().at(data)?;
    *cfg = next;
    fs::remove_file(data.join(INTENT)).map_err(|source| EngineError::Io { path: data.join(INTENT), source })?;
    fs::File::open(data).at(data)?.sync_all().at(data)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Drive};
    use std::fs;

    #[test]
    fn startup_recovers_after_rename_without_adopting_an_unrelated_destination() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let data = root.join("data");
        let volume = root.join("vol");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&volume).unwrap();
        let old = volume.join("old");
        let new = volume.join("penapp/workdir");
        fs::create_dir_all(&new).unwrap();
        let mut cfg = Config { drives: vec![Drive { id: "main".into(), name: "disco".into(), root: old.clone() }], ..Config::default() };
        cfg.save(&data).unwrap();
        let intent = Intent { old: old.clone(), new: new.clone(), token: "test-token".into(), repos: vec![] };
        save_intent(&data, &intent).unwrap();
        fs::write(new.join(MARKER), "otro").unwrap();
        assert!(recover(&data, &mut cfg).is_err());
        assert_eq!(Config::load(&data).unwrap().drives[0].root, old);
        assert!(data.join(INTENT).exists());
        fs::write(new.join(MARKER), "test-token").unwrap();
        assert!(recover(&data, &mut cfg).unwrap());
        assert_eq!(Config::load(&data).unwrap().drives[0].root, new);
        assert!(!data.join(INTENT).exists());
    }

    #[test]
    fn startup_keeps_intent_if_origin_still_exists_or_volume_is_missing() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let data = root.join("data");
        fs::create_dir(&data).unwrap();
        let old = root.join("vol/old");
        let new = root.join("vol/penapp/workdir");
        let mut cfg = Config::default();
        cfg.drives[0].root = old.clone();
        let intent = Intent { old: old.clone(), new, token: "token".into(), repos: vec![] };
        save_intent(&data, &intent).unwrap();
        assert!(recover(&data, &mut cfg).is_err());
        fs::create_dir_all(&old).unwrap();
        assert!(recover(&data, &mut cfg).is_err());
        assert_eq!(cfg.drives[0].root, old);
        assert!(data.join(INTENT).exists());
    }

    #[test]
    fn startup_does_not_reconcile_or_purge_with_pending_intent() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let data = root.join("data");
        let mac = root.join("mac");
        fs::create_dir(&data).unwrap();
        fs::create_dir_all(mac.join(".penapp/incoming")).unwrap();
        fs::write(mac.join(".penapp/incoming/conservar"), "datos").unwrap();
        let old = root.join("vol/old");
        let mut cfg = Config { mac_root: mac.clone(), ..Config::default() };
        cfg.drives[0].root = old.clone();
        save_intent(&data, &Intent { old, new: root.join("vol/penapp/workdir"), token: "x".into(), repos: vec![] }).unwrap();
        let mut state = crate::state::State::default();
        assert!(crate::startup_reconcile(&data, &mut cfg, &mut state).is_err());
        assert_eq!(fs::read_to_string(mac.join(".penapp/incoming/conservar")).unwrap(), "datos");
        assert!(!data.join("state.json").exists());
    }

    #[test]
    fn migrates_git_repository_and_repairs_internal_worktree() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let data = root.join("data");
        let volume = root.join("volume");
        let old = volume.join("old");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&old).unwrap();
        crate::engine::testutil::repo_with_worktree(&old.join("proyecto/repo"));
        let mut cfg = Config::default();
        cfg.drives[0].root = old;
        migrate(&data, &mut cfg, &volume).unwrap();
        let repo = volume.join("penapp/workdir/proyecto/repo");
        crate::engine::testutil::git(&repo.join(".worktrees/wt"), &["status", "--porcelain"]);
        assert_eq!(cfg.drives[0].root, volume.join("penapp/workdir"));
    }

    #[test]
    fn migrates_ignoring_worktree_deleted_by_hand() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let data = root.join("data");
        let volume = root.join("volume");
        let old = volume.join("old");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&old).unwrap();
        crate::engine::testutil::repo_with_worktree(&old.join("repo"));
        fs::remove_dir_all(old.join("repo/.worktrees/wt")).unwrap();
        let mut cfg = Config::default();
        cfg.drives[0].root = old;
        migrate(&data, &mut cfg, &volume).unwrap();
        assert_eq!(cfg.drives[0].root, volume.join("penapp/workdir"));
        assert!(!data.join(INTENT).exists());
    }

    #[test]
    fn migrates_worktree_folder_whose_registry_was_deleted() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let data = root.join("data");
        let volume = root.join("volume");
        let old = volume.join("old");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&old).unwrap();
        let repo = old.join("repo");
        crate::engine::testutil::repo_with_worktree(&repo);
        crate::engine::testutil::git(&repo, &["worktree", "add", "-q", old.join("repo-e2e").to_str().unwrap(), "-b", "e2e"]);
        fs::remove_dir_all(repo.join(".git/worktrees")).unwrap();
        let mut cfg = Config::default();
        cfg.drives[0].root = old;
        migrate(&data, &mut cfg, &volume).unwrap();
        assert!(volume.join("penapp/workdir/repo-e2e/.git").is_file());
        assert!(volume.join("penapp/workdir/repo/.worktrees/wt/.git").is_file());
    }

    #[test]
    fn retries_after_rename_and_repairs_worktree() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let data = root.join("data");
        let volume = root.join("volume");
        let old = volume.join("old");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&old).unwrap();
        crate::engine::testutil::repo_with_worktree(&old.join("repo"));
        let mut cfg = Config::default();
        cfg.drives[0].root = old.clone();
        let intent = prepare(&data, &cfg, &volume).unwrap();
        crate::engine::migration::move_root(&volume, &old).unwrap();
        assert!(data.join(INTENT).exists());
        recover(&data, &mut cfg).unwrap();
        crate::engine::testutil::git(&intent.new.join("repo/.worktrees/wt"), &["status", "--porcelain"]);
        assert_eq!(cfg.drives[0].root, intent.new);
    }

    #[test]
    fn retries_before_rename_with_same_marker_and_intent() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let data = root.join("data");
        let volume = root.join("volume");
        let old = volume.join("old");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("datos"), "sin cambios").unwrap();
        let mut cfg = Config::default();
        cfg.drives[0].root = old;
        prepare(&data, &cfg, &volume).unwrap();
        migrate(&data, &mut cfg, &volume).unwrap();
        assert_eq!(fs::read_to_string(cfg.drives[0].root.join("datos")).unwrap(), "sin cambios");
        assert!(!data.join(INTENT).exists());
    }

    #[test]
    fn refuses_worktree_outside_the_moved_tree() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let data = root.join("data");
        let volume = root.join("volume");
        let old = volume.join("old");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&old).unwrap();
        let repo = old.join("repo");
        crate::engine::testutil::repo_with_worktree(&repo);
        let outside = root.join("externo");
        crate::engine::testutil::git(&repo, &["worktree", "add", "-q", outside.to_str().unwrap(), "-b", "externo"]);
        let mut cfg = Config::default();
        cfg.drives[0].root = old.clone();
        assert!(migrate(&data, &mut cfg, &volume).is_err());
        assert!(old.join("repo/.git").is_dir());
        assert!(outside.join(".git").is_file());
        assert!(!data.join(INTENT).exists());
    }
}
