use super::error::{EngineError, IoCtx, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io, path::Path, time::UNIX_EPOCH};
use super::platform;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Kind {
    Dir,
    DirMode { mode: u32 },
    File {
        size: u64, mtime_s: i64, mtime_ns: u32, mode: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        digest: Option<String>,
    },
    Symlink { target: String },
}

/// Claves relativas con `/`, sin la raíz.
pub type Snapshot = BTreeMap<String, Kind>;

impl Kind {
    pub(super) fn dir_mode(&self) -> Option<u32> {
        match self {
            Self::Dir => Some(0o755),
            Self::DirMode { mode } => Some(*mode),
            _ => None,
        }
    }

    pub(super) fn equivalent(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File { size: a, mode: ma, digest: Some(da), .. },
             Self::File { size: b, mode: mb, digest: Some(db), .. }) => a == b && ma == mb && da == db,
            _ => self == other,
        }
    }
}

/// Describe `path` sin seguir symlinks.
pub fn kind_of(path: &Path) -> Result<Kind> {
    if let Some(parent) = path.parent() { super::paths::real_ancestors(parent)?; }
    let md = std::fs::symlink_metadata(path).at(path)?;
    let ft = md.file_type();
    if ft.is_symlink() {
        let target = std::fs::read_link(path).at(path)?;
        let target = target.into_os_string().into_string().map_err(|_| EngineError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(io::ErrorKind::InvalidData, "el destino del symlink no es UTF-8"),
        })?;
        Ok(Kind::Symlink { target })
    } else if platform::reparse(&md) {
        Err(EngineError::Guard(format!("unión o enlace no soportado: {}", path.display())))
    } else if ft.is_dir() {
        platform::check_access(path)?;
        let mode = platform::mode(&md);
        Ok(if mode == 0o755 { Kind::Dir } else { Kind::DirMode { mode } })
    } else if ft.is_file() {
        platform::check_access(path)?;
        let mut file = platform::open_file(path).at(path)?;
        let before = file.metadata().at(path)?;
        let modified = before.modified().at(path)?;
        let (mtime_s, mtime_ns) = match modified.duration_since(UNIX_EPOCH) {
            Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
            Err(e) => {
                let d = e.duration();
                if d.subsec_nanos() == 0 { (-(d.as_secs() as i64), 0) }
                else { (-(d.as_secs() as i64) - 1, 1_000_000_000 - d.subsec_nanos()) }
            }
        };
        let (size, digest) = fingerprint(&mut file).at(path)?;
        let after = file.metadata().at(path)?;
        if size != before.len() || size != after.len() || modified != after.modified().at(path)?
            || platform::mode(&before) != platform::mode(&after)
        {
            return Err(EngineError::ChangedDuringCopy(path.display().to_string()));
        }
        Ok(Kind::File {
            size, mtime_s, mtime_ns, mode: platform::mode(&after),
            digest: Some(digest),
        })
    } else {
        Err(EngineError::Guard(format!("tipo de archivo no soportado: {}", path.display())))
    }
}

pub(super) fn fingerprint(file: &mut impl io::Read) -> io::Result<(u64, String)> {
    let mut hash = Sha256::new();
    let size = io::copy(file, &mut hash)?;
    Ok((size, format!("{:x}", hash.finalize())))
}

pub fn total_bytes(s: &Snapshot) -> u64 {
    s.values().map(|k| if let Kind::File { size, .. } = k { *size } else { 0 }).sum()
}

/// Rutas que difieren o existen de un solo lado (ordenadas).
pub fn diff_paths(a: &Snapshot, b: &Snapshot) -> Vec<String> {
    let mut out: Vec<String> = a.iter().filter(|(k, v)| !b.get(*k).is_some_and(|w| v.equivalent(w))).map(|(k, _)| k.clone()).collect();
    out.extend(b.keys().filter(|k| !a.contains_key(*k)).cloned());
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(size: u64) -> Kind {
        Kind::File { size, mtime_s: 1, mtime_ns: 0, mode: 0o644, digest: None }
    }

    #[test]
    fn diff_and_total() {
        let a: Snapshot = [("a".into(), f(3)), ("b".into(), Kind::Dir), ("c".into(), f(1))].into();
        let b: Snapshot = [("a".into(), f(4)), ("b".into(), Kind::Dir), ("d".into(), f(1))].into();
        assert_eq!(diff_paths(&a, &b), vec!["a", "c", "d"]);
        assert_eq!(total_bytes(&a), 4);
    }
}
