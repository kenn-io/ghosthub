use super::*;
use workspace::{AgentHookAction, AgentHookOverviewPhase, AgentHookStatus};

fn note(text: &str, error: bool) -> gpui::Div {
    div()
        .text_sm()
        .text_color(if error {
            theme::DANGER
        } else {
            theme::TEXT_MUTED
        })
        .child(text.to_owned())
}

/// An agent kwt can set up without touching another tool's hooks.
fn statuses_need_install(statuses: &[AgentHookStatus]) -> bool {
    workspace::agent_hooks_need_install(statuses)
}

fn statuses_have_foreign_hooks(statuses: &[AgentHookStatus]) -> bool {
    statuses
        .iter()
        .any(|status| status.available && !status.foreign.is_empty())
}

/// The buttons after Reload.
fn extra_actions_for(statuses: &[AgentHookStatus]) -> usize {
    usize::from(statuses_need_install(statuses))
        + usize::from(statuses_have_foreign_hooks(statuses))
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Panel {
    pending: Option<(u64, AgentHookAction)>,
    error: Option<String>,
    focus: usize,
}

impl Panel {
    pub(super) fn finish(&mut self, id: u64, result: Result<Vec<AgentHookStatus>, String>) {
        if self.pending.is_none_or(|(current, _)| current != id) {
            return;
        }
        self.pending = None;
        match result {
            Ok(statuses) => {
                self.error = None;
                self.focus = self.focus.min(extra_actions_for(&statuses));
            }
            Err(error) => {
                self.error = Some(error);
                self.focus = 0;
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Connect,
    Reload,
    Install,
    Replace,
}

/// Who owns hooks that carry kwt's marker but that kwt did not install.
fn foreign_owner(status: &AgentHookStatus) -> String {
    let mut managers: Vec<&str> = Vec::new();
    let mut unlabeled = false;
    let mut all_previous_ghosthub = true;
    for hook in &status.foreign {
        if let Some(manager) = hook
            .managed_by
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            all_previous_ghosthub = false;
            if !managers.contains(&manager) {
                managers.push(manager);
            }
        } else {
            unlabeled = true;
            // An older Ghosthub installed these with its versioned helper
            // path, before kwt recorded which hooks it owns.
            if !hook.command.contains("/.ghosthub/helpers/kwt/") {
                all_previous_ghosthub = false;
            }
        }
    }
    if all_previous_ghosthub {
        "Previous Ghosthub version".to_owned()
    } else if managers.is_empty() {
        "Not managed by Ghosthub".to_owned()
    } else if unlabeled {
        format!("Managed by {} and another tool", managers.join(", "))
    } else {
        format!("Managed by {}", managers.join(", "))
    }
}

pub(super) fn state_label(status: &AgentHookStatus) -> String {
    if !status.foreign.is_empty() {
        let owner = foreign_owner(status);
        return if status.installed {
            format!("Installed · {owner}")
        } else {
            owner
        };
    }
    if status.current {
        "Installed"
    } else if status.installed {
        "Update available"
    } else {
        "Not installed"
    }
    .to_owned()
}

fn should_tab_to_agent_hooks(dialog: &SettingsDialog, reverse: bool) -> bool {
    if reverse && dialog.sidebar_focus == Some(SettingsPane::Appearance) {
        return true;
    }
    if dialog.host_editor.is_none() {
        if dialog.selected_host_id.is_none() {
            return false;
        }
        #[cfg(not(windows))]
        {
            dialog.sidebar_focus.is_none()
                && !reverse
                && dialog.local_editor.field == super::wsl_settings::LocalField::Save
        }
        #[cfg(windows)]
        {
            dialog.sidebar_focus.is_none()
                || (!reverse && dialog.sidebar_focus == Some(SettingsPane::About))
        }
    } else {
        dialog.sidebar_focus.is_none()
            && !reverse
            && dialog
                .host_editor
                .as_ref()
                .is_some_and(|editor| editor.field == SshField::Compression)
    }
}

fn leave_agent_hooks(dialog: &mut SettingsDialog, reverse: bool) {
    #[cfg(not(windows))]
    if reverse && dialog.host_editor.is_none() && dialog.selected_host_id.is_some() {
        dialog.sidebar_focus = None;
        dialog.local_editor.field = super::wsl_settings::LocalField::Save;
        return;
    }
    dialog.sidebar_focus = if reverse && dialog.host_editor.is_some() {
        None
    } else {
        Some(if reverse {
            SettingsPane::About
        } else {
            SettingsPane::Appearance
        })
    };
    if let Some(editor) = &mut dialog.host_editor {
        editor.field = SshField::Compression;
    }
}

impl RootView {
    fn hook_host(&self) -> Option<workspace::HostItem> {
        let dialog = self.settings_dialog.as_ref()?;
        let id = dialog.selected_host_id.as_deref()?;
        if let Some(editor) = &dialog.host_editor
            && !self
                .workspace
                .configured_ssh_hosts()
                .iter()
                .any(|host| host.id() == id && host.draft() == &editor.draft)
        {
            return None;
        }
        self.workspace
            .snapshot()
            .hosts()
            .iter()
            .find(|host| host.id() == id)
            .cloned()
    }

    fn hook_actions(&self) -> Vec<Action> {
        let Some(host) = self.hook_host() else {
            return Vec::new();
        };
        if !host.accepts_session_actions() {
            return vec![Action::Connect];
        }
        let mut actions = vec![Action::Reload];
        let overview = self.workspace.agent_hook_overview();
        if let Some(AgentHookOverviewPhase::Ready(statuses)) = overview.get(host.id()) {
            if statuses_need_install(statuses) {
                actions.push(Action::Install);
            }
            if statuses_have_foreign_hooks(statuses) {
                actions.push(Action::Replace);
            }
        }
        actions
    }

    pub(super) fn poll_agent_hooks(&mut self) -> bool {
        if !self
            .settings_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.pane == SettingsPane::Hosts)
        {
            return false;
        }
        let Some(host) = self
            .hook_host()
            .filter(workspace::HostItem::accepts_session_actions)
        else {
            return false;
        };
        if self.workspace.agent_hook_overview().contains_key(host.id()) {
            return false;
        }
        if self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.hook_panels.get(host.id()))
            .is_some_and(|panel| panel.pending.is_some() || panel.error.is_some())
        {
            return false;
        }
        self.start_agent_hooks(host.id(), AgentHookAction::Status);
        true
    }

    fn start_agent_hooks(&mut self, id: &str, action: AgentHookAction) {
        let result = self.workspace.agent_hooks(id, action);
        if let Some(dialog) = &mut self.settings_dialog {
            let panel = dialog.hook_panels.entry(id.to_owned()).or_default();
            panel.error = None;
            match result {
                Ok(operation_id) => panel.pending = Some((operation_id, action)),
                Err(error) => panel.error = Some(error.to_string()),
            }
        }
    }

    fn run_hook_action(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(action) = self.hook_actions().get(index).copied() else {
            return;
        };
        let Some(host) = self.hook_host() else {
            return;
        };
        let phase = self.workspace.agent_hook_overview().remove(host.id());
        let shared_busy = matches!(
            phase,
            Some(AgentHookOverviewPhase::Checking | AgentHookOverviewPhase::Installing)
        );
        let busy = shared_busy
            || self
                .settings_dialog
                .as_ref()
                .and_then(|dialog| dialog.hook_panels.get(host.id()))
                .is_some_and(|panel| panel.pending.is_some());
        if busy {
            return;
        }
        match action {
            Action::Connect => {
                let result = if host.connection() == HostConnectionState::Connecting {
                    let _cancelled = self.workspace.cancel_host_connection(host.id());
                    Ok(())
                } else {
                    self.workspace.connect_host(host.id())
                };
                if let Err(error) = result
                    && let Some(dialog) = &mut self.settings_dialog
                {
                    dialog
                        .hook_panels
                        .entry(host.id().to_owned())
                        .or_default()
                        .error = Some(error.to_string());
                }
            }
            Action::Reload => self.start_agent_hooks(host.id(), AgentHookAction::Status),
            Action::Install => self.start_agent_hooks(host.id(), AgentHookAction::Install),
            Action::Replace => self.start_agent_hooks(host.id(), AgentHookAction::Replace),
        }
        cx.notify();
    }

    pub(super) fn advance_settings_tab(
        &mut self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .settings_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.pane == SettingsPane::Hosts)
            && self.tab_to_agent_hooks(reverse, window, cx)
        {
            return;
        }
        let about_actions = self.about_action_count();
        let agents_controls = self.agents_controls().len();
        if let Some(dialog) = &mut self.settings_dialog {
            advance_settings_focus(dialog, reverse, about_actions, agents_controls);
            cx.notify();
        }
    }

    fn tab_to_agent_hooks(
        &mut self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let enter_hooks = self
            .settings_dialog
            .as_ref()
            .is_some_and(|dialog| should_tab_to_agent_hooks(dialog, reverse));
        enter_hooks && self.focus_agent_hooks(reverse, window, cx)
    }

    pub(super) fn focus_agent_hooks(
        &mut self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let count = self.hook_actions().len();
        if count == 0 {
            return false;
        }
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.sidebar_focus = None;
            if let Some(id) = &dialog.selected_host_id {
                dialog.hook_panels.entry(id.clone()).or_default().focus =
                    if reverse { count - 1 } else { 0 };
            }
        }
        if self
            .settings_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.host_editor.is_some())
        {
            self.host_settings_scroll.scroll_to_bottom();
        }
        window.focus(&self.hooks_focus, cx);
        cx.notify();
        true
    }

    fn edit_agent_hooks(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.hook_actions().len();
        let Some(dialog) = &mut self.settings_dialog else {
            return;
        };
        let Some(id) = dialog.selected_host_id.clone() else {
            return;
        };
        let focus = dialog
            .hook_panels
            .entry(id)
            .or_default()
            .focus
            .min(count.saturating_sub(1));
        match event.keystroke.key.as_str() {
            "escape" => self.close_settings(window, cx),
            "enter" | "space" if !event.is_held => self.run_hook_action(focus, cx),
            "tab" => {
                let reverse = event.keystroke.modifiers.shift;
                if (reverse && focus == 0) || (!reverse && focus + 1 >= count) {
                    leave_agent_hooks(dialog, reverse);
                    if reverse && dialog.host_editor.is_some() {
                        self.host_settings_scroll
                            .set_offset(gpui::point(px(0.0), px(0.0)));
                    }
                    window.focus(&self.settings_focus, cx);
                } else if let Some(id) = &dialog.selected_host_id {
                    dialog.hook_panels.get_mut(id).unwrap().focus =
                        if reverse { focus - 1 } else { focus + 1 };
                }
            }
            _ => {}
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn agent_hooks_section(
        &self,
        id: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let panel = self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.hook_panels.get(id))
            .cloned()
            .unwrap_or_default();
        let Some(host) = self.hook_host().filter(|host| host.id() == id) else {
            return div()
                .pt_6()
                .text_sm()
                .text_color(theme::TEXT_MUTED)
                .child("Save Host before setting up agent hooks.")
                .into_any_element();
        };
        let phase = self.workspace.agent_hook_overview().remove(id);
        let statuses = match &phase {
            Some(AgentHookOverviewPhase::Ready(statuses)) => statuses.as_slice(),
            _ => &[],
        };
        let display_error = match &phase {
            Some(AgentHookOverviewPhase::Failed(message)) => {
                panel.error.as_deref().or(Some(message.as_str()))
            }
            None => panel.error.as_deref(),
            Some(
                AgentHookOverviewPhase::Checking
                | AgentHookOverviewPhase::Installing
                | AgentHookOverviewPhase::Ready(_),
            ) => None,
        };
        let mut section = div()
            .id("agent-hooks-settings")
            .track_focus(&self.hooks_focus)
            .mt_6()
            .pt_5()
            .border_t_1()
            .border_color(theme::LINE)
            .flex()
            .flex_col()
            .gap_3()
            .on_key_down(cx.listener(Self::edit_agent_hooks))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Agent Hooks"),
            )
            .child(note(
                "Edits each agent's user settings on this host.",
                false,
            ));
        let available: Vec<_> = statuses.iter().filter(|status| status.available).collect();
        if !host.accepts_session_actions() {
            section = section.child(note("Connect this host to read agent hook status.", false));
        } else if matches!(phase, Some(AgentHookOverviewPhase::Installing)) {
            section = section.child(note("Installing…", false));
        } else if matches!(phase, None | Some(AgentHookOverviewPhase::Checking))
            && display_error.is_none()
        {
            section = section.child(note("Loading…", false));
        } else if available.is_empty() && display_error.is_none() {
            section = section.child(note("No supported agents found", false));
        }
        for status in available {
            let label = state_label(status);
            section = section.child(
                div()
                    .flex()
                    .justify_between()
                    .text_sm()
                    .child(status.display_name.clone())
                    .child(div().text_color(theme::TEXT_MUTED).child(label)),
            );
        }
        if statuses
            .iter()
            .any(|status| status.agent == "codex" && status.installed)
        {
            section = section.child(note("Codex: open /hooks once to trust new hooks.", false));
        }
        if let Some(error) = display_error {
            section = section.child(note(error, true));
        }
        if statuses_have_foreign_hooks(statuses) {
            section = section.child(note(
                "Replacing overwrites existing kwt hooks managed outside Ghosthub.",
                false,
            ));
        }
        section
            .child(self.hook_buttons(&panel, phase.as_ref(), &host, window, cx))
            .into_any_element()
    }

    fn hook_buttons(
        &self,
        panel: &Panel,
        phase: Option<&AgentHookOverviewPhase>,
        host: &HostItem,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let pending = panel.pending.map(|(_, action)| action);
        let shared_busy = matches!(
            phase,
            Some(AgentHookOverviewPhase::Checking | AgentHookOverviewPhase::Installing)
        );
        let busy = pending.is_some() || shared_busy;
        let installing = pending == Some(AgentHookAction::Install)
            || matches!(phase, Some(AgentHookOverviewPhase::Installing));
        let mut buttons = div().flex().gap_2().justify_end();
        for (index, action) in self.hook_actions().iter().enumerate() {
            let title = match action {
                Action::Connect if host.connection() == HostConnectionState::Connecting => {
                    "Cancel Connection"
                }
                Action::Connect => "Connect",
                Action::Reload => "Reload",
                Action::Install if installing => "Installing…",
                Action::Install => "Install Hooks",
                Action::Replace if pending == Some(AgentHookAction::Replace) => "Replacing…",
                Action::Replace => "Replace Hooks",
            };
            buttons = buttons.child(
                div()
                    .id(("agent-hook-action", index))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .text_sm()
                    .bg(if matches!(action, Action::Install) {
                        theme::ACCENT_FILL
                    } else {
                        theme::SELECTED
                    })
                    .text_color(if matches!(action, Action::Install) {
                        theme::ON_FILL
                    } else {
                        theme::TEXT
                    })
                    .when(
                        self.hooks_focus.is_focused(window) && panel.focus == index,
                        |el| el.border_1().border_color(theme::ACCENT),
                    )
                    .when(busy, |el| el.opacity(0.5))
                    .when(!busy, |el| {
                        el.cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.focus_agent_hooks(false, window, cx);
                                if let Some(dialog) = &mut this.settings_dialog
                                    && let Some(id) = &dialog.selected_host_id
                                {
                                    dialog.hook_panels.entry(id.clone()).or_default().focus = index;
                                }
                                this.run_hook_action(index, cx);
                            }))
                    })
                    .child(title),
            );
        }
        buttons.into_any_element()
    }

    pub(super) fn local_hook_settings(
        &self,
        id: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let name = self
            .workspace
            .snapshot()
            .hosts()
            .iter()
            .find(|host| host.id() == id)
            .map_or_else(|| "Local".to_owned(), |host| host.name().to_owned());
        let content = div().w_full().max_w(px(620.0)).child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        );
        #[cfg(not(windows))]
        let content = content.child(self.local_tmux_settings_section(cx));
        div()
            .id("local-host-settings")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .child(content.child(self.agent_hooks_section(id, window, cx)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(current: bool) -> AgentHookStatus {
        AgentHookStatus {
            agent: "codex".to_owned(),
            display_name: "Codex".to_owned(),
            available: true,
            installed: current,
            current,
            foreign: Vec::new(),
        }
    }

    fn foreign(command: &str, managed_by: Option<&str>) -> workspace::ForeignAgentHook {
        workspace::ForeignAgentHook {
            event: "Stop".to_owned(),
            matcher: None,
            command: command.to_owned(),
            managed_by: managed_by.map(str::to_owned),
        }
    }

    #[test]
    fn another_tools_hooks_offer_replace_instead_of_install() {
        let mut owned = status(false);
        owned.foreign = vec![foreign("/opt/tools/kwt agent-hook run", Some("skillshare"))];
        let mut panel = Panel {
            pending: Some((7, AgentHookAction::Install)),
            focus: 2,
            ..Panel::default()
        };
        assert!(
            !statuses_need_install(std::slice::from_ref(&owned)),
            "Install would skip these hooks again"
        );
        assert!(statuses_have_foreign_hooks(std::slice::from_ref(&owned)));

        // A clean agent next to it still needs Install, so both buttons show.
        let mut clean = status(false);
        clean.agent = "claude".to_owned();
        let mixed = vec![owned, clean];
        assert!(statuses_need_install(&mixed));
        panel.finish(7, Ok(mixed));
        assert_eq!(
            panel.focus, 2,
            "Reload, Install, and Replace are all present"
        );

        // Replacing takes the hooks over; nothing is left to offer.
        let installed = vec![status(true)];
        assert!(!statuses_have_foreign_hooks(&installed));
        panel.pending = Some((8, AgentHookAction::Replace));
        panel.finish(8, Ok(installed));
        assert_eq!(panel.focus, 0, "focus returns to Reload");
    }

    #[test]
    fn rows_name_who_owns_another_tools_hooks() {
        let mut row = status(false);
        row.foreign = vec![foreign("/opt/tools/kwt agent-hook run", Some("skillshare"))];
        assert_eq!(state_label(&row), "Managed by skillshare");

        row.installed = true;
        row.foreign
            .push(foreign("/usr/local/bin/kwt agent-hook run", Some("  ")));
        assert_eq!(
            state_label(&row),
            "Installed · Managed by skillshare and another tool"
        );

        row.foreign = vec![foreign("/usr/local/bin/kwt agent-hook run", None)];
        assert_eq!(state_label(&row), "Installed · Not managed by Ghosthub");

        row.installed = false;
        row.foreign = vec![foreign(
            "/home/dev/.ghosthub/helpers/kwt/0123abcd/kwt agent-hook run",
            None,
        )];
        assert_eq!(state_label(&row), "Previous Ghosthub version");

        assert_eq!(state_label(&status(true)), "Installed");
        assert_eq!(state_label(&status(false)), "Not installed");
    }

    #[test]
    fn completed_setup_updates_the_button_and_old_results_do_not_replace_a_new_request() {
        let mut panel = Panel {
            pending: Some((12, AgentHookAction::Install)),
            focus: 1,
            ..Panel::default()
        };
        panel.finish(11, Ok(vec![status(true)]));
        assert!(panel.pending.is_some());
        assert_eq!(panel.focus, 1);
        panel.finish(12, Ok(vec![status(true)]));
        assert!(panel.pending.is_none());
        assert_eq!(
            panel.focus, 0,
            "focus returns to Reload when Install disappears"
        );
        panel.pending = Some((13, AgentHookAction::Status));
        panel.finish(13, Err("Could not read hooks".to_owned()));
        assert_eq!(panel.error.as_deref(), Some("Could not read hooks"));
    }

    #[test]
    fn agent_hooks_tab_navigation_traverses_forward_agent_and_compression() {
        let mut dialog = SettingsDialog::new(
            &[],
            super::super::AppearanceSettingsDraft {
                theme: super::super::TerminalTheme::ClearDark,
                font_family: "Cascadia Mono".into(),
                font_size: "14".into(),
                background: "#212734".into(),
                foreground: "#e6e6e6".into(),
            },
            super::super::TerminalSettingsDraft {
                cursor_style: super::super::CursorStyle::Bar,
                allow_shell_integration_cursor: false,
                hide_mouse_while_typing: true,
                copy_on_select: false,
                allow_remote_clipboard_write: true,
                confirm_before_quitting: true,
            },
            Vec::new(),
        );
        dialog.pane = SettingsPane::Hosts;
        dialog.sidebar_focus = None;
        dialog.selected_host_id = Some("ssh:@studio.example:".to_owned());
        dialog.host_editor = Some(super::super::SshHostEditor {
            original_id: Some("ssh:@studio.example:".to_owned()),
            draft: workspace::SshHostDraft::default(),
            field: SshField::SocketDirectory,
            error: None,
        });

        // Forward Tab from SocketDirectory visits ForwardAgent, then Compression, before hooks.
        assert!(!should_tab_to_agent_hooks(&dialog, false));
        super::super::advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(
            dialog.host_editor.as_ref().map(|editor| editor.field),
            Some(SshField::ForwardAgent)
        );
        assert!(!should_tab_to_agent_hooks(&dialog, false));
        super::super::advance_settings_focus(&mut dialog, false, 1, 2);
        assert_eq!(
            dialog.host_editor.as_ref().map(|editor| editor.field),
            Some(SshField::Compression)
        );
        assert!(should_tab_to_agent_hooks(&dialog, false));

        // Shift+Tab from Agent Hooks returns to Compression, then ForwardAgent, then SocketDirectory.
        leave_agent_hooks(&mut dialog, true);
        assert_eq!(dialog.sidebar_focus, None);
        assert_eq!(
            dialog.host_editor.as_ref().map(|editor| editor.field),
            Some(SshField::Compression)
        );
        super::super::advance_settings_focus(&mut dialog, true, 1, 2);
        assert_eq!(
            dialog.host_editor.as_ref().map(|editor| editor.field),
            Some(SshField::ForwardAgent)
        );
        super::super::advance_settings_focus(&mut dialog, true, 1, 2);
        assert_eq!(
            dialog.host_editor.as_ref().map(|editor| editor.field),
            Some(SshField::SocketDirectory)
        );
    }
}
