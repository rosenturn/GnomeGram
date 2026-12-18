use super::*;
impl ChatView {
    pub(super) fn jump_to_message(&self, id: i32) {
        let row = self
            .msg_widgets
            .borrow()
            .get(&id)
            .and_then(|entry| entry.check_btn.parent());
        if let Some(row) = row
            && let Some(bounds) = row.compute_bounds(&self.messages_container)
        {
            let adj = self.messages_scroll.vadjustment();
            adj.set_value(
                f64::from(bounds.y()) - (adj.page_size() - f64::from(bounds.height())).max(0.) / 2.,
            );
            row.add_css_class("message-highlight");
            glib::timeout_add_local_once(Duration::from_millis(1400), move || {
                row.remove_css_class("message-highlight")
            });
            return;
        }
        self.toast_overlay.add_toast(adw::Toast::new(
            "Исходного сообщения нет в загруженной истории",
        ));
    }

    pub(super) fn sender_avatar(&self, msg: &MessageInfo, is_group: bool) -> gtk::Button {
        let (target, name, path) = if let Some(author) = &msg.forwarded {
            (author.id, &author.name, &author.avatar)
        } else {
            (
                msg.sender_id.or_else(|| {
                    if is_group {
                        None
                    } else {
                        *self.active_peer_id.borrow()
                    }
                }),
                &msg.sender,
                &msg.sender_avatar_path,
            )
        };
        let avatar = adw::Avatar::builder()
            .size(MESSAGE_AVATAR_SIZE)
            .text(name)
            .show_initials(true)
            .build();
        let dialogs = self.dialogs_state.borrow();
        let fallback = dialogs
            .iter()
            .find(|d| Some(d.peer_id) == target && (!is_group || d.is_user))
            .and_then(|d| d.avatar_path.as_ref());
        if let Some(path) = path.as_ref().or(fallback) {
            bind_avatar(&self.texture_cache, path, &avatar);
        }
        let button = gtk::Button::builder()
            .child(&avatar)
            .css_classes(["flat", "circular", "sender-avatar"])
            .valign(gtk::Align::End)
            .tooltip_text(name)
            .build();
        if let Some(id) = target {
            self.msg_avatars_map
                .borrow_mut()
                .entry(id)
                .or_default()
                .push(avatar);
            let tx = self.cmd_tx.clone();
            button.connect_clicked(move |_| {
                let _ = tx.send(TgCommand::LoadProfile {
                    peer_id: Some(id),
                    in_sidebar: false,
                });
            });
        } else {
            button.set_can_target(false);
            button.set_focusable(false);
        }
        button
    }

    pub(super) fn own_message_avatar(&self, msg: &MessageInfo) -> adw::Avatar {
        let profile = self.my_profile_state.borrow();
        let avatar = adw::Avatar::builder()
            .size(MESSAGE_AVATAR_SIZE)
            .text(
                profile
                    .as_ref()
                    .map_or(msg.sender.as_str(), |p| p.name.as_str()),
            )
            .show_initials(true)
            .build();
        if let Some(profile) = profile.as_ref() {
            if let Some(path) = &profile.avatar_path {
                bind_avatar(&self.texture_cache, path, &avatar);
            }
            self.msg_avatars_map
                .borrow_mut()
                .entry(profile.peer_id)
                .or_default()
                .push(avatar.clone());
        }
        avatar
    }

    pub(super) fn build_message_widget(
        self: &Rc<Self>,
        msg: &MessageInfo,
        show_sender: bool,
    ) -> gtk::Widget {
        let outer = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();

        let check_btn = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .active(self.selected_ids.borrow().contains(&msg.id))
            .visible(*self.selection_mode.borrow() && msg.id > 0)
            .build();

        {
            let me = Rc::downgrade(self);
            let msg_id = msg.id;
            check_btn.connect_toggled(move |cb| {
                let Some(me) = me.upgrade() else {
                    return;
                };
                if msg_id <= 0 {
                    return;
                }
                let is_empty_now = {
                    let mut set = me.selected_ids.borrow_mut();
                    if cb.is_active() {
                        set.insert(msg_id);
                    } else {
                        set.remove(&msg_id);
                    }
                    set.is_empty()
                };

                if *me.selection_mode.borrow() && is_empty_now {
                    me.exit_selection_mode();
                } else {
                    me.update_selection_label();
                }
            });
        }

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .build();
        outer.append(&check_btn);
        outer.append(&content);
        let sender = gtk::Label::builder()
            .label(msg.forwarded.as_ref().map_or_else(
                || msg.sender.clone(),
                |a| format!("{} ↪ {}", msg.sender, a.name),
            ))
            .visible(show_sender)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.)
            .css_classes(["sender-name-accent"])
            .build();
        content.append(&sender);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header.set_valign(gtk::Align::Start);
        let time = gtk::Label::builder()
            .label(&msg.timestamp)
            .css_classes(["caption", "dim-label", "numeric"])
            .build();
        header.append(&time);
        if let Some((peer, id)) = msg.source {
            let button = gtk::Button::builder()
                .icon_name("go-next-symbolic")
                .tooltip_text("Перейти к исходному сообщению")
                .css_classes(["flat", "circular", "message-actions"])
                .build();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(view) = weak.upgrade() {
                    view.load_at(peer, Some(id));
                }
            });
            header.append(&button);
        }
        header.append(&self.message_menu_button(msg.id));

        if let Some(id) = msg.reply_to_id {
            let preview = msg.reply_preview.as_deref().unwrap_or("Исходное сообщение");
            let reply_lbl = gtk::Label::builder()
                .label(preview)
                .halign(gtk::Align::Start)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["dim-label", "reply-quote"])
                .build();
            let quote = gtk::Button::builder()
                .child(&reply_lbl)
                .css_classes(["flat"])
                .tooltip_text("Перейти к сообщению")
                .build();
            let weak = Rc::downgrade(self);
            quote.connect_clicked(move |_| {
                if let Some(view) = weak.upgrade() {
                    view.jump_to_message(id);
                }
            });
            content.append(&quote);
        }

        if let (Some(peer), Some(attachment)) = (*self.active_peer_id.borrow(), msg.attachment) {
            content.append(&crate::ui::media::widget(
                self.cmd_tx.clone(),
                peer,
                msg.id,
                attachment,
                &self.player,
                msg.audio.as_ref(),
                if msg.sender == self.chat_title.title().as_str() || msg.sender.is_empty() {
                    format!("{} · {}", self.chat_title.title(), msg.timestamp)
                } else {
                    format!(
                        "{} · {} · {}",
                        msg.sender,
                        self.chat_title.title(),
                        msg.timestamp
                    )
                },
            ));
        }
        let markup = linkify_markup(&msg.text);
        let text_lbl = gtk::Label::builder()
            .use_markup(true)
            .label(&markup)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.0)
            .selectable(true)
            .build();

        {
            let win = self.window.downgrade();
            text_lbl.connect_activate_link(move |_, uri| {
                if let Some(win) = win.upgrade() {
                    confirm_and_open_link(&win, uri);
                }
                glib::Propagation::Stop
            });
        }
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        text_lbl.set_hexpand(true);
        line.append(&text_lbl);
        line.append(&header);
        content.append(&line);

        self.attach_context_menu_gesture(&content, msg);

        let mut receipt = None;
        let mut sending_icon_opt = None;
        let mut failed_icon_opt = None;
        let mut readers_btn_opt = None;
        let mut readers_box_opt = None;

        if msg.outgoing {
            let send_icon = adw::Spinner::builder()
                .width_request(16)
                .height_request(16)
                .valign(gtk::Align::Center)
                .css_classes(["dim-label"])
                .tooltip_text("Отправляется…")
                .visible(msg.status == MessageStatus::Sending)
                .build();

            let err_icon = gtk::Image::builder()
                .icon_name("dialog-warning-symbolic")
                .pixel_size(16)
                .valign(gtk::Align::Center)
                .css_classes(["status-failed"])
                .tooltip_text("Не удалось отправить")
                .visible(msg.status == MessageStatus::Failed)
                .build();

            let readers_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(0)
                .halign(gtk::Align::End)
                .valign(gtk::Align::Center)
                .build();

            let readers_btn = gtk::Button::builder()
                .child(&readers_box)
                .css_classes(["flat", "readers-strip-btn"])
                .halign(gtk::Align::End)
                .visible(false)
                .build();

            {
                let me = Rc::downgrade(self);
                let id = msg.id;
                readers_btn.connect_clicked(move |_| {
                    let Some(me) = me.upgrade() else {
                        return;
                    };
                    let Some(list) = me
                        .current_messages_cache
                        .borrow()
                        .iter()
                        .find(|m| m.id == id)
                        .map(|m| m.readers.clone())
                    else {
                        return;
                    };
                    show_readers_dialog(&me.window, &me.texture_cache, &me.cmd_tx, list);
                });
            }

            header.insert_child_after(&send_icon, header.first_child().as_ref());
            header.insert_child_after(&err_icon, Some(&send_icon));
            let mark = gtk::Label::builder()
                .css_classes(["caption", "numeric"])
                .visible(false)
                .build();
            header.insert_child_after(&mark, Some(&err_icon));
            let caption = gtk::Label::builder()
                .css_classes(["caption", "dim-label"])
                .xalign(1.)
                .wrap(true)
                .hexpand(true)
                .visible(false)
                .build();
            let footer = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            footer.append(&caption);
            footer.append(&readers_btn);
            footer.set_halign(gtk::Align::End);
            content.append(&footer);
            receipt = Some((mark, caption));

            sending_icon_opt = Some(send_icon);
            failed_icon_opt = Some(err_icon);
            readers_btn_opt = Some(readers_btn);
            readers_box_opt = Some(readers_box);
        }

        let row_widget: gtk::Widget = outer.upcast();
        self.msg_widgets.borrow_mut().insert(
            msg.id,
            MsgWidgetEntry {
                check_btn,
                receipt,
                sending_icon: sending_icon_opt,
                failed_icon: failed_icon_opt,
                readers_btn: readers_btn_opt,
                readers_box: readers_box_opt,

                outgoing: msg.outgoing,
            },
        );
        row_widget
    }
}
