use super::*;
impl ChatView {
    pub(super) fn is_saved_messages_active(&self) -> bool {
        let Some(peer_id) = *self.active_peer_id.borrow() else {
            return false;
        };
        let is_self = self
            .my_profile_state
            .borrow()
            .as_ref()
            .map(|p| p.peer_id == peer_id)
            .unwrap_or(false);
        let in_dialogs = self
            .dialogs_state
            .borrow()
            .iter()
            .find(|d| d.peer_id == peer_id)
            .map(|d| d.is_saved_messages)
            .unwrap_or(false);
        is_self || in_dialogs
    }

    pub(super) fn populate_messages_list(
        self: &Rc<Self>,
        msgs: &[MessageInfo],
        is_group: bool,
        unread_after_id: Option<i32>,
    ) -> Option<gtk::Widget> {
        while let Some(child) = self.messages_box.first_child() {
            self.messages_box.remove(&child);
        }
        self.msg_avatars_map.borrow_mut().clear();
        self.msg_widgets.borrow_mut().clear();

        let unread_index =
            unread_after_id.and_then(|id| msgs.iter().position(|m| !m.outgoing && m.id > id));
        let mut unread_divider: Option<gtk::Widget> = None;
        let mut prev_day_key: Option<(i32, i32, i32)> = None;

        let is_saved = self.is_saved_messages_active();
        let mut batch: Option<gtk::Box> = None;
        let mut run = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let mut show_sender = true;
        for (index, msg) in msgs.iter().enumerate() {
            let continues_batch = unread_index != Some(index + 1)
                && msgs
                    .get(index + 1)
                    .is_some_and(|next| same_forward_batch(msg, next));
            let show_av =
                (is_saved && msg.forwarded.is_none()) || avatar_at(msgs, index, unread_index);
            let cur_day = local_day_key(msg.timestamp_secs);
            if let Some(day) = cur_day
                && prev_day_key != Some(day)
            {
                if let Some(label_text) = format_day_label_ru(msg.timestamp_secs) {
                    self.messages_box.append(&build_day_divider(&label_text));
                }
                prev_day_key = Some(day);
            }

            if unread_index == Some(index) {
                let divider = build_unread_divider();
                self.messages_box.append(&divider);
                unread_divider = Some(divider);
            }

            if continues_batch && batch.is_none() {
                let block = gtk::Box::new(gtk::Orientation::Vertical, 6);
                block.add_css_class("forward-batch");
                self.messages_box.append(&block);
                batch = Some(block);
            }
            if batch.is_some() {
                run.set_spacing(2);
            }
            run.append(&self.build_message_widget(msg, show_sender));
            show_sender = show_av;
            if show_av {
                let photo = if (is_saved || msg.outgoing) && msg.forwarded.is_none() {
                    self.own_message_avatar(msg).upcast::<gtk::Widget>()
                } else {
                    self.sender_avatar(msg, is_group).upcast::<gtk::Widget>()
                };
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                photo.set_valign(gtk::Align::Start);
                row.append(&photo);
                row.append(&run);
                batch.as_ref().unwrap_or(&self.messages_box).append(&row);
                if !continues_batch {
                    batch = None;
                }
                run = gtk::Box::new(gtk::Orientation::Vertical, 4);
            }
        }

        unread_divider
    }

    // Width and default-width can change together during one allocation.
    pub(super) fn queue_resize_render(self: &Rc<Self>) {
        if self.resize_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(view) = weak.upgrade() {
                view.resize_pending.set(false);
                view.rerender_current_messages();
            }
        });
    }

    pub(super) fn rerender_current_messages(self: &Rc<Self>) {
        let msgs = self.current_messages_cache.borrow();
        if msgs.is_empty() {
            return;
        }
        let is_group = *self.current_is_group.borrow();
        let unread_after = *self.current_unread_after_id.borrow();
        let _ = self.populate_messages_list(&msgs, is_group, unread_after);
        drop(msgs);
        self.recompute_receipts();
    }
}
