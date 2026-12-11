//! Vault al arrancar: concilia lo archivado con lo que hay en el pendrive y libera árboles verificados.
use crate::{config::Config, engine::{self, paths::check_rel}};
use std::{fs, io, path::{Path, PathBuf}};

/// `(workdir, vault)` del disco si tiene el layout `penapp/workdir` y está presente.
pub fn layout(cfg: &Config, drive_id: &str) -> Option<(PathBuf, PathBuf)> {
    let disk = cfg.drives.iter().find(|d| d.id == drive_id)?;
    disk.verify_volume().ok()?;
    let root = &disk.root;
    let volume = root.parent()?.parent()?;
    (*root == volume.join("penapp/workdir") && root.is_dir()).then(|| (root.clone(), volume.join("penapp/vault")))
}

fn exists(p: &Path) -> Option<bool> {
    match fs::symlink_metadata(p) {
        Ok(_) => Some(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// Nombre en Vault (ZIP y staging, sin extensión) de un id: `p` o, para un repo, `p~ruta~del~repo`.
/// Los ids de proyecto son slugs sin `~`, así que no chocan.
pub fn vault_file(id: &str) -> String {
    id.replace('/', "~")
}

/// ZIP presente y carpeta ausente → archivado (por si el corte fue entre el ZIP y la config);
/// sin ZIP y con carpeta → ya no está archivado. Solo toca la lista `archived`; devuelve si cambió.
pub fn sync_archived(cfg: &mut Config) -> bool {
    let mut changed = false;
    for p in cfg.projects.clone() {
        let Some((workdir, vault)) = layout(cfg, &p.drive_id) else { continue };
        if p.id.contains('/') || check_rel(&p.id).is_err() || check_rel(&p.dir).is_err() { continue; }
        let mut ids = vec![(p.id.clone(), workdir.join(&p.dir))];
        for r in p.repos.iter().filter(|r| r.path != "." && check_rel(&r.path).is_ok()) {
            ids.push((format!("{}/{}", p.id, r.path), workdir.join(&p.dir).join(&r.path)));
        }
        for (id, dir) in ids {
            let zip = exists(&vault.join(format!("{}.zip", vault_file(&id))));
            match (cfg.archived.contains(&id), zip, exists(&dir)) {
                (false, Some(true), Some(false)) => changed |= cfg.archived.insert(id),
                (true, Some(false), Some(true)) => changed |= cfg.archived.remove(&id),
                _ => {}
            }
        }
    }
    changed
}

/// Vacía `penapp/vault/.penapp-verified` (nunca `.penapp-pending`) de los discos montados.
pub fn purge_verified(cfg: &Config) -> Vec<String> {
    let mut warns = Vec::new();
    for d in &cfg.drives {
        let Some((_, vault)) = layout(cfg, &d.id) else { continue };
        let verified = vault.join(".penapp-verified");
        if !fs::symlink_metadata(&verified).is_ok_and(|m| m.is_dir()) { continue; }
        let volume = vault.parent().and_then(Path::parent).unwrap_or(&vault);
        let _mounted = match engine::volume::open_volume(volume) {
            Ok(fd) => fd,
            Err(e) => {
                warns.push(format!("No purgué {}: {e}", verified.display()));
                continue;
            }
        };
        if let Err(e) = engine::purge_dir_contents(&verified, &vault) {
            warns.push(format!("No pude liberar el espacio de {}: {e}", verified.display()));
        }
    }
    warns
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Drive, Project};

    fn cfg(root: &Path) -> Config {
        Config {
            drives: vec![Drive { id: "main".into(), name: "d".into(), root: root.join("penapp/workdir"), volume_id: None }],
            projects: vec![Project { id: "p".into(), name: "P".into(), logo: None, drive_id: "main".into(), dir: "P".into(), repos: vec![] }],
            ..Config::default()
        }
    }

    #[test]
    fn marks_orphan_zip_as_archived_and_unmarks_after_restore() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        fs::create_dir_all(root.join("penapp/workdir")).unwrap();
        fs::create_dir_all(root.join("penapp/vault")).unwrap();
        let mut c = cfg(&root);
        assert!(!sync_archived(&mut c));
        fs::write(root.join("penapp/vault/p.zip"), "zip").unwrap();
        assert!(sync_archived(&mut c) && c.archived.contains("p"));
        // ZIP y carpeta a la vez (restauración cortada): no se decide nada
        fs::create_dir(root.join("penapp/workdir/P")).unwrap();
        assert!(!sync_archived(&mut c) && c.archived.contains("p"));
        fs::remove_file(root.join("penapp/vault/p.zip")).unwrap();
        assert!(sync_archived(&mut c) && c.archived.is_empty());
    }

    #[test]
    fn marks_and_unmarks_a_single_archived_repo() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        fs::create_dir_all(root.join("penapp/workdir/P")).unwrap();
        fs::create_dir_all(root.join("penapp/vault")).unwrap();
        let mut c = cfg(&root);
        c.projects[0].repos = vec![crate::config::Repo { path: "web/app".into(), name: None, steps: vec![], steps_in_worktrees: false }];
        assert_eq!(vault_file("p/web/app"), "p~web~app");
        fs::write(root.join("penapp/vault/p~web~app.zip"), "zip").unwrap();
        assert!(sync_archived(&mut c) && c.archived.contains("p/web/app") && !c.archived.contains("p"));
        assert!(c.is_archived("p", "web/app") && !c.is_archived("p", "otro"));
        fs::remove_file(root.join("penapp/vault/p~web~app.zip")).unwrap();
        fs::create_dir_all(root.join("penapp/workdir/P/web/app")).unwrap();
        assert!(sync_archived(&mut c) && c.archived.is_empty());
    }

    #[test]
    fn purges_only_verified_and_keeps_pending() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let vault = root.join("penapp/vault");
        fs::create_dir_all(root.join("penapp/workdir")).unwrap();
        fs::create_dir_all(vault.join(".penapp-verified/p/sub")).unwrap();
        fs::create_dir_all(vault.join(".penapp-pending/p.archivar")).unwrap();
        fs::write(vault.join(".penapp-verified/p/sub/f"), "x").unwrap();
        fs::write(vault.join(".penapp-pending/p.archivar/f"), "y").unwrap();
        assert!(purge_verified(&cfg(&root)).is_empty());
        assert!(vault.join(".penapp-verified").is_dir() && !vault.join(".penapp-verified/p").exists());
        assert!(vault.join(".penapp-pending/p.archivar/f").exists());
    }
}
