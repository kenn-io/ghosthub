use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{ConfigError, require_safe_nonempty};

/// Utilities for parsing and matching exe.dev tag filter strings.
pub struct ExeTagFilter;

impl ExeTagFilter {
    /// Split user-entered tag text on commas or whitespace, deduplicating
    /// case-insensitively while preserving the first spelling.
    #[must_use]
    pub fn tags(text: &str) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut result = Vec::new();
        for token in text.split(|character: char| character == ',' || character.is_whitespace()) {
            if token.is_empty() {
                continue;
            }
            if seen.insert(token.to_ascii_lowercase()) {
                result.push(token.to_owned());
            }
        }
        result
    }

    /// Normalize a tag filter string for storage and display.
    #[must_use]
    pub fn normalized(text: &str) -> String {
        Self::tags(text).join(", ")
    }

    /// Canonical key for comparing whether two tag filters select the same VMs.
    /// Order, case, and duplicates do not change the key.
    #[must_use]
    pub fn canonical_key(text: &str) -> String {
        let mut keys: Vec<String> = Self::tags(text)
            .into_iter()
            .map(|tag| tag.to_ascii_lowercase())
            .collect();
        keys.sort();
        keys.join(",")
    }

    /// Return whether a VM carrying `vm_tags` matches `filter`.
    /// An empty filter matches every VM.
    #[must_use]
    pub fn matches(vm_tags: &[String], filter: &str) -> bool {
        let wanted: BTreeSet<String> = Self::tags(filter)
            .into_iter()
            .map(|tag| tag.to_ascii_lowercase())
            .collect();
        if wanted.is_empty() {
            return true;
        }
        vm_tags
            .iter()
            .any(|tag| wanted.contains(&tag.to_ascii_lowercase()))
    }
}

/// Everything about an exe.dev account that determines which VMs it discovers.
#[derive(Clone, Debug, Eq)]
pub struct ExeAccountIdentity {
    ssh_destination: String,
    tag_filter: String,
}

impl ExeAccountIdentity {
    #[must_use]
    pub fn new(ssh_destination: &str, tag_filter: &str) -> Self {
        Self {
            ssh_destination: ssh_destination.trim().to_owned(),
            tag_filter: ExeTagFilter::normalized(tag_filter),
        }
    }

    #[must_use]
    pub fn from_account(account: &ExeAccountSettings) -> Self {
        Self::new(account.ssh_destination(), account.tag_filter())
    }

    #[must_use]
    pub fn ssh_destination(&self) -> &str {
        &self.ssh_destination
    }

    #[must_use]
    pub fn tag_filter(&self) -> &str {
        &self.tag_filter
    }
}

impl PartialEq for ExeAccountIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.ssh_destination == other.ssh_destination
            && ExeTagFilter::canonical_key(&self.tag_filter)
                == ExeTagFilter::canonical_key(&other.tag_filter)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExeAccountSettings {
    config_key: String,
    name: String,
    ssh_destination: String,
    tag_filter: String,
    enabled: bool,
}

impl ExeAccountSettings {
    /// Validate and construct one exe.dev integration account.
    ///
    /// # Errors
    ///
    /// Returns an error for empty or control-character-bearing fields or
    /// whitespace inside the SSH destination.
    pub fn new(
        config_key: impl Into<String>,
        name: impl Into<String>,
        ssh_destination: impl Into<String>,
        tag_filter: impl Into<String>,
        enabled: bool,
    ) -> Result<Self, ConfigError> {
        let config_key = config_key.into().trim().to_owned();
        let name = name.into().trim().to_owned();
        let ssh_destination = ssh_destination.into().trim().to_owned();
        let raw_tags = tag_filter.into();
        if raw_tags.chars().any(char::is_control) {
            return Err(ConfigError::new(
                "exe-account.tag-filter must not contain control characters",
            ));
        }
        let account = Self {
            config_key,
            name,
            ssh_destination,
            tag_filter: ExeTagFilter::normalized(&raw_tags),
            enabled,
        };
        account.validate("exe-account")?;
        Ok(account)
    }

    pub(crate) fn validate(&self, prefix: &str) -> Result<(), ConfigError> {
        require_safe_nonempty(&format!("{prefix}.config-key"), &self.config_key)?;
        if self
            .config_key
            .chars()
            .any(|character| character.is_whitespace() || character == '/')
        {
            return Err(ConfigError::new(format!(
                "{prefix}.config-key must not contain whitespace or '/'"
            )));
        }
        require_safe_nonempty(&format!("{prefix}.name"), &self.name)?;
        require_safe_nonempty(&format!("{prefix}.ssh-destination"), &self.ssh_destination)?;
        if self.ssh_destination.chars().any(char::is_whitespace) {
            return Err(ConfigError::new(format!(
                "{prefix}.ssh-destination must not contain whitespace"
            )));
        }
        Ok(())
    }

    #[must_use]
    pub fn config_key(&self) -> &str {
        &self.config_key
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn ssh_destination(&self) -> &str {
        &self.ssh_destination
    }

    #[must_use]
    pub fn tag_filter(&self) -> &str {
        &self.tag_filter
    }

    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    #[must_use]
    pub fn identity(&self) -> ExeAccountIdentity {
        ExeAccountIdentity::from_account(self)
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub(crate) struct ExeAccountFile {
    pub(crate) config_key: String,
    pub(crate) name: String,
    pub(crate) ssh_destination: String,
    pub(crate) tag_filter: Option<String>,
    pub(crate) enabled: Option<bool>,
}

impl From<&ExeAccountSettings> for ExeAccountFile {
    fn from(account: &ExeAccountSettings) -> Self {
        Self {
            config_key: account.config_key.clone(),
            name: account.name.clone(),
            ssh_destination: account.ssh_destination.clone(),
            tag_filter: (!account.tag_filter.is_empty()).then(|| account.tag_filter.clone()),
            enabled: Some(account.enabled),
        }
    }
}

pub(crate) fn validate_exe_accounts(accounts: &[ExeAccountSettings]) -> Result<(), ConfigError> {
    let mut keys = BTreeSet::new();
    let mut enabled_destinations = BTreeSet::new();
    for (index, account) in accounts.iter().enumerate() {
        account.validate(&format!("exe-account[{index}]"))?;
        if !keys.insert(account.config_key.clone()) {
            return Err(ConfigError::new(format!(
                "exe.dev account key {} is configured more than once",
                account.config_key
            )));
        }
        if account.enabled && !enabled_destinations.insert(account.ssh_destination.clone()) {
            return Err(ConfigError::new(format!(
                "exe.dev destination {} is used by another enabled account; configure a distinct OpenSSH Host alias",
                account.ssh_destination
            )));
        }
    }
    Ok(())
}
