//! Consultas sin iniciar Tauri ni modificar el estado de la aplicación.
use crate::config::Config;
use crate::engine::fsutil::{free_bytes, human_bytes, unique_name};
use crate::state::{Location, State, repo_key};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;

const BEGIN: &str = "<!-- PENAPP:BEGIN -->";
const END: &str = "<!-- PENAPP:END -->";
const BLOCK: &str = "<!-- PENAPP:BEGIN -->\n## PENAPP\n\nConsultá `pen --help` y `pen list` para encontrar proyectos. Nunca trabajes directamente en el pendrive: trabajá en la copia local. Pedí permiso al usuario antes de devolver un proyecto. Ante errores o conflictos, no borres ni sobrescribas copias; consultá al usuario.\n<!-- PENAPP:END -->";
const HELP: &str = "PENAPP\n\n  pen init          Agrega instrucciones al checkout actual\n  pen list [filtro] Lista los repos configurados\n  pen status        Muestra discos y espacio libre\n  pen bring <id>    Trae un repo al equipo\n  pen return <id>   Devuelve un repo al disco\n  pen --help        Muestra esta ayuda";

pub(crate) fn data_dir() -> Result<PathBuf, String> {
    let dir = dirs::data_dir();
    #[cfg(windows)]
    let dir = std::env::var_os("APPDATA").map(PathBuf::from).filter(|p| p.is_absolute()).or(dir);
    dir.map(|d| d.join("com.penapp.desktop"))
        .ok_or_else(|| "No se encontró la carpeta de datos del usuario.".into())
}

fn load_config(data: &Path) -> Result<Config, String> {
    if !data.join("config.json").is_file() {
        return Err("PENAPP todavía no está configurado; abrí la app para configurarlo.".into());
    }
    Config::load(data).map_err(|e| format!("No pude leer la configuración: {e}"))
}

pub fn run(args: &[String]) -> Result<(), String> {
    match args {
        [] => { println!("{HELP}"); Ok(()) }
        [arg] if arg == "--help" || arg == "-h" || arg == "help" => { println!("{HELP}"); Ok(()) }
        [arg] if arg == "init" => init(&std::env::current_dir().map_err(|e| e.to_string())?, &data_dir()?),
        [arg] if arg == "list" => list(&data_dir()?, None),
        [arg, filter] if arg == "list" => list(&data_dir()?, Some(filter)),
        [arg] if arg == "status" => status(&data_dir()?),
        [arg, id] if arg == "bring" || arg == "return" => transfer(&data_dir()?, arg, id),
        _ => Err("Comando inválido. Consultá `pen --help`.".into()),
    }
}

struct Quiet;
impl crate::events::Sink for Quiet {
    fn emit(&self, _: crate::events::Event) {}
}

fn transfer(data: &Path, action: &str, id: &str) -> Result<(), String> {
    let message = format!("{action}\n{id}");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(stream) = crate::runtime::connect(data) {
            return report(crate::runtime::exchange(stream, &message));
        }
        match crate::runtime::Owner::try_acquire(data).map_err(|e| e.to_string())? {
            Some(owner) => {
                let runtime = crate::runtime::Runtime::headless(&owner, data, Arc::new(Quiet)).map_err(|e| e.to_string())?;
                let core = runtime.core.clone();
                let server = owner.serve(move |message| crate::runtime::handle(&core, message)).map_err(|e| e.to_string())?;
                let stream = crate::runtime::connect(data).map_err(|e| e.to_string())?;
                let result = report(crate::runtime::exchange(stream, &message));
                drop(server);
                drop(runtime);
                return result;
            }
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            None => return Err("PENAPP está iniciando y no respondió; reintentá más tarde.".into()),
        }
    }
}

fn report(result: std::io::Result<String>) -> Result<(), String> {
    let result = result.map_err(|e| format!("Se perdió la conexión ({e}); el resultado es incierto. Revisá la app antes de reintentar."))?;
    let reply: crate::runtime::Reply = serde_json::from_str(&result).map_err(|_| "Respuesta inválida; verificá la app antes de reintentar.".to_string())?;
    if reply.ok { println!("{}", reply.message); Ok(()) } else { Err(reply.message) }
}

fn init(cwd: &Path, data: &Path) -> Result<(), String> {
    let out = std::process::Command::new("git").args(["rev-parse", "--show-toplevel"])
        .env("PATH", crate::setup::resolve_shell_path())
        .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env_remove("GIT_COMMON_DIR")
        .current_dir(cwd).output().map_err(|e| format!("No pude ejecutar git: {e}"))?;
    if !out.status.success() { return Err("No estás en un checkout Git local.".into()); }
    let root = dunce::canonicalize(std::str::from_utf8(&out.stdout).map_err(|e| e.to_string())?.trim_end_matches(['\r', '\n'])).map_err(|e| format!("No pude resolver el checkout: {e}"))?;
    let cwd = dunce::canonicalize(cwd).map_err(|e| format!("No pude resolver la carpeta actual: {e}"))?;
    if !cwd.starts_with(&root) { return Err("El checkout Git no contiene la carpeta actual.".into()); }
    #[cfg(target_os = "macos")]
    if root.starts_with("/Volumes") { return Err("No trabajes dentro del pendrive; usá la copia local.".into()); }
    if data.join("config.json").exists() {
        let config = load_config(data)?;
        for drive in config.drives {
            if let Ok(drive) = dunce::canonicalize(&drive.root)
                && root.starts_with(drive) {
                    return Err("El checkout está dentro del pendrive; usá la copia local.".into());
                }
        }
    }
    let path = root.join("AGENTS.md");
    let (old, original) = match std::fs::symlink_metadata(&path) {
        Ok(meta) if !regular_file(&meta) => return Err("AGENTS.md no es un archivo regular; no lo modificaré.".into()),
        Ok(meta) => (std::fs::read_to_string(&path).map_err(|e| format!("No pude leer AGENTS.md: {e}"))?, Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (String::new(), None),
        Err(e) => return Err(format!("No pude consultar AGENTS.md: {e}")),
    };
    let updated = match (old.match_indices(BEGIN).collect::<Vec<_>>().as_slice(), old.match_indices(END).collect::<Vec<_>>().as_slice()) {
        ([], []) => format!("{}{}{}\n", old, if old.is_empty() || old.ends_with('\n') { "" } else { "\n" }, BLOCK),
        ([(a, _)], [(b, _)]) if a < b => format!("{}{}{}", &old[..*a], BLOCK, &old[*b + END.len()..]),
        _ => return Err("Las marcas PENAPP de AGENTS.md son inválidas; no lo modifiqué.".into()),
    };
    if updated != old {
        let tmp = root.join(format!(".AGENTS.md.penapp-{}", unique_name()));
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)
            .map_err(|e| format!("No pude crear el temporal: {e}"))?;
        let result = (|| -> std::io::Result<()> {
            #[cfg(unix)]
            if let Some(meta) = &original {
                file.set_permissions(meta.permissions())?;
            }
            file.write_all(updated.as_bytes())?;
            file.sync_all()?;
            drop(file); // en Windows ReplaceFileW no reemplaza con el temporal abierto
            publish_agents(&tmp, &path, &old, original.as_ref())
        })();
        if result.is_err() { let _ = std::fs::remove_file(&tmp); }
        result.map_err(|e| format!("No pude guardar AGENTS.md: {e}"))?;
    }
    println!("Instrucciones PENAPP en {}", path.display());
    Ok(())
}

fn publish_agents(tmp: &Path, path: &Path, old: &str, original: Option<&std::fs::Metadata>) -> std::io::Result<()> {
    if let Some(original) = original {
        let now = std::fs::symlink_metadata(path)?;
        if !regular_file(&now) || !same_metadata(&now, original) || std::fs::read(path)? != old.as_bytes() {
            return Err(std::io::Error::other("AGENTS.md cambió durante la operación; no lo modifiqué."));
        }
        replace_agents(tmp, path)
    } else {
        std::fs::hard_link(tmp, path)?;
        std::fs::remove_file(tmp)
    }
}

fn regular_file(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    if meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return false;
    }
    meta.is_file()
}

#[cfg(unix)]
fn same_metadata(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino() && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec() && a.ctime() == b.ctime() && a.ctime_nsec() == b.ctime_nsec()
}

#[cfg(windows)]
fn same_metadata(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.creation_time() == b.creation_time() && a.last_write_time() == b.last_write_time()
        && a.file_size() == b.file_size() && a.file_attributes() == b.file_attributes()
}

#[cfg(unix)]
use std::fs::rename as replace_agents;

#[cfg(windows)]
fn replace_agents(tmp: &Path, path: &Path) -> std::io::Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr::{null, null_mut}};
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let tmp: Vec<_> = tmp.as_os_str().encode_wide().chain([0]).collect();
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: Los paths están terminados en NUL; ReplaceFileW conserva la ACL del original.
    if unsafe { ReplaceFileW(path.as_ptr(), tmp.as_ptr(), null(), 0, null_mut(), null_mut()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn list(data: &Path, filter: Option<&String>) -> Result<(), String> {
    let config = load_config(data)?;
    let state = State::load(data).map_err(|e| format!("No pude leer el estado: {e}"))?;
    let filter = filter.map(|s| s.to_lowercase());
    for project in config.projects.iter().filter(|p| !config.archived.contains(&p.id)) {
        for repo in project.repos.iter().filter(|r| !config.is_archived(&project.id, &r.path)) {
            let id = repo_key(&project.id, &repo.path);
            if filter.as_ref().is_some_and(|f| !format!("{id} {} {}", project.name, repo.name.as_deref().unwrap_or("")).to_lowercase().contains(f)) { continue; }
            let loc = state.repos.get(&id).map(|s| s.location).unwrap_or(Location::Missing);
            let label = match loc { Location::Drive => "pendrive", Location::Mac => "equipo", Location::Both => "ambos", Location::Missing => "desconocida" };
            let paths = config.repo_paths(&project.id, &repo.path).map_err(|e| e.to_string())?;
            print!("{id}\t{label}");
            if paths.mac.is_dir() { print!("\t{}", paths.mac.display()); }
            println!();
        }
    }
    Ok(())
}

fn status(data: &Path) -> Result<(), String> {
    let config = load_config(data)?;
    #[cfg(target_os = "macos")]
    let mut devices = std::collections::HashSet::new();
    let mut vaults = std::collections::HashSet::new();
    #[cfg(target_os = "macos")]
    if let Ok(meta) = std::fs::metadata("/") { devices.insert(meta.dev()); }
    let free = free_bytes(&config.mac_root).or_else(|_| free_bytes(data)).map_err(|e| e.to_string())?;
    println!("Equipo local: {} libres; raíz {}", human_bytes(free), config.mac_root.display());
    for drive in &config.drives {
        #[cfg(target_os = "macos")]
        if let Ok(meta) = std::fs::metadata(&drive.root) { devices.insert(meta.dev()); }
        match free_bytes(&drive.root) {
            Ok(n) => println!("{}: {} libres; raíz {}", drive.name, human_bytes(n), drive.root.display()),
            Err(_) => println!("{}: desconectado o carpeta ausente; raíz {}", drive.name, drive.root.display()),
        }
        if drive.root.ends_with("penapp/workdir") && let Some(parent) = drive.root.parent() {
            let vault = parent.join("vault");
            if vaults.insert(vault.clone()) { println!("Vault: {}", vault.display()); }
        }
    }
    #[cfg(target_os = "macos")]
    if let Ok(entries) = std::fs::read_dir("/Volumes") {
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            if !devices.insert(meta.dev()) { continue; }
            if let Ok(n) = free_bytes(&path) { println!("Disco {}: {} libres", path.display(), human_bytes(n)); }
        }
    }
    Ok(())
}

/// Crea `<bin>/pen` → `exe` sin pisar ningún otro `pen`. Devuelve el mensaje para la UI.
#[cfg(target_os = "macos")]
pub fn install_pen(exe: &Path, bin: &Path, shell_path: &str) -> Result<String, String> {
    let link = bin.join("pen");
    let ours = std::fs::read_link(&link).is_ok_and(|t| t == exe);
    if !ours {
        if link.symlink_metadata().is_ok() {
            return Err(format!("Ya existe {}: no lo reemplazo.", link.display()));
        }
        if let Some(other) = std::env::split_paths(shell_path).map(|d| d.join("pen")).find(|p| p.symlink_metadata().is_ok()) {
            return Err(format!("Ya hay otro comando pen en {}: no lo reemplazo.", other.display()));
        }
        std::fs::create_dir_all(bin).map_err(|e| format!("No pude crear {}: {e}", bin.display()))?;
        std::os::unix::fs::symlink(exe, &link).map_err(|e| format!("No pude crear {}: {e}", link.display()))?;
    }
    if std::env::split_paths(shell_path).any(|d| d == bin) {
        Ok("Comando pen instalado: abrí una terminal nueva y probá pen --help.".into())
    } else {
        Ok(format!("Instalado en {}, pero esa carpeta no está en tu PATH: agregala en la configuración de tu shell.", link.display()))
    }
}

#[cfg(target_os = "linux")]
pub fn install_pen(exe: &Path, bin: &Path, shell_path: &str) -> Result<String, String> {
    use std::fs;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let link = bin.join("pen");
    let script = appimage_launcher(exe);
    match fs::symlink_metadata(&link) {
        Ok(meta) if meta.is_file() && fs::read(&link).is_ok_and(|current| current == script) => {}
        Ok(_) => return Err(format!("Ya existe {}: no lo reemplazo.", link.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(other) = std::env::split_paths(shell_path).map(|dir| dir.join("pen"))
                .find(|p| p.symlink_metadata().is_ok()) {
                return Err(format!("Ya hay otro comando pen en {}: no lo reemplazo.", other.display()));
            }
            fs::create_dir_all(bin).map_err(|e| format!("No pude crear {}: {e}", bin.display()))?;
            let tmp = bin.join(format!(".pen-{}.tmp", unique_name()));
            let result = (|| -> std::io::Result<()> {
                let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
                let result = file.write_all(&script)
                    .and_then(|()| file.set_permissions(fs::Permissions::from_mode(0o700)))
                    .and_then(|()| file.sync_all())
                    .and_then(|()| fs::hard_link(&tmp, &link));
                let _ = fs::remove_file(&tmp);
                result
            })();
            result.map_err(|e| format!("No pude instalar {}: {e}", link.display()))?;
        }
        Err(e) => return Err(format!("No pude consultar {}: {e}", link.display())),
    }
    Ok(format!("Comando pen instalado en {}. Si hace falta, agregá {} al PATH y abrí una terminal nueva.", link.display(), bin.display()))
}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn appimage_launcher(exe: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    let mut script = b"#!/bin/sh\nexec '".to_vec();
    for &byte in exe.as_os_str().as_bytes() {
        if byte == b'\'' {
            script.extend_from_slice(b"'\\''");
        } else {
            script.push(byte);
        }
    }
    script.extend_from_slice(b"' --pen \"$@\"\n");
    script
}

#[cfg(windows)]
#[derive(serde::Serialize, serde::Deserialize)]
struct Launcher {
    target: PathBuf,
    identity: (u32, u32, u32),
}

#[cfg(windows)]
const LAUNCHER_CONFIG: &str = "pen.launcher.json";

#[cfg(windows)]
fn launcher(path: &Path) -> std::io::Result<Launcher> {
    use crate::runtime::windows::file_identity;
    let launcher: Launcher = serde_json::from_slice(&std::fs::read(path.with_file_name(LAUNCHER_CONFIG))?)?;
    if !launcher.target.is_absolute() || launcher.identity != file_identity(&std::fs::File::open(path)?)? {
        return Err(std::io::Error::other("El lanzador pen no coincide con su configuración."));
    }
    Ok(launcher)
}

#[cfg(windows)]
pub fn run_launcher(args: &[std::ffi::OsString]) -> Result<i32, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let launcher = launcher(&exe).map_err(|e| format!("No pude leer la configuración de pen: {e}"))?;
    let status = std::process::Command::new(&launcher.target).arg("--pen").args(args).status()
        .map_err(|e| format!("No pude ejecutar {}: {e}", launcher.target.display()))?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(windows)]
pub fn install_pen(exe: &Path, bin: &Path, shell_path: &str) -> Result<String, String> {
    use std::fs;
    let exe = dunce::canonicalize(exe).map_err(|e| format!("No pude localizar PENAPP: {e}"))?;
    let link = bin.join("pen.exe");
    let installed = |path: &Path| match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("No pude consultar {}: {e}", path.display())),
    };
    if installed(&link)? {
        if !launcher(&link).is_ok_and(|launcher| launcher.target == exe) {
            return Err(format!("Ya existe {}: no lo reemplazo.", link.display()));
        }
    } else {
        let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        for directory in std::env::split_paths(shell_path) {
            for suffix in extensions.split(';').chain(["", ".exe", ".cmd", ".bat", ".com", ".ps1"]) {
                let other = directory.join(format!("pen{suffix}"));
                if installed(&other)? {
                    return Err(format!("Ya hay otro comando pen en {}: no lo reemplazo.", other.display()));
                }
            }
        }
        fs::create_dir_all(bin).map_err(|e| format!("No pude crear {}: {e}", bin.display()))?;
        install_launcher(&exe, &link)
            .map_err(|e| format!("No pude instalar {}: {e}", link.display()))?;
    }
    Ok(format!("Comando pen instalado en {}. Si hace falta, agregá {} al PATH de usuario y abrí una terminal nueva.", link.display(), bin.display()))
}

#[cfg(windows)]
fn install_launcher(exe: &Path, link: &Path) -> std::io::Result<()> {
    use std::fs::{self, File, OpenOptions};
    use crate::runtime::windows::{file_identity, wide};
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let tmp = link.with_file_name(format!(".pen-{}.tmp", unique_name()));
    let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(&tmp)?;
    let result = (|| {
        std::io::copy(&mut File::open(exe)?, &mut file)?;
        file.sync_all()?;
        let identity = file_identity(&file)?;
        drop(file);
        let config_path = link.with_file_name(LAUNCHER_CONFIG);
        let mut config = OpenOptions::new().write(true).create_new(true).open(&config_path)?;
        let launcher = Launcher { target: exe.to_path_buf(), identity };
        let from = wide(&tmp);
        let to = wide(link);
        let publish = (|| -> std::io::Result<()> {
            serde_json::to_writer(&mut config, &launcher)?;
            config.sync_all()?;
            // SAFETY: Los paths están terminados en NUL. Sin REPLACE_EXISTING nunca pisa otro pen.
            if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        })();
        drop(config);
        if publish.is_err() { let _ = fs::remove_file(config_path); }
        publish
    })();
    if result.is_err() { let _ = fs::remove_file(tmp); }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "macos")]
    fn install_pen_links_once_and_never_replaces_another_pen() {
        let t = tempfile::tempdir().unwrap();
        let (exe, bin, other) = (t.path().join("penapp"), t.path().join("bin"), t.path().join("otro"));
        std::fs::write(&exe, "").unwrap();
        let path = std::env::join_paths([&bin]).unwrap().into_string().unwrap();
        assert!(install_pen(&exe, &bin, &path).unwrap().contains("terminal nueva"));
        assert_eq!(std::fs::read_link(bin.join("pen")).unwrap(), exe);
        assert!(install_pen(&exe, &bin, &path).is_ok());
        assert!(install_pen(&t.path().join("otra-app"), &bin, &path).is_err());
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("pen"), "").unwrap();
        let bin2 = t.path().join("bin2");
        let path2 = std::env::join_paths([&other, &bin2]).unwrap().into_string().unwrap();
        assert!(install_pen(&exe, &bin2, &path2).is_err());
        assert!(!bin2.join("pen").exists());
        assert!(install_pen(&exe, &bin2, "/usr/bin").unwrap().contains("no está en tu PATH"));
    }

    #[cfg(unix)]
    #[test]
    fn appimage_launcher_preserves_args_and_follows_replacement() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("PENAPP de O'Brian.AppImage");
        let write_app = |version| {
            let tmp = t.path().join("tmp.AppImage");
            std::fs::write(&tmp, format!("#!/bin/sh\nprintf '%s\\n' '{version}' \"$@\"\n")).unwrap();
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::rename(tmp, &app).unwrap();
        };
        write_app("antes");
        let script = t.path().join("pen");
        std::fs::write(&script, appimage_launcher(&app)).unwrap();
        let run = || std::process::Command::new("/bin/sh").arg(&script).arg("a b;$quoted").output().unwrap();
        assert_eq!(run().stdout, b"antes\n--pen\na b;$quoted\n");
        write_app("después");
        assert_eq!(run().stdout, "después\n--pen\na b;$quoted\n".as_bytes());
    }

    #[test]
    fn init_detects_concurrent_edit_and_does_not_overwrite_new_file() {
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("AGENTS.md");
        let tmp = t.path().join("nuevo");
        std::fs::write(&dest, "original").unwrap();
        let original = std::fs::symlink_metadata(&dest).unwrap();
        std::fs::write(&tmp, "cambio pen").unwrap();
        std::fs::write(&dest, "edición ajena").unwrap();
        assert!(publish_agents(&tmp, &dest, "original", Some(&original)).is_err());
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "edición ajena");
        std::fs::remove_file(&dest).unwrap();
        std::fs::write(&dest, "otro archivo").unwrap();
        assert!(publish_agents(&tmp, &dest, "", None).is_err());
        assert_eq!(std::fs::read_to_string(dest).unwrap(), "otro archivo");
    }
}
