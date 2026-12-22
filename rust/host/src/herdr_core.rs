//! Herdr Core (`herdr-core`) terminal discovery, desktop tab layout parsing,
//! and live change subscription.
//!
//! Herdr's desktop core owns individual terminals (`t…`) and stores the desktop
//! app's space/tab split layout in its `herdr-app` document. Ghosthub lists
//! desktop tabs and standalone live terminals read-only and attaches through
//! ordinary `herdr-core attach <address>` clients.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::rex::{Direction, Layout, Split};

mod events;
pub use events::{Event, EventStream};

pub(crate) const PATH_MARKER: &str = "GHOSTHUB_HC_PATH";
pub(crate) const JSON_MARKER: &str = "GHOSTHUB_HC_JSON";
pub(crate) const DOC_MARKER: &str = "GHOSTHUB_HC_DOC";
pub(crate) const EVENTS_MARKER: &str = "GHOSTHUB_HC_EVENTS";

pub(crate) const DOCUMENT_REQUEST: &str =
    r#"{"jsonrpc":"2.0","id":1,"method":"doc.get","params":{"name":"herdr-app"}}"#;
pub(crate) const EVENTS_REQUEST: &str =
    r#"{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{}}"#;

pub(crate) const UNSET_COMMAND: &str = concat!(
    "unset HERDR_ENV HERDR_SESSION HERDR_SOCKET_PATH HERDR_CLIENT_SOCKET_PATH ",
    "HERDR_PANE_ID HERDR_TAB_ID HERDR_WORKSPACE_ID HERDR_BIN_PATH ",
    "HERDR_ACTIVE_WORKSPACE_ID HERDR_ACTIVE_TAB_ID HERDR_ACTIVE_PANE_ID ",
    "HERDR_ACTIVE_PANE_CWD HC_SESSION HC_SOCKET HC_TERMINAL_ID HC_TERMINAL_SOCKET"
);

/// Resolves `herdr-core` in the account's login environment. Exit 127 means
/// `herdr-core` is not installed.
pub(crate) const RESOLVE_SCRIPT: &str = concat!(
    "unset HERDR_ENV HERDR_SESSION HERDR_SOCKET_PATH HERDR_CLIENT_SOCKET_PATH ",
    "HERDR_PANE_ID HERDR_TAB_ID HERDR_WORKSPACE_ID HERDR_BIN_PATH ",
    "HERDR_ACTIVE_WORKSPACE_ID HERDR_ACTIVE_TAB_ID HERDR_ACTIVE_PANE_ID ",
    "HERDR_ACTIVE_PANE_CWD HC_SESSION HC_SOCKET HC_TERMINAL_ID HC_TERMINAL_SOCKET; ",
    "ghosthub_herdr_path=$(command -v herdr-core) || exit 127; ",
    "[ -n \"$ghosthub_herdr_path\" ] || exit 127; ",
    "case \"$ghosthub_herdr_path\" in /*) ;; *) exit 127 ;; esac; ",
    "[ -x \"$ghosthub_herdr_path\" ] || exit 127; ",
    "printf '%s\\n%s\\n' 'GHOSTHUB_HC_PATH' \"$ghosthub_herdr_path\""
);

/// One sidebar row representing either a Herdr desktop tab (`tab:…`) or a
/// standalone live Herdr Core terminal (`t…`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    pub address: String,
    pub title: String,
    pub detail: Option<String>,
    pub is_tab: bool,
}

/// One tab of the Herdr desktop app with its read-only split layout of live
/// terminals.
#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub address: String,
    pub name: String,
    pub space_name: String,
    pub layout: Layout,
}

/// Herdr Core terminals on one host together with the Herdr desktop app's tabs
/// that hold them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    /// One row per desktop tab (in document order), then one per live terminal
    /// not shown in any tab.
    pub rows: Vec<Row>,
    pub tabs: Vec<Tab>,
    /// Each live terminal's display name (`name ?? agent`) for pane headers.
    pub pane_names: BTreeMap<String, String>,
    /// Each live terminal's working directory (`cwd`) for pane headers.
    pub pane_directories: BTreeMap<String, String>,
}

/// A local Herdr Core terminal address (`t` + lowercase ASCII letters/digits).
#[must_use]
pub fn is_terminal_address(value: &str) -> bool {
    value.strip_prefix('t').is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

/// A Herdr desktop tab address (`tab:` + `[0-9A-Za-z_][0-9A-Za-z_-]*`).
#[must_use]
pub fn is_tab_address(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("tab:") else {
        return false;
    };
    let mut bytes = rest.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphanumeric() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(crate) enum ExecutableProbe {
    Available(String),
    Unavailable,
}

pub(crate) fn parse_executable(status: i32, stdout: &[u8]) -> Result<ExecutableProbe, String> {
    if status == 127 {
        return Ok(ExecutableProbe::Unavailable);
    }
    if status != 0 {
        return Err(format!(
            "Herdr Core executable probe exited with status {status}"
        ));
    }
    let stdout = std::str::from_utf8(stdout)
        .map_err(|_| "Herdr Core executable probe output is not UTF-8".to_owned())?;
    let mut lines = stdout.lines();
    let mut resolved = None;
    while let Some(line) = lines.next() {
        if line == PATH_MARKER {
            resolved = lines.next();
        }
    }
    let Some(path) = resolved.map(str::trim).filter(|path| path.starts_with('/')) else {
        return Ok(ExecutableProbe::Unavailable);
    };
    Ok(ExecutableProbe::Available(path.to_owned()))
}

/// Lists terminals with `herdr-core ls --json`, then reads the desktop app's
/// `herdr-app` layout document. A core that cannot read the document still
/// lists its live terminals.
#[must_use]
pub(crate) fn list_script(executable: &str) -> String {
    let exe = shell_quote(executable);
    let doc_req = shell_quote(DOCUMENT_REQUEST);
    format!(
        "{UNSET_COMMAND}; \
         printf '\\n%s\\n' '{JSON_MARKER}'; \
         {exe} ls --json || exit; \
         printf '\\n%s\\n' '{DOC_MARKER}'; \
         printf '%s\\n' {doc_req} | {exe} connect 2>/dev/null; \
         exit 0"
    )
}

/// Starts `herdr-core connect` for an event stream after emitting the framing
/// marker on its own line.
#[must_use]
pub(crate) fn control_script(executable: &str) -> String {
    let exe = shell_quote(executable);
    format!("{UNSET_COMMAND}; printf '\\n%s\\n' '{EVENTS_MARKER}'; exec {exe} connect")
}

/// Parse combined `list_script` stdout into tabs, sidebar rows, and pane metadata.
///
/// # Errors
///
/// Rejects missing markers, malformed terminal inventory JSON, invalid local
/// terminal addresses, or duplicate live terminal addresses.
pub fn parse_listing(stdout: &[u8]) -> Result<Listing, String> {
    let text = std::str::from_utf8(stdout)
        .map_err(|_| "Herdr Core inventory output is not UTF-8".to_owned())?;
    let mut lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let mut doc_reply = String::new();
    if let Some(doc_index) = lines.iter().rposition(|line| *line == DOC_MARKER) {
        doc_reply = lines[doc_index + 1..].join("\n");
        lines.truncate(doc_index);
    }
    let Some(json_index) = lines.iter().rposition(|line| *line == JSON_MARKER) else {
        return Err("Herdr Core inventory output missed its framing marker.".to_owned());
    };
    let json_payload = lines[json_index + 1..].join("\n");
    let inventory: Inventory = serde_json::from_str(&json_payload)
        .map_err(|_| "Herdr Core returned malformed terminal inventory JSON.".to_owned())?;

    let mut live: Vec<Terminal> = Vec::new();
    let mut live_addresses = BTreeSet::new();
    for terminal in inventory.terminals {
        // Core also reports its own remote machines (`machine/t…`). Ghosthub
        // discovers each configured host itself without adopting core's routes.
        if terminal.address.contains('/') || terminal.state != "live" {
            continue;
        }
        if !is_terminal_address(&terminal.address)
            || !live_addresses.insert(terminal.address.clone())
        {
            return Err("Herdr Core returned malformed terminal inventory JSON.".to_owned());
        }
        live.push(terminal);
    }

    let tabs = parse_layout_tabs(doc_reply.as_bytes(), &live_addresses);
    let in_tabs: BTreeSet<String> = tabs
        .iter()
        .flat_map(|tab| tab.layout.panes().into_iter().map(str::to_owned))
        .collect();

    let mut rows = Vec::with_capacity(tabs.len() + live.len());
    for tab in &tabs {
        rows.push(tab_row(
            &tab.address,
            &tab.name,
            &tab.space_name,
            tab.layout.panes().len(),
        ));
    }
    for terminal in &live {
        if in_tabs.contains(&terminal.address) {
            continue;
        }
        let title = non_blank(terminal.name.as_deref())
            .or_else(|| non_blank(terminal.where_label.as_deref()))
            .or_else(|| non_blank(terminal.agent.as_deref()))
            .unwrap_or(&terminal.address)
            .to_owned();
        let detail = (title != terminal.address).then(|| terminal.address.clone());
        rows.push(Row {
            address: terminal.address.clone(),
            title,
            detail,
            is_tab: false,
        });
    }

    let mut pane_names = BTreeMap::new();
    let mut pane_directories = BTreeMap::new();
    for terminal in live {
        if let Some(name) =
            non_blank(terminal.name.as_deref()).or_else(|| non_blank(terminal.agent.as_deref()))
        {
            pane_names.insert(terminal.address.clone(), name.to_owned());
        }
        if let Some(cwd) = non_blank(terminal.cwd.as_deref()) {
            pane_directories.insert(terminal.address, cwd.to_owned());
        }
    }

    Ok(Listing {
        rows,
        tabs,
        pane_names,
        pane_directories,
    })
}

/// Build a desktop tab's sidebar row: its name, then its space and pane count.
/// A tab without a name takes its space's name, which the detail then omits.
#[must_use]
pub fn tab_row(address: &str, name: &str, space_name: &str, pane_count: usize) -> Row {
    let count = if pane_count == 1 {
        "1 pane".to_owned()
    } else {
        format!("{pane_count} panes")
    };
    let title = non_blank(Some(name))
        .or_else(|| non_blank(Some(space_name)))
        .unwrap_or(address)
        .to_owned();
    let space = non_blank(Some(space_name)).filter(|space| *space != title);
    let detail = match space {
        Some(space) => format!("{space} · {count}"),
        None => count,
    };
    Row {
        address: address.to_owned(),
        title,
        detail: Some(detail),
        is_tab: true,
    }
}

fn non_blank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn shell_quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            quoted.push_str("'\"'\"'");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

#[derive(Deserialize)]
struct Inventory {
    terminals: Vec<Terminal>,
}

#[derive(Deserialize)]
struct Terminal {
    address: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default, rename = "where")]
    where_label: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    state: String,
}

#[derive(Deserialize)]
struct DocReply {
    result: Option<DocResult>,
}

#[derive(Deserialize)]
struct DocResult {
    value: Option<DocValue>,
}

#[derive(Deserialize)]
struct DocValue {
    #[serde(default)]
    spaces: Vec<DocSpace>,
}

#[derive(Deserialize)]
struct DocSpace {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    tabs: Vec<DocTab>,
}

#[derive(Deserialize)]
struct DocTab {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    root: Option<DocNode>,
}

#[derive(Deserialize)]
struct DocNode {
    #[serde(default)]
    id: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    children: Option<Vec<DocNode>>,
    #[serde(default)]
    content: Option<DocContent>,
    #[serde(default)]
    size: Option<DocSize>,
    #[serde(default)]
    hidden: Option<bool>,
    #[serde(default)]
    active: Option<String>,
}

#[derive(Deserialize)]
struct DocContent {
    #[serde(default)]
    terminal: Option<String>,
}

#[derive(Deserialize)]
struct DocSize {
    #[serde(default)]
    weight: Option<f64>,
}

fn parse_layout_tabs(reply: &[u8], live: &BTreeSet<String>) -> Vec<Tab> {
    let Ok(reply) = serde_json::from_slice::<DocReply>(reply) else {
        return Vec::new();
    };
    let Some(document) = reply.result.and_then(|r| r.value) else {
        return Vec::new();
    };
    let mut tabs = Vec::new();
    for space in document.spaces {
        let space_name = space.name.unwrap_or_default();
        for tab in space.tabs {
            let address = format!("tab:{}", tab.id);
            if !is_tab_address(&address) {
                continue;
            }
            let mut seen_panes = BTreeSet::new();
            let Some(layout) = tab
                .root
                .and_then(|root| root.into_layout(live, &mut seen_panes))
            else {
                continue;
            };
            tabs.push(Tab {
                address,
                name: tab.name.unwrap_or_default(),
                space_name: space_name.clone(),
                layout,
            });
        }
    }
    tabs
}

impl DocNode {
    fn weight(&self) -> f64 {
        match self.size.as_ref().and_then(|s| s.weight) {
            Some(weight) if weight > 0.0 && weight.is_finite() => weight,
            _ => 1.0,
        }
    }

    fn into_layout(
        self,
        live: &BTreeSet<String>,
        seen_panes: &mut BTreeSet<String>,
    ) -> Option<Layout> {
        if self.hidden == Some(true) {
            return None;
        }
        match self.kind.as_str() {
            "block" => {
                let terminal = self.content.and_then(|c| c.terminal)?;
                if !live.contains(&terminal) || !seen_panes.insert(terminal.clone()) {
                    return None;
                }
                Some(Layout::Pane { block_id: terminal })
            }
            "stack" => {
                let mut children: Vec<DocNode> = self
                    .children
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|child| child.hidden != Some(true))
                    .collect();
                let active_idx = self.active.as_deref().and_then(|active| {
                    children
                        .iter()
                        .position(|child| child.id.as_deref() == Some(active))
                });
                let shown = match active_idx {
                    Some(index) => Some(children.swap_remove(index)),
                    None => children.into_iter().next(),
                };
                shown.and_then(|child| child.into_layout(live, seen_panes))
            }
            "row" | "column" => {
                let direction = if self.kind == "row" {
                    Direction::Horizontal
                } else {
                    Direction::Vertical
                };
                let id = self.id.unwrap_or_default();
                let mut parts = Vec::new();
                for child in self.children.unwrap_or_default() {
                    let weight = child.weight();
                    if let Some(layout) = child.into_layout(live, seen_panes) {
                        parts.push((layout, weight));
                    }
                }
                nest_layout(&parts, &id, direction, 0)
            }
            _ => None,
        }
    }
}

fn nest_layout(
    parts: &[(Layout, f64)],
    id: &str,
    direction: Direction,
    index: usize,
) -> Option<Layout> {
    let (first_layout, first_weight) = parts.first()?;
    let rest = &parts[1..];
    let Some(second) = nest_layout(rest, id, direction, index + 1) else {
        return Some(first_layout.clone());
    };
    let total: f64 = parts.iter().map(|(_, weight)| *weight).sum();
    let ratio = (first_weight / total).clamp(0.05, 0.95);
    Some(Layout::Split {
        split: Box::new(Split {
            split_id: format!("{id}#{index}"),
            direction,
            ratio,
            before: first_layout.clone(),
            after: second,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_local_terminal_and_tab_addresses() {
        for valid in ["t0", "t7", "t1a9z"] {
            assert!(is_terminal_address(valid), "{valid}");
        }
        for invalid in [
            "",
            "t",
            "T1",
            "t-1",
            "t_1",
            "remote/t1",
            "tab:abc",
            "--flag",
        ] {
            assert!(!is_terminal_address(invalid), "{invalid}");
        }
        for valid in ["tab:t1", "tab:tb3f9a", "tab:A_1-b"] {
            assert!(is_tab_address(valid), "{valid}");
        }
        for invalid in ["", "tab:", "tab:-bad", "tab:a/b", "tab:a b", "t7", "--flag"] {
            assert!(!is_tab_address(invalid), "{invalid}");
        }
    }

    #[test]
    fn executable_probe_uses_last_marker_and_requires_absolute_path() {
        assert!(matches!(
            parse_executable(0, b"motd\nGHOSTHUB_HC_PATH\n/usr/local/bin/herdr-core\n"),
            Ok(ExecutableProbe::Available(path)) if path == "/usr/local/bin/herdr-core"
        ));
        assert!(matches!(
            parse_executable(0, b"GHOSTHUB_HC_PATH\nrelative/herdr-core\n"),
            Ok(ExecutableProbe::Unavailable)
        ));
        assert!(matches!(
            parse_executable(127, b""),
            Ok(ExecutableProbe::Unavailable)
        ));
        assert!(parse_executable(2, b"").is_err());
    }

    #[test]
    fn listing_groups_desktop_tabs_and_preserves_standalone_terminals() {
        let stdout = concat!(
            "welcome\n",
            "GHOSTHUB_HC_JSON\n",
            r#"{"terminals":[
                {"address":"t1","name":"editor","cwd":"/src/app","state":"live"},
                {"address":"t2","agent":"codex","cwd":"/src/app","state":"live"},
                {"address":"t3","where":"ops / logs","state":"live"},
                {"address":"t4","state":"live"},
                {"address":"t5","name":"exited","state":"exited"},
                {"address":"builder/t9","name":"remote","state":"live"}
            ]}"#,
            "\n",
            "GHOSTHUB_HC_DOC\n",
            r#"{"jsonrpc":"2.0","id":1,"result":{"value":{"spaces":[
                {"name":"Work","tabs":[
                    {"id":"main","name":"Dev","root":{
                        "id":"r1","type":"row","children":[
                            {"type":"block","content":{"terminal":"t1"},"size":{"weight":2}},
                            {"type":"block","content":{"terminal":"t2"},"size":{"weight":1}},
                            {"type":"block","content":{"terminal":"t5"}}
                        ]
                    }},
                    {"id":"empty","name":"Notes","root":{
                        "type":"block","content":{}
                    }}
                ]}
            ]}}}"#,
            "\n"
        );
        let listing = parse_listing(stdout.as_bytes()).expect("valid listing");
        assert_eq!(listing.tabs.len(), 1);
        assert_eq!(listing.tabs[0].address, "tab:main");
        assert_eq!(listing.tabs[0].layout.panes(), vec!["t1", "t2"]);
        if let Layout::Split { split } = &listing.tabs[0].layout {
            assert_eq!(split.direction, Direction::Horizontal);
            assert!((split.ratio - (2.0 / 3.0)).abs() < 1e-6);
        } else {
            panic!("expected horizontal split");
        }
        assert_eq!(
            listing.rows,
            vec![
                Row {
                    address: "tab:main".to_owned(),
                    title: "Dev".to_owned(),
                    detail: Some("Work · 2 panes".to_owned()),
                    is_tab: true,
                },
                Row {
                    address: "t3".to_owned(),
                    title: "ops / logs".to_owned(),
                    detail: Some("t3".to_owned()),
                    is_tab: false,
                },
                Row {
                    address: "t4".to_owned(),
                    title: "t4".to_owned(),
                    detail: None,
                    is_tab: false,
                },
            ]
        );
        assert_eq!(
            listing.pane_names.get("t1").map(String::as_str),
            Some("editor")
        );
        assert_eq!(
            listing.pane_names.get("t2").map(String::as_str),
            Some("codex")
        );
        assert_eq!(
            listing.pane_directories.get("t1").map(String::as_str),
            Some("/src/app")
        );
    }

    #[test]
    fn layout_handles_stacks_hidden_nodes_and_nested_columns() {
        let stdout = concat!(
            "GHOSTHUB_HC_JSON\n",
            r#"{"terminals":[
                {"address":"t1","name":"one","state":"live"},
                {"address":"t2","name":"two","state":"live"},
                {"address":"t3","name":"three","state":"live"},
                {"address":"t4","name":"hidden","state":"live"}
            ]}"#,
            "\n",
            "GHOSTHUB_HC_DOC\n",
            r#"{"jsonrpc":"2.0","id":1,"result":{"value":{"spaces":[
                {"name":"Solo","tabs":[
                    {"id":"s1","name":"","root":{
                        "id":"c1","type":"column","children":[
                            {"type":"stack","active":"b2","children":[
                                {"id":"b1","type":"block","content":{"terminal":"t1"}},
                                {"id":"b2","type":"block","content":{"terminal":"t2"}}
                            ]},
                            {"type":"block","content":{"terminal":"t3"}},
                            {"type":"block","hidden":true,"content":{"terminal":"t4"}}
                        ]
                    }}
                ]}
            ]}}}"#,
            "\n"
        );
        let listing = parse_listing(stdout.as_bytes()).expect("valid listing");
        assert_eq!(listing.tabs.len(), 1);
        assert_eq!(listing.tabs[0].layout.panes(), vec!["t2", "t3"]);
        // Unnamed tab takes its space name and omits duplicate space in detail.
        assert_eq!(listing.rows[0].title, "Solo");
        assert_eq!(listing.rows[0].detail.as_deref(), Some("2 panes"));
        // Terminals hidden or inactive in stack remain standalone rows.
        let standalone: Vec<&str> = listing.rows[1..]
            .iter()
            .map(|r| r.address.as_str())
            .collect();
        assert_eq!(standalone, vec!["t1", "t4"]);
    }

    #[test]
    fn unreadable_document_falls_back_to_standalone_rows() {
        let stdout = concat!(
            "GHOSTHUB_HC_JSON\n",
            r#"{"terminals":[{"address":"t7","name":"shell","state":"live"}]}"#,
            "\n",
            "GHOSTHUB_HC_DOC\n",
            "not json\n"
        );
        let listing = parse_listing(stdout.as_bytes()).expect("fallback listing");
        assert!(listing.tabs.is_empty());
        assert_eq!(listing.rows.len(), 1);
        assert_eq!(listing.rows[0].address, "t7");
        assert_eq!(listing.rows[0].title, "shell");
        assert_eq!(listing.rows[0].detail.as_deref(), Some("t7"));
    }

    #[test]
    fn rejects_duplicate_or_invalid_live_addresses() {
        let dup = concat!(
            "GHOSTHUB_HC_JSON\n",
            r#"{"terminals":[
                {"address":"t1","state":"live"},
                {"address":"t1","state":"live"}
            ]}"#,
            "\n"
        );
        assert!(parse_listing(dup.as_bytes()).is_err());

        let bad = concat!(
            "GHOSTHUB_HC_JSON\n",
            r#"{"terminals":[{"address":"--flag","state":"live"}]}"#,
            "\n"
        );
        assert!(parse_listing(bad.as_bytes()).is_err());
    }
}
