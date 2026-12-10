use penapp_lib::runtime::{Owner, request};
use penapp_lib::{events::{Event, Sink}, runtime::Runtime};
use std::sync::Arc;

struct Quiet;
impl Sink for Quiet {
    fn emit(&self, _: Event) {}
}

#[test]
fn owner_excludes_another_and_releases_lock() {
    let temp = tempfile::tempdir().unwrap();
    let owner = Owner::try_acquire(temp.path()).unwrap().unwrap();
    assert!(Owner::try_acquire(temp.path()).unwrap().is_none());
    drop(owner);
    assert!(Owner::try_acquire(temp.path()).unwrap().is_some());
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
    let cfg = Config { mac_root: mac.clone(), drives: vec![Drive { id: "d".into(), name: "USB".into(), root: drive.clone() }],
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
