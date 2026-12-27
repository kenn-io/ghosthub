use std::collections::BTreeSet;

use gpui::{Context, FontWeight, KeyDownEvent, div, prelude::*, px};
use workspace::{ExeAccountDraft, ExeAccountIdentity, ExeAccountStatus, ExeTagFilter};

use super::{
    RootView, SETTINGS_FIELD_CHARACTER_LIMIT, SettingsPane, UI_MONOSPACE_FONT, dialog_text,
    is_paste_shortcut, theme,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FocusTarget {
    Account { index: usize, field: AccountField },
    AddAccount,
    Save,
    Discover,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AccountField {
    Enabled,
    Remove,
    Name,
    Destination,
    TagFilter,
}

impl AccountField {
    const ALL: [Self; 5] = [
        Self::Enabled,
        Self::Remove,
        Self::Name,
        Self::Destination,
        Self::TagFilter,
    ];
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Editor {
    pub(super) accounts: Vec<ExeAccountDraft>,
    pub(super) focus: Option<FocusTarget>,
    pub(super) selected_all: bool,
    pub(super) dirty: bool,
    pub(super) notice: Option<String>,
    pub(super) error: Option<String>,
}

impl Editor {
    pub(super) fn new(accounts: Vec<ExeAccountDraft>) -> Self {
        Self {
            accounts,
            focus: None,
            selected_all: false,
            dirty: false,
            notice: None,
            error: None,
        }
    }

    pub(super) fn focus_order(&self) -> Vec<FocusTarget> {
        let mut order = Vec::new();
        for index in 0..self.accounts.len() {
            for field in AccountField::ALL {
                order.push(FocusTarget::Account { index, field });
            }
        }
        order.push(FocusTarget::AddAccount);
        order.push(FocusTarget::Save);
        if self.has_discoverable_accounts() {
            order.push(FocusTarget::Discover);
        }
        order
    }

    pub(super) fn focus_edge(&mut self, reverse: bool) {
        let order = self.focus_order();
        self.focus = if reverse {
            order.last().copied()
        } else {
            order.first().copied()
        };
        self.selected_all = false;
    }

    pub(super) fn advance_focus(&mut self, reverse: bool) -> bool {
        let order = self.focus_order();
        if order.is_empty() {
            return true;
        }
        let position = self
            .focus
            .and_then(|current| order.iter().position(|item| *item == current));
        self.selected_all = false;
        match position {
            None => {
                self.focus = if reverse {
                    order.last().copied()
                } else {
                    order.first().copied()
                };
                false
            }
            Some(index) => {
                if reverse {
                    if index == 0 {
                        true
                    } else {
                        self.focus = Some(order[index - 1]);
                        false
                    }
                } else if index + 1 >= order.len() {
                    true
                } else {
                    self.focus = Some(order[index + 1]);
                    false
                }
            }
        }
    }

    pub(super) fn add_account(&mut self) {
        let existing: BTreeSet<&str> = self
            .accounts
            .iter()
            .map(|account| account.config_key.as_str())
            .collect();
        let mut key = "exe-dev".to_owned();
        let mut suffix = 2_usize;
        while existing.contains(key.as_str()) {
            key = format!("exe-dev-{suffix}");
            suffix += 1;
        }
        let is_first = self.accounts.is_empty();
        let index = self.accounts.len();
        self.accounts.push(ExeAccountDraft {
            config_key: key,
            name: if is_first {
                "Personal".to_owned()
            } else {
                format!("Account {}", index + 1)
            },
            ssh_destination: if is_first {
                "exe.dev".to_owned()
            } else {
                String::new()
            },
            tag_filter: String::new(),
            enabled: true,
        });
        self.focus = Some(FocusTarget::Account {
            index,
            field: AccountField::Name,
        });
        self.selected_all = true;
        self.dirty = true;
        self.notice = None;
        self.error = None;
    }

    pub(super) fn remove_account(&mut self, index: usize) {
        if index < self.accounts.len() {
            self.accounts.remove(index);
            self.dirty = true;
            self.notice = None;
            self.error = None;
            if self.accounts.is_empty() {
                self.focus = Some(FocusTarget::AddAccount);
            } else {
                self.focus = Some(FocusTarget::Account {
                    index: index.min(self.accounts.len() - 1),
                    field: AccountField::Name,
                });
            }
        }
    }

    pub(super) fn duplicate_enabled_destinations(&self) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut duplicates = BTreeSet::new();
        for account in &self.accounts {
            if !account.enabled {
                continue;
            }
            let destination = account.ssh_destination.trim();
            if destination.is_empty() {
                continue;
            }
            if !seen.insert(destination.to_owned()) {
                duplicates.insert(destination.to_owned());
            }
        }
        duplicates
    }

    pub(super) fn has_discoverable_accounts(&self) -> bool {
        let enabled: Vec<&ExeAccountDraft> = self
            .accounts
            .iter()
            .filter(|account| account.enabled)
            .collect();
        if enabled.is_empty() {
            return false;
        }
        let duplicates = self.duplicate_enabled_destinations();
        enabled.iter().all(|account| {
            let name = account.name.trim();
            let destination = account.ssh_destination.trim();
            !name.is_empty()
                && !destination.is_empty()
                && !destination.chars().any(char::is_whitespace)
                && !duplicates.contains(destination)
        })
    }

    fn focused_text_mut(&mut self) -> Option<&mut String> {
        let FocusTarget::Account { index, field } = self.focus? else {
            return None;
        };
        let account = self.accounts.get_mut(index)?;
        match field {
            AccountField::Name => Some(&mut account.name),
            AccountField::Destination => Some(&mut account.ssh_destination),
            AccountField::TagFilter => Some(&mut account.tag_filter),
            AccountField::Enabled | AccountField::Remove => None,
        }
    }
}

pub(super) fn loaded_summary(
    total_vms: usize,
    running_vms: usize,
    discovered: &ExeAccountIdentity,
    draft: &ExeAccountIdentity,
) -> String {
    if discovered != draft {
        let dest_changed = discovered.ssh_destination() != draft.ssh_destination();
        let tags_changed = ExeTagFilter::canonical_key(discovered.tag_filter())
            != ExeTagFilter::canonical_key(draft.tag_filter());
        let subject = match (dest_changed, tags_changed) {
            (true, true) => "Destination and tags",
            (true, false) => "Destination",
            (false, true) => "Tags",
            (false, false) => "Settings",
        };
        return format!("{subject} changed. Select Connect and Discover VMs to apply.");
    }
    let tags = ExeTagFilter::tags(discovered.tag_filter());
    let noun = if total_vms == 1 { "VM" } else { "VMs" };
    if tags.is_empty() {
        format!("{running_vms} running of {total_vms} {noun}")
    } else {
        format!(
            "{running_vms} running of {total_vms} {noun} tagged {}",
            tags.join(" or ")
        )
    }
}

fn account_status_line(
    account: &ExeAccountDraft,
    enabled_count: usize,
    duplicates: &BTreeSet<String>,
    live_status: Option<&ExeAccountStatus>,
) -> (String, bool) {
    if !account.enabled {
        return ("Disabled".to_owned(), false);
    }
    if account.name.trim().is_empty() {
        return ("Enter an account name.".to_owned(), true);
    }
    let destination = account.ssh_destination.trim();
    if destination.is_empty() {
        return (
            if enabled_count > 1 {
                "Enter a distinct OpenSSH Host alias for this account."
            } else {
                "Enter an SSH destination."
            }
            .to_owned(),
            true,
        );
    }
    if destination.chars().any(char::is_whitespace) {
        return ("SSH destination cannot contain spaces.".to_owned(), true);
    }
    if duplicates.contains(destination) {
        return (
            "This destination is used by another enabled account. Configure a distinct OpenSSH Host alias."
                .to_owned(),
            true,
        );
    }
    match live_status {
        Some(ExeAccountStatus::Loading) => ("Discovering VMs…".to_owned(), false),
        Some(ExeAccountStatus::Loaded {
            total_vms,
            running_vms,
            identity,
        }) => {
            let draft_identity =
                ExeAccountIdentity::new(&account.ssh_destination, &account.tag_filter);
            (
                loaded_summary(*total_vms, *running_vms, identity, &draft_identity),
                false,
            )
        }
        Some(ExeAccountStatus::Failed(message)) => (message.clone(), true),
        None | Some(ExeAccountStatus::Idle) => ("Not connected yet".to_owned(), false),
    }
}

impl RootView {
    fn save_integrations(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(drafts) = self
            .settings_dialog
            .as_ref()
            .map(|dialog| dialog.integrations_editor.accounts.clone())
        else {
            return false;
        };
        match self.workspace.save_exe_accounts(&drafts) {
            Ok(saved) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.integrations_editor.accounts = saved;
                    dialog.integrations_editor.dirty = false;
                    dialog.integrations_editor.error = None;
                    dialog.integrations_editor.notice = Some("Saved.".to_owned());
                }
                cx.notify();
                true
            }
            Err(error) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.integrations_editor.error = Some(error.to_string());
                    dialog.integrations_editor.notice = None;
                }
                cx.notify();
                false
            }
        }
    }

    fn connect_and_discover_exe_accounts(&mut self, cx: &mut Context<Self>) {
        if !self.save_integrations(cx) {
            return;
        }
        match self.workspace.discover_exe_accounts() {
            Ok(()) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.integrations_editor.notice = None;
                    dialog.integrations_editor.error = None;
                }
            }
            Err(error) => {
                if let Some(dialog) = &mut self.settings_dialog {
                    dialog.integrations_editor.error = Some(error.to_string());
                }
            }
        }
        cx.notify();
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn edit_integrations_setting(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.to_ascii_lowercase();
        let paste = is_paste_shortcut(&event.keystroke)
            .then(|| cx.read_from_clipboard().and_then(|item| item.text()))
            .flatten();
        let focus = self
            .settings_dialog
            .as_ref()
            .and_then(|dialog| dialog.integrations_editor.focus);

        match focus {
            Some(FocusTarget::AddAccount) => {
                if matches!(key.as_str(), "enter" | "space") && !event.is_held {
                    if let Some(dialog) = &mut self.settings_dialog {
                        dialog.integrations_editor.add_account();
                    }
                    cx.notify();
                }
                cx.stop_propagation();
                return;
            }
            Some(FocusTarget::Save) => {
                if matches!(key.as_str(), "enter" | "space") && !event.is_held {
                    self.save_integrations(cx);
                }
                cx.stop_propagation();
                return;
            }
            Some(FocusTarget::Discover) => {
                if matches!(key.as_str(), "enter" | "space") && !event.is_held {
                    self.connect_and_discover_exe_accounts(cx);
                }
                cx.stop_propagation();
                return;
            }
            Some(FocusTarget::Account {
                index,
                field: AccountField::Enabled,
            }) => {
                if matches!(key.as_str(), "enter" | "space") && !event.is_held {
                    if let Some(dialog) = &mut self.settings_dialog
                        && let Some(account) = dialog.integrations_editor.accounts.get_mut(index)
                    {
                        account.enabled = !account.enabled;
                        dialog.integrations_editor.dirty = true;
                        dialog.integrations_editor.notice = None;
                        dialog.integrations_editor.error = None;
                    }
                    cx.notify();
                }
                cx.stop_propagation();
                return;
            }
            Some(FocusTarget::Account {
                index,
                field: AccountField::Remove,
            }) => {
                if matches!(key.as_str(), "enter" | "space") && !event.is_held {
                    if let Some(dialog) = &mut self.settings_dialog {
                        dialog.integrations_editor.remove_account(index);
                    }
                    cx.notify();
                }
                cx.stop_propagation();
                return;
            }
            Some(FocusTarget::Account { .. }) => {}
            None => {
                cx.stop_propagation();
                return;
            }
        }

        if key == "enter" && !event.is_held {
            self.save_integrations(cx);
            cx.stop_propagation();
            return;
        }
        let Some(dialog) = &mut self.settings_dialog else {
            cx.stop_propagation();
            return;
        };
        let editor = &mut dialog.integrations_editor;
        if key == "a" && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform) {
            editor.selected_all = true;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let selected_all = editor.selected_all;
        let mut changed = false;
        if let Some(target) = editor.focused_text_mut() {
            if is_paste_shortcut(&event.keystroke) {
                if !event.is_held
                    && let Some(text) = paste
                {
                    if selected_all {
                        target.clear();
                    }
                    for character in text.chars().filter(|c| !c.is_control()) {
                        if target.chars().count() >= SETTINGS_FIELD_CHARACTER_LIMIT {
                            break;
                        }
                        target.push(character);
                    }
                    changed = true;
                }
            } else if key == "backspace" || (key == "delete" && selected_all) {
                if selected_all {
                    target.clear();
                } else {
                    target.pop();
                }
                changed = true;
            } else if let Some(text) = dialog_text(&event.keystroke) {
                if selected_all {
                    target.clear();
                }
                for character in text.chars().filter(|c| !c.is_control()) {
                    if target.chars().count() >= SETTINGS_FIELD_CHARACTER_LIMIT {
                        break;
                    }
                    target.push(character);
                }
                changed = true;
            }
        }
        if changed {
            editor.selected_all = false;
            editor.dirty = true;
            editor.notice = None;
            editor.error = None;
        }
        cx.notify();
        cx.stop_propagation();
    }

    #[allow(clippy::too_many_lines)] // Declarative GPUI exe.dev accounts editor layout.
    pub(super) fn settings_integrations_editor(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let dialog = self.settings_dialog.as_ref().expect("settings open");
        let editor = &dialog.integrations_editor;
        let detail_focused =
            dialog.pane == SettingsPane::Integrations && dialog.sidebar_focus.is_none();
        let active_focus = detail_focused.then_some(editor.focus).flatten();
        let statuses = self.workspace.exe_account_statuses();
        let duplicates = editor.duplicate_enabled_destinations();
        let enabled_count = editor.accounts.iter().filter(|a| a.enabled).count();
        let can_discover = editor.has_discoverable_accounts();

        let mut cards = div().flex().flex_col().gap_3();
        cards = cards.child(
            div()
                .text_xs()
                .text_color(theme::TEXT_MUTED)
                .child("Show running exe.dev VMs in Ghosthub and connect to them over SSH."),
        );

        for (index, account) in editor.accounts.iter().enumerate() {
            let (status_text, status_error) = account_status_line(
                account,
                enabled_count,
                &duplicates,
                statuses.get(&account.config_key),
            );
            let name_focused = active_focus
                == Some(FocusTarget::Account {
                    index,
                    field: AccountField::Name,
                });
            let dest_focused = active_focus
                == Some(FocusTarget::Account {
                    index,
                    field: AccountField::Destination,
                });
            let tags_focused = active_focus
                == Some(FocusTarget::Account {
                    index,
                    field: AccountField::TagFilter,
                });
            let enabled_focused = active_focus
                == Some(FocusTarget::Account {
                    index,
                    field: AccountField::Enabled,
                });
            let remove_focused = active_focus
                == Some(FocusTarget::Account {
                    index,
                    field: AccountField::Remove,
                });

            let card = div()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .rounded_md()
                .border_1()
                .border_color(theme::LINE)
                .bg(theme::PANEL)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::TEXT)
                                .child("Account details"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .id(("exe-account-enabled", index))
                                        .px_2()
                                        .py_1()
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(if enabled_focused {
                                            theme::ACCENT
                                        } else {
                                            theme::OUTLINE
                                        })
                                        .bg(if account.enabled {
                                            theme::ACCENT_SOFT
                                        } else {
                                            theme::CONTROL
                                        })
                                        .text_xs()
                                        .text_color(theme::TEXT)
                                        .cursor_pointer()
                                        .child(if account.enabled {
                                            "Enabled"
                                        } else {
                                            "Disabled"
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if let Some(dialog) = &mut this.settings_dialog {
                                                dialog.sidebar_focus = None;
                                                dialog.integrations_editor.focus =
                                                    Some(FocusTarget::Account {
                                                        index,
                                                        field: AccountField::Enabled,
                                                    });
                                                if let Some(item) = dialog
                                                    .integrations_editor
                                                    .accounts
                                                    .get_mut(index)
                                                {
                                                    item.enabled = !item.enabled;
                                                    dialog.integrations_editor.dirty = true;
                                                    dialog.integrations_editor.notice = None;
                                                    dialog.integrations_editor.error = None;
                                                }
                                            }
                                            window.focus(&this.settings_focus, cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .id(("exe-account-remove", index))
                                        .px_2()
                                        .py_1()
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(if remove_focused {
                                            theme::DANGER
                                        } else {
                                            theme::OUTLINE
                                        })
                                        .text_xs()
                                        .text_color(theme::DANGER)
                                        .cursor_pointer()
                                        .hover(|style| style.bg(theme::DANGER_SOFT))
                                        .child("Remove")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if let Some(dialog) = &mut this.settings_dialog {
                                                dialog.sidebar_focus = None;
                                                dialog.integrations_editor.remove_account(index);
                                            }
                                            window.focus(&this.settings_focus, cx);
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .child(text_field(
                            ("exe-account-name", index),
                            "Account name",
                            "Personal",
                            &account.name,
                            false,
                            name_focused,
                            name_focused && editor.selected_all,
                            cx.listener(move |this, _, window, cx| {
                                if let Some(dialog) = &mut this.settings_dialog {
                                    dialog.sidebar_focus = None;
                                    dialog.integrations_editor.focus = Some(FocusTarget::Account {
                                        index,
                                        field: AccountField::Name,
                                    });
                                    dialog.integrations_editor.selected_all = false;
                                }
                                window.focus(&this.settings_focus, cx);
                                cx.notify();
                            }),
                        ))
                        .child(text_field(
                            ("exe-account-dest", index),
                            "SSH destination",
                            "exe.dev",
                            &account.ssh_destination,
                            true,
                            dest_focused,
                            dest_focused && editor.selected_all,
                            cx.listener(move |this, _, window, cx| {
                                if let Some(dialog) = &mut this.settings_dialog {
                                    dialog.sidebar_focus = None;
                                    dialog.integrations_editor.focus = Some(FocusTarget::Account {
                                        index,
                                        field: AccountField::Destination,
                                    });
                                    dialog.integrations_editor.selected_all = false;
                                }
                                window.focus(&this.settings_focus, cx);
                                cx.notify();
                            }),
                        )),
                )
                .child(text_field(
                    ("exe-account-tags", index),
                    "Tags",
                    "All VMs",
                    &account.tag_filter,
                    true,
                    tags_focused,
                    tags_focused && editor.selected_all,
                    cx.listener(move |this, _, window, cx| {
                        if let Some(dialog) = &mut this.settings_dialog {
                            dialog.sidebar_focus = None;
                            dialog.integrations_editor.focus = Some(FocusTarget::Account {
                                index,
                                field: AccountField::TagFilter,
                            });
                            dialog.integrations_editor.selected_all = false;
                        }
                        window.focus(&this.settings_focus, cx);
                        cx.notify();
                    }),
                ))
                .child(div().text_xs().text_color(theme::TEXT_MUTED).child(
                    "Comma- or space-separated tags, such as dev, prod. Blank discovers every VM.",
                ))
                .child(
                    div()
                        .text_xs()
                        .font_weight(if status_error {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if status_error {
                            theme::DANGER
                        } else {
                            theme::TEXT_SECONDARY
                        })
                        .child(status_text),
                );
            cards = cards.child(card);
        }

        let add_label = if editor.accounts.is_empty() {
            "Add Account"
        } else {
            "Add Another Account"
        };
        let mut discover_btn = div()
            .id("exe-discover-vms")
            .px_3()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(if active_focus == Some(FocusTarget::Discover) {
                theme::ACCENT
            } else {
                theme::ACCENT_FILL
            })
            .bg(theme::ACCENT_FILL)
            .text_sm()
            .text_color(theme::ON_FILL)
            .child("Connect and Discover VMs");
        if can_discover {
            discover_btn = discover_btn
                .cursor_pointer()
                .hover(|style| style.bg(theme::ACCENT_FILL_HOVER))
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(dialog) = &mut this.settings_dialog {
                        dialog.sidebar_focus = None;
                        dialog.integrations_editor.focus = Some(FocusTarget::Discover);
                    }
                    window.focus(&this.settings_focus, cx);
                    this.connect_and_discover_exe_accounts(cx);
                }));
        } else {
            discover_btn = discover_btn.opacity(0.45);
        }

        let actions = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("exe-add-account")
                            .px_3()
                            .py_1()
                            .rounded_sm()
                            .border_1()
                            .border_color(if active_focus == Some(FocusTarget::AddAccount) {
                                theme::ACCENT
                            } else {
                                theme::OUTLINE
                            })
                            .text_sm()
                            .text_color(theme::TEXT)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::HOVER))
                            .child(add_label)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(dialog) = &mut this.settings_dialog {
                                    dialog.sidebar_focus = None;
                                    dialog.integrations_editor.add_account();
                                }
                                window.focus(&this.settings_focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("exe-save-accounts")
                            .px_3()
                            .py_1()
                            .rounded_sm()
                            .border_1()
                            .border_color(if active_focus == Some(FocusTarget::Save) {
                                theme::ACCENT
                            } else {
                                theme::OUTLINE
                            })
                            .text_sm()
                            .text_color(theme::TEXT)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::HOVER))
                            .child("Save")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(dialog) = &mut this.settings_dialog {
                                    dialog.sidebar_focus = None;
                                    dialog.integrations_editor.focus = Some(FocusTarget::Save);
                                }
                                window.focus(&this.settings_focus, cx);
                                this.save_integrations(cx);
                            })),
                    ),
            )
            .child(discover_btn);

        cards = cards.child(actions);

        if let Some(error) = &editor.error {
            cards = cards.child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        } else if let Some(notice) = &editor.notice {
            cards = cards.child(
                div()
                    .text_xs()
                    .text_color(theme::SUCCESS)
                    .child(notice.clone()),
            );
        }

        let form = div()
            .w_full()
            .max_w(px(900.0))
            .flex()
            .flex_col()
            .gap_6()
            .child(Self::terminal_settings_section(
                "exe.dev",
                cards.into_any_element(),
            ));

        div()
            .id("settings-integrations-editor")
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

#[allow(clippy::too_many_arguments)]
fn text_field(
    id: (&'static str, usize),
    label: &'static str,
    placeholder: &'static str,
    value: &str,
    monospace: bool,
    focused: bool,
    selected: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::Div {
    let display = if value.is_empty() {
        if focused {
            "▏".to_owned()
        } else {
            placeholder.to_owned()
        }
    } else if focused && !selected {
        format!("{value}▏")
    } else {
        value.to_owned()
    };
    let mut input = div()
        .id(id)
        .w_full()
        .px_3()
        .py_2()
        .rounded_sm()
        .border_1()
        .border_color(if focused {
            theme::ACCENT
        } else {
            theme::OUTLINE
        })
        .bg(theme::FIELD)
        .text_sm()
        .cursor_text()
        .text_color(if value.is_empty() && !focused {
            theme::TEXT_MUTED
        } else {
            theme::TEXT
        })
        .on_click(on_click);
    if monospace {
        input = input.font_family(UI_MONOSPACE_FONT);
    }
    let content = div()
        .when(focused && selected && !value.is_empty(), |el| {
            el.bg(theme::ACCENT_SOFT)
        })
        .child(display);
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::TEXT_SECONDARY)
                .child(label),
        )
        .child(input.child(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loaded_summary_detects_destination_and_tag_edits_but_ignores_tag_order_and_case() {
        let discovered = ExeAccountIdentity::new("exe.dev", "dev, prod");
        let reordered = ExeAccountIdentity::new("exe.dev", "PROD dev");
        assert_eq!(
            loaded_summary(3, 2, &discovered, &reordered),
            "2 running of 3 VMs tagged dev or prod"
        );

        let dest_changed = ExeAccountIdentity::new("exe-work", "dev, prod");
        assert_eq!(
            loaded_summary(3, 2, &discovered, &dest_changed),
            "Destination changed. Select Connect and Discover VMs to apply."
        );

        let tags_changed = ExeAccountIdentity::new("exe.dev", "staging");
        assert_eq!(
            loaded_summary(3, 2, &discovered, &tags_changed),
            "Tags changed. Select Connect and Discover VMs to apply."
        );

        let both_changed = ExeAccountIdentity::new("exe-work", "staging");
        assert_eq!(
            loaded_summary(3, 2, &discovered, &both_changed),
            "Destination and tags changed. Select Connect and Discover VMs to apply."
        );
    }

    #[test]
    fn adding_accounts_allocates_unique_keys_and_flags_duplicate_enabled_destinations() {
        let mut editor = Editor::new(Vec::new());
        assert!(!editor.has_discoverable_accounts());

        editor.add_account();
        assert_eq!(editor.accounts[0].config_key, "exe-dev");
        assert_eq!(editor.accounts[0].name, "Personal");
        assert_eq!(editor.accounts[0].ssh_destination, "exe.dev");
        assert!(editor.has_discoverable_accounts());

        editor.add_account();
        assert_eq!(editor.accounts[1].config_key, "exe-dev-2");
        assert!(editor.accounts[1].ssh_destination.is_empty());
        assert!(!editor.has_discoverable_accounts());

        editor.accounts[1].ssh_destination = "exe.dev".to_owned();
        assert!(editor.duplicate_enabled_destinations().contains("exe.dev"));
        assert!(!editor.has_discoverable_accounts());

        editor.accounts[1].ssh_destination = "exe-work".to_owned();
        assert!(editor.duplicate_enabled_destinations().is_empty());
        assert!(editor.has_discoverable_accounts());
    }
}
