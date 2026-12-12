use super::error::{IoCtx, Result};
use super::git::tracked_under;
use super::progress::Cancel;
use super::snapshot::{Snapshot, kind_of};
use super::{paths, platform};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub const TMP_SUFFIX: &str = ".penapp-tmp";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Excludes {
    pub dirs: Vec<String>,
    pub files: Vec<String>,
}

impl Default for Excludes {
    fn default() -> Self {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect();
        Excludes {
            dirs: s(&[
                "node_modules", "target", ".venv", "venv", "__pycache__", ".pytest_cache",
                ".mypy_cache", ".next", ".nuxt", ".svelte-kit", ".turbo", ".parcel-cache", ".vite",
            ]),
            files: s(&[".DS_Store"]),
        }
    }
}

#[derive(Debug, Default)]
pub struct WalkOutput {
    pub snapshot: Snapshot,
    pub regen_dirs: Vec<String>,
    /// Candidatas donde `git ls-files` falló: no se copian ni se comparan, y nunca se borran.
    pub unverified_dirs: Vec<String>,
    pub stale_tmp: Vec<String>,
}

struct State<'a> {
    root: &'a Path,
    ex: &'a Excludes,
    cancel: &'a Cancel,
    out: WalkOutput,
    candidates: Vec<String>,
}

fn join(rel: &str, name: &str) -> String {
    if rel.is_empty() { name.to_string() } else { format!("{rel}/{name}") }
}

impl State<'_> {
    fn visit(&mut self, rel: &str) -> Result<()> {
        self.cancel.check()?;
        let dir = if rel.is_empty() { self.root.to_path_buf() } else { self.root.join(rel) };
        paths::real_ancestors(&dir)?;
        for entry in fs::read_dir(&dir).at(&dir)? {
            let entry = entry.at(&dir)?;
            let path = entry.path();
            let md = entry.metadata().at(&path)?;
            let name = entry.file_name().into_string()
                .map_err(|_| super::EngineError::Guard(format!("ruta no UTF-8: {}", path.display())))?;
            let key = join(rel, &name);
            paths::check_key(&key)?;
            if platform::real_directory(&md) {
                if self.ex.dirs.contains(&name) {
                    self.candidates.push(key);
                } else {
                    self.out.snapshot.insert(key.clone(), kind_of(&path)?);
                    self.visit(&key)?;
                }
            } else if platform::special(&md) {
                continue;
            } else if name.ends_with(TMP_SUFFIX) {
                self.out.stale_tmp.push(key);
            } else if !self.ex.files.contains(&name) {
                self.out.snapshot.insert(key, kind_of(&path)?);
            }
        }
        Ok(())
    }

    /// Ancestro más cercano (hasta la raíz) con entrada `.git`, como ruta relativa a `root`.
    fn git_root_of(&self, cand: &str) -> Option<String> {
        let mut cur = cand.rsplit_once('/').map_or("", |(p, _)| p);
        loop {
            let abs: PathBuf = if cur.is_empty() { self.root.join(".git") } else { self.root.join(cur).join(".git") };
            if fs::symlink_metadata(abs).is_ok() {
                return Some(cur.to_string());
            }
            if cur.is_empty() {
                return None;
            }
            cur = cur.rsplit_once('/').map_or("", |(p, _)| p);
        }
    }

    fn resolve_candidates(&mut self) -> Result<()> {
        while !self.candidates.is_empty() {
            self.cancel.check()?;
            let mut groups: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();
            for c in std::mem::take(&mut self.candidates) {
                groups.entry(self.git_root_of(&c)).or_default().push(c);
            }
            for (git_root, cands) in groups {
                let Some(gr) = git_root else {
                    self.out.regen_dirs.extend(cands);
                    continue;
                };
                let rels: Vec<String> = cands
                    .iter()
                    .map(|c| if gr.is_empty() { c.clone() } else { c[gr.len() + 1..].to_string() })
                    .collect();
                let abs_root = if gr.is_empty() { self.root.to_path_buf() } else { self.root.join(&gr) };
                // Sin git no se sabe si hay algo versionado adentro: se excluyen pero nunca se borran.
                let Ok(tracked) = tracked_under(&abs_root, &rels) else {
                    self.out.unverified_dirs.extend(cands);
                    continue;
                };
                for (c, r) in cands.into_iter().zip(&rels) {
                    if tracked.contains(r) {
                        self.out.snapshot.insert(c.clone(), kind_of(&self.root.join(&c))?);
                        self.visit(&c)?;
                    } else {
                        self.out.regen_dirs.push(c);
                    }
                }
            }
        }
        Ok(())
    }
}

pub fn walk(root: &Path, ex: &Excludes, cancel: &Cancel) -> Result<WalkOutput> {
    platform::open_dir(root).at(root)?;
    platform::check_access(root)?;
    let mut st = State { root, ex, cancel, out: WalkOutput::default(), candidates: vec![] };
    st.visit("")?;
    st.resolve_candidates()?;
    let mut out = st.out;
    out.regen_dirs.sort();
    out.unverified_dirs.sort();
    out.stale_tmp.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::testutil::{git, init_repo, write};
    #[cfg(unix)]
    use super::super::Kind;
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let p = dunce::canonicalize(t.path()).unwrap();
        (t, p)
    }
    fn run(root: &Path) -> WalkOutput {
        walk(root, &Excludes::default(), &Cancel::default()).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn walk_records_kinds_sizes_and_modes() {
        let (_t, root) = tmp();
        write(&root, "a.txt", "hola");
        fs::create_dir(root.join("sub")).unwrap();
        symlink("a.txt", root.join("ln")).unwrap();
        write(&root, "run.sh", "#!/bin/sh");
        fs::set_permissions(root.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        let o = run(&root);
        assert!(matches!(o.snapshot["a.txt"], Kind::File { size: 4, .. }));
        assert_eq!(o.snapshot["sub"], Kind::Dir);
        assert_eq!(o.snapshot["ln"], Kind::Symlink { target: "a.txt".into() });
        assert!(matches!(o.snapshot["run.sh"], Kind::File { mode: 0o755, .. }));
    }

    #[test]
    fn walk_skips_untracked_regen_dirs_and_reports_them() {
        let (_t, root) = tmp();
        write(&root, "src.txt", "x");
        init_repo(&root);
        write(&root, "node_modules/x.js", "1");
        write(&root, "target/debug/a", "1");
        let o = run(&root);
        assert!(!o.snapshot.keys().any(|k| k.starts_with("node_modules") || k.starts_with("target")));
        assert_eq!(o.regen_dirs, vec!["node_modules", "target"]);
    }

    #[test]
    fn walk_keeps_regen_dir_with_tracked_files() {
        let (_t, root) = tmp();
        init_repo(&root);
        write(&root, "node_modules/keep.js", "1");
        git(&root, &["add", "-f", "node_modules/keep.js"]);
        git(&root, &["commit", "-q", "-m", "keep"]);
        let o = run(&root);
        assert!(o.snapshot.contains_key("node_modules/keep.js"));
        assert!(o.regen_dirs.is_empty());
    }

    #[test]
    fn walk_evaluates_nested_candidates_inside_tracked_one() {
        let (_t, root) = tmp();
        init_repo(&root);
        write(&root, "node_modules/keep.js", "1");
        git(&root, &["add", "-f", "node_modules/keep.js"]);
        git(&root, &["commit", "-q", "-m", "keep"]);
        write(&root, "node_modules/a/node_modules/y.js", "1");
        let o = run(&root);
        assert_eq!(o.regen_dirs, vec!["node_modules/a/node_modules"]);
        assert!(o.snapshot.contains_key("node_modules/a"));
    }

    #[test]
    fn walk_keeps_env_ignored_and_untracked_files() {
        let (_t, root) = tmp();
        write(&root, ".gitignore", ".env\ndist/\n");
        init_repo(&root);
        write(&root, ".env", "S=1");
        write(&root, "dist/out.js", "1");
        write(&root, "notas.txt", "n");
        let o = run(&root);
        for k in [".env", "dist/out.js", "notas.txt", ".gitignore"] {
            assert!(o.snapshot.contains_key(k), "{k}");
        }
    }

    #[test]
    fn walk_ignores_ds_store_and_reports_stale_tmp() {
        let (_t, root) = tmp();
        write(&root, ".DS_Store", "x");
        write(&root, "sub/.a.txt.penapp-tmp", "x");
        write(&root, "sub/a.txt", "x");
        let o = run(&root);
        assert!(!o.snapshot.contains_key(".DS_Store"));
        assert!(!o.snapshot.contains_key("sub/.a.txt.penapp-tmp"));
        assert_eq!(o.stale_tmp, vec!["sub/.a.txt.penapp-tmp"]);
    }

    #[test]
    fn walk_excludes_regen_dirs_inside_worktrees() {
        let (_t, root) = tmp();
        write(&root, ".gitignore", ".worktrees/\n");
        init_repo(&root);
        git(&root, &["worktree", "add", ".worktrees/wt", "-b", "wt"]);
        write(&root, ".worktrees/wt/node_modules/x", "1");
        let o = run(&root);
        assert!(o.snapshot.contains_key(".worktrees/wt/.git"));
        assert!(o.regen_dirs.contains(&".worktrees/wt/node_modules".to_string()));
    }

    #[test]
    fn walk_survives_worktree_with_dead_gitdir() {
        let (_t, root) = tmp();
        crate::engine::testutil::repo_with_worktree(&root);
        write(&root, ".worktrees/wt/node_modules/x", "1");
        write(&root, ".worktrees/wt/.git", "gitdir: /no/existe/.git/worktrees/wt\n");
        write(&root, "node_modules/y", "1");
        let o = run(&root);
        assert_eq!(o.unverified_dirs, vec![".worktrees/wt/node_modules"]);
        assert_eq!(o.regen_dirs, vec!["node_modules"]);
        assert!(!o.snapshot.keys().any(|k| k.contains("node_modules")));
        assert!(o.snapshot.contains_key(".worktrees/wt/.git"));
    }

    #[test]
    fn walk_without_git_excludes_by_name() {
        let (_t, root) = tmp();
        write(&root, "node_modules/x.js", "1");
        write(&root, "a.txt", "1");
        assert_eq!(run(&root).regen_dirs, vec!["node_modules"]);
    }

    #[cfg(unix)]
    #[test]
    fn walk_skips_sockets() {
        let t = tempfile::Builder::new().prefix("s").tempdir_in("/tmp").unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let _l = std::os::unix::net::UnixListener::bind(root.join("sock")).unwrap();
        write(&root, "a.txt", "1");
        let o = run(&root);
        assert!(!o.snapshot.contains_key("sock"));
        assert!(o.snapshot.contains_key("a.txt"));
    }

    #[test]
    fn walk_fails_on_missing_root_and_honors_cancel() {
        let (_t, root) = tmp();
        assert!(walk(&root.join("nope"), &Excludes::default(), &Cancel::default()).is_err());
        let c = Cancel::default();
        c.cancel();
        assert!(matches!(walk(&root, &Excludes::default(), &c), Err(crate::engine::EngineError::Cancelled)));
    }
}
