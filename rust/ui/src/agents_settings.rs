use std::collections::HashSet;

use gpui::{Context, FontWeight, KeyDownEvent, div, prelude::*, px};
use workspace::{AgentHookOverviewPhase, AgentHookStatus, agent_hooks_need_install};

use super::{RootView, SettingsPane, agent_hooks_settings, theme};

/// Focusable controls in the Agents settings pane:
/// 0: Auto-install agent hooks toggle
/// 1: Action button (Install on Connected Hosts when missing, else Check Again)
/// 2: Secondary Check Again button (only when Install is also visible)
/// last: Continue interrupted agents after a restart toggle
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Editor {
    pub(super) focus: usize,
    pub(super) failed_polls: HashSet<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AgentsControl {
    AutoInstallToggle,
    InstallAll,
    CheckAgain,
    ContinueInterruptedToggle,
}

impl Editor {
    pub(super) fn focus_edge(&mut self, reverse: bool, count: usize) {
        self.focus = if reverse { count.saturating_sub(1) } else { 0 };
    }

    pub(super) fn advance_focus(&mut self, reverse: bool, count: usize) -> bool {
        if count == 0 {
            return true;
        }
        let current = self.focus.min(count - 1);
        if reverse {
            if current == 0 {
                true
            } else {
                self.focus = current - 1;
                false
            }
        } else if current + 1 >= count {
            true
        } else {
            self.focus = current + 1;
            false
        }
    }
}

pub(super) fn host_summary(statuses: &[AgentHookStatus]) -> String {
    let agents: Vec<_> = statuses.iter().filter(|status| status.available).collect();
    if agents.is_empty() {
        return "No supported agents".to_owned();
    }
    agents
        .into_iter()
        .map(|status| {
            format!(
                "{}: {}",
                status.display_name,
                agent_hooks_settings::state_label(status)
            )
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn toggle_switch(enabled: bool) -> gpui::Div {
    div()
        .flex_none()
        .w(px(38.0))
        .h(px(22.0))
        .p(px(3.0))
        .flex()
        .justify_end()
        .when(!enabled, gpui::Styled::justify_start)
        .rounded_full()
        .bg(if enabled {
            theme::ACCENT_FILL
        } else {
            theme::CONTROL
        })
        .child(div().size(px(16.0)).rounded_full().bg(theme::ON_FILL))
}

impl RootView {
    pub(super) fn agents_controls(&self) -> Vec<AgentsControl> {
        let snapshot = self.workspace.snapshot();
        let overview = self.workspace.agent_hook_overview();
        let has_connected = snapshot
            .hosts()
            .iter()
            .any(workspace::HostItem::accepts_session_actions);
        let missing_hooks = snapshot.hosts().iter().any(|host| {
            host.accepts_session_actions()
                && matches!(
                    overview.get(host.id()),
                    Some(AgentHookOverviewPhase::Ready(statuses)) if agent_hooks_need_install(statuses)
                )
        });
        let mut controls = vec![AgentsControl::AutoInstallToggle];
        if missing_hooks {
            controls.push(AgentsControl::InstallAll);
        }
        if has_connected {
            controls.push(AgentsControl::CheckAgain);
        }
        controls.push(AgentsControl::ContinueInterruptedToggle);
        controls
    }

    pub(super) fn poll_agents_overview(&mut self) -> bool {
        let Some(failed_polls) = self
            .settings_dialog
            .as_ref()
            .filter(|dialog| dialog.pane == SettingsPane::Agents)
            .map(|dialog| dialog.agents_editor.failed_polls.clone())
        else {
            return false;
        };
        let snapshot = self.workspace.snapshot();
        let overview = self.workspace.agent_hook_overview();
        let missing: Vec<String> = snapshot
            .hosts()
            .iter()
            .filter(|host| {
                host.accepts_session_actions()
                    && !overview.contains_key(host.id())
                    && !failed_polls.contains(host.id())
            })
            .map(|host| host.id().to_owned())
            .collect();
        if missing.is_empty() {
            return false;
        }
        match self.workspace.poll_unloaded_agent_hooks(&missing) {
            Ok((started, failed)) => {
                if !failed.is_empty()
                    && let Some(dialog) = &mut self.settings_dialog
                {
                    dialog.agents_editor.failed_polls.extend(failed);
                    dialog.error = Some("Could not start agent hook check".to_owned());
                }
                started
            }
            Err(error) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.agents_editor.failed_polls.extend(missing);
                    dialog.error = Some(error.to_string());
                }
                false
            }
        }
    }

    fn set_auto_install_agent_hooks(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let result = self
            .workspace
            .update_agents(|agents| agents.auto_install_agent_hooks = enabled);
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.error = result.err().map(|error| error.to_string());
        }
        cx.notify();
    }

    pub(super) fn edit_agents_setting(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.to_ascii_lowercase();
        if !matches!(key.as_str(), "enter" | "space" | "left" | "right") || event.is_held {
            cx.stop_propagation();
            return;
        }
        let controls = self.agents_controls();
        let focus = self
            .settings_dialog
            .as_ref()
            .map_or(0, |dialog| dialog.agents_editor.focus);
        let Some(control) = controls.get(focus).copied() else {
            cx.stop_propagation();
            return;
        };
        match control {
            AgentsControl::AutoInstallToggle => {
                let next = !self.workspace.configured_agents().auto_install_agent_hooks;
                self.set_auto_install_agent_hooks(next, cx);
            }
            AgentsControl::InstallAll => {
                if matches!(key.as_str(), "enter" | "space") {
                    if let Some(dialog) = &mut self.settings_dialog {
                        dialog.agents_editor.failed_polls.clear();
                    }
                    let result = self.workspace.refresh_all_agent_hooks(true);
                    if let Some(dialog) = &mut self.settings_dialog {
                        dialog.error = result.err().map(|error| error.to_string());
                    }
                    cx.notify();
                }
            }
            AgentsControl::CheckAgain => {
                if matches!(key.as_str(), "enter" | "space") {
                    if let Some(dialog) = &mut self.settings_dialog {
                        dialog.agents_editor.failed_polls.clear();
                    }
                    let result = self.workspace.refresh_all_agent_hooks(false);
                    if let Some(dialog) = &mut self.settings_dialog {
                        dialog.error = result.err().map(|error| error.to_string());
                    }
                    cx.notify();
                }
            }
            AgentsControl::ContinueInterruptedToggle => {
                let next = !self
                    .workspace
                    .configured_agents()
                    .continue_interrupted_agents;
                self.set_continue_interrupted_agents(next, cx);
            }
        }
        cx.stop_propagation();
    }

    #[allow(clippy::too_many_lines)] // Declarative GPUI Agents settings layout.
    pub(super) fn settings_agents_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let configured = self.workspace.configured_agents();
        let auto_install = configured.auto_install_agent_hooks;
        let continue_interrupted = configured.continue_interrupted_agents;
        let snapshot = self.workspace.snapshot();
        let hosts = snapshot.hosts();
        let overview = self.workspace.agent_hook_overview();
        let controls = self.agents_controls();
        let focused_control = self.settings_dialog.as_ref().and_then(|dialog| {
            (dialog.pane == SettingsPane::Agents && dialog.sidebar_focus.is_none())
                .then(|| controls.get(dialog.agents_editor.focus).copied())
                .flatten()
        });
        let error = self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.error.clone());

        let is_busy = hosts.iter().any(|host| {
            host.accepts_session_actions()
                && matches!(
                    overview.get(host.id()),
                    Some(AgentHookOverviewPhase::Checking | AgentHookOverviewPhase::Installing)
                )
        });
        let codex_installed = hosts.iter().any(|host| {
            matches!(
                overview.get(host.id()),
                Some(AgentHookOverviewPhase::Ready(statuses))
                    if statuses.iter().any(|status| status.agent == "codex" && status.installed)
            )
        });
        let install_idx = controls
            .iter()
            .position(|control| *control == AgentsControl::InstallAll);
        let check_idx = controls
            .iter()
            .position(|control| *control == AgentsControl::CheckAgain);
        let continue_idx = controls
            .iter()
            .position(|control| *control == AgentsControl::ContinueInterruptedToggle)
            .unwrap_or(1);

        let auto_toggle = div()
            .id("agents-auto-install-hooks")
            .w_full()
            .px_4()
            .py_3()
            .rounded_md()
            .border_1()
            .border_color(rgb(
                if focused_control == Some(AgentsControl::AutoInstallToggle) {
                    theme::ACCENT
                } else {
                    theme::LINE
                },
            ))
            .bg(theme::PANEL)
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
                            .child("Install and update agent hooks automatically"),
                    )
                    .child(div().text_xs().text_color(theme::TEXT_MUTED).child(
                        "Edits each agent's user settings on this machine and every connected SSH host.",
                    )),
            )
            .child(toggle_switch(auto_install))
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(dialog) = &mut this.settings_dialog {
                    dialog.sidebar_focus = None;
                    dialog.agents_editor.focus = 0;
                }
                window.focus(&this.settings_focus);
                this.set_auto_install_agent_hooks(!auto_install, cx);
            }));

        let mut host_rows = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded_md()
            .border_1()
            .border_color(theme::LINE)
            .bg(theme::PANEL);
        if hosts.is_empty() {
            host_rows = host_rows.child(
                div()
                    .text_sm()
                    .text_color(theme::TEXT_MUTED)
                    .child("No hosts configured"),
            );
        } else {
            for host in hosts {
                let (status_text, is_error) = if host.accepts_session_actions() {
                    match overview.get(host.id()) {
                        None | Some(AgentHookOverviewPhase::Checking) => {
                            ("Checking…".to_owned(), false)
                        }
                        Some(AgentHookOverviewPhase::Installing) => {
                            ("Installing…".to_owned(), false)
                        }
                        Some(AgentHookOverviewPhase::Ready(statuses)) => {
                            (host_summary(statuses), false)
                        }
                        Some(AgentHookOverviewPhase::Failed(message)) => (message.clone(), true),
                    }
                } else {
                    ("Disconnected".to_owned(), false)
                };
                host_rows = host_rows.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .text_sm()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::TEXT)
                                .child(host.name().to_owned()),
                        )
                        .child(
                            div()
                                .text_color(if is_error {
                                    theme::DANGER
                                } else {
                                    theme::TEXT_MUTED
                                })
                                .child(status_text),
                        ),
                );
            }
        }

        if codex_installed {
            host_rows = host_rows.child(
                div()
                    .pt_1()
                    .text_xs()
                    .text_color(theme::TEXT_MUTED)
                    .child("Codex: open /hooks once on each host to trust new hooks."),
            );
        }

        let mut action_bar = div().pt_1().flex().items_center().gap_2();
        let mut has_actions = false;
        if let Some(index) = install_idx {
            has_actions = true;
            let mut button = div()
                .id("agents-install-all-hooks")
                .px_3()
                .py_1()
                .rounded_sm()
                .border_1()
                .border_color(if focused_control == Some(AgentsControl::InstallAll) {
                    theme::ACCENT
                } else {
                    theme::ACCENT_FILL
                })
                .bg(theme::ACCENT_FILL)
                .text_sm()
                .text_color(theme::ON_FILL)
                .child("Install on Connected Hosts");
            if is_busy {
                button = button.opacity(0.5);
            } else {
                button = button
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.sidebar_focus = None;
                            dialog.agents_editor.focus = index;
                            dialog.agents_editor.failed_polls.clear();
                        }
                        window.focus(&this.settings_focus);
                        let result = this.workspace.refresh_all_agent_hooks(true);
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.error = result.err().map(|error| error.to_string());
                        }
                        cx.notify();
                    }));
            }
            action_bar = action_bar.child(button);
        }
        if let Some(index) = check_idx {
            has_actions = true;
            let mut button = div()
                .id("agents-check-hooks-again")
                .px_3()
                .py_1()
                .rounded_sm()
                .border_1()
                .border_color(if focused_control == Some(AgentsControl::CheckAgain) {
                    theme::ACCENT
                } else {
                    theme::OUTLINE
                })
                .text_sm()
                .text_color(theme::TEXT)
                .child("Check Again");
            if is_busy {
                button = button.opacity(0.5);
            } else {
                button = button
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::HOVER))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.sidebar_focus = None;
                            dialog.agents_editor.focus = index;
                            dialog.agents_editor.failed_polls.clear();
                        }
                        window.focus(&this.settings_focus);
                        let result = this.workspace.refresh_all_agent_hooks(false);
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.error = result.err().map(|error| error.to_string());
                        }
                        cx.notify();
                    }));
            }
            action_bar = action_bar.child(button);
        }
        if has_actions {
            host_rows = host_rows.child(action_bar);
        }

        let hooks_body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(auto_toggle)
            .child(host_rows)
            .into_any_element();

        let restart_toggle = div()
            .id("agents-continue-interrupted")
            .w_full()
            .px_4()
            .py_3()
            .rounded_md()
            .border_1()
            .border_color(rgb(
                if focused_control == Some(AgentsControl::ContinueInterruptedToggle) {
                    theme::ACCENT
                } else {
                    theme::LINE
                },
            ))
            .bg(theme::PANEL)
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
                            .child("Continue interrupted agents after a restart"),
                    )
                    .child(div().text_xs().text_color(theme::TEXT_MUTED).child(
                        "Agents that were mid-turn get a prompt to check their work and continue. Worktree and directory sessions don't continue. Claude Code needs agent hooks.",
                    )),
            )
            .child(toggle_switch(continue_interrupted))
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(dialog) = &mut this.settings_dialog {
                    dialog.sidebar_focus = None;
                    dialog.agents_editor.focus = continue_idx;
                }
                window.focus(&this.settings_focus);
                this.set_continue_interrupted_agents(!continue_interrupted, cx);
            }))
            .into_any_element();

        let mut form = div()
            .w_full()
            .max_w(px(900.0))
            .flex()
            .flex_col()
            .gap_6()
            .child(Self::terminal_settings_section("Agent Hooks", hooks_body))
            .child(Self::terminal_settings_section(
                "After a Restart",
                restart_toggle,
            ));
        if let Some(error) = error {
            form = form.child(div().text_xs().text_color(theme::DANGER).child(error));
        }
        div()
            .id("settings-agents-editor")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_summary_formats_available_agents_and_handles_empty_list() {
        let unavailable = AgentHookStatus {
            agent: "cursor".to_owned(),
            display_name: "Cursor".to_owned(),
            available: false,
            installed: false,
            current: false,
            foreign: Vec::new(),
        };
        assert_eq!(
            host_summary(std::slice::from_ref(&unavailable)),
            "No supported agents"
        );

        let claude = AgentHookStatus {
            agent: "claude".to_owned(),
            display_name: "Claude Code".to_owned(),
            available: true,
            installed: true,
            current: true,
            foreign: Vec::new(),
        };
        let codex = AgentHookStatus {
            agent: "codex".to_owned(),
            display_name: "Codex".to_owned(),
            available: true,
            installed: true,
            current: false,
            foreign: Vec::new(),
        };
        assert_eq!(
            host_summary(&[unavailable, claude, codex]),
            "Claude Code: Installed · Codex: Update available"
        );
    }

    #[test]
    fn agents_editor_focus_advances_within_control_count() {
        let mut editor = Editor::default();
        assert!(!editor.advance_focus(false, 3));
        assert_eq!(editor.focus, 1);
        assert!(!editor.advance_focus(false, 3));
        assert_eq!(editor.focus, 2);
        assert!(editor.advance_focus(false, 3));

        editor.focus_edge(true, 3);
        assert_eq!(editor.focus, 2);
        assert!(!editor.advance_focus(true, 3));
        assert_eq!(editor.focus, 1);
        assert!(!editor.advance_focus(true, 3));
        assert_eq!(editor.focus, 0);
        assert!(editor.advance_focus(true, 3));
    }
}
