use std::sync::Arc;

use gpui::{
    Context, FontWeight, IntoElement, KeyDownEvent, MouseMoveEvent, MouseUpEvent, Window, div,
    prelude::*, px,
};

use super::{
    APP_TITLEBAR_HEIGHT, CursorShape, CursorStyle, GpuiMouseButton, RootView, dialog_text,
    icons::{Icon, icon},
    is_paste_shortcut, popup_position, sidebar, theme,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PaneAction {
    SplitRight,
    SplitDown,
    Zoom,
    Close,
    Next,
    Previous,
    Left,
    Right,
    Up,
    Down,
}

impl PaneAction {
    pub(super) const fn title(self) -> &'static str {
        match self {
            Self::SplitRight => "Split Right",
            Self::SplitDown => "Split Down",
            Self::Zoom => "Zoom Pane",
            Self::Close => "Close Pane…",
            Self::Next => "Next Pane",
            Self::Previous => "Previous Pane",
            Self::Left => "Focus Pane Left",
            Self::Right => "Focus Pane Right",
            Self::Up => "Focus Pane Above",
            Self::Down => "Focus Pane Below",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WindowAction {
    New,
    Next,
    Previous,
    Rename,
    Close,
}

impl WindowAction {
    pub(super) const fn title(self) -> &'static str {
        match self {
            Self::New => "New Rex Window",
            Self::Next => "Next Rex Window",
            Self::Previous => "Previous Rex Window",
            Self::Rename => "Rename Rex Window…",
            Self::Close => "Close Rex Window…",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ClosePrompt {
    Pane {
        presentation: u64,
        block_id: String,
        name: String,
        confirm: bool,
    },
    Window {
        window_id: String,
        name: String,
        confirm: bool,
    },
}

impl ClosePrompt {
    pub(super) const fn for_pane(presentation: u64, block_id: String, name: String) -> Self {
        Self::Pane {
            presentation,
            block_id,
            name,
            confirm: false,
        }
    }

    pub(super) const fn for_window(window_id: String, name: String) -> Self {
        Self::Window {
            window_id,
            name,
            confirm: false,
        }
    }

    fn toggle_confirm(&mut self) {
        match self {
            Self::Pane { confirm, .. } | Self::Window { confirm, .. } => *confirm = !*confirm,
        }
    }

    const fn is_confirmed(&self) -> bool {
        match self {
            Self::Pane { confirm, .. } | Self::Window { confirm, .. } => *confirm,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum RenameTarget {
    Session {
        selection: workspace::SessionSelection,
        title: String,
    },
    Window {
        window_id: String,
        title: String,
    },
}

#[derive(Clone, Debug)]
pub(super) struct RenameDraft {
    pub(super) target: RenameTarget,
    label: String,
    selected: bool,
    error: Option<String>,
}

impl RenameDraft {
    pub(super) const fn is_window(&self) -> bool {
        matches!(self.target, RenameTarget::Window { .. })
    }
}

#[derive(Clone, Debug)]
pub(super) struct TabMenu {
    window_id: String,
    title: String,
    raw_label: String,
    anchor: gpui::Point<gpui::Pixels>,
}

pub(super) fn shortcut(key: &gpui::Keystroke) -> Option<PaneAction> {
    if !key.modifiers.control || key.modifiers.platform {
        return None;
    }
    match (key.modifiers.alt, key.modifiers.shift, key.key.as_str()) {
        (false, true, "enter") => Some(PaneAction::Zoom),
        (false, false, "]") => Some(PaneAction::Next),
        (false, false, "[") => Some(PaneAction::Previous),
        (true, false, "left") => Some(PaneAction::Left),
        (true, false, "right") => Some(PaneAction::Right),
        (true, false, "up") => Some(PaneAction::Up),
        (true, false, "down") => Some(PaneAction::Down),
        _ => None,
    }
}

fn focused_rex_presentation(snapshot: &workspace::WorkspaceSnapshot) -> Option<u64> {
    snapshot.rex_window()?.panes.iter().find_map(|pane| {
        (pane.focused && pane.rect.width > 0.0 && pane.rect.height > 0.0)
            .then_some(pane.presentation_id)
    })
}

pub(super) fn tab_strip_height(rex: &workspace::RexWindowSnapshot) -> f32 {
    if !rex.read_only && rex.has_view && rex.error.is_none() {
        workspace::WINDOW_TAB_STRIP_HEIGHT
    } else {
        0.0
    }
}

pub(super) fn pane_canvas_height(rex: &workspace::RexWindowSnapshot, total_height: f32) -> f32 {
    (total_height - tab_strip_height(rex)).max(1.0)
}

impl RootView {
    pub(super) fn open_rex_session_rename(
        &mut self,
        selection: &workspace::SessionSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.workspace.snapshot();
        let (title, raw_label) = snapshot
            .hosts()
            .iter()
            .find(|h| h.id() == selection.host_id())
            .and_then(|h| {
                h.rex_sessions()
                    .iter()
                    .find(|s| s.id == selection.session())
            })
            .map(|s| (s.title.clone(), s.raw_label.clone()))
            .or_else(|| {
                snapshot
                    .rex_window()
                    .filter(|w| &w.selection == selection)
                    .map(|w| (w.title.clone(), w.raw_label.clone()))
            })
            .unwrap_or_else(|| (selection.session().to_owned(), String::new()));
        self.rex_tab_menu = None;
        self.rex_rename = Some(RenameDraft {
            target: RenameTarget::Session {
                selection: selection.clone(),
                title,
            },
            label: raw_label,
            selected: true,
            error: None,
        });
        self.diagnostic = None;
        window.focus(&self.create_focus, cx);
        cx.notify();
    }

    pub(super) fn open_rex_window_rename(
        &mut self,
        window_id: String,
        title: String,
        raw_label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rex_tab_menu = None;
        self.rex_rename = Some(RenameDraft {
            target: RenameTarget::Window { window_id, title },
            label: raw_label,
            selected: true,
            error: None,
        });
        self.diagnostic = None;
        window.focus(&self.create_focus, cx);
        cx.notify();
    }

    pub(super) fn request_rex_window_close(
        &mut self,
        window_id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rex_tab_menu = None;
        self.rex_close = Some(ClosePrompt::for_window(window_id, name));
        window.focus(&self.kill_focus, cx);
        cx.notify();
    }

    pub(super) fn run_rex_window_action(
        &mut self,
        action: WindowAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rex) = self.workspace.snapshot().rex_window().cloned() else {
            return;
        };
        if rex.read_only {
            return;
        }
        let result = match action {
            WindowAction::New => self.workspace.new_rex_window(),
            WindowAction::Next => self.workspace.cycle_rex_window(1),
            WindowAction::Previous => self.workspace.cycle_rex_window(-1),
            WindowAction::Rename => {
                if let Some(tab) = rex.windows.iter().find(|t| t.is_active) {
                    self.open_rex_window_rename(
                        tab.id.clone(),
                        tab.title.clone(),
                        tab.raw_label.clone(),
                        window,
                        cx,
                    );
                }
                return;
            }
            WindowAction::Close => {
                if let Some(tab) = rex.windows.iter().find(|t| t.is_active) {
                    self.request_rex_window_close(tab.id.clone(), tab.title.clone(), window, cx);
                }
                return;
            }
        };
        if let Err(e) = result {
            self.diagnostic = Some(e.to_string());
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn run_rex_action(
        &mut self,
        presentation: u64,
        action: PaneAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_read_only = self
            .workspace
            .snapshot()
            .rex_window()
            .is_some_and(|w| w.read_only);
        if is_read_only
            && matches!(
                action,
                PaneAction::SplitRight | PaneAction::SplitDown | PaneAction::Close
            )
        {
            return;
        }
        let result = match action {
            PaneAction::SplitRight => self.workspace.split_rex_pane(presentation, false),
            PaneAction::SplitDown => self.workspace.split_rex_pane(presentation, true),
            PaneAction::Zoom => self.workspace.zoom_rex_pane(presentation),
            PaneAction::Close => {
                if let Some(pane) = self
                    .workspace
                    .snapshot()
                    .rex_window()
                    .and_then(|w| w.panes.iter().find(|p| p.presentation_id == presentation))
                {
                    self.rex_close = Some(ClosePrompt::for_pane(
                        presentation,
                        pane.id.clone(),
                        pane.title.clone(),
                    ));
                    window.focus(&self.kill_focus, cx);
                }
                Ok(())
            }
            PaneAction::Next => self.workspace.move_rex_focus(1, 0, 0),
            PaneAction::Previous => self.workspace.move_rex_focus(-1, 0, 0),
            PaneAction::Left => self.workspace.move_rex_focus(0, -1, 0),
            PaneAction::Right => self.workspace.move_rex_focus(0, 1, 0),
            PaneAction::Up => self.workspace.move_rex_focus(0, 0, -1),
            PaneAction::Down => self.workspace.move_rex_focus(0, 0, 1),
        };
        if let Err(e) = result {
            self.diagnostic = Some(e.to_string());
        }
        if action != PaneAction::Close {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn cancel_rex_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rex_rename = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn submit_rex_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.rex_rename.clone() else {
            return;
        };
        let result = match &draft.target {
            RenameTarget::Session { selection, .. } => {
                self.workspace.rename_rex_session(selection, &draft.label)
            }
            RenameTarget::Window { window_id, .. } => {
                self.workspace.rename_rex_window(window_id, &draft.label)
            }
        };
        match result {
            Ok(()) => {
                self.rex_rename = None;
                window.focus(&self.focus, cx);
            }
            Err(error) => {
                if let Some(current) = &mut self.rex_rename {
                    current.error = Some(error.to_string());
                }
            }
        }
        cx.notify();
    }

    fn rex_rename_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let Some(draft) = &mut self.rex_rename else {
            return;
        };
        let key = event.keystroke.key.to_ascii_lowercase();
        if key == "a" && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform) {
            draft.selected = true;
        } else if is_paste_shortcut(&event.keystroke) {
            if !event.is_held
                && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
            {
                if draft.selected {
                    draft.label.clear();
                }
                draft.selected = false;
                draft
                    .label
                    .extend(text.chars().filter(|character| !character.is_control()));
                draft.error = None;
            }
        } else {
            match key.as_str() {
                "escape" if !event.is_held => {
                    self.cancel_rex_rename(window, cx);
                    return;
                }
                "enter" if !event.is_held => {
                    self.submit_rex_rename(window, cx);
                    return;
                }
                "backspace" => {
                    if draft.selected {
                        draft.label.clear();
                    } else {
                        draft.label.pop();
                    }
                    draft.selected = false;
                    draft.error = None;
                }
                _ => {
                    if let Some(text) = dialog_text(&event.keystroke) {
                        if draft.selected {
                            draft.label.clear();
                        }
                        draft.selected = false;
                        draft
                            .label
                            .extend(text.chars().filter(|character| !character.is_control()));
                        draft.error = None;
                    }
                }
            }
        }
        cx.notify();
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn rex_rename_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let draft = self.rex_rename.as_ref()?;
        let (heading, placeholder, current_name) = match &draft.target {
            RenameTarget::Session { title, .. } => {
                ("Rename Rex Session", "Session label", title.as_str())
            }
            RenameTarget::Window { title, .. } => {
                ("Rename Rex Window", "Window label", title.as_str())
            }
        };
        let focused = self.create_focus.is_focused(window);
        let value = if draft.label.is_empty() {
            div().text_color(theme::TEXT_MUTED).child(placeholder)
        } else if draft.selected {
            div()
                .px_1()
                .rounded_xs()
                .bg(theme::ACCENT_FILL)
                .text_color(theme::ON_FILL)
                .child(draft.label.clone())
        } else {
            div().text_color(theme::TEXT).child(draft.label.clone())
        };
        Some(
            div()
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::SCRIM)
                .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .id("rex-rename-dialog")
                        .track_focus(&self.create_focus)
                        .w(px(420.0))
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::OUTLINE)
                        .bg(theme::RAISED)
                        .shadow_lg()
                        .on_key_down(cx.listener(Self::rex_rename_key_down))
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::TEXT)
                                .child(heading),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::TEXT_SECONDARY)
                                .child(format!("Current: {current_name}")),
                        )
                        .child(
                            div()
                                .id("rex-rename-input")
                                .h(px(34.0))
                                .px_3()
                                .flex()
                                .items_center()
                                .rounded_md()
                                .border_1()
                                .border_color(if focused {
                                    theme::ACCENT
                                } else {
                                    theme::OUTLINE
                                })
                                .bg(theme::FIELD)
                                .text_sm()
                                .child(value),
                        )
                        .when_some(draft.error.clone(), |el, message| {
                            el.child(div().text_xs().text_color(theme::DANGER).child(message))
                        })
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .pt_1()
                                .child(
                                    div()
                                        .id("rex-rename-cancel")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .text_sm()
                                        .text_color(theme::TEXT_SOFT)
                                        .hover(|style| style.bg(theme::HOVER))
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.cancel_rex_rename(window, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id("rex-rename-submit")
                                        .px_3()
                                        .py_1()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .text_sm()
                                        .bg(theme::ACCENT_FILL)
                                        .text_color(theme::ON_FILL)
                                        .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                                        .child("Rename")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_rex_rename(window, cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn rex_tab_menu_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.rex_tab_menu.as_ref()?;
        let viewport = window.viewport_size();
        let (x, y) = popup_position(
            f32::from(menu.anchor.x),
            f32::from(menu.anchor.y),
            f32::from(viewport.width),
            f32::from(viewport.height),
            176.0,
            72.0,
        );
        let rename_id = menu.window_id.clone();
        let rename_title = menu.title.clone();
        let rename_raw = menu.raw_label.clone();
        let close_id = menu.window_id.clone();
        let close_title = menu.title.clone();
        Some(
            div()
                .occlude()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    GpuiMouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.rex_tab_menu = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("rex-tab-menu")
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(176.0))
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(theme::OUTLINE)
                        .bg(theme::RAISED)
                        .shadow_lg()
                        .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .id("rex-tab-action-rename")
                                .mx_1()
                                .h(px(26.0))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded_sm()
                                .cursor_pointer()
                                .text_sm()
                                .text_color(theme::ACCENT)
                                .hover(|style| style.bg(theme::HOVER))
                                .child("Rename Window…")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_rex_window_rename(
                                        rename_id.clone(),
                                        rename_title.clone(),
                                        rename_raw.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            div()
                                .id("rex-tab-action-close")
                                .mx_1()
                                .h(px(26.0))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded_sm()
                                .cursor_pointer()
                                .text_sm()
                                .text_color(theme::DANGER)
                                .hover(|style| style.bg(theme::HOVER))
                                .child("Close Window…")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.request_rex_window_close(
                                        close_id.clone(),
                                        close_title.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "Keep tab strip, tab buttons, and new-window action in one view."
    )]
    fn rex_tab_strip_element(
        rex: &workspace::RexWindowSnapshot,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut tabs = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .overflow_hidden();
        for tab in &rex.windows {
            let tab_id = tab.id.clone();
            let menu_id = tab.id.clone();
            let menu_title = tab.title.clone();
            let menu_raw = tab.raw_label.clone();
            let close_id = tab.id.clone();
            let close_title = tab.title.clone();
            let is_active = tab.is_active;
            tabs = tabs.child(
                div()
                    .id((gpui::ElementId::from("rex-window-tab"), tab.id.clone()))
                    .h(px(24.0))
                    .max_w(px(200.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if is_active {
                        theme::OUTLINE
                    } else {
                        theme::LINE
                    })
                    .bg(if is_active {
                        theme::SELECTED
                    } else {
                        theme::PANEL
                    })
                    .text_xs()
                    .text_color(if is_active {
                        theme::TEXT
                    } else {
                        theme::TEXT_MUTED
                    })
                    .hover(|el| {
                        el.bg(if is_active {
                            theme::SELECTED_HOVER
                        } else {
                            theme::HOVER
                        })
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.rex_tab_menu = None;
                        if let Err(e) = this.workspace.focus_rex_window(&tab_id) {
                            this.diagnostic = Some(e.to_string());
                        }
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }))
                    .on_mouse_down(
                        GpuiMouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            this.rex_tab_menu = Some(TabMenu {
                                window_id: menu_id.clone(),
                                title: menu_title.clone(),
                                raw_label: menu_raw.clone(),
                                anchor: event.position,
                            });
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .child(div().min_w_0().truncate().child(tab.title.clone()))
                    .child(
                        div()
                            .id((
                                gpui::ElementId::from("rex-window-tab-close"),
                                tab.id.clone(),
                            ))
                            .size(px(16.0))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .rounded_xs()
                            .hover(|el| el.bg(theme::CONTROL_HOVER))
                            .child(icon(Icon::X, 12.0, theme::TEXT_MUTED))
                            .tooltip(|_, cx| sidebar::tooltip("Close Window…".to_owned(), cx))
                            .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.request_rex_window_close(
                                    close_id.clone(),
                                    close_title.clone(),
                                    window,
                                    cx,
                                );
                                cx.stop_propagation();
                            })),
                    ),
            );
        }
        div()
            .id("rex-window-tab-strip")
            .h(px(workspace::WINDOW_TAB_STRIP_HEIGHT))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .bg(theme::FIELD)
            .border_b_1()
            .border_color(theme::LINE)
            .child(tabs)
            .child(
                div()
                    .id("rex-new-window")
                    .size(px(22.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|el| el.bg(theme::HOVER))
                    .child(icon(Icon::Plus, 14.0, theme::TEXT_SECONDARY))
                    .tooltip(|_, cx| sidebar::tooltip("New Rex Window".to_owned(), cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.rex_tab_menu = None;
                        if let Err(e) = this.workspace.new_rex_window() {
                            this.diagnostic = Some(e.to_string());
                        }
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[allow(
        clippy::too_many_lines,
        clippy::cast_possible_truncation,
        reason = "Keep the window tab strip, pane layout, and confirmation overlay in one native view."
    )]
    pub(super) fn rex_window_element(
        &mut self,
        snapshot: &workspace::WorkspaceSnapshot,
        rex: &workspace::RexWindowSnapshot,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event, window, cx| {
                if let Some(id) = focused_rex_presentation(&this.workspace.snapshot()) {
                    this.on_key_down(id, event, window, cx);
                }
            }))
            .on_key_up(cx.listener(|this, event, window, cx| {
                if let Some(id) = focused_rex_presentation(&this.workspace.snapshot()) {
                    this.on_key_up(id, event, window, cx);
                }
            }))
            .overflow_hidden()
            .bg(theme::content(snapshot.appearance().background()));
        for pane in &rex.panes {
            if pane.rect.width <= 0.0 || pane.rect.height <= 0.0 {
                continue;
            }
            let presentation = pane.presentation_id;
            let frame = pane.surface.load();
            if pane.focused {
                self.observed_surface_identity =
                    Some(Arc::as_ptr(&pane.surface).cast::<()>() as usize);
                self.observed_surface_generation = frame.generation();
            }
            let mut frame = (*frame).clone();
            if !pane.focused {
                frame.set_cursor(None);
            }
            let cache = self.rex_paint.entry(presentation).or_default();
            let cursor_override =
                (!snapshot.appearance().allow_shell_integration_cursor()).then(|| {
                    match snapshot.appearance().cursor_style() {
                        CursorStyle::Block => CursorShape::Block,
                        CursorStyle::Bar => CursorShape::Bar,
                        CursorStyle::Underline => CursorShape::Underline,
                    }
                });
            let rows = cache.update(&frame, cursor_override).to_vec();
            let terminal = self
                .terminal_surface_element(
                    presentation,
                    snapshot.appearance(),
                    &frame,
                    rows,
                    false,
                    cx,
                )
                .into_any_element();
            let mut header = div()
                .h(px(26.0))
                .w_full()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .px_2()
                .bg(if pane.focused {
                    theme::HEADER_FOCUSED
                } else {
                    theme::PANEL
                })
                .text_size(px(11.0))
                .text_color(if pane.focused {
                    theme::TEXT
                } else {
                    theme::TEXT_SECONDARY
                })
                .child(div().min_w_0().truncate().child(if pane.title.is_empty() {
                    "Terminal".to_owned()
                } else {
                    pane.title.clone()
                }));
            let keyboard = self.workspace.configured_keyboard();
            let split_right_tip = keyboard
                .binding(workspace::ShortcutAction::SplitRight)
                .map_or_else(
                    || "Split Right".to_owned(),
                    |binding| format!("Split Right ({})", binding.display()),
                );
            let split_down_tip = keyboard
                .binding(workspace::ShortcutAction::SplitDown)
                .map_or_else(
                    || "Split Down".to_owned(),
                    |binding| format!("Split Down ({})", binding.display()),
                );
            let mut buttons = div().flex().items_center().gap_1();
            let pane_buttons: Vec<(PaneAction, &str, Icon, String)> = if rex.read_only {
                vec![(
                    PaneAction::Zoom,
                    "zoom",
                    Icon::Maximize2,
                    "Zoom Pane (Ctrl+Shift+Enter)".to_owned(),
                )]
            } else {
                vec![
                    (
                        PaneAction::SplitRight,
                        "split-right",
                        Icon::SquareSplitHorizontal,
                        split_right_tip,
                    ),
                    (
                        PaneAction::SplitDown,
                        "split-down",
                        Icon::SquareSplitVertical,
                        split_down_tip,
                    ),
                    (
                        PaneAction::Zoom,
                        "zoom",
                        Icon::Maximize2,
                        "Zoom Pane (Ctrl+Shift+Enter)".to_owned(),
                    ),
                    (
                        PaneAction::Close,
                        "close",
                        Icon::X,
                        "Close Pane…".to_owned(),
                    ),
                ]
            };
            for (action, name, symbol, tip) in pane_buttons {
                buttons = buttons.child(
                    div()
                        .id((gpui::ElementId::from(("rex-control", presentation)), name))
                        .size(px(21.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(|el| el.bg(theme::CONTROL_HOVER))
                        .child(icon(symbol, 13.0, theme::TEXT_SECONDARY))
                        .tooltip(move |_, cx| sidebar::tooltip(tip.clone(), cx))
                        .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.run_rex_action(presentation, action, window, cx);
                            cx.stop_propagation();
                        })),
                );
            }
            let mut pane_body = div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(terminal);
            if pane.connecting {
                pane_body = pane_body.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(theme::PANEL)
                        .text_sm()
                        .text_color(theme::TEXT_SECONDARY)
                        .child("Connecting…"),
                );
            } else if let Some(message) = &pane.error {
                pane_body = pane_body.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p_4()
                        .bg(theme::SCRIM)
                        .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .max_w(px(420.0))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_3()
                                .px_5()
                                .py_4()
                                .rounded_lg()
                                .border_1()
                                .border_color(theme::OUTLINE)
                                .bg(theme::RAISED)
                                .shadow_lg()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(theme::TEXT)
                                        .child(message.clone()),
                                )
                                .child(
                                    div()
                                        .id(("rex-pane-reconnect", presentation))
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .bg(theme::ACCENT_FILL)
                                        .hover(|el| el.bg(theme::ACCENT_FILL_HOVER))
                                        .text_sm()
                                        .text_color(theme::ON_FILL)
                                        .child("Reconnect")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.diagnostic = this
                                                .workspace
                                                .reconnect_rex_pane(presentation)
                                                .err()
                                                .map(|e| e.to_string());
                                            window.focus(&this.focus, cx);
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
            header = header.child(buttons);
            body = body.child(
                div()
                    .id(("rex-pane", presentation))
                    .absolute()
                    .left(px(pane.rect.x))
                    .top(px(pane.rect.y))
                    .w(px(pane.rect.width))
                    .h(px(pane.rect.height))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(
                        GpuiMouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            if let Err(e) = this.workspace.focus_rex_pane(presentation)
                                && !e.is_stale_input()
                            {
                                this.diagnostic = Some(e.to_string());
                            }
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }),
                    )
                    .child(header)
                    .child(pane_body),
            );
        }
        for divider in &rex.dividers {
            let mut el = div()
                .id((gpui::ElementId::from("rex-divider"), divider.id.clone()))
                .absolute()
                .left(px(divider.rect.x))
                .top(px(divider.rect.y))
                .w(px(divider.rect.width))
                .h(px(divider.rect.height))
                .bg(theme::FIELD);
            if !rex.read_only {
                let drag = divider.clone();
                el = el
                    .cursor(
                        if divider.direction == workspace::RexDirection::Horizontal {
                            gpui::CursorStyle::ResizeLeftRight
                        } else {
                            gpui::CursorStyle::ResizeUpDown
                        },
                    )
                    .hover(|el| el.bg(theme::ACCENT_FILL_HOVER))
                    .on_mouse_down(
                        GpuiMouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.rex_drag = Some((drag.clone(), drag.ratio));
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    );
            }
            body = body.child(el);
        }
        if let Some((divider, ratio)) = &self.rex_drag {
            let horizontal = divider.direction == workspace::RexDirection::Horizontal;
            let x = divider.parent.x
                + if horizontal {
                    (divider.parent.width - 5.0) * *ratio as f32
                } else {
                    0.0
                };
            let y = divider.parent.y
                + if horizontal {
                    0.0
                } else {
                    (divider.parent.height - 5.0) * *ratio as f32
                };
            body = body.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(if horizontal {
                        5.0
                    } else {
                        divider.parent.width
                    }))
                    .h(px(if horizontal {
                        divider.parent.height
                    } else {
                        5.0
                    }))
                    .bg(theme::ACCENT),
            );
        }
        body = body
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.update_rex_drag(event.position, cx);
            }))
            .on_mouse_up(
                GpuiMouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.update_rex_drag(event.position, cx);
                    this.finish_rex_drag(cx);
                }),
            )
            .on_mouse_up_out(
                GpuiMouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.update_rex_drag(event.position, cx);
                    this.finish_rex_drag(cx);
                }),
            );
        if let Some(message) = &rex.error {
            let selection = rex.selection.clone();
            body = body.child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p_4()
                    .bg(theme::SCRIM)
                    .child(
                        div()
                            .max_w(px(440.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_3()
                            .px_5()
                            .py_4()
                            .rounded_lg()
                            .border_1()
                            .border_color(theme::OUTLINE)
                            .bg(theme::RAISED)
                            .shadow_lg()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme::TEXT)
                                    .child(message.clone()),
                            )
                            .child(
                                div()
                                    .id("rex-reconnect")
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(theme::ACCENT_FILL)
                                    .hover(|el| el.bg(theme::ACCENT_FILL_HOVER))
                                    .text_sm()
                                    .text_color(theme::ON_FILL)
                                    .cursor_pointer()
                                    .child("Reconnect")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.diagnostic = this
                                            .workspace
                                            .switch_session(&selection)
                                            .err()
                                            .map(|e| e.to_string());
                                        window.focus(&this.focus, cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        } else if !rex.has_view {
            body = body.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme::CHROME)
                    .text_sm()
                    .text_color(theme::TEXT_SECONDARY)
                    .child(if rex.read_only {
                        "Opening Herdr tab…"
                    } else {
                        "Opening Rex session…"
                    }),
            );
        } else if rex.panes.is_empty() && !rex.read_only {
            body = body.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .bg(theme::CHROME)
                    .child(
                        div()
                            .text_base()
                            .text_color(theme::TEXT)
                            .child("No open windows"),
                    )
                    .child(
                        div()
                            .id("rex-empty-new-window")
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(theme::ACCENT_FILL)
                            .text_sm()
                            .text_color(theme::ON_FILL)
                            .cursor_pointer()
                            .hover(|el| el.bg(theme::ACCENT_FILL_HOVER))
                            .child("New Rex Window")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Err(e) = this.workspace.new_rex_window() {
                                    this.diagnostic = Some(e.to_string());
                                }
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    ),
            );
        }

        let mut container = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden();
        if !rex.read_only && rex.has_view && rex.error.is_none() {
            container = container.child(Self::rex_tab_strip_element(rex, cx));
        }
        container = container.child(body);

        if let Some(prompt) = &self.rex_close {
            let confirm = prompt.is_confirmed();
            let (title, detail, button_label) = match prompt {
                ClosePrompt::Pane { name, .. } => {
                    let target = if name.is_empty() { "this pane" } else { name };
                    (
                        "Close Pane?",
                        format!("Rex ends the program running in {target}."),
                        "Close Pane",
                    )
                }
                ClosePrompt::Window { name, .. } => {
                    let target = if name.is_empty() { "this window" } else { name };
                    (
                        "Close Window?",
                        format!("Rex ends the programs running in {target}."),
                        "Close Window",
                    )
                }
            };
            container = container.child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme::SCRIM)
                    .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .id("rex-close-dialog")
                            .track_focus(&self.kill_focus)
                            .w(px(380.0))
                            .p_5()
                            .rounded_lg()
                            .bg(theme::RAISED)
                            .border_1()
                            .border_color(theme::OUTLINE)
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                if !event.is_held {
                                    match event.keystroke.key.as_str() {
                                        "escape" => {
                                            this.rex_close = None;
                                            window.focus(&this.focus, cx);
                                        }
                                        "tab" | "left" | "right" => {
                                            if let Some(prompt) = &mut this.rex_close {
                                                prompt.toggle_confirm();
                                            }
                                        }
                                        "enter" | "space" => {
                                            if let Some(prompt) = this.rex_close.take()
                                                && prompt.is_confirmed()
                                            {
                                                let result = match prompt {
                                                    ClosePrompt::Pane {
                                                        presentation,
                                                        block_id,
                                                        ..
                                                    } => this
                                                        .workspace
                                                        .close_rex_pane(presentation, &block_id),
                                                    ClosePrompt::Window { window_id, .. } => {
                                                        this.workspace.close_rex_window(&window_id)
                                                    }
                                                };
                                                this.diagnostic =
                                                    result.err().map(|e| e.to_string());
                                            }
                                            window.focus(&this.focus, cx);
                                        }
                                        _ => {}
                                    }
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            }))
                            .child(div().text_lg().mb_3().child(title))
                            .child(div().text_sm().text_color(theme::TEXT_SOFT).child(detail))
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_3()
                                    .mt_5()
                                    .child(
                                        div()
                                            .id("rex-close-cancel")
                                            .border_1()
                                            .border_color(if confirm {
                                                theme::OUTLINE
                                            } else {
                                                theme::ACCENT
                                            })
                                            .px_3()
                                            .py_1()
                                            .rounded_md()
                                            .bg(theme::CONTROL)
                                            .cursor_pointer()
                                            .child("Cancel")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.rex_close = None;
                                                window.focus(&this.focus, cx);
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("rex-close-confirm")
                                            .border_1()
                                            .border_color(if confirm {
                                                theme::DANGER
                                            } else {
                                                theme::DANGER_FILL
                                            })
                                            .px_3()
                                            .py_1()
                                            .rounded_md()
                                            .bg(theme::DANGER_FILL)
                                            .hover(|el| el.bg(theme::DANGER_FILL_HOVER))
                                            .text_color(theme::ON_FILL)
                                            .cursor_pointer()
                                            .child(button_label)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                if let Some(prompt) = this.rex_close.take() {
                                                    let result = match prompt {
                                                        ClosePrompt::Pane {
                                                            presentation,
                                                            block_id,
                                                            ..
                                                        } => this.workspace.close_rex_pane(
                                                            presentation,
                                                            &block_id,
                                                        ),
                                                        ClosePrompt::Window {
                                                            window_id, ..
                                                        } => this
                                                            .workspace
                                                            .close_rex_window(&window_id),
                                                    };
                                                    this.diagnostic =
                                                        result.err().map(|e| e.to_string());
                                                }
                                                window.focus(&this.focus, cx);
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    ),
            );
        }
        container.into_any_element()
    }

    pub(super) fn update_rex_drag(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.workspace.snapshot();
        let offset = self.navigation_width(&snapshot);
        let tab_strip_offset = snapshot.rex_window().map_or(0.0, tab_strip_height);
        if let Some((divider, ratio)) = &mut self.rex_drag {
            let (position, length) = if divider.direction == workspace::RexDirection::Horizontal {
                (
                    f32::from(position.x) - offset - divider.parent.x,
                    divider.parent.width - 5.0,
                )
            } else {
                (
                    f32::from(position.y)
                        - APP_TITLEBAR_HEIGHT
                        - tab_strip_offset
                        - divider.parent.y,
                    divider.parent.height - 5.0,
                )
            };
            *ratio = f64::from((position / length.max(1.0)).clamp(0.05, 0.95));
            cx.notify();
            cx.stop_propagation();
        }
    }

    pub(super) fn finish_rex_drag(&mut self, cx: &mut Context<Self>) {
        if let Some((divider, ratio)) = self.rex_drag.take() {
            self.diagnostic = self
                .workspace
                .resize_rex_split(&divider.id, ratio)
                .err()
                .map(|e| e.to_string());
            cx.notify();
            cx.stop_propagation();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rex_snapshot(has_view: bool, error: Option<String>) -> workspace::RexWindowSnapshot {
        workspace::RexWindowSnapshot {
            selection: workspace::SessionSelection::rex("ssh:box", "box", "session:studio"),
            session_id: "session:studio".to_owned(),
            title: "Studio".to_owned(),
            raw_label: "Studio".to_owned(),
            windows: vec![workspace::RexWindowTab {
                id: "window:work".to_owned(),
                title: "Work".to_owned(),
                raw_label: "Work".to_owned(),
                is_active: true,
            }],
            active_window_id: Some("window:work".to_owned()),
            has_view,
            read_only: false,
            panes: Vec::new(),
            dividers: Vec::new(),
            error,
        }
    }

    #[test]
    fn pane_canvas_height_reserves_tab_strip_only_when_view_is_live() {
        let live = sample_rex_snapshot(true, None);
        assert!(
            (pane_canvas_height(&live, 600.0) - (600.0 - workspace::WINDOW_TAB_STRIP_HEIGHT)).abs()
                < f32::EPSILON
        );
        let loading = sample_rex_snapshot(false, None);
        assert!((pane_canvas_height(&loading, 600.0) - 600.0).abs() < f32::EPSILON);
        let errored = sample_rex_snapshot(true, Some("disconnected".to_owned()));
        assert!((pane_canvas_height(&errored, 600.0) - 600.0).abs() < f32::EPSILON);
        let mut herdr_tab = sample_rex_snapshot(true, None);
        herdr_tab.read_only = true;
        assert!(tab_strip_height(&herdr_tab).abs() < f32::EPSILON);
        assert!((pane_canvas_height(&herdr_tab, 600.0) - 600.0).abs() < f32::EPSILON);
    }

    #[test]
    fn close_prompt_starts_unconfirmed_and_toggles_cleanly() {
        let mut window_prompt =
            ClosePrompt::for_window("window:work".to_owned(), "Work".to_owned());
        assert!(!window_prompt.is_confirmed());
        window_prompt.toggle_confirm();
        assert!(window_prompt.is_confirmed());
        window_prompt.toggle_confirm();
        assert!(!window_prompt.is_confirmed());

        let mut pane_prompt = ClosePrompt::for_pane(7, "block:a".to_owned(), "Editor".to_owned());
        assert!(!pane_prompt.is_confirmed());
        pane_prompt.toggle_confirm();
        assert!(pane_prompt.is_confirmed());
    }
}
