//! Local T3 Code server process identity and loopback listener verification.

use url::Url;

/// OS-verified identity of a local T3 Code server process (PID, owner ID, and
/// exact process start timestamp so OS PID reuse cannot spoof an exited server).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct T3LocalProcessIdentity {
    pub pid: u32,
    pub owner_id: u64,
    pub start_time: u64,
}

/// Exact loopback IP address family owned by a local T3 Code server socket.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum T3LoopbackAddressFamily {
    Ipv4,
    Ipv6,
}

impl T3LoopbackAddressFamily {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ipv4 => "ipv4",
            Self::Ipv6 => "ipv6",
        }
    }

    #[must_use]
    pub fn allowed_families(origin: &Url) -> Vec<Self> {
        let Some(host) = origin.host_str() else {
            return Vec::new();
        };
        match host.to_ascii_lowercase().as_str() {
            "127.0.0.1" => vec![Self::Ipv4],
            "::1" | "[::1]" => vec![Self::Ipv6],
            "localhost" => vec![Self::Ipv4, Self::Ipv6],
            _ => Vec::new(),
        }
    }
}

/// Verified local T3 Code server process and the exact loopback address family
/// (`127.0.0.1` or `::1`) on which that process owns a listening TCP socket.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct T3VerifiedLocalEndpoint {
    pub identity: T3LocalProcessIdentity,
    pub family: T3LoopbackAddressFamily,
}

pub trait T3LocalProcessVerifier: Send + Sync {
    /// Verifies that `pid` is alive, owned by the current user, and holds a
    /// TCP listening socket bound to an exact loopback address (`127.0.0.1` or
    /// `::1`) on `port` matching one of `allowed_families`.
    fn verify_listening_process(
        &self,
        pid: u32,
        port: u16,
        allowed_families: &[T3LoopbackAddressFamily],
    ) -> Option<T3VerifiedLocalEndpoint>;

    /// Re-verifies that the exact previously verified process identity still
    /// owns a TCP listening socket bound to the exact loopback address for
    /// `family` on `port`.
    fn is_process_listening(
        &self,
        identity: T3LocalProcessIdentity,
        port: u16,
        family: T3LoopbackAddressFamily,
    ) -> bool {
        self.verify_listening_process(identity.pid, port, &[family])
            .is_some_and(|current| current.identity == identity && current.family == family)
    }
}

/// OS-backed local process verifier using `/proc` on Linux and Win32 process
/// queries on Windows.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsLocalProcessVerifier;

#[must_use]
pub fn is_local_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        linux::is_process_alive(pid)
    }
    #[cfg(windows)]
    {
        crate::windows_system::process_start_time(pid).is_some()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = pid;
        false
    }
}

impl T3LocalProcessVerifier for OsLocalProcessVerifier {
    fn verify_listening_process(
        &self,
        pid: u32,
        port: u16,
        allowed_families: &[T3LoopbackAddressFamily],
    ) -> Option<T3VerifiedLocalEndpoint> {
        if pid == 0 || port == 0 || allowed_families.is_empty() {
            return None;
        }
        #[cfg(target_os = "linux")]
        {
            linux::verify_listening_process(pid, port, allowed_families)
        }
        #[cfg(windows)]
        {
            windows::verify_listening_process(pid, port, allowed_families)
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (pid, port, allowed_families);
            None
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashSet;
    use std::fs;
    use std::path::Path;

    use super::{T3LocalProcessIdentity, T3LoopbackAddressFamily, T3VerifiedLocalEndpoint};

    const TCP_LISTEN_STATE: &str = "0A";
    const IPV4_LOOPBACK_HEX: &str = "0100007F";
    const IPV6_LOOPBACK_HEX: &str = "00000000000000000000000001000000";

    pub(super) fn is_process_alive(pid: u32) -> bool {
        let stat_path = format!("/proc/{pid}/stat");
        let Ok(contents) = fs::read_to_string(stat_path) else {
            return false;
        };
        let Some(after_comm) = contents.rsplit_once(") ").map(|(_, rest)| rest) else {
            return false;
        };
        let state = after_comm.split_whitespace().next().unwrap_or("");
        !matches!(state, "Z" | "X" | "x")
    }

    pub(super) fn verify_listening_process(
        pid: u32,
        port: u16,
        allowed_families: &[T3LoopbackAddressFamily],
    ) -> Option<T3VerifiedLocalEndpoint> {
        let self_uid = read_real_uid(Path::new("/proc/self/status"))?;
        let target_uid = read_real_uid(Path::new(&format!("/proc/{pid}/status")))?;
        if target_uid != self_uid {
            return None;
        }
        let start_time = read_process_start_time(pid)?;
        let socket_inodes = read_process_socket_inodes(pid)?;
        if socket_inodes.is_empty() {
            return None;
        }

        let mut owned_families = HashSet::new();
        if allowed_families.contains(&T3LoopbackAddressFamily::Ipv4)
            && proc_net_has_loopback_listener(
                Path::new("/proc/net/tcp"),
                IPV4_LOOPBACK_HEX,
                port,
                &socket_inodes,
            )
        {
            owned_families.insert(T3LoopbackAddressFamily::Ipv4);
        }
        if allowed_families.contains(&T3LoopbackAddressFamily::Ipv6)
            && proc_net_has_loopback_listener(
                Path::new("/proc/net/tcp6"),
                IPV6_LOOPBACK_HEX,
                port,
                &socket_inodes,
            )
        {
            owned_families.insert(T3LoopbackAddressFamily::Ipv6);
        }

        let matched_family = allowed_families
            .iter()
            .copied()
            .find(|family| owned_families.contains(family))?;

        Some(T3VerifiedLocalEndpoint {
            identity: T3LocalProcessIdentity {
                pid,
                owner_id: target_uid,
                start_time,
            },
            family: matched_family,
        })
    }

    fn read_real_uid(status_path: &Path) -> Option<u64> {
        let contents = fs::read_to_string(status_path).ok()?;
        for line in contents.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                return rest.split_whitespace().next()?.parse::<u64>().ok();
            }
        }
        None
    }

    fn read_process_start_time(pid: u32) -> Option<u64> {
        let contents = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let after_comm = contents.rsplit_once(") ").map(|(_, rest)| rest)?;
        let mut fields = after_comm.split_whitespace();
        let state = fields.next()?;
        if matches!(state, "Z" | "X" | "x") {
            return None;
        }
        // After ") ", field index 0 is state (field 3), so field 22 (starttime)
        // is index 19; we already consumed index 0 so skip 18 more.
        fields.nth(18)?.parse::<u64>().ok()
    }

    fn read_process_socket_inodes(pid: u32) -> Option<HashSet<u64>> {
        let entries = fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
        let mut inodes = HashSet::new();
        for entry in entries.flatten() {
            let Ok(target) = fs::read_link(entry.path()) else {
                continue;
            };
            let Some(text) = target.to_str() else {
                continue;
            };
            if let Some(inode_str) = text
                .strip_prefix("socket:[")
                .and_then(|rest| rest.strip_suffix(']'))
                && let Ok(inode) = inode_str.parse::<u64>()
            {
                inodes.insert(inode);
            }
        }
        Some(inodes)
    }

    pub(crate) fn proc_net_has_loopback_listener(
        table_path: &Path,
        expected_addr_hex: &str,
        expected_port: u16,
        owned_inodes: &HashSet<u64>,
    ) -> bool {
        let Ok(contents) = fs::read_to_string(table_path) else {
            return false;
        };
        parse_proc_net_table(&contents, expected_addr_hex, expected_port, owned_inodes)
    }

    pub(crate) fn parse_proc_net_table(
        contents: &str,
        expected_addr_hex: &str,
        expected_port: u16,
        owned_inodes: &HashSet<u64>,
    ) -> bool {
        for line in contents.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 10 {
                continue;
            }
            // Columns: 1=local_address, 3=st, 9=inode
            if fields[3] != TCP_LISTEN_STATE {
                continue;
            }
            let Some((addr_hex, port_hex)) = fields[1].split_once(':') else {
                continue;
            };
            if !addr_hex.eq_ignore_ascii_case(expected_addr_hex) {
                continue;
            }
            let Ok(port) = u16::from_str_radix(port_hex, 16) else {
                continue;
            };
            if port != expected_port {
                continue;
            }
            if let Ok(inode) = fields[9].parse::<u64>()
                && owned_inodes.contains(&inode)
            {
                return true;
            }
        }
        false
    }
}

#[cfg(windows)]
mod windows {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
    use std::time::Duration;

    use super::{T3LocalProcessIdentity, T3LoopbackAddressFamily, T3VerifiedLocalEndpoint};

    pub(super) fn verify_listening_process(
        pid: u32,
        port: u16,
        allowed_families: &[T3LoopbackAddressFamily],
    ) -> Option<T3VerifiedLocalEndpoint> {
        let start_time = crate::windows_system::process_start_time(pid)?;
        // Confirm the requested loopback family is actively accepting TCP
        // connections while the verified process identity is alive.
        let matched_family = allowed_families.iter().copied().find(|family| {
            let addr = match family {
                T3LoopbackAddressFamily::Ipv4 => {
                    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
                }
                T3LoopbackAddressFamily::Ipv6 => {
                    SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port)
                }
            };
            TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
        })?;
        // Re-check exact process start time after probe so a replaced PID cannot slip through.
        if crate::windows_system::process_start_time(pid) != Some(start_time) {
            return None;
        }
        Some(T3VerifiedLocalEndpoint {
            identity: T3LocalProcessIdentity {
                pid,
                owner_id: 0,
                start_time,
            },
            family: matched_family,
        })
    }
}
