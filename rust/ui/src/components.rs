//! Shared floating surfaces, menus, dialogs, buttons, keycaps, and drawn
//! carets used across Ghosthub's palette, menus, dialogs, and Settings.

use gpui::{
    AnyElement, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled, div, prelude::FluentBuilder, px,
};

use crate::icons::{Icon, icon};
use crate::theme;

/// Full-window dimming backdrop behind a modal dialog or popover.
///
/// Pass `Some(top)` to position a popover below the top edge (such as the
/// Command Palette or T3 Thread Finder); pass `None` to center a dialog.
pub(crate) fn scrim(top: Option<f32>) -> Div {
    let base = div()
        .occlude()
        .absolute()
        .inset_0()
        .size_full()
        .bg(theme::SCRIM)
        .flex()
        .flex_col()
        .items_center();
    match top {
        Some(offset) => base.pt(px(offset)),
        None => base.justify_center(),
    }
}

/// Opaque floating card with 12 px corners and subtle outline, safe over any
/// terminal theme including light palettes.
pub(crate) fn popover(width: f32) -> Div {
    div()
        .w(px(width))
        .rounded(px(theme::RADIUS_LG))
        .border_1()
        .border_color(theme::OUTLINE)
        .bg(theme::RAISED)
        .overflow_hidden()
        .shadow_lg()
        .flex()
        .flex_col()
}

/// Standard modal header with 13 px semibold title and bottom hairline.
pub(crate) fn dialog_header(title: impl Into<SharedString>) -> Div {
    div()
        .px(px(theme::SPACE_4))
        .py(px(theme::SPACE_3))
        .border_b_1()
        .border_color(theme::LINE)
        .text_size(px(theme::TEXT_BODY))
        .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::TEXT)
        .child(title.into())
}

/// Standard modal action bar aligned to the trailing edge.
pub(crate) fn dialog_footer() -> Div {
    div()
        .px(px(theme::SPACE_4))
        .py(px(theme::SPACE_3))
        .border_t_1()
        .border_color(theme::LINE)
        .flex()
        .items_center()
        .justify_end()
        .gap(px(theme::SPACE_2))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ButtonKind {
    Primary,
    Secondary,
    Danger,
    Ghost,
}

/// Consistent action button across dialogs and confirmation modals.
pub(crate) fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    enabled: bool,
) -> gpui::Stateful<Div> {
    let base = div()
        .id(id.into())
        .h(px(30.0))
        .px(px(theme::SPACE_3))
        .rounded(px(theme::RADIUS_SM))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(theme::TEXT_LABEL))
        .line_height(px(theme::TEXT_LABEL_LINE_HEIGHT))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into());

    let styled = match kind {
        ButtonKind::Primary => base
            .bg(theme::ACCENT_FILL)
            .border_color(theme::ACCENT_FILL)
            .text_color(theme::ON_FILL)
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
            }),
        ButtonKind::Secondary => base
            .bg(theme::CONTROL)
            .border_color(theme::OUTLINE)
            .text_color(theme::TEXT)
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|style| style.bg(theme::CONTROL_HOVER))
            }),
        ButtonKind::Danger => base
            .bg(theme::DANGER_FILL)
            .border_color(theme::DANGER_FILL)
            .text_color(theme::ON_FILL)
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|style| style.bg(theme::DANGER_FILL_HOVER))
            }),
        ButtonKind::Ghost => base
            .border_color(theme::RAISED)
            .text_color(theme::TEXT_SECONDARY)
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|style| style.bg(theme::HOVER).text_color(theme::TEXT))
            }),
    };

    styled.when(!enabled, |el| el.opacity(0.45))
}

/// Shared floating menu surface positioned at `(left, top)`.
pub(crate) fn menu_surface(
    id: impl Into<ElementId>,
    left: f32,
    top: f32,
    width: f32,
) -> gpui::Stateful<Div> {
    div()
        .id(id.into())
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .p(px(theme::SPACE_1))
        .rounded(px(theme::RADIUS_MD))
        .border_1()
        .border_color(theme::OUTLINE)
        .bg(theme::RAISED)
        .shadow_lg()
}

/// Shared floating menu row with consistent selection and hover contrast.
pub(crate) fn menu_row(
    id: impl Into<ElementId>,
    symbol: Option<Icon>,
    label: impl Into<SharedString>,
    selected: bool,
    destructive: bool,
) -> gpui::Stateful<Div> {
    let icon_color = if destructive {
        theme::DANGER
    } else if selected {
        theme::TEXT
    } else {
        theme::TEXT_SECONDARY
    };
    div()
        .id(id.into())
        .h(px(28.0))
        .px(px(theme::SPACE_2))
        .rounded(px(theme::RADIUS_SM))
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .cursor_pointer()
        .text_size(px(theme::TEXT_BODY))
        .line_height(px(theme::TEXT_BODY_LINE_HEIGHT))
        .bg(if selected {
            theme::SELECTED
        } else {
            theme::RAISED
        })
        .text_color(if destructive {
            theme::DANGER
        } else {
            theme::TEXT
        })
        .hover(move |style| {
            style.bg(if selected {
                theme::SELECTED_HOVER
            } else if destructive {
                theme::DANGER_SOFT
            } else {
                theme::HOVER
            })
        })
        .when_some(symbol, |el, sym| el.child(icon(sym, 14.0, icon_color)))
        .child(label.into())
}

/// A single keyboard shortcut keycap pill (`Ctrl`, `Shift`, `P`, `Esc`).
pub(crate) fn keycap(label: impl Into<SharedString>) -> Div {
    div()
        .h(px(18.0))
        .min_w(px(18.0))
        .px(px(5.0))
        .rounded(px(4.0))
        .bg(theme::CONTROL)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(theme::TEXT_CAPTION))
        .line_height(px(theme::TEXT_CAPTION_LINE_HEIGHT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::TEXT_SECONDARY)
        .child(label.into())
}

/// A single icon keycap pill (e.g. `CornerDownLeft` for Return).
pub(crate) fn keycap_icon(symbol: Icon) -> Div {
    div()
        .size(px(18.0))
        .rounded(px(4.0))
        .bg(theme::CONTROL)
        .flex()
        .items_center()
        .justify_center()
        .child(icon(symbol, 11.0, theme::TEXT_SECONDARY))
}

/// A drawn 1.5 px vertical accent caret for inline settings inputs that don't
/// mount a full `TextInput` entity, replacing the Unicode left-eighth-block glyph.
pub(crate) fn drawn_caret(height: f32) -> Div {
    div()
        .w(px(1.5))
        .h(px(height))
        .flex_none()
        .rounded(px(0.75))
        .bg(theme::ACCENT)
}

/// Inline text + drawn caret cluster for single-line settings editors that
/// manage their own focus order across multiple fields.
pub(crate) fn inline_field_text(
    value: &str,
    placeholder: &str,
    focused: bool,
    selected: bool,
) -> AnyElement {
    const CARET_HEIGHT: f32 = 16.0;
    if value.is_empty() {
        return div()
            .flex()
            .items_center()
            .min_w_0()
            .overflow_hidden()
            .when(focused, |el| el.child(drawn_caret(CARET_HEIGHT)))
            .when(!placeholder.is_empty(), |el| {
                el.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme::TEXT_MUTED)
                        .child(placeholder.to_owned()),
                )
            })
            .into_any_element();
    }
    div()
        .flex()
        .items_center()
        .min_w_0()
        .overflow_hidden()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(theme::TEXT)
                .when(focused && selected, |el| {
                    el.px(px(2.0)).rounded(px(3.0)).bg(theme::ACCENT_SOFT)
                })
                .child(value.to_owned()),
        )
        .when(focused && !selected, |el| {
            el.child(drawn_caret(CARET_HEIGHT))
        })
        .into_any_element()
}
