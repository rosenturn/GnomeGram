use super::*;
impl ChatView {
    pub(super) fn set_dialog_preview_text(&self, peer_id: ChatId, preview: &str) {
        if let Some(lbl) = self.dialog_previews.borrow().get(&peer_id) {
            lbl.set_label(preview);
        }
    }

    pub fn set_search_results(
        self: &Rc<Self>,
        peer_id: ChatId,
        query: String,
        messages: Vec<MessageInfo>,
    ) {
        if *self.active_peer_id.borrow() != Some(peer_id)
            || !self.msg_search_btn.is_active()
            || self.msg_search_entry.text().trim() != query
        {
            return;
        }
        self.search_results_list.remove_all();
        if messages.is_empty() {
            self.search_status_label
                .set_label(&format!("По запросу «{query}» ничего не найдено"));
        } else {
            self.search_status_label.set_label(&format!(
                "Найдено сообщений по «{query}»: {}",
                messages.len()
            ));
            for m in &messages {
                let row = adw::ActionRow::builder()
                    .title(&m.sender)
                    .subtitle(m.preview().replace('\n', " "))
                    .subtitle_lines(3)
                    .use_markup(false)
                    .build();
                let date = format_day_label_ru(m.timestamp_secs).unwrap_or_default();
                let time = gtk::Label::builder()
                    .label(format!("{date}\n{}", m.timestamp))
                    .justify(gtk::Justification::Right)
                    .css_classes(["caption", "dim-label"])
                    .build();
                row.add_suffix(&time);
                if self.msg_widgets.borrow().contains_key(&m.id) {
                    let id = m.id;
                    let weak = Rc::downgrade(self);
                    row.set_activatable(true);
                    row.set_tooltip_text(Some("Показать в чате"));
                    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
                    row.connect_activated(move |_| {
                        if let Some(view) = weak.upgrade() {
                            view.msg_search_btn.set_active(false);
                            view.jump_to_message(id);
                        }
                    });
                }
                self.search_results_list.append(&row);
            }
        }
        self.content_stack.set_visible_child_name("search");
    }

    pub fn set_folders(self: &Rc<Self>, folders: Vec<ChatFolderInfo>) {
        *self.folders_state.borrow_mut() = folders;
        self.rebuild_folder_bars();
        self.apply_folder_filter();
    }

    pub fn apply_folder_layout(self: &Rc<Self>) {
        self.rebuild_folder_bars();
    }

    pub(super) fn rebuild_folder_bars(self: &Rc<Self>) {
        if self.folders_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(view) = weak.upgrade() {
                view.folders_pending.set(false);
                view.render_folder_bars();
            }
        });
    }

    pub(super) fn render_folder_bars(self: &Rc<Self>) {
        let folders = self.folders_state.borrow();
        let has_custom = folders.len() > 1;
        let layout = self.settings.borrow().folder_layout;

        while let Some(c) = self.folders_left_box.first_child() {
            self.folders_left_box.remove(&c);
        }
        while let Some(c) = self.folders_top_box.first_child() {
            self.folders_top_box.remove(&c);
        }

        if !has_custom {
            self.folders_left_scroll.set_visible(false);
            self.folders_left_sep.set_visible(false);
            self.folders_top_scroll.set_visible(false);
            self.folders_top_sep.set_visible(false);
            return;
        }

        let show_left = layout == FolderLayout::Left;
        self.folders_left_scroll.set_visible(show_left);
        self.folders_left_sep.set_visible(show_left);
        self.folders_top_scroll.set_visible(!show_left);
        self.folders_top_sep.set_visible(!show_left);

        if show_left {
            self.widget.set_min_sidebar_width(330.0);
        } else {
            self.widget.set_min_sidebar_width(260.0);
        }

        let active_id = *self.active_folder_id.borrow();
        let dialogs = self.dialogs_state.borrow();
        let badges = self.unread_badges.borrow();

        for folder in folders.iter() {
            let unread_chats: i32 = dialogs
                .iter()
                .filter(|d| folder.matches(d))
                .filter(|d| {
                    badges
                        .get(&d.peer_id)
                        .map(|(c, _)| *c > 0)
                        .unwrap_or(d.unread_count > 0)
                })
                .count() as i32;

            let is_active = folder.id == active_id;

            if show_left {
                let overlay = gtk::Overlay::new();
                let icon = gtk::Image::builder()
                    .icon_name(&folder.icon_name)
                    .pixel_size(22)
                    .halign(gtk::Align::Center)
                    .margin_top(4)
                    .margin_start(10)
                    .margin_end(10)
                    .build();
                overlay.set_child(Some(&icon));

                if unread_chats > 0 {
                    let b = gtk::Label::builder()
                        .label(unread_chats.to_string())
                        .css_classes(["unread-badge", "folder-badge-mini"])
                        .halign(gtk::Align::End)
                        .valign(gtk::Align::Start)
                        .build();
                    overlay.add_overlay(&b);
                }

                let lbl = gtk::Label::builder()
                    .label(&folder.title)
                    .css_classes(["caption"])
                    .max_width_chars(9)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .halign(gtk::Align::Center)
                    .justify(gtk::Justification::Center)
                    .build();

                let vbox = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(3)
                    .halign(gtk::Align::Center)
                    .valign(gtk::Align::Center)
                    .build();
                vbox.append(&overlay);
                vbox.append(&lbl);

                let btn = gtk::Button::builder()
                    .child(&vbox)
                    .tooltip_text(&folder.title)
                    .css_classes(if is_active {
                        vec!["flat", "folder-tab-left", "folder-tab-active"]
                    } else {
                        vec!["flat", "folder-tab-left"]
                    })
                    .build();

                let me = Rc::downgrade(self);
                let fid = folder.id;
                btn.connect_clicked(move |_| {
                    let Some(me) = me.upgrade() else {
                        return;
                    };
                    *me.active_folder_id.borrow_mut() = fid;
                    me.rebuild_folder_bars();
                    me.apply_folder_filter();
                });

                self.folders_left_box.append(&btn);
            } else {
                let hbox = gtk::Box::builder()
                    .orientation(gtk::Orientation::Horizontal)
                    .spacing(6)
                    .halign(gtk::Align::Center)
                    .valign(gtk::Align::Center)
                    .build();

                let lbl = gtk::Label::builder().label(&folder.title).build();
                hbox.append(&lbl);

                if unread_chats > 0 {
                    let b = gtk::Label::builder()
                        .label(unread_chats.to_string())
                        .css_classes(["unread-badge", "folder-badge-mini"])
                        .valign(gtk::Align::Center)
                        .build();
                    hbox.append(&b);
                }

                let btn = gtk::Button::builder()
                    .child(&hbox)
                    .css_classes(if is_active {
                        vec!["flat", "folder-tab-top", "folder-tab-active"]
                    } else {
                        vec!["flat", "folder-tab-top"]
                    })
                    .build();

                let me = Rc::downgrade(self);
                let fid = folder.id;
                btn.connect_clicked(move |_| {
                    let Some(me) = me.upgrade() else {
                        return;
                    };
                    *me.active_folder_id.borrow_mut() = fid;
                    me.rebuild_folder_bars();
                    me.apply_folder_filter();
                });

                self.folders_top_box.append(&btn);
            }
        }
    }

    pub(super) fn apply_folder_filter(&self) {
        let q = self.chat_search_entry.text().trim().to_lowercase();
        let active_id = *self.active_folder_id.borrow();
        let active_folder = self
            .folders_state
            .borrow()
            .iter()
            .find(|f| f.id == active_id)
            .cloned();

        let dialogs = self.dialogs_state.borrow();
        let rows = self.dialog_rows.borrow();

        for d in dialogs.iter() {
            if let Some(row) = rows.get(&d.peer_id) {
                let visible = if !q.is_empty() {
                    d.title.to_lowercase().contains(&q)
                } else {
                    match &active_folder {
                        Some(f) => f.matches(d),
                        None => !d.is_archived,
                    }
                };
                row.set_visible(visible);
            }
        }
    }

    pub fn is_peer_muted(&self, peer_id: ChatId) -> bool {
        self.dialogs_state
            .borrow()
            .iter()
            .find(|d| d.peer_id == peer_id)
            .map(|d| d.is_muted)
            .unwrap_or(false)
    }

    pub fn set_peer_muted(self: &Rc<Self>, peer_id: ChatId, is_muted: bool) {
        if let Some(d) = self
            .dialogs_state
            .borrow_mut()
            .iter_mut()
            .find(|d| d.peer_id == peer_id)
        {
            d.is_muted = is_muted;
            if let Some((_, badge)) = self.unread_badges.borrow().get(&peer_id) {
                if is_muted {
                    badge.add_css_class("muted");
                } else {
                    badge.remove_css_class("muted");
                }
            }
        }
        if let Some(h) = self.side_profile_handle.borrow().as_ref()
            && h.peer_id == peer_id
        {
            h.set_muted(is_muted);
        }
        self.rebuild_folder_bars();
        self.apply_folder_filter();
    }

    pub fn open_chat_by_id(&self, peer_id: ChatId, fallback_title: Option<&str>) {
        let maybe_idx = self
            .dialogs_state
            .borrow()
            .iter()
            .position(|d| d.peer_id == peer_id);

        if let Some(idx) = maybe_idx
            && let Some(row) = self.sidebar_list.row_at_index(idx as i32)
        {
            row.set_visible(true);
            self.sidebar_list.select_row(Some(&row));
            self.widget.set_show_content(true);
            return;
        }

        let prev_id = *self.active_peer_id.borrow();
        switch_draft(&self.drafts, &self.msg_entry, prev_id, peer_id);
        self.clear_reply();
        self.exit_selection_mode();

        self.sidebar_list.unselect_all();
        *self.active_peer_id.borrow_mut() = Some(peer_id);
        *self.oldest_msg_id.borrow_mut() = None;
        *self.is_loading_older.borrow_mut() = true;
        *self.has_more_older.borrow_mut() = false;
        self.older_spinner.set_visible(false);
        self.msg_search_btn.set_active(false);

        if let Some(title) = fallback_title {
            self.chat_title.set_title(title);
        }
        self.widget.set_show_content(true);
        if self.opening_source.get() {
            return;
        }
        self.content_stack.set_visible_child_name("loading");
        let _ = self.cmd_tx.send(TgCommand::LoadMessages {
            target: None,
            peer_id,
            force: false,
            unread_count: 0,
            read_inbox_max_id: 0,
            start_from_unread: self.settings.borrow().start_from_unread,
        });
    }

    pub fn clear_session(self: &Rc<Self>) {
        self.player.stop();
        self.active_folder_id.replace(0);
        self.set_folders(Vec::new());
        if let Some(request) = self.offline_request.take() {
            request.cancel();
        }
        self.offline_history.replace(None);
        self.active_peer_id.replace(None);
        self.current_messages_cache.borrow_mut().clear();

        self.drafts.borrow_mut().clear();
        self.msg_entry.set_text("");
        self.chat_title.set_title("Gnomegram");
        self.input_bar.set_visible(false);
        self.widget.set_show_content(false);
        self.populate_messages_list(&[], false, None);
        self.content_stack.set_visible_child_name("empty");
        self.set_dialogs(Vec::new());
    }

    pub fn set_my_profile(self: &Rc<Self>, profile: &ProfileInfo) {
        self.my_avatar.set_text(Some(&profile.name));
        if let Some(path) = &profile.avatar_path {
            bind_avatar(&self.texture_cache, path, &self.my_avatar);
        }
        *self.my_profile_state.borrow_mut() = Some(profile.clone());
        self.rerender_current_messages();
    }

    pub fn set_dialogs(self: &Rc<Self>, dialogs: Vec<DialogInfo>) {
        while let Some(child) = self.sidebar_list.first_child() {
            self.sidebar_list.remove(&child);
        }
        self.avatars_map.borrow_mut().clear();
        self.dialog_rows.borrow_mut().clear();
        self.dialog_previews.borrow_mut().clear();
        self.unread_badges.borrow_mut().clear();

        for d in &dialogs {
            let (row, avatar, badge, preview_lbl) = build_dialog_row_widget(d, &self.texture_cache);
            self.avatars_map.borrow_mut().insert(d.peer_id, avatar);
            self.dialog_rows.borrow_mut().insert(d.peer_id, row.clone());
            self.dialog_previews
                .borrow_mut()
                .insert(d.peer_id, preview_lbl);
            self.unread_badges
                .borrow_mut()
                .insert(d.peer_id, (d.unread_count, badge));
            self.sidebar_list.append(&row);
        }
        *self.dialogs_state.borrow_mut() = dialogs;
        self.recompute_receipts();
        self.rebuild_folder_bars();
        self.apply_folder_filter();
        let active = *self.active_peer_id.borrow();
        // Refreshing the list must not reopen a chat after navigating back.
        if self.widget.is_collapsed() && !self.widget.shows_content() {
            return;
        }
        if let Some(id) = active
            && let Some(row) = self.dialog_rows.borrow().get(&id)
        {
            self.sidebar_list.select_row(Some(row));
        }
    }

    pub fn update_avatar(
        self: &Rc<Self>,
        peer_id: ChatId,
        path: &Path,
        texture: &gtk::gdk::Texture,
        my_id: Option<ChatId>,
    ) {
        if my_id == Some(peer_id) {
            self.my_avatar.set_custom_image(Some(texture));
            if let Some(p) = self.my_profile_state.borrow_mut().as_mut() {
                p.avatar_path = Some(path.to_owned());
            }
        }
        if let Some(d) = self
            .dialogs_state
            .borrow_mut()
            .iter_mut()
            .find(|d| d.peer_id == peer_id)
        {
            d.avatar_path = Some(path.to_owned());
        }
        for message in self
            .current_messages_cache
            .borrow_mut()
            .iter_mut()
            .filter(|m| m.sender_id == Some(peer_id))
        {
            message.sender_avatar_path = Some(path.to_owned());
        }
        if let Some(avatar) = self.avatars_map.borrow().get(&peer_id) {
            avatar.set_custom_image(Some(texture));
        }
        if let Some(avatars) = self.msg_avatars_map.borrow().get(&peer_id) {
            for avatar in avatars {
                avatar.set_custom_image(Some(texture));
            }
        }
        if let Some(h) = self.side_profile_handle.borrow().as_ref() {
            h.update_avatar(peer_id, texture);
        }

        let mut changed = false;
        for m in self.current_messages_cache.borrow_mut().iter_mut() {
            for r in &mut m.readers {
                if r.user_id.chat() == peer_id {
                    r.avatar_path = Some(path.to_owned());
                    changed = true;
                }
            }
        }
        if changed || my_id == Some(peer_id) {
            self.recompute_receipts();
        }
    }
}
