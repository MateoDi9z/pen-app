use super::error::{EngineError, IoCtx, Result};
use std::{collections::HashSet, path::Path, process::Command};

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
