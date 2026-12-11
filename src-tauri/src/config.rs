use crate::engine::{EngineError, Excludes, RepoPaths, Result, fsutil};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Drive {
    pub id: String,
    pub name: String,
    pub root: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_id: Option<String>,
}

impl Drive {
    pub fn verify_volume(&self) -> Result<()> {
        if let Some(expected) = &self.volume_id
            && !crate::drive::matches_volume(&self.root, expected) {
            return Err(EngineError::Guard(format!("Conectá el volumen configurado para {}.", self.root.display())));
        }
        Ok(())
    }

    pub fn status(&self) -> crate::drive::DriveStatus {
        if self.verify_volume().is_err() { return crate::drive::DriveStatus::Disconnected; }
        crate::drive::drive_status(&self.root)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub dir: String,
    pub cmd: String,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Repo {
    pub path: String,
    /// Nombre para mostrar; sin él se muestra la ruta (p. ej. ".").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default = "yes")]
    pub steps_in_worktrees: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub logo: Option<String>,
    pub drive_id: String,
    pub dir: String,
    #[serde(default)]
    pub repos: Vec<Repo>,
}

/// Apariencia de la app; `Auto` sigue al sistema.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub mac_root: PathBuf,
    pub drives: Vec<Drive>,
    pub excludes: Excludes,
    pub projects: Vec<Project>,
    pub theme: Theme,
    /// Ids de proyectos archivados en Vault: salen de la biblioteca, pero conservan su config y su estado.
    pub archived: std::collections::BTreeSet<String>,
}

impl Default for Config {
    fn default() -> Self {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default();
        Config {
            mac_root: home.join("Projects"),
            drives: vec![Drive {
                id: "main".into(),
                name: "MiPendrive".into(),
                root: if cfg!(target_os = "macos") { "/Volumes/MiPendrive/proyectos".into() } else { PathBuf::new() },
                volume_id: None,
            }],
            excludes: Excludes::default(),
            projects: vec![],
            theme: Theme::Auto,
            archived: Default::default(),
        }
    }
}

impl Config {
    /// El proyecto entero o ese repo está en Vault: `archived` guarda ids de proyecto (sin `/`) y
    /// claves `proyecto/repo`.
    pub fn is_archived(&self, project: &str, repo: &str) -> bool {
        self.archived.contains(project) || self.archived.contains(&format!("{project}/{repo}"))
    }

    /// Sin archivo: la config por defecto. JSON corrupto: error (no se pisa lo del usuario).
    pub fn load(data_dir: &Path) -> Result<Config> {
        Ok(fsutil::read_json(&data_dir.join("config.json"))?.unwrap_or_default())
    }

    pub fn save(&self, data_dir: &Path) -> Result<()> {
        fsutil::write_json_atomic(&data_dir.join("config.json"), self)
    }

    pub fn repo_paths(&self, project_id: &str, repo_path: &str) -> Result<RepoPaths> {
        let p = self
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .ok_or_else(|| EngineError::Invalid(format!("No existe el proyecto {project_id}")))?;
        let d = self
            .drives
            .iter()
            .find(|d| d.id == p.drive_id)
            .ok_or_else(|| EngineError::Invalid(format!("No existe el disco {}", p.drive_id)))?;
        if d.root.is_dir() { d.verify_volume()?; }
        RepoPaths::new(&self.mac_root, &d.root, &p.dir, repo_path)
    }
}

/// Solo normaliza; la unicidad (`-2`, `-3`) la resuelve quien guarda el proyecto.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        let c = match c {
            'á' | 'à' | 'ä' => 'a',
            'é' | 'è' | 'ë' => 'e',
            'í' | 'ì' | 'ï' => 'i',
            'ó' | 'ò' | 'ö' => 'o',
            'ú' | 'ù' | 'ü' => 'u',
            'ñ' => 'n',
            c if c.is_ascii_lowercase() || c.is_ascii_digit() => c,
            _ => '-',
        };
        if c != '-' || !out.is_empty() && !out.ends_with('-') {
            out.push(c);
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() { "proyecto".into() } else { out.into() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn un_disco_distinto_en_la_misma_ruta_no_esta_conectado() {
        let tmp = tempfile::tempdir().unwrap();
        let mut c = Config::default();
        c.drives[0].root = tmp.path().to_path_buf();
        c.drives[0].volume_id = Some("otro-volumen".into());
        assert!(c.drives[0].verify_volume().is_err());
        assert_eq!(c.drives[0].status(), crate::drive::DriveStatus::Disconnected);
    }

    #[test] fn config_defaults_and_roundtrip() {
        let t = tempfile::tempdir().unwrap();
        let c = Config::default();
        assert!(c.mac_root.ends_with("Projects"));
        assert_eq!(c.drives[0].root, Path::new(if cfg!(target_os = "macos") { "/Volumes/MiPendrive/proyectos" } else { "" }));
        c.save(t.path()).unwrap();
        assert_eq!(Config::load(t.path()).unwrap(), c);
    }
    #[test] fn config_load_rejects_corrupt_json() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("config.json"), "{ no es json").unwrap();
        assert!(Config::load(t.path()).is_err());
        // el archivo del usuario no se tocó
        assert_eq!(std::fs::read_to_string(t.path().join("config.json")).unwrap(), "{ no es json");
    }
    #[test] fn config_missing_fields_load_with_defaults() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("config.json"), r#"{"mac_root":"/m"}"#).unwrap();
        let c = Config::load(t.path()).unwrap();
        assert_eq!(c.mac_root, Path::new("/m"));
        assert_eq!(c.drives.len(), 1);
        assert_eq!(c.theme, Theme::Auto);
        std::fs::write(t.path().join("config.json"), r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(Config::load(t.path()).unwrap().theme, Theme::Dark);
    }
    #[test] fn config_partial_projects_and_repos_load_with_defaults() {
        let t = tempfile::tempdir().unwrap();
        let json = r#"{"projects":[
            {"id":"p","name":"P","drive_id":"main","dir":"P","repos":[{"path":"r"}]},
            {"id":"q","name":"Q","drive_id":"main","dir":"Q"}]}"#;
        std::fs::write(t.path().join("config.json"), json).unwrap();
        let c = Config::load(t.path()).unwrap();
        assert_eq!(c.projects[0].repos, vec![Repo { path: "r".into(), name: None, steps: vec![], steps_in_worktrees: true }]);
        assert_eq!(c.projects[0].logo, None);
        assert!(c.projects[1].repos.is_empty());
    }
    #[test] fn slug_normalizes() {
        assert_eq!(slug("Acme App!"), "acme-app");
        assert_eq!(slug("Ñandú  Café"), "nandu-cafe");
        assert_eq!(slug("!!!"), "proyecto");
    }
    #[test] fn repo_paths_unknown_project_is_invalid() {
        let c = Config::default();
        assert!(matches!(c.repo_paths("nada", "x"), Err(EngineError::Invalid(_))));
        let mut c = Config::default();
        c.projects.push(Project { id: "p".into(), name: "P".into(), logo: None, drive_id: "zzz".into(), dir: "P".into(), repos: vec![] });
        let e = c.repo_paths("p", "x").unwrap_err();
        assert_eq!(e.to_string(), "No existe el disco zzz");
    }
}
