use std::sync::{Condvar, Mutex};

use super::{
    CancellationToken, CommandRunner, DiagnosticKind, Duration, RemoteCommandLocale,
    RemoteTmuxError, RemoteTmuxHost, RemoteTmuxSnapshot, SshLease, account_login_shell_command,
    extract_framed_command_output, framed_remote_shell_command, nonempty_diagnostic,
    payload_markers, posix_command, require_absolute, shell_quoted_argument, ssh_arguments,
    tmux_command,
};
use crate::kwt::{
    config_trust_command, normalize_posix_path, parse_command_failure, parse_directory_listing,
    parse_directory_registrations, parse_project_mutation, validate_project_removal,
};
use crate::{CommandOutput, KwtBundle, KwtDirectoryListing, KwtInventory, KwtProject};

#[cfg(test)]
mod tests;

const MUTATION_TIMEOUT: Duration = Duration::from_mins(5);
const PROVISIONING_WAIT_POLL: Duration = Duration::from_millis(20);

#[derive(Default)]
pub(super) struct ProvisioningGate {
    busy: Mutex<bool>,
    wake: Condvar,
}

struct ProvisioningGuard<'a> {
    gate: &'a ProvisioningGate,
}

impl ProvisioningGate {
    fn acquire<'a>(
        &'a self,
        cancellation: &CancellationToken,
    ) -> Result<ProvisioningGuard<'a>, RemoteTmuxError> {
        let mut busy = self
            .busy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if cancellation.is_cancelled() {
                return Err(RemoteTmuxError::new(
                    DiagnosticKind::Transport,
                    "command cancelled",
                ));
            }
            if !*busy {
                *busy = true;
                return Ok(ProvisioningGuard { gate: self });
            }
            let (guard, _) = self
                .wake
                .wait_timeout(busy, PROVISIONING_WAIT_POLL)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            busy = guard;
        }
    }
}

impl Drop for ProvisioningGuard<'_> {
    fn drop(&mut self) {
        *self
            .gate
            .busy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        self.gate.wake.notify_all();
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum CommandKind {
    Inventory,
    Provider,
    Mutation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemoteKwtTarget {
    DarwinAmd64,
    DarwinArm64,
    LinuxAmd64,
    LinuxArm64,
}

impl RemoteKwtTarget {
    fn parse(os: &str, arch: &str) -> Result<Self, RemoteTmuxError> {
        match (os, arch) {
            ("Darwin", "x86_64" | "amd64") => Ok(Self::DarwinAmd64),
            ("Darwin", "arm64" | "aarch64") => Ok(Self::DarwinArm64),
            ("Linux", "x86_64" | "amd64") => Ok(Self::LinuxAmd64),
            ("Linux", "arm64" | "aarch64") => Ok(Self::LinuxArm64),
            _ => Err(RemoteTmuxError::new(
                DiagnosticKind::UnsupportedEnvironment,
                format!("This build does not include KWT for {os}/{arch}"),
            )),
        }
    }

    const fn checksum(self) -> &'static str {
        match self {
            Self::DarwinAmd64 | Self::DarwinArm64 => "/usr/bin/shasum -a 256",
            Self::LinuxAmd64 | Self::LinuxArm64 => "sha256sum",
        }
    }
}

impl<R: CommandRunner + Clone> RemoteTmuxHost<R> {
    /// Read Rex sessions using this host's revision-pinned managed helper.
    ///
    /// # Errors
    /// Returns a helper, SSH, or Rex inventory error.
    pub fn discover_rex(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        cancellation: &CancellationToken,
    ) -> Result<(String, Vec<crate::rex::Session>), RemoteTmuxError> {
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command(
            snapshot.lease(),
            &helper,
            &["rex", "ls", "--json"],
            CommandKind::Inventory,
            cancellation,
        )?;
        let sessions = crate::rex::parse_inventory(&output.stdout)
            .map_err(|e| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, e))?;
        Ok((helper, sessions))
    }

    /// Acquire another KWT-managed master for the already reviewed route.
    ///
    /// # Errors
    /// Returns a route change, authentication, or transport failure.
    pub fn acquire_rex_lease(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        connection: u8,
        cancellation: &CancellationToken,
        prompt: impl FnMut(&crate::SshLeasePrompt) -> Result<String, crate::SshError>,
    ) -> Result<SshLease, RemoteTmuxError> {
        snapshot
            .lease()
            .ensure_live()
            .map_err(|e| RemoteTmuxError::ssh(&e))?;
        let route = self.resolve_route(cancellation)?;
        if route.route_identity() != snapshot.route_identity() {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                "The SSH route changed. Reconnect the host to continue.",
            ));
        }
        crate::KwtSshLeaseClient::with_command(self.controller.clone())
            .with_connection(connection)
            .acquire(&route, cancellation, prompt, |_| {})
            .map_err(|e| RemoteTmuxError::ssh(&e))
    }

    /// Build an SSH Rex session control channel (`kwt rex control --session SESSION_ID`).
    ///
    /// # Errors
    /// Rejects expired leases, invalid session IDs, or non-absolute helpers.
    pub fn rex_control_plan(
        &self,
        lease: &SshLease,
        helper: &str,
        session_id: &str,
    ) -> Result<session::RexPlan, RemoteTmuxError> {
        lease.ensure_live().map_err(|e| RemoteTmuxError::ssh(&e))?;
        require_absolute("remote KWT helper", helper)?;
        if !crate::rex::valid_id(session_id, "session") {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid Rex session address.",
            ));
        }
        let command = super::multiplexer_command(
            &[],
            RemoteCommandLocale::Login,
            None,
            helper,
            ["rex", "control", "--session", session_id],
        );
        // A login banner may end without a newline. The reader expects
        // the control marker to occupy a line by itself.
        let command = format!(
            "printf '\\n%s\\n' 'GHOSTHUB_REX_CONTROL'; exec {}",
            posix_command(&command)
        );
        Ok(session::RexPlan::attach_only(
            self.ssh.program(),
            self.ssh.with_arguments(ssh_arguments(
                lease,
                self.config.target(),
                false,
                &account_login_shell_command(&command),
            )),
        ))
    }

    /// Build an SSH Rex pane attachment scoped to its session
    /// (`kwt rex attach --session SESSION_ID BLOCK_ID`).
    ///
    /// # Errors
    /// Rejects expired leases, invalid session/block IDs, or non-absolute helpers.
    pub fn rex_attach_plan(
        &self,
        lease: &SshLease,
        helper: &str,
        session_id: &str,
        block_id: &str,
        term: &str,
    ) -> Result<session::RexPlan, RemoteTmuxError> {
        lease.ensure_live().map_err(|e| RemoteTmuxError::ssh(&e))?;
        require_absolute("remote KWT helper", helper)?;
        if !crate::rex::valid_id(session_id, "session") || !crate::rex::valid_id(block_id, "block")
        {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid Rex address.",
            ));
        }
        let command = super::multiplexer_command(
            &[],
            RemoteCommandLocale::Login,
            Some(term),
            helper,
            ["rex", "attach", "--session", session_id, block_id],
        );
        let command = posix_command(&command);
        Ok(session::RexPlan::attach_only(
            self.ssh.program(),
            self.ssh.with_arguments(ssh_arguments(
                lease,
                self.config.target(),
                true,
                &account_login_shell_command(&command),
            )),
        ))
    }

    /// Rename one Rex session using `kwt rex rename --json SESSION_ID -- LABEL`.
    ///
    /// # Errors
    /// Rejects invalid IDs, helper/SSH failures, missing sessions, or malformed JSON.
    pub fn rename_rex_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        session_id: &str,
        label: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, RemoteTmuxError> {
        if !crate::rex::valid_id(session_id, "session") {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid Rex session address.",
            ));
        }
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command_accepting(
            snapshot.lease(),
            &helper,
            None,
            &["rex", "rename", "--json", session_id, "--", label],
            CommandKind::Mutation,
            cancellation,
            |output| matches!(output.status, 3 | 127),
        )?;
        crate::rex::parse_rename(output.status, &output.stdout, &output.stderr)
            .map_err(|e| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, e))
    }

    /// Rename one Rex window using `kwt rex rename --json --window WINDOW_ID --session SESSION_ID -- LABEL`.
    ///
    /// # Errors
    /// Rejects invalid IDs, helper/SSH failures, missing windows, or malformed JSON.
    pub fn rename_rex_window(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        session_id: &str,
        window_id: &str,
        label: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, RemoteTmuxError> {
        if !crate::rex::valid_id(session_id, "session")
            || !crate::rex::valid_id(window_id, "window")
        {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid Rex window address.",
            ));
        }
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command_accepting(
            snapshot.lease(),
            &helper,
            None,
            &[
                "rex",
                "rename",
                "--json",
                "--window",
                window_id,
                "--session",
                session_id,
                "--",
                label,
            ],
            CommandKind::Mutation,
            cancellation,
            |output| matches!(output.status, 3 | 127),
        )?;
        crate::rex::parse_rename(output.status, &output.stdout, &output.stderr)
            .map_err(|e| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, e))
    }

    /// Close one Rex window using `kwt rex close --json --session SESSION_ID WINDOW_ID`.
    /// Returns `Ok(true)` when closed, `Ok(false)` when already gone.
    ///
    /// # Errors
    /// Rejects invalid IDs, helper/SSH failures, or non-zero exits other than 3.
    pub fn close_rex_window(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        session_id: &str,
        window_id: &str,
        cancellation: &CancellationToken,
    ) -> Result<bool, RemoteTmuxError> {
        if !crate::rex::valid_id(session_id, "session")
            || !crate::rex::valid_id(window_id, "window")
        {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid Rex window address.",
            ));
        }
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command_accepting(
            snapshot.lease(),
            &helper,
            None,
            &["rex", "close", "--json", "--session", session_id, window_id],
            CommandKind::Mutation,
            cancellation,
            |output| matches!(output.status, 3 | 127),
        )?;
        crate::rex::parse_close_window(output.status, &output.stderr)
            .map_err(|e| RemoteTmuxError::new(DiagnosticKind::Transport, e))
    }

    /// Destroy one Rex session using `kwt rex kill --json SESSION_ID`.
    ///
    /// # Errors
    /// Rejects invalid IDs, helper/SSH failures, or non-zero exits other than 3 and 4.
    pub fn kill_rex_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        session_id: &str,
        cancellation: &CancellationToken,
    ) -> Result<crate::rex::KillOutcome, RemoteTmuxError> {
        if !crate::rex::valid_id(session_id, "session") {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid Rex session address.",
            ));
        }
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command_accepting(
            snapshot.lease(),
            &helper,
            None,
            &["rex", "kill", "--json", session_id],
            CommandKind::Mutation,
            cancellation,
            |output| matches!(output.status, 3 | 4 | 127),
        )?;
        crate::rex::parse_kill_session(output.status, &output.stderr)
            .map_err(|e| RemoteTmuxError::new(DiagnosticKind::Transport, e))
    }

    /// Open a shell in a new Rex session using `kwt rex new [--label LABEL]`.
    ///
    /// # Errors
    /// Returns a helper, SSH, or command error.
    pub fn create_rex_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        label: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<crate::rex::CreatedWindow, RemoteTmuxError> {
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let mut args = vec!["rex", "new"];
        if let Some(label) = label.map(str::trim).filter(|s| !s.is_empty()) {
            args.push("--label");
            args.push(label);
        }
        let output = self.kwt_command_accepting(
            snapshot.lease(),
            &helper,
            None,
            &args,
            CommandKind::Mutation,
            cancellation,
            |output| output.status == 127,
        )?;
        crate::rex::parse_new_window(output.status, &output.stdout, &output.stderr)
            .map_err(|e| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, e))
    }
    /// Provision the pinned helper and read the three KWT inventory surfaces.
    ///
    /// # Errors
    /// Returns a helper, transport, command, or inventory error. Callers keep
    /// these failures scoped to projects, independently of terminal discovery.
    pub fn discover_kwt(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        cancellation: &CancellationToken,
    ) -> Result<KwtInventory, RemoteTmuxError> {
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let projects = self.kwt_command(
            snapshot.lease(),
            &helper,
            &["projects", "--json"],
            CommandKind::Inventory,
            cancellation,
        )?;
        let worktrees = self.kwt_command(
            snapshot.lease(),
            &helper,
            &["list", "--global", "--json"],
            CommandKind::Inventory,
            cancellation,
        )?;
        let directories = self.kwt_command(
            snapshot.lease(),
            &helper,
            &["workspace", "list", "--json"],
            CommandKind::Inventory,
            cancellation,
        )?;
        KwtInventory::parse(&projects.stdout, &worktrees.stdout, &directories.stdout).map_err(
            |error| {
                RemoteTmuxError::new(
                    DiagnosticKind::MalformedOutput,
                    format!("KWT returned invalid inventory: {error}"),
                )
            },
        )
    }

    /// Read or explicitly install hooks in this SSH account using its managed helper.
    ///
    /// # Errors
    /// Returns a helper, SSH, command, or unreadable-status error.
    pub fn agent_hooks(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        action: crate::AgentHookAction,
        cancellation: &CancellationToken,
    ) -> Result<Vec<crate::AgentHookStatus>, RemoteTmuxError> {
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command_accepting(
            snapshot.lease(),
            &helper,
            None,
            action.arguments(),
            if action.mutates() {
                CommandKind::Mutation
            } else {
                CommandKind::Inventory
            },
            cancellation,
            |output| crate::agent_hooks::read(action, output.status, &output.stdout).is_some(),
        )?;
        crate::agent_hooks::read(action, output.status, &output.stdout)
            .unwrap_or_else(|| Err("Could not read agent hook status".to_owned()))
            .map_err(|error| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error))
    }

    /// Save the remote host's tmux sessions and list restorable entries via the
    /// managed KWT helper (`kwt session snapshot --json`).
    ///
    /// # Errors
    /// Returns a helper, SSH, command, or JSON decoding error.
    pub fn discover_saved_tmux_sessions(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        cancellation: &CancellationToken,
    ) -> Result<Vec<crate::SavedTmuxSession>, RemoteTmuxError> {
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command(
            snapshot.lease(),
            &helper,
            &["session", "snapshot", "--json"],
            CommandKind::Provider,
            cancellation,
        )?;
        crate::saved_sessions::parse_saved_sessions(&output.stdout).map_err(|error| {
            RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                format!("KWT returned invalid saved tmux sessions: {error}"),
            )
        })
    }

    /// Restore one or more saved tmux sessions on this SSH host via
    /// `kwt session restore --json [--continue] <ids...>`. Decodes the JSON
    /// report even when kwt exits non-zero because one entry failed.
    ///
    /// # Errors
    /// Returns an error if IDs are invalid, the helper is unavailable, SSH fails,
    /// or stdout is not a valid restore report.
    pub fn restore_saved_tmux_sessions(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        ids: &[String],
        continuing: bool,
        cancellation: &CancellationToken,
    ) -> Result<crate::TmuxRestoreReport, RemoteTmuxError> {
        if ids.is_empty() {
            return Ok(crate::TmuxRestoreReport::default());
        }
        for id in ids {
            crate::saved_sessions::validate_saved_entry_id(id)
                .map_err(|error| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error))?;
        }
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let mut args: Vec<&str> = Vec::with_capacity(ids.len() + 4);
        args.extend_from_slice(&["session", "restore", "--json"]);
        if continuing {
            args.push("--continue");
        }
        args.extend(ids.iter().map(String::as_str));
        let command = posix_command(&tmux_command(
            &self.config,
            &helper,
            RemoteCommandLocale::Login,
            args.iter().copied(),
        ));
        let output = self.run_framed_remote_shell_with_timeout(
            snapshot.lease(),
            &command,
            "GHOSTHUB_KWT_RESTORE_",
            cancellation,
            Duration::from_mins(1),
        )?;
        match crate::saved_sessions::parse_restore_report(&output.stdout) {
            // kwt exits non-zero when a session fails, with each one in the
            // report. A failure that leaves a session out is in stderr only.
            Ok(report) if output.status == 0 || report.covers(ids) => Ok(report),
            Ok(_) => {
                require_kwt_output(&output)?;
                Err(RemoteTmuxError::new(
                    DiagnosticKind::MalformedOutput,
                    "KWT did not report every restored session",
                ))
            }
            Err(parse_error) => {
                if output.status != 0 {
                    require_kwt_output(&output)?;
                }
                Err(RemoteTmuxError::new(
                    DiagnosticKind::MalformedOutput,
                    format!("KWT returned an invalid restore report: {parse_error}"),
                ))
            }
        }
    }

    /// Delete one or more saved tmux sessions on this SSH host without restoring.
    ///
    /// # Errors
    /// Returns a helper, validation, SSH, or command error.
    pub fn dismiss_saved_tmux_sessions(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        ids: &[String],
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        if ids.is_empty() {
            return Ok(());
        }
        for id in ids {
            crate::saved_sessions::validate_saved_entry_id(id)
                .map_err(|error| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error))?;
        }
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let mut args: Vec<&str> = Vec::with_capacity(ids.len() + 2);
        args.extend_from_slice(&["session", "dismiss"]);
        args.extend(ids.iter().map(String::as_str));
        let _output = self.kwt_command(
            snapshot.lease(),
            &helper,
            &args,
            CommandKind::Mutation,
            cancellation,
        )?;
        Ok(())
    }

    /// Tell remote kwt to forget an intentionally killed tmux session.
    ///
    /// # Errors
    /// Returns a validation, helper, SSH, or command error.
    pub fn forget_saved_tmux_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        socket_name: &str,
        identity: &session::SessionIdentity,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        crate::saved_sessions::validate_forget_socket_name(socket_name)
            .map_err(|error| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error))?;
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let server_pid = identity.server_pid().to_string();
        let created = identity.created_at().to_string();
        let _output = self.kwt_command(
            snapshot.lease(),
            &helper,
            &[
                "session",
                "forget",
                "--socket-name",
                socket_name,
                "--session-id",
                identity.session_id(),
                "--server-pid",
                &server_pid,
                "--created",
                &created,
            ],
            CommandKind::Mutation,
            cancellation,
        )?;
        Ok(())
    }

    /// Register one explicit remote repository path through the pinned helper.
    ///
    /// # Errors
    /// Returns an error for an invalid path, unavailable helper, or rejected registration.
    pub fn register_kwt_project(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        path: &str,
        cancellation: &CancellationToken,
    ) -> Result<KwtProject, RemoteTmuxError> {
        require_absolute("remote project path", path)?;
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command(
            snapshot.lease(),
            &helper,
            &["projects", "add", path, "--json"],
            CommandKind::Mutation,
            cancellation,
        )?;
        parse_project_mutation(&output.stdout, "registered")
            .map_err(|error| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error))
    }

    /// List branch candidates in the selected remote repository.
    ///
    /// # Errors
    /// Returns an error for an invalid path, unavailable helper, or failed listing.
    pub fn list_kwt_branches(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        project_path: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<crate::KwtBranchCandidate>, RemoteTmuxError> {
        require_absolute("remote project path", project_path)?;
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command_in_directory(
            snapshot.lease(),
            &helper,
            Some(project_path),
            &["branches", "--json"],
            CommandKind::Inventory,
            cancellation,
        )?;
        crate::kwt::parse_branches(&output.stdout).map_err(|error| {
            RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error.to_string())
        })
    }

    /// List open pull requests using the remote account's GitHub authentication.
    ///
    /// # Errors
    /// Returns an error when the helper, provider, or response is unavailable.
    pub fn list_kwt_pull_requests(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        project_path: &str,
        cancellation: &CancellationToken,
    ) -> Result<Vec<crate::KwtPullRequest>, RemoteTmuxError> {
        require_absolute("remote project path", project_path)?;
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command_in_directory(
            snapshot.lease(),
            &helper,
            Some(project_path),
            &[
                "pr",
                "list",
                "--project",
                project_path,
                "--state",
                "open",
                "--json",
            ],
            CommandKind::Provider,
            cancellation,
        )?;
        crate::kwt::parse_pull_requests(&output.stdout).map_err(|error| {
            RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error.to_string())
        })
    }

    /// Import a PR through KWT without launching its protected session.
    ///
    /// # Errors
    /// Returns an error for changed registration, rejected import, or invalid response.
    pub fn import_kwt_pull_request(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        request: &crate::KwtPullRequestImportRequest,
        cancellation: &CancellationToken,
    ) -> Result<crate::KwtPullRequestImport, RemoteTmuxError> {
        require_absolute("remote project path", request.project_path())?;
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command_in_directory(
            snapshot.lease(),
            &helper,
            Some(request.project_path()),
            &[
                "pr",
                "import",
                request.selector(),
                "--project",
                request.project_path(),
                "--expected-repository",
                request.repository(),
                "--expected-registration",
                request.registration_fingerprint(),
                "--json",
            ],
            CommandKind::Mutation,
            cancellation,
        )?;
        crate::kwt::parse_pull_request_import(&output.stdout)
            .map_err(|error| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error))
    }

    /// Create a worktree through the pinned helper without starting a terminal.
    ///
    /// # Errors
    /// Returns an error for a stale registration, unavailable helper, or rejected branch.
    pub fn create_kwt_worktree(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        request: &crate::KwtWorktreeCreate,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        require_absolute("remote project path", request.project_path())?;
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        self.kwt_command_in_directory(
            snapshot.lease(),
            &helper,
            Some(request.project_path()),
            &request.arguments(),
            CommandKind::Mutation,
            cancellation,
        )?;
        Ok(())
    }

    /// Inspect uncommitted changes before confirming or removing a worktree.
    ///
    /// # Errors
    /// Returns an error for changed identity or incomplete inspection.
    pub fn kwt_worktree_has_changes(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        project: &KwtProject,
        worktree: &crate::KwtWorktree,
        cancellation: &CancellationToken,
    ) -> Result<bool, RemoteTmuxError> {
        let generation = removal_generation(worktree)?;
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command(
            snapshot.lease(),
            &helper,
            &[
                "changes",
                worktree.path(),
                "--expected-repository",
                project.repository(),
                "--expected-generation",
                generation,
                "--json",
            ],
            CommandKind::Inventory,
            cancellation,
        )?;
        let inspection: serde_json::Value =
            serde_json::from_slice(&output.stdout).map_err(|error| {
                RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error.to_string())
            })?;
        let identity = &inspection["worktree"];
        if identity["repository"].as_str() != Some(project.repository())
            || identity["path"].as_str() != Some(worktree.path())
            || identity["generation"].as_str() != Some(generation)
        {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::Transport,
                "The worktree changed. Refresh and review the removal again.",
            ));
        }
        match inspection["changes"]["state"].as_str() {
            Some("clean") => Ok(false),
            Some("modified" | "staged" | "conflicted") => Ok(true),
            _ => Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "KWT could not verify the worktree's changes. Try again.",
            )),
        }
    }

    /// Remove a confirmed worktree only while its exact session is absent.
    ///
    /// # Errors
    /// Returns an error when the generation or endpoint changes, or KWT refuses removal.
    pub fn remove_kwt_worktree(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        project: &KwtProject,
        worktree: &crate::KwtWorktree,
        force: bool,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        let generation = removal_generation(worktree)?;
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let mut args = vec![
            "remove",
            "--if-generation",
            generation,
            "--if-session-name",
            worktree.session_name(),
            "--if-session-absent",
        ];
        if force {
            args.push("--force");
        }
        if let Some(socket) = worktree.tmux_socket_name() {
            args.extend(["--if-session-socket-name", socket]);
        }
        // KWT checks both shared servers as well as the protected endpoint.
        if let Some(directory) = self.config.socket_directory() {
            args.extend(["--if-session-socket-directory", directory]);
        }
        args.push(worktree.path());
        self.kwt_command_in_directory(
            snapshot.lease(),
            &helper,
            Some(project.path()),
            &args,
            CommandKind::Mutation,
            cancellation,
        )?;
        Ok(())
    }

    /// Remove only the exact project registration confirmed by the user.
    ///
    /// # Errors
    /// Returns an error if the registration changed or the command fails.
    pub fn remove_kwt_project(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        expected: &KwtProject,
        cancellation: &CancellationToken,
    ) -> Result<KwtProject, RemoteTmuxError> {
        let fresh = self.discover_kwt(snapshot, cancellation)?;
        if !fresh.projects().iter().any(|item| {
            item.project().repository() == expected.repository()
                && item.project().path() == expected.path()
                && item.project().registration_fingerprint() == expected.registration_fingerprint()
        }) {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "The project registration changed; refresh and try again",
            ));
        }
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command(
            snapshot.lease(),
            &helper,
            &[
                "projects",
                "remove",
                expected.path(),
                "--expected-repository",
                expected.repository(),
                "--expected-registration",
                expected.registration_fingerprint(),
                "--json",
            ],
            CommandKind::Mutation,
            cancellation,
        )?;
        validate_project_removal(&output.stdout, expected)
            .map_err(|error| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error))?;
        Ok(expected.clone())
    }

    /// Build the copyable `kwt config trust` command for this remote SSH host.
    #[must_use]
    pub fn kwt_trust_command(&self, path: &str) -> String {
        let revision = self
            .config
            .kwt_bundles
            .first()
            .map(|(_, bundle)| bundle.revision());
        config_trust_command(revision, path)
    }

    /// List one level of visible child folders on the SSH host without registering them.
    ///
    /// # Errors
    /// Returns an error for invalid paths, unavailable helper, or malformed output.
    pub fn browse_kwt_directory(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        path: &str,
        cancellation: &CancellationToken,
    ) -> Result<KwtDirectoryListing, RemoteTmuxError> {
        require_absolute("remote folder path", path)?;
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let output = self.kwt_command(
            snapshot.lease(),
            &helper,
            &["workspace", "browse", "--", path],
            CommandKind::Inventory,
            cancellation,
        )?;
        parse_directory_listing(&output.stdout)
            .map_err(|error| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error))
    }

    /// Register one explicit remote folder path through `kwt workspace add`.
    ///
    /// # Errors
    /// Returns an error for invalid paths, `$` paths, unavailable helper, or rejected registration.
    pub fn register_kwt_directory(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        path: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        require_absolute("remote folder path", path)?;
        if path.contains('$') {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Folder paths with a dollar sign cannot be registered.",
            ));
        }
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let _ = self.kwt_command(
            snapshot.lease(),
            &helper,
            &["workspace", "add", "--", path],
            CommandKind::Mutation,
            cancellation,
        )?;
        Ok(())
    }

    /// Unregister one freshly revalidated remote directory workspace without deleting files or sessions.
    ///
    /// # Errors
    /// Returns an error when the registration changed or the removal command fails.
    pub fn remove_kwt_directory(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        expected_name: &str,
        expected_path: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        if expected_name.is_empty() || expected_name.contains('\0') {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "The directory registration is invalid.",
            ));
        }
        require_absolute("remote folder path", expected_path)?;
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let listed = self.kwt_command(
            snapshot.lease(),
            &helper,
            &["workspace", "list", "--json"],
            CommandKind::Inventory,
            cancellation,
        )?;
        let records = parse_directory_registrations(&listed.stdout)
            .map_err(|error| RemoteTmuxError::new(DiagnosticKind::MalformedOutput, error))?;
        let target_key = normalize_posix_path(expected_path);
        if !records.iter().any(|record| {
            record.name == expected_name && normalize_posix_path(&record.path) == target_key
        }) {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "The directory registration changed. Choose Remove Directory again.",
            ));
        }
        let _ = self.kwt_command(
            snapshot.lease(),
            &helper,
            &[
                "workspace",
                "remove",
                "--if-path",
                expected_path,
                "--",
                expected_name,
            ],
            CommandKind::Mutation,
            cancellation,
        )?;
        Ok(())
    }

    /// Build one interactive KWT open on the reviewed SSH connection.
    ///
    /// # Errors
    /// Returns an error when the lease or pinned helper is unavailable.
    pub fn kwt_worktree_open_plan(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        open: &crate::KwtWorktreeOpen,
        term: &str,
        cancellation: &CancellationToken,
    ) -> Result<session::RepairOrOpenPlan, RemoteTmuxError> {
        self.kwt_open_plan(
            snapshot,
            open.path(),
            open.session_name(),
            &[
                "--expected-repository",
                open.repository(),
                "--expected-registration",
                open.registration_fingerprint(),
                "--expected-generation",
                open.generation(),
                "--expected-session",
                open.session_name(),
            ],
            term,
            cancellation,
        )
    }

    /// Open one exact registered directory on the reviewed SSH connection.
    ///
    /// # Errors
    /// Returns an error when the lease or pinned helper is unavailable.
    pub fn kwt_directory_workspace_open_plan(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        open: &crate::KwtDirectoryWorkspaceOpen,
        term: &str,
        cancellation: &CancellationToken,
    ) -> Result<session::RepairOrOpenPlan, RemoteTmuxError> {
        self.kwt_open_plan(
            snapshot,
            open.path(),
            open.session_name(),
            &["--expected-session", open.session_name()],
            term,
            cancellation,
        )
    }

    #[allow(clippy::too_many_arguments)] // Keep the captured endpoint and expected identity explicit.
    fn kwt_open_plan(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        path: &str,
        session_name: &str,
        expected: &[&str],
        term: &str,
        cancellation: &CancellationToken,
    ) -> Result<session::RepairOrOpenPlan, RemoteTmuxError> {
        let args: Vec<_> = ["open", path]
            .into_iter()
            .chain(expected.iter().copied())
            .collect();
        self.kwt_client_plan(snapshot, session_name, &args, term, cancellation)
    }

    /// Build KWT's inert attachment for one exact imported workspace.
    ///
    /// # Errors
    /// Returns an error for missing authority, an invalid socket, or an unavailable helper.
    pub fn kwt_protected_attach_plan(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        open: &crate::KwtProtectedWorktreeOpen,
        term: &str,
        cancellation: &CancellationToken,
    ) -> Result<session::RepairOrOpenPlan, RemoteTmuxError> {
        crate::local::require_kwt_socket_name(open.tmux_socket_name())
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        require_absolute("protected workspace path", open.path())?;
        require_absolute("protected project path", open.project_path())?;
        if [
            open.repository(),
            open.registration_fingerprint(),
            open.generation(),
        ]
        .contains(&"")
        {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Missing protected worktree details.",
            ));
        }
        self.kwt_client_plan(
            snapshot,
            open.session_name(),
            &[
                "pr",
                "attach",
                open.path(),
                "--project",
                open.project_path(),
                "--expected-repository",
                open.repository(),
                "--expected-registration",
                open.registration_fingerprint(),
                "--expected-generation",
                open.generation(),
                "--expected-session",
                open.session_name(),
                "--expected-socket",
                open.tmux_socket_name(),
            ],
            term,
            cancellation,
        )
    }

    fn kwt_client_plan(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        session_name: &str,
        args: &[&str],
        term: &str,
        cancellation: &CancellationToken,
    ) -> Result<session::RepairOrOpenPlan, RemoteTmuxError> {
        let helper = self.ensure_kwt(snapshot.lease(), cancellation)?;
        let readiness = crate::local::kwt_client_readiness_path()
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        let staging = format!("{readiness}.tmp");
        let mut command = tmux_command(
            &self.config,
            &helper,
            RemoteCommandLocale::Login,
            args.iter().copied(),
        );
        let term_index = command
            .iter()
            .position(|value| value.starts_with("TERM="))
            .expect("the tmux environment includes TERM");
        command[term_index] = format!("TERM={term}");
        command.insert(term_index, "KWT_TMUX_CLIENT_FEATURES=hyperlinks".to_owned());
        let binary = snapshot.tmux_binary().ok_or_else(|| {
            RemoteTmuxError::new(
                DiagnosticKind::ExecutableNotFound,
                "tmux is unavailable on the remote host",
            )
        })?;
        let directory = binary
            .rsplit_once('/')
            .map_or("/", |(directory, _)| directory);
        // KWT execs its ordinary tmux client, preserving this recorded PID.
        let body = format!(
            "umask 077; set -C; printf '%s\\n' \"$$\" > {staging} && mv -f {staging} {readiness} && PATH={directory}:\"$PATH\" exec {command}",
            staging = shell_quoted_argument(&staging),
            readiness = shell_quoted_argument(&readiness),
            directory = shell_quoted_argument(directory),
            command = posix_command(&command),
        );
        Ok(session::RepairOrOpenPlan::worktree(
            self.ssh.program(),
            self.ssh.with_arguments(ssh_arguments(
                snapshot.lease(),
                self.config.target(),
                true,
                &account_login_shell_command(&body),
            )),
            session_name,
            readiness,
        ))
    }

    /// Identify the actual tmux client started by KWT, on one supported server.
    ///
    /// # Errors
    /// Returns an error for a stale lease, invalid receipt, or failed server probe.
    pub fn kwt_client_identity(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        plan: &session::RepairOrOpenPlan,
        server: super::RemoteTmuxServer,
        cancellation: &CancellationToken,
    ) -> Result<Option<session::AttachedTmuxClient>, RemoteTmuxError> {
        self.kwt_client_identity_on_socket(
            snapshot,
            plan,
            match server {
                super::RemoteTmuxServer::Default => None,
                super::RemoteTmuxServer::Kwt => Some("kwt"),
            },
            cancellation,
        )
    }

    /// Identify the protected client on its exact server while KWT creates its session.
    ///
    /// # Errors
    /// Returns an error for invalid authority or a failed probe.
    pub fn kwt_protected_client_identity(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        plan: &session::RepairOrOpenPlan,
        socket: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<session::AttachedTmuxClient>, RemoteTmuxError> {
        self.kwt_client_identity_on_socket(snapshot, plan, Some(socket), cancellation)
    }

    fn kwt_client_identity_on_socket(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        plan: &session::RepairOrOpenPlan,
        socket: Option<&str>,
        cancellation: &CancellationToken,
    ) -> Result<Option<session::AttachedTmuxClient>, RemoteTmuxError> {
        crate::local::require_kwt_client_readiness_path(plan.readiness_path())
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        let receipt = self.run_framed_remote_shell(
            snapshot.lease(),
            &format!(
                "if test -s {path}; then cat {path}; fi",
                path = shell_quoted_argument(plan.readiness_path()),
            ),
            "GHOSTHUB_KWT_CLIENT_",
            cancellation,
        )?;
        require_kwt_output(&receipt)?;
        if receipt.stdout.is_empty() {
            return Ok(None);
        }
        let pid = crate::local::parse_kwt_client_pid(&receipt.stdout)
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
        let args = ["list-clients", "-F", crate::local::CLIENT_READINESS_FORMAT];
        let command = self.kwt_tmux_probe(snapshot, socket, &args)?;
        let output = self.run_framed_remote_shell(
            snapshot.lease(),
            &command,
            "GHOSTHUB_KWT_CLIENT_",
            cancellation,
        )?;
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        // KWT probes an empty server before creating its session. That server
        // can exit while this read-only readiness query is connecting.
        if output.status != 0
            && (super::is_missing_tmux_server(&diagnostic)
                || matches!(
                    diagnostic.trim(),
                    "no current target" | "server exited unexpectedly"
                ))
        {
            return Ok(None);
        }
        require_kwt_output(&output)?;
        crate::local::parse_kwt_client_identity(&output.stdout, pid)
            .map_err(|error| RemoteTmuxError::from_host(&error))
    }

    /// Recheck the named server after KWT has attached its client.
    ///
    /// # Errors
    /// Returns an error for invalid authority or a missing or malformed session.
    pub fn capture_protected_kwt_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        socket: &str,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<session::DiscoveredSession, RemoteTmuxError> {
        self.find_protected_kwt_session(snapshot, socket, name, cancellation)?
            .ok_or_else(|| {
                RemoteTmuxError::new(
                    DiagnosticKind::Transport,
                    "Protected worktree session unavailable.",
                )
            })
    }

    /// Read the exact protected endpoint, including an idle checkout's absent session.
    ///
    /// # Errors
    /// Returns an error for an invalid socket, stale lease, or failed inventory probe.
    pub fn find_protected_kwt_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        socket: &str,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<session::DiscoveredSession>, RemoteTmuxError> {
        let command = self.kwt_tmux_probe(
            snapshot,
            Some(socket),
            &["list-sessions", "-F", super::INVENTORY_FORMAT],
        )?;
        let output = self.run_framed_remote_shell(
            snapshot.lease(),
            &command,
            "GHOSTHUB_KWT_SESSION_",
            cancellation,
        )?;
        if output.status != 0
            && super::is_missing_tmux_server(&String::from_utf8_lossy(&output.stderr))
        {
            return Ok(None);
        }
        require_kwt_output(&output)?;
        Ok(super::parse_inventory_payload(&output.stdout)?
            .into_iter()
            .find(|session| session.name() == name))
    }

    /// Kill the confirmed session identity on its exact protected socket.
    ///
    /// # Errors
    /// Returns an error for an invalid socket, stale lease, or changed session identity.
    pub fn kill_protected_kwt_session(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        socket: &str,
        session: &session::DiscoveredSession,
        cancellation: &CancellationToken,
    ) -> Result<(), RemoteTmuxError> {
        self.kill_tmux_session(snapshot, Some(socket), session, cancellation)
    }

    pub(super) fn kwt_tmux_probe(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        socket: Option<&str>,
        args: &[&str],
    ) -> Result<String, RemoteTmuxError> {
        let binary = snapshot.tmux_binary().ok_or_else(|| {
            RemoteTmuxError::new(
                DiagnosticKind::ExecutableNotFound,
                "tmux is unavailable on the remote host",
            )
        })?;
        let mut command = tmux_command(&self.config, binary, RemoteCommandLocale::StableOutput, []);
        if let Some(socket) = socket {
            crate::local::require_kwt_socket_name(socket)
                .map_err(|error| RemoteTmuxError::from_host(&error))?;
            // KWT's named servers use the account's standard socket directory.
            command.retain(|arg| !arg.starts_with("TMUX_TMPDIR="));
            command.extend(["-L".to_owned(), socket.to_owned()]);
        }
        command.extend(args.iter().map(|arg| (*arg).to_owned()));
        Ok(posix_command(&command))
    }

    pub fn remove_kwt_client_readiness(
        &self,
        snapshot: &RemoteTmuxSnapshot,
        plan: &session::RepairOrOpenPlan,
    ) {
        if crate::local::require_kwt_client_readiness_path(plan.readiness_path()).is_err() {
            return;
        }
        let _cleanup = self.run_remote_shell_with_timeout(
            snapshot.lease(),
            &format!(
                "rm -f -- {} {}",
                shell_quoted_argument(plan.readiness_path()),
                shell_quoted_argument(&format!("{}.tmp", plan.readiness_path())),
            ),
            &CancellationToken::new(),
            Duration::from_secs(2),
        );
    }

    fn ensure_kwt(
        &self,
        lease: &SshLease,
        cancellation: &CancellationToken,
    ) -> Result<String, RemoteTmuxError> {
        let _guard = self.kwt_provisioning.acquire(cancellation)?;
        let probe = self.run_framed_remote_shell(
            lease,
            "uname -s && uname -m && printf '%s\\n' \"$HOME\"",
            "GHOSTHUB_KWT_TARGET_",
            cancellation,
        )?;
        require_kwt_output(&probe)?;
        let text = std::str::from_utf8(&probe.stdout).map_err(|_| {
            RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid remote KWT platform response",
            )
        })?;
        let lines: Vec<_> = text.lines().collect();
        let [os, arch, home] = lines.as_slice() else {
            return Err(RemoteTmuxError::new(
                DiagnosticKind::MalformedOutput,
                "Invalid remote KWT platform response",
            ));
        };
        require_absolute("remote HOME", home)?;
        let target = RemoteKwtTarget::parse(os, arch)?;
        let bundle = self
            .config
            .kwt_bundles
            .iter()
            .find(|(candidate, _)| *candidate == target)
            .map(|(_, bundle)| bundle)
            .ok_or_else(|| {
                RemoteTmuxError::new(
                    DiagnosticKind::ExecutableNotFound,
                    "This build does not contain the pinned remote KWT helper",
                )
            })?;
        let directory = format!("{home}/.ghosthub/helpers/kwt/{}", bundle.revision());
        let path = format!("{directory}/kwt");
        let ready = self.run_framed_remote_shell(
            lease,
            &helper_matches(&path, target, bundle),
            "GHOSTHUB_KWT_READY_",
            cancellation,
        )?;
        if ready.status == 0 {
            return Ok(path);
        }

        let (nonce, _) = payload_markers("incoming-")?;
        let incoming = format!("{directory}/{nonce}");
        let install = format!(
            "umask 077; mkdir -p {directory} || exit $?; ghosthub_incoming={incoming}; \
             trap 'rm -f -- \"$ghosthub_incoming\"' HUP INT TERM; \
             cat > \"$ghosthub_incoming\" || exit $?; \
             chmod 0755 \"$ghosthub_incoming\" || exit $?; {verify}",
            directory = shell_quoted_argument(&directory),
            incoming = shell_quoted_argument(&incoming),
            verify = helper_matches(&incoming, target, bundle),
        );
        let result = self
            .upload_kwt(lease, &install, bundle.bytes(), cancellation)
            .and_then(|output| require_kwt_output(&output))
            .and_then(|()| {
                self.run_framed_remote_shell(
                    lease,
                    &activate_helper_command(&incoming, &path, target, bundle),
                    "GHOSTHUB_KWT_ACTIVATE_",
                    cancellation,
                )
                .and_then(|output| require_kwt_output(&output))
            });
        if result.is_err() {
            // Cleanup uses a fresh token because the transfer may have been cancelled.
            let _cleanup = self.run_framed_remote_shell(
                lease,
                &format!("rm -f -- {}", shell_quoted_argument(&incoming)),
                "GHOSTHUB_KWT_CLEANUP_",
                &CancellationToken::new(),
            );
        }
        result?;
        let ready = self.run_framed_remote_shell(
            lease,
            &helper_matches(&path, target, bundle),
            "GHOSTHUB_KWT_READY_",
            cancellation,
        )?;
        require_kwt_output(&ready)?;
        Ok(path)
    }

    fn upload_kwt(
        &self,
        lease: &SshLease,
        command: &str,
        bytes: &[u8],
        cancellation: &CancellationToken,
    ) -> Result<CommandOutput, RemoteTmuxError> {
        lease
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        let (begin, end) = payload_markers("GHOSTHUB_KWT_INSTALL_")?;
        let command = framed_remote_shell_command(command, &begin, &end);
        let output = self
            .runner
            .run_with_input(
                self.ssh.program(),
                &self.ssh.with_arguments(ssh_arguments(
                    lease,
                    self.config.target(),
                    false,
                    &account_login_shell_command(&command),
                )),
                bytes,
                cancellation,
                Duration::from_mins(2),
            )
            .map_err(|error| RemoteTmuxError::command_execution(&error))?;
        lease
            .ensure_live()
            .map_err(|error| RemoteTmuxError::ssh(&error))?;
        extract_framed_command_output(output, &begin, &end)
    }

    fn kwt_command(
        &self,
        lease: &SshLease,
        helper: &str,
        args: &[&str],
        kind: CommandKind,
        cancellation: &CancellationToken,
    ) -> Result<CommandOutput, RemoteTmuxError> {
        self.kwt_command_in_directory(lease, helper, None, args, kind, cancellation)
    }

    fn kwt_command_in_directory(
        &self,
        lease: &SshLease,
        helper: &str,
        directory: Option<&str>,
        args: &[&str],
        kind: CommandKind,
        cancellation: &CancellationToken,
    ) -> Result<CommandOutput, RemoteTmuxError> {
        self.kwt_command_accepting(lease, helper, directory, args, kind, cancellation, |_| {
            false
        })
    }

    /// Runs a kwt command that may report a usable result with a non-zero
    /// exit, which `accepted` recognizes. Other non-zero exits are failures.
    #[allow(clippy::too_many_arguments)]
    fn kwt_command_accepting(
        &self,
        lease: &SshLease,
        helper: &str,
        directory: Option<&str>,
        args: &[&str],
        kind: CommandKind,
        cancellation: &CancellationToken,
        accepted: impl Fn(&CommandOutput) -> bool,
    ) -> Result<CommandOutput, RemoteTmuxError> {
        let command = posix_command(&tmux_command(
            &self.config,
            helper,
            RemoteCommandLocale::Login,
            args.iter().copied(),
        ));
        let command = directory.map_or_else(
            || command.clone(),
            |path| format!("cd {} && {command}", shell_quoted_argument(path)),
        );
        let timeout = if kind == CommandKind::Inventory {
            super::COMMAND_TIMEOUT
        } else {
            MUTATION_TIMEOUT
        };
        let mut delays = [1, 4, 15].into_iter();
        loop {
            let output = self.run_framed_remote_shell_with_timeout(
                lease,
                &command,
                "GHOSTHUB_KWT_COMMAND_",
                cancellation,
                timeout,
            )?;
            if output.status == 0 || accepted(&output) {
                return Ok(output);
            }
            let failure = parse_command_failure(&output.stdout)
                .or_else(|| parse_command_failure(&output.stderr));
            if kind != CommandKind::Mutation
                && failure.is_some_and(|failure| failure.retryable())
                && let Some(delay) = delays.next()
                && !cancellation.wait_cancelled(Duration::from_secs(delay))
            {
                continue;
            }
            require_kwt_output(&output)?;
        }
    }
}

fn activate_helper_command(
    incoming: &str,
    path: &str,
    target: RemoteKwtTarget,
    bundle: &KwtBundle,
) -> String {
    format!(
        "if {ready}; then rm -f -- {incoming}; else mv -f -- {incoming} {path}; fi",
        ready = helper_matches(path, target, bundle),
        incoming = shell_quoted_argument(incoming),
        path = shell_quoted_argument(path),
    )
}

fn helper_matches(path: &str, target: RemoteKwtTarget, bundle: &KwtBundle) -> String {
    format!(
        "[ -x {path} ] && \
        ghosthub_digest=$({checksum} {path}) && \
        [ \"${{ghosthub_digest%% *}}\" = {digest} ] && \
        ghosthub_version=$({path} version) && \
        [ \"$(printf '%s\\n' \"$ghosthub_version\" | sed -n '1p')\" = {version} ]",
        path = shell_quoted_argument(path),
        checksum = target.checksum(),
        digest = shell_quoted_argument(bundle.sha256()),
        version = shell_quoted_argument(&format!("kwt version {}", bundle.revision()))
    )
}

fn require_kwt_output(output: &CommandOutput) -> Result<(), RemoteTmuxError> {
    if output.status == 0 {
        return Ok(());
    }
    let kind = if parse_command_failure(&output.stdout)
        .or_else(|| parse_command_failure(&output.stderr))
        .is_some_and(|failure| failure.code() == "inventory_timeout")
    {
        DiagnosticKind::Timeout
    } else {
        DiagnosticKind::Transport
    };
    let message = crate::kwt_command_failure_message(&output.stdout)
        .or_else(|| crate::kwt_command_failure_message(&output.stderr))
        .unwrap_or_else(|| nonempty_diagnostic(&output.stderr, "Remote KWT command failed"));
    Err(RemoteTmuxError::new(kind, message))
}

fn removal_generation(worktree: &crate::KwtWorktree) -> Result<&str, RemoteTmuxError> {
    let supported = match worktree.tmux_attach_mode() {
        crate::KwtTmuxAttachMode::Direct => {
            matches!(worktree.tmux_socket_name(), None | Some("kwt"))
        }
        crate::KwtTmuxAttachMode::Protected => worktree.tmux_socket_name().is_some(),
    };
    if worktree.is_main() || !supported {
        return Err(RemoteTmuxError::new(
            DiagnosticKind::UnsupportedEnvironment,
            "This worktree cannot be removed through SSH.",
        ));
    }
    if let Some(socket) = worktree.tmux_socket_name() {
        crate::local::require_kwt_socket_name(socket)
            .map_err(|error| RemoteTmuxError::from_host(&error))?;
    }
    worktree.generation().ok_or_else(|| {
        RemoteTmuxError::new(
            DiagnosticKind::Transport,
            "Refresh KWT inventory before removing this worktree.",
        )
    })
}
