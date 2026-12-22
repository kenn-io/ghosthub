use gpui::{Context, FontWeight, KeyDownEvent, div, prelude::*, px, rgb};

use super::{RootView, SettingsPane};

impl RootView {
    pub(super) fn set_share_anonymous_usage_data(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let result = self
            .workspace
            .update_privacy(|privacy| privacy.share_anonymous_usage_data = enabled);
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.error = result.err().map(|error| error.to_string());
        }
        cx.notify();
    }

    pub(super) fn edit_privacy_setting(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_ascii_lowercase();
        if matches!(key.as_str(), "enter" | "space" | "left" | "right") && !event.is_held {
            let next = !self
                .workspace
                .configured_privacy()
                .share_anonymous_usage_data;
            self.set_share_anonymous_usage_data(next, cx);
        }
        cx.stop_propagation();
    }

    pub(super) fn settings_privacy_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let enabled = self
            .workspace
            .configured_privacy()
            .share_anonymous_usage_data;
        let keyboard_focused = self.settings_dialog.as_ref().is_some_and(|dialog| {
            dialog.pane == SettingsPane::Privacy && dialog.sidebar_focus.is_none()
        });
        let error = self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.error.clone());

        let toggle = div()
            .id("privacy-share-anonymous-usage")
            .w_full()
            .px_4()
            .py_3()
            .rounded_md()
            .border_1()
            .border_color(rgb(if keyboard_focused {
                0x4a_8f_cf
            } else {
                0x2a_2f39
            }))
            .bg(rgb(0x13_161c))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child("Share anonymous usage data"),
                    )
                    .child(div().text_xs().text_color(rgb(0x8f_96_a3)).child(
                        "Sends at most one application-active event per day with a random installation ID, app version, and build. Never sends repository, worktree, host, session, path, command, or terminal data.",
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(38.0))
                    .h(px(22.0))
                    .p(px(3.0))
                    .flex()
                    .justify_end()
                    .when(!enabled, gpui::Styled::justify_start)
                    .rounded_full()
                    .bg(rgb(if enabled { 0x2b_72aa } else { 0x3a_404c }))
                    .child(div().size(px(16.0)).rounded_full().bg(rgb(0xf1_f4f8))),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(dialog) = &mut this.settings_dialog {
                    dialog.sidebar_focus = None;
                }
                window.focus(&this.settings_focus);
                this.set_share_anonymous_usage_data(!enabled, cx);
            }))
            .into_any_element();

        let mut form = div()
            .w_full()
            .max_w(px(900.0))
            .flex()
            .flex_col()
            .gap_6()
            .child(Self::terminal_settings_section(
                "Anonymous Usage Data",
                toggle,
            ));
        if let Some(error) = error {
            form = form.child(div().text_xs().text_color(rgb(0xd0_7070)).child(error));
        }

        div()
            .id("settings-privacy-editor")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .child(form)
            .into_any_element()
    }
}
