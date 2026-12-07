use super::RootView;
use gpui::{Context, FontWeight, KeyDownEvent, div, prelude::*, px, rgb};
use workspace::{
    SidebarT3ThreadVisibility, T3AppearanceColorScheme, T3AppearancePreferences, T3ChatWidth,
    T3CodePreferences, T3DesktopClientSettingsReader, T3DiffColorScheme, T3DiffLayout,
};

const VISIBILITIES: [SidebarT3ThreadVisibility; 2] = SidebarT3ThreadVisibility::ALL;
const COLOR_SCHEMES: [T3AppearanceColorScheme; 4] = T3AppearanceColorScheme::ALL;
const CHAT_WIDTHS: [T3ChatWidth; 3] = T3ChatWidth::ALL;
const DIFF_LAYOUTS: [T3DiffLayout; 2] = T3DiffLayout::ALL;
const DIFF_COLORS: [T3DiffColorScheme; 2] = T3DiffColorScheme::ALL;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Editor {
    pub(super) field: usize,
    pub(super) custom_layout: bool,
}

impl Editor {
    #[must_use]
    pub(super) const fn new(custom_layout: bool) -> Self {
        Self {
            field: 0,
            custom_layout,
        }
    }

    #[must_use]
    pub(super) const fn field_count(&self) -> usize {
        if self.custom_layout { 9 } else { 3 }
    }

    pub(super) fn sync(&mut self, preferences: &T3CodePreferences) {
        self.custom_layout = preferences.appearance.uses_custom_layout_and_typography;
        let max = self.field_count().saturating_sub(1);
        self.field = self.field.min(max);
    }

    pub(super) fn focus_edge(&mut self, reverse: bool) {
        self.field = if reverse { self.field_count() - 1 } else { 0 };
    }

    pub(super) fn advance_focus(&mut self, reverse: bool) -> bool {
        let count = self.field_count();
        self.field = self.field.min(count.saturating_sub(1));
        if (reverse && self.field == 0) || (!reverse && self.field + 1 >= count) {
            true
        } else if reverse {
            self.field -= 1;
            false
        } else {
            self.field += 1;
            false
        }
    }
}

fn toggle_custom_layout(preferences: &mut T3CodePreferences, enabled: bool) {
    if enabled && !preferences.appearance.uses_custom_layout_and_typography {
        let defaults = T3AppearancePreferences::default();
        let is_default_custom = preferences.appearance.chat_width == defaults.chat_width
            && preferences.appearance.interface_font_size == defaults.interface_font_size
            && preferences.appearance.code_font_size == defaults.code_font_size
            && preferences.appearance.diff_layout == defaults.diff_layout
            && preferences.appearance.diff_color_scheme == defaults.diff_color_scheme
            && preferences.appearance.word_wrap == defaults.word_wrap;
        if is_default_custom
            && let Some(path) = T3DesktopClientSettingsReader::default_settings_file()
        {
            let mut seeded =
                T3DesktopClientSettingsReader::seeded_preferences(&path, preferences.appearance);
            seeded.uses_custom_layout_and_typography = true;
            preferences.appearance = seeded;
            return;
        }
    }
    preferences.appearance.uses_custom_layout_and_typography = enabled;
}

fn step_size(current: i32, min: i32, max: i32, delta: i32) -> i32 {
    (current + delta).clamp(min, max)
}

fn apply_field_step(preferences: &mut T3CodePreferences, field: usize, reverse: bool) {
    match field {
        0 => {
            let idx = VISIBILITIES
                .iter()
                .position(|v| *v == preferences.sidebar_visibility)
                .unwrap_or(0);
            let next =
                (idx + if reverse { VISIBILITIES.len() - 1 } else { 1 }) % VISIBILITIES.len();
            preferences.sidebar_visibility = VISIBILITIES[next];
        }
        1 => {
            let idx = COLOR_SCHEMES
                .iter()
                .position(|v| *v == preferences.appearance.color_scheme)
                .unwrap_or(0);
            let next =
                (idx + if reverse { COLOR_SCHEMES.len() - 1 } else { 1 }) % COLOR_SCHEMES.len();
            preferences.appearance.color_scheme = COLOR_SCHEMES[next];
        }
        2 => {
            let enabled = !preferences.appearance.uses_custom_layout_and_typography;
            toggle_custom_layout(preferences, enabled);
        }
        3 => {
            let idx = CHAT_WIDTHS
                .iter()
                .position(|v| *v == preferences.appearance.chat_width)
                .unwrap_or(1);
            let next = (idx + if reverse { CHAT_WIDTHS.len() - 1 } else { 1 }) % CHAT_WIDTHS.len();
            preferences.appearance.chat_width = CHAT_WIDTHS[next];
        }
        4 => {
            let delta = if reverse { -1 } else { 1 };
            preferences.appearance.interface_font_size = step_size(
                preferences.appearance.interface_font_size,
                T3AppearancePreferences::MIN_INTERFACE_FONT_SIZE,
                T3AppearancePreferences::MAX_INTERFACE_FONT_SIZE,
                delta,
            );
        }
        5 => {
            let delta = if reverse { -1 } else { 1 };
            preferences.appearance.code_font_size = step_size(
                preferences.appearance.code_font_size,
                T3AppearancePreferences::MIN_CODE_FONT_SIZE,
                T3AppearancePreferences::MAX_CODE_FONT_SIZE,
                delta,
            );
        }
        6 => {
            let idx = DIFF_LAYOUTS
                .iter()
                .position(|v| *v == preferences.appearance.diff_layout)
                .unwrap_or(0);
            let next =
                (idx + if reverse { DIFF_LAYOUTS.len() - 1 } else { 1 }) % DIFF_LAYOUTS.len();
            preferences.appearance.diff_layout = DIFF_LAYOUTS[next];
        }
        7 => {
            let idx = DIFF_COLORS
                .iter()
                .position(|v| *v == preferences.appearance.diff_color_scheme)
                .unwrap_or(0);
            let next = (idx + if reverse { DIFF_COLORS.len() - 1 } else { 1 }) % DIFF_COLORS.len();
            preferences.appearance.diff_color_scheme = DIFF_COLORS[next];
        }
        8 => {
            preferences.appearance.word_wrap = !preferences.appearance.word_wrap;
        }
        _ => {}
    }
}

impl RootView {
    fn update_t3_setting(
        &mut self,
        field: usize,
        mutate: impl FnOnce(&mut T3CodePreferences),
        cx: &mut Context<Self>,
    ) {
        let result = self.workspace.update_t3_code_preferences(mutate);
        let prefs = self.workspace.t3_code_preferences();
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.t3_editor.field = field;
            dialog.t3_editor.sync(&prefs);
            dialog.sidebar_focus = None;
            dialog.error = result.err().map(|error| error.to_string());
        }
        cx.notify();
    }

    pub(super) fn edit_t3_code_setting(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(dialog) = &self.settings_dialog else {
            return;
        };
        let key = event.keystroke.key.as_str();
        if matches!(key, "left" | "right" | "up" | "down" | "space" | "enter") && !event.is_held {
            let field = dialog.t3_editor.field;
            let reverse = matches!(key, "left" | "up");
            self.update_t3_setting(field, |prefs| apply_field_step(prefs, field, reverse), cx);
        }
        cx.stop_propagation();
    }

    #[allow(clippy::too_many_lines)] // Keeps the Settings -> T3 Code layout in visual order.
    pub(super) fn settings_t3_code_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let preferences = self.workspace.t3_code_preferences();
        let focused_field = self.settings_dialog.as_ref().and_then(|dialog| {
            dialog
                .sidebar_focus
                .is_none()
                .then_some(dialog.t3_editor.field)
        });
        let render_segmented = |id_prefix: &'static str,
                                label: &'static str,
                                field: usize,
                                options: &[&'static str],
                                selected_idx: usize,
                                apply: fn(&mut T3CodePreferences, usize),
                                cx: &mut Context<Self>| {
            let focused = focused_field == Some(field);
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
                let is_selected = index == selected_idx;
                group = group.child(
                    div()
                        .id((id_prefix, index))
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
                            this.update_t3_setting(field, |prefs| apply(prefs, index), cx);
                            window.focus(&this.settings_focus);
                        })),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(0xd4_dae4))
                        .child(label),
                )
                .child(group)
        };

        let render_stepper = |id_prefix: &'static str,
                              label: &'static str,
                              field: usize,
                              value: i32,
                              min: i32,
                              max: i32,
                              apply: fn(&mut T3CodePreferences, i32),
                              cx: &mut Context<Self>| {
            let focused = focused_field == Some(field);
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(0xd4_dae4))
                        .child(label),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p(px(2.0))
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(if focused { 0x4a_8fcf } else { 0x30_3642 }))
                        .bg(rgb(0x13_171f))
                        .w(px(150.0))
                        .child(
                            div()
                                .id((id_prefix, 0usize))
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .text_color(rgb(if value > min { 0xd4_dae4 } else { 0x5c_6370 }))
                                .hover(|el| el.bg(rgb(0x22_2834)))
                                .child("−")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.update_t3_setting(
                                        field,
                                        |prefs| apply(prefs, (value - 1).max(min)),
                                        cx,
                                    );
                                    window.focus(&this.settings_focus);
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_center()
                                .text_xs()
                                .text_color(rgb(0xe1_e5ec))
                                .child(format!("{value} pt")),
                        )
                        .child(
                            div()
                                .id((id_prefix, 1usize))
                                .px_2()
                                .py_1()
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .text_color(rgb(if value < max { 0xd4_dae4 } else { 0x5c_6370 }))
                                .hover(|el| el.bg(rgb(0x22_2834)))
                                .child("+")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.update_t3_setting(
                                        field,
                                        |prefs| apply(prefs, (value + 1).min(max)),
                                        cx,
                                    );
                                    window.focus(&this.settings_focus);
                                })),
                        ),
                )
        };

        let vis_idx = VISIBILITIES
            .iter()
            .position(|v| *v == preferences.sidebar_visibility)
            .unwrap_or(0);
        let scheme_idx = COLOR_SCHEMES
            .iter()
            .position(|v| *v == preferences.appearance.color_scheme)
            .unwrap_or(0);
        let custom_enabled = preferences.appearance.uses_custom_layout_and_typography;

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
                    .child(render_segmented(
                        "t3-visibility",
                        "Threads",
                        0,
                        &["Watched only", "Active & watched"],
                        vis_idx,
                        |prefs, idx| prefs.sidebar_visibility = VISIBILITIES[idx],
                        cx,
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x9b_a4b3))
                            .child("Active & watched lists unsettled, snoozed, and working threads under each host without showing settled history."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0x8f_96a3))
                            .child("APPEARANCE"),
                    )
                    .child(render_segmented(
                        "t3-color-scheme",
                        "Color scheme",
                        1,
                        &["Match Ghosthub", "Follow System", "Light", "Dark"],
                        scheme_idx,
                        |prefs, idx| prefs.appearance.color_scheme = COLOR_SCHEMES[idx],
                        cx,
                    ))
                    .child(render_segmented(
                        "t3-custom-layout",
                        "Customize layout and typography",
                        2,
                        &["Off", "On"],
                        usize::from(custom_enabled),
                        |prefs, idx| toggle_custom_layout(prefs, idx != 0),
                        cx,
                    )),
            );

        if custom_enabled {
            let width_idx = CHAT_WIDTHS
                .iter()
                .position(|v| *v == preferences.appearance.chat_width)
                .unwrap_or(1);
            let layout_idx = DIFF_LAYOUTS
                .iter()
                .position(|v| *v == preferences.appearance.diff_layout)
                .unwrap_or(0);
            let diff_color_idx = DIFF_COLORS
                .iter()
                .position(|v| *v == preferences.appearance.diff_color_scheme)
                .unwrap_or(0);
            body = body
                .child(render_segmented(
                    "t3-chat-width",
                    "Chat width",
                    3,
                    &["Comfortable", "Wide", "Full"],
                    width_idx,
                    |prefs, idx| prefs.appearance.chat_width = CHAT_WIDTHS[idx],
                    cx,
                ))
                .child(render_stepper(
                    "t3-ui-font",
                    "Interface font size",
                    4,
                    preferences.appearance.interface_font_size,
                    T3AppearancePreferences::MIN_INTERFACE_FONT_SIZE,
                    T3AppearancePreferences::MAX_INTERFACE_FONT_SIZE,
                    |prefs, val| prefs.appearance.interface_font_size = val,
                    cx,
                ))
                .child(render_stepper(
                    "t3-code-font",
                    "Code font size",
                    5,
                    preferences.appearance.code_font_size,
                    T3AppearancePreferences::MIN_CODE_FONT_SIZE,
                    T3AppearancePreferences::MAX_CODE_FONT_SIZE,
                    |prefs, val| prefs.appearance.code_font_size = val,
                    cx,
                ))
                .child(render_segmented(
                    "t3-diff-layout",
                    "Diff layout",
                    6,
                    &["Stacked", "Split"],
                    layout_idx,
                    |prefs, idx| prefs.appearance.diff_layout = DIFF_LAYOUTS[idx],
                    cx,
                ))
                .child(render_segmented(
                    "t3-diff-colors",
                    "Diff colors",
                    7,
                    &["Red / Green", "Blue / Orange"],
                    diff_color_idx,
                    |prefs, idx| prefs.appearance.diff_color_scheme = DIFF_COLORS[idx],
                    cx,
                ))
                .child(render_segmented(
                    "t3-word-wrap",
                    "Wrap long lines",
                    8,
                    &["Off", "On"],
                    usize::from(preferences.appearance.word_wrap),
                    |prefs, idx| prefs.appearance.word_wrap = idx != 0,
                    cx,
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x9b_a4b3))
                        .child("Applied across all local and remote T3 Code threads."),
                );
        } else {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(rgb(0x9b_a4b3))
                    .child("Uses ~/.t3/userdata/client-settings.json when present."),
            );
        }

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
    fn t3_settings_editor_focus_expands_with_custom_layout_and_steps_values() {
        let mut prefs = T3CodePreferences::default();
        let mut editor = Editor::new(false);
        assert_eq!(editor.field_count(), 3);

        // Advance forward through all 3 collapsed fields.
        assert!(!editor.advance_focus(false));
        assert_eq!(editor.field, 1);
        assert!(!editor.advance_focus(false));
        assert_eq!(editor.field, 2);
        assert!(editor.advance_focus(false));

        // Step visibility, color scheme, and enable custom layout.
        apply_field_step(&mut prefs, 0, false);
        assert_eq!(
            prefs.sidebar_visibility,
            SidebarT3ThreadVisibility::ActiveAndWatched
        );
        apply_field_step(&mut prefs, 1, false);
        assert_eq!(
            prefs.appearance.color_scheme,
            T3AppearanceColorScheme::System
        );
        apply_field_step(&mut prefs, 2, false);
        assert!(prefs.appearance.uses_custom_layout_and_typography);
        editor.sync(&prefs);
        assert_eq!(editor.field_count(), 9);

        // Step font sizes within bounds and word wrap.
        let before = prefs.appearance.interface_font_size;
        apply_field_step(&mut prefs, 4, false);
        assert_eq!(prefs.appearance.interface_font_size, before + 1);
        let before_wrap = prefs.appearance.word_wrap;
        apply_field_step(&mut prefs, 8, false);
        assert_eq!(prefs.appearance.word_wrap, !before_wrap);

        // Collapsing custom layout clamps focus index safely.
        editor.focus_edge(true);
        assert_eq!(editor.field, 8);
        apply_field_step(&mut prefs, 2, false);
        editor.sync(&prefs);
        assert_eq!(editor.field, 2);
    }
}
