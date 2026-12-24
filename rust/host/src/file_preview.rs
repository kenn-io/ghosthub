//! Read-only host file fetching and private local cache storage for terminal
//! link previews. Mirrors `TerminalFilePreviewFetcher` and `TerminalPreviewCache`
//! in the macOS reference app.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use model::link_policy::{FileBase, FileTarget};

use crate::remote::shell_quoted_argument;
use crate::split::{is_valid_tmux_client_tty, is_valid_tmux_session_id};

/// Maximum file size Ghosthub will copy for preview (100 MiB).
pub const DEFAULT_MAXIMUM_FILE_BYTES: u64 = 100 * 1_024 * 1_024;
/// Login shells may print banners before or after the fetch command's output.
pub const MAXIMUM_PREAMBLE_BYTES: usize = 64 * 1_024;
/// Transfer timeout for reading a preview file from its host.
pub const FETCH_TIMEOUT: Duration = Duration::from_mins(10);
/// Preview folders older than this are swept on startup.
pub const STALE_PREVIEW_AGE: Duration = Duration::from_hours(24);

const MAX_HEADER_FIELDS_BYTES: usize = 64;
const MAX_DIAGNOSTIC_CHARS: usize = 400;

/// A cell on the visible terminal grid, with the grid's size when it was read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalGridPoint {
    pub column: usize,
    pub row: usize,
    pub columns: usize,
    pub rows: usize,
}

/// Identity of an attached tmux client used to resolve relative paths safely.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TmuxPreviewClient {
    pub tmux_path: String,
    pub socket_name: Option<String>,
    pub tmux_tmpdir: Option<String>,
    pub client_tty: String,
    pub server_pid: u32,
    pub session_id: String,
}

/// Where a session's relative paths start.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreviewWorkingDirectory {
    /// The session cannot say which directory a relative path meant.
    Unavailable,
    /// An explicit absolute POSIX directory on the session's host.
    Path(String),
    /// The current directory of the clicked pane in an attached tmux client's
    /// window, checked against the client's server PID and session ID when the
    /// read runs.
    TmuxClient(TmuxPreviewClient),
}

/// Metadata for a successfully fetched preview file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FetchedPreviewFile {
    /// The candidate that matched, as written in the target.
    pub candidate: String,
    pub byte_count: u64,
}

/// Structured reason why a terminal file preview failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FilePreviewFailureReason {
    NotFound,
    Directory,
    Unreadable,
    TooLarge { byte_count: u64, limit: u64 },
    AuthorityMismatch,
    NeedsAbsolutePath,
    SeveralPanes,
    SessionChanged,
    UnsupportedHost,
    Incomplete,
    Cancelled,
    Connection(String),
    Transfer { status: i32, diagnostic: String },
    Cache(String),
}

/// Plain-language failure returned when a file preview cannot complete.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilePreviewFailure {
    pub reason: FilePreviewFailureReason,
    pub path: String,
    pub host_name: String,
}

impl FilePreviewFailure {
    #[must_use]
    pub fn new(
        reason: FilePreviewFailureReason,
        path: impl Into<String>,
        host_name: impl Into<String>,
    ) -> Self {
        Self {
            reason,
            path: path.into(),
            host_name: host_name.into(),
        }
    }
}

impl fmt::Display for FilePreviewFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = &self.path;
        let host = &self.host_name;
        match &self.reason {
            FilePreviewFailureReason::NotFound => write!(f, "{path} does not exist on {host}."),
            FilePreviewFailureReason::Directory => write!(f, "{path} is a folder on {host}."),
            FilePreviewFailureReason::Unreadable => {
                write!(f, "{host} does not allow reading {path}.")
            }
            FilePreviewFailureReason::TooLarge { byte_count, limit } => write!(
                f,
                "{path} is {}. Ghosthub previews files up to {}.",
                format_byte_size(*byte_count),
                format_byte_size(*limit)
            ),
            FilePreviewFailureReason::AuthorityMismatch => {
                write!(f, "The link names a different computer than {host}.")
            }
            FilePreviewFailureReason::NeedsAbsolutePath => {
                write!(
                    f,
                    "Ghosthub cannot tell which folder {path} is in. Use its full path."
                )
            }
            FilePreviewFailureReason::SeveralPanes => write!(
                f,
                "Ghosthub cannot tell which tmux pane {path} came from. Use its full path."
            ),
            FilePreviewFailureReason::SessionChanged => {
                write!(
                    f,
                    "The tmux session changed before Ghosthub could read {path}."
                )
            }
            FilePreviewFailureReason::UnsupportedHost => {
                write!(f, "File preview is not available on {host}.")
            }
            FilePreviewFailureReason::Incomplete => {
                write!(f, "The connection to {host} ended before {path} arrived.")
            }
            FilePreviewFailureReason::Cancelled => {
                write!(f, "Preview of {path} from {host} was cancelled.")
            }
            FilePreviewFailureReason::Connection(message) => {
                write!(f, "Ghosthub could not connect to {host}: {message}")
            }
            FilePreviewFailureReason::Transfer { status, diagnostic } => {
                if diagnostic.is_empty() {
                    write!(
                        f,
                        "Ghosthub could not read {path} from {host} (status {status})."
                    )
                } else {
                    write!(
                        f,
                        "Ghosthub could not read {path} from {host}: {diagnostic}"
                    )
                }
            }
            FilePreviewFailureReason::Cache(message) => {
                write!(
                    f,
                    "Ghosthub could not store a preview copy of {path}: {message}"
                )
            }
        }
    }
}

impl std::error::Error for FilePreviewFailure {}

fn format_byte_size(bytes: u64) -> String {
    const KB: u64 = 1_000;
    const MB: u64 = 1_000 * 1_000;
    const GB: u64 = 1_000 * 1_000 * 1_000;
    if bytes >= GB {
        format_tenths(bytes, GB, "GB")
    } else if bytes >= MB {
        if bytes.is_multiple_of(MB) {
            format!("{} MB", bytes / MB)
        } else {
            format_tenths(bytes, MB, "MB")
        }
    } else if bytes >= KB {
        if bytes.is_multiple_of(KB) {
            format!("{} KB", bytes / KB)
        } else {
            format_tenths(bytes, KB, "KB")
        }
    } else if bytes == 1 {
        "1 byte".to_owned()
    } else {
        format!("{bytes} bytes")
    }
}

fn format_tenths(bytes: u64, unit: u64, suffix: &str) -> String {
    let tenths = bytes.saturating_mul(10).saturating_add(unit / 2) / unit;
    format!("{}.{} {suffix}", tenths / 10, tenths % 10)
}

/// Header parsed from `\n<marker>\t<size>\t<index>\n`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PreviewHeader {
    pub size: u64,
    pub index: usize,
}

/// Finds the per-request header in a byte stream and writes exactly the
/// announced number of payload bytes after it.
pub struct PreviewPayloadReceiver<W> {
    marker_line: Vec<u8>,
    destination: W,
    maximum_payload_bytes: u64,
    maximum_preamble_bytes: usize,
    preamble: Vec<u8>,
    trailing_bytes: usize,
    write_error: Option<String>,
    header: Option<PreviewHeader>,
    payload_bytes_written: u64,
}

impl<W: Write> PreviewPayloadReceiver<W> {
    #[must_use]
    pub fn new(
        marker: &str,
        destination: W,
        maximum_payload_bytes: u64,
        maximum_preamble_bytes: usize,
    ) -> Self {
        Self {
            marker_line: format!("\n{marker}\t").into_bytes(),
            destination,
            maximum_payload_bytes,
            maximum_preamble_bytes,
            preamble: Vec::new(),
            trailing_bytes: 0,
            write_error: None,
            header: None,
            payload_bytes_written: 0,
        }
    }

    #[must_use]
    pub const fn header(&self) -> Option<PreviewHeader> {
        self.header
    }

    #[must_use]
    pub const fn payload_bytes_written(&self) -> u64 {
        self.payload_bytes_written
    }

    #[must_use]
    pub const fn write_failed(&self) -> bool {
        self.write_error.is_some()
    }

    #[must_use]
    pub fn write_error(&self) -> Option<&str> {
        self.write_error.as_deref()
    }

    /// Consumes one chunk of stdout. Returns `false` to abort the transfer.
    pub fn receive(&mut self, chunk: &[u8]) -> bool {
        if self.write_error.is_some() {
            return false;
        }
        if let Some(header) = self.header {
            return self.write_payload(chunk, header);
        }
        self.preamble.extend_from_slice(chunk);
        self.parse_header()
    }

    /// Flushes the underlying writer.
    ///
    /// # Errors
    /// Returns any flush I/O error from the underlying destination.
    pub fn flush(&mut self) -> io::Result<()> {
        self.destination.flush()
    }

    fn parse_header(&mut self) -> bool {
        let Some(marker_start) = find_subslice(&self.preamble, &self.marker_line) else {
            return self.preamble.len() <= self.maximum_preamble_bytes + self.marker_line.len();
        };
        let fields_start = marker_start + self.marker_line.len();
        let Some(newline_rel) = self.preamble[fields_start..]
            .iter()
            .position(|&byte| byte == b'\n')
        else {
            return self.preamble.len() - fields_start <= MAX_HEADER_FIELDS_BYTES;
        };
        let newline_pos = fields_start + newline_rel;
        let Ok(fields_str) = std::str::from_utf8(&self.preamble[fields_start..newline_pos]) else {
            return false;
        };
        let mut parts = fields_str.split('\t');
        let (Some(size_str), Some(index_str), None) = (parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        let Ok(size) = size_str.parse::<u64>() else {
            return false;
        };
        let Ok(index) = index_str.parse::<usize>() else {
            return false;
        };
        if size > self.maximum_payload_bytes {
            return false;
        }
        let header = PreviewHeader { size, index };
        self.header = Some(header);
        let rest = self.preamble[newline_pos + 1..].to_vec();
        self.preamble.clear();
        self.write_payload(&rest, header)
    }

    fn write_payload(&mut self, chunk: &[u8], header: PreviewHeader) -> bool {
        let remaining = header.size.saturating_sub(self.payload_bytes_written);
        let take = usize::try_from(remaining)
            .unwrap_or(usize::MAX)
            .min(chunk.len());
        if take > 0 {
            if let Err(error) = self.destination.write_all(&chunk[..take]) {
                self.write_error = Some(error.to_string());
                return false;
            }
            self.payload_bytes_written = self.payload_bytes_written.saturating_add(take as u64);
        }
        self.trailing_bytes = self.trailing_bytes.saturating_add(chunk.len() - take);
        self.trailing_bytes <= self.maximum_preamble_bytes
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Generate a per-request random marker separating login-shell noise from the
/// announced preview header and payload.
///
/// # Errors
/// Returns a cache error if the OS random generator fails.
pub(crate) fn generate_marker() -> Result<String, FilePreviewFailureReason> {
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|error| FilePreviewFailureReason::Cache(format!("generate marker: {error}")))?;
    Ok(format!("GHOSTHUB_PREVIEW_{}", hex::encode(nonce)))
}

/// Prepare a fetch script and per-request marker for `target`.
pub(crate) fn prepare_fetch(
    target: &FileTarget,
    working_directory: &PreviewWorkingDirectory,
    clicked_cell: Option<TerminalGridPoint>,
    host_name: &str,
    maximum_file_bytes: u64,
) -> Result<(String, String), FilePreviewFailure> {
    let fail = |reason: FilePreviewFailureReason| {
        FilePreviewFailure::new(reason, target.display_path(), host_name)
    };
    let marker = generate_marker().map_err(&fail)?;
    let Some(script) = build_fetch_script(
        target,
        working_directory,
        clicked_cell,
        &marker,
        maximum_file_bytes,
    ) else {
        return Err(fail(
            if target.base == FileBase::WorkingDirectory
                && matches!(working_directory, PreviewWorkingDirectory::Unavailable)
            {
                FilePreviewFailureReason::NeedsAbsolutePath
            } else {
                FilePreviewFailureReason::NotFound
            },
        ));
    };
    Ok((marker, script))
}

/// Finalize a completed streaming fetch into a verified [`FetchedPreviewFile`].
pub(crate) fn finalize_fetch<W: Write>(
    target: &FileTarget,
    host_name: &str,
    maximum_file_bytes: u64,
    output: &crate::StreamingCommandOutput,
    receiver: &mut PreviewPayloadReceiver<W>,
) -> Result<FetchedPreviewFile, FilePreviewFailure> {
    let fail = |reason: FilePreviewFailureReason| {
        FilePreviewFailure::new(reason, target.display_path(), host_name)
    };
    if let Some(error) = receiver.write_error() {
        return Err(fail(FilePreviewFailureReason::Cache(error.to_owned())));
    }
    if let Some(reason) = failure_reason_for_status(
        output.status,
        &output.stderr,
        output.stdout_aborted,
        maximum_file_bytes,
    ) {
        return Err(fail(reason));
    }
    receiver
        .flush()
        .map_err(|error| fail(FilePreviewFailureReason::Cache(error.to_string())))?;
    let Some(header) = receiver.header() else {
        return Err(fail(FilePreviewFailureReason::Incomplete));
    };
    if header.index >= target.candidates.len() || receiver.payload_bytes_written() != header.size {
        return Err(fail(FilePreviewFailureReason::Incomplete));
    }
    Ok(FetchedPreviewFile {
        candidate: target.candidates[header.index].clone(),
        byte_count: header.size,
    })
}

/// Classify a fetch script exit status and stderr into a failure reason.
#[must_use]
pub(crate) fn failure_reason_for_status(
    status: i32,
    stderr: &[u8],
    stdout_aborted: bool,
    limit: u64,
) -> Option<FilePreviewFailureReason> {
    if stdout_aborted {
        return Some(FilePreviewFailureReason::Incomplete);
    }
    let stderr_text = String::from_utf8_lossy(stderr);
    match status {
        0 => None,
        66 => Some(FilePreviewFailureReason::NotFound),
        77 => Some(FilePreviewFailureReason::Unreadable),
        78 => {
            let byte_count = stderr_text
                .split_whitespace()
                .filter_map(|word| word.parse::<u64>().ok())
                .next_back()
                .unwrap_or(limit.saturating_add(1));
            Some(FilePreviewFailureReason::TooLarge { byte_count, limit })
        }
        79 => Some(FilePreviewFailureReason::Directory),
        80 => Some(FilePreviewFailureReason::AuthorityMismatch),
        81 => Some(FilePreviewFailureReason::SessionChanged),
        82 => Some(FilePreviewFailureReason::SeveralPanes),
        other => {
            let diagnostic = normalize_diagnostic(&stderr_text);
            Some(FilePreviewFailureReason::Transfer {
                status: other,
                diagnostic,
            })
        }
    }
}

fn normalize_diagnostic(raw: &str) -> String {
    let mut out = String::new();
    let mut count = 0_usize;
    for word in raw.split_whitespace() {
        if count > 0 {
            if count >= MAX_DIAGNOSTIC_CHARS {
                break;
            }
            out.push(' ');
            count += 1;
        }
        for ch in word.chars() {
            if count >= MAX_DIAGNOSTIC_CHARS {
                break;
            }
            out.push(ch);
            count += 1;
        }
        if count >= MAX_DIAGNOSTIC_CHARS {
            break;
        }
    }
    out
}

/// Build a read-only POSIX `sh` script that reads (and never writes) on the
/// target host. Every path and identifier is passed as one single-quoted word.
#[must_use]
#[allow(clippy::too_many_lines)]
pub(crate) fn build_fetch_script(
    target: &FileTarget,
    working_directory: &PreviewWorkingDirectory,
    clicked_cell: Option<TerminalGridPoint>,
    marker: &str,
    limit: u64,
) -> Option<String> {
    if target.candidates.is_empty() {
        return None;
    }
    let mut lines = vec!["umask 077".to_owned()];
    if let Some(authority) = target.authority.as_deref() {
        let quoted_authority = shell_quoted_argument(&authority.to_ascii_lowercase());
        lines.push(format!(
            "ghosthub_names=$( {{ hostname; hostname -s; hostname -f; uname -n; }} 2>/dev/null \
| tr '[:upper:]' '[:lower:]' | tr '\\n' ' ')\n\
case \" $ghosthub_names \" in\n\
  *\" \"{quoted_authority}\" \"*) ;;\n\
  *) exit 80 ;;\n\
esac"
        ));
    }
    let prefix = match target.base {
        FileBase::Root => String::new(),
        FileBase::Home => "\"$HOME\"/".to_owned(),
        FileBase::WorkingDirectory => {
            match working_directory {
                PreviewWorkingDirectory::Unavailable => return None,
                PreviewWorkingDirectory::Path(path) => {
                    if !path.starts_with('/') {
                        return None;
                    }
                    lines.push(format!("ghosthub_base={}", shell_quoted_argument(path)));
                }
                PreviewWorkingDirectory::TmuxClient(client) => {
                    if client.server_pid == 0
                        || !client.tmux_path.starts_with('/')
                        || !is_valid_tmux_session_id(&client.session_id)
                        || !is_valid_tmux_client_tty(&client.client_tty)
                    {
                        return None;
                    }
                    let mut tmux = vec![
                        "/usr/bin/env".to_owned(),
                        "-u".to_owned(),
                        "TMUX".to_owned(),
                        "-u".to_owned(),
                        "TMUX_PANE".to_owned(),
                        "-u".to_owned(),
                        "TMUX_TMPDIR".to_owned(),
                    ];
                    if client.socket_name.is_none()
                        && let Some(tmpdir) = client.tmux_tmpdir.as_deref()
                    {
                        if !tmpdir.starts_with('/') {
                            return None;
                        }
                        tmux.push(format!("TMUX_TMPDIR={tmpdir}"));
                    }
                    tmux.push(client.tmux_path.clone());
                    if let Some(socket) = client.socket_name.as_deref()
                        && !socket.is_empty()
                    {
                        tmux.push("-L".to_owned());
                        tmux.push(socket.to_owned());
                    }
                    let probe_format = [
                        "#{client_tty}",
                        "#{pid}",
                        "#{session_id}",
                        "#{window_id}",
                        "#{window_panes}",
                        "#{window_zoomed_flag}",
                        "#{client_width}",
                        "#{client_height}",
                        "#{window_width}",
                        "#{window_height}",
                        "#{status}",
                        "#{status-position}",
                        "#{pane_current_path}",
                    ]
                    .join("|");
                    let mut probe_cmd = tmux.clone();
                    probe_cmd.extend(["list-clients".to_owned(), "-F".to_owned(), probe_format]);
                    let probe = probe_cmd
                        .iter()
                        .map(|arg| shell_quoted_argument(arg))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let quoted_tty = shell_quoted_argument(&client.client_tty);
                    let quoted_pid = shell_quoted_argument(&client.server_pid.to_string());
                    let quoted_session = shell_quoted_argument(&client.session_id);
                    lines.push(format!(
                        "ghosthub_probe=$({probe} 2>/dev/null) || exit 81\n\
ghosthub_found=0\n\
while IFS='|' read -r ghosthub_tty ghosthub_pid ghosthub_session \
ghosthub_window ghosthub_panes ghosthub_zoomed ghosthub_client_width \
ghosthub_client_height ghosthub_window_width ghosthub_window_height \
ghosthub_status ghosthub_status_position ghosthub_base; do\n\
  if [ \"$ghosthub_tty\" = {quoted_tty} ]; then\n\
    ghosthub_found=1\n\
    break\n\
  fi\n\
done <<GHOSTHUB_PROBE\n\
$ghosthub_probe\n\
GHOSTHUB_PROBE\n\
[ \"$ghosthub_found\" = 1 ] || exit 81\n\
[ \"$ghosthub_pid\" = {quoted_pid} ] || exit 81\n\
[ \"$ghosthub_session\" = {quoted_session} ] || exit 81"
                    ));
                    let pane_lookup = pane_at_cell_script(clicked_cell, &tmux);
                    lines.push(format!(
                        "if [ \"$ghosthub_panes\" != 1 ] && [ \"$ghosthub_zoomed\" != 1 ]; then\n\
{pane_lookup}\n\
fi\n\
case \"$ghosthub_base\" in /*) ;; *) exit 81 ;; esac"
                    ));
                }
            }
            "\"$ghosthub_base\"/".to_owned()
        }
    };
    let candidates = target
        .candidates
        .iter()
        .map(|candidate| shell_quoted_argument(candidate))
        .collect::<Vec<_>>()
        .join(" ");
    let quoted_marker = shell_quoted_argument(marker);
    lines.push(format!(
        "ghosthub_index=0\n\
ghosthub_saw_directory=0\n\
for ghosthub_candidate in {candidates}; do\n\
  ghosthub_path={prefix}\"$ghosthub_candidate\"\n\
  if [ -d \"$ghosthub_path\" ]; then\n\
    ghosthub_saw_directory=1\n\
  elif [ -f \"$ghosthub_path\" ]; then\n\
    [ -r \"$ghosthub_path\" ] || exit 77\n\
    ghosthub_size=$(wc -c < \"$ghosthub_path\") || exit 74\n\
    ghosthub_size=$(printf '%s' \"$ghosthub_size\" | tr -d ' \\t\\r\\n')\n\
    case \"$ghosthub_size\" in ''|*[!0-9]*) exit 74 ;; esac\n\
    if [ \"$ghosthub_size\" -gt {limit} ]; then\n\
      printf 'size %s\\n' \"$ghosthub_size\" >&2\n\
      exit 78\n\
    fi\n\
    printf '\\n%s\\t%s\\t%s\\n' {quoted_marker} \"$ghosthub_size\" \"$ghosthub_index\"\n\
    if [ \"$ghosthub_size\" -gt 0 ]; then\n\
      exec head -c \"$ghosthub_size\" -- \"$ghosthub_path\"\n\
    fi\n\
    exit 0\n\
  fi\n\
  ghosthub_index=$((ghosthub_index + 1))\n\
done\n\
[ \"$ghosthub_saw_directory\" = 1 ] && exit 79\n\
exit 66"
    ));
    Some(lines.join("\n"))
}

fn pane_at_cell_script(cell: Option<TerminalGridPoint>, tmux: &[String]) -> String {
    let Some(cell) = cell else {
        return "  exit 82".to_owned();
    };
    let mut panes_cmd = tmux.to_vec();
    panes_cmd.extend([
        "list-panes".to_owned(),
        "-t".to_owned(),
        "$GHOSTHUB_WINDOW".to_owned(),
        "-F".to_owned(),
        "#{pane_left}|#{pane_top}|#{pane_right}|#{pane_bottom}|#{pane_current_path}".to_owned(),
    ]);
    let panes = panes_cmd
        .iter()
        .map(|arg| shell_quoted_argument(arg))
        .collect::<Vec<_>>()
        .join(" ")
        .replace("'$GHOSTHUB_WINDOW'", "\"$ghosthub_window\"");
    format!(
        "  [ \"$ghosthub_client_width\" = {cols} ] || exit 82\n\
  [ \"$ghosthub_client_height\" = {rows} ] || exit 82\n\
  case \"$ghosthub_status\" in\n\
    off) ghosthub_status_lines=0 ;;\n\
    on) ghosthub_status_lines=1 ;;\n\
    [2-5]) ghosthub_status_lines=$ghosthub_status ;;\n\
    *) exit 82 ;;\n\
  esac\n\
  [ \"$ghosthub_window_width\" -le \"$ghosthub_client_width\" ] || exit 82\n\
  [ \"$ghosthub_window_height\" -le $((ghosthub_client_height - ghosthub_status_lines)) ] \\\n\
    || exit 82\n\
  ghosthub_row={row}\n\
  if [ \"$ghosthub_status_position\" = top ]; then\n\
    ghosthub_row=$((ghosthub_row - ghosthub_status_lines))\n\
  fi\n\
  ghosthub_layout=$({panes} 2>/dev/null) || exit 81\n\
  ghosthub_base=\n\
  while IFS='|' read -r ghosthub_left ghosthub_top ghosthub_right \\\n\
  ghosthub_bottom ghosthub_pane_path; do\n\
    if [ {col} -ge \"$ghosthub_left\" ] && [ {col} -le \"$ghosthub_right\" ] \\\n\
      && [ \"$ghosthub_row\" -ge \"$ghosthub_top\" ] && [ \"$ghosthub_row\" -le \"$ghosthub_bottom\" ]; then\n\
      ghosthub_base=$ghosthub_pane_path\n\
      break\n\
    fi\n\
  done <<GHOSTHUB_LAYOUT\n\
$ghosthub_layout\n\
GHOSTHUB_LAYOUT\n\
  [ -n \"$ghosthub_base\" ] || exit 82",
        cols = cell.columns,
        rows = cell.rows,
        row = cell.row,
        col = cell.column,
    )
}

/// Private local cache storing one fetched preview copy per `0700` folder.
#[derive(Clone, Debug)]
pub struct PreviewCache {
    root: PathBuf,
}

/// RAII handle to one preview's private `0700` folder. Dropping it deletes the
/// folder and any file inside it.
#[derive(Debug)]
pub struct PreviewCacheEntry {
    folder: PathBuf,
    download: PathBuf,
    finished: Option<PathBuf>,
}

impl PreviewCacheEntry {
    /// The private `0700` directory owning this preview copy.
    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The path of the finished preview file, after [`Self::finish`] succeeds.
    #[must_use]
    pub fn file_path(&self) -> Option<&Path> {
        self.finished.as_deref()
    }

    /// Renames the downloaded `0600` file to `preview` (or `preview.<ext>`
    /// using only a sanitized ASCII alphanumeric extension).
    ///
    /// # Errors
    /// Returns a cache error if renaming fails.
    pub fn finish(&mut self, original_name: &str) -> Result<PathBuf, FilePreviewFailureReason> {
        let mut name = "preview".to_owned();
        if let Some(ext) = safe_extension(original_name) {
            name.push('.');
            name.push_str(ext);
        }
        let target = self.folder.join(name);
        fs::rename(&self.download, &target)
            .map_err(|error| FilePreviewFailureReason::Cache(error.to_string()))?;
        self.finished = Some(target.clone());
        Ok(target)
    }
}

impl Drop for PreviewCacheEntry {
    fn drop(&mut self) {
        let _ignored = fs::remove_dir_all(&self.folder);
    }
}

impl PreviewCache {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Creates a new `0700` folder and an exclusive `0600` file inside it.
    ///
    /// # Errors
    /// Returns a cache error if the root is a symlink, directory permissions
    /// fail, or the file cannot be created exclusively.
    pub fn make_entry(&self) -> Result<(PreviewCacheEntry, File), FilePreviewFailureReason> {
        ensure_private_root(&self.root)?;
        let folder_name = random_uuid_v4()?;
        let folder = self.root.join(folder_name);
        create_private_single_dir(&folder)?;
        let download = folder.join("download");
        let file = match create_private_exclusive_file(&download) {
            Ok(file) => file,
            Err(error) => {
                let _ignored = fs::remove_dir_all(&folder);
                return Err(FilePreviewFailureReason::Cache(error.to_string()));
            }
        };
        Ok((
            PreviewCacheEntry {
                folder,
                download,
                finished: None,
            },
            file,
        ))
    }

    /// Deletes leftover folders older than `STALE_PREVIEW_AGE`.
    pub fn sweep(&self, now: SystemTime) {
        let Ok(root_meta) = fs::symlink_metadata(&self.root) else {
            return;
        };
        if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
            return;
        }
        let Ok(entries) = fs::read_dir(&self.root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
            if age > STALE_PREVIEW_AGE {
                let _ignored = fs::remove_dir_all(&path);
            }
        }
    }
}

/// Extracts a safe 1..=16 character ASCII alphanumeric extension from a path.
#[must_use]
pub fn safe_extension(name: &str) -> Option<&str> {
    let base = name.rsplit('/').next().unwrap_or(name);
    let dot = base.rfind('.')?;
    if dot == 0 {
        return None;
    }
    let ext = &base[dot + 1..];
    ((1..=16).contains(&ext.len()) && ext.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then_some(ext)
}

fn ensure_private_root(root: &Path) -> Result<(), FilePreviewFailureReason> {
    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(FilePreviewFailureReason::Cache(
                    "preview cache root is not a private directory".to_owned(),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o077 != 0 {
                    fs::set_permissions(root, fs::Permissions::from_mode(0o700))
                        .map_err(|error| FilePreviewFailureReason::Cache(error.to_string()))?;
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(root)
                    .map_err(|err| FilePreviewFailureReason::Cache(err.to_string()))
            }
            #[cfg(not(unix))]
            {
                fs::create_dir_all(root)
                    .map_err(|err| FilePreviewFailureReason::Cache(err.to_string()))
            }
        }
        Err(error) => Err(FilePreviewFailureReason::Cache(error.to_string())),
    }
}

fn create_private_single_dir(path: &Path) -> Result<(), FilePreviewFailureReason> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(path)
            .map_err(|error| FilePreviewFailureReason::Cache(error.to_string()))
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path).map_err(|error| FilePreviewFailureReason::Cache(error.to_string()))
    }
}

fn create_private_exclusive_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}

fn random_uuid_v4() -> Result<String, FilePreviewFailureReason> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| FilePreviewFailureReason::Cache(format!("generate uuid: {error}")))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let encoded = hex::encode(bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &encoded[0..8],
        &encoded[8..12],
        &encoded[12..16],
        &encoded[16..20],
        &encoded[20..32]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_receiver_handles_split_header_banners_embedded_markers_and_trailing_noise() {
        let mut out = Vec::new();
        let mut receiver = PreviewPayloadReceiver::new("MARK", &mut out, 1_024, 1_024);
        assert!(receiver.receive(b"Welcome to host-a\n\nMA"));
        assert!(receiver.receive(b"RK\t13\t1\n\x00\x01"));
        assert!(receiver.receive(b"\nMARK\t9\t0\n\xffTRAILING_NOISE_"));
        assert!(receiver.receive(b"AFTER_EOF"));

        assert_eq!(
            receiver.header(),
            Some(PreviewHeader { size: 13, index: 1 })
        );
        assert_eq!(receiver.payload_bytes_written(), 13);
        assert_eq!(out, b"\x00\x01\nMARK\t9\t0\n\xff");
    }

    #[test]
    fn payload_receiver_rejects_oversized_header_and_oversized_preamble() {
        let mut out = Vec::new();
        let mut oversized_header = PreviewPayloadReceiver::new("MARK", &mut out, 10, 64);
        assert!(!oversized_header.receive(b"\nMARK\t11\t0\n01234567890"));
        assert_eq!(oversized_header.header(), None);
        assert!(out.is_empty());

        let mut out2 = Vec::new();
        let mut oversized_preamble = PreviewPayloadReceiver::new("MARK", &mut out2, 10, 8);
        assert!(!oversized_preamble.receive(b"012345678901234567890123456789"));
        assert_eq!(oversized_preamble.header(), None);
    }

    #[test]
    fn safe_extension_matches_swift_rules() {
        assert_eq!(safe_extension("a/b/report.pdf"), Some("pdf"));
        assert_eq!(safe_extension("/srv/out/Plot.PNG"), Some("PNG"));
        assert_eq!(safe_extension("notes.txt:12"), None);
        assert_eq!(safe_extension(".bashrc"), None);
        assert_eq!(safe_extension("archive.tar.gz"), Some("gz"));
        assert_eq!(safe_extension("weird.p n g"), None);
        assert_eq!(safe_extension("noext"), None);
        assert_eq!(safe_extension("too.12345678901234567"), None);
    }

    #[test]
    fn cache_entry_creates_private_folder_and_deletes_on_drop() {
        let root = tempfile::tempdir().expect("tempdir");
        let cache = PreviewCache::new(root.path().join("previews"));
        let folder;
        {
            let (mut entry, mut file) = cache.make_entry().expect("make entry");
            file.write_all(b"png-bytes").expect("write bytes");
            drop(file);
            let finished = entry.finish("/srv/out/Plot.PNG").expect("finish");
            folder = entry.folder().to_path_buf();
            assert_eq!(
                finished.file_name().and_then(|n| n.to_str()),
                Some("preview.PNG")
            );
            assert_eq!(fs::read(&finished).expect("read"), b"png-bytes");

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let dir_mode = fs::metadata(&folder)
                    .expect("dir meta")
                    .permissions()
                    .mode()
                    & 0o777;
                let file_mode = fs::metadata(&finished)
                    .expect("file meta")
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(dir_mode, 0o700);
                assert_eq!(file_mode, 0o600);
            }
        }
        assert!(!folder.exists(), "preview folder must be removed on drop");
    }

    #[cfg(unix)]
    fn run_fetch_script(
        target: &FileTarget,
        working_directory: &PreviewWorkingDirectory,
        clicked_cell: Option<TerminalGridPoint>,
        home: &Path,
        banner: &str,
        limit: u64,
    ) -> (std::process::Output, Vec<u8>, Option<PreviewHeader>) {
        let script =
            build_fetch_script(target, working_directory, clicked_cell, "TESTMARKER", limit)
                .expect("script");
        let full = format!("{banner}{script}");
        let output = std::process::Command::new("/bin/sh")
            .env("HOME", home)
            .args(["-c", &full])
            .output()
            .expect("run sh");
        let mut out = Vec::new();
        let mut receiver = PreviewPayloadReceiver::new("TESTMARKER", &mut out, limit, 4_096);
        let _ = receiver.receive(&output.stdout);
        let header = receiver.header();
        (output, out, header)
    }

    #[cfg(unix)]
    #[test]
    fn fetch_script_enforces_authority_and_candidates() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        fs::create_dir_all(home.join("docs")).expect("home");
        let sample = home.join("docs/chart.png");
        let payload = b"\x89PNG\r\n\x1a\n\x00\xffTESTMARKER\t1\t0\nend";
        fs::write(&sample, payload).expect("write sample");

        // Authority mismatch fails with exit 80 and emits no payload.
        let (output, _, _) = run_fetch_script(
            &FileTarget {
                base: FileBase::Root,
                candidates: vec![sample.to_str().expect("utf8").to_owned()],
                authority: Some("other-host.invalid".to_owned()),
            },
            &PreviewWorkingDirectory::Unavailable,
            None,
            &home,
            "",
            1_024,
        );
        assert_eq!(output.status.code(), Some(80));
        assert!(output.stdout.is_empty());

        // Matching local hostname authority streams exact bytes after banner.
        let hostname_out = std::process::Command::new("hostname")
            .output()
            .expect("hostname");
        let local_name = String::from_utf8_lossy(&hostname_out.stdout)
            .trim()
            .to_ascii_lowercase();
        let (output, out, header) = run_fetch_script(
            &FileTarget {
                base: FileBase::Home,
                candidates: vec![
                    "docs/chart.png:12:3".to_owned(),
                    "docs/chart.png:12".to_owned(),
                    "docs/chart.png".to_owned(),
                ],
                authority: Some(local_name),
            },
            &PreviewWorkingDirectory::Unavailable,
            None,
            &home,
            "printf 'Welcome\\n\\n'; ",
            1_024,
        );
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(
            header,
            Some(PreviewHeader {
                size: payload.len() as u64,
                index: 2,
            })
        );
        assert_eq!(out, payload);
    }

    #[cfg(unix)]
    #[test]
    fn fetch_script_enforces_size_cap_directories_and_empty_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        fs::create_dir_all(&home).expect("home");

        let big = temp.path().join("big.bin");
        fs::write(&big, vec![b'a'; 2_000]).expect("write big");
        let (output, _, _) = run_fetch_script(
            &FileTarget {
                base: FileBase::Root,
                candidates: vec![big.to_str().expect("utf8").to_owned()],
                authority: None,
            },
            &PreviewWorkingDirectory::Unavailable,
            None,
            &home,
            "",
            1_024,
        );
        assert_eq!(output.status.code(), Some(78));
        assert!(output.stdout.is_empty());
        assert_eq!(
            failure_reason_for_status(78, &output.stderr, false, 1_024),
            Some(FilePreviewFailureReason::TooLarge {
                byte_count: 2_000,
                limit: 1_024,
            })
        );

        let (dir_out, _, _) = run_fetch_script(
            &FileTarget {
                base: FileBase::Root,
                candidates: vec![home.to_str().expect("utf8").to_owned()],
                authority: None,
            },
            &PreviewWorkingDirectory::Unavailable,
            None,
            &home,
            "",
            1_024,
        );
        assert_eq!(dir_out.status.code(), Some(79));

        let empty = temp.path().join("empty.txt");
        fs::write(&empty, b"").expect("write empty");
        let (empty_out, bytes, header) = run_fetch_script(
            &FileTarget {
                base: FileBase::Root,
                candidates: vec![empty.to_str().expect("utf8").to_owned()],
                authority: None,
            },
            &PreviewWorkingDirectory::Unavailable,
            None,
            &home,
            "",
            1_024,
        );
        assert_eq!(empty_out.status.code(), Some(0));
        assert_eq!(header, Some(PreviewHeader { size: 0, index: 0 }));
        assert!(bytes.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn fetch_script_probes_tmux_single_pane_cwd_bound_to_identity() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        fs::create_dir_all(home.join("docs")).expect("home");
        let payload = b"\x89PNG\r\n\x1a\nchart";
        fs::write(home.join("docs/chart.png"), payload).expect("write sample");

        let fake_tmux = temp.path().join("fake-tmux");
        fs::write(
            &fake_tmux,
            format!(
                "#!/bin/sh\nprintf '/dev/pts/7|4242|$7|@1|1|0|80|24|80|23|on|bottom|%s\\n' {}\n",
                shell_quoted_argument(home.join("docs").to_str().expect("utf8"))
            ),
        )
        .expect("write fake tmux");
        fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).expect("chmod");

        let rel_target = FileTarget {
            base: FileBase::WorkingDirectory,
            candidates: vec!["chart.png".to_owned()],
            authority: None,
        };
        let ok_client = TmuxPreviewClient {
            tmux_path: fake_tmux.to_str().expect("utf8").to_owned(),
            socket_name: None,
            tmux_tmpdir: None,
            client_tty: "/dev/pts/7".to_owned(),
            server_pid: 4242,
            session_id: "$7".to_owned(),
        };
        let (output, out, _) = run_fetch_script(
            &rel_target,
            &PreviewWorkingDirectory::TmuxClient(ok_client.clone()),
            None,
            &home,
            "",
            1_024,
        );
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(out, payload);

        for bad_client in [
            TmuxPreviewClient {
                session_id: "$8".to_owned(),
                ..ok_client.clone()
            },
            TmuxPreviewClient {
                server_pid: 9999,
                ..ok_client
            },
        ] {
            let (output, _, _) = run_fetch_script(
                &rel_target,
                &PreviewWorkingDirectory::TmuxClient(bad_client),
                None,
                &home,
                "",
                1_024,
            );
            assert_eq!(output.status.code(), Some(81));
        }
    }

    #[cfg(unix)]
    fn write_fake_split_tmux(path: &Path, pane0: &Path, pane1: &Path) {
        use std::os::unix::fs::PermissionsExt;

        let quoted_pane0 = shell_quoted_argument(pane0.to_str().expect("utf8"));
        let quoted_pane1 = shell_quoted_argument(pane1.to_str().expect("utf8"));
        fs::write(
            path,
            format!(
                "#!/bin/sh\n\
case \"$1\" in\n\
  list-clients)\n\
    printf '/dev/pts/7|4242|$7|@1|2|0|80|24|80|23|on|top|%s\\n' {quoted_pane0}\n\
    ;;\n\
  list-panes)\n\
    shift\n\
    target=\n\
    while [ \"$#\" -gt 0 ]; do\n\
      case \"$1\" in\n\
        -t)\n\
          [ \"$#\" -ge 2 ] || exit 2\n\
          target=$2\n\
          shift 2\n\
          ;;\n\
        -t*)\n\
          target=${{1#-t}}\n\
          shift\n\
          ;;\n\
        -F)\n\
          [ \"$#\" -ge 2 ] || exit 2\n\
          shift 2\n\
          ;;\n\
        *)\n\
          shift\n\
          ;;\n\
      esac\n\
    done\n\
    [ \"$target\" = '@1' ] || exit 1\n\
    printf '0|0|79|10|%s\\n' {quoted_pane0}\n\
    printf '0|12|79|22|%s\\n' {quoted_pane1}\n\
    ;;\n\
  *)\n\
    exit 1\n\
    ;;\n\
esac\n"
            ),
        )
        .expect("write split tmux");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    #[cfg(unix)]
    #[test]
    fn fetch_script_resolves_split_tmux_pane_at_clicked_cell() {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let pane0 = temp.path().join("pane0");
        let pane1 = temp.path().join("pane1");
        fs::create_dir_all(&home).expect("home");
        fs::create_dir_all(&pane0).expect("pane0");
        fs::create_dir_all(&pane1).expect("pane1");
        fs::write(pane0.join("plot.txt"), b"from-pane-0").expect("pane0 file");
        fs::write(pane1.join("plot.txt"), b"from-pane-1").expect("pane1 file");
        let split_tmux = temp.path().join("split-tmux");
        write_fake_split_tmux(&split_tmux, &pane0, &pane1);
        let split_client = TmuxPreviewClient {
            tmux_path: split_tmux.to_str().expect("utf8").to_owned(),
            socket_name: None,
            tmux_tmpdir: None,
            client_tty: "/dev/pts/7".to_owned(),
            server_pid: 4242,
            session_id: "$7".to_owned(),
        };
        let split_target = FileTarget {
            base: FileBase::WorkingDirectory,
            candidates: vec!["plot.txt".to_owned()],
            authority: None,
        };
        let (no_cell, _, _) = run_fetch_script(
            &split_target,
            &PreviewWorkingDirectory::TmuxClient(split_client.clone()),
            None,
            &home,
            "",
            1_024,
        );
        assert_eq!(no_cell.status.code(), Some(82));

        let (pane1_out, pane1_bytes, _) = run_fetch_script(
            &split_target,
            &PreviewWorkingDirectory::TmuxClient(split_client.clone()),
            Some(TerminalGridPoint {
                column: 5,
                row: 14,
                columns: 80,
                rows: 24,
            }),
            &home,
            "",
            1_024,
        );
        assert_eq!(pane1_out.status.code(), Some(0));
        assert_eq!(pane1_bytes, b"from-pane-1");

        let (bad_size, _, _) = run_fetch_script(
            &split_target,
            &PreviewWorkingDirectory::TmuxClient(split_client),
            Some(TerminalGridPoint {
                column: 5,
                row: 14,
                columns: 81,
                rows: 24,
            }),
            &home,
            "",
            1_024,
        );
        assert_eq!(bad_size.status.code(), Some(82));
    }

    #[cfg(unix)]
    #[test]
    fn cache_refuses_symlink_root_and_sweeps_only_stale_folders() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("tempdir");
        let real_dir = temp.path().join("real");
        let target_stale = real_dir.join("stale-target");
        fs::create_dir_all(&target_stale).expect("real stale target");
        let status = std::process::Command::new("touch")
            .args(["-t", "202001010000", target_stale.to_str().expect("utf8")])
            .status()
            .expect("touch");
        assert!(status.success());

        let symlink_root = temp.path().join("link-root");
        symlink(&real_dir, &symlink_root).expect("symlink");
        let bad_cache = PreviewCache::new(&symlink_root);
        bad_cache.sweep(SystemTime::now());
        assert!(
            target_stale.exists(),
            "sweep must not follow a symlinked preview root and delete target folders"
        );
        assert!(
            matches!(
                bad_cache.make_entry(),
                Err(FilePreviewFailureReason::Cache(_))
            ),
            "preview cache must refuse a symlink root"
        );

        let cache = PreviewCache::new(temp.path().join("previews"));
        let stale_dir = cache.root().join("stale-entry");
        let fresh_dir = cache.root().join("fresh-entry");
        fs::create_dir_all(&stale_dir).expect("stale");
        fs::create_dir_all(&fresh_dir).expect("fresh");
        let status = std::process::Command::new("touch")
            .args(["-t", "202001010000", stale_dir.to_str().expect("utf8")])
            .status()
            .expect("touch");
        assert!(status.success());

        cache.sweep(SystemTime::now());
        assert!(!stale_dir.exists(), "stale folder must be swept");
        assert!(fresh_dir.exists(), "fresh folder must remain");
    }

    #[test]
    fn finalize_fetch_reports_cache_error_when_destination_write_fails() {
        struct FailingWriter;
        impl Write for FailingWriter {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    "no space left on device",
                ))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let target = FileTarget {
            base: FileBase::Root,
            candidates: vec!["/tmp/plot.png".to_owned()],
            authority: None,
        };
        let mut receiver = PreviewPayloadReceiver::new("MARKER", FailingWriter, 1_024, 256);
        assert!(!receiver.receive(b"\nMARKER\t5\t0\nhello"));
        assert!(receiver.write_failed());

        let output = crate::StreamingCommandOutput {
            status: -1,
            stderr: Vec::new(),
            stdout_aborted: true,
        };
        let failure = finalize_fetch(&target, "host-a", 1_024, &output, &mut receiver)
            .expect_err("write error must fail");
        match failure.reason {
            FilePreviewFailureReason::Cache(message) => {
                assert!(
                    message.contains("no space left on device"),
                    "expected cache write diagnostic, got: {message}"
                );
            }
            other => panic!("expected Cache failure, got {other:?}"),
        }
    }
}
