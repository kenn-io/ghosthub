//! T3 Code runtime probing, shell catalog parsing, and WebSocket RPC wire codecs.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use model::t3::{
    T3ModelSelection, T3ProjectSummary, T3ServerSearchHit, T3ThreadSummary, normalize_host_key,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

pub const SUPPORTED_PROTOCOL_VERSION: u32 = 2;
pub const RUNTIME_BEGIN_MARKER: &str = "GHOSTHUB_T3_RUNTIME_BEGIN";
pub const RUNTIME_END_MARKER: &str = "GHOSTHUB_T3_RUNTIME_END";

/// Non-terminal `OrchestrationV2RunStatus` values from T3 Code contracts.
pub const ACTIVE_RUN_STATUSES: [&str; 5] =
    ["preparing", "queued", "starting", "running", "waiting"];

/// Persisted loopback server coordinates written by a running T3 Code server.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct T3RuntimeState {
    pub version: u32,
    pub pid: u32,
    #[serde(default)]
    pub host: Option<String>,
    pub port: u16,
    pub origin: String,
    #[serde(default)]
    pub server_version: Option<String>,
}

/// Response from `GET /.well-known/t3/environment`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct T3EnvironmentDescriptor {
    pub environment_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub server_version: Option<String>,
    #[serde(default)]
    pub orchestration_protocol_version: Option<u32>,
}

impl T3EnvironmentDescriptor {
    /// Matches T3 Code's contract: an omitted protocol version means v1.
    #[must_use]
    pub const fn effective_protocol_version(&self) -> u32 {
        match self.orchestration_protocol_version {
            Some(version) => version,
            None => 1,
        }
    }
}

/// Loopback host on the T3 Code server's machine that an SSH forward targets.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum T3LoopbackHost {
    Ipv4,
    Ipv6,
    Localhost,
}

impl T3LoopbackHost {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ipv4 => "127.0.0.1",
            Self::Ipv6 => "[::1]",
            Self::Localhost => "localhost",
        }
    }
}

/// Outcome of probing a host's `server-runtime.json`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum T3RuntimeParseOutcome {
    Running(T3RuntimeState),
    Unavailable,
    Failure(String),
}

/// Pure shell command builders and output parsers for per-host T3 Code probing
/// and pairing. Ghosthub attaches only and never installs, starts, or stops T3.
pub struct T3RuntimeProbe;

impl T3RuntimeProbe {
    /// Read-only POSIX shell command that reads `server-runtime.json` and
    /// verifies the recorded PID is still alive.
    pub const RUNTIME_STATE_COMMAND: &'static str = r#"t3_home="${T3CODE_HOME:-$HOME/.t3}"
runtime_file="$t3_home/userdata/server-runtime.json"
[ -r "$runtime_file" ] || exit 10
json="$(cat "$runtime_file")"
pid="$(printf '%s' "$json" | sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' | head -n 1)"
[ -n "$pid" ] || exit 11
kill -0 "$pid" 2>/dev/null || exit 12
printf 'GHOSTHUB_T3_RUNTIME_BEGIN\n%s\nGHOSTHUB_T3_RUNTIME_END\n' "$json""#;

    /// Resolves the installed `t3` binary on a POSIX host without requiring it
    /// on `PATH`: first checks T3's versioned runtime directory, then the
    /// running server's `/proc/<pid>/exe` (Linux), then `command -v t3`.
    /// It runs `t3 pair` from `/` because, inside a linked Git worktree,
    /// `t3 pair` looks for the server under that worktree instead of the
    /// T3 Code home, even when `T3CODE_HOME` is set.
    #[must_use]
    pub fn pair_command(runtime: &T3RuntimeState) -> String {
        let safe_version = sanitized_version(runtime.server_version.as_deref()).unwrap_or("");
        let pid_string = if runtime.pid > 0 {
            runtime.pid.to_string()
        } else {
            String::new()
        };
        format!(
            r#"orig_pwd="$(pwd)"
t3_home="${{T3CODE_HOME:-$HOME/.t3}}"
case "$t3_home" in
  /*) ;;
  *) t3_home="$orig_pwd/$t3_home" ;;
esac
t3_bin=""
if [ -n '{safe_version}' ] && [ -x "$t3_home/runtime/versions/{safe_version}/t3" ]; then
  t3_bin="$t3_home/runtime/versions/{safe_version}/t3"
fi
if [ -z "$t3_bin" ] && [ -n '{pid_string}' ] && [ -L "/proc/{pid_string}/exe" ]; then
  proc_exe="$(readlink -f "/proc/{pid_string}/exe" 2>/dev/null || true)"
  case "$proc_exe" in
    */t3) [ -x "$proc_exe" ] && t3_bin="$proc_exe" ;;
  esac
fi
if [ -z "$t3_bin" ]; then
  t3_bin="$(command -v t3 2>/dev/null || true)"
fi
[ -n "$t3_bin" ] || exit 127
case "$t3_bin" in
  /*) ;;
  *) t3_bin="$orig_pwd/$t3_bin" ;;
esac
if [ -n "${{T3CODE_HOME:-}}" ]; then
  export T3CODE_HOME="$t3_home"
fi
cd / && "$t3_bin" pair --ttl 5m --label ghosthub"#
        )
    }

    #[must_use]
    pub fn parse_runtime_state(status: i32, stdout: &str, stderr: &str) -> T3RuntimeParseOutcome {
        if matches!(status, 10..=12) {
            return T3RuntimeParseOutcome::Unavailable;
        }
        if status != 0 {
            let trimmed = stderr.trim();
            return T3RuntimeParseOutcome::Failure(if trimmed.is_empty() {
                format!("exit {status}")
            } else {
                trimmed.to_owned()
            });
        }
        let Some(payload) = extract_marked_payload(stdout) else {
            return T3RuntimeParseOutcome::Unavailable;
        };
        let Ok(state) = serde_json::from_str::<T3RuntimeState>(payload) else {
            return T3RuntimeParseOutcome::Unavailable;
        };
        if !is_valid_runtime_state(&state) {
            return T3RuntimeParseOutcome::Unavailable;
        }
        T3RuntimeParseOutcome::Running(state)
    }

    /// Reads the local machine's T3 Code `server-runtime.json` directly in-process
    /// and verifies PID liveness without spawning a login shell.
    #[must_use]
    pub fn probe_local_runtime_directly<F>(
        t3_home_override: Option<&Path>,
        home_directory: Option<&Path>,
        is_process_alive: F,
    ) -> T3RuntimeParseOutcome
    where
        F: FnOnce(u32) -> bool,
    {
        let t3_home: PathBuf = if let Some(override_dir) =
            t3_home_override.filter(|path| !path.as_os_str().is_empty())
        {
            override_dir.to_path_buf()
        } else if let Some(home) = home_directory {
            home.join(".t3")
        } else {
            return T3RuntimeParseOutcome::Unavailable;
        };
        let runtime_file = t3_home.join("userdata").join("server-runtime.json");
        let Ok(bytes) = fs::read(runtime_file) else {
            return T3RuntimeParseOutcome::Unavailable;
        };
        let Ok(state) = serde_json::from_slice::<T3RuntimeState>(&bytes) else {
            return T3RuntimeParseOutcome::Unavailable;
        };
        if !is_valid_runtime_state(&state) || !is_process_alive(state.pid) {
            return T3RuntimeParseOutcome::Unavailable;
        }
        T3RuntimeParseOutcome::Running(state)
    }

    #[must_use]
    pub fn is_loopback_origin(url: &Url) -> bool {
        if !matches!(url.scheme(), "http" | "https") {
            return false;
        }
        let Some(host) = url.host_str() else {
            return false;
        };
        let lowered = host.to_ascii_lowercase();
        matches!(
            lowered.as_str(),
            "127.0.0.1" | "localhost" | "::1" | "[::1]"
        )
    }

    /// Loopback address the remote T3 Code server advertises in its runtime state.
    #[must_use]
    pub fn forward_target(runtime: &T3RuntimeState) -> T3LoopbackHost {
        let host = Url::parse(&runtime.origin)
            .ok()
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase));
        match host.as_deref() {
            Some("::1" | "[::1]") => T3LoopbackHost::Ipv6,
            Some("localhost") => T3LoopbackHost::Localhost,
            _ => T3LoopbackHost::Ipv4,
        }
    }

    #[must_use]
    pub fn parse_pair_token(output: &str) -> Option<String> {
        for raw_line in output.lines() {
            let line = raw_line.trim();
            let Some((_, rest)) = line.split_once("Token:") else {
                continue;
            };
            let token = rest.trim();
            if !token.is_empty() {
                return Some(token.to_owned());
            }
        }
        None
    }
}

#[must_use]
pub fn sanitized_version(value: Option<&str>) -> Option<&str> {
    let trimmed = value?.trim();
    if trimmed.is_empty() || trimmed.contains("..") {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return None;
    }
    Some(trimmed)
}

fn is_valid_runtime_state(state: &T3RuntimeState) -> bool {
    if state.pid == 0 || state.port == 0 {
        return false;
    }
    Url::parse(&state.origin).is_ok_and(|url| T3RuntimeProbe::is_loopback_origin(&url))
}

fn extract_marked_payload(output: &str) -> Option<&str> {
    let begin_index = output.find(RUNTIME_BEGIN_MARKER)?;
    let after_begin = &output[begin_index + RUNTIME_BEGIN_MARKER.len()..];
    let end_index = after_begin.find(RUNTIME_END_MARKER)?;
    let body = after_begin[..end_index].trim();
    (!body.is_empty()).then_some(body)
}

/// Derives a deterministic RFC 4122 UUIDv5-style identifier scoped by durable
/// host key, verified SSH route identity, and T3 environment ID.
#[must_use]
pub fn host_data_store_identifier(
    host_key: &str,
    route_identity: &str,
    environment_id: &str,
) -> String {
    let host = normalize_host_key(host_key);
    let route = route_identity.trim();
    let env = environment_id.trim();
    let input = format!(
        "ghosthub.t3code.datastore.v2:{}:{host}|{}:{route}|{}:{env}",
        host.len(),
        route.len(),
        env.len()
    );
    let digest = Sha256::digest(input.as_bytes());
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0F) | 0x50;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    format!(
        "{}-{}-{}-{}-{}",
        hex::encode(&bytes[0..4]),
        hex::encode(&bytes[4..6]),
        hex::encode(&bytes[6..8]),
        hex::encode(&bytes[8..10]),
        hex::encode(&bytes[10..16]),
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedShellSnapshot {
    pub threads: Vec<T3ThreadSummary>,
    pub projects: Vec<T3ProjectSummary>,
    pub archived_project_ids: HashSet<String>,
    pub project_names_by_id: HashMap<String, String>,
    pub default_model_selection_by_project_id: HashMap<String, T3ModelSelection>,
    pub fallback_model_selection: Option<T3ModelSelection>,
    pub fallback_runtime_mode: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShellSnapshotWire {
    #[serde(default)]
    projects: Option<Vec<ProjectWire>>,
    threads: Vec<ThreadRecordWire>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelSelectionWire {
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

impl ModelSelectionWire {
    fn resolved(&self) -> Option<T3ModelSelection> {
        let instance = self
            .instance_id
            .as_deref()
            .or(self.provider.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        let model = self
            .model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        Some(T3ModelSelection::new(instance, model))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectWire {
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    workspace_root: Option<String>,
    #[serde(default)]
    default_model_selection: Option<ModelSelectionWire>,
    #[serde(default)]
    archived_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LineageWire {
    #[serde(default)]
    relationship_to_parent: Option<String>,
    #[serde(default)]
    side_chat: Option<bool>,
    #[serde(default)]
    workflow_step: Option<bool>,
}

impl LineageWire {
    fn is_listed(&self) -> bool {
        self.relationship_to_parent.as_deref() != Some("subagent")
            && self.side_chat != Some(true)
            && self.workflow_step != Some(true)
    }
}

#[derive(Deserialize)]
struct PullRequestRefWire {
    #[allow(dead_code)]
    #[serde(default)]
    number: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadRecordWire {
    id: String,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    active_run_id: Option<String>,
    #[serde(default)]
    activity_run_status: Option<String>,
    #[serde(default)]
    pinned_at: Option<String>,
    #[serde(default)]
    pin_order_key: Option<String>,
    #[serde(default)]
    active_order_key: Option<String>,
    #[serde(default)]
    settled_at: Option<String>,
    #[serde(default)]
    snoozed_at: Option<String>,
    #[serde(default)]
    snoozed_until: Option<String>,
    #[serde(default)]
    archived_at: Option<String>,
    #[serde(default)]
    deleted_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    model_selection: Option<ModelSelectionWire>,
    #[serde(default)]
    runtime_mode: Option<String>,
    #[serde(default)]
    lineage: Option<LineageWire>,
    #[serde(default)]
    pending_runtime_request: Option<serde_json::Value>,
    #[serde(default)]
    linked_pull_request: Option<PullRequestRefWire>,
    #[serde(default)]
    branch_pull_request: Option<PullRequestRefWire>,
    #[serde(default)]
    pull_requests: Option<Vec<PullRequestRefWire>>,
}

pub struct T3ShellParser;

impl T3ShellParser {
    /// Parses `GET /api/orchestration/shell` JSON into normalized threads,
    /// projects, and model/runtime defaults matching the macOS client.
    ///
    /// # Errors
    /// Returns a JSON decode error if the payload is malformed.
    #[allow(clippy::too_many_lines)]
    pub fn parse_snapshot(
        data: &[u8],
        environment_id: &str,
        server_origin: &str,
    ) -> Result<ParsedShellSnapshot, serde_json::Error> {
        let snapshot: ShellSnapshotWire = serde_json::from_slice(data)?;
        let raw_projects = snapshot.projects.unwrap_or_default();

        let mut project_names_by_id = HashMap::new();
        for project in &raw_projects {
            if let Some(title) = project
                .title
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                project_names_by_id.insert(project.id.clone(), title.to_owned());
            } else if let Some(root) = project
                .workspace_root
                .as_deref()
                .filter(|value| !value.is_empty())
                && let Some(name) = last_component(root)
            {
                project_names_by_id.insert(project.id.clone(), name.to_owned());
            }
        }

        let eligible: Vec<&ThreadRecordWire> = snapshot
            .threads
            .iter()
            .filter(|thread| {
                thread.deleted_at.is_none()
                    && thread.archived_at.is_none()
                    && thread.lineage.as_ref().is_none_or(LineageWire::is_listed)
            })
            .collect();

        let mut latest_thread_updated_at_by_project_id: HashMap<&str, &str> = HashMap::new();
        let mut latest_model_by_project_id: HashMap<&str, (&str, T3ModelSelection)> =
            HashMap::new();
        let mut fallback_model_selection: Option<(&str, T3ModelSelection)> = None;
        let mut fallback_runtime_mode: Option<(&str, String)> = None;

        for thread in &eligible {
            let stamp = thread.updated_at.as_deref().unwrap_or("");
            if let Some(project_id) = thread.project_id.as_deref() {
                latest_thread_updated_at_by_project_id
                    .entry(project_id)
                    .and_modify(|existing| {
                        if stamp > *existing {
                            *existing = stamp;
                        }
                    })
                    .or_insert(stamp);
                if let Some(selection) = thread
                    .model_selection
                    .as_ref()
                    .and_then(ModelSelectionWire::resolved)
                {
                    latest_model_by_project_id
                        .entry(project_id)
                        .and_modify(|existing| {
                            if stamp >= existing.0 {
                                *existing = (stamp, selection.clone());
                            }
                        })
                        .or_insert((stamp, selection));
                }
            }
            if let Some(selection) = thread
                .model_selection
                .as_ref()
                .and_then(ModelSelectionWire::resolved)
                && fallback_model_selection
                    .as_ref()
                    .is_none_or(|existing| stamp >= existing.0)
            {
                fallback_model_selection = Some((stamp, selection));
            }
            if let Some(mode) = thread
                .runtime_mode
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                && fallback_runtime_mode
                    .as_ref()
                    .is_none_or(|existing| stamp >= existing.0)
            {
                fallback_runtime_mode = Some((stamp, mode.to_owned()));
            }
        }

        let archived_project_ids: HashSet<String> = raw_projects
            .iter()
            .filter(|project| project.archived_at.is_some())
            .map(|project| project.id.clone())
            .collect();

        let mut projects: Vec<T3ProjectSummary> = raw_projects
            .iter()
            .filter(|project| project.archived_at.is_none())
            .filter_map(|project| {
                let root = project
                    .workspace_root
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())?;
                Some(T3ProjectSummary::new(
                    project.id.clone(),
                    project.title.as_deref(),
                    root,
                    project
                        .default_model_selection
                        .as_ref()
                        .and_then(ModelSelectionWire::resolved),
                    project.updated_at.clone(),
                ))
            })
            .collect();

        projects.sort_by(|lhs, rhs| {
            let lhs_stamp = latest_thread_updated_at_by_project_id
                .get(lhs.id.as_str())
                .copied()
                .or(lhs.updated_at.as_deref())
                .unwrap_or("");
            let rhs_stamp = latest_thread_updated_at_by_project_id
                .get(rhs.id.as_str())
                .copied()
                .or(rhs.updated_at.as_deref())
                .unwrap_or("");
            rhs_stamp
                .cmp(lhs_stamp)
                .then_with(|| lhs.title.to_lowercase().cmp(&rhs.title.to_lowercase()))
        });

        let mut default_model_selection_by_project_id = HashMap::new();
        for project in &projects {
            if let Some(configured) = &project.default_model_selection {
                default_model_selection_by_project_id
                    .insert(project.id.clone(), configured.clone());
            } else if let Some((_, from_thread)) =
                latest_model_by_project_id.get(project.id.as_str())
            {
                default_model_selection_by_project_id
                    .insert(project.id.clone(), from_thread.clone());
            }
        }

        let mut pinned: Vec<&ThreadRecordWire> = eligible
            .iter()
            .copied()
            .filter(|thread| thread.settled_at.is_none() && thread.pinned_at.is_some())
            .collect();
        pinned.sort_by(|lhs, rhs| {
            compare_optional_strings_ascending(
                lhs.pin_order_key.as_deref(),
                rhs.pin_order_key.as_deref(),
            )
            .unwrap_or_else(|| {
                rhs.updated_at
                    .as_deref()
                    .unwrap_or("")
                    .cmp(lhs.updated_at.as_deref().unwrap_or(""))
            })
        });

        let mut active: Vec<&ThreadRecordWire> = eligible
            .iter()
            .copied()
            .filter(|thread| thread.settled_at.is_none() && thread.pinned_at.is_none())
            .collect();
        active.sort_by(|lhs, rhs| {
            compare_optional_strings_ascending(
                lhs.active_order_key.as_deref(),
                rhs.active_order_key.as_deref(),
            )
            .unwrap_or_else(|| {
                rhs.updated_at
                    .as_deref()
                    .unwrap_or("")
                    .cmp(lhs.updated_at.as_deref().unwrap_or(""))
            })
        });

        let mut settled: Vec<&ThreadRecordWire> = eligible
            .iter()
            .copied()
            .filter(|thread| thread.settled_at.is_some())
            .collect();
        settled.sort_by(|lhs, rhs| {
            let lhs_imported = lhs.id.starts_with("import:");
            let rhs_imported = rhs.id.starts_with("import:");
            lhs_imported.cmp(&rhs_imported).then_with(|| {
                rhs.updated_at
                    .as_deref()
                    .unwrap_or("")
                    .cmp(lhs.updated_at.as_deref().unwrap_or(""))
            })
        });

        let threads: Vec<T3ThreadSummary> = pinned
            .into_iter()
            .chain(active)
            .chain(settled)
            .map(|thread| {
                let pr_count = thread
                    .pull_requests
                    .as_ref()
                    .map_or(0, Vec::len)
                    .max(usize::from(
                        thread.linked_pull_request.is_some()
                            || thread.branch_pull_request.is_some(),
                    ));
                let is_running = thread.active_run_id.is_some()
                    || thread
                        .activity_run_status
                        .as_deref()
                        .is_some_and(|value| ACTIVE_RUN_STATUSES.contains(&value))
                    || thread
                        .status
                        .as_deref()
                        .is_some_and(|value| ACTIVE_RUN_STATUSES.contains(&value));
                let project_name = thread
                    .project_id
                    .as_deref()
                    .and_then(|id| project_names_by_id.get(id))
                    .map(String::as_str);
                let mut summary = T3ThreadSummary::new(
                    environment_id,
                    thread.id.clone(),
                    thread.title.as_deref(),
                    project_name,
                    server_origin,
                );
                summary.is_pinned = thread.pinned_at.is_some();
                summary.is_settled = thread.settled_at.is_some();
                summary.is_snoozed = thread.snoozed_until.is_some() || thread.snoozed_at.is_some();
                summary.is_running = is_running;
                summary.needs_approval = thread
                    .pending_runtime_request
                    .as_ref()
                    .is_some_and(|value| !value.is_null());
                summary.pull_request_count = pr_count;
                summary.branch.clone_from(&thread.branch);
                summary.updated_at.clone_from(&thread.updated_at);
                summary.is_imported = thread.id.starts_with("import:");
                summary
            })
            .collect();

        Ok(ParsedShellSnapshot {
            threads,
            projects,
            archived_project_ids,
            project_names_by_id,
            default_model_selection_by_project_id,
            fallback_model_selection: fallback_model_selection.map(|(_, selection)| selection),
            fallback_runtime_mode: fallback_runtime_mode.map(|(_, mode)| mode),
        })
    }
}

fn compare_optional_strings_ascending(
    lhs: Option<&str>,
    rhs: Option<&str>,
) -> Option<std::cmp::Ordering> {
    match (lhs, rhs) {
        (Some(l), Some(r)) if l != r => Some(l.cmp(r)),
        (Some(_), None) => Some(std::cmp::Ordering::Less),
        (None, Some(_)) => Some(std::cmp::Ordering::Greater),
        _ => None,
    }
}

fn last_component(path: &str) -> Option<&str> {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|segment| !segment.is_empty())
}

/// Wire helpers for T3 Code's `orchestration.searchThreads` WebSocket RPC.
pub struct T3SearchRpc;

#[derive(Serialize)]
struct SearchRequestEnvelope<'a> {
    _tag: &'static str,
    id: &'a str,
    tag: &'static str,
    payload: SearchPayload<'a>,
    headers: [&'static str; 0],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchPayload<'a> {
    query: &'a str,
    limit: usize,
    titles_only: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchExitEnvelope {
    #[serde(rename = "_tag")]
    tag: String,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    exit: Option<SearchExitOutcome>,
}

#[derive(Deserialize)]
struct SearchExitOutcome {
    #[serde(rename = "_tag")]
    tag: String,
    #[serde(default)]
    value: Option<SearchResultValue>,
}

#[derive(Deserialize)]
struct SearchResultValue {
    #[serde(default)]
    matches: Option<Vec<SearchMatchRecord>>,
    #[serde(default)]
    threads: Option<Vec<SearchThreadStub>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchMatchRecord {
    thread_id: String,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    snippet: Option<String>,
    #[serde(default)]
    message_created_at: Option<String>,
    #[serde(default)]
    quality: Option<f64>,
    #[serde(default)]
    hits: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchThreadStub {
    id: String,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DecodedSearchResponse {
    Success(Vec<T3ServerSearchHit>),
    Failure,
}

impl T3SearchRpc {
    #[must_use]
    pub fn websocket_url(origin: &Url) -> Option<Url> {
        let mut ws = origin.clone();
        match ws.scheme() {
            "http" => ws.set_scheme("ws").ok()?,
            "https" => ws.set_scheme("wss").ok()?,
            _ => return None,
        }
        ws.set_path("/ws");
        ws.set_query(Some(&format!(
            "orchestrationProtocol={SUPPORTED_PROTOCOL_VERSION}"
        )));
        ws.set_fragment(None);
        Some(ws)
    }

    #[must_use]
    pub fn encode_search_request(
        request_id: &str,
        query: &str,
        limit: usize,
        titles_only: bool,
    ) -> String {
        let envelope = SearchRequestEnvelope {
            _tag: "Request",
            id: request_id,
            tag: "orchestration.searchThreads",
            payload: SearchPayload {
                query,
                limit: limit.clamp(1, 50),
                titles_only,
            },
            headers: [],
        };
        serde_json::to_string(&envelope).unwrap_or_default()
    }

    #[must_use]
    pub fn decode_search_response(
        data: &[u8],
        expected_request_id: &str,
        host_id: &str,
        host_key: &str,
        host_name: &str,
        environment_id: &str,
        project_names_by_id: &HashMap<String, String>,
    ) -> Option<DecodedSearchResponse> {
        let envelope: SearchExitEnvelope = serde_json::from_slice(data).ok()?;
        if envelope.tag != "Exit" || envelope.request_id.as_deref() != Some(expected_request_id) {
            return None;
        }
        let Some(exit) = envelope.exit else {
            return Some(DecodedSearchResponse::Failure);
        };
        if exit.tag != "Success" {
            return Some(DecodedSearchResponse::Failure);
        }
        let Some(value) = exit.value else {
            return Some(DecodedSearchResponse::Failure);
        };

        let mut stubs_by_thread_id: HashMap<&str, &SearchThreadStub> = HashMap::new();
        for stub in value.threads.as_deref().unwrap_or(&[]) {
            stubs_by_thread_id.entry(stub.id.as_str()).or_insert(stub);
        }

        let mut seen = HashSet::new();
        let mut hits = Vec::new();
        for matched in value.matches.unwrap_or_default() {
            if !seen.insert(matched.thread_id.clone()) {
                continue;
            }
            let stub = stubs_by_thread_id.get(matched.thread_id.as_str()).copied();
            let project_id = matched
                .project_id
                .as_deref()
                .or_else(|| stub.and_then(|record| record.project_id.as_deref()));
            let cleaned_snippet = matched
                .snippet
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            hits.push(T3ServerSearchHit {
                host_id: host_id.to_owned(),
                host_key: host_key.to_owned(),
                host_name: host_name.to_owned(),
                environment_id: environment_id.to_owned(),
                thread_id: matched.thread_id,
                title: stub.and_then(|record| record.title.clone()),
                project_name: project_id
                    .and_then(|id| project_names_by_id.get(id))
                    .cloned(),
                snippet: cleaned_snippet,
                message_created_at: matched.message_created_at,
                quality: matched.quality.unwrap_or(0.0),
                hits: matched.hits.unwrap_or(0),
            });
        }
        Some(DecodedSearchResponse::Success(hits))
    }
}

/// Wire helpers for T3 Code's `orchestration.dispatchCommand`, `projects.mutate`,
/// and `server.getConfig` WebSocket RPCs.
pub struct T3CommandRpc;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct T3ServerConfigDefaults {
    pub model_selection: Option<T3ModelSelection>,
    pub runtime_mode: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecodedCommandResponse {
    Success,
    Failure(Option<String>),
}

#[derive(Serialize)]
struct SettleRequestEnvelope<'a> {
    _tag: &'static str,
    id: &'a str,
    tag: &'static str,
    payload: SettlePayload<'a>,
    headers: [&'static str; 0],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SettlePayload<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    command_id: &'a str,
    thread_id: &'a str,
}

#[derive(Serialize)]
struct CreateThreadRequestEnvelope<'a> {
    _tag: &'static str,
    id: &'a str,
    tag: &'static str,
    payload: CreateThreadPayload<'a>,
    headers: [&'static str; 0],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelSelectionPayload<'a> {
    instance_id: &'a str,
    model: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateThreadPayload<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    created_by: &'static str,
    creation_source: &'static str,
    command_id: &'a str,
    thread_id: &'a str,
    project_id: &'a str,
    title: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    title_renamed: Option<bool>,
    model_selection: ModelSelectionPayload<'a>,
    runtime_mode: &'a str,
    interaction_mode: &'static str,
    branch: Option<&'static str>,
    worktree_path: Option<&'static str>,
}

#[derive(Serialize)]
struct CreateProjectRequestEnvelope<'a> {
    _tag: &'static str,
    id: &'a str,
    tag: &'static str,
    payload: CreateProjectPayload<'a>,
    headers: [&'static str; 0],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateProjectPayload<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    command_id: &'a str,
    project_id: &'a str,
    title: &'a str,
    workspace_root: &'a str,
}

#[derive(Serialize)]
struct EmptyPayload {}

#[derive(Serialize)]
struct GetServerConfigRequestEnvelope<'a> {
    _tag: &'static str,
    id: &'a str,
    tag: &'static str,
    payload: EmptyPayload,
    headers: [&'static str; 0],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandExitEnvelope {
    #[serde(rename = "_tag")]
    tag: String,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    exit: Option<CommandExitOutcome>,
}

#[derive(Deserialize)]
struct CommandExitOutcome {
    #[serde(rename = "_tag")]
    tag: String,
    #[serde(default)]
    cause: Option<CausePayload>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerConfigExitEnvelope {
    #[serde(rename = "_tag")]
    tag: String,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    exit: Option<ServerConfigExitOutcome>,
}

#[derive(Deserialize)]
struct ServerConfigExitOutcome {
    #[serde(rename = "_tag")]
    tag: String,
    #[serde(default)]
    value: Option<ServerConfigValue>,
    #[serde(default)]
    cause: Option<CausePayload>,
}

#[derive(Deserialize)]
struct ServerConfigValue {
    #[serde(default)]
    settings: Option<ServerConfigSettings>,
    #[serde(default)]
    providers: Option<Vec<ServerConfigProvider>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerConfigSettings {
    #[serde(default)]
    default_model_selection: Option<ModelSelectionWire>,
    #[serde(default)]
    default_runtime_mode: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerConfigProvider {
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    models: Option<Vec<ServerConfigProviderModel>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerConfigProviderModel {
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    is_default: Option<bool>,
}

#[derive(Deserialize)]
struct CausePayload {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    error: Option<MessagePayload>,
    #[serde(default)]
    defect: Option<MessagePayload>,
    #[serde(default)]
    failure: Option<MessagePayload>,
    #[serde(default)]
    reasons: Option<Vec<ReasonPayload>>,
}

#[derive(Deserialize)]
struct ReasonPayload {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    error: Option<MessagePayload>,
    #[serde(default)]
    defect: Option<MessagePayload>,
}

#[derive(Deserialize)]
struct MessagePayload {
    #[serde(default)]
    message: Option<String>,
}

impl T3CommandRpc {
    #[must_use]
    pub fn encode_settle_request(request_id: &str, command_id: &str, thread_id: &str) -> String {
        let envelope = SettleRequestEnvelope {
            _tag: "Request",
            id: request_id,
            tag: "orchestration.dispatchCommand",
            payload: SettlePayload {
                kind: "thread.settle",
                command_id,
                thread_id,
            },
            headers: [],
        };
        serde_json::to_string(&envelope).unwrap_or_default()
    }

    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn encode_create_thread_request(
        request_id: &str,
        command_id: &str,
        thread_id: &str,
        project_id: &str,
        title: &str,
        title_renamed: Option<bool>,
        model_selection: &T3ModelSelection,
        runtime_mode: &str,
    ) -> String {
        let envelope = CreateThreadRequestEnvelope {
            _tag: "Request",
            id: request_id,
            tag: "orchestration.dispatchCommand",
            payload: CreateThreadPayload {
                kind: "thread.create",
                created_by: "user",
                creation_source: "web",
                command_id,
                thread_id,
                project_id,
                title,
                title_renamed,
                model_selection: ModelSelectionPayload {
                    instance_id: &model_selection.instance_id,
                    model: &model_selection.model,
                },
                runtime_mode,
                interaction_mode: "default",
                branch: None,
                worktree_path: None,
            },
            headers: [],
        };
        serde_json::to_string(&envelope).unwrap_or_default()
    }

    #[must_use]
    pub fn encode_create_project_request(
        request_id: &str,
        command_id: &str,
        project_id: &str,
        title: &str,
        workspace_root: &str,
    ) -> String {
        let envelope = CreateProjectRequestEnvelope {
            _tag: "Request",
            id: request_id,
            tag: "projects.mutate",
            payload: CreateProjectPayload {
                kind: "project.create",
                command_id,
                project_id,
                title,
                workspace_root,
            },
            headers: [],
        };
        serde_json::to_string(&envelope).unwrap_or_default()
    }

    #[must_use]
    pub fn encode_get_server_config_request(request_id: &str) -> String {
        let envelope = GetServerConfigRequestEnvelope {
            _tag: "Request",
            id: request_id,
            tag: "server.getConfig",
            payload: EmptyPayload {},
            headers: [],
        };
        serde_json::to_string(&envelope).unwrap_or_default()
    }

    #[must_use]
    pub fn decode_command_response(
        data: &[u8],
        expected_request_id: &str,
    ) -> Option<DecodedCommandResponse> {
        let envelope: CommandExitEnvelope = serde_json::from_slice(data).ok()?;
        if envelope.tag != "Exit" || envelope.request_id.as_deref() != Some(expected_request_id) {
            return None;
        }
        let Some(exit) = envelope.exit else {
            return Some(DecodedCommandResponse::Failure(None));
        };
        if exit.tag == "Success" {
            Some(DecodedCommandResponse::Success)
        } else {
            Some(DecodedCommandResponse::Failure(extract_failure_reason(
                exit.cause.as_ref(),
            )))
        }
    }

    #[must_use]
    pub fn decode_server_config_defaults(
        data: &[u8],
        expected_request_id: &str,
    ) -> Option<Result<T3ServerConfigDefaults, Option<String>>> {
        let envelope: ServerConfigExitEnvelope = serde_json::from_slice(data).ok()?;
        if envelope.tag != "Exit" || envelope.request_id.as_deref() != Some(expected_request_id) {
            return None;
        }
        let Some(exit) = envelope.exit else {
            return Some(Err(None));
        };
        if exit.tag != "Success" {
            return Some(Err(extract_failure_reason(exit.cause.as_ref())));
        }
        let Some(value) = exit.value else {
            return Some(Err(extract_failure_reason(exit.cause.as_ref())));
        };

        let mut model_selection = value
            .settings
            .as_ref()
            .and_then(|settings| settings.default_model_selection.as_ref())
            .and_then(ModelSelectionWire::resolved);

        if model_selection.is_none()
            && let Some(providers) = value.providers
        {
            let mut prioritized: Vec<&ServerConfigProvider> = providers.iter().collect();
            prioritized.sort_by(|lhs, rhs| {
                let score = |provider: &ServerConfigProvider| -> u8 {
                    let enabled = u8::from(provider.enabled == Some(true)) * 2;
                    let ready = u8::from(provider.status.as_deref() == Some("ready"));
                    enabled + ready
                };
                score(rhs).cmp(&score(lhs))
            });
            for provider in prioritized
                .into_iter()
                .filter(|provider| provider.enabled != Some(false))
            {
                let Some(instance_id) = provider
                    .instance_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                else {
                    continue;
                };
                let Some(models) = provider.models.as_deref().filter(|list| !list.is_empty())
                else {
                    continue;
                };
                let chosen = models
                    .iter()
                    .find(|model| model.is_default == Some(true))
                    .or_else(|| models.first());
                if let Some(slug) = chosen
                    .and_then(|model| model.slug.as_deref())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    model_selection = Some(T3ModelSelection::new(instance_id, slug));
                    break;
                }
            }
        }

        let runtime_mode = value
            .settings
            .and_then(|settings| settings.default_runtime_mode)
            .map(|mode| mode.trim().to_owned())
            .filter(|mode| !mode.is_empty());

        Some(Ok(T3ServerConfigDefaults {
            model_selection,
            runtime_mode,
        }))
    }
}

fn extract_failure_reason(cause: Option<&CausePayload>) -> Option<String> {
    let cause = cause?;
    let first_reason = cause.reasons.as_deref().and_then(|list| list.first());
    [
        cause.error.as_ref().and_then(|m| m.message.as_deref()),
        cause.failure.as_ref().and_then(|m| m.message.as_deref()),
        cause.defect.as_ref().and_then(|m| m.message.as_deref()),
        first_reason
            .and_then(|r| r.error.as_ref())
            .and_then(|m| m.message.as_deref()),
        first_reason
            .and_then(|r| r.defect.as_ref())
            .and_then(|m| m.message.as_deref()),
        first_reason.and_then(|r| r.message.as_deref()),
        cause.message.as_deref(),
    ]
    .into_iter()
    .flatten()
    .next()
    .map(str::to_owned)
}

/// Generates a random lowercase RFC 4122 `UUIDv4` string using OS entropy.
#[must_use]
pub fn random_uuid_v4() -> String {
    let mut bytes = [0_u8; 16];
    let _ = getrandom::fill(&mut bytes);
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    format!(
        "{}-{}-{}-{}-{}",
        hex::encode(&bytes[0..4]),
        hex::encode(&bytes[4..6]),
        hex::encode(&bytes[6..8]),
        hex::encode(&bytes[8..10]),
        hex::encode(&bytes[10..16]),
    )
}

/// Formats a `SystemTime` as an ISO-8601 UTC string (`YYYY-MM-DDTHH:MM:SSZ`).
#[must_use]
pub fn format_utc_rfc3339(time: SystemTime) -> String {
    let secs = i64::try_from(
        time.duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_secs(),
    )
    .unwrap_or(0);
    format_unix_secs_rfc3339(secs)
}

#[must_use]
pub fn format_unix_secs_rfc3339(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Parses an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS[.fff]Z`) into Unix seconds.
#[must_use]
pub fn parse_rfc3339_utc_secs(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let without_z = trimmed
        .strip_suffix('Z')
        .or_else(|| trimmed.strip_suffix('z'))?;
    let (date_part, time_part) = without_z.split_once('T')?;
    let mut date_iter = date_part.split('-');
    let year: i64 = date_iter.next()?.parse().ok()?;
    let month: u32 = date_iter.next()?.parse().ok()?;
    let day: u32 = date_iter.next()?.parse().ok()?;
    if date_iter.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let time_base = time_part.split('.').next()?;
    let mut time_iter = time_base.split(':');
    let hour: i64 = time_iter.next()?.parse().ok()?;
    let minute: i64 = time_iter.next()?.parse().ok()?;
    let second: i64 = time_iter.next()?.parse().ok()?;
    if time_iter.next().is_some() || hour >= 24 || minute >= 60 || second >= 60 {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

// Howard Hinnant's civil calendar conversions (public domain).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    let month = u32::try_from(m).unwrap_or(1);
    let day = u32::try_from(d).unwrap_or(1);
    (year, month, day)
}

pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    // Validate calendar round-trip (rejects e.g. Feb 30).
    let (ry, rm, rd) = civil_from_days(days);
    (ry == year && rm == month && rd == day).then_some(days)
}
