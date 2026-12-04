//! The persisted search path is independent of a process's environment block.

use std::{
    collections::{BTreeMap, HashSet},
    env,
    ffi::OsString,
    mem::size_of,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr,
};
use windows_sys::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
            RegGetValueW,
        },
    },
    core::{PCWSTR, w},
};

pub(super) fn registry_paths() -> [Option<OsString>; 2] {
    [
        read_path(
            HKEY_LOCAL_MACHINE,
            w!(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"),
        ),
        read_path(HKEY_CURRENT_USER, w!("Environment")),
    ]
}

fn read_path(root: HKEY, key: PCWSTR) -> Option<OsString> {
    // RegGetValueW expands REG_EXPAND_SZ using the native environment and leaves REG_SZ
    // literal. Keep paths in UTF-16 throughout, including non-Unicode Windows filenames.
    let read = |buffer, size: &mut u32| {
        // SAFETY: root is a predefined registry key, key and value name are static NUL-terminated
        // strings, and buffer is either null for a size query or writable for `size` bytes.
        unsafe {
            RegGetValueW(
                root,
                key,
                w!("Path"),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                ptr::null_mut(),
                buffer,
                size,
            )
        }
    };
    let mut size = 0;
    if read(ptr::null_mut(), &mut size) != ERROR_SUCCESS {
        return None;
    }
    let mut units = vec![0u16; (size as usize).div_ceil(size_of::<u16>())];
    if read(units.as_mut_ptr().cast(), &mut size) != ERROR_SUCCESS {
        return None;
    }
    let text = units.get(..size as usize / size_of::<u16>())?;
    path_from_registry(text)
}

fn path_from_registry(text: &[u16]) -> Option<OsString> {
    // The API returns a NUL-terminated string; some values include extra data after it.
    let end = text.iter().position(|&unit| unit == 0)?;
    Some(OsString::from_wide(&text[..end]))
}

pub(super) fn with_search_path(
    mut environment: BTreeMap<OsString, OsString>,
    read: impl FnOnce() -> [Option<OsString>; 2],
) -> BTreeMap<OsString, OsString> {
    let paths = read();
    if paths.iter().all(Option::is_none) {
        return environment;
    }
    // Preserve the caller's precedence (for example a shell's toolchain), then append the
    // registry's machine and user paths in Windows's usual order. A relative registry entry
    // should not become a directory relative to the app's, daemon's or workspace's cwd.
    let installed = paths
        .iter()
        .flatten()
        .flat_map(env::split_paths)
        .filter(|entry| entry.is_absolute());
    let mut seen = HashSet::<PathBuf>::new();
    let paths = super::lookup(&environment, "PATH")
        .into_iter()
        .flat_map(env::split_paths)
        .chain(installed)
        .filter(|entry| seen.insert(entry.clone()));
    if let Ok(path) = env::join_paths(paths)
        && !path.is_empty()
    {
        super::set(&mut environment, "PATH", path);
    }
    environment
}

#[cfg(test)]
mod tests;
