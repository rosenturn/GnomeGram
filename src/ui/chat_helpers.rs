use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use tokio::sync::mpsc::UnboundedSender;

use crate::tg::{DialogInfo, ReaderInfo, TgCommand};
use super::{TextureCache, load_texture_cached};


pub fn format_day_label_ru(ts: i64) -> Option<String> {
    if ts <= 0 {
        return None;
    }
    let jts = jiff::Timestamp::from_second(ts).ok()?;
    let zdt = jts.to_zoned(jiff::tz::TimeZone::system());
    let now_zdt = jiff::Timestamp::now().to_zoned(jiff::tz::TimeZone::system());

    let month_name = match zdt.month() {
        1 => "января",
        2 => "февраля",
        3 => "марта",
        4 => "апреля",
        5 => "мая",
        6 => "июня",
        7 => "июля",
        8 => "августа",
        9 => "сентября",
        10 => "октября",
        11 => "ноября",
        12 => "декабря",
        _ => return None,
    };

    if zdt.year() == now_zdt.year() {
        Some(format!("{} {}", zdt.day(), month_name))
    } else {
        Some(format!("{} {} {}", zdt.day(), month_name, zdt.year()))
    }
}

pub fn build_day_divider(label_text: &str) -> gtk::Widget {
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .halign(gtk::Align::Center)
        .margin_top(10)
        .margin_bottom(6)
        .build();

    let lbl = gtk::Label::builder()
        .label(label_text)
        .css_classes(["day-divider-pill"])
        .build();

    row.append(&lbl);
    row.upcast()
}

pub fn scroll_to_bottom(scroll: &gtk::ScrolledWindow, unlock_flag: Option<Rc<RefCell<bool>>>) {
    let scroll = scroll.clone();
    glib::timeout_add_local_once(Duration::from_millis(35), move || {
        let vadj = scroll.vadjustment();
        vadj.set_value(vadj.upper());
        if let Some(flag) = unlock_flag {
            *flag.borrow_mut() = false;
        }
    });
}

pub fn scroll_to_widget(
    scroll: &gtk::ScrolledWindow,
    container: &gtk::Box,
    target: &gtk::Widget,
    unlock_flag: Rc<RefCell<bool>>,
) {
    let scroll = scroll.clone();
    let container = container.clone();
    let target = target.clone();
    glib::timeout_add_local_once(Duration::from_millis(50), move || {
        let vadj = scroll.vadjustment();
        if let Some(bounds) = target.compute_bounds(&container) {
            let y = (bounds.y() as f64 - 16.0).max(0.0);
            vadj.set_value(y);
        } else {
            vadj.set_value(vadj.upper());
        }
        *unlock_flag.borrow_mut() = false;
    });
}

pub fn switch_draft(
    drafts: &Rc<RefCell<HashMap<i64, String>>>,
    msg_entry: &gtk::Entry,
    prev_peer_id: Option<i64>,
    next_peer_id: i64,
) {
    if prev_peer_id == Some(next_peer_id) {
        return;
    }
    let mut map = drafts.borrow_mut();
    if let Some(prev) = prev_peer_id {
        let text = msg_entry.text().to_string();
        if text.is_empty() {
            map.remove(&prev);
        } else {
            map.insert(prev, text);
        }
    }
    let restored = map.get(&next_peer_id).map(String::as_str).unwrap_or("");
    msg_entry.set_text(restored);
    msg_entry.set_position(-1);
}

pub fn build_unread_divider() -> gtk::Widget {
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .margin_top(6)
        .margin_bottom(6)
        .build();

    let left_sep = gtk::Separator::builder()
        .orientation(gtk::Orientation::Horizontal)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    let lbl = gtk::Label::builder()
        .label("Непрочитанные сообщения")
        .css_classes(["unread-divider-label"])
        .build();
    let right_sep = gtk::Separator::builder()
        .orientation(gtk::Orientation::Horizontal)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();

    row.append(&left_sep);
    row.append(&lbl);
    row.append(&right_sep);
    row.upcast()
}

fn break_long_tokens(s: &str, max_run: usize) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    let mut run = 0usize;

    for ch in s.chars() {
        if ch.is_whitespace() {
            run = 0;
            out.push(ch);
            continue;
        }
        out.push(ch);
        run += 1;
        if run >= max_run && !matches!(ch, '/' | '?' | '&' | '=' | '-' | '_' | '.') {
            out.push('\u{200B}');
            run = 0;
        }
    }

    out
}

pub fn linkify_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;

    while !rest.is_empty() {
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let start = match (next_http, next_https) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        let Some(pos) = start else {
            let wrapped = break_long_tokens(rest, 28);
            out.push_str(&glib::markup_escape_text(&wrapped));
            break;
        };

        if pos > 0 {
            let wrapped_prefix = break_long_tokens(&rest[..pos], 28);
            out.push_str(&glib::markup_escape_text(&wrapped_prefix));
        }

        let after = &rest[pos..];
        let mut end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
            .unwrap_or(after.len());

        while end > 0 {
            let last = after[..end].chars().last().unwrap_or(' ');
            if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']') {
                end -= last.len_utf8();
            } else {
                break;
            }
        }

        let url = &after[..end];
        if url.len() > 8 {
            let href_escaped = glib::markup_escape_text(url);
            let label_wrapped = break_long_tokens(url, 26);
            let label_escaped = glib::markup_escape_text(&label_wrapped);
            out.push_str(&format!("<a href=\"{href_escaped}\">{label_escaped}</a>"));
        } else {
            let wrapped_url = break_long_tokens(url, 26);
            out.push_str(&glib::markup_escape_text(&wrapped_url));
        }

        rest = &after[end..];
    }

    out
}

pub fn confirm_and_open_link(window: &adw::ApplicationWindow, uri: &str) {
    let clean_uri = uri.replace('\u{200B}', "");
    if !clean_uri.starts_with("http://") && !clean_uri.starts_with("https://") {
        return;
    }

    let dialog = adw::AlertDialog::builder()
        .heading("Открыть внешнюю ссылку?")
        .body(&format!(
            "Вы переходите по внешнему адресу:\n\n{clean_uri}\n\nОткрыть в браузере по умолчанию?"
        ))
        .build();
    dialog.add_response("cancel", "Отмена");
    dialog.add_response("open", "Открыть");
    dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let win = window.clone();
    let uri_owned = clean_uri;
    dialog.choose(Some(window), gio::Cancellable::NONE, move |resp| {
        if resp == "open" {
            let launcher = gtk::UriLauncher::new(&uri_owned);
            launcher.launch(Some(&win), gio::Cancellable::NONE, |_| {});
        }
    });
}

pub fn show_readers_dialog(
    window: &adw::ApplicationWindow,
    texture_cache: &TextureCache,
    cmd_tx: &UnboundedSender<TgCommand>,
    readers: Vec<ReaderInfo>,
) {
    let dialog = adw::Dialog::builder()
        .title("Прочитали сообщение")
        .content_width(340)
        .content_height(380)
        .build();

    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .margin_top(12)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .build();

    if readers.is_empty() {
        let empty_row = adw::ActionRow::builder()
            .title("Нет данных о прочитавших")
            .build();
        list.append(&empty_row);
    } else {
        for r in readers {
            let av = adw::Avatar::builder()
                .size(34)
                .text(&r.name)
                .show_initials(true)
                .build();
            if let Some(path) = &r.avatar_path {
                if let Some(tex) = load_texture_cached(texture_cache, path) {
                    av.set_custom_image(Some(&tex));
                }
            }
            let row = adw::ActionRow::builder()
                .title(&r.name)
                .activatable(true)
                .use_markup(false)
                .build();
            row.add_prefix(&av);

            let cmd_tx = cmd_tx.clone();
            let dialog_clone = dialog.clone();
            let uid = r.user_id;
            row.connect_activated(move |_| {
                dialog_clone.close();
                let _ = cmd_tx.send(TgCommand::LoadProfile {
                    peer_id: Some(uid),
                    in_sidebar: false,
                });
            });
            list.append(&row);
        }
    }

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&scroll));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(window));
}

pub fn show_forward_dialog(
    window: &adw::ApplicationWindow,
    texture_cache: &TextureCache,
    cmd_tx: &UnboundedSender<TgCommand>,
    from_peer_id: i64,
    targets: &[DialogInfo],
    msg_ids: Vec<i32>,
) {
    let dialog = adw::Dialog::builder()
        .title("Переслать в чат")
        .content_width(360)
        .content_height(460)
        .build();

    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .margin_top(12)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .build();

    for d in targets {
        let av = adw::Avatar::builder()
            .size(32)
            .text(&d.title)
            .show_initials(!d.is_saved_messages)
            .build();
        if d.is_saved_messages {
            av.set_icon_name(Some("user-bookmarks-symbolic"));
        } else if let Some(path) = &d.avatar_path {
            if let Some(tex) = load_texture_cached(texture_cache, path) {
                av.set_custom_image(Some(&tex));
            }
        }

        let row = adw::ActionRow::builder()
            .title(&d.title)
            .activatable(true)
            .use_markup(false)
            .build();
        row.add_prefix(&av);

        let cmd_tx = cmd_tx.clone();
        let dialog_clone = dialog.clone();
        let to_peer_id = d.peer_id;
        let ids = msg_ids.clone();
        row.connect_activated(move |_| {
            let _ = cmd_tx.send(TgCommand::ForwardMessages {
                from_peer_id,
                to_peer_id,
                msg_ids: ids.clone(),
            });
            dialog_clone.close();
        });

        list.append(&row);
    }

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&scroll));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(window));
}
