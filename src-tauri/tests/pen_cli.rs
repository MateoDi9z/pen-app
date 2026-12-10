use std::process::Command;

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
    Command::new(env!("CARGO_BIN_EXE_penapp")).arg("--pen").args(args)
        .env("HOME", home).current_dir(cwd).output().unwrap()
}

#[test]
fn init_is_idempotent_and_preserves_existing_agents() {
    let t = tempfile::tempdir().unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(t.path()).status().unwrap().success());
    let agents = t.path().join("AGENTS.md");
    std::fs::write(&agents, "Reglas propias\n").unwrap();
    assert!(pen(t.path(), t.path(), &["init"]).status.success());
    let first = std::fs::read(&agents).unwrap();
    assert!(pen(t.path(), t.path(), &["init"]).status.success());
    assert_eq!(first, std::fs::read(&agents).unwrap());
    assert!(String::from_utf8(first).unwrap().contains("Reglas propias"));
}

#[test]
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
    let data = t.path().join("Library/Application Support/com.penapp.desktop");
    std::fs::create_dir_all(&data).unwrap();
    let config = r#"{"mac_root":"/no-existe","drives":[{"id":"main","name":"USB","root":"/no-existe"}],"projects":[{"id":"p","name":"Proyecto","drive_id":"main","dir":"P","repos":[{"path":"."},{"path":"a/b"}]}]}"#;
    let state = r#"{"repos":{"p/.":{"location":"mac","pending_clean":[]}}}"#;
    std::fs::write(data.join("config.json"), config).unwrap();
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
    assert!(!t.path().join("Library").exists());
}

#[test]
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
    let data = t.path().join("Library/Application Support/com.penapp.desktop");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("config.json"), format!(r#"{{"drives":[{{"id":"main","name":"USB","root":"{}"}}]}}"#, alias.display())).unwrap();
    assert!(!pen(t.path(), &repo, &["init"]).status.success());
    assert!(!repo.join("AGENTS.md").exists());
}

#[test]
fn invalid_state_does_not_get_overwritten() {
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("Library/Application Support/com.penapp.desktop");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("config.json"), "{}").unwrap();
    std::fs::write(data.join("state.json"), "roto").unwrap();
    assert!(!pen(t.path(), t.path(), &["list"]).status.success());
    assert_eq!(std::fs::read_to_string(data.join("state.json")).unwrap(), "roto");
}

#[test]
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
    let out = Command::new(env!("CARGO_BIN_EXE_penapp")).args(["--pen", "init"])
        .env("HOME", t.path()).env("GIT_DIR", repo.join(".git")).env("GIT_WORK_TREE", &repo)
        .current_dir(&other).output().unwrap();
    assert!(!out.status.success());
    assert!(!repo.join("AGENTS.md").exists());
}
