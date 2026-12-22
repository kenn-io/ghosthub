use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use config::{
    ApplicationConfig, CursorStyle, Roots, SshHostSettings, TerminalAppearance, TerminalTheme,
};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[test]
fn native_linux_configuration_round_trips_independently_of_wsl() {
    let parsed = ApplicationConfig::from_toml(
        "[local]\ntmux-binary = '/opt/tmux'\nsocket-directory = '/tmp/native-tmux'\n\
         [wsl]\ndistro = 'Ubuntu'\ntmux-binary = '/usr/local/bin/tmux'\n",
    )
    .expect("native Linux configuration");
    assert_eq!(parsed.local().tmux_binary(), "/opt/tmux");
    assert_eq!(parsed.local().socket_directory(), Some("/tmp/native-tmux"));
    assert_eq!(parsed.wsl().tmux_binary(), "/usr/local/bin/tmux");
    let root = temporary_root("native-round-trip");
    let roots = roots_at(&root);
    parsed.save(&roots).expect("save native configuration");
    let loaded = ApplicationConfig::load(&roots).expect("load native configuration");
    assert_eq!(loaded, parsed);
    fs::remove_dir_all(root).expect("remove native configuration fixture");
}

#[test]
fn missing_application_config_uses_documented_defaults() {
    let root = temporary_root("missing");
    let roots = roots_at(&root);

    let loaded = ApplicationConfig::load(&roots).expect("missing config uses defaults");

    assert_eq!(loaded.wsl().distro(), None);
    assert_eq!(loaded.wsl().tmux_binary(), "/usr/bin/tmux");
    assert_eq!(loaded.wsl().socket_directory(), None);
    #[cfg(target_os = "linux")]
    assert_eq!(loaded.terminal().font_family(), "JetBrains Mono");
    #[cfg(not(target_os = "linux"))]
    assert_eq!(loaded.terminal().font_family(), "Cascadia Mono");
    assert_eq!(loaded.terminal().font_size(), 14);
    assert_eq!(loaded.terminal().theme(), TerminalTheme::ClearDark);
    assert_eq!(loaded.terminal().background(), 0x21_27_34);
    assert_eq!(loaded.terminal().foreground(), 0xe6_e6_e6);
    assert_eq!(loaded.terminal().cursor_style(), CursorStyle::Block);
    assert!(!loaded.terminal().allow_shell_integration_cursor());
    assert!(loaded.terminal().hide_mouse_while_typing());
    assert!(loaded.terminal().copy_on_select());
    assert!(loaded.terminal().allow_remote_clipboard_write());
}

#[test]
fn application_config_projects_all_read_only_settings() {
    let parsed = ApplicationConfig::from_toml(
        r##"
            [wsl]
            distro = "Ubuntu Dev"
            tmux-binary = "/opt/tmux/bin/tmux"
            socket-directory = "/run/user/1000/tmux"

            [terminal]
            font-family = "Iosevka Term"
            font-size = 16
            background = "#102030"
            foreground = "#f0e0d0"
            cursor-style = "underline"
            shell-integration-cursor = true
            mouse-hide-while-typing = false
            copy-on-select = false
            clipboard-write = false
        "##,
    )
    .expect("parse complete application config");

    assert_eq!(parsed.wsl().distro(), Some("Ubuntu Dev"));
    assert_eq!(parsed.wsl().tmux_binary(), "/opt/tmux/bin/tmux");
    assert_eq!(parsed.wsl().socket_directory(), Some("/run/user/1000/tmux"));
    assert_eq!(parsed.terminal().font_family(), "Iosevka Term");
    assert_eq!(parsed.terminal().font_size(), 16);
    assert_eq!(parsed.terminal().background(), 0x10_20_30);
    assert_eq!(parsed.terminal().foreground(), 0xf0_e0_d0);
    assert_eq!(parsed.terminal().cursor_style(), CursorStyle::Underline);
    assert!(parsed.terminal().allow_shell_integration_cursor());
    assert!(!parsed.terminal().hide_mouse_while_typing());
    assert!(!parsed.terminal().copy_on_select());
    assert!(!parsed.terminal().allow_remote_clipboard_write());
}

#[test]
fn present_application_config_is_loaded_from_the_resolved_config_root() {
    let root = temporary_root("present");
    fs::create_dir_all(&root).expect("create temporary config root");
    fs::write(
        root.join("config.toml"),
        "[wsl]\ndistro = \"Ubuntu-Test\"\n",
    )
    .expect("write application config");

    let loaded = ApplicationConfig::load(&roots_at(&root)).expect("load application config");

    assert_eq!(loaded.wsl().distro(), Some("Ubuntu-Test"));
    fs::remove_dir_all(root).expect("remove temporary config root");
}

#[test]
fn malformed_or_unknown_configuration_is_rejected() {
    for contents in [
        "[local]\ntmux-binary = 'tmux'\n",
        "[local]\nsocket-directory = 'relative'\n",
        "[local]\ndistro = 'Ubuntu'\n",
        "[wsl\ndistro = \"Ubuntu\"",
        "[wsl]\nunknown = true\n",
        "[unknown]\nvalue = true\n",
    ] {
        assert!(
            ApplicationConfig::from_toml(contents).is_err(),
            "must reject {contents:?}"
        );
    }
}

#[test]
fn invalid_runtime_values_are_rejected_before_workspace_creation() {
    for contents in [
        "[wsl]\ndistro = \"\"\n",
        "[wsl]\ntmux-binary = \"usr/bin/tmux\"\n",
        "[wsl]\nsocket-directory = \"tmp/tmux\"\n",
        "[terminal]\nfont-family = \"\"\n",
        "[terminal]\nfont-size = 0\n",
        "[terminal]\nbackground = \"112233\"\n",
        "[terminal]\nforeground = \"#xyzxyz\"\n",
    ] {
        assert!(
            ApplicationConfig::from_toml(contents).is_err(),
            "must reject {contents:?}"
        );
    }
}

#[test]
fn ssh_hosts_round_trip_through_the_application_config() {
    let root = temporary_root("ssh-round-trip");
    let roots = roots_at(&root);
    let mut config = ApplicationConfig::default();
    let host = SshHostSettings::new(
        "Studio",
        "studio.example",
        Some("user-a".to_owned()),
        Some(2222),
        "/opt/homebrew/bin/tmux",
        Some("/run/user/501/tmux".to_owned()),
    )
    .expect("valid SSH host")
    .with_forward_agent(Some(true))
    .with_compression(false);

    config
        .replace_ssh_hosts(&roots, vec![host])
        .expect("persist SSH host");
    let loaded = ApplicationConfig::load(&roots).expect("reload SSH host");

    assert_eq!(loaded.ssh_hosts().len(), 1);
    let loaded = &loaded.ssh_hosts()[0];
    assert_eq!(loaded.name(), "Studio");
    assert_eq!(loaded.hostname(), "studio.example");
    assert_eq!(loaded.user(), Some("user-a"));
    assert_eq!(loaded.port(), Some(2222));
    assert_eq!(loaded.tmux_binary(), "/opt/homebrew/bin/tmux");
    assert_eq!(loaded.socket_directory(), Some("/run/user/501/tmux"));
    assert_eq!(loaded.forward_agent(), Some(true));
    assert!(!loaded.compression());
    fs::remove_dir_all(root).expect("remove temporary config root");
}

#[test]
fn ssh_hosts_discover_tmux_automatically_by_default() {
    let parsed = ApplicationConfig::from_toml(
        r#"
            [[ssh-host]]
            name = "Studio"
            hostname = "studio.example"
        "#,
    )
    .expect("parse automatic SSH host");

    assert_eq!(parsed.ssh_hosts()[0].tmux_binary(), "");
    assert_eq!(parsed.ssh_hosts()[0].forward_agent(), None);
    assert!(parsed.ssh_hosts()[0].compression());

    let explicit = ApplicationConfig::from_toml(
        r#"
            [[ssh-host]]
            name = "Studio"
            hostname = "studio.example"
            tmux-binary = "/usr/bin/tmux"
            forward-agent = false
            compression = false
        "#,
    )
    .expect("parse explicit Linux path");

    assert_eq!(explicit.ssh_hosts()[0].tmux_binary(), "/usr/bin/tmux");
    assert_eq!(explicit.ssh_hosts()[0].forward_agent(), Some(false));
    assert!(!explicit.ssh_hosts()[0].compression());
}

#[test]
fn saving_over_an_existing_config_replaces_it_without_temporary_files() {
    let root = temporary_root("atomic-replace");
    let roots = roots_at(&root);
    let mut config = ApplicationConfig::default();
    config.save(&roots).expect("persist initial config");
    let host = SshHostSettings::new(
        "Studio",
        "studio.example",
        None,
        None,
        "/usr/bin/tmux",
        None,
    )
    .expect("valid SSH host");

    config
        .replace_ssh_hosts(&roots, vec![host])
        .expect("atomically replace existing config");

    let loaded = ApplicationConfig::load(&roots).expect("load replaced config");
    assert_eq!(loaded.ssh_hosts()[0].hostname(), "studio.example");
    assert_eq!(loaded.ssh_hosts()[0].tmux_binary(), "/usr/bin/tmux");
    let entries = fs::read_dir(&root)
        .expect("read config directory")
        .collect::<Result<Vec<_>, _>>()
        .expect("read config entries");
    assert_eq!(entries.len(), 1, "temporary config files must be removed");
    assert_eq!(entries[0].file_name(), "config.toml");
    fs::remove_dir_all(root).expect("remove temporary config root");
}

#[test]
fn duplicate_ssh_endpoints_are_rejected_before_persistence() {
    let root = temporary_root("ssh-duplicates");
    let roots = roots_at(&root);
    let mut config = ApplicationConfig::default();
    let first = SshHostSettings::new(
        "Studio",
        "studio.example",
        Some("user-a".to_owned()),
        None,
        "/usr/bin/tmux",
        None,
    )
    .expect("valid SSH host");
    let second = SshHostSettings::new(
        "Duplicate",
        "studio.example",
        Some("user-a".to_owned()),
        None,
        "/usr/local/bin/tmux",
        None,
    )
    .expect("valid SSH host");

    let error = config
        .replace_ssh_hosts(&roots, vec![first, second])
        .expect_err("duplicate endpoint must fail");

    assert!(error.to_string().contains("configured more than once"));
    assert!(!root.join("config.toml").exists());
}

#[test]
fn failed_ssh_host_persistence_preserves_the_loaded_configuration() {
    let root = temporary_root("ssh-write-failure");
    fs::write(&root, "not a directory").expect("create blocking config file");
    let roots = roots_at(&root);
    let mut config = ApplicationConfig::default();
    let host = SshHostSettings::new(
        "Studio",
        "studio.example",
        Some("user-a".to_owned()),
        None,
        "/usr/bin/tmux",
        None,
    )
    .expect("valid SSH host");

    let error = config
        .replace_ssh_hosts(&roots, vec![host])
        .expect_err("persistence must fail when the config root is a file");

    assert!(error.to_string().contains("create"));
    assert!(
        config.ssh_hosts().is_empty(),
        "failed persistence must not change the in-memory settings"
    );
    fs::remove_file(root).expect("remove blocking config file");
}

#[test]
fn terminal_appearance_round_trips_without_changing_other_settings() {
    let root = temporary_root("appearance-round-trip");
    let roots = roots_at(&root);
    let mut config = ApplicationConfig::from_toml("[wsl]\ndistro = \"Ubuntu\"\n")
        .expect("valid starting configuration");
    let appearance = TerminalAppearance::new("Berkeley Mono", 15, "#111820", "#e4e8ef", false)
        .expect("valid appearance")
        .with_terminal_preferences(CursorStyle::Bar, true, false)
        .with_copy_on_select(false);

    config
        .replace_terminal_appearance(&roots, appearance)
        .expect("persist appearance");
    let loaded = ApplicationConfig::load(&roots).expect("reload appearance");

    assert_eq!(loaded.wsl().distro(), Some("Ubuntu"));
    assert_eq!(loaded.terminal().font_family(), "Berkeley Mono");
    assert_eq!(loaded.terminal().font_size(), 15);
    assert_eq!(loaded.terminal().background(), 0x11_18_20);
    assert_eq!(loaded.terminal().foreground(), 0xe4_e8_ef);
    assert!(!loaded.terminal().allow_remote_clipboard_write());
    assert_eq!(loaded.terminal().cursor_style(), CursorStyle::Bar);
    assert!(loaded.terminal().allow_shell_integration_cursor());
    assert!(!loaded.terminal().hide_mouse_while_typing());
    assert!(!loaded.terminal().copy_on_select());
    fs::remove_dir_all(root).expect("remove temporary config root");
}

#[test]
fn built_in_terminal_theme_round_trips_without_redundant_color_overrides() {
    let root = temporary_root("built-in-appearance-round-trip");
    let roots = roots_at(&root);
    let mut config = ApplicationConfig::default();
    let appearance = TerminalAppearance::themed(
        TerminalTheme::Novel,
        "Cascadia Mono",
        15,
        "#000000",
        "#ffffff",
        true,
    )
    .expect("valid built-in appearance");

    config
        .replace_terminal_appearance(&roots, appearance)
        .expect("persist built-in appearance");
    let contents = fs::read_to_string(root.join("config.toml")).expect("read saved config");
    let loaded = ApplicationConfig::load(&roots).expect("reload built-in appearance");

    assert_eq!(loaded.terminal().theme(), TerminalTheme::Novel);
    assert_eq!(loaded.terminal().background(), 0xdf_db_c3);
    assert_eq!(loaded.terminal().foreground(), 0x4d_2f_2d);
    assert!(contents.contains("theme = \"novel\""));
    assert!(!contents.contains("background ="));
    assert!(!contents.contains("foreground ="));
    fs::remove_dir_all(root).expect("remove temporary config root");
}

#[test]
fn color_only_configuration_is_preserved_as_custom() {
    let config = ApplicationConfig::from_toml(
        "[terminal]\nfont-family = \"Iosevka Term\"\nbackground = \"#102030\"\nforeground = \"#f0e0d0\"\n",
    )
    .expect("load legacy color-only appearance");

    assert_eq!(config.terminal().theme(), TerminalTheme::Custom);
    assert_eq!(config.terminal().background(), 0x10_20_30);
    assert_eq!(config.terminal().foreground(), 0xf0_e0_d0);
}

#[test]
fn failed_appearance_persistence_preserves_the_loaded_configuration() {
    let root = temporary_root("appearance-write-failure");
    fs::write(&root, "not a directory").expect("create blocking config file");
    let roots = roots_at(&root);
    let mut config = ApplicationConfig::default();
    let appearance = TerminalAppearance::new("Berkeley Mono", 15, "#111820", "#e4e8ef", true)
        .expect("valid appearance");

    let error = config
        .replace_terminal_appearance(&roots, appearance)
        .expect_err("persistence must fail when the config root is a file");

    assert!(error.to_string().contains("create"));
    assert_eq!(config.terminal(), &TerminalAppearance::default());
    fs::remove_file(root).expect("remove blocking config file");
}

fn temporary_root(label: &str) -> PathBuf {
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "ghosthub-config-{label}-{}-{sequence}",
        std::process::id()
    ))
}

fn roots_at(root: &std::path::Path) -> Roots {
    let value = root.to_string_lossy().into_owned();
    Roots {
        ghosthub_home: value.clone(),
        config: value.clone(),
        state: value.clone(),
        helpers: value,
    }
}

#[test]
fn hidden_session_patterns_match_whole_names_and_persist_without_changing_hosts() {
    let mut config = ApplicationConfig::from_toml(r#"
[sidebar]
hidden-session-patterns = [" scratch-* ", "", "build-?", "scratch-*", "[literal]", "作業?", "é?", "emoji-?"]
[[ssh-host]]
name = "Studio"
hostname = "studio.example"
"#).unwrap();
    for (name, hidden) in [
        ("scratch-", true),
        ("scratch-review", true),
        ("Scratch-review", false),
        ("prefix-scratch-review", false),
        ("build-1", true),
        ("build-12", false),
        ("[literal]", true),
        ("l", false),
        ("作業中", true),
        ("éx", true),
        ("emoji-👩‍💻", true),
    ] {
        assert_eq!(config.sidebar().hides_tmux_session(name), hidden, "{name}");
    }
    let root = temporary_root("session-patterns");
    let roots = roots_at(&root);
    let mut sidebar = config.sidebar().clone();
    sidebar.hidden_session_patterns = vec![
        " scratch-* ".into(),
        String::new(),
        "scratch-*".into(),
        "build-?".into(),
    ];
    config.replace_sidebar(&roots, sidebar).unwrap();
    let loaded = ApplicationConfig::load(&roots).unwrap();
    assert_eq!(
        loaded.sidebar().hidden_session_patterns,
        ["scratch-*", "build-?"]
    );
    assert!(loaded.sidebar().hides_tmux_session("scratch-review"));
    assert_eq!(loaded.ssh_hosts()[0].name(), "Studio");
    let mut cleared = loaded.sidebar().clone();
    cleared.hidden_session_patterns.clear();
    config.replace_sidebar(&roots, cleared).unwrap();
    assert!(
        !ApplicationConfig::load(&roots)
            .unwrap()
            .sidebar()
            .hides_tmux_session("scratch-review")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn agents_preferences_round_trip_and_default_false() {
    let root = temporary_root("agents-preferences");
    let roots = roots_at(&root);

    let mut config = ApplicationConfig::load(&roots).unwrap();
    assert!(!config.agents().auto_install_agent_hooks);
    assert!(!config.agents().continue_interrupted_agents);

    config
        .replace_agents(
            &roots,
            config::AgentPreferences {
                auto_install_agent_hooks: true,
                continue_interrupted_agents: true,
            },
        )
        .unwrap();
    let loaded = ApplicationConfig::load(&roots).unwrap();
    assert!(loaded.agents().auto_install_agent_hooks);
    assert!(loaded.agents().continue_interrupted_agents);

    config
        .replace_agents(
            &roots,
            config::AgentPreferences {
                auto_install_agent_hooks: false,
                continue_interrupted_agents: false,
            },
        )
        .unwrap();
    let cleared = ApplicationConfig::load(&roots).unwrap();
    assert!(!cleared.agents().auto_install_agent_hooks);
    assert!(!cleared.agents().continue_interrupted_agents);

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn privacy_preference_defaults_true_and_round_trips() {
    let root = temporary_root("privacy-preferences");
    let roots = roots_at(&root);

    let mut config = ApplicationConfig::load(&roots).unwrap();
    assert!(config.privacy().share_anonymous_usage_data);

    config
        .replace_privacy(
            &roots,
            config::PrivacyPreferences {
                share_anonymous_usage_data: false,
            },
        )
        .unwrap();
    let loaded = ApplicationConfig::load(&roots).unwrap();
    assert!(!loaded.privacy().share_anonymous_usage_data);

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn exe_accounts_validate_normalize_tags_and_reject_duplicate_enabled_destinations() {
    let root = temporary_root("exe-accounts");
    let roots = roots_at(&root);

    let mut config = ApplicationConfig::load(&roots).unwrap();
    let first = config::ExeAccountSettings::new(
        "exe-dev",
        " Personal ",
        " exe.dev ",
        "dev, Prod dev,  staging",
        true,
    )
    .expect("valid primary account");
    assert_eq!(first.name(), "Personal");
    assert_eq!(first.ssh_destination(), "exe.dev");
    assert_eq!(first.tag_filter(), "dev, Prod, staging");
    assert_eq!(
        first.identity(),
        config::ExeAccountIdentity::new("exe.dev", "staging, DEV, prod")
    );
    assert!(config::ExeTagFilter::matches(
        &["PROD".to_owned()],
        first.tag_filter()
    ));
    assert!(!config::ExeTagFilter::matches(
        &["qa".to_owned()],
        first.tag_filter()
    ));
    assert!(config::ExeTagFilter::matches(&["anything".to_owned()], ""));

    // A disabled account may reuse the same destination without blocking persistence.
    let disabled_dup =
        config::ExeAccountSettings::new("exe-dev-2", "Work", "exe.dev", "", false).unwrap();
    config
        .replace_exe_accounts(&roots, vec![first.clone(), disabled_dup])
        .unwrap();

    let loaded = ApplicationConfig::load(&roots).unwrap();
    assert_eq!(loaded.exe_accounts().len(), 2);
    assert_eq!(loaded.exe_accounts()[0], first);
    assert!(!loaded.exe_accounts()[1].enabled());

    // Enabling a second account with the same destination must fail.
    let enabled_dup =
        config::ExeAccountSettings::new("exe-dev-2", "Work", "exe.dev", "", true).unwrap();
    let err = config
        .replace_exe_accounts(&roots, vec![first, enabled_dup])
        .expect_err("duplicate enabled destination must be rejected");
    assert!(err.to_string().contains("another enabled account"));

    assert!(config::ExeAccountSettings::new("exe-dev", "Name", "bad host", "", true).is_err());
    assert!(config::ExeAccountSettings::new("bad/key", "Name", "exe.dev", "", true).is_err());

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn wsl_and_local_settings_validate_and_persist_without_disturbing_other_sections() {
    let root = temporary_root("wsl-local-settings");
    let roots = roots_at(&root);

    let mut config = ApplicationConfig::load(&roots).unwrap();
    let wsl = config::WslSettings::new(
        Some(" Ubuntu-24.04 ".to_owned()),
        " /opt/tmux/bin/tmux ",
        Some(" /run/user/1000/tmux ".to_owned()),
    )
    .unwrap();
    config.replace_wsl(&roots, wsl.clone()).unwrap();

    let local = config::LocalSettings::new("", Some("/tmp/custom-tmux".to_owned())).unwrap();
    assert_eq!(local.tmux_binary(), "/usr/bin/tmux");
    config.replace_local(&roots, local.clone()).unwrap();

    let loaded = ApplicationConfig::load(&roots).unwrap();
    assert_eq!(loaded.wsl(), &wsl);
    assert_eq!(loaded.local(), &local);

    assert!(config::WslSettings::new(Some("bad\ndistro".into()), "/usr/bin/tmux", None).is_err());
    assert!(config::WslSettings::new(None, "relative/tmux", None).is_err());
    assert!(config::WslSettings::new(None, "/usr/bin/tmux", Some("relative/sock".into())).is_err());
    assert!(config::LocalSettings::new("relative/tmux", None).is_err());

    fs::remove_dir_all(root).unwrap();
}
