//! ZIP no destructivo: nunca retira el proyecto ni el archivo original.
use super::{error::{EngineError, IoCtx, Result}, fsutil};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{CString, OsStr},
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::{fd::{AsRawFd, FromRawFd}, unix::{ffi::OsStrExt, fs::{MetadataExt, OpenOptionsExt}}},
    path::{Component, Path},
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
    if !path.is_absolute() || path.canonicalize().at(path)? != path || !fs::metadata(path).at(path)?.is_dir() {
        return Err(invalid(format!("No es una carpeta real: {}", path.display())));
    }
    Ok(())
}

fn scan(root: &Path) -> Result<BTreeMap<String, Entry>> {
    fn visit(root: &Path, dir: &Path, out: &mut BTreeMap<String, Entry>) -> Result<()> {
        for entry in fs::read_dir(dir).at(dir)? {
            let entry = entry.at(dir)?;
            let path = entry.path();
            let name = path.strip_prefix(root).map_err(|_| invalid("Ruta fuera del proyecto."))?
                .to_str().ok_or_else(|| invalid("El proyecto contiene una ruta que no es UTF-8."))?.to_string();
            let meta = fs::symlink_metadata(&path).at(&path)?;
            let mode = meta.mode() & 0o7777;
            let value = if meta.file_type().is_symlink() {
                let target = fs::read_link(&path).at(&path)?;
                Entry::Link(target.to_str().ok_or_else(|| invalid("Un enlace tiene un destino que no es UTF-8."))?.to_string())
            } else if meta.is_dir() {
                Entry::Dir(mode)
            } else if meta.is_file() {
                Entry::File(mode, meta.len())
            } else {
                return Err(invalid(format!("Tipo de archivo no soportado: {}", path.display())));
            };
            let is_dir = matches!(value, Entry::Dir(_));
            out.insert(name, value);
            if is_dir { visit(root, &path, out)?; }
        }
        Ok(())
    }
    real_dir(root)?;
    let mut out = BTreeMap::new();
    visit(root, root, &mut out)?;
    Ok(out)
}

fn open_archive(path: &Path) -> Result<ZipArchive<File>> {
    ZipArchive::new(File::open(path).at(path)?).map_err(zip_err)
}

fn open_source(path: &Path) -> Result<File> {
    let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).at(path)?;
    if !file.metadata().at(path)?.is_file() {
        return Err(invalid(format!("No es un archivo normal: {}", path.display())));
    }
    Ok(file)
}

fn c_name(name: &OsStr) -> Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| invalid("Nombre de archivo inválido."))
}

fn open_dir_at(parent: &File, name: &OsStr, display: &Path) -> Result<File> {
    let name = c_name(name)?;
    // SAFETY: parent está abierto y name es un C string válido.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW) };
    if fd < 0 { return Err(io::Error::last_os_error()).at(display); }
    // SAFETY: fd es un descriptor nuevo devuelto por openat.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn parent_at(root: &File, name: &str) -> Result<(File, CString)> {
    let path = Path::new(name);
    let mut dir = root.try_clone().at(path)?;
    for c in path.parent().into_iter().flat_map(Path::components) {
        let Component::Normal(part) = c else { return Err(invalid("Ruta de staging inválida.")); };
        dir = open_dir_at(&dir, part, path)?;
    }
    Ok((dir, c_name(path.file_name().ok_or_else(|| invalid("Nombre de staging inválido."))?)?))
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
        if name.is_empty() || name.contains('\\') || path.components().any(|c| !matches!(c, Component::Normal(_)))
            || f.enclosed_name().as_deref() != Some(path)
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
            let key = p.to_str().ok_or_else(|| invalid("Ruta ZIP inválida."))?;
            if !matches!(entries.get(key), Some(Entry::Dir(_))) {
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

fn verify(zip: &mut ZipArchive<File>, root: &Path) -> Result<()> {
    let (mode, entries) = inventory(zip)?;
    if fs::metadata(root).at(root)?.mode() & 0o7777 != mode || scan(root)? != entries {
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
    if scan(root)? != entries { return Err(invalid("El proyecto cambió durante la verificación.")); }
    Ok(())
}

/// Crea y verifica un ZIP publicado sin reemplazar un archivo existente.
pub fn create_archive(project: &Path, destination: &Path) -> Result<()> {
    real_dir(project)?;
    let parent = destination.parent().ok_or_else(|| invalid("Destino ZIP inválido."))?;
    real_dir(parent)?;
    if parent.starts_with(project) || !destination.is_absolute() { return Err(invalid("El ZIP no puede estar dentro del proyecto.")); }
    let entries = scan(project)?;
    let size = entries.values().try_fold(0u64, |n, e| match e {
        Entry::File(_, s) => n.checked_add(*s).ok_or_else(|| invalid("El proyecto es demasiado grande.")),
        _ => Ok(n),
    })?;
    if fsutil::free_bytes(parent)? < size { return Err(invalid("No hay espacio suficiente para el ZIP.")); }
    let parent_fd = File::open(parent).at(parent)?;
    let tmp_name = format!(".penapp-vault-{}.tmp", fsutil::unique_name());
    let tmp = parent.join(&tmp_name);
    let tmp_c = c_name(OsStr::new(&tmp_name))?;
    let dst_c = c_name(destination.file_name().ok_or_else(|| invalid("Destino ZIP inválido."))?)?;
    // SAFETY: parent_fd ancla el temporal al directorio abierto; EXCL y NOFOLLOW impiden reemplazos.
    let fd = unsafe { libc::openat(parent_fd.as_raw_fd(), tmp_c.as_ptr(), libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW, 0o600) };
    if fd < 0 { return Err(io::Error::last_os_error()).at(&tmp); }
    // SAFETY: fd es un descriptor nuevo.
    let file = unsafe { File::from_raw_fd(fd) };
    let result = (|| {
        let mut writer = ZipWriter::new(file);
        writer.set_comment(format!("PENAPP1:{:o}", fs::metadata(project).at(project)?.mode() & 0o7777));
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
        verify(&mut zip, project)?;
        // SAFETY: ambos nombres están anclados al mismo descriptor; EXCL impide pisar el destino.
        if unsafe { libc::renameatx_np(parent_fd.as_raw_fd(), tmp_c.as_ptr(), parent_fd.as_raw_fd(), dst_c.as_ptr(), libc::RENAME_EXCL) } != 0 {
            return Err(io::Error::last_os_error()).at(destination);
        }
        parent_fd.sync_all().at(parent)?;
        Ok(())
    })();
    // SAFETY: solo se intenta retirar el temporal exclusivo creado por esta operación.
    if result.is_err() { unsafe { libc::unlinkat(parent_fd.as_raw_fd(), tmp_c.as_ptr(), 0); } }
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
    let parent_fd = File::open(parent).at(parent)?;
    let stage_name = staging.file_name().ok_or_else(|| invalid("Destino de staging inválido."))?;
    let stage_c = c_name(stage_name)?;
    // SAFETY: parent_fd ancla el staging y mkdirat no reemplaza una entrada existente.
    if unsafe { libc::mkdirat(parent_fd.as_raw_fd(), stage_c.as_ptr(), 0o700) } != 0 {
        return Err(io::Error::last_os_error()).at(staging);
    }
    let root_fd = open_dir_at(&parent_fd, stage_name, staging)?;
    for (name, entry) in &entries {
        if matches!(entry, Entry::Dir(_)) {
            let path = staging.join(name);
            let (parent, component) = parent_at(&root_fd, name)?;
            // SAFETY: la ruta se recorre sin enlaces y mkdirat no reemplaza entradas.
            if unsafe { libc::mkdirat(parent.as_raw_fd(), component.as_ptr(), 0o700) } != 0 {
                return Err(io::Error::last_os_error()).at(&path);
            }
        }
    }
    for (name, entry) in &entries {
        if let Entry::File(mode, size) = entry {
            let path = staging.join(name);
            let (parent, component) = parent_at(&root_fd, name)?;
            // SAFETY: create_new y NOFOLLOW impiden sobrescribir o seguir enlaces.
            let fd = unsafe { libc::openat(parent.as_raw_fd(), component.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW, 0o600) };
            if fd < 0 { return Err(io::Error::last_os_error()).at(&path); }
            // SAFETY: fd es un descriptor nuevo.
            let mut target = unsafe { File::from_raw_fd(fd) };
            let mut source = zip.by_name(name).map_err(zip_err)?;
            let written = io::copy(&mut (&mut source).take(size.saturating_add(1)), &mut target).at(&path)?;
            if written != *size { return Err(invalid(format!("Tamaño ZIP incorrecto: {name}"))); }
            // SAFETY: target es un descriptor abierto de archivo creado por nosotros.
            if unsafe { libc::fchmod(target.as_raw_fd(), *mode as libc::mode_t) } != 0 { return Err(io::Error::last_os_error()).at(&path); }
            target.sync_all().at(&path)?;
        }
    }
    for (name, entry) in &entries {
        if let Entry::Link(target) = entry {
            let path = staging.join(name);
            let (parent, component) = parent_at(&root_fd, name)?;
            let target = c_name(OsStr::new(target))?;
            // SAFETY: parent está anclado y symlinkat falla si el nombre ya existe.
            if unsafe { libc::symlinkat(target.as_ptr(), parent.as_raw_fd(), component.as_ptr()) } != 0 {
                return Err(io::Error::last_os_error()).at(&path);
            }
        }
    }
    for (name, entry) in entries.iter().rev() {
        if let Entry::Dir(mode) = entry {
            let path = staging.join(name);
            let (parent, component) = parent_at(&root_fd, name)?;
            let dir = open_dir_at(&parent, OsStr::from_bytes(component.as_bytes()), &path)?;
            // SAFETY: dir es un descriptor de directorio abierto sin seguir enlaces.
            if unsafe { libc::fchmod(dir.as_raw_fd(), *mode as libc::mode_t) } != 0 { return Err(io::Error::last_os_error()).at(&path); }
            dir.sync_all().at(&path)?;
        }
    }
    // SAFETY: root_fd es el staging creado por nosotros.
    if unsafe { libc::fchmod(root_fd.as_raw_fd(), root_mode as libc::mode_t) } != 0 { return Err(io::Error::last_os_error()).at(staging); }
    verify(&mut zip, staging)?;
    root_fd.sync_all().at(staging)?;
    parent_fd.sync_all().at(parent)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::{symlink, PermissionsExt}, io::Write};

    #[test]
    fn roundtrip_project_preserves_git_loose_files_symlinks_and_modes() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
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
        let root = t.path().canonicalize().unwrap();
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
        let root = t.path().canonicalize().unwrap();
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
        let root = t.path().canonicalize().unwrap();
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
        let root = t.path().canonicalize().unwrap();
        let zip = root.join("mal.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        writer.set_comment("PENAPP1:755");
        writer.start_file("A", zip::write::SimpleFileOptions::default().unix_permissions(0o644)).unwrap();
        writer.start_file("a", zip::write::SimpleFileOptions::default().unix_permissions(0o644)).unwrap();
        writer.finish().unwrap();
        assert!(extract_to_staging(&zip, &root.join("stage")).is_err());
    }

    #[test]
    fn refuses_unsupported_fifo_without_touching_source() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let project = root.join("proyecto");
        fs::create_dir(&project).unwrap();
        let fifo = project.join("fifo");
        let c = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: c es una ruta terminada en NUL dentro de un directorio temporal.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(create_archive(&project, &root.join("proyecto.zip")).is_err());
        assert!(fs::symlink_metadata(fifo).is_ok());
    }

    #[test]
    fn rejects_corrupt_zip_without_touching_project() {
        use std::io::{Seek, SeekFrom};
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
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
        let root = t.path().canonicalize().unwrap();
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
