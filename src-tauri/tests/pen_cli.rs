use std::process::Command;

#[cfg(windows)]
#[test]
fn installed_pen_exe_supports_redirected_output() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let bin = temp.path().join("bin");
    std::fs::create_dir(&app).unwrap();
    let exe = app.join("penapp.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_penapp"), &exe).unwrap();
    let installed = bin.join("pen.exe");
    let foreign = temp.path().join("foreign");
    std::fs::create_dir(&foreign).unwrap();
    std::fs::write(foreign.join("PEN.CMD"), b"otro pen").unwrap();
    assert!(penapp_lib::cli::install_pen(&exe, &bin, foreign.to_str().unwrap()).is_err());
    assert!(!installed.exists());
    penapp_lib::cli::install_pen(&exe, &bin, "").unwrap();
    penapp_lib::cli::install_pen(&exe, &bin, "").unwrap();
    let output = Command::new(&installed).args(["--help"]).output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("pen list"));
    let previous = app.join("viejo.exe");
    std::fs::rename(&exe, previous).unwrap();
    // El arnés de Rust es otro ejecutable y rechaza --pen: comprueba que el
    // lanzador alcanzó el reemplazo y devolvió su diagnóstico y estado.
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let changed = Command::new(&installed).arg("--help").output().unwrap();
    assert!(!changed.status.success());
    assert!(String::from_utf8_lossy(&changed.stderr).contains("pen"));
    penapp_lib::cli::install_pen(&exe, &bin, "").unwrap();
}

fn data_dir(home: &std::path::Path) -> std::path::PathBuf {
    #[cfg(target_os = "macos")]
    let base = home.join("Library/Application Support");
    #[cfg(target_os = "linux")]
    let base = home.join("xdg-data");
    #[cfg(windows)]
    let base = home.join("roaming");
    base.join("com.penapp.desktop")
}

fn isolated<'a>(command: &'a mut Command, home: &std::path::Path) -> &'a mut Command {
    command.env("HOME", home)
        .env("XDG_DATA_HOME", home.join("xdg-data"))
        .env("APPDATA", home.join("roaming"))
}

#[test]
fn help_does_not_start_the_gui() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_penapp"))
        .arg("--pen").arg("--help")
        .env("HOME", home.path())
        .output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("pen init"));
    assert!(text.contains("pen list"));
    assert!(text.contains("pen status"));
}

fn pen(home: &std::path::Path, cwd: &std::path::Path, args: &[&str]) -> std::process::Output {
    isolated(&mut Command::new(env!("CARGO_BIN_EXE_penapp")), home)
        .arg("--pen").args(args).current_dir(cwd).output().unwrap()
}

#[test]
fn init_is_idempotent_and_preserves_existing_agents() {
    let t = tempfile::tempdir().unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(t.path()).status().unwrap().success());
    let agents = t.path().join("AGENTS.md");
    std::fs::write(&agents, "Reglas propias\n").unwrap();
    let out = pen(t.path(), t.path(), &["init"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let first = std::fs::read(&agents).unwrap();
    assert!(pen(t.path(), t.path(), &["init"]).status.success());
    assert_eq!(first, std::fs::read(&agents).unwrap());
    assert!(String::from_utf8(first).unwrap().contains("Reglas propias"));
}

#[test]
#[cfg(unix)]
fn init_refuses_symlink_and_non_checkout() {
    use std::os::unix::fs::symlink;
    let t = tempfile::tempdir().unwrap();
    assert!(!pen(t.path(), t.path(), &["init"]).status.success());
    assert!(Command::new("git").args(["init", "-q"]).current_dir(t.path()).status().unwrap().success());
    let target = t.path().join("other");
    std::fs::write(&target, "original").unwrap();
    symlink(&target, t.path().join("AGENTS.md")).unwrap();
    assert!(!pen(t.path(), t.path(), &["init"]).status.success());
    assert_eq!(std::fs::read_to_string(target).unwrap(), "original");
}

#[test]
fn list_reads_state_without_writing_and_keeps_full_ids() {
    let t = tempfile::tempdir().unwrap();
    let data = data_dir(t.path());
    std::fs::create_dir_all(&data).unwrap();
    let missing = t.path().join("no-existe");
    let config = serde_json::json!({
        "mac_root": missing,
        "drives": [{"id":"main","name":"USB","root":missing}],
        "projects": [{"id":"p","name":"Proyecto","drive_id":"main","dir":"P","repos":[{"path":"."},{"path":"a/b"}]}]
    });
    let state = r#"{"repos":{"p/.":{"location":"mac","pending_clean":[]}}}"#;
    std::fs::write(data.join("config.json"), config.to_string()).unwrap();
    std::fs::write(data.join("state.json"), state).unwrap();
    let out = pen(t.path(), t.path(), &["list"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("p/.") && text.contains("p/a/b"));
    assert_eq!(std::fs::read_to_string(data.join("state.json")).unwrap(), state);
    let out = pen(t.path(), t.path(), &["list", "a/b"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("p/a/b") && !text.contains("p/."));
}

#[test]
fn status_reports_unconfigured_without_creating_files() {
    let t = tempfile::tempdir().unwrap();
    let out = pen(t.path(), t.path(), &["status"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("configurado"));
    assert!(!data_dir(t.path()).exists());
}

#[test]
#[cfg(unix)]
fn init_refuses_checkout_on_configured_drive_through_symlink() {
    use std::os::unix::fs::symlink;
    let t = tempfile::tempdir().unwrap();
    let drive = t.path().join("drive");
    std::fs::create_dir(&drive).unwrap();
    let repo = drive.join("repo");
    std::fs::create_dir(&repo).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&repo).status().unwrap().success());
    let alias = t.path().join("alias");
    symlink(&drive, &alias).unwrap();
    let data = data_dir(t.path());
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("config.json"), format!(r#"{{"drives":[{{"id":"main","name":"USB","root":"{}"}}]}}"#, alias.display())).unwrap();
    assert!(!pen(t.path(), &repo, &["init"]).status.success());
    assert!(!repo.join("AGENTS.md").exists());
}

#[test]
fn invalid_state_does_not_get_overwritten() {
    let t = tempfile::tempdir().unwrap();
    let data = data_dir(t.path());
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("config.json"), "{}").unwrap();
    std::fs::write(data.join("state.json"), "roto").unwrap();
    assert!(!pen(t.path(), t.path(), &["list"]).status.success());
    assert_eq!(std::fs::read_to_string(data.join("state.json")).unwrap(), "roto");
}

#[test]
#[cfg(unix)]
fn init_never_follows_existing_temporary_symlink() {
    use std::os::unix::fs::symlink;
    let t = tempfile::tempdir().unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(t.path()).status().unwrap().success());
    let target = t.path().join("other");
    std::fs::write(&target, "original").unwrap();
    symlink(&target, t.path().join(".AGENTS.md.penapp-tmp")).unwrap();
    assert!(pen(t.path(), t.path(), &["init"]).status.success());
    assert_eq!(std::fs::read_to_string(target).unwrap(), "original");
}

#[test]
#[cfg(unix)]
fn symlink_named_pen_selects_cli() {
    use std::os::unix::fs::symlink;
    let t = tempfile::tempdir().unwrap();
    let link = t.path().join("pen");
    symlink(env!("CARGO_BIN_EXE_penapp"), &link).unwrap();
    let out = Command::new(link).arg("--help").env("HOME", t.path()).output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("pen init"));
    assert!(!t.path().join("Library").exists());
}

#[test]
fn init_refuses_invalid_markers_without_changing_file() {
    let t = tempfile::tempdir().unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(t.path()).status().unwrap().success());
    let agents = t.path().join("AGENTS.md");
    let original = "propio\n<!-- PENAPP:BEGIN -->\n";
    std::fs::write(&agents, original).unwrap();
    assert!(!pen(t.path(), t.path(), &["init"]).status.success());
    assert_eq!(std::fs::read_to_string(agents).unwrap(), original);
}

#[test]
fn init_does_not_edit_a_checkout_outside_current_directory() {
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("repo");
    let other = t.path().join("other");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(&other).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&repo).status().unwrap().success());
    let out = isolated(&mut Command::new(env!("CARGO_BIN_EXE_penapp")), t.path()).args(["--pen", "init"])
        .env("GIT_DIR", repo.join(".git")).env("GIT_WORK_TREE", &repo)
        .current_dir(&other).output().unwrap();
    assert!(!out.status.success());
    assert!(!repo.join("AGENTS.md").exists());
}

#[test]
fn headless_bring_and_return_roundtrip() {
    let t = tempfile::tempdir().unwrap();
    let data = data_dir(t.path());
    let drive = t.path().join("drive");
    let mac = t.path().join("mac");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(drive.join("P/node_modules")).unwrap();
    std::fs::create_dir_all(&mac).unwrap();
    std::fs::write(drive.join("P/file"), "original").unwrap();
    std::fs::write(drive.join("P/node_modules/cache"), "cache").unwrap();
    let config = serde_json::json!({
        "mac_root": mac, "drives": [{"id":"d","name":"USB","root":drive}],
        "projects": [{"id":"p","name":"P","drive_id":"d","dir":"P","repos":[{"path":"."}]}]
    });
    std::fs::write(data.join("config.json"), config.to_string()).unwrap();
    let out = pen(t.path(), t.path(), &["bring", "p/."]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read_to_string(mac.join("P/file")).unwrap(), "original");
    assert!(!drive.join("P/node_modules").exists());
    std::fs::write(mac.join("P/file"), "editado").unwrap();
    let mtime = std::fs::metadata(drive.join("P/file")).unwrap().modified().unwrap();
    std::fs::write(drive.join("P/file"), "otro lado").unwrap();
    let conflict = pen(t.path(), t.path(), &["return", "p/."]);
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("conflicto"));
    assert_eq!(std::fs::read_to_string(mac.join("P/file")).unwrap(), "editado");
    std::fs::write(drive.join("P/file"), "original").unwrap();
    std::fs::File::options().write(true).open(drive.join("P/file")).unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(mtime)).unwrap();
    let out = pen(t.path(), t.path(), &["return", "p/."]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("Devuelto") && text.contains(&drive.join("P").display().to_string()), "{text}");
    assert_eq!(std::fs::read_to_string(drive.join("P/file")).unwrap(), "editado");
    assert!(!mac.join("P").exists());
}

#[test]
fn status_shows_vault_for_disconnected_workdir() {
    let t = tempfile::tempdir().unwrap();
    let data = data_dir(t.path());
    std::fs::create_dir_all(&data).unwrap();
    let workdir = t.path().join("disco/penapp/workdir");
    let config = serde_json::json!({"mac_root":t.path(), "drives":[{"id":"d","name":"USB","root":workdir}, {"id":"e","name":"USB 2","root":workdir}]});
    std::fs::write(data.join("config.json"), config.to_string()).unwrap();
    let out = pen(t.path(), t.path(), &["status"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    // armada como la arma `pen status`, con los mismos separadores
    assert!(text.contains(&workdir.parent().unwrap().join("vault").display().to_string()), "{text}");
    assert_eq!(text.matches("Vault:").count(), 1);
    assert!(text.contains("desconectado"));
}

#[test]
#[cfg(unix)]
fn init_uses_shell_path_and_ignores_git_environment() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("repo");
    let other = t.path().join("other");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    for dir in [&repo, &other] {
        assert!(Command::new("/usr/bin/git").args(["init", "-q"]).env("HOME", t.path()).current_dir(dir).status().unwrap().success());
    }
    let shell = t.path().join("shell");
    std::fs::write(&shell, "#!/bin/sh\nprintf '__PENAPP__/usr/bin:/bin__PENAPP__'\n").unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o700)).unwrap();
    let out = isolated(&mut Command::new(env!("CARGO_BIN_EXE_penapp")), t.path()).args(["--pen", "init"])
        .env("SHELL", &shell).env("PATH", "/no-existe")
        .env("GIT_DIR", other.join(".git")).env("GIT_WORK_TREE", &other)
        .current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(repo.join("AGENTS.md").is_file());
    assert!(!other.join("AGENTS.md").exists());
}

#[test]
fn cli_connects_to_existing_owner() {
    use penapp_lib::{events::{Event, Sink}, runtime::{Owner, Runtime}};
    use std::sync::Arc;
    struct Quiet;
    impl Sink for Quiet { fn emit(&self, _: Event) {} }
    let t = tempfile::tempdir().unwrap();
    let data = data_dir(t.path());
    let drive = t.path().join("drive");
    let mac = t.path().join("mac");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(drive.join("P/r")).unwrap();
    std::fs::create_dir_all(&mac).unwrap();
    std::fs::write(drive.join("P/r/file"), "hola").unwrap();
    let config = serde_json::json!({
        "mac_root": mac, "drives": [{"id":"d","name":"USB","root":drive}],
        "projects": [{"id":"p","name":"P","drive_id":"d","dir":"P","repos":[{"path":"r"}]}]
    });
    std::fs::write(data.join("config.json"), config.to_string()).unwrap();
    let owner = Owner::try_acquire(&data).unwrap().unwrap();
    let runtime = Runtime::headless(&owner, &data, Arc::new(Quiet)).unwrap();
    let core = runtime.core.clone();
    let server = owner.serve(move |request| penapp_lib::runtime::handle(&core, request)).unwrap();
    let out = pen(t.path(), t.path(), &["bring", "p/r"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read_to_string(mac.join("P/r/file")).unwrap(), "hola");
    drop(server);
}

#[test]
fn simultaneous_clients_share_headless_owner() {
    use std::process::Stdio;
    let t = tempfile::tempdir().unwrap();
    let data = data_dir(t.path());
    let drive = t.path().join("drive");
    let mac = t.path().join("mac");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&mac).unwrap();
    for repo in ["a", "b"] {
        std::fs::create_dir_all(drive.join("P").join(repo)).unwrap();
        std::fs::write(drive.join("P").join(repo).join("file"), repo).unwrap();
    }
    let config = serde_json::json!({
        "mac_root": mac, "drives": [{"id":"d","name":"USB","root":drive}],
        "projects": [{"id":"p","name":"P","drive_id":"d","dir":"P","repos":[{"path":"a"},{"path":"b"}]}]
    });
    std::fs::write(data.join("config.json"), config.to_string()).unwrap();
    let spawn = |id| isolated(&mut Command::new(env!("CARGO_BIN_EXE_penapp")), t.path()).args(["--pen", "bring", id])
        .current_dir(t.path()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let a = spawn("p/a");
    let b = spawn("p/b");
    for child in [a, b] {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    assert!(mac.join("P/a/file").is_file());
    assert!(mac.join("P/b/file").is_file());
}

#[test]
fn failed_setup_reports_existing_copy() {
    let t = tempfile::tempdir().unwrap();
    let data = data_dir(t.path());
    let drive = t.path().join("drive");
    let mac = t.path().join("mac");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(drive.join("P/r")).unwrap();
    std::fs::create_dir_all(&mac).unwrap();
    std::fs::write(drive.join("P/r/file"), "contenido").unwrap();
    #[cfg(unix)]
    let fail_step = "TOKEN=secreto-de-prueba; exit 7";
    #[cfg(windows)]
    let fail_step = "set TOKEN=secreto-de-prueba&& exit /b 7";
    let config = serde_json::json!({
        "mac_root": mac, "drives": [{"id":"d","name":"USB","root":drive}],
        "projects": [{"id":"p","name":"P","drive_id":"d","dir":"P",
            "repos":[{"path":"r","steps":[{"dir":".","cmd":fail_step}]}]}]
    });
    std::fs::write(data.join("config.json"), config.to_string()).unwrap();
    let out = pen(t.path(), t.path(), &["bring", "p/r"]);
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("Repo copiado") && error.contains("preparación"), "{error}");
    assert!(!error.contains("secreto-de-prueba"), "{error}");
    assert_eq!(std::fs::read_to_string(mac.join("P/r/file")).unwrap(), "contenido");
}
