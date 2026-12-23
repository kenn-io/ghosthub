use serde::Deserialize;
use session::{HerdrLifecycleAction, HerdrSessionRecord, HerdrSessionState};

pub(crate) const PATH_MARKER: &str = "GHOSTHUB_HERDR_PATH";

pub(crate) const RESOLVE_SCRIPT: &str = concat!(
    "unset HERDR_ENV HERDR_SESSION HERDR_SOCKET_PATH HERDR_CLIENT_SOCKET_PATH ",
    "HERDR_PANE_ID HERDR_TAB_ID HERDR_WORKSPACE_ID HERDR_BIN_PATH ",
    "HERDR_ACTIVE_WORKSPACE_ID HERDR_ACTIVE_TAB_ID HERDR_ACTIVE_PANE_ID ",
    "HERDR_ACTIVE_PANE_CWD HC_SESSION HC_SOCKET HC_TERMINAL_ID HC_TERMINAL_SOCKET; ",
    "ghosthub_herdr_path=$(command -v herdr) || exit 127; ",
    "[ -n \"$ghosthub_herdr_path\" ] || exit 127; ",
    "case \"$ghosthub_herdr_path\" in /*) ;; *) exit 127 ;; esac; ",
    "[ -x \"$ghosthub_herdr_path\" ] || exit 127; ",
    "printf '%s\\n%s\\n' 'GHOSTHUB_HERDR_PATH' \"$ghosthub_herdr_path\"; ",
    "ghosthub_herdr_version=$(\"$ghosthub_herdr_path\" --version 2>/dev/null) || ghosthub_herdr_version=; ",
    "printf '%s\\n%s\\n' 'GHOSTHUB_HERDR_VERSION' \"$ghosthub_herdr_version\""
);

const VERSION_MARKER: &str = "GHOSTHUB_HERDR_VERSION";

pub(crate) const CONTROL_VARIABLES: [&str; 16] = [
    "HERDR_ENV",
    "HERDR_SESSION",
    "HERDR_SOCKET_PATH",
    "HERDR_CLIENT_SOCKET_PATH",
    "HERDR_PANE_ID",
    "HERDR_TAB_ID",
    "HERDR_WORKSPACE_ID",
    "HERDR_BIN_PATH",
    "HERDR_ACTIVE_WORKSPACE_ID",
    "HERDR_ACTIVE_TAB_ID",
    "HERDR_ACTIVE_PANE_ID",
    "HERDR_ACTIVE_PANE_CWD",
    "HC_SESSION",
    "HC_SOCKET",
    "HC_TERMINAL_ID",
    "HC_TERMINAL_SOCKET",
];

pub(crate) enum ExecutableProbe {
    Available { path: String, pane_split: bool },
    Unavailable,
}

/// Whether `herdr --version` output names Herdr 0.8.0 or newer, the first
/// release with `herdr pane split`.
fn supports_pane_split(version_output: &str) -> bool {
    let mut fields = version_output.split_whitespace();
    let (Some("herdr"), Some(version), None) = (fields.next(), fields.next(), fields.next()) else {
        return false;
    };
    let mut components = version.split('.');
    let mut number = || {
        components.next().and_then(|component| {
            let digits = component
                .find(|character: char| !character.is_ascii_digit())
                .map_or(component, |end| &component[..end]);
            digits.parse::<u32>().ok()
        })
    };
    match (number(), number(), number()) {
        (Some(major), Some(minor), Some(patch)) => (major, minor, patch) >= (0, 8, 0),
        _ => false,
    }
}

pub(crate) fn parse_executable(status: i32, stdout: &[u8]) -> Result<ExecutableProbe, String> {
    if status == 127 {
        return Ok(ExecutableProbe::Unavailable);
    }
    if status != 0 {
        return Err(format!(
            "Herdr executable probe exited with status {status}"
        ));
    }
    let stdout = std::str::from_utf8(stdout)
        .map_err(|_| "Herdr executable probe output is not UTF-8".to_owned())?;
    let mut lines = stdout.lines();
    let mut resolved = None;
    let mut version = None;
    while let Some(line) = lines.next() {
        if line == PATH_MARKER {
            resolved = lines.next();
        } else if line == VERSION_MARKER {
            version = lines.next();
        }
    }
    let Some(path) = resolved.map(str::trim).filter(|path| path.starts_with('/')) else {
        return Ok(ExecutableProbe::Unavailable);
    };
    Ok(ExecutableProbe::Available {
        path: path.to_owned(),
        pane_split: version.is_some_and(supports_pane_split),
    })
}

pub(crate) fn parse_inventory(bytes: &[u8]) -> Result<Vec<HerdrSessionRecord>, String> {
    let envelope: SessionEnvelope = serde_json::from_slice(bytes)
        .map_err(|_| "Herdr returned malformed session inventory JSON".to_owned())?;
    Ok(envelope
        .sessions
        .into_iter()
        .map(Session::into_record)
        .collect())
}

pub(crate) fn parse_lifecycle(
    action: HerdrLifecycleAction,
    bytes: &[u8],
) -> Result<HerdrSessionRecord, String> {
    let envelope: LifecycleEnvelope = serde_json::from_slice(bytes)
        .map_err(|_| "Herdr returned malformed lifecycle JSON".to_owned())?;
    if let Some(error) = envelope.error {
        return Err(error.message);
    }
    let completed = match action {
        HerdrLifecycleAction::Stop => envelope.stopped,
        HerdrLifecycleAction::Delete => envelope.deleted,
    };
    if completed != Some(true) {
        return Err(format!(
            "Herdr did not confirm that session {} completed",
            action.command()
        ));
    }
    envelope
        .session
        .map(Session::into_record)
        .ok_or_else(|| "Herdr lifecycle response omitted the session record".to_owned())
}

pub(crate) fn lifecycle_error(bytes: &[u8], stderr: &[u8]) -> String {
    serde_json::from_slice::<LifecycleEnvelope>(bytes)
        .ok()
        .and_then(|envelope| envelope.error)
        .map(|error| error.message)
        .filter(|message| !message.trim().is_empty())
        .unwrap_or_else(|| {
            let message = String::from_utf8_lossy(stderr).trim().to_owned();
            if message.is_empty() {
                "Herdr lifecycle command failed".to_owned()
            } else {
                message
            }
        })
}

#[derive(Deserialize)]
struct SessionEnvelope {
    sessions: Vec<Session>,
}

#[derive(Deserialize)]
struct LifecycleEnvelope {
    session: Option<Session>,
    stopped: Option<bool>,
    deleted: Option<bool>,
    error: Option<LifecycleCommandError>,
}

#[derive(Deserialize)]
struct LifecycleCommandError {
    message: String,
}

#[derive(Deserialize)]
struct Session {
    name: String,
    #[serde(rename = "default")]
    is_default: bool,
    running: bool,
    #[serde(rename = "session_dir")]
    directory: String,
    #[serde(rename = "socket_path")]
    socket: String,
}

impl Session {
    fn into_record(self) -> HerdrSessionRecord {
        HerdrSessionRecord::new(
            self.name,
            self.is_default,
            if self.running {
                HerdrSessionState::Running
            } else {
                HerdrSessionState::Stopped
            },
            self.directory,
            self.socket,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_probe_uses_the_last_marker_and_requires_an_absolute_path() {
        assert!(matches!(
            parse_executable(0, b"banner\nGHOSTHUB_HERDR_PATH\n/usr/local/bin/herdr\n"),
            Ok(ExecutableProbe::Available { path, pane_split: false }) if path == "/usr/local/bin/herdr"
        ));
        assert!(matches!(
            parse_executable(0, b"GHOSTHUB_HERDR_PATH\nrelative/herdr\n"),
            Ok(ExecutableProbe::Unavailable)
        ));
        assert!(matches!(
            parse_executable(127, b""),
            Ok(ExecutableProbe::Unavailable)
        ));
    }

    #[test]
    fn executable_probe_enables_pane_splits_from_herdr_0_8_0() {
        let probe = |version: &str| {
            let stdout =
                format!("GHOSTHUB_HERDR_PATH\n/usr/bin/herdr\nGHOSTHUB_HERDR_VERSION\n{version}\n");
            match parse_executable(0, stdout.as_bytes()) {
                Ok(ExecutableProbe::Available { pane_split, .. }) => pane_split,
                _ => panic!("Herdr must stay available for version {version:?}"),
            }
        };
        for supported in [
            "herdr 0.8.0",
            "herdr 0.8.1-beta",
            "herdr 0.10.0",
            "herdr 1.0.0",
        ] {
            assert!(probe(supported), "{supported}");
        }
        for unsupported in ["herdr 0.7.9", "herdr 0.8", "", "herdr", "something 0.9.0"] {
            assert!(!probe(unsupported), "{unsupported}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn resolve_script_reports_the_installed_herdr_version() {
        use std::os::unix::fs::PermissionsExt;

        let directory = std::env::temp_dir().join(format!(
            "ghosthub-herdr-probe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time")
                .as_nanos()
        ));
        std::fs::create_dir(&directory).expect("create probe fixture");
        let herdr = directory.join("herdr");
        let probe = |version: &str| {
            std::fs::write(
                &herdr,
                format!("#!/bin/sh\n[ \"$1\" = --version ] && echo '{version}'\n"),
            )
            .expect("write probe fixture");
            let mut permissions = std::fs::metadata(&herdr)
                .expect("probe fixture metadata")
                .permissions();
            permissions.set_mode(0o700);
            std::fs::set_permissions(&herdr, permissions).expect("make probe fixture executable");
            let output = std::process::Command::new("/bin/sh")
                .args(["-c", RESOLVE_SCRIPT])
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", directory.display()))
                .output()
                .expect("run Herdr probe");
            match parse_executable(output.status.code().expect("exit code"), &output.stdout) {
                Ok(ExecutableProbe::Available { path, pane_split }) => {
                    assert_eq!(path, herdr.display().to_string());
                    pane_split
                }
                _ => panic!("Herdr must resolve for version {version:?}"),
            }
        };
        let current = probe("herdr 0.8.0");
        let older = probe("herdr 0.7.9");
        std::fs::remove_dir_all(&directory).expect("remove probe fixture");
        assert!(current);
        assert!(!older);
    }

    #[test]
    fn inventory_preserves_running_stopped_and_location_fields() {
        let sessions = parse_inventory(
            br#"{"sessions":[
                {"name":"default","default":true,"running":true,"session_dir":"/tmp/default","socket_path":"/tmp/default/herdr.sock"},
                {"name":"review","default":false,"running":false,"session_dir":"/tmp/review","socket_path":"/tmp/review/herdr.sock","future":"ignored"}
            ]}"#,
        )
        .expect("valid Herdr inventory");

        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].state(), HerdrSessionState::Running);
        assert!(sessions[0].is_default());
        assert_eq!(sessions[1].state(), HerdrSessionState::Stopped);
        assert_eq!(sessions[1].session_directory(), "/tmp/review");
        assert_eq!(sessions[1].socket_path(), "/tmp/review/herdr.sock");
    }

    #[test]
    fn lifecycle_requires_the_action_confirmation_and_record() {
        let stopped = parse_lifecycle(
            HerdrLifecycleAction::Stop,
            br#"{"session":{"name":"review","default":false,"running":false,"session_dir":"/tmp/review","socket_path":"/tmp/review/herdr.sock"},"stopped":true}"#,
        )
        .expect("confirmed stop");

        assert_eq!(stopped.name(), "review");
        assert_eq!(stopped.state(), HerdrSessionState::Stopped);
        assert!(parse_lifecycle(HerdrLifecycleAction::Delete, br#"{"deleted":false}"#).is_err());
    }
}
