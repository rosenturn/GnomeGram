use super::*;
impl ChatView {
    pub fn set_wide_mode(&self, wide: bool) {
        *self.is_wide_mode.borrow_mut() = wide;
        let show =
            wide && *self.right_panel_wanted.borrow() && self.active_peer_id.borrow().is_some();
        if !show {
            self.clear_side_profile();
        }
        self.right_panel_container.set_visible(show);
        if show && let Some(peer_id) = *self.active_peer_id.borrow() {
            let _ = self.cmd_tx.send(TgCommand::LoadProfile {
                peer_id: Some(peer_id),
                in_sidebar: true,
            });
        }
    }

    pub(super) fn clear_side_profile(&self) {
        self.side_request.take();
        self.side_profile_handle.take();
        while let Some(c) = self.right_panel_container.first_child() {
            self.right_panel_container.remove(&c);
        }
    }

    pub fn start_side_profile(&self, request: std::sync::Arc<ChatId>, name: &str) {
        if !*self.is_wide_mode.borrow()
            || !*self.right_panel_wanted.borrow()
            || *self.active_peer_id.borrow() != Some(*request)
        {
            return;
        }
        self.clear_side_profile();
        self.side_request.replace(Some(request));
        let view = crate::ui::profile_dialog::loading_view(name);
        view.set_vexpand(true);
        self.right_panel_container.append(&view);
    }

    pub fn set_side_profile(self: &Rc<Self>, profile: &ProfileInfo) {
        if *self.active_peer_id.borrow() != Some(profile.peer_id)
            || !*self.is_wide_mode.borrow()
            || !*self.right_panel_wanted.borrow()
        {
            return;
        }
        while let Some(c) = self.right_panel_container.first_child() {
            self.right_panel_container.remove(&c);
        }

        let this = Rc::downgrade(self);
        let on_open_chat: Rc<dyn Fn(ChatId, String)> = Rc::new(move |pid, title| {
            if let Some(this) = this.upgrade() {
                this.open_chat_by_id(pid, Some(&title));
            }
        });

        let (nav_view, handle) = build_profile_view(
            &self.toast_overlay,
            profile,
            &self.texture_cache,
            self.cmd_tx.clone(),
            on_open_chat,
            None,
            true,
        );
        nav_view.set_vexpand(true);
        self.right_panel_container.append(&nav_view);
        self.right_panel_container.set_visible(true);

        let total = self.chat_paned.width();
        if total > 500 {
            let panel_w = MAX_SIDEBAR_PROFILE_WIDTH.min(total / 3).max(260);
            self.chat_paned.set_position(total - panel_w);
        }

        *self.side_profile_handle.borrow_mut() = Some(handle);
    }

    pub fn set_side_common_chats(&self, peer_id: ChatId, chats: Vec<CommonChatInfo>) {
        if let Some(h) = self.side_profile_handle.borrow().as_ref()
            && h.peer_id == peer_id
        {
            h.set_common_chats(chats);
        }
    }
}
