use super::*;
use crate::model::MessagePage;
impl ChatView {
    pub(super) fn load_offline(
        self: &Rc<Self>,
        history: crate::services::tg::History,
        peer_id: ChatId,
        target: Option<i32>,
    ) {
        let cancel = gio::Cancellable::new();
        if let Some(previous) = self.offline_request.replace(Some(cancel.clone())) {
            previous.cancel();
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let request = cancel.clone();
            let Ok(messages) = gio::spawn_blocking(move || {
                if request.is_cancelled() {
                    return Vec::new();
                }
                history.messages(peer_id)
            })
            .await
            else {
                return;
            };
            let Some(view) = weak.upgrade() else { return };
            if cancel.is_cancelled() || view.offline_history.borrow().is_none() {
                return;
            }
            if target.is_some_and(|id| !messages.iter().any(|m| m.id == id)) {
                view.toast_overlay
                    .add_toast(adw::Toast::new("Оригинал недоступен без подключения"));
                return;
            }
            let group = view
                .dialogs_state
                .borrow()
                .iter()
                .any(|d| d.peer_id == peer_id && d.is_group);
            view.set_messages(MessagePage {
                target,
                peer_id,
                is_group: group,
                can_send: false,
                messages,
                has_more: false,
                unread_after_id: None,
            });
        });
    }

    pub(super) fn load_at(self: &Rc<Self>, peer_id: ChatId, target: Option<i32>) {
        if let Some(id) = target {
            if *self.active_peer_id.borrow() == Some(peer_id)
                && self.msg_widgets.borrow().contains_key(&id)
            {
                self.jump_to_message(id);
                return;
            }
            if let Some(history) = self.offline_history.borrow().as_ref() {
                self.load_offline(history.clone(), peer_id, Some(id));
                return;
            }
        }
        let _ = self.cmd_tx.send(TgCommand::LoadMessages {
            peer_id,
            target,
            force: target.is_none(),
            unread_count: 0,
            read_inbox_max_id: 0,
            start_from_unread: false,
        });
    }

    pub(crate) fn set_messages(self: &Rc<Self>, page: MessagePage) {
        let MessagePage {
            target,
            peer_id,
            is_group,
            can_send,
            messages,
            has_more,
            unread_after_id,
        } = page;
        if target.is_some() && *self.active_peer_id.borrow() != Some(peer_id) {
            self.opening_source.set(true);
            self.open_chat_by_id(peer_id, Some("Исходный чат"));
            self.opening_source.set(false);
        }
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        self.latest
            .set_visible(target.is_some() && self.offline_history.borrow().is_none());
        self.input_bar
            .set_visible(can_send && !*self.selection_mode.borrow());
        *self.is_loading_older.borrow_mut() = true;
        self.older_spinner.set_visible(false);
        *self.current_is_group.borrow_mut() = is_group;
        *self.current_unread_after_id.borrow_mut() = unread_after_id;

        *self.oldest_msg_id.borrow_mut() = messages.first().map(|m| m.id);
        *self.has_more_older.borrow_mut() = has_more;

        let unread_divider = self.populate_messages_list(&messages, is_group, unread_after_id);
        if let Some(last_msg) = messages
            .last()
            .filter(|_| target.is_none() && self.offline_history.borrow().is_none())
            && let Some(d) = self
                .dialogs_state
                .borrow_mut()
                .iter_mut()
                .find(|d| d.peer_id == peer_id)
        {
            d.read_inbox_max_id = last_msg.id;
            d.unread_count = 0;
        }
        self.current_messages_cache.replace(messages);
        self.recompute_receipts();
        self.refresh_group_readers(peer_id);
        self.rebuild_folder_bars();

        self.content_stack.set_visible_child_name("messages");
        if let Some(id) = target {
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(Duration::from_millis(60), move || {
                if let Some(view) = weak.upgrade()
                    && *view.active_peer_id.borrow() == Some(peer_id)
                {
                    view.jump_to_message(id);
                    *view.is_loading_older.borrow_mut() = false;
                }
            });
        } else if let Some(divider) = unread_divider {
            scroll_to_widget(
                &self.messages_scroll,
                &self.messages_container,
                &divider,
                Rc::clone(&self.is_loading_older),
            );
        } else {
            scroll_to_bottom(
                &self.messages_scroll,
                Some(Rc::clone(&self.is_loading_older)),
            );
        }
    }

    pub fn prepend_older_messages(
        self: &Rc<Self>,
        peer_id: ChatId,
        _is_group: bool,
        messages: Vec<MessageInfo>,
        has_more: bool,
    ) {
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        self.older_spinner.set_visible(false);
        *self.has_more_older.borrow_mut() = has_more;

        if messages.is_empty() {
            *self.is_loading_older.borrow_mut() = false;
            return;
        }

        if let Some(first) = messages.first() {
            *self.oldest_msg_id.borrow_mut() = Some(first.id);
        }

        {
            let mut cache = self.current_messages_cache.borrow_mut();
            let min_id = cache.first().map(|m| m.id).unwrap_or(i32::MAX);
            let mut older: Vec<MessageInfo> =
                messages.into_iter().filter(|m| m.id < min_id).collect();
            older.append(&mut *cache);
            *cache = older;
        }

        let vadj = self.messages_scroll.vadjustment();
        let old_upper = vadj.upper();
        let old_value = vadj.value();

        self.rerender_current_messages();

        let vadj_clone = vadj.clone();
        let is_loading_clone = Rc::clone(&self.is_loading_older);
        glib::timeout_add_local_once(Duration::from_millis(40), move || {
            let delta = (vadj_clone.upper() - old_upper).max(0.0);
            vadj_clone.set_value(old_value + delta);
            *is_loading_clone.borrow_mut() = false;
        });
    }

    pub fn on_new_message(
        self: &Rc<Self>,
        peer_id: ChatId,
        _is_group: bool,
        message: MessageInfo,
        window_active: bool,
    ) -> bool {
        let preview = message.preview().replace('\n', " ");
        self.set_dialog_preview_text(
            peer_id,
            if message.expires_at.is_some() {
                "Временное сообщение"
            } else {
                &preview
            },
        );

        let is_open = *self.active_peer_id.borrow() == Some(peer_id) && !self.latest.is_visible();
        if is_open {
            if !self.msg_widgets.borrow().contains_key(&message.id) {
                self.current_messages_cache
                    .borrow_mut()
                    .push(message.clone());
                self.rerender_current_messages();
                scroll_to_bottom(&self.messages_scroll, None);
            }
            if !message.outgoing && window_active {
                let _ = self.cmd_tx.send(TgCommand::MarkAsRead { peer_id });
            }
        } else if !message.outgoing {
            if let Some((count, badge)) = self.unread_badges.borrow_mut().get_mut(&peer_id) {
                *count += 1;
                badge.set_label(&count.to_string());
                badge.set_visible(true);
            }
            if let Some(d) = self
                .dialogs_state
                .borrow_mut()
                .iter_mut()
                .find(|d| d.peer_id == peer_id)
            {
                d.unread_count += 1;
            }
            self.rebuild_folder_bars();
        }
        is_open
    }

    pub fn on_message_sent(self: &Rc<Self>, peer_id: ChatId, local_id: i32, message: MessageInfo) {
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        {
            let mut cache = self.current_messages_cache.borrow_mut();
            if let Some(m) = cache.iter_mut().find(|m| m.id == local_id) {
                *m = message;
            }
        }
        self.rerender_current_messages();
    }

    pub fn on_message_send_failed(self: &Rc<Self>, peer_id: ChatId, local_id: i32, error: String) {
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        {
            let mut cache = self.current_messages_cache.borrow_mut();
            if let Some(m) = cache.iter_mut().find(|m| m.id == local_id) {
                m.status = MessageStatus::Failed;
            }
        }
        self.rerender_current_messages();
        self.toast_overlay.add_toast(adw::Toast::new(&error));
    }

    pub fn on_outbox_read(self: &Rc<Self>, peer_id: ChatId, max_id: i32, readers: Vec<ReaderInfo>) {
        if let Some(d) = self
            .dialogs_state
            .borrow_mut()
            .iter_mut()
            .find(|d| d.peer_id == peer_id)
        {
            d.read_outbox_max_id = d.read_outbox_max_id.max(max_id);
        }
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        {
            let mut cache = self.current_messages_cache.borrow_mut();
            for m in cache.iter_mut() {
                if m.outgoing && m.id > 0 && m.id <= max_id {
                    m.status = MessageStatus::Read;
                    if !readers.is_empty() {
                        m.readers = readers.clone();
                    }
                }
            }
        }
        self.recompute_receipts();
        self.refresh_group_readers(peer_id);
    }

    pub fn on_messages_deleted(self: &Rc<Self>, peer_id: ChatId, ids: &[i32]) {
        self.revise_messages(Some(peer_id), ids, None);
    }

    pub fn revise_messages(
        self: &Rc<Self>,
        peer: Option<ChatId>,
        ids: &[i32],
        text: Option<(&str, Option<crate::model::media::Attachment>)>,
    ) {
        let active = *self.active_peer_id.borrow();
        let mut changed = false;
        for dialog in self.dialogs_state.borrow_mut().iter_mut() {
            if !peer.map_or(!dialog.is_channel, |id| id == dialog.peer_id) {
                continue;
            }
            self.player.remove(dialog.peer_id, ids);
            if Some(dialog.peer_id) == active {
                let mut messages = self.current_messages_cache.borrow_mut();
                crate::model::revise(&mut messages, ids, text);
                dialog.last_message = messages
                    .last()
                    .map(|m| m.preview().to_owned())
                    .unwrap_or_default();
                changed = true;
            } else if peer.is_some() {
                dialog.last_message.clear();
            }
            self.set_dialog_preview_text(dialog.peer_id, &dialog.last_message);
        }
        if changed {
            self.clear_reply();
            self.rerender_current_messages();
        }
    }

    pub fn on_error(&self) {
        self.older_spinner.set_visible(false);
        *self.is_loading_older.borrow_mut() = false;
        self.content_stack.set_visible_child_name("messages");
    }
}
