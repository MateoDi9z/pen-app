//! Comandos de Tauri: la capa fina entre la UI y el motor. La lógica pura vive en funciones sobre
//! `&mut Shared` (testeables en tempdirs); los comandos solo toman el lock y delegan.
use crate::config::{Config, Project, Repo, Step, slug};
use crate::drive::{DriveStatus, drive_status};
use crate::engine::{
    Cancel, Excludes, RepoPaths, fsutil::{free_bytes, write_atomic}, git::linked_worktrees, guard,
    paths::{check_rel, join_rel}, walk,
};
use crate::events::{Event, JobInfo, JobKind, RepoKey, Sink};
use crate::library::{scan_repos, suggest_steps as suggest};
use crate::setup::{SetupQueue, SetupStatus, expand_steps};
use crate::state::{Location, RepoState, delete_snapshot, reconcile, repo_key, save_snapshot};
use crate::worker::{Shared, Worker};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use tauri::State as TauriState;

const LOG_TAIL: usize = 200 * 1024;

/// Todo lo que los comandos y el watcher comparten; se administra como `Arc<Core>`.
pub struct Core {
    pub shared: Arc<Mutex<Shared>>,
    pub worker: Worker,
    pub setup: Arc<SetupQueue>,
    pub sink: Arc<dyn Sink>,
    /// Avisos del arranque; `get_view` los entrega una sola vez.
    pub notices: Mutex<Vec<String>>,
    /// Mantiene vivo el watcher de `/Volumes`.
    pub watcher: Mutex<Option<notify::RecommendedWatcher>>,
}

fn lock(m: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn s(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Core {
    fn notice(&self, message: String) {
        self.sink.emit(Event::Notice { message });
    }
}

// ---------- vistas ----------

#[derive(Serialize)]
pub struct DriveView {
    pub id: String,
    pub name: String,
    pub root: String,
    pub status: DriveStatus,
    pub free: Option<u64>,
}

#[derive(Serialize)]
pub struct RepoView {
    pub path: String,
    pub location: Location,
    pub steps: Vec<Step>,
    pub steps_in_worktrees: bool,
    pub setup: SetupStatus,
    pub pending_clean: bool,
}

#[derive(Serialize)]
pub struct ProjectView {
    pub id: String,
    pub name: String,
    pub logo: Option<String>,
    pub dir: String,
    pub repos: Vec<RepoView>,
}

#[derive(Serialize)]
pub struct View {
    pub mac_root: String,
    pub mac_free: u64,
    pub drive: DriveView,
    pub excludes: Excludes,
    pub projects: Vec<ProjectView>,
    pub queue: Vec<JobInfo>,
    pub notices: Vec<String>,
}

fn build_view(sh: &Shared, setup: &SetupQueue, queue: Vec<JobInfo>, notices: Vec<String>) -> Result<View, String> {
    let c = &sh.config;
    let d = c.drives.first().ok_or("No hay ningún disco configurado.")?;
    let status = drive_status(&d.root);
    let mac_free = free_bytes(&c.mac_root).or_else(|_| free_bytes(Path::new("/"))).unwrap_or(0);
    let projects = c
        .projects
        .iter()
        .map(|p| ProjectView {
            id: p.id.clone(),
            name: p.name.clone(),
            logo: p.logo.as_ref().map(|l| sh.data_dir.join("logos").join(l).to_string_lossy().into_owned()),
            dir: p.dir.clone(),
            repos: p
                .repos
                .iter()
                .map(|r| {
                    let key = repo_key(&p.id, &r.path);
                    let st = sh.state.repos.get(&key);
                    RepoView {
                        path: r.path.clone(),
                        location: st.map_or(Location::Missing, |x| x.location),
                        steps: r.steps.clone(),
                        steps_in_worktrees: r.steps_in_worktrees,
                        setup: setup.status(&RepoKey { project: p.id.clone(), repo: r.path.clone() }),
                        pending_clean: st.is_some_and(|x| !x.pending_clean.is_empty()),
                    }
                })
                .collect(),
        })
        .collect();
    Ok(View {
        mac_root: c.mac_root.to_string_lossy().into_owned(),
        mac_free,
        drive: DriveView {
            id: d.id.clone(),
            name: d.name.clone(),
            root: d.root.to_string_lossy().into_owned(),
            status,
            free: (status == DriveStatus::Connected).then(|| free_bytes(&d.root).ok()).flatten(),
        },
        excludes: c.excludes.clone(),
        projects,
        queue,
        notices,
    })
}

// ---------- lógica pura ----------

fn any_on_mac(sh: &Shared, project: Option<&str>) -> Option<String> {
    sh.config.projects.iter().filter(|p| project.is_none_or(|id| p.id == id)).flat_map(|p| p.repos.iter().map(move |r| (p, r))).find_map(|(p, r)| {
        let st = sh.state.repos.get(&repo_key(&p.id, &r.path))?;
        (st.location == Location::Mac).then(|| r.path.clone())
    })
}

/// ¿Hay un Bring/Return (no Clean) en la cola? Con `project`, solo de ese proyecto.
fn transfer_in_queue(queue: &[JobInfo], project: Option<&str>) -> bool {
    queue.iter().any(|j| !matches!(j.kind, JobKind::Clean) && project.is_none_or(|p| j.repo.project == p))
}

fn busy_err() -> String {
    "Hay traslados en curso: esperá a que terminen.".into()
}

/// Guarda la config, reconcilia (sin purgar staging) y guarda el estado. Devuelve los avisos.
fn commit(sh: &mut Shared) -> Result<Vec<String>, String> {
    let Shared { data_dir, config, state } = sh;
    config.save(data_dir).map_err(s)?;
    let warns = reconcile(config, state, data_dir, false);
    state.save(data_dir).map_err(s)?;
    Ok(warns)
}

pub fn unique_id(cfg: &Config, name: &str) -> String {
    let base = slug(name);
    let mut id = base.clone();
    let mut n = 2;
    while cfg.projects.iter().any(|p| p.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

pub fn do_save_settings(sh: &mut Shared, queue: &[JobInfo], mac_root: String, drive_name: String, drive_root: String, excludes: Excludes) -> Result<Vec<String>, String> {
    if transfer_in_queue(queue, None) {
        return Err(busy_err());
    }
    if any_on_mac(sh, None).is_some() {
        return Err("Hay repos en la Mac: devolvelos antes de cambiar los ajustes.".into());
    }
    if !Path::new(&mac_root).is_absolute() || !Path::new(&drive_root).is_absolute() {
        return Err("Las carpetas de la Mac y del pendrive tienen que ser rutas absolutas.".into());
    }
    let d = sh.config.drives.first_mut().ok_or("No hay ningún disco configurado.")?;
    d.name = drive_name;
    d.root = PathBuf::from(drive_root);
    sh.config.mac_root = PathBuf::from(mac_root);
    sh.config.excludes = excludes;
    commit(sh)
}

fn copy_logo(data_dir: &Path, id: &str, src: &str) -> Result<String, String> {
    let ext = Path::new(src).extension().and_then(|e| e.to_str()).ok_or("El logo necesita una extensión (png, svg…).")?.to_lowercase();
    let bytes = std::fs::read(src).map_err(|e| format!("No pude leer el logo {src}: {e}"))?;
    let dir = data_dir.join("logos");
    std::fs::create_dir_all(&dir).map_err(|e| format!("No pude crear {}: {e}", dir.display()))?;
    let file = format!("{id}.{ext}");
    write_atomic(&dir.join(&file), &bytes).map_err(s)?;
    Ok(file)
}

pub fn do_save_project(sh: &mut Shared, queue: &[JobInfo], id: Option<String>, name: String, dir: String, logo_src: Option<String>) -> Result<String, String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("El proyecto necesita un nombre.".into());
    }
    check_rel(&dir).map_err(s)?;
    if dir == "." {
        return Err("La carpeta del proyecto tiene que ser una subcarpeta.".into());
    }
    let id = match id {
        Some(id) => {
            let p = sh.config.projects.iter().find(|p| p.id == id).ok_or_else(|| format!("No existe el proyecto {id}"))?;
            if p.dir != dir && transfer_in_queue(queue, Some(&id)) {
                return Err(busy_err());
            }
            if p.dir != dir && any_on_mac(sh, Some(&id)).is_some() {
                return Err("Hay repos de este proyecto en la Mac: devolvelos antes de cambiar su carpeta.".into());
            }
            id
        }
        None => unique_id(&sh.config, &name),
    };
    let logo = logo_src.map(|src| copy_logo(&sh.data_dir, &id, &src)).transpose()?;
    if let Some(p) = sh.config.projects.iter_mut().find(|p| p.id == id) {
        p.name = name;
        p.dir = dir;
        if logo.is_some() {
            p.logo = logo;
        }
    } else {
        let drive_id = sh.config.drives.first().ok_or("No hay ningún disco configurado.")?.id.clone();
        sh.config.projects.push(Project { id: id.clone(), name, logo, drive_id, dir, repos: vec![] });
    }
    commit(sh)?;
    Ok(id)
}

fn on_mac_among_removed(sh: &Shared, id: &str, keep: &[Repo]) -> Result<(), String> {
    let p = sh.config.projects.iter().find(|p| p.id == id).ok_or_else(|| format!("No existe el proyecto {id}"))?;
    for r in p.repos.iter().filter(|r| !keep.iter().any(|k| k.path == r.path)) {
        if sh.state.repos.get(&repo_key(id, &r.path)).is_some_and(|st| st.location == Location::Mac) {
            return Err(format!("Primero devolvé {}: está en la Mac.", r.path));
        }
    }
    Ok(())
}

pub fn do_remove_project(sh: &mut Shared, queue: &[JobInfo], id: &str) -> Result<Vec<String>, String> {
    if transfer_in_queue(queue, Some(id)) {
        return Err(busy_err());
    }
    on_mac_among_removed(sh, id, &[])?;
    sh.config.projects.retain(|p| p.id != id);
    commit(sh)
}

pub fn do_set_repos(sh: &mut Shared, queue: &[JobInfo], id: &str, repos: Vec<Repo>) -> Result<Vec<String>, String> {
    if transfer_in_queue(queue, Some(id)) {
        return Err(busy_err());
    }
    let mut seen = std::collections::HashSet::new();
    let repos: Vec<Repo> = repos.into_iter().filter(|r| seen.insert(r.path.clone())).collect();
    for r in &repos {
        check_rel(&r.path).map_err(s)?;
        r.steps.iter().try_for_each(|st| check_rel(&st.dir)).map_err(s)?;
    }
    on_mac_among_removed(sh, id, &repos)?;
    let p = sh.config.projects.iter_mut().find(|p| p.id == id).ok_or_else(|| format!("No existe el proyecto {id}"))?;
    p.repos = repos;
    commit(sh)
}

/// Devuelve el repo a limpiar (si `keep_mac` dejó carpetas regenerables pendientes).
pub fn do_resolve_both(m: &Mutex<Shared>, queue: &[JobInfo], project: &str, repo: &str, keep_mac: bool) -> Result<Option<RepoKey>, String> {
    let key = RepoKey { project: project.into(), repo: repo.into() };
    let rk = repo_key(project, repo);
    let still_both = |sh: &Shared| sh.state.repos.get(&rk).map(|r| r.location) == Some(Location::Both);
    // Fase 1: validar y copiar lo necesario; el I/O pesado va sin el lock.
    let (p, ex) = {
        let sh = lock(m);
        let p = sh.config.repo_paths(project, repo).map_err(s)?;
        if !still_both(&sh) {
            return Err("Este repo no está en las dos copias.".into());
        }
        if queue.iter().any(|j| j.repo == key) {
            return Err("Este repo tiene un trabajo en la cola: esperá a que termine.".into());
        }
        (p, sh.config.excludes.clone())
    };
    if keep_mac {
        if !p.drive_root.is_dir() {
            return Err("Conectá el pendrive para resolver esto.".into());
        }
        let out = walk(&p.drive, &ex, &Cancel::default()).map_err(s)?;
        let mut sh = lock(m);
        if !still_both(&sh) {
            return Err("El repo cambió mientras se resolvía: revisalo y reintentá.".into());
        }
        save_snapshot(&sh.data_dir, project, repo, &out.snapshot).map_err(s)?;
        let to_clean = (!out.regen_dirs.is_empty()).then_some(key);
        sh.state.repos.insert(rk, RepoState { location: Location::Mac, pending_clean: out.regen_dirs });
        sh.state.save(&sh.data_dir).map_err(s)?;
        Ok(to_clean)
    } else {
        if !p.drive.exists() {
            return Err("No encuentro la copia del pendrive: no voy a mandar la de la Mac a la Papelera.".into());
        }
        guard(&p.mac, &p.mac_root).map_err(s)?;
        // La Papelera es un rename en el mismo volumen: se hace con el lock para no pisarse con un traslado.
        let mut sh = lock(m);
        if !still_both(&sh) {
            return Err("El repo cambió mientras se resolvía: revisalo y reintentá.".into());
        }
        trash::delete(&p.mac).map_err(|e| format!("No pude mandar {} a la Papelera: {e}", p.mac.display()))?;
        delete_snapshot(&sh.data_dir, project, repo).map_err(s)?;
        sh.state.repos.insert(rk, RepoState { location: Location::Drive, pending_clean: vec![] });
        sh.state.save(&sh.data_dir).map_err(s)?;
        Ok(None)
    }
}

#[derive(Serialize)]
pub struct ScanItem {
    pub path: String,
    pub on_mac: bool,
    pub on_drive: bool,
    pub steps: Vec<Step>,
}

struct ScanIn {
    mac_dir: PathBuf,
    drive_dir: PathBuf,
    drive_ok: bool,
    ex: Excludes,
    configured: Vec<Repo>,
}

fn scan_inputs(sh: &Shared, id: &str) -> Result<ScanIn, String> {
    let c = &sh.config;
    let p = c.projects.iter().find(|p| p.id == id).ok_or_else(|| format!("No existe el proyecto {id}"))?;
    let d = c.drives.iter().find(|d| d.id == p.drive_id).ok_or_else(|| format!("No existe el disco {}", p.drive_id))?;
    Ok(ScanIn {
        mac_dir: c.mac_root.join(&p.dir),
        drive_dir: d.root.join(&p.dir),
        drive_ok: drive_status(&d.root) == DriveStatus::Connected,
        ex: c.excludes.clone(),
        configured: p.repos.clone(),
    })
}

/// Recorre las dos carpetas; se llama sin el lock.
fn scan(i: ScanIn) -> Vec<ScanItem> {
    let mut found: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for r in scan_repos(&i.mac_dir, &i.ex) {
        found.entry(r).or_default().0 = true;
    }
    if i.drive_ok {
        for r in scan_repos(&i.drive_dir, &i.ex) {
            found.entry(r).or_default().1 = true;
        }
    }
    found
        .into_iter()
        .map(|(path, (on_mac, on_drive))| {
            let steps = match i.configured.iter().find(|r| r.path == path) {
                Some(r) => r.steps.clone(),
                None if on_mac => suggest(&join_rel(&i.mac_dir, &path), &i.ex),
                None => suggest(&join_rel(&i.drive_dir, &path), &i.ex),
            };
            ScanItem { path, on_mac, on_drive, steps }
        })
        .collect()
}

fn paths_of(sh: &Shared, project: &str, repo: &str) -> Result<RepoPaths, String> {
    sh.config.repo_paths(project, repo).map_err(s)
}

pub fn do_read_log(data_dir: &Path, project: &str, repo: &str) -> Result<String, String> {
    check_rel(project).map_err(s)?;
    check_rel(repo).map_err(s)?;
    let f = join_rel(&data_dir.join("logs").join(project), repo).join("setup.log");
    match std::fs::read(&f) {
        Ok(b) => Ok(String::from_utf8_lossy(&b[b.len().saturating_sub(LOG_TAIL)..]).into_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("No pude leer el log: {e}")),
    }
}

// ---------- el watcher ----------

/// Cambió algo en `/Volumes`: reconciliar, avisar a la UI y limpiar lo pendiente si el pendrive volvió.
pub fn on_volumes_changed(core: &Core) {
    let (warns, clean, connected) = {
        let mut guard_sh = lock(&core.shared);
        let sh = &mut *guard_sh;
        let warns = reconcile(&sh.config, &mut sh.state, &sh.data_dir, false);
        let mut warns = warns;
        if let Err(e) = sh.state.save(&sh.data_dir) {
            warns.push(e.to_string());
        }
        let connected = sh.config.drives.first().is_some_and(|d| drive_status(&d.root) == DriveStatus::Connected);
        let clean: Vec<RepoKey> = sh
            .config
            .projects
            .iter()
            .flat_map(|p| p.repos.iter().map(move |r| RepoKey { project: p.id.clone(), repo: r.path.clone() }))
            .filter(|k| sh.state.repos.get(&repo_key(&k.project, &k.repo)).is_some_and(|r| !r.pending_clean.is_empty()))
            .collect();
        (warns, clean, connected)
    };
    core.sink.emit(Event::DriveChanged);
    core.sink.emit(Event::ReposChanged);
    warns.into_iter().for_each(|w| core.notice(w));
    if connected {
        for k in clean {
            let _ = core.worker.enqueue(JobKind::Clean, k);
        }
    }
}

// ---------- comandos ----------

type Cx<'a> = TauriState<'a, Arc<Core>>;

async fn blocking<T: Send + 'static>(core: Cx<'_>, f: impl FnOnce(&Core) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let c = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || f(&c)).await.map_err(s)?
}

fn notify_repos(c: &Core, warns: Vec<String>) {
    warns.into_iter().for_each(|w| c.notice(w));
    c.sink.emit(Event::ReposChanged);
}

#[tauri::command]
pub async fn get_view(core: Cx<'_>) -> Result<View, String> {
    blocking(core, |c| {
        let notices = std::mem::take(&mut *c.notices.lock().unwrap_or_else(|e| e.into_inner()));
        build_view(&lock(&c.shared), &c.setup, c.worker.queue(), notices)
    })
    .await
}

#[tauri::command]
pub async fn save_settings(core: Cx<'_>, mac_root: String, drive_name: String, drive_root: String, excludes: Excludes) -> Result<(), String> {
    blocking(core, move |c| {
        let w = do_save_settings(&mut lock(&c.shared), &c.worker.queue(), mac_root, drive_name, drive_root, excludes)?;
        notify_repos(c, w);
        c.sink.emit(Event::DriveChanged);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn save_project(core: Cx<'_>, id: Option<String>, name: String, dir: String, logo_src: Option<String>) -> Result<String, String> {
    blocking(core, move |c| {
        let id = do_save_project(&mut lock(&c.shared), &c.worker.queue(), id, name, dir, logo_src)?;
        notify_repos(c, vec![]);
        Ok(id)
    })
    .await
}

#[tauri::command]
pub async fn remove_project(core: Cx<'_>, id: String) -> Result<(), String> {
    blocking(core, move |c| {
        let w = do_remove_project(&mut lock(&c.shared), &c.worker.queue(), &id)?;
        notify_repos(c, w);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn scan_project(core: Cx<'_>, id: String) -> Result<Vec<ScanItem>, String> {
    blocking(core, move |c| {
        let i = scan_inputs(&lock(&c.shared), &id)?;
        Ok(scan(i))
    })
    .await
}

#[tauri::command]
pub async fn set_repos(core: Cx<'_>, id: String, repos: Vec<Repo>) -> Result<(), String> {
    blocking(core, move |c| {
        let w = do_set_repos(&mut lock(&c.shared), &c.worker.queue(), &id, repos)?;
        notify_repos(c, w);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn suggest_steps(core: Cx<'_>, id: String, repo: String) -> Result<Vec<Step>, String> {
    blocking(core, move |c| {
        let (p, ex) = {
            let sh = lock(&c.shared);
            (paths_of(&sh, &id, &repo)?, sh.config.excludes.clone())
        };
        let dir = if p.mac.is_dir() { p.mac } else { p.drive };
        Ok(suggest(&dir, &ex))
    })
    .await
}

#[tauri::command]
pub async fn enqueue(core: Cx<'_>, kind: JobKind, project: String, repos: Vec<String>) -> Result<Vec<u64>, String> {
    blocking(core, move |c| {
        let mut ids = vec![];
        for repo in repos {
            match c.worker.enqueue(kind.clone(), RepoKey { project: project.clone(), repo: repo.clone() }) {
                Ok(id) => ids.push(id),
                Err(e) => c.notice(format!("{repo}: {e}")),
            }
        }
        Ok(ids)
    })
    .await
}

#[tauri::command]
pub async fn cancel_current(core: Cx<'_>) -> Result<(), String> {
    blocking(core, |c| {
        c.worker.cancel_current();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn dequeue(core: Cx<'_>, id: u64) -> Result<(), String> {
    blocking(core, move |c| {
        c.worker.remove(id);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn resolve_both(core: Cx<'_>, project: String, repo: String, keep_mac: bool) -> Result<(), String> {
    blocking(core, move |c| {
        let clean = do_resolve_both(&c.shared, &c.worker.queue(), &project, &repo, keep_mac)?;
        if let Some(k) = clean {
            let _ = c.worker.enqueue(JobKind::Clean, k);
        }
        notify_repos(c, vec![]);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn retry_setup(core: Cx<'_>, project: String, repo: String) -> Result<(), String> {
    blocking(core, move |c| {
        let (p, r, ex) = {
            let sh = lock(&c.shared);
            let p = paths_of(&sh, &project, &repo)?;
            if sh.state.repos.get(&repo_key(&project, &repo)).map(|x| x.location) != Some(Location::Mac) {
                return Err("Este repo no está en la Mac.".into());
            }
            let r = sh.config.projects.iter().find(|x| x.id == project).and_then(|x| x.repos.iter().find(|r| r.path == repo)).cloned();
            (p, r.ok_or_else(|| format!("No existe el repo {project}/{repo}"))?, sh.config.excludes.clone())
        };
        let snap = walk(&p.mac, &ex, &Cancel::default()).map_err(s)?.snapshot;
        let wts = linked_worktrees(&p.mac, &snap).map_err(s)?;
        c.setup.enqueue(RepoKey { project, repo }, expand_steps(&p.mac, &r.steps, r.steps_in_worktrees, &wts));
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn cancel_setup(core: Cx<'_>, project: String, repo: String) -> Result<(), String> {
    blocking(core, move |c| {
        c.setup.cancel(&RepoKey { project, repo });
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn read_log(core: Cx<'_>, project: String, repo: String) -> Result<String, String> {
    blocking(core, move |c| {
        let dir = lock(&c.shared).data_dir.clone();
        do_read_log(&dir, &project, &repo)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Drive, Project, Repo};
    use crate::state::{Location, RepoState, State, repo_key};
    use std::{fs, path::PathBuf};

    struct Fx { _t: tempfile::TempDir, mac: PathBuf, drive: PathBuf, m: Mutex<Shared> }
    fn fx(loc: Option<Location>) -> Fx {
        let t = tempfile::tempdir().unwrap();
        let (mac, drive, data) = (t.path().join("mac"), t.path().join("drive"), t.path().join("data"));
        for d in [&mac, &drive, &data] { fs::create_dir_all(d).unwrap(); }
        let config = Config {
            mac_root: mac.clone(),
            drives: vec![Drive { id: "main".into(), name: "D".into(), root: drive.clone() }],
            excludes: Default::default(),
            projects: vec![Project { id: "p".into(), name: "P".into(), logo: None, drive_id: "main".into(), dir: "P".into(),
                repos: vec![Repo { path: "r".into(), steps: vec![], steps_in_worktrees: false }] }],
        };
        let mut state = State::default();
        if let Some(l) = loc { state.repos.insert(repo_key("p", "r"), RepoState { location: l, pending_clean: vec![] }); }
        Fx { _t: t, mac, drive, m: Mutex::new(Shared { data_dir: data, config, state }) }
    }

    #[test] fn unique_id_appends_suffix() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        assert_eq!(unique_id(&sh.config, "Otro"), "otro");
        assert_eq!(unique_id(&sh.config, "P"), "p-2");
        sh.config.projects.push(Project { id: "p-2".into(), name: "x".into(), logo: None, drive_id: "main".into(), dir: "X".into(), repos: vec![] });
        assert_eq!(unique_id(&sh.config, "p"), "p-3");
    }
    #[test] fn save_project_creates_and_rejects_bad_dir() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        let id = do_save_project(&mut sh, &[], None, "P".into(), "Nuevo".into(), None).unwrap();
        assert_eq!(id, "p-2");
        assert!(do_save_project(&mut sh, &[], None, "Q".into(), ".".into(), None).is_err());
        assert!(do_save_project(&mut sh, &[], None, "Q".into(), "../x".into(), None).is_err());
    }
    #[test] fn save_project_rejects_dir_change_with_repo_on_mac() {
        let f = fx(Some(Location::Mac));
        let mut sh = f.m.lock().unwrap();
        assert!(do_save_project(&mut sh, &[], Some("p".into()), "P2".into(), "Otro".into(), None).is_err());
        do_save_project(&mut sh, &[], Some("p".into()), "P2".into(), "P".into(), None).unwrap();
        assert_eq!(sh.config.projects[0].name, "P2");
    }
    #[test] fn save_settings_rejected_with_repo_on_mac() {
        let f = fx(Some(Location::Mac));
        let mut sh = f.m.lock().unwrap();
        let e = do_save_settings(&mut sh, &[], "/a".into(), "N".into(), "/b".into(), Default::default()).unwrap_err();
        assert_eq!(e, "Hay repos en la Mac: devolvelos antes de cambiar los ajustes.");
        assert_eq!(sh.config.mac_root, f.mac);
        sh.state.repos.clear();
        assert!(do_save_settings(&mut sh, &[], "relativa".into(), "N".into(), "/b".into(), Default::default()).is_err());
        do_save_settings(&mut sh, &[], "/a".into(), "N".into(), "/b".into(), Default::default()).unwrap();
        assert_eq!(sh.config.drives[0].root, PathBuf::from("/b"));
    }
    #[test] fn set_repos_rejects_removing_repo_on_mac() {
        let f = fx(Some(Location::Mac));
        fs::create_dir_all(f.mac.join("P/r")).unwrap(); // si no, reconcile lo marcaría Missing
        let mut sh = f.m.lock().unwrap();
        let e = do_set_repos(&mut sh, &[], "p", vec![]).unwrap_err();
        assert_eq!(e, "Primero devolvé r: está en la Mac.");
        assert_eq!(sh.config.projects[0].repos.len(), 1);
        let r = |p: &str| Repo { path: p.into(), steps: vec![], steps_in_worktrees: false };
        do_set_repos(&mut sh, &[], "p", vec![r("r"), r("r"), r("s")]).unwrap();
        assert_eq!(sh.config.projects[0].repos.len(), 2);
        assert!(do_set_repos(&mut sh, &[], "p", vec![r("../x")]).is_err());
        assert!(do_remove_project(&mut sh, &[], "p").is_err());
    }
    #[test] fn resolve_both_keep_drive_requires_drive_copy() {
        let f = fx(Some(Location::Both));
        fs::create_dir_all(f.mac.join("P/r")).unwrap();
        let e = do_resolve_both(&f.m, &[], "p", "r", false).unwrap_err();
        assert!(e.contains("pendrive"), "{e}");
        assert!(f.mac.join("P/r").exists());
        // con la copia del pendrive, la de la Mac se va (a la Papelera) y queda en Drive
        fs::create_dir_all(f.drive.join("P/r")).unwrap();
        // no probamos trash::delete real sobre el sistema: solo el camino de rechazo por cola
        let busy = JobInfo { id: 1, kind: JobKind::Bring, repo: RepoKey { project: "p".into(), repo: "r".into() } };
        assert!(do_resolve_both(&f.m, &[busy], "p", "r", false).is_err());
        assert!(f.mac.join("P/r").exists());
    }
    #[test] fn resolve_both_keep_mac_snapshots_drive_copy() {
        let f = fx(Some(Location::Both));
        fs::create_dir_all(f.drive.join("P/r")).unwrap();
        fs::write(f.drive.join("P/r/a.txt"), "x").unwrap();
        do_resolve_both(&f.m, &[], "p", "r", true).unwrap();
        let sh = f.m.lock().unwrap();
        assert_eq!(sh.state.repos[&repo_key("p", "r")].location, Location::Mac);
        assert!(crate::state::load_snapshot(&sh.data_dir, "p", "r").unwrap().contains_key("a.txt"));
    }
    #[test] fn save_settings_rejected_with_transfer_in_queue() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        let job = |kind| JobInfo { id: 1, kind, repo: RepoKey { project: "p".into(), repo: "r".into() } };
        let e = do_save_settings(&mut sh, &[job(JobKind::Return { use_mac: false })], "/a".into(), "N".into(), "/b".into(), Default::default()).unwrap_err();
        assert_eq!(e, "Hay traslados en curso: esperá a que terminen.");
        // Clean no bloquea
        do_save_settings(&mut sh, &[job(JobKind::Clean)], "/a".into(), "N".into(), "/b".into(), Default::default()).unwrap();
    }
    #[test] fn set_repos_rejected_with_transfer_of_project_in_queue() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        let job = |project: &str| JobInfo { id: 1, kind: JobKind::Bring, repo: RepoKey { project: project.into(), repo: "r".into() } };
        assert!(do_set_repos(&mut sh, &[job("p")], "p", vec![]).is_err());
        assert!(do_remove_project(&mut sh, &[job("p")], "p").is_err());
        assert!(do_save_project(&mut sh, &[job("p")], Some("p".into()), "P".into(), "Otro".into(), None).is_err());
        // un traslado de otro proyecto no bloquea
        do_set_repos(&mut sh, &[job("otro")], "p", vec![]).unwrap();
    }
}
