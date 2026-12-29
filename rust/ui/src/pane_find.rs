use std::time::Duration;

use super::*;
use workspace::{PaneFindDirection, PaneFindResult};

const FIND_DEBOUNCE: Duration = Duration::from_millis(150);
const FIND_QUERY_CHARACTER_LIMIT: usize = 512;

/// Where the bar's query is on its way to tmux.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Activity {
    #[default]
    Idle,
    /// Typed, and waiting out the pause before it is sent.
    PendingDispatch,
    /// Sent, or stepping; tmux has not answered.
    InFlight,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct State {
    presentation_id: u64,
    query: String,
    select_all: bool,
    /// Names the query. No two edits share one, across every bar this window
    /// opens, so a late timer or answer for an earlier query matches nothing.
    generation: u64,
    result: PaneFindResult,
    activity: Activity,
}

impl State {
    fn can_navigate(&self) -> bool {
        !self.query.is_empty() && matches!(self.result, PaneFindResult::Match { .. })
    }
}

fn status_text(result: PaneFindResult) -> Option<String> {
    match result {
        PaneFindResult::Idle | PaneFindResult::Match { total: None } => None,
        PaneFindResult::NoMatch => Some("No matches".to_owned()),
        PaneFindResult::Match { total: Some(1) } => Some("1 match".to_owned()),
        PaneFindResult::Match { total: Some(total) } => Some(format!("{total} matches")),
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Controller {
    state: Option<State>,
    last_generation: u64,
}

impl Controller {
    fn next_generation(&mut self) -> u64 {
        self.last_generation += 1;
        self.last_generation
    }

    fn state(&self) -> Option<&State> {
        self.state.as_ref()
    }

    pub(super) const fn is_open(&self) -> bool {
        self.state.is_some()
    }

    fn state_mut(&mut self) -> Option<&mut State> {
        self.state.as_mut()
    }

    /// Open the bar on `presentation_id`, or select the query of the bar
    /// already open there. Returns whether it replaced a bar on another
    /// terminal.
    fn open(&mut self, presentation_id: u64) -> bool {
        if let Some(state) = &mut self.state
            && state.presentation_id == presentation_id
        {
            state.select_all = !state.query.is_empty();
            return false;
        }
        let generation = self.next_generation();
        self.state
            .replace(State {
                presentation_id,
                query: String::new(),
                select_all: false,
                generation,
                result: PaneFindResult::Idle,
                activity: Activity::Idle,
            })
            .is_some()
    }

    /// Close the bar. Returns whether one was open.
    pub(super) fn close(&mut self) -> bool {
        self.state.take().is_some()
    }

    /// Returns the generation to send after the typing pause, or `None` for
    /// an emptied query, which ends the search instead.
    fn edit_query(&mut self, query: String) -> Option<u64> {
        let generation = self.next_generation();
        let state = self.state.as_mut()?;
        state.select_all = false;
        state.generation = generation;
        state.result = PaneFindResult::Idle;
        state.activity = if query.is_empty() {
            Activity::Idle
        } else {
            Activity::PendingDispatch
        };
        state.query = query;
        (state.activity == Activity::PendingDispatch).then_some(generation)
    }

    /// Take the query to send for `generation`, if it is still the bar's
    /// query and still waiting. Enter sends it early; the timer then finds
    /// nothing left to send.
    fn begin_dispatch(&mut self, generation: u64) -> Option<(u64, String)> {
        let state = self.state.as_mut().filter(|state| {
            state.generation == generation && state.activity == Activity::PendingDispatch
        })?;
        state.activity = Activity::InFlight;
        Some((state.presentation_id, state.query.clone()))
    }

    /// Apply tmux's answer for `generation`. A failure closes the bar and
    /// returns its message.
    fn finish(
        &mut self,
        presentation_id: u64,
        generation: u64,
        result: Result<PaneFindResult, String>,
    ) -> Option<String> {
        let state = self.state.as_mut().filter(|state| {
            state.presentation_id == presentation_id && state.generation == generation
        })?;
        match result {
            Ok(result) => {
                state.result = result;
                state.activity = Activity::Idle;
                None
            }
            Err(message) => {
                self.state = None;
                Some(message)
            }
        }
    }
}

impl RootView {
    /// Whether a dialog or confirmation has the keyboard. Find does not open
    /// over one, and a bar that closes behind one leaves the focus there:
    /// Settings and the other dialogs can open with a click while a search
    /// is still running.
    fn dialog_owns_keyboard(&self) -> bool {
        self.rex_close.is_some()
            || self.rex_rename.is_some()
            || self.new_session.is_some()
            || self.project_dialog.is_some()
            || self.kwt_trust_notice.is_some()
            || self.settings_dialog.is_some()
            || self.renaming_session.is_some()
            || self.palette.is_some()
            || !self.ssh_prompts.is_empty()
            || self.saved_tmux_dismiss.is_some()
            || self.quit_confirmation.is_prompting()
            || self.workspace.session_kill_confirmation().is_some()
            || self.workspace.herdr_lifecycle_confirmation().is_some()
    }

    pub(super) fn open_pane_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_owns_keyboard() {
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
        if self.pane_find.open(presentation_id) {
            self.workspace.end_pane_find();
        }
        window.focus(&self.pane_find_focus, cx);
        cx.notify();
    }

    /// Close the bar, if one is open, and take its pane out of copy mode.
    pub(super) fn dismiss_pane_find(&mut self) -> bool {
        let was_open = self.pane_find.close();
        if was_open {
            self.workspace.end_pane_find();
        }
        was_open
    }

    fn close_pane_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_pane_find();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Close the bar because Find failed or its terminal went away.
    fn drop_pane_find(&mut self) {
        if self.dismiss_pane_find() {
            self.restore_focus |= !self.dialog_owns_keyboard();
        }
    }

    pub(super) fn sync_pane_find_lifecycle(&mut self, snapshot: &workspace::WorkspaceSnapshot) {
        if self.pane_find.state().is_some_and(|state| {
            !snapshot.supports_pane_find()
                || terminal_presentation_id(snapshot.content()) != Some(state.presentation_id)
        }) {
            self.drop_pane_find();
        }
    }

    pub(super) fn finish_pane_find(
        &mut self,
        presentation_id: u64,
        generation: u64,
        result: Result<PaneFindResult, String>,
    ) {
        if let Some(message) = self.pane_find.finish(presentation_id, generation, result) {
            self.fail_pane_find(message);
        }
    }

    fn fail_pane_find(&mut self, message: String) {
        self.diagnostic = Some(message);
        // The failed request may have closed the bar already; its pane can
        // still be in copy mode.
        self.workspace.end_pane_find();
        self.pane_find.close();
        self.restore_focus |= !self.dialog_owns_keyboard();
    }

    fn update_pane_find_query(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(generation) = self.pane_find.edit_query(query) else {
            self.workspace.end_pane_find();
            return;
        };
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(FIND_DEBOUNCE).await;
            let _ = view.update(cx, |this, cx| {
                this.dispatch_pane_find_search(generation, cx);
            });
        })
        .detach();
    }

    fn dispatch_pane_find_search(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some((presentation_id, query)) = self.pane_find.begin_dispatch(generation) else {
            return;
        };
        if let Err(error) = self
            .workspace
            .search_active_pane(presentation_id, generation, query)
        {
            self.fail_pane_find(error.to_string());
        }
        cx.notify();
    }

    fn step_pane_find(&mut self, direction: PaneFindDirection, cx: &mut Context<Self>) {
        let Some(state) = self.pane_find.state_mut() else {
            return;
        };
        let generation = state.generation;
        if state.activity == Activity::PendingDispatch {
            // Enter before the typing pause runs out sends the query now.
            self.dispatch_pane_find_search(generation, cx);
            return;
        }
        if !state.can_navigate() {
            return;
        }
        state.activity = Activity::InFlight;
        let presentation_id = state.presentation_id;
        if let Err(error) =
            self.workspace
                .navigate_pane_find(presentation_id, generation, direction)
        {
            self.fail_pane_find(error.to_string());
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
        match self.application_shortcut(key) {
            Some(workspace::ShortcutAction::Find) => {
                if !event.is_held
                    && let Some(state) = self.pane_find.state_mut()
                {
                    state.select_all = !state.query.is_empty();
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
            // The other shortcuts act as they do with the terminal focused.
            Some(action) if self.shortcut_applies_in_terminal(action) => return,
            _ => {}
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
                if let Some(state) = self.pane_find.state_mut() {
                    state.select_all = !state.query.is_empty();
                }
            }
            _ => {
                let Some(state) = self.pane_find.state() else {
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
        let state = self.pane_find.state()?;
        let can_navigate = state.can_navigate();
        let status = status_text(state.result);
        let button = |id: &'static str, symbol: Icon, enabled: bool| {
            div()
                .id(id)
                .w(px(24.0))
                .h(px(24.0))
                .rounded_sm()
                .flex()
                .items_center()
                .justify_center()
                .when(enabled, |el| {
                    el.cursor_pointer().hover(|style| style.bg(theme::HOVER))
                })
                .child(icon(
                    symbol,
                    14.0,
                    if enabled {
                        theme::TEXT_SECONDARY
                    } else {
                        theme::TEXT_DISABLED
                    },
                ))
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
                .border_color(theme::OUTLINE)
                .bg(theme::RAISED)
                .shadow_lg()
                .on_mouse_down(
                    GpuiMouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        window.focus(&this.pane_find_focus, cx);
                        cx.stop_propagation();
                    }),
                )
                .on_key_down(cx.listener(Self::on_pane_find_key_down))
                .on_key_up(cx.listener(Self::forward_terminal_key_up))
                .child(
                    div()
                        .id("terminal-find-field")
                        .w(px(220.0))
                        .h(px(26.0))
                        .px_2()
                        .rounded_sm()
                        .border_1()
                        .border_color(theme::ACCENT)
                        .bg(theme::FIELD)
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .text_sm()
                        .text_color(if state.query.is_empty() {
                            theme::TEXT_MUTED
                        } else {
                            theme::TEXT
                        })
                        .when(state.select_all, |el| el.bg(theme::SELECTED))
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
                            .text_color(theme::TEXT_SECONDARY)
                            .child(text),
                    )
                })
                .child(
                    button("terminal-find-next", Icon::ArrowUp, can_navigate).when(
                        can_navigate,
                        |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.step_pane_find(PaneFindDirection::Next, cx);
                            }))
                        },
                    ),
                )
                .child(
                    button("terminal-find-previous", Icon::ArrowDown, can_navigate).when(
                        can_navigate,
                        |el| {
                            el.on_click(cx.listener(|this, _, _, cx| {
                                this.step_pane_find(PaneFindDirection::Previous, cx);
                            }))
                        },
                    ),
                )
                .child(
                    button("terminal-find-close", Icon::X, true).on_click(cx.listener(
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
    fn the_status_counts_matches_and_says_nothing_without_a_total() {
        let text = |result| status_text(result);
        assert_eq!(text(PaneFindResult::Idle), None);
        assert_eq!(text(PaneFindResult::NoMatch).as_deref(), Some("No matches"));
        assert_eq!(
            text(PaneFindResult::Match { total: Some(1) }).as_deref(),
            Some("1 match")
        );
        assert_eq!(
            text(PaneFindResult::Match { total: Some(5) }).as_deref(),
            Some("5 matches")
        );
        // tmux 3.4 reports that it matched, and not how often.
        assert_eq!(text(PaneFindResult::Match { total: None }), None);
    }

    #[test]
    fn stepping_needs_a_query_that_matched() {
        let mut find = Controller::default();
        find.open(7);
        let can_navigate = |find: &Controller| find.state().expect("open bar").can_navigate();
        assert!(!can_navigate(&find));

        let generation = find.edit_query("needle".into()).expect("a query to send");
        find.begin_dispatch(generation);
        assert!(!can_navigate(&find));
        find.finish(7, generation, Ok(PaneFindResult::NoMatch));
        assert!(!can_navigate(&find));
        find.finish(7, generation, Ok(PaneFindResult::Match { total: None }));
        assert!(can_navigate(&find));

        // Emptying the query ends the search instead of sending one.
        assert_eq!(find.edit_query(String::new()), None);
        assert!(!can_navigate(&find));
    }

    #[test]
    fn a_reopened_bar_ignores_the_timer_and_answers_of_the_bar_before_it() {
        let mut find = Controller::default();
        find.open(7);
        let old = find.edit_query("old".into()).expect("a query to send");
        find.begin_dispatch(old);

        // Closed and reopened on the same terminal before tmux answered.
        assert!(find.close());
        find.open(7);
        let new = find.edit_query("new".into()).expect("a query to send");

        assert_eq!(find.begin_dispatch(old), None);
        assert_eq!(
            find.finish(7, old, Ok(PaneFindResult::Match { total: Some(9) })),
            None
        );
        assert_eq!(find.finish(7, old, Err("late failure".into())), None);
        let bar = find.state().expect("the reopened bar stays open");
        assert_eq!(bar.query, "new");
        assert_eq!(bar.result, PaneFindResult::Idle);

        assert_eq!(find.begin_dispatch(new), Some((7, "new".to_owned())));
        find.finish(7, new, Ok(PaneFindResult::Match { total: Some(2) }));
        assert_eq!(
            find.state().expect("open bar").result,
            PaneFindResult::Match { total: Some(2) }
        );
    }

    #[test]
    fn enter_before_the_typing_pause_sends_the_query_once() {
        let mut find = Controller::default();
        find.open(7);
        let generation = find.edit_query("needle".into()).expect("a query to send");

        // Enter sends it; the pause then runs out with nothing left to send,
        // also after tmux answered and the person began stepping.
        assert_eq!(
            find.begin_dispatch(generation),
            Some((7, "needle".to_owned()))
        );
        assert_eq!(find.begin_dispatch(generation), None);
        find.finish(7, generation, Ok(PaneFindResult::Match { total: Some(3) }));
        assert_eq!(find.begin_dispatch(generation), None);
    }

    #[test]
    fn a_failed_search_closes_the_bar_and_reports_why() {
        let mut find = Controller::default();
        find.open(7);
        let generation = find.edit_query("needle".into()).expect("a query to send");
        find.begin_dispatch(generation);
        assert_eq!(
            find.finish(
                7,
                generation,
                Err("The attached tmux session changed.".into())
            ),
            Some("The attached tmux session changed.".to_owned())
        );
        assert!(find.state().is_none());
    }
}
