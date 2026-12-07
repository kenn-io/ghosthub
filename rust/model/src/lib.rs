//! Pure domain values for the Rust Ghosthub application.

pub mod link_policy;
pub mod t3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiagnosticKind {
    ExecutableNotFound,
    MalformedOutput,
    PermissionDenied,
    Timeout,
    Transport,
    UnsupportedEnvironment,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpdateChannel {
    Stable,
    Preview,
    Development,
}

impl UpdateChannel {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => Some(Self::Stable),
            "preview" | "unstable" | "nightly" => Some(Self::Preview),
            "dev" | "development" => Some(Self::Development),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Preview => "unstable",
            Self::Development => "dev",
        }
    }

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Stable => "Stable",
            Self::Preview => "Preview",
            Self::Development => "Development",
        }
    }

    #[must_use]
    pub const fn auto_checks_updates(self) -> bool {
        matches!(self, Self::Stable | Self::Preview)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildInfo {
    version: String,
    commit: Option<String>,
    channel: UpdateChannel,
    target_os: String,
    target_arch: String,
    kwt_revision: Option<String>,
    update_index_url: Option<String>,
}

impl BuildInfo {
    #[must_use]
    pub fn new(
        version: impl Into<String>,
        commit: Option<String>,
        channel: UpdateChannel,
        target_os: impl Into<String>,
        target_arch: impl Into<String>,
        kwt_revision: Option<String>,
        update_index_url: Option<String>,
    ) -> Self {
        let trim_opt = |value: Option<String>| {
            value
                .map(|item| item.trim().to_owned())
                .filter(|item| !item.is_empty())
        };
        Self {
            version: version.into().trim().to_owned(),
            commit: trim_opt(commit),
            channel,
            target_os: target_os.into().trim().to_owned(),
            target_arch: target_arch.into().trim().to_owned(),
            kwt_revision: trim_opt(kwt_revision),
            update_index_url: trim_opt(update_index_url),
        }
    }

    #[must_use]
    pub fn development_default(platform: &str) -> Self {
        let target_os = if platform.eq_ignore_ascii_case("windows") {
            "windows"
        } else {
            "linux"
        };
        let target_arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86_64" => "amd64",
            other => other,
        };
        Self::new(
            "dev",
            None,
            UpdateChannel::Development,
            target_os,
            target_arch,
            None,
            None,
        )
    }

    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    #[must_use]
    pub fn commit(&self) -> Option<&str> {
        self.commit.as_deref()
    }

    #[must_use]
    pub fn short_commit(&self) -> Option<&str> {
        self.commit
            .as_deref()
            .map(|sha| sha.get(..12).unwrap_or(sha))
    }

    #[must_use]
    pub const fn channel(&self) -> UpdateChannel {
        self.channel
    }

    #[must_use]
    pub fn target_os(&self) -> &str {
        &self.target_os
    }

    #[must_use]
    pub fn target_arch(&self) -> &str {
        &self.target_arch
    }

    #[must_use]
    pub fn target_label(&self) -> String {
        format!("{}/{}", self.target_os, self.target_arch)
    }

    #[must_use]
    pub fn kwt_revision(&self) -> Option<&str> {
        self.kwt_revision.as_deref()
    }

    #[must_use]
    pub fn short_kwt_revision(&self) -> Option<&str> {
        self.kwt_revision
            .as_deref()
            .map(|sha| sha.get(..12).unwrap_or(sha))
    }

    #[must_use]
    pub fn update_index_url(&self) -> Option<&str> {
        self.update_index_url.as_deref()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PortStatus {
    platform: &'static str,
    build: BuildInfo,
}

impl PortStatus {
    #[must_use]
    pub fn new(platform: &'static str) -> Self {
        Self {
            platform,
            build: BuildInfo::development_default(platform),
        }
    }

    #[must_use]
    pub const fn with_build(platform: &'static str, build: BuildInfo) -> Self {
        Self { platform, build }
    }

    #[must_use]
    pub const fn platform(&self) -> &'static str {
        self.platform
    }

    #[must_use]
    pub const fn build(&self) -> &BuildInfo {
        &self.build
    }

    #[must_use]
    pub fn headline(&self) -> String {
        format!("Ghosthub Rust port · {}", self.platform)
    }
}
