use super::copy::{copy_checked, full_fsync, probe, set_dir_mode, write_entry};
use super::error::{IoCtx, Result, EngineError};
use super::git::{linked_worktrees, relink_warning};
use super::fsutil::{MARGIN, free_bytes, unique_name};
use super::paths::{RepoPaths, guard, real_ancestors};
use super::platform::{self, Root};
use super::progress::{Cancel, Phase, Progress, ProgressFn};
use super::snapshot::{Kind, Snapshot, diff_paths, kind_of};
use super::walk::{Excludes, TMP_SUFFIX, WalkOutput, walk};
use std::{fs, path::Path};
use serde::Serialize;
use std::collections::{BTreeSet, HashSet};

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
    let same = |a: Option<&Kind>, b: Option<&Kind>| match (a, b) {
        (Some(a), Some(b)) => a.equivalent(b),
        (None, None) => true,
        _ => false,
    };
    let paths: BTreeSet<&String> = base.keys().chain(mac.keys()).chain(drive.keys()).collect();
    let mut plan = ReturnPlan::default();
    for p in paths {
        let (s, m, d) = (base.get(p), mac.get(p), drive.get(p));
        if same(m, d) {
            continue;
        }
        if same(d, s) {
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

fn is_dir(k: Option<&Kind>) -> Option<bool> {
    k.map(|k| k.dir_mode().is_some())
}

/// Devuelve el repo al pendrive; solo al verificar que D == M mueve la copia de la Mac a la papelera,
/// y si después de moverla resulta que cambió, la vuelve a su lugar. Cualquier error deja la Mac intacta.
pub fn give_back(
    p: &RepoPaths,
    base: &Snapshot,
    ex: &Excludes,
    policy: ConflictPolicy,
    backup_dir: &Path,
    progress: ProgressFn,
    cancel: &Cancel,
) -> Result<ReturnOutcome> {
    guard(&p.drive, &p.drive_root)?;
    guard(&p.mac, &p.mac_root)?;
    let volume = Root::open(&p.drive_root)?;
    let local = Root::open(&p.mac_root)?;
    let source = Root::open(&p.mac)?;
    if source.volume() != local.volume() {
        return Err(EngineError::Guard("el repo local está en otro volumen".into()));
    }
    emit(progress, Phase::Scanning);
    let check_roots = || { volume.check()?; local.check()?; source.check() };
    check_roots()?;
    let mw = walk(&p.mac, ex, cancel)?;
    refuse_unverified(&mw.unverified_dirs, base)?;
    let mut mac = mw.snapshot;
    let target = match fs::symlink_metadata(&p.drive) {
        Ok(_) => Some(Root::open(&p.drive)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).at(&p.drive),
    };
    if target.as_ref().is_some_and(|t| t.volume() != volume.volume()) {
        return Err(EngineError::Guard("el repo de destino está en otro volumen".into()));
    }
    let check = || {
        check_roots()?;
        if let Some(t) = &target { t.check()?; }
        Ok(())
    };
    let dw = if target.is_some() { walk(&p.drive, ex, cancel)? } else { WalkOutput::default() };
    refuse_unverified(&dw.unverified_dirs, base)?;
    let drive = dw.snapshot;
    let mut plan = plan_return(base, &mac, &drive);
    if policy == ConflictPolicy::Stop && !plan.conflicts.is_empty() {
        return Ok(ReturnOutcome::Conflicts(plan.conflicts));
    }
    let mode = platform::mode(&fs::symlink_metadata(&p.mac).at(&p.mac)?);
    if target.is_some() && platform::mode(&fs::symlink_metadata(&p.drive).at(&p.drive)?) != mode {
        return Err(EngineError::Guard(format!("los permisos de {} difieren de la copia local", p.drive.display())));
    }
    probe(&p.drive_root, &p.drive, &mac, &drive, mode, &check)?;
    if !plan.conflicts.is_empty() {
        match policy {
            ConflictPolicy::Stop => return Ok(ReturnOutcome::Conflicts(plan.conflicts)),
            ConflictPolicy::UseMac => {
                guard(backup_dir, &p.drive_root)?;
                for c in &plan.conflicts {
                    check()?;
                    if let Some(k @ (Kind::File { .. } | Kind::Symlink { .. })) = &c.drive {
                        let dst = backup_dir.join(&c.path);
                        if let Some(parent) = dst.parent() {
                            real_ancestors(parent)?;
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
    check()?;
    let new_target = if target.is_none() {
        guard(&p.drive, &p.drive_root)?;
        if let Some(parent) = p.drive.parent() { fs::create_dir_all(parent).at(parent)?; }
        fs::create_dir(&p.drive).at(&p.drive)?;
        Some(Root::open(&p.drive)?)
    } else { None };
    let target_guard = target.as_ref().or(new_target.as_ref())
        .ok_or_else(|| EngineError::Guard("falta el destino".into()))?;
    let check = || { check_roots()?; target_guard.check() };
    for t in &dw.stale_tmp {
        check()?;
        let path = p.drive.join(t);
        guard(&path, &p.drive)?;
        super::clean::remove_tree_checked(&path, target_guard, cancel)?;
    }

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
        cancel.check()?;
        check()?;
        let path = p.drive.join(x);
        guard(&path, &p.drive)?;
        super::clean::remove_tree_checked(&path, target_guard, cancel)?;
    }
    copy_checked(&p.mac, &p.drive, &mut mac, &write_paths, true, progress, cancel, &check)?;
    check()?;
    // No se cambia silenciosamente el permiso del directorio raíz de un repo ya existente.
    if new_target.is_some() { set_dir_mode(&p.drive, mode, true)?; }
    if platform::mode(&fs::symlink_metadata(&p.drive).at(&p.drive)?) != mode {
        return Err(EngineError::VerifyFailed(vec![p.drive.display().to_string()]));
    }
    full_fsync(&p.drive)?;

    emit(progress, Phase::Verifying);
    check()?;
    let dw = walk(&p.drive, ex, cancel)?;
    let m2 = walk(&p.mac, ex, cancel)?;
    refuse_unverified(&dw.unverified_dirs, base)?;
    refuse_unverified(&m2.unverified_dirs, base)?;
    let d2 = &dw.snapshot;
    let diff = diff_paths(&m2.snapshot, d2);
    if !diff.is_empty() {
        return Err(EngineError::VerifyFailed(diff));
    }

    // Liberar la Mac: primero se mueve M (ya nadie puede escribir por su ruta) y recién ahí se
    // confirma que la copia movida sigue igual a `m2`; si no, vuelve a su lugar.
    guard(&p.mac, &p.mac_root)?;
    let rescue = private_dir(&p.mac_root, &[".penapp", "rescate"]).at(&p.mac_root)?;
    let moved = rescue.join(unique_name());
    emit(progress, Phase::Finishing);
    check()?;
    drop(source);
    platform::publish(&p.mac, &moved)?;
    let mut changed = changed_since(&moved, &m2, ex);
    if let Err(e) = volume.check().and_then(|()| target_guard.check()) { changed.push(e.to_string()); }
    else { changed.extend(changed_since(&p.drive, &dw, ex)); }
    if !changed.is_empty() {
        return Err(failed_release(p, &moved, changed));
    }
    if let Err(e) = private_dir(&p.mac_root, &[".penapp", "trash", "verified"]).at(&p.mac_root)
        .and_then(|trash| platform::publish(&moved, &trash.join(unique_name()))) {
        return Err(failed_release(p, &moved, vec![format!("No pude guardar la copia verificada en la papelera: {e}")]));
    }

    // Los worktrees del pendrive tienen que apuntar al .git del pendrive.
    let mut warnings = Vec::new();
    match linked_worktrees(&p.drive, d2) {
        Ok(wts) => {
            if let Err(err) = super::git::repair_worktrees_with(&p.drive, &wts, &|| { volume.check()?; target_guard.check() }) {
                warnings.push(relink_warning(&p.drive, &err, "traé el repo y volvé a devolverlo"));
            }
        }
        Err(err) => warnings.push(format!("No pude leer los worktrees de {}: {err}.", p.drive.display())),
    }
    Ok(ReturnOutcome::Done { warnings })
}

/// Una carpeta donde git falló pero que viajó al traer (está en `base`, o algo debajo) tenía algo
/// versionado: sin git no se sabe qué comparar ahí, así que no se toca nada.
fn refuse_unverified(unverified: &[String], base: &Snapshot) -> Result<()> {
    let traveled: Vec<&str> = unverified
        .iter()
        .filter(|u| base.keys().any(|k| k == *u || k.strip_prefix(u.as_str()).is_some_and(|r| r.starts_with('/'))))
        .map(String::as_str)
        .collect();
    if traveled.is_empty() {
        return Ok(());
    }
    Err(EngineError::Git(format!("No pude consultar git en {}: no toco el pendrive ni libero la Mac.", traveled.join(", "))))
}

/// Qué cambió en `moved` respecto del recorrido `w`, sin git (los `.git` de los worktrees todavía
/// apuntan a la ruta vieja): cada entrada con `kind_of` y cada carpeta con `read_dir` para ver
/// entradas nuevas. Se ignora solo lo que el recorrido también ignora.
fn changed_since(moved: &Path, w: &WalkOutput, ex: &Excludes) -> Vec<String> {
    let at = |k: &str| if k.is_empty() { moved.to_path_buf() } else { moved.join(k) };
    let mut out: Vec<String> =
        w.snapshot.iter().filter(|(k, v)| kind_of(&at(k)).ok().as_ref() != Some(*v)).map(|(k, _)| k.clone()).collect();
    let skip: HashSet<&String> = w.regen_dirs.iter().chain(&w.unverified_dirs).collect();
    let dirs = std::iter::once("").chain(w.snapshot.iter().filter(|(_, v)| v.dir_mode().is_some()).map(|(k, _)| k.as_str()));
    for rel in dirs {
        let dir = at(rel);
        let Ok(entries) = real_ancestors(&dir).and_then(|()| fs::read_dir(&dir).at(&dir)) else {
            out.push(if rel.is_empty() { ".".into() } else { rel.into() });
            continue;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                out.push(if rel.is_empty() { ".".into() } else { rel.into() });
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let key = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let special = entry.metadata().is_ok_and(|m| platform::special(&m));
            let ignored = special || name.ends_with(TMP_SUFFIX) || ex.files.contains(&name) || skip.contains(&key);
            if !ignored && !w.snapshot.contains_key(&key) {
                out.push(key);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// La copia movida no coincide: vuelve a `M` (nunca se borra). Si algo recreó `M` mientras tanto,
/// eso se aparta a `.penapp/rescate/` (no se limpia solo): devolver después esa copia parcial
/// borraría del pendrive todo lo que le falta.
fn failed_release(p: &RepoPaths, moved: &Path, mut diff: Vec<String>) -> EngineError {
    if fs::symlink_metadata(&p.mac).is_ok() {
        diff.insert(0, match to_rescue(p, &p.mac) {
            Ok(r) => format!("algo creó {} mientras se liberaba: quedó en {}", p.mac.display(), r.display()),
            Err(e) => format!("no pude apartar {} ({e})", p.mac.display()),
        });
    }
    if let Err(e) = platform::publish(moved, &p.mac) {
        // La papelera se vacía sola: la copia completa no se puede quedar ahí.
        diff.insert(0, match to_rescue(p, moved) {
            Ok(r) => format!("no pude volver tu copia completa a {} ({e}): quedó en {}", p.mac.display(), r.display()),
            Err(e2) => format!("tu copia completa quedó en {} ({e}; {e2})", moved.display()),
        });
    }
    EngineError::VerifyFailed(diff)
}

/// Mueve `from` a `mac_root/.penapp/rescate/<único>`, que nada borra solo.
fn to_rescue(p: &RepoPaths, from: &Path) -> std::io::Result<std::path::PathBuf> {
    let dst = private_dir(&p.mac_root, &[".penapp", "rescate"])?.join(unique_name());
    platform::publish(from, &dst).map_err(std::io::Error::other)?;
    Ok(dst)
}

fn private_dir(root: &Path, components: &[&str]) -> std::io::Result<std::path::PathBuf> {
    let mut path = root.to_path_buf();
    for component in components {
        path.push(component);
        match fs::create_dir(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        if !platform::real_directory(&fs::symlink_metadata(&path)?) {
            return Err(std::io::Error::other(format!("{} no es una carpeta segura", path.display())));
        }
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(size: u64, t: i64) -> Kind {
        Kind::File { size, mtime_s: t, mtime_ns: 0, mode: 0o644, digest: None }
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
        let mac = snap(&[("a", Kind::File { size: 1, mtime_s: 1, mtime_ns: 0, mode: 0o755, digest: None })]);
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
    use crate::engine::testutil::{env, git_out, init_repo, noop_progress, repo_with_worktree, write, Env};
    use crate::engine::walk::{Excludes, walk};
    use std::{fs, sync::atomic::{AtomicBool, Ordering}};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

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
    fn detects_different_bytes_with_same_size_and_timestamp() {
        let (e, base) = lent(&[(".env", "old")]);
        let path = e.paths.mac.join(".env");
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        write(&e.paths.mac, ".env", "new");
        fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        assert!(matches!(run(&e, &base, ConflictPolicy::Stop).unwrap(), ReturnOutcome::Done { .. }));
        assert_eq!(fs::read(e.paths.drive.join(".env")).unwrap(), b"new");
    }

    #[test]
    fn old_snapshot_requires_confirmation_when_bytes_diverge() {
        let (e, mut base) = lent(&[(".env", "old")]);
        let Kind::File { digest, .. } = base.get_mut(".env").unwrap() else { panic!("faltó .env") };
        *digest = None;
        let path = e.paths.mac.join(".env");
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        write(&e.paths.mac, ".env", "new");
        fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        let ReturnOutcome::Conflicts(conflicts) = run(&e, &base, ConflictPolicy::Stop).unwrap() else { panic!("faltó el conflicto") };
        assert_eq!(conflicts[0].path, ".env");
        assert_eq!(fs::read(e.paths.drive.join(".env")).unwrap(), b"old");
        assert_eq!(fs::read(path).unwrap(), b"new");
    }

    #[test]
    fn return_rejects_case_alias_with_existing_destination() {
        let (e, base) = lent(&[("Readme", "original")]);
        if !e.paths.drive.join("README").is_file() {
            return; // ni el montaje temporal ni el test fuerzan insensibilidad de nombres
        }
        fs::rename(e.paths.mac.join("Readme"), e.paths.mac.join("temporal")).unwrap();
        fs::rename(e.paths.mac.join("temporal"), e.paths.mac.join("README")).unwrap();
        write(&e.paths.mac, "README", "local");
        let err = run(&e, &base, ConflictPolicy::Stop).unwrap_err();
        assert!(err.to_string().contains("README"), "{err}");
        assert_eq!(fs::read(e.paths.drive.join("Readme")).unwrap(), b"original");
        assert_eq!(fs::read(e.paths.mac.join("README")).unwrap(), b"local");
    }

    #[cfg(windows)]
    #[test]
    fn return_rejects_junction_without_following_it() {
        let (e, base) = lent(&[("file", "original")]);
        let outside = e.paths.mac_root.join("outside");
        write(&outside, "secreto", "conservar");
        let link = e.paths.mac.join("union");
        let result = std::process::Command::new("cmd.exe").args(["/D", "/C", "mklink", "/J"])
            .arg(&link).arg(&outside).output().unwrap();
        assert!(result.status.success(), "{:?}", result);
        let err = run(&e, &base, ConflictPolicy::Stop).unwrap_err();
        assert!(err.to_string().contains("union"), "{err}");
        assert_eq!(fs::read(outside.join("secreto")).unwrap(), b"conservar");
        assert_eq!(fs::read(e.paths.mac.join("file")).unwrap(), b"original");
        assert!(!e.paths.drive.join("union").exists());
    }

    #[cfg(unix)]
    #[test]
    fn replacement_at_same_path_is_not_used() {
        let (e, base) = lent(&[("file", "old")]);
        write(&e.paths.mac, "file", "new");
        let saved = e.paths.drive_root.with_extension("saved");
        let result = give_back(&e.paths, &base, &Excludes::default(), ConflictPolicy::Stop,
            &e.paths.drive_root.join("backup"), &|p| {
                if p.phase == Phase::Scanning {
                    fs::rename(&e.paths.drive_root, &saved).unwrap();
                    write(&e.paths.drive, "file", "old");
                }
            }, &Cancel::default());
        assert!(result.is_err());
        assert_eq!(fs::read(e.paths.drive.join("file")).unwrap(), b"old");
        assert_eq!(fs::read(e.paths.mac.join("file")).unwrap(), b"new");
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
    fn failure_to_move_verified_copy_to_trash_restores_mac() {
        let (e, base) = lent(&[("a.txt", "original")]);
        let trash = e.paths.mac_root.join(".penapp/trash");
        fs::create_dir_all(&trash).unwrap();
        fs::write(trash.join("verified"), "obstáculo").unwrap();
        write(&e.paths.mac, "a.txt", "editado");
        assert!(run(&e, &base, ConflictPolicy::Stop).is_err());
        assert_eq!(fs::read_to_string(e.paths.mac.join("a.txt")).unwrap(), "editado");
        assert_eq!(fs::read_to_string(trash.join("verified")).unwrap(), "obstáculo");
    }

    #[cfg(unix)]
    #[test]
    fn return_refuses_rescue_symlink_outside_mac_root() {
        use std::os::unix::fs::symlink;
        let (e, base) = lent(&[("a.txt", "original")]);
        let penapp = e.paths.mac_root.join(".penapp");
        let outside = e.paths.drive_root.join("fuera");
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&penapp).unwrap();
        symlink(&outside, penapp.join("rescate")).unwrap();
        assert!(run(&e, &base, ConflictPolicy::Stop).is_err());
        assert_eq!(fs::read_to_string(e.paths.mac.join("a.txt")).unwrap(), "original");
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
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

    #[cfg(unix)]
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

    #[cfg(unix)]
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
    fn return_detects_edit_made_right_before_release() {
        let (e, base) = lent(&[("a.txt", "a"), ("zz.txt", "z")]);
        write(&e.paths.mac, "a.txt", "editado");
        let done = AtomicBool::new(false);
        let cb = |p: &crate::engine::progress::Progress| {
            if p.phase == Phase::Finishing && !done.swap(true, Ordering::SeqCst) {
                write(&e.paths.mac, "zz.txt", "editado justo antes de liberar");
            }
        };
        let bk = e.paths.drive_root.join(".penapp/conflictos/t");
        let r = give_back(&e.paths, &base, &Excludes::default(), ConflictPolicy::Stop, &bk, &cb, &Cancel::default());
        assert!(matches!(&r, Err(EngineError::VerifyFailed(d)) if d == &vec!["zz.txt".to_string()]), "{r:?}");
        assert_eq!(fs::read_to_string(e.paths.mac.join("zz.txt")).unwrap(), "editado justo antes de liberar");
        assert_eq!(fs::read_to_string(e.paths.mac.join("a.txt")).unwrap(), "editado");
        assert_eq!(fs::read_to_string(e.paths.drive.join("zz.txt")).unwrap(), "z");
        // reintentar termina bien y lleva la edición
        assert!(matches!(run(&e, &base, ConflictPolicy::Stop).unwrap(), ReturnOutcome::Done { .. }));
        assert_eq!(fs::read_to_string(e.paths.drive.join("zz.txt")).unwrap(), "editado justo antes de liberar");
    }

    #[test]
    fn return_recheck_catches_new_and_removed_entries_but_ignores_excluded() {
        let (e, base) = lent(&[("a.txt", "a"), ("d/b.txt", "b")]);
        write(&e.paths.mac, "node_modules/x.js", "dep");
        let done = AtomicBool::new(false);
        let cb = |p: &crate::engine::progress::Progress| {
            if p.phase == Phase::Finishing && !done.swap(true, Ordering::SeqCst) {
                write(&e.paths.mac, ".DS_Store", "x");
                write(&e.paths.mac, "d/.b.txt.penapp-tmp", "x");
                write(&e.paths.mac, "node_modules/y.js", "dep");
                write(&e.paths.mac, "d/nuevo.txt", "n");
                fs::remove_file(e.paths.mac.join("a.txt")).unwrap();
            }
        };
        let bk = e.paths.drive_root.join(".penapp/conflictos/t");
        let r = give_back(&e.paths, &base, &Excludes::default(), ConflictPolicy::Stop, &bk, &cb, &Cancel::default());
        assert!(matches!(&r, Err(EngineError::VerifyFailed(d)) if d == &vec!["a.txt".to_string(), "d/nuevo.txt".to_string()]), "{r:?}");
        assert!(e.paths.mac.join("d/nuevo.txt").exists() && e.paths.mac.join("node_modules/y.js").exists());
    }

    #[test]
    fn failed_release_with_recreated_mac_restores_full_copy_and_keeps_both() {
        let (e, _base) = lent(&[("a.txt", "a")]);
        let moved = e.paths.mac_root.join(".penapp/trash/x");
        fs::create_dir_all(moved.parent().unwrap()).unwrap();
        fs::rename(&e.paths.mac, &moved).unwrap();
        write(&e.paths.mac, "target/debug/out", "recreado");
        let err = failed_release(&e.paths, &moved, vec!["a.txt".into()]);
        let EngineError::VerifyFailed(d) = err else { panic!("{err:?}") };
        assert_eq!(fs::read_to_string(e.paths.mac.join("a.txt")).unwrap(), "a");
        assert!(!moved.exists());
        let rescued: Vec<_> = fs::read_dir(e.paths.mac_root.join(".penapp/rescate")).unwrap().map(|x| x.unwrap().path()).collect();
        assert_eq!(rescued.len(), 1);
        assert_eq!(fs::read_to_string(rescued[0].join("target/debug/out")).unwrap(), "recreado");
        // por nombre: en Windows `join(".penapp/rescate")` mezcla separadores con los del mensaje
        let name = rescued[0].file_name().unwrap().to_str().unwrap();
        assert!(d.iter().any(|x| x.contains(name)), "{d:?}");
    }

    /// Repo con `target/keep.txt` versionado (viaja aunque `target` esté en la lista), ya traído.
    fn lent_with_tracked_target() -> (Env, Snapshot) {
        let e = env("p", "r");
        write(&e.paths.drive, "src.txt", "x");
        write(&e.paths.drive, "target/keep.txt", "v1");
        init_repo(&e.paths.drive);
        let out = bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default()).unwrap();
        assert!(out.snapshot.contains_key("target/keep.txt"));
        (e, out.snapshot)
    }

    #[test]
    fn return_refuses_when_git_fails_on_a_folder_that_traveled() {
        let (e, base) = lent_with_tracked_target();
        write(&e.paths.mac, "target/keep.txt", "v2 editado en la Mac");
        let drive_index = fs::read(e.paths.drive.join(".git/index")).unwrap();
        fs::write(e.paths.mac.join(".git/index"), "basura").unwrap(); // git falla solo en la Mac
        let r = run(&e, &base, ConflictPolicy::Stop);
        assert!(matches!(&r, Err(EngineError::Git(m)) if m.contains("target")), "{r:?}");
        assert_eq!(fs::read_to_string(e.paths.mac.join("target/keep.txt")).unwrap(), "v2 editado en la Mac");
        assert_eq!(fs::read_to_string(e.paths.drive.join("target/keep.txt")).unwrap(), "v1");
        assert_eq!(fs::read(e.paths.drive.join(".git/index")).unwrap(), drive_index);
    }

    #[test]
    fn return_refuses_release_when_git_fails_during_verification() {
        let (e, base) = lent_with_tracked_target();
        write(&e.paths.mac, "src.txt", "editado");
        let done = AtomicBool::new(false);
        let cb = |p: &crate::engine::progress::Progress| {
            if p.phase == Phase::Verifying && !done.swap(true, Ordering::SeqCst) {
                write(&e.paths.mac, "target/keep.txt", "v3 en la ventana");
                // git deja de andar en los dos lados con el mismo índice: el recorrido no ve `target`
                let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
                for side in [&e.paths.mac, &e.paths.drive] {
                    let idx = side.join(".git/index");
                    fs::write(&idx, "basura").unwrap();
                    fs::File::options().write(true).open(&idx).unwrap().set_times(fs::FileTimes::new().set_modified(t)).unwrap();
                }
            }
        };
        let bk = e.paths.drive_root.join(".penapp/conflictos/t");
        let r = give_back(&e.paths, &base, &Excludes::default(), ConflictPolicy::Stop, &bk, &cb, &Cancel::default());
        assert!(matches!(&r, Err(EngineError::Git(m)) if m.contains("target")), "{r:?}");
        assert_eq!(fs::read_to_string(e.paths.mac.join("target/keep.txt")).unwrap(), "v3 en la ventana");
    }

    #[cfg(unix)]
    #[test]
    fn failed_rollback_moves_full_copy_to_rescue_not_trash() {
        let (e, _base) = lent(&[("a.txt", "a")]);
        let moved = e.paths.mac_root.join(".penapp/trash/x");
        fs::create_dir_all(moved.parent().unwrap()).unwrap();
        fs::rename(&e.paths.mac, &moved).unwrap();
        let parent = e.paths.mac.parent().unwrap().to_path_buf();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap(); // no se puede volver a M
        let err = failed_release(&e.paths, &moved, vec!["a.txt".into()]);
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
        let EngineError::VerifyFailed(d) = err else { panic!("{err:?}") };
        assert!(!moved.exists());
        let rescued: Vec<_> = fs::read_dir(e.paths.mac_root.join(".penapp/rescate")).unwrap().map(|x| x.unwrap().path()).collect();
        assert_eq!(rescued.len(), 1);
        assert_eq!(fs::read_to_string(rescued[0].join("a.txt")).unwrap(), "a");
        assert!(d[0].contains(&rescued[0].display().to_string()), "{d:?}");
    }

    #[test]
    fn bring_then_return_with_worktree_has_no_conflicts() {
        let e = env("p", "r");
        repo_with_worktree(&e.paths.drive);
        write(&e.paths.drive, ".worktrees/wt/notas.txt", "n");
        let out = bring(&e.paths, &Excludes::default(), &noop_progress(), &Cancel::default()).unwrap();
        write(&e.paths.mac, ".worktrees/wt/notas.txt", "editado en la Mac");
        let r = run(&e, &out.snapshot, ConflictPolicy::Stop).unwrap();
        assert!(matches!(&r, ReturnOutcome::Done { warnings } if warnings.is_empty()), "{r:?}");
        let wt = e.paths.drive.join(".worktrees/wt");
        assert!(git_out(&wt, &["status", "--porcelain"]).contains("notas.txt"));
        let common = git_out(&wt, &["rev-parse", "--path-format=absolute", "--git-common-dir"]);
        assert_eq!(dunce::canonicalize(common).unwrap(), dunce::canonicalize(e.paths.drive.join(".git")).unwrap());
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
        assert_eq!(dunce::canonicalize(common).unwrap(), dunce::canonicalize(e.paths.drive.join(".git")).unwrap());
    }
}
