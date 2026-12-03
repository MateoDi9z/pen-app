use super::copy::{copy_all, full_fsync, remove_path, write_entry};
use super::error::{IoCtx, Result, EngineError};
use super::git::{linked_worktrees, repair_worktrees};
use super::fsutil::{MARGIN, free_bytes, unique_name};
use super::paths::{RepoPaths, guard};
use super::progress::{Cancel, Phase, Progress, ProgressFn};
use super::snapshot::{Kind, Snapshot, diff_paths};
use super::walk::{Excludes, walk};
use std::{fs, path::Path};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Write(String),
    Delete(String),
}

/// Cambió en ambos lados (o solo en el pendrive) y no coincide: se pregunta.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Conflict {
    pub path: String,
    pub base: Option<Kind>,
    pub mac: Option<Kind>,
    pub drive: Option<Kind>,
}

#[derive(Debug, Default)]
pub struct ReturnPlan {
    pub actions: Vec<Action>,
    pub conflicts: Vec<Conflict>,
}

/// Comparación a 3 vías (base = foto al traer). Salida en orden de clave.
pub fn plan_return(base: &Snapshot, mac: &Snapshot, drive: &Snapshot) -> ReturnPlan {
    let paths: BTreeSet<&String> = base.keys().chain(mac.keys()).chain(drive.keys()).collect();
    let mut plan = ReturnPlan::default();
    for p in paths {
        let (s, m, d) = (base.get(p), mac.get(p), drive.get(p));
        if m == d {
            continue;
        }
        if d == s {
            plan.actions.push(if m.is_some() { Action::Write(p.clone()) } else { Action::Delete(p.clone()) });
        } else {
            plan.conflicts.push(Conflict { path: p.clone(), base: s.cloned(), mac: m.cloned(), drive: d.cloned() });
        }
    }
    plan
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictPolicy {
    Stop,
    UseMac,
}

#[derive(Debug)]
pub enum ReturnOutcome {
    Done { warnings: Vec<String> },
    Conflicts(Vec<Conflict>),
}

fn emit(progress: ProgressFn, phase: Phase) {
    progress(&Progress { phase, files_done: 0, files_total: 0, bytes_done: 0, bytes_total: 0 });
}

fn drive_root_present(p: &RepoPaths) -> Result<()> {
    if p.drive_root.is_dir() {
        return Ok(());
    }
    Err(EngineError::Io {
        path: p.drive_root.clone(),
        source: std::io::Error::new(std::io::ErrorKind::NotFound, "el pendrive no está disponible"),
    })
}

fn is_dir(k: Option<&Kind>) -> Option<bool> {
    k.map(|k| matches!(k, Kind::Dir))
}

/// Devuelve el repo al pendrive; solo al verificar que D == M mueve la copia de la Mac a la papelera.
/// Cualquier error antes del último paso deja la Mac intacta.
pub fn give_back(
    p: &RepoPaths,
    base: &Snapshot,
    ex: &Excludes,
    policy: ConflictPolicy,
    backup_dir: &Path,
    progress: ProgressFn,
    cancel: &Cancel,
) -> Result<ReturnOutcome> {
    drive_root_present(p)?;
    emit(progress, Phase::Scanning);
    let mut mac = walk(&p.mac, ex, cancel)?.snapshot;
    let drive = if p.drive.exists() {
        let w = walk(&p.drive, ex, cancel)?;
        for t in &w.stale_tmp {
            remove_path(&p.drive.join(t), &p.drive)?;
        }
        w.snapshot
    } else {
        Snapshot::new()
    };
    let mut plan = plan_return(base, &mac, &drive);
    if !plan.conflicts.is_empty() {
        match policy {
            ConflictPolicy::Stop => return Ok(ReturnOutcome::Conflicts(plan.conflicts)),
            ConflictPolicy::UseMac => {
                guard(backup_dir, &p.drive_root)?;
                for c in &plan.conflicts {
                    if let Some(k @ (Kind::File { .. } | Kind::Symlink { .. })) = &c.drive {
                        let dst = backup_dir.join(&c.path);
                        if let Some(parent) = dst.parent() {
                            fs::create_dir_all(parent).at(parent)?;
                        }
                        write_entry(&p.drive.join(&c.path), &dst, k, true)?;
                    }
                }
                for c in std::mem::take(&mut plan.conflicts) {
                    plan.actions.push(if c.mac.is_some() { Action::Write(c.path) } else { Action::Delete(c.path) });
                }
            }
        }
    }
    let write_paths: Vec<String> =
        plan.actions.iter().filter_map(|a| if let Action::Write(x) = a { Some(x.clone()) } else { None }).collect();
    let bytes: u64 = write_paths
        .iter()
        .filter_map(|x| if let Some(Kind::File { size, .. }) = mac.get(x) { Some(*size) } else { None })
        .sum();
    let free = free_bytes(&p.drive_root)?;
    if bytes.saturating_add(MARGIN) > free {
        return Err(EngineError::NoSpace { needed: bytes, free });
    }
    cancel.check()?;
    drive_root_present(p)?;
    fs::create_dir_all(&p.drive).at(&p.drive)?;

    let mut removals: Vec<&String> = plan
        .actions
        .iter()
        .filter_map(|a| match a {
            Action::Delete(x) => Some(x),
            Action::Write(x) => {
                let (d, m) = (is_dir(drive.get(x)), is_dir(mac.get(x)));
                (d.is_some() && d != m).then_some(x)
            }
        })
        .collect();
    removals.sort_by(|a, b| {
        b.matches('/').count().cmp(&a.matches('/').count()).then_with(|| b.cmp(a))
    });
    for x in removals {
        remove_path(&p.drive.join(x), &p.drive)?;
    }
    copy_all(&p.mac, &p.drive, &mut mac, &write_paths, true, progress, cancel)?;
    full_fsync(&p.drive)?;

    emit(progress, Phase::Verifying);
    let m2 = walk(&p.mac, ex, cancel)?.snapshot;
    let d2 = walk(&p.drive, ex, cancel)?.snapshot;
    let diff = diff_paths(&m2, &d2);
    if !diff.is_empty() {
        return Err(EngineError::VerifyFailed(diff));
    }

    // Antes de liberar la Mac: los worktrees del pendrive tienen que apuntar al .git del pendrive.
    let mut warnings = Vec::new();
    match linked_worktrees(&p.drive, &d2) {
        Ok(wts) => {
            if let Err(err) = repair_worktrees(&p.drive, &wts) {
                warnings.push(format!(
                    "No pude reparar los worktrees de {}: {err}. Corré `git worktree repair` en el repo antes de usarlos.",
                    p.drive.display()
                ));
            }
        }
        Err(err) => warnings.push(format!("No pude leer los worktrees de {}: {err}.", p.drive.display())),
    }

    guard(&p.mac, &p.mac_root)?;
    let trash = p.mac_root.join(".penapp/trash");
    fs::create_dir_all(&trash).at(&trash)?;
    let dst = trash.join(unique_name());
    fs::rename(&p.mac, &dst).at(&dst)?;
    emit(progress, Phase::Finishing);
    Ok(ReturnOutcome::Done { warnings })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(size: u64, t: i64) -> Kind {
        Kind::File { size, mtime_s: t, mtime_ns: 0, mode: 0o644 }
    }
    fn snap(items: &[(&str, Kind)]) -> Snapshot {
        items.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    #[test]
    fn plan_unchanged_is_empty() {
        let s = snap(&[("a", f(1, 1)), ("b", Kind::Dir)]);
        let p = plan_return(&s, &s, &s);
        assert!(p.actions.is_empty() && p.conflicts.is_empty());
    }

    #[test]
    fn plan_applies_mac_changes() {
        let base = snap(&[("a", f(1, 1)), ("b", f(1, 1)), ("c", f(1, 1))]);
        let mac = snap(&[("a", f(2, 2)), ("c", f(1, 1)), ("d", f(1, 1))]);
        let p = plan_return(&base, &mac, &base);
        assert_eq!(p.actions, vec![Action::Write("a".into()), Action::Delete("b".into()), Action::Write("d".into())]);
        assert!(p.conflicts.is_empty());
    }

    #[test]
    fn plan_detects_chmod() {
        let base = snap(&[("a", f(1, 1))]);
        let mac = snap(&[("a", Kind::File { size: 1, mtime_s: 1, mtime_ns: 0, mode: 0o755 })]);
        let p = plan_return(&base, &mac, &base);
        assert_eq!(p.actions, vec![Action::Write("a".into())]);
    }

    #[test]
    fn plan_conflict_when_both_changed_differently() {
        let base = snap(&[("a", f(1, 1))]);
        let mac = snap(&[("a", f(2, 2))]);
        let drive = snap(&[("a", f(3, 3))]);
        let p = plan_return(&base, &mac, &drive);
        assert!(p.actions.is_empty());
        assert_eq!(p.conflicts.len(), 1);
        let c = &p.conflicts[0];
        assert_eq!(c.path, "a");
        assert_eq!((&c.base, &c.mac, &c.drive), (&Some(f(1, 1)), &Some(f(2, 2)), &Some(f(3, 3))));
    }

    #[test]
    fn plan_conflict_when_only_drive_changed() {
        let base = snap(&[("a", f(1, 1))]);
        let drive = snap(&[("a", f(3, 3))]);
        let p = plan_return(&base, &base, &drive);
        assert!(p.actions.is_empty());
        assert_eq!(p.conflicts.len(), 1);
        assert_eq!(p.conflicts[0].path, "a");
    }

    #[test]
    fn plan_same_change_on_both_sides_is_noop() {
        let base = snap(&[("a", f(1, 1))]);
        let new = snap(&[("a", f(2, 2))]);
        let p = plan_return(&base, &new, &new);
        assert!(p.actions.is_empty() && p.conflicts.is_empty());
    }

    #[test]
    fn plan_resumes_partial_return() {
        let base = snap(&[("a", f(1, 1)), ("b", f(1, 1))]);
        let mac = snap(&[("a", f(2, 2))]);
        let drive = snap(&[("a", f(2, 2)), ("b", f(1, 1))]);
        let p = plan_return(&base, &mac, &drive);
        assert_eq!(p.actions, vec![Action::Delete("b".into())]);
        assert!(p.conflicts.is_empty());
    }

    // ---- give_back ----
    use crate::engine::bring::bring;
    use crate::engine::error::EngineError;
    use crate::engine::progress::{Cancel, Phase};
    use crate::engine::testutil::{env, git_out, noop_progress, repo_with_worktree, write, Env};
    use crate::engine::walk::{Excludes, walk};
    use std::{fs, os::unix::fs::PermissionsExt, sync::atomic::{AtomicBool, Ordering}};

    fn lent(files: &[(&str, &str)]) -> (Env, Snapshot) {
        let e = env("p", "r");
        for (k, v) in files {
            write(&e.paths.drive, k, v);
        }
        let out = bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default()).unwrap();
        (e, out.snapshot)
    }

    fn run(e: &Env, base: &Snapshot, pol: ConflictPolicy) -> Result<ReturnOutcome> {
        let bk = e.paths.drive_root.join(".penapp/conflictos/t");
        give_back(&e.paths, base, &Excludes::default(), pol, &bk, &noop_progress(), &Cancel::default())
    }

    #[test]
    fn return_roundtrip_applies_changes_and_frees_mac() {
        let (e, base) = lent(&[("src/main.rs", "orig"), ("notas.txt", "n")]);
        write(&e.paths.mac, "src/main.rs", "editado");
        fs::remove_file(e.paths.mac.join("notas.txt")).unwrap();
        write(&e.paths.mac, "nuevo.rs", "nuevo");
        assert!(matches!(run(&e, &base, ConflictPolicy::Stop).unwrap(), ReturnOutcome::Done { .. }));
        assert_eq!(fs::read_to_string(e.paths.drive.join("src/main.rs")).unwrap(), "editado");
        assert!(!e.paths.drive.join("notas.txt").exists() && e.paths.drive.join("nuevo.rs").exists());
        assert!(!e.paths.mac.exists());
        assert_eq!(fs::read_dir(e.paths.mac_root.join(".penapp/trash")).unwrap().count(), 1);
    }

    #[test]
    fn return_stops_on_drive_conflict() {
        let (e, base) = lent(&[("a.txt", "base")]);
        write(&e.paths.mac, "a.txt", "mac");
        write(&e.paths.drive, "a.txt", "pen");
        let ReturnOutcome::Conflicts(c) = run(&e, &base, ConflictPolicy::Stop).unwrap() else { panic!() };
        assert_eq!(c[0].path, "a.txt");
        assert_eq!(fs::read_to_string(e.paths.drive.join("a.txt")).unwrap(), "pen");
        assert!(e.paths.mac.exists());
    }

    #[test]
    fn return_use_mac_backs_up_drive_versions() {
        let (e, base) = lent(&[("a.txt", "base")]);
        write(&e.paths.mac, "a.txt", "mac");
        write(&e.paths.drive, "a.txt", "pen");
        assert!(matches!(run(&e, &base, ConflictPolicy::UseMac).unwrap(), ReturnOutcome::Done { .. }));
        assert_eq!(fs::read_to_string(e.paths.drive.join("a.txt")).unwrap(), "mac");
        let bk = e.paths.drive_root.join(".penapp/conflictos/t");
        assert_eq!(fs::read_to_string(bk.join("a.txt")).unwrap(), "pen");
    }

    #[test]
    fn return_handles_kind_change() {
        let (e, base) = lent(&[("x", "file"), ("keep", "k")]);
        fs::remove_file(e.paths.mac.join("x")).unwrap();
        write(&e.paths.mac, "x/y.txt", "y");
        assert!(matches!(run(&e, &base, ConflictPolicy::Stop).unwrap(), ReturnOutcome::Done { .. }));
        assert_eq!(fs::read_to_string(e.paths.drive.join("x/y.txt")).unwrap(), "y");
    }

    #[test]
    fn return_updates_read_only_files() {
        let e = env("p", "r");
        write(&e.paths.drive, ".git/objects/ab/cd", "viejo");
        let f = e.paths.drive.join(".git/objects/ab/cd");
        fs::set_permissions(&f, fs::Permissions::from_mode(0o444)).unwrap();
        let out = bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default()).unwrap();
        let m = e.paths.mac.join(".git/objects/ab/cd");
        fs::set_permissions(&m, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(&m, "contenido nuevo").unwrap();
        fs::set_permissions(&m, fs::Permissions::from_mode(0o444)).unwrap();
        assert!(matches!(run(&e, &out.snapshot, ConflictPolicy::Stop).unwrap(), ReturnOutcome::Done { .. }));
        assert_eq!(fs::read_to_string(&f).unwrap(), "contenido nuevo");
        assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o444);
    }

    #[test]
    fn return_of_new_repo_copies_everything() {
        let e = env("p", "r");
        for k in ["a.txt", "d/b.txt", "d/e/c.txt"] {
            write(&e.paths.mac, k, k);
        }
        let want = walk(&e.paths.mac, &Excludes::default(), &Cancel::default()).unwrap().snapshot;
        assert!(matches!(run(&e, &Snapshot::new(), ConflictPolicy::Stop).unwrap(), ReturnOutcome::Done { .. }));
        let got = walk(&e.paths.drive, &Excludes::default(), &Cancel::default()).unwrap().snapshot;
        assert!(crate::engine::snapshot::diff_paths(&want, &got).is_empty());
        assert!(!e.paths.mac.exists());
    }

    #[test]
    fn return_interrupted_by_drive_loss_keeps_mac_and_resumes() {
        let names: Vec<String> = (0..50).map(|i| format!("f{i}.txt")).collect();
        let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "a")).collect();
        let (e, base) = lent(&files);
        for n in &names {
            write(&e.paths.mac, n, "contenido mas largo");
        }
        let away = std::path::PathBuf::from(format!("{}-x", e.paths.drive_root.display()));
        let done = AtomicBool::new(false);
        let cb = |p: &crate::engine::progress::Progress| {
            if matches!(p.phase, Phase::Copying) && !done.swap(true, Ordering::SeqCst) {
                fs::rename(&e.paths.drive_root, &away).unwrap();
            }
        };
        let bk = e.paths.drive_root.join(".penapp/conflictos/t");
        let r = give_back(&e.paths, &base, &Excludes::default(), ConflictPolicy::Stop, &bk, &cb, &Cancel::default());
        assert!(matches!(r, Err(EngineError::Io { .. })), "{r:?}");
        assert!(e.paths.mac.exists());
        fs::rename(&away, &e.paths.drive_root).unwrap();
        assert!(matches!(run(&e, &base, ConflictPolicy::Stop).unwrap(), ReturnOutcome::Done { .. }));
        assert!(!e.paths.mac.exists());
    }

    #[test]
    fn return_fails_verify_when_mac_changes_during_copy() {
        let (e, base) = lent(&[("a.txt", "a")]);
        write(&e.paths.mac, "a.txt", "mas largo");
        let done = AtomicBool::new(false);
        let cb = |p: &crate::engine::progress::Progress| {
            if matches!(p.phase, Phase::Copying) && !done.swap(true, Ordering::SeqCst) {
                write(&e.paths.mac, "autosave.txt", "x");
            }
        };
        let bk = e.paths.drive_root.join(".penapp/conflictos/t");
        let r = give_back(&e.paths, &base, &Excludes::default(), ConflictPolicy::Stop, &bk, &cb, &Cancel::default());
        assert!(matches!(r, Err(EngineError::VerifyFailed(_))), "{r:?}");
        assert!(e.paths.mac.exists());
    }

    #[test]
    fn return_with_missing_drive_root_is_io_error_not_conflicts() {
        let (e, base) = lent(&[("a.txt", "a")]);
        let away = std::path::PathBuf::from(format!("{}-x", e.paths.drive_root.display()));
        fs::rename(&e.paths.drive_root, &away).unwrap();
        let r = run(&e, &base, ConflictPolicy::Stop);
        assert!(matches!(r, Err(EngineError::Io { .. })), "{r:?}");
        assert!(e.paths.mac.exists());
        assert!(!e.paths.drive_root.exists());
    }

    #[test]
    fn return_repairs_worktrees_on_drive() {
        let e = env("p", "r");
        repo_with_worktree(&e.paths.drive);
        let out = bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default()).unwrap();
        let bk = e.paths.drive_root.join(".penapp/conflictos/t");
        let r = give_back(&e.paths, &out.snapshot, &Excludes::default(), ConflictPolicy::Stop, &bk, &noop_progress(), &Cancel::default()).unwrap();
        assert!(matches!(&r, ReturnOutcome::Done { warnings } if warnings.is_empty()), "{r:?}");
        let common = git_out(
            &e.paths.drive.join(".worktrees/wt"),
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        assert_eq!(fs::canonicalize(common).unwrap(), fs::canonicalize(e.paths.drive.join(".git")).unwrap());
    }
}
