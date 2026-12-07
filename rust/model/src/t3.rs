//! Pure domain models, ranking, and navigation policy for T3 Code threads.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// A T3 Code provider/model pair used when creating threads.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct T3ModelSelection {
    pub instance_id: String,
    pub model: String,
}

impl T3ModelSelection {
    #[must_use]
    pub fn new(instance_id: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            instance_id: instance_id.into(),
            model: model.into(),
        }
    }
}

/// A project registered on a T3 Code server.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct T3ProjectSummary {
    pub id: String,
    pub title: String,
    pub workspace_root: String,
    pub default_model_selection: Option<T3ModelSelection>,
    pub updated_at: Option<String>,
}

impl T3ProjectSummary {
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        title: Option<&str>,
        workspace_root: impl Into<String>,
        default_model_selection: Option<T3ModelSelection>,
        updated_at: Option<String>,
    ) -> Self {
        let id = id.into();
        let workspace_root = workspace_root.into().trim().to_owned();
        let resolved_title = trim_nonempty(title).map_or_else(
            || last_path_component(&workspace_root).map_or_else(|| id.clone(), str::to_owned),
            str::to_owned,
        );
        Self {
            id,
            title: resolved_title,
            workspace_root,
            default_model_selection,
            updated_at,
        }
    }
}

/// A T3 Code thread discovered from a T3 Code server.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // Matches T3 Code's independent thread status flags.
pub struct T3ThreadSummary {
    pub environment_id: String,
    pub thread_id: String,
    /// Display text; never identity.
    pub title: String,
    pub project_name: Option<String>,
    pub server_origin: String,
    pub is_pinned: bool,
    pub is_settled: bool,
    pub is_snoozed: bool,
    pub is_running: bool,
    pub needs_approval: bool,
    pub pull_request_count: usize,
    pub branch: Option<String>,
    pub updated_at: Option<String>,
    pub is_imported: bool,
    pub is_offline: bool,
}

impl T3ThreadSummary {
    #[must_use]
    pub fn new(
        environment_id: impl Into<String>,
        thread_id: impl Into<String>,
        title: Option<&str>,
        project_name: Option<&str>,
        server_origin: impl Into<String>,
    ) -> Self {
        let thread_id = thread_id.into();
        let resolved_title = trim_nonempty(title).map_or_else(|| thread_id.clone(), str::to_owned);
        Self {
            environment_id: environment_id.into(),
            thread_id,
            title: resolved_title,
            project_name: trim_nonempty(project_name).map(str::to_owned),
            server_origin: server_origin.into(),
            is_pinned: false,
            is_settled: false,
            is_snoozed: false,
            is_running: false,
            needs_approval: false,
            pull_request_count: 0,
            branch: None,
            updated_at: None,
            is_imported: false,
            is_offline: false,
        }
    }

    #[must_use]
    pub fn detail(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(project_name) = &self.project_name {
            parts.push(project_name.clone());
        }
        if self.pull_request_count > 0 {
            if self.pull_request_count == 1 {
                parts.push("1 PR".to_owned());
            } else {
                parts.push(format!("{} PRs", self.pull_request_count));
            }
        }
        if self.is_offline {
            parts.push("offline".to_owned());
        } else if self.needs_approval {
            parts.push("needs input".to_owned());
        } else if self.is_running {
            parts.push("running".to_owned());
        } else if self.is_snoozed {
            parts.push("snoozed".to_owned());
        } else if self.is_pinned {
            parts.push("pinned".to_owned());
        } else if self.is_settled {
            parts.push("settled".to_owned());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// Whether this thread is actively working or waiting for user input.
    #[must_use]
    pub const fn needs_attention_or_working(&self) -> bool {
        !self.is_offline && !self.is_settled && (self.needs_approval || self.is_running)
    }

    /// Whether this thread is active in T3 Code (unsettled, snoozed, working,
    /// or needing input) and should appear in the "Active & watched" sidebar mode.
    #[must_use]
    pub const fn is_sidebar_active(&self) -> bool {
        !self.is_offline
            && (!self.is_settled || self.is_snoozed || self.is_running || self.needs_approval)
    }

    /// Encodes the route path `/<environment_id>/<thread_id>` for a T3 Code thread.
    #[must_use]
    pub fn encoded_thread_path(environment_id: &str, thread_id: &str) -> String {
        format!(
            "/{}/{}",
            percent_encode_path_segment(environment_id),
            percent_encode_path_segment(thread_id)
        )
    }

    /// Direct URL for this thread on a given loopback server origin.
    #[must_use]
    pub fn thread_url_for_origin(
        origin: &str,
        environment_id: &str,
        thread_id: &str,
    ) -> Option<String> {
        let parsed = parse_origin_parts(origin)?;
        let encoded_path = Self::encoded_thread_path(environment_id, thread_id);
        Some(format!("{}{encoded_path}", parsed.origin_string()))
    }

    /// Direct URL for this thread on its last observed server origin.
    #[must_use]
    pub fn thread_url(&self) -> Option<String> {
        Self::thread_url_for_origin(&self.server_origin, &self.environment_id, &self.thread_id)
    }

    #[must_use]
    pub fn matches(&self, selection: &T3ThreadSelection) -> bool {
        self.environment_id == selection.environment_id && self.thread_id == selection.thread_id
    }
}

/// Durable identity for a selected T3 Code thread inside Ghosthub.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct T3ThreadSelection {
    pub host_id: String,
    pub environment_id: String,
    pub thread_id: String,
}

impl T3ThreadSelection {
    #[must_use]
    pub fn new(
        host_id: impl Into<String>,
        environment_id: impl Into<String>,
        thread_id: impl Into<String>,
    ) -> Self {
        Self {
            host_id: host_id.into(),
            environment_id: environment_id.into(),
            thread_id: thread_id.into(),
        }
    }

    #[must_use]
    pub fn id(&self) -> String {
        format!(
            "t3:{}:{}:{}",
            self.host_id, self.environment_id, self.thread_id
        )
    }
}

/// Durable identity and cached display metadata for a T3 Code thread pinned to
/// Ghosthub's sidebar watchlist.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct WatchedT3Thread {
    pub host_key: String,
    pub environment_id: String,
    pub thread_id: String,
    pub title: String,
    pub project_name: Option<String>,
    pub branch: Option<String>,
    /// ISO-8601 UTC timestamp string (e.g. `2026-12-07T01:00:00Z`).
    pub last_opened_at: String,
}

impl WatchedT3Thread {
    #[must_use]
    pub fn new(
        host_key: &str,
        environment_id: impl Into<String>,
        thread_id: impl Into<String>,
        title: &str,
        project_name: Option<&str>,
        branch: Option<&str>,
        last_opened_at: impl Into<String>,
    ) -> Self {
        let thread_id = thread_id.into();
        let resolved_title =
            trim_nonempty(Some(title)).map_or_else(|| thread_id.clone(), str::to_owned);
        Self {
            host_key: normalize_host_key(host_key),
            environment_id: environment_id.into(),
            thread_id,
            title: resolved_title,
            project_name: trim_nonempty(project_name).map(str::to_owned),
            branch: trim_nonempty(branch).map(str::to_owned),
            last_opened_at: last_opened_at.into(),
        }
    }

    #[must_use]
    pub fn matches(&self, host_key: &str, environment_id: &str, thread_id: &str) -> bool {
        self.host_key == normalize_host_key(host_key)
            && self.environment_id == environment_id
            && self.thread_id == thread_id
    }

    /// Projects this watched entry into a sidebar `T3ThreadSummary`, enriching
    /// it with live catalog fields when the host is reachable or preserving a
    /// dimmed offline row when the host or server is unavailable.
    #[must_use]
    pub fn sidebar_summary(
        &self,
        live_match: Option<&T3ThreadSummary>,
        host_is_online: bool,
    ) -> T3ThreadSummary {
        if let Some(live) = live_match {
            let mut summary = live.clone();
            if summary.project_name.is_none() {
                summary.project_name.clone_from(&self.project_name);
            }
            if summary.branch.is_none() {
                summary.branch.clone_from(&self.branch);
            }
            summary.is_offline = !host_is_online;
            return summary;
        }
        let mut summary = T3ThreadSummary::new(
            self.environment_id.clone(),
            self.thread_id.clone(),
            Some(&self.title),
            self.project_name.as_deref(),
            "",
        );
        summary.branch.clone_from(&self.branch);
        summary.is_imported = self.thread_id.starts_with("import:");
        summary.is_offline = !host_is_online;
        summary
    }
}

/// Server-side search hit returned by T3 Code's `orchestration.searchThreads`.
#[derive(Clone, Debug, PartialEq)]
pub struct T3ServerSearchHit {
    pub host_id: String,
    pub host_key: String,
    pub host_name: String,
    pub environment_id: String,
    pub thread_id: String,
    pub title: Option<String>,
    pub project_name: Option<String>,
    pub snippet: Option<String>,
    pub message_created_at: Option<String>,
    pub quality: f64,
    pub hits: usize,
}

/// Result of querying online T3 Code hosts for full-text message matches.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct T3ServerSearchResult {
    pub hits: Vec<T3ServerSearchHit>,
    pub failed_host_names: Vec<String>,
}

/// Section header for rows in the cross-host T3 Thread Finder.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum T3ThreadFinderSection {
    Active,
    Recent,
    Matches,
}

impl T3ThreadFinderSection {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Active => "Active & Needs Input",
            Self::Recent => "Recent",
            Self::Matches => "Matches",
        }
    }
}

/// One row displayed in the cross-host T3 Thread Finder popover.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct T3ThreadFinderItem {
    pub host_id: String,
    pub host_key: String,
    pub host_name: String,
    pub thread: T3ThreadSummary,
    pub is_watched: bool,
    pub last_opened_at: Option<String>,
    pub match_snippet: Option<String>,
    pub section: T3ThreadFinderSection,
}

impl T3ThreadFinderItem {
    #[must_use]
    pub fn id(&self) -> String {
        format!(
            "{}:{}:{}",
            self.host_id, self.thread.environment_id, self.thread.thread_id
        )
    }

    #[must_use]
    pub fn selection(&self) -> T3ThreadSelection {
        T3ThreadSelection::new(
            self.host_id.clone(),
            self.thread.environment_id.clone(),
            self.thread.thread_id.clone(),
        )
    }
}

/// One host's cached thread catalog input to the cross-host T3 Thread Finder.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct T3HostCatalog {
    pub host_id: String,
    pub host_key: String,
    pub host_name: String,
    pub threads: Vec<T3ThreadSummary>,
    pub is_online: bool,
}

/// Pure cross-host ranking and search model for the T3 Thread Finder popover.
pub struct T3ThreadFinderModel;

impl T3ThreadFinderModel {
    pub const DEFAULT_RECENT_LIMIT: usize = 20;
    pub const DEFAULT_SEARCH_LIMIT: usize = 50;

    #[must_use]
    pub fn items(
        catalogs: &[T3HostCatalog],
        watched: &[WatchedT3Thread],
        query: &str,
        server_hits: &[T3ServerSearchHit],
        recent_limit: usize,
        search_limit: usize,
    ) -> Vec<T3ThreadFinderItem> {
        let mut watched_by_key: HashMap<String, &WatchedT3Thread> = HashMap::new();
        for entry in watched {
            let key = identity_key(&entry.host_key, &entry.environment_id, &entry.thread_id);
            watched_by_key
                .entry(key)
                .and_modify(|existing| {
                    if entry.last_opened_at > existing.last_opened_at {
                        *existing = entry;
                    }
                })
                .or_insert(entry);
        }

        let mut catalog_entries: Vec<(&T3HostCatalog, T3ThreadSummary)> = Vec::new();
        let mut catalog_by_key: HashMap<String, (&T3HostCatalog, T3ThreadSummary)> = HashMap::new();
        for catalog in catalogs {
            for thread in &catalog.threads {
                let key =
                    identity_key(&catalog.host_key, &thread.environment_id, &thread.thread_id);
                if catalog_by_key.contains_key(&key) {
                    continue;
                }
                let mut normalized = thread.clone();
                if !catalog.is_online {
                    normalized.is_offline = true;
                    normalized.is_running = false;
                    normalized.needs_approval = false;
                }
                catalog_by_key.insert(key, (catalog, normalized.clone()));
                catalog_entries.push((catalog, normalized));
            }
        }

        let mut catalog_by_host_key: HashMap<String, &T3HostCatalog> = HashMap::new();
        for catalog in catalogs {
            catalog_by_host_key
                .entry(normalize_host_key(&catalog.host_key))
                .or_insert(catalog);
        }

        // Include watched threads on offline hosts so users can still see and
        // filter them when searching.
        for entry in watched {
            let key = identity_key(&entry.host_key, &entry.environment_id, &entry.thread_id);
            if catalog_by_key.contains_key(&key) {
                continue;
            }
            let Some(host_catalog) = catalog_by_host_key.get(&normalize_host_key(&entry.host_key))
            else {
                continue;
            };
            let summary = entry.sidebar_summary(None, host_catalog.is_online);
            catalog_by_key.insert(key, (*host_catalog, summary.clone()));
            catalog_entries.push((*host_catalog, summary));
        }

        let trimmed_query = query.trim();
        if trimmed_query.is_empty() {
            return Self::default_items(&catalog_entries, &watched_by_key, recent_limit);
        }

        Self::search_items(
            trimmed_query,
            &catalog_entries,
            &catalog_by_key,
            &catalog_by_host_key,
            &watched_by_key,
            server_hits,
            search_limit,
        )
    }

    /// Counts unwatched threads across all hosts that are actively running or
    /// waiting for user input.
    #[must_use]
    pub fn unwatched_attention_count(
        catalogs: &[T3HostCatalog],
        watched: &[WatchedT3Thread],
    ) -> usize {
        let watched_keys: HashSet<String> = watched
            .iter()
            .map(|entry| identity_key(&entry.host_key, &entry.environment_id, &entry.thread_id))
            .collect();
        let mut count = 0;
        for catalog in catalogs.iter().filter(|catalog| catalog.is_online) {
            for thread in catalog
                .threads
                .iter()
                .filter(|thread| thread.needs_attention_or_working())
            {
                let key =
                    identity_key(&catalog.host_key, &thread.environment_id, &thread.thread_id);
                if !watched_keys.contains(&key) {
                    count += 1;
                }
            }
        }
        count
    }

    fn default_items(
        catalog_entries: &[(&T3HostCatalog, T3ThreadSummary)],
        watched_by_key: &HashMap<String, &WatchedT3Thread>,
        recent_limit: usize,
    ) -> Vec<T3ThreadFinderItem> {
        let mut active_items = Vec::new();
        let mut recent_candidates = Vec::new();

        for (catalog, thread) in catalog_entries {
            let key = identity_key(&catalog.host_key, &thread.environment_id, &thread.thread_id);
            let watched_entry = watched_by_key.get(&key).copied();
            if thread.needs_attention_or_working() {
                active_items.push(T3ThreadFinderItem {
                    host_id: catalog.host_id.clone(),
                    host_key: catalog.host_key.clone(),
                    host_name: catalog.host_name.clone(),
                    thread: thread.clone(),
                    is_watched: watched_entry.is_some(),
                    last_opened_at: watched_entry.map(|entry| entry.last_opened_at.clone()),
                    match_snippet: None,
                    section: T3ThreadFinderSection::Active,
                });
            } else if watched_entry.is_some() || !thread.is_imported || !thread.is_settled {
                recent_candidates.push(T3ThreadFinderItem {
                    host_id: catalog.host_id.clone(),
                    host_key: catalog.host_key.clone(),
                    host_name: catalog.host_name.clone(),
                    thread: thread.clone(),
                    is_watched: watched_entry.is_some(),
                    last_opened_at: watched_entry.map(|entry| entry.last_opened_at.clone()),
                    match_snippet: None,
                    section: T3ThreadFinderSection::Recent,
                });
            }
        }

        active_items.sort_by(|lhs, rhs| {
            rhs.thread
                .needs_approval
                .cmp(&lhs.thread.needs_approval)
                .then_with(|| rhs.thread.is_running.cmp(&lhs.thread.is_running))
                .then_with(|| recency_key(rhs).cmp(recency_key(lhs)))
        });

        recent_candidates.sort_by(|lhs, rhs| {
            rhs.last_opened_at
                .is_some()
                .cmp(&lhs.last_opened_at.is_some())
                .then_with(|| rhs.last_opened_at.cmp(&lhs.last_opened_at))
                .then_with(|| lhs.thread.is_settled.cmp(&rhs.thread.is_settled))
                .then_with(|| rhs.thread.is_pinned.cmp(&lhs.thread.is_pinned))
                .then_with(|| recency_key(rhs).cmp(recency_key(lhs)))
        });

        active_items.extend(recent_candidates.into_iter().take(recent_limit));
        active_items
    }

    #[allow(clippy::too_many_lines)]
    fn search_items(
        query: &str,
        catalog_entries: &[(&T3HostCatalog, T3ThreadSummary)],
        catalog_by_key: &HashMap<String, (&T3HostCatalog, T3ThreadSummary)>,
        catalog_by_host_key: &HashMap<String, &T3HostCatalog>,
        watched_by_key: &HashMap<String, &WatchedT3Thread>,
        server_hits: &[T3ServerSearchHit],
        limit: usize,
    ) -> Vec<T3ThreadFinderItem> {
        let lowered_query = query.to_lowercase();
        let tokens: Vec<&str> = lowered_query.split_whitespace().collect();
        if tokens.is_empty() {
            return Vec::new();
        }

        let mut scored_by_key: HashMap<String, (i64, T3ThreadFinderItem)> = HashMap::new();

        for (catalog, thread) in catalog_entries {
            let score = local_match_score(&tokens, &lowered_query, &catalog.host_name, thread);
            if score <= 0 {
                continue;
            }
            let key = identity_key(&catalog.host_key, &thread.environment_id, &thread.thread_id);
            let watched_entry = watched_by_key.get(&key).copied();
            let item = T3ThreadFinderItem {
                host_id: catalog.host_id.clone(),
                host_key: catalog.host_key.clone(),
                host_name: catalog.host_name.clone(),
                thread: thread.clone(),
                is_watched: watched_entry.is_some(),
                last_opened_at: watched_entry.map(|entry| entry.last_opened_at.clone()),
                match_snippet: None,
                section: T3ThreadFinderSection::Matches,
            };
            scored_by_key.insert(key, (score, item));
        }

        for hit in server_hits {
            let key = identity_key(&hit.host_key, &hit.environment_id, &hit.thread_id);
            let watched_entry = watched_by_key.get(&key).copied();
            let quality_points = quality_score(hit.quality);
            if let Some((existing_score, existing_item)) = scored_by_key.get_mut(&key) {
                if existing_item.match_snippet.is_none()
                    && let Some(snippet) = hit.snippet.as_deref().filter(|value| !value.is_empty())
                {
                    existing_item.match_snippet = Some(snippet.to_owned());
                }
                *existing_score = (*existing_score).max(200 + quality_points);
                continue;
            }

            let catalog_match = catalog_by_key.get(&key);
            let host_catalog = catalog_match.map(|(catalog, _)| *catalog).or_else(|| {
                catalog_by_host_key
                    .get(&normalize_host_key(&hit.host_key))
                    .copied()
            });
            let thread = catalog_match.map_or_else(
                || {
                    let mut summary = T3ThreadSummary::new(
                        hit.environment_id.clone(),
                        hit.thread_id.clone(),
                        hit.title.as_deref(),
                        hit.project_name.as_deref(),
                        "",
                    );
                    summary.is_settled = true;
                    summary.updated_at.clone_from(&hit.message_created_at);
                    summary.is_imported = hit.thread_id.starts_with("import:");
                    summary.is_offline = !host_catalog.is_none_or(|catalog| catalog.is_online);
                    summary
                },
                |(_, summary)| summary.clone(),
            );
            let item = T3ThreadFinderItem {
                host_id: host_catalog
                    .map_or_else(|| hit.host_id.clone(), |catalog| catalog.host_id.clone()),
                host_key: host_catalog
                    .map_or_else(|| hit.host_key.clone(), |catalog| catalog.host_key.clone()),
                host_name: host_catalog.map_or_else(
                    || hit.host_name.clone(),
                    |catalog| catalog.host_name.clone(),
                ),
                thread,
                is_watched: watched_entry.is_some(),
                last_opened_at: watched_entry.map(|entry| entry.last_opened_at.clone()),
                match_snippet: hit.snippet.clone(),
                section: T3ThreadFinderSection::Matches,
            };
            let hit_bonus = i64::try_from(hit.hits.min(20)).unwrap_or(20);
            let server_score = 150 + quality_points + hit_bonus;
            scored_by_key.insert(key, (server_score, item));
        }

        let mut sorted: Vec<(i64, T3ThreadFinderItem)> = scored_by_key.into_values().collect();
        sorted.sort_by(|lhs, rhs| {
            rhs.0
                .cmp(&lhs.0)
                .then_with(|| {
                    rhs.1
                        .thread
                        .needs_attention_or_working()
                        .cmp(&lhs.1.thread.needs_attention_or_working())
                })
                .then_with(|| lhs.1.thread.is_settled.cmp(&rhs.1.thread.is_settled))
                .then_with(|| recency_key(&rhs.1).cmp(recency_key(&lhs.1)))
                .then_with(|| lhs.1.id().cmp(&rhs.1.id()))
        });

        sorted
            .into_iter()
            .take(limit)
            .map(|(_, item)| item)
            .collect()
    }
}

/// Pure navigation policy for embedded or external T3 Code thread views.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum T3NavigationAction {
    Allow,
    Cancel,
    OpenExternal(String),
    TriggerRepair,
}

pub struct T3ThreadNavigationPolicy;

impl T3ThreadNavigationPolicy {
    #[must_use]
    pub fn navigation_decision(
        target_url: Option<&str>,
        server_origin: Option<&str>,
        is_main_frame: bool,
        is_link_activated: bool,
    ) -> T3NavigationAction {
        let Some(target_url) = target_url else {
            return T3NavigationAction::Cancel;
        };
        let Some(scheme) = url_scheme(target_url) else {
            return T3NavigationAction::Cancel;
        };

        if !is_main_frame {
            if !matches!(
                scheme.as_str(),
                "http" | "https" | "about" | "blob" | "data"
            ) {
                return T3NavigationAction::Cancel;
            }
            // Never allow a subframe to hit a different loopback port (cookies
            // are scoped by hostname independent of port), and fail closed on
            // malformed or userinfo-bearing http(s) URLs.
            if matches!(scheme.as_str(), "http" | "https")
                && (parse_origin_parts(target_url).is_none()
                    || (is_loopback_origin_str(target_url)
                        && !Self::is_same_origin(target_url, server_origin)))
            {
                return T3NavigationAction::Cancel;
            }
            return T3NavigationAction::Allow;
        }

        if Self::is_same_origin(target_url, server_origin) {
            if url_path(target_url) == "/pair" {
                return T3NavigationAction::TriggerRepair;
            }
            return T3NavigationAction::Allow;
        }

        if is_link_activated && matches!(scheme.as_str(), "http" | "https") {
            return T3NavigationAction::OpenExternal(target_url.to_owned());
        }
        T3NavigationAction::Cancel
    }

    #[must_use]
    pub fn popup_decision(target_url: Option<&str>) -> T3NavigationAction {
        let Some(target_url) = target_url else {
            return T3NavigationAction::Cancel;
        };
        let Some(scheme) = url_scheme(target_url) else {
            return T3NavigationAction::Cancel;
        };
        if matches!(scheme.as_str(), "http" | "https") {
            T3NavigationAction::OpenExternal(target_url.to_owned())
        } else {
            T3NavigationAction::Cancel
        }
    }

    #[must_use]
    pub fn is_pairing_url(url: Option<&str>, server_origin: Option<&str>) -> bool {
        url.is_some_and(|candidate| {
            Self::is_same_origin(candidate, server_origin) && url_path(candidate) == "/pair"
        })
    }

    /// Returns the thread ID when `url` is T3 Code's route for a thread in
    /// `environment_id` on this server (`/<environment_id>/<thread_id>`).
    #[must_use]
    pub fn thread_id_in_route_url(
        url: Option<&str>,
        server_origin: Option<&str>,
        environment_id: &str,
    ) -> Option<String> {
        let url = url?;
        if environment_id.is_empty() || !Self::is_same_origin(url, server_origin) {
            return None;
        }
        let encoded_path = url_path(url);
        let segments: Vec<&str> = encoded_path.split('/').collect();
        if segments.len() != 3 || !segments[0].is_empty() {
            return None;
        }
        let decoded_env = percent_decode(segments[1])?;
        if decoded_env != environment_id {
            return None;
        }
        let thread_id = percent_decode(segments[2])?;
        if thread_id.is_empty() {
            return None;
        }
        Some(thread_id)
    }

    #[must_use]
    pub fn is_same_origin(url: &str, server_origin: Option<&str>) -> bool {
        let Some(server_origin) = server_origin else {
            return false;
        };
        let (Some(lhs), Some(rhs)) = (parse_origin_parts(url), parse_origin_parts(server_origin))
        else {
            return false;
        };
        lhs == rhs
    }
}

/// Normalizes empty or whitespace-only host keys to `"local"`.
#[must_use]
pub fn normalize_host_key(host_key: &str) -> String {
    let trimmed = host_key.trim();
    if trimmed.is_empty() {
        "local".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Canonical per-host key for T3 Code endpoints, cookies, isolated webview
/// profiles, and watchlists. Keeps the local host disjoint from any SSH alias
/// named `local`.
#[must_use]
pub fn host_key_for_host(is_local: bool, host_id: &str) -> String {
    if is_local {
        return "local".to_owned();
    }
    let trimmed = host_id.trim();
    if trimmed.starts_with("ssh:") {
        trimmed.to_owned()
    } else if trimmed.is_empty() {
        "ssh:unknown".to_owned()
    } else {
        format!("ssh:{trimmed}")
    }
}

fn local_match_score(
    tokens: &[&str],
    full_query: &str,
    host_name: &str,
    thread: &T3ThreadSummary,
) -> i64 {
    let title = thread.title.to_lowercase();
    let project = thread
        .project_name
        .as_deref()
        .map(str::to_lowercase)
        .unwrap_or_default();
    let branch = thread
        .branch
        .as_deref()
        .map(str::to_lowercase)
        .unwrap_or_default();
    let host = host_name.to_lowercase();
    let combined = format!("{title} {project} {branch} {host}");

    for token in tokens {
        if !combined.contains(token) {
            return 0;
        }
    }

    let mut score: i64 = 0;
    if title == full_query {
        score += 1000;
    } else if title.starts_with(full_query) {
        score += 700;
    } else if title.contains(full_query) {
        score += 500;
    }

    for token in tokens {
        if title.contains(token) {
            score += 120;
        } else if project.contains(token) {
            score += 70;
        } else if branch.contains(token) {
            score += 50;
        } else if host.contains(token) {
            score += 40;
        }
    }

    if !thread.is_imported {
        score += 30;
    }
    if !thread.is_settled {
        score += 20;
    }
    score
}

#[allow(clippy::cast_possible_truncation)] // Clamped finite score range.
fn quality_score(quality: f64) -> i64 {
    if !quality.is_finite() {
        return 0;
    }
    let scaled = (quality * 100.0).clamp(-100_000.0, 100_000.0);
    scaled as i64
}

fn recency_key(item: &T3ThreadFinderItem) -> &str {
    if let Some(updated) = item.thread.updated_at.as_deref().filter(|s| !s.is_empty()) {
        return updated;
    }
    if let Some(opened) = item.last_opened_at.as_deref().filter(|s| !s.is_empty()) {
        return opened;
    }
    ""
}

fn identity_key(host_key: &str, environment_id: &str, thread_id: &str) -> String {
    format!(
        "{}|{environment_id}|{thread_id}",
        normalize_host_key(host_key)
    )
}

fn trim_nonempty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|trimmed| !trimmed.is_empty())
}

fn last_path_component(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return None;
    }
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|segment| !segment.is_empty())
}

fn percent_encode_path_segment(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if matches!(
            byte,
            b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'.'
                | b'_'
                | b'~'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b'@'
        ) {
            encoded.push(char::from(byte));
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
    }
    encoded
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[index + 1])?;
            let lo = hex_nibble(bytes[index + 2])?;
            out.push((hi << 4) | lo);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct OriginParts {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl OriginParts {
    fn origin_string(&self) -> String {
        match self.port {
            Some(port) => format!("{}://{}:{port}", self.scheme, self.host),
            None => format!("{}://{}", self.scheme, self.host),
        }
    }
}

fn url_scheme(url: &str) -> Option<String> {
    let (scheme, _) = url.split_once(':')?;
    if scheme.is_empty()
        || !scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

fn parse_origin_parts(url: &str) -> Option<OriginParts> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open.find(']')?;
        let host = format!("[{}]", after_open[..close].to_ascii_lowercase());
        let trailing = &after_open[close + 1..];
        let port = if trailing.is_empty() {
            None
        } else {
            let port_str = trailing.strip_prefix(':')?;
            Some(port_str.parse::<u16>().ok()?)
        };
        (host, port)
    } else if let Some((host, port_str)) = authority.rsplit_once(':') {
        if host.is_empty() || host.contains(':') {
            return None;
        }
        (
            host.to_ascii_lowercase(),
            Some(port_str.parse::<u16>().ok()?),
        )
    } else {
        (authority.to_ascii_lowercase(), None)
    };
    if host.is_empty() {
        return None;
    }
    Some(OriginParts { scheme, host, port })
}

fn url_path(url: &str) -> &str {
    let Some((_, rest)) = url.split_once("://") else {
        return "";
    };
    let Some(slash_index) = rest.find('/') else {
        return "/";
    };
    let path_and_more = &rest[slash_index..];
    let end = path_and_more
        .find(['?', '#'])
        .unwrap_or(path_and_more.len());
    &path_and_more[..end]
}

fn is_loopback_origin_str(url: &str) -> bool {
    parse_origin_parts(url)
        .is_some_and(|parts| matches!(parts.host.as_str(), "127.0.0.1" | "localhost" | "[::1]"))
}

/// Compare two ISO-8601 UTC timestamps, returning `Some(Ordering)` when both
/// are non-empty.
#[must_use]
pub fn compare_iso_timestamps(lhs: &str, rhs: &str) -> Ordering {
    lhs.cmp(rhs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_summary_detail_follows_reference_precedence() {
        let mut thread = T3ThreadSummary::new(
            "env-1",
            "thr-1",
            Some("Fix auth"),
            Some("ghosthub"),
            "http://127.0.0.1:4100",
        );
        thread.pull_request_count = 1;
        thread.is_pinned = true;
        assert_eq!(thread.detail().as_deref(), Some("ghosthub · 1 PR · pinned"));

        thread.is_snoozed = true;
        assert_eq!(
            thread.detail().as_deref(),
            Some("ghosthub · 1 PR · snoozed")
        );

        thread.is_running = true;
        assert_eq!(
            thread.detail().as_deref(),
            Some("ghosthub · 1 PR · running")
        );

        thread.needs_approval = true;
        thread.pull_request_count = 2;
        assert_eq!(
            thread.detail().as_deref(),
            Some("ghosthub · 2 PRs · needs input")
        );

        thread.is_offline = true;
        assert_eq!(
            thread.detail().as_deref(),
            Some("ghosthub · 2 PRs · offline")
        );
    }

    #[test]
    fn thread_url_percent_encodes_reserved_segment_characters() {
        let url = T3ThreadSummary::thread_url_for_origin(
            "http://127.0.0.1:4321",
            "env/a:b",
            "import:foo?bar#baz",
        )
        .expect("thread url");
        assert_eq!(
            url,
            "http://127.0.0.1:4321/env%2Fa%3Ab/import%3Afoo%3Fbar%23baz"
        );
    }

    #[test]
    fn finder_ranks_active_then_recent_and_excludes_bulk_imported_settled_from_default() {
        let mut running = T3ThreadSummary::new(
            "env-1",
            "thr-run",
            Some("Active run"),
            Some("repo"),
            "http://127.0.0.1:4100",
        );
        running.is_running = true;
        running.updated_at = Some("2026-12-06T10:00:00Z".to_owned());

        let mut approval = T3ThreadSummary::new(
            "env-1",
            "thr-ask",
            Some("Needs approval"),
            Some("repo"),
            "http://127.0.0.1:4100",
        );
        approval.needs_approval = true;
        approval.updated_at = Some("2026-12-06T09:00:00Z".to_owned());

        let mut imported_settled = T3ThreadSummary::new(
            "env-1",
            "import:old",
            Some("Imported history"),
            Some("repo"),
            "http://127.0.0.1:4100",
        );
        imported_settled.is_imported = true;
        imported_settled.is_settled = true;

        let catalogs = vec![T3HostCatalog {
            host_id: "local".to_owned(),
            host_key: "local".to_owned(),
            host_name: "Local".to_owned(),
            threads: vec![running, approval, imported_settled],
            is_online: true,
        }];

        let default_items = T3ThreadFinderModel::items(&catalogs, &[], "", &[], 20, 50);
        let ids: Vec<&str> = default_items
            .iter()
            .map(|item| item.thread.thread_id.as_str())
            .collect();
        assert_eq!(ids, vec!["thr-ask", "thr-run"]);
        assert_eq!(
            T3ThreadFinderModel::unwatched_attention_count(&catalogs, &[]),
            2
        );

        // Bulk-imported settled threads remain searchable by query.
        let search_items = T3ThreadFinderModel::items(&catalogs, &[], "imported", &[], 20, 50);
        assert_eq!(search_items.len(), 1);
        assert_eq!(search_items[0].thread.thread_id, "import:old");
    }

    #[test]
    fn navigation_policy_blocks_cross_port_loopback_subframes_and_triggers_pair_repair() {
        assert_eq!(
            T3ThreadNavigationPolicy::navigation_decision(
                Some("http://127.0.0.1:4200/pair"),
                Some("http://127.0.0.1:4200"),
                true,
                false,
            ),
            T3NavigationAction::TriggerRepair
        );
        assert_eq!(
            T3ThreadNavigationPolicy::navigation_decision(
                Some("http://127.0.0.1:9999/steal"),
                Some("http://127.0.0.1:4200"),
                false,
                false,
            ),
            T3NavigationAction::Cancel
        );
        // Subframes with userinfo or malformed http(s) authorities must fail closed.
        assert_eq!(
            T3ThreadNavigationPolicy::navigation_decision(
                Some("http://user@127.0.0.1:9999/steal"),
                Some("http://127.0.0.1:4200"),
                false,
                false,
            ),
            T3NavigationAction::Cancel
        );
        assert_eq!(
            T3ThreadNavigationPolicy::navigation_decision(
                Some("http://user:pass@localhost:9999/steal"),
                Some("http://127.0.0.1:4200"),
                false,
                false,
            ),
            T3NavigationAction::Cancel
        );
        assert_eq!(
            T3ThreadNavigationPolicy::navigation_decision(
                Some("https://example.com/embed"),
                Some("http://127.0.0.1:4200"),
                false,
                false,
            ),
            T3NavigationAction::Allow
        );
        assert_eq!(
            T3ThreadNavigationPolicy::navigation_decision(
                Some("https://example.com/pr/42"),
                Some("http://127.0.0.1:4200"),
                true,
                true,
            ),
            T3NavigationAction::OpenExternal("https://example.com/pr/42".to_owned())
        );
        assert_eq!(
            T3ThreadNavigationPolicy::navigation_decision(
                Some("file:///etc/passwd"),
                Some("http://127.0.0.1:4200"),
                true,
                true,
            ),
            T3NavigationAction::Cancel
        );
        assert_eq!(
            T3ThreadNavigationPolicy::thread_id_in_route_url(
                Some("http://127.0.0.1:4200/env-1/thr-9"),
                Some("http://127.0.0.1:4200"),
                "env-1",
            ),
            Some("thr-9".to_owned())
        );
        assert_eq!(
            T3ThreadNavigationPolicy::thread_id_in_route_url(
                Some("http://127.0.0.1:4200/settings/general"),
                Some("http://127.0.0.1:4200"),
                "env-1",
            ),
            None
        );
    }
}
