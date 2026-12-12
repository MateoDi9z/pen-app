use super::paths::RepoPaths;
use super::progress::Progress;
use std::{fs, path::Path, process::Command};
use tempfile::TempDir;

pub fn write(root: &Path, rel: &str, content: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

pub fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        // sin mantenimiento automático: un git nuevo lo lanza en segundo plano tras cada commit y
        // crea y borra archivos en `.git` mientras el test copia el repo
        .args(["-c", "commit.gpgsign=false", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "maintenance.auto=false", "-c", "gc.auto=0"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

pub fn init_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
}

pub fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Repo con un worktree real en `.worktrees/wt`.
pub fn repo_with_worktree(repo: &Path) {
    write(repo, ".gitignore", ".worktrees/\n");
    init_repo(repo);
    git(repo, &["worktree", "add", "-q", ".worktrees/wt", "-b", "wt"]);
}

pub struct Env {
    pub _tmp: TempDir,
    pub paths: RepoPaths,
}

pub fn env(project: &str, repo: &str) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    // /var -> /private/var en macOS: canonicalizar para que las comparaciones sean consistentes.
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (mac, drive) = (root.join("mac"), root.join("drive"));
    fs::create_dir_all(&mac).unwrap();
    fs::create_dir_all(&drive).unwrap();
    let paths = RepoPaths::new(&mac, &drive, project, repo).unwrap();
    Env { _tmp: tmp, paths }
}

pub fn noop_progress() -> impl Fn(&Progress) + Sync {
    |_| {}
}
