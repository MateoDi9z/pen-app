use crate::config::Step;
use crate::engine::{Cancel, paths::join_rel};
use crate::events::{Event, RepoKey, Sink};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::io::Read;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
use std::process::Stdio;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

#[cfg(unix)]
const MARK: &str = "__PENAPP__";

#[cfg(unix)]
fn user_shell() -> String {
    let default = if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/sh" };
    std::env::var("SHELL").unwrap_or_else(|_| default.into())
}

/// Texto entre las dos marcas `__PENAPP__`, ignorando el ruido del shell interactivo.
#[cfg(unix)]
pub fn parse_marked_path(out: &str) -> Option<String> {
    let a = out.find(MARK)? + MARK.len();
    let b = a + out[a..].find(MARK)?;
    Some(out[a..b].to_string())
}

#[cfg(unix)]
fn fallback_path() -> String {
    let cur = std::env::var("PATH").unwrap_or_default();
    let home = std::env::var("HOME").unwrap_or_default();
    let homebrew = if cfg!(target_os = "macos") { ":/opt/homebrew/bin" } else { "" };
    format!("{cur}{homebrew}:/usr/local/bin:/usr/bin:/bin:{home}/.cargo/bin:{home}/.bun/bin")
}

/// PATH del shell del usuario (una app de GUI no lo hereda). Timeout 5 s; si falla, un PATH razonable.
pub fn resolve_shell_path() -> String {
    #[cfg(unix)]
    { try_shell_path().unwrap_or_else(fallback_path) }
    #[cfg(windows)]
    { std::env::var("PATH").unwrap_or_default() }
}

#[cfg(unix)]
fn try_shell_path() -> Option<String> {
    let mut child = Command::new(user_shell())
        .arg("-ilc")
        .arg(format!("printf \"{MARK}%s{MARK}\" \"$PATH\""))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    parse_marked_path(&reader.join().ok()?).filter(|p| !p.is_empty())
}

/// Primero todos los pasos en el repo, después en cada worktree; saltea carpetas que no existen.
pub fn expand_steps(repo_dir: &Path, steps: &[Step], in_worktrees: bool, worktrees: &[String]) -> Vec<(PathBuf, String)> {
    let mut bases = vec![repo_dir.to_path_buf()];
    if in_worktrees {
        bases.extend(worktrees.iter().map(|w| repo_dir.join(w)));
    }
    bases
        .iter()
        .flat_map(|b| steps.iter().map(move |s| (join_rel(b, &s.dir), s.cmd.clone())))
        .filter(|(dir, _)| dir.is_dir())
        .collect()
}

pub fn classify_failure(code: Option<i32>, tail: &str, cmd: &str) -> String {
    const LOCKFILE: [&str; 7] = [
        "ERR_PNPM_OUTDATED_LOCKFILE",
        "lockfile had changes, but lockfile is frozen",
        "Your lockfile needs to be updated",
        "can only install packages when your package.json and package-lock.json",
        "needs to be updated but --locked was passed",
        "needs to be updated, but `--locked` was provided",
        "would have been modified by this install",
    ];
    match code {
        Some(127 | 9009) => format!(
            "No encontré `{}`: instalalo o revisá tu PATH",
            cmd.split_whitespace().next().unwrap_or(cmd)
        ),
        _ if LOCKFILE.iter().any(|m| tail.contains(m)) => {
            "El lockfile no coincide con el manifiesto (package.json/Cargo.toml): actualizalo a mano".into()
        }
        Some(n) => format!("Falló `{cmd}` (código {n}). Mirá el log."),
        None => format!("Falló `{cmd}` (terminó por una señal). Mirá el log."),
    }
}

#[cfg(unix)]
fn kill_group(pid: u32, sig: i32) {
    // SAFETY: kill(2) sobre un pgid propio (process_group(0)); no toca memoria.
    unsafe {
        libc::kill(-(pid as i32), sig);
    }
}

#[cfg(windows)]
mod windows {
    use std::{
        io, mem::{size_of, zeroed},
        os::windows::{io::{AsRawHandle, FromRawHandle, OwnedHandle}, process::CommandExt},
        path::PathBuf, process::{Child, Command}, ptr::null,
        thread, time::Duration,
    };
    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next},
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            },
            Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
        },
    };

    pub(super) fn shell(cmd: &str) -> Command {
        let cmd_exe = std::env::var_os("COMSPEC").map(PathBuf::from).filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("SystemRoot").map(|p| PathBuf::from(p).join("System32/cmd.exe")))
            .unwrap_or_else(|| PathBuf::from("cmd.exe"));
        let mut command = Command::new(cmd_exe);
        // /S quita las comillas exteriores; cmd analiza las comillas y operadores internos.
        command.args(["/D", "/S", "/C"]).raw_arg(format!("\"{cmd}\""));
        command.env("PATHEXT", std::env::var_os("PATHEXT").filter(|s| !s.is_empty())
            .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into()));
        command.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
        command
    }

    fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: el handle válido recién creado se cierra una sola vez.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn check(ok: i32) -> io::Result<()> {
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    pub(super) struct Job(OwnedHandle);

    impl Job {
        pub(super) fn new() -> io::Result<Self> {
            // SAFETY: atributos por defecto y job anónimo, sin handles heredables.
            let job = Self(owned(unsafe { CreateJobObjectW(null(), null()) })?);
            // SAFETY: el struct de Win32 acepta cero como valor inicial.
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: el puntero al struct, su tamaño y el handle coinciden con la clase solicitada.
            check(unsafe { SetInformationJobObject(job.0.as_raw_handle(), JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), size_of_val(&limits) as u32) })?;
            Ok(job)
        }

        pub(super) fn start(&self, child: &Child) -> io::Result<()> {
            // SAFETY: ambos handles están abiertos. El shell aún no puede crear descendientes.
            check(unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), child.as_raw_handle()) })?;
            // std expone el handle del proceso, no el del hilo inicial suspendido.
            // SAFETY: TH32CS_SNAPTHREAD consulta los hilos del sistema; ignora el segundo argumento.
            let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
            let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
            // SAFETY: entry tiene el tamaño requerido y pertenece a esta llamada.
            check(unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) })?;
            while entry.th32OwnerProcessID != child.id() {
                entry.dwSize = size_of::<THREADENTRY32>() as u32;
                // SAFETY: mismo handle y buffer que en Thread32First.
                check(unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) })?;
            }
            // SAFETY: el PID del proceso suspendido sigue reservado por su handle.
            let thread = owned(unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) })?;
            // SAFETY: handle abierto con permiso para reanudar el hilo.
            if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(super) fn cancel(&self) -> io::Result<()> {
            // SAFETY: el handle pertenece al job que contiene el shell y sus descendientes.
            check(unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) })?;
            loop {
                let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                // SAFETY: el buffer y tamaño coinciden con la clase solicitada.
                check(unsafe { QueryInformationJobObject(self.0.as_raw_handle(), JobObjectBasicAccountingInformation,
                    (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    size_of_val(&info) as u32, std::ptr::null_mut()) })?;
                if info.ActiveProcesses == 0 { return Ok(()); }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// Corre el shell del sistema con stdout+stderr unidos, línea a línea hacia el log y `on_line`.
pub fn run_step(
    cwd: &Path,
    cmd: &str,
    path_env: &str,
    log: &mut File,
    on_line: &mut dyn FnMut(&str),
    cancel: &Cancel,
) -> std::result::Result<(), String> {
    let io_err = |e: std::io::Error| format!("No pude correr `{cmd}`: {e}");
    if cancel.is_cancelled() {
        return Err("Cancelado".into());
    }
    let _ = writeln!(log, "$ {cmd}   (en {})", cwd.display());
    let (reader, writer) = std::io::pipe().map_err(io_err)?;
    let writer2 = writer.try_clone().map_err(io_err)?;
    #[cfg(unix)]
    let mut command = {
        let mut command = Command::new(user_shell());
        command.arg("-c").arg(cmd).process_group(0);
        command
    };
    #[cfg(windows)]
    let (mut command, job) = (windows::shell(cmd), windows::Job::new().map_err(io_err)?);
    command
        .current_dir(cwd)
        .env("PATH", path_env)
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(writer2);
    let spawned = command.spawn();
    drop(command); // suelta las copias del writer para que llegue el EOF
    let mut child = spawned.map_err(io_err)?;
    #[cfg(windows)]
    if let Err(e) = job.start(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(io_err(e));
    }

    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut r = BufReader::new(reader);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match r.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf).trim_end_matches(['\n', '\r']).to_string();
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut tail: VecDeque<String> = VecDeque::new();
    let mut handle = |line: String, log: &mut File| {
        let _ = writeln!(log, "{line}");
        on_line(&line);
        if tail.len() == 50 {
            tail.pop_front();
        }
        tail.push_back(line);
    };
    let mut disconnected = false;
    let status = loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(l) => handle(l, log),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => disconnected = true,
        }
        if cancel.is_cancelled() {
            #[cfg(unix)]
            {
                kill_group(child.id(), libc::SIGTERM);
                let deadline = Instant::now() + Duration::from_secs(3);
                while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                }
                // El shell puede haber salido mientras sus hijos siguen en el grupo.
                kill_group(child.id(), libc::SIGKILL);
            }
            #[cfg(windows)]
            job.cancel().map_err(io_err)?;
            let _ = child.wait();
            return Err("Cancelado".into());
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {}
            Err(e) => return Err(io_err(e)),
        }
        if disconnected {
            // recv_timeout ya no espera: evita girar en vacío hasta que el hijo termine
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    #[cfg(windows)]
    drop(job);
    // Se junta lo ya escrito; sin join: un nieto en segundo plano puede retener el pipe.
    let deadline = Instant::now() + Duration::from_millis(300);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(l) => handle(l, log),
            Err(_) => break,
        }
    }
    if status.success() {
        Ok(())
    } else {
        let t = tail.iter().map(String::as_str).collect::<Vec<_>>().join("\n");
        Err(classify_failure(status.code(), &t, cmd))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SetupStatus {
    Idle,
    Queued,
    Running { step: usize, total: usize, cmd: String },
    Done,
    /// `step`: el paso que falló (1..=total); 0 si falló antes de empezar.
    Failed { message: String, step: usize, total: usize },
}

type Runs = Vec<(PathBuf, String)>;

#[derive(Default)]
struct State {
    queue: VecDeque<(RepoKey, Runs)>,
    statuses: HashMap<RepoKey, SetupStatus>,
    running: Option<(RepoKey, Cancel)>,
    shutdown: bool,
}

struct Inner {
    state: Mutex<State>,
    cv: Condvar,
    path_env: Option<String>,
    resolved_path: OnceLock<String>,
    logs_dir: PathBuf,
    sink: Arc<dyn Sink>,
}

impl Inner {
    fn shell_path(&self) -> &str {
        self.path_env.as_deref().unwrap_or_else(|| self.resolved_path.get_or_init(resolve_shell_path))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    // Se emite con el lock tomado para que los eventos salgan en el orden de los cambios.
    fn set_status(&self, st: &mut State, repo: &RepoKey, status: SetupStatus) {
        st.statuses.insert(repo.clone(), status.clone());
        self.sink.emit(Event::SetupStatus { repo: repo.clone(), status });
    }

    fn worker(&self) {
        loop {
            let (repo, runs, cancel) = {
                let mut st = self.lock();
                loop {
                    if st.shutdown {
                        return;
                    }
                    if let Some((repo, runs)) = st.queue.pop_front() {
                        let cancel = Cancel::default();
                        st.running = Some((repo.clone(), cancel.clone()));
                        break (repo, runs, cancel);
                    }
                    st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
                }
            };
            let result = self.run_job(&repo, &runs, &cancel);
            let mut st = self.lock();
            st.running = None;
            let status = match result {
                Ok(()) => SetupStatus::Done,
                Err((step, message)) => SetupStatus::Failed { message, step, total: runs.len() },
            };
            self.set_status(&mut st, &repo, status);
            if st.queue.iter().any(|(r, _)| *r == repo) {
                self.set_status(&mut st, &repo, SetupStatus::Queued);
            }
            self.cv.notify_all();
        }
    }

    /// El error lleva el paso en que se cortó (0 si antes de empezar).
    fn run_job(&self, repo: &RepoKey, runs: &Runs, cancel: &Cancel) -> std::result::Result<(), (usize, String)> {
        let log_path = join_rel(&join_rel(&self.logs_dir, &repo.project), &repo.repo).join("setup.log");
        let mut log = log_path
            .parent()
            .map(std::fs::create_dir_all)
            .transpose()
            .and_then(|_| File::create(&log_path))
            .map_err(|e| (0, format!("No pude crear el log: {e}")))?;
        let total = runs.len();
        for (i, (cwd, cmd)) in runs.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err((i, "Cancelado".into()));
            }
            {
                let mut st = self.lock();
                let status = SetupStatus::Running { step: i + 1, total, cmd: cmd.clone() };
                self.set_status(&mut st, repo, status);
            }
            let path_env = self.shell_path();
            let mut buf: Vec<String> = Vec::new();
            let mut last = Instant::now();
            let flush = |buf: &mut Vec<String>| {
                if !buf.is_empty() {
                    self.sink.emit(Event::SetupLog { repo: repo.clone(), lines: std::mem::take(buf) });
                }
            };
            let r = run_step(
                cwd,
                cmd,
                path_env,
                &mut log,
                &mut |line| {
                    buf.push(line.to_string());
                    if last.elapsed() >= Duration::from_millis(100) {
                        flush(&mut buf);
                        last = Instant::now();
                    }
                },
                cancel,
            );
            flush(&mut buf);
            r.map_err(|e| (i + 1, e))?;
        }
        Ok(())
    }
}

/// Cola global de preparación: un hilo, FIFO, de a un paso; duerme en un Condvar cuando no hay trabajo.
pub struct SetupQueue(Arc<Inner>);

impl SetupQueue {
    /// `path_env = None`: se resuelve con el shell del usuario cuando se necesita por primera vez.
    pub fn start(path_env: Option<String>, logs_dir: PathBuf, sink: Arc<dyn Sink>) -> SetupQueue {
        let inner = Arc::new(Inner { state: Mutex::default(), cv: Condvar::new(), path_env, resolved_path: OnceLock::new(), logs_dir, sink });
        let worker = inner.clone();
        std::thread::spawn(move || worker.worker());
        SetupQueue(inner)
    }

    pub fn shell_path(&self) -> &str {
        self.0.shell_path()
    }

    pub fn enqueue(&self, repo: RepoKey, runs: Runs) {
        let mut st = self.0.lock();
        st.queue.retain(|(r, _)| *r != repo);
        if runs.is_empty() {
            self.0.set_status(&mut st, &repo, SetupStatus::Done);
            self.0.cv.notify_all();
            return;
        }
        let is_running = st.running.as_ref().is_some_and(|(r, _)| *r == repo);
        st.queue.push_back((repo.clone(), runs));
        if !is_running {
            self.0.set_status(&mut st, &repo, SetupStatus::Queued);
        }
        self.0.cv.notify_all();
    }

    pub fn cancel(&self, repo: &RepoKey) {
        let mut st = self.0.lock();
        let before = st.queue.len();
        st.queue.retain(|(r, _)| r != repo);
        let removed = st.queue.len() != before;
        match &st.running {
            Some((r, c)) if r == repo => c.cancel(),
            _ if removed => self.0.set_status(&mut st, repo, SetupStatus::Idle),
            _ => {}
        }
        self.0.cv.notify_all();
    }

    /// ¿Hay algo preparándose o en cola?
    pub fn busy(&self) -> bool {
        let st = self.0.lock();
        st.running.is_some() || !st.queue.is_empty()
    }

    pub fn wait_idle(&self) {
        let mut st = self.0.lock();
        while st.running.is_some() || !st.queue.is_empty() {
            st = self.0.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn status(&self, repo: &RepoKey) -> SetupStatus {
        self.0.lock().statuses.get(repo).cloned().unwrap_or(SetupStatus::Idle)
    }
}

impl Drop for SetupQueue {
    fn drop(&mut self) {
        self.0.lock().shutdown = true;
        self.0.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Step;
    use crate::engine::Cancel;
    use crate::events::testing::FakeSink;
    use crate::events::{Event, RepoKey};
    use std::fs::{self, File};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn path_env() -> String {
        std::env::var("PATH").unwrap_or_default()
    }

    #[test]
    #[cfg(unix)]
    fn parse_marked_path_ignores_shell_noise() {
        assert_eq!(parse_marked_path("motd\n__PENAPP__/a:/b__PENAPP__\n").as_deref(), Some("/a:/b"));
        assert_eq!(parse_marked_path("nada"), None);
    }

    #[test]
    fn resolve_shell_path_is_not_empty() {
        assert!(!resolve_shell_path().is_empty());
    }

    #[test]
    fn expand_steps_repo_then_worktrees_skipping_missing_dirs() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().to_path_buf();
        fs::create_dir_all(repo.join("client")).unwrap();
        fs::create_dir_all(repo.join("server")).unwrap();
        fs::create_dir_all(repo.join(".worktrees/wt/client")).unwrap();
        let steps = vec![
            Step { dir: "client".into(), cmd: "bun i".into() },
            Step { dir: "server".into(), cmd: "cargo b".into() },
        ];
        assert_eq!(
            expand_steps(&repo, &steps, true, &[".worktrees/wt".into()]),
            vec![
                (repo.join("client"), "bun i".to_string()),
                (repo.join("server"), "cargo b".to_string()),
                (repo.join(".worktrees/wt/client"), "bun i".to_string()),
            ]
        );
        assert_eq!(expand_steps(&repo, &steps, false, &[".worktrees/wt".into()]).len(), 2);
    }

    fn run(cmd: &str, cancel: &Cancel) -> (Result<(), String>, String, usize) {
        let t = tempfile::tempdir().unwrap();
        let logp = t.path().join("l.log");
        let mut log = File::create(&logp).unwrap();
        let mut n = 0;
        let r = run_step(t.path(), cmd, &path_env(), &mut log, &mut |_| n += 1, cancel);
        (r, fs::read_to_string(&logp).unwrap(), n)
    }

    #[test]
    fn run_step_logs_and_streams_lines() {
        let cmd = if cfg!(windows) { "echo hola& echo chau 1>&2" } else { "echo hola; echo chau 1>&2" };
        let (r, log, n) = run(cmd, &Cancel::default());
        assert!(r.is_ok());
        assert!(log.contains("hola") && log.contains("chau"));
        assert_eq!(n, 2);
    }

    #[test]
    fn run_step_failure_is_classified() {
        let (r, _, _) = run("exit 3", &Cancel::default());
        assert!(r.unwrap_err().contains("código 3"));
    }

    #[test]
    #[cfg(unix)]
    fn run_step_cancel_kills_children_fast() {
        let cancel = Cancel::default();
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            c2.cancel();
        });
        let t0 = Instant::now();
        let (r, _, _) = run("sleep 30 & sleep 30; wait", &cancel);
        assert_eq!(r, Err("Cancelado".to_string()));
        assert!(t0.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn cancel_also_kills_child_that_ignores_term() {
        let t = tempfile::tempdir().unwrap();
        let marker = t.path().join("child-finished");
        let ready = t.path().join("ready");
        let cancel = Cancel::default();
        let c = cancel.clone();
        let ready2 = ready.clone();
        let canceller = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(60);
            while !ready2.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            c.cancel();
        });
        let mut log = File::create(t.path().join("log")).unwrap();
        let cmd = if cfg!(windows) {
            // ping es un proceso hijo de cmd; PowerShell tarda demasiado en arrancar en CI.
            "type nul > ready & ping -n 3 127.0.0.1 > nul & type nul > child-finished".into()
        } else {
            format!("(trap '' TERM; touch '{}'; sleep 2; touch '{}') & wait", ready.display(), marker.display())
        };
        assert_eq!(run_step(t.path(), &cmd, &path_env(), &mut log, &mut |_| {}, &cancel), Err("Cancelado".into()));
        canceller.join().unwrap();
        assert!(ready.exists());
        std::thread::sleep(Duration::from_secs(3));
        assert!(!marker.exists(), "el proceso hijo sobrevivió a la cancelación");
    }

    #[test]
    fn classify_failure_messages() {
        assert_eq!(
            classify_failure(Some(127), "zsh: command not found: yarn", "yarn install --frozen-lockfile"),
            "No encontré `yarn`: instalalo o revisá tu PATH"
        );
        assert!(classify_failure(Some(1), "ERR_PNPM_OUTDATED_LOCKFILE", "pnpm i").contains("lockfile no coincide"));
        let uv = "error: The lockfile at `uv.lock` needs to be updated, but `--locked` was provided.";
        assert!(classify_failure(Some(2), uv, "uv sync --locked").contains("lockfile no coincide"));
        let berry = "YN0028: │ The lockfile would have been modified by this install, which is explicitly forbidden.";
        assert!(classify_failure(Some(1), berry, "yarn install --immutable").contains("lockfile no coincide"));
        assert!(classify_failure(None, "", "x").contains("señal"));
    }

    #[cfg(windows)]
    #[test]
    fn run_step_finds_cmd_script_via_path_and_pathext() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin con espacios");
        fs::create_dir(&bin).unwrap();
        fs::write(bin.join("penapp-test.cmd"), "@echo encontrado\r\n").unwrap();
        let mut log = File::create(t.path().join("log")).unwrap();
        let mut lines = Vec::new();
        run_step(t.path(), "penapp-test", bin.to_str().unwrap(), &mut log,
            &mut |line| lines.push(line.to_owned()), &Cancel::default()).unwrap();
        assert_eq!(lines, ["encontrado"]);
    }

    fn key() -> RepoKey {
        RepoKey { project: "p".into(), repo: "r".into() }
    }

    fn wait_for(q: &SetupQueue, f: impl Fn(&SetupStatus) -> bool, secs: u64) -> SetupStatus {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            let s = q.status(&key());
            if f(&s) || Instant::now() > end {
                return s;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn statuses(sink: &FakeSink) -> Vec<SetupStatus> {
        sink.events()
            .into_iter()
            .filter_map(|e| if let Event::SetupStatus { status, .. } = e { Some(status) } else { None })
            .collect()
    }

    #[test]
    fn queue_runs_in_order_and_stops_on_failure() {
        let t = tempfile::tempdir().unwrap();
        let sink = Arc::new(FakeSink::default());
        let q = SetupQueue::start(Some(path_env()), t.path().join("logs"), sink.clone());
        let cwd: PathBuf = t.path().to_path_buf();
        q.enqueue(key(), vec![(cwd.clone(), "echo 1".into()), (cwd.clone(), "exit 1".into()), (cwd, "echo 3".into())]);
        let s = wait_for(&q, |s| matches!(s, SetupStatus::Failed { .. }), 10);
        assert!(matches!(s, SetupStatus::Failed { .. }), "{s:?}");
        let st = statuses(&sink);
        assert_eq!(st.len(), 4, "{st:?}");
        assert_eq!(st[0], SetupStatus::Queued);
        assert_eq!(st[1], SetupStatus::Running { step: 1, total: 3, cmd: "echo 1".into() });
        assert_eq!(st[2], SetupStatus::Running { step: 2, total: 3, cmd: "exit 1".into() });
        assert!(matches!(st[3], SetupStatus::Failed { step: 2, total: 3, .. }), "{:?}", st[3]);
        let log = fs::read_to_string(t.path().join("logs/p/r/setup.log")).unwrap();
        assert!(log.lines().any(|l| l == "1"));
        assert!(!log.lines().any(|l| l == "3"));
    }

    #[test]
    fn queue_cancel_running_job() {
        let t = tempfile::tempdir().unwrap();
        let sink = Arc::new(FakeSink::default());
        let q = SetupQueue::start(Some(path_env()), t.path().join("logs"), sink.clone());
        let cmd = if cfg!(windows) { "powershell.exe -NoProfile -Command \"Start-Sleep -Seconds 30\"" } else { "sleep 30" };
        q.enqueue(key(), vec![(t.path().to_path_buf(), cmd.into())]);
        wait_for(&q, |s| matches!(s, SetupStatus::Running { .. }), 5);
        q.cancel(&key());
        let s = wait_for(&q, |s| matches!(s, SetupStatus::Failed { .. }), 5);
        assert_eq!(s, SetupStatus::Failed { message: "Cancelado".into(), step: 1, total: 1 });
    }
}
