//! Recuperación conservadora de una migración interrumpida.
use crate::{
    config::Config,
    engine::{self, EngineError, Result, anchored::Dir, fsutil, error::IoCtx, paths},
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

const INTENT: &str = "migration.json";
const MARKER: &str = ".penapp-migration-token";

#[derive(Serialize, Deserialize)]
pub struct Intent {
    pub old: PathBuf,
    pub new: PathBuf,
    pub token: String,
    #[serde(default)]
    pub repos: Vec<RepoWorktrees>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    volume_id: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq)]
pub struct RepoWorktrees {
    pub path: String,
    pub worktrees: Vec<String>,
}

pub fn save_intent(data: &Path, intent: &Intent) -> Result<()> {
    fsutil::write_json_atomic(&data.join(INTENT), intent)?;
    Dir::open(data)?.sync()
}

fn rel_text(rel: &Path) -> Result<String> {
    let text = rel.to_str().ok_or_else(|| EngineError::Invalid("Ruta de Git no es UTF-8.".into()))?;
    let text = if cfg!(windows) { text.replace('\\', "/") } else { text.to_owned() };
    paths::check_rel(&text)?;
    Ok(text)
}

fn git_path(bytes: &[u8]) -> Result<&Path> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(Path::new(OsStr::from_bytes(bytes)))
    }
    #[cfg(windows)]
    {
        let text = std::str::from_utf8(bytes).map_err(|_| EngineError::Invalid("Ruta de Git no es UTF-8.".into()))?;
        Ok(Path::new(text))
    }
}

fn scan_repos(root: &Path, root_dir: &Dir) -> Result<Vec<RepoWorktrees>> {
    fn visit(root: &Path, dir: &Path, anchor: &Dir, shell_path: &str, repos: &mut Vec<RepoWorktrees>) -> Result<()> {
        anchor.check()?;
        let git = dir.join(".git");
        let git_meta = match fs::symlink_metadata(&git) {
            Ok(m) => Some(m),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).at(&git),
        };
        if git_meta.as_ref().is_some_and(engine::platform::reparse) {
            return Err(EngineError::Invalid(format!("El enlace {} no es seguro para migrar.", git.display())));
        }
        if git_meta.as_ref().is_some_and(fs::Metadata::is_dir) {
            let _git_dir = anchor.child(OsStr::new(".git"))?;
            let rel = dir.strip_prefix(root).map_err(|_| EngineError::Guard("Repo fuera de la raíz.".into()))?;
            let path = if rel.as_os_str().is_empty() { ".".into() } else { rel_text(rel)? };
            let out = Command::new("git").current_dir(dir).args(["worktree", "list", "--porcelain", "-z"])
                .env("PATH", shell_path).env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env_remove("GIT_INDEX_FILE")
                .output().at(dir)?;
            if !out.status.success() { return Err(EngineError::Git(String::from_utf8_lossy(&out.stderr).into_owned())); }
            let real_repo = dir.canonicalize().at(dir)?;
            let mut worktrees = Vec::new();
            for item in out.stdout.split(|b| *b == 0).filter_map(|line| line.strip_prefix(b"worktree ")) {
                let wt = git_path(item)?;
                // Worktree borrado a mano: git todavía lo lista (prunable), pero no hay nada que mover.
                let wt = match wt.canonicalize() {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    r => r.at(wt)?,
                };
                if wt == real_repo { continue; }
                let rel = wt.strip_prefix(&real_repo).map_err(|_| EngineError::Invalid(format!("El worktree {} está fuera de {}.", wt.display(), dir.display())))?;
                anchor.descend(rel)?;
                worktrees.push(rel_text(rel)?);
            }
            repos.push(RepoWorktrees { path, worktrees });
        } else if git_meta.as_ref().is_some_and(fs::Metadata::is_file) {
            let mut text = String::new();
            anchor.open_file(OsStr::new(".git"))?.read_to_string(&mut text).at(&git)?;
            let link = text.lines().find_map(|l| l.strip_prefix("gitdir:")).ok_or_else(|| EngineError::Invalid(format!("Enlace Git inválido: {}", git.display())))?.trim();
            let link = Path::new(link);
            let resolved = if link.is_absolute() { link.to_path_buf() } else { dir.join(link) };
            let real = match resolved.canonicalize() {
                // Registro del worktree borrado: el enlace ya está roto, se mueve como una carpeta más.
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                r => Some(r.at(&resolved)?),
            };
            if let Some(real) = &real {
                if !real.starts_with(root.canonicalize().at(root)?) {
                    return Err(EngineError::Invalid(format!("El enlace Git {} apunta fuera del árbol.", git.display())));
                }
            }
            if link.is_absolute() && real.is_some() && !repos.iter().any(|repo| repo.worktrees.iter().any(|wt| engine::paths::join_rel(root, &repo.path).join(wt) == dir)) {
                return Err(EngineError::Invalid(format!("El enlace absoluto {} no es un worktree interno reconocido.", git.display())));
            }
        }
        for entry in fs::read_dir(dir).at(dir)? {
            let entry = entry.at(dir)?;
            if entry.file_name() == ".git" { continue; }
            if engine::platform::real_directory(&fs::symlink_metadata(entry.path()).at(&entry.path())?) {
                let child = anchor.child(&entry.file_name())?;
                visit(root, &entry.path(), &child, shell_path, repos)?;
            }
        }
        Ok(())
    }
    let mut repos = Vec::new();
    let shell_path = crate::setup::resolve_shell_path();
    visit(root, root, root_dir, &shell_path, &mut repos)?;
    repos.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(repos)
}

pub fn prepare(data: &Path, cfg: &Config, volume: &Path) -> Result<Intent> {
    prepare_anchored(data, cfg, volume).map(|(intent, _, _)| intent)
}

fn prepare_anchored(data: &Path, cfg: &Config, volume: &Path) -> Result<(Intent, fs::File, Dir)> {
    let drive = cfg.drives.first().ok_or_else(|| EngineError::Invalid("No hay disco configurado.".into()))?;
    let old = drive.root.clone();
    let new = volume.join("penapp/workdir");
    paths::guard(&old, volume)?;
    #[cfg(unix)]
    if volume.canonicalize().at(volume)? != volume || old.canonicalize().at(&old)? != old {
        return Err(EngineError::Guard("La raíz anterior y el volumen deben ser rutas reales.".into()));
    }
    if new.starts_with(&old) || old.starts_with(&new) {
        return Err(EngineError::Guard("La raíz anterior debe estar dentro del volumen y no superponerse con el destino.".into()));
    }
    let volume_fd = engine::migration::open_volume(volume)?;
    let mount = Dir::open(volume)?;
    let old_dir = mount.descend(old.strip_prefix(volume).map_err(|_| EngineError::Guard("Origen fuera del volumen.".into()))?)?;
    drive.verify_volume()?;
    let volume_id = drive.volume_id.clone().or_else(|| {
        whichdisk::resolve(volume).ok().and_then(|disk| disk.volume_identity()).map(|id| id.identity().to_string())
    });
    match fs::symlink_metadata(&new) {
        Ok(_) => return Err(EngineError::DestinationExists(new)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).at(&new),
    }
    let repos = scan_repos(&old, &old_dir)?;
    let marker = old.join(MARKER);
    let existing: Option<Intent> = fsutil::read_json(&data.join(INTENT))?;
    let token = if let Some(mut intent) = existing {
        intent.repos.sort_by(|a, b| a.path.cmp(&b.path));
        if intent.old != old || intent.new != new || intent.repos != repos || intent.token.is_empty()
            || (intent.volume_id.is_some() && intent.volume_id != volume_id)
        {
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
    let intent = Intent { old, new, token, repos, volume_id };
    engine::migration::check_mount(&volume_fd, volume)?;
    old_dir.check()?;
    save_intent(data, &intent)?;
    engine::migration::check_mount(&volume_fd, volume)?;
    old_dir.check()?;
    match old_dir.create(OsStr::new(MARKER)) {
        Ok(mut file) => {
            file.write_all(intent.token.as_bytes()).at(&marker)?;
            file.sync_all().at(&marker)?;
        }
        Err(EngineError::Io { ref source, .. }) if source.kind() == io::ErrorKind::AlreadyExists => {
            verify_marker(&old_dir, &marker, &intent.token)?;
        }
        Err(e) => return Err(e),
    }
    old_dir.sync()?;
    Ok((intent, volume_fd, old_dir))
}

fn verify_marker(dir: &Dir, marker: &Path, token: &str) -> Result<()> {
    let file = dir.open_file(OsStr::new(MARKER))?;
    let mut contents = Vec::new();
    file.take(token.len() as u64 + 1).read_to_end(&mut contents).at(marker)?;
    if contents != token.as_bytes() {
        return Err(EngineError::Invalid("El marcador no corresponde a la migración; no se adoptó.".into()));
    }
    Ok(())
}

pub fn migrate(data: &Path, cfg: &mut Config, volume: &Path) -> Result<()> {
    let (intent, volume_fd, old_dir) = prepare_anchored(data, cfg, volume)?;
    engine::migration::move_root_anchored(volume, &volume_fd, &intent.old, old_dir)?;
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
    paths::guard(&intent.old, volume)?;
    paths::guard(&intent.new, volume)?;
    let volume_fd = engine::migration::open_volume(volume)?;
    let mount = Dir::open(volume)?;
    let check_origin = || match fs::symlink_metadata(&intent.old) {
        Ok(_) => Err(invalid("La carpeta anterior sigue presente; no se adoptó el destino.")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).at(&intent.old),
    };
    check_origin()?;
    let dest = mount.descend(Path::new("penapp/workdir"))?;
    let marker = intent.new.join(MARKER);
    verify_marker(&dest, &marker, &intent.token)?;
    let drive = cfg.drives.iter().position(|d| d.root == intent.old || d.root == intent.new)
        .ok_or_else(|| invalid("La configuración ya no corresponde a la migración pendiente."))?;
    for expected in [&intent.volume_id, &cfg.drives[drive].volume_id].into_iter().flatten() {
        if !crate::drive::matches_volume(&intent.new, expected) {
            return Err(invalid("El volumen no corresponde a la migración pendiente."));
        }
    }
    let check_dest = || {
        engine::migration::check_mount(&volume_fd, volume)?;
        dest.check()?;
        verify_marker(&dest, &marker, &intent.token)
    };
    for repo in &intent.repos {
        paths::check_rel(&repo.path)?;
        let rel = paths::join_rel(Path::new(""), &repo.path);
        let path = intent.new.join(&rel);
        let dir = dest.descend(&rel)?;
        for wt in &repo.worktrees {
            paths::check_rel(wt)?;
            let wt_dir = dir.descend(Path::new(wt))?;
            let link = path.join(wt).join(".git");
            let mut text = String::new();
            wt_dir.open_file(OsStr::new(".git"))?.read_to_string(&mut text).at(&link)?;
            let gitdir = text.lines().find_map(|l| l.strip_prefix("gitdir:")).map(str::trim)
                .ok_or_else(|| invalid("El enlace del worktree es inválido."))?;
            if Path::new(gitdir).is_absolute() {
                let id = Path::new(gitdir).file_name().ok_or_else(|| invalid("El enlace del worktree es inválido."))?;
                let admin = dir.descend(Path::new(".git/worktrees"))?.child(id)?;
                match admin.open_file(OsStr::new("gitdir")) {
                    Ok(_) => {}
                    Err(EngineError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
        }
        // Cada escritura exige el mismo montaje: si el pendrive desaparece, no se escribe en otro lado.
        let still_here = || {
            check_dest()?;
            dir.check()
        };
        engine::git::repair_worktrees_with(&path, &repo.worktrees, &still_here)?;
    }
    let mut next = cfg.clone();
    next.drives[drive].root = intent.new.clone();
    check_dest()?;
    check_origin()?;
    next.save(data)?;
    Dir::open(data)?.sync()?;
    *cfg = next;
    fs::remove_file(data.join(INTENT)).map_err(|source| EngineError::Io { path: data.join(INTENT), source })?;
    Dir::open(data)?.sync()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Drive};
    use std::fs;

    #[test]
    fn recovery_rejects_parent_components_in_recorded_origin() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let old = root.join("missing/../old");
        let new = root.join("penapp/workdir");
        let data = root.join("data");
        fs::create_dir_all(&new).unwrap();
        fs::create_dir(&data).unwrap();
        fs::write(new.join(MARKER), "token").unwrap();
        let mut cfg = Config::default();
        cfg.drives[0].root = old.clone();
        save_intent(&data, &Intent { old: old.clone(), new, token: "token".into(), repos: vec![], volume_id: None }).unwrap();
        assert!(recover(&data, &mut cfg).is_err());
        assert_eq!(cfg.drives[0].root, old);
        assert!(data.join(INTENT).exists());
    }

    #[test]
    fn recovery_rejects_a_different_volume_even_with_matching_marker() {
        let t = tempfile::tempdir().unwrap();
        let volume = t.path().canonicalize().unwrap();
        let old = volume.join("old");
        let new = volume.join("penapp/workdir");
        let data = volume.join("data");
        fs::create_dir_all(&new).unwrap();
        fs::create_dir(&data).unwrap();
        fs::write(new.join(MARKER), "token").unwrap();
        let mut cfg = Config::default();
        cfg.drives[0].root = old.clone();
        save_intent(&data, &Intent { old: old.clone(), new, token: "token".into(), repos: vec![], volume_id: Some("otro-volumen".into()) }).unwrap();
        assert!(recover(&data, &mut cfg).is_err());
        assert_eq!(cfg.drives[0].root, old);
        assert!(data.join(INTENT).exists());
    }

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
        let mut cfg = Config { drives: vec![Drive { id: "main".into(), name: "disco".into(), root: old.clone(), volume_id: None }], ..Config::default() };
        cfg.save(&data).unwrap();
        let intent = Intent { old: old.clone(), new: new.clone(), token: "test-token".into(), repos: vec![], volume_id: None };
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
        let intent = Intent { old: old.clone(), new, token: "token".into(), repos: vec![], volume_id: None };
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
        save_intent(&data, &Intent { old, new: root.join("vol/penapp/workdir"), token: "x".into(), repos: vec![], volume_id: None }).unwrap();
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
