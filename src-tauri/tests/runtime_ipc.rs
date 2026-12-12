use penapp_lib::runtime::{Owner, request};
use penapp_lib::{events::{Event, Sink}, runtime::Runtime};
use std::sync::Arc;

/// Un fork de otro test puede retener el descriptor del lock un instante, hasta su exec.
fn acquire_after_release(data: &std::path::Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while Owner::try_acquire(data).unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline, "el lock no se liberó");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

struct Quiet;
impl Sink for Quiet {
    fn emit(&self, _: Event) {}
}

#[test]
fn owner_excludes_another_process() {
    const DATA: &str = "PENAPP_TEST_LOCK_PATH";
    if let Some(data) = std::env::var_os(DATA) {
        let data = std::path::Path::new(&data);
        assert!(Owner::try_acquire(data).unwrap().is_none());
        assert_eq!(request(data, "otro proceso").unwrap(), "otro proceso");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let owner = Owner::try_acquire(temp.path()).unwrap().unwrap();
    let server = owner.serve(|message| message).unwrap();
    drop(owner);
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "owner_excludes_another_process"])
        .env(DATA, temp.path()).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    drop(server);
    acquire_after_release(temp.path());
}

#[test]
fn serving_twice_cannot_replace_the_live_endpoint() {
    let temp = tempfile::tempdir().unwrap();
    let owner = Owner::try_acquire(temp.path()).unwrap().unwrap();
    let server = owner.serve(|_| "primero".into()).unwrap();
    if owner.serve(|_| "segundo".into()).is_ok() {
        // En la versión anterior el socket original desaparece y Drop se queda esperando.
        std::mem::forget(server);
        panic!("se reemplazó el endpoint del dueño");
    }
    assert_eq!(request(temp.path(), "ping").unwrap(), "primero");
}

#[test]
fn owner_excludes_another_and_releases_lock() {
    let temp = tempfile::tempdir().unwrap();
    let owner = Owner::try_acquire(temp.path()).unwrap().unwrap();
    assert!(Owner::try_acquire(temp.path()).unwrap().is_none());
    drop(owner);
    acquire_after_release(temp.path());
}

#[test]
#[cfg(unix)]
fn aliases_share_the_same_owner_and_socket() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("datos");
    let alias = temp.path().join("alias");
    std::fs::create_dir(&data).unwrap();
    symlink(&data, &alias).unwrap();
    let owner = Owner::try_acquire(&data).unwrap().unwrap();
    let _server = owner.serve(|_| "ok".into()).unwrap();
    assert!(Owner::try_acquire(&alias).unwrap().is_none());
    assert_eq!(request(&alias, "ping").unwrap(), "ok");
}

#[test]
fn headless_restart_preserves_unverified_trash() {
    use penapp_lib::config::{Config, Drive, Project, Repo};
    use penapp_lib::state::{State, RepoState, Location};
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let mac = temp.path().join("mac");
    let drive = temp.path().join("drive");
    let trash = mac.join(".penapp/trash/interrumpido");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&trash).unwrap();
    std::fs::create_dir_all(&drive).unwrap();
    std::fs::create_dir_all(drive.join("P/r")).unwrap();
    std::fs::write(trash.join("archivo"), "único").unwrap();
    let incoming = mac.join(".penapp/incoming/interrumpido");
    let verified = mac.join(".penapp/trash/verified/terminado");
    let rescue = mac.join(".penapp/rescate/copia");
    for path in [&incoming, &verified, &rescue] { std::fs::create_dir_all(path).unwrap(); }
    std::fs::write(rescue.join("archivo"), "rescate").unwrap();
    Config { mac_root: mac.clone(), drives: vec![Drive { id: "d".into(), name: "USB".into(), root: drive, volume_id: None }],
        projects: vec![Project { id: "p".into(), name: "P".into(), logo: None, drive_id: "d".into(), dir: "P".into(),
            repos: vec![Repo { path: "r".into(), name: None, steps: vec![], steps_in_worktrees: false }] }], ..Config::default() }.save(&data).unwrap();
    let mut state = State::default();
    state.repos.insert("p/r".into(), RepoState { location: Location::Mac, pending_clean: vec![] });
    state.save(&data).unwrap();
    penapp_lib::state::save_snapshot(&data, "p", "r", &Default::default()).unwrap();
    let snapshot = data.join("snapshots/p/r/snapshot.json");
    let original_snapshot = std::fs::read(&snapshot).unwrap();
    let owner = Owner::try_acquire(&data).unwrap().unwrap();
    let runtime = Runtime::headless(&owner, &data, Arc::new(Quiet)).unwrap();
    assert_eq!(std::fs::read_to_string(trash.join("archivo")).unwrap(), "único");
    assert_eq!(std::fs::read_to_string(rescue.join("archivo")).unwrap(), "rescate");
    assert!(!incoming.exists() && !verified.exists());
    assert_eq!(State::load(&data).unwrap().repos["p/r"].location, Location::Mac);
    let reply: penapp_lib::runtime::Reply = serde_json::from_str(&penapp_lib::runtime::handle(&runtime.core, "bring\np/r".into())).unwrap();
    assert!(!reply.ok && reply.message.contains(".penapp/rescate") && reply.message.contains("app"));
    assert!(!mac.join("P/r").exists());
    runtime.core.worker.enqueue(penapp_lib::events::JobKind::Bring, penapp_lib::events::RepoKey { project: "p".into(), repo: "r".into() }).unwrap();
    runtime.wait_idle();
    assert!(!mac.join("P/r").exists());
    assert_eq!(std::fs::read(snapshot).unwrap(), original_snapshot);
    assert_eq!(std::fs::read_to_string(trash.join("archivo")).unwrap(), "único");
}

#[test]
fn client_reaches_existing_owner() {
    let temp = tempfile::tempdir().unwrap();
    let owner = Owner::try_acquire(temp.path()).unwrap().unwrap();
    let server = owner.serve(|message| format!("respuesta: {message}")).unwrap();
    assert_eq!(request(temp.path(), "hola").unwrap(), "respuesta: hola");
    drop(server);
    drop(owner);
}

#[test]
fn server_accepts_another_client_while_a_reply_is_pending() {
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;
    let temp = tempfile::tempdir().unwrap();
    let owner = Owner::try_acquire(temp.path()).unwrap().unwrap();
    let (entered, wait_entered) = mpsc::channel();
    let (release, wait_release) = mpsc::channel();
    let wait_release = Mutex::new(wait_release);
    let _server = owner.serve(move |message| {
        if message == "primero" {
            entered.send(()).unwrap();
            wait_release.lock().unwrap().recv().unwrap();
        }
        message
    }).unwrap();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| request(temp.path(), "primero"));
        if let Err(e) = wait_entered.recv_timeout(Duration::from_secs(3)) {
            drop(release);
            panic!("el primer cliente no llegó al servidor: {e}");
        }
        let (second, wait_second) = mpsc::channel();
        let data = temp.path();
        scope.spawn(move || second.send(request(data, "segundo")).unwrap());
        let reply = wait_second.recv_timeout(Duration::from_secs(3));
        release.send(()).unwrap();
        assert_eq!(first.join().unwrap().unwrap(), "primero");
        assert_eq!(reply.unwrap().unwrap(), "segundo");
    });
}

#[test]
fn result_can_take_longer_than_handshake_timeout() {
    let temp = tempfile::tempdir().unwrap();
    let owner = Owner::try_acquire(temp.path()).unwrap().unwrap();
    let _server = owner.serve(|_| {
        std::thread::sleep(std::time::Duration::from_millis(3200));
        "listo".into()
    }).unwrap();
    assert_eq!(request(temp.path(), "trabajo").unwrap(), "listo");
}

#[test]
fn headless_rejects_first_use_and_invalid_config_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let owner = Owner::try_acquire(temp.path()).unwrap().unwrap();
    assert!(Runtime::headless(&owner, temp.path(), Arc::new(Quiet)).is_err());
    assert!(!temp.path().join("state.json").exists());
    std::fs::write(temp.path().join("config.json"), "roto").unwrap();
    assert!(Runtime::headless(&owner, temp.path(), Arc::new(Quiet)).is_err());
    assert_eq!(std::fs::read_to_string(temp.path().join("config.json")).unwrap(), "roto");
    assert!(!temp.path().join("state.json").exists());
}

#[test]
fn headless_runtime_drains_transfer_and_clean() {
    use penapp_lib::config::{Config, Drive, Project, Repo};
    use penapp_lib::events::{JobKind, RepoKey};
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let drive = temp.path().join("drive");
    let mac = temp.path().join("mac");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(drive.join("P/r/node_modules")).unwrap();
    std::fs::create_dir_all(&mac).unwrap();
    std::fs::write(drive.join("P/r/file"), "contenido").unwrap();
    std::fs::write(drive.join("P/r/node_modules/cache"), "cache").unwrap();
    let cfg = Config { mac_root: mac.clone(), drives: vec![Drive { id: "d".into(), name: "USB".into(), root: drive.clone(), volume_id: None }],
        projects: vec![Project { id: "p".into(), name: "P".into(), logo: None, drive_id: "d".into(), dir: "P".into(),
            repos: vec![Repo { path: "r".into(), name: None, steps: vec![], steps_in_worktrees: false }] }], ..Config::default() };
    cfg.save(&data).unwrap();
    let owner = Owner::try_acquire(&data).unwrap().unwrap();
    let runtime = Runtime::headless(&owner, &data, Arc::new(Quiet)).unwrap();
    runtime.core.worker.enqueue(JobKind::Bring, RepoKey { project: "p".into(), repo: "r".into() }).unwrap();
    drop(owner);
    assert!(Owner::try_acquire(&data).unwrap().is_none());
    drop(runtime);
    assert_eq!(std::fs::read_to_string(mac.join("P/r/file")).unwrap(), "contenido");
    assert!(!drive.join("P/r/node_modules").exists());
}

#[test]
fn cli_return_does_not_cancel_running_setup() {
    use penapp_lib::config::{Config, Drive, Project, Repo};
    use penapp_lib::events::{JobKind, JobResult, RepoKey};
    use penapp_lib::setup::SetupStatus;
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let drive = temp.path().join("drive");
    let mac = temp.path().join("mac");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(drive.join("P/r")).unwrap();
    std::fs::create_dir_all(&mac).unwrap();
    std::fs::write(drive.join("P/r/file"), "contenido").unwrap();
    Config { mac_root: mac.clone(), drives: vec![Drive { id: "d".into(), name: "USB".into(), root: drive, volume_id: None }],
        projects: vec![Project { id: "p".into(), name: "P".into(), logo: None, drive_id: "d".into(), dir: "P".into(),
            repos: vec![Repo { path: "r".into(), name: None, steps: vec![], steps_in_worktrees: false }] }], ..Config::default() }
        .save(&data).unwrap();
    let owner = Owner::try_acquire(&data).unwrap().unwrap();
    let runtime = Runtime::headless(&owner, &data, Arc::new(Quiet)).unwrap();
    let key = RepoKey { project: "p".into(), repo: "r".into() };
    runtime.core.worker.enqueue_cli(JobKind::Bring, key.clone()).unwrap().recv().unwrap();
    runtime.wait_idle();
    runtime.core.setup.enqueue(key.clone(), vec![(mac.join("P/r"), "sleep 2".into())]);
    let result = runtime.core.worker.enqueue_cli(JobKind::Return { use_mac: false }, key.clone()).unwrap().recv().unwrap();
    assert!(matches!(result.0, JobResult::Error { message } if message.contains("preparación")));
    assert!(matches!(runtime.core.setup.status(&key), SetupStatus::Queued | SetupStatus::Running { .. }));
    assert!(mac.join("P/r/file").exists());
}

#[test]
fn admission_observes_config_after_concurrent_edit() {
    use penapp_lib::config::{Config, Drive, Project, Repo};
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("data");
    let drive = t.path().join("drive");
    let mac = t.path().join("mac");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&mac).unwrap();
    for name in ["Old", "New"] {
        std::fs::create_dir_all(drive.join(name).join("r")).unwrap();
        std::fs::write(drive.join(name).join("r/file"), name).unwrap();
    }
    Config { mac_root: mac.clone(), drives: vec![Drive { id: "d".into(), name: "USB".into(), root: drive, volume_id: None }],
        projects: vec![Project { id: "p".into(), name: "P".into(), logo: None, drive_id: "d".into(), dir: "Old".into(),
            repos: vec![Repo { path: "r".into(), name: None, steps: vec![], steps_in_worktrees: false }] }], ..Config::default() }
        .save(&data).unwrap();
    let owner = Owner::try_acquire(&data).unwrap().unwrap();
    let runtime = Runtime::headless(&owner, &data, Arc::new(Quiet)).unwrap();
    let core = runtime.core.clone();
    let gate = core.admission.lock().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let c = core.clone();
    let thread = std::thread::spawn(move || {
        tx.send(()).unwrap();
        penapp_lib::runtime::handle(&c, "bring\np/r".into())
    });
    rx.recv().unwrap();
    core.shared.lock().unwrap().config.projects[0].dir = "New".into();
    drop(gate);
    let reply = thread.join().unwrap();
    let message: serde_json::Value = serde_json::from_str(&reply).unwrap();
    assert!(message["message"].as_str().unwrap().contains(&mac.join("New").join("r").display().to_string()), "{reply}");
    assert!(!mac.join("Old/r").exists());
    assert_eq!(std::fs::read_to_string(mac.join("New/r/file")).unwrap(), "New");
}
