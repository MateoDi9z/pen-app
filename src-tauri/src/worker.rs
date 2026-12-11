//! Cola de transferencias: un hilo, de a un job; duerme en un Condvar cuando no hay trabajo.
use crate::config::{Config, Repo};
use crate::engine::{
    self, Cancel, ConflictPolicy, EngineError, Phase, Progress, RepoPaths, ReturnOutcome,
    fsutil::{free_bytes, human_bytes}, paths::join_rel,
};
use crate::events::{Event, JobInfo, JobKind, JobResult, RepoKey, Sink};
use crate::setup::{SetupQueue, SetupStatus, expand_steps};
use crate::state::{Location, RepoState, State, delete_repo_data, load_snapshot, repo_key, save_snapshot};
use std::collections::VecDeque;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const LOW_SPACE: u64 = 5 * 1024 * 1024 * 1024;

pub struct Shared {
    pub data_dir: PathBuf,
    pub config: Config,
    pub state: State,
}

#[derive(Default)]
struct Queues {
    normal: VecDeque<JobInfo>,
    low: VecDeque<JobInfo>,
    /// (job, cancelación, desalojado por una transferencia)
    current: Option<(JobInfo, Cancel, bool)>,
    next_id: u64,
    shutdown: bool,
    waiters: HashMap<u64, Sender<(JobResult, Vec<String>)>>,
    notices: HashMap<u64, Vec<String>>,
    cli_jobs: HashSet<u64>,
}

impl Queues {
    fn list(&self) -> Vec<JobInfo> {
        self.current.iter().map(|c| c.0.clone()).chain(self.normal.iter().cloned()).chain(self.low.iter().cloned()).collect()
    }
}

struct Inner {
    q: Mutex<Queues>,
    cv: Condvar,
    shared: Arc<Mutex<Shared>>,
    sink: Arc<dyn Sink>,
    setup: Arc<SetupQueue>,
}

pub struct Worker(Arc<Inner>);

/// Todo lo que un job necesita, copiado bajo el lock para no retenerlo durante la copia.
struct Ctx {
    p: RepoPaths,
    ex: engine::Excludes,
    drive_name: String,
    /// "Proyecto/repo" para los avisos.
    label: String,
    repo: Repo,
    stored: Option<RepoState>,
    data_dir: PathBuf,
}

fn is_transfer(k: &JobKind) -> bool {
    !matches!(k, JobKind::Clean)
}

fn is_vault(k: &JobKind) -> bool {
    matches!(k, JobKind::Archive | JobKind::Restore | JobKind::VaultRetry)
}

fn timestamp() -> String {
    // SAFETY: `tm` se inicializa en cero (válido para libc::tm); localtime_r y strftime escriben
    // solo dentro de `tm` y `buf`, y strftime devuelve cuántos bytes escribió (< buf.len()).
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return "sin-fecha".into();
        }
        let mut buf = [0 as libc::c_char; 32];
        let n = libc::strftime(buf.as_mut_ptr(), buf.len(), c"%Y-%m-%d_%H-%M-%S".as_ptr(), &tm);
        let bytes = std::slice::from_raw_parts(buf.as_ptr() as *const u8, n);
        String::from_utf8_lossy(bytes).into_owned()
    }
}

impl Worker {
    pub fn start(shared: Arc<Mutex<Shared>>, sink: Arc<dyn Sink>, setup: Arc<SetupQueue>) -> Worker {
        let inner = Arc::new(Inner { q: Mutex::default(), cv: Condvar::new(), shared, sink, setup });
        let t = inner.clone();
        std::thread::spawn(move || t.run_loop());
        Worker(inner)
    }

    pub fn enqueue(&self, kind: JobKind, repo: RepoKey) -> std::result::Result<u64, String> {
        self.0.enqueue(kind, repo, None)
    }

    pub fn enqueue_cli(&self, kind: JobKind, repo: RepoKey) -> std::result::Result<Receiver<(JobResult, Vec<String>)>, String> {
        let (tx, rx) = mpsc::channel();
        self.0.enqueue(kind, repo, Some(tx))?;
        Ok(rx)
    }

    pub fn enqueue_setup(&self, repo: RepoKey, runs: Vec<(PathBuf, String)>) -> std::result::Result<(), String> {
        let q = self.0.lock_q();
        if q.list().iter().any(|job| is_transfer(&job.kind) && job.repo == repo) {
            return Err("Ese repo tiene un traslado en curso.".into());
        }
        self.0.setup.enqueue(repo, runs);
        Ok(())
    }

    pub fn cancel_current(&self) {
        if let Some((_, c, _)) = &self.0.lock_q().current {
            c.cancel();
        }
    }

    pub fn remove(&self, id: u64) {
        let mut q = self.0.lock_q();
        let before = q.normal.len() + q.low.len();
        q.normal.retain(|j| j.id != id);
        q.low.retain(|j| j.id != id);
        if q.normal.len() + q.low.len() != before {
            if let Some(tx) = q.waiters.remove(&id) { let _ = tx.send((JobResult::Cancelled, vec![])); }
            q.cli_jobs.remove(&id);
            self.0.queue_changed(&q);
            self.0.cv.notify_all();
        }
    }

    pub fn queue(&self) -> Vec<JobInfo> {
        self.0.lock_q().list()
    }

    pub fn with_idle<T>(&self, f: impl FnOnce(&mut Shared) -> Result<T, String>) -> Result<T, String> {
        let q = self.0.lock_q();
        if !q.list().is_empty() {
            return Err("Hay traslados o limpiezas en curso.".into());
        }
        let mut shared = self.0.lock_shared();
        f(&mut shared)
    }

    pub fn wait_idle(&self) {
        let mut q = self.0.lock_q();
        while q.current.is_some() || !q.normal.is_empty() || !q.low.is_empty() {
            q = self.0.cv.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.0.lock_q().shutdown = true;
        self.0.cv.notify_all();
    }
}

impl Inner {
    fn lock_q(&self) -> MutexGuard<'_, Queues> {
        self.q.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn queue_changed(&self, q: &Queues) {
        self.sink.emit(Event::QueueChanged { queue: q.list() });
    }

    fn notice(&self, message: String) {
        let mut q = self.lock_q();
        if let Some(id) = q.current.as_ref().map(|c| c.0.id)
            && q.waiters.contains_key(&id) {
            q.notices.entry(id).or_default().push(message.clone());
        }
        drop(q);
        self.sink.emit(Event::Notice { message });
    }

    fn enqueue(&self, kind: JobKind, repo: RepoKey, waiter: Option<Sender<(JobResult, Vec<String>)>>) -> std::result::Result<u64, String> {
        let mut q = self.lock_q();
        // Un job de Vault (de un proyecto, `repo` vacío, o de un repo) no convive con jobs de lo que
        // mueve, ni al revés.
        let clash = |j: &JobInfo| j.repo.project == repo.project && is_vault(&j.kind) != is_vault(&kind)
            && (j.repo.repo.is_empty() || repo.repo.is_empty() || j.repo.repo == repo.repo);
        if q.list().iter().any(clash) {
            return Err("Hay otro trabajo en la cola para eso: esperá a que termine.".into());
        }
        if is_transfer(&kind) {
            let same = |j: &JobInfo| is_transfer(&j.kind) && j.repo == repo;
            if q.normal.iter().any(same) || q.current.as_ref().is_some_and(|c| same(&c.0)) {
                return Err("Ese repo ya está en la cola.".into());
            }
            if let Some((j, cancel, preempted)) = &mut q.current
                && !is_transfer(&j.kind)
            {
                *preempted = true;
                cancel.cancel();
            }
        } else if let Some(j) = q.low.iter().find(|j| j.repo == repo) {
            return Ok(j.id);
        }
        q.next_id += 1;
        let info = JobInfo { id: q.next_id, kind, repo };
        let id = info.id;
        if let Some(waiter) = waiter {
            q.waiters.insert(id, waiter);
            q.cli_jobs.insert(id);
        }
        if is_transfer(&info.kind) { q.normal.push_back(info) } else { q.low.push_back(info) }
        self.queue_changed(&q);
        self.cv.notify_all();
        Ok(id)
    }

    fn run_loop(&self) {
        loop {
            let (info, cancel, cli) = {
                let mut q = self.lock_q();
                loop {
                    if q.shutdown {
                        return;
                    }
                    if let Some(info) = q.normal.pop_front().or_else(|| q.low.pop_front()) {
                        let cancel = Cancel::default();
                        q.current = Some((info.clone(), cancel.clone(), false));
                        self.queue_changed(&q);
                        let cli = q.cli_jobs.contains(&info.id);
                        break (info, cancel, cli);
                    }
                    q = self.cv.wait(q).unwrap_or_else(|e| e.into_inner());
                }
            };
            self.sink.emit(Event::JobStarted { job: info.clone() });
            let result = self.run_job(&info, &cancel, cli);
            let mut q = self.lock_q();
            let preempted = q.current.take().is_some_and(|c| c.2);
            if preempted && matches!(info.kind, JobKind::Clean) {
                q.low.push_front(info);
            } else {
                let notices = q.notices.remove(&info.id).unwrap_or_default();
                if let Some(tx) = q.waiters.remove(&info.id) { let _ = tx.send((result.clone(), notices)); }
                q.cli_jobs.remove(&info.id);
                self.sink.emit(Event::JobFinished { job: info, result });
            }
            self.queue_changed(&q);
            self.cv.notify_all();
        }
    }

    fn context(&self, key: &RepoKey) -> Result<Ctx, String> {
        let sh = self.lock_shared();
        let c = &sh.config;
        let p = c.repo_paths(&key.project, &key.repo).map_err(|e| e.to_string())?;
        let project = c.projects.iter().find(|x| x.id == key.project);
        let repo = project.and_then(|x| x.repos.iter().find(|r| r.path == key.repo));
        let drive = project.and_then(|x| c.drives.iter().find(|d| d.id == x.drive_id));
        let (Some(repo), Some(drive)) = (repo, drive) else {
            return Err(format!("No existe el repo {}/{}", key.project, key.repo));
        };
        // La raíz del disco puede diferir de la guardada en `p` si cambió la config: usamos la de `p`.
        Ok(Ctx {
            p,
            ex: c.excludes.clone(),
            drive_name: drive.name.clone(),
            label: format!("{}/{}", project.map_or(&key.project, |x| &x.name), repo.name.as_deref().unwrap_or(&repo.path)),
            repo: repo.clone(),
            stored: sh.state.repos.get(&repo_key(&key.project, &key.repo)).cloned(),
            data_dir: sh.data_dir.clone(),
        })
    }

    /// Cambia el estado, lo guarda y avisa; un error al guardar es solo un aviso.
    fn update(&self, key: &RepoKey, f: impl FnOnce(&mut RepoState)) {
        let mut sh = self.lock_shared();
        let rs = sh
            .state
            .repos
            .entry(repo_key(&key.project, &key.repo))
            .or_insert(RepoState { location: Location::Drive, pending_clean: vec![] });
        f(rs);
        let saved = sh.state.save(&sh.data_dir);
        drop(sh);
        if let Err(e) = saved {
            self.notice(format!("No pude guardar el estado: {e}"));
        }
        self.sink.emit(Event::ReposChanged);
    }

    fn run_job(&self, job: &JobInfo, cancel: &Cancel, cli: bool) -> JobResult {
        let err = |m: String| JobResult::Error { message: m };
        if is_vault(&job.kind) {
            let id = if job.repo.repo.is_empty() { job.repo.project.clone() } else { repo_key(&job.repo.project, &job.repo.repo) };
            return match crate::commands::run_vault_job(&self.shared, &*self.sink, &job.kind, &id) {
                Ok(()) => JobResult::Ok,
                Err(m) => err(m),
            };
        }
        let cx = match self.context(&job.repo) {
            Ok(c) => c,
            Err(m) => return err(m),
        };
        if cx.stored.as_ref().is_some_and(|s| s.location == Location::Mac) && !cx.p.mac.exists() {
            return err(format!("Falta la copia de la Mac. Revisá {} y abrí la app para recuperar el repo antes de continuar.", cx.p.mac_root.join(".penapp/rescate").display()));
        }
        if !cx.p.drive_root.is_dir() {
            return match job.kind {
                JobKind::Clean => JobResult::Cancelled,
                _ => err(format!("{} no está conectado. Conectalo y reintentá.", cx.drive_name)),
            };
        }
        let progress = self.progress_fn(job);
        let res = match job.kind {
            JobKind::Bring => self.bring(job, &cx, &progress, cancel),
            JobKind::Return { use_mac } => self.give_back(job, &cx, use_mac, cli, &progress, cancel),
            JobKind::Clean => self.clean(job, &cx, cancel),
            // ya corrieron arriba, antes de buscar el repo
            JobKind::Archive | JobKind::Restore | JobKind::VaultRetry => return JobResult::Cancelled,
        };
        match res {
            Ok(r) => r,
            Err(EngineError::Cancelled) => JobResult::Cancelled,
            // Un git que falla porque el pendrive se fue es lo mismo que un error de E/S.
            Err(EngineError::Io { .. } | EngineError::Git(_)) if !cx.p.drive_root.is_dir() => match job.kind {
                JobKind::Bring => err("Se desconectó el pendrive. No se copió nada a la Mac.".into()),
                JobKind::Return { .. } => err("Se desconectó el pendrive. Tu copia en la Mac está intacta: reintentá cuando lo conectes.".into()),
                _ => JobResult::Cancelled,
            },
            Err(e) => err(e.to_string()),
        }
    }

    fn progress_fn(&self, job: &JobInfo) -> impl Fn(&Progress) + Sync + use<> {
        let (sink, job) = (self.sink.clone(), job.clone());
        let last: Mutex<(Instant, Option<Phase>)> = Mutex::new((Instant::now(), None));
        move |p: &Progress| {
            let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
            if l.0.elapsed() >= Duration::from_millis(100) || l.1 != Some(p.phase) || p.files_done == p.files_total {
                *l = (Instant::now(), Some(p.phase));
                sink.emit(Event::Progress { job: job.clone(), progress: p.clone() });
            }
        }
    }

    fn bring(&self, job: &JobInfo, cx: &Ctx, progress: &(dyn Fn(&Progress) + Sync), cancel: &Cancel) -> engine::Result<JobResult> {
        let out = engine::bring(&cx.p, &cx.ex, progress, cancel)?;
        let k = &job.repo;
        if let Err(e) = save_snapshot(&cx.data_dir, &k.project, &k.repo, &out.snapshot) {
            // La copia de la Mac existe pero sin foto: el usuario tiene que elegir qué lado vale.
            self.update(k, |rs| rs.location = Location::Both);
            return Ok(JobResult::Error { message: format!("No pude guardar la foto del repo: {e}") });
        }
        let regen = out.regen_dirs.clone();
        self.update(k, |rs| {
            rs.location = Location::Mac;
            rs.pending_clean = regen;
        });
        for w in out.warnings {
            self.notice(w);
        }
        if let Ok(free) = free_bytes(&cx.p.mac_root)
            && free < LOW_SPACE
        {
            self.notice(format!("Quedan {} libres en la Mac.", human_bytes(free)));
        }
        if !cx.repo.steps.is_empty() {
            let wts = engine::git::linked_worktrees(&cx.p.mac, &out.snapshot).unwrap_or_default();
            self.setup.enqueue(k.clone(), expand_steps(&cx.p.mac, &cx.repo.steps, cx.repo.steps_in_worktrees, &wts));
        }
        if !out.regen_dirs.is_empty() {
            let _ = self.enqueue(JobKind::Clean, k.clone(), None);
        }
        Ok(JobResult::Ok)
    }

    fn give_back(&self, job: &JobInfo, cx: &Ctx, use_mac: bool, cli: bool, progress: &(dyn Fn(&Progress) + Sync), cancel: &Cancel) -> engine::Result<JobResult> {
        let k = &job.repo;
        if cx.stored.as_ref().map(|s| s.location) != Some(Location::Mac) {
            return Ok(JobResult::Error { message: "Ese repo no está en la Mac.".into() });
        }
        if matches!(self.setup.status(k), SetupStatus::Queued | SetupStatus::Running { .. }) {
            if cli {
                return Ok(JobResult::Error { message: "La preparación sigue en curso; esperá a que termine antes de devolver.".into() });
            }
            self.setup.cancel(k);
            for _ in 0..200 {
                if !matches!(self.setup.status(k), SetupStatus::Running { .. }) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let base = load_snapshot(&cx.data_dir, &k.project, &k.repo)?;
        let backup_dir = join_rel(&cx.p.drive_root.join(".penapp").join("conflictos").join(&k.project), &k.repo).join(timestamp());
        let policy = if use_mac { ConflictPolicy::UseMac } else { ConflictPolicy::Stop };
        match engine::give_back(&cx.p, &base, &cx.ex, policy, &backup_dir, progress, cancel)? {
            ReturnOutcome::Conflicts(conflicts) => Ok(JobResult::Conflicts { conflicts }),
            ReturnOutcome::Done { warnings } => {
                self.update(k, |rs| {
                    rs.location = Location::Drive;
                    rs.pending_clean.clear();
                });
                if let Err(e) = delete_repo_data(&cx.data_dir, &k.project, &k.repo) {
                    self.notice(format!("No pude borrar la foto del repo: {e}"));
                }
                for w in warnings {
                    self.notice(w);
                }
                // En el mismo hilo de la cola: ningún otro devolver usa la papelera mientras se vacía.
                let trash = cx.p.mac_root.join(".penapp").join("trash/verified");
                progress(&Progress { phase: Phase::Deleting, files_done: 0, files_total: 0, bytes_done: 0, bytes_total: 0 });
                match engine::purge_dir_contents(&trash, &cx.p.mac_root) {
                    Ok(()) => self.notice(format!("✓ {}: volvió al pendrive y se borró de la Mac.", cx.label)),
                    Err(e) => self.notice(format!(
                        "{} volvió al pendrive, pero no pude borrar todo de la Mac ({e}). Quedó en {}: se vuelve a intentar en la próxima devolución.",
                        cx.label,
                        trash.display()
                    )),
                }
                Ok(JobResult::Ok)
            }
        }
    }

    fn clean(&self, job: &JobInfo, cx: &Ctx, cancel: &Cancel) -> engine::Result<JobResult> {
        let pending = cx.stored.as_ref().map(|s| s.pending_clean.clone()).unwrap_or_default();
        let res = engine::clean_regen(&cx.p, &cx.ex, &pending, cancel);
        if matches!(res, Err(EngineError::Io { .. })) && !cx.p.drive_root.is_dir() {
            return res.map(|_| JobResult::Ok); // pendrive ido: pending_clean queda como estaba
        }
        let left: Vec<String> = pending.into_iter().filter(|d| cx.p.drive.join(d).symlink_metadata().is_ok()).collect();
        self.update(&job.repo, |rs| rs.pending_clean = left);
        res.map(|_| JobResult::Ok)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Drive, Project, Repo};
    use crate::engine::testutil::write;
    use crate::events::testing::FakeSink;
    use crate::events::{Event, JobKind, JobResult, RepoKey};
    use crate::state::{Location, RepoState, State};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct T {
        _tmp: tempfile::TempDir,
        shared: Arc<Mutex<Shared>>,
        sink: Arc<FakeSink>,
        worker: Worker,
        drive: PathBuf,
        mac: PathBuf,
        data: PathBuf,
    }

    fn key(r: &str) -> RepoKey {
        RepoKey { project: "p".into(), repo: r.into() }
    }

    fn setup(repos: &[&str]) -> T {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (mac, drive, data) = (root.join("mac"), root.join("drive"), root.join("data"));
        std::fs::create_dir_all(&mac).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let mut state = State::default();
        for r in repos {
            write(&drive, &format!("P/{r}/a.txt"), "uno");
            write(&drive, &format!("P/{r}/node_modules/x/y.js"), "dep");
            state.repos.insert(format!("p/{r}"), RepoState { location: Location::Drive, pending_clean: vec![] });
        }
        let config = Config {
            mac_root: mac.clone(),
            drives: vec![Drive { id: "main".into(), name: "Pendrive".into(), root: drive.clone() }],
            excludes: Default::default(), theme: Default::default(), archived: Default::default(),
            projects: vec![Project {
                id: "p".into(),
                name: "P".into(),
                logo: None,
                drive_id: "main".into(),
                dir: "P".into(),
                repos: repos.iter().map(|r| Repo { path: r.to_string(), name: None, steps: vec![], steps_in_worktrees: false }).collect(),
            }],
        };
        let shared = Arc::new(Mutex::new(Shared { data_dir: data.clone(), config, state }));
        let sink = Arc::new(FakeSink::default());
        let setup = Arc::new(crate::setup::SetupQueue::start(Some(std::env::var("PATH").unwrap_or_default()), root.join("logs"), sink.clone()));
        let worker = Worker::start(shared.clone(), sink.clone(), setup);
        T { _tmp: tmp, shared, sink, worker, drive: drive.join("P"), mac: mac.join("P"), data }
    }

    fn finished(sink: &FakeSink) -> Vec<(JobInfo, JobResult)> {
        sink.events()
            .into_iter()
            .filter_map(|e| match e {
                Event::JobFinished { job, result } => Some((job, result)),
                _ => None,
            })
            .collect()
    }

    fn wait_finished(sink: &FakeSink, n: usize) {
        let ok = sink.wait_until(Duration::from_secs(20), |ev| {
            ev.iter().filter(|e| matches!(e, Event::JobFinished { .. })).count() >= n
        });
        assert!(ok, "no terminaron {n} jobs: {:?}", finished(sink));
    }

    fn location(t: &T, k: &str) -> Location {
        t.shared.lock().unwrap().state.repos[k].location
    }

    #[test]
    fn vault_job_is_queued_once_and_blocks_jobs_of_its_project() {
        let t = setup(&["core"]);
        let vault = RepoKey { project: "p".into(), repo: String::new() };
        let held = t.shared.lock().unwrap(); // el job queda en curso hasta soltar el lock
        t.worker.enqueue(JobKind::Restore, vault.clone()).unwrap();
        assert!(t.worker.enqueue(JobKind::Restore, vault.clone()).is_err());
        assert!(t.worker.enqueue(JobKind::Bring, key("core")).is_err());
        drop(held);
        wait_finished(&t.sink, 1);
        assert!(matches!(finished(&t.sink)[0].1, JobResult::Error { .. }));
        assert!(t.drive.join("core/a.txt").exists());
        t.worker.enqueue(JobKind::Bring, key("core")).unwrap();
    }

    #[test]
    fn repo_vault_job_blocks_only_its_repo() {
        let t = setup(&["core", "web"]);
        let held = t.shared.lock().unwrap();
        t.worker.enqueue(JobKind::Archive, key("core")).unwrap();
        assert!(t.worker.enqueue(JobKind::Bring, key("core")).is_err());
        t.worker.enqueue(JobKind::Bring, key("web")).unwrap(); // otro repo del proyecto sigue libre
        // el del proyecto entero choca con el traslado de web
        assert!(t.worker.enqueue(JobKind::Archive, RepoKey { project: "p".into(), repo: String::new() }).is_err());
        drop(held);
        wait_finished(&t.sink, 2);
        let done = finished(&t.sink);
        assert!(matches!(done[0].1, JobResult::Error { .. }));
        assert!(t.drive.join("core/a.txt").exists());
    }

    #[test]
    fn bring_job_lends_repo_and_schedules_clean() {
        let t = setup(&["core"]);
        t.worker.enqueue(JobKind::Bring, key("core")).unwrap();
        wait_finished(&t.sink, 2);
        assert_eq!(location(&t, "p/core"), Location::Mac);
        assert!(!t.drive.join("core/node_modules").exists());
        assert!(t.mac.join("core/a.txt").exists());
        assert!(t.shared.lock().unwrap().state.repos["p/core"].pending_clean.is_empty());
        assert!(finished(&t.sink).iter().all(|(_, r)| *r == JobResult::Ok));
    }

    #[test]
    fn return_job_with_conflict_keeps_repo_on_mac() {
        let t = setup(&["core"]);
        t.worker.enqueue(JobKind::Bring, key("core")).unwrap();
        wait_finished(&t.sink, 2);
        write(&t.mac, "core/a.txt", "mac");
        write(&t.drive, "core/a.txt", "drive!");
        t.worker.enqueue(JobKind::Return { use_mac: false }, key("core")).unwrap();
        wait_finished(&t.sink, 3);
        let last = finished(&t.sink).pop().unwrap().1;
        assert!(matches!(last, JobResult::Conflicts { .. }), "{last:?}");
        assert_eq!(location(&t, "p/core"), Location::Mac);
    }

    #[test]
    fn return_job_moves_repo_back_and_clears_state() {
        let t = setup(&["core"]);
        let legacy = t.mac.parent().unwrap().join(".penapp/trash/antiguo");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("único"), "no borrar").unwrap();
        t.worker.enqueue(JobKind::Bring, key("core")).unwrap();
        wait_finished(&t.sink, 2);
        write(&t.mac, "core/a.txt", "editado");
        t.worker.enqueue(JobKind::Return { use_mac: false }, key("core")).unwrap();
        wait_finished(&t.sink, 3);
        assert_eq!(finished(&t.sink).pop().unwrap().1, JobResult::Ok);
        assert_eq!(location(&t, "p/core"), Location::Drive);
        assert_eq!(std::fs::read_to_string(t.drive.join("core/a.txt")).unwrap(), "editado");
        assert!(!t.mac.join("core").exists());
        assert!(!t.data.join("snapshots/p/core/snapshot.json").exists());
        // la papelera se vacía antes de terminar el job, y se avisa
        let trash = t.mac.parent().unwrap().join(".penapp/trash");
        assert_eq!(std::fs::read_to_string(legacy.join("único")).unwrap(), "no borrar");
        assert_eq!(std::fs::read_dir(trash.join("verified")).unwrap().count(), 0);
        let ev = t.sink.events();
        assert!(ev.iter().any(|e| matches!(e, Event::Progress { progress, .. } if progress.phase == engine::Phase::Deleting)));
        assert!(ev.iter().any(|e| matches!(e, Event::Notice { message } if message == "✓ P/core: volvió al pendrive y se borró de la Mac.")), "{ev:?}");
    }

    #[test]
    fn job_with_disconnected_drive_fails_cleanly() {
        let t = setup(&["core"]);
        t.shared.lock().unwrap().config.drives[0].root = t.data.join("no-existe");
        t.worker.enqueue(JobKind::Bring, key("core")).unwrap();
        wait_finished(&t.sink, 1);
        let last = finished(&t.sink).pop().unwrap().1;
        assert!(matches!(&last, JobResult::Error { message } if message.contains("no está conectado")), "{last:?}");
    }

    #[test]
    fn enqueue_rejects_duplicate_repo() {
        let t = setup(&["core"]);
        t.worker.enqueue(JobKind::Bring, key("core")).unwrap();
        assert!(t.worker.enqueue(JobKind::Return { use_mac: false }, key("core")).is_err());
    }

    #[test]
    fn removing_queued_cli_job_notifies_waiter() {
        let t = setup(&["core"]);
        let worker = Worker(Arc::new(Inner {
            q: Mutex::default(), cv: Condvar::new(), shared: t.shared.clone(),
            sink: t.sink.clone(), setup: t.worker.0.setup.clone(),
        }));
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let mut q = worker.0.lock_q();
            q.normal.push_back(JobInfo { id: 123, kind: JobKind::Bring, repo: key("core") });
            q.waiters.insert(123, tx);
            q.cli_jobs.insert(123);
        }
        worker.remove(123);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap().0, JobResult::Cancelled);
    }

    #[test]
    fn clean_runs_after_pending_transfers() {
        let t = setup(&["a", "b"]);
        t.worker.enqueue(JobKind::Bring, key("a")).unwrap();
        t.worker.enqueue(JobKind::Bring, key("b")).unwrap();
        wait_finished(&t.sink, 4);
        let order: Vec<_> = finished(&t.sink).into_iter().map(|(j, _)| (j.kind, j.repo.repo)).collect();
        assert_eq!(
            order,
            vec![
                (JobKind::Bring, "a".to_string()),
                (JobKind::Bring, "b".to_string()),
                (JobKind::Clean, "a".to_string()),
                (JobKind::Clean, "b".to_string()),
            ]
        );
    }

    fn many_files(dir: &std::path::Path, n: usize) {
        std::fs::create_dir_all(dir).unwrap();
        for i in 0..n {
            std::fs::write(dir.join(format!("f{i}.txt")), "x").unwrap();
        }
    }

    fn started(ev: &[Event], kind: JobKind, repo: &str) -> usize {
        ev.iter()
            .filter(|e| matches!(e, Event::JobStarted { job } if job.kind == kind && job.repo.repo == repo))
            .count()
    }

    #[test]
    fn clean_is_preempted_by_transfer_and_resumes() {
        let t = setup(&["a", "b"]);
        many_files(&t.drive.join("a/node_modules/big"), 10000);
        t.worker.enqueue(JobKind::Bring, key("a")).unwrap();
        assert!(t.sink.wait_until(Duration::from_secs(60), |ev| started(ev, JobKind::Clean, "a") >= 1));
        t.worker.enqueue(JobKind::Bring, key("b")).unwrap();
        let done = t.sink.wait_until(Duration::from_secs(60), |ev| {
            ev.iter().any(|e| matches!(e, Event::JobFinished { job, .. } if job.kind == JobKind::Clean && job.repo.repo == "a"))
        });
        assert!(done);
        let fin = finished(&t.sink);
        let order: Vec<_> = fin.iter().take(3).map(|(j, _)| (j.kind.clone(), j.repo.repo.clone())).collect();
        assert_eq!(
            order,
            vec![
                (JobKind::Bring, "a".to_string()),
                (JobKind::Bring, "b".to_string()),
                (JobKind::Clean, "a".to_string()),
            ]
        );
        assert_eq!(started(&t.sink.events(), JobKind::Clean, "a"), 2);
        let cleans: Vec<_> = fin.iter().filter(|(j, _)| j.kind == JobKind::Clean && j.repo.repo == "a").collect();
        assert_eq!(cleans.len(), 1);
        assert_eq!(cleans[0].1, JobResult::Ok);
        assert!(!t.drive.join("a/node_modules").exists());
        assert!(t.shared.lock().unwrap().state.repos["p/a"].pending_clean.is_empty());
    }

    #[test]
    fn cancel_current_cancels_running_bring() {
        let t = setup(&["core"]);
        many_files(&t.drive.join("core/src"), 2000);
        t.worker.enqueue(JobKind::Bring, key("core")).unwrap();
        let copying = t.sink.wait_until(Duration::from_secs(20), |ev| {
            ev.iter().any(|e| matches!(e, Event::Progress { progress, .. } if progress.phase == engine::Phase::Copying))
        });
        assert!(copying);
        t.worker.cancel_current();
        wait_finished(&t.sink, 1);
        assert_eq!(finished(&t.sink)[0].1, JobResult::Cancelled);
        assert!(!t.mac.join("core").exists());
        assert_eq!(location(&t, "p/core"), Location::Drive);
        let left = std::fs::read_dir(t.mac.parent().unwrap().join(".penapp/incoming")).map(|d| d.count()).unwrap_or(0);
        assert_eq!(left, 0);
    }

    #[test]
    fn remove_drops_queued_job() {
        let t = setup(&["a", "b"]);
        many_files(&t.drive.join("a/src"), 2000);
        t.worker.enqueue(JobKind::Bring, key("a")).unwrap();
        let b = t.worker.enqueue(JobKind::Bring, key("b")).unwrap();
        t.worker.remove(b);
        wait_finished(&t.sink, 1);
        assert!(!t.sink.wait_until(Duration::from_secs(1), |ev| started(ev, JobKind::Bring, "b") > 0));
        assert!(finished(&t.sink).iter().all(|(j, _)| j.repo.repo != "b" || j.kind != JobKind::Bring));
        // la limpieza de A puede quedar pendiente; lo que importa es que B no está
        assert!(t.worker.queue().iter().all(|j| j.repo.repo != "b"));
    }
}
