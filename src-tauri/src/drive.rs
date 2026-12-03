//! Detección del pendrive: estado y aviso de montajes con FSEvents (sin polling ni timers).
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

/// `/Volumes/<X>` al que pertenece `root`; `None` si no está bajo `/Volumes`.
pub fn volume_of(root: &Path) -> Option<PathBuf> {
    let first = root.strip_prefix("/Volumes").ok()?.components().next()?;
    Some(Path::new("/Volumes").join(first))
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
pub fn watch_volumes(on_change: impl Fn() + Send + 'static) -> notify::Result<RecommendedWatcher> {
    let mut w = notify::recommended_watcher(move |_ev: notify::Result<notify::Event>| on_change())?;
    w.watch(Path::new("/Volumes"), RecursiveMode::NonRecursive)?;
    Ok(w)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test] fn volume_of_extracts_volume() {
        assert_eq!(volume_of(Path::new("/Volumes/MateSanDisk/pen-proyects")), Some(PathBuf::from("/Volumes/MateSanDisk")));
        assert_eq!(volume_of(Path::new("/Users/x/p")), None);
    }
    #[test] fn drive_status_cases() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(drive_status(tmp.path()), DriveStatus::Connected);
        assert_eq!(drive_status(&tmp.path().join("no")), DriveStatus::Disconnected);
    }
    #[test] fn drive_status_folder_missing_when_volume_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("pen-proyects");
        assert_eq!(status_in(&root, Some(tmp.path())), DriveStatus::FolderMissing);
        assert_eq!(status_in(&root, Some(&tmp.path().join("otro"))), DriveStatus::Disconnected);
        assert_eq!(status_in(&root, None), DriveStatus::Disconnected);
    }
}
