use crate::panes::terminal_pane::{BRACKETED_PASTE_BEGIN, BRACKETED_PASTE_END};
use crate::panes::PaneId;
use crate::plugins::{PluginInstruction, PromptCaller};
use crate::route::NotificationEnd;
use crate::screen::Screen;
use crate::ClientId;
use tessera_utils::data::{BareKey, KeyWithModifier, PopupCorner};
use tessera_utils::errors::prelude::*;
use tessera_utils::prompt::{PromptPlacement, PromptRequest, PromptResult, PromptValue};
use tessera_utils::shared::clean_string_from_control_and_linebreak;

#[derive(Clone, Copy)]
enum RenameTarget {
    Pane(PaneId),
    Tab(usize),
}

pub(super) struct PendingRename {
    request_id: u64,
    target: RenameTarget,
    initial_title: String,
    popup_id: Option<u32>,
    pasting: bool,
    completion: Option<NotificationEnd>,
}

impl Screen {
    pub(super) fn open_tab_rename_dialogue(
        &mut self,
        tab_id: Option<usize>,
        client_id: ClientId,
        completion: Option<NotificationEnd>,
    ) {
        if let Some(tab_id) = tab_id.or_else(|| self.active_tab_ids.get(&client_id).copied()) {
            self.open_rename_dialogue(RenameTarget::Tab(tab_id), client_id, completion);
        }
    }

    pub(super) fn open_pane_rename_dialogue(
        &mut self,
        pane_id: Option<PaneId>,
        client_id: ClientId,
        completion: Option<NotificationEnd>,
    ) {
        if let Some(pane_id) = pane_id.or_else(|| self.get_active_pane_id(&client_id)) {
            self.open_rename_dialogue(RenameTarget::Pane(pane_id), client_id, completion);
        }
    }

    fn open_rename_dialogue(
        &mut self,
        target: RenameTarget,
        client_id: ClientId,
        completion: Option<NotificationEnd>,
    ) {
        if self.rename_prompts.contains_key(&client_id)
            || !self.active_tab_ids.contains_key(&client_id)
        {
            return;
        }
        let (kind, initial_title) = match target {
            RenameTarget::Tab(tab_id) => {
                ("tab", self.tabs.get(&tab_id).map(|tab| tab.name.clone()))
            },
            RenameTarget::Pane(pane_id) => ("pane", self.pane_title(pane_id)),
        };
        let Some(initial_title) = initial_title else {
            return;
        };
        if let RenameTarget::Pane(pane_id) = target {
            if self.get_active_pane_id(&client_id) != Some(pane_id) {
                self.focus_pane_with_id(pane_id, true, false, client_id)
                    .non_fatal();
            }
        }
        self.next_rename_prompt_id += 1;
        let request_id = self.next_rename_prompt_id;
        let request = PromptRequest::rename_item(kind, &initial_title)
            .placement(PromptPlacement::Corner(PopupCorner::BottomRight));
        let result = self
            .bus
            .senders
            .send_to_plugin(PluginInstruction::PromptRequest {
                caller: PromptCaller::rename_dialogue(client_id, request_id),
                owner_client_id: client_id,
                caller_pane_id: None,
                request,
            });
        if result.is_ok() {
            self.rename_prompts.insert(
                client_id,
                PendingRename {
                    request_id,
                    target,
                    initial_title,
                    popup_id: None,
                    pasting: false,
                    completion,
                },
            );
        }
    }

    pub(super) fn has_current_rename_prompt(&self, caller: PromptCaller) -> bool {
        self.rename_prompts
            .get(&caller.client_id)
            .is_some_and(|pending| pending.request_id == caller.request_id)
    }

    pub(super) fn withdraw_rename_prompt(&mut self, client_id: ClientId) {
        if let Some(pending) = self.rename_prompts.remove(&client_id) {
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::WithdrawPrompt(
                    PromptCaller::rename_dialogue(client_id, pending.request_id),
                ));
        }
    }

    pub(super) fn rename_dialogue_attached(&mut self, caller: PromptCaller, plugin_id: u32) {
        if !self.has_current_rename_prompt(caller) {
            return;
        }
        if self
            .get_active_tab(caller.client_id)
            .ok()
            .and_then(|tab| tab.popup_plugin_id(caller.client_id))
            != Some(plugin_id)
        {
            self.withdraw_rename_prompt(caller.client_id);
            return;
        }
        let completion = self
            .rename_prompts
            .get_mut(&caller.client_id)
            .and_then(|pending| {
                pending.popup_id = Some(plugin_id);
                pending.completion.take()
            });
        if completion.is_some() {
            // Allow the next input through only after the server records the modal capture.
            self.report_popup_state_with_completion(caller.client_id, completion);
        }
    }

    fn focused_rename_prompt(&mut self, client_id: ClientId) -> Option<&mut PendingRename> {
        let popup_id = self
            .get_active_tab(client_id)
            .ok()?
            .popup_plugin_id(client_id)?;
        self.rename_prompts
            .get_mut(&client_id)
            .filter(|pending| pending.popup_id == Some(popup_id))
    }

    pub(super) fn cancel_rename_dialogue_on_key(
        &mut self,
        client_id: ClientId,
        key: &KeyWithModifier,
        completion: &mut Option<NotificationEnd>,
    ) -> Result<bool> {
        if !(key.is_key_without_modifier(BareKey::Esc)
            || key.is_key_with_ctrl_modifier(BareKey::Char('c')))
        {
            return Ok(false);
        }
        let Some(pending) = self.focused_rename_prompt(client_id) else {
            return Ok(false);
        };
        let request_id = pending.request_id;
        pending.completion = completion.take();
        self.rename_dialogue_answer(client_id, request_id, PromptResult::Cancelled)?;
        Ok(true)
    }

    pub(super) fn hold_rename_confirmation(
        &mut self,
        client_id: ClientId,
        key: &KeyWithModifier,
        completion: Option<NotificationEnd>,
    ) {
        if key.is_key_without_modifier(BareKey::Enter) {
            if let Some(pending) = self.focused_rename_prompt(client_id) {
                pending.completion = completion;
            }
        }
    }

    pub(super) fn capture_rename_dialogue_paste(
        &mut self,
        client_id: ClientId,
        bytes: &[u8],
    ) -> bool {
        let Some(pending) = self.focused_rename_prompt(client_id) else {
            return false;
        };
        if bytes == BRACKETED_PASTE_BEGIN {
            pending.pasting = true;
        } else if !pending.pasting {
            return false;
        } else if bytes == BRACKETED_PASTE_END {
            pending.pasting = false;
        }
        if let Ok(tab) = self.get_active_tab_mut(client_id) {
            tab.send_key_to_popup(client_id, None, bytes.to_vec(), false);
        }
        true
    }

    pub(super) fn rename_dialogue_answer(
        &mut self,
        client_id: ClientId,
        request_id: u64,
        result: PromptResult,
    ) -> Result<()> {
        let std::collections::hash_map::Entry::Occupied(entry) =
            self.rename_prompts.entry(client_id)
        else {
            return Ok(());
        };
        if entry.get().request_id != request_id {
            return Ok(());
        }
        let PendingRename {
            target,
            initial_title,
            popup_id,
            completion,
            ..
        } = entry.remove();
        let changed = match result {
            PromptResult::Answered(PromptValue::Text(name)) => {
                let name = clean_string_from_control_and_linebreak(&name);
                name != initial_title && self.apply_rename(target, name)
            },
            _ => false,
        };
        let closed = popup_id.is_some_and(|plugin_id| {
            if !self.close_popup_with_plugin_id(plugin_id) {
                return false;
            }
            let _ = self
                .bus
                .senders
                .send_to_plugin(PluginInstruction::Unload(plugin_id));
            true
        });
        if popup_id.is_some() && completion.is_some() {
            // Route the next key only after the server sees the remaining popup stack.
            self.report_popup_state_with_completion(client_id, completion);
        }
        if changed {
            self.log_and_report_session_state()?;
        }
        if changed || closed {
            self.render(None)?;
        }
        Ok(())
    }

    fn apply_rename(&mut self, target: RenameTarget, name: String) -> bool {
        match target {
            RenameTarget::Pane(id) => {
                let Some(pane) = self
                    .tabs
                    .values_mut()
                    .find_map(|tab| tab.get_pane_with_id_mut(id))
                else {
                    return false;
                };
                if pane.custom_title().as_deref() == Some(name.as_str())
                    && !pane.title_follows_layout()
                {
                    return false;
                }
                pane.store_pane_name();
                pane.rename(name.into_bytes());
            },
            RenameTarget::Tab(id) => {
                let Some(tab) = self.tabs.get_mut(&id) else {
                    return false;
                };
                if tab.name == name {
                    return false;
                }
                tab.prev_name = std::mem::replace(&mut tab.name, name);
            },
        }
        true
    }
}
