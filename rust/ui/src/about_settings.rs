use gpui::{ClipboardItem, Context, FontWeight, KeyDownEvent, div, prelude::*, px};
use workspace::AppUpdateState;

use super::{RootView, UI_MONOSPACE_FONT, theme};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum AboutAction {
    CheckForUpdates,
    ApplyUpdate,
    OpenDownload(String),
    CopyCommand(String),
}

pub(super) fn about_actions(update: &AppUpdateState) -> Vec<AboutAction> {
    if update.is_busy() {
        return Vec::new();
    }
    let mut actions = vec![AboutAction::CheckForUpdates];
    if let Some(offer) = update.offer() {
        actions.push(AboutAction::ApplyUpdate);
        actions.push(AboutAction::OpenDownload(offer.url().to_owned()));
    }
    if let AppUpdateState::Downloaded { command, .. } = update {
        actions.push(AboutAction::CopyCommand(command.clone()));
    }
    actions
}

fn info_row(label: &'static str, value: String, monospace: bool) -> gpui::AnyElement {
    let mut value_el = div().text_sm().text_color(theme::TEXT);
    if monospace {
        value_el = value_el.font_family(UI_MONOSPACE_FONT);
    }
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .py_1()
        .child(div().text_sm().text_color(theme::TEXT_MUTED).child(label))
        .child(value_el.child(value))
        .into_any_element()
}

fn format_size(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const KIB: u64 = 1024;
    if bytes >= MIB {
        let whole = bytes / MIB;
        let tenths = ((bytes % MIB) * 10) / MIB;
        format!("{whole}.{tenths} MB")
    } else if bytes >= KIB {
        format!("{} KB", bytes / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn manual_upgrade_steps(format: &str) -> &'static str {
    match format {
        "zip" => {
            "Quit Ghosthub, run this in PowerShell to extract, replace your Ghosthub folder with the extracted files, then relaunch."
        }
        "msi" => "Quit Ghosthub and run this command in Command Prompt or PowerShell to upgrade.",
        _ => {
            "Quit Ghosthub, run this in a local terminal to extract, replace your Ghosthub folder with the extracted files, then relaunch."
        }
    }
}

impl RootView {
    pub(super) fn about_action_count(&self) -> usize {
        about_actions(&self.workspace.update_state()).len()
    }

    pub(super) fn edit_about_setting(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_ascii_lowercase();
        if !matches!(key.as_str(), "enter" | "space") || event.is_held {
            cx.stop_propagation();
            return;
        }
        let actions = about_actions(&self.workspace.update_state());
        let focus = self
            .settings_dialog
            .as_ref()
            .map_or(0, |dialog| dialog.about_focus);
        let Some(action) = actions.get(focus) else {
            cx.stop_propagation();
            return;
        };
        match action {
            AboutAction::CheckForUpdates => {
                self.workspace.check_for_updates();
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.sidebar_focus = Some(super::SettingsPane::About);
                }
            }
            AboutAction::ApplyUpdate => {
                self.workspace.download_and_apply_update();
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.sidebar_focus = Some(super::SettingsPane::About);
                }
            }
            AboutAction::OpenDownload(url) => {
                cx.open_url(url);
            }
            AboutAction::CopyCommand(command) => {
                cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
            }
        }
        cx.notify();
        cx.stop_propagation();
    }

    #[allow(clippy::too_many_lines)] // Declarative GPUI About and Updates settings layout.
    pub(super) fn settings_about_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let build = self.workspace.build_info();
        let update = self.workspace.update_state();
        let busy = update.is_busy();
        let dialog = self.settings_dialog.as_ref().expect("settings open");
        let focused_index = dialog.sidebar_focus.is_none().then_some(dialog.about_focus);

        let mut details = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_4()
            .rounded_md()
            .border_1()
            .border_color(theme::LINE)
            .bg(theme::PANEL)
            .child(info_row("Version", build.version().to_owned(), true))
            .child(info_row(
                "Channel",
                build.channel().display_name().to_owned(),
                false,
            ))
            .child(info_row("Target", build.target_label(), true));

        if let Some(commit) = build.short_commit() {
            details = details.child(info_row("Commit", commit.to_owned(), true));
        }
        if let Some(kwt) = build.short_kwt_revision() {
            details = details.child(info_row("Bundled kwt", kwt.to_owned(), true));
        }

        let (status_text, status_color) = match &update {
            AppUpdateState::Idle => (String::new(), theme::TEXT_MUTED),
            AppUpdateState::Checking => ("Checking for updates…".to_owned(), theme::TEXT_SECONDARY),
            AppUpdateState::UpToDate { channel } => {
                (format!("Up to date ({channel})"), theme::SUCCESS)
            }
            AppUpdateState::UnavailableForPlatform { channel } => (
                format!("No update package available for this platform ({channel})"),
                theme::TEXT_SECONDARY,
            ),
            AppUpdateState::Available(offer) => (
                format!(
                    "Update available: {} ({}, {})",
                    offer.version(),
                    offer.format().as_str(),
                    format_size(offer.size_bytes())
                ),
                theme::ACCENT,
            ),
            AppUpdateState::Downloading(offer) => (
                format!("Downloading and verifying {}…", offer.version()),
                theme::TEXT_SECONDARY,
            ),
            AppUpdateState::Downloaded { offer, .. } => (
                format!("Verified {} ready", offer.version()),
                theme::SUCCESS,
            ),
            AppUpdateState::InstallerLaunched { offer, .. } => (
                format!("Installer opened for {}", offer.version()),
                theme::SUCCESS,
            ),
            AppUpdateState::Failed { message, .. } => (message.clone(), theme::DANGER),
        };

        let mut check_button = div()
            .id("check-for-updates")
            .px_3()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(if !busy && focused_index == Some(0) {
                theme::ACCENT
            } else {
                theme::OUTLINE
            })
            .text_sm()
            .text_color(if busy { theme::TEXT_MUTED } else { theme::TEXT })
            .child(if matches!(update, AppUpdateState::Checking) {
                "Checking…"
            } else {
                "Check for Updates"
            });
        if !busy {
            check_button = check_button
                .cursor_pointer()
                .hover(|style| style.bg(theme::HOVER))
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(dialog) = &mut this.settings_dialog {
                        dialog.sidebar_focus = Some(super::SettingsPane::About);
                    }
                    window.focus(&this.settings_focus, cx);
                    this.workspace.check_for_updates();
                    cx.notify();
                }));
        }

        let mut actions = div().flex().items_center().gap_2().child(check_button);

        if let Some(offer) = update.offer().cloned()
            && !busy
        {
            let install_label = match &update {
                AppUpdateState::InstallerLaunched { .. } => "Run Installer Again",
                _ if offer.supports_msi_install() => "Download & Install",
                AppUpdateState::Downloaded { .. } => "Re-verify Download",
                _ => "Download & Verify",
            };
            let download_url = offer.url().to_owned();
            actions = actions
                .child(
                    div()
                        .id("apply-app-update")
                        .px_3()
                        .py_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(if focused_index == Some(1) {
                            theme::ACCENT
                        } else {
                            theme::OUTLINE
                        })
                        .bg(theme::ACCENT_FILL)
                        .text_sm()
                        .text_color(theme::ON_FILL)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                        .child(install_label)
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(dialog) = &mut this.settings_dialog {
                                dialog.sidebar_focus = Some(super::SettingsPane::About);
                            }
                            window.focus(&this.settings_focus, cx);
                            this.workspace.download_and_apply_update();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("open-update-url")
                        .px_3()
                        .py_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(if focused_index == Some(2) {
                            theme::ACCENT
                        } else {
                            theme::OUTLINE
                        })
                        .text_sm()
                        .text_color(theme::TEXT_SOFT)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::HOVER))
                        .child("Open Download")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(dialog) = &mut this.settings_dialog {
                                dialog.sidebar_focus = None;
                                dialog.about_focus = 2;
                            }
                            window.focus(&this.settings_focus, cx);
                            cx.open_url(&download_url);
                            cx.notify();
                        })),
                );
        }

        let mut updates_card = div()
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
                    .child("Updates"),
            )
            .child(actions);

        if !status_text.is_empty() {
            updates_card =
                updates_card.child(div().text_sm().text_color(status_color).child(status_text));
        }

        match &update {
            AppUpdateState::Downloaded {
                offer,
                path,
                command,
            } => {
                let copied_command = command.clone();
                let instructions = manual_upgrade_steps(offer.format().as_str());
                updates_card = updates_card
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_SECONDARY)
                            .child(instructions),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_3()
                            .rounded_sm()
                            .bg(theme::FIELD)
                            .border_1()
                            .border_color(theme::LINE)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::TEXT_MUTED)
                                    .child(format!("Saved to {path}")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(UI_MONOSPACE_FONT)
                                    .text_color(theme::TEXT)
                                    .child(command.clone()),
                            ),
                    )
                    .child(
                        div().flex().child(
                            div()
                                .id("copy-update-command")
                                .px_3()
                                .py_1()
                                .rounded_sm()
                                .border_1()
                                .border_color(if !busy && focused_index == Some(3) {
                                    theme::ACCENT
                                } else {
                                    theme::OUTLINE
                                })
                                .text_xs()
                                .text_color(theme::TEXT)
                                .cursor_pointer()
                                .hover(|style| style.bg(theme::HOVER))
                                .child("Copy Command")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(dialog) = &mut this.settings_dialog {
                                        dialog.sidebar_focus = None;
                                        dialog.about_focus = 3;
                                    }
                                    window.focus(&this.settings_focus, cx);
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copied_command.clone(),
                                    ));
                                    cx.notify();
                                })),
                        ),
                    );
            }
            AppUpdateState::InstallerLaunched { path, .. } => {
                updates_card = updates_card.child(
                    div()
                        .text_xs()
                        .font_family(UI_MONOSPACE_FONT)
                        .text_color(theme::TEXT_MUTED)
                        .child(path.clone()),
                );
            }
            _ => {}
        }

        div()
            .id("settings-about-editor")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_6()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .max_w(px(560.0))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(details)
                    .child(updates_card),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use workspace::{UpdateOffer, UpdatePackage, UpdatePackageFormat};

    fn sample_offer() -> UpdateOffer {
        UpdateOffer::new(UpdatePackage {
            version: "v0.14.1".to_owned(),
            os: "linux".to_owned(),
            arch: "amd64".to_owned(),
            format: UpdatePackageFormat::TarGz,
            size: 4096,
            sha256: "a".repeat(64),
            url: "https://dl.kenn.sh/objects/sha256/aaa/ghosthub.tar.gz".to_owned(),
            channel: "unstable".to_owned(),
            generation: 625,
        })
    }

    #[test]
    fn about_actions_track_busy_and_available_controls() {
        assert_eq!(
            about_actions(&AppUpdateState::Idle),
            vec![AboutAction::CheckForUpdates]
        );
        assert!(about_actions(&AppUpdateState::Checking).is_empty());
        assert!(about_actions(&AppUpdateState::Downloading(sample_offer())).is_empty());
        assert_eq!(
            about_actions(&AppUpdateState::Available(sample_offer())),
            vec![
                AboutAction::CheckForUpdates,
                AboutAction::ApplyUpdate,
                AboutAction::OpenDownload(
                    "https://dl.kenn.sh/objects/sha256/aaa/ghosthub.tar.gz".to_owned()
                ),
            ]
        );
        assert_eq!(
            about_actions(&AppUpdateState::Downloaded {
                offer: sample_offer(),
                path: "/state/updates/ghosthub.tar.gz".to_owned(),
                command: "mkdir -p ghosthub-update && tar -xzf '/state/updates/ghosthub.tar.gz' -C ghosthub-update".to_owned(),
            })
            .len(),
            4
        );
    }
}
