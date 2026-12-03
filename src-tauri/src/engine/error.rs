use super::fsutil::human_bytes;
use std::{io, path::{Path, PathBuf}};

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("No pude acceder a {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("Ruta no permitida (bug de PENAPP): {0}")]
    Guard(String),
    #[error("Ya existe {}", .0.display())]
    DestinationExists(PathBuf),
    #[error("No hay espacio: hacen falta {} y hay {} libres", human_bytes(*needed), human_bytes(*free))]
    NoSpace { needed: u64, free: u64 },
    #[error("Este archivo cambió mientras se copiaba: {0}. Cerrá lo que lo esté usando y reintentá.")]
    ChangedDuringCopy(String),
    #[error("La copia no quedó igual al original ({} diferencias, por ejemplo {})", .0.len(), .0.first().map(String::as_str).unwrap_or("-"))]
    VerifyFailed(Vec<String>),
    #[error("Cancelado")]
    Cancelled,
    #[error("{0}")]
    Invalid(String),
    #[error("git falló: {0}")]
    Git(String),
}

pub type Result<T> = std::result::Result<T, EngineError>;

pub trait IoCtx<T> {
    fn at(self, path: &Path) -> Result<T>;
}

impl<T> IoCtx<T> for io::Result<T> {
    fn at(self, path: &Path) -> Result<T> {
        self.map_err(|source| EngineError::Io { path: path.to_path_buf(), source })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn invalid_displays_its_message() {
        assert_eq!(EngineError::Invalid("No existe el proyecto x".into()).to_string(), "No existe el proyecto x");
    }
}
