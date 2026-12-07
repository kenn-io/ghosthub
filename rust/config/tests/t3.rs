use std::fs;

use config::{
    ApplicationConfig, Roots, SidebarT3ThreadVisibility, T3AppearanceColorScheme,
    T3AppearancePreferences, T3ChatWidth, T3CodePreferences, T3DesktopClientSettingsReader,
    T3DiffColorScheme, T3DiffLayout,
};
use serde_json::Value;

#[test]
fn t3_code_preferences_round_trip_and_clamp_font_sizes() {
    let parsed = ApplicationConfig::from_toml(
        r#"
        [t3-code]
        sidebar-visibility = "active-and-watched"

        [t3-code.appearance]
        color-scheme = "dark"
        uses-custom-layout-and-typography = true
        chat-width = "wide"
        interface-font-size = 40
        code-font-size = 4
        diff-layout = "split"
        diff-color-scheme = "blue-orange"
        word-wrap = false
        "#,
    )
    .expect("parse t3-code config");

    let t3 = parsed.t3_code();
    assert_eq!(
        t3.sidebar_visibility,
        SidebarT3ThreadVisibility::ActiveAndWatched
    );
    assert_eq!(t3.appearance.color_scheme, T3AppearanceColorScheme::Dark);
    assert!(t3.appearance.uses_custom_layout_and_typography);
    assert_eq!(t3.appearance.chat_width, T3ChatWidth::Wide);
    assert_eq!(
        t3.appearance.interface_font_size,
        T3AppearancePreferences::MAX_INTERFACE_FONT_SIZE
    );
    assert_eq!(
        t3.appearance.code_font_size,
        T3AppearancePreferences::MIN_CODE_FONT_SIZE
    );
    assert_eq!(t3.appearance.diff_layout, T3DiffLayout::Split);
    assert_eq!(
        t3.appearance.diff_color_scheme,
        T3DiffColorScheme::BlueOrange
    );
    assert!(!t3.appearance.word_wrap);

    let temp = tempfile::tempdir().expect("tempdir");
    let roots = Roots {
        ghosthub_home: temp.path().join("home").to_string_lossy().into_owned(),
        config: temp.path().join("config").to_string_lossy().into_owned(),
        state: temp.path().join("state").to_string_lossy().into_owned(),
        helpers: temp.path().join("helpers").to_string_lossy().into_owned(),
    };

    let mut cfg = ApplicationConfig::default();
    cfg.replace_t3_code(&roots, t3).expect("save t3 config");
    let reloaded = ApplicationConfig::load(&roots).expect("reload config");
    assert_eq!(reloaded.t3_code(), t3);
}

#[test]
fn t3_code_rejects_unknown_toml_fields() {
    for content in [
        "[t3-code]\nunknown-field = true\n",
        "[t3-code.appearance]\nunknown-key = 123\n",
    ] {
        assert!(
            ApplicationConfig::from_toml(content).is_err(),
            "expected error for {content}"
        );
    }
}

#[test]
fn desktop_settings_reader_filters_non_appearance_keys_and_resolves_overrides() {
    let temp = tempfile::tempdir().expect("tempdir");
    let settings_file = temp.path().join("client-settings.json");
    fs::write(
        &settings_file,
        r#"{
            "chatWidth": "full",
            "htmlPreviewWidth": "wide",
            "fontSizeInterface": 18,
            "fontSizeCode": 99,
            "fontSizeTerminal": 8,
            "fontFamilyCode": "JetBrains Mono",
            "appearanceContrast": 150,
            "glassOpacity": -10,
            "diffLayout": "split",
            "diffColorScheme": "blue-orange",
            "wordWrap": false,
            "mathRenderingEnabled": true,
            "browserProfile": "private-profile",
            "apiToken": "secret-should-not-leak",
            "notificationsEnabled": true
        }"#,
    )
    .expect("write desktop settings");

    let patch = T3DesktopClientSettingsReader::load_appearance_patch(&settings_file);
    assert_eq!(patch.get("chatWidth"), Some(&Value::from("full")));
    assert_eq!(patch.get("htmlPreviewWidth"), Some(&Value::from("wide")));
    assert_eq!(patch.get("fontSizeInterface"), Some(&Value::from(18)));
    assert_eq!(patch.get("fontSizeCode"), Some(&Value::from(18)));
    assert_eq!(patch.get("fontSizeTerminal"), Some(&Value::from(10)));
    assert_eq!(patch.get("appearanceContrast"), Some(&Value::from(125)));
    assert_eq!(patch.get("glassOpacity"), Some(&Value::from(0)));
    assert_eq!(patch.get("wordWrap"), Some(&Value::from(false)));
    assert!(!patch.contains_key("browserProfile"));
    assert!(!patch.contains_key("apiToken"));
    assert!(!patch.contains_key("notificationsEnabled"));

    let seeded = T3DesktopClientSettingsReader::seeded_preferences(
        &settings_file,
        T3AppearancePreferences::default(),
    );
    assert_eq!(seeded.chat_width, T3ChatWidth::Full);
    assert_eq!(seeded.interface_font_size, 18);
    assert_eq!(seeded.code_font_size, 18);
    assert_eq!(seeded.diff_layout, T3DiffLayout::Split);
    assert_eq!(seeded.diff_color_scheme, T3DiffColorScheme::BlueOrange);
    assert!(!seeded.word_wrap);

    // Without custom overrides, desktop values apply and match-ghosthub tracks Ghosthub mode.
    let desktop_payload = T3DesktopClientSettingsReader::resolved_payload(
        T3CodePreferences::default().appearance,
        "dark",
        Some(&settings_file),
    );
    assert_eq!(desktop_payload.appearance_mode, "dark");
    let decoded: Value =
        serde_json::from_str(&desktop_payload.client_settings_patch_json).expect("valid json");
    assert_eq!(decoded["chatWidth"], "full");
    assert_eq!(decoded["fontFamilyCode"], "JetBrains Mono");

    // Enabling custom overrides replaces the 6 Ghosthub-managed keys while keeping desktop fonts.
    let custom = T3AppearancePreferences {
        color_scheme: T3AppearanceColorScheme::Light,
        uses_custom_layout_and_typography: true,
        chat_width: T3ChatWidth::Comfortable,
        interface_font_size: 14,
        code_font_size: 12,
        diff_layout: T3DiffLayout::Stacked,
        diff_color_scheme: T3DiffColorScheme::RedGreen,
        word_wrap: true,
    };
    let custom_payload =
        T3DesktopClientSettingsReader::resolved_payload(custom, "dark", Some(&settings_file));
    assert_eq!(custom_payload.appearance_mode, "light");
    let decoded_custom: Value =
        serde_json::from_str(&custom_payload.client_settings_patch_json).expect("valid json");
    assert_eq!(decoded_custom["chatWidth"], "comfortable");
    assert_eq!(decoded_custom["fontSizeInterface"], 14);
    assert_eq!(decoded_custom["fontSizeCode"], 12);
    assert_eq!(decoded_custom["diffLayout"], "stacked");
    assert_eq!(decoded_custom["diffColorScheme"], "red-green");
    assert_eq!(decoded_custom["wordWrap"], true);
    assert_eq!(decoded_custom["fontFamilyCode"], "JetBrains Mono");
}
