//! Configuration and path resolution for the Rust Ghosthub application.

mod integrations;
pub use integrations::{ExeAccountIdentity, ExeAccountSettings, ExeTagFilter};

mod keyboard;
pub use keyboard::{KeyChord, KeyboardPreferences, ShortcutAction};

mod sidebar;
pub use sidebar::{BackendLabel, SidebarPreferences, SidebarRowHeight, SidebarSort};

mod t3;
pub use t3::{
    SidebarT3ThreadVisibility, T3AppearanceColorScheme, T3AppearancePreferences, T3ChatWidth,
    T3CodePreferences, T3DesktopClientSettingsReader, T3DiffColorScheme, T3DiffLayout,
    T3ResolvedAppearancePayload,
};

use std::{
    collections::BTreeMap,
    fmt, fs,
    io::{self, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};

const CONFIG_HOME: &str = "GHOSTHUB_CONFIG_HOME";
const STATE_HOME: &str = "GHOSTHUB_STATE_HOME";
const GHOSTHUB_HOME: &str = "GHOSTHUB_HOME";
const APPLICATION_CONFIG: &str = "config.toml";
const DEFAULT_TMUX_BINARY: &str = "/usr/bin/tmux";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalSettings {
    tmux_binary: String,
    socket_directory: Option<String>,
}

impl LocalSettings {
    /// Validate local Linux tmux settings.
    ///
    /// # Errors
    ///
    /// Returns an error when paths contain control characters or are not
    /// absolute POSIX paths.
    pub fn new(
        tmux_binary: impl Into<String>,
        socket_directory: Option<String>,
    ) -> Result<Self, ConfigError> {
        let tmux_binary = tmux_binary.into();
        let trimmed = tmux_binary.trim();
        let tmux_binary = if trimmed.is_empty() {
            DEFAULT_TMUX_BINARY.to_owned()
        } else {
            trimmed.to_owned()
        };
        require_safe_nonempty("local.tmux-binary", &tmux_binary)?;
        require_posix_absolute("local.tmux-binary", &tmux_binary)?;
        let socket_directory = socket_directory
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if let Some(path) = &socket_directory {
            require_safe_nonempty("local.socket-directory", path)?;
            require_posix_absolute("local.socket-directory", path)?;
        }
        Ok(Self {
            tmux_binary,
            socket_directory,
        })
    }

    #[must_use]
    pub fn tmux_binary(&self) -> &str {
        &self.tmux_binary
    }

    #[must_use]
    pub fn socket_directory(&self) -> Option<&str> {
        self.socket_directory.as_deref()
    }
}

impl Default for LocalSettings {
    fn default() -> Self {
        Self {
            tmux_binary: DEFAULT_TMUX_BINARY.to_owned(),
            socket_directory: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WslSettings {
    distro: Option<String>,
    tmux_binary: String,
    socket_directory: Option<String>,
}

impl WslSettings {
    /// Validate Windows WSL2 settings.
    ///
    /// # Errors
    ///
    /// Returns an error when values contain control characters or POSIX paths
    /// are not absolute.
    pub fn new(
        distro: Option<String>,
        tmux_binary: impl Into<String>,
        socket_directory: Option<String>,
    ) -> Result<Self, ConfigError> {
        let distro = distro
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if let Some(distro) = &distro {
            require_safe_nonempty("wsl.distro", distro)?;
        }
        let tmux_binary = tmux_binary.into();
        let trimmed = tmux_binary.trim();
        let tmux_binary = if trimmed.is_empty() {
            DEFAULT_TMUX_BINARY.to_owned()
        } else {
            trimmed.to_owned()
        };
        require_safe_nonempty("wsl.tmux-binary", &tmux_binary)?;
        require_posix_absolute("wsl.tmux-binary", &tmux_binary)?;
        let socket_directory = socket_directory
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if let Some(path) = &socket_directory {
            require_safe_nonempty("wsl.socket-directory", path)?;
            require_posix_absolute("wsl.socket-directory", path)?;
        }
        Ok(Self {
            distro,
            tmux_binary,
            socket_directory,
        })
    }

    #[must_use]
    pub fn distro(&self) -> Option<&str> {
        self.distro.as_deref()
    }

    #[must_use]
    pub fn tmux_binary(&self) -> &str {
        &self.tmux_binary
    }

    #[must_use]
    pub fn socket_directory(&self) -> Option<&str> {
        self.socket_directory.as_deref()
    }
}

impl Default for WslSettings {
    fn default() -> Self {
        Self {
            distro: None,
            tmux_binary: DEFAULT_TMUX_BINARY.to_owned(),
            socket_directory: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct AgentPreferences {
    pub auto_install_agent_hooks: bool,
    pub continue_interrupted_agents: bool,
}

const fn default_share_anonymous_usage_data() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct PrivacyPreferences {
    #[serde(default = "default_share_anonymous_usage_data")]
    pub share_anonymous_usage_data: bool,
}

impl Default for PrivacyPreferences {
    fn default() -> Self {
        Self {
            share_anonymous_usage_data: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApplicationConfig {
    local: LocalSettings,
    wsl: WslSettings,
    terminal: TerminalAppearance,
    sidebar: SidebarPreferences,
    keyboard: KeyboardPreferences,
    agents: AgentPreferences,
    privacy: PrivacyPreferences,
    t3_code: T3CodePreferences,
    ssh_hosts: Vec<SshHostSettings>,
    exe_accounts: Vec<ExeAccountSettings>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SshHostSettings {
    name: String,
    hostname: String,
    user: Option<String>,
    port: Option<u16>,
    tmux_binary: String,
    socket_directory: Option<String>,
    forward_agent: Option<bool>,
    compression: bool,
}

impl SshHostSettings {
    /// Validate one user-authored SSH host.
    ///
    /// # Errors
    ///
    /// Returns an error for empty labels or targets, invalid ports, control
    /// characters, or non-absolute remote paths.
    pub fn new(
        name: impl Into<String>,
        hostname: impl Into<String>,
        user: Option<String>,
        port: Option<u16>,
        tmux_binary: impl Into<String>,
        socket_directory: Option<String>,
    ) -> Result<Self, ConfigError> {
        let tmux_binary = tmux_binary.into();
        let host = Self {
            name: name.into(),
            hostname: hostname.into(),
            user,
            port,
            tmux_binary: tmux_binary.trim().to_owned(),
            socket_directory,
            forward_agent: None,
            compression: true,
        };
        host.validate("ssh-host")?;
        Ok(host)
    }

    #[must_use]
    pub const fn with_forward_agent(mut self, forward_agent: Option<bool>) -> Self {
        self.forward_agent = forward_agent;
        self
    }

    #[must_use]
    pub const fn with_compression(mut self, compression: bool) -> Self {
        self.compression = compression;
        self
    }

    fn validate(&self, prefix: &str) -> Result<(), ConfigError> {
        require_safe_nonempty(&format!("{prefix}.name"), &self.name)?;
        require_safe_nonempty(&format!("{prefix}.hostname"), &self.hostname)?;
        if let Some(user) = &self.user {
            require_safe_nonempty(&format!("{prefix}.user"), user)?;
        }
        if self.port == Some(0) {
            return Err(ConfigError::new(format!(
                "{prefix}.port must be greater than zero"
            )));
        }
        if !self.tmux_binary.is_empty() {
            require_posix_absolute(&format!("{prefix}.tmux-binary"), &self.tmux_binary)?;
        }
        if let Some(path) = &self.socket_directory {
            require_posix_absolute(&format!("{prefix}.socket-directory"), path)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn id(&self) -> String {
        let user = self.user.as_deref().unwrap_or_default();
        let port = self.port.map_or_else(String::new, |port| port.to_string());
        format!("ssh:{user}@{}:{port}", self.hostname)
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn hostname(&self) -> &str {
        &self.hostname
    }

    #[must_use]
    pub fn user(&self) -> Option<&str> {
        self.user.as_deref()
    }

    #[must_use]
    pub const fn port(&self) -> Option<u16> {
        self.port
    }

    #[must_use]
    pub fn tmux_binary(&self) -> &str {
        &self.tmux_binary
    }

    #[must_use]
    pub fn socket_directory(&self) -> Option<&str> {
        self.socket_directory.as_deref()
    }

    #[must_use]
    pub const fn forward_agent(&self) -> Option<bool> {
        self.forward_agent
    }

    #[must_use]
    pub const fn compression(&self) -> bool {
        self.compression
    }
}

impl ApplicationConfig {
    /// Parse and validate the read-only Rust-port configuration.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed TOML, unknown fields, or invalid values.
    pub fn from_toml(contents: &str) -> Result<Self, ConfigError> {
        let file: ConfigFile = toml::from_str(contents)
            .map_err(|error| ConfigError::new(format!("parse {APPLICATION_CONFIG}: {error}")))?;
        file.try_into()
    }

    /// Load `<resolved config root>/config.toml`, or use defaults when absent.
    ///
    /// # Errors
    ///
    /// Returns an error when a present file cannot be read or validated.
    pub fn load(roots: &Roots) -> Result<Self, ConfigError> {
        let path = Path::new(&roots.config).join(APPLICATION_CONFIG);
        match fs::read_to_string(&path) {
            Ok(contents) => Self::from_toml(&contents),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(ConfigError::new(format!(
                "read {}: {error}",
                path.display()
            ))),
        }
    }

    /// Resolve the current process configuration roots and load the app file.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid path overrides or an invalid present file.
    pub fn load_current() -> Result<Self, ConfigError> {
        let roots = current_roots()?;
        Self::load(&roots)
    }

    #[must_use]
    pub const fn wsl(&self) -> &WslSettings {
        &self.wsl
    }

    #[must_use]
    pub const fn local(&self) -> &LocalSettings {
        &self.local
    }

    #[must_use]
    pub const fn terminal(&self) -> &TerminalAppearance {
        &self.terminal
    }

    #[must_use]
    pub const fn sidebar(&self) -> &SidebarPreferences {
        &self.sidebar
    }

    #[must_use]
    pub const fn keyboard(&self) -> &KeyboardPreferences {
        &self.keyboard
    }

    #[must_use]
    pub const fn agents(&self) -> AgentPreferences {
        self.agents
    }

    #[must_use]
    pub const fn privacy(&self) -> PrivacyPreferences {
        self.privacy
    }

    #[must_use]
    pub const fn t3_code(&self) -> T3CodePreferences {
        self.t3_code
    }

    #[must_use]
    pub fn exe_accounts(&self) -> &[ExeAccountSettings] {
        &self.exe_accounts
    }

    /// Save privacy preferences without changing hosts or terminal settings.
    ///
    /// # Errors
    /// Returns an error if configuration cannot be written.
    pub fn replace_privacy(
        &mut self,
        roots: &Roots,
        privacy: PrivacyPreferences,
    ) -> Result<(), ConfigError> {
        let mut candidate = self.clone();
        candidate.privacy = privacy;
        candidate.save(roots)?;
        *self = candidate;
        Ok(())
    }

    /// Save local Linux tmux settings without changing other sections.
    ///
    /// # Errors
    /// Returns an error if configuration cannot be written.
    pub fn replace_local(
        &mut self,
        roots: &Roots,
        local: LocalSettings,
    ) -> Result<(), ConfigError> {
        let mut candidate = self.clone();
        candidate.local = local;
        candidate.save(roots)?;
        *self = candidate;
        Ok(())
    }

    /// Save Windows WSL2 settings without changing other sections.
    ///
    /// # Errors
    /// Returns an error if configuration cannot be written.
    pub fn replace_wsl(&mut self, roots: &Roots, wsl: WslSettings) -> Result<(), ConfigError> {
        let mut candidate = self.clone();
        candidate.wsl = wsl;
        candidate.save(roots)?;
        *self = candidate;
        Ok(())
    }

    /// Replace configured exe.dev integration accounts and persist atomically.
    ///
    /// # Errors
    /// Returns an error when account keys or enabled destinations collide or
    /// the file cannot be written.
    pub fn replace_exe_accounts(
        &mut self,
        roots: &Roots,
        accounts: Vec<ExeAccountSettings>,
    ) -> Result<(), ConfigError> {
        integrations::validate_exe_accounts(&accounts)?;
        let mut candidate = self.clone();
        candidate.exe_accounts = accounts;
        candidate.save(roots)?;
        *self = candidate;
        Ok(())
    }

    /// Save T3 Code preferences without changing hosts or terminal settings.
    ///
    /// # Errors
    /// Returns an error if configuration cannot be written.
    pub fn replace_t3_code(
        &mut self,
        roots: &Roots,
        mut t3_code: T3CodePreferences,
    ) -> Result<(), ConfigError> {
        t3_code.normalize();
        let mut candidate = self.clone();
        candidate.t3_code = t3_code;
        candidate.save(roots)?;
        *self = candidate;
        Ok(())
    }

    /// Save agent preferences without changing hosts or terminal settings.
    ///
    /// # Errors
    /// Returns an error if configuration cannot be written.
    pub fn replace_agents(
        &mut self,
        roots: &Roots,
        agents: AgentPreferences,
    ) -> Result<(), ConfigError> {
        let mut candidate = self.clone();
        candidate.agents = agents;
        candidate.save(roots)?;
        *self = candidate;
        Ok(())
    }

    /// Save keyboard shortcuts alongside the latest host and terminal settings.
    ///
    /// # Errors
    /// Returns an error for conflicting bindings or a failed configuration write.
    pub fn replace_keyboard(
        &mut self,
        roots: &Roots,
        keyboard: KeyboardPreferences,
    ) -> Result<(), ConfigError> {
        keyboard.validate()?;
        let mut candidate = self.clone();
        candidate.keyboard = keyboard;
        candidate.save(roots)?;
        *self = candidate;
        Ok(())
    }

    /// Save sidebar preferences without changing hosts or terminal settings.
    ///
    /// # Errors
    /// Returns an error if configuration cannot be written.
    pub fn replace_sidebar(
        &mut self,
        roots: &Roots,
        mut sidebar: SidebarPreferences,
    ) -> Result<(), ConfigError> {
        sidebar.normalize();
        let mut candidate = self.clone();
        candidate.sidebar = sidebar;
        candidate.save(roots)?;
        *self = candidate;
        Ok(())
    }

    #[must_use]
    pub fn ssh_hosts(&self) -> &[SshHostSettings] {
        &self.ssh_hosts
    }

    /// Replace the configured SSH hosts and persist the complete validated
    /// application configuration.
    ///
    /// # Errors
    ///
    /// Returns an error when host identities collide or the file cannot be
    /// written.
    pub fn replace_ssh_hosts(
        &mut self,
        roots: &Roots,
        hosts: Vec<SshHostSettings>,
    ) -> Result<(), ConfigError> {
        validate_unique_ssh_hosts(&hosts)?;
        let mut candidate = self.clone();
        candidate.ssh_hosts = hosts;
        candidate.save(roots)?;
        *self = candidate;
        Ok(())
    }

    /// Replace the terminal appearance and persist the complete validated
    /// application configuration.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be written.
    pub fn replace_terminal_appearance(
        &mut self,
        roots: &Roots,
        appearance: TerminalAppearance,
    ) -> Result<(), ConfigError> {
        let mut candidate = self.clone();
        candidate.terminal = appearance;
        candidate.save(roots)?;
        *self = candidate;
        Ok(())
    }

    /// Persist the current configuration to its resolved location.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory or file cannot be written.
    pub fn save(&self, roots: &Roots) -> Result<(), ConfigError> {
        let directory = Path::new(&roots.config);
        fs::create_dir_all(directory).map_err(|error| {
            ConfigError::new(format!("create {}: {error}", directory.display()))
        })?;
        let path = directory.join(APPLICATION_CONFIG);
        let contents = toml::to_string_pretty(&ConfigFile::from(self))
            .map_err(|error| ConfigError::new(format!("encode {APPLICATION_CONFIG}: {error}")))?;
        let mut temporary = tempfile::NamedTempFile::new_in(directory).map_err(|error| {
            ConfigError::new(format!("create temporary {}: {error}", path.display()))
        })?;
        temporary.write_all(contents.as_bytes()).map_err(|error| {
            ConfigError::new(format!("write temporary {}: {error}", path.display()))
        })?;
        temporary.as_file().sync_all().map_err(|error| {
            ConfigError::new(format!("sync temporary {}: {error}", path.display()))
        })?;
        temporary.persist(&path).map_err(|error| {
            ConfigError::new(format!("replace {}: {}", path.display(), error.error))
        })?;
        Ok(())
    }

    /// Resolve the current process roots without loading configuration.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid path overrides or a missing user home.
    pub fn current_roots() -> Result<Roots, ConfigError> {
        current_roots()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigError {
    detail: String,
}

impl ConfigError {
    fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for ConfigError {}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct ConfigFile {
    local: LocalFile,
    wsl: WslFile,
    terminal: TerminalFile,
    sidebar: SidebarPreferences,
    keyboard: KeyboardPreferences,
    agents: AgentPreferences,
    privacy: PrivacyPreferences,
    #[serde(rename = "t3-code")]
    t3_code: T3CodePreferences,
    #[serde(rename = "ssh-host")]
    ssh_hosts: Vec<SshHostFile>,
    #[serde(rename = "exe-account")]
    exe_accounts: Vec<integrations::ExeAccountFile>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct LocalFile {
    tmux_binary: Option<String>,
    socket_directory: Option<String>,
}

impl TryFrom<LocalFile> for LocalSettings {
    type Error = ConfigError;

    fn try_from(file: LocalFile) -> Result<Self, Self::Error> {
        let tmux_binary = file
            .tmux_binary
            .unwrap_or_else(|| DEFAULT_TMUX_BINARY.to_owned());
        require_safe_nonempty("local.tmux-binary", &tmux_binary)?;
        require_posix_absolute("local.tmux-binary", &tmux_binary)?;
        if let Some(path) = &file.socket_directory {
            require_safe_nonempty("local.socket-directory", path)?;
            require_posix_absolute("local.socket-directory", path)?;
        }
        Ok(Self {
            tmux_binary,
            socket_directory: file.socket_directory,
        })
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct WslFile {
    distro: Option<String>,
    tmux_binary: Option<String>,
    socket_directory: Option<String>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct TerminalFile {
    theme: Option<TerminalTheme>,
    font_family: Option<String>,
    font_size: Option<u16>,
    background: Option<String>,
    foreground: Option<String>,
    cursor_style: Option<CursorStyle>,
    shell_integration_cursor: Option<bool>,
    mouse_hide_while_typing: Option<bool>,
    copy_on_select: Option<bool>,
    clipboard_write: Option<bool>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct SshHostFile {
    name: String,
    hostname: String,
    user: Option<String>,
    port: Option<u16>,
    tmux_binary: Option<String>,
    socket_directory: Option<String>,
    forward_agent: Option<bool>,
    compression: Option<bool>,
}

impl TryFrom<ConfigFile> for ApplicationConfig {
    type Error = ConfigError;

    fn try_from(file: ConfigFile) -> Result<Self, Self::Error> {
        let defaults = Self::default();
        file.keyboard.validate()?;
        let local = LocalSettings::try_from(file.local)?;
        let tmux_binary = file
            .wsl
            .tmux_binary
            .unwrap_or_else(|| defaults.wsl.tmux_binary.clone());
        require_safe_nonempty("wsl.tmux-binary", &tmux_binary)?;
        require_posix_absolute("wsl.tmux-binary", &tmux_binary)?;
        if let Some(distro) = &file.wsl.distro {
            require_safe_nonempty("wsl.distro", distro)?;
        }
        if let Some(path) = &file.wsl.socket_directory {
            require_safe_nonempty("wsl.socket-directory", path)?;
            require_posix_absolute("wsl.socket-directory", path)?;
        }

        let ssh_hosts = file
            .ssh_hosts
            .into_iter()
            .enumerate()
            .map(|(index, host)| {
                let host = SshHostSettings {
                    name: host.name,
                    hostname: host.hostname,
                    user: host.user,
                    port: host.port,
                    tmux_binary: host
                        .tmux_binary
                        .as_deref()
                        .unwrap_or_default()
                        .trim()
                        .to_owned(),
                    socket_directory: host.socket_directory,
                    forward_agent: host.forward_agent,
                    compression: host.compression.unwrap_or(true),
                };
                host.validate(&format!("ssh-host[{index}]"))?;
                Ok(host)
            })
            .collect::<Result<Vec<_>, ConfigError>>()?;
        validate_unique_ssh_hosts(&ssh_hosts)?;

        let exe_accounts = file
            .exe_accounts
            .into_iter()
            .map(|account| {
                ExeAccountSettings::new(
                    account.config_key,
                    account.name,
                    account.ssh_destination,
                    account.tag_filter.unwrap_or_default(),
                    account.enabled.unwrap_or(true),
                )
            })
            .collect::<Result<Vec<_>, ConfigError>>()?;
        integrations::validate_exe_accounts(&exe_accounts)?;

        let mut t3_code = file.t3_code;
        t3_code.normalize();

        Ok(Self {
            local,
            wsl: WslSettings {
                distro: file.wsl.distro,
                tmux_binary,
                socket_directory: file.wsl.socket_directory,
            },
            terminal: TerminalAppearance::try_from(file.terminal)?,
            sidebar: file.sidebar,
            keyboard: file.keyboard,
            agents: file.agents,
            privacy: file.privacy,
            t3_code,
            ssh_hosts,
            exe_accounts,
        })
    }
}

impl TryFrom<TerminalFile> for TerminalAppearance {
    type Error = ConfigError;

    fn try_from(terminal: TerminalFile) -> Result<Self, Self::Error> {
        let defaults = Self::default();
        let has_configured_colors = terminal.background.is_some() || terminal.foreground.is_some();
        let font_family = terminal
            .font_family
            .unwrap_or_else(|| defaults.font_family.clone());
        require_nonempty("terminal.font-family", &font_family)?;
        let font_size = terminal.font_size.unwrap_or(defaults.font_size);
        if font_size == 0 {
            return Err(ConfigError::new(
                "terminal.font-size must be greater than zero",
            ));
        }
        let configured_background = terminal
            .background
            .map_or(Ok(defaults.background), |value| {
                parse_rgb("terminal.background", &value)
            })?;
        let configured_foreground = terminal
            .foreground
            .map_or(Ok(defaults.foreground), |value| {
                parse_rgb("terminal.foreground", &value)
            })?;

        let theme = terminal.theme.unwrap_or_else(|| {
            if has_configured_colors {
                TerminalTheme::from_colors(configured_background, configured_foreground)
                    .unwrap_or(TerminalTheme::Custom)
            } else {
                defaults.theme
            }
        });
        let (background, foreground) = theme
            .colors()
            .unwrap_or((configured_background, configured_foreground));

        Ok(Self {
            theme,
            font_family,
            font_size,
            background,
            foreground,
            cursor_style: terminal.cursor_style.unwrap_or(defaults.cursor_style),
            allow_shell_integration_cursor: terminal
                .shell_integration_cursor
                .unwrap_or(defaults.allow_shell_integration_cursor),
            hide_mouse_while_typing: terminal
                .mouse_hide_while_typing
                .unwrap_or(defaults.hide_mouse_while_typing),
            copy_on_select: terminal.copy_on_select.unwrap_or(defaults.copy_on_select),
            allow_remote_clipboard_write: terminal
                .clipboard_write
                .unwrap_or(defaults.allow_remote_clipboard_write),
        })
    }
}

impl From<&ApplicationConfig> for ConfigFile {
    fn from(config: &ApplicationConfig) -> Self {
        Self {
            sidebar: config.sidebar.clone(),
            keyboard: config.keyboard.clone(),
            agents: config.agents,
            privacy: config.privacy,
            t3_code: config.t3_code,
            local: LocalFile {
                tmux_binary: Some(config.local.tmux_binary.clone()),
                socket_directory: config.local.socket_directory.clone(),
            },
            wsl: WslFile {
                distro: config.wsl.distro.clone(),
                tmux_binary: Some(config.wsl.tmux_binary.clone()),
                socket_directory: config.wsl.socket_directory.clone(),
            },
            terminal: TerminalFile {
                theme: Some(config.terminal.theme),
                font_family: Some(config.terminal.font_family.clone()),
                font_size: Some(config.terminal.font_size),
                background: (config.terminal.theme == TerminalTheme::Custom)
                    .then(|| format!("#{:06x}", config.terminal.background)),
                foreground: (config.terminal.theme == TerminalTheme::Custom)
                    .then(|| format!("#{:06x}", config.terminal.foreground)),
                cursor_style: Some(config.terminal.cursor_style),
                shell_integration_cursor: Some(config.terminal.allow_shell_integration_cursor),
                mouse_hide_while_typing: Some(config.terminal.hide_mouse_while_typing),
                copy_on_select: Some(config.terminal.copy_on_select),
                clipboard_write: Some(config.terminal.allow_remote_clipboard_write),
            },
            ssh_hosts: config
                .ssh_hosts
                .iter()
                .map(|host| SshHostFile {
                    name: host.name.clone(),
                    hostname: host.hostname.clone(),
                    user: host.user.clone(),
                    port: host.port,
                    tmux_binary: (!host.tmux_binary.is_empty()).then(|| host.tmux_binary.clone()),
                    socket_directory: host.socket_directory.clone(),
                    forward_agent: host.forward_agent,
                    compression: Some(host.compression),
                })
                .collect(),
            exe_accounts: config
                .exe_accounts
                .iter()
                .map(integrations::ExeAccountFile::from)
                .collect(),
        }
    }
}

fn validate_unique_ssh_hosts(hosts: &[SshHostSettings]) -> Result<(), ConfigError> {
    let mut identities = std::collections::BTreeSet::new();
    for host in hosts {
        if !identities.insert(host.id()) {
            return Err(ConfigError::new(format!(
                "SSH host {} is configured more than once",
                host.hostname
            )));
        }
    }
    Ok(())
}

fn require_nonempty(name: &str, value: &str) -> Result<(), ConfigError> {
    if value.is_empty() {
        Err(ConfigError::new(format!("{name} must not be empty")))
    } else {
        Ok(())
    }
}

fn require_safe_nonempty(name: &str, value: &str) -> Result<(), ConfigError> {
    require_nonempty(name, value)?;
    if value.chars().any(char::is_control) {
        Err(ConfigError::new(format!(
            "{name} must not contain control characters"
        )))
    } else {
        Ok(())
    }
}

fn require_posix_absolute(name: &str, value: &str) -> Result<(), ConfigError> {
    if value.starts_with('/') {
        Ok(())
    } else {
        Err(ConfigError::new(format!(
            "{name} must be an absolute POSIX path"
        )))
    }
}

fn parse_rgb(name: &str, value: &str) -> Result<u32, ConfigError> {
    let digits = value
        .strip_prefix('#')
        .filter(|digits| digits.len() == 6)
        .ok_or_else(|| ConfigError::new(format!("{name} must use #RRGGBB")))?;
    u32::from_str_radix(digits, 16)
        .map_err(|_| ConfigError::new(format!("{name} must use #RRGGBB")))
}

const fn current_platform() -> Platform {
    #[cfg(target_os = "windows")]
    {
        Platform::Windows
    }
    #[cfg(not(target_os = "windows"))]
    {
        Platform::Posix
    }
}

fn current_roots() -> Result<Roots, ConfigError> {
    let platform = current_platform();
    let home_name = if platform == Platform::Windows {
        "USERPROFILE"
    } else {
        "HOME"
    };
    let user_home = std::env::var(home_name)
        .map_err(|error| ConfigError::new(format!("read {home_name}: {error}")))?;
    let mut environment = BTreeMap::new();
    for name in [GHOSTHUB_HOME, CONFIG_HOME, STATE_HOME] {
        match std::env::var(name) {
            Ok(value) => {
                environment.insert(name.to_owned(), value);
            }
            Err(std::env::VarError::NotPresent) => {}
            Err(error) => return Err(ConfigError::new(format!("read {name}: {error}"))),
        }
    }
    resolve_roots(&ResolveInput {
        platform,
        user_home,
        environment,
    })
    .map_err(|error| ConfigError::new(error.to_string()))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TerminalTheme {
    Pro,
    Homebrew,
    ClearDark,
    ClearLight,
    Novel,
    Ocean,
    Custom,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorStyle {
    Block,
    Bar,
    Underline,
}

impl CursorStyle {
    pub const ALL: [Self; 3] = [Self::Block, Self::Bar, Self::Underline];

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Block => "Block",
            Self::Bar => "Line",
            Self::Underline => "Underline",
        }
    }
}

impl TerminalTheme {
    pub const ALL: [Self; 7] = [
        Self::Pro,
        Self::Homebrew,
        Self::ClearDark,
        Self::ClearLight,
        Self::Novel,
        Self::Ocean,
        Self::Custom,
    ];

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Pro => "Pro",
            Self::Homebrew => "Homebrew",
            Self::ClearDark => "Clear Dark",
            Self::ClearLight => "Clear Light",
            Self::Novel => "Novel",
            Self::Ocean => "Ocean",
            Self::Custom => "Custom",
        }
    }

    #[must_use]
    pub const fn summary(self) -> &'static str {
        match self {
            Self::Pro => "Black glass with bright monochrome text.",
            Self::Homebrew => "Classic green-on-black terminal colors.",
            Self::ClearDark => "A subtle blue-black palette.",
            Self::ClearLight => "An airy light palette with steel-blue text.",
            Self::Novel => "Paper-like sepia colors for long reading.",
            Self::Ocean => "Bright ocean blue with white text.",
            Self::Custom => "Choose your own foreground and background colors.",
        }
    }

    #[must_use]
    pub const fn colors(self) -> Option<(u32, u32)> {
        match self {
            Self::Pro => Some((0x00_00_00, 0xf4_f4_f4)),
            Self::Homebrew => Some((0x00_00_00, 0x28_fe_14)),
            Self::ClearDark => Some((0x21_27_34, 0xe6_e6_e6)),
            Self::ClearLight => Some((0xff_ff_ff, 0x3a_48_51)),
            Self::Novel => Some((0xdf_db_c3, 0x4d_2f_2d)),
            Self::Ocean => Some((0x2b_66_c9, 0xff_ff_ff)),
            Self::Custom => None,
        }
    }

    const fn from_colors(background: u32, foreground: u32) -> Option<Self> {
        let mut index = 0;
        while index < Self::ALL.len() {
            let theme = Self::ALL[index];
            if let Some((theme_background, theme_foreground)) = theme.colors()
                && theme_background == background
                && theme_foreground == foreground
            {
                return Some(theme);
            }
            index += 1;
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // Independent terminal preferences.
pub struct TerminalAppearance {
    theme: TerminalTheme,
    font_family: String,
    font_size: u16,
    background: u32,
    foreground: u32,
    cursor_style: CursorStyle,
    allow_shell_integration_cursor: bool,
    hide_mouse_while_typing: bool,
    copy_on_select: bool,
    allow_remote_clipboard_write: bool,
}

impl TerminalAppearance {
    /// Validate user-authored terminal appearance values.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty font family, zero font size, or colors
    /// outside the `#RRGGBB` format.
    pub fn new(
        font_family: impl Into<String>,
        font_size: u16,
        background: &str,
        foreground: &str,
        allow_remote_clipboard_write: bool,
    ) -> Result<Self, ConfigError> {
        let font_family = font_family.into();
        require_nonempty("terminal.font-family", &font_family)?;
        if font_size == 0 {
            return Err(ConfigError::new(
                "terminal.font-size must be greater than zero",
            ));
        }
        Ok(Self {
            theme: TerminalTheme::Custom,
            font_family,
            font_size,
            background: parse_rgb("terminal.background", background)?,
            foreground: parse_rgb("terminal.foreground", foreground)?,
            cursor_style: CursorStyle::Block,
            allow_shell_integration_cursor: false,
            hide_mouse_while_typing: true,
            copy_on_select: true,
            allow_remote_clipboard_write,
        })
    }

    /// Build a validated appearance from a built-in theme or custom colors.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid font settings or invalid custom colors.
    pub fn themed(
        theme: TerminalTheme,
        font_family: impl Into<String>,
        font_size: u16,
        custom_background: &str,
        custom_foreground: &str,
        allow_remote_clipboard_write: bool,
    ) -> Result<Self, ConfigError> {
        let font_family = font_family.into();
        require_nonempty("terminal.font-family", &font_family)?;
        if font_size == 0 {
            return Err(ConfigError::new(
                "terminal.font-size must be greater than zero",
            ));
        }
        let (background, foreground) = match theme.colors() {
            Some(colors) => colors,
            None => (
                parse_rgb("terminal.background", custom_background)?,
                parse_rgb("terminal.foreground", custom_foreground)?,
            ),
        };
        Ok(Self {
            theme,
            font_family,
            font_size,
            background,
            foreground,
            cursor_style: CursorStyle::Block,
            allow_shell_integration_cursor: false,
            hide_mouse_while_typing: true,
            copy_on_select: true,
            allow_remote_clipboard_write,
        })
    }

    #[must_use]
    pub const fn theme(&self) -> TerminalTheme {
        self.theme
    }

    #[must_use]
    pub fn font_family(&self) -> &str {
        &self.font_family
    }

    #[must_use]
    pub const fn font_size(&self) -> u16 {
        self.font_size
    }

    #[must_use]
    pub const fn background(&self) -> u32 {
        self.background
    }

    #[must_use]
    pub const fn foreground(&self) -> u32 {
        self.foreground
    }

    #[must_use]
    pub const fn cursor_style(&self) -> CursorStyle {
        self.cursor_style
    }

    #[must_use]
    pub const fn allow_shell_integration_cursor(&self) -> bool {
        self.allow_shell_integration_cursor
    }

    #[must_use]
    pub const fn hide_mouse_while_typing(&self) -> bool {
        self.hide_mouse_while_typing
    }

    #[must_use]
    pub const fn copy_on_select(&self) -> bool {
        self.copy_on_select
    }

    #[must_use]
    pub fn with_copy_on_select(mut self, enabled: bool) -> Self {
        self.copy_on_select = enabled;
        self
    }

    #[must_use]
    pub const fn allow_remote_clipboard_write(&self) -> bool {
        self.allow_remote_clipboard_write
    }

    #[must_use]
    pub fn with_remote_clipboard_write(mut self, allowed: bool) -> Self {
        self.allow_remote_clipboard_write = allowed;
        self
    }

    #[must_use]
    pub fn with_terminal_preferences(
        mut self,
        cursor_style: CursorStyle,
        allow_shell_integration_cursor: bool,
        hide_mouse_while_typing: bool,
    ) -> Self {
        self.cursor_style = cursor_style;
        self.allow_shell_integration_cursor = allow_shell_integration_cursor;
        self.hide_mouse_while_typing = hide_mouse_while_typing;
        self
    }
}

impl Default for TerminalAppearance {
    fn default() -> Self {
        Self {
            theme: TerminalTheme::ClearDark,
            font_family: if cfg!(target_os = "linux") {
                "JetBrains Mono"
            } else {
                "Cascadia Mono"
            }
            .to_owned(),
            font_size: 14,
            background: 0x21_27_34,
            foreground: 0xe6_e6_e6,
            cursor_style: CursorStyle::Block,
            allow_shell_integration_cursor: false,
            hide_mouse_while_typing: true,
            copy_on_select: true,
            allow_remote_clipboard_write: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Platform {
    Posix,
    Windows,
}

#[derive(Clone, Debug)]
pub struct ResolveInput {
    pub platform: Platform,
    pub user_home: String,
    pub environment: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Roots {
    pub ghosthub_home: String,
    pub config: String,
    pub state: String,
    pub helpers: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum ResolveErrorKind {
    NotLocalAbsolute,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolveError {
    input: String,
    kind: ResolveErrorKind,
}

impl ResolveError {
    #[must_use]
    pub fn input(&self) -> &str {
        &self.input
    }

    #[must_use]
    pub const fn kind(&self) -> ResolveErrorKind {
        self.kind
    }
}

impl fmt::Display for ResolveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} must be a local absolute path ({:?})",
            self.input, self.kind
        )
    }
}

impl std::error::Error for ResolveError {}

/// Resolve the application roots from injected platform, home, and
/// environment values.
///
/// # Errors
///
/// Returns a blocking error when a present override or required user home is
/// not a local absolute path under the selected platform's syntax.
pub fn resolve_roots(input: &ResolveInput) -> Result<Roots, ResolveError> {
    let home_override = resolve_override(input, GHOSTHUB_HOME)?;
    let config_override = resolve_override(input, CONFIG_HOME)?;
    let state_override = resolve_override(input, STATE_HOME)?;

    let ghosthub_home = if let Some(home) = &home_override {
        home.clone()
    } else {
        let home = resolve_user_home(input)?;
        join(input.platform, &home, ".ghosthub")
    };

    let config = if let Some(config) = config_override {
        config
    } else if home_override.is_some() || input.platform == Platform::Windows {
        join(input.platform, &ghosthub_home, "config")
    } else {
        let home = resolve_user_home(input)?;
        join(input.platform, &home, ".config/ghosthub")
    };

    let state = if let Some(state) = state_override {
        state
    } else {
        match input.platform {
            Platform::Posix => ghosthub_home.clone(),
            Platform::Windows => join(input.platform, &ghosthub_home, "state"),
        }
    };

    let helpers = join(input.platform, &ghosthub_home, "helpers");

    Ok(Roots {
        ghosthub_home,
        config,
        state,
        helpers,
    })
}

fn resolve_override(
    input: &ResolveInput,
    name: &'static str,
) -> Result<Option<String>, ResolveError> {
    input
        .environment
        .get(name)
        .map(|value| validate(input.platform, name, value))
        .transpose()
}

fn resolve_user_home(input: &ResolveInput) -> Result<String, ResolveError> {
    let name = match input.platform {
        Platform::Posix => "HOME",
        Platform::Windows => "USERPROFILE",
    };
    validate(input.platform, name, &input.user_home)
}

fn validate(platform: Platform, input: &str, value: &str) -> Result<String, ResolveError> {
    let valid = match platform {
        Platform::Posix => value.starts_with('/'),
        Platform::Windows => is_windows_drive_rooted(value),
    };

    if !valid {
        return Err(ResolveError {
            input: input.to_owned(),
            kind: ResolveErrorKind::NotLocalAbsolute,
        });
    }

    Ok(match platform {
        Platform::Posix => value.to_owned(),
        Platform::Windows => value.replace('/', "\\"),
    })
}

fn is_windows_drive_rooted(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

fn join(platform: Platform, base: &str, child: &str) -> String {
    match platform {
        Platform::Posix => {
            let base = base.trim_end_matches('/');
            if base.is_empty() {
                format!("/{}", child.trim_start_matches('/'))
            } else {
                format!("{base}/{}", child.trim_matches('/'))
            }
        }
        Platform::Windows => {
            let base = base.trim_end_matches(['\\', '/']);
            let child = child.replace('/', "\\");
            format!("{base}\\{}", child.trim_matches('\\'))
        }
    }
}
