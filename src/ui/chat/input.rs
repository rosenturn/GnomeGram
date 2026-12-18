use super::*;

pub(super) struct Input {
    pub(super) bottom_area: gtk::Box,
    pub(super) reply_bar: gtk::Box,
    pub(super) reply_label: gtk::Label,
    pub(super) selection_bar: gtk::Box,
    pub(super) selection_label: gtk::Label,
    pub(super) input_bar: gtk::Box,
    pub(super) msg_entry: gtk::Entry,
    pub(super) cancel_reply_btn: gtk::Button,
    pub(super) sel_cancel_btn: gtk::Button,
    pub(super) sel_delete_btn: gtk::Button,
    pub(super) sel_forward_btn: gtk::Button,
    pub(super) send_btn: gtk::Button,
}

pub(super) fn build() -> Input {
    let reply_label = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    let cancel_reply_btn = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .css_classes(["flat"])
        .tooltip_text("Отменить ответ")
        .build();
    let reply_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .margin_top(6)
        .margin_start(12)
        .margin_end(12)
        .visible(false)
        .css_classes(["reply-bar"])
        .build();
    reply_bar.append(&gtk::Image::from_icon_name("mail-reply-sender-symbolic"));
    reply_bar.append(&reply_label);
    reply_bar.append(&cancel_reply_btn);

    let selection_label = gtk::Label::builder()
        .label("Выбрано: 0")
        .hexpand(true)
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let sel_forward_btn = gtk::Button::builder()
        .icon_name("mail-forward-symbolic")
        .tooltip_text("Переслать сообщения")
        .build();
    let sel_delete_btn = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Удалить сообщения")
        .css_classes(["destructive-action"])
        .build();
    let sel_cancel_btn = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .css_classes(["flat"])
        .tooltip_text("Отменить выбор")
        .build();
    let selection_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(12)
        .margin_end(12)
        .visible(false)
        .build();
    selection_bar.append(&selection_label);
    selection_bar.append(&sel_forward_btn);
    selection_bar.append(&sel_delete_btn);
    selection_bar.append(&sel_cancel_btn);

    let msg_entry = gtk::Entry::builder()
        .placeholder_text("Сообщение")
        .css_classes(["composer"])
        .hexpand(true)
        .build();

    let send_btn = gtk::Button::builder()
        .icon_name("mail-send-symbolic")
        .tooltip_text("Отправить сообщение (Enter)")
        .sensitive(false)
        .css_classes(["suggested-action", "circular"])
        .build();

    let input_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(12)
        .margin_end(12)
        .build();
    let send = send_btn.clone();
    msg_entry.connect_changed(move |entry| send.set_sensitive(!entry.text().trim().is_empty()));
    input_bar.set_visible(false);
    input_bar.append(&msg_entry);
    input_bar.append(&send_btn);

    let bottom_area = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    bottom_area.append(&reply_bar);
    bottom_area.append(&selection_bar);
    bottom_area.append(&input_bar);

    Input {
        bottom_area,
        reply_bar,
        reply_label,
        selection_bar,
        selection_label,
        input_bar,
        msg_entry,
        cancel_reply_btn,
        sel_cancel_btn,
        sel_delete_btn,
        sel_forward_btn,
        send_btn,
    }
}
