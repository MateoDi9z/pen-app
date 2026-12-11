//! Estado del pendrive y notificaciones de montaje, sin sondeos periódicos.
#[cfg(target_os = "macos")]
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveStatus {
    Connected,
    FolderMissing,
    Disconnected,
}

const DISK_MARKER: &str = ".penapp-volume-id";

fn marker(root: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let path = root.join(DISK_MARKER);
    if !std::fs::symlink_metadata(&path)?.is_file() {
        return Err(std::io::Error::other("El identificador no es un archivo normal."));
    }
    let mut value = String::new();
    std::fs::File::open(path)?.take(129).read_to_string(&mut value)?;
    if value.is_empty() || value.len() > 128 || !value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(std::io::Error::other("Identificador de biblioteca inválido."));
    }
    Ok(format!("biblioteca:{value}"))
}

pub fn bind_volume(root: &Path) -> Result<String, String> {
    use std::io::Write;
    let loc = whichdisk::resolve(root).map_err(|e| format!("Conectá el pendrive y elegí su carpeta: {e}"))?;
    if let Some(id) = loc.volume_identity() { return Ok(id.identity().to_string()); }
    // Algunos volúmenes no exponen UUID sin privilegios. El marcador viaja con la biblioteca.
    let path = root.join(DISK_MARKER);
    match std::fs::File::create_new(&path) {
        Ok(mut f) => f.write_all(crate::engine::fsutil::unique_name().as_bytes()).and_then(|()| f.sync_all())
            .map_err(|e| format!("No pude registrar la biblioteca en {}: {e}", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("No pude identificar el volumen de {}: {e}", root.display())),
    }
    marker(root).map_err(|e| format!("No pude leer {}: {e}", path.display()))
}

pub fn matches_volume(root: &Path, expected: &str) -> bool {
    if expected.starts_with("biblioteca:") {
        return marker(root).is_ok_and(|actual| actual == expected);
    }
    root.ancestors().find(|p| p.is_dir()).and_then(|p| whichdisk::resolve(p).ok())
        .and_then(|disk| disk.volume_identity()).is_some_and(|id| id.identity().to_string() == expected)
}

/// `/Volumes/<X>` al que pertenece `root`; `None` si no está bajo `/Volumes`.
#[cfg(target_os = "macos")]
pub fn volume_of(root: &Path) -> Option<PathBuf> {
    let first = root.strip_prefix("/Volumes").ok()?.components().next()?;
    Some(Path::new("/Volumes").join(first))
}

#[cfg(not(target_os = "macos"))]
pub fn volume_of(root: &Path) -> Option<PathBuf> {
    let existing = root.ancestors().find(|p| p.is_dir())?;
    let volume = whichdisk::resolve(existing).ok()?;
    volume.is_ejectable().then(|| volume.mount_point().to_owned())
}

fn status_in(root: &Path, volume: Option<&Path>) -> DriveStatus {
    if root.is_dir() {
        DriveStatus::Connected
    } else if volume.is_some_and(Path::is_dir) {
        DriveStatus::FolderMissing
    } else {
        DriveStatus::Disconnected
    }
}

pub fn drive_status(root: &Path) -> DriveStatus {
    status_in(root, volume_of(root).as_deref())
}

/// Llama a `on_change` ante cualquier evento en `/Volumes`. El watcher vive mientras no se suelte.
#[cfg(target_os = "macos")]
pub type VolumeWatcher = RecommendedWatcher;

#[cfg(target_os = "macos")]
pub fn watch_volumes(on_change: impl Fn() + Send + 'static) -> notify::Result<VolumeWatcher> {
    let mut w = notify::recommended_watcher(move |_ev: notify::Result<notify::Event>| on_change())?;
    w.watch(Path::new("/Volumes"), RecursiveMode::NonRecursive)?;
    Ok(w)
}

#[cfg(not(target_os = "macos"))]
pub struct VolumeWatcher(std::process::Child);

#[cfg(not(target_os = "macos"))]
impl Drop for VolumeWatcher {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(not(target_os = "macos"))]
pub fn watch_volumes(on_change: impl Fn() + Send + 'static) -> std::io::Result<VolumeWatcher> {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    #[cfg(target_os = "linux")]
    let mut command = {
        let mut c = Command::new("findmnt");
        // --poll espera eventos de /proc/self/mountinfo en el kernel.
        c.args(["--poll=mount,umount,remount,move", "--noheadings", "--output", "ACTION"]);
        c
    };
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("powershell.exe");
        c.creation_flags(0x08000000).args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference='Stop'; Register-WmiEvent -Class Win32_VolumeChangeEvent -SourceIdentifier pen; while ($true) { $e=Wait-Event -SourceIdentifier pen; Remove-Event -EventIdentifier $e.EventIdentifier; [Console]::WriteLine('volumen') }"]);
        c
    };
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).spawn()?;
    let output = child.stdout.take().ok_or_else(|| std::io::Error::other("El monitor no abrió su salida."))?;
    std::thread::spawn(move || {
        for _ in BufReader::new(output).lines().map_while(Result::ok) { on_change(); }
    });
    Ok(VolumeWatcher(child))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test] fn volume_of_extracts_volume() {
        assert_eq!(volume_of(Path::new("/Volumes/MiPendrive/proyectos")), Some(PathBuf::from("/Volumes/MiPendrive")));
        assert_eq!(volume_of(Path::new("/Users/x/p")), None);
    }
    #[test] fn drive_status_cases() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(drive_status(tmp.path()), DriveStatus::Connected);
        // Desconectado o sin carpeta según si el disco del sistema figura como extraíble (en CI de Windows, sí).
        assert_ne!(drive_status(&tmp.path().join("no")), DriveStatus::Connected);
    }
    #[test] fn drive_status_folder_missing_when_volume_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proyectos");
        assert_eq!(status_in(&root, Some(tmp.path())), DriveStatus::FolderMissing);
        assert_eq!(status_in(&root, Some(&tmp.path().join("otro"))), DriveStatus::Disconnected);
        assert_eq!(status_in(&root, None), DriveStatus::Disconnected);
    }
}
