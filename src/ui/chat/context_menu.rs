use super::*;
impl ChatView {
    pub(super) fn show_message_context_menu(
        self: &Rc<Self>,
        parent: &gtk::Widget,
        x: f64,
        y: f64,
        msg_id: i32,
        sender: &str,
        text: &str,
    ) {
        let popover = gtk::Popover::new();
        popover.set_parent(parent);
        popover.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));

        let menu_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();

        let add_item = |label: &str, destructive: bool, on_click: Box<dyn Fn()>| {
            let lbl = gtk::Label::builder()
                .label(label)
                .xalign(0.0)
                .margin_start(6)
                .margin_end(6)
                .build();

            let btn = gtk::Button::builder()
                .child(&lbl)
                .css_classes(if destructive {
                    vec!["flat", "destructive-action"]
                } else {
                    vec!["flat"]
                })
                .build();

            let pop = popover.downgrade();
            btn.connect_clicked(move |_| {
                if let Some(pop) = pop.upgrade() {
                    pop.popdown();
                }
                on_click();
            });
            menu_box.append(&btn);
        };

        if let Some(msg) = self
            .current_messages_cache
            .borrow()
            .iter()
            .find(|m| m.id == msg_id && m.outgoing && msg_id > 0 && self.supports_receipts())
        {
            let me = Rc::downgrade(self);
            let current_readers = msg.readers.clone();
            add_item(
                "Кто прочитал",
                false,
                Box::new(move || {
                    let Some(me) = me.upgrade() else {
                        return;
                    };
                    if *me.current_is_group.borrow()
                        && me.offline_history.borrow().is_none()
                        && let Some(peer_id) = *me.active_peer_id.borrow()
                    {
                        let _ = me.cmd_tx.send(TgCommand::LoadReaders {
                            peer_id,
                            msg_id,
                            show: true,
                        });
                        return;
                    }
                    show_readers_dialog(
                        &me.window,
                        &me.texture_cache,
                        &me.cmd_tx,
                        current_readers.clone(),
                    );
                }),
            );
        }

        if msg_id > 0 && self.input_bar.is_visible() {
            let me = Rc::downgrade(self);
            let s = sender.to_string();
            let t = text.to_string();
            add_item(
                "Ответить",
                false,
                Box::new(move || {
                    if let Some(me) = me.upgrade() {
                        me.set_reply(msg_id, &s, &t)
                    }
                }),
            );
        }

        {
            let win = self.window.downgrade();
            let toast = self.toast_overlay.downgrade();
            let t = text.to_string();
            add_item(
                "Копировать",
                false,
                Box::new(move || {
                    let (Some(win), Some(toast)) = (win.upgrade(), toast.upgrade()) else {
                        return;
                    };
                    win.clipboard().set_text(&t);
                    toast.add_toast(adw::Toast::new("Текст скопирован"));
                }),
            );
        }

        if msg_id > 0 {
            let me = Rc::downgrade(self);
            add_item(
                "Переслать",
                false,
                Box::new(move || {
                    let Some(me) = me.upgrade() else {
                        return;
                    };
                    if let Some(from_peer_id) = *me.active_peer_id.borrow() {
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
                            vec![msg_id],
                        );
                    }
                }),
            );

            let me = Rc::downgrade(self);
            add_item(
                "Выбрать",
                false,
                Box::new(move || {
                    if let Some(me) = me.upgrade() {
                        me.enter_selection_mode(msg_id)
                    }
                }),
            );

            menu_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

            let me = Rc::downgrade(self);
            add_item(
                "Удалить",
                true,
                Box::new(move || {
                    let Some(me) = me.upgrade() else {
                        return;
                    };
                    if let Some(peer_id) = *me.active_peer_id.borrow() {
                        let _ = me.cmd_tx.send(TgCommand::DeleteMessages {
                            peer_id,
                            msg_ids: vec![msg_id],
                        });
                    }
                }),
            );
        }

        popover.set_child(Some(&menu_box));
        popover.connect_closed(|p| p.unparent());
        popover.popup();
    }
}
