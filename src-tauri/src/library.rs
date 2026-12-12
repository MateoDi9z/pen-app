//! Escaneo de repos dentro de un proyecto y sugerencia de pasos de preparación.
//! Solo lee: nada se ejecuta acá.

use crate::config::Step;
use crate::engine::{Excludes, platform::real_directory};
use std::path::Path;

const MAX_REPO_DEPTH: usize = 4;
const MAX_LOCK_DEPTH: usize = 3;

/// Subcarpetas reales (nunca symlinks) de `dir`; las ilegibles se saltan en silencio.
fn subdirs(dir: &Path) -> Vec<(String, std::path::PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter(|e| e.metadata().is_ok_and(|m| real_directory(&m)))
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
        .collect()
}

fn has_git(dir: &Path) -> bool {
    dir.join(".git").symlink_metadata().is_ok()
}

/// Repos (carpetas con entrada `.git`) dentro de `root`, como rutas relativas con `/`.
pub fn scan_repos(root: &Path, ex: &Excludes) -> Vec<String> {
    if has_git(root) {
        return vec![".".into()];
    }
    let mut out = Vec::new();
    scan_into(root, "", 1, ex, &mut out);
    out.sort();
    out
}

fn scan_into(dir: &Path, rel: &str, depth: usize, ex: &Excludes, out: &mut Vec<String>) {
    if depth > MAX_REPO_DEPTH {
        return;
    }
    for (name, path) in subdirs(dir) {
        if name == ".penapp" || ex.dirs.contains(&name) {
            continue;
        }
        let r = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        if has_git(&path) {
            out.push(r);
        } else {
            scan_into(&path, &r, depth + 1, ex, out);
        }
    }
}

const JS_LOCKS: [(&str, &[&str]); 4] = [
    ("pnpm", &["pnpm-lock.yaml"]),
    ("bun", &["bun.lock", "bun.lockb"]),
    ("yarn", &["yarn.lock"]),
    ("npm", &["package-lock.json"]),
];
const OTHER_LOCKS: [(&str, &str); 4] = [
    ("Cargo.lock", "cargo build --locked"),
    ("uv.lock", "uv sync --locked"),
    ("poetry.lock", "poetry install"),
    ("go.sum", "go mod download"),
];

/// Pasos de preparación sugeridos según los lockfiles; `dir` relativo a `repo_dir`.
pub fn suggest_steps(repo_dir: &Path, ex: &Excludes) -> Vec<Step> {
    let berry_root = repo_dir.join(".yarnrc.yml").exists();
    let mut out = Vec::new();
    steps_into(repo_dir, ".", 0, berry_root, ex, &mut out);
    out.sort_by(|a, b| a.dir.cmp(&b.dir)); // estable: conserva el orden dentro de la carpeta
    out
}

fn steps_into(dir: &Path, rel: &str, depth: usize, berry_root: bool, ex: &Excludes, out: &mut Vec<Step>) {
    let mut push = |cmd: &str| out.push(Step { dir: rel.into(), cmd: cmd.into() });
    if let Some(pm) = pick_js(dir) {
        let berry = berry_root || dir.join(".yarnrc.yml").exists();
        push(match pm {
            "pnpm" => "pnpm install --frozen-lockfile",
            "bun" => "bun install --frozen-lockfile",
            "yarn" if berry => "yarn install --immutable",
            "yarn" => "yarn install --frozen-lockfile",
            _ => "npm ci",
        });
    }
    for (file, cmd) in OTHER_LOCKS {
        if dir.join(file).is_file() {
            push(cmd);
        }
    }
    if depth >= MAX_LOCK_DEPTH {
        return;
    }
    for (name, path) in subdirs(dir) {
        if name == ".git" || ex.dirs.contains(&name) || has_git(&path) {
            continue;
        }
        let r = if rel == "." { name } else { format!("{rel}/{name}") };
        steps_into(&path, &r, depth + 1, berry_root, ex, out);
    }
}

/// Gestor JS de la carpeta: `packageManager` si su lockfile existe; si no, el lockfile más nuevo.
fn pick_js(dir: &Path) -> Option<&'static str> {
    let found: Vec<(&str, std::time::SystemTime)> = JS_LOCKS
        .iter()
        .filter_map(|(pm, files)| {
            let m = files.iter().filter_map(|f| dir.join(f).metadata().ok()).filter(|m| m.is_file());
            let newest = m.filter_map(|m| m.modified().ok()).max()?;
            Some((*pm, newest))
        })
        .collect();
    if found.len() > 1 {
        let declared = std::fs::read(dir.join("package.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v.get("packageManager")?.as_str().map(str::to_owned));
        if let Some(d) = declared {
            if let Some((pm, _)) = found.iter().find(|(pm, _)| d.starts_with(&format!("{pm}@"))) {
                return Some(pm);
            }
        }
    }
    found.iter().max_by_key(|(_, t)| *t).map(|(pm, _)| *pm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::time::{Duration, SystemTime};

    fn touch(p: &Path) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "").unwrap();
    }
    fn step(dir: &str, cmd: &str) -> Step {
        Step { dir: dir.into(), cmd: cmd.into() }
    }
    fn set_age(p: &Path, secs_ago: u64) {
        let f = File::options().write(true).open(p).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(secs_ago)).unwrap();
    }

    #[test]
    fn scan_finds_nested_repos_without_entering_them() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        for d in ["core/.git", "web/frontend/.git", "web/frontend/sub/.git", "node_modules/x/.git"] {
            fs::create_dir_all(p.join(d)).unwrap();
        }
        touch(&p.join("docs/README.md"));
        assert_eq!(scan_repos(p, &Excludes::default()), vec!["core", "web/frontend"]);
    }

    #[test]
    fn scan_project_that_is_itself_a_repo() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join(".git")).unwrap();
        fs::create_dir_all(t.path().join("a/.git")).unwrap();
        assert_eq!(scan_repos(t.path(), &Excludes::default()), vec!["."]);
    }

    #[test]
    fn scan_missing_root_is_empty() {
        let t = tempfile::tempdir().unwrap();
        assert!(scan_repos(&t.path().join("nope"), &Excludes::default()).is_empty());
    }

    #[test]
    fn scan_respects_depth_penapp_and_file_git() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        fs::create_dir_all(p.join("a/b/c/d/.git")).unwrap(); // 4 componentes: entra
        fs::create_dir_all(p.join("a/b/c/d/e/.git")).unwrap(); // dentro de repo
        fs::create_dir_all(p.join("x/y/z/w/v/.git")).unwrap(); // 5: no entra
        fs::create_dir_all(p.join(".penapp/r/.git")).unwrap();
        touch(&p.join("wt/.git")); // .git como archivo
        assert_eq!(scan_repos(p, &Excludes::default()), vec!["a/b/c/d", "wt"]);
    }

    #[cfg(unix)]
    #[test]
    fn scan_does_not_follow_symlinks() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        fs::create_dir_all(p.join("real/.git")).unwrap();
        std::os::unix::fs::symlink(p.join("real"), p.join("link")).unwrap();
        assert_eq!(scan_repos(p, &Excludes::default()), vec!["real"]);
    }

    #[cfg(windows)]
    #[test]
    fn scan_does_not_follow_junctions() {
        let t = tempfile::tempdir().unwrap();
        let project = t.path().join("project");
        fs::create_dir_all(t.path().join("outside/.git")).unwrap();
        fs::create_dir(&project).unwrap();
        let result = std::process::Command::new(std::env::var_os("COMSPEC").unwrap())
            .args(["/D", "/C", "mklink", "/J", "linked", "..\\outside"])
            .current_dir(&project).output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(scan_repos(&project, &Excludes::default()).is_empty());
    }

    #[test]
    fn suggest_steps_acme_core_shape() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("client/bun.lock"));
        touch(&t.path().join("server/Cargo.lock"));
        assert_eq!(
            suggest_steps(t.path(), &Excludes::default()),
            vec![
                step("client", "bun install --frozen-lockfile"),
                step("server", "cargo build --locked")
            ]
        );
    }

    #[test]
    fn suggest_steps_table() {
        for (file, cmd) in [
            ("pnpm-lock.yaml", "pnpm install --frozen-lockfile"),
            ("bun.lockb", "bun install --frozen-lockfile"),
            ("yarn.lock", "yarn install --frozen-lockfile"),
            ("package-lock.json", "npm ci"),
            ("Cargo.lock", "cargo build --locked"),
            ("uv.lock", "uv sync --locked"),
            ("poetry.lock", "poetry install"),
            ("go.sum", "go mod download"),
        ] {
            let t = tempfile::tempdir().unwrap();
            touch(&t.path().join(file));
            assert_eq!(suggest_steps(t.path(), &Excludes::default()), vec![step(".", cmd)], "{file}");
        }
    }

    #[test]
    fn suggest_steps_yarn_berry() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("yarn.lock"));
        touch(&t.path().join(".yarnrc.yml"));
        assert_eq!(
            suggest_steps(t.path(), &Excludes::default()),
            vec![step(".", "yarn install --immutable")]
        );
    }

    #[test]
    fn suggest_steps_yarn_berry_rc_in_repo_root_applies_to_subfolder() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join(".yarnrc.yml"));
        touch(&t.path().join("web/yarn.lock"));
        assert_eq!(
            suggest_steps(t.path(), &Excludes::default()),
            vec![step("web", "yarn install --immutable")]
        );
    }

    #[test]
    fn suggest_steps_prefers_package_manager_field() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        touch(&p.join("pnpm-lock.yaml"));
        touch(&p.join("bun.lock"));
        set_age(&p.join("pnpm-lock.yaml"), 1000);
        set_age(&p.join("bun.lock"), 10);
        fs::write(p.join("package.json"), r#"{"packageManager":"pnpm@9.1.0"}"#).unwrap();
        assert_eq!(
            suggest_steps(p, &Excludes::default()),
            vec![step(".", "pnpm install --frozen-lockfile")]
        );
    }

    #[test]
    fn suggest_steps_falls_back_to_newest_lockfile() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        touch(&p.join("pnpm-lock.yaml"));
        touch(&p.join("bun.lock"));
        set_age(&p.join("pnpm-lock.yaml"), 1000);
        set_age(&p.join("bun.lock"), 10);
        assert_eq!(
            suggest_steps(p, &Excludes::default()),
            vec![step(".", "bun install --frozen-lockfile")]
        );
    }

    #[test]
    fn suggest_steps_ignores_package_manager_without_its_lockfile() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        touch(&p.join("pnpm-lock.yaml"));
        touch(&p.join("bun.lock"));
        set_age(&p.join("pnpm-lock.yaml"), 1000);
        set_age(&p.join("bun.lock"), 10);
        fs::write(p.join("package.json"), r#"{"packageManager":"yarn@4.0.0"}"#).unwrap();
        assert_eq!(
            suggest_steps(p, &Excludes::default()),
            vec![step(".", "bun install --frozen-lockfile")]
        );
    }

    #[test]
    fn suggest_steps_keeps_js_and_cargo_in_same_dir_in_order() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("package-lock.json"));
        touch(&t.path().join("Cargo.lock"));
        assert_eq!(
            suggest_steps(t.path(), &Excludes::default()),
            vec![step(".", "npm ci"), step(".", "cargo build --locked")]
        );
    }

    #[test]
    fn suggest_steps_skips_worktrees_and_regen_dirs() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        touch(&p.join(".git")); // el .git de la raíz no cuenta
        touch(&p.join(".worktrees/wt/.git"));
        touch(&p.join(".worktrees/wt/bun.lock"));
        touch(&p.join("node_modules/x/package-lock.json"));
        assert!(suggest_steps(p, &Excludes::default()).is_empty());
    }

    #[test]
    fn suggest_steps_depth_limit_is_three() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("a/b/c/Cargo.lock"));
        touch(&t.path().join("a/b/c/d/Cargo.lock"));
        assert_eq!(
            suggest_steps(t.path(), &Excludes::default()),
            vec![step("a/b/c", "cargo build --locked")]
        );
    }
}
