use super::error::{EngineError, IoCtx, Result};
use super::fsutil::write_atomic;
use super::paths::{check_rel, guard};
use super::snapshot::{Kind, Snapshot};
use std::{collections::HashSet, fs, path::{Path, PathBuf}, process::Command};

/// Solo el checkout exacto: no seguir la búsqueda de Git hacia un repo padre.
pub fn branch<'a>(repo: &Path, shell_path: impl FnOnce() -> &'a str) -> Result<Option<String>> {
    let metadata = fs::metadata(repo).at(repo)?;
    if !metadata.is_dir() {
        return Err(EngineError::Invalid(format!("No es una carpeta: {}", repo.display())));
    }
    match fs::symlink_metadata(repo.join(".git")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::metadata(repo).at(repo)?;
            return Ok(None);
        }
        Err(e) => return Err(e).at(&repo.join(".git")),
        Ok(_) => {}
    }
    let shell_path = shell_path();
    let run = |args: &[&str]| Command::new("git").arg("-C").arg(repo).args(args)
        .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env_remove("GIT_INDEX_FILE")
        .env("PATH", shell_path)
        .env("GIT_TERMINAL_PROMPT", "0").output().at(repo);
    let symbolic = run(&["symbolic-ref", "--quiet", "HEAD"])?;
    if symbolic.status.success() {
        let name = String::from_utf8_lossy(&symbolic.stdout);
        return name.trim().strip_prefix("refs/heads/").map(|s| Some(s.to_string()))
            .ok_or_else(|| EngineError::Git("HEAD no apunta a una rama.".into()));
    }
    let detached = run(&["rev-parse", "--short", "HEAD"])?;
    if !detached.status.success() {
        return Err(git_failed(&detached));
    }
    Ok(Some(String::from_utf8_lossy(&detached.stdout).trim().to_string()))
}

/// Devuelve los `rel_dirs` que tienen algo versionado (un solo `git ls-files`).
pub fn tracked_under(git_root: &Path, rel_dirs: &[String]) -> Result<HashSet<String>> {
    if rel_dirs.is_empty() {
        return Ok(HashSet::new());
    }
    let out = Command::new("git")
        .arg("--literal-pathspecs")
        .arg("-C")
        .arg(git_root)
        .args(["ls-files", "-z", "--"])
        .args(rel_dirs)
        .output()
        .at(git_root)?;
    if !out.status.success() {
        return Err(EngineError::Git(String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    let listed = String::from_utf8_lossy(&out.stdout);
    Ok(rel_dirs
        .iter()
        .filter(|d| listed.split('\0').any(|p| p == d.as_str() || p.strip_prefix(d.as_str()).is_some_and(|r| r.starts_with('/'))))
        .cloned()
        .collect())
}

/// Directorios de worktrees enlazados (`<x>` cuando `<x>/.git` es un archivo `gitdir: …/.git/worktrees/…`).
/// Los submódulos (`gitdir: …/.git/modules/…`) no cuentan.
pub fn linked_worktrees(repo: &Path, snap: &Snapshot) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for (key, kind) in snap {
        let Some(dir) = key.strip_suffix("/.git") else { continue };
        if !matches!(kind, Kind::File { .. }) {
            continue;
        }
        let path = repo.join(key);
        let text = fs::read_to_string(&path).at(&path)?;
        let linked = text
            .lines()
            .find_map(|l| l.strip_prefix("gitdir:"))
            .is_some_and(|v| v.contains("/.git/worktrees/"));
        if linked {
            out.push(dir.to_string());
        }
    }
    out.sort();
    Ok(out)
}

#[derive(Debug, serde::Serialize)]
pub struct Worktree {
    pub path: String,
    pub branch: Option<String>,
    /// La carpeta ya no existe: solo queda el registro en `.git/worktrees`.
    pub missing: bool,
}

/// Cuántos worktrees tiene registrados `repo` (sin correr git: para la vista).
pub fn worktree_count(repo: &Path) -> usize {
    fs::read_dir(repo.join(".git/worktrees")).map_or(0, |d| d.count())
}

/// Worktrees registrados de `repo`, sin el principal.
pub fn worktrees(repo: &Path) -> Result<Vec<Worktree>> {
    let out = Command::new("git").arg("-C").arg(repo).args(["worktree", "list", "--porcelain", "-z"]).output().at(repo)?;
    if !out.status.success() {
        return Err(git_failed(&out));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.split("\0\0").skip(1).filter_map(|rec| {
        let path = rec.split('\0').find_map(|f| f.strip_prefix("worktree "))?;
        let branch = rec.split('\0').find_map(|f| f.strip_prefix("branch ")).map(|b| b.trim_start_matches("refs/heads/").to_string());
        Some(Worktree { missing: fs::symlink_metadata(path).is_err(), path: path.to_string(), branch })
    }).collect())
}

/// Borra el worktree `path` de `repo`, con sus cambios sin commitear. Si la carpeta existe tiene
/// que estar dentro de `root`; si ya no existe, solo se borra el registro.
pub fn remove_worktree(repo: &Path, root: &Path, path: &str) -> Result<()> {
    let wt = worktrees(repo)?.into_iter().find(|w| w.path == path)
        .ok_or_else(|| EngineError::Invalid(format!("{path} no es un worktree de {}.", repo.display())))?;
    if !wt.missing {
        guard(Path::new(path), root)?;
    }
    let out = Command::new("git").arg("-C").arg(repo).args(["worktree", "remove", "--force", path]).output().at(repo)?;
    if !out.status.success() {
        return Err(git_failed(&out));
    }
    Ok(())
}

fn git_failed(out: &std::process::Output) -> EngineError {
    EngineError::Git(String::from_utf8_lossy(&out.stderr).trim().to_string())
}

/// Reescribe los dos enlaces de cada worktree (rutas relativas a `repo`, dentro del repo) para que
/// apunten a `repo`. No usa `git worktree repair`: ese también reescribe worktrees de afuera del repo.
/// Sigue con los demás si uno falla y al final devuelve todos los errores juntos (`<wt>: <motivo>`).
pub fn repair_worktrees(repo: &Path, worktrees: &[String]) -> Result<()> {
    repair_worktrees_with(repo, worktrees, &|| Ok(()))
}

/// Como `repair_worktrees`, pero `check` corre antes de cada escritura (ej. que el volumen siga montado).
pub fn repair_worktrees_with(repo: &Path, worktrees: &[String], check: &dyn Fn() -> Result<()>) -> Result<()> {
    if worktrees.is_empty() || !repo.join(".git").is_dir() {
        return Ok(());
    }
    let errs: Vec<String> =
        worktrees.iter().filter_map(|wt| repair_one(repo, wt, check).err().map(|e| format!("{wt}: {e}"))).collect();
    if errs.is_empty() { Ok(()) } else { Err(EngineError::Invalid(errs.join("; "))) }
}

/// Aviso cuando no se pudo reescribir algún enlace. No sugiere `git worktree repair`: corrido en
/// una copia, re-enlaza también los worktrees de afuera del repo.
pub fn relink_warning(repo: &Path, err: &EngineError, fix: &str) -> String {
    format!("No pude arreglar el enlace de estos worktrees de {}: {err}. No los uses así: {fix}.", repo.display())
}

fn repair_one(repo: &Path, wt: &str, check: &dyn Fn() -> Result<()>) -> Result<()> {
    check_rel(wt)?;
    let link = repo.join(wt).join(".git");
    guard(&link, repo)?;
    let text = fs::read_to_string(&link).at(&link)?;
    let gitdir = text.lines().find_map(|l| l.strip_prefix("gitdir:")).map(str::trim).unwrap_or_default();
    if !gitdir.starts_with('/') {
        return Ok(()); // relativo: sobrevive a la movida
    }
    let id = Path::new(gitdir).file_name().ok_or_else(|| EngineError::Invalid(format!("enlace raro: {gitdir}")))?;
    let admin = repo.join(".git/worktrees").join(id);
    let back = admin.join("gitdir");
    guard(&back, repo)?;
    if !admin.is_dir() {
        return Err(EngineError::Invalid(format!("no existe {}", admin.display())));
    }
    // El registro tiene que ser de este worktree (no de otro con el mismo nombre, ej. de un repo anidado).
    match fs::read_to_string(&back) {
        Ok(old) if !old.trim_end().ends_with(&format!("/{wt}/.git")) => {
            return Err(EngineError::Invalid(format!("{} es de otro worktree: {}", admin.display(), old.trim_end())));
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).at(&back),
        _ => {}
    }
    check()?;
    write_atomic(&link, format!("gitdir: {}\n", admin.display()).as_bytes())?;
    check()?;
    write_atomic(&back, format!("{}\n", link.display()).as_bytes())
}

/// Worktrees registrados que viven fuera del repo (no se mueven con él).
pub fn outside_worktrees(repo: &Path) -> Result<Vec<PathBuf>> {
    if !repo.join(".git").is_dir() {
        return Ok(vec![]);
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "list", "--porcelain"])
        .output()
        .at(repo)?;
    if !out.status.success() {
        return Err(git_failed(&out));
    }
    let real = fs::canonicalize(repo).at(repo)?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .map(PathBuf::from)
        .filter(|p| !p.starts_with(&real))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::testutil::{git, git_out, repo_with_worktree, write};

    #[test]
    fn branch_identifies_exact_checkout_and_handles_detached_and_errors() {
        let shell_path = std::env::var("PATH").unwrap();
        let branch = |path: &Path| super::branch(path, || &shell_path);
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "inicial"]);
        assert_eq!(branch(&root).unwrap().as_deref(), Some("inicial"));
        git(&root, &["checkout", "-q", "-b", "feature/anidada"]);
        assert_eq!(branch(&root).unwrap().as_deref(), Some("feature/anidada"));
        let child = root.join("child");
        fs::create_dir(&child).unwrap();
        assert_eq!(branch(&child).unwrap(), None);
        assert!(branch(&root.join("ausente")).is_err());
        write(&root, "a", "a");
        git(&root, &["add", "a"]);
        git(&root, &["-c", "user.name=T", "-c", "user.email=t@t", "commit", "-qm", "inicial"]);
        git(&root, &["checkout", "-q", "--detach"]);
        assert_eq!(branch(&root).unwrap(), Some(git_out(&root, &["rev-parse", "--short", "HEAD"])));
        fs::write(root.join(".git/HEAD"), "inválido\n").unwrap();
        assert!(branch(&root).is_err());
    }

    #[test]
    fn branch_reads_each_copy_and_linked_worktree_independently() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        let b = t.path().join("b");
        repo_with_worktree(&a);
        fs::create_dir_all(&b).unwrap();
        git(&b, &["init", "-q", "-b", "otra"]);
        let path = std::env::var("PATH").unwrap();
        assert_eq!(branch(&b, || &path).unwrap().as_deref(), Some("otra"));
        assert_eq!(branch(&a.join(".worktrees/wt"), || &path).unwrap().as_deref(), Some("wt"));
        assert!(branch(&b, || "/no-existe").is_err());
    }

    #[test]
    fn branch_name_is_not_disambiguated_against_a_tag() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path();
        git(repo, &["init", "-q", "-b", "same"]);
        write(repo, "a", "a");
        git(repo, &["add", "a"]);
        git(repo, &["-c", "user.name=T", "-c", "user.email=t@t", "commit", "-qm", "inicial"]);
        git(repo, &["tag", "same"]);
        let path = std::env::var("PATH").unwrap();
        assert_eq!(branch(repo, || &path).unwrap().as_deref(), Some("same"));
    }

    #[test]
    fn branch_does_not_resolve_path_without_a_checkout() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(branch(t.path(), || panic!("PATH innecesario")).unwrap(), None);
    }

    #[test]
    fn linked_worktrees_ignores_submodules() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(root, ".worktrees/wt/.git", "gitdir: /x/.git/worktrees/wt\n");
        write(root, "libs/sub/.git", "gitdir: ../../.git/modules/sub\n");
        let file = Kind::File { size: 1, mtime_s: 0, mtime_ns: 0, mode: 0o644 };
        let snap: Snapshot = [
            (".git".to_string(), Kind::Dir),
            (".worktrees/wt/.git".to_string(), file.clone()),
            ("libs/sub/.git".to_string(), file),
        ]
        .into();
        assert_eq!(linked_worktrees(root, &snap).unwrap(), vec![".worktrees/wt"]);
    }

    #[test]
    fn repair_is_noop_without_worktrees_or_git_dir() {
        let tmp = tempfile::tempdir().unwrap();
        repair_worktrees(tmp.path(), &[]).unwrap();
        repair_worktrees(tmp.path(), &["a".to_string()]).unwrap();
    }

    fn common_dir(wt: &Path) -> PathBuf {
        let out = git_out(wt, &["rev-parse", "--path-format=absolute", "--git-common-dir"]);
        fs::canonicalize(out).unwrap()
    }

    #[test]
    fn repair_does_not_touch_external_worktrees() {
        let (t, ext) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, ext) = (fs::canonicalize(t.path()).unwrap(), fs::canonicalize(ext.path()).unwrap().join("ext"));
        let a = root.join("a");
        repo_with_worktree(&a);
        git(&a, &["worktree", "add", "-q", ext.to_str().unwrap(), "-b", "ext"]);
        let before = fs::read_to_string(ext.join(".git")).unwrap();
        let b = root.join("b");
        assert!(Command::new("cp").arg("-Rp").arg(&a).arg(&b).status().unwrap().success());
        let snap = crate::engine::walk(&b, &Default::default(), &Default::default()).unwrap().snapshot;
        let wts = linked_worktrees(&b, &snap).unwrap();
        assert_eq!(wts, vec![".worktrees/wt"]);
        repair_worktrees(&b, &wts).unwrap();
        assert_eq!(fs::read_to_string(ext.join(".git")).unwrap(), before, "tocó un worktree de afuera");
        assert_eq!(common_dir(&b.join(".worktrees/wt")), b.join(".git"));
        assert_eq!(common_dir(&a.join(".worktrees/wt")), a.join(".git"));
    }

    #[test]
    fn repair_fixes_worktree_whose_gitdir_points_to_dead_path() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = fs::canonicalize(tmp.path()).unwrap().join("repo");
        repo_with_worktree(&repo);
        write(&repo, ".worktrees/wt/.git", "gitdir: /no/existe/.git/worktrees/wt\n");
        repair_worktrees(&repo, &[".worktrees/wt".to_string()]).unwrap();
        assert_eq!(common_dir(&repo.join(".worktrees/wt")), repo.join(".git"));
        let back = fs::read_to_string(repo.join(".git/worktrees/wt/gitdir")).unwrap();
        assert_eq!(back, format!("{}\n", repo.join(".worktrees/wt/.git").display()));
    }

    #[test]
    fn repair_reports_worktree_without_admin_dir_and_fixes_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = fs::canonicalize(tmp.path()).unwrap().join("repo");
        repo_with_worktree(&repo);
        write(&repo, ".worktrees/otro/.git", "gitdir: /x/.git/worktrees/otro\n");
        write(&repo, ".worktrees/wt/.git", "gitdir: /no/existe/.git/worktrees/wt\n");
        let r = repair_worktrees(&repo, &[".worktrees/otro".to_string(), ".worktrees/wt".to_string()]);
        assert!(matches!(&r, Err(EngineError::Invalid(m)) if m.contains(".worktrees/otro")), "{r:?}");
        assert_eq!(fs::read_to_string(repo.join(".worktrees/otro/.git")).unwrap(), "gitdir: /x/.git/worktrees/otro\n");
        assert_eq!(common_dir(&repo.join(".worktrees/wt")), repo.join(".git"));
    }

    #[test]
    fn repair_writes_nothing_when_the_check_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = fs::canonicalize(tmp.path()).unwrap().join("repo");
        repo_with_worktree(&repo);
        let broken = "gitdir: /no/existe/.git/worktrees/wt\n";
        write(&repo, ".worktrees/wt/.git", broken);
        let gone = || Err(EngineError::Invalid("El pendrive ya no está montado.".into()));
        let r = repair_worktrees_with(&repo, &[".worktrees/wt".to_string()], &gone);
        assert!(matches!(&r, Err(EngineError::Invalid(m)) if m.contains("montado")), "{r:?}");
        assert_eq!(fs::read_to_string(repo.join(".worktrees/wt/.git")).unwrap(), broken);
        repair_worktrees(&repo, &[".worktrees/wt".to_string()]).unwrap();
        assert_eq!(common_dir(&repo.join(".worktrees/wt")), repo.join(".git"));
    }

    #[test]
    fn outside_worktrees_lists_only_external_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let repo = root.join("repo");
        repo_with_worktree(&repo);
        git(&repo, &["worktree", "add", "-q", root.join("fuera").to_str().unwrap(), "-b", "ext"]);
        assert_eq!(outside_worktrees(&repo).unwrap(), vec![root.join("fuera")]);
    }

    #[test]
    fn lists_and_removes_worktrees_only_inside_root() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let repo = root.join("drive/repo");
        repo_with_worktree(&repo);
        let gone = root.join("drive/borrado");
        let outside = root.join("fuera");
        git(&repo, &["worktree", "add", "-q", gone.to_str().unwrap(), "-b", "borrado"]);
        git(&repo, &["worktree", "add", "-q", outside.to_str().unwrap(), "-b", "fuera"]);
        fs::remove_dir_all(&gone).unwrap();
        let inside = repo.join(".worktrees/wt");
        write(&inside, "sin-commitear", "x");
        let list = worktrees(&repo).unwrap();
        assert_eq!(worktree_count(&repo), 3);
        assert_eq!(list.iter().map(|w| (w.path.as_str(), w.branch.as_deref(), w.missing)).collect::<Vec<_>>(), vec![
            (gone.to_str().unwrap(), Some("borrado"), true),
            (inside.to_str().unwrap(), Some("wt"), false),
            (outside.to_str().unwrap(), Some("fuera"), false),
        ]);
        let drive = root.join("drive");
        assert!(remove_worktree(&repo, &drive, outside.to_str().unwrap()).is_err());
        assert!(outside.join(".git").is_file());
        assert!(remove_worktree(&repo, &drive, "/no/es/worktree").is_err());
        remove_worktree(&repo, &drive, gone.to_str().unwrap()).unwrap();
        remove_worktree(&repo, &drive, inside.to_str().unwrap()).unwrap();
        assert!(!inside.exists());
        assert_eq!(worktree_count(&repo), 1);
    }
}
