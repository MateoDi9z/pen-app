//! Pipe local con ACL del SID actual y lock de archivo que dura mientras vive el runtime.
use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::{
    ffi::OsStrExt,
    io::{AsRawHandle, FromRawHandle},
};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::Duration;
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{IO::*, Pipes::*, Threading::*},
};

pub(crate) fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

fn handle(file: &File) -> HANDLE {
    file.as_raw_handle()
}

fn checked_handle(raw: HANDLE) -> io::Result<File> {
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: El handle válido se entrega una sola vez; File lo cierra con CloseHandle.
    Ok(unsafe { File::from_raw_handle(raw) })
}

struct LocalAllocation(*mut c_void);
impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // SAFETY: Solo conserva memoria devuelta por Win32 para liberar con LocalFree.
        unsafe { LocalFree(self.0) };
    }
}

fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = null_mut();
    // SAFETY: sid apunta al SID del token o de un descriptor que sigue vivo.
    unsafe {
        if ConvertSidToStringSidW(sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let _allocation = LocalAllocation(text.cast());
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(
            text, len,
        )))
    }
}

fn user_sid() -> io::Result<String> {
    // SAFETY: Se consulta el token del proceso y se mantiene vivo el buffer alineado del SID.
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = checked_handle(token)?;
        let mut bytes = 0;
        GetTokenInformation(handle(&token), TokenUser, null_mut(), 0, &mut bytes);
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
        if GetTokenInformation(
            handle(&token),
            TokenUser,
            buf.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        sid_text((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

fn private_descriptor(sid: &str) -> io::Result<LocalAllocation> {
    let mut descriptor = null_mut();
    let sddl = wide(format!("O:{sid}D:P(A;;GA;;;{sid})"));
    // SAFETY: El texto está terminado en NUL y Win32 entrega un descriptor autocontenido.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(LocalAllocation(descriptor))
}

impl LocalAllocation {
    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

fn check_owner(file: &File, object: SE_OBJECT_TYPE, expected: &str) -> io::Result<()> {
    let mut owner = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: El descriptor devuelto conserva vivo el SID del propietario.
    let result = unsafe {
        GetSecurityInfo(
            handle(file),
            object,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if result != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    let _allocation = LocalAllocation(descriptor);
    if owner.is_null() || sid_text(owner)? != expected {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "El dueño del IPC no es el usuario actual.",
        ));
    }
    Ok(())
}

fn open_lock(data: &Path, sid: &str, create: bool) -> io::Result<File> {
    let path = wide(data.join("runtime.lock"));
    let security = create.then(|| private_descriptor(sid)).transpose()?;
    let attributes = security.as_ref().map(LocalAllocation::attributes);
    // SAFETY: Los buffers y atributos permanecen válidos durante CreateFileW.
    let file = checked_handle(unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_READ | if create { GENERIC_WRITE } else { 0 },
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            attributes.as_ref().map_or(null(), std::ptr::from_ref),
            if create { OPEN_ALWAYS } else { OPEN_EXISTING },
            FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    })?;
    let info = file_info(&file)?;
    if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err(io::Error::other("El lock no es un archivo regular."));
    }
    check_owner(&file, SE_FILE_OBJECT, sid)?;
    Ok(file)
}

fn file_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: Win32 escribe en una estructura válida y no conserva el puntero.
    if unsafe { GetFileInformationByHandle(handle(file), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

pub(crate) fn file_identity(file: &File) -> io::Result<(u32, u32, u32)> {
    let info = file_info(file)?;
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

pub(super) fn lock_file(data: &Path, wait: bool) -> io::Result<Option<File>> {
    let file = open_lock(data, &user_sid()?, true)?;
    let mut offset = OVERLAPPED::default();
    let flags = LOCKFILE_EXCLUSIVE_LOCK | if wait { 0 } else { LOCKFILE_FAIL_IMMEDIATELY };
    // SAFETY: El archivo se abrió en modo síncrono; el lock se libera al cerrar el handle.
    if unsafe { LockFileEx(handle(&file), flags, 0, 1, 0, &mut offset) } == 0 {
        let error = io::Error::last_os_error();
        if !wait && error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
            return Ok(None);
        }
        return Err(error);
    }
    Ok(Some(file))
}

#[derive(Clone)]
pub(super) struct Endpoint {
    name: Vec<u16>,
    sid: String,
}

impl Endpoint {
    pub fn new(data: &Path) -> io::Result<Self> {
        let sid = user_sid()?;
        let (volume, high, low) = file_identity(&open_lock(data, &sid, false)?)?;
        let name = wide(format!(
            r"\\.\pipe\penapp-{sid}-{:08x}-{:08x}{:08x}",
            volume, high, low
        ));
        Ok(Self { name, sid })
    }

    pub fn connect(&self) -> io::Result<Stream> {
        // SAFETY: El nombre es local. El servidor solo puede identificar al cliente,
        // no ejecutar operaciones usando su token.
        let file = checked_handle(unsafe {
            CreateFileW(
                self.name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                null_mut(),
            )
        })?;
        check_owner(&file, SE_FILE_OBJECT, &self.sid)?;
        Ok(Stream::new(file))
    }

    fn create_pipe(&self, first: bool) -> io::Result<File> {
        let security = private_descriptor(&self.sid)?;
        let flags = PIPE_ACCESS_DUPLEX
            | FILE_FLAG_OVERLAPPED
            | if first {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            };
        // SAFETY: El nombre y el descriptor viven durante la llamada; no se permite acceso remoto.
        checked_handle(unsafe {
            CreateNamedPipeW(
                self.name.as_ptr(),
                flags,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                &security.attributes(),
            )
        })
    }
}

fn event() -> io::Result<File> {
    // SAFETY: Evento manual, inicialmente sin señal, sin nombre ni herencia.
    checked_handle(unsafe { CreateEventW(null(), 1, 0, null()) })
}

pub(super) struct Listener {
    endpoint: Endpoint,
    next: Option<File>,
    stop: Arc<File>,
}

impl Listener {
    pub fn bind(endpoint: &Endpoint) -> io::Result<Self> {
        Ok(Self {
            endpoint: endpoint.clone(),
            next: Some(endpoint.create_pipe(true)?),
            stop: Arc::new(event()?),
        })
    }

    pub fn wake(&self) -> impl FnOnce() + Send + Sync + 'static {
        let stop = self.stop.clone();
        move || {
            // SAFETY: El evento sigue abierto por la referencia compartida.
            unsafe { SetEvent(handle(&stop)) };
        }
    }

    pub fn accept(&mut self) -> io::Result<Stream> {
        loop {
            let file = match self.next.take() {
                Some(file) => file,
                None => self.endpoint.create_pipe(false)?,
            };
            let result = overlapped(
                &file,
                None,
                Some(&self.stop),
                // SAFETY: La operación se completa o cancela antes de soltar sus argumentos.
                |op| unsafe { ConnectNamedPipe(handle(&file), op) },
            );
            match result {
                Ok(_) => {}
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32) => {}
                Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => continue,
                Err(e) => return Err(e),
            }
            self.next = self.endpoint.create_pipe(false).ok();
            return Ok(Stream::new(file));
        }
    }
}

fn overlapped(
    file: &File,
    timeout: Option<Duration>,
    stop: Option<&File>,
    start: impl FnOnce(*mut OVERLAPPED) -> windows_sys::core::BOOL,
) -> io::Result<u32> {
    let event = event()?;
    let raw = handle(file);
    let mut op = OVERLAPPED {
        hEvent: handle(&event),
        ..Default::default()
    };
    let pending = start(&mut op) == 0;
    if pending {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
            return Err(error);
        }
    }
    let mut count = 0;
    let handles = [handle(&event), stop.map_or(null_mut(), handle)];
    let millis = timeout.map_or(INFINITE, |d| {
        d.as_millis().min((INFINITE - 1) as u128) as u32
    });
    // SAFETY: Los handles y los buffers de la operación viven hasta que Win32 confirma que acabó,
    // incluso si hay que cancelarla. No se comparte OVERLAPPED con otra operación.
    unsafe {
        let ready = if pending {
            WaitForMultipleObjects(
                if stop.is_some() { 2 } else { 1 },
                handles.as_ptr(),
                0,
                millis,
            )
        } else {
            WAIT_OBJECT_0
        };
        match ready {
            WAIT_OBJECT_0 => {
                if GetOverlappedResult(raw, &op, &mut count, 0) != 0 {
                    Ok(count)
                } else {
                    Err(io::Error::last_os_error())
                }
            }
            reason => {
                let error = match reason {
                    WAIT_TIMEOUT => io::Error::new(
                        io::ErrorKind::TimedOut,
                        "El pipe de PENAPP no respondió a tiempo.",
                    ),
                    WAIT_FAILED => io::Error::last_os_error(),
                    _ => io::Error::new(io::ErrorKind::Interrupted, "Se cerró el servidor IPC."),
                };
                CancelIoEx(raw, &op);
                GetOverlappedResult(raw, &op, &mut count, 1);
                Err(error)
            }
        }
    }
}

pub struct Stream {
    file: File,
    read_timeout: Option<Duration>,
    write_timeout: Option<Duration>,
}

impl Stream {
    fn new(file: File) -> Self {
        Self {
            file,
            read_timeout: None,
            write_timeout: None,
        }
    }

    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.read_timeout = timeout;
        Ok(())
    }

    pub fn set_write_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.write_timeout = timeout;
        Ok(())
    }

    pub fn finish(&mut self) {
        // El cliente cierra después de leer la respuesta. Evita descartar bytes al cerrar el pipe.
        let _ = self.read(&mut [0]);
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // SAFETY: Win32 puede escribir en buf hasta su longitud; overlapped espera la finalización.
        let result = overlapped(&self.file, self.read_timeout, None, |op| unsafe {
            ReadFile(
                handle(&self.file),
                buf.as_mut_ptr(),
                buf.len().min(u32::MAX as usize) as u32,
                null_mut(),
                op,
            )
        });
        match result {
            Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
            other => other.map(|n| n as usize),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: Win32 lee buf hasta su longitud; overlapped espera la finalización.
        overlapped(&self.file, self.write_timeout, None, |op| unsafe {
            WriteFile(
                handle(&self.file),
                buf.as_ptr(),
                buf.len().min(u32::MAX as usize) as u32,
                null_mut(),
                op,
            )
        })
        .map(|n| n as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_acl_has_only_the_current_user() {
        let temp = tempfile::tempdir().unwrap();
        let _lock = lock_file(temp.path(), false).unwrap().unwrap();
        let endpoint = Endpoint::new(temp.path()).unwrap();
        let pipe = endpoint.create_pipe(true).unwrap();
        let mut acl = null_mut();
        let mut descriptor = null_mut();
        // SAFETY: La ACL y sus entradas viven hasta liberar el descriptor.
        unsafe {
            assert_eq!(
                GetSecurityInfo(handle(&pipe), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION,
                    null_mut(), null_mut(), &mut acl, null_mut(), &mut descriptor),
                ERROR_SUCCESS
            );
            let _allocation = LocalAllocation(descriptor);
            assert!(!acl.is_null());
            assert_eq!((*acl).AceCount, 1);
            let mut entry = null_mut();
            assert_ne!(GetAce(acl, 0, &mut entry), 0);
            let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
            assert_eq!((*entry).Header.AceType, 0); // ACCESS_ALLOWED_ACE_TYPE.
            assert_eq!(sid_text((&raw mut (*entry).SidStart).cast()).unwrap(), endpoint.sid);
        }
    }
}
