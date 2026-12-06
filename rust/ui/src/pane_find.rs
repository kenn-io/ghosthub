use std::time::Duration;

use super::*;
use workspace::{PaneFindDirection, PaneFindResult};

const FIND_DEBOUNCE: Duration = Duration::from_millis(150);
const FIND_QUERY_CHARACTER_LIMIT: usize = 512;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct State {
    pub presentation_id: u64,
    pub query: String,
    pub select_all: bool,
    pub generation: u64,
    pub result: PaneFindResult,
    pub working: bool,
    pub has_backend_session: bool,
}

impl State {
    const fn new(presentation_id: u64) -> Self {
        Self {
            presentation_id,
            query: String::new(),
            select_all: false,
            generation: 0,
            result: PaneFindResult::Idle,
            working: false,
            has_backend_session: false,
        }
    }

    pub(super) fn can_navigate(&self) -> bool {
        !self.query.is_empty() && matches!(self.result, PaneFindResult::Match { .. })
    }
}

pub(super) fn status_text(result: PaneFindResult) -> Option<String> {
    match result {
        PaneFindResult::Idle | PaneFindResult::Match { total: None } => None,
        PaneFindResult::NoMatch => Some("No matches".to_owned()),
        PaneFindResult::Match { total: Some(1) } => Some("1 match".to_owned()),
        PaneFindResult::Match { total: Some(total) } => Some(format!("{total} matches")),
    }
}

impl RootView {
    pub(super) fn open_pane_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.rex_close.is_some()
            || self.new_session.is_some()
            || self.project_dialog.is_some()
            || self.settings_dialog.is_some()
            || self.renaming_session.is_some()
            || self.palette.is_some()
            || !self.ssh_prompts.is_empty()
            || self.saved_tmux_dismiss.is_some()
            || self.workspace.session_kill_confirmation().is_some()
            || self.workspace.herdr_lifecycle_confirmation().is_some()
        {
            return;
        }
        let snapshot = self.workspace.snapshot();
        if !snapshot.supports_pane_find() {
            return;
        }
        let Some(presentation_id) = terminal_presentation_id(snapshot.content()) else {
            return;
        };
        if self.workspace.pending_paste_id(presentation_id).is_some() {
            return;
        }
        self.sidebar_menu = None;
        self.session_action_menu = None;
        if let Some(state) = &mut self.pane_find
            && state.presentation_id == presentation_id
        {
            state.select_all = !state.query.is_empty();
        } else {
            if self.pane_find.is_some() {
                self.workspace.end_pane_find();
            }
            self.pane_find = Some(State::new(presentation_id));
        }
        window.focus(&self.pane_find_focus);
        cx.notify();
    }

    pub(super) fn close_pane_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(state) = self.pane_find.take()
            && state.has_backend_session
        {
            self.workspace.end_pane_find();
        }
        window.focus(&self.focus);
        cx.notify();
    }

    pub(super) fn sync_pane_find_lifecycle(&mut self, snapshot: &workspace::WorkspaceSnapshot) {
        let Some(state) = &self.pane_find else {
            return;
        };
        let still_valid = snapshot.supports_pane_find()
            && terminal_presentation_id(snapshot.content()) == Some(state.presentation_id);
        if !still_valid {
            let had_backend = state.has_backend_session;
            self.pane_find = None;
            if had_backend {
                self.workspace.end_pane_find();
            }
            self.restore_focus = true;
        }
    }

    pub(super) fn finish_pane_find(
        &mut self,
        presentation_id: u64,
        generation: u64,
        result: Result<PaneFindResult, String>,
    ) {
        let Some(state) = &mut self.pane_find else {
            return;
        };
        if state.presentation_id != presentation_id || state.generation != generation {
            return;
        }
        match result {
            Ok(find_result) => {
                state.result = find_result;
                state.working = false;
            }
            Err(message) => {
                self.diagnostic = Some(message);
                let had_backend = state.has_backend_session;
                self.pane_find = None;
                if had_backend {
                    self.workspace.end_pane_find();
                }
                self.restore_focus = true;
            }
        }
    }

    fn update_pane_find_query(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(state) = &mut self.pane_find else {
            return;
        };
        state.query = query;
        state.select_all = false;
        state.generation = state.generation.wrapping_add(1);
        state.result = PaneFindResult::Idle;
        if state.query.is_empty() {
            state.working = false;
            if state.has_backend_session {
                state.has_backend_session = false;
                self.workspace.end_pane_find();
            }
            return;
        }
        state.working = true;
        let presentation_id = state.presentation_id;
        let generation = state.generation;
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(FIND_DEBOUNCE).await;
            let _ = view.update(cx, |this, cx| {
                this.dispatch_pane_find_search(presentation_id, generation, cx);
            });
        })
        .detach();
    }

    fn dispatch_pane_find_search(
        &mut self,
        presentation_id: u64,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let Some((query, still_working)) = self
            .pane_find
            .as_ref()
            .filter(|state| {
                state.presentation_id == presentation_id && state.generation == generation
            })
            .map(|state| (state.query.clone(), state.working))
        else {
            return;
        };
        if !still_working || query.is_empty() {
            return;
        }
        match self
            .workspace
            .search_active_pane(presentation_id, generation, query)
        {
            Ok(()) => {
                if let Some(state) = &mut self.pane_find
                    && state.presentation_id == presentation_id
                    && state.generation == generation
                {
                    state.has_backend_session = true;
                }
            }
            Err(error) => {
                self.diagnostic = Some(error.to_string());
                self.pane_find = None;
                self.workspace.end_pane_find();
                self.restore_focus = true;
            }
        }
        cx.notify();
    }

    fn step_pane_find(&mut self, direction: PaneFindDirection, cx: &mut Context<Self>) {
        let Some(state) = self.pane_find.as_ref() else {
            return;
        };
        if state.query.is_empty() {
            return;
        }
        if !state.can_navigate() {
            if state.working && !state.has_backend_session {
                self.dispatch_pane_find_search(state.presentation_id, state.generation, cx);
            }
            return;
        }
        let presentation_id = state.presentation_id;
        let generation = state.generation;
        if let Some(state) = &mut self.pane_find {
            state.working = true;
        }
        if let Err(error) =
            self.workspace
                .navigate_pane_find(presentation_id, generation, direction)
        {
            self.diagnostic = Some(error.to_string());
            self.pane_find = None;
            self.workspace.end_pane_find();
            self.restore_focus = true;
        }
        cx.notify();
    }

    fn on_pane_find_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_keyboard_bindings();
        let key = &event.keystroke;
        if self.application_shortcut(key) == Some(workspace::ShortcutAction::Find) {
            if !event.is_held
                && let Some(state) = &mut self.pane_find
            {
                state.select_all = !state.query.is_empty();
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        match key.key.as_str() {
            "escape" if !event.is_held => {
                self.close_pane_find(window, cx);
                cx.stop_propagation();
                return;
            }
            "enter" if !event.is_held => {
                let direction = if key.modifiers.shift {
                    PaneFindDirection::Previous
                } else {
                    PaneFindDirection::Next
                };
                self.step_pane_find(direction, cx);
                cx.stop_propagation();
                return;
            }
            "a" if key.modifiers.control => {
                if let Some(state) = &mut self.pane_find {
                    state.select_all = !state.query.is_empty();
                }
            }
            _ => {
                let Some(state) = self.pane_find.as_ref() else {
                    cx.stop_propagation();
                    return;
                };
                let mut query = state.query.clone();
                let select_all = state.select_all;
                if key.key == "backspace" {
                    if select_all {
                        query.clear();
                    } else {
                        query.pop();
                    }
                } else if is_paste_shortcut(key) || (key.key == "v" && key.modifiers.control) {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        if select_all {
                            query.clear();
                        }
                        append_non_control_characters(
                            &mut query,
                            &text,
                            FIND_QUERY_CHARACTER_LIMIT,
                        );
                    }
                } else if let Some(text) = dialog_text(key) {
                    if select_all {
                        query.clear();
                    }
                    append_non_control_characters(&mut query, text, FIND_QUERY_CHARACTER_LIMIT);
                }
                if query != state.query {
                    self.update_pane_find_query(query, cx);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    #[allow(clippy::too_many_lines)] // Floating Find bar keeps input, match status, and step buttons together.
    pub(super) fn pane_find_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.pane_find.as_ref()?;
        let can_navigate = state.can_navigate();
        let status = status_text(state.result);
        let button = |id: &'static str, label: &'static str, enabled: bool| {
            div()
                .id(id)
                .w(px(24.0))
                .h(px(24.0))
                .rounded_sm()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(rgb(if enabled { 0xd4_dae4 } else { 0x5c_6472 }))
                .when(enabled, |el| {
                    el.cursor_pointer().hover(|style| style.bg(rgb(0x2a_313d)))
                })
                .child(label)
        };
        Some(
            div()
                .id("terminal-find-bar")
                .track_focus(&self.pane_find_focus)
                .absolute()
                .top_3()
                .right_4()
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap_1()
                .rounded_md()
                .border_1()
                .border_color(rgb(0x36_3c48))
                .bg(rgb(0x1b_1f27))
                .shadow_lg()
                .on_mouse_down(
                    GpuiMouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        window.focus(&this.pane_find_focus);
                        cx.stop_propagation();
                    }),
                )
                .on_key_down(cx.listener(Self::on_pane_find_key_down))
                .child(
                    div()
                        .id("terminal-find-field")
                        .w(px(220.0))
                        .h(px(26.0))
                        .px_2()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(0x4a_8f_cf))
                        .bg(rgb(0x12_151b))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .text_sm()
                        .text_color(rgb(if state.query.is_empty() {
                            0x7b_8391
                        } else {
                            0xe5_e9f0
                        }))
                        .when(state.select_all, |el| el.bg(rgb(0x20_344b)))
                        .child(if state.query.is_empty() {
                            "Find".to_owned()
                        } else {
                            format!("{}▏", state.query)
                        }),
                )
                .when_some(status, |bar, text| {
                    bar.child(
                        div()
                            .id("terminal-find-status")
                            .px_1()
                            .text_xs()
                            .text_color(rgb(0x9a_a2b1))
                            .child(text),
                    )
                })
                .child(
                    button("terminal-find-next", "↑", can_navigate).when(can_navigate, |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.step_pane_find(PaneFindDirection::Next, cx);
                        }))
                    }),
                )
                .child(button("terminal-find-previous", "↓", can_navigate).when(
                    can_navigate,
                    |el| {
                        el.on_click(cx.listener(|this, _, _, cx| {
                            this.step_pane_find(PaneFindDirection::Previous, cx);
                        }))
                    },
                ))
                .child(
                    button("terminal-find-close", "×", true).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.close_pane_find(window, cx);
                        },
                    )),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_text_matches_match_counts_and_hides_indeterminate_results() {
        assert_eq!(status_text(PaneFindResult::Idle), None);
        assert_eq!(
            status_text(PaneFindResult::NoMatch).as_deref(),
            Some("No matches")
        );
        assert_eq!(
            status_text(PaneFindResult::Match { total: Some(1) }).as_deref(),
            Some("1 match")
        );
        assert_eq!(
            status_text(PaneFindResult::Match { total: Some(5) }).as_deref(),
            Some("5 matches")
        );
        assert_eq!(status_text(PaneFindResult::Match { total: None }), None);
    }

    #[test]
    fn navigation_requires_non_empty_query_and_a_match() {
        let mut state = State::new(7);
        assert!(!state.can_navigate());
        state.query = "needle".into();
        assert!(!state.can_navigate());
        state.result = PaneFindResult::NoMatch;
        assert!(!state.can_navigate());
        state.result = PaneFindResult::Match { total: None };
        assert!(state.can_navigate());
        state.result = PaneFindResult::Match { total: Some(3) };
        assert!(state.can_navigate());
        state.query.clear();
        assert!(!state.can_navigate());
    }
}
