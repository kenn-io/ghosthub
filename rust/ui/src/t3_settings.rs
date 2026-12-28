use super::RootView;
#[cfg(windows)]
use super::icons::{Icon, icon};
use super::theme;
use gpui::{Context, FontWeight, KeyDownEvent, div, prelude::*, px};
use workspace::{SidebarT3ThreadVisibility, T3CodePreferences};
#[cfg(windows)]
use workspace::{
    T3AppearanceColorScheme, T3AppearancePreferences, T3ChatWidth, T3DiffColorScheme, T3DiffLayout,
};

const VISIBILITIES: [SidebarT3ThreadVisibility; 2] = SidebarT3ThreadVisibility::ALL;

#[cfg(windows)]
const COLOR_SCHEMES: [T3AppearanceColorScheme; 4] = T3AppearanceColorScheme::ALL;
#[cfg(windows)]
const CHAT_WIDTHS: [T3ChatWidth; 3] = T3ChatWidth::ALL;
#[cfg(windows)]
const DIFF_LAYOUTS: [T3DiffLayout; 2] = T3DiffLayout::ALL;
#[cfg(windows)]
const DIFF_COLORS: [T3DiffColorScheme; 2] = T3DiffColorScheme::ALL;

#[cfg(windows)]
const FIELD_COUNT: usize = 9;
#[cfg(not(windows))]
const FIELD_COUNT: usize = 1;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Editor {
    pub(super) field: usize,
}

impl Editor {
    pub(super) fn focus_edge(&mut self, reverse: bool) {
        self.field = if reverse { FIELD_COUNT - 1 } else { 0 };
    }

    pub(super) fn advance_focus(&mut self, reverse: bool) -> bool {
        if reverse {
            if self.field == 0 {
                return true;
            }
            self.field -= 1;
            false
        } else if self.field + 1 >= FIELD_COUNT {
            true
        } else {
            self.field += 1;
            false
        }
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

#[cfg(windows)]
fn step_choice<T: Copy + PartialEq>(all: &[T], current: T, reverse: bool) -> T {
    let idx = all.iter().position(|v| *v == current).unwrap_or(0);
    let next = (idx + if reverse { all.len() - 1 } else { 1 }) % all.len();
    all[next]
}

#[cfg(windows)]
fn step_windows_field(preferences: &mut T3CodePreferences, field: usize, reverse: bool) {
    match field {
        0 => step_visibility(preferences, reverse),
        1 => {
            preferences.appearance.color_scheme =
                step_choice(&COLOR_SCHEMES, preferences.appearance.color_scheme, reverse);
        }
        2 => {
            preferences.appearance.uses_custom_layout_and_typography =
                !preferences.appearance.uses_custom_layout_and_typography;
        }
        3 => {
            preferences.appearance.uses_custom_layout_and_typography = true;
            preferences.appearance.chat_width =
                step_choice(&CHAT_WIDTHS, preferences.appearance.chat_width, reverse);
        }
        4 => {
            preferences.appearance.uses_custom_layout_and_typography = true;
            let delta = if reverse { -1 } else { 1 };
            preferences.appearance.interface_font_size =
                T3AppearancePreferences::clamped_interface_font_size(
                    preferences.appearance.interface_font_size + delta,
                );
        }
        5 => {
            preferences.appearance.uses_custom_layout_and_typography = true;
            let delta = if reverse { -1 } else { 1 };
            preferences.appearance.code_font_size = T3AppearancePreferences::clamped_code_font_size(
                preferences.appearance.code_font_size + delta,
            );
        }
        6 => {
            preferences.appearance.uses_custom_layout_and_typography = true;
            preferences.appearance.diff_layout =
                step_choice(&DIFF_LAYOUTS, preferences.appearance.diff_layout, reverse);
        }
        7 => {
            preferences.appearance.uses_custom_layout_and_typography = true;
            preferences.appearance.diff_color_scheme = step_choice(
                &DIFF_COLORS,
                preferences.appearance.diff_color_scheme,
                reverse,
            );
        }
        8 => {
            preferences.appearance.uses_custom_layout_and_typography = true;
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
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.t3_editor.field = if field < FIELD_COUNT {
                field
            } else {
                FIELD_COUNT - 1
            };
            dialog.sidebar_focus = None;
            dialog.error = result.err().map(|error| error.to_string());
        }
        #[cfg(windows)]
        self.sync_t3_appearance();
        cx.notify();
    }

    pub(super) fn edit_t3_code_setting(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(field) = self
            .settings_dialog
            .as_ref()
            .map(|dialog| dialog.t3_editor.field)
        else {
            return;
        };
        let key = event.keystroke.key.as_str();
        if matches!(key, "left" | "right" | "up" | "down" | "space" | "enter") && !event.is_held {
            let reverse = matches!(key, "left" | "up");
            #[cfg(windows)]
            self.update_t3_setting(field, |prefs| step_windows_field(prefs, field, reverse), cx);
            #[cfg(not(windows))]
            self.update_t3_setting(field, |prefs| step_visibility(prefs, reverse), cx);
        }
        cx.stop_propagation();
    }

    #[allow(clippy::too_many_lines)] // Appearance controls on Windows share one settings layout.
    pub(super) fn settings_t3_code_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let preferences = self.workspace.t3_code_preferences();
        let focused_field = self.settings_dialog.as_ref().and_then(|dialog| {
            dialog
                .sidebar_focus
                .is_none()
                .then_some(dialog.t3_editor.field)
        });
        let vis_idx = VISIBILITIES
            .iter()
            .position(|v| *v == preferences.sidebar_visibility)
            .unwrap_or(0);

        let options = ["Watched only", "Active & watched"];
        let mut group = segmented_group(focused_field == Some(0));
        for (index, option) in options.iter().enumerate() {
            group = group.child(
                segmented_option(("t3-visibility", index), option, index == vis_idx).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.update_t3_setting(
                            0,
                            |prefs| prefs.sidebar_visibility = VISIBILITIES[index],
                            cx,
                        );
                        window.focus(&this.settings_focus, cx);
                    }),
                ),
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
                    .child(section_header("SIDEBAR"))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Threads"))
                            .child(group),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::TEXT_SECONDARY)
                            .child("Active & watched lists unsettled, snoozed, and working threads under each host without showing settled history."),
                    ),
            );

        #[cfg(windows)]
        {
            body = body.child(Self::settings_t3_appearance_section(
                preferences.appearance,
                focused_field,
                cx,
            ));
        }

        if let Some(error) = self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.error.as_ref())
        {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }

        body.into_any_element()
    }

    #[cfg(windows)]
    #[allow(clippy::too_many_lines)]
    fn settings_t3_appearance_section(
        appearance: T3AppearancePreferences,
        focused_field: Option<usize>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut scheme_group = segmented_group(focused_field == Some(1));
        for (index, scheme) in COLOR_SCHEMES.iter().enumerate() {
            scheme_group = scheme_group.child(
                segmented_option(
                    ("t3-color-scheme", index),
                    scheme.title(),
                    *scheme == appearance.color_scheme,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.update_t3_setting(
                        1,
                        |prefs| prefs.appearance.color_scheme = COLOR_SCHEMES[index],
                        cx,
                    );
                    window.focus(&this.settings_focus, cx);
                })),
            );
        }

        let mut source_group = segmented_group(focused_field == Some(2));
        for (index, (label, custom)) in [("Match T3 Desktop", false), ("Custom", true)]
            .iter()
            .enumerate()
        {
            let custom = *custom;
            source_group = source_group.child(
                segmented_option(
                    ("t3-layout-source", index),
                    label,
                    appearance.uses_custom_layout_and_typography == custom,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.update_t3_setting(
                        2,
                        |prefs| prefs.appearance.uses_custom_layout_and_typography = custom,
                        cx,
                    );
                    window.focus(&this.settings_focus, cx);
                })),
            );
        }

        let mut width_group = segmented_group(focused_field == Some(3));
        for (index, width) in CHAT_WIDTHS.iter().enumerate() {
            width_group = width_group.child(
                segmented_option(
                    ("t3-chat-width", index),
                    width.title(),
                    *width == appearance.chat_width,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.update_t3_setting(
                        3,
                        |prefs| {
                            prefs.appearance.uses_custom_layout_and_typography = true;
                            prefs.appearance.chat_width = CHAT_WIDTHS[index];
                        },
                        cx,
                    );
                    window.focus(&this.settings_focus, cx);
                })),
            );
        }

        let interface_stepper = size_stepper(
            "t3-interface-size",
            appearance.interface_font_size,
            focused_field == Some(4),
            cx.listener(|this, _, window, cx| {
                this.update_t3_setting(
                    4,
                    |prefs| {
                        prefs.appearance.uses_custom_layout_and_typography = true;
                        prefs.appearance.interface_font_size =
                            T3AppearancePreferences::clamped_interface_font_size(
                                prefs.appearance.interface_font_size - 1,
                            );
                    },
                    cx,
                );
                window.focus(&this.settings_focus, cx);
            }),
            cx.listener(|this, _, window, cx| {
                this.update_t3_setting(
                    4,
                    |prefs| {
                        prefs.appearance.uses_custom_layout_and_typography = true;
                        prefs.appearance.interface_font_size =
                            T3AppearancePreferences::clamped_interface_font_size(
                                prefs.appearance.interface_font_size + 1,
                            );
                    },
                    cx,
                );
                window.focus(&this.settings_focus, cx);
            }),
        );

        let code_stepper = size_stepper(
            "t3-code-size",
            appearance.code_font_size,
            focused_field == Some(5),
            cx.listener(|this, _, window, cx| {
                this.update_t3_setting(
                    5,
                    |prefs| {
                        prefs.appearance.uses_custom_layout_and_typography = true;
                        prefs.appearance.code_font_size =
                            T3AppearancePreferences::clamped_code_font_size(
                                prefs.appearance.code_font_size - 1,
                            );
                    },
                    cx,
                );
                window.focus(&this.settings_focus, cx);
            }),
            cx.listener(|this, _, window, cx| {
                this.update_t3_setting(
                    5,
                    |prefs| {
                        prefs.appearance.uses_custom_layout_and_typography = true;
                        prefs.appearance.code_font_size =
                            T3AppearancePreferences::clamped_code_font_size(
                                prefs.appearance.code_font_size + 1,
                            );
                    },
                    cx,
                );
                window.focus(&this.settings_focus, cx);
            }),
        );

        let mut diff_layout_group = segmented_group(focused_field == Some(6));
        for (index, layout) in DIFF_LAYOUTS.iter().enumerate() {
            diff_layout_group = diff_layout_group.child(
                segmented_option(
                    ("t3-diff-layout", index),
                    layout.title(),
                    *layout == appearance.diff_layout,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.update_t3_setting(
                        6,
                        |prefs| {
                            prefs.appearance.uses_custom_layout_and_typography = true;
                            prefs.appearance.diff_layout = DIFF_LAYOUTS[index];
                        },
                        cx,
                    );
                    window.focus(&this.settings_focus, cx);
                })),
            );
        }

        let mut diff_colors_group = segmented_group(focused_field == Some(7));
        for (index, scheme) in DIFF_COLORS.iter().enumerate() {
            diff_colors_group = diff_colors_group.child(
                segmented_option(
                    ("t3-diff-colors", index),
                    scheme.title(),
                    *scheme == appearance.diff_color_scheme,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.update_t3_setting(
                        7,
                        |prefs| {
                            prefs.appearance.uses_custom_layout_and_typography = true;
                            prefs.appearance.diff_color_scheme = DIFF_COLORS[index];
                        },
                        cx,
                    );
                    window.focus(&this.settings_focus, cx);
                })),
            );
        }

        let mut wrap_group = segmented_group(focused_field == Some(8));
        for (index, (label, wrap)) in [("On", true), ("Off", false)].iter().enumerate() {
            let wrap = *wrap;
            wrap_group = wrap_group.child(
                segmented_option(("t3-word-wrap", index), label, appearance.word_wrap == wrap)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.update_t3_setting(
                            8,
                            |prefs| {
                                prefs.appearance.uses_custom_layout_and_typography = true;
                                prefs.appearance.word_wrap = wrap;
                            },
                            cx,
                        );
                        window.focus(&this.settings_focus, cx);
                    })),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_header("APPEARANCE"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(field_label("Color scheme"))
                    .child(scheme_group),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(field_label("Layout & typography"))
                    .child(source_group),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(field_label("Chat width"))
                    .child(width_group),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Interface text"))
                            .child(interface_stepper),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Code text"))
                            .child(code_stepper),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Diff layout"))
                            .child(diff_layout_group),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Diff colors"))
                            .child(diff_colors_group),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_end()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("Word wrap"))
                            .child(wrap_group),
                    )
                    .child(
                        div()
                            .id("t3-appearance-reset")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(theme::OUTLINE)
                            .bg(theme::PANEL)
                            .hover(|style| style.bg(theme::HOVER))
                            .text_xs()
                            .text_color(theme::TEXT)
                            .cursor_pointer()
                            .child("Reset Appearance")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.update_t3_setting(
                                    1,
                                    |prefs| {
                                        prefs.appearance = T3AppearancePreferences::default();
                                    },
                                    cx,
                                );
                                window.focus(&this.settings_focus, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

fn section_header(title: &'static str) -> gpui::Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::TEXT_MUTED)
        .child(title)
}

fn field_label(title: &'static str) -> gpui::Div {
    div()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::TEXT)
        .child(title)
}

fn segmented_group(focused: bool) -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .gap_1()
        .p(px(2.0))
        .rounded_md()
        .border_1()
        .border_color(if focused {
            theme::ACCENT
        } else {
            theme::OUTLINE
        })
        .bg(theme::FIELD)
}

fn segmented_option(
    id: (&'static str, usize),
    label: &'static str,
    selected: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_sm()
        .text_xs()
        .cursor_pointer()
        .text_color(if selected {
            theme::ON_FILL
        } else {
            theme::TEXT_SOFT
        })
        .when(selected, |el| el.bg(theme::ACCENT_FILL))
        .when(!selected, |el| el.hover(|el| el.bg(theme::HOVER)))
        .child(label)
}

#[cfg(windows)]
fn size_stepper(
    id: &'static str,
    size: i32,
    focused: bool,
    on_minus: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    on_plus: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .p(px(2.0))
        .rounded_md()
        .border_1()
        .border_color(if focused {
            theme::ACCENT
        } else {
            theme::OUTLINE
        })
        .bg(theme::FIELD)
        .child(
            div()
                .id((id, 0_usize))
                .px_2()
                .py_1()
                .rounded_sm()
                .cursor_pointer()
                .hover(|el| el.bg(theme::HOVER))
                .child(icon(Icon::Minus, 12.0, theme::TEXT_SECONDARY))
                .on_click(on_minus),
        )
        .child(
            div()
                .px_2()
                .text_xs()
                .text_color(theme::ON_FILL)
                .child(format!("{size} px")),
        )
        .child(
            div()
                .id((id, 1_usize))
                .px_2()
                .py_1()
                .rounded_sm()
                .cursor_pointer()
                .hover(|el| el.bg(theme::HOVER))
                .child(icon(Icon::Plus, 12.0, theme::TEXT_SECONDARY))
                .on_click(on_plus),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t3_settings_editor_steps_sidebar_visibility_and_cycles_focus() {
        let mut prefs = T3CodePreferences::default();
        let mut editor = Editor::default();
        if cfg!(windows) {
            assert!(!editor.advance_focus(false));
            assert_eq!(editor.field, 1);
            editor.focus_edge(true);
            assert_eq!(editor.field, FIELD_COUNT - 1);
            assert!(editor.advance_focus(false));
        } else {
            assert!(editor.advance_focus(false));
            assert!(editor.advance_focus(true));
        }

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
