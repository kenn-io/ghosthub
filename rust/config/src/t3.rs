//! T3 Code sidebar visibility and appearance preferences, plus allowlisted
//! T3 Code Desktop `client-settings.json` reading.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SidebarT3ThreadVisibility {
    #[default]
    WatchedOnly,
    ActiveAndWatched,
}

impl SidebarT3ThreadVisibility {
    pub const ALL: [Self; 2] = [Self::WatchedOnly, Self::ActiveAndWatched];

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::WatchedOnly => "Watched only",
            Self::ActiveAndWatched => "Active & watched",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum T3AppearanceColorScheme {
    #[default]
    MatchGhosthub,
    System,
    Light,
    Dark,
}

impl T3AppearanceColorScheme {
    pub const ALL: [Self; 4] = [Self::MatchGhosthub, Self::System, Self::Light, Self::Dark];

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::MatchGhosthub => "Match Ghosthub",
            Self::System => "Follow System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    #[must_use]
    pub const fn resolved_t3_mode(self, ghosthub_mode: &str) -> &'static str {
        match self {
            Self::MatchGhosthub => {
                if ghosthub_mode.eq_ignore_ascii_case("light") {
                    "light"
                } else if ghosthub_mode.eq_ignore_ascii_case("dark") {
                    "dark"
                } else {
                    "system"
                }
            }
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum T3ChatWidth {
    #[default]
    Comfortable,
    Wide,
    Full,
}

impl T3ChatWidth {
    pub const ALL: [Self; 3] = [Self::Comfortable, Self::Wide, Self::Full];

    #[must_use]
    pub const fn raw_value(self) -> &'static str {
        match self {
            Self::Comfortable => "comfortable",
            Self::Wide => "wide",
            Self::Full => "full",
        }
    }

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Comfortable => "Comfortable",
            Self::Wide => "Wide",
            Self::Full => "Full",
        }
    }

    fn from_raw(raw: &str) -> Option<Self> {
        match raw {
            "comfortable" => Some(Self::Comfortable),
            "wide" => Some(Self::Wide),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum T3DiffLayout {
    #[default]
    Stacked,
    Split,
}

impl T3DiffLayout {
    pub const ALL: [Self; 2] = [Self::Stacked, Self::Split];

    #[must_use]
    pub const fn raw_value(self) -> &'static str {
        match self {
            Self::Stacked => "stacked",
            Self::Split => "split",
        }
    }

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Stacked => "Stacked",
            Self::Split => "Split",
        }
    }

    fn from_raw(raw: &str) -> Option<Self> {
        match raw {
            "stacked" => Some(Self::Stacked),
            "split" => Some(Self::Split),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum T3DiffColorScheme {
    #[default]
    RedGreen,
    BlueOrange,
}

impl T3DiffColorScheme {
    pub const ALL: [Self; 2] = [Self::RedGreen, Self::BlueOrange];

    #[must_use]
    pub const fn raw_value(self) -> &'static str {
        match self {
            Self::RedGreen => "red-green",
            Self::BlueOrange => "blue-orange",
        }
    }

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::RedGreen => "Red / Green",
            Self::BlueOrange => "Blue / Orange",
        }
    }

    fn from_raw(raw: &str) -> Option<Self> {
        match raw {
            "red-green" => Some(Self::RedGreen),
            "blue-orange" => Some(Self::BlueOrange),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct T3AppearancePreferences {
    pub color_scheme: T3AppearanceColorScheme,
    pub uses_custom_layout_and_typography: bool,
    pub chat_width: T3ChatWidth,
    pub interface_font_size: i32,
    pub code_font_size: i32,
    pub diff_layout: T3DiffLayout,
    pub diff_color_scheme: T3DiffColorScheme,
    pub word_wrap: bool,
}

impl T3AppearancePreferences {
    pub const DEFAULT_INTERFACE_FONT_SIZE: i32 = 16;
    pub const DEFAULT_CODE_FONT_SIZE: i32 = 13;
    pub const MIN_INTERFACE_FONT_SIZE: i32 = 12;
    pub const MAX_INTERFACE_FONT_SIZE: i32 = 20;
    pub const MIN_CODE_FONT_SIZE: i32 = 10;
    pub const MAX_CODE_FONT_SIZE: i32 = 18;

    #[must_use]
    pub const fn clamped_interface_font_size(size: i32) -> i32 {
        if size < Self::MIN_INTERFACE_FONT_SIZE {
            Self::MIN_INTERFACE_FONT_SIZE
        } else if size > Self::MAX_INTERFACE_FONT_SIZE {
            Self::MAX_INTERFACE_FONT_SIZE
        } else {
            size
        }
    }

    #[must_use]
    pub const fn clamped_code_font_size(size: i32) -> i32 {
        if size < Self::MIN_CODE_FONT_SIZE {
            Self::MIN_CODE_FONT_SIZE
        } else if size > Self::MAX_CODE_FONT_SIZE {
            Self::MAX_CODE_FONT_SIZE
        } else {
            size
        }
    }

    pub const fn normalize(&mut self) {
        self.interface_font_size = Self::clamped_interface_font_size(self.interface_font_size);
        self.code_font_size = Self::clamped_code_font_size(self.code_font_size);
    }
}

impl Default for T3AppearancePreferences {
    fn default() -> Self {
        Self {
            color_scheme: T3AppearanceColorScheme::MatchGhosthub,
            uses_custom_layout_and_typography: false,
            chat_width: T3ChatWidth::Comfortable,
            interface_font_size: Self::DEFAULT_INTERFACE_FONT_SIZE,
            code_font_size: Self::DEFAULT_CODE_FONT_SIZE,
            diff_layout: T3DiffLayout::Stacked,
            diff_color_scheme: T3DiffColorScheme::RedGreen,
            word_wrap: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct T3CodePreferences {
    pub sidebar_visibility: SidebarT3ThreadVisibility,
    pub appearance: T3AppearancePreferences,
}

impl T3CodePreferences {
    pub const fn normalize(&mut self) {
        self.appearance.normalize();
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct T3ResolvedAppearancePayload {
    /// T3 Code's `t3code:theme-appearance-mode` (`system`, `light`, or `dark`).
    pub appearance_mode: String,
    /// Sorted-key JSON object of allowlisted `t3code:client-settings:v1` appearance keys.
    pub client_settings_patch_json: String,
}

const ALLOWED_FONT_FAMILY_KEYS: [&str; 4] = [
    "fontFamilySans",
    "fontFamilyComposer",
    "fontFamilyCode",
    "fontFamilyTerminal",
];

pub struct T3DesktopClientSettingsReader;

impl T3DesktopClientSettingsReader {
    #[must_use]
    pub fn default_settings_file() -> Option<PathBuf> {
        if let Ok(raw_home) = std::env::var("T3CODE_HOME") {
            let trimmed = raw_home.trim();
            if !trimmed.is_empty() {
                return Some(
                    PathBuf::from(trimmed)
                        .join("userdata")
                        .join("client-settings.json"),
                );
            }
        }
        let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let home = std::env::var(home_var).ok()?;
        let trimmed = home.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(
            PathBuf::from(trimmed)
                .join(".t3")
                .join("userdata")
                .join("client-settings.json"),
        )
    }

    #[must_use]
    pub fn desktop_settings_exist(file_path: &Path) -> bool {
        file_path.is_file()
    }

    /// Reads appearance-only keys from T3 Code Desktop's `client-settings.json`.
    /// Non-appearance preferences (browser profiles, notifications, account/server keys)
    /// are excluded so Ghosthub never copies unrelated desktop state across hosts.
    #[must_use]
    pub fn load_appearance_patch(file_path: &Path) -> BTreeMap<String, Value> {
        let Ok(bytes) = fs::read(file_path) else {
            return BTreeMap::new();
        };
        let Ok(Value::Object(raw)) = serde_json::from_slice::<Value>(&bytes) else {
            return BTreeMap::new();
        };
        let mut filtered = BTreeMap::new();

        if let Some(raw_width) = raw.get("chatWidth").and_then(Value::as_str)
            && let Some(width) = T3ChatWidth::from_raw(raw_width)
        {
            filtered.insert(
                "chatWidth".to_owned(),
                Value::String(width.raw_value().to_owned()),
            );
        }
        if let Some(raw_preview) = raw.get("htmlPreviewWidth").and_then(Value::as_str)
            && matches!(raw_preview, "chat" | "wide" | "full")
        {
            filtered.insert(
                "htmlPreviewWidth".to_owned(),
                Value::String(raw_preview.to_owned()),
            );
        }
        if let Some(size) = integer_value(raw.get("fontSizeInterface")) {
            filtered.insert(
                "fontSizeInterface".to_owned(),
                Value::from(T3AppearancePreferences::clamped_interface_font_size(size)),
            );
        }
        if let Some(size) = integer_value(raw.get("fontSizePrompt")) {
            filtered.insert(
                "fontSizePrompt".to_owned(),
                Value::from(T3AppearancePreferences::clamped_interface_font_size(size)),
            );
        }
        if let Some(size) = integer_value(raw.get("fontSizeCode")) {
            filtered.insert(
                "fontSizeCode".to_owned(),
                Value::from(T3AppearancePreferences::clamped_code_font_size(size)),
            );
        }
        if let Some(size) = integer_value(raw.get("fontSizeTerminal")) {
            filtered.insert(
                "fontSizeTerminal".to_owned(),
                Value::from(size.clamp(10, 20)),
            );
        }
        for key in ALLOWED_FONT_FAMILY_KEYS {
            if let Some(value) = raw.get(key).and_then(Value::as_str) {
                filtered.insert(key.to_owned(), Value::String(value.to_owned()));
            }
        }
        if let Some(smoothing) = raw.get("fontSmoothing").and_then(Value::as_bool) {
            filtered.insert("fontSmoothing".to_owned(), Value::Bool(smoothing));
        }
        if let Some(contrast) = integer_value(raw.get("appearanceContrast")) {
            filtered.insert(
                "appearanceContrast".to_owned(),
                Value::from(contrast.clamp(75, 125)),
            );
        }
        if let Some(opacity) = integer_value(raw.get("glassOpacity")) {
            filtered.insert(
                "glassOpacity".to_owned(),
                Value::from(opacity.clamp(0, 100)),
            );
        }
        if let Some(raw_layout) = raw.get("diffLayout").and_then(Value::as_str)
            && let Some(layout) = T3DiffLayout::from_raw(raw_layout)
        {
            filtered.insert(
                "diffLayout".to_owned(),
                Value::String(layout.raw_value().to_owned()),
            );
        }
        if let Some(raw_color) = raw.get("diffColorScheme").and_then(Value::as_str)
            && let Some(scheme) = T3DiffColorScheme::from_raw(raw_color)
        {
            filtered.insert(
                "diffColorScheme".to_owned(),
                Value::String(scheme.raw_value().to_owned()),
            );
        }
        if let Some(collapsed) = raw.get("diffFilesCollapsed").and_then(Value::as_bool) {
            filtered.insert("diffFilesCollapsed".to_owned(), Value::Bool(collapsed));
        }
        if let Some(word_wrap) = raw.get("wordWrap").and_then(Value::as_bool) {
            filtered.insert("wordWrap".to_owned(), Value::Bool(word_wrap));
        }
        if let Some(math) = raw.get("mathRenderingEnabled").and_then(Value::as_bool) {
            filtered.insert("mathRenderingEnabled".to_owned(), Value::Bool(math));
        }

        filtered
    }

    #[must_use]
    pub fn seeded_preferences(
        file_path: &Path,
        mut base: T3AppearancePreferences,
    ) -> T3AppearancePreferences {
        let patch = Self::load_appearance_patch(file_path);
        if let Some(raw_width) = patch.get("chatWidth").and_then(Value::as_str)
            && let Some(width) = T3ChatWidth::from_raw(raw_width)
        {
            base.chat_width = width;
        }
        if let Some(size) = integer_value(patch.get("fontSizeInterface")) {
            base.interface_font_size = T3AppearancePreferences::clamped_interface_font_size(size);
        }
        if let Some(size) = integer_value(patch.get("fontSizeCode")) {
            base.code_font_size = T3AppearancePreferences::clamped_code_font_size(size);
        }
        if let Some(raw_layout) = patch.get("diffLayout").and_then(Value::as_str)
            && let Some(layout) = T3DiffLayout::from_raw(raw_layout)
        {
            base.diff_layout = layout;
        }
        if let Some(raw_color) = patch.get("diffColorScheme").and_then(Value::as_str)
            && let Some(scheme) = T3DiffColorScheme::from_raw(raw_color)
        {
            base.diff_color_scheme = scheme;
        }
        if let Some(word_wrap) = patch.get("wordWrap").and_then(Value::as_bool) {
            base.word_wrap = word_wrap;
        }
        base
    }

    #[must_use]
    pub fn resolved_payload(
        mut preferences: T3AppearancePreferences,
        ghosthub_appearance_mode: &str,
        desktop_settings_file: Option<&Path>,
    ) -> T3ResolvedAppearancePayload {
        preferences.normalize();
        let mut patch = desktop_settings_file
            .map(Self::load_appearance_patch)
            .unwrap_or_default();
        if preferences.uses_custom_layout_and_typography {
            patch.insert(
                "chatWidth".to_owned(),
                Value::String(preferences.chat_width.raw_value().to_owned()),
            );
            patch.insert(
                "fontSizeInterface".to_owned(),
                Value::from(preferences.interface_font_size),
            );
            patch.insert(
                "fontSizeCode".to_owned(),
                Value::from(preferences.code_font_size),
            );
            patch.insert(
                "diffLayout".to_owned(),
                Value::String(preferences.diff_layout.raw_value().to_owned()),
            );
            patch.insert(
                "diffColorScheme".to_owned(),
                Value::String(preferences.diff_color_scheme.raw_value().to_owned()),
            );
            patch.insert("wordWrap".to_owned(), Value::Bool(preferences.word_wrap));
        } else {
            patch
                .entry("chatWidth".to_owned())
                .or_insert_with(|| Value::String(T3ChatWidth::Comfortable.raw_value().to_owned()));
            patch
                .entry("fontSizeInterface".to_owned())
                .or_insert_with(|| {
                    Value::from(T3AppearancePreferences::DEFAULT_INTERFACE_FONT_SIZE)
                });
            patch
                .entry("fontSizeCode".to_owned())
                .or_insert_with(|| Value::from(T3AppearancePreferences::DEFAULT_CODE_FONT_SIZE));
            patch
                .entry("diffLayout".to_owned())
                .or_insert_with(|| Value::String(T3DiffLayout::Stacked.raw_value().to_owned()));
            patch
                .entry("diffColorScheme".to_owned())
                .or_insert_with(|| {
                    Value::String(T3DiffColorScheme::RedGreen.raw_value().to_owned())
                });
            patch
                .entry("wordWrap".to_owned())
                .or_insert_with(|| Value::Bool(true));
        }

        // BTreeMap iteration is sorted by key; serde_json::Map preserves BTreeMap order by default.
        let object: Map<String, Value> = patch.into_iter().collect();
        let json =
            serde_json::to_string(&Value::Object(object)).unwrap_or_else(|_| "{}".to_owned());

        T3ResolvedAppearancePayload {
            appearance_mode: preferences
                .color_scheme
                .resolved_t3_mode(ghosthub_appearance_mode)
                .to_owned(),
            client_settings_patch_json: json,
        }
    }
}

#[allow(clippy::cast_possible_truncation)] // Clamped to [-1_000_000, 1_000_000].
fn integer_value(raw: Option<&Value>) -> Option<i32> {
    let number = raw?.as_number()?;
    if let Some(value) = number.as_i64() {
        return i32::try_from(value.clamp(-1_000_000, 1_000_000)).ok();
    }
    let float = number.as_f64()?;
    if !float.is_finite() || !(-1_000_000.0..=1_000_000.0).contains(&float) {
        return None;
    }
    Some(float.round() as i32)
}
