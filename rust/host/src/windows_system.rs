//! Narrow wrappers around Windows system-directory discovery.

#![allow(
    unsafe_code,
    reason = "GetSystemDirectoryW is the authoritative source for system executables"
)]

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, NO_ERROR, STILL_ACTIVE,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
    MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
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

/// Atomically replaces `to` with `from` on Windows without deleting `to` first.
pub(crate) fn replace_file_atomically(from: &Path, to: &Path) -> io::Result<()> {
    let from_wide: Vec<u16> = from
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let to_wide: Vec<u16> = to
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: Both slices are valid NUL-terminated UTF-16 paths for the call duration.
    let ok = unsafe {
        MoveFileExW(
            from_wide.as_ptr(),
            to_wide.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Returns whether the process `pid` runs under the exact same user SID as the
/// current Ghosthub process.
pub(crate) fn process_belongs_to_current_user(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let Some(current_buf) = query_token_user_for_handle(unsafe { GetCurrentProcess() }) else {
        return false;
    };
    // SAFETY: `OpenProcess` returns a valid handle or null; closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return false;
    }
    let target_buf = query_token_user_for_handle(process);
    // SAFETY: `process` is non-null and owned here.
    unsafe {
        let _ = CloseHandle(process);
    }
    let Some(target_buf) = target_buf else {
        return false;
    };
    // SAFETY: Both buffers were populated by `GetTokenInformation(TokenUser)` and
    // begin with an aligned `TOKEN_USER` whose `User.Sid` points inside the buffer.
    unsafe {
        let current_user = &*current_buf.as_ptr().cast::<TOKEN_USER>();
        let target_user = &*target_buf.as_ptr().cast::<TOKEN_USER>();
        EqualSid(current_user.User.Sid, target_user.User.Sid) != 0
    }
}

fn query_token_user_for_handle(process: HANDLE) -> Option<Vec<u64>> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `process` is a valid process handle and `token` receives the opened handle.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) } == 0 || token.is_null() {
        return None;
    }
    let result = (|| {
        let mut needed: u32 = 0;
        // SAFETY: First call queries the required buffer size.
        let _ = unsafe {
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &raw mut needed)
        };
        if needed == 0 {
            return None;
        }
        let needed_usize = usize::try_from(needed).ok()?;
        let words = needed_usize.div_ceil(std::mem::size_of::<u64>());
        let mut buffer = vec![0_u64; words];
        let mut written: u32 = 0;
        // SAFETY: `buffer` is 8-byte aligned and at least `needed` bytes long.
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                needed,
                &raw mut written,
            )
        };
        let written_usize = usize::try_from(written).ok()?;
        (ok != 0 && written_usize >= std::mem::size_of::<TOKEN_USER>()).then_some(buffer)
    })();
    // SAFETY: `token` was opened above and is closed once.
    unsafe {
        let _ = CloseHandle(token);
    }
    result
}

/// Returns whether `pid` owns a TCP `LISTEN` socket bound specifically to the
/// loopback address (`127.0.0.1` when `!ipv6`, `::1` when `ipv6`) on `port`.
pub(crate) fn process_owns_tcp_listener(pid: u32, port: u16, ipv6: bool) -> bool {
    if pid == 0 || port == 0 {
        return false;
    }
    let family = u32::from(if ipv6 { AF_INET6 } else { AF_INET });
    let mut size: u32 = 0;
    // SAFETY: Passing null queries the required byte length for the TCP table.
    let probe = unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &raw mut size,
            0,
            family,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if probe != ERROR_INSUFFICIENT_BUFFER || size == 0 {
        return false;
    }

    let Ok(initial_bytes) = usize::try_from(size) else {
        return false;
    };
    let mut buffer = vec![0_u64; initial_bytes.div_ceil(std::mem::size_of::<u64>())];
    for _ in 0..3 {
        let mut cap = u32::try_from(buffer.len() * std::mem::size_of::<u64>()).unwrap_or(u32::MAX);
        // SAFETY: `buffer` is 8-byte aligned and `cap` matches its byte length.
        let status = unsafe {
            GetExtendedTcpTable(
                buffer.as_mut_ptr().cast(),
                &raw mut cap,
                0,
                family,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER && cap > 0 {
            let Ok(needed_bytes) = usize::try_from(cap) else {
                return false;
            };
            buffer.resize(needed_bytes.div_ceil(std::mem::size_of::<u64>()), 0);
            continue;
        }
        if status != NO_ERROR {
            return false;
        }
        let Ok(byte_len) = usize::try_from(cap) else {
            return false;
        };
        return if ipv6 {
            tcp6_table_contains_loopback_listener(&buffer, byte_len, pid, port)
        } else {
            tcp4_table_contains_loopback_listener(&buffer, byte_len, pid, port)
        };
    }
    false
}

fn tcp4_table_contains_loopback_listener(
    buffer: &[u64],
    byte_len: usize,
    pid: u32,
    port: u16,
) -> bool {
    if byte_len < std::mem::size_of::<u32>() {
        return false;
    }
    let loopback_v4 = u32::from_ne_bytes([127, 0, 0, 1]);
    // SAFETY: `GetExtendedTcpTable` wrote a valid `MIB_TCPTABLE_OWNER_PID` header
    // followed by `dwNumEntries` contiguous `MIB_TCPROW_OWNER_PID` rows.
    unsafe {
        let table = &*buffer.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
        let Ok(count) = usize::try_from(table.dwNumEntries) else {
            return false;
        };
        let rows_offset = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
        let max_rows =
            byte_len.saturating_sub(rows_offset) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), count.min(max_rows));
        rows.iter().any(|row| {
            let local_port = u16::from_be(u16::try_from(row.dwLocalPort & 0xffff).unwrap_or(0));
            row.dwOwningPid == pid && local_port == port && row.dwLocalAddr == loopback_v4
        })
    }
}

fn tcp6_table_contains_loopback_listener(
    buffer: &[u64],
    byte_len: usize,
    pid: u32,
    port: u16,
) -> bool {
    if byte_len < std::mem::size_of::<u32>() {
        return false;
    }
    let loopback_v6 = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    // SAFETY: `GetExtendedTcpTable` wrote a valid `MIB_TCP6TABLE_OWNER_PID` header
    // followed by `dwNumEntries` contiguous `MIB_TCP6ROW_OWNER_PID` rows.
    unsafe {
        let table = &*buffer.as_ptr().cast::<MIB_TCP6TABLE_OWNER_PID>();
        let Ok(count) = usize::try_from(table.dwNumEntries) else {
            return false;
        };
        let rows_offset = std::mem::offset_of!(MIB_TCP6TABLE_OWNER_PID, table);
        let max_rows =
            byte_len.saturating_sub(rows_offset) / std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>();
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), count.min(max_rows));
        rows.iter().any(|row| {
            let local_port = u16::from_be(u16::try_from(row.dwLocalPort & 0xffff).unwrap_or(0));
            row.dwOwningPid == pid && local_port == port && row.ucLocalAddr == loopback_v6
        })
    }
}

fn system_executable(name: &str) -> io::Result<OsString> {
    let mut path = PathBuf::from(system_directory()?);
    path.push(name);
    Ok(path.into_os_string())
}

pub(crate) fn system_directory() -> io::Result<OsString> {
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
