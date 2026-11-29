//! SQLite's v1 VFS callbacks. Files are full Rust handles, never native path strings.
use super::{FILE, JOURNAL, MOUNTS, Mount};
use artifactize_foundation::platform::private::PinnedFile;
use rusqlite::ffi::*;
use std::{
    ffi::{CStr, OsStr, c_char, c_int, c_void},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    mem, ptr,
    sync::{Arc, OnceLock},
};

pub(super) fn register() -> Result<(), String> {
    static REGISTRATION: OnceLock<c_int> = OnceLock::new();
    let result = *REGISTRATION.get_or_init(|| {
        let mut vfs = Box::new(sqlite3_vfs {
            iVersion: 1,
            szOsFile: mem::size_of::<SqlFile>() as c_int,
            mxPathname: 64, // A decimal mount id and the fixed journal name fit in 64 bytes.
            zName: c"artifactize-chat-lease".as_ptr(),
            xOpen: Some(open),
            xDelete: Some(delete),
            xAccess: Some(access),
            xFullPathname: Some(full_path),
            xRandomness: Some(randomness),
            xSleep: Some(sleep),
            xCurrentTime: Some(current_time),
            pNext: ptr::null_mut(),
            pAppData: ptr::null_mut(),
            xDlOpen: None,
            xDlError: None,
            xDlSym: None,
            xDlClose: None,
            xGetLastError: None,
            xCurrentTimeInt64: None,
            xSetSystemCall: None,
            xGetSystemCall: None,
            xNextSystemCall: None,
        });
        // SAFETY: the VFS has the v1 ABI, and lives for as long as SQLite can call it.
        let code = unsafe { sqlite3_vfs_register(&mut *vfs, 0) };
        if code == SQLITE_OK {
            Box::leak(vfs);
        }
        code
    });
    if result == SQLITE_OK {
        Ok(())
    } else {
        Err(format!("Cannot register the Chat SQLite store: {result}"))
    }
}

#[repr(C)]
struct SqlFile {
    base: sqlite3_file,
    file: File,
    mount: Arc<Mount>,
    journal: bool,
}

static IO: sqlite3_io_methods = sqlite3_io_methods {
    iVersion: 1,
    xClose: Some(close),
    xRead: Some(read),
    xWrite: Some(write),
    xTruncate: Some(truncate),
    xSync: Some(sync),
    xFileSize: Some(size),
    xLock: Some(lock),
    xUnlock: Some(lock),
    xCheckReservedLock: Some(reserved),
    xFileControl: Some(control),
    xSectorSize: Some(sector_size),
    xDeviceCharacteristics: Some(device),
    xShmMap: None,
    xShmLock: None,
    xShmBarrier: None,
    xShmUnmap: None,
    xFetch: None,
    xUnfetch: None,
};

fn mounted(name: &CStr) -> Option<(Arc<Mount>, &OsStr)> {
    let (id, name) = name.to_str().ok()?.split_once('/')?;
    if !matches!(name, FILE | JOURNAL) {
        return None;
    }
    let mount = MOUNTS
        .lock()
        .expect("SQLite mount table")
        .get(&id.parse().ok()?)?
        .upgrade()?;
    Some((mount, OsStr::new(name)))
}

// SAFETY for the VFS callbacks: SQLite supplies NUL-terminated names, buffers of the stated
// length and file storage aligned and sized for `szOsFile`. It calls file methods only after
// xOpen sets pMethods, serially on the connection that owns the pointer and before xClose.
unsafe extern "C" fn open(
    _: *mut sqlite3_vfs,
    name: sqlite3_filename,
    out: *mut sqlite3_file,
    flags: c_int,
    out_flags: *mut c_int,
) -> c_int {
    // SAFETY: SQLite supplies out storage even for a refused open; clear pMethods first.
    unsafe { (*out).pMethods = ptr::null() };
    if name.is_null() {
        return SQLITE_CANTOPEN;
    }
    // SAFETY: checked above that SQLite supplied a name, not the anonymous temp sentinel.
    let Some((mount, name)) = mounted(unsafe { CStr::from_ptr(name) }) else {
        return SQLITE_CANTOPEN;
    };
    let mode = if flags & SQLITE_OPEN_READONLY != 0 {
        PinnedFile::Read
    } else if flags & SQLITE_OPEN_EXCLUSIVE != 0 {
        PinnedFile::Create
    } else if flags & SQLITE_OPEN_CREATE != 0 {
        PinnedFile::OpenOrCreate
    } else {
        PinnedFile::Write
    };
    let Ok(file) = mount.owner.directory().file(name, mode) else {
        return SQLITE_CANTOPEN;
    };
    let journal = name == JOURNAL;
    // SAFETY: SQLite allocated `SqlFile` storage and takes ownership until `close`.
    unsafe {
        out.cast::<SqlFile>().write(SqlFile {
            base: sqlite3_file { pMethods: &IO },
            file,
            mount,
            journal,
        });
        if !out_flags.is_null() {
            out_flags.write(flags);
        }
    }
    SQLITE_OK
}

unsafe extern "C" fn close(file: *mut sqlite3_file) -> c_int {
    // SAFETY: this is an initialized SqlFile; SQLite uniquely owns it and calls xClose once.
    unsafe {
        ptr::drop_in_place(file.cast::<SqlFile>());
        (*file).pMethods = ptr::null();
    }
    SQLITE_OK
}

unsafe extern "C" fn delete(_: *mut sqlite3_vfs, name: *const c_char, sync_dir: c_int) -> c_int {
    // SAFETY: xDelete receives a non-null SQLite name; xOpen alone allows anonymous names.
    let Some((mount, name)) = mounted(unsafe { CStr::from_ptr(name) }) else {
        return SQLITE_IOERR_DELETE;
    };
    let dir = mount.owner.directory();
    match dir.remove(name) {
        Ok(()) if sync_dir != 0 => code(dir.sync(), SQLITE_IOERR_DIR_FSYNC),
        Ok(()) => SQLITE_OK,
        Err(_) => SQLITE_IOERR_DELETE,
    }
}

unsafe extern "C" fn access(
    _: *mut sqlite3_vfs,
    name: *const c_char,
    flags: c_int,
    out: *mut c_int,
) -> c_int {
    // SAFETY: SQLite gives xAccess a NUL-terminated name and space for an integer result.
    let found = match mounted(unsafe { CStr::from_ptr(name) }) {
        Some((mount, name)) => {
            let mode = if flags == SQLITE_ACCESS_READWRITE {
                PinnedFile::Write
            } else {
                PinnedFile::Read
            };
            match mount.owner.directory().file(name, mode) {
                Ok(_) => true,
                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                Err(_) => return SQLITE_IOERR_ACCESS,
            }
        }
        // SQLite also looks for optional -wal files, which this rollback store never creates.
        None => false,
    };
    // SAFETY: this is the writable result pointer supplied by SQLite.
    unsafe {
        out.write(c_int::from(found));
    }
    SQLITE_OK
}

unsafe extern "C" fn full_path(
    _: *mut sqlite3_vfs,
    name: *const c_char,
    capacity: c_int,
    output: *mut c_char,
) -> c_int {
    // SAFETY: SQLite passes the NUL-terminated logical file name to xFullPathname.
    let name = unsafe { CStr::from_ptr(name) };
    let count = name.to_bytes_with_nul().len();
    if count > capacity as usize {
        return SQLITE_CANTOPEN;
    }
    // SAFETY: output is disjoint and can store `count` bytes including the NUL.
    unsafe {
        ptr::copy_nonoverlapping(name.as_ptr(), output, count);
    }
    SQLITE_OK
}

unsafe extern "C" fn read(
    file: *mut sqlite3_file,
    buffer: *mut c_void,
    count: c_int,
    offset: i64,
) -> c_int {
    // SAFETY: initialized file storage, and SQLite's writable range of `count` bytes.
    let (file, buffer) = unsafe {
        (
            &mut (*file.cast::<SqlFile>()).file,
            std::slice::from_raw_parts_mut(buffer.cast::<u8>(), count as usize),
        )
    };
    if file.seek(SeekFrom::Start(offset as u64)).is_err() {
        return SQLITE_IOERR_SEEK;
    }
    match file.read_buf_count(buffer) {
        Ok(read) if read == buffer.len() => SQLITE_OK,
        Ok(read) => {
            buffer[read..].fill(0);
            SQLITE_IOERR_SHORT_READ
        }
        Err(_) => SQLITE_IOERR_READ,
    }
}

trait ReadCount {
    fn read_buf_count(&mut self, into: &mut [u8]) -> io::Result<usize>;
}
impl ReadCount for File {
    fn read_buf_count(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let mut count = 0;
        while count < into.len() {
            match self.read(&mut into[count..]) {
                Ok(0) => break,
                Ok(size) => count += size,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(count)
    }
}

unsafe extern "C" fn write(
    file: *mut sqlite3_file,
    buffer: *const c_void,
    count: c_int,
    offset: i64,
) -> c_int {
    // SAFETY: initialized file storage, and SQLite's read-only range of `count` bytes.
    let (file, buffer) = unsafe {
        (
            &mut (*file.cast::<SqlFile>()).file,
            std::slice::from_raw_parts(buffer.cast::<u8>(), count as usize),
        )
    };
    code(
        file.seek(SeekFrom::Start(offset as u64))
            .and_then(|_| file.write_all(buffer)),
        SQLITE_IOERR_WRITE,
    )
}

unsafe extern "C" fn truncate(file: *mut sqlite3_file, size: i64) -> c_int {
    // SAFETY: SQLite owns the initialized file until xClose.
    code(
        unsafe { (*file.cast::<SqlFile>()).file.set_len(size as u64) },
        SQLITE_IOERR_TRUNCATE,
    )
}

unsafe extern "C" fn sync(file: *mut sqlite3_file, _: c_int) -> c_int {
    // SAFETY: SQLite owns the initialized file until xClose.
    let file = unsafe { &*file.cast::<SqlFile>() };
    match file.file.sync_all() {
        Ok(()) if file.journal => code(file.mount.owner.directory().sync(), SQLITE_IOERR_DIR_FSYNC),
        result => code(result, SQLITE_IOERR_FSYNC),
    }
}

unsafe extern "C" fn size(file: *mut sqlite3_file, out: *mut i64) -> c_int {
    // SAFETY: SQLite owns the initialized file; `out` is a valid integer result pointer.
    match unsafe { (*file.cast::<SqlFile>()).file.metadata() } {
        Ok(meta) => {
            unsafe {
                out.write(meta.len() as i64);
            }
            SQLITE_OK
        }
        Err(_) => SQLITE_IOERR_FSTAT,
    }
}

// The OS owner.lock precludes any other connection to the same state on this VFS, and
// Database opens exactly one mounted connection on one SQLite thread. Pager locking is local.
unsafe extern "C" fn lock(_: *mut sqlite3_file, _: c_int) -> c_int {
    SQLITE_OK
}
unsafe extern "C" fn reserved(_: *mut sqlite3_file, result: *mut c_int) -> c_int {
    // SAFETY: SQLite supplies a writable integer for the result.
    unsafe {
        result.write(0);
    }
    SQLITE_OK
}
unsafe extern "C" fn control(_: *mut sqlite3_file, _: c_int, _: *mut c_void) -> c_int {
    SQLITE_NOTFOUND
}
unsafe extern "C" fn sector_size(_: *mut sqlite3_file) -> c_int {
    4096
} // Conservative filesystem page size for rollback journaling.
unsafe extern "C" fn device(_: *mut sqlite3_file) -> c_int {
    0
}

unsafe extern "C" fn randomness(_: *mut sqlite3_vfs, count: c_int, output: *mut c_char) -> c_int {
    // SAFETY: SQLite gave a writable random byte range of the declared size.
    if getrandom::fill(unsafe { std::slice::from_raw_parts_mut(output.cast(), count as usize) })
        .is_ok()
    {
        count
    } else {
        0
    }
}
unsafe extern "C" fn sleep(_: *mut sqlite3_vfs, micros: c_int) -> c_int {
    std::thread::sleep(std::time::Duration::from_micros(micros.max(0) as u64));
    micros
}
unsafe extern "C" fn current_time(_: *mut sqlite3_vfs, output: *mut f64) -> c_int {
    const UNIX_EPOCH_JULIAN_DAY: f64 = 2_440_587.5;
    const SECONDS_PER_DAY: f64 = 86_400.0;
    let now = time::OffsetDateTime::now_utc().unix_timestamp_nanos() as f64 / 1e9;
    // SAFETY: SQLite gave a writable f64 result pointer.
    unsafe {
        output.write(UNIX_EPOCH_JULIAN_DAY + now / SECONDS_PER_DAY);
    }
    SQLITE_OK
}

fn code(result: io::Result<()>, error: c_int) -> c_int {
    if result.is_ok() { SQLITE_OK } else { error }
}
