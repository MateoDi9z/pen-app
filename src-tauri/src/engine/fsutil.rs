use super::error::{EngineError, IoCtx, Result};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    ffi::CString,
    fs,
    io::{self, Write},
    os::unix::ffi::OsStrExt,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

/// Lo que ocupan los archivos bajo `dir`, todo incluido (dependencias también). No sigue links;
/// lo que no se puede leer no cuenta. Sin `dir`, 0.
pub fn dir_size(dir: &Path) -> u64 {
    let (mut total, mut stack) = (0, vec![dir.to_path_buf()]);
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(e.path()),
                Ok(m) if m.is_file() => total += m.len(),
                _ => {}
            }
        }
    }
    total
}

/// Espacio libre que se deja de margen al traer un repo.
pub const MARGIN: u64 = 1 << 30;

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.penapp-tmp"));
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).at(dir)?;
    }
    let res = (|| -> io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res.at(path)
}

pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| EngineError::Io { path: path.to_path_buf(), source: io::Error::other(e) })?;
    write_atomic(path, &bytes)
}

/// `None` si el archivo no existe.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).at(path),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| EngineError::Io { path: path.to_path_buf(), source: io::Error::new(io::ErrorKind::InvalidData, e) })
}

pub fn free_bytes(path: &Path) -> Result<u64> {
    let c = CString::new(path.as_os_str().as_bytes())
        .map_err(|e| EngineError::Io { path: path.to_path_buf(), source: io::Error::new(io::ErrorKind::InvalidInput, e) })?;
    let mut st = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `c` es un C string válido y `st` un puntero válido a un statfs.
    if unsafe { libc::statfs(c.as_ptr(), st.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error()).at(path);
    }
    // SAFETY: statfs devolvió 0, así que inicializó `st`.
    let st = unsafe { st.assume_init() };
    Ok(st.f_bavail * u64::from(st.f_bsize))
}

pub fn unique_name() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{}-{}-{}", std::process::id(), nanos, COUNTER.fetch_add(1, Ordering::Relaxed))
}

pub fn human_bytes(n: u64) -> String {
    const KB: u64 = 1 << 10;
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;
    match n {
        0..KB => format!("{n} B"),
        KB..MB => format!("{} KB", n / KB),
        MB..GB => format!("{} MB", n / MB),
        _ => format!("{:.1} GB", n as f64 / GB as f64).replace('.', ","),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn dir_size_counts_nested_files_but_not_symlinks() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("a/node_modules/x")).unwrap();
        fs::write(t.path().join("a/f"), [0; 10]).unwrap();
        fs::write(t.path().join("a/node_modules/x/g"), [0; 90]).unwrap();
        std::os::unix::fs::symlink(t.path().join("a/f"), t.path().join("a/l")).unwrap();
        assert_eq!(dir_size(&t.path().join("a")), 100);
        assert_eq!(dir_size(&t.path().join("no")), 0);
    }
    #[test] fn write_json_atomic_roundtrip_leaves_no_tmp() {
        let t = tempfile::tempdir().unwrap(); let f = t.path().join("s.json");
        write_json_atomic(&f, &vec![1, 2]).unwrap();
        assert_eq!(read_json::<Vec<i32>>(&f).unwrap(), Some(vec![1, 2]));
        assert_eq!(read_json::<Vec<i32>>(&t.path().join("no.json")).unwrap(), None);
        assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 1);
    }
    #[test] fn human_bytes_is_readable() {
        assert_eq!(human_bytes(1_288_490_189), "1,2 GB");
        assert_eq!(human_bytes(850 * 1024 * 1024), "850 MB");
        assert_eq!(human_bytes(512 * 1024), "512 KB");
        assert_eq!(human_bytes(100), "100 B");
    }
    #[test] fn unique_names_differ_and_free_bytes_works() {
        assert_ne!(unique_name(), unique_name());
        let t = tempfile::tempdir().unwrap();
        assert!(free_bytes(t.path()).unwrap() > 0);
    }
}
