//! Narrow wrappers around Windows system-directory discovery.

#![allow(
    unsafe_code,
    reason = "GetSystemDirectoryW is the authoritative source for system executables"
)]

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, STILL_ACTIVE};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

pub(crate) fn wsl_executable() -> io::Result<OsString> {
    system_executable("wsl.exe")
}

pub(crate) fn msiexec_executable() -> io::Result<OsString> {
    system_executable("msiexec.exe")
}

pub(crate) fn ssh_executable() -> io::Result<OsString> {
    let mut path = PathBuf::from(system_directory()?);
    path.push("OpenSSH");
    path.push("ssh.exe");
    Ok(path.into_os_string())
}

/// Returns the Win32 creation timestamp of a still-running process so PID
/// reuse cannot spoof an exited local T3 Code server.
pub(crate) fn process_start_time(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` returns a
    // valid handle or null; we close non-null handles before returning.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut exit_code: u32 = 0;
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = creation;
    let mut kernel = creation;
    let mut user = creation;
    // SAFETY: `handle` is valid and all out-pointers reference initialized stack structs.
    let alive = unsafe { GetExitCodeProcess(handle, &raw mut exit_code) } != 0
        && exit_code == u32::try_from(STILL_ACTIVE).unwrap_or(259);
    let got_times = alive
        && unsafe {
            GetProcessTimes(
                handle,
                &raw mut creation,
                &raw mut exit,
                &raw mut kernel,
                &raw mut user,
            )
        } != 0;
    // SAFETY: `handle` is owned by this function and closed once.
    unsafe {
        let _ = CloseHandle(handle);
    }
    got_times
        .then(|| (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
}

fn system_executable(name: &str) -> io::Result<OsString> {
    let mut path = PathBuf::from(system_directory()?);
    path.push(name);
    Ok(path.into_os_string())
}

fn system_directory() -> io::Result<OsString> {
    let mut buffer = vec![0_u16; 260];
    loop {
        let capacity = u32::try_from(buffer.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows system-directory buffer exceeds the Win32 limit",
            )
        })?;
        // SAFETY: `buffer` is writable for the length passed to Win32. The API
        // returns the required size when the buffer is too small and does not
        // retain the pointer.
        let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), capacity) };
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        let length = length as usize;
        if length < buffer.len() {
            return Ok(OsString::from_wide(&buffer[..length]));
        }
        buffer.resize(length + 1, 0);
    }
}
