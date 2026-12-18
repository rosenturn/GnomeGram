use super::*;
pub(super) struct Controls {
    pub(super) actions: [gtk::gio::SimpleAction; 3],
    pub(super) cancel_reply_btn: gtk::Button,
    pub(super) sel_cancel_btn: gtk::Button,
    pub(super) sel_delete_btn: gtk::Button,
    pub(super) sel_forward_btn: gtk::Button,
    pub(super) send_btn: gtk::Button,
}
pub(super) fn connect(this: &Rc<ChatView>, controls: Controls) {
    let Controls {
        actions: [preferences, shortcuts, about],
        cancel_reply_btn,
        sel_cancel_btn,
        sel_delete_btn,
        sel_forward_btn,
        send_btn,
    } = controls;
    let weak = Rc::downgrade(this);
    this.player.source.connect_clicked(move |_| {
        if let Some(view) = weak.upgrade()
            && let Some((peer, id)) = view.player.current()
        {
            crate::ui::media::viewer::close_all(&view.window);
            view.widget.set_show_content(true);
            view.load_at(peer, Some(id));
        }
    });

    let find = gtk::gio::SimpleAction::new("find", None);
    let view = Rc::downgrade(this);
    find.connect_activate(move |_, _| {
        let Some(view) = view.upgrade() else { return };
        if view.msg_search_btn.is_mapped() {
            view.msg_search_btn.set_active(true);
            view.msg_search_entry.grab_focus();
        } else {
            view.chat_search_btn.set_active(true);
            view.chat_search_entry.grab_focus();
        }
    });
    this.window.add_action(&find);
    for action in [preferences, shortcuts, find, about] {
        let update = {
            let view = Rc::downgrade(this);
            move || {
                action.set_enabled(view.upgrade().is_some_and(|view| {
                    view.widget.is_mapped() && view.window.visible_dialog().is_none()
                }));
            }
        };
        update();
        let mapped = update.clone();
        this.widget.connect_map(move |_| mapped());
        let unmapped = update.clone();
        this.widget.connect_unmap(move |_| unmapped());
        this.window.connect_visible_dialog_notify(move |_| update());
    }

    {
        let me = Rc::downgrade(this);
        this.chat_search_btn.connect_toggled(move |btn| {
            let Some(me) = me.upgrade() else {
                return;
            };
            let active = btn.is_active();
            me.chat_search_bar.set_search_mode(active);
            if active {
                me.chat_search_entry.grab_focus();
            } else {
                me.chat_search_entry.set_text("");
                me.apply_folder_filter();
            }
        });
    }
    {
        let me = Rc::downgrade(this);
        this.chat_search_bar
            .connect_search_mode_enabled_notify(move |bar| {
                let Some(me) = me.upgrade() else {
                    return;
                };
                if !bar.is_search_mode() {
                    me.chat_search_btn.set_active(false);
                    me.chat_search_entry.set_text("");
                    me.apply_folder_filter();
                }
            });
    }

    {
        let me = Rc::downgrade(this);
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(this);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape
                && let Some(view) = weak.upgrade()
                && view.reply_bar.is_visible()
            {
                view.clear_reply();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        this.msg_entry.add_controller(keys);
        cancel_reply_btn.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.clear_reply()
            }
        });
    }
    {
        let me = Rc::downgrade(this);
        sel_cancel_btn.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.exit_selection_mode()
            }
        });
    }
    {
        let me = Rc::downgrade(this);
        sel_delete_btn.connect_clicked(move |_| {
            let Some(me) = me.upgrade() else {
                return;
            };
            let ids: Vec<i32> = me
                .selected_ids
                .borrow()
                .iter()
                .copied()
                .filter(|&id| id > 0)
                .collect();
            if let (Some(peer_id), false) = (*me.active_peer_id.borrow(), ids.is_empty()) {
                let _ = me.cmd_tx.send(TgCommand::DeleteMessages {
                    peer_id,
                    msg_ids: ids,
                });
            }
            me.exit_selection_mode();
        });
    }
    {
        let me = Rc::downgrade(this);
        sel_forward_btn.connect_clicked(move |_| {
            let Some(me) = me.upgrade() else {
                return;
            };
            let ids: Vec<i32> = me
                .selected_ids
                .borrow()
                .iter()
                .copied()
                .filter(|&id| id > 0)
                .collect();
            if !ids.is_empty()
                && let Some(from_peer_id) = *me.active_peer_id.borrow()
            {
                let targets: Vec<DialogInfo> = me
                    .dialogs_state
                    .borrow()
                    .iter()
                    .filter(|d| d.can_send)
                    .cloned()
                    .collect();
                show_forward_dialog(
                    &me.window,
                    &me.texture_cache,
                    &me.cmd_tx,
                    from_peer_id,
                    &targets,
                    ids,
                );
            }
            me.exit_selection_mode();
        });
    }

    {
        let me = Rc::downgrade(this);
        this.chat_search_entry.connect_search_changed(move |_| {
            let Some(me) = me.upgrade() else {
                return;
            };
            me.apply_folder_filter();
        });
    }

    {
        let me = Rc::downgrade(this);
        this.msg_search_btn.connect_toggled(move |btn| {
            let Some(me) = me.upgrade() else {
                return;
            };
            let active = btn.is_active();
            me.msg_search_bar.set_search_mode(active);
            if active {
                me.msg_search_entry.grab_focus();
            } else {
                me.msg_search_entry.set_text("");
                me.content_stack.set_visible_child_name("messages");
            }
        });
    }
    {
        let me = Rc::downgrade(this);
        this.msg_search_bar
            .connect_search_mode_enabled_notify(move |bar| {
                let Some(me) = me.upgrade() else {
                    return;
                };
                if !bar.is_search_mode() {
                    me.msg_search_btn.set_active(false);
                    me.content_stack.set_visible_child_name("messages");
                }
            });
    }
    {
        let me = Rc::downgrade(this);
        this.msg_search_entry.connect_activate(move |entry| {
            let Some(me) = me.upgrade() else {
                return;
            };
            let q = entry.text().trim().to_string();
            if q.is_empty() {
                me.content_stack.set_visible_child_name("messages");
                return;
            }
            if let Some(peer_id) = *me.active_peer_id.borrow() {
                me.search_results_list.remove_all();
                me.search_status_label.set_label("Поиск…");
                me.content_stack.set_visible_child_name("search");
                let _ = me
                    .cmd_tx
                    .send(TgCommand::SearchChatMessages { peer_id, query: q });
            }
        });
    }
    {
        let me = Rc::downgrade(this);
        this.msg_search_entry.connect_changed(move |_| {
            let Some(me) = me.upgrade() else {
                return;
            };
            if me.content_stack.visible_child_name().as_deref() == Some("search") {
                me.content_stack.set_visible_child_name("messages");
            }
        });
    }

    {
        let me = Rc::downgrade(this);
        this.side_profile_btn.connect_toggled(move |btn| {
            let Some(me) = me.upgrade() else {
                return;
            };
            let active = btn.is_active();
            *me.right_panel_wanted.borrow_mut() = active;
            let wide = *me.is_wide_mode.borrow();

            if active {
                if let Some(peer_id) = *me.active_peer_id.borrow() {
                    if wide {
                        me.right_panel_container.set_visible(true);
                        let _ = me.cmd_tx.send(TgCommand::LoadProfile {
                            peer_id: Some(peer_id),
                            in_sidebar: true,
                        });
                    } else {
                        btn.set_active(false);
                        let _ = me.cmd_tx.send(TgCommand::LoadProfile {
                            peer_id: Some(peer_id),
                            in_sidebar: false,
                        });
                    }
                }
            } else {
                me.clear_side_profile();
                me.right_panel_container.set_visible(false);
            }
        });
    }

    {
        let me = Rc::downgrade(this);
        this.window.connect_default_width_notify(move |_| {
            let Some(me) = me.upgrade() else {
                return;
            };
            me.queue_resize_render();
        });
    }
    {
        let me = Rc::downgrade(this);
        this.messages_scroll
            .connect_notify_local(Some("width"), move |_, _| {
                let Some(me) = me.upgrade() else {
                    return;
                };
                me.queue_resize_render();
            });
    }

    {
        let me = Rc::downgrade(this);
        this.messages_scroll
            .vadjustment()
            .connect_value_changed(move |vadj| {
                let Some(me) = me.upgrade() else {
                    return;
                };
                if vadj.value() > 120.0 || vadj.upper() <= vadj.page_size() {
                    return;
                }
                if *me.is_loading_older.borrow() || !*me.has_more_older.borrow() {
                    return;
                }
                if let (Some(peer_id), Some(offset_id)) =
                    (*me.active_peer_id.borrow(), *me.oldest_msg_id.borrow())
                {
                    *me.is_loading_older.borrow_mut() = true;
                    me.older_spinner.set_visible(true);
                    let _ = me
                        .cmd_tx
                        .send(TgCommand::LoadOlderMessages { peer_id, offset_id });
                }
            });
    }

    {
        let me = Rc::downgrade(this);
        let weak = Rc::downgrade(this);
        this.latest.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                let current = *view.active_peer_id.borrow();
                if let Some(id) = current {
                    view.load_at(id, None);
                }
            }
        });
        let split = this.widget.downgrade();
        this.sidebar_list.connect_row_activated(move |_, _| {
            if let Some(split) = split.upgrade() {
                split.set_show_content(true);
            }
        });
        this.sidebar_list.connect_row_selected(move |_, row| {
            let Some(me) = me.upgrade() else {
                return;
            };
            let Some(row) = row else { return };
            let idx = row.index() as usize;
            let maybe_dialog = me.dialogs_state.borrow().get(idx).cloned();
            if let Some(dialog) = maybe_dialog {
                let prev_id = *me.active_peer_id.borrow();
                switch_draft(&me.drafts, &me.msg_entry, prev_id, dialog.peer_id);
                me.clear_reply();
                me.exit_selection_mode();

                *me.active_peer_id.borrow_mut() = Some(dialog.peer_id);
                *me.oldest_msg_id.borrow_mut() = None;
                *me.is_loading_older.borrow_mut() = true;
                *me.has_more_older.borrow_mut() = false;
                me.older_spinner.set_visible(false);
                me.msg_search_btn.set_active(false);
                me.input_bar.set_visible(dialog.can_send);
                me.chat_title.set_title(&dialog.title);
                if me.opening_source.get() {
                    return;
                }

                if let Some(history) = me.offline_history.borrow().as_ref() {
                    me.widget.set_show_content(true);
                    me.load_offline(history.clone(), dialog.peer_id, None);
                    return;
                }

                let mut current_unread = dialog.unread_count;
                if let Some((count, badge)) = me.unread_badges.borrow_mut().get_mut(&dialog.peer_id)
                {
                    current_unread = *count;
                    if *count > 0 {
                        *count = 0;
                        badge.set_visible(false);
                        let _ = me.cmd_tx.send(TgCommand::MarkAsRead {
                            peer_id: dialog.peer_id,
                        });
                    }
                }

                let start_from_unread = me.settings.borrow().start_from_unread;
                me.widget.set_show_content(true);
                if prev_id != Some(dialog.peer_id) || me.current_messages_cache.borrow().is_empty()
                {
                    me.content_stack.set_visible_child_name("loading");
                }
                let _ = me.cmd_tx.send(TgCommand::LoadMessages {
                    target: None,
                    peer_id: dialog.peer_id,
                    force: false,
                    unread_count: current_unread,
                    read_inbox_max_id: dialog.read_inbox_max_id,
                    start_from_unread,
                });

                if *me.right_panel_wanted.borrow() && *me.is_wide_mode.borrow() {
                    let _ = me.cmd_tx.send(TgCommand::LoadProfile {
                        peer_id: Some(dialog.peer_id),
                        in_sidebar: true,
                    });
                }
            }
        });
    }

    {
        let me = Rc::downgrade(this);
        send_btn.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.send_current_message()
            }
        });
    }
    {
        let me = Rc::downgrade(this);
        this.msg_entry.connect_activate(move |_| {
            if let Some(me) = me.upgrade() {
                me.send_current_message()
            }
        });
    }

    let weak = Rc::downgrade(this);
    glib::timeout_add_seconds_local(1, move || {
        let Some(view) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let peer = *view.active_peer_id.borrow();
        if let Some(peer) = peer {
            let now = now_unix_secs();
            let ids: Vec<_> = view
                .current_messages_cache
                .borrow()
                .iter()
                .filter(|m| m.expires_at.is_some_and(|t| t <= now))
                .map(|m| m.id)
                .collect();
            if !ids.is_empty() {
                view.revise_messages(Some(peer), &ids, None);
            }
        }
        glib::ControlFlow::Continue
    });
}
