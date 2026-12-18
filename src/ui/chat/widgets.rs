use super::*;
pub(super) fn populate_readers_strip(
    readers_box: &gtk::Box,
    readers_btn: &gtk::Button,
    readers: &[ReaderInfo],
    texture_cache: &TextureCache,
) {
    while let Some(child) = readers_box.first_child() {
        readers_box.remove(&child);
    }

    if readers.is_empty() {
        readers_btn.set_visible(false);
        return;
    }

    for (index, r) in readers.iter().take(4).enumerate() {
        let av = adw::Avatar::builder()
            .size(16)
            .css_classes(["receipt-avatar"])
            .margin_start(if index == 0 { 0 } else { -4 })
            .text(&r.name)
            .show_initials(true)
            .build();
        if let Some(path) = &r.avatar_path {
            bind_avatar(texture_cache, path, &av);
        }
        readers_box.append(&av);
    }

    if readers.len() > 4 {
        let plus_lbl = gtk::Label::builder()
            .margin_start(5)
            .label(format!("+{}", readers.len() - 4))
            .css_classes(["caption", "dim-label"])
            .valign(gtk::Align::Center)
            .build();
        readers_box.append(&plus_lbl);
    }

    let names: String = readers
        .iter()
        .take(3)
        .map(|r| r.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let tip = if readers.len() > 3 {
        format!("Прочитали: {names} и ещё {}", readers.len() - 3)
    } else {
        format!("Прочитали: {names}")
    };
    readers_btn.set_tooltip_text(Some(&tip));
    readers_btn.set_visible(true);
}

pub(super) fn apply_message_status_ui(
    entry: &mut MsgWidgetEntry,
    status: MessageStatus,
    readers: &[ReaderInfo],
    error_tooltip: Option<&str>,
    texture_cache: &TextureCache,
) {
    if !entry.outgoing {
        return;
    }

    if let Some(send_icon) = &entry.sending_icon {
        send_icon.set_visible(status == MessageStatus::Sending);
    }
    if let Some(err_icon) = &entry.failed_icon {
        let is_err = status == MessageStatus::Failed;
        err_icon.set_visible(is_err);
        if is_err {
            err_icon.set_tooltip_text(error_tooltip.or(Some("Не удалось отправить")));
        }
    }

    if let (Some(btn), Some(box_w)) = (&entry.readers_btn, &entry.readers_box) {
        if !readers.is_empty() {
            populate_readers_strip(box_w, btn, readers, texture_cache);
        } else {
            btn.set_visible(false);
        }
    }
}

pub(super) fn build_dialog_row_widget(
    d: &DialogInfo,
    texture_cache: &TextureCache,
) -> (gtk::ListBoxRow, adw::Avatar, gtk::Label, gtk::Label) {
    let avatar = adw::Avatar::builder()
        .size(40)
        .text(&d.title)
        .show_initials(!d.is_saved_messages)
        .valign(gtk::Align::Center)
        .build();

    if d.is_saved_messages {
        avatar.set_icon_name(Some("user-bookmarks-symbolic"));
    } else if let Some(path) = &d.avatar_path {
        bind_avatar(texture_cache, path, &avatar);
    }

    let text_col = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(3)
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Fill)
        .hexpand(true)
        .build();

    let top_line = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .hexpand(true)
        .build();

    let title_lbl = gtk::Label::builder()
        .label(&d.title)
        .xalign(0.0)
        .halign(gtk::Align::Start)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .single_line_mode(true)
        .css_classes(["heading"])
        .build();

    let time_lbl = gtk::Label::builder()
        .label(&d.last_message_time)
        .xalign(1.0)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Center)
        .css_classes(["dim-label", "caption"])
        .visible(!d.last_message_time.is_empty())
        .build();

    top_line.append(&title_lbl);
    top_line.append(&time_lbl);

    let preview_lbl = gtk::Label::builder()
        .label(&d.last_message)
        .xalign(0.0)
        .halign(gtk::Align::Start)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .single_line_mode(true)
        .lines(1)
        .css_classes(["dim-label", "caption"])
        .build();

    text_col.append(&top_line);

    let badge = gtk::Label::builder()
        .label(d.unread_count.to_string())
        .valign(gtk::Align::Center)
        .css_classes(["unread-badge"])
        .visible(d.unread_count > 0)
        .build();

    if d.is_muted {
        badge.add_css_class("muted");
    }
    let hbox = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(8)
        .margin_end(8)
        .hexpand(true)
        .build();
    hbox.append(&avatar);
    hbox.append(&text_col);
    let bottom_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bottom_line.append(&preview_lbl);
    bottom_line.append(&badge);
    text_col.append(&bottom_line);

    let row = gtk::ListBoxRow::builder()
        .activatable(true)
        .child(&hbox)
        .build();

    (row, avatar, badge, preview_lbl)
}

pub(super) fn continues_sender_run(cur: &MessageInfo, next: &MessageInfo) -> bool {
    if cur.outgoing != next.outgoing {
        return false;
    }
    if !cur.outgoing {
        let same_sender = match (cur.sender_id, next.sender_id) {
            (Some(a), Some(b)) => a == b,
            (None, None) => cur.sender == next.sender,
            _ => false,
        };
        if !same_sender {
            return false;
        }
    }
    cur.timestamp_secs.abs_diff(next.timestamp_secs) <= AVATAR_GROUP_GAP_SECS as u64
        && local_day_key(cur.timestamp_secs) == local_day_key(next.timestamp_secs)
}

pub(super) fn same_forward_batch(cur: &MessageInfo, next: &MessageInfo) -> bool {
    if cur.forwarded.is_none() || next.forwarded.is_none() || !continues_sender_run(cur, next) {
        return false;
    }
    match (cur.album_id, next.album_id) {
        (Some(a), Some(b)) => a == b,
        // Telegram supplies no batch ID for ordinary forwards.
        (None, None) => cur.timestamp_secs.abs_diff(next.timestamp_secs) <= 1,
        _ => false,
    }
}

pub(super) fn avatar_at(
    messages: &[MessageInfo],
    index: usize,
    unread_index: Option<usize>,
) -> bool {
    unread_index == Some(index + 1)
        || messages.get(index + 1).is_none_or(|next| {
            let cur = &messages[index];
            match (&cur.forwarded, &next.forwarded) {
                (Some(a), Some(b)) => {
                    !same_forward_batch(cur, next)
                        || a.id != b.id
                        || (a.id.is_none() && a.name != b.name)
                }
                (None, None) => !continues_sender_run(cur, next),
                _ => true,
            }
        })
}
