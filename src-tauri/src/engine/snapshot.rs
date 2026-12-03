use super::error::{EngineError, IoCtx, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, os::unix::fs::MetadataExt, path::Path};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Kind {
    Dir,
    File { size: u64, mtime_s: i64, mtime_ns: u32, mode: u32 },
    Symlink { target: String },
}

/// Claves relativas con `/`, sin la raíz.
pub type Snapshot = BTreeMap<String, Kind>;

/// Describe `path` sin seguir symlinks.
pub fn kind_of(path: &Path) -> Result<Kind> {
    let md = std::fs::symlink_metadata(path).at(path)?;
    let ft = md.file_type();
    if ft.is_symlink() {
        let target = std::fs::read_link(path).at(path)?;
        let target = target.into_os_string().into_string().map_err(|_| EngineError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(io::ErrorKind::InvalidData, "el destino del symlink no es UTF-8"),
        })?;
        Ok(Kind::Symlink { target })
    } else if ft.is_dir() {
        Ok(Kind::Dir)
    } else {
        Ok(Kind::File {
            size: md.size(),
            mtime_s: md.mtime(),
            mtime_ns: md.mtime_nsec() as u32,
            mode: md.mode() & 0o7777,
        })
    }
}

pub fn total_bytes(s: &Snapshot) -> u64 {
    s.values().map(|k| if let Kind::File { size, .. } = k { *size } else { 0 }).sum()
}

/// Rutas que difieren o existen de un solo lado (ordenadas).
pub fn diff_paths(a: &Snapshot, b: &Snapshot) -> Vec<String> {
    let mut out: Vec<String> = a.iter().filter(|(k, v)| b.get(*k) != Some(v)).map(|(k, _)| k.clone()).collect();
    out.extend(b.keys().filter(|k| !a.contains_key(*k)).cloned());
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(size: u64) -> Kind {
        Kind::File { size, mtime_s: 1, mtime_ns: 0, mode: 0o644 }
    }

    #[test]
    fn diff_and_total() {
        let a: Snapshot = [("a".into(), f(3)), ("b".into(), Kind::Dir), ("c".into(), f(1))].into();
        let b: Snapshot = [("a".into(), f(4)), ("b".into(), Kind::Dir), ("d".into(), f(1))].into();
        assert_eq!(diff_paths(&a, &b), vec!["a", "c", "d"]);
        assert_eq!(total_bytes(&a), 4);
    }
}
