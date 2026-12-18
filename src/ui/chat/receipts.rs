use super::*;
impl ChatView {
    pub(super) fn supports_receipts(&self) -> bool {
        let peer = *self.active_peer_id.borrow();
        !self.is_saved_messages_active()
            && !self
                .dialogs_state
                .borrow()
                .iter()
                .any(|d| Some(d.peer_id) == peer && (d.is_bot || (d.is_channel && !d.is_group)))
    }

    // A read update can arrive before the local send has its server ID.
    pub(super) fn sync_read_position(&self) {
        let peer = *self.active_peer_id.borrow();
        let dialogs = self.dialogs_state.borrow();
        let Some(d) = dialogs.iter().find(|d| Some(d.peer_id) == peer) else {
            return;
        };
        for m in self.current_messages_cache.borrow_mut().iter_mut() {
            if !m.outgoing || m.id <= 0 {
                continue;
            }
            if m.id <= d.read_outbox_max_id && m.status == MessageStatus::Sent {
                m.status = MessageStatus::Read;
            }
            if m.status == MessageStatus::Read
                && m.readers.is_empty()
                && d.is_user
                && !d.is_saved_messages
                && !d.is_bot
                && let Some(user_id) = d.peer_id.user()
            {
                m.readers.push(ReaderInfo {
                    user_id,
                    name: d.title.clone(),
                    avatar_path: d.avatar_path.clone(),
                });
            }
        }
    }

    pub(super) fn recompute_receipts(self: &Rc<Self>) {
        self.sync_read_position();
        let mut widgets = self.msg_widgets.borrow_mut();
        let mut seen = HashSet::new();
        let enabled = self.supports_receipts();
        let group = *self.current_is_group.borrow();
        let mut boundary = true;
        for msg in self
            .current_messages_cache
            .borrow()
            .iter()
            .rev()
            .filter(|m| m.outgoing)
        {
            if let Some(entry) = widgets.get_mut(&msg.id) {
                let mut latest = Vec::new();
                let read = enabled && msg.status == MessageStatus::Read;
                if let Some((mark, caption)) = &entry.receipt {
                    let visible =
                        enabled && matches!(msg.status, MessageStatus::Sent | MessageStatus::Read);
                    mark.set_visible(visible);
                    if visible {
                        let (symbol, description) = match (read, group) {
                            (false, _) => ("✓", "Отправлено. Подтверждения прочтения пока нет"),
                            (true, true) => ("✓✓", "Прочитал хотя бы один участник"),
                            (true, false) => ("✓✓", "Прочитано собеседником"),
                        };
                        mark.set_label(symbol);
                        mark.set_tooltip_text(Some(description));
                        mark.update_property(&[gtk::accessible::Property::Label(description)]);
                        if read {
                            mark.add_css_class("accent");
                        } else {
                            mark.remove_css_class("accent");
                        }
                    }
                    caption.set_visible(read && boundary);
                    if read && boundary {
                        caption.set_label(if group {
                            "Прочитал хотя бы один участник"
                        } else {
                            "Прочитано до этого сообщения"
                        });
                    }
                }
                if read {
                    boundary = false;
                    latest.extend(
                        msg.readers
                            .iter()
                            .filter(|r| seen.insert(r.user_id))
                            .cloned(),
                    );
                }
                if let Some((_, caption)) = &entry.receipt
                    && let Some(footer) = caption.parent()
                {
                    footer.set_visible(caption.get_visible() || !latest.is_empty());
                }
                apply_message_status_ui(entry, msg.status, &latest, None, &self.texture_cache);
            }
        }
    }
    pub(super) fn refresh_group_readers(&self, peer_id: ChatId) {
        if !*self.current_is_group.borrow() || self.offline_history.borrow().is_some() {
            return;
        }
        if let Some(m) = self
            .current_messages_cache
            .borrow()
            .iter()
            .rev()
            .find(|m| m.outgoing && m.id > 0 && m.status == MessageStatus::Read)
        {
            let _ = self.cmd_tx.send(TgCommand::LoadReaders {
                peer_id,
                msg_id: m.id,
                show: false,
            });
        }
    }
    pub fn on_message_readers(
        self: &Rc<Self>,
        peer_id: ChatId,
        msg_id: i32,
        show: bool,
        readers: Option<Vec<ReaderInfo>>,
    ) {
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        if let Some(list) = &readers {
            let mut cache = self.current_messages_cache.borrow_mut();
            let Some(m) = cache.iter_mut().find(|m| m.id == msg_id && m.outgoing) else {
                return;
            };
            if !list.is_empty() {
                m.status = MessageStatus::Read;
            }
            m.readers = list.clone();
            drop(cache);
            self.recompute_receipts();
        }
        if show {
            show_readers_dialog(
                &self.window,
                &self.texture_cache,
                &self.cmd_tx,
                readers.unwrap_or_default(),
            );
        }
    }
}
