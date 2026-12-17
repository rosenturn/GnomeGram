use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use tokio::sync::mpsc::UnboundedSender;

use super::chat_helpers::{
    build_day_divider, build_unread_divider, confirm_and_open_link, format_day_label_ru,
    linkify_markup, scroll_to_bottom, scroll_to_widget, show_forward_dialog, show_readers_dialog,
    switch_draft,
};
use super::profile_dialog::{ProfileDialogHandle, build_profile_view};
use super::settings_dialog::{AppSettings, FolderLayout};
use super::{TextureCache, load_texture_cached};
use crate::tg::{
    ChatFolderInfo, CommonChatInfo, DialogInfo, MessageInfo, MessageStatus, ProfileInfo,
    ReaderInfo, TgCommand, local_day_key, now_hhmm, now_unix_secs,
};

const MAX_SIDEBAR_PROFILE_WIDTH: i32 = 360;
const MESSAGE_AVATAR_SIZE: i32 = 36;
const AVATAR_GROUP_GAP_SECS: i64 = 180;

struct MsgWidgetEntry {
    check_btn: gtk::CheckButton,
    receipt: Option<(gtk::Label, gtk::Label)>,
    sending_icon: Option<adw::Spinner>,
    failed_icon: Option<gtk::Image>,
    readers_btn: Option<gtk::Button>,
    readers_box: Option<gtk::Box>,
    outgoing: bool,
}

fn populate_readers_strip(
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
            if let Some(tex) = load_texture_cached(texture_cache, path) {
                av.set_custom_image(Some(&tex));
            }
        }
        readers_box.append(&av);
    }

    if readers.len() > 4 {
        let plus_lbl = gtk::Label::builder()
            .margin_start(5)
            .label(&format!("+{}", readers.len() - 4))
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

fn apply_message_status_ui(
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

fn build_dialog_row_widget(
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
        if let Some(tex) = load_texture_cached(texture_cache, path) {
            avatar.set_custom_image(Some(&tex));
        }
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
        .label(&d.unread_count.to_string())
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

fn continues_sender_run(cur: &MessageInfo, next: &MessageInfo) -> bool {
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

fn same_forward_batch(cur: &MessageInfo, next: &MessageInfo) -> bool {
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

fn avatar_at(messages: &[MessageInfo], index: usize, unread_index: Option<usize>) -> bool {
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

pub struct ChatView {
    pub widget: adw::NavigationSplitView,
    pub player: Rc<super::media::audio::Player>,
    pub connection_indicator: gtk::Button,
    pub offline_history: RefCell<Option<crate::tg::History>>,
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    cmd_tx: UnboundedSender<TgCommand>,
    texture_cache: TextureCache,
    settings: Rc<RefCell<AppSettings>>,
    my_avatar: adw::Avatar,
    my_profile_state: Rc<RefCell<Option<ProfileInfo>>>,
    chat_search_btn: gtk::ToggleButton,
    chat_search_bar: gtk::SearchBar,
    chat_search_entry: gtk::SearchEntry,
    folders_left_scroll: gtk::ScrolledWindow,
    folders_left_box: gtk::Box,
    folders_left_sep: gtk::Separator,
    folders_top_scroll: gtk::ScrolledWindow,
    folders_top_box: gtk::Box,
    folders_top_sep: gtk::Separator,
    sidebar_list: gtk::ListBox,
    chat_title: adw::WindowTitle,
    msg_search_btn: gtk::ToggleButton,
    msg_search_bar: gtk::SearchBar,
    msg_search_entry: gtk::SearchEntry,
    search_results_list: gtk::ListBox,
    search_status_label: gtk::Label,
    side_profile_btn: gtk::ToggleButton,
    chat_paned: gtk::Paned,
    right_panel_container: gtk::Box,
    right_panel_wanted: Rc<RefCell<bool>>,
    is_wide_mode: Rc<RefCell<bool>>,
    side_request: RefCell<Option<std::sync::Arc<i64>>>,
    side_profile_handle: Rc<RefCell<Option<ProfileDialogHandle>>>,
    reply_bar: gtk::Box,
    reply_label: gtk::Label,
    reply_to: Rc<RefCell<Option<(i32, String)>>>,
    selection_bar: gtk::Box,
    selection_label: gtk::Label,
    selection_mode: Rc<RefCell<bool>>,
    selected_ids: Rc<RefCell<HashSet<i32>>>,
    input_bar: gtk::Box,
    msg_entry: gtk::Entry,
    messages_container: gtk::Box,
    messages_box: gtk::Box,
    messages_scroll: gtk::ScrolledWindow,
    content_stack: gtk::Stack,
    latest: gtk::Button,
    opening_source: std::cell::Cell<bool>,
    older_spinner: adw::Spinner,
    active_peer_id: Rc<RefCell<Option<i64>>>,
    active_folder_id: Rc<RefCell<i32>>,
    folders_state: Rc<RefCell<Vec<ChatFolderInfo>>>,
    oldest_msg_id: Rc<RefCell<Option<i32>>>,
    next_local_id: Rc<RefCell<i32>>,
    is_loading_older: Rc<RefCell<bool>>,
    has_more_older: Rc<RefCell<bool>>,
    drafts: Rc<RefCell<HashMap<i64, String>>>,
    dialogs_state: Rc<RefCell<Vec<DialogInfo>>>,
    dialog_rows: Rc<RefCell<HashMap<i64, gtk::ListBoxRow>>>,
    dialog_previews: Rc<RefCell<HashMap<i64, gtk::Label>>>,
    unread_badges: Rc<RefCell<HashMap<i64, (i32, gtk::Label)>>>,
    avatars_map: Rc<RefCell<HashMap<i64, adw::Avatar>>>,
    msg_avatars_map: Rc<RefCell<HashMap<i64, Vec<adw::Avatar>>>>,
    msg_widgets: Rc<RefCell<HashMap<i32, MsgWidgetEntry>>>,

    current_messages_cache: Rc<RefCell<Vec<MessageInfo>>>,
    current_is_group: Rc<RefCell<bool>>,
    current_unread_after_id: Rc<RefCell<Option<i32>>>,
}

impl ChatView {
    pub fn new(
        window: adw::ApplicationWindow,
        toast_overlay: adw::ToastOverlay,
        cmd_tx: UnboundedSender<TgCommand>,
        on_open_settings: Rc<dyn Fn()>,
        on_open_my_profile: Rc<dyn Fn()>,
        texture_cache: TextureCache,
        settings: Rc<RefCell<AppSettings>>,
    ) -> Rc<Self> {
        let active_peer_id: Rc<RefCell<Option<i64>>> = Rc::new(RefCell::new(None));
        let active_folder_id: Rc<RefCell<i32>> = Rc::new(RefCell::new(0));
        let folders_state: Rc<RefCell<Vec<ChatFolderInfo>>> = Rc::new(RefCell::new(Vec::new()));
        let oldest_msg_id: Rc<RefCell<Option<i32>>> = Rc::new(RefCell::new(None));
        let next_local_id: Rc<RefCell<i32>> = Rc::new(RefCell::new(-1));
        let is_loading_older: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let has_more_older: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let right_panel_wanted: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let is_wide_mode: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let side_profile_handle: Rc<RefCell<Option<ProfileDialogHandle>>> =
            Rc::new(RefCell::new(None));
        let reply_to: Rc<RefCell<Option<(i32, String)>>> = Rc::new(RefCell::new(None));
        let selection_mode: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let selected_ids: Rc<RefCell<HashSet<i32>>> = Rc::new(RefCell::new(HashSet::new()));
        let drafts: Rc<RefCell<HashMap<i64, String>>> = Rc::new(RefCell::new(HashMap::new()));
        let dialogs_state: Rc<RefCell<Vec<DialogInfo>>> = Rc::new(RefCell::new(Vec::new()));
        let dialog_rows: Rc<RefCell<HashMap<i64, gtk::ListBoxRow>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let dialog_previews: Rc<RefCell<HashMap<i64, gtk::Label>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let unread_badges: Rc<RefCell<HashMap<i64, (i32, gtk::Label)>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let avatars_map: Rc<RefCell<HashMap<i64, adw::Avatar>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let msg_avatars_map: Rc<RefCell<HashMap<i64, Vec<adw::Avatar>>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let msg_widgets: Rc<RefCell<HashMap<i32, MsgWidgetEntry>>> =
            Rc::new(RefCell::new(HashMap::new()));

        let my_profile_state: Rc<RefCell<Option<ProfileInfo>>> = Rc::new(RefCell::new(None));
        let current_messages_cache: Rc<RefCell<Vec<MessageInfo>>> =
            Rc::new(RefCell::new(Vec::new()));
        let current_is_group: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let current_unread_after_id: Rc<RefCell<Option<i32>>> = Rc::new(RefCell::new(None));

        let my_avatar = adw::Avatar::builder()
            .size(28)
            .text("Вы")
            .show_initials(true)
            .build();

        let my_profile_btn = gtk::Button::builder()
            .child(&my_avatar)
            .css_classes(["flat", "circular"])
            .tooltip_text("Мой профиль")
            .build();
        my_profile_btn.connect_clicked(move |_| on_open_my_profile());

        let menu = gtk::gio::Menu::new();
        menu.append(Some("_Настройки"), Some("win.preferences"));
        menu.append(Some("_Комбинации клавиш"), Some("win.shortcuts"));
        menu.append(Some("_О приложении Gnomegram"), Some("win.about"));
        let menu_btn = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Главное меню")
            .primary(true)
            .menu_model(&menu)
            .build();
        let preferences = gtk::gio::SimpleAction::new("preferences", None);
        let settings_cb = on_open_settings.clone();
        preferences.connect_activate(move |_, _| settings_cb());
        window.add_action(&preferences);
        let shortcuts = gtk::gio::SimpleAction::new("shortcuts", None);
        let parent = window.downgrade();
        shortcuts.connect_activate(move |_, _| {
            if let Some(window) = parent.upgrade() {
                let dialog = adw::ShortcutsDialog::new();
                let section = adw::ShortcutsSection::new(Some("Общие"));
                for (title, key) in [
                    ("Поиск", "<Control>f"),
                    ("Настройки", "<Control>comma"),
                    ("Главное меню", "F10"),
                    ("Комбинации клавиш", "<Control>question"),
                    ("Заблокировать, если задан пароль", "<Control>l"),
                ] {
                    section.add(adw::ShortcutsItem::new(title, key));
                }
                dialog.add(section);
                dialog.present(Some(&window));
            }
        });
        window.add_action(&shortcuts);
        let about = gtk::gio::SimpleAction::new("about", None);
        let parent = window.downgrade();
        about.connect_activate(move |_, _| {
            if let Some(window) = parent.upgrade() {
                adw::AboutDialog::builder()
                    .application_name("Gnomegram")
                    .version(env!("CARGO_PKG_VERSION"))
                    .comments("Клиент Telegram для GNOME")
                    .build()
                    .present(Some(&window));
            }
        });
        window.add_action(&about);

        let chat_search_btn = gtk::ToggleButton::builder()
            .icon_name("system-search-symbolic")
            .tooltip_text("Поиск по чатам")
            .build();

        let sidebar_header = adw::HeaderBar::new();
        sidebar_header.pack_start(&my_profile_btn);
        let connection_indicator = gtk::Button::builder()
            .icon_name("network-offline-symbolic")
            .css_classes(["flat", "warning"])
            .visible(false)
            .build();
        connection_indicator.connect_clicked(move |_| on_open_settings());
        sidebar_header.pack_start(&connection_indicator);
        sidebar_header.pack_end(&menu_btn);
        sidebar_header.pack_end(&chat_search_btn);

        let chat_search_entry = gtk::SearchEntry::builder()
            .placeholder_text("Поиск по чатам")
            .hexpand(true)
            .build();
        let chat_search_bar = gtk::SearchBar::builder()
            .child(&chat_search_entry)
            .show_close_button(true)
            .search_mode_enabled(false)
            .build();
        chat_search_bar.connect_entry(&chat_search_entry);

        let folders_left_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(4)
            .margin_end(4)
            .build();

        let folders_left_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .width_request(76)
            .visible(false)
            .child(&folders_left_box)
            .build();

        let folders_left_sep = gtk::Separator::builder()
            .orientation(gtk::Orientation::Vertical)
            .visible(false)
            .build();

        let folders_top_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(4)
            .margin_top(4)
            .margin_bottom(4)
            .margin_start(8)
            .margin_end(8)
            .build();

        let folders_top_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .visible(false)
            .child(&folders_top_box)
            .build();

        let folders_top_sep = gtk::Separator::builder()
            .orientation(gtk::Orientation::Horizontal)
            .visible(false)
            .build();

        let sidebar_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .css_classes(["navigation-sidebar"])
            .build();

        let empty_list = gtk::Label::builder()
            .label("Нет чатов")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .margin_top(24)
            .margin_start(12)
            .margin_end(12)
            .css_classes(["dim-label"])
            .build();
        sidebar_list.set_placeholder(Some(&empty_list));
        let hint = empty_list.clone();
        chat_search_entry.connect_search_changed(move |entry| {
            hint.set_label(if entry.text().trim().is_empty() {
                "Нет чатов"
            } else {
                "Чаты не найдены"
            });
        });
        let sidebar_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .hexpand(true)
            .child(&sidebar_list)
            .build();

        let chats_column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();
        let player = super::media::audio::Player::new();
        chats_column.append(&player.bar);
        chats_column.append(&sidebar_scroll);

        let sidebar_body = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .vexpand(true)
            .build();
        sidebar_body.append(&folders_left_scroll);
        sidebar_body.append(&folders_left_sep);
        sidebar_body.append(&chats_column);

        let sidebar_toolbar = adw::ToolbarView::new();
        sidebar_toolbar.add_top_bar(&sidebar_header);
        sidebar_toolbar.add_top_bar(&chat_search_bar);
        sidebar_toolbar.add_top_bar(&folders_top_scroll);
        sidebar_toolbar.add_top_bar(&folders_top_sep);
        sidebar_toolbar.set_content(Some(&sidebar_body));

        let sidebar_page = adw::NavigationPage::builder()
            .title("Чаты")
            .child(&sidebar_toolbar)
            .build();

        let chat_title = adw::WindowTitle::new("Gnomegram", "");
        let chat_title_btn = gtk::Button::builder()
            .child(&chat_title)
            .css_classes(["flat"])
            .tooltip_text("Открыть профиль")
            .build();
        {
            let cmd_tx = cmd_tx.clone();
            let active_peer_id = Rc::clone(&active_peer_id);
            chat_title_btn.connect_clicked(move |_| {
                if let Some(peer_id) = *active_peer_id.borrow() {
                    let _ = cmd_tx.send(TgCommand::LoadProfile {
                        peer_id: Some(peer_id),
                        in_sidebar: false,
                    });
                }
            });
        }

        let msg_search_btn = gtk::ToggleButton::builder()
            .icon_name("system-search-symbolic")
            .tooltip_text("Поиск сообщений в чате")
            .build();

        let side_profile_btn = gtk::ToggleButton::builder()
            .icon_name("dialog-information-symbolic")
            .tooltip_text("Боковая панель профиля")
            .build();

        let content_header = adw::HeaderBar::builder()
            .title_widget(&chat_title_btn)
            .build();
        content_header.pack_end(&side_profile_btn);
        content_header.pack_end(&msg_search_btn);
        let compact_indicator = gtk::Button::from_icon_name("network-offline-symbolic");
        compact_indicator.add_css_class("warning");
        connection_indicator
            .bind_property("tooltip-text", &compact_indicator, "tooltip-text")
            .sync_create()
            .build();
        let indicator = connection_indicator.clone();
        compact_indicator.connect_clicked(move |_| indicator.emit_clicked());
        content_header.pack_start(&compact_indicator);

        let msg_search_entry = gtk::SearchEntry::builder()
            .placeholder_text("Поиск в чате")
            .hexpand(true)
            .build();
        let msg_search_bar = gtk::SearchBar::builder()
            .child(&msg_search_entry)
            .show_close_button(true)
            .build();
        msg_search_bar.connect_entry(&msg_search_entry);

        let older_spinner = adw::Spinner::builder()
            .width_request(24)
            .height_request(24)
            .halign(gtk::Align::Center)
            .margin_top(8)
            .visible(false)
            .build();

        let messages_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(16)
            .margin_end(16)
            .build();

        let messages_container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        messages_container.append(&older_spinner);
        let clamp = |child: &gtk::Box| {
            adw::Clamp::builder()
                .maximum_size(800)
                .tightening_threshold(600)
                .child(child)
                .build()
        };
        messages_container.append(&clamp(&messages_box));
        let latest = gtk::Button::builder()
            .label("К последним сообщениям")
            .halign(gtk::Align::Center)
            .visible(false)
            .build();
        messages_container.append(&latest);

        let messages_scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&messages_container)
            .build();

        let loading_spinner = adw::Spinner::builder()
            .width_request(36)
            .height_request(36)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();

        let search_status_label = gtk::Label::builder()
            .label("Введите текст и нажмите Enter")
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .justify(gtk::Justification::Center)
            .margin_start(16)
            .margin_end(16)
            .css_classes(["dim-label"])
            .margin_top(12)
            .margin_bottom(8)
            .build();
        let search_results_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .margin_start(16)
            .margin_end(16)
            .margin_bottom(16)
            .build();
        let search_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        search_box.append(&search_status_label);
        search_box.append(&search_results_list);

        let search_scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp(&search_box))
            .build();

        let content_stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .vexpand(true)
            .build();
        content_stack.add_named(&messages_scroll, Some("messages"));
        content_stack.add_named(&loading_spinner, Some("loading"));
        content_stack.add_named(&search_scroll, Some("search"));
        let empty = adw::StatusPage::builder()
            .icon_name("chat-message-new-symbolic")
            .title("Выберите чат")
            .description("Откройте переписку из списка или найдите её через поиск")
            .build();
        content_stack.add_named(&empty, Some("empty"));
        content_stack.set_visible_child_name("empty");
        let search = msg_search_btn.clone();
        let profile = side_profile_btn.clone();
        let update_actions = move |stack: &gtk::Stack| {
            let active = stack.visible_child_name().as_deref() != Some("empty");
            chat_title_btn.set_sensitive(active);
            search.set_visible(active);
            profile.set_visible(active);
        };
        update_actions(&content_stack);
        content_stack.connect_visible_child_name_notify(update_actions);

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
            .spacing(8)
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
            .spacing(8)
            .margin_top(8)
            .margin_bottom(8)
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
            .spacing(8)
            .margin_top(8)
            .margin_bottom(8)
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

        let chat_main_column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();
        chat_main_column.append(&content_stack);
        chat_main_column.append(&clamp(&bottom_area));

        let right_panel_container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .width_request(260)
            .visible(false)
            .build();

        let chat_paned = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&chat_main_column)
            .end_child(&right_panel_container)
            .resize_start_child(true)
            .resize_end_child(false)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .vexpand(true)
            .hexpand(true)
            .build();

        chat_paned.connect_position_notify(|p| {
            let total = p.width();
            if total > MAX_SIDEBAR_PROFILE_WIDTH {
                let min_pos = total - MAX_SIDEBAR_PROFILE_WIDTH;
                if p.position() < min_pos {
                    p.set_position(min_pos);
                }
            }
        });

        let content_toolbar = adw::ToolbarView::new();
        content_toolbar.add_top_bar(&content_header);
        content_toolbar.add_top_bar(&msg_search_bar);
        content_toolbar.set_content(Some(&chat_paned));

        let content_page = adw::NavigationPage::builder()
            .title("Чат")
            .child(&content_toolbar)
            .build();

        let split_view = adw::NavigationSplitView::builder()
            .sidebar(&sidebar_page)
            .content(&content_page)
            .min_sidebar_width(280.0)
            .max_sidebar_width(420.0)
            .build();

        let indicator = connection_indicator.clone();
        let compact = compact_indicator.clone();
        split_view.connect_collapsed_notify(move |view| {
            compact.set_visible(view.is_collapsed() && indicator.is_visible());
        });
        compact_indicator.set_visible(false);
        let split = split_view.downgrade();
        connection_indicator.connect_visible_notify(move |button| {
            compact_indicator.set_visible(
                button.is_visible() && split.upgrade().is_some_and(|view| view.is_collapsed()),
            );
        });

        let this = Rc::new(Self {
            widget: split_view,
            player,
            connection_indicator,
            offline_history: RefCell::new(None),
            window,
            toast_overlay,
            cmd_tx,
            texture_cache,
            settings,
            my_avatar,
            my_profile_state,
            chat_search_btn,
            chat_search_bar,
            chat_search_entry,
            folders_left_scroll,
            folders_left_box,
            folders_left_sep,
            folders_top_scroll,
            folders_top_box,
            folders_top_sep,
            sidebar_list,
            chat_title,
            msg_search_btn,
            msg_search_bar,
            msg_search_entry,
            search_results_list,
            search_status_label,
            side_profile_btn,
            chat_paned,
            right_panel_container,
            right_panel_wanted,
            is_wide_mode,
            side_request: RefCell::new(None),
            side_profile_handle,
            reply_bar,
            reply_label,
            reply_to,
            selection_bar,
            selection_label,
            selection_mode,
            selected_ids,
            input_bar,
            msg_entry,
            messages_container,
            messages_box,
            messages_scroll,
            content_stack,
            latest,
            opening_source: std::cell::Cell::new(false),
            older_spinner,
            active_peer_id,
            active_folder_id,
            folders_state,
            oldest_msg_id,
            next_local_id,
            is_loading_older,
            has_more_older,
            drafts,
            dialogs_state,
            dialog_rows,
            dialog_previews,
            unread_badges,
            avatars_map,
            msg_avatars_map,
            msg_widgets,

            current_messages_cache,
            current_is_group,
            current_unread_after_id,
        });

        let weak = Rc::downgrade(&this);
        this.player.source.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade()
                && let Some((peer, id)) = view.player.current()
            {
                super::media::viewer::close_all(&view.window);
                view.widget.set_show_content(true);
                view.load_at(peer, Some(id));
            }
        });

        let find = gtk::gio::SimpleAction::new("find", None);
        let view = Rc::downgrade(&this);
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
                let view = Rc::downgrade(&this);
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
            let me = Rc::clone(&this);
            this.chat_search_btn.connect_toggled(move |btn| {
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
            let me = Rc::clone(&this);
            this.chat_search_bar
                .connect_search_mode_enabled_notify(move |bar| {
                    if !bar.is_search_mode() {
                        me.chat_search_btn.set_active(false);
                        me.chat_search_entry.set_text("");
                        me.apply_folder_filter();
                    }
                });
        }

        {
            let me = Rc::clone(&this);
            let keys = gtk::EventControllerKey::new();
            let weak = Rc::downgrade(&this);
            keys.connect_key_pressed(move |_, key, _, _| {
                if key == gtk::gdk::Key::Escape {
                    if let Some(view) = weak.upgrade() {
                        if view.reply_bar.is_visible() {
                            view.clear_reply();
                            return glib::Propagation::Stop;
                        }
                    }
                }
                glib::Propagation::Proceed
            });
            this.msg_entry.add_controller(keys);
            cancel_reply_btn.connect_clicked(move |_| me.clear_reply());
        }
        {
            let me = Rc::clone(&this);
            sel_cancel_btn.connect_clicked(move |_| me.exit_selection_mode());
        }
        {
            let me = Rc::clone(&this);
            sel_delete_btn.connect_clicked(move |_| {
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
            let me = Rc::clone(&this);
            sel_forward_btn.connect_clicked(move |_| {
                let ids: Vec<i32> = me
                    .selected_ids
                    .borrow()
                    .iter()
                    .copied()
                    .filter(|&id| id > 0)
                    .collect();
                if !ids.is_empty() {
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
                            ids,
                        );
                    }
                }
                me.exit_selection_mode();
            });
        }

        {
            let me = Rc::clone(&this);
            this.chat_search_entry.connect_search_changed(move |_| {
                me.apply_folder_filter();
            });
        }

        {
            let me = Rc::clone(&this);
            this.msg_search_btn.connect_toggled(move |btn| {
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
            let me = Rc::clone(&this);
            this.msg_search_bar
                .connect_search_mode_enabled_notify(move |bar| {
                    if !bar.is_search_mode() {
                        me.msg_search_btn.set_active(false);
                        me.content_stack.set_visible_child_name("messages");
                    }
                });
        }
        {
            let me = Rc::clone(&this);
            this.msg_search_entry.connect_activate(move |entry| {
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
            let me = Rc::clone(&this);
            this.msg_search_entry.connect_changed(move |_| {
                if me.content_stack.visible_child_name().as_deref() == Some("search") {
                    me.content_stack.set_visible_child_name("messages");
                }
            });
        }

        {
            let me = Rc::clone(&this);
            this.side_profile_btn.connect_toggled(move |btn| {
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
            let me = Rc::clone(&this);
            this.window.connect_default_width_notify(move |_| {
                me.rerender_current_messages();
            });
        }
        {
            let me = Rc::clone(&this);
            this.messages_scroll
                .connect_notify_local(Some("width"), move |_, _| {
                    me.rerender_current_messages();
                });
        }

        {
            let me = Rc::clone(&this);
            this.messages_scroll
                .vadjustment()
                .connect_value_changed(move |vadj| {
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
            let me = Rc::clone(&this);
            let weak = Rc::downgrade(&this);
            this.latest.connect_clicked(move |_| {
                if let Some(view) = weak.upgrade() {
                    let current = *view.active_peer_id.borrow();
                    if let Some(id) = current {
                        view.load_at(id, None);
                    }
                }
            });
            let split = this.widget.clone();
            this.sidebar_list
                .connect_row_activated(move |_, _| split.set_show_content(true));
            this.sidebar_list.connect_row_selected(move |_, row| {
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
                        let messages = history.messages(dialog.peer_id);
                        me.set_messages(
                            None,
                            dialog.peer_id,
                            dialog.is_group,
                            false,
                            messages,
                            false,
                            None,
                        );
                        return;
                    }

                    let mut current_unread = dialog.unread_count;
                    if let Some((count, badge)) =
                        me.unread_badges.borrow_mut().get_mut(&dialog.peer_id)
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
                    if prev_id != Some(dialog.peer_id)
                        || me.current_messages_cache.borrow().is_empty()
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
            let me = Rc::clone(&this);
            send_btn.connect_clicked(move |_| me.send_current_message());
        }
        {
            let me = Rc::clone(&this);
            this.msg_entry
                .connect_activate(move |_| me.send_current_message());
        }

        let weak = Rc::downgrade(&this);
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
        this
    }

    fn set_dialog_preview_text(&self, peer_id: i64, preview: &str) {
        if let Some(lbl) = self.dialog_previews.borrow().get(&peer_id) {
            lbl.set_label(preview);
        }
    }

    fn is_saved_messages_active(&self) -> bool {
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

    fn populate_messages_list(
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
            if let Some(day) = cur_day {
                if prev_day_key != Some(day) {
                    if let Some(label_text) = format_day_label_ru(msg.timestamp_secs) {
                        self.messages_box.append(&build_day_divider(&label_text));
                    }
                    prev_day_key = Some(day);
                }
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

        self.recompute_receipts();
        unread_divider
    }

    fn rerender_current_messages(self: &Rc<Self>) {
        let msgs = self.current_messages_cache.borrow().clone();
        if msgs.is_empty() {
            return;
        }
        let is_group = *self.current_is_group.borrow();
        let unread_after = *self.current_unread_after_id.borrow();
        let _ = self.populate_messages_list(&msgs, is_group, unread_after);
    }

    fn supports_receipts(&self) -> bool {
        let peer = *self.active_peer_id.borrow();
        !self.is_saved_messages_active()
            && !self
                .dialogs_state
                .borrow()
                .iter()
                .any(|d| Some(d.peer_id) == peer && (d.is_bot || (d.is_channel && !d.is_group)))
    }

    // A read update can arrive before the local send has its server ID.
    fn sync_read_position(&self) {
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
            {
                m.readers.push(ReaderInfo {
                    user_id: d.peer_id,
                    name: d.title.clone(),
                    avatar_path: d.avatar_path.clone(),
                });
            }
        }
    }

    fn recompute_receipts(self: &Rc<Self>) {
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
                if let Some((_, caption)) = &entry.receipt {
                    if let Some(footer) = caption.parent() {
                        footer.set_visible(caption.get_visible() || !latest.is_empty());
                    }
                }
                apply_message_status_ui(entry, msg.status, &latest, None, &self.texture_cache);
            }
        }
    }
    fn refresh_group_readers(&self, peer_id: i64) {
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
        peer_id: i64,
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

    fn send_current_message(self: &Rc<Self>) {
        let text = self.msg_entry.text().to_string();
        if text.trim().is_empty() {
            return;
        }
        let Some(peer_id) = *self.active_peer_id.borrow() else {
            return;
        };

        self.drafts.borrow_mut().remove(&peer_id);
        self.msg_entry.set_text("");

        let local_id = {
            let mut n = self.next_local_id.borrow_mut();
            let id = *n;
            *n -= 1;
            id
        };

        let reply_data = self.reply_to.borrow().clone();
        self.clear_reply();

        let pending = MessageInfo {
            audio: None,
            attachment: None,
            expires_at: None,
            id: local_id,
            sender_id: None,
            sender: "Вы".to_string(),
            text: text.clone(),
            timestamp: now_hhmm(),
            timestamp_secs: now_unix_secs(),
            outgoing: true,
            status: MessageStatus::Sending,
            readers: Vec::new(),
            reply_to_id: reply_data.as_ref().map(|(id, _)| *id),
            reply_preview: reply_data.as_ref().map(|(_, p)| p.clone()),
            sender_avatar_path: None,
            source: None,
            album_id: None,
            forwarded: None,
        };

        self.current_messages_cache.borrow_mut().push(pending);
        self.rerender_current_messages();
        scroll_to_bottom(&self.messages_scroll, None);

        let preview = text.replace('\n', " ");
        self.set_dialog_preview_text(peer_id, &preview);

        let _ = self.cmd_tx.send(TgCommand::SendMessage {
            peer_id,
            local_id,
            text,
            reply_to_id: reply_data.map(|(id, _)| id),
        });
    }

    fn set_reply(&self, msg_id: i32, sender: &str, text: &str) {
        let preview = crate::message_text::reply_preview(sender, text);
        self.reply_label.set_label(&preview);
        *self.reply_to.borrow_mut() = Some((msg_id, preview));
        self.reply_bar.set_visible(true);
        self.msg_entry.grab_focus();
    }

    fn clear_reply(&self) {
        *self.reply_to.borrow_mut() = None;
        self.reply_bar.set_visible(false);
    }

    fn enter_selection_mode(&self, initial_id: i32) {
        *self.selection_mode.borrow_mut() = true;
        self.selected_ids.borrow_mut().clear();
        if initial_id > 0 {
            self.selected_ids.borrow_mut().insert(initial_id);
        }

        for (&id, entry) in self.msg_widgets.borrow().iter() {
            entry.check_btn.set_visible(id > 0);
            entry.check_btn.set_active(id == initial_id);
        }

        self.selection_bar.set_visible(true);
        self.input_bar.set_visible(false);
        self.update_selection_label();
    }

    fn exit_selection_mode(&self) {
        *self.selection_mode.borrow_mut() = false;
        self.selected_ids.borrow_mut().clear();
        for entry in self.msg_widgets.borrow().values() {
            entry.check_btn.set_visible(false);
            entry.check_btn.set_active(false);
        }
        self.selection_bar.set_visible(false);

        let can_send = self
            .active_peer_id
            .borrow()
            .and_then(|pid| {
                self.dialogs_state
                    .borrow()
                    .iter()
                    .find(|d| d.peer_id == pid)
                    .map(|d| d.can_send)
            })
            .unwrap_or(true);
        self.input_bar.set_visible(can_send);
    }

    fn update_selection_label(&self) {
        let count = self.selected_ids.borrow().len();
        self.selection_label.set_label(&format!("Выбрано: {count}"));
    }

    pub fn set_wide_mode(&self, wide: bool) {
        *self.is_wide_mode.borrow_mut() = wide;
        let show =
            wide && *self.right_panel_wanted.borrow() && self.active_peer_id.borrow().is_some();
        if !show {
            self.clear_side_profile();
        }
        self.right_panel_container.set_visible(show);
        if show {
            if let Some(peer_id) = *self.active_peer_id.borrow() {
                let _ = self.cmd_tx.send(TgCommand::LoadProfile {
                    peer_id: Some(peer_id),
                    in_sidebar: true,
                });
            }
        }
    }

    fn clear_side_profile(&self) {
        self.side_request.take();
        self.side_profile_handle.take();
        while let Some(c) = self.right_panel_container.first_child() {
            self.right_panel_container.remove(&c);
        }
    }

    pub fn start_side_profile(&self, request: std::sync::Arc<i64>, name: &str) {
        if !*self.is_wide_mode.borrow()
            || !*self.right_panel_wanted.borrow()
            || *self.active_peer_id.borrow() != Some(*request)
        {
            return;
        }
        self.clear_side_profile();
        self.side_request.replace(Some(request));
        let view = super::profile_dialog::loading_view(name);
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

        let this = Rc::clone(self);
        let on_open_chat: Rc<dyn Fn(i64, String)> = Rc::new(move |pid, title| {
            this.open_chat_by_id(pid, Some(&title));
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

    pub fn set_side_common_chats(&self, peer_id: i64, chats: Vec<CommonChatInfo>) {
        if let Some(h) = self.side_profile_handle.borrow().as_ref() {
            if h.peer_id == peer_id {
                h.set_common_chats(chats);
            }
        }
    }

    pub fn set_search_results(
        self: &Rc<Self>,
        peer_id: i64,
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
                    .subtitle(&m.preview().replace('\n', " "))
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

    fn rebuild_folder_bars(self: &Rc<Self>) {
        let folders = self.folders_state.borrow().clone();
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

        for folder in &folders {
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
                        .label(&unread_chats.to_string())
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

                let me = Rc::clone(self);
                let fid = folder.id;
                btn.connect_clicked(move |_| {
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
                        .label(&unread_chats.to_string())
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

                let me = Rc::clone(self);
                let fid = folder.id;
                btn.connect_clicked(move |_| {
                    *me.active_folder_id.borrow_mut() = fid;
                    me.rebuild_folder_bars();
                    me.apply_folder_filter();
                });

                self.folders_top_box.append(&btn);
            }
        }
    }

    fn apply_folder_filter(&self) {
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

    pub fn is_peer_muted(&self, peer_id: i64) -> bool {
        self.dialogs_state
            .borrow()
            .iter()
            .find(|d| d.peer_id == peer_id)
            .map(|d| d.is_muted)
            .unwrap_or(false)
    }

    pub fn set_peer_muted(self: &Rc<Self>, peer_id: i64, is_muted: bool) {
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
        if let Some(h) = self.side_profile_handle.borrow().as_ref() {
            if h.peer_id == peer_id {
                h.set_muted(is_muted);
            }
        }
        self.rebuild_folder_bars();
        self.apply_folder_filter();
    }

    pub fn open_chat_by_id(&self, peer_id: i64, fallback_title: Option<&str>) {
        let maybe_idx = self
            .dialogs_state
            .borrow()
            .iter()
            .position(|d| d.peer_id == peer_id);

        if let Some(idx) = maybe_idx {
            if let Some(row) = self.sidebar_list.row_at_index(idx as i32) {
                row.set_visible(true);
                self.sidebar_list.select_row(Some(&row));
                self.widget.set_show_content(true);
                return;
            }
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
            if let Some(tex) = load_texture_cached(&self.texture_cache, path) {
                self.my_avatar.set_custom_image(Some(&tex));
            }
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
        if let Some(id) = active {
            if let Some(row) = self.dialog_rows.borrow().get(&id) {
                self.sidebar_list.select_row(Some(row));
            }
        }
    }

    pub fn update_avatar(
        self: &Rc<Self>,
        peer_id: i64,
        path: &PathBuf,
        texture: &gtk::gdk::Texture,
        my_id: Option<i64>,
    ) {
        if my_id == Some(peer_id) {
            self.my_avatar.set_custom_image(Some(texture));
            if let Some(p) = self.my_profile_state.borrow_mut().as_mut() {
                p.avatar_path = Some(path.clone());
            }
        }
        if let Some(d) = self
            .dialogs_state
            .borrow_mut()
            .iter_mut()
            .find(|d| d.peer_id == peer_id)
        {
            d.avatar_path = Some(path.clone());
        }
        for message in self
            .current_messages_cache
            .borrow_mut()
            .iter_mut()
            .filter(|m| m.sender_id == Some(peer_id))
        {
            message.sender_avatar_path = Some(path.clone());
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
                if r.user_id == peer_id {
                    r.avatar_path = Some(path.clone());
                    changed = true;
                }
            }
        }
        if changed || my_id == Some(peer_id) {
            self.recompute_receipts();
        }
    }

    fn load_at(self: &Rc<Self>, peer_id: i64, target: Option<i32>) {
        if let Some(id) = target {
            if *self.active_peer_id.borrow() == Some(peer_id)
                && self.msg_widgets.borrow().contains_key(&id)
            {
                self.jump_to_message(id);
                return;
            }
            if let Some(history) = self.offline_history.borrow().as_ref() {
                let messages = history.messages(peer_id);
                if messages.iter().any(|m| m.id == id) {
                    let group = self
                        .dialogs_state
                        .borrow()
                        .iter()
                        .any(|d| d.peer_id == peer_id && d.is_group);
                    self.set_messages(Some(id), peer_id, group, false, messages, false, None);
                } else {
                    self.toast_overlay
                        .add_toast(adw::Toast::new("Оригинал недоступен без подключения"));
                }
                return;
            }
        }
        let _ = self.cmd_tx.send(TgCommand::LoadMessages {
            peer_id,
            target,
            force: target.is_none(),
            unread_count: 0,
            read_inbox_max_id: 0,
            start_from_unread: false,
        });
    }

    pub fn set_messages(
        self: &Rc<Self>,
        target: Option<i32>,
        peer_id: i64,
        is_group: bool,
        can_send: bool,
        messages: Vec<MessageInfo>,
        has_more: bool,
        unread_after_id: Option<i32>,
    ) {
        if target.is_some() && *self.active_peer_id.borrow() != Some(peer_id) {
            self.opening_source.set(true);
            self.open_chat_by_id(peer_id, Some("Исходный чат"));
            self.opening_source.set(false);
        }
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        self.latest
            .set_visible(target.is_some() && self.offline_history.borrow().is_none());
        self.input_bar
            .set_visible(can_send && !*self.selection_mode.borrow());
        *self.is_loading_older.borrow_mut() = true;
        self.older_spinner.set_visible(false);
        *self.current_is_group.borrow_mut() = is_group;
        *self.current_unread_after_id.borrow_mut() = unread_after_id;

        *self.current_messages_cache.borrow_mut() = messages.clone();
        *self.oldest_msg_id.borrow_mut() = messages.first().map(|m| m.id);
        *self.has_more_older.borrow_mut() = has_more;

        let unread_divider = self.populate_messages_list(&messages, is_group, unread_after_id);
        self.refresh_group_readers(peer_id);

        if let Some(last_msg) = messages
            .last()
            .filter(|_| target.is_none() && self.offline_history.borrow().is_none())
        {
            if let Some(d) = self
                .dialogs_state
                .borrow_mut()
                .iter_mut()
                .find(|d| d.peer_id == peer_id)
            {
                d.read_inbox_max_id = last_msg.id;
                d.unread_count = 0;
            }
        }
        self.rebuild_folder_bars();

        self.content_stack.set_visible_child_name("messages");
        if let Some(id) = target {
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(Duration::from_millis(60), move || {
                if let Some(view) = weak.upgrade()
                    && *view.active_peer_id.borrow() == Some(peer_id)
                {
                    view.jump_to_message(id);
                    *view.is_loading_older.borrow_mut() = false;
                }
            });
        } else if let Some(divider) = unread_divider {
            scroll_to_widget(
                &self.messages_scroll,
                &self.messages_container,
                &divider,
                Rc::clone(&self.is_loading_older),
            );
        } else {
            scroll_to_bottom(
                &self.messages_scroll,
                Some(Rc::clone(&self.is_loading_older)),
            );
        }
    }

    pub fn prepend_older_messages(
        self: &Rc<Self>,
        peer_id: i64,
        _is_group: bool,
        messages: Vec<MessageInfo>,
        has_more: bool,
    ) {
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        self.older_spinner.set_visible(false);
        *self.has_more_older.borrow_mut() = has_more;

        if messages.is_empty() {
            *self.is_loading_older.borrow_mut() = false;
            return;
        }

        if let Some(first) = messages.first() {
            *self.oldest_msg_id.borrow_mut() = Some(first.id);
        }

        {
            let mut cache = self.current_messages_cache.borrow_mut();
            let min_id = cache.first().map(|m| m.id).unwrap_or(i32::MAX);
            let mut older: Vec<MessageInfo> =
                messages.iter().filter(|m| m.id < min_id).cloned().collect();
            older.append(&mut *cache);
            *cache = older;
        }

        let vadj = self.messages_scroll.vadjustment();
        let old_upper = vadj.upper();
        let old_value = vadj.value();

        self.rerender_current_messages();

        let vadj_clone = vadj.clone();
        let is_loading_clone = Rc::clone(&self.is_loading_older);
        glib::timeout_add_local_once(Duration::from_millis(40), move || {
            let delta = (vadj_clone.upper() - old_upper).max(0.0);
            vadj_clone.set_value(old_value + delta);
            *is_loading_clone.borrow_mut() = false;
        });
    }

    pub fn on_new_message(
        self: &Rc<Self>,
        peer_id: i64,
        _is_group: bool,
        message: MessageInfo,
        window_active: bool,
    ) -> bool {
        let preview = message.preview().replace('\n', " ");
        self.set_dialog_preview_text(
            peer_id,
            if message.expires_at.is_some() {
                "Временное сообщение"
            } else {
                &preview
            },
        );

        let is_open = *self.active_peer_id.borrow() == Some(peer_id) && !self.latest.is_visible();
        if is_open {
            if !self.msg_widgets.borrow().contains_key(&message.id) {
                self.current_messages_cache
                    .borrow_mut()
                    .push(message.clone());
                self.rerender_current_messages();
                scroll_to_bottom(&self.messages_scroll, None);
            }
            if !message.outgoing && window_active {
                let _ = self.cmd_tx.send(TgCommand::MarkAsRead { peer_id });
            }
        } else if !message.outgoing {
            if let Some((count, badge)) = self.unread_badges.borrow_mut().get_mut(&peer_id) {
                *count += 1;
                badge.set_label(&count.to_string());
                badge.set_visible(true);
            }
            if let Some(d) = self
                .dialogs_state
                .borrow_mut()
                .iter_mut()
                .find(|d| d.peer_id == peer_id)
            {
                d.unread_count += 1;
            }
            self.rebuild_folder_bars();
        }
        is_open
    }

    pub fn on_message_sent(self: &Rc<Self>, peer_id: i64, local_id: i32, message: MessageInfo) {
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        {
            let mut cache = self.current_messages_cache.borrow_mut();
            if let Some(m) = cache.iter_mut().find(|m| m.id == local_id) {
                *m = message;
            }
        }
        self.rerender_current_messages();
    }

    pub fn on_message_send_failed(self: &Rc<Self>, peer_id: i64, local_id: i32, error: String) {
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        {
            let mut cache = self.current_messages_cache.borrow_mut();
            if let Some(m) = cache.iter_mut().find(|m| m.id == local_id) {
                m.status = MessageStatus::Failed;
            }
        }
        self.rerender_current_messages();
        self.toast_overlay.add_toast(adw::Toast::new(&error));
    }

    pub fn on_outbox_read(self: &Rc<Self>, peer_id: i64, max_id: i32, readers: Vec<ReaderInfo>) {
        if let Some(d) = self
            .dialogs_state
            .borrow_mut()
            .iter_mut()
            .find(|d| d.peer_id == peer_id)
        {
            d.read_outbox_max_id = d.read_outbox_max_id.max(max_id);
        }
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        {
            let mut cache = self.current_messages_cache.borrow_mut();
            for m in cache.iter_mut() {
                if m.outgoing && m.id > 0 && m.id <= max_id {
                    m.status = MessageStatus::Read;
                    if !readers.is_empty() {
                        m.readers = readers.clone();
                    }
                }
            }
        }
        self.recompute_receipts();
        self.refresh_group_readers(peer_id);
    }

    pub fn on_messages_deleted(self: &Rc<Self>, peer_id: i64, ids: &[i32]) {
        self.revise_messages(Some(peer_id), ids, None);
    }

    pub fn revise_messages(
        self: &Rc<Self>,
        peer: Option<i64>,
        ids: &[i32],
        text: Option<(&str, Option<crate::tg::media::Attachment>)>,
    ) {
        let active = *self.active_peer_id.borrow();
        let mut changed = false;
        for dialog in self.dialogs_state.borrow_mut().iter_mut() {
            if !peer.map_or(!dialog.is_channel, |id| id == dialog.peer_id) {
                continue;
            }
            self.player.remove(dialog.peer_id, ids);
            if Some(dialog.peer_id) == active {
                let mut messages = self.current_messages_cache.borrow_mut();
                crate::tg::revise(&mut messages, ids, text);
                dialog.last_message = messages
                    .last()
                    .map(|m| m.preview().to_owned())
                    .unwrap_or_default();
                changed = true;
            } else if peer.is_some() {
                dialog.last_message.clear();
            }
            self.set_dialog_preview_text(dialog.peer_id, &dialog.last_message);
        }
        if changed {
            self.clear_reply();
            self.rerender_current_messages();
        }
    }

    pub fn on_error(&self) {
        self.older_spinner.set_visible(false);
        *self.is_loading_older.borrow_mut() = false;
        self.content_stack.set_visible_child_name("messages");
    }

    fn attach_context_menu_gesture(
        self: &Rc<Self>,
        target: &impl IsA<gtk::Widget>,
        msg: &MessageInfo,
    ) {
        let right_click = gtk::GestureClick::builder()
            .button(3)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = Rc::downgrade(self);
        let id = msg.id;
        let open = move |parent: gtk::Widget, x, y| {
            if let Some(view) = weak.upgrade() {
                view.open_message_menu(&parent, x, y, id);
            }
        };
        let touch_open = open.clone();
        let press = gtk::GestureLongPress::builder()
            .touch_only(true)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        press.connect_pressed(move |gesture, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            touch_open(gesture.widget().unwrap(), x, y);
        });
        target.add_controller(press);
        right_click.connect_pressed(move |gesture, _, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            open(gesture.widget().unwrap(), x, y);
        });
        target.add_controller(right_click);
    }

    fn open_message_menu(self: &Rc<Self>, parent: &gtk::Widget, x: f64, y: f64, id: i32) {
        if *self.selection_mode.borrow() {
            return;
        }
        if let Some(msg) = self
            .current_messages_cache
            .borrow()
            .iter()
            .find(|m| m.id == id)
        {
            self.show_message_context_menu(parent, x, y, id, &msg.sender, msg.preview());
        }
    }

    fn message_menu_button(self: &Rc<Self>, id: i32) -> gtk::Button {
        let button = gtk::Button::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("Действия с сообщением")
            .css_classes(["flat", "circular", "message-actions"])
            .valign(gtk::Align::Center)
            .build();
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |btn| {
            if let Some(view) = weak.upgrade() {
                view.open_message_menu(
                    btn.upcast_ref(),
                    f64::from(btn.width()) / 2.,
                    f64::from(btn.height()),
                    id,
                );
            }
        });
        self.selection_bar
            .bind_property("visible", &button, "visible")
            .invert_boolean()
            .sync_create()
            .build();
        button
    }

    fn jump_to_message(&self, id: i32) {
        let row = self
            .msg_widgets
            .borrow()
            .get(&id)
            .and_then(|entry| entry.check_btn.parent());
        if let Some(row) = row {
            if let Some(bounds) = row.compute_bounds(&self.messages_container) {
                let adj = self.messages_scroll.vadjustment();
                adj.set_value(
                    f64::from(bounds.y())
                        - (adj.page_size() - f64::from(bounds.height())).max(0.) / 2.,
                );
                row.add_css_class("message-highlight");
                glib::timeout_add_local_once(Duration::from_millis(1400), move || {
                    row.remove_css_class("message-highlight")
                });
                return;
            }
        }
        self.toast_overlay.add_toast(adw::Toast::new(
            "Исходного сообщения нет в загруженной истории",
        ));
    }

    fn sender_avatar(&self, msg: &MessageInfo, is_group: bool) -> gtk::Button {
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
        let texture = path
            .as_ref()
            .and_then(|path| load_texture_cached(&self.texture_cache, path))
            .or_else(|| {
                let id = target?;
                let dialogs = self.dialogs_state.borrow();
                let dialog = dialogs
                    .iter()
                    .find(|d| d.peer_id == id && (!is_group || d.is_user))?;
                load_texture_cached(&self.texture_cache, dialog.avatar_path.as_ref()?)
            });
        if let Some(tex) = texture {
            avatar.set_custom_image(Some(&tex));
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

    fn own_message_avatar(&self, msg: &MessageInfo) -> adw::Avatar {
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
            if let Some(texture) = profile
                .avatar_path
                .as_ref()
                .and_then(|p| load_texture_cached(&self.texture_cache, p))
            {
                avatar.set_custom_image(Some(&texture));
            }
            self.msg_avatars_map
                .borrow_mut()
                .entry(profile.peer_id)
                .or_default()
                .push(avatar.clone());
        }
        avatar
    }

    fn build_message_widget(self: &Rc<Self>, msg: &MessageInfo, show_sender: bool) -> gtk::Widget {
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
            let me = Rc::clone(self);
            let msg_id = msg.id;
            check_btn.connect_toggled(move |cb| {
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
            content.append(&super::media::widget(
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
            let win = self.window.clone();
            text_lbl.connect_activate_link(move |_, uri| {
                confirm_and_open_link(&win, uri);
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
                let me = Rc::clone(self);
                let id = msg.id;
                readers_btn.connect_clicked(move |_| {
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

    fn show_message_context_menu(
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
            let me = Rc::clone(self);
            let current_readers = msg.readers.clone();
            add_item(
                "Кто прочитал",
                false,
                Box::new(move || {
                    if *me.current_is_group.borrow() && me.offline_history.borrow().is_none() {
                        if let Some(peer_id) = *me.active_peer_id.borrow() {
                            let _ = me.cmd_tx.send(TgCommand::LoadReaders {
                                peer_id,
                                msg_id,
                                show: true,
                            });
                            return;
                        }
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
            let me = Rc::clone(self);
            let s = sender.to_string();
            let t = text.to_string();
            add_item(
                "Ответить",
                false,
                Box::new(move || me.set_reply(msg_id, &s, &t)),
            );
        }

        {
            let win = self.window.clone();
            let toast = self.toast_overlay.clone();
            let t = text.to_string();
            add_item(
                "Копировать",
                false,
                Box::new(move || {
                    win.clipboard().set_text(&t);
                    toast.add_toast(adw::Toast::new("Текст скопирован"));
                }),
            );
        }

        if msg_id > 0 {
            let me = Rc::clone(self);
            add_item(
                "Переслать",
                false,
                Box::new(move || {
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

            let me = Rc::clone(self);
            add_item(
                "Выбрать",
                false,
                Box::new(move || me.enter_selection_mode(msg_id)),
            );

            menu_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

            let me = Rc::clone(self);
            add_item(
                "Удалить",
                true,
                Box::new(move || {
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

#[cfg(test)]
mod avatar_tests {
    use super::*;

    fn incoming(sender: i64) -> MessageInfo {
        MessageInfo {
            id: 1,
            sender_id: Some(sender),
            sender: "Анна".into(),
            text: String::new(),
            timestamp: String::new(),
            timestamp_secs: 1_700_000_000,
            outgoing: false,
            status: MessageStatus::None,
            readers: Vec::new(),
            reply_to_id: None,
            reply_preview: None,
            sender_avatar_path: None,
            source: None,
            album_id: None,
            forwarded: None,
            audio: None,
            attachment: None,
            expires_at: None,
        }
    }

    #[test]
    fn forward_batches_keep_author_and_album_boundaries() {
        let mut a = incoming(1);
        a.forwarded = Some(crate::tg::ForwardAuthor {
            id: Some(8),
            name: "Автор".into(),
            avatar: None,
        });
        let mut b = a.clone();
        b.timestamp_secs += 1;
        assert!(!avatar_at(&[a.clone(), b.clone()], 0, None));
        assert!(avatar_at(&[a.clone(), b.clone()], 0, Some(1)));
        b.forwarded.as_mut().unwrap().id = Some(9);
        assert!(same_forward_batch(&a, &b));
        assert!(avatar_at(&[a.clone(), b.clone()], 0, None));
        b.timestamp_secs += 3;
        assert!(!same_forward_batch(&a, &b));
        a.album_id = Some(42);
        b.album_id = Some(42);
        assert!(same_forward_batch(&a, &b));
        b.album_id = Some(43);
        assert!(!same_forward_batch(&a, &b));
        b.album_id = Some(42);
        b.sender_id = Some(2);
        assert!(!same_forward_batch(&a, &b));
    }

    #[test]
    fn avatar_ends_each_run_even_with_equal_names() {
        let rows = [incoming(1), incoming(1), incoming(2), incoming(1)];
        let flags: Vec<_> = (0..rows.len()).map(|i| avatar_at(&rows, i, None)).collect();
        assert_eq!(flags, [false, true, true, true]);
        assert!(avatar_at(&rows, 0, Some(1)));
    }

    #[test]
    #[ignore = "Requires a GTK display"]
    fn gtk_avatar_layout() {
        adw::init().unwrap();
        super::super::load_app_css();
        let window = adw::ApplicationWindow::builder()
            .default_width(900)
            .default_height(480)
            .build();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let view = ChatView::new(
            window.clone(),
            adw::ToastOverlay::new(),
            tx,
            Rc::new(|| {}),
            Rc::new(|| {}),
            Rc::default(),
            Rc::new(RefCell::new(AppSettings::parse("", None))),
        );
        let layout = super::super::adaptive_chat_layout(&view.widget);
        window.set_content(Some(&layout));
        assert_eq!(
            view.content_stack.visible_child_name().as_deref(),
            Some("empty")
        );
        view.widget.set_show_content(true);
        view.active_peer_id.replace(Some(7));
        view.content_stack.set_visible_child_name("messages");
        let rows: Vec<_> = (1..=48)
            .map(|id| MessageInfo {
                id,
                text: format!("Тест {id}"),
                ..incoming(7)
            })
            .collect();
        view.current_messages_cache.replace(rows.clone());
        view.populate_messages_list(&rows, false, None);
        let sender_text = |id| {
            let row = view.msg_widgets.borrow()[&id].check_btn.parent().unwrap();
            let content = row.last_child().unwrap();
            let name = content
                .first_child()
                .unwrap()
                .downcast::<gtk::Label>()
                .unwrap();
            if name.get_visible() {
                name.text().to_string()
            } else {
                String::new()
            }
        };
        assert_eq!(sender_text(1).as_str(), rows[0].sender);
        assert!(sender_text(2).is_empty());
        view.populate_messages_list(&rows, false, Some(1));
        assert_eq!(sender_text(2).as_str(), rows[1].sender);
        assert!(sender_text(3).is_empty());
        view.populate_messages_list(&rows, false, None);
        window.present();
        let settle = || {
            let context = glib::MainContext::default();
            context.block_on(glib::timeout_future(Duration::from_millis(120)));
        };
        settle();
        let bounds = |id| {
            view.msg_widgets.borrow()[&id]
                .check_btn
                .parent()
                .unwrap()
                .compute_bounds(&view.messages_container)
                .unwrap()
        };
        assert!((bounds(3).y() - bounds(2).y() - bounds(2).height() - 4.).abs() < 1.);
        assert!(bounds(1).height() > bounds(2).height());
        let adjustment = view.messages_scroll.vadjustment();
        assert!(adjustment.upper() > adjustment.page_size() * 2.);
        view.jump_to_message(48);
        assert!(adjustment.value() > adjustment.page_size());
        view.enter_selection_mode(12);
        view.populate_messages_list(&rows, false, None);
        assert!(view.msg_widgets.borrow()[&12].check_btn.is_active());
        view.exit_selection_mode();
        settle();
        let avatar = view.msg_avatars_map.borrow()[&7][0].clone();
        assert_eq!(view.msg_avatars_map.borrow()[&7].len(), 1);
        adjustment.set_value(0.);
        settle();
        let bounds = avatar.compute_bounds(&view.messages_container).unwrap();
        let first = view.msg_widgets.borrow()[&1]
            .check_btn
            .parent()
            .unwrap()
            .compute_bounds(&view.messages_container)
            .unwrap();
        assert_eq!(bounds.width() as i32, MESSAGE_AVATAR_SIZE);
        assert!((bounds.y() - first.y()).abs() < 2.);
        assert!(avatar.custom_image().is_none());
        let button = avatar.parent().unwrap().downcast::<gtk::Button>().unwrap();
        button.emit_clicked();
        assert!(matches!(
            rx.try_recv(),
            Ok(TgCommand::LoadProfile {
                peer_id: Some(7),
                in_sidebar: false
            })
        ));

        // Simulate an asynchronous photo download through the encrypted cache.
        crate::privacy::test_key();
        let dir = std::env::temp_dir().join(format!(
            "gg-photo-{}-{}",
            std::process::id(),
            glib::monotonic_time()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("7_1.jpg");
        let pixel = gtk::gdk::MemoryTexture::new(
            1,
            1,
            gtk::gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_static(&[20, 80, 255, 255]),
            4,
        );
        crate::privacy::cache_write(&path, &pixel.save_to_png_bytes()).unwrap();
        let texture = load_texture_cached(&view.texture_cache, &path).unwrap();
        view.update_avatar(7, &path, &texture, None);
        assert!(avatar.custom_image().is_some());
        view.texture_cache.borrow_mut().clear();
        view.rerender_current_messages();
        assert!(
            view.msg_avatars_map.borrow()[&7][0]
                .custom_image()
                .is_some()
        );
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();

        view.populate_messages_list(&rows, true, Some(12));
        settle();
        assert_eq!(view.msg_avatars_map.borrow()[&7].len(), 2);
        let mut forwarded = rows[..2].to_vec();
        for msg in &mut forwarded {
            msg.outgoing = true;
            msg.forwarded = Some(crate::tg::ForwardAuthor {
                id: Some(19),
                name: "Автор".into(),
                avatar: None,
            });
        }
        view.populate_messages_list(&forwarded, false, None);
        assert_eq!(view.msg_avatars_map.borrow()[&19].len(), 1);
        assert!(
            view.messages_box
                .last_child()
                .unwrap()
                .has_css_class("forward-batch")
        );
        view.populate_messages_list(&rows, true, Some(12));
        window.set_default_size(360, 294);
        for _ in 0..10 {
            settle();
            if view.widget.is_collapsed() {
                break;
            }
        }
        assert!(view.widget.is_collapsed());
        let compact_row = view.msg_widgets.borrow()[&2].check_btn.parent().unwrap();
        assert!(compact_row.width() <= view.messages_scroll.width());
        assert_eq!(view.messages_scroll.hadjustment().value(), 0.);
        assert!(view.widget.shows_content());
        view.msg_search_btn.set_active(true);
        view.msg_search_entry.set_text("Тест");
        view.set_search_results(7, "Тест".into(), vec![rows[1].clone()]);
        assert_eq!(
            view.content_stack.visible_child_name().as_deref(),
            Some("search")
        );
        let result = view.search_results_list.row_at_index(0).unwrap();
        assert!(result.is_activatable());
        adw::prelude::ActionRowExt::activate(&result.downcast::<adw::ActionRow>().unwrap());
        assert!(!view.msg_search_btn.is_active());
        view.set_search_results(7, "Тест".into(), vec![rows[1].clone()]);
        assert_eq!(
            view.content_stack.visible_child_name().as_deref(),
            Some("messages")
        );

        let sent: Vec<_> = (1..=2)
            .map(|id| MessageInfo {
                id,
                outgoing: true,
                status: MessageStatus::Sent,
                ..incoming(8)
            })
            .collect();
        view.current_messages_cache.replace(sent.clone());
        view.populate_messages_list(&sent, false, None);
        let reader = ReaderInfo {
            user_id: 7,
            name: "Аня".into(),
            avatar_path: None,
        };
        let visible = |id| {
            view.msg_widgets.borrow()[&id]
                .readers_btn
                .as_ref()
                .unwrap()
                .get_visible()
        };
        let status = |id| {
            let widgets = view.msg_widgets.borrow();
            let (mark, caption) = widgets[&id].receipt.as_ref().unwrap();
            (mark.text().to_string(), caption.get_visible())
        };
        assert_eq!(status(1), ("✓".into(), false));
        view.on_outbox_read(7, 1, vec![reader.clone()]);
        assert_eq!(status(1), ("✓✓".into(), true));
        assert_eq!(status(2), ("✓".into(), false));
        assert!(visible(1) && !visible(2));
        view.on_outbox_read(7, 2, vec![reader.clone()]);
        assert!(!visible(1) && visible(2));
        assert_eq!(status(1), ("✓✓".into(), false));
        assert_eq!(status(2), ("✓✓".into(), true));
        view.on_message_readers(
            7,
            1,
            false,
            Some(vec![
                reader,
                ReaderInfo {
                    user_id: 9,
                    name: "Борис".into(),
                    avatar_path: None,
                },
            ]),
        );
        assert!(visible(1) && visible(2));

        // Telegram can confirm a group's read position without naming readers.
        view.current_is_group.replace(true);
        view.current_messages_cache.replace(sent.clone());
        view.populate_messages_list(&sent, true, None);
        view.on_outbox_read(7, 1, Vec::new());
        assert_eq!(status(1), ("✓✓".into(), true));
        assert_eq!(status(2), ("✓".into(), false));
        assert!(!visible(1) && !visible(2));
        let widgets = view.msg_widgets.borrow();
        let (_, caption) = widgets[&1].receipt.as_ref().unwrap();
        assert_eq!(caption.text().as_str(), "Прочитал хотя бы один участник");
        drop(widgets);
        view.widget.set_show_content(false);
        settle();
        assert!(!view.widget.shows_content());
        window.destroy();
    }

    #[test]
    fn direction_and_long_pause_break_a_run() {
        let first = incoming(7);
        let mut next = first.clone();
        next.outgoing = true;
        assert!(!continues_sender_run(&first, &next));
        next.outgoing = false;
        next.timestamp_secs += AVATAR_GROUP_GAP_SECS + 1;
        assert!(!continues_sender_run(&first, &next));
    }
}
