//! Motor de Vault; las operaciones transaccionales requieren coordinación exclusiva del llamador.
use super::{anchored::Dir, error::{EngineError, IoCtx, Result}, fsutil, paths, platform};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::Command,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    Dir(u32),
    File(u32, u64),
    Link(String),
}

fn invalid(message: impl Into<String>) -> EngineError { EngineError::Invalid(message.into()) }
fn zip_err(e: zip::result::ZipError) -> EngineError { invalid(format!("ZIP inválido: {e}")) }

fn real_dir(path: &Path) -> Result<()> {
    paths::real_ancestors(path)?;
    if !path.is_absolute() || !platform::real_directory(&fs::symlink_metadata(path).at(path)?) {
        return Err(invalid(format!("No es una carpeta real: {}", path.display())));
    }
    Ok(())
}

fn portable_rel(root: &Path, path: &Path) -> Result<String> {
    path.strip_prefix(root).map_err(|_| invalid("Ruta fuera del proyecto."))?
        .components().map(|p| match p {
            Component::Normal(part) => part.to_str().ok_or_else(|| invalid(format!("Ruta no UTF-8: {}", path.display()))),
            _ => Err(invalid(format!("Ruta inválida: {}", path.display()))),
        }).collect::<Result<Vec<_>>>().map(|parts| parts.join("/"))
}

fn real_entry(entry: &fs::DirEntry) -> io::Result<bool> {
    entry.metadata().map(|m| platform::real_directory(&m))
}

fn scan_excluding(root: &Path, excluded: &BTreeSet<String>) -> Result<BTreeMap<String, Entry>> {
    fn visit(root: &Path, dir: &Path, excluded: &BTreeSet<String>, out: &mut BTreeMap<String, Entry>) -> Result<()> {
        for entry in fs::read_dir(dir).at(dir)? {
            let entry = entry.at(dir)?;
            let path = entry.path();
            let name = portable_rel(root, &path)?;
            if excluded.contains(&name) { continue; }
            paths::check_key(&name)?;
            let meta = fs::symlink_metadata(&path).at(&path)?;
            platform::check_access(&path)?;
            let mode = platform::mode(&meta);
            let value = if meta.file_type().is_symlink() && !cfg!(windows) {
                let target = fs::read_link(&path).at(&path)?;
                Entry::Link(target.to_str().ok_or_else(|| invalid("Un enlace tiene un destino que no es UTF-8."))?.to_string())
            } else if platform::reparse(&meta) {
                return Err(invalid(format!("Enlace o unión no soportado: {}", path.display())));
            } else if meta.is_dir() {
                Entry::Dir(mode)
            } else if meta.is_file() {
                Entry::File(mode, meta.len())
            } else {
                return Err(invalid(format!("Tipo de archivo no soportado: {}", path.display())));
            };
            let is_dir = matches!(value, Entry::Dir(_));
            out.insert(name, value);
            if is_dir { visit(root, &path, excluded, out)?; }
        }
        Ok(())
    }
    real_dir(root)?;
    platform::check_access(root)?;
    let mut out = BTreeMap::new();
    visit(root, root, excluded, &mut out)?;
    Ok(out)
}

fn contains_git(dir: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name() == ".git" { return Ok(true); }
        if real_entry(&entry)? && contains_git(&entry.path())? { return Ok(true); }
    }
    Ok(false)
}

/// Conserva candidatas sin Git comprobable o con repos anidados.
fn safe_exclusions(root: &Path, ex: &super::Excludes) -> Result<BTreeSet<String>> {
    fn visit(root: &Path, dir: &Path, git: Option<&Path>, in_git: bool, ex: &super::Excludes, out: &mut BTreeSet<String>) -> Result<()> {
        let git_marker = dir.join(".git");
        let git = if fs::symlink_metadata(&git_marker).is_ok() { Some(dir) } else { git };
        for entry in fs::read_dir(dir).at(dir)? {
            let entry = entry.at(dir)?;
            let path = entry.path();
            if !real_entry(&entry).at(&path)? { continue; }
            let is_git = entry.file_name() == ".git";
            if !in_git && !is_git && ex.dirs.iter().any(|n| OsStr::new(n) == entry.file_name()) {
                let safe = if let Some(repo) = git {
                    if matches!(contains_git(&path), Ok(false)) {
                        match portable_rel(repo, &path) {
                            Ok(rel) => super::git::tracked_under(repo, &[rel]).is_ok_and(|set| set.is_empty()),
                            Err(_) => false,
                        }
                    } else { false }
                } else { false };
                if safe {
                    out.insert(portable_rel(root, &path)?);
                    continue;
                }
            }
            visit(root, &path, git, in_git || is_git, ex, out)?;
        }
        Ok(())
    }
    real_dir(root)?;
    let mut out = BTreeSet::new();
    visit(root, root, None, false, ex, &mut out)?;
    Ok(out)
}

fn check_omitted(root: &Path, omitted: &BTreeSet<String>) -> Result<()> {
    for name in omitted {
        let path = root.join(name);
        if real_dir(&path).is_err()
            || contains_git(&path).at(&path)?
        {
            return Err(invalid(format!("La carpeta excluida cambió o contiene Git: {}", path.display())));
        }
    }
    Ok(())
}

fn guard_worktrees(root: &Path) -> Result<()> {
    fn visit(root: &Path, dir: &Path) -> Result<()> {
        let git = dir.join(".git");
        match fs::symlink_metadata(&git) {
            Ok(m) if platform::real_directory(&m) => {
                let output = Command::new("git").arg("-C").arg(dir).args(["worktree", "list", "--porcelain", "-z"]).output().at(dir)?;
                if !output.status.success() { return Err(EngineError::Git(String::from_utf8_lossy(&output.stderr).into_owned())); }
                for path in output.stdout.split(|b| *b == 0).filter_map(|line| line.strip_prefix(b"worktree ")) {
                    let wt = Path::new(std::str::from_utf8(path).map_err(|_| invalid("Ruta de worktree no es UTF-8."))?);
                    let real = dunce::canonicalize(wt).at(wt)?;
                    if !real.starts_with(dunce::canonicalize(root).at(root)?) {
                        return Err(invalid(format!("El worktree {} está fuera del proyecto.", wt.display())));
                    }
                }
            }
            Ok(m) if m.is_file() && !platform::reparse(&m) => {
                let text = fs::read_to_string(&git).at(&git)?;
                let target = text.lines().find_map(|l| l.strip_prefix("gitdir:"))
                    .ok_or_else(|| invalid(format!("Enlace Git inválido: {}", git.display())))?.trim();
                let path = Path::new(target);
                let resolved = if path.is_absolute() { path.to_path_buf() } else { dir.join(path) };
                if !dunce::canonicalize(&resolved).at(&resolved)?.starts_with(dunce::canonicalize(root).at(root)?) {
                    return Err(invalid(format!("El enlace Git {} apunta fuera del proyecto.", git.display())));
                }
            }
            Ok(_) => return Err(invalid(format!("Entrada Git no soportada: {}", git.display()))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).at(&git),
        }
        for entry in fs::read_dir(dir).at(dir)? {
            let entry = entry.at(dir)?;
            if entry.file_name() != ".git" && real_entry(&entry).at(&entry.path())? {
                visit(root, &entry.path())?;
            }
        }
        Ok(())
    }
    visit(root, root)
}

fn absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(EngineError::DestinationExists(path.to_path_buf())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).at(path),
    }
}

fn no_pending_retire(archive: &Path) -> Result<()> {
    let parent = archive.parent().ok_or_else(|| invalid("ZIP inválido."))?;
    for entry in fs::read_dir(parent).at(parent)? {
        let entry = entry.at(parent)?;
        if entry.file_name().to_string_lossy().starts_with(".penapp-retirar-") {
            return Err(invalid(format!("Hay una restauración pendiente en {}; revisala antes de continuar.", entry.path().display())));
        }
    }
    Ok(())
}

pub fn staging_dirs(vault: &Path) -> Result<(PathBuf, PathBuf)> {
    let root = Dir::open(vault)?;
    for name in [".penapp-pending", ".penapp-verified"] {
        let name = OsStr::new(name);
        root.mkdir(name, 0o700, true)?;
        root.child(name)?.sync()?;
    }
    root.sync()?;
    Ok((vault.join(".penapp-pending"), vault.join(".penapp-verified")))
}

fn file_name(path: &Path) -> Result<&OsStr> {
    path.file_name().ok_or_else(|| invalid(format!("Ruta sin nombre: {}", path.display())))
}

fn rename_exclusive(from: &Dir, source: &Path, to: &Dir, dest: &Path) -> Result<()> {
    from.rename(file_name(source)?, to, file_name(dest)?)?;
    from.sync()?;
    to.sync()
}

struct ArchiveDirs { src: Dir, stage: Dir, done: Dir }

fn complete_archive(project: &Path, archive: &Path, pending: &Path, verified: &Path, omitted: &BTreeSet<String>, dirs: &ArchiveDirs, check: &dyn Fn(&Path) -> Result<()>) -> Result<()> {
    let operation = (|| {
        check_omitted(pending, omitted)?;
        verify_excluding(&mut open_archive(archive)?, pending, omitted)?;
        check_omitted(pending, omitted)?;
        check(pending)?;
        verify_excluding(&mut open_archive(archive)?, pending, omitted)?;
        check_omitted(pending, omitted)?;
        check(pending)?;
        rename_exclusive(&dirs.stage, pending, &dirs.done, verified)
    })();
    if let Err(error) = operation {
        if pending.exists() && let Err(rollback) = rename_exclusive(&dirs.stage, pending, &dirs.src, project) {
            return Err(invalid(format!("{error}. El árbol se conservó en {}: {rollback}", pending.display())));
        }
        return Err(error);
    }
    Ok(())
}

/// El llamador debe mantener la cola y la preparación detenidas, comprobar que no hay copias
/// en la Mac y cerrar procesos externos. El árbol verificado queda retenido para purga posterior.
pub fn archive_project(project: &Path, archive: &Path, pending: &Path, verified: &Path, excludes: &super::Excludes) -> Result<()> {
    archive_project_checked(project, archive, pending, verified, excludes, &|_| Ok(()))
}

/// Como `archive_project`, con una comprobación de actividad después de verificar el árbol movido.
pub fn archive_project_checked(project: &Path, archive: &Path, pending: &Path, verified: &Path, excludes: &super::Excludes, check: &dyn Fn(&Path) -> Result<()>) -> Result<()> {
    real_dir(project)?;
    let dirs = ArchiveDirs { src: Dir::parent(project)?, stage: Dir::parent(pending)?, done: Dir::parent(verified)? };
    let vault = Dir::parent(archive)?;
    let dev = dirs.src.volume()?;
    if dirs.stage.volume()? != dev || dirs.done.volume()? != dev || vault.volume()? != dev
        || Dir::open(project)?.volume()? != dev
        || [pending, verified, archive].iter().any(|p| p.starts_with(project))
    {
        return Err(invalid("Vault y el proyecto deben estar en el mismo volumen y no superponerse."));
    }
    absent(pending)?;
    absent(verified)?;
    absent(archive)?;
    no_pending_retire(archive)?;
    guard_worktrees(project)?;
    let omitted = create_archive_filtered(project, archive, excludes)?;
    if let Err(error) = rename_exclusive(&dirs.src, project, &dirs.stage, pending) {
        if pending.exists() && let Err(rollback) = rename_exclusive(&dirs.stage, pending, &dirs.src, project) {
            return Err(invalid(format!("{error}. El árbol se conservó en {}: {rollback}", pending.display())));
        }
        return Err(error);
    }
    complete_archive(project, archive, pending, verified, &omitted, &dirs, check)
}

/// Libera el espacio del árbol ya verificado contra el ZIP. Nunca toca `.penapp-pending`:
/// `verified_root` tiene que ser el directorio `.penapp-verified` y el árbol, hijo directo.
pub fn purge_verified(verified_root: &Path, id: &str) -> Result<()> {
    if verified_root.file_name() != Some(OsStr::new(".penapp-verified")) {
        return Err(invalid("Solo se purga .penapp-verified."));
    }
    super::paths::check_rel(id)?;
    if id.contains('/') { return Err(invalid("Identificador inválido.")); }
    real_dir(verified_root)?;
    super::remove_tree(&verified_root.join(id), verified_root, &super::Cancel::default())
}

/// Retoma un archivado cortado dejado en `pending`. Con ZIP presente intenta completar la
/// verificación (y el paso a `verified`); si no puede, devuelve el árbol al workdir sin pisar nada.
/// Sin ZIP solo devuelve el árbol. Nunca borra.
pub fn resume_archive(project: &Path, archive: &Path, pending: &Path, verified: &Path, excludes: &super::Excludes, check: &dyn Fn(&Path) -> Result<()>) -> Result<()> {
    real_dir(pending)?;
    let dirs = ArchiveDirs { src: Dir::parent(project)?, stage: Dir::parent(pending)?, done: Dir::parent(verified)? };
    let dev = dirs.src.volume()?;
    if dirs.stage.volume()? != dev || dirs.done.volume()? != dev || Dir::open(pending)?.volume()? != dev {
        return Err(invalid("Vault y el proyecto deben estar en el mismo volumen."));
    }
    absent(project)?;
    match fs::symlink_metadata(archive) {
        Ok(m) if m.is_file() => {
            absent(verified)?;
            // Recalcular los excluidos es seguro: la verificación es byte a byte contra el ZIP.
            let omitted = safe_exclusions(pending, excludes)?;
            complete_archive(project, archive, pending, verified, &omitted, &dirs, check)
        }
        Ok(_) => Err(invalid(format!("{} no es un archivo normal; el árbol sigue en {}.", archive.display(), pending.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => rename_exclusive(&dirs.stage, pending, &dirs.src, project),
        Err(e) => Err(e).at(archive),
    }
}

fn identity(file: &File, path: &Path) -> Result<(platform::Identity, u64, std::time::SystemTime)> {
    let md = file.metadata().at(path)?;
    Ok((platform::identity(file).at(path)?, md.len(), md.modified().at(path)?))
}

/// El llamador debe coordinar escrituras y usar un staging propio en el mismo volumen.
pub fn restore_project(archive: &Path, project: &Path, staging: &Path) -> Result<()> {
    let vault = Dir::parent(archive)?;
    let target = Dir::parent(project)?;
    let stage = Dir::parent(staging)?;
    let name = file_name(archive)?;
    let mut source = vault.open_file(name)?;
    let before = identity(&source, archive)?;
    let fingerprint = super::snapshot::fingerprint(&mut source).at(archive)?;
    let dev = before.0.volume;
    if target.volume()? != dev || stage.volume()? != dev || vault.volume()? != dev {
        return Err(invalid("La restauración debe permanecer en el mismo volumen."));
    }
    no_pending_retire(archive)?;
    match fs::symlink_metadata(project) {
        // Un corte entre publicar y retirar el ZIP dejó ambos: se completa solo si el destino es idéntico al ZIP.
        Ok(_) => verify(&mut open_archive(archive)?, project).map_err(|e| invalid(format!(
            "Ya existe {} y no coincide con el ZIP ({e}); no se tocó nada.", project.display())))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match fs::symlink_metadata(staging) {
                // Un corte previo dejó el staging: se reusa solo si es idéntico al ZIP; nunca se borra.
                Ok(_) => verify(&mut open_archive(archive)?, staging).map_err(|e| invalid(format!(
                    "Hay una restauración previa incompleta en {} ({e}); revisala o borrala y reintentá.", staging.display())))?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => extract_to_staging(archive, staging)?,
                Err(e) => return Err(e).at(staging),
            }
            if identity(&source, archive)? != before || identity(&vault.open_file(name)?, archive)? != before {
                return Err(invalid("El ZIP cambió durante la restauración; se conservó."));
            }
            rename_exclusive(&stage, staging, &target, project)?;
        }
        Err(e) => return Err(e).at(project),
    }
    repair_internal_worktrees(project, &|| {
        if Dir::open(project)?.volume()? != dev { return Err(invalid("El proyecto ya no está en el volumen del ZIP.")); }
        vault.check()?;
        Ok(())
    }).map_err(|e| invalid(format!("El proyecto se restauró pero no pude reparar sus worktrees: {e}. El ZIP se conservó; reintentá la restauración.")))?;
    if identity(&source, archive)? != before || identity(&vault.open_file(name)?, archive)? != before {
        return Err(invalid("La restauración y un ZIP distinto quedaron presentes; no se borró el ZIP."));
    }
    let private_name = format!(".penapp-retirar-{}", fsutil::unique_name());
    let private_path = archive.with_file_name(&private_name);
    let private_name = OsStr::new(&private_name);
    vault.mkdir(private_name, 0o700, false)?;
    let private = vault.child(private_name)?;
    let retired_name = OsStr::new("archivo.zip");
    vault.sync()?;
    vault.rename(name, &private, retired_name)?;
    vault.sync()?;
    private.sync()?;
    let mut moved = private.open_file(retired_name)?;
    let after = identity(&moved, &private_path)?;
    if after != before || identity(&source, archive)? != after
        || super::snapshot::fingerprint(&mut moved).at(&private_path)? != fingerprint
    {
        if private.rename(retired_name, &vault, name).is_ok() { vault.sync()?; }
        return Err(invalid(format!("El ZIP cambió; se conservó en {} o en {}.", archive.display(), private_path.display())));
    }
    drop((moved, source));
    private.unlink(retired_name, false)?;
    private.sync()?;
    drop(private);
    vault.unlink(private_name, true)?;
    vault.sync()
}

/// Reescribe los enlaces de los worktrees internos de cada repo del árbol (la ruta pudo cambiar).
fn repair_internal_worktrees(root: &Path, check: &dyn Fn() -> Result<()>) -> Result<()> {
    fn linked(repo: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
        for entry in fs::read_dir(dir).at(dir)? {
            let entry = entry.at(dir)?;
            let path = entry.path();
            if entry.file_name() == ".git" || !real_entry(&entry).at(&path)? { continue; }
            let git = path.join(".git");
            if let Ok(mut source) = open_source(&git) {
                let mut text = String::new();
                source.read_to_string(&mut text).at(&git)?;
                if super::git::is_linked_worktree(&text) {
                    out.push(portable_rel(repo, &path)?);
                }
            }
            if !fs::symlink_metadata(&git).is_ok_and(|m| platform::real_directory(&m)) { linked(repo, &path, out)?; }
        }
        Ok(())
    }
    fn visit(dir: &Path, check: &dyn Fn() -> Result<()>) -> Result<()> {
        if fs::symlink_metadata(dir.join(".git")).is_ok_and(|m| platform::real_directory(&m)) {
            let mut wts = Vec::new();
            linked(dir, dir, &mut wts)?;
            super::git::repair_worktrees_with(dir, &wts, check)?;
        }
        for entry in fs::read_dir(dir).at(dir)? {
            let entry = entry.at(dir)?;
            if entry.file_name() != ".git" && real_entry(&entry).at(&entry.path())? { visit(&entry.path(), check)?; }
        }
        Ok(())
    }
    visit(root, check)
}

fn open_archive(path: &Path) -> Result<ZipArchive<File>> {
    ZipArchive::new(open_source(path)?).map_err(zip_err)
}

fn open_source(path: &Path) -> Result<File> {
    Dir::parent(path)?.open_file(file_name(path)?)
}

fn parent_at<'a>(root: &Dir, name: &'a str) -> Result<(Dir, &'a OsStr)> {
    let path = Path::new(name);
    let parent = path.parent().ok_or_else(|| invalid("Ruta de staging inválida."))?;
    Ok((root.descend(parent)?, file_name(path)?))
}

/// Valida nombres, tipos, duplicados y ancestros antes de escribir en staging.
fn inventory(zip: &mut ZipArchive<File>) -> Result<(u32, BTreeMap<String, Entry>)> {
    let comment = std::str::from_utf8(zip.comment()).map_err(|_| invalid("Cabecera de PENAPP inválida."))?;
    let mode = comment.strip_prefix("PENAPP1:").and_then(|s| u32::from_str_radix(s, 8).ok())
        .filter(|m| *m <= 0o7777).ok_or_else(|| invalid("Falta el modo de la carpeta del proyecto."))?;
    let mut entries = BTreeMap::new();
    let mut folded = BTreeSet::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(zip_err)?;
        let raw = std::str::from_utf8(f.name_raw()).map_err(|_| invalid("Nombre ZIP no es UTF-8."))?.to_string();
        let name = raw.strip_suffix('/').unwrap_or(&raw);
        let path = Path::new(name);
        if paths::check_key(name).is_err() || f.enclosed_name().as_deref() != Some(path)
        { return Err(invalid(format!("Ruta ZIP inválida: {raw}"))); }
        if !folded.insert(name.to_lowercase()) { return Err(invalid(format!("Ruta ZIP duplicada: {name}"))); }
        let unix = f.unix_mode().ok_or_else(|| invalid(format!("Faltan permisos de {name}")))?;
        let typ = unix & 0o170000;
        let mode = unix & 0o7777;
        let value = match typ {
            0o040000 if f.is_dir() && f.size() == 0 => {
                let mut byte = [0];
                if f.read(&mut byte).at(path)? != 0 { return Err(invalid(format!("Carpeta ZIP con contenido: {name}"))); }
                Entry::Dir(mode)
            }
            0o100000 if !f.is_dir() => Entry::File(mode, f.size()),
            0o120000 if !f.is_dir() && f.size() <= 65536 => {
                let mut bytes = Vec::new();
                let size = f.size();
                (&mut f).take(65537).read_to_end(&mut bytes).at(path)?;
                if bytes.len() as u64 != size { return Err(invalid(format!("Enlace ZIP inválido: {name}"))); }
                Entry::Link(String::from_utf8(bytes).map_err(|_| invalid("Destino de enlace no es UTF-8."))?)
            }
            _ => return Err(invalid(format!("Tipo ZIP no soportado: {name}"))),
        };
        entries.insert(name.to_string(), value);
    }
    for name in entries.keys() {
        let mut parent = Path::new(name).parent();
        while let Some(p) = parent.filter(|p| !p.as_os_str().is_empty()) {
            let key = portable_rel(Path::new(""), p)?;
            if !matches!(entries.get(&key), Some(Entry::Dir(_))) {
                return Err(invalid(format!("Ancestro ZIP no es carpeta: {key}")));
            }
            parent = p.parent();
        }
    }
    Ok((mode, entries))
}

fn compare_streams(a: &mut dyn Read, b: &mut dyn Read, path: &Path) -> Result<()> {
    let (mut x, mut y) = ([0u8; 65536], [0u8; 65536]);
    loop {
        let n = a.read(&mut x).at(path)?;
        let mut got = 0;
        while got < n {
            let m = b.read(&mut y[got..n]).at(path)?;
            if m == 0 { return Err(invalid(format!("Contenido distinto: {}", path.display()))); }
            got += m;
        }
        if x[..n] != y[..n] { return Err(invalid(format!("Contenido distinto: {}", path.display()))); }
        if n == 0 {
            if b.read(&mut y[..1]).at(path)? != 0 { return Err(invalid(format!("Contenido distinto: {}", path.display()))); }
            return Ok(());
        }
    }
}

fn verify_excluding(zip: &mut ZipArchive<File>, root: &Path, excluded: &BTreeSet<String>) -> Result<()> {
    let (mode, entries) = inventory(zip)?;
    if platform::mode(&fs::symlink_metadata(root).at(root)?) != mode || scan_excluding(root, excluded)? != entries {
        return Err(invalid("El árbol no coincide con el ZIP."));
    }
    for (name, entry) in &entries {
        if matches!(entry, Entry::File(..)) {
            let mut zipped = zip.by_name(name).map_err(zip_err)?;
            let path = root.join(name);
            let mut file = open_source(&path)?;
            compare_streams(&mut zipped, &mut file, &path)?;
        }
    }
    if scan_excluding(root, excluded)? != entries { return Err(invalid("El proyecto cambió durante la verificación.")); }
    Ok(())
}

fn verify(zip: &mut ZipArchive<File>, root: &Path) -> Result<()> {
    verify_excluding(zip, root, &BTreeSet::new())
}

/// Crea y verifica un ZIP publicado sin reemplazar un archivo existente.
pub fn create_archive(project: &Path, destination: &Path) -> Result<()> {
    create_archive_with(project, destination, &BTreeSet::new())
}

pub fn create_archive_filtered(project: &Path, destination: &Path, excludes: &super::Excludes) -> Result<BTreeSet<String>> {
    let omitted = safe_exclusions(project, excludes)?;
    create_archive_with(project, destination, &omitted)?;
    Ok(omitted)
}

fn create_archive_with(project: &Path, destination: &Path, excluded: &BTreeSet<String>) -> Result<()> {
    real_dir(project)?;
    let parent = destination.parent().ok_or_else(|| invalid("Destino ZIP inválido."))?;
    real_dir(parent)?;
    if parent.starts_with(project) || !destination.is_absolute() { return Err(invalid("El ZIP no puede estar dentro del proyecto.")); }
    let entries = scan_excluding(project, excluded)?;
    let size = entries.values().try_fold(0u64, |n, e| match e {
        Entry::File(_, s) => n.checked_add(*s).ok_or_else(|| invalid("El proyecto es demasiado grande.")),
        _ => Ok(n),
    })?;
    if fsutil::free_bytes(parent)? < size { return Err(invalid("No hay espacio suficiente para el ZIP.")); }
    let parent_fd = Dir::open(parent)?;
    let tmp_name = format!(".penapp-vault-{}.tmp", fsutil::unique_name());
    let tmp = parent.join(&tmp_name);
    let tmp_name = OsStr::new(&tmp_name);
    let file = parent_fd.create(tmp_name)?;
    let result = (|| {
        let mut writer = ZipWriter::new(file);
        writer.set_comment(format!("PENAPP1:{:o}", platform::mode(&fs::symlink_metadata(project).at(project)?)));
        for (name, value) in &entries {
            let path = project.join(name);
            match value {
                Entry::Dir(mode) => writer.add_directory(format!("{name}/"), SimpleFileOptions::default().unix_permissions(*mode)).map_err(zip_err)?,
                Entry::File(mode, _) => {
                    writer.start_file(name, SimpleFileOptions::default().unix_permissions(*mode).compression_method(CompressionMethod::Deflated).large_file(true)).map_err(zip_err)?;
                    io::copy(&mut open_source(&path)?, &mut writer).at(&path)?;
                }
                Entry::Link(target) => writer.add_symlink(name, target, SimpleFileOptions::default()).map_err(zip_err)?,
            }
        }
        let file = writer.finish().map_err(zip_err)?;
        file.sync_all().at(&tmp)?;
        let mut zip = ZipArchive::new(file).map_err(zip_err)?;
        verify_excluding(&mut zip, project, excluded)?;
        drop(zip);
        parent_fd.rename(tmp_name, &parent_fd, file_name(destination)?)?;
        parent_fd.sync()?;
        Ok(())
    })();
    if result.is_err() { let _ = parent_fd.unlink(tmp_name, false); }
    result
}

/// Extrae en una carpeta nueva y verifica el staging contra el ZIP; nunca borra el ZIP.
pub fn extract_to_staging(archive: &Path, staging: &Path) -> Result<()> {
    let parent = staging.parent().ok_or_else(|| invalid("Destino de staging inválido."))?;
    real_dir(parent)?;
    if !staging.is_absolute() { return Err(invalid("Destino de staging inválido.")); }
    let mut zip = open_archive(archive)?;
    let (root_mode, entries) = inventory(&mut zip)?;
    let size = entries.values().try_fold(0u64, |n, e| match e {
        Entry::File(_, s) => n.checked_add(*s).ok_or_else(|| invalid("El ZIP es demasiado grande.")),
        _ => Ok(n),
    })?;
    if fsutil::free_bytes(parent)? < size { return Err(invalid("No hay espacio suficiente para restaurar.")); }
    let parent_fd = Dir::open(parent)?;
    let stage_name = file_name(staging)?;
    absent(staging)?;
    let layout: super::Snapshot = entries.iter().map(|(name, entry)| {
        let kind = match entry {
            Entry::Dir(mode) => super::Kind::DirMode { mode: *mode },
            Entry::File(mode, size) => super::Kind::File { size: *size, mode: *mode, mtime_s: 0, mtime_ns: 0, digest: None },
            Entry::Link(target) => super::Kind::Symlink { target: target.clone() },
        };
        (name.clone(), kind)
    }).collect();
    super::copy::probe(parent, staging, &layout, &super::Snapshot::new(), root_mode, &|| parent_fd.check())?;
    parent_fd.mkdir(stage_name, 0o700, false)?;
    let root_fd = parent_fd.child(stage_name)?;
    for (name, entry) in &entries {
        if matches!(entry, Entry::Dir(_)) {
            let (parent, component) = parent_at(&root_fd, name)?;
            parent.mkdir(component, 0o700, false)?;
        }
    }
    for (name, entry) in &entries {
        if let Entry::File(mode, size) = entry {
            let path = staging.join(name);
            let (parent, component) = parent_at(&root_fd, name)?;
            let mut target = parent.create(component)?;
            let mut source = zip.by_name(name).map_err(zip_err)?;
            let written = io::copy(&mut (&mut source).take(size.saturating_add(1)), &mut target).at(&path)?;
            if written != *size { return Err(invalid(format!("Tamaño ZIP incorrecto: {name}"))); }
            platform::set_mode(&target, *mode).at(&path)?;
            target.sync_all().at(&path)?;
        }
    }
    for (name, entry) in &entries {
        if let Entry::Link(target) = entry {
            let (parent, component) = parent_at(&root_fd, name)?;
            parent.link(component, target)?;
        }
    }
    for (name, entry) in entries.iter().rev() {
        if let Entry::Dir(mode) = entry {
            let (parent, component) = parent_at(&root_fd, name)?;
            let dir = parent.child(component)?;
            dir.set_mode(*mode)?;
            dir.sync()?;
        }
    }
    root_fd.set_mode(root_mode)?;
    verify(&mut zip, staging)?;
    root_fd.sync()?;
    parent_fd.sync()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn rejects_unportable_names_before_archiving_or_restoring() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("NUL.txt"), "conservar").unwrap();
        let archive = root.join("project.zip");
        assert!(create_archive(&project, &archive).is_err());
        assert_eq!(fs::read(project.join("NUL.txt")).unwrap(), b"conservar");
        assert!(!archive.exists());

        let mut zip = ZipWriter::new(File::create(&archive).unwrap());
        zip.set_comment("PENAPP1:755");
        zip.start_file("NUL.txt", SimpleFileOptions::default().unix_permissions(0o644)).unwrap();
        zip.finish().unwrap();
        assert!(extract_to_staging(&archive, &root.join("staging")).is_err());
        assert!(archive.is_file());
        assert!(!root.join("staging").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn archive_refuses_an_explicit_acl_before_removing_project() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        let secret = project.join(".env");
        fs::write(&secret, "conservar").unwrap();
        assert!(Command::new("chmod").args(["+a", "everyone deny write"]).arg(&secret).status().unwrap().success());
        let archive = root.join("project.zip");
        let (pending, verified) = staging_dirs(&root).unwrap();
        let err = archive_project(&project, &archive, &pending.join("p"), &verified.join("p"), &super::super::Excludes::default())
            .unwrap_err();
        assert!(err.to_string().contains(".env"), "{err}");
        assert!(!archive.exists());
        assert_eq!(fs::read(&secret).unwrap(), b"conservar");
        assert!(Command::new("chmod").arg("-N").arg(&secret).status().unwrap().success());
    }
    use std::{fs, io::Write};
    #[cfg(unix)]
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn archive_excludes_only_safe_regenerable_directories() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let project = root.join("proyecto");
        let repo = project.join("repo");
        crate::engine::testutil::init_repo(&repo);
        crate::engine::testutil::write(&repo, "node_modules/generated", "regenerable");
        crate::engine::testutil::write(&repo, "target/tracked", "importante");
        crate::engine::testutil::git(&repo, &["add", "-f", "target/tracked"]);
        crate::engine::testutil::init_repo(&repo.join(".next/checkout"));
        crate::engine::testutil::write(&repo, ".git/node_modules/metadata", "administrativo");
        crate::engine::testutil::write(&project, "node_modules/sin-git", "conservar");
        let archive = root.join("proyecto.zip");
        let excluded = create_archive_filtered(&project, &archive, &super::super::Excludes::default()).unwrap();
        assert_eq!(excluded, BTreeSet::from(["repo/node_modules".to_string()]));
        let stage = root.join("stage");
        extract_to_staging(&archive, &stage).unwrap();
        assert!(!stage.join("repo/node_modules").exists());
        assert!(stage.join("repo/target/tracked").exists());
        assert!(stage.join("repo/.next/checkout/.git").exists());
        assert!(stage.join("repo/.git/node_modules/metadata").exists());
        assert!(stage.join("node_modules/sin-git").exists());
    }

    #[test]
    fn keeps_candidate_when_git_cannot_check_it() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let project = root.join("proyecto");
        fs::create_dir_all(project.join(".git")).unwrap();
        crate::engine::testutil::write(&project, "node_modules/propio", "datos");
        let zip = root.join("proyecto.zip");
        let excluded = create_archive_filtered(&project, &zip, &super::super::Excludes::default()).unwrap();
        assert!(excluded.is_empty());
        extract_to_staging(&zip, &root.join("stage")).unwrap();
        assert_eq!(fs::read(root.join("stage/node_modules/propio")).unwrap(), b"datos");
    }

    #[test]
    fn immutable_filter_verifies_tree_after_its_worktree_links_break() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let project = root.join("proyecto");
        crate::engine::testutil::repo_with_worktree(&project);
        crate::engine::testutil::write(&project, ".worktrees/wt/node_modules/cache", "x");
        let archive = root.join("archivo.zip");
        let omitted = create_archive_filtered(&project, &archive, &super::super::Excludes::default()).unwrap();
        assert!(omitted.contains(".worktrees/wt/node_modules"));
        let moved = root.join("movido");
        fs::rename(&project, &moved).unwrap();
        verify_excluding(&mut open_archive(&archive).unwrap(), &moved, &omitted).unwrap();
    }

    #[test]
    fn transactional_archive_and_restore_preserve_project_and_remove_zip_after_commit() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let workdir = root.join("workdir");
        let vault = root.join("vault");
        let pending = root.join("pending");
        let verified = root.join("verified");
        for d in [&workdir, &vault, &pending, &verified] { fs::create_dir(d).unwrap(); }
        let project = workdir.join("proyecto");
        crate::engine::testutil::repo_with_worktree(&project.join("repo"));
        crate::engine::testutil::write(&project, ".env", "secreto");
        crate::engine::testutil::write(&project, "repo/node_modules/a", "cache");
        let zip = vault.join("proyecto.zip");
        archive_project(&project, &zip, &pending.join("proyecto"), &verified.join("proyecto"), &super::super::Excludes::default()).unwrap();
        assert!(!project.exists());
        assert!(verified.join("proyecto/.env").exists());
        assert!(zip.exists());
        restore_project(&zip, &project, &pending.join("restauracion")).unwrap();
        assert_eq!(fs::read(project.join(".env")).unwrap(), b"secreto");
        assert!(!project.join("repo/node_modules").exists());
        crate::engine::testutil::git(&project.join("repo/.worktrees/wt"), &["status", "--porcelain"]);
        assert!(!zip.exists());
    }

    #[test]
    fn transactional_archive_refuses_collision_without_touching_project() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending", "verified"] { fs::create_dir(root.join(n)).unwrap(); }
        let project = root.join("workdir/proyecto");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("datos"), "original").unwrap();
        fs::create_dir(root.join("verified/proyecto")).unwrap();
        let zip = root.join("vault/proyecto.zip");
        assert!(archive_project(&project, &zip, &root.join("pending/proyecto"), &root.join("verified/proyecto"), &super::super::Excludes::default()).is_err());
        assert_eq!(fs::read(project.join("datos")).unwrap(), b"original");
        assert!(!zip.exists());
    }

    #[test]
    fn archive_changed_after_move_rolls_back_without_deleting_either_copy() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending", "verified"] { fs::create_dir(root.join(n)).unwrap(); }
        let project = root.join("workdir/proyecto");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("datos"), "antes").unwrap();
        let zip = root.join("vault/proyecto.zip");
        let omitted = create_archive_filtered(&project, &zip, &super::super::Excludes::default()).unwrap();
        let pending = root.join("pending/proyecto");
        fs::rename(&project, &pending).unwrap();
        fs::write(pending.join("datos"), "editado").unwrap();
        let dirs = ArchiveDirs { src: Dir::parent(&project).unwrap(), stage: Dir::parent(&pending).unwrap(), done: Dir::parent(&root.join("verified/proyecto")).unwrap() };
        assert!(complete_archive(&project, &zip, &pending, &root.join("verified/proyecto"), &omitted, &dirs, &|_| Ok(())).is_err());
        assert_eq!(fs::read(project.join("datos")).unwrap(), b"editado");
        assert!(zip.exists());
        assert!(!pending.exists());
    }

    #[test]
    fn archive_rolls_back_if_excluded_directory_becomes_a_checkout() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending", "verified"] { fs::create_dir(root.join(n)).unwrap(); }
        let project = root.join("workdir/proyecto");
        crate::engine::testutil::init_repo(&project);
        crate::engine::testutil::write(&project, "node_modules/cache", "cache");
        let zip = root.join("vault/proyecto.zip");
        let omitted = create_archive_filtered(&project, &zip, &super::super::Excludes::default()).unwrap();
        assert!(omitted.contains("node_modules"));
        let pending = root.join("pending/proyecto");
        fs::rename(&project, &pending).unwrap();
        fs::create_dir(pending.join("node_modules/.git")).unwrap();
        let done = root.join("verified/proyecto");
        let dirs = ArchiveDirs { src: Dir::parent(&project).unwrap(), stage: Dir::parent(&pending).unwrap(), done: Dir::parent(&done).unwrap() };
        assert!(complete_archive(&project, &zip, &pending, &done, &omitted, &dirs, &|_| Ok(())).is_err());
        assert!(project.join("node_modules/.git").exists());
        assert!(zip.exists());
    }

    #[test]
    fn restore_refuses_existing_destination_and_preserves_zip() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending"] { fs::create_dir(root.join(n)).unwrap(); }
        let project = root.join("workdir/proyecto");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("datos"), "original").unwrap();
        let zip = root.join("vault/proyecto.zip");
        create_archive(&project, &zip).unwrap();
        fs::write(project.join("datos"), "cambiado").unwrap();
        assert!(restore_project(&zip, &project, &root.join("pending/stage")).is_err());
        assert!(zip.exists());
        assert_eq!(fs::read(project.join("datos")).unwrap(), b"cambiado");
        assert!(!root.join("pending/stage").exists());
    }

    #[cfg(unix)]
    #[test]
    fn purge_frees_verified_tree_and_zip_restores_identically() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending", "verified"] { fs::create_dir(root.join(n)).unwrap(); }
        let verified = root.join(".penapp-verified");
        fs::rename(root.join("verified"), &verified).unwrap();
        let project = root.join("workdir/proyecto");
        crate::engine::testutil::repo_with_worktree(&project.join("repo"));
        crate::engine::testutil::write(&project, ".env", "secreto");
        crate::engine::testutil::write(&project, "repo/node_modules/a", "cache");
        crate::engine::testutil::write(&project, "suelto.txt", "x");
        symlink("suelto.txt", project.join("enlace")).unwrap();
        fs::set_permissions(project.join(".env"), fs::Permissions::from_mode(0o600)).unwrap();
        let zip = root.join("vault/proyecto.zip");
        archive_project(&project, &zip, &root.join("pending/proyecto"), &verified.join("proyecto"), &super::super::Excludes::default()).unwrap();
        purge_verified(&verified, "proyecto").unwrap();
        assert!(!verified.join("proyecto").exists() && verified.is_dir());
        restore_project(&zip, &project, &root.join("pending/restaurar")).unwrap();
        assert_eq!(fs::read(project.join(".env")).unwrap(), b"secreto");
        assert_eq!(fs::metadata(project.join(".env")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_link(project.join("enlace")).unwrap(), Path::new("suelto.txt"));
        assert!(!project.join("repo/node_modules").exists());
        crate::engine::testutil::git(&project.join("repo/.worktrees/wt"), &["status", "--porcelain"]);
    }

    #[test]
    fn purge_refuses_other_directories_and_traversal() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        fs::create_dir_all(root.join(".penapp-pending/p")).unwrap();
        fs::create_dir(root.join(".penapp-verified")).unwrap();
        assert!(purge_verified(&root.join(".penapp-pending"), "p").is_err());
        assert!(purge_verified(&root.join(".penapp-verified"), "../.penapp-pending").is_err());
        assert!(root.join(".penapp-pending/p").exists());
    }

    #[test]
    fn resume_completes_a_cut_archive_or_rolls_it_back() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending", "verified"] { fs::create_dir(root.join(n)).unwrap(); }
        let project = root.join("workdir/proyecto");
        crate::engine::testutil::repo_with_worktree(&project.join("repo"));
        crate::engine::testutil::write(&project, "repo/node_modules/a", "cache");
        let zip = root.join("vault/proyecto.zip");
        create_archive_filtered(&project, &zip, &super::super::Excludes::default()).unwrap();
        // corte tras mover al staging y antes de verificar
        let pending = root.join("pending/proyecto.archivar");
        fs::rename(&project, &pending).unwrap();
        let ex = super::super::Excludes::default();
        resume_archive(&project, &zip, &pending, &root.join("verified/proyecto"), &ex, &|_| Ok(())).unwrap();
        assert!(!pending.exists() && root.join("verified/proyecto/repo/.git").is_dir() && zip.exists());
        // el árbol cambió después del ZIP: no se completa y vuelve al workdir con todo
        fs::rename(root.join("verified/proyecto"), &pending).unwrap();
        fs::write(pending.join("nuevo"), "dato").unwrap();
        assert!(resume_archive(&project, &zip, &pending, &root.join("verified/proyecto"), &ex, &|_| Ok(())).is_err());
        assert_eq!(fs::read(project.join("nuevo")).unwrap(), b"dato");
        assert!(zip.exists() && !pending.exists());
        // sin ZIP solo se devuelve
        fs::remove_file(&zip).unwrap();
        fs::rename(&project, &pending).unwrap();
        resume_archive(&project, &zip, &pending, &root.join("verified/proyecto"), &ex, &|_| Ok(())).unwrap();
        assert!(project.join("nuevo").exists());
        // con el destino ocupado no pisa nada
        fs::rename(&project, &pending).unwrap();
        fs::create_dir(&project).unwrap();
        assert!(resume_archive(&project, &zip, &pending, &root.join("verified/proyecto"), &ex, &|_| Ok(())).is_err());
        assert!(pending.join("nuevo").exists());
    }

    #[test]
    fn restore_reuses_identical_leftover_staging_but_never_deletes_a_different_one() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending"] { fs::create_dir(root.join(n)).unwrap(); }
        let project = root.join("workdir/proyecto");
        crate::engine::testutil::write(&project, "a", "1");
        let zip = root.join("vault/proyecto.zip");
        create_archive(&project, &zip).unwrap();
        fs::remove_dir_all(&project).unwrap();
        let stage = root.join("pending/proyecto.restaurar");
        extract_to_staging(&zip, &stage).unwrap();
        fs::write(stage.join("extra"), "?").unwrap();
        assert!(restore_project(&zip, &project, &stage).is_err());
        assert!(stage.join("extra").exists() && zip.exists() && !project.exists());
        fs::remove_file(stage.join("extra")).unwrap();
        restore_project(&zip, &project, &stage).unwrap();
        assert_eq!(fs::read(project.join("a")).unwrap(), b"1");
        assert!(!zip.exists());
    }

    #[test]
    fn restore_completes_a_cut_restore_only_if_destination_matches_the_zip() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending"] { fs::create_dir(root.join(n)).unwrap(); }
        let project = root.join("workdir/proyecto");
        crate::engine::testutil::write(&project, ".env", "secreto");
        let zip = root.join("vault/proyecto.zip");
        create_archive(&project, &zip).unwrap();
        // corte tras publicar y antes de retirar: ZIP y destino idénticos
        restore_project(&zip, &project, &root.join("pending/stage")).unwrap();
        assert!(!zip.exists());
        assert_eq!(fs::read(project.join(".env")).unwrap(), b"secreto");
    }

    #[test]
    fn restore_keeps_zip_and_project_when_worktree_repair_fails() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending"] { fs::create_dir(root.join(n)).unwrap(); }
        let project = root.join("workdir/proyecto");
        crate::engine::testutil::repo_with_worktree(&project);
        crate::engine::testutil::write(&project, ".worktrees/otro/.git", "gitdir: /x/.git/worktrees/otro\n");
        let zip = root.join("vault/proyecto.zip");
        create_archive(&project, &zip).unwrap();
        fs::rename(&project, root.join("viejo")).unwrap();
        let stage = root.join("pending/stage");
        assert!(restore_project(&zip, &project, &stage).is_err());
        assert!(zip.exists());
        assert!(project.join(".git").is_dir());
        assert!(root.join("viejo/.git").is_dir());
        // reintento: sigue sin pisar nada
        assert!(restore_project(&zip, &project, &stage).is_err());
        assert!(zip.exists());
    }

    #[test]
    fn restore_repairs_worktree_links_of_a_moved_project() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending"] { fs::create_dir(root.join(n)).unwrap(); }
        let original = root.join("workdir/proyecto");
        crate::engine::testutil::repo_with_worktree(&original.join("repo"));
        let zip = root.join("vault/proyecto.zip");
        create_archive(&original, &zip).unwrap();
        fs::remove_dir_all(&original).unwrap();
        let moved = root.join("workdir/otro");
        restore_project(&zip, &moved, &root.join("pending/stage")).unwrap();
        crate::engine::testutil::git(&moved.join("repo/.worktrees/wt"), &["status", "--porcelain"]);
        let back = fs::read_to_string(moved.join("repo/.git/worktrees/wt/gitdir")).unwrap();
        assert!(Path::new(back.trim_end()).starts_with(&moved), "{back}");
        assert!(!zip.exists());
    }

    #[test]
    fn archive_refuses_external_worktree_before_creating_zip() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending", "verified"] { fs::create_dir(root.join(n)).unwrap(); }
        let project = root.join("workdir/proyecto");
        crate::engine::testutil::init_repo(&project);
        let outside = root.join("fuera");
        crate::engine::testutil::git(&project, &["worktree", "add", "-q", outside.to_str().unwrap(), "-b", "externo"]);
        let zip = root.join("vault/proyecto.zip");
        assert!(archive_project(&project, &zip, &root.join("pending/proyecto"), &root.join("verified/proyecto"), &super::super::Excludes::default()).is_err());
        assert!(project.join(".git").exists());
        assert!(outside.join(".git").exists());
        assert!(!zip.exists());
    }

    #[test]
    fn unfinished_zip_retirement_blocks_new_operations() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        for n in ["workdir", "vault", "pending", "verified"] { fs::create_dir(root.join(n)).unwrap(); }
        fs::create_dir(root.join("vault/.penapp-retirar-interrumpido")).unwrap();
        let project = root.join("workdir/proyecto");
        fs::create_dir(&project).unwrap();
        let zip = root.join("vault/proyecto.zip");
        assert!(archive_project(&project, &zip, &root.join("pending/proyecto"), &root.join("verified/proyecto"), &super::super::Excludes::default()).is_err());
        assert!(project.exists());
        assert!(!zip.exists());
    }

    #[cfg(unix)]
    #[test]
    fn namespace_creation_refuses_symlink() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let vault = root.join("vault");
        let other = root.join("other");
        fs::create_dir(&vault).unwrap();
        fs::create_dir(&other).unwrap();
        symlink(&other, vault.join(".penapp-pending")).unwrap();
        assert!(staging_dirs(&vault).is_err());
        assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn roundtrip_project_preserves_git_loose_files_symlinks_and_modes() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let project = root.join("proyecto");
        fs::create_dir(&project).unwrap();
        crate::engine::testutil::repo_with_worktree(&project.join("repo"));
        fs::write(project.join(".env"), "SECRETO=1").unwrap();
        fs::create_dir_all(project.join("repo/node_modules/checkout")).unwrap();
        fs::write(project.join("repo/node_modules/checkout/propio"), "datos").unwrap();
        fs::write(project.join("ejecutable"), "hola").unwrap();
        fs::set_permissions(project.join("ejecutable"), fs::Permissions::from_mode(0o751)).unwrap();
        symlink("../.env", project.join("repo/enlace")).unwrap();
        let zip = root.join("proyecto.zip");
        create_archive(&project, &zip).unwrap();
        let staging = root.join("staging");
        extract_to_staging(&zip, &staging).unwrap();
        assert!(staging.join("repo/.git").is_dir());
        assert_eq!(fs::read(staging.join(".env")).unwrap(), b"SECRETO=1");
        assert_eq!(fs::read(staging.join("repo/node_modules/checkout/propio")).unwrap(), b"datos");
        assert_eq!(fs::read_link(staging.join("repo/enlace")).unwrap(), Path::new("../.env"));
        assert_eq!(fs::metadata(staging.join("ejecutable")).unwrap().permissions().mode() & 0o777, 0o751);
        assert!(project.join("repo/.git").is_dir());
        assert!(zip.is_file());
    }

    #[test]
    fn refuses_existing_archive_and_invalid_zip() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let project = root.join("proyecto");
        fs::create_dir(&project).unwrap();
        let zip = root.join("archivo.zip");
        fs::write(&zip, "otro").unwrap();
        assert!(create_archive(&project, &zip).is_err());
        assert_eq!(fs::read(&zip).unwrap(), b"otro");
        assert!(extract_to_staging(&zip, &root.join("stage")).is_err());
        assert!(project.is_dir());
    }

    #[test]
    fn rejects_zip_traversal_without_writing_outside_staging() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let zip = root.join("mal.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        writer.set_comment("PENAPP1:755");
        writer.start_file("../escapa", zip::write::SimpleFileOptions::default().unix_permissions(0o644)).unwrap();
        writer.write_all(b"no").unwrap();
        writer.finish().unwrap();
        assert!(extract_to_staging(&zip, &root.join("stage")).is_err());
        assert!(!root.join("escapa").exists());
    }

    #[test]
    fn rejects_symlink_ancestor() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let zip = root.join("mal.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        writer.set_comment("PENAPP1:755");
        writer.add_symlink("vinculo", "../fuera", zip::write::SimpleFileOptions::default()).unwrap();
        writer.start_file("vinculo/archivo", zip::write::SimpleFileOptions::default().unix_permissions(0o644)).unwrap();
        writer.write_all(b"no").unwrap();
        writer.finish().unwrap();
        assert!(extract_to_staging(&zip, &root.join("stage")).is_err());
        assert!(!root.join("fuera").exists());
    }

    #[test]
    fn rejects_case_colliding_names() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let zip = root.join("mal.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        writer.set_comment("PENAPP1:755");
        writer.start_file("A", zip::write::SimpleFileOptions::default().unix_permissions(0o644)).unwrap();
        writer.start_file("a", zip::write::SimpleFileOptions::default().unix_permissions(0o644)).unwrap();
        writer.finish().unwrap();
        assert!(extract_to_staging(&zip, &root.join("stage")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_unsupported_fifo_without_touching_source() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let project = root.join("proyecto");
        fs::create_dir(&project).unwrap();
        let fifo = project.join("fifo");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: c es una ruta terminada en NUL dentro de un directorio temporal.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(create_archive(&project, &root.join("proyecto.zip")).is_err());
        assert!(fs::symlink_metadata(fifo).is_ok());
    }

    #[test]
    fn rejects_corrupt_zip_without_touching_project() {
        use std::io::{Seek, SeekFrom};
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let project = root.join("proyecto");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("archivo"), vec![42; 4096]).unwrap();
        let archive = root.join("archivo.zip");
        create_archive(&project, &archive).unwrap();
        let offset = {
            let mut zip = open_archive(&archive).unwrap();
            zip.by_name("archivo").unwrap().data_start()
        };
        let mut file = fs::OpenOptions::new().write(true).open(&archive).unwrap();
        file.seek(SeekFrom::Start(offset)).unwrap();
        file.write_all(&[0xff, 0xff, 0xff]).unwrap();
        assert!(extract_to_staging(&archive, &root.join("stage")).is_err());
        assert_eq!(fs::read(project.join("archivo")).unwrap(), vec![42; 4096]);
        assert!(archive.exists());
    }

    #[test]
    fn refuses_existing_staging_without_modifying_it() {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        let project = root.join("proyecto");
        let staging = root.join("stage");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&staging).unwrap();
        fs::write(staging.join("propio"), "conservar").unwrap();
        let archive = root.join("archivo.zip");
        create_archive(&project, &archive).unwrap();
        assert!(extract_to_staging(&archive, &staging).is_err());
        assert_eq!(fs::read(staging.join("propio")).unwrap(), b"conservar");
    }
}
