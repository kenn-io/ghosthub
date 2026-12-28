//! Windows WSL2 (`[wsl]`) Settings pane and native Linux (`[local]`) tmux
//! settings section in Hosts → Local.

#[cfg(windows)]
use gpui::px;
use gpui::{Context, FontWeight, KeyDownEvent, div, prelude::*};
use workspace::{LocalSettingsDraft, WslSettingsDraft};

use super::{
    RootView, SETTINGS_FIELD_CHARACTER_LIMIT, UI_MONOSPACE_FONT, dialog_text, is_paste_shortcut,
    theme,
};

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum WslField {
    #[default]
    Distro,
    TmuxBinary,
    SocketDirectory,
    Save,
    Reset,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl WslField {
    const ALL: [Self; 5] = [
        Self::Distro,
        Self::TmuxBinary,
        Self::SocketDirectory,
        Self::Save,
        Self::Reset,
    ];
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct WslEditor {
    pub(super) draft: WslSettingsDraft,
    pub(super) field: WslField,
    pub(super) selected_all: bool,
    pub(super) notice: Option<String>,
    pub(super) error: Option<String>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl WslEditor {
    pub(super) fn new(draft: WslSettingsDraft) -> Self {
        Self {
            draft,
            field: WslField::Distro,
            selected_all: false,
            notice: None,
            error: None,
        }
    }

    pub(super) fn focus_edge(&mut self, reverse: bool) {
        self.field = if reverse {
            *WslField::ALL.last().expect("non-empty")
        } else {
            WslField::ALL[0]
        };
        self.selected_all = false;
    }

    pub(super) fn advance_focus(&mut self, reverse: bool) -> bool {
        let index = WslField::ALL
            .iter()
            .position(|candidate| *candidate == self.field)
            .unwrap_or(0);
        self.selected_all = false;
        if reverse {
            if index == 0 {
                true
            } else {
                self.field = WslField::ALL[index - 1];
                false
            }
        } else if index + 1 >= WslField::ALL.len() {
            true
        } else {
            self.field = WslField::ALL[index + 1];
            false
        }
    }

    pub(super) fn text_mut(&mut self) -> Option<&mut String> {
        match self.field {
            WslField::Distro => Some(&mut self.draft.distro),
            WslField::TmuxBinary => Some(&mut self.draft.tmux_binary),
            WslField::SocketDirectory => Some(&mut self.draft.socket_directory),
            WslField::Save | WslField::Reset => None,
        }
    }
}

#[cfg_attr(windows, allow(dead_code))]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum LocalField {
    #[default]
    TmuxBinary,
    SocketDirectory,
    Save,
}

#[cfg_attr(windows, allow(dead_code))]
impl LocalField {
    const ALL: [Self; 3] = [Self::TmuxBinary, Self::SocketDirectory, Self::Save];
}

#[cfg_attr(windows, allow(dead_code))]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct LocalEditor {
    pub(super) draft: LocalSettingsDraft,
    pub(super) field: LocalField,
    pub(super) selected_all: bool,
    pub(super) notice: Option<String>,
    pub(super) error: Option<String>,
}

#[cfg_attr(windows, allow(dead_code))]
impl LocalEditor {
    pub(super) fn new(draft: LocalSettingsDraft) -> Self {
        Self {
            draft,
            field: LocalField::TmuxBinary,
            selected_all: false,
            notice: None,
            error: None,
        }
    }

    pub(super) fn text_mut(&mut self) -> Option<&mut String> {
        match self.field {
            LocalField::TmuxBinary => Some(&mut self.draft.tmux_binary),
            LocalField::SocketDirectory => Some(&mut self.draft.socket_directory),
            LocalField::Save => None,
        }
    }

    pub(super) fn advance_focus(&mut self, reverse: bool) -> bool {
        let index = LocalField::ALL
            .iter()
            .position(|candidate| *candidate == self.field)
            .unwrap_or(0);
        self.selected_all = false;
        if reverse {
            if index == 0 {
                true
            } else {
                self.field = LocalField::ALL[index - 1];
                false
            }
        } else if index + 1 >= LocalField::ALL.len() {
            true
        } else {
            self.field = LocalField::ALL[index + 1];
            false
        }
    }
}

fn apply_text_key(
    target: &mut String,
    selected_all: &mut bool,
    event: &KeyDownEvent,
    paste: Option<String>,
) -> bool {
    let key = event.keystroke.key.to_ascii_lowercase();
    if is_paste_shortcut(&event.keystroke) {
        if !event.is_held
            && let Some(text) = paste
        {
            if *selected_all {
                target.clear();
            }
            for character in text.chars().filter(|c| !c.is_control()) {
                if target.chars().count() >= SETTINGS_FIELD_CHARACTER_LIMIT {
                    break;
                }
                target.push(character);
            }
            *selected_all = false;
            return true;
        }
        return false;
    }
    if key == "backspace" || (key == "delete" && *selected_all) {
        if *selected_all {
            target.clear();
        } else {
            target.pop();
        }
        *selected_all = false;
        return true;
    }
    if let Some(text) = dialog_text(&event.keystroke) {
        if *selected_all {
            target.clear();
        }
        for character in text.chars().filter(|c| !c.is_control()) {
            if target.chars().count() >= SETTINGS_FIELD_CHARACTER_LIMIT {
                break;
            }
            target.push(character);
        }
        *selected_all = false;
        return true;
    }
    false
}

impl RootView {
    #[cfg(windows)]
    fn save_wsl_settings(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self
            .settings_dialog
            .as_ref()
            .map(|dialog| dialog.wsl_editor.draft.clone())
        else {
            return;
        };
        match self.workspace.save_wsl_settings(&draft) {
            Ok(saved) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.wsl_editor.draft = saved;
                    dialog.wsl_editor.error = None;
                    dialog.wsl_editor.notice = Some("Saved.".to_owned());
                }
            }
            Err(error) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.wsl_editor.error = Some(error.to_string());
                    dialog.wsl_editor.notice = None;
                }
            }
        }
        cx.notify();
    }

    #[cfg(windows)]
    fn reset_wsl_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.wsl_editor.draft = WslSettingsDraft {
                distro: String::new(),
                tmux_binary: "/usr/bin/tmux".to_owned(),
                socket_directory: String::new(),
            };
        }
        self.save_wsl_settings(cx);
    }

    #[cfg(windows)]
    pub(super) fn edit_wsl_setting(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_ascii_lowercase();
        let paste = is_paste_shortcut(&event.keystroke)
            .then(|| cx.read_from_clipboard().and_then(|item| item.text()))
            .flatten();
        let field = self
            .settings_dialog
            .as_ref()
            .map_or(WslField::Distro, |dialog| dialog.wsl_editor.field);
        match field {
            WslField::Save => {
                if matches!(key.as_str(), "enter" | "space") && !event.is_held {
                    self.save_wsl_settings(cx);
                }
                cx.stop_propagation();
                return;
            }
            WslField::Reset => {
                if matches!(key.as_str(), "enter" | "space") && !event.is_held {
                    self.reset_wsl_settings(cx);
                }
                cx.stop_propagation();
                return;
            }
            WslField::Distro | WslField::TmuxBinary | WslField::SocketDirectory => {}
        }
        if key == "enter" && !event.is_held {
            self.save_wsl_settings(cx);
            cx.stop_propagation();
            return;
        }
        let Some(dialog) = &mut self.settings_dialog else {
            cx.stop_propagation();
            return;
        };
        let editor = &mut dialog.wsl_editor;
        if key == "a" && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform) {
            editor.selected_all = true;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let mut selected_all = editor.selected_all;
        if let Some(target) = editor.text_mut()
            && apply_text_key(target, &mut selected_all, event, paste)
        {
            editor.selected_all = selected_all;
            editor.notice = None;
            editor.error = None;
        }
        cx.notify();
        cx.stop_propagation();
    }

    #[cfg(windows)]
    #[allow(clippy::too_many_lines)]
    pub(super) fn settings_wsl_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let dialog = self.settings_dialog.as_ref().expect("settings open");
        let editor = &dialog.wsl_editor;
        let focused = dialog.sidebar_focus.is_none();
        let active_field = focused.then_some(editor.field);
        let has_wsl = self.workspace.has_wsl_host();

        let mut body = div()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .rounded_md()
            .border_1()
            .border_color(theme::LINE)
            .bg(theme::PANEL);

        if !has_wsl {
            body = body.child(div().text_xs().text_color(theme::TEXT_SECONDARY).child(
                "wsl.exe was not found on this machine. Saved values apply once WSL2 is installed.",
            ));
        }

        body = body
            .child(settings_input_row(
                "wsl-distro",
                "Distro",
                "Default WSL distro",
                "Leave blank to use Windows's default WSL2 distro.",
                &editor.draft.distro,
                active_field == Some(WslField::Distro),
                active_field == Some(WslField::Distro) && editor.selected_all,
                cx.listener(|this, _, window, cx| {
                    if let Some(dialog) = &mut this.settings_dialog {
                        dialog.sidebar_focus = None;
                        dialog.wsl_editor.field = WslField::Distro;
                        dialog.wsl_editor.selected_all = false;
                    }
                    window.focus(&this.settings_focus, cx);
                    cx.notify();
                }),
            ))
            .child(settings_input_row(
                "wsl-tmux-binary",
                "Tmux binary",
                "/usr/bin/tmux",
                "Absolute POSIX path inside WSL.",
                &editor.draft.tmux_binary,
                active_field == Some(WslField::TmuxBinary),
                active_field == Some(WslField::TmuxBinary) && editor.selected_all,
                cx.listener(|this, _, window, cx| {
                    if let Some(dialog) = &mut this.settings_dialog {
                        dialog.sidebar_focus = None;
                        dialog.wsl_editor.field = WslField::TmuxBinary;
                        dialog.wsl_editor.selected_all = false;
                    }
                    window.focus(&this.settings_focus, cx);
                    cx.notify();
                }),
            ))
            .child(settings_input_row(
                "wsl-socket-directory",
                "Socket directory",
                "Default tmux socket",
                "Optional absolute POSIX path passed as TMUX_TMPDIR.",
                &editor.draft.socket_directory,
                active_field == Some(WslField::SocketDirectory),
                active_field == Some(WslField::SocketDirectory) && editor.selected_all,
                cx.listener(|this, _, window, cx| {
                    if let Some(dialog) = &mut this.settings_dialog {
                        dialog.sidebar_focus = None;
                        dialog.wsl_editor.field = WslField::SocketDirectory;
                        dialog.wsl_editor.selected_all = false;
                    }
                    window.focus(&this.settings_focus, cx);
                    cx.notify();
                }),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("wsl-save-settings")
                            .px_3()
                            .py_1()
                            .rounded_sm()
                            .border_1()
                            .border_color(if active_field == Some(WslField::Save) {
                                theme::ACCENT
                            } else {
                                theme::ACCENT_FILL
                            })
                            .bg(theme::ACCENT_FILL)
                            .text_sm()
                            .text_color(theme::ON_FILL)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                            .child("Save")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(dialog) = &mut this.settings_dialog {
                                    dialog.sidebar_focus = None;
                                    dialog.wsl_editor.field = WslField::Save;
                                }
                                window.focus(&this.settings_focus, cx);
                                this.save_wsl_settings(cx);
                            })),
                    )
                    .child(
                        div()
                            .id("wsl-reset-settings")
                            .px_3()
                            .py_1()
                            .rounded_sm()
                            .border_1()
                            .border_color(if active_field == Some(WslField::Reset) {
                                theme::ACCENT
                            } else {
                                theme::OUTLINE
                            })
                            .text_sm()
                            .text_color(theme::TEXT)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::HOVER))
                            .child("Reset to Defaults")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(dialog) = &mut this.settings_dialog {
                                    dialog.sidebar_focus = None;
                                    dialog.wsl_editor.field = WslField::Reset;
                                }
                                window.focus(&this.settings_focus, cx);
                                this.reset_wsl_settings(cx);
                            })),
                    ),
            );

        if let Some(error) = &editor.error {
            body = body.child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        } else if let Some(notice) = &editor.notice {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(theme::SUCCESS)
                    .child(notice.clone()),
            );
        }

        let form = div()
            .w_full()
            .max_w(px(640.0))
            .flex()
            .flex_col()
            .gap_6()
            .child(Self::terminal_settings_section(
                "WSL2 Host",
                body.into_any_element(),
            ));

        div()
            .id("settings-wsl-editor")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .child(form)
            .into_any_element()
    }

    #[cfg(not(windows))]
    pub(super) fn save_local_host_settings(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self
            .settings_dialog
            .as_ref()
            .map(|dialog| dialog.local_editor.draft.clone())
        else {
            return;
        };
        match self.workspace.save_local_settings(&draft) {
            Ok(saved) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.local_editor.draft = saved;
                    dialog.local_editor.error = None;
                    dialog.local_editor.notice = Some("Saved.".to_owned());
                }
            }
            Err(error) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.local_editor.error = Some(error.to_string());
                    dialog.local_editor.notice = None;
                }
            }
        }
        cx.notify();
    }

    #[cfg(not(windows))]
    pub(super) fn edit_local_host_setting(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_ascii_lowercase();
        let paste = is_paste_shortcut(&event.keystroke)
            .then(|| cx.read_from_clipboard().and_then(|item| item.text()))
            .flatten();
        let field = self
            .settings_dialog
            .as_ref()
            .map_or(LocalField::TmuxBinary, |dialog| dialog.local_editor.field);
        if field == LocalField::Save {
            if matches!(key.as_str(), "enter" | "space") && !event.is_held {
                self.save_local_host_settings(cx);
            }
            cx.stop_propagation();
            return;
        }
        if key == "enter" && !event.is_held {
            self.save_local_host_settings(cx);
            cx.stop_propagation();
            return;
        }
        let Some(dialog) = &mut self.settings_dialog else {
            cx.stop_propagation();
            return;
        };
        let editor = &mut dialog.local_editor;
        if key == "a" && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform) {
            editor.selected_all = true;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let mut selected_all = editor.selected_all;
        if let Some(target) = editor.text_mut()
            && apply_text_key(target, &mut selected_all, event, paste)
        {
            editor.selected_all = selected_all;
            editor.notice = None;
            editor.error = None;
        }
        cx.notify();
        cx.stop_propagation();
    }

    #[cfg(not(windows))]
    #[allow(clippy::too_many_lines)]
    pub(super) fn local_tmux_settings_section(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let dialog = self.settings_dialog.as_ref().expect("settings open");
        let editor = &dialog.local_editor;
        let focused = dialog.sidebar_focus.is_none() && dialog.host_editor.is_none();
        let active_field = focused.then_some(editor.field);

        let mut section = div()
            .mt_4()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded_md()
            .border_1()
            .border_color(theme::LINE)
            .bg(theme::PANEL)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::TEXT)
                    .child("Local Tmux"),
            )
            .child(settings_input_row(
                "local-tmux-binary",
                "Tmux binary",
                "/usr/bin/tmux",
                "Absolute POSIX path.",
                &editor.draft.tmux_binary,
                active_field == Some(LocalField::TmuxBinary),
                active_field == Some(LocalField::TmuxBinary) && editor.selected_all,
                cx.listener(|this, _, window, cx| {
                    if let Some(dialog) = &mut this.settings_dialog {
                        dialog.sidebar_focus = None;
                        dialog.local_editor.field = LocalField::TmuxBinary;
                        dialog.local_editor.selected_all = false;
                    }
                    window.focus(&this.settings_focus, cx);
                    cx.notify();
                }),
            ))
            .child(settings_input_row(
                "local-socket-directory",
                "Socket directory",
                "Default tmux socket",
                "Optional absolute POSIX path passed as TMUX_TMPDIR.",
                &editor.draft.socket_directory,
                active_field == Some(LocalField::SocketDirectory),
                active_field == Some(LocalField::SocketDirectory) && editor.selected_all,
                cx.listener(|this, _, window, cx| {
                    if let Some(dialog) = &mut this.settings_dialog {
                        dialog.sidebar_focus = None;
                        dialog.local_editor.field = LocalField::SocketDirectory;
                        dialog.local_editor.selected_all = false;
                    }
                    window.focus(&this.settings_focus, cx);
                    cx.notify();
                }),
            ))
            .child(
                div().flex().justify_end().child(
                    div()
                        .id("local-save-settings")
                        .px_3()
                        .py_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(if active_field == Some(LocalField::Save) {
                            theme::ACCENT
                        } else {
                            theme::ACCENT_FILL
                        })
                        .bg(theme::ACCENT_FILL)
                        .text_sm()
                        .text_color(theme::ON_FILL)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                        .child("Save")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(dialog) = &mut this.settings_dialog {
                                dialog.sidebar_focus = None;
                                dialog.local_editor.field = LocalField::Save;
                            }
                            window.focus(&this.settings_focus, cx);
                            this.save_local_host_settings(cx);
                        })),
                ),
            );

        if let Some(error) = &editor.error {
            section = section.child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        } else if let Some(notice) = &editor.notice {
            section = section.child(
                div()
                    .text_xs()
                    .text_color(theme::SUCCESS)
                    .child(notice.clone()),
            );
        }

        section.into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn settings_input_row(
    id: &'static str,
    label: &'static str,
    placeholder: &'static str,
    helper: &'static str,
    value: &str,
    focused: bool,
    selected: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::Div {
    let display = if value.is_empty() {
        if focused {
            "▏".to_owned()
        } else {
            placeholder.to_owned()
        }
    } else if focused && !selected {
        format!("{value}▏")
    } else {
        value.to_owned()
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::TEXT_SECONDARY)
                .child(label),
        )
        .child(
            div()
                .id(id)
                .w_full()
                .px_3()
                .py_2()
                .rounded_sm()
                .border_1()
                .border_color(if focused {
                    theme::ACCENT
                } else {
                    theme::OUTLINE
                })
                .bg(theme::FIELD)
                .text_sm()
                .font_family(UI_MONOSPACE_FONT)
                .cursor_text()
                .text_color(if value.is_empty() && !focused {
                    theme::TEXT_MUTED
                } else {
                    theme::TEXT
                })
                .on_click(on_click)
                .child(
                    div()
                        .when(focused && selected && !value.is_empty(), |el| {
                            el.bg(theme::ACCENT_SOFT)
                        })
                        .child(display),
                ),
        )
        .child(div().text_xs().text_color(theme::TEXT_MUTED).child(helper))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_and_local_editors_cycle_through_all_fields_in_tab_order() {
        let mut wsl = WslEditor::new(WslSettingsDraft {
            distro: "Ubuntu".to_owned(),
            tmux_binary: "/usr/bin/tmux".to_owned(),
            socket_directory: String::new(),
        });
        assert_eq!(wsl.field, WslField::Distro);
        assert!(!wsl.advance_focus(false));
        assert_eq!(wsl.field, WslField::TmuxBinary);
        assert!(!wsl.advance_focus(false));
        assert_eq!(wsl.field, WslField::SocketDirectory);
        assert!(!wsl.advance_focus(false));
        assert_eq!(wsl.field, WslField::Save);
        assert!(!wsl.advance_focus(false));
        assert_eq!(wsl.field, WslField::Reset);
        assert!(wsl.advance_focus(false));

        wsl.focus_edge(true);
        assert_eq!(wsl.field, WslField::Reset);
        assert!(!wsl.advance_focus(true));
        assert_eq!(wsl.field, WslField::Save);

        let mut local = LocalEditor::new(LocalSettingsDraft {
            tmux_binary: "/usr/bin/tmux".to_owned(),
            socket_directory: String::new(),
        });
        assert_eq!(local.field, LocalField::TmuxBinary);
        assert!(!local.advance_focus(false));
        assert_eq!(local.field, LocalField::SocketDirectory);
        assert!(!local.advance_focus(false));
        assert_eq!(local.field, LocalField::Save);
        assert!(local.advance_focus(false));
    }
}
