use super::error::{EngineError, IoCtx, Result};
use super::snapshot::{Kind, Snapshot};
use std::{collections::HashSet, fs, path::{Path, PathBuf}, process::Command};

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

fn git_failed(out: &std::process::Output) -> EngineError {
    EngineError::Git(String::from_utf8_lossy(&out.stderr).trim().to_string())
}

/// `git worktree repair` sobre los worktrees dados (rutas relativas a `repo`).
pub fn repair_worktrees(repo: &Path, worktrees: &[String]) -> Result<()> {
    if worktrees.is_empty() || !repo.join(".git").is_dir() {
        return Ok(());
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "repair"])
        .args(worktrees.iter().map(|w| repo.join(w)))
        .output()
        .at(repo)?;
    if out.status.success() { Ok(()) } else { Err(git_failed(&out)) }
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
    use crate::engine::testutil::{git, repo_with_worktree, write};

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

    #[test]
    fn outside_worktrees_lists_only_external_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let repo = root.join("repo");
        repo_with_worktree(&repo);
        git(&repo, &["worktree", "add", "-q", root.join("fuera").to_str().unwrap(), "-b", "ext"]);
        assert_eq!(outside_worktrees(&repo).unwrap(), vec![root.join("fuera")]);
    }
}
