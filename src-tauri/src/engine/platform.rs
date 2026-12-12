use super::error::{EngineError, IoCtx, Result};
use std::{fs::{self, File, Metadata, OpenOptions}, io, path::Path};

#[cfg(unix)]
use std::os::{fd::AsRawFd, unix::{ffi::OsStrExt, fs::{MetadataExt, OpenOptionsExt, PermissionsExt}}};
#[cfg(windows)]
use std::os::windows::{fs::{MetadataExt, OpenOptionsExt}, io::AsRawHandle};

pub(crate) fn real_directory(md: &Metadata) -> bool {
    md.is_dir() && !reparse(md)
}

pub(crate) fn reparse(md: &Metadata) -> bool {
    #[cfg(unix)]
    { md.file_type().is_symlink() }
    #[cfg(windows)]
    { md.file_attributes() & 0x400 != 0 } // FILE_ATTRIBUTE_REPARSE_POINT
}

pub(super) fn special(md: &Metadata) -> bool {
    !md.is_file() && !md.is_dir() && !reparse(md)
}

pub(super) fn remove_leaf(path: &Path, md: &Metadata) -> io::Result<()> {
    #[cfg(windows)]
    if reparse(md) && md.file_attributes() & 0x10 != 0 {
        return fs::remove_dir(path);
    }
    let _ = md;
    fs::remove_file(path)
}

pub(super) fn mode(md: &Metadata) -> u32 {
    #[cfg(unix)]
    { md.mode() & 0o7777 }
    #[cfg(windows)]
    if md.is_dir() { 0o755 } else if md.permissions().readonly() { 0o444 } else { 0o644 }
}

pub(super) fn set_mode(file: &File, wanted: u32) -> io::Result<()> {
    #[cfg(unix)]
    file.set_permissions(fs::Permissions::from_mode(wanted))?;
    #[cfg(windows)]
    {
        let md = file.metadata()?;
        if !md.is_dir() && matches!(wanted, 0o444 | 0o644) {
            let mut permissions = md.permissions();
            permissions.set_readonly(wanted == 0o444);
            file.set_permissions(permissions)?;
        }
    }
    if mode(&file.metadata()?) != wanted {
        return Err(io::Error::other(format!("el volumen no conserva los permisos {wanted:04o}")));
    }
    Ok(())
}

pub(super) fn open_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    options.custom_flags(win::OPEN_REPARSE_POINT);
    let file = options.open(path)?;
    let md = file.metadata()?;
    if !md.is_file() || reparse(&md) {
        return Err(io::Error::other("no es un archivo normal"));
    }
    Ok(file)
}

pub(super) fn open_dir(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY);
    #[cfg(windows)]
    options.custom_flags(win::OPEN_REPARSE_POINT | win::BACKUP_SEMANTICS).share_mode(3);
    let file = options.open(path)?;
    if !real_directory(&file.metadata()?) {
        return Err(io::Error::other("no es una carpeta real"));
    }
    Ok(file)
}

pub(super) fn create_link(target: &str, path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    { std::os::unix::fs::symlink(target, path) }
    #[cfg(windows)]
    {
        let _ = (target, path);
        // La foto histórica no distingue un enlace de archivo de uno de carpeta.
        Err(io::Error::new(io::ErrorKind::Unsupported, "no se puede reproducir este enlace en Windows"))
    }
}

pub(super) fn sync_file(file: &File) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: el descriptor permanece abierto.
        if unsafe { libc::fsync(file.as_raw_fd()) } != 0 { return Err(io::Error::last_os_error()); }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    { file.sync_all() }
}

pub(super) fn sync_dir(dir: &File) -> io::Result<()> {
    #[cfg(unix)]
    { dir.sync_all() }
    #[cfg(windows)]
    {
        // Las publicaciones en Windows usan MoveFileExW con WRITE_THROUGH;
        // FlushFileBuffers sobre un descriptor de directorio no está soportado.
        dir.metadata().map(|_| ())
    }
}

pub(super) fn sync_final(path: &Path) -> Result<()> {
    let md = fs::symlink_metadata(path).at(path)?;
    let file = if real_directory(&md) { open_dir(path) } else { open_file(path) }.at(path)?;
    #[cfg(target_os = "macos")]
    {
        // SAFETY: el descriptor permanece abierto.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_FULLFSYNC) } == 0 { return Ok(()); }
        sync_file(&file).at(path)?;
        // SAFETY: sync() no tiene precondiciones. exFAT no admite F_FULLFSYNC en carpetas.
        unsafe { libc::sync() };
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        if real_directory(&md) { sync_dir(&file).at(path) }
        else {
            #[cfg(windows)]
            let file = OpenOptions::new().write(true).custom_flags(win::OPEN_REPARSE_POINT).open(path).at(path)?;
            sync_file(&file).at(path)
        }
    }
}

pub(super) fn replace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(unix)]
    { fs::rename(from, to) }
    #[cfg(windows)]
    { win::move_file(from, to, true) }
}

pub(super) fn publish(from: &Path, to: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        let fp = from.parent().ok_or_else(|| EngineError::Guard(format!("ruta sin padre: {}", from.display())))?;
        let tp = to.parent().ok_or_else(|| EngineError::Guard(format!("ruta sin padre: {}", to.display())))?;
        super::paths::real_ancestors(fp)?;
        super::paths::real_ancestors(tp)?;
        let a = open_dir(fp).at(fp)?;
        let b = open_dir(tp).at(tp)?;
        let name = |p: &Path| std::ffi::CString::new(p.file_name().unwrap_or_default().as_bytes())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e)).at(p);
        rename_at(&a, &name(from)?, &b, &name(to)?).at(to)
    }
    #[cfg(windows)]
    { win::move_file(from, to, false).at(to) }
}

#[cfg(unix)]
pub(super) fn rename_at(from: &File, name: &std::ffi::CStr, to: &File, dest: &std::ffi::CStr) -> io::Result<()> {
    // SAFETY: los dos descriptores y nombres permanecen válidos durante la llamada.
    let status = unsafe {
        #[cfg(target_os = "macos")]
        { libc::renameatx_np(from.as_raw_fd(), name.as_ptr(), to.as_raw_fd(), dest.as_ptr(), libc::RENAME_EXCL) }
        #[cfg(target_os = "linux")]
        { libc::renameat2(from.as_raw_fd(), name.as_ptr(), to.as_raw_fd(), dest.as_ptr(), libc::RENAME_NOREPLACE) }
    };
    if status == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

pub(super) fn free_bytes(path: &Path) -> io::Result<u64> {
    #[cfg(unix)]
    {
        let c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        let mut st = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: path es un C string y st apunta a espacio para un statvfs.
        if unsafe { libc::statvfs(c.as_ptr(), st.as_mut_ptr()) } != 0 { return Err(io::Error::last_os_error()); }
        // SAFETY: statvfs inicializó st al devolver cero.
        let st = unsafe { st.assume_init() };
        #[cfg(target_os = "macos")]
        let available = u64::from(st.f_bavail);
        #[cfg(target_os = "linux")]
        let available = st.f_bavail;
        Ok(available.saturating_mul(st.f_frsize))
    }
    #[cfg(windows)]
    { win::free_bytes(path) }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub volume: u64,
    pub entry: u64,
}

pub(super) fn identity(file: &File) -> io::Result<Identity> {
    #[cfg(unix)]
    {
        let m = file.metadata()?;
        Ok(Identity { volume: m.dev(), entry: m.ino() })
    }
    #[cfg(windows)]
    { win::identity(file) }
}

pub(super) struct Root<'a> {
    path: &'a Path,
    file: File,
    id: Identity,
}

impl<'a> Root<'a> {
    pub fn open(path: &'a Path) -> Result<Self> {
        super::paths::real_ancestors(path)?;
        let file = open_dir(path).at(path)?;
        let id = identity(&file).at(path)?;
        Ok(Self { path, file, id })
    }

    pub fn check(&self) -> Result<()> {
        if identity(&self.file).at(self.path)? != self.id
            || identity(&open_dir(self.path).at(self.path)?).at(self.path)? != self.id
        {
            return Err(EngineError::Guard(format!("cambió el volumen o la carpeta: {}", self.path.display())));
        }
        Ok(())
    }

    pub fn volume(&self) -> u64 { self.id.volume }
}

pub(super) fn check_access(path: &Path) -> Result<()> {
    let md = fs::symlink_metadata(path).at(path)?;
    if reparse(&md) { return Ok(()); }
    #[cfg(target_os = "linux")]
    let explicit = {
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e)).at(path)?;
        let mut explicit = false;
        for acl in [c"system.posix_acl_access", c"system.posix_acl_default"] {
            // SAFETY: los strings son válidos; tamaño cero consulta sin escribir un buffer.
            if unsafe { libc::lgetxattr(name.as_ptr(), acl.as_ptr(), std::ptr::null_mut(), 0) } >= 0 {
                explicit = true;
                break;
            }
            let error = io::Error::last_os_error();
            if !matches!(error.raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP)) {
                return Err(error).at(path);
            }
        }
        explicit
    };
    #[cfg(target_os = "macos")]
    let explicit = mac_acl(path).at(path)?;
    #[cfg(windows)]
    let explicit = win::explicit_acl(path, &md).at(path)?;
    if explicit {
        return Err(EngineError::Guard(format!("no se puede reproducir la ACL de {}", path.display())));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn mac_acl(path: &Path) -> io::Result<bool> {
    use std::ffi::{c_char, c_int, c_void};
    unsafe extern "C" {
        fn acl_get_link_np(path: *const c_char, kind: c_int) -> *mut c_void;
        fn acl_get_entry(acl: *mut c_void, id: c_int, entry: *mut *mut c_void) -> c_int;
        fn acl_free(acl: *mut c_void) -> c_int;
    }
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: path es válido; ACL_TYPE_EXTENDED pide la ACL nativa de macOS.
    let acl = unsafe { acl_get_link_np(path.as_ptr(), 0x100) };
    if acl.is_null() {
        let e = io::Error::last_os_error();
        return match e.raw_os_error() {
            Some(libc::ENOENT | libc::ENOTSUP | libc::ENOATTR) => Ok(false),
            _ => Err(e),
        };
    }
    let mut entry = std::ptr::null_mut();
    // SAFETY: acl pertenece a esta función; ACL_FIRST_ENTRY solo escribe `entry`.
    let rc = unsafe { acl_get_entry(acl, 0, &mut entry) };
    let err = io::Error::last_os_error();
    // SAFETY: se libera la ACL una sola vez.
    unsafe { acl_free(acl) };
    if rc == 0 { Ok(true) } else if err.raw_os_error() == Some(libc::EINVAL) { Ok(false) } else { Err(err) }
}

#[cfg(windows)]
pub(super) mod win {
    use super::*;
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr};

    pub const OPEN_REPARSE_POINT: u32 = 0x00200000;
    pub const BACKUP_SEMANTICS: u32 = 0x02000000;

    #[repr(C)]
    struct FileInfo {
        attributes: u32,
        times: [u32; 6],
        serial: u32,
        size: [u32; 2],
        links: u32,
        index_hi: u32,
        index_lo: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(path: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
        fn GetFileInformationByHandle(handle: *mut c_void, info: *mut FileInfo) -> i32;
        fn GetVolumeInformationByHandleW(
            handle: *mut c_void, name: *mut u16, name_size: u32, serial: *mut u32,
            component: *mut u32, flags: *mut u32, fs_name: *mut u16, fs_size: u32,
        ) -> i32;
        fn LocalFree(ptr: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn GetSecurityInfo(handle: *mut c_void, object: u32, requested: u32, owner: *mut *mut c_void,
            group: *mut *mut c_void, dacl: *mut *mut c_void, sacl: *mut *mut c_void,
            descriptor: *mut *mut c_void) -> u32;
        fn GetSecurityDescriptorControl(descriptor: *mut c_void, control: *mut u16, revision: *mut u32) -> i32;
        fn GetAce(acl: *mut c_void, index: u32, ace: *mut *mut c_void) -> i32;
    }

    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut w: Vec<_> = path.as_os_str().encode_wide().collect();
        if w.contains(&0) { return Err(io::Error::new(io::ErrorKind::InvalidInput, "ruta con carácter NUL")); }
        w.push(0);
        Ok(w)
    }

    fn check(ok: i32) -> io::Result<()> {
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    pub(super) fn move_file(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        let (from, to) = (wide(from)?, wide(to)?);
        // SAFETY: dos cadenas UTF-16 con NUL; sin COPY_ALLOWED no hace copia entre volúmenes.
        check(unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 8 | u32::from(replace)) })
    }

    pub(super) fn free_bytes(path: &Path) -> io::Result<u64> {
        let path = wide(path)?;
        let mut available = 0;
        // SAFETY: path y available son válidos; los otros dos resultados son opcionales.
        check(unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut available, ptr::null_mut(), ptr::null_mut()) })?;
        Ok(available)
    }

    pub(super) fn identity(file: &File) -> io::Result<Identity> {
        let mut info = std::mem::MaybeUninit::<FileInfo>::uninit();
        // SAFETY: el handle abierto y FileInfo tienen el layout de Win32.
        check(unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) })?;
        // SAFETY: Win32 inicializó info.
        let info = unsafe { info.assume_init() };
        Ok(Identity { volume: info.serial.into(), entry: (u64::from(info.index_hi) << 32) | u64::from(info.index_lo) })
    }

    pub(super) fn explicit_acl(path: &Path, md: &Metadata) -> io::Result<bool> {
        let file = if md.is_dir() { open_dir(path)? } else { open_file(path)? };
        let mut flags = 0;
        // SAFETY: solo flags se solicita como salida; el handle permanece abierto.
        check(unsafe { GetVolumeInformationByHandleW(file.as_raw_handle(), ptr::null_mut(), 0,
            ptr::null_mut(), ptr::null_mut(), &mut flags, ptr::null_mut(), 0) })?;
        if flags & 8 == 0 { return Ok(false); } // FS_PERSISTENT_ACLS
        let (mut acl, mut descriptor) = (ptr::null_mut(), ptr::null_mut());
        // SAFETY: pedimos la DACL del handle y ambas salidas apuntan a memoria válida.
        let rc = unsafe { GetSecurityInfo(file.as_raw_handle(), 1, 4, ptr::null_mut(),
            ptr::null_mut(), &mut acl, ptr::null_mut(), &mut descriptor) };
        if rc != 0 { return Err(io::Error::from_raw_os_error(rc as i32)); }
        let result = (|| {
            let (mut control, mut revision) = (0, 0);
            // SAFETY: descriptor válido hasta LocalFree; ambas salidas son válidas.
            check(unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) })?;
            if acl.is_null() || control & 0x1000 != 0 { return Ok(true); } // SE_DACL_PROTECTED
            // SAFETY: ACL header: revision, reserved, size, AceCount, reserved.
            let count = unsafe { ptr::read_unaligned(acl.cast::<u16>().add(2)) };
            for i in 0..count {
                let mut ace = ptr::null_mut();
                // SAFETY: i es menor que AceCount, y ace es una salida válida.
                check(unsafe { GetAce(acl, i.into(), &mut ace) })?;
                // SAFETY: el segundo byte del ACE_HEADER contiene AceFlags.
                if unsafe { *ace.cast::<u8>().add(1) } & 0x10 == 0 { return Ok(true); } // INHERITED_ACE
            }
            Ok(false)
        })();
        // SAFETY: GetSecurityInfo transfirió la propiedad de descriptor.
        unsafe { LocalFree(descriptor) };
        result
    }
}
