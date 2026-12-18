use super::*;
impl ChatView {
    pub(super) fn send_current_message(self: &Rc<Self>) {
        let text = self.msg_entry.text().to_string();
        if text.trim().is_empty() {
            return;
        }
        let Some(peer_id) = *self.active_peer_id.borrow() else {
            return;
        };

        self.drafts.borrow_mut().remove(&peer_id);
        self.msg_entry.set_text("");

        let local_id = {
            let mut n = self.next_local_id.borrow_mut();
            let id = *n;
            *n -= 1;
            id
        };

        let reply_data = self.reply_to.borrow().clone();
        self.clear_reply();

        let pending = MessageInfo {
            audio: None,
            attachment: None,
            expires_at: None,
            id: local_id,
            sender_id: None,
            sender: "Вы".to_string(),
            text: text.clone(),
            timestamp: now_hhmm(),
            timestamp_secs: now_unix_secs(),
            outgoing: true,
            status: MessageStatus::Sending,
            readers: Vec::new(),
            reply_to_id: reply_data.as_ref().map(|(id, _)| *id),
            reply_preview: reply_data.as_ref().map(|(_, p)| p.clone()),
            sender_avatar_path: None,
            source: None,
            album_id: None,
            forwarded: None,
        };

        self.current_messages_cache.borrow_mut().push(pending);
        self.rerender_current_messages();
        scroll_to_bottom(&self.messages_scroll, None);

        let preview = text.replace('\n', " ");
        self.set_dialog_preview_text(peer_id, &preview);

        let _ = self.cmd_tx.send(TgCommand::SendMessage {
            peer_id,
            local_id,
            text,
            reply_to_id: reply_data.map(|(id, _)| id),
        });
    }

    pub(super) fn set_reply(&self, msg_id: i32, sender: &str, text: &str) {
        let preview = crate::model::message_text::reply_preview(sender, text);
        self.reply_label.set_label(&preview);
        *self.reply_to.borrow_mut() = Some((msg_id, preview));
        self.reply_bar.set_visible(true);
        self.msg_entry.grab_focus();
    }

    pub(super) fn clear_reply(&self) {
        *self.reply_to.borrow_mut() = None;
        self.reply_bar.set_visible(false);
    }

    pub(super) fn enter_selection_mode(&self, initial_id: i32) {
        *self.selection_mode.borrow_mut() = true;
        self.selected_ids.borrow_mut().clear();
        if initial_id > 0 {
            self.selected_ids.borrow_mut().insert(initial_id);
        }

        for (&id, entry) in self.msg_widgets.borrow().iter() {
            entry.check_btn.set_visible(id > 0);
            entry.check_btn.set_active(id == initial_id);
        }

        self.selection_bar.set_visible(true);
        self.input_bar.set_visible(false);
        self.update_selection_label();
    }

    pub(super) fn exit_selection_mode(&self) {
        *self.selection_mode.borrow_mut() = false;
        self.selected_ids.borrow_mut().clear();
        for entry in self.msg_widgets.borrow().values() {
            entry.check_btn.set_visible(false);
            entry.check_btn.set_active(false);
        }
        self.selection_bar.set_visible(false);

        let can_send = self
            .active_peer_id
            .borrow()
            .and_then(|pid| {
                self.dialogs_state
                    .borrow()
                    .iter()
                    .find(|d| d.peer_id == pid)
                    .map(|d| d.can_send)
            })
            .unwrap_or(true);
        self.input_bar.set_visible(can_send);
    }

    pub(super) fn update_selection_label(&self) {
        let count = self.selected_ids.borrow().len();
        self.selection_label.set_label(&format!("Выбрано: {count}"));
    }
}
