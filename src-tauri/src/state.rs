use crate::config::Config;
use crate::engine::{
    Cancel, EngineError, Result, Snapshot, fsutil, paths::{check_rel, join_rel}, purge_dir_contents, remove_tree,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::{Path, PathBuf}};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Location {
    Drive,
    Mac,
    Both,
    Missing,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RepoState {
    pub location: Location,
    pub pending_clean: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub repos: BTreeMap<String, RepoState>,
    pub branches: BTreeMap<String, Branches>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Branches {
    pub mac: Option<String>,
    pub drive: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BranchView {
    pub name: String,
    pub last_known: bool,
}

pub fn repo_key(project_id: &str, repo_path: &str) -> String {
    format!("{project_id}/{repo_path}")
}

impl State {
    pub fn branch_view(&mut self, key: &str, mac: bool, current: std::result::Result<Option<String>, ()>) -> Option<BranchView> {
        let last_known = !matches!(current, Ok(Some(_)));
        if let Ok(name) = current {
            if name.is_some() || self.branches.contains_key(key) {
                let branches = self.branches.entry(key.to_string()).or_default();
                *if mac { &mut branches.mac } else { &mut branches.drive } = name;
            }
        }
        let branches = self.branches.get(key)?;
        let name = if mac { &branches.mac } else { &branches.drive };
        name.clone().map(|name| BranchView { name, last_known })
    }

    pub fn load(data_dir: &Path) -> Result<State> {
        Ok(fsutil::read_json(&data_dir.join("state.json"))?.unwrap_or_default())
    }

    pub fn save(&self, data_dir: &Path) -> Result<()> {
        fsutil::write_json_atomic(&data_dir.join("state.json"), self)
    }
}

fn snapshot_file(data_dir: &Path, project_id: &str, repo_path: &str) -> Result<PathBuf> {
    check_rel(project_id)?;
    check_rel(repo_path)?;
    if project_id.contains('/') {
        return Err(EngineError::Invalid(format!("id de proyecto inválido: {project_id}")));
    }
    let base = data_dir.join("snapshots").join(project_id);
    Ok(join_rel(&base, repo_path).join("snapshot.json"))
}

/// Vacía si no existe.
pub fn load_snapshot(data_dir: &Path, project_id: &str, repo_path: &str) -> Result<Snapshot> {
    Ok(fsutil::read_json(&snapshot_file(data_dir, project_id, repo_path)?)?.unwrap_or_default())
}

pub fn save_snapshot(data_dir: &Path, project_id: &str, repo_path: &str, snap: &Snapshot) -> Result<()> {
    fsutil::write_json_atomic(&snapshot_file(data_dir, project_id, repo_path)?, snap)
}

/// Lo que se guarda de un repo mientras está en la Mac: su foto y su log de preparación. Se borra
/// cuando deja de estar en la Mac, para que ir y volver no deje nada.
pub fn delete_repo_data(data_dir: &Path, project_id: &str, repo_path: &str) -> Result<()> {
    let snap = snapshot_file(data_dir, project_id, repo_path)?;
    let log = join_rel(&data_dir.join("logs").join(project_id), repo_path).join("setup.log");
    for f in [snap, log] {
        match std::fs::remove_file(&f) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(source) => return Err(EngineError::Io { path: f, source }),
        }
        // la carpeta del repo, si quedó vacía (nunca una con otros repos adentro)
        let _ = f.parent().map(std::fs::remove_dir);
    }
    Ok(())
}

/// `drive_exists = None` significa pendrive desconectado.
pub fn decide(stored: Option<Location>, mac_exists: bool, drive_exists: Option<bool>) -> (Location, Option<&'static str>) {
    use Location::*;
    let d = drive_exists.unwrap_or(matches!(stored, Some(Drive | Both)));
    match (stored, mac_exists, d) {
        (Some(Mac), true, _) => (Mac, None),
        (Some(Mac), false, true) => (Drive, Some("La copia de la Mac no está; el repo quedó en el pendrive.")),
        (_, true, true) => (Both, None),
        (_, true, false) => (Mac, None),
        (_, false, true) => (Drive, None),
        (_, false, false) => (Missing, None),
    }
}

/// Repara el estado con lo que hay en disco. No guarda: lo hace quien llama.
/// `purge_staging` solo en el arranque: un montaje durante un traer no debe borrar su staging.
pub fn reconcile(cfg: &Config, st: &mut State, data_dir: &Path, purge_staging: bool) -> Vec<String> {
    let mut warns = Vec::new();
    let staging = cfg.mac_root.join(".penapp");
    let has_residue = ["rescate", "trash"].iter().any(|dir| {
        match std::fs::read_dir(staging.join(dir)) {
            Ok(entries) => entries.into_iter().any(|entry| {
                entry.map(|e| *dir != "trash" || e.file_name() != "verified").unwrap_or(true)
            }),
            Err(e) => e.kind() != io::ErrorKind::NotFound,
        }
    });
    let mut keep = std::collections::BTreeSet::new();
    for project in &cfg.projects {
        if cfg.archived.contains(&project.id) {
            // fuera de la biblioteca: se conserva el estado (snapshots incluidos) sin tocar nada
            keep.extend(project.repos.iter().map(|r| repo_key(&project.id, &r.path)));
            continue;
        }
        let drive_connected = cfg.drives.iter().find(|d| d.id == project.drive_id).is_some_and(|d| d.root.is_dir() && d.verify_volume().is_ok());
        for repo in &project.repos {
            let key = repo_key(&project.id, &repo.path);
            keep.insert(key.clone());
            if cfg.archived.contains(&key) {
                continue; // en Vault: se conserva el estado sin tocar nada
            }
            let p = match cfg.repo_paths(&project.id, &repo.path) {
                Ok(p) => p,
                Err(e) => {
                    warns.push(e.to_string());
                    continue;
                }
            };
            let stored = st.repos.get(&key);
            let stored_loc = stored.map(|r| r.location);
            if has_residue && stored_loc == Some(Location::Mac) && !p.mac.exists() {
                warns.push(format!("{} / {}: hay copias de recuperación en {}; revisalas antes de continuar.", project.name, repo.path, staging.display()));
                continue;
            }
            let drive_exists = drive_connected.then(|| p.drive.exists());
            let (loc, aviso) = decide(stored_loc, p.mac.exists(), drive_exists);
            if let Some(a) = aviso {
                warns.push(format!("{} / {}: {a}", project.name, repo.path));
            }
            if loc == Location::Drive && stored_loc != Some(Location::Drive) {
                if let Err(e) = delete_repo_data(data_dir, &project.id, &repo.path) {
                    warns.push(e.to_string());
                }
            }
            let pending_clean = stored.map(|r| r.pending_clean.clone()).unwrap_or_default();
            st.repos.insert(key, RepoState { location: loc, pending_clean });
        }
    }
    // Un repo prestado se conserva aunque falte en la config (ej. una config dañada que se apartó):
    // su foto es la única base para detectar conflictos al devolverlo.
    let gone: Vec<String> =
        st.repos.iter().filter(|(k, r)| !keep.contains(*k) && r.location != Location::Mac).map(|(k, _)| k.clone()).collect();
    for key in gone {
        st.repos.remove(&key);
        // la clave es "<project_id>/<repo_path>"; el id nunca lleva "/"
        if let Some((pid, rp)) = key.split_once('/') {
            if let Err(e) = delete_repo_data(data_dir, pid, rp) {
                warns.push(e.to_string());
            }
        }
    }
    // Logs de proyectos que ya no están en la config; con residuos de recuperación se conservan.
    if purge_staging && !has_residue {
        let logs = data_dir.join("logs");
        for e in std::fs::read_dir(&logs).into_iter().flatten().flatten() {
            if !cfg.projects.iter().any(|p| *p.id == *e.file_name()) {
                if let Err(e) = remove_tree(&e.path(), &logs, &Cancel::default()) {
                    warns.push(e.to_string());
                }
            }
        }
    }
    if purge_staging && !cfg.drives.is_empty() && cfg.drives.iter().all(|d| d.root.is_dir() && d.verify_volume().is_ok()) {
        let staging = cfg.mac_root.join(".penapp");
        for sub in ["incoming", "trash/verified"] {
            if let Err(e) = purge_dir_contents(&staging.join(sub), &cfg.mac_root) {
                warns.push(e.to_string());
            }
        }
    }
    warns
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Drive, Project, Repo};
    use crate::engine::{Kind, Snapshot};
    use std::{fs, path::Path};

    #[test]
    fn branches_survive_unavailable_and_errors_and_old_state_loads() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("state.json"), r#"{"repos":{}}"#).unwrap();
        let mut state = State::load(t.path()).unwrap();
        let first = state.branch_view("p/r", true, Ok(Some("feature/a".into())));
        assert!(!first.unwrap().last_known);
        let old = state.branch_view("p/r", true, Err(()));
        assert_eq!(old.unwrap().name, "feature/a");
        state.save(t.path()).unwrap();
        let mut loaded = State::load(t.path()).unwrap();
        let old = loaded.branch_view("p/r", true, Err(())).unwrap();
        assert_eq!(old.name, "feature/a");
        assert!(old.last_known);
        assert!(loaded.branch_view("p/r", false, Err(())).is_none());
    }

    #[test]
    fn replaced_checkout_clears_branch_but_missing_checkout_keeps_it() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("repo");
        fs::create_dir(&repo).unwrap();
        crate::engine::testutil::git(&repo, &["init", "-q", "-b", "original"]);
        let path = std::env::var("PATH").unwrap();
        let mut state = State::default();
        let read = || crate::engine::git::branch(&repo, || &path).map_err(|_| ());
        assert_eq!(state.branch_view("p/r", true, read()).unwrap().name, "original");
        fs::rename(&repo, t.path().join("apartado")).unwrap();
        assert!(state.branch_view("p/r", true, read()).unwrap().last_known);
        fs::create_dir(&repo).unwrap();
        assert!(state.branch_view("p/r", true, read()).is_none());
        state.save(t.path()).unwrap();
        let mut state = State::load(t.path()).unwrap();
        assert!(state.branch_view("p/r", true, Err(())).is_none());
    }

    #[test] fn decide_table() {
        use Location::*;
        let cases = [
            (None, false, Some(true), Drive), (None, true, Some(false), Mac), (None, true, Some(true), Both),
            (Some(Drive), true, Some(true), Both), (Some(Drive), true, None, Both),
            (Some(Mac), false, Some(true), Drive), (Some(Mac), false, None, Missing), (Some(Mac), true, None, Mac),
            (Some(Drive), false, Some(false), Missing), (Some(Drive), false, None, Drive),
            (None, false, Some(false), Missing), (Some(Missing), true, Some(false), Mac),
        ];
        for (stored, mac, drive, want) in cases { assert_eq!(decide(stored, mac, drive).0, want, "{stored:?} {mac} {drive:?}"); }
        assert!(decide(Some(Mac), false, Some(true)).1.is_some());
    }

    fn snap(n: u64) -> Snapshot {
        Snapshot::from([("a".to_string(), Kind::File { size: n, mtime_s: 1, mtime_ns: 0, mode: 0o644, digest: None })])
    }
    #[test] fn snapshot_store_roundtrip_with_nested_repo_path() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        assert!(load_snapshot(d, "p", "web/frontend").unwrap().is_empty());
        save_snapshot(d, "p", "web/frontend", &snap(1)).unwrap();
        save_snapshot(d, "p", ".", &snap(2)).unwrap();
        assert_eq!(load_snapshot(d, "p", "web/frontend").unwrap(), snap(1));
        assert_eq!(load_snapshot(d, "p", ".").unwrap(), snap(2));
        std::fs::create_dir_all(d.join("logs/p")).unwrap();
        std::fs::write(d.join("logs/p/setup.log"), "x").unwrap();
        delete_repo_data(d, "p", ".").unwrap();
        delete_repo_data(d, "p", ".").unwrap(); // ya no existe: Ok
        assert!(!d.join("logs/p/setup.log").exists());
        assert!(load_snapshot(d, "p", ".").unwrap().is_empty());
        assert_eq!(load_snapshot(d, "p", "web/frontend").unwrap(), snap(1));
        assert!(load_snapshot(d, "a/b", "x").is_err());
        assert!(load_snapshot(d, "p", "../x").is_err());
    }

    struct Fx { _t: tempfile::TempDir, mac: std::path::PathBuf, drive: std::path::PathBuf, data: std::path::PathBuf, cfg: Config }
    fn fx() -> Fx {
        let t = tempfile::tempdir().unwrap();
        let (mac, drive, data) = (t.path().join("mac"), t.path().join("drive"), t.path().join("data"));
        fs::create_dir_all(&mac).unwrap(); fs::create_dir_all(&drive).unwrap(); fs::create_dir_all(&data).unwrap();
        let cfg = Config {
            mac_root: mac.clone(),
            drives: vec![Drive { id: "main".into(), name: "D".into(), root: drive.clone(), volume_id: None }],
            excludes: Default::default(), theme: Default::default(), archived: Default::default(),
            projects: vec![Project { id: "p".into(), name: "P".into(), logo: None, drive_id: "main".into(), dir: "P".into(),
                repos: vec![Repo { path: "r".into(), name: None, steps: vec![], steps_in_worktrees: false }] }],
        };
        Fx { _t: t, mac, drive, data, cfg }
    }
    fn st_with(loc: Location) -> State {
        let mut s = State::default();
        s.repos.insert(repo_key("p", "r"), RepoState { location: loc, pending_clean: vec!["x".into()] });
        s
    }

    #[test] fn reconcile_marks_drive_repo_with_mac_copy_as_both() {
        let f = fx();
        fs::create_dir_all(f.drive.join("P/r")).unwrap();
        fs::create_dir_all(f.mac.join("P/r")).unwrap();
        let mut st = st_with(Location::Drive);
        let w = reconcile(&f.cfg, &mut st, &f.data, true);
        assert!(w.is_empty(), "{w:?}");
        let r = &st.repos[&repo_key("p", "r")];
        assert_eq!(r.location, Location::Both);
        assert_eq!(r.pending_clean, vec!["x".to_string()]);
    }
    #[test] fn reconcile_mac_to_drive_warns_and_deletes_snapshot() {
        let f = fx();
        fs::create_dir_all(f.drive.join("P/r")).unwrap();
        save_snapshot(&f.data, "p", "r", &snap(1)).unwrap();
        let mut st = st_with(Location::Mac);
        let w = reconcile(&f.cfg, &mut st, &f.data, true);
        assert_eq!(w, vec!["P / r: La copia de la Mac no está; el repo quedó en el pendrive.".to_string()]);
        assert_eq!(st.repos[&repo_key("p", "r")].location, Location::Drive);
        assert!(load_snapshot(&f.data, "p", "r").unwrap().is_empty());
    }
    #[test] fn reconcile_keeps_lent_repos_missing_from_config() {
        let f = fx();
        let mut st = st_with(Location::Mac);
        save_snapshot(&f.data, "p", "r", &snap(1)).unwrap();
        st.repos.insert(repo_key("gone", "x"), RepoState { location: Location::Drive, pending_clean: vec![] });
        save_snapshot(&f.data, "gone", "x", &snap(2)).unwrap();
        let empty = Config { projects: vec![], ..f.cfg.clone() };
        reconcile(&empty, &mut st, &f.data, true);
        assert_eq!(st.repos[&repo_key("p", "r")], RepoState { location: Location::Mac, pending_clean: vec!["x".into()] });
        assert_eq!(load_snapshot(&f.data, "p", "r").unwrap(), snap(1));
        assert!(!st.repos.contains_key(&repo_key("gone", "x")));
        assert!(load_snapshot(&f.data, "gone", "x").unwrap().is_empty());
    }
    #[test] fn reconcile_drops_removed_repos_and_their_snapshots() {
        let f = fx();
        let mut st = st_with(Location::Mac);
        st.repos.insert(repo_key("gone", "x/y"), RepoState { location: Location::Both, pending_clean: vec![] });
        save_snapshot(&f.data, "gone", "x/y", &snap(1)).unwrap();
        for log in ["logs/gone/x/y/setup.log", "logs/viejo/z/setup.log", "logs/p/r/setup.log"] {
            fs::create_dir_all(f.data.join(log).parent().unwrap()).unwrap();
            fs::write(f.data.join(log), "x").unwrap();
        }
        let w = reconcile(&f.cfg, &mut st, &f.data, true);
        assert!(w.is_empty(), "{w:?}");
        assert!(!st.repos.contains_key(&repo_key("gone", "x/y")));
        assert!(load_snapshot(&f.data, "gone", "x/y").unwrap().is_empty());
        // los logs de proyectos que ya no existen se van; el del repo prestado queda
        assert!(!f.data.join("logs/gone").exists() && !f.data.join("logs/viejo").exists());
        assert!(f.data.join("logs/p/r/setup.log").exists());
    }
    #[test] fn reconcile_ignores_archived_repos_and_keeps_their_state() {
        let mut f = fx();
        f.cfg.archived.insert(repo_key("p", "r"));
        let mut st = st_with(Location::Drive);
        assert!(reconcile(&f.cfg, &mut st, &f.data, false).is_empty());
        assert_eq!(st.repos[&repo_key("p", "r")].pending_clean, vec!["x".to_string()]);
    }
    #[test] fn reconcile_ignores_archived_projects_and_keeps_their_state() {
        let mut f = fx();
        f.cfg.archived.insert("p".into());
        let mut st = st_with(Location::Drive);
        let warns = reconcile(&f.cfg, &mut st, &f.data, false);
        assert!(warns.is_empty(), "{warns:?}");
        assert_eq!(st.repos[&repo_key("p", "r")].location, Location::Drive);
        assert_eq!(st.repos[&repo_key("p", "r")].pending_clean, vec!["x".to_string()]);
    }

    #[test] fn reconcile_keeps_orphan_logs_when_rescue_has_residue() {
        let f = fx();
        for log in ["logs/viejo/z/setup.log", "logs/p/r/setup.log"] {
            fs::create_dir_all(f.data.join(log).parent().unwrap()).unwrap();
            fs::write(f.data.join(log), "x").unwrap();
        }
        fs::create_dir_all(f.mac.join(".penapp/rescate/copia")).unwrap();
        reconcile(&f.cfg, &mut State::default(), &f.data, true);
        assert!(f.data.join("logs/viejo/z/setup.log").exists() && f.data.join("logs/p/r/setup.log").exists());
    }
    #[test] fn reconcile_without_purge_keeps_staging() {
        let f = fx();
        let inc = f.mac.join(".penapp/incoming");
        fs::create_dir_all(inc.join("x")).unwrap();
        reconcile(&f.cfg, &mut State::default(), &f.data, false);
        assert!(inc.join("x").exists());
    }
    #[test] fn reconcile_purges_staging_only_with_drive_connected() {
        let mut f = fx();
        let real_drive = f.drive.clone();
        f.cfg.drives[0].root = f.drive.with_file_name("no-drive");
        let inc = f.mac.join(".penapp/incoming");
        fs::create_dir_all(inc.join("x")).unwrap();
        fs::create_dir_all(f.mac.join(".penapp/trash/y")).unwrap();
        fs::create_dir_all(f.mac.join(".penapp/trash/verified/z")).unwrap();
        reconcile(&f.cfg, &mut State::default(), &f.data, true);
        assert!(inc.join("x").exists());
        f.cfg.drives[0].root = real_drive;
        reconcile(&f.cfg, &mut State::default(), &f.data, true);
        assert!(inc.is_dir() && fs::read_dir(&inc).unwrap().count() == 0);
        let tr = f.mac.join(".penapp/trash");
        assert!(tr.join("y").is_dir());
        assert_eq!(fs::read_dir(tr.join("verified")).unwrap().count(), 0);
        let _: &Path = &tr;
    }
}
