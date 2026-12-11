//! Exclusión interproceso y transporte local privado.
use std::fs::{self, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use std::thread::JoinHandle;
use std::time::Duration;
use crate::{commands::Core, config::Config, events::{Sink, JobKind, JobResult, RepoKey}, setup::{SetupQueue, SetupStatus}, state::{State, repo_key}, worker::{Shared, Worker}, engine::fsutil::{free_bytes, human_bytes}};
use std::sync::Mutex;

const MAX_MESSAGE: usize = 64 * 1024;

fn directory(data: &Path) -> io::Result<PathBuf> {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    data.canonicalize()?.hash(&mut hash);
    // SAFETY: geteuid no recibe punteros y no modifica memoria.
    let uid = unsafe { libc::geteuid() };
    let dir = PathBuf::from(format!("/tmp/penapp-{uid}-{:016x}", hash.finish()));
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other("El directorio IPC no es privado."));
    }
    Ok(dir)
}

use std::os::unix::fs::DirBuilderExt;

pub struct Owner {
    _lock: File,
    socket: PathBuf,
    data: PathBuf,
}

impl Owner {
    pub fn try_acquire(data: &Path) -> io::Result<Option<Self>> {
        Self::acquire_inner(data, false)
    }

    pub fn acquire(data: &Path) -> io::Result<Self> {
        Self::acquire_inner(data, true)?.ok_or_else(|| io::Error::other("No pude adquirir el lock."))
    }

    fn acquire_inner(data: &Path, wait: bool) -> io::Result<Option<Self>> {
        fs::create_dir_all(data)?;
        let data = data.canonicalize()?;
        let dir = directory(&data)?;
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .mode(0o600).custom_flags(libc::O_NOFOLLOW).open(data.join("runtime.lock"))?;
        if !file.metadata()?.is_file() { return Err(io::Error::other("El lock no es un archivo regular.")); }
        let mode = libc::LOCK_EX | if wait { 0 } else { libc::LOCK_NB };
        // SAFETY: el descriptor pertenece a file y permanece abierto en Owner.
        if unsafe { libc::flock(file.as_raw_fd(), mode) } != 0 {
            let e = io::Error::last_os_error();
            if !wait && e.kind() == io::ErrorKind::WouldBlock { return Ok(None); }
            return Err(e);
        }
        Ok(Some(Self { _lock: file, socket: dir.join("socket"), data }))
    }

    pub fn serve(&self, handler: impl Fn(String) -> String + Send + Sync + 'static) -> io::Result<Server> {
        let lock = self._lock.try_clone()?;
        match fs::remove_file(&self.socket) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let listener = UnixListener::bind(&self.socket)?;
        fs::set_permissions(&self.socket, fs::Permissions::from_mode(0o600))?;
        let stopping = Arc::new(AtomicBool::new(false));
        let flag = stopping.clone();
        let handler = Arc::new(handler);
        let socket = self.socket.clone();
        let thread = std::thread::spawn(move || {
            let mut clients = Vec::new();
            loop {
                let Ok((mut stream, _)) = listener.accept() else { break };
                if flag.load(Ordering::Acquire) {
                    let _ = fs::remove_file(&socket);
                    let _ = listener.set_nonblocking(true);
                }
                let handler = handler.clone();
                clients.retain(|client: &JoinHandle<()>| !client.is_finished());
                clients.push(std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                    if let Ok(message) = read_message(&mut stream) {
                        let _ = write_message(&mut stream, &handler(message));
                    }
                }));
            }
            for client in clients { let _ = client.join(); }
        });
        Ok(Server { _lock: lock, socket: self.socket.clone(), stopping, thread: Some(thread) })
    }
}

pub struct Runtime {
    pub core: Arc<Core>,
    _lock: File,
}

impl Runtime {
    pub fn from_loaded(owner: &Owner, data: PathBuf, config: Config, state: State, sink: Arc<dyn Sink>, notices: Vec<String>) -> io::Result<Self> {
        if owner.data != data.canonicalize()? { return Err(io::Error::other("El lock no corresponde a los datos.")); }
        let setup = Arc::new(SetupQueue::start(None, data.join("logs"), sink.clone()));
        let shared = Arc::new(Mutex::new(Shared { data_dir: data, config, state }));
        let worker = Worker::start(shared.clone(), sink.clone(), setup.clone());
        Ok(Self { core: Arc::new(Core { admission: Mutex::new(()), shared, worker, setup, sink, notices: Mutex::new(notices), watcher: Mutex::new(None), migration_gate: Mutex::new(()) }), _lock: owner._lock.try_clone()? })
    }

    pub fn headless(owner: &Owner, data: &Path, sink: Arc<dyn Sink>) -> io::Result<Self> {
        if owner.data != data.canonicalize()? { return Err(io::Error::other("El lock no corresponde a los datos.")); }
        if !data.join("config.json").is_file() { return Err(io::Error::other("PENAPP todavía no está configurado.")); }
        let mut config = Config::load(data).map_err(io::Error::other)?;
        let mut state = State::load(data).map_err(io::Error::other)?;
        let notices = crate::startup_reconcile(data, &mut config, &mut state).map_err(io::Error::other)?;
        Self::from_loaded(owner, data.to_path_buf(), config, state, sink, notices)
    }

    pub fn wait_idle(&self) {
        self.core.worker.wait_idle();
        self.core.setup.wait_idle();
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.wait_idle();
    }
}

pub struct Server {
    _lock: File,
    socket: PathBuf,
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        let _ = UnixStream::connect(&self.socket);
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
        let _ = fs::remove_file(&self.socket);
    }
}

fn read_message(stream: &mut UnixStream) -> io::Result<String> {
    let mut size = [0; 4];
    stream.read_exact(&mut size)?;
    let len = u32::from_be_bytes(size) as usize;
    if len > MAX_MESSAGE { return Err(io::Error::other("Mensaje IPC demasiado largo.")); }
    let mut buf = vec![0; len];
    stream.read_exact(&mut buf)?;
    String::from_utf8(buf).map_err(|_| io::Error::other("Mensaje IPC inválido."))
}

fn write_message(stream: &mut UnixStream, message: &str) -> io::Result<()> {
    if message.len() > MAX_MESSAGE { return Err(io::Error::other("Mensaje IPC demasiado largo.")); }
    stream.write_all(&(message.len() as u32).to_be_bytes())?;
    stream.write_all(message.as_bytes())
}

pub fn request(data: &Path, message: &str) -> io::Result<String> {
    exchange(connect(data)?, message)
}

pub fn connect(data: &Path) -> io::Result<UnixStream> {
    let socket = directory(data)?.join("socket");
    UnixStream::connect(socket)
}

pub fn exchange(mut stream: UnixStream, message: &str) -> io::Result<String> {
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    write_message(&mut stream, message)?;
    read_message(&mut stream)
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Reply {
    pub ok: bool,
    pub message: String,
}

pub fn handle(core: &Arc<Core>, message: String) -> String {
    let result = handle_inner(core, &message);
    let reply = match result {
        Ok(message) => Reply { ok: true, message },
        Err(message) => Reply { ok: false, message },
    };
    serde_json::to_string(&reply).unwrap_or_else(|_| "{\"ok\":false,\"message\":\"Error de respuesta\"}".into())
}

fn handle_inner(core: &Arc<Core>, message: &str) -> Result<String, String> {
    let (action, id) = message.split_once('\n').ok_or("Petición inválida.")?;
    let kind = match action {
        "bring" => JobKind::Bring,
        "return" => JobKind::Return { use_mac: false },
        _ => return Err("Operación desconocida.".into()),
    };
    let (key, paths, before_mac, before_drive, rx) = {
        let _migration = core.migration_gate.lock().unwrap_or_else(|e| e.into_inner());
        let _gate = core.admission.lock().unwrap_or_else(|e| e.into_inner());
        let sh = core.shared.lock().unwrap_or_else(|e| e.into_inner());
        if sh.data_dir.join("migration.json").exists() {
            return Err("Hay una migración pendiente; abrí PENAPP con el pendrive conectado.".into());
        }
        let (p, r) = sh.config.projects.iter().flat_map(|p| p.repos.iter().map(move |r| (p, r)))
            .find(|(p, r)| repo_key(&p.id, &r.path) == id).ok_or("ID desconocido: consultá `pen list`.")?;
        if sh.config.archived.contains(&p.id) { return Err("Ese proyecto está archivado en Vault; restauralo desde la app.".into()); }
        let key = RepoKey { project: p.id.clone(), repo: r.path.clone() };
        let paths = sh.config.repo_paths(&p.id, &r.path).map_err(|e| e.to_string())?;
        drop(sh);
        let before_mac = free_bytes(&paths.mac_root).ok();
        let before_drive = free_bytes(&paths.drive_root).ok();
        let rx = core.worker.enqueue_cli(kind, key.clone())?;
        (key, paths, before_mac, before_drive, rx)
    };
    let (result, notices) = rx.recv().map_err(|_| "Se perdió el resultado; verificá la app antes de reintentar.".to_string())?;
    core.worker.wait_idle();
    core.setup.wait_idle();
    let after_mac = free_bytes(&paths.mac_root).ok();
    let after_drive = free_bytes(&paths.drive_root).ok();
    let space = |n: Option<u64>| n.map(human_bytes).unwrap_or_else(|| "desconocido".into());
    let location = if action == "return" && matches!(result, JobResult::Ok) {
        format!("Devuelto: {}", paths.drive.display())
    } else {
        format!("Ruta Mac: {}", paths.mac.display())
    };
    let mut text = format!("{location}\nLibres Mac: {} → {}; disco: {} → {}", space(before_mac), space(after_mac), space(before_drive), space(after_drive));
    for notice in core.notices.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        text.push_str(&format!("\nAviso: {notice}"));
    }
    for notice in notices { text.push_str(&format!("\nAviso: {notice}")); }
    let pending = core.shared.lock().unwrap_or_else(|e| e.into_inner()).state.repos
        .get(&repo_key(&key.project, &key.repo)).is_some_and(|s| !s.pending_clean.is_empty());
    if action == "bring" && pending { text.push_str("\nAviso: quedó pendiente la limpieza en el disco."); }
    if after_mac.is_some_and(|n| n < 5 * 1024 * 1024 * 1024) || after_drive.is_some_and(|n| n < 5 * 1024 * 1024 * 1024) {
        text.push_str("\nAviso: quedan menos de 5 GiB libres.");
    }
    match result {
        JobResult::Ok => {
            if action == "bring" && let SetupStatus::Failed { step, .. } = core.setup.status(&key) {
                return Err(format!("Repo copiado, pero falló la preparación (paso {step}); revisá el log en la app.\n{text}"));
            }
            Ok(text)
        }
        JobResult::Conflicts { .. } => Err(format!("Hay conflictos; la copia de la Mac sigue intacta. Abrí la app para resolverlos.\n{text}")),
        JobResult::Error { message } => Err(format!("{message}\n{text}")),
        JobResult::Cancelled => Err(format!("Operación cancelada o quitada de la cola.\n{text}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_socket_directory_does_not_release_owner_lock() {
        let t = tempfile::tempdir().unwrap();
        let owner = Owner::try_acquire(t.path()).unwrap().unwrap();
        std::fs::remove_dir(directory(t.path()).unwrap()).unwrap();
        assert!(Owner::try_acquire(t.path()).unwrap().is_none());
        drop(owner);
    }
}
