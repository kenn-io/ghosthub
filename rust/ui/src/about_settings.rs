use gpui::{ClipboardItem, Context, FontWeight, div, prelude::*, px, rgb};
use workspace::AppUpdateState;

use super::{RootView, UI_MONOSPACE_FONT};

fn info_row(label: &'static str, value: String, monospace: bool) -> gpui::AnyElement {
    let mut value_el = div().text_sm().text_color(rgb(0xe1_e5ec));
    if monospace {
        value_el = value_el.font_family(UI_MONOSPACE_FONT);
    }
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .py_1()
        .child(div().text_sm().text_color(rgb(0x8f_96a3)).child(label))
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

impl RootView {
    #[allow(clippy::too_many_lines)] // Declarative GPUI About and Updates settings layout.
    pub(super) fn settings_about_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let build = self.workspace.build_info();
        let update = self.workspace.update_state();
        let busy = update.is_busy();

        let mut details = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_4()
            .rounded_md()
            .border_1()
            .border_color(rgb(0x2a_2f39))
            .bg(rgb(0x13_161c))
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
            AppUpdateState::Idle => (String::new(), 0x8f_96a3),
            AppUpdateState::Checking => ("Checking for updates…".to_owned(), 0x9b_a4b3),
            AppUpdateState::UpToDate { channel } => (format!("Up to date ({channel})"), 0x73_c991),
            AppUpdateState::Available(offer) => (
                format!(
                    "Update available: {} ({}, {})",
                    offer.version(),
                    offer.format().as_str(),
                    format_size(offer.size_bytes())
                ),
                0x6e_b5ff,
            ),
            AppUpdateState::Downloading(offer) => (
                format!("Downloading and verifying {}…", offer.version()),
                0x9b_a4b3,
            ),
            AppUpdateState::Downloaded { offer, .. } => {
                (format!("Verified {} ready", offer.version()), 0x73_c991)
            }
            AppUpdateState::InstallerLaunched { offer, .. } => (
                format!("Installer opened for {}", offer.version()),
                0x73_c991,
            ),
            AppUpdateState::Failed { message, .. } => (message.clone(), 0xd0_7070),
        };

        let mut check_button = div()
            .id("check-for-updates")
            .px_3()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(rgb(0x3a_404c))
            .text_sm()
            .text_color(rgb(if busy { 0x6f_7785 } else { 0xe1_e5ec }))
            .child(if matches!(update, AppUpdateState::Checking) {
                "Checking…"
            } else {
                "Check for Updates"
            });
        if !busy {
            check_button = check_button
                .cursor_pointer()
                .hover(|style| style.bg(rgb(0x29_2e38)))
                .on_click(cx.listener(|this, _, _, cx| {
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
                        .bg(rgb(0x1d_5f9a))
                        .text_sm()
                        .text_color(rgb(0xf0_f4fa))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(0x25_6fb0)))
                        .child(install_label)
                        .on_click(cx.listener(|this, _, _, cx| {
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
                        .border_color(rgb(0x3a_404c))
                        .text_sm()
                        .text_color(rgb(0xc8_cfd9))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(0x29_2e38)))
                        .child("Open Download")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.open_url(&download_url);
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
            .border_color(rgb(0x2a_2f39))
            .bg(rgb(0x13_161c))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xe1_e5ec))
                    .child("Updates"),
            )
            .child(actions);

        if !status_text.is_empty() {
            updates_card = updates_card.child(
                div()
                    .text_sm()
                    .text_color(rgb(status_color))
                    .child(status_text),
            );
        }

        match &update {
            AppUpdateState::Downloaded { path, command, .. } => {
                let copied_command = command.clone();
                updates_card = updates_card
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_3()
                            .rounded_sm()
                            .bg(rgb(0x0f_1218))
                            .border_1()
                            .border_color(rgb(0x2a_2f39))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x8f_96a3))
                                    .child(format!("Saved to {path}")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(UI_MONOSPACE_FONT)
                                    .text_color(rgb(0xe1_e5ec))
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
                                .border_color(rgb(0x3a_404c))
                                .text_xs()
                                .text_color(rgb(0xe1_e5ec))
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(0x29_2e38)))
                                .child("Copy Command")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copied_command.clone(),
                                    ));
                                })),
                        ),
                    );
            }
            AppUpdateState::InstallerLaunched { path, .. } => {
                updates_card = updates_card.child(
                    div()
                        .text_xs()
                        .font_family(UI_MONOSPACE_FONT)
                        .text_color(rgb(0x8f_96a3))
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
