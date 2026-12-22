//! Decides what a click on a terminal link does. Shared with the macOS app
//! through `contracts/links/open-target-v1.json`.

/// Where a clicked link came from. Both kinds carry text that terminal
/// output controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkKind {
    /// Text the terminal's link matcher found in output.
    Matched,
    /// The target of an OSC 8 hyperlink.
    Osc8,
}

/// The host a session runs on, as far as link handling cares.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkHost {
    Local,
    Remote,
    /// A host that cannot serve file previews, such as native Windows.
    RemoteNoFiles,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileBase {
    /// Candidates are absolute paths.
    Root,
    /// Candidates are relative to the target account's home directory.
    Home,
    /// Candidates are relative to the session's current directory.
    WorkingDirectory,
}

/// A file on the session's host that a link names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileTarget {
    pub base: FileBase,
    /// Paths to try in order; the first regular file wins.
    pub candidates: Vec<String>,
    /// A `file:` URI authority that must name the target host, lowercased.
    pub authority: Option<String>,
}

impl FileTarget {
    /// The path as the user saw it, for titles and messages.
    #[must_use]
    pub fn display_path(&self) -> String {
        let path = self.candidates.first().map_or("", String::as_str);
        match self.base {
            FileBase::Root | FileBase::WorkingDirectory => path.to_owned(),
            FileBase::Home => format!("~/{path}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// The scheme may not be opened from this session's host.
    Scheme,
    /// The host cannot serve file previews.
    Host,
    /// The link is malformed or ambiguous.
    Invalid,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinkDecision {
    OpenExternally(String),
    Preview(FileTarget),
    Refuse(Refusal),
}

pub const MAXIMUM_INPUT_BYTES: usize = 4096;

/// Schemes the terminal's link matcher recognizes in plain output.
const MATCHED_SCHEMES: &[&str] = &[
    "http", "https", "mailto", "ftp", "file", "ssh", "git", "tel", "magnet", "ipfs", "ipns",
    "gemini", "gopher", "news",
];

/// Schemes a remote session may open on this computer.
const REMOTE_EXTERNAL_SCHEMES: &[&str] = &["http", "https", "mailto"];

#[must_use]
pub fn decide(input: &str, kind: LinkKind, host: LinkHost) -> LinkDecision {
    if input.is_empty() || input.len() > MAXIMUM_INPUT_BYTES || has_control(input) {
        return LinkDecision::Refuse(Refusal::Invalid);
    }
    let scheme = scheme_of(input);
    match kind {
        LinkKind::Osc8 => match scheme {
            Some(scheme) => decide_url(input, &scheme, host),
            None => LinkDecision::Refuse(Refusal::Invalid),
        },
        LinkKind::Matched => match scheme {
            Some(scheme) if MATCHED_SCHEMES.contains(&scheme.as_str()) => {
                decide_url(input, &scheme, host)
            }
            _ => decide_path(input, host),
        },
    }
}

fn decide_url(input: &str, scheme: &str, host: LinkHost) -> LinkDecision {
    if scheme == "file" {
        return decide_file_uri(input, host);
    }
    if scheme == "http" || scheme == "https" {
        let rest = &input[scheme.len() + 1..];
        if !rest.starts_with("//") || rest.len() <= 2 {
            return LinkDecision::Refuse(Refusal::Invalid);
        }
    }
    match host {
        LinkHost::Local => LinkDecision::OpenExternally(input.to_owned()),
        LinkHost::Remote | LinkHost::RemoteNoFiles => {
            if REMOTE_EXTERNAL_SCHEMES.contains(&scheme) {
                LinkDecision::OpenExternally(input.to_owned())
            } else {
                LinkDecision::Refuse(Refusal::Scheme)
            }
        }
    }
}

fn decide_file_uri(input: &str, host: LinkHost) -> LinkDecision {
    let rest = &input["file:".len()..];
    if rest.contains('?') || rest.contains('#') {
        return LinkDecision::Refuse(Refusal::Invalid);
    }
    let (authority, encoded_path) = if let Some(after) = rest.strip_prefix("//") {
        let Some(slash) = after.find('/') else {
            return LinkDecision::Refuse(Refusal::Invalid);
        };
        let name = after[..slash].to_ascii_lowercase();
        let authority = (!name.is_empty() && name != "localhost").then_some(name);
        (authority, &after[slash..])
    } else if rest.starts_with('/') {
        (None, rest)
    } else {
        return LinkDecision::Refuse(Refusal::Invalid);
    };
    let Some(path) = percent_decoded(encoded_path) else {
        return LinkDecision::Refuse(Refusal::Invalid);
    };
    if path.is_empty() || has_control(&path) {
        return LinkDecision::Refuse(Refusal::Invalid);
    }
    if host == LinkHost::RemoteNoFiles {
        return LinkDecision::Refuse(Refusal::Host);
    }
    LinkDecision::Preview(FileTarget {
        base: FileBase::Root,
        candidates: vec![path],
        authority,
    })
}

fn decide_path(input: &str, host: LinkHost) -> LinkDecision {
    if host == LinkHost::RemoteNoFiles {
        return LinkDecision::Refuse(Refusal::Host);
    }
    let (base, path) = if let Some(rest) = input.strip_prefix("~/") {
        (FileBase::Home, rest)
    } else if let Some(rest) = input.strip_prefix("$HOME/") {
        (FileBase::Home, rest)
    } else if input.starts_with('$') || input.starts_with('~') {
        return LinkDecision::Refuse(Refusal::Invalid);
    } else if input.starts_with('/') {
        (FileBase::Root, input)
    } else {
        (FileBase::WorkingDirectory, input)
    };
    if path.is_empty() {
        return LinkDecision::Refuse(Refusal::Invalid);
    }
    LinkDecision::Preview(FileTarget {
        base,
        candidates: without_location_suffixes(path),
        authority: None,
    })
}

/// `a.swift:12:3` also tries `a.swift:12` and `a.swift`, in that order.
#[must_use]
pub fn without_location_suffixes(path: &str) -> Vec<String> {
    let mut candidates = vec![path.to_owned()];
    let mut current = path;
    for _ in 0..2 {
        let Some(colon) = current.rfind(':') else {
            break;
        };
        let digits = &current[colon + 1..];
        let stem = &current[..colon];
        if digits.is_empty()
            || !digits.bytes().all(|byte| byte.is_ascii_digit())
            || stem.is_empty()
            || stem == "/"
        {
            break;
        }
        candidates.push(stem.to_owned());
        current = stem;
    }
    candidates
}

/// The lowercased scheme, when the input starts with one.
fn scheme_of(input: &str) -> Option<String> {
    let colon = input.find(':')?;
    let candidate = &input[..colon];
    let mut bytes = candidate.bytes();
    let first = bytes.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    bytes
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
        .then(|| candidate.to_ascii_lowercase())
}

fn has_control(text: &str) -> bool {
    text.chars()
        .any(|character| matches!(u32::from(character), 0..=0x1F | 0x7F..=0x9F))
}

fn percent_decoded(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut iterator = text.bytes();
    while let Some(byte) = iterator.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let high = hex_value(iterator.next()?)?;
        let low = hex_value(iterator.next()?)?;
        bytes.push(high << 4 | low);
    }
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

const fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
