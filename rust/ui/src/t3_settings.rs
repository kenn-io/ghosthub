use super::RootView;
use gpui::{Context, FontWeight, KeyDownEvent, div, prelude::*, px, rgb};
use workspace::{SidebarT3ThreadVisibility, T3CodePreferences};

const VISIBILITIES: [SidebarT3ThreadVisibility; 2] = SidebarT3ThreadVisibility::ALL;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Editor {
    pub(super) field: usize,
}

impl Editor {
    pub(super) fn focus_edge(&mut self, _reverse: bool) {
        self.field = 0;
    }

    pub(super) fn advance_focus(&mut self, _reverse: bool) -> bool {
        self.field = 0;
        true
    }
}

fn step_visibility(preferences: &mut T3CodePreferences, reverse: bool) {
    let idx = VISIBILITIES
        .iter()
        .position(|v| *v == preferences.sidebar_visibility)
        .unwrap_or(0);
    let next = (idx + if reverse { VISIBILITIES.len() - 1 } else { 1 }) % VISIBILITIES.len();
    preferences.sidebar_visibility = VISIBILITIES[next];
}

impl RootView {
    fn update_t3_setting(
        &mut self,
        mutate: impl FnOnce(&mut T3CodePreferences),
        cx: &mut Context<Self>,
    ) {
        let result = self.workspace.update_t3_code_preferences(mutate);
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.t3_editor.field = 0;
            dialog.sidebar_focus = None;
            dialog.error = result.err().map(|error| error.to_string());
        }
        cx.notify();
    }

    pub(super) fn edit_t3_code_setting(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.settings_dialog.is_none() {
            return;
        }
        let key = event.keystroke.key.as_str();
        if matches!(key, "left" | "right" | "up" | "down" | "space" | "enter") && !event.is_held {
            let reverse = matches!(key, "left" | "up");
            self.update_t3_setting(|prefs| step_visibility(prefs, reverse), cx);
        }
        cx.stop_propagation();
    }

    pub(super) fn settings_t3_code_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let preferences = self.workspace.t3_code_preferences();
        let focused = self
            .settings_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.sidebar_focus.is_none() && dialog.t3_editor.field == 0);
        let vis_idx = VISIBILITIES
            .iter()
            .position(|v| *v == preferences.sidebar_visibility)
            .unwrap_or(0);

        let options = ["Watched only", "Active & watched"];
        let mut group = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .p(px(2.0))
            .rounded_md()
            .border_1()
            .border_color(rgb(if focused { 0x4a_8fcf } else { 0x30_3642 }))
            .bg(rgb(0x13_171f));
        for (index, option) in options.iter().enumerate() {
            let is_selected = index == vis_idx;
            group = group.child(
                div()
                    .id(("t3-visibility", index))
                    .px_3()
                    .py_1()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .text_color(rgb(if is_selected { 0xff_ffff } else { 0xb5_becc }))
                    .when(is_selected, |el| el.bg(rgb(0x24_527c)))
                    .when(!is_selected, |el| el.hover(|el| el.bg(rgb(0x22_2834))))
                    .child(*option)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.update_t3_setting(
                            |prefs| prefs.sidebar_visibility = VISIBILITIES[index],
                            cx,
                        );
                        window.focus(&this.settings_focus);
                    })),
            );
        }

        let mut body = div()
            .id("settings-t3-code-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_6()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0x8f_96a3))
                            .child("SIDEBAR"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(0xd4_dae4))
                                    .child("Threads"),
                            )
                            .child(group),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x9b_a4b3))
                            .child("Active & watched lists unsettled, snoozed, and working threads under each host without showing settled history."),
                    ),
            );

        if let Some(error) = self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.error.as_ref())
        {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(rgb(0xd0_7070))
                    .child(error.clone()),
            );
        }

        body.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t3_settings_editor_steps_sidebar_visibility_and_cycles_focus() {
        let mut prefs = T3CodePreferences::default();
        let mut editor = Editor::default();
        assert!(editor.advance_focus(false));
        assert!(editor.advance_focus(true));

        step_visibility(&mut prefs, false);
        assert_eq!(
            prefs.sidebar_visibility,
            SidebarT3ThreadVisibility::ActiveAndWatched
        );
        step_visibility(&mut prefs, true);
        assert_eq!(
            prefs.sidebar_visibility,
            SidebarT3ThreadVisibility::WatchedOnly
        );
    }
}
