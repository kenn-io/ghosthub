use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, de};

#[derive(Clone, Eq, PartialEq)]
pub struct KwtBundle {
    revision: String,
    sha256: String,
    bytes: Arc<[u8]>,
}

impl KwtBundle {
    /// Construct an exact revision-pinned KWT helper bundle.
    ///
    /// # Errors
    ///
    /// Returns an error when metadata is malformed or the payload is empty.
    pub fn new(
        revision: impl Into<String>,
        sha256: impl Into<String>,
        bytes: impl Into<Arc<[u8]>>,
    ) -> Result<Self, String> {
        let revision = revision.into();
        let sha256 = sha256.into();
        let bytes = bytes.into();
        if revision.len() != 40
            || !revision
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err("KWT revision must be a lowercase 40-character Git revision".to_owned());
        }
        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err("KWT digest must be a lowercase SHA-256 value".to_owned());
        }
        if bytes.is_empty() {
            return Err("KWT helper bundle is empty".to_owned());
        }
        Ok(Self {
            revision,
            sha256,
            bytes,
        })
    }

    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    #[must_use]
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl fmt::Debug for KwtBundle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("KwtBundle")
            .field("revision", &self.revision)
            .field("sha256", &self.sha256)
            .field("bytes", &format_args!("<{} bytes>", self.bytes.len()))
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KwtProjectPathIssue {
    Missing,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KwtConfigTrust {
    Trusted,
    Untrusted,
    Unsafe,
}

impl KwtConfigTrust {
    #[must_use]
    pub const fn is_ignored(self) -> bool {
        !matches!(self, Self::Trusted)
    }
}

fn deserialize_optional_path_issue<'de, D>(
    deserializer: D,
) -> Result<Option<KwtProjectPathIssue>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    Ok(match value.as_deref() {
        Some("missing") => Some(KwtProjectPathIssue::Missing),
        Some("unavailable") => Some(KwtProjectPathIssue::Unavailable),
        _ => None,
    })
}

fn deserialize_optional_config_trust<'de, D>(
    deserializer: D,
) -> Result<Option<KwtConfigTrust>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    Ok(match value.as_deref() {
        Some("trusted") => Some(KwtConfigTrust::Trusted),
        Some("untrusted") => Some(KwtConfigTrust::Untrusted),
        Some("unsafe") => Some(KwtConfigTrust::Unsafe),
        _ => None,
    })
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KwtProject {
    repository: String,
    name: String,
    path: String,
    last_touched: Option<String>,
    #[serde(deserialize_with = "deserialize_nonempty_string")]
    registration_fingerprint: String,
    #[serde(default, deserialize_with = "deserialize_optional_path_issue")]
    path_issue: Option<KwtProjectPathIssue>,
    #[serde(default, deserialize_with = "deserialize_optional_config_trust")]
    config_trust: Option<KwtConfigTrust>,
}

fn deserialize_nonempty_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    if value.is_empty() {
        return Err(de::Error::custom(
            "KWT registration_fingerprint must not be empty",
        ));
    }
    Ok(value)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct KwtProjectMutation {
    status: String,
    project: KwtProject,
}

#[derive(Debug, Deserialize)]
struct KwtCommandErrorEnvelope {
    error: KwtCommandError,
}

#[derive(Debug, Deserialize)]
struct KwtCommandError {
    code: String,
    message: String,
    retryable: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct KwtCommandFailure {
    code: String,
    message: String,
    retryable: bool,
}

impl KwtCommandFailure {
    pub(crate) fn code(&self) -> &str {
        &self.code
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub(crate) const fn retryable(&self) -> bool {
        self.retryable
    }
}

impl KwtProject {
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
    #[must_use]
    pub fn last_touched(&self) -> Option<&str> {
        self.last_touched.as_deref()
    }
    #[must_use]
    pub fn registration_fingerprint(&self) -> &str {
        &self.registration_fingerprint
    }
    #[must_use]
    pub const fn path_issue(&self) -> Option<KwtProjectPathIssue> {
        self.path_issue
    }
    #[must_use]
    pub const fn config_trust(&self) -> Option<KwtConfigTrust> {
        self.config_trust
    }
}

pub(crate) fn parse_project_mutation(
    output: &[u8],
    expected_status: &str,
) -> Result<KwtProject, String> {
    let response: KwtProjectMutation =
        serde_json::from_slice(output).map_err(|error| error.to_string())?;
    if response.status != expected_status {
        return Err(format!(
            "expected KWT project status {expected_status:?}, received {:?}",
            response.status
        ));
    }
    Ok(response.project)
}

pub(crate) fn parse_command_failure(output: &[u8]) -> Option<KwtCommandFailure> {
    let response: KwtCommandErrorEnvelope = serde_json::from_slice(output).ok()?;
    Some(KwtCommandFailure {
        code: response.error.code,
        message: response.error.message,
        retryable: response.error.retryable,
    })
}

// Removal receipts identify the deleted registration; they have no live fingerprint.
pub(crate) fn validate_project_removal(output: &[u8], expected: &KwtProject) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Receipt {
        status: String,
        project: RemovedProject,
    }
    #[derive(Deserialize)]
    struct RemovedProject {
        repository: String,
        path: String,
    }
    let receipt: Receipt = serde_json::from_slice(output).map_err(|error| error.to_string())?;
    if receipt.status != "unregistered"
        || receipt.project.repository != expected.repository
        || receipt.project.path != expected.path
    {
        return Err("KWT did not confirm removal of the expected project".to_owned());
    }
    Ok(())
}

/// Decode a machine-readable KWT command failure for presentation by an
/// owning workflow layer.
#[must_use]
pub fn kwt_command_failure_message(output: &[u8]) -> Option<String> {
    let failure = parse_command_failure(output)?;
    Some(format!("{} ({})", failure.message(), failure.code()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KwtPullRequestState {
    Open,
    Closed,
    Merged,
    Draft,
}

impl KwtPullRequestState {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("open") {
            Some(Self::Open)
        } else if value.eq_ignore_ascii_case("closed") {
            Some(Self::Closed)
        } else if value.eq_ignore_ascii_case("merged") {
            Some(Self::Merged)
        } else if value.eq_ignore_ascii_case("draft") {
            Some(Self::Draft)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KwtChecksStatus {
    Pending,
    Success,
    Failure,
    None,
}

impl KwtChecksStatus {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("pending") {
            Some(Self::Pending)
        } else if value.eq_ignore_ascii_case("success") {
            Some(Self::Success)
        } else if value.eq_ignore_ascii_case("failure") {
            Some(Self::Failure)
        } else if value.eq_ignore_ascii_case("none") {
            Some(Self::None)
        } else {
            None
        }
    }
}

/// Optional worktree metadata reported by KWT or observed from PR workflows.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct KwtWorktreeMetadata {
    pub is_hidden: bool,
    pub diff_added: Option<u64>,
    pub diff_removed: Option<u64>,
    pub sync_ahead: Option<u64>,
    pub sync_behind: Option<u64>,
    pub linked_pull_request_number: Option<u64>,
    pub pull_request_title: Option<String>,
    pub pull_request_state: Option<KwtPullRequestState>,
    pub pull_request_url: Option<String>,
    pub checks_status: Option<KwtChecksStatus>,
}

fn deserialize_optional_pr_state<'de, D>(
    deserializer: D,
) -> Result<Option<KwtPullRequestState>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    Ok(value.as_deref().and_then(KwtPullRequestState::parse))
}

fn deserialize_optional_checks_status<'de, D>(
    deserializer: D,
) -> Result<Option<KwtChecksStatus>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    Ok(value.as_deref().and_then(KwtChecksStatus::parse))
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KwtWorktree {
    path: String,
    branch: String,
    commit_hash: String,
    is_main: bool,
    created_at: Option<String>,
    generation: Option<String>,
    repository: String,
    session_name: String,
    tmux_socket_name: Option<String>,
    tmux_attach_mode: KwtTmuxAttachMode,
    #[serde(default)]
    unreadable: bool,
    #[serde(default)]
    unreadable_reason: Option<String>,
    #[serde(default)]
    is_hidden: bool,
    #[serde(default)]
    diff_added: Option<u64>,
    #[serde(default)]
    diff_removed: Option<u64>,
    #[serde(default)]
    sync_ahead: Option<u64>,
    #[serde(default)]
    sync_behind: Option<u64>,
    #[serde(default)]
    linked_pull_request_number: Option<u64>,
    #[serde(default)]
    pull_request_title: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_pr_state")]
    pull_request_state: Option<KwtPullRequestState>,
    #[serde(default)]
    pull_request_url: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_checks_status")]
    checks_status: Option<KwtChecksStatus>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum KwtTmuxAttachMode {
    Direct,
    Protected,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KwtBranchCandidate {
    name: String,
    source: String,
    is_remote: bool,
    #[serde(default)]
    #[serde(rename = "label")]
    _label: String,
    #[serde(default)]
    #[serde(rename = "is_current")]
    _is_current: bool,
    #[serde(default)]
    #[serde(rename = "last_commit")]
    _last_commit: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KwtPullRequest {
    id: String,
    provider: String,
    repository: KwtPullRequestRepository,
    number: u64,
    url: String,
    title: String,
    author: String,
    source: KwtPullRequestBranch,
    target: KwtPullRequestBranch,
    draft: bool,
    state: String,
    head_sha: String,
    #[serde(default)]
    merged_at: Option<String>,
    imported: bool,
    #[serde(default)]
    workspace: Option<KwtImportedWorkspace>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct KwtPullRequestRepository {
    provider: String,
    identity: String,
    host: String,
    owner: String,
    name: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct KwtPullRequestBranch {
    branch: String,
    repository: KwtPullRequestRepository,
    is_fork: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KwtImportedWorkspace {
    id: String,
    repository: String,
    branch: String,
    path: String,
    #[serde(default)]
    generation: Option<String>,
    state: String,
    session_name: String,
    #[serde(default)]
    tmux_socket_name: Option<String>,
    tmux_attach_mode: KwtTmuxAttachMode,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct KwtPullRequestList {
    pull_requests: Vec<KwtPullRequest>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KwtPullRequestImport {
    status: String,
    pull_request: KwtPullRequest,
    project: KwtPullRequestProject,
    workspace: KwtImportedWorkspace,
    #[serde(default)]
    session_start_error: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KwtPullRequestImportRequest {
    project_path: String,
    repository: String,
    registration_fingerprint: String,
    selector: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct KwtPullRequestProject {
    identity: String,
    name: String,
    path: String,
}

impl KwtPullRequestImportRequest {
    #[must_use]
    pub fn new(
        project_path: impl Into<String>,
        repository: impl Into<String>,
        registration_fingerprint: impl Into<String>,
        selector: impl Into<String>,
    ) -> Self {
        Self {
            project_path: project_path.into(),
            repository: repository.into(),
            registration_fingerprint: registration_fingerprint.into(),
            selector: selector.into(),
        }
    }

    pub(crate) fn project_path(&self) -> &str {
        &self.project_path
    }

    pub(crate) fn repository(&self) -> &str {
        &self.repository
    }

    pub(crate) fn registration_fingerprint(&self) -> &str {
        &self.registration_fingerprint
    }

    pub(crate) fn selector(&self) -> &str {
        &self.selector
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KwtWorktreeCreate {
    project_path: String,
    repository: String,
    registration_fingerprint: String,
    branch: String,
    source: Option<String>,
    creates_branch: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KwtWorktreeOpen {
    path: String,
    repository: String,
    registration_fingerprint: String,
    generation: String,
    session_name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KwtDirectoryWorkspaceOpen {
    path: String,
    session_name: String,
}

impl KwtDirectoryWorkspaceOpen {
    #[must_use]
    pub fn new(path: impl Into<String>, session_name: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            session_name: session_name.into(),
        }
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub fn session_name(&self) -> &str {
        &self.session_name
    }
}

impl KwtWorktreeOpen {
    #[must_use]
    pub fn new(
        path: impl Into<String>,
        repository: impl Into<String>,
        registration_fingerprint: impl Into<String>,
        generation: impl Into<String>,
        session_name: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            repository: repository.into(),
            registration_fingerprint: registration_fingerprint.into(),
            generation: generation.into(),
            session_name: session_name.into(),
        }
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    pub(crate) fn repository(&self) -> &str {
        &self.repository
    }

    pub(crate) fn registration_fingerprint(&self) -> &str {
        &self.registration_fingerprint
    }

    pub(crate) fn generation(&self) -> &str {
        &self.generation
    }

    #[must_use]
    pub fn session_name(&self) -> &str {
        &self.session_name
    }
}

impl KwtWorktreeCreate {
    pub(crate) fn arguments(&self) -> Vec<&str> {
        let mut command = vec!["add"];
        if self.creates_branch() {
            command.push("--branch");
        } else if let Some(source) = self.source().filter(|source| *source != self.branch()) {
            command.extend(["--from", source]);
        }
        command.extend([
            self.branch(),
            "--no-launch",
            "--expected-repository",
            self.repository(),
            "--expected-registration",
            self.registration_fingerprint(),
        ]);
        command
    }

    #[must_use]
    pub fn new(
        project_path: impl Into<String>,
        repository: impl Into<String>,
        registration_fingerprint: impl Into<String>,
        branch: impl Into<String>,
        source: Option<String>,
        creates_branch: bool,
    ) -> Self {
        Self {
            project_path: project_path.into(),
            repository: repository.into(),
            registration_fingerprint: registration_fingerprint.into(),
            branch: branch.into(),
            source,
            creates_branch,
        }
    }

    #[must_use]
    pub fn project_path(&self) -> &str {
        &self.project_path
    }

    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    #[must_use]
    pub fn registration_fingerprint(&self) -> &str {
        &self.registration_fingerprint
    }

    #[must_use]
    pub fn branch(&self) -> &str {
        &self.branch
    }

    #[must_use]
    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    #[must_use]
    pub const fn creates_branch(&self) -> bool {
        self.creates_branch
    }
}

impl KwtBranchCandidate {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    #[must_use]
    pub const fn is_remote(&self) -> bool {
        self.is_remote
    }
}

pub(crate) fn parse_branches(output: &[u8]) -> Result<Vec<KwtBranchCandidate>, serde_json::Error> {
    serde_json::from_slice(output)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KwtProtectedWorktreeOpen {
    path: String,
    project_path: String,
    repository: String,
    registration_fingerprint: String,
    generation: String,
    session_name: String,
    tmux_socket_name: String,
}

impl KwtProtectedWorktreeOpen {
    #[must_use]
    pub fn new(
        path: impl Into<String>,
        project_path: impl Into<String>,
        repository: impl Into<String>,
        registration_fingerprint: impl Into<String>,
        generation: impl Into<String>,
        session_name: impl Into<String>,
        tmux_socket_name: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            project_path: project_path.into(),
            repository: repository.into(),
            registration_fingerprint: registration_fingerprint.into(),
            generation: generation.into(),
            session_name: session_name.into(),
            tmux_socket_name: tmux_socket_name.into(),
        }
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }
    pub(crate) fn repository(&self) -> &str {
        &self.repository
    }
    pub(crate) fn project_path(&self) -> &str {
        &self.project_path
    }
    pub(crate) fn registration_fingerprint(&self) -> &str {
        &self.registration_fingerprint
    }
    pub(crate) fn generation(&self) -> &str {
        &self.generation
    }
    #[must_use]
    pub fn session_name(&self) -> &str {
        &self.session_name
    }
    #[must_use]
    pub fn tmux_socket_name(&self) -> &str {
        &self.tmux_socket_name
    }
}

pub(crate) fn parse_pull_requests(output: &[u8]) -> Result<Vec<KwtPullRequest>, serde_json::Error> {
    serde_json::from_slice::<KwtPullRequestList>(output).map(|response| response.pull_requests)
}

pub(crate) fn parse_pull_request_import(output: &[u8]) -> Result<KwtPullRequestImport, String> {
    let response: KwtPullRequestImport =
        serde_json::from_slice(output).map_err(|error| error.to_string())?;
    if !matches!(response.status.as_str(), "created" | "already_imported") {
        return Err(format!(
            "unexpected KWT pull-request import status {:?}",
            response.status
        ));
    }
    if response
        .workspace
        .tmux_socket_name
        .as_deref()
        .is_none_or(str::is_empty)
    {
        return Err("KWT pull-request import omitted its protected tmux socket".to_owned());
    }
    if response.workspace.tmux_attach_mode != KwtTmuxAttachMode::Protected {
        return Err("KWT pull-request import did not require protected attachment".to_owned());
    }
    Ok(response)
}

impl KwtPullRequest {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
    #[must_use]
    pub const fn number(&self) -> u64 {
        self.number
    }
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }
    #[must_use]
    pub fn author(&self) -> &str {
        &self.author
    }
    #[must_use]
    pub fn source_branch(&self) -> &str {
        &self.source.branch
    }
    #[must_use]
    pub const fn draft(&self) -> bool {
        self.draft
    }
    #[must_use]
    pub fn state(&self) -> &str {
        &self.state
    }
    #[must_use]
    pub fn pr_state(&self) -> Option<KwtPullRequestState> {
        if self.draft {
            Some(KwtPullRequestState::Draft)
        } else {
            KwtPullRequestState::parse(&self.state)
        }
    }
    #[must_use]
    pub const fn imported(&self) -> bool {
        self.imported
    }
    #[must_use]
    pub const fn workspace(&self) -> Option<&KwtImportedWorkspace> {
        self.workspace.as_ref()
    }
}

impl KwtImportedWorkspace {
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }
    #[must_use]
    pub fn branch(&self) -> &str {
        &self.branch
    }
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
    #[must_use]
    pub fn generation(&self) -> Option<&str> {
        self.generation.as_deref()
    }
    #[must_use]
    pub fn session_name(&self) -> &str {
        &self.session_name
    }
    #[must_use]
    pub fn tmux_socket_name(&self) -> Option<&str> {
        self.tmux_socket_name.as_deref()
    }
    #[must_use]
    pub const fn tmux_attach_mode(&self) -> KwtTmuxAttachMode {
        self.tmux_attach_mode
    }
}

impl KwtPullRequestImport {
    #[must_use]
    pub const fn pull_request(&self) -> &KwtPullRequest {
        &self.pull_request
    }
    #[must_use]
    pub fn workspace(&self) -> &KwtImportedWorkspace {
        &self.workspace
    }
    #[must_use]
    pub fn project_identity(&self) -> &str {
        &self.project.identity
    }
    #[must_use]
    pub fn project_path(&self) -> &str {
        &self.project.path
    }
}

impl KwtWorktree {
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
    #[must_use]
    pub fn branch(&self) -> &str {
        &self.branch
    }
    #[must_use]
    pub fn commit_hash(&self) -> &str {
        &self.commit_hash
    }
    #[must_use]
    pub const fn is_main(&self) -> bool {
        self.is_main
    }
    #[must_use]
    pub fn created_at(&self) -> Option<&str> {
        self.created_at.as_deref()
    }
    #[must_use]
    pub fn generation(&self) -> Option<&str> {
        self.generation.as_deref()
    }
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }
    #[must_use]
    pub fn session_name(&self) -> &str {
        &self.session_name
    }
    #[must_use]
    pub fn tmux_socket_name(&self) -> Option<&str> {
        self.tmux_socket_name.as_deref()
    }
    #[must_use]
    pub const fn tmux_attach_mode(&self) -> KwtTmuxAttachMode {
        self.tmux_attach_mode
    }
    #[must_use]
    pub const fn unreadable(&self) -> bool {
        self.unreadable
    }
    #[must_use]
    pub fn unreadable_reason(&self) -> Option<&str> {
        self.unreadable_reason.as_deref()
    }
    #[must_use]
    pub const fn is_hidden(&self) -> bool {
        self.is_hidden
    }
    #[must_use]
    pub const fn diff_added(&self) -> Option<u64> {
        self.diff_added
    }
    #[must_use]
    pub const fn diff_removed(&self) -> Option<u64> {
        self.diff_removed
    }
    #[must_use]
    pub const fn sync_ahead(&self) -> Option<u64> {
        self.sync_ahead
    }
    #[must_use]
    pub const fn sync_behind(&self) -> Option<u64> {
        self.sync_behind
    }
    #[must_use]
    pub const fn linked_pull_request_number(&self) -> Option<u64> {
        self.linked_pull_request_number
    }
    #[must_use]
    pub fn pull_request_title(&self) -> Option<&str> {
        self.pull_request_title.as_deref()
    }
    #[must_use]
    pub const fn pull_request_state(&self) -> Option<KwtPullRequestState> {
        self.pull_request_state
    }
    #[must_use]
    pub fn pull_request_url(&self) -> Option<&str> {
        self.pull_request_url.as_deref()
    }
    #[must_use]
    pub const fn checks_status(&self) -> Option<KwtChecksStatus> {
        self.checks_status
    }
    #[must_use]
    pub fn metadata(&self) -> KwtWorktreeMetadata {
        KwtWorktreeMetadata {
            is_hidden: self.is_hidden,
            diff_added: self.diff_added,
            diff_removed: self.diff_removed,
            sync_ahead: self.sync_ahead,
            sync_behind: self.sync_behind,
            linked_pull_request_number: self.linked_pull_request_number,
            pull_request_title: self.pull_request_title.clone(),
            pull_request_state: self.pull_request_state,
            pull_request_url: self.pull_request_url.clone(),
            checks_status: self.checks_status,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KwtDirectoryEntry {
    name: String,
    path: String,
    #[serde(default)]
    project_path: Option<String>,
}

impl KwtDirectoryEntry {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        path: impl Into<String>,
        project_path: Option<String>,
    ) -> Self {
        Self {
            name: name.into(),
            path: path.into(),
            project_path,
        }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub fn project_path(&self) -> Option<&str> {
        self.project_path.as_deref()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KwtDirectoryListing {
    path: String,
    entries: Vec<KwtDirectoryEntry>,
    #[serde(default)]
    truncated: bool,
}

impl KwtDirectoryListing {
    #[must_use]
    pub fn new(path: impl Into<String>, entries: Vec<KwtDirectoryEntry>, truncated: bool) -> Self {
        Self {
            path: path.into(),
            entries,
            truncated,
        }
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub fn entries(&self) -> &[KwtDirectoryEntry] {
        &self.entries
    }

    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.truncated
    }
}

/// Normalize a host POSIX path lexically without touching the local filesystem.
#[must_use]
pub fn normalize_posix_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            parts.pop();
        } else {
            parts.push(segment);
        }
    }
    format!("/{}", parts.join("/"))
}

/// Report whether `parent` lexically contains `child` as a strict descendant.
#[must_use]
pub fn posix_path_contains(parent: &str, child: &str) -> bool {
    let parent = normalize_posix_path(parent);
    let child = normalize_posix_path(child);
    if parent == child {
        return false;
    }
    if parent == "/" {
        return child.starts_with('/');
    }
    child
        .strip_prefix(&parent)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Validate a single-level folder listing returned by `kwt workspace browse`.
///
/// # Errors
/// Rejects invalid JSON, non-absolute or NUL-containing paths, duplicate or
/// non-child entries, and listings exceeding 1,000 entries.
pub(crate) fn parse_directory_listing(bytes: &[u8]) -> Result<KwtDirectoryListing, String> {
    const MAX_ENTRIES: usize = 1_000;
    let listing: KwtDirectoryListing =
        serde_json::from_slice(bytes).map_err(|_| "The folder list is invalid.".to_owned())?;
    if !listing.path.starts_with('/')
        || listing.path.contains('\0')
        || listing.entries.len() > MAX_ENTRIES
    {
        return Err("The folder list is invalid.".to_owned());
    }
    let parent = normalize_posix_path(&listing.path);
    let mut seen = std::collections::BTreeSet::new();
    for entry in &listing.entries {
        if entry.name.is_empty()
            || entry.name.contains('/')
            || entry.name == "."
            || entry.name == ".."
            || !entry.path.starts_with('/')
            || entry.path.contains('\0')
            || entry
                .project_path
                .as_deref()
                .is_some_and(|p| !p.starts_with('/') || p.contains('\0'))
            || !seen.insert(entry.path.as_str())
        {
            return Err("The folder list is invalid.".to_owned());
        }
        let expected = if parent == "/" {
            format!("/{}", entry.name)
        } else {
            format!("{parent}/{}", entry.name)
        };
        if normalize_posix_path(&entry.path) != normalize_posix_path(&expected) {
            return Err("The folder list is invalid.".to_owned());
        }
    }
    Ok(listing)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub(crate) struct KwtDirectoryRegistrationRecord {
    pub(crate) name: String,
    pub(crate) path: String,
}

pub(crate) fn parse_directory_registrations(
    bytes: &[u8],
) -> Result<Vec<KwtDirectoryRegistrationRecord>, String> {
    serde_json::from_slice(bytes)
        .map_err(|error| format!("KWT returned invalid directory workspace inventory: {error}"))
}

/// Build the copyable `kwt config trust` command for a remote SSH host's pinned helper.
#[must_use]
pub fn config_trust_command(kwt_revision: Option<&str>, path: &str) -> String {
    let quoted_path = crate::remote::shell_quoted_argument(path);
    if let Some(revision) = kwt_revision
        && revision.len() == 40
        && revision.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        format!("~/.ghosthub/helpers/kwt/{revision}/kwt config trust {quoted_path}")
    } else {
        format!("kwt config trust {quoted_path}")
    }
}

/// Build the copyable `kwt config trust` command for a local Linux/WSL host's pinned helper.
#[must_use]
pub fn local_config_trust_command(
    helper_root: Option<&str>,
    bundle: Option<&KwtBundle>,
    path: &str,
) -> String {
    let quoted_path = crate::remote::shell_quoted_argument(path);
    let Some(bundle) = bundle else {
        return format!("kwt config trust {quoted_path}");
    };
    if let Some(root) = helper_root {
        let helper = format!("{root}/kwt/{}/{}/kwt", bundle.revision(), bundle.sha256());
        format!(
            "{} config trust {quoted_path}",
            crate::remote::shell_quoted_argument(&helper)
        )
    } else {
        format!(
            "~/.ghosthub/helpers/kwt/{}/{}/kwt config trust {quoted_path}",
            bundle.revision(),
            bundle.sha256()
        )
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct KwtDirectoryWorkspace {
    name: String,
    path: String,
    session_name: String,
    session_live: bool,
    tmux_socket_name: Option<String>,
    tmux_attach_mode: KwtTmuxAttachMode,
    #[serde(default, deserialize_with = "deserialize_optional_config_trust")]
    config_trust: Option<KwtConfigTrust>,
}

impl KwtDirectoryWorkspace {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
    #[must_use]
    pub fn session_name(&self) -> &str {
        &self.session_name
    }
    #[must_use]
    pub const fn session_live(&self) -> bool {
        self.session_live
    }
    #[must_use]
    pub fn tmux_socket_name(&self) -> Option<&str> {
        self.tmux_socket_name.as_deref()
    }
    #[must_use]
    pub const fn tmux_attach_mode(&self) -> KwtTmuxAttachMode {
        self.tmux_attach_mode
    }
    #[must_use]
    pub const fn config_trust(&self) -> Option<KwtConfigTrust> {
        self.config_trust
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KwtProjectInventory {
    project: KwtProject,
    worktrees: Vec<KwtWorktree>,
}

impl KwtProjectInventory {
    #[must_use]
    pub const fn project(&self) -> &KwtProject {
        &self.project
    }
    #[must_use]
    pub fn worktrees(&self) -> &[KwtWorktree] {
        &self.worktrees
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct KwtInventory {
    projects: Vec<KwtProjectInventory>,
    directory_workspaces: Vec<KwtDirectoryWorkspace>,
}

impl KwtInventory {
    /// Decode the three supported KWT machine-readable inventory surfaces.
    ///
    /// Worktrees are joined to projects by KWT's repository identity. Unknown
    /// repositories remain excluded until a project record makes them usable.
    ///
    /// # Errors
    ///
    /// Returns the first JSON schema or decoding error from any surface.
    pub fn parse(
        projects: &[u8],
        worktrees: &[u8],
        directory_workspaces: &[u8],
    ) -> Result<Self, serde_json::Error> {
        let projects: Vec<KwtProject> = serde_json::from_slice(projects)?;
        let mut worktrees: Vec<KwtWorktree> = serde_json::from_slice(worktrees)?;
        let directory_workspaces = serde_json::from_slice(directory_workspaces)?;
        let projects = projects
            .into_iter()
            .map(|project| {
                let (matching, remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut worktrees)
                    .into_iter()
                    .partition(|worktree| worktree.repository == project.repository);
                worktrees = remaining;
                KwtProjectInventory {
                    project,
                    worktrees: matching,
                }
            })
            .collect();
        Ok(Self {
            projects,
            directory_workspaces,
        })
    }

    #[must_use]
    pub fn projects(&self) -> &[KwtProjectInventory] {
        &self.projects
    }
    #[must_use]
    pub fn directory_workspaces(&self) -> &[KwtDirectoryWorkspace] {
        &self.directory_workspaces
    }
}

#[cfg(test)]
mod tests {
    use super::{
        KwtBundle, KwtConfigTrust, KwtInventory, KwtProjectPathIssue, KwtTmuxAttachMode,
        parse_command_failure, parse_project_mutation, parse_pull_request_import,
        parse_pull_requests,
    };

    #[test]
    fn bundle_rejects_ambiguous_metadata_and_hides_payload_in_debug() {
        assert!(KwtBundle::new("ABC", "00", [1_u8]).is_err());
        let bundle =
            KwtBundle::new("a".repeat(40), "b".repeat(64), [1_u8, 2, 3]).expect("valid bundle");
        let debug = format!("{bundle:?}");
        assert!(debug.contains("<3 bytes>"));
        assert!(!debug.contains("[1, 2, 3]"));
    }

    #[test]
    fn inventory_joins_global_worktrees_without_reordering_projects() {
        let inventory = KwtInventory::parse(
            br#"[{"repository":"two","name":"Second","path":"/r/two","last_touched":null,"registration_fingerprint":"two-fingerprint"},{"repository":"one","name":"First","path":"/r/one","last_touched":"now","registration_fingerprint":"one-fingerprint"}]"#,
            br#"[{"path":"/w/one","branch":"main","commit_hash":"abc","is_main":true,"created_at":null,"generation":"g1","repository":"one","session_name":"one-main","tmux_socket_name":null,"tmux_attach_mode":"direct"},{"path":"/w/two","branch":"topic","commit_hash":"def","is_main":false,"created_at":"then","generation":null,"repository":"two","session_name":"two-topic","tmux_socket_name":"alt","tmux_attach_mode":"protected"}]"#,
            br#"[{"name":"scratch","path":"/w/scratch","session_name":"scratch","session_live":false,"tmux_socket_name":"kwt","tmux_attach_mode":"direct"}]"#,
        ).expect("valid inventory");

        assert_eq!(inventory.projects()[0].project().repository(), "two");
        assert_eq!(inventory.projects()[0].worktrees()[0].branch(), "topic");
        assert_eq!(
            inventory.projects()[0].worktrees()[0].tmux_attach_mode(),
            KwtTmuxAttachMode::Protected
        );
        assert_eq!(
            inventory.projects()[1].worktrees()[0].session_name(),
            "one-main"
        );
        assert_eq!(inventory.directory_workspaces()[0].name(), "scratch");
        assert_eq!(
            inventory.directory_workspaces()[0].tmux_socket_name(),
            Some("kwt")
        );
    }

    #[test]
    fn inventory_rejects_schema_drift() {
        let error = KwtInventory::parse(
            br#"[{"repository":"one","name":"One","path":"/r/one","last_touched":null,"registration_fingerprint":"one-fingerprint","surprise":true}]"#,
            b"[]",
            b"[]",
        );
        assert!(error.is_err());
    }

    #[test]
    fn inventory_decodes_config_trust_and_path_issue_with_unknown_values_as_none() {
        let inventory = KwtInventory::parse(
            br#"[
                {"repository":"one","name":"One","path":"/r/one","last_touched":null,"registration_fingerprint":"fp-1","config_trust":"untrusted","path_issue":"missing"},
                {"repository":"two","name":"Two","path":"/r/two","last_touched":null,"registration_fingerprint":"fp-2","config_trust":"trusted","path_issue":"unavailable"},
                {"repository":"three","name":"Three","path":"/r/three","last_touched":null,"registration_fingerprint":"fp-3","config_trust":"future_state","path_issue":"future_issue"}
            ]"#,
            b"[]",
            br#"[
                {"name":"dir-a","path":"/d/a","session_name":"dir-a","session_live":false,"tmux_socket_name":null,"tmux_attach_mode":"direct","config_trust":"unsafe"},
                {"name":"dir-b","path":"/d/b","session_name":"dir-b","session_live":true,"tmux_socket_name":"kwt","tmux_attach_mode":"direct","config_trust":"unknown"}
            ]"#,
        )
        .expect("pinned kwt config_trust and path_issue fields must decode");

        assert_eq!(
            inventory.projects()[0].project().config_trust(),
            Some(KwtConfigTrust::Untrusted)
        );
        assert!(
            inventory.projects()[0]
                .project()
                .config_trust()
                .is_some_and(KwtConfigTrust::is_ignored)
        );
        assert_eq!(
            inventory.projects()[0].project().path_issue(),
            Some(KwtProjectPathIssue::Missing)
        );
        assert_eq!(
            inventory.projects()[1].project().config_trust(),
            Some(KwtConfigTrust::Trusted)
        );
        assert!(
            !inventory.projects()[1]
                .project()
                .config_trust()
                .is_some_and(KwtConfigTrust::is_ignored)
        );
        assert_eq!(
            inventory.projects()[1].project().path_issue(),
            Some(KwtProjectPathIssue::Unavailable)
        );
        assert_eq!(inventory.projects()[2].project().config_trust(), None);
        assert_eq!(inventory.projects()[2].project().path_issue(), None);
        assert_eq!(
            inventory.directory_workspaces()[0].config_trust(),
            Some(KwtConfigTrust::Unsafe)
        );
        assert_eq!(inventory.directory_workspaces()[1].config_trust(), None);

        let registered = parse_project_mutation(
            br#"{"status":"registered","project":{"repository":"github.com/acme/widget","name":"widget","path":"/code/widget","last_touched":null,"registration_fingerprint":"fp","config_trust":"untrusted"}}"#,
            "registered",
        )
        .expect("project registration accepts config_trust");
        assert_eq!(registered.config_trust(), Some(KwtConfigTrust::Untrusted));
    }

    #[test]
    fn inventory_decodes_worktree_metadata_and_tolerates_unknown_status_enums() {
        let inventory = KwtInventory::parse(
            br#"[{"repository":"one","name":"One","path":"/r/one","last_touched":null,"registration_fingerprint":"fp-1"}]"#,
            br#"[
                {
                    "path":"/w/one-feature",
                    "branch":"feat/checkout",
                    "commit_hash":"abc",
                    "is_main":false,
                    "created_at":null,
                    "generation":"g1",
                    "repository":"one",
                    "session_name":"one-feat",
                    "tmux_socket_name":"kwt",
                    "tmux_attach_mode":"direct",
                    "is_hidden":false,
                    "diff_added":42,
                    "diff_removed":7,
                    "sync_ahead":2,
                    "sync_behind":1,
                    "linked_pull_request_number":482,
                    "pull_request_title":"Show delivery estimate",
                    "pull_request_state":"draft",
                    "pull_request_url":"https://github.com/acme/one/pull/482",
                    "checks_status":"success"
                },
                {
                    "path":"/w/one-hidden",
                    "branch":"spike/old-cart",
                    "commit_hash":"def",
                    "is_main":false,
                    "created_at":null,
                    "generation":"g2",
                    "repository":"one",
                    "session_name":"one-spike",
                    "tmux_socket_name":"kwt",
                    "tmux_attach_mode":"direct",
                    "is_hidden":true,
                    "pull_request_state":"future_pr_state",
                    "checks_status":"future_check_state"
                }
            ]"#,
            b"[]",
        )
        .expect("worktree metadata fields must decode");

        let worktrees = inventory.projects()[0].worktrees();
        assert_eq!(worktrees.len(), 2);
        let feat = &worktrees[0];
        assert!(!feat.is_hidden());
        assert_eq!(feat.diff_added(), Some(42));
        assert_eq!(feat.diff_removed(), Some(7));
        assert_eq!(feat.sync_ahead(), Some(2));
        assert_eq!(feat.sync_behind(), Some(1));
        assert_eq!(feat.linked_pull_request_number(), Some(482));
        assert_eq!(feat.pull_request_title(), Some("Show delivery estimate"));
        assert_eq!(
            feat.pull_request_state(),
            Some(super::KwtPullRequestState::Draft)
        );
        assert_eq!(
            feat.pull_request_url(),
            Some("https://github.com/acme/one/pull/482")
        );
        assert_eq!(feat.checks_status(), Some(super::KwtChecksStatus::Success));

        let hidden = &worktrees[1];
        assert!(hidden.is_hidden());
        assert_eq!(hidden.diff_added(), None);
        assert_eq!(hidden.pull_request_state(), None);
        assert_eq!(hidden.checks_status(), None);
    }

    #[test]
    fn inventory_decodes_unreadable_worktrees_alongside_healthy_siblings() {
        let inventory = KwtInventory::parse(
            br#"[{"repository":"one","name":"One","path":"/r/one","last_touched":null,"registration_fingerprint":"fp-1"}]"#,
            br#"[
                {"path":"/w/one-main","branch":"main","commit_hash":"abc","is_main":true,"created_at":null,"generation":"g1","repository":"one","session_name":"one-main","tmux_socket_name":null,"tmux_attach_mode":"direct"},
                {"path":"/w/one-stalled","branch":"topic","commit_hash":"def","is_main":false,"created_at":null,"generation":"g2","repository":"one","session_name":"one-topic","tmux_socket_name":"kwt","tmux_attach_mode":"direct","unreadable":true,"unreadable_reason":"permission denied"}
            ]"#,
            b"[]",
        )
        .expect("pinned kwt unreadable worktree fields must decode");

        let worktrees = inventory.projects()[0].worktrees();
        assert_eq!(worktrees.len(), 2);
        assert!(!worktrees[0].unreadable());
        assert_eq!(worktrees[0].unreadable_reason(), None);
        assert!(worktrees[1].unreadable());
        assert_eq!(worktrees[1].unreadable_reason(), Some("permission denied"));
    }

    #[test]
    fn inventory_rejects_an_empty_registration_fingerprint() {
        let error = KwtInventory::parse(
            br#"[{"repository":"one","name":"One","path":"/r/one","last_touched":null,"registration_fingerprint":""}]"#,
            b"[]",
            b"[]",
        );
        assert!(error.is_err());
    }

    #[test]
    fn project_mutations_require_the_expected_machine_status() {
        let registered = parse_project_mutation(
            br#"{"status":"registered","project":{"repository":"github.com/acme/widget","name":"widget","path":"/code/widget","last_touched":null,"registration_fingerprint":"opaque-registration"}}"#,
            "registered",
        )
        .expect("valid registration");
        assert_eq!(registered.path(), "/code/widget");
        assert!(
            parse_project_mutation(
                br#"{"status":"unregistered","project":{"repository":"github.com/acme/widget","name":"widget","path":"/code/widget","last_touched":null,"registration_fingerprint":"opaque-registration"}}"#,
                "registered",
            )
            .is_err()
        );
    }

    #[test]
    fn removal_receipt_requires_the_confirmed_identity_and_status() {
        let project = parse_project_mutation(
            br#"{"status":"registered","project":{"repository":"github.com/acme/widget","name":"widget","path":"/code/widget","registration_fingerprint":"observed-registration"}}"#,
            "registered",
        ).unwrap();
        for receipt in [
            br#"{"status":"registered","project":{"repository":"github.com/acme/widget","path":"/code/widget"}}"#.as_slice(),
            br#"{"status":"unregistered","project":{"repository":"github.com/acme/other","path":"/code/widget"}}"#,
            br#"{"status":"unregistered","project":{"repository":"github.com/acme/widget","path":"/code/other"}}"#,
            br#"{"status":"unregistered","project":{"repository":"github.com/acme/widget"}}"#,
        ] {
            assert!(super::validate_project_removal(receipt, &project).is_err());
        }
    }

    #[test]
    fn project_command_errors_preserve_retry_guidance() {
        let failure = parse_command_failure(
            br#"{"error":{"code":"registration_changed","message":"the project changed","retryable":true}}"#,
        )
        .expect("structured KWT failure");
        assert_eq!(failure.code(), "registration_changed");
        assert_eq!(failure.message(), "the project changed");
        assert!(failure.retryable());
    }

    #[test]
    fn pull_request_contract_preserves_provider_identity_and_protected_socket() {
        let pull_requests = parse_pull_requests(br#"{"pull_requests":[{"id":"github:github.com/acme/widget#17","provider":"github","repository":{"provider":"github","identity":"github.com/acme/widget","host":"github.com","owner":"acme","name":"widget"},"number":17,"url":"https://github.com/acme/widget/pull/17","title":"Improve rendering","author":"octocat","source":{"branch":"feature/rendering","repository":{"provider":"github","identity":"github.com/octocat/widget","host":"github.com","owner":"octocat","name":"widget"},"is_fork":true},"target":{"branch":"main","repository":{"provider":"github","identity":"github.com/acme/widget","host":"github.com","owner":"acme","name":"widget"},"is_fork":false},"draft":false,"state":"open","head_sha":"0123456789abcdef0123456789abcdef01234567","imported":false}]}"#).expect("valid PR list");
        assert_eq!(pull_requests[0].number(), 17);
        assert_eq!(pull_requests[0].source_branch(), "feature/rendering");

        let imported = parse_pull_request_import(br#"{"status":"created","pull_request":{"id":"github:github.com/acme/widget#17","provider":"github","repository":{"provider":"github","identity":"github.com/acme/widget","host":"github.com","owner":"acme","name":"widget"},"number":17,"url":"https://github.com/acme/widget/pull/17","title":"Improve rendering","author":"octocat","source":{"branch":"feature/rendering","repository":{"provider":"github","identity":"github.com/octocat/widget","host":"github.com","owner":"octocat","name":"widget"},"is_fork":true},"target":{"branch":"main","repository":{"provider":"github","identity":"github.com/acme/widget","host":"github.com","owner":"acme","name":"widget"},"is_fork":false},"draft":false,"state":"open","head_sha":"0123456789abcdef0123456789abcdef01234567","imported":true,"workspace":{"id":"workspace","repository":"github.com/acme/widget","branch":"pr-17-feature-rendering","path":"/worktrees/pr-17","generation":"11111111111111111111111111111111","state":"ready","session_name":"widget-pr-17","tmux_socket_name":"kwt-pr-a1b2","tmux_attach_mode":"protected"}},"project":{"identity":"github.com/acme/widget","name":"widget","path":"/code/widget"},"workspace":{"id":"workspace","repository":"github.com/acme/widget","branch":"pr-17-feature-rendering","path":"/worktrees/pr-17","generation":"11111111111111111111111111111111","state":"ready","session_name":"widget-pr-17","tmux_socket_name":"kwt-pr-a1b2","tmux_attach_mode":"protected"}}"#).expect("valid import");
        assert_eq!(imported.workspace().tmux_socket_name(), Some("kwt-pr-a1b2"));
        assert_eq!(
            imported.workspace().tmux_attach_mode(),
            KwtTmuxAttachMode::Protected
        );
    }

    #[test]
    fn pull_request_import_rejects_missing_protected_socket() {
        let result = parse_pull_request_import(br#"{"status":"created","pull_request":{"id":"github:github.com/acme/widget#17","provider":"github","repository":{"provider":"github","identity":"github.com/acme/widget","host":"github.com","owner":"acme","name":"widget"},"number":17,"url":"https://github.com/acme/widget/pull/17","title":"Improve rendering","author":"octocat","source":{"branch":"feature/rendering","repository":{"provider":"github","identity":"github.com/octocat/widget","host":"github.com","owner":"octocat","name":"widget"},"is_fork":true},"target":{"branch":"main","repository":{"provider":"github","identity":"github.com/acme/widget","host":"github.com","owner":"acme","name":"widget"},"is_fork":false},"draft":false,"state":"open","head_sha":"0123456789abcdef0123456789abcdef01234567","imported":true},"project":{"identity":"github.com/acme/widget","name":"widget","path":"/code/widget"},"workspace":{"id":"workspace","repository":"github.com/acme/widget","branch":"pr-17","path":"/worktrees/pr-17","generation":"11111111111111111111111111111111","state":"ready","session_name":"widget-pr-17"}}"#);
        assert!(result.is_err());
    }

    #[test]
    fn parse_directory_listing_accepts_valid_entries_and_rejects_escape_paths() {
        let valid = super::parse_directory_listing(
            br#"{"path":"/srv/code","entries":[{"name":"app","path":"/srv/code/app","project_path":"/srv/code/app"},{"name":"notes","path":"/srv/code/notes"}],"truncated":true}"#,
        )
        .expect("valid browse listing");
        assert_eq!(valid.path(), "/srv/code");
        assert!(valid.truncated());
        assert_eq!(valid.entries().len(), 2);
        assert_eq!(valid.entries()[0].project_path(), Some("/srv/code/app"));
        assert_eq!(valid.entries()[1].project_path(), None);

        assert!(
            super::parse_directory_listing(
                br#"{"path":"/srv/code","entries":[{"name":"escape","path":"/etc/escape"}],"truncated":false}"#,
            )
            .is_err()
        );
        assert!(
            super::parse_directory_listing(
                br#"{"path":"/srv/code","entries":[{"name":"..","path":"/srv"}],"truncated":false}"#,
            )
            .is_err()
        );
        assert!(
            super::parse_directory_listing(
                br#"{"path":"/srv/code","entries":[{"name":"dup","path":"/srv/code/dup"},{"name":"dup","path":"/srv/code/dup"}],"truncated":false}"#,
            )
            .is_err()
        );
        assert!(
            super::parse_directory_listing(
                br#"{"path":"/srv/code","entries":[{"name":"app","path":"/srv/code/app","project_path":"relative"}],"truncated":false}"#,
            )
            .is_err()
        );
    }

    #[test]
    fn posix_path_normalization_and_trust_command_match_contract() {
        assert_eq!(super::normalize_posix_path("/a//b/./c/../d/"), "/a/b/d");
        assert_eq!(super::normalize_posix_path("/"), "/");
        assert!(super::posix_path_contains("/srv", "/srv/app"));
        assert!(!super::posix_path_contains("/srv", "/srv"));
        assert!(!super::posix_path_contains("/srv", "/srv2/app"));
        assert!(super::posix_path_contains("/", "/srv"));

        let rev = "a".repeat(40);
        assert_eq!(
            super::config_trust_command(Some(&rev), "/srv/my 'repo'"),
            format!("~/.ghosthub/helpers/kwt/{rev}/kwt config trust '/srv/my '\\''repo'\\'''")
        );
        let sha = "b".repeat(64);
        let bundle = KwtBundle::new(rev.clone(), sha.clone(), [1_u8, 2, 3]).expect("bundle");
        assert_eq!(
            super::local_config_trust_command(None, Some(&bundle), "/srv/api"),
            format!("~/.ghosthub/helpers/kwt/{rev}/{sha}/kwt config trust '/srv/api'")
        );
        assert_eq!(
            super::local_config_trust_command(Some("/opt/ghost hub"), Some(&bundle), "/srv/api"),
            format!("'/opt/ghost hub/kwt/{rev}/{sha}/kwt' config trust '/srv/api'")
        );
        assert_eq!(
            super::local_config_trust_command(None, None, "/srv/api"),
            "kwt config trust '/srv/api'"
        );
        assert_eq!(
            super::config_trust_command(None, "/srv/repo"),
            "kwt config trust '/srv/repo'"
        );
    }
}
