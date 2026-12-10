use config::{ApplicationConfig, KeyChord, ShortcutAction};

#[test]
fn shortcuts_resolve_defaults_and_validate_overrides_before_saving() {
    let mut keyboard = ApplicationConfig::default().keyboard().clone();
    assert_eq!(
        keyboard
            .binding(ShortcutAction::NextSession)
            .unwrap()
            .config_value(),
        "ctrl+tab"
    );
    keyboard
        .set(ShortcutAction::ToggleSidebar, Some("Alt+Shift+B"))
        .unwrap();
    assert_eq!(
        keyboard
            .binding(ShortcutAction::ToggleSidebar)
            .unwrap()
            .config_value(),
        "alt+shift+b"
    );
    keyboard
        .set(ShortcutAction::NextSession, Some("none"))
        .unwrap();
    assert!(keyboard.binding(ShortcutAction::NextSession).is_none());
    keyboard
        .set(ShortcutAction::ToggleSidebar, Some("ctrl+tab"))
        .unwrap();
    let before = keyboard.clone();
    assert!(keyboard.set(ShortcutAction::NextSession, None).is_err());
    assert_eq!(
        keyboard, before,
        "a conflicting reset keeps the previous bindings"
    );
    keyboard.set(ShortcutAction::ToggleSidebar, None).unwrap();
    keyboard.set(ShortcutAction::NextSession, None).unwrap();
    assert_eq!(keyboard, ApplicationConfig::default().keyboard().clone());
}

#[test]
fn invalid_or_conflicting_shortcuts_reject_the_configuration() {
    for chord in [
        "b",
        "shift+b",
        "ctrl+ctrl+b",
        "ctrl+shift+v",
        "ctrl+shift+c",
        "alt+f4",
        "ctrl+alt+delete",
        "ctrl+unknown",
        "ctrl+f01",
        "ctrl+",
        "ctrl+a+b",
    ] {
        assert!(KeyChord::parse(chord).is_err(), "{chord}");
    }
    for content in [
        "[keyboard.shortcuts]\nnext-session = 'ctrl+shift+b'",
        "[keyboard.shortcuts]\ntoggle-sidebar = 'ctrl+shift+v'",
        "[keyboard.shortcuts]\nunknown = 'ctrl+k'",
    ] {
        assert!(ApplicationConfig::from_toml(content).is_err(), "{content}");
    }
    let config = ApplicationConfig::from_toml(
        "[keyboard.shortcuts]\nnext-session = 'alt+right'\nprevious-session = 'none'",
    )
    .unwrap();
    assert_eq!(
        config
            .keyboard()
            .binding(ShortcutAction::NextSession)
            .unwrap()
            .display(),
        "Alt+Right"
    );
    assert!(
        config
            .keyboard()
            .binding(ShortcutAction::PreviousSession)
            .is_none()
    );
}

#[test]
fn font_zoom_shortcuts_can_be_changed_disabled_and_restored() {
    let mut keyboard = ApplicationConfig::default().keyboard().clone();
    for (action, default) in [
        (ShortcutAction::IncreaseFontSize, "ctrl+="),
        (ShortcutAction::DecreaseFontSize, "ctrl+-"),
        (ShortcutAction::ResetFontSize, "ctrl+0"),
    ] {
        assert_eq!(keyboard.binding(action).unwrap().config_value(), default);
        keyboard.set(action, Some("alt+f12")).unwrap();
        assert_eq!(keyboard.binding(action).unwrap().config_value(), "alt+f12");
        keyboard.set(action, Some("none")).unwrap();
        assert!(keyboard.binding(action).is_none());
        keyboard.set(action, None).unwrap();
        assert_eq!(keyboard.binding(action).unwrap().config_value(), default);
    }
    let before = keyboard.clone();
    assert!(
        keyboard
            .set(ShortcutAction::IncreaseFontSize, Some("ctrl+-"))
            .is_err()
    );
    assert_eq!(keyboard, before);
}

#[test]
fn command_palette_shortcut_can_be_reassigned_cleared_and_restored() {
    let mut keyboard = ApplicationConfig::default().keyboard().clone();
    assert_eq!(
        keyboard
            .binding(ShortcutAction::CommandPalette)
            .unwrap()
            .config_value(),
        "ctrl+shift+p"
    );
    keyboard
        .set(ShortcutAction::CommandPalette, Some("alt+p"))
        .unwrap();
    assert_eq!(
        keyboard
            .binding(ShortcutAction::CommandPalette)
            .unwrap()
            .config_value(),
        "alt+p"
    );
    keyboard
        .set(ShortcutAction::CommandPalette, Some("none"))
        .unwrap();
    assert!(keyboard.binding(ShortcutAction::CommandPalette).is_none());
    keyboard.set(ShortcutAction::CommandPalette, None).unwrap();
    assert_eq!(
        keyboard
            .binding(ShortcutAction::CommandPalette)
            .unwrap()
            .config_value(),
        "ctrl+shift+p"
    );
}

#[test]
fn t3_thread_finder_shortcut_defaults_to_ctrl_shift_t_and_yields_to_saved_bindings() {
    let mut keyboard = ApplicationConfig::default().keyboard().clone();
    assert_eq!(
        keyboard
            .binding(ShortcutAction::T3ThreadFinder)
            .unwrap()
            .config_value(),
        "ctrl+shift+t"
    );
    keyboard
        .set(ShortcutAction::T3ThreadFinder, Some("alt+t"))
        .unwrap();
    assert_eq!(
        keyboard
            .binding(ShortcutAction::T3ThreadFinder)
            .unwrap()
            .config_value(),
        "alt+t"
    );
    let config =
        ApplicationConfig::from_toml("[keyboard.shortcuts]\ntoggle-sidebar = 'ctrl+shift+t'")
            .unwrap();
    assert!(
        config
            .keyboard()
            .binding(ShortcutAction::T3ThreadFinder)
            .is_none()
    );
}

#[test]
fn saved_shortcuts_take_priority_over_the_implicit_palette_default() {
    let config =
        ApplicationConfig::from_toml("[keyboard.shortcuts]\ntoggle-sidebar = 'ctrl+shift+p'")
            .unwrap();
    let mut keyboard = config.keyboard().clone();
    assert_eq!(
        keyboard
            .binding(ShortcutAction::ToggleSidebar)
            .unwrap()
            .config_value(),
        "ctrl+shift+p"
    );
    assert!(keyboard.binding(ShortcutAction::CommandPalette).is_none());
    assert!(
        keyboard
            .set(ShortcutAction::CommandPalette, Some("ctrl+shift+p"))
            .is_err()
    );
    keyboard
        .set(ShortcutAction::CommandPalette, Some("alt+p"))
        .unwrap();
    keyboard.set(ShortcutAction::CommandPalette, None).unwrap();
    assert!(keyboard.binding(ShortcutAction::CommandPalette).is_none());
    keyboard.set(ShortcutAction::ToggleSidebar, None).unwrap();
    assert_eq!(
        keyboard
            .binding(ShortcutAction::CommandPalette)
            .unwrap()
            .config_value(),
        "ctrl+shift+p"
    );
    assert!(ApplicationConfig::from_toml("[keyboard.shortcuts]\ntoggle-sidebar = 'ctrl+shift+p'\ncommand-palette = 'ctrl+shift+p'").is_err());
}

#[test]
fn pane_split_shortcuts_can_be_reassigned_cleared_restored_and_yield_to_saved_bindings() {
    let mut keyboard = ApplicationConfig::default().keyboard().clone();
    for (action, default) in [
        (ShortcutAction::SplitRight, "ctrl+shift+d"),
        (ShortcutAction::SplitDown, "ctrl+shift+e"),
    ] {
        assert_eq!(keyboard.binding(action).unwrap().config_value(), default);
        keyboard.set(action, Some("alt+shift+s")).unwrap();
        assert_eq!(
            keyboard.binding(action).unwrap().config_value(),
            "alt+shift+s"
        );
        keyboard.set(action, Some("none")).unwrap();
        assert!(keyboard.binding(action).is_none());
        keyboard.set(action, None).unwrap();
        assert_eq!(keyboard.binding(action).unwrap().config_value(), default);
    }

    let config = ApplicationConfig::from_toml(
        "[keyboard.shortcuts]\ntoggle-sidebar = 'ctrl+shift+d'\nnext-session = 'ctrl+shift+e'",
    )
    .unwrap();
    let mut keyboard = config.keyboard().clone();
    assert!(keyboard.binding(ShortcutAction::SplitRight).is_none());
    assert!(keyboard.binding(ShortcutAction::SplitDown).is_none());
    assert!(
        keyboard
            .set(ShortcutAction::SplitRight, Some("ctrl+shift+d"))
            .is_err()
    );
    keyboard.set(ShortcutAction::ToggleSidebar, None).unwrap();
    assert_eq!(
        keyboard
            .binding(ShortcutAction::SplitRight)
            .unwrap()
            .config_value(),
        "ctrl+shift+d"
    );
    assert!(
        ApplicationConfig::from_toml(
            "[keyboard.shortcuts]\ntoggle-sidebar = 'ctrl+shift+d'\nsplit-right = 'ctrl+shift+d'"
        )
        .is_err()
    );
}

#[test]
fn window_shortcuts_default_to_ctrl_shift_n_and_q_and_yield_to_saved_bindings() {
    let keyboard = ApplicationConfig::default().keyboard().clone();
    for (action, default) in [
        (ShortcutAction::NewWindow, "ctrl+shift+n"),
        (ShortcutAction::Quit, "ctrl+shift+q"),
    ] {
        assert_eq!(keyboard.binding(action).unwrap().config_value(), default);
    }

    let config = ApplicationConfig::from_toml(
        "[keyboard.shortcuts]\ntoggle-sidebar = 'ctrl+shift+n'\nnext-session = 'ctrl+shift+q'",
    )
    .unwrap();
    assert!(
        config
            .keyboard()
            .binding(ShortcutAction::NewWindow)
            .is_none()
    );
    assert!(config.keyboard().binding(ShortcutAction::Quit).is_none());
}

#[test]
fn find_yields_its_default_shortcut_to_a_saved_binding() {
    let config =
        ApplicationConfig::from_toml("[keyboard.shortcuts]\ntoggle-sidebar = 'ctrl+shift+f'")
            .unwrap();
    let mut keyboard = config.keyboard().clone();
    assert!(keyboard.binding(ShortcutAction::Find).is_none());
    keyboard.set(ShortcutAction::ToggleSidebar, None).unwrap();
    assert_eq!(
        keyboard
            .binding(ShortcutAction::Find)
            .unwrap()
            .config_value(),
        "ctrl+shift+f"
    );
}
