//! Consultas sin iniciar Tauri ni modificar el estado de la aplicación.
use crate::config::Config;
use crate::engine::fsutil::{free_bytes, human_bytes, unique_name};
use crate::state::{Location, State, repo_key};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::os::unix::fs::MetadataExt;

const BEGIN: &str = "<!-- PENAPP:BEGIN -->";
const END: &str = "<!-- PENAPP:END -->";
const BLOCK: &str = "<!-- PENAPP:BEGIN -->\n## PENAPP\n\nConsultá `pen --help` y `pen list` para encontrar proyectos. Nunca trabajes directamente en el pendrive: trabajá en la copia de la Mac. Pedí permiso al usuario antes de devolver un proyecto. Ante errores o conflictos, no borres ni sobrescribas copias; consultá al usuario.\n<!-- PENAPP:END -->";
const HELP: &str = "PENAPP\n\n  pen init          Agrega instrucciones al checkout actual\n  pen list [filtro] Lista los repos configurados\n  pen status        Muestra discos y espacio libre\n  pen bring <id>    Trae un repo a la Mac\n  pen return <id>   Devuelve un repo al disco\n  pen --help        Muestra esta ayuda";

pub(crate) fn data_dir() -> Result<PathBuf, String> {
    std::env::var_os("HOME").map(PathBuf::from).map(|h| h.join("Library/Application Support/com.penapp.desktop"))
        .ok_or_else(|| "No se encontró HOME.".into())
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
    let root = PathBuf::from(std::str::from_utf8(&out.stdout).map_err(|e| e.to_string())?.trim_end_matches('\n'))
        .canonicalize().map_err(|e| format!("No pude resolver el checkout: {e}"))?;
    let cwd = cwd.canonicalize().map_err(|e| format!("No pude resolver la carpeta actual: {e}"))?;
    if !cwd.starts_with(&root) { return Err("El checkout Git no contiene la carpeta actual.".into()); }
    if root.starts_with("/Volumes") { return Err("No trabajes dentro del pendrive; usá la copia de la Mac.".into()); }
    if data.join("config.json").exists() {
        let config = load_config(data)?;
        for drive in config.drives {
            if let Ok(drive) = drive.root.canonicalize()
                && root.starts_with(drive) {
                    return Err("El checkout está dentro del pendrive; usá la copia de la Mac.".into());
                }
        }
    }
    let path = root.join("AGENTS.md");
    let (old, original) = match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => return Err("AGENTS.md no es un archivo regular; no lo modificaré.".into()),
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
            if let Some(meta) = &original {
                file.set_permissions(meta.permissions())?;
            }
            file.write_all(updated.as_bytes())?;
            file.sync_all()?;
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
        if !now.is_file() || now.dev() != original.dev() || now.ino() != original.ino()
            || now.mtime() != original.mtime() || now.mtime_nsec() != original.mtime_nsec()
            || now.ctime() != original.ctime() || now.ctime_nsec() != original.ctime_nsec()
            || std::fs::read(path)? != old.as_bytes() {
            return Err(std::io::Error::other("AGENTS.md cambió durante la operación; no lo modifiqué."));
        }
        std::fs::rename(tmp, path)
    } else {
        std::fs::hard_link(tmp, path)?;
        std::fs::remove_file(tmp)
    }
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
            let label = match loc { Location::Drive => "pendrive", Location::Mac => "Mac", Location::Both => "ambos", Location::Missing => "desconocida" };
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
    let mut devices = std::collections::HashSet::new();
    let mut vaults = std::collections::HashSet::new();
    if let Ok(meta) = std::fs::metadata("/") { devices.insert(meta.dev()); }
    let free = free_bytes(&config.mac_root).or_else(|_| free_bytes(Path::new("/"))).map_err(|e| e.to_string())?;
    println!("Mac: {} libres; raíz {}", human_bytes(free), config.mac_root.display());
    for drive in &config.drives {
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
        Ok(format!("Instalado en {}, pero esa carpeta no está en tu PATH: agregá export PATH=\"{}:$PATH\" a tu ~/.zshrc.", link.display(), bin.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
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
