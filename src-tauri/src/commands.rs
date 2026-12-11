//! Comandos de Tauri: la capa fina entre la UI y el motor. La lógica pura vive en funciones sobre
//! `&mut Shared` (testeables en tempdirs); los comandos solo toman el lock y delegan.
use crate::config::{Config, Project, Repo, Step, Theme, slug};
use crate::drive::{DriveStatus, drive_status};
use crate::engine::{
    Cancel, Excludes, RepoPaths, fsutil::{dir_size, free_bytes, write_atomic}, git::linked_worktrees, guard,
    paths::{check_rel, join_rel}, walk,
};
use crate::events::{Event, JobInfo, JobKind, RepoKey, Sink};
use crate::library::{scan_repos, suggest_steps as suggest};
use crate::setup::{SetupQueue, SetupStatus, expand_steps, resolve_shell_path};
use crate::state::{BranchView, Location, RepoState, delete_repo_data, reconcile, repo_key, save_snapshot};
use crate::worker::{Shared, Worker};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use tauri::State as TauriState;
use trash::macos::{DeleteMethod, TrashContextExtMacos};

const LOG_TAIL: usize = 200 * 1024;

/// Todo lo que los comandos y el watcher comparten; se administra como `Arc<Core>`.
pub struct Core {
    pub admission: Mutex<()>,
    pub shared: Arc<Mutex<Shared>>,
    pub worker: Worker,
    pub setup: Arc<SetupQueue>,
    pub sink: Arc<dyn Sink>,
    /// Avisos del arranque; `get_view` los entrega una sola vez.
    pub notices: Mutex<Vec<String>>,
    /// Mantiene vivo el watcher de `/Volumes`.
    pub watcher: Mutex<Option<notify::RecommendedWatcher>>,
    pub migration_gate: Mutex<()>,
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

#[derive(Clone, Serialize)]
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
    pub name: Option<String>,
    pub location: Location,
    pub steps: Vec<Step>,
    pub steps_in_worktrees: bool,
    pub setup: SetupStatus,
    pub pending_clean: bool,
    pub branch_mac: Option<BranchView>,
    pub branch_drive: Option<BranchView>,
    /// Worktrees registrados en la copia donde está el repo (Mac o pendrive).
    pub worktrees: usize,
}

#[derive(Serialize)]
pub struct ProjectView {
    pub id: String,
    pub drive_id: String,
    pub name: String,
    pub logo: Option<String>,
    pub dir: String,
    pub repos: Vec<RepoView>,
}

#[derive(Serialize)]
pub struct View {
    /// Todavía no hay `config.json`: la UI pide las carpetas una vez.
    pub first_run: bool,
    pub mac_root: String,
    pub mac_free: u64,
    pub drive: DriveView,
    pub drives: Vec<DriveView>,
    pub excludes: Excludes,
    pub theme: Theme,
    pub projects: Vec<ProjectView>,
    pub vault: Vec<VaultItem>,
    pub queue: Vec<JobInfo>,
    pub notices: Vec<String>,
}

#[derive(Serialize)]
pub struct VaultItem {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub has_zip: bool,
    /// `archivar` o `restaurar` si quedó una operación cortada.
    pub pending: Option<String>,
    pub pending_path: Option<String>,
}

/// ZIPs y operaciones cortadas de `penapp/vault`; si no se puede leer, la lista queda vacía.
fn vault_items(sh: &Shared) -> Vec<VaultItem> {
    let Some(drive) = sh.config.drives.first() else { return vec![] };
    let Some((_, vault)) = crate::vault::layout(&sh.config, &drive.id) else { return vec![] };
    // nombre en Vault → (id, nombre visible), para proyectos y repos sueltos
    let mut known: BTreeMap<String, (String, String)> = BTreeMap::new();
    for p in &sh.config.projects {
        for r in &p.repos {
            let id = repo_key(&p.id, &r.path);
            known.insert(crate::vault::vault_file(&id), (id, format!("{} / {}", p.name, r.name.as_deref().unwrap_or(&r.path))));
        }
        known.insert(p.id.clone(), (p.id.clone(), p.name.clone()));
    }
    let mut items: BTreeMap<String, VaultItem> = BTreeMap::new();
    let item = |file: &str| {
        let (id, name) = known.get(file).cloned().unwrap_or_else(|| (file.to_string(), file.to_string()));
        VaultItem { id, name, size: 0, has_zip: false, pending: None, pending_path: None }
    };
    for e in std::fs::read_dir(&vault).into_iter().flatten().flatten() {
        let Some(meta) = e.metadata().ok().filter(|m| m.is_file()) else { continue };
        let Some(id) = e.file_name().into_string().ok().and_then(|n| n.strip_suffix(".zip").filter(|i| !i.starts_with('.')).map(String::from)) else { continue };
        let it = items.entry(id.clone()).or_insert_with(|| item(&id));
        (it.size, it.has_zip) = (meta.len(), true);
    }
    for e in std::fs::read_dir(vault.join(".penapp-pending")).into_iter().flatten().flatten() {
        let Ok(name) = e.file_name().into_string() else { continue };
        let Some((id, kind)) = name.rsplit_once('.').filter(|(_, k)| matches!(*k, "archivar" | "restaurar")) else { continue };
        let it = items.entry(id.into()).or_insert_with(|| item(id));
        it.pending = Some(kind.into());
        it.pending_path = Some(e.path().to_string_lossy().into_owned());
    }
    items.into_values().collect()
}

fn build_view(sh: &Shared, setup: &SetupQueue, queue: Vec<JobInfo>, notices: Vec<String>, branches: &BTreeMap<String, (Option<BranchView>, Option<BranchView>)>) -> Result<View, String> {
    let c = &sh.config;
    let drives: Vec<_> = c.drives.iter().map(|d| {
        let status = drive_status(&d.root);
        DriveView {
            id: d.id.clone(),
            name: d.name.clone(),
            root: d.root.to_string_lossy().into_owned(),
            status,
            free: (status == DriveStatus::Connected).then(|| free_bytes(&d.root).ok()).flatten(),
        }
    }).collect();
    let drive = drives.first().ok_or("No hay ningún disco configurado.")?.clone();
    let mac_free = free_bytes(&c.mac_root).or_else(|_| free_bytes(Path::new("/"))).unwrap_or(0);
    let projects = c
        .projects
        .iter()
        .filter(|p| !c.archived.contains(&p.id))
        .map(|p| ProjectView {
            id: p.id.clone(),
            drive_id: p.drive_id.clone(),
            name: p.name.clone(),
            logo: p.logo.as_ref().map(|l| sh.data_dir.join("logos").join(l).to_string_lossy().into_owned()),
            dir: p.dir.clone(),
            repos: p
                .repos
                .iter()
                .filter(|r| !c.is_archived(&p.id, &r.path))
                .map(|r| {
                    let key = repo_key(&p.id, &r.path);
                    let st = sh.state.repos.get(&key);
                    RepoView {
                        path: r.path.clone(),
                        name: r.name.clone(),
                        location: st.map_or(Location::Missing, |x| x.location),
                        steps: r.steps.clone(),
                        steps_in_worktrees: r.steps_in_worktrees,
                        setup: setup.status(&RepoKey { project: p.id.clone(), repo: r.path.clone() }),
                        pending_clean: st.is_some_and(|x| !x.pending_clean.is_empty()),
                        branch_mac: branches.get(&key).and_then(|b| b.0.clone()),
                        branch_drive: branches.get(&key).and_then(|b| b.1.clone()),
                        worktrees: match (st.map(|x| x.location), sh.config.repo_paths(&p.id, &r.path)) {
                            (Some(Location::Mac), Ok(paths)) => crate::engine::git::worktree_count(&paths.mac),
                            (Some(Location::Drive), Ok(paths)) => crate::engine::git::worktree_count(&paths.drive),
                            _ => 0,
                        },
                    }
                })
                .collect(),
        })
        .collect();
    Ok(View {
        first_run: !sh.data_dir.join("config.json").exists(),
        mac_root: c.mac_root.to_string_lossy().into_owned(),
        mac_free,
        drive,
        drives,
        excludes: c.excludes.clone(),
        theme: c.theme,
        projects,
        vault: vault_items(sh),
        queue,
        notices,
    })
}

// ---------- lógica pura ----------

fn do_reorder_projects(sh: &mut Shared, ids: &[String]) -> Result<(), String> {
    const STALE: &str = "La lista de proyectos cambió o no es válida. Volvé a abrirla para ordenar.";
    let mut active: BTreeMap<_, _> = sh.config.projects.iter()
        .filter(|p| !sh.config.archived.contains(&p.id))
        .map(|p| (&p.id, p))
        .collect();
    let mut cfg = sh.config.clone();
    let mut ids = ids.iter();
    for slot in cfg.projects.iter_mut().filter(|p| !cfg.archived.contains(&p.id)) {
        let id = ids.next().ok_or(STALE)?;
        slot.clone_from(active.remove(id).ok_or(STALE)?);
    }
    if ids.next().is_some() {
        return Err(STALE.into());
    }
    if cfg.projects != sh.config.projects {
        cfg.save(&sh.data_dir).map_err(s)?;
        sh.config = cfg;
    }
    Ok(())
}

fn any_on_mac(sh: &Shared, project: Option<&str>) -> Option<String> {
    sh.config.projects.iter().filter(|p| project.is_none_or(|id| p.id == id)).flat_map(|p| p.repos.iter().map(move |r| (p, r))).find_map(|(p, r)| {
        let st = sh.state.repos.get(&repo_key(&p.id, &r.path))?;
        (st.location == Location::Mac).then(|| r.path.clone())
    })
}

/// Ningún repo prestado ni con copia en la Mac. Con `scope` (id de Vault: `p` o `p/repo`), solo los
/// de ese proyecto o ese repo; sin él, toda la biblioteca (migrar).
fn migration_preflight(sh: &Shared, scope: Option<&str>) -> Result<(), String> {
    let in_scope = |k: &str| scope.is_none_or(|id| if id.contains('/') { k == id } else { k.starts_with(&repo_key(id, "")) });
    if sh.state.repos.iter().any(|(k, r)| in_scope(k) && matches!(r.location, Location::Mac | Location::Both)) {
        return Err(if scope.is_some() {
            "Hay repos prestados o con copias en ambos lados: resolvelos primero.".into()
        } else {
            "Hay repos prestados o con copias en ambos lados: resolvelos antes de migrar.".into()
        });
    }
    for p in &sh.config.projects {
        for r in p.repos.iter().filter(|r| in_scope(&repo_key(&p.id, &r.path))) {
            let paths = sh.config.repo_paths(&p.id, &r.path).map_err(s)?;
            if std::fs::symlink_metadata(&paths.mac).is_ok() {
                return Err(format!("Hay una copia en la Mac: {}.", paths.mac.display()));
            }
        }
    }
    Ok(())
}

fn no_vault_pending(dir: &Path, id: &str, suffixes: &[&str]) -> Result<(), String> {
    for suffix in suffixes {
        let path = dir.join(format!("{id}.{suffix}"));
        match std::fs::symlink_metadata(&path) {
            Ok(_) => return Err(format!("Hay una operación pendiente en {}: usá Reintentar en Vault.", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("No pude comprobar {}: {e}", path.display())),
        }
    }
    Ok(())
}

/// Falla si algún proceso (que no sea PENAPP) tiene archivos abiertos bajo `dir`.
fn no_external_activity(dir: &Path) -> Result<(), String> {
    let out = std::process::Command::new("/usr/sbin/lsof")
        .args(["+c", "0", "-F", "pcn", "+D"])
        .arg(dir)
        .output().map_err(|e| format!("No pude comprobar procesos abiertos en {}: {e}", dir.display()))?;
    if !out.stderr.is_empty() || !matches!(out.status.code(), Some(0 | 1)) {
        return Err(format!("No pude comprobar procesos abiertos en {}: {}", dir.display(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    if !parse_lsof(&String::from_utf8_lossy(&out.stdout), std::process::id() as i32).is_empty() {
        return Err(format!("Cerrá los procesos que usan {} antes de continuar.", dir.display()));
    }
    Ok(())
}

/// `project` es la carpeta que se archiva (el proyecto o uno de sus repos); `file`, su nombre en Vault.
struct VaultPaths { project: PathBuf, vault: PathBuf, archive: PathBuf, file: String }

fn vault_paths(sh: &Shared, id: &str) -> Result<VaultPaths, String> {
    // `id` es un proyecto (`p`) o uno de sus repos (`p/ruta`).
    let (pid, repo) = match id.split_once('/') { Some((p, r)) => (p, Some(r)), None => (id, None) };
    check_rel(pid).map_err(s)?;
    if pid == "." {
        return Err("El identificador del proyecto no es válido para Vault.".into());
    }
    let project = sh.config.projects.iter().find(|p| p.id == pid).ok_or("No existe el proyecto.")?;
    if let Some(r) = repo {
        check_rel(r).map_err(s)?;
        if r == "." || project.repos.iter().any(|x| x.path.starts_with(&format!("{r}/"))) {
            return Err("Ese repo ocupa o contiene otros repos del proyecto: archivá el proyecto entero.".into());
        }
        if !project.repos.iter().any(|x| x.path == r) {
            return Err("No existe el repo.".into());
        }
    }
    let drive = sh.config.drives.iter().find(|d| d.id == project.drive_id).ok_or("No existe el pendrive.")?;
    let root = &drive.root;
    let volume = crate::drive::volume_of(root).ok_or("El pendrive no está en /Volumes.")?;
    if root != &volume.join("penapp/workdir") || !is_mountpoint(&volume)? {
        return Err("Conectá y migrá el pendrive antes de usar Vault.".into());
    }
    let volume_fd = std::fs::File::open(&volume).map_err(s)?;
    crate::engine::migration::check_mount(&volume_fd, &volume).map_err(s)?;
    let mac = sh.config.mac_root.join(&project.dir);
    // un repo suelto: su copia en la Mac ya la revisa `migration_preflight`
    if repo.is_none() { match std::fs::symlink_metadata(&mac) {
        Ok(m) if m.is_dir() => {
            if std::fs::read_dir(&mac).map_err(s)?.next().transpose().map_err(s)?.is_some() {
                return Err(format!("Hay archivos del proyecto en la Mac: {}.", mac.display()));
            }
        }
        Ok(_) => return Err(format!("Hay una copia del proyecto en la Mac: {}.", mac.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("No pude comprobar {}: {e}", mac.display())),
    } }
    check_rel(&project.dir).map_err(s)?;
    let path = root.join(&project.dir);
    let path = repo.map_or_else(|| path.clone(), |r| join_rel(&path, r));
    guard(&path, root).map_err(s)?;
    let vault = volume.join("penapp/vault");
    let file = crate::vault::vault_file(id);
    Ok(VaultPaths { project: path, archive: vault.join(format!("{file}.zip")), vault, file })
}

fn vault_common(sh: &Shared, id: &str) -> Result<(), String> {
    if sh.data_dir.join("migration.json").exists() { return Err("Hay una migración pendiente.".into()); }
    migration_preflight(sh, Some(id))
}

/// Tras un archivado confirmado: libera el árbol verificado (si falla solo avisa, el ZIP ya está),
/// marca el proyecto como archivado y lo saca de la biblioteca.
fn finish_archive(sink: &dyn Sink, sh: &mut Shared, id: &str, verified: &Path, file: &str) -> Result<(), String> {
    if let Err(e) = crate::engine::vault::purge_verified(verified, file) {
        sink.emit(Event::Notice { message: format!("Archivado, pero no pude liberar el espacio de {}: {e}. Se purga al reiniciar con el pendrive.", verified.join(file).display()) });
    }
    sh.config.archived.insert(id.into());
    sh.config.save(&sh.data_dir).map_err(|e| format!("Archivado, pero no pude guardar la config ({e}); se corrige al reiniciar."))?;
    resync(sink, sh)
}

fn resync(sink: &dyn Sink, sh: &mut Shared) -> Result<(), String> {
    let warnings = reconcile(&sh.config, &mut sh.state, &sh.data_dir, false);
    sh.state.save(&sh.data_dir).map_err(s)?;
    warnings.into_iter().for_each(|message| sink.emit(Event::Notice { message }));
    sink.emit(Event::ReposChanged);
    Ok(())
}

fn archive_check(p: &Path) -> Result<(), crate::engine::EngineError> {
    no_external_activity(p).map_err(crate::engine::EngineError::Invalid)
}

/// Lo que un job de Vault necesita, tomado bajo el lock; el trabajo pesado corre sin él.
struct VaultJob { paths: VaultPaths, pending: PathBuf, verified: PathBuf, ex: Excludes }

fn vault_job(m: &Mutex<Shared>, id: &str) -> Result<VaultJob, String> {
    let sh = lock(m);
    vault_common(&sh, id)?;
    let paths = vault_paths(&sh, id)?;
    let (pending, verified) = crate::engine::vault::staging_dirs(&paths.vault).map_err(s)?;
    Ok(VaultJob { paths, pending, verified, ex: sh.config.excludes.clone() })
}

fn restore_unlocked(m: &Mutex<Shared>, sink: &dyn Sink, j: &VaultJob, id: &str) -> Result<(), String> {
    let f = &j.paths.file;
    no_vault_pending(&j.pending, f, &["archivar"])?;
    crate::engine::vault::restore_project(&j.paths.archive, &j.paths.project, &j.pending.join(format!("{f}.restaurar"))).map_err(s)?;
    let mut sh = lock(m);
    if sh.config.archived.remove(id) {
        sh.config.save(&sh.data_dir).map_err(|e| format!("Restaurado, pero no pude guardar la config ({e}); se corrige al reiniciar."))?;
    }
    resync(sink, &mut sh)
}

/// Corre un job de Vault desde la cola. Con el job en la cola, los comandos que cambian la
/// config de ese proyecto se niegan (`transfer_in_queue`), así que el ZIP se arma sin el lock.
pub fn run_vault_job(m: &Mutex<Shared>, sink: &dyn Sink, kind: &JobKind, id: &str) -> Result<(), String> {
    let j = vault_job(m, id)?;
    let f = j.paths.file.as_str();
    let cut = j.pending.join(format!("{f}.archivar"));
    match kind {
        JobKind::Archive => {
            no_external_activity(&j.paths.project)?;
            no_vault_pending(&j.pending, f, &["archivar", "restaurar"])?;
            crate::engine::vault::archive_project_checked(&j.paths.project, &j.paths.archive, &cut, &j.verified.join(f), &j.ex, &archive_check).map_err(s)?;
            finish_archive(sink, &mut lock(m), id, &j.verified, f)
        }
        JobKind::Restore => restore_unlocked(m, sink, &j, id),
        // Reanuda una operación cortada: un archivado se completa o vuelve al workdir; una restauración se retoma.
        _ if std::fs::symlink_metadata(&cut).is_ok() => {
            crate::engine::vault::resume_archive(&j.paths.project, &j.paths.archive, &cut, &j.verified.join(f), &j.ex, &archive_check).map_err(s)?;
            let mut sh = lock(m);
            if j.paths.archive.is_file() && std::fs::symlink_metadata(&j.paths.project).is_err() {
                return finish_archive(sink, &mut sh, id, &j.verified, f);
            }
            resync(sink, &mut sh)
        }
        _ if std::fs::symlink_metadata(j.pending.join(format!("{f}.restaurar"))).is_ok() || j.paths.archive.is_file() => restore_unlocked(m, sink, &j, id),
        _ => Err("No hay ninguna operación pendiente de este proyecto.".into()),
    }
}

/// Valida de entrada (para que el error se vea en el acto) y encola el job de Vault.
fn enqueue_vault(c: &Core, kind: JobKind, id: String) -> Result<(), String> {
    {
        let sh = lock(&c.shared);
        vault_common(&sh, &id)?;
        vault_paths(&sh, &id)?;
    }
    let (project, repo) = id.split_once('/').map_or((id.as_str(), ""), |(p, r)| (p, r));
    c.worker.enqueue(kind, RepoKey { project: project.into(), repo: repo.into() }).map(|_| ())
}

fn is_mountpoint(path: &Path) -> Result<bool, String> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(s)?;
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: name es un C string válido y stat apunta a memoria válida.
    if unsafe { libc::statfs(name.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    // SAFETY: statfs inicializó stat al devolver cero.
    let stat = unsafe { stat.assume_init() };
    // SAFETY: f_mntonname es un array NUL-terminated provisto por statfs.
    let mount = unsafe { std::ffi::CStr::from_ptr(stat.f_mntonname.as_ptr()) };
    Ok(mount.to_bytes() == path.as_os_str().as_bytes())
}

/// ¿Hay un Bring/Return (no Clean) en la cola? Con `project`, solo de ese proyecto.
fn transfer_in_queue(queue: &[JobInfo], project: Option<&str>) -> bool {
    queue.iter().any(|j| !matches!(j.kind, JobKind::Clean) && project.is_none_or(|p| j.repo.project == p))
}

/// Error si el repo tiene un Bring/Return en la cola o en curso.
pub fn no_transfer(queue: &[JobInfo], key: &RepoKey) -> Result<(), String> {
    if queue.iter().any(|j| !matches!(j.kind, JobKind::Clean) && j.repo == *key) {
        return Err("Ese repo tiene un traslado en curso.".into());
    }
    Ok(())
}

fn busy_err() -> String {
    "Hay traslados en curso: esperá a que terminen.".into()
}

/// Guarda `cfg` y recién entonces la adopta; reconcilia (sin purgar staging) y guarda el estado.
/// Devuelve los avisos.
fn commit(sh: &mut Shared, cfg: Config) -> Result<Vec<String>, String> {
    cfg.save(&sh.data_dir).map_err(s)?;
    sh.state.branches.retain(|key, _| {
        let Some((project, repo)) = key.split_once('/') else { return false };
        let exists = cfg.projects.iter().any(|p| p.id == project && p.repos.iter().any(|r| r.path == repo));
        match (sh.config.repo_paths(project, repo), cfg.repo_paths(project, repo)) {
            (Ok(old), Ok(new)) => exists && old.mac == new.mac && old.drive == new.drive,
            _ => false,
        }
    });
    sh.config = cfg;
    let Shared { data_dir, config, state } = sh;
    let warns = reconcile(config, state, data_dir, false);
    state.save(data_dir).map_err(s)?;
    Ok(warns)
}

/// Las exclusiones son nombres sueltos; las carpetas se borran del pendrive al traer.
fn check_excludes(ex: &Excludes) -> Result<(), String> {
    for x in ex.dirs.iter().chain(&ex.files) {
        if x.is_empty() || x == "." || x == ".." || x.contains('/') {
            return Err(format!("No se puede excluir `{x}`: tiene que ser un nombre solo, sin `/`."));
        }
        if x == ".git" {
            // carpeta: la historia del repo (se borraría del pendrive); archivo: el enlace de un worktree o submódulo
            return Err("No se puede excluir `.git`: es de git (la historia del repo o el enlace de un worktree).".into());
        }
    }
    if ex.dirs.iter().any(|x| x == ".penapp") {
        return Err("No se puede excluir `.penapp`: es la carpeta de PENAPP.".into());
    }
    Ok(())
}

/// Componentes de rutas relativas unidas, sin vacíos ni `.`, en minúsculas: APFS y exFAT no
/// distinguen mayúsculas, así que `nova` y `Nova` son la misma carpeta.
fn comps(parts: &[&str]) -> Vec<String> {
    parts.iter().flat_map(|p| p.split('/')).filter(|c| !c.is_empty() && *c != ".").map(str::to_lowercase).collect()
}

/// Componentes de una ruta absoluta en minúsculas (ver `comps`).
fn lower(p: &Path) -> Vec<String> {
    p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect()
}

/// Ninguna carpeta de proyecto o de repo puede ser igual a otra ni estar dentro de otra (salvo los
/// repos dentro de su proyecto): se moverían dos veces. El error nombra al que no es `changed`.
fn check_layout(cfg: &Config, changed: &str) -> Result<(), String> {
    if cfg.projects.iter().any(|p| comps(&[&p.dir]).first().is_some_and(|c| c == ".penapp")) {
        return Err("La carpeta `.penapp` es de PENAPP: elegí otra.".into());
    }
    let mut items: Vec<(&Project, Option<&str>, Vec<String>)> = Vec::new();
    for p in &cfg.projects {
        items.push((p, None, comps(&[&p.dir])));
        items.extend(p.repos.iter().map(|r| (p, Some(r.path.as_str()), comps(&[&p.dir, &r.path]))));
    }
    for (i, a) in items.iter().enumerate() {
        for b in &items[i + 1..] {
            let own = a.0.id == b.0.id && (a.1.is_none() || b.1.is_none());
            if own || !(a.2.starts_with(&b.2) || b.2.starts_with(&a.2)) {
                continue;
            }
            let (p, r) = if b.0.id == changed { (a.0, a.1) } else { (b.0, b.1) };
            return Err(match r {
                Some(r) => format!("Esa carpeta ya la usa {}/{r}.", p.name),
                None => format!("Esa carpeta ya la usa {}.", p.name),
            });
        }
    }
    Ok(())
}

/// Un repo prestado (en la Mac) cuya copia es `mac`, la contiene o está dentro de ella.
fn lent_overlapping(sh: &Shared, mac: &Path) -> Option<String> {
    let mac = lower(mac);
    sh.config.projects.iter().flat_map(|p| p.repos.iter().map(move |r| (p, r))).find_map(|(p, r)| {
        let lent = sh.state.repos.get(&repo_key(&p.id, &r.path))?.location == Location::Mac;
        let m = lower(&sh.config.repo_paths(&p.id, &r.path).ok()?.mac);
        (lent && (m.starts_with(&mac) || mac.starts_with(&m))).then(|| format!("{}/{}", p.name, r.path))
    })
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
    let (mac, drive) = (PathBuf::from(mac_root), PathBuf::from(drive_root));
    let plain = |p: &Path| p.is_absolute() && !p.components().any(|c| matches!(c, Component::ParentDir));
    if !plain(&mac) || !plain(&drive) {
        return Err("Las carpetas de la Mac y del pendrive tienen que ser rutas absolutas (sin `..`).".into());
    }
    if mac.starts_with(&drive) || drive.starts_with(&mac) {
        return Err("La carpeta de la Mac y la del pendrive no pueden ser la misma ni estar una dentro de la otra.".into());
    }
    check_excludes(&excludes)?;
    let mut cfg = sh.config.clone();
    let d = cfg.drives.first_mut().ok_or("No hay ningún disco configurado.")?;
    d.name = drive_name;
    d.root = drive;
    cfg.mac_root = mac;
    cfg.excludes = excludes;
    commit(sh, cfg)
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
    let mut cfg = sh.config.clone();
    if let Some(p) = cfg.projects.iter_mut().find(|p| p.id == id) {
        p.name = name;
        p.dir = dir;
    } else {
        let drive_id = cfg.drives.first().ok_or("No hay ningún disco configurado.")?.id.clone();
        cfg.projects.push(Project { id: id.clone(), name, logo: None, drive_id, dir, repos: vec![] });
    }
    check_layout(&cfg, &id)?;
    if let Some(src) = logo_src {
        let logo = copy_logo(&sh.data_dir, &id, &src)?;
        if let Some(p) = cfg.projects.iter_mut().find(|p| p.id == id) {
            p.logo = Some(logo);
        }
    }
    commit(sh, cfg)?;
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
    let mut cfg = sh.config.clone();
    cfg.projects.retain(|p| p.id != id);
    commit(sh, cfg)
}

pub fn do_set_repos(sh: &mut Shared, queue: &[JobInfo], id: &str, repos: Vec<Repo>) -> Result<Vec<String>, String> {
    if transfer_in_queue(queue, Some(id)) {
        return Err(busy_err());
    }
    let mut seen = std::collections::HashSet::new();
    // Los repos en Vault no tienen carpeta (un escaneo no los ve): se conservan para poder restaurarlos.
    let archived = sh.config.projects.iter().find(|p| p.id == id).into_iter()
        .flat_map(|p| p.repos.iter().filter(|r| sh.config.archived.contains(&repo_key(id, &r.path))).cloned());
    let repos: Vec<Repo> = repos.into_iter().chain(archived.collect::<Vec<_>>()).filter(|r| seen.insert(r.path.clone()))
        .map(|r| Repo { name: r.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(Into::into), ..r })
        .collect();
    for r in &repos {
        check_rel(&r.path).map_err(s)?;
        r.steps.iter().try_for_each(|st| check_rel(&st.dir)).map_err(s)?;
    }
    on_mac_among_removed(sh, id, &repos)?;
    let mut cfg = sh.config.clone();
    let p = cfg.projects.iter_mut().find(|p| p.id == id).ok_or_else(|| format!("No existe el proyecto {id}"))?;
    p.repos = repos;
    check_layout(&cfg, id)?;
    commit(sh, cfg)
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
        if let Some(who) = lent_overlapping(&sh, &p.mac) {
            return Err(format!("No mando {} a la Papelera: ahí está la copia prestada de {who}. Devolvela primero.", p.mac.display()));
        }
        // NSFileManager y no Finder: sin osascript no hay pedido de permiso que trabe todo bajo el lock.
        let mut bin = trash::TrashContext::default();
        bin.set_delete_method(DeleteMethod::NsFileManager);
        bin.delete(&p.mac).map_err(|e| format!("No pude mandar {} a la Papelera: {e}", p.mac.display()))?;
        delete_repo_data(&sh.data_dir, project, repo).map_err(s)?;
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
    let _gate = core.admission.lock().unwrap_or_else(|e| e.into_inner());
    let (warns, clean, connected) = {
        let mut guard_sh = lock(&core.shared);
        let sh = &mut *guard_sh;
        if sh.data_dir.join("migration.json").exists() {
            core.notice("Hay una migración pendiente: no se reconciliaron los repos.".into());
            return;
        }
        let mut synced = vec![];
        if crate::vault::sync_archived(&mut sh.config) {
            synced.extend(sh.config.save(&sh.data_dir).err().map(|e| e.to_string()));
        }
        let mut warns = reconcile(&sh.config, &mut sh.state, &sh.data_dir, false);
        warns.extend(synced);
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

/// `warp://action/new_tab?path=…` con la ruta codificada: Warp abre una pestaña en esa carpeta.
fn warp_url(dir: &Path) -> String {
    let mut out = String::from("warp://action/new_tab?path=");
    for &b in dir.as_os_str().as_encoded_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ---------- comandos ----------

type Cx<'a> = TauriState<'a, Arc<Core>>;

async fn blocking_any<T: Send + 'static>(core: Cx<'_>, f: impl FnOnce(&Core) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let c = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || f(&c)).await.map_err(s)?
}

async fn blocking<T: Send + 'static>(core: Cx<'_>, f: impl FnOnce(&Core) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    blocking_any(core, move |c| {
        let _gate = c.migration_gate.lock().unwrap_or_else(|e| e.into_inner());
        if lock(&c.shared).data_dir.join("migration.json").exists() {
            return Err("Hay una migración pendiente; reiniciá PENAPP con el pendrive conectado.".into());
        }
        f(c)
    }).await
}

fn notify_repos(c: &Core, warns: Vec<String>) {
    warns.into_iter().for_each(|w| c.notice(w));
    c.sink.emit(Event::ReposChanged);
}

#[tauri::command]
pub async fn get_view(core: Cx<'_>) -> Result<View, String> {
    blocking_any(core, |c| {
        let config = lock(&c.shared).config.clone();
        let mut results = Vec::new();
        for p in config.projects.iter().filter(|p| !config.archived.contains(&p.id)) {
            for r in p.repos.iter().filter(|r| !config.is_archived(&p.id, &r.path)) {
                if let Ok(paths) = config.repo_paths(&p.id, &r.path) {
                    let mac = crate::engine::git::branch(&paths.mac, || c.setup.shell_path()).map_err(|_| ());
                    let drive = if paths.drive_root.is_dir() {
                        crate::engine::git::branch(&paths.drive, || c.setup.shell_path()).map_err(|_| ())
                    } else {
                        Err(())
                    };
                    results.push((p.id.clone(), r.path.clone(), paths, mac, drive));
                }
            }
        }
        let queue = c.worker.queue(); // antes de `shared`: `with_idle` toma la cola y después `shared`
        let mut notices = std::mem::take(&mut *c.notices.lock().unwrap_or_else(|e| e.into_inner()));
        let mut sh = lock(&c.shared);
        let before = sh.state.branches.clone();
        let mut branches = BTreeMap::new();
        for (project, repo, paths, mac, drive) in results {
            if !sh.config.projects.iter().any(|p| p.id == project && p.repos.iter().any(|r| r.path == repo)) { continue; }
            let Ok(current) = sh.config.repo_paths(&project, &repo) else { continue };
            if current.mac != paths.mac || current.drive != paths.drive { continue; }
            let key = repo_key(&project, &repo);
            let m = sh.state.branch_view(&key, true, mac);
            let d = sh.state.branch_view(&key, false, drive);
            branches.insert(key, (m, d));
        }
        if sh.state.branches != before {
            if let Err(e) = sh.state.save(&sh.data_dir) {
                notices.push(format!("No pude guardar las últimas ramas: {e}"));
            }
        }
        build_view(&sh, &c.setup, queue, notices, &branches)
    })
    .await
}

#[tauri::command]
pub async fn migrate_drive(core: Cx<'_>) -> Result<(), String> {
    blocking_any(core, |c| {
        let _gate = c.migration_gate.lock().unwrap_or_else(|e| e.into_inner());
        c.worker.with_idle(|sh| {
            if c.setup.busy() { return Err("Hay preparaciones en curso.".into()); }
            migration_preflight(sh, None)?;
            let root = &sh.config.drives.first().ok_or("No hay disco configurado.")?.root;
            if sh.data_dir.join("migration.json").exists() && (!root.is_dir() || root.ends_with("penapp/workdir")) {
                crate::migration::recover(&sh.data_dir, &mut sh.config).map_err(s)?;
            } else {
            let volume = crate::drive::volume_of(root).ok_or("La carpeta anterior no está dentro de /Volumes.")?;
            if crate::drive::drive_status(root) != DriveStatus::Connected || !is_mountpoint(&volume)? {
                return Err("Conectá el pendrive antes de migrar.".into());
            }
            crate::migration::migrate(&sh.data_dir, &mut sh.config, &volume).map_err(s)?;
            }
            let warnings = reconcile(&sh.config, &mut sh.state, &sh.data_dir, false);
            sh.state.save(&sh.data_dir).map_err(s)?;
            notify_repos(c, warnings);
            Ok(())
        })?;
        c.sink.emit(Event::DriveChanged);
        Ok(())
    }).await
}

#[tauri::command]
pub async fn archive_project(core: Cx<'_>, id: String) -> Result<(), String> {
    blocking(core, move |c| enqueue_vault(c, JobKind::Archive, id)).await
}

#[tauri::command]
pub async fn retry_vault_op(core: Cx<'_>, id: String) -> Result<(), String> {
    blocking(core, move |c| enqueue_vault(c, JobKind::VaultRetry, id)).await
}

#[tauri::command]
pub async fn restore_project(core: Cx<'_>, id: String) -> Result<(), String> {
    blocking(core, move |c| enqueue_vault(c, JobKind::Restore, id)).await
}

#[tauri::command]
pub async fn save_settings(core: Cx<'_>, mac_root: String, drive_name: String, drive_root: String, excludes: Excludes) -> Result<(), String> {
    blocking(core, move |c| {
        let _gate = c.admission.lock().unwrap_or_else(|e| e.into_inner());
        let queue = c.worker.queue();
        let w = do_save_settings(&mut lock(&c.shared), &queue, mac_root, drive_name, drive_root, excludes)?;
        notify_repos(c, w);
        c.sink.emit(Event::DriveChanged);
        Ok(())
    })
    .await
}

pub fn native_theme(t: Theme) -> Option<tauri::Theme> {
    match t {
        Theme::Auto => None,
        Theme::Light => Some(tauri::Theme::Light),
        Theme::Dark => Some(tauri::Theme::Dark),
    }
}

/// Aparte de `save_settings`: cambiar el tema no depende de dónde estén los repos.
#[tauri::command]
pub async fn set_theme(core: Cx<'_>, window: tauri::Window, theme: Theme) -> Result<(), String> {
    window.set_theme(native_theme(theme)).map_err(s)?;
    blocking(core, move |c| {
        let mut sh = lock(&c.shared);
        let mut cfg = sh.config.clone();
        cfg.theme = theme;
        cfg.save(&sh.data_dir).map_err(s)?;
        sh.config = cfg;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn save_project(core: Cx<'_>, id: Option<String>, name: String, dir: String, logo_src: Option<String>) -> Result<String, String> {
    blocking(core, move |c| {
        let _gate = c.admission.lock().unwrap_or_else(|e| e.into_inner());
        let queue = c.worker.queue();
        let id = do_save_project(&mut lock(&c.shared), &queue, id, name, dir, logo_src)?;
        notify_repos(c, vec![]);
        Ok(id)
    })
    .await
}

#[tauri::command]
pub async fn reorder_projects(core: Cx<'_>, ids: Vec<String>) -> Result<(), String> {
    blocking(core, move |c| {
        do_reorder_projects(&mut lock(&c.shared), &ids)?;
        notify_repos(c, vec![]);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn remove_project(core: Cx<'_>, id: String) -> Result<(), String> {
    blocking(core, move |c| {
        let _gate = c.admission.lock().unwrap_or_else(|e| e.into_inner());
        let queue = c.worker.queue();
        let w = do_remove_project(&mut lock(&c.shared), &queue, &id)?;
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
        let _gate = c.admission.lock().unwrap_or_else(|e| e.into_inner());
        let queue = c.worker.queue();
        let w = do_set_repos(&mut lock(&c.shared), &queue, &id, repos)?;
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
        let _gate = c.admission.lock().unwrap_or_else(|e| e.into_inner());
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
        let _gate = c.admission.lock().unwrap_or_else(|e| e.into_inner());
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
        let key = RepoKey { project: project.clone(), repo: repo.clone() };
        // La preparación escribe en M: nunca mientras se trae o se devuelve ese repo.
        no_transfer(&c.worker.queue(), &key)?;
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
        c.worker.enqueue_setup(key, expand_steps(&p.mac, &r.steps, r.steps_in_worktrees, &wts))?;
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

#[tauri::command]
/// Abre la carpeta del repo (de la Mac o del pendrive) en Finder o en una pestaña de Warp.
pub async fn open_in(core: Cx<'_>, project: String, repo: String, mac: bool, finder: bool) -> Result<(), String> {
    blocking(core, move |c| {
        let p = paths_of(&lock(&c.shared), &project, &repo)?;
        let dir = if mac { p.mac } else { p.drive };
        if !dir.is_dir() {
            return Err(format!("No encuentro {}.", dir.display()));
        }
        let arg = if finder { dir.into_os_string() } else { warp_url(&dir).into() };
        let ok = std::process::Command::new("/usr/bin/open").arg(arg).status().is_ok_and(|st| st.success());
        match (ok, finder) {
            (true, _) => Ok(()),
            (false, true) => Err("No pude abrir Finder.".into()),
            (false, false) => Err("No pude abrir Warp. ¿Está instalado?".into()),
        }
    })
    .await
}

#[tauri::command]
pub async fn list_worktrees(core: Cx<'_>, project: String, repo: String, mac: bool) -> Result<Vec<crate::engine::git::Worktree>, String> {
    blocking(core, move |c| {
        let p = paths_of(&lock(&c.shared), &project, &repo)?;
        crate::engine::git::worktrees(if mac { &p.mac } else { &p.drive }).map_err(s)
    })
    .await
}

#[tauri::command]
pub async fn remove_worktree(core: Cx<'_>, project: String, repo: String, mac: bool, path: String) -> Result<(), String> {
    blocking(core, move |c| {
        if c.setup.busy() { return Err("Hay preparaciones en curso.".into()); }
        c.worker.with_idle(|sh| {
            let p = paths_of(sh, &project, &repo)?;
            let (dir, root) = if mac { (p.mac, p.mac_root) } else { (p.drive, p.drive_root) };
            crate::engine::git::remove_worktree(&dir, &root, &path).map_err(s)
        })?;
        c.sink.emit(Event::ReposChanged);
        Ok(())
    })
    .await
}

#[tauri::command]
/// Enlaza `~/.local/bin/pen` a la app instalada en /Applications.
pub async fn install_cli(core: Cx<'_>) -> Result<String, String> {
    blocking_any(core, |c| {
        let exe = std::env::current_exe().map_err(s)?;
        if !exe.starts_with("/Applications") || !exe.to_string_lossy().contains(".app/Contents/MacOS/") {
            return Err("Instalá PENAPP en /Applications antes de instalar el comando pen.".into());
        }
        let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("No se encontró HOME.")?;
        crate::cli::install_pen(&exe, &home.join(".local/bin"), c.setup.shell_path())
    })
    .await
}

/// Carpeta que `git clone` crearía para `url` (`…/repo.git` → `repo`).
fn clone_dir_name(url: &str) -> Option<&str> {
    let tail = url.trim().trim_end_matches('/').rsplit(['/', ':']).next()?;
    let name = tail.strip_suffix(".git").unwrap_or(tail);
    (!name.is_empty() && name != "." && name != "..").then_some(name)
}

#[tauri::command]
/// Clona `url` adentro de la carpeta del proyecto, en la Mac o en el pendrive. Devuelve la ruta del repo.
pub async fn clone_repo(core: Cx<'_>, id: String, url: String, mac: bool) -> Result<String, String> {
    blocking(core, move |c| {
        let name = clone_dir_name(&url).ok_or("Esa URL no parece de un repo de git.")?.to_string();
        let i = scan_inputs(&lock(&c.shared), &id)?;
        if !mac && !i.drive_ok {
            return Err("Conectá el pendrive para clonar ahí.".into());
        }
        let dir = if mac { i.mac_dir } else { i.drive_dir };
        let dest = dir.join(&name);
        guard(&dest, &dir).map_err(s)?;
        if dest.exists() {
            return Err(format!("Ya existe {}.", dest.display()));
        }
        let out = std::process::Command::new("git")
            .args(["clone", "--", url.trim()])
            .arg(&dest)
            .env("PATH", resolve_shell_path())
            .env("GIT_TERMINAL_PROMPT", "0") // sin terminal: que falle en vez de quedarse esperando una contraseña
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("No pude correr git: {e}"))?;
        if !out.status.success() {
            return Err(format!("Falló git clone: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(name)
    })
    .await
}

#[tauri::command]
/// Abre en Finder la carpeta donde están todos los proyectos (de la Mac o del pendrive).
pub async fn open_root(core: Cx<'_>, mac: bool) -> Result<(), String> {
    blocking(core, move |c| {
        let cfg = &lock(&c.shared).config;
        let dir = if mac { cfg.mac_root.clone() } else { cfg.drives.first().map(|d| d.root.clone()).ok_or("No hay ningún disco configurado.")? };
        if !dir.is_dir() {
            return Err(format!("No encuentro {}.", dir.display()));
        }
        let ok = std::process::Command::new("/usr/bin/open").arg(&dir).status().is_ok_and(|st| st.success());
        if ok { Ok(()) } else { Err("No pude abrir Finder.".into()) }
    })
    .await
}

/// `/Volumes/<disco>` que contiene `root`; `None` si no está en un disco externo.
fn volume_of(root: &Path) -> Option<PathBuf> {
    let mut c = root.components();
    match (c.next(), c.next(), c.next()) {
        (Some(Component::RootDir), Some(Component::Normal(v)), Some(Component::Normal(name))) if v == "Volumes" => {
            Some(Path::new("/Volumes").join(name))
        }
        _ => None,
    }
}

/// Disco del pendrive, si la cola no lo está usando.
fn drive_volume(c: &Core) -> Result<PathBuf, String> {
    if !c.worker.queue().is_empty() {
        return Err("Hay traslados o limpiezas en curso: esperá a que terminen para expulsar.".into());
    }
    let root = lock(&c.shared).config.drives.first().map(|d| d.root.clone()).ok_or("No hay ningún disco configurado.")?;
    volume_of(&root).ok_or_else(|| format!("{} no está en un disco externo.", root.display()))
}

fn eject(vol: &Path) -> Result<(), String> {
    let out = std::process::Command::new("/usr/sbin/diskutil")
        .arg("eject")
        .arg(vol)
        .output()
        .map_err(|e| format!("No pude correr diskutil: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let why = [&out.stderr, &out.stdout].map(|b| String::from_utf8_lossy(b).trim().to_string()).into_iter().find(|t| !t.is_empty()).unwrap_or_default();
    Err(format!("No pude expulsar {} ({why}). ¿Hay una terminal, un editor o Finder abiertos ahí?", vol.display()))
}

/// Un proceso con algo abierto en el disco; `path`: el primero que tiene abierto (suele ser su carpeta).
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Holder {
    pub pid: i32,
    pub name: String,
    pub path: Option<String>,
}

/// Lee la salida de `lsof -F pcn`, sin contar `me` ni pids que no sean de un proceso común.
fn parse_lsof(out: &str, me: i32) -> Vec<Holder> {
    let mut v: Vec<Holder> = vec![];
    let mut cur = false;
    for line in out.lines() {
        match line.split_at_checked(1) {
            Some(("p", pid)) => {
                let pid = pid.parse::<i32>().ok().filter(|&p| p > 1 && p != me);
                cur = pid.is_some();
                v.extend(pid.map(|pid| Holder { pid, name: String::new(), path: None }));
            }
            Some(("c", name)) if cur => v.last_mut().into_iter().for_each(|h| h.name = name.into()),
            Some(("n", path)) if cur => v.last_mut().filter(|h| h.path.is_none()).into_iter().for_each(|h| h.path = Some(path.into())),
            _ => {}
        }
    }
    v
}

/// Procesos del usuario con algo abierto en `vol` (los de otros usuarios lsof no los ve).
fn holders(vol: &Path) -> Result<Vec<Holder>, String> {
    // lsof sale con 1 cuando no encuentra nada: alcanza con lo que escribió
    let out = std::process::Command::new("/usr/sbin/lsof")
        .args(["+c", "0", "-F", "pcn", "+f", "--"])
        .arg(vol)
        .output()
        .map_err(|e| format!("No pude correr lsof: {e}"))?;
    Ok(parse_lsof(&String::from_utf8_lossy(&out.stdout), std::process::id() as i32))
}

/// SIGTERM; a los que siguen vivos a los 3 s, SIGKILL.
fn terminate(pids: &[i32]) {
    // SAFETY: kill(2) con pids > 1 ya filtrados (nunca 0 ni -1, que irían a grupos o a todos).
    let send = |p: i32, sig| unsafe { libc::kill(p, sig) };
    let alive = |pids: &[i32]| pids.iter().copied().filter(|&p| send(p, 0) == 0).collect::<Vec<_>>();
    let wait = |pids: &[i32], tries| {
        for _ in 0..tries {
            if alive(pids).is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    };
    pids.iter().for_each(|&p| _ = send(p, libc::SIGTERM));
    wait(pids, 30);
    alive(pids).into_iter().for_each(|p| _ = send(p, libc::SIGKILL));
    wait(pids, 20);
}

#[tauri::command]
/// Expulsa el disco del pendrive (como Finder), si la cola no lo está usando.
pub async fn eject_drive(core: Cx<'_>) -> Result<(), String> {
    blocking(core, |c| eject(&drive_volume(c)?)).await
}

#[tauri::command]
/// Los procesos que no dejan expulsar el pendrive.
pub async fn drive_holders(core: Cx<'_>) -> Result<Vec<Holder>, String> {
    blocking(core, |c| holders(&drive_volume(c)?)).await
}

#[tauri::command]
/// Cierra los procesos confirmados y expulsa. Solo se cierran los que siguen usando el disco:
/// nunca un pid cualquiera que llegue de la UI.
pub async fn force_eject(core: Cx<'_>, pids: Vec<i32>) -> Result<(), String> {
    blocking(core, move |c| {
        let vol = drive_volume(c)?;
        let targets: Vec<i32> = holders(&vol)?.into_iter().map(|h| h.pid).filter(|p| pids.contains(p)).collect();
        terminate(&targets);
        eject(&vol)
    })
    .await
}

/// Último release publicado (lo arma `.github/workflows/release.yml`).
const LATEST_APP: &str = "https://github.com/MateoDi9z/pen-app/releases/latest/download/PENAPP-aarch64.app.tar.gz";

/// Página del último release: GitHub redirige a `…/releases/tag/vX.Y.Z` (sin el límite de la API).
const LATEST_TAG: &str = "https://github.com/MateoDi9z/pen-app/releases/latest";

/// `X.Y.Z` de una URL `…/tag/vX.Y.Z`.
fn tag_version(url: &str) -> Option<[u64; 3]> {
    let mut it = url.trim().rsplit_once("/tag/v")?.1.split('.').map(|n| n.parse::<u64>().ok());
    let v = [it.next()??, it.next()??, it.next()??];
    it.next().is_none().then_some(v)
}

#[tauri::command]
/// La versión publicada si es más nueva que la instalada; `None` si ya está la última.
pub async fn check_update(app: tauri::AppHandle, core: Cx<'_>) -> Result<Option<String>, String> {
    let v = &app.package_info().version;
    let cur = [v.major, v.minor, v.patch];
    blocking(core, move |_| {
        let out = std::process::Command::new("/usr/bin/curl")
            .args(["-fsS", "--max-time", "15", "-o", "/dev/null", "-w", "%{redirect_url}", LATEST_TAG])
            .output()
            .map_err(s)?;
        if !out.status.success() {
            return Err("No pude consultar GitHub. ¿Hay internet?".into());
        }
        let latest = tag_version(&String::from_utf8_lossy(&out.stdout)).ok_or("No encuentro la última versión publicada.")?;
        Ok((latest > cur).then(|| latest.map(|n| n.to_string()).join(".")))
    })
    .await
}

/// La `.app` que está corriendo; `None` en desarrollo (`just dev` no corre desde un bundle).
fn running_bundle(exe: &Path) -> Option<PathBuf> {
    exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

/// Baja la última versión al lado de `bundle` (mismo disco) y la cambia por la actual con dos
/// renames: si el segundo falla, la vieja vuelve a su lugar.
fn install_latest(bundle: &Path) -> Result<(), String> {
    let parent = bundle.parent().ok_or("No encuentro dónde está instalada la app.")?;
    let tmp = parent.join(format!(".penapp-update-{}", crate::engine::fsutil::unique_name()));
    std::fs::create_dir(&tmp).map_err(|e| format!("No puedo escribir en {}: {e}", parent.display()))?;
    let res = (|| {
        let ok = std::process::Command::new("/bin/sh")
            .args(["-c", r#"/usr/bin/curl -fsSL "$1" | /usr/bin/tar -xz -C "$2""#, "sh", LATEST_APP])
            .arg(&tmp)
            .status()
            .is_ok_and(|s| s.success());
        let new = tmp.join("PENAPP.app");
        if !ok || !new.join("Contents/MacOS").is_dir() {
            return Err("No pude bajar la versión nueva. ¿Hay internet?".to_string());
        }
        let old = tmp.join("anterior.app");
        std::fs::rename(bundle, &old).map_err(|e| format!("No pude reemplazar la app: {e}"))?;
        if let Err(e) = std::fs::rename(&new, bundle) {
            let _ = std::fs::rename(&old, bundle);
            return Err(format!("No pude reemplazar la app: {e}"));
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&tmp); // con la versión anterior adentro
    res
}

#[tauri::command]
/// Instala la última versión y abre la nueva. Solo con la cola y la preparación quietas.
pub async fn update_app(app: tauri::AppHandle, core: Cx<'_>) -> Result<(), String> {
    let bundle = blocking(core, |c| {
        if !c.worker.queue().is_empty() {
            return Err("Hay traslados en curso: esperá a que terminen para actualizar.".into());
        }
        if c.setup.busy() {
            return Err("Se está preparando un repo: esperá a que termine para actualizar.".into());
        }
        let exe = std::env::current_exe().map_err(s)?;
        let bundle = running_bundle(&exe).ok_or("Solo se actualiza la app instalada, no la de desarrollo.")?;
        install_latest(&bundle)?;
        Ok(bundle)
    })
    .await?;
    std::process::Command::new("/usr/bin/open").arg("-n").arg(&bundle).spawn().map_err(s)?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
/// Lo que ocupan esos repos del proyecto en la Mac o en el pendrive, con dependencias y todo.
pub async fn repos_size(core: Cx<'_>, project: String, repos: Vec<String>, mac: bool) -> Result<u64, String> {
    blocking(core, move |c| {
        let paths = {
            let sh = lock(&c.shared);
            repos.iter().map(|r| paths_of(&sh, &project, r)).collect::<Result<Vec<_>, _>>()?
        };
        Ok(paths.iter().map(|p| dir_size(if mac { &p.mac } else { &p.drive })).sum())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Drive, Project, Repo};
    use crate::state::{Location, RepoState, State, repo_key};
    use std::{fs, path::PathBuf};

    #[test]
    fn migration_refuses_both_or_lent_state() {
        let t = tempfile::tempdir().unwrap();
        let mut sh = Shared { data_dir: t.path().to_path_buf(), config: Config::default(), state: State::default() };
        sh.state.repos.insert("p/r".into(), RepoState { location: Location::Both, pending_clean: vec![] });
        assert!(migration_preflight(&sh, None).is_err());
        assert!(migration_preflight(&sh, Some("p")).is_err());
        sh.state.repos.get_mut("p/r").unwrap().location = Location::Mac;
        assert!(migration_preflight(&sh, None).is_err());
        // Vault solo mira su proyecto o su repo: un repo prestado de otro no lo frena.
        assert!(migration_preflight(&sh, Some("otro")).is_ok());
        assert!(migration_preflight(&sh, Some("p/r")).is_err());
        assert!(migration_preflight(&sh, Some("p/otro")).is_ok());
    }

    #[test]
    fn ordinary_directory_is_not_a_mounted_volume() {
        let t = tempfile::tempdir().unwrap();
        assert!(!is_mountpoint(&t.path().canonicalize().unwrap()).unwrap());
    }

    #[test]
    fn vault_preflight_refuses_previous_pending_operation() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("p.archivar")).unwrap();
        assert!(no_vault_pending(t.path(), "p", &["archivar"]).is_err());
        assert!(no_vault_pending(t.path(), "p", &["restaurar"]).is_ok());
        assert!(no_vault_pending(t.path(), "otro", &["archivar"]).is_ok());
    }

    #[test]
    fn warp_url_encodes_the_path() {
        assert_eq!(warp_url(Path::new("/Volumes/Mi Disco/año")), "warp://action/new_tab?path=/Volumes/Mi%20Disco/a%C3%B1o");
    }

    struct Fx { _t: tempfile::TempDir, mac: PathBuf, drive: PathBuf, m: Mutex<Shared> }
    fn fx(loc: Option<Location>) -> Fx {
        let t = tempfile::tempdir().unwrap();
        let (mac, drive, data) = (t.path().join("mac"), t.path().join("drive"), t.path().join("data"));
        for d in [&mac, &drive, &data] { fs::create_dir_all(d).unwrap(); }
        let config = Config {
            mac_root: mac.clone(),
            drives: vec![Drive { id: "main".into(), name: "D".into(), root: drive.clone() }],
            excludes: Default::default(),
            theme: Default::default(), archived: Default::default(),
            projects: vec![Project { id: "p".into(), name: "P".into(), logo: None, drive_id: "main".into(), dir: "P".into(),
                repos: vec![Repo { path: "r".into(), name: None, steps: vec![], steps_in_worktrees: false }] }],
        };
        let mut state = State::default();
        if let Some(l) = loc { state.repos.insert(repo_key("p", "r"), RepoState { location: l, pending_clean: vec![] }); }
        Fx { _t: t, mac, drive, m: Mutex::new(Shared { data_dir: data, config, state }) }
    }

    #[test]
    fn view_identifies_the_projects_drive_even_when_disconnected() {
        let f = fx(Some(Location::Mac));
        let mut sh = f.m.lock().unwrap();
        let offline = f.drive.with_file_name("desconectado");
        sh.config.drives.push(Drive { id: "otro".into(), name: "Otro".into(), root: offline.clone() });
        sh.config.projects[0].drive_id = "otro".into();
        let setup = SetupQueue::start(None, sh.data_dir.join("logs"), Arc::new(crate::events::testing::FakeSink::default()));
        let view = build_view(&sh, &setup, vec![], vec![], &BTreeMap::new()).unwrap();
        let json = serde_json::to_value(view).unwrap();
        assert_eq!(json["drive"]["id"], "main");
        assert_eq!(json["drives"][0], json["drive"]);
        assert_eq!(json["drive"]["status"], "connected");
        assert_eq!(json["drives"][1], serde_json::json!({
            "id": "otro", "name": "Otro", "root": offline, "status": "disconnected", "free": null
        }));
        assert_eq!(json["projects"][0]["drive_id"], "otro");
        assert_eq!(json["projects"][0]["repos"][0]["location"], "mac");
    }

    #[test]
    fn changing_repo_directory_forgets_old_branches() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        sh.state.branch_view("p/r", true, Ok(Some("vieja".into())));
        let mut cfg = sh.config.clone();
        cfg.projects[0].dir = "otra".into();
        commit(&mut sh, cfg).unwrap();
        assert!(sh.state.branch_view("p/r", true, Err(())).is_none());
    }

    fn projects_to_reorder(sh: &mut Shared) {
        for id in ["archivado", "nuevo"] {
            sh.config.projects.push(Project {
                id: id.into(), name: id.into(), dir: id.into(), drive_id: "main".into(), logo: None, repos: vec![],
            });
        }
        sh.config.archived.insert("archivado".into());
        sh.config.archived.insert("p/r".into()); // archivar un repo no archiva su proyecto
        sh.config.save(&sh.data_dir).unwrap();
    }

    #[test]
    fn reorder_projects_persists_active_order_and_preserves_archived_slots() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        projects_to_reorder(&mut sh);
        let mut expected = sh.config.clone();
        expected.projects.swap(0, 2);
        do_reorder_projects(&mut sh, &["nuevo".into(), "p".into()]).unwrap();
        assert_eq!(sh.config, expected);
        assert_eq!(Config::load(&sh.data_dir).unwrap(), expected);
    }

    #[test]
    fn reorder_projects_rejects_stale_or_invalid_lists_without_saving() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        projects_to_reorder(&mut sh);
        let before = sh.config.clone();
        for ids in [vec!["nuevo"], vec!["nuevo", "nuevo"], vec!["nuevo", "otro"],
                    vec!["nuevo", "archivado"], vec!["nuevo", "p", "otro"]] {
            let ids: Vec<_> = ids.into_iter().map(String::from).collect();
            assert!(do_reorder_projects(&mut sh, &ids).is_err(), "{ids:?}");
            assert_eq!(sh.config, before);
            assert_eq!(Config::load(&sh.data_dir).unwrap(), before);
        }
    }

    #[test]
    fn reorder_projects_keeps_memory_when_saving_fails() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        projects_to_reorder(&mut sh);
        let before = sh.config.clone();
        sh.data_dir = sh.data_dir.join("config.json"); // un archivo no puede contener la config
        assert!(do_reorder_projects(&mut sh, &["nuevo".into(), "p".into()]).is_err());
        assert_eq!(sh.config, before);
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
        let r = |p: &str| Repo { path: p.into(), name: None, steps: vec![], steps_in_worktrees: false };
        do_set_repos(&mut sh, &[], "p", vec![r("r"), r("r"), r("s")]).unwrap();
        assert_eq!(sh.config.projects[0].repos.len(), 2);
        assert!(do_set_repos(&mut sh, &[], "p", vec![r("../x")]).is_err());
        assert!(do_remove_project(&mut sh, &[], "p").is_err());
    }
    #[test] fn set_repos_keeps_archived_repos() {
        let f = fx(Some(Location::Drive));
        let mut sh = f.m.lock().unwrap();
        sh.config.archived.insert(repo_key("p", "r"));
        let r = |p: &str| Repo { path: p.into(), name: None, steps: vec![], steps_in_worktrees: false };
        do_set_repos(&mut sh, &[], "p", vec![r("s")]).unwrap();
        let paths: Vec<_> = sh.config.projects[0].repos.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(paths, ["s", "r"]);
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
    fn roots(f: &Fx) -> (String, String) {
        (f.mac.to_string_lossy().into_owned(), f.drive.to_string_lossy().into_owned())
    }
    fn ex(dirs: &[&str], files: &[&str]) -> Excludes {
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect();
        Excludes { dirs: v(dirs), files: v(files) }
    }
    #[test] fn save_settings_rejects_dangerous_excludes() {
        let f = fx(None);
        let (mac, drive) = roots(&f);
        let mut sh = f.m.lock().unwrap();
        let bad: [(&[&str], &[&str]); 11] = [
            (&[".git"], &[]), (&[".penapp"], &[]), (&["a/b"], &[]), (&[""], &[]), (&["."], &[]), (&[".."], &[]),
            (&[], &["x/y"]), (&[], &[""]), (&[], &["."]), (&[], &[".."]), (&[], &[".git"]),
        ];
        for (d, fl) in bad {
            let e = do_save_settings(&mut sh, &[], mac.clone(), "D".into(), drive.clone(), ex(d, fl)).unwrap_err();
            assert!(e.starts_with("No se puede excluir `"), "{d:?} {fl:?}: {e}");
        }
        assert_eq!(sh.config.excludes, Excludes::default());
        do_save_settings(&mut sh, &[], mac, "D".into(), drive, ex(&["node_modules", "out"], &[".DS_Store", ".env"])).unwrap();
        assert_eq!(sh.config.excludes, ex(&["node_modules", "out"], &[".DS_Store", ".env"]));
    }
    #[test] fn save_settings_rejects_same_or_nested_roots() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        for (m, d) in [("/a", "/a"), ("/a", "/a/b"), ("/a/b", "/a"), ("/a/", "/a"), ("/a/../b", "/c")] {
            assert!(do_save_settings(&mut sh, &[], m.into(), "N".into(), d.into(), Default::default()).is_err(), "{m} {d}");
        }
        assert_eq!(sh.config.mac_root, f.mac);
        do_save_settings(&mut sh, &[], "/a".into(), "N".into(), "/ab".into(), Default::default()).unwrap();
    }
    #[test] fn save_settings_keeps_config_when_saving_fails() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        fs::write(f.mac.join("archivo"), "x").unwrap();
        sh.data_dir = f.mac.join("archivo/data");
        assert!(do_save_settings(&mut sh, &[], "/a".into(), "N".into(), "/b".into(), Default::default()).is_err());
        assert_eq!(sh.config.mac_root, f.mac);
        assert_eq!(sh.config.drives[0].root, f.drive);
    }
    #[test] fn save_project_rejects_duplicate_or_nested_dir() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        for dir in ["P", "P/", "./P", "P/r", "P/r/x", ".penapp", ".penapp/x"] {
            assert!(do_save_project(&mut sh, &[], None, "Q".into(), dir.into(), None).is_err(), "{dir}");
        }
        assert_eq!(do_save_project(&mut sh, &[], None, "Q".into(), "P".into(), None).unwrap_err(), "Esa carpeta ya la usa P.");
        assert_eq!(sh.config.projects.len(), 1);
        do_save_project(&mut sh, &[], None, "A".into(), "Pa".into(), None).unwrap();
        assert!(do_save_project(&mut sh, &[], Some("p".into()), "P".into(), "Pa/P".into(), None).is_err());
        do_save_project(&mut sh, &[], Some("p".into()), "Otro nombre".into(), "P".into(), None).unwrap();
        assert_eq!(sh.config.projects.len(), 2);
        // APFS y exFAT no distinguen mayúsculas: `nova` es la misma carpeta que `Nova`
        do_save_project(&mut sh, &[], None, "Nova".into(), "Nova".into(), None).unwrap();
        assert_eq!(do_save_project(&mut sh, &[], None, "nova".into(), "nova".into(), None).unwrap_err(), "Esa carpeta ya la usa Nova.");
        assert!(do_save_project(&mut sh, &[], None, "x".into(), "p/R".into(), None).is_err());
        assert!(do_save_project(&mut sh, &[], None, "x".into(), ".PENAPP".into(), None).is_err());
    }
    #[test] fn parse_lsof_reads_processes_and_skips_me_and_odd_pids() {
        let out = "p10\ncnode\nfcwd\nn/Volumes/D/app\nftxt\nn/Volumes/D/app/x\np20\ncme\nfcwd\nn/Volumes/D\np1\nclaunchd\np0\np-1\np30\nczsh\n";
        assert_eq!(parse_lsof(out, 20), vec![
            Holder { pid: 10, name: "node".into(), path: Some("/Volumes/D/app".into()) },
            Holder { pid: 30, name: "zsh".into(), path: None },
        ]);
    }
    #[test] fn running_bundle_only_inside_an_app() {
        assert_eq!(running_bundle(Path::new("/Applications/PENAPP.app/Contents/MacOS/PENAPP")), Some(PathBuf::from("/Applications/PENAPP.app")));
        assert_eq!(running_bundle(Path::new("/x/src-tauri/target/debug/penapp")), None);
    }
    #[test] fn volume_of_takes_the_disk_under_volumes() {
        assert_eq!(volume_of(Path::new("/Volumes/Mi Disco/pruebas/x")), Some(PathBuf::from("/Volumes/Mi Disco")));
        assert_eq!(volume_of(Path::new("/Volumes/Mi Disco")), Some(PathBuf::from("/Volumes/Mi Disco")));
        assert_eq!(volume_of(Path::new("/Volumes")), None);
        assert_eq!(volume_of(Path::new("/Users/x/Volumes/y")), None);
    }
    #[test] fn set_repos_trims_names_and_drops_blank_ones() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        let r = |p: &str, n: &str| Repo { path: p.into(), name: Some(n.into()), steps: vec![], steps_in_worktrees: false };
        do_set_repos(&mut sh, &[], "p", vec![r("r", "  Web  "), r("s", "   ")]).unwrap();
        let names: Vec<_> = sh.config.projects[0].repos.iter().map(|r| r.name.as_deref()).collect();
        assert_eq!(names, [Some("Web"), None]);
    }
    #[test] fn set_repos_rejects_nested_repo_paths() {
        let f = fx(None);
        let mut sh = f.m.lock().unwrap();
        let r = |p: &str| Repo { path: p.into(), name: None, steps: vec![], steps_in_worktrees: false };
        for paths in [vec![".", "web"], vec!["a", "a/b"], vec!["a", "./a"], vec!["a/", "a"]] {
            let e = do_set_repos(&mut sh, &[], "p", paths.iter().map(|x| r(x)).collect()).unwrap_err();
            assert!(e.starts_with("Esa carpeta ya la usa P/"), "{paths:?}: {e}");
        }
        assert_eq!(sh.config.projects[0].repos, vec![r("r")]);
        do_set_repos(&mut sh, &[], "p", vec![r("a"), r("ab"), r("b/c")]).unwrap();
        // una config vieja con dos proyectos en la misma carpeta: no se acepta tocar sus repos
        sh.config.projects.push(Project { id: "q".into(), name: "Q".into(), logo: None, drive_id: "main".into(), dir: "P".into(), repos: vec![] });
        assert_eq!(do_set_repos(&mut sh, &[], "p", vec![r("a")]).unwrap_err(), "Esa carpeta ya la usa Q.");
    }
    #[test] fn resolve_both_refuses_to_trash_a_lent_copy() {
        let f = fx(Some(Location::Both));
        fs::create_dir_all(f.drive.join("P/r")).unwrap();
        {
            let mut sh = f.m.lock().unwrap();
            sh.config.projects.push(Project { id: "q".into(), name: "Q".into(), logo: None, drive_id: "main".into(), dir: "P".into(),
                repos: vec![Repo { path: ".".into(), name: None, steps: vec![], steps_in_worktrees: false }] });
            sh.state.repos.insert(repo_key("q", "."), RepoState { location: Location::Mac, pending_clean: vec![] });
        }
        // sin la copia de la Mac todavía: nunca llega a la Papelera aunque falte el chequeo
        let e = do_resolve_both(&f.m, &[], "p", "r", false).unwrap_err();
        assert!(e.contains("Q/."), "{e}");
        fs::create_dir_all(f.mac.join("P/r")).unwrap();
        let e = do_resolve_both(&f.m, &[], "p", "r", false).unwrap_err();
        assert!(e.contains("Q/."), "{e}");
        assert!(f.mac.join("P/r").exists());
        assert_eq!(f.m.lock().unwrap().state.repos[&repo_key("p", "r")].location, Location::Both);
    }
    #[test] fn resolve_both_refuses_lent_copy_differing_only_in_case() {
        let f = fx(Some(Location::Both));
        fs::create_dir_all(f.drive.join("P/r")).unwrap();
        {
            let mut sh = f.m.lock().unwrap();
            sh.config.projects.push(Project { id: "q".into(), name: "Q".into(), logo: None, drive_id: "main".into(), dir: "p".into(),
                repos: vec![Repo { path: "R".into(), name: None, steps: vec![], steps_in_worktrees: false }] });
            sh.state.repos.insert(repo_key("q", "R"), RepoState { location: Location::Mac, pending_clean: vec![] });
        }
        // primero sin la carpeta de la Mac: aunque faltara el chequeo, nada llega a la Papelera
        let e = do_resolve_both(&f.m, &[], "p", "r", false).unwrap_err();
        assert!(e.contains("Q/R"), "{e}");
        fs::create_dir_all(f.mac.join("P/r")).unwrap();
        let e = do_resolve_both(&f.m, &[], "p", "r", false).unwrap_err();
        assert!(e.contains("Q/R"), "{e}");
        assert!(f.mac.join("P/r").exists());
    }
    #[test] fn retry_setup_refused_while_repo_has_a_transfer() {
        let k = RepoKey { project: "p".into(), repo: "r".into() };
        let job = |kind, repo: &str| JobInfo { id: 1, kind, repo: RepoKey { project: "p".into(), repo: repo.into() } };
        assert_eq!(no_transfer(&[job(JobKind::Bring, "r")], &k).unwrap_err(), "Ese repo tiene un traslado en curso.");
        assert!(no_transfer(&[job(JobKind::Return { use_mac: true }, "r")], &k).is_err());
        no_transfer(&[job(JobKind::Clean, "r"), job(JobKind::Bring, "otro")], &k).unwrap();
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

    #[test]
    fn clone_dir_name_like_git() {
        assert_eq!(clone_dir_name("https://github.com/u/repo.git"), Some("repo"));
        assert_eq!(clone_dir_name(" https://github.com/u/repo/ "), Some("repo"));
        assert_eq!(clone_dir_name("git@github.com:u/repo.git"), Some("repo"));
        assert_eq!(clone_dir_name("git@host:repo"), Some("repo"));
        assert_eq!(clone_dir_name("https://github.com/u/.."), None);
        assert_eq!(clone_dir_name("https://github.com/u/.git"), None);
        assert_eq!(clone_dir_name(""), None);
    }

    #[test]
    fn tag_version_from_redirect() {
        assert_eq!(tag_version("https://github.com/o/r/releases/tag/v0.12.3\n"), Some([0, 12, 3]));
        assert_eq!(tag_version("https://github.com/o/r/releases/tag/v1.2"), None);
        assert_eq!(tag_version("https://github.com/o/r/releases/tag/v1.2.3-beta"), None);
        assert_eq!(tag_version("https://github.com/o/r/releases"), None);
        assert_eq!(tag_version(""), None);
        assert!(tag_version("…/tag/v0.10.0").unwrap() > [0, 9, 9]); // por número, no por texto
    }
}
