use super::{RootView, components, text_input, theme};
use gpui::{Context, KeyDownEvent, MouseButton as GpuiMouseButton, Window, div, prelude::*, px};
use workspace::SessionSelection;

pub(super) struct Draft {
    request: workspace::SessionRenameRequest,
    name: String,
    pub(super) input: gpui::Entity<text_input::TextInput>,
    _input_subscription: gpui::Subscription,
    pub(super) submitting: bool,
    error: Option<String>,
}

impl RootView {
    pub(super) fn open_session_rename(
        &mut self,
        selection: &SessionSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if selection.kind() == workspace::SessionKind::Rex {
            self.open_rex_session_rename(selection, window, cx);
            return;
        }
        match self.workspace.session_rename_request(selection) {
            Ok(request) => {
                let initial = selection.session().to_owned();
                let focus = self.create_focus.clone();
                let input = cx.new(|cx| {
                    let mut field = text_input::TextInput::with_focus_handle(
                        focus,
                        initial.clone(),
                        "Session name",
                        256,
                        false,
                        text_input::TextInputStyle::field(),
                    );
                    field.select_all(cx);
                    field
                });
                let sub = cx.subscribe(&input, |this, _, event, cx| match event {
                    text_input::TextInputEvent::Changed(value) => {
                        if let Some(draft) = &mut this.renaming_session
                            && !draft.submitting
                        {
                            draft.name.clone_from(value);
                            draft.error = None;
                            cx.notify();
                        }
                    }
                    text_input::TextInputEvent::Focused => {}
                });
                self.renaming_session = Some(Draft {
                    request,
                    name: initial,
                    input,
                    _input_subscription: sub,
                    submitting: false,
                    error: None,
                });
                self.diagnostic = None;
                window.focus(&self.create_focus, cx);
            }
            Err(error) => self.diagnostic = Some(error.to_string()),
        }
        cx.notify();
    }

    pub(super) fn finish_session_rename(
        &mut self,
        id: u64,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(draft) = &mut self.renaming_session
            && draft.request.id() == id
        {
            match result {
                Ok(()) => {
                    self.renaming_session = None;
                    self.restore_focus = true;
                }
                Err(error) => {
                    draft.error = Some(error);
                    draft.submitting = false;
                    draft
                        .input
                        .update(cx, |input, cx| input.set_disabled(false, cx));
                }
            }
        }
    }

    fn cancel_session_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .renaming_session
            .as_ref()
            .is_some_and(|draft| !draft.submitting)
        {
            self.renaming_session = None;
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn submit_session_rename(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.renaming_session else {
            return;
        };
        if draft.submitting {
            return;
        }
        match self.workspace.rename_session(&draft.request, &draft.name) {
            Ok(()) => {
                draft.submitting = true;
                draft.error = None;
                draft
                    .input
                    .update(cx, |input, cx| input.set_disabled(true, cx));
            }
            Err(error) => draft.error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn session_rename_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = &self.renaming_session else {
            return;
        };
        if draft.submitting {
            cx.stop_propagation();
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" if !event.is_held => {
                self.cancel_session_rename(window, cx);
                cx.stop_propagation();
            }
            "enter" if !event.is_held => {
                self.submit_session_rename(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_lines)] // One modal's input, validation and action controls.
    pub(super) fn session_rename_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let draft = self.renaming_session.as_ref()?;
        let unchanged = draft.name.trim() == draft.request.selection().session();
        let validation = self
            .workspace
            .session_rename_validation(&draft.request, &draft.name)
            .err()
            .map(|error| error.to_string());
        let can_submit = !draft.submitting && validation.is_none();
        let error = draft.error.clone().or_else(|| {
            (!unchanged && !draft.name.trim().is_empty())
                .then_some(validation)
                .flatten()
        });
        let focused = self.create_focus.is_focused(window);
        Some(
            components::scrim(None)
                .on_mouse_down(
                    GpuiMouseButton::Left,
                    cx.listener(|this, _, window, cx| this.cancel_session_rename(window, cx)),
                )
                .child(
                    components::popover(420.0)
                        .id("rename-session-dialog")
                        .track_focus(&self.create_focus)
                        .on_mouse_down(GpuiMouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_key_down(cx.listener(|this, event, window, cx| {
                            this.session_rename_key_down(event, window, cx);
                        }))
                        .on_key_up(cx.listener(Self::forward_terminal_key_up))
                        .child(components::dialog_header("Rename tmux session"))
                        .child(
                            div()
                                .id("rename-session-name")
                                .m(px(theme::SPACE_4))
                                .px_3()
                                .h(px(36.0))
                                .flex()
                                .items_center()
                                .rounded(px(theme::RADIUS_MD))
                                .border_1()
                                .border_color(if focused {
                                    theme::ACCENT
                                } else {
                                    theme::OUTLINE
                                })
                                .bg(theme::FIELD)
                                .cursor_text()
                                .child(draft.input.clone())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    window.focus(&this.create_focus, cx);
                                    cx.notify();
                                })),
                        )
                        .children(error.map(|message| {
                            div()
                                .px(px(theme::SPACE_4))
                                .pb_3()
                                .text_xs()
                                .text_color(theme::DANGER)
                                .child(message)
                        }))
                        .child(
                            components::dialog_footer()
                                .child(
                                    components::button(
                                        "cancel-session-rename",
                                        "Cancel",
                                        components::ButtonKind::Ghost,
                                        !draft.submitting,
                                    )
                                    .when(
                                        !draft.submitting,
                                        |el| {
                                            el.on_click(cx.listener(|this, _, window, cx| {
                                                this.cancel_session_rename(window, cx);
                                            }))
                                        },
                                    ),
                                )
                                .child(
                                    components::button(
                                        "submit-session-rename",
                                        if draft.submitting {
                                            "Renaming…"
                                        } else {
                                            "Rename"
                                        },
                                        components::ButtonKind::Primary,
                                        can_submit,
                                    )
                                    .when(can_submit, |el| {
                                        el.on_click(cx.listener(|this, _, _, cx| {
                                            this.submit_session_rename(cx);
                                        }))
                                    }),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
