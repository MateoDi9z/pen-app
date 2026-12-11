use super::copy::{copy_checked, probe, remove_path, set_dir_mode};
use super::error::{EngineError, IoCtx, Result};
use super::git::{linked_worktrees, outside_worktrees, relink_warning, repair_worktrees};
use super::fsutil::{MARGIN, free_bytes, unique_name};
use super::paths::{RepoPaths, guard, real_ancestors};
use super::platform::{self, Root};
use super::progress::{Cancel, Phase, Progress, ProgressFn};
use super::snapshot::{Snapshot, diff_paths, total_bytes};
use super::walk::{Excludes, walk};
use std::{fs, path::Path};

pub struct BringOutput {
    pub snapshot: Snapshot,
    pub regen_dirs: Vec<String>,
    pub warnings: Vec<String>,
}

fn emit(progress: ProgressFn, phase: Phase, files: u64, bytes: u64) {
    progress(&Progress { phase, files_done: files, files_total: files, bytes_done: bytes, bytes_total: bytes });
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// Copia el repo del pendrive a la Mac sin dependencias regenerables; `p.mac` aparece solo completo.
/// No escribe nada bajo el pendrive.
pub fn bring(p: &RepoPaths, ex: &Excludes, progress: ProgressFn, cancel: &Cancel) -> Result<BringOutput> {
    guard(&p.drive, &p.drive_root)?;
    guard(&p.mac, &p.mac_root)?;
    let drive = Root::open(&p.drive_root)?;
    let source = Root::open(&p.drive)?;
    let local = Root::open(&p.mac_root)?;
    if drive.volume() != source.volume() {
        return Err(EngineError::Guard("el repo está en otro volumen".into()));
    }
    let check = || { drive.check()?; source.check()?; local.check() };
    if exists(&p.mac) {
        return Err(EngineError::DestinationExists(p.mac.clone()));
    }
    emit(progress, Phase::Scanning, 0, 0);
    check()?;
    let scan = walk(&p.drive, ex, cancel)?;
    let mut snap = scan.snapshot;
    let incoming = p.mac_root.join(".penapp/incoming");
    real_ancestors(&incoming)?;
    fs::create_dir_all(&incoming).at(&incoming)?;
    let incoming_root = Root::open(&incoming)?;
    if incoming_root.volume() != local.volume() {
        return Err(EngineError::Guard("la carpeta temporal está en otro volumen".into()));
    }
    let check = || { check()?; incoming_root.check() };
    let mode = platform::mode(&fs::symlink_metadata(&p.drive).at(&p.drive)?);
    probe(&incoming, &p.mac, &snap, &Snapshot::new(), mode, &check)?;
    let needed = total_bytes(&snap);
    let free = free_bytes(&incoming)?;
    if needed.saturating_add(MARGIN) > free {
        return Err(EngineError::NoSpace { needed, free });
    }
    let staging = incoming.join(unique_name());
    let res = stage_and_publish(p, ex, progress, cancel, &mut snap, &staging, mode, &check);
    if res.is_err() && local.check().is_ok() && incoming_root.check().is_ok() {
        let _ = remove_path(&staging, &p.mac_root); // best effort: se devuelve el error original
    }
    res?;
    let files = snap.values().filter(|k| k.dir_mode().is_none()).count() as u64;
    emit(progress, Phase::Finishing, files, needed);
    // El repo ya está en su lugar: un fallo acá es un aviso, no un error.
    let mut warnings = Vec::new();
    if !scan.unverified_dirs.is_empty() {
        warnings.push(format!(
            "No pude consultar git en estas carpetas: no se copiaron y no se borran del pendrive: {}",
            scan.unverified_dirs.join(", ")
        ));
    }
    match linked_worktrees(&p.mac, &snap) {
        Ok(wts) => {
            if let Err(err) = repair_worktrees(&p.mac, &wts) {
                warnings.push(relink_warning(&p.mac, &err, "devolvé el repo y volvé a traerlo"));
            }
        }
        Err(err) => warnings.push(format!("No pude leer los worktrees de {}: {err}.", p.mac.display())),
    }
    if let Ok(out) = outside_worktrees(&p.mac)
        && !out.is_empty()
    {
        let list: Vec<String> = out.iter().map(|x| x.display().to_string()).collect();
        warnings.push(format!("Estos worktrees están fuera del repo y no se movieron: {}", list.join(", ")));
    }
    Ok(BringOutput { snapshot: snap, regen_dirs: scan.regen_dirs, warnings })
}

#[allow(clippy::too_many_arguments)]
fn stage_and_publish(
    p: &RepoPaths,
    ex: &Excludes,
    progress: ProgressFn,
    cancel: &Cancel,
    snap: &mut Snapshot,
    staging: &Path,
    mode: u32,
    check: &(dyn Fn() -> Result<()> + Sync),
) -> Result<()> {
    check()?;
    fs::create_dir(staging).at(staging)?;
    let keys: Vec<String> = snap.keys().cloned().collect();
    let staged = Root::open(staging)?;
    copy_checked(&p.drive, staging, snap, &keys, true, progress, cancel, &|| { check()?; staged.check() })?;
    set_dir_mode(staging, mode, true)?;
    emit(progress, Phase::Verifying, 0, 0);
    check()?;
    let got = walk(staging, ex, cancel)?.snapshot;
    let diff = diff_paths(snap, &got);
    if !diff.is_empty() {
        return Err(EngineError::VerifyFailed(diff));
    }
    cancel.check()?;
    check()?;
    if exists(&p.mac) {
        return Err(EngineError::DestinationExists(p.mac.clone()));
    }
    if let Some(parent) = p.mac.parent() {
        real_ancestors(parent)?;
        fs::create_dir_all(parent).at(parent)?;
    }
    check()?;
    drop(staged); // Windows bloquea cambios de nombre mientras el directorio está abierto.
    platform::publish(staging, &p.mac)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::testutil::{env, git_out, init_repo, noop_progress, repo_with_worktree, write};
    use std::sync::Mutex;

    fn walk_of(p: &Path) -> Snapshot {
        walk(p, &Excludes::default(), &Cancel::default()).unwrap().snapshot
    }

    #[test]
    fn bring_copies_repo_without_regen_dirs() {
        let e = env("Proj", "repo");
        write(&e.paths.drive, ".gitignore", "node_modules/\n.env\n");
        write(&e.paths.drive, "src/main.rs", "fn main(){}");
        init_repo(&e.paths.drive);
        write(&e.paths.drive, ".env", "K=1");
        write(&e.paths.drive, "node_modules/x.js", "x");
        let out = bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default()).unwrap();
        assert!(e.paths.mac.join("src/main.rs").exists() && e.paths.mac.join(".env").exists());
        assert!(!e.paths.mac.join("node_modules").exists());
        assert_eq!(out.regen_dirs, vec!["node_modules"]);
        assert_eq!(walk_of(&e.paths.mac), out.snapshot);
        assert!(e.paths.drive.join("node_modules/x.js").exists());
    }

    #[test]
    fn bring_handles_odd_names() {
        let e = env("Proj", "repo");
        // `Icon\r` (carpetas personalizadas de macOS) no es un nombre válido en Windows.
        let icon = if cfg!(windows) { "Icon" } else { "Icon\r" };
        for n in [icon, "ñandú.txt", "con espacio/a b.txt", ".oculto"] {
            write(&e.paths.drive, n, "c");
        }
        bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default()).unwrap();
        assert!(e.paths.mac.join(icon).exists());
        assert_eq!(walk_of(&e.paths.mac), walk_of(&e.paths.drive));
    }

    #[test]
    fn bring_refuses_existing_destination() {
        let e = env("Proj", "repo");
        write(&e.paths.drive, "a", "a");
        fs::create_dir_all(&e.paths.mac).unwrap();
        let r = bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default());
        assert!(matches!(r, Err(EngineError::DestinationExists(_))));
    }

    #[test]
    fn bring_creates_missing_parents() {
        let e = env("Proj", "repo");
        write(&e.paths.drive, "a", "a");
        assert!(!e.paths.mac_root.join("Proj").exists());
        bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default()).unwrap();
        assert!(e.paths.mac.join("a").exists());
    }

    #[test]
    fn bring_cancelled_leaves_nothing() {
        let e = env("Proj", "repo");
        write(&e.paths.drive, "a", "a");
        let c = Cancel::default();
        c.cancel();
        let r = bring(&e.paths, &Excludes::default(), &noop_progress(), &c);
        assert!(matches!(r, Err(EngineError::Cancelled)));
        assert!(!e.paths.mac.exists());
        let n = fs::read_dir(e.paths.mac_root.join(".penapp/incoming")).map(|d| d.count()).unwrap_or(0);
        assert_eq!(n, 0);
    }

    #[test]
    fn bring_reports_progress_phases() {
        let e = env("Proj", "repo");
        write(&e.paths.drive, "a", "a");
        write(&e.paths.drive, "d/b", "b");
        let seen: Mutex<Vec<Progress>> = Mutex::new(Vec::new());
        let cb = |p: &Progress| seen.lock().unwrap().push(p.clone());
        bring(&e.paths, &Excludes::default(), &cb, &Cancel::default()).unwrap();
        let seen = seen.into_inner().unwrap();
        let first = |ph: Phase| seen.iter().position(|p| p.phase == ph);
        let (s, c, v, f) = (first(Phase::Scanning), first(Phase::Copying), first(Phase::Verifying), first(Phase::Finishing));
        assert!(s.is_some() && s < c && c < v && v < f, "{s:?} {c:?} {v:?} {f:?}");
        let last = seen.iter().rev().find(|p| p.phase == Phase::Copying).unwrap();
        assert_eq!(last.files_done, last.files_total);
    }

    #[test]
    fn bring_with_dead_worktree_link_warns_and_keeps_unverified_dirs() {
        let e = env("p", "r");
        repo_with_worktree(&e.paths.drive);
        write(&e.paths.drive, ".worktrees/wt/node_modules/x", "1");
        write(&e.paths.drive, ".worktrees/wt/.git", "gitdir: /no/existe/.git/worktrees/wt\n");
        let out = bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default()).unwrap();
        assert!(out.regen_dirs.is_empty(), "{:?}", out.regen_dirs);
        assert!(
            out.warnings.iter().any(|w| w.contains("No pude consultar git") && w.contains(".worktrees/wt/node_modules")),
            "{:?}",
            out.warnings
        );
        assert!(!e.paths.mac.join(".worktrees/wt/node_modules").exists());
        assert!(e.paths.drive.join(".worktrees/wt/node_modules/x").exists());
        // los enlaces de la Mac quedan arreglados (W1)
        let common = git_out(&e.paths.mac.join(".worktrees/wt"), &["rev-parse", "--path-format=absolute", "--git-common-dir"]);
        assert_eq!(dunce::canonicalize(common).unwrap(), dunce::canonicalize(e.paths.mac.join(".git")).unwrap());
    }

    #[test]
    fn bring_names_worktree_it_could_not_relink_without_suggesting_git_repair() {
        let e = env("p", "r");
        repo_with_worktree(&e.paths.drive);
        write(&e.paths.drive, ".worktrees/otro/.git", "gitdir: /x/.git/worktrees/otro\n");
        let out = bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default()).unwrap();
        let w = out.warnings.iter().find(|w| w.contains(".worktrees/otro")).unwrap_or_else(|| panic!("{:?}", out.warnings));
        assert!(w.contains("volvé a traerlo") && !w.contains("worktree repair"), "{w}");
    }

    #[test]
    fn bring_repairs_worktrees() {
        let e = env("p", "r");
        repo_with_worktree(&e.paths.drive);
        let out = bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default()).unwrap();
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        let common = git_out(
            &e.paths.mac.join(".worktrees/wt"),
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        assert_eq!(dunce::canonicalize(common).unwrap(), dunce::canonicalize(e.paths.mac.join(".git")).unwrap());
    }
}
