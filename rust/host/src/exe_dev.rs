//! exe.dev VM discovery over KWT-leased OpenSSH connections.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::{
    CancellationToken, CommandPrefix, CommandRunner, KwtSshExecutable, KwtSshLeaseClient,
    KwtSshResolver, RemoteTmuxError, SshError, SshExecutable, SshLeaseEvent, SshLeasePrompt,
    SshRouteOptions, SshTarget,
};

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);

/// One VM returned by `ssh <exe-destination> ls --json`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct ExeVmRecord {
    pub vm_name: String,
    #[serde(rename = "ssh_dest")]
    pub ssh_destination: String,
    pub status: String,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default, rename = "region_display")]
    pub region_display_name: Option<String>,
    #[serde(default)]
    pub https_url: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

impl ExeVmRecord {
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.status.eq_ignore_ascii_case("running")
    }
}

#[derive(Deserialize)]
struct ExeVmListResponse {
    vms: Vec<ExeVmRecord>,
}

/// Parse an OpenSSH destination string (`host`, `user@host`, `host:port`,
/// `user@host:port`, or `[ipv6]:port`) into a validated [`SshTarget`].
///
/// # Errors
/// Returns an error for empty, whitespace-containing, or malformed targets.
pub fn parse_ssh_destination(raw: &str) -> Result<SshTarget, SshError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err(SshError::malformed("Enter a valid exe.dev SSH destination"));
    }
    let (user, host_port) = match trimmed.rsplit_once('@') {
        Some((user, rest)) => {
            if user.is_empty() {
                return Err(SshError::malformed("Enter a valid exe.dev SSH destination"));
            }
            (Some(user.to_owned()), rest)
        }
        None => (None, trimmed),
    };
    let (hostname, port) = if let Some(rest) = host_port.strip_prefix('[') {
        let Some((ipv6, suffix)) = rest.split_once(']') else {
            return Err(SshError::malformed("Enter a valid exe.dev SSH destination"));
        };
        let port = if let Some(port_str) = suffix.strip_prefix(':') {
            Some(parse_port(port_str)?)
        } else if suffix.is_empty() {
            None
        } else {
            return Err(SshError::malformed("Enter a valid exe.dev SSH destination"));
        };
        (ipv6.to_owned(), port)
    } else if let Some((host, port_str)) = host_port.split_once(':')
        && !port_str.contains(':')
    {
        (host.to_owned(), Some(parse_port(port_str)?))
    } else {
        (host_port.to_owned(), None)
    };
    SshTarget::new(hostname, user, port)
}

fn parse_port(raw: &str) -> Result<u16, SshError> {
    let port: u16 = raw
        .parse()
        .map_err(|_| SshError::malformed("SSH port must be a number from 1 to 65535"))?;
    if port == 0 {
        return Err(SshError::malformed("SSH port must be greater than zero"));
    }
    Ok(port)
}

/// Parse the JSON payload returned by `ssh <destination> ls --json`.
///
/// # Errors
/// Returns a user-facing error if the response is not valid JSON or lacks the
/// expected `vms` array or required VM fields.
pub fn parse_exe_vm_list(stdout: &[u8]) -> Result<Vec<ExeVmRecord>, String> {
    let text = std::str::from_utf8(stdout)
        .map_err(|_| "exe.dev returned a non-UTF-8 VM inventory response.".to_owned())?;
    let trimmed = text.trim();
    let json_slice = if trimmed.starts_with('{') {
        trimmed
    } else if let Some(start) = trimmed.find('{') {
        &trimmed[start..]
    } else {
        return Err("exe.dev returned an unsupported VM inventory response.".to_owned());
    };
    let response: ExeVmListResponse = serde_json::from_str(json_slice)
        .map_err(|_| "exe.dev returned an unsupported VM inventory response.".to_owned())?;
    for vm in &response.vms {
        if vm.vm_name.trim().is_empty() || vm.ssh_destination.trim().is_empty() {
            return Err("exe.dev returned a VM record missing name or SSH destination.".to_owned());
        }
    }
    Ok(response.vms)
}

fn list_command_arguments(lease_arguments: &[String], destination: &str) -> Vec<OsString> {
    let mut args: Vec<OsString> = lease_arguments.iter().map(OsString::from).collect();
    args.extend([
        OsString::from("-T"),
        OsString::from("--"),
        OsString::from(destination),
        OsString::from("ls"),
        OsString::from("--json"),
    ]);
    args
}

/// Query an exe.dev account's VMs through the pinned KWT SSH controller and
/// system OpenSSH client.
///
/// Compression is explicitly disabled on the control connection, matching the
/// macOS app and avoiding failures on SSH clients built without zlib support.
///
/// # Errors
/// Returns a classified error for invalid destination, route/lease failure,
/// non-zero exit, or malformed JSON output.
#[allow(clippy::too_many_arguments)]
pub fn discover_exe_vms(
    destination: &str,
    controller: &KwtSshExecutable,
    ssh: &SshExecutable,
    kwt_home: &Path,
    runner: &Arc<dyn CommandRunner>,
    cancellation: &CancellationToken,
    prompt: impl FnMut(&SshLeasePrompt) -> Result<String, SshError>,
    status: impl FnMut(&SshLeaseEvent),
) -> Result<Vec<ExeVmRecord>, RemoteTmuxError> {
    let target =
        parse_ssh_destination(destination).map_err(|error| RemoteTmuxError::ssh(&error))?;
    let controller_prefix =
        CommandPrefix::native(controller.as_os_str()).with_env("KWT_HOME", kwt_home);
    let route = KwtSshResolver::with_command(controller_prefix.clone(), Arc::clone(runner))
        .resolve_with_options(
            &target,
            SshRouteOptions::new(Some(false), None),
            cancellation,
        )
        .map_err(|error| RemoteTmuxError::ssh(&error))?;
    let lease = KwtSshLeaseClient::with_command(controller_prefix)
        .acquire(&route, cancellation, prompt, status)
        .map_err(|error| RemoteTmuxError::ssh(&error))?;
    lease
        .ensure_live()
        .map_err(|error| RemoteTmuxError::ssh(&error))?;

    let args = list_command_arguments(lease.result().arguments(), target.hostname());
    let output = runner
        .run(ssh.as_os_str(), &args, cancellation, DISCOVERY_TIMEOUT)
        .map_err(|error| RemoteTmuxError::transport(error.to_string()))?;
    if output.status != 0 {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        let message = if detail.is_empty() {
            format!("Could not query exe.dev through {destination}.")
        } else {
            format!("Could not query exe.dev through {destination}: {detail}")
        };
        return Err(RemoteTmuxError::transport(message));
    }
    parse_exe_vm_list(&output.stdout)
        .map_err(|detail| RemoteTmuxError::new(model::DiagnosticKind::MalformedOutput, detail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_destinations_with_optional_user_port_and_ipv6() {
        let plain = parse_ssh_destination("exe.dev").unwrap();
        assert_eq!(plain.hostname(), "exe.dev");
        assert_eq!(plain.user(), None);
        assert_eq!(plain.port(), None);

        let full = parse_ssh_destination("dev@vm-1.exe.xyz:2222").unwrap();
        assert_eq!(full.hostname(), "vm-1.exe.xyz");
        assert_eq!(full.user(), Some("dev"));
        assert_eq!(full.port(), Some(2222));

        let ipv6 = parse_ssh_destination("root@[2001:db8::1]:2200").unwrap();
        assert_eq!(ipv6.hostname(), "2001:db8::1");
        assert_eq!(ipv6.user(), Some("root"));
        assert_eq!(ipv6.port(), Some(2200));

        assert!(parse_ssh_destination("").is_err());
        assert!(parse_ssh_destination("bad host").is_err());
        assert!(parse_ssh_destination("exe.dev:0").is_err());
        assert!(parse_ssh_destination("@exe.dev").is_err());
    }

    #[test]
    fn parses_exe_vm_list_json_and_rejects_malformed_records() {
        let payload = br#"{"vms":[
            {"vm_name":"api-box","ssh_dest":"api-box.exe.xyz","status":"Running","region":"iad","region_display":"Virginia","tags":["prod","api"]},
            {"vm_name":"idle-box","ssh_dest":"idle-box.exe.xyz","status":"stopped","tags":[]}
        ]}"#;
        let vms = parse_exe_vm_list(payload).unwrap();
        assert_eq!(vms.len(), 2);
        assert_eq!(vms[0].vm_name, "api-box");
        assert_eq!(vms[0].ssh_destination, "api-box.exe.xyz");
        assert!(vms[0].is_running());
        assert_eq!(vms[0].tags, ["prod", "api"]);
        assert!(!vms[1].is_running());

        assert!(parse_exe_vm_list(b"not json").is_err());
        assert!(
            parse_exe_vm_list(br#"{"vms":[{"vm_name":"","ssh_dest":"a","status":"running"}]}"#)
                .is_err()
        );
    }

    #[test]
    fn builds_direct_argv_without_shell_wrapping() {
        let args = list_command_arguments(
            &[
                "-F".into(),
                "/tmp/cfg".into(),
                "-S".into(),
                "/tmp/sock".into(),
            ],
            "exe.dev",
        );
        let strings: Vec<String> = args
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            strings,
            [
                "-F",
                "/tmp/cfg",
                "-S",
                "/tmp/sock",
                "-T",
                "--",
                "exe.dev",
                "ls",
                "--json"
            ]
        );
    }
}
