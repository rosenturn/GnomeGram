use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use tokio::sync::mpsc::UnboundedSender;

use crate::tg::{
    ChatFolderInfo, CommonChatInfo, DialogInfo, MessageInfo, MessageStatus, ProfileInfo,
    ReaderInfo, TgCommand, local_day_key, now_hhmm, now_unix_secs,
};
use super::chat_helpers::{
    build_day_divider, build_unread_divider, confirm_and_open_link, format_day_label_ru,
    linkify_markup, scroll_to_bottom, scroll_to_widget, show_forward_dialog, show_readers_dialog,
    switch_draft,
};
use super::profile_dialog::{ProfileDialogHandle, build_profile_view};
use super::settings_dialog::{AppSettings, FolderLayout};
use super::{TextureCache, load_texture_cached};

const MAX_BUBBLE_CHARS: i32 = 52;
const MAX_BUBBLE_WIDTH_PX: i32 = 460;
const MAX_SIDEBAR_PROFILE_WIDTH: i32 = 360;
const WIDE_WINDOW_BREAKPOINT_PX: i32 = 1120;
const AVATAR_GROUP_GAP_SECS: i64 = 180;

struct MsgWidgetEntry {
    row_widget: gtk::Widget,
    check_btn: gtk::CheckButton,
    sending_icon: Option<gtk::Image>,
    failed_icon: Option<gtk::Image>,
    readers_btn: Option<gtk::Button>,
    readers_box: Option<gtk::Box>,
    readers_list: Rc<RefCell<Vec<ReaderInfo>>>,
    outgoing: bool,
}

fn populate_readers_strip(
    readers_box: &gtk::Box,
    readers_btn: &gtk::Button,
    readers: &[ReaderInfo],
    readers_list_state: &Rc<RefCell<Vec<ReaderInfo>>>,
    texture_cache: &TextureCache,
) {
    *readers_list_state.borrow_mut() = readers.to_vec();
    while let Some(child) = readers_box.first_child() {
        readers_box.remove(&child);
    }

    if readers.is_empty() {
        readers_btn.set_visible(false);
        return;
    }

    for r in readers.iter().take(4) {
        let av = adw::Avatar::builder()
            .size(18)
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
            populate_readers_strip(box_w, btn, readers, &entry.readers_list, texture_cache);
        } else {
            *entry.readers_list.borrow_mut() = Vec::new();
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
        .halign(gtk::Align::Start)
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
        .max_width_chars(24)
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
        .max_width_chars(28)
        .lines(1)
        .css_classes(["dim-label", "caption"])
        .build();

    text_col.append(&top_line);
    text_col.append(&preview_lbl);

    let badge = gtk::Label::builder()
        .label(&d.unread_count.to_string())
        .valign(gtk::Align::Center)
        .css_classes(["unread-badge"])
        .visible(d.unread_count > 0)
        .build();

    let hbox = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(10)
        .margin_end(10)
        .hexpand(true)
        .build();
    hbox.append(&avatar);
    hbox.append(&text_col);
    hbox.append(&badge);

    let row = gtk::ListBoxRow::builder()
        .activatable(true)
        .height_request(68)
        .child(&hbox)
        .build();

    (row, avatar, badge, preview_lbl)
}

fn compute_group_avatar_flags(messages: &[MessageInfo]) -> Vec<bool> {
    let n = messages.len();
    let mut flags = vec![false; n];

    for i in 0..n {
        let cur = &messages[i];
        let is_last_in_group = if i + 1 >= n {
            true
        } else {
            let next = &messages[i + 1];
            let same_sender = if cur.outgoing && next.outgoing {
                true
            } else if !cur.outgoing && !next.outgoing {
                match (cur.sender_id, next.sender_id) {
                    (Some(a), Some(b)) => a == b,
                    _ => cur.sender == next.sender,
                }
            } else {
                false
            };

            let close_in_time = if cur.timestamp_secs > 0 && next.timestamp_secs > 0 {
                (next.timestamp_secs - cur.timestamp_secs).abs() <= AVATAR_GROUP_GAP_SECS
            } else {
                true
            };

            !(same_sender && close_in_time)
        };

        flags[i] = is_last_in_group;
    }

    flags
}

pub struct ChatView {
    pub widget: adw::NavigationSplitView,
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
    msg_order: Rc<RefCell<Vec<(i32, bool, MessageStatus, Vec<ReaderInfo>)>>>,
    peer_readers_state: Rc<RefCell<HashMap<i64, Vec<ReaderInfo>>>>,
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
        let msg_order: Rc<RefCell<Vec<(i32, bool, MessageStatus, Vec<ReaderInfo>)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let peer_readers_state: Rc<RefCell<HashMap<i64, Vec<ReaderInfo>>>> =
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

        let avatar_popover = gtk::Popover::new();
        let avatar_menu_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();

        let my_prof_btn = gtk::Button::builder()
            .label("Мой профиль")
            .css_classes(["flat"])
            .build();
        {
            let pop = avatar_popover.clone();
            let cb = Rc::clone(&on_open_my_profile);
            my_prof_btn.connect_clicked(move |_| {
                pop.popdown();
                cb();
            });
        }

        let settings_menu_btn = gtk::Button::builder()
            .label("Настройки")
            .css_classes(["flat"])
            .build();
        {
            let pop = avatar_popover.clone();
            let cb = Rc::clone(&on_open_settings);
            settings_menu_btn.connect_clicked(move |_| {
                pop.popdown();
                cb();
            });
        }

        avatar_menu_box.append(&my_prof_btn);
        avatar_menu_box.append(&settings_menu_btn);
        avatar_popover.set_child(Some(&avatar_menu_box));

        let my_profile_btn = gtk::MenuButton::builder()
            .child(&my_avatar)
            .popover(&avatar_popover)
            .has_frame(false)
            .css_classes(["flat", "circular"])
            .tooltip_text("Профиль и настройки")
            .build();

        let chat_search_btn = gtk::ToggleButton::builder()
            .icon_name("system-search-symbolic")
            .tooltip_text("Поиск по чатам")
            .build();

        let sidebar_header = adw::HeaderBar::new();
        sidebar_header.pack_start(&my_profile_btn);
        sidebar_header.pack_end(&chat_search_btn);

        let chat_search_entry = gtk::SearchEntry::builder()
            .placeholder_text("Поиск по чатам...")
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

        let chat_title = adw::WindowTitle::new("Выберите чат", "");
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

        let msg_search_entry = gtk::SearchEntry::builder()
            .placeholder_text("Поиск в этом чате (Enter)...")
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
            .spacing(8)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(16)
            .margin_end(16)
            .build();

        let messages_container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        messages_container.append(&older_spinner);
        messages_container.append(&messages_box);

        let messages_scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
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
            .child(&search_box)
            .build();

        let content_stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .vexpand(true)
            .build();
        content_stack.add_named(&messages_scroll, Some("messages"));
        content_stack.add_named(&loading_spinner, Some("loading"));
        content_stack.add_named(&search_scroll, Some("search"));
        content_stack.set_visible_child_name("messages");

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
            .label("Переслать")
            .css_classes(["pill"])
            .build();
        let sel_delete_btn = gtk::Button::builder()
            .label("Удалить")
            .css_classes(["destructive-action", "pill"])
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
            .placeholder_text("Написать сообщение...")
            .hexpand(true)
            .build();

        let send_btn = gtk::Button::builder()
            .icon_name("mail-send-symbolic")
            .css_classes(["suggested-action"])
            .build();

        let input_bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(12)
            .margin_end(12)
            .build();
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
        chat_main_column.append(&bottom_area);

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

        let this = Rc::new(Self {
            widget: split_view,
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
            msg_order,
            peer_readers_state,
            current_messages_cache,
            current_is_group,
            current_unread_after_id,
        });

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
                    me.search_status_label.set_label("Поиск...");
                    me.content_stack.set_visible_child_name("search");
                    let _ = me
                        .cmd_tx
                        .send(TgCommand::SearchChatMessages { peer_id, query: q });
                }
            });
        }
        {
            let me = Rc::clone(&this);
            this.msg_search_entry.connect_search_changed(move |entry| {
                if entry.text().trim().is_empty() {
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
                            me.rerender_current_messages();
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
                    me.right_panel_container.set_visible(false);
                    me.rerender_current_messages();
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

                    if dialog.is_user && !dialog.is_saved_messages {
                        me.peer_readers_state
                            .borrow_mut()
                            .entry(dialog.peer_id)
                            .or_insert_with(|| {
                                vec![ReaderInfo {
                                    user_id: dialog.peer_id,
                                    name: dialog.title.clone(),
                                    avatar_path: dialog.avatar_path.clone(),
                                }]
                            });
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
                    me.chat_title.set_title(&dialog.title);
                    me.widget.set_show_content(true);
                    me.content_stack.set_visible_child_name("loading");
                    let _ = me.cmd_tx.send(TgCommand::LoadMessages {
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

    fn is_wide_chat_layout(&self) -> bool {
        *self.is_wide_mode.borrow()
            || self.right_panel_container.get_visible()
            || self.window.width() >= WIDE_WINDOW_BREAKPOINT_PX
    }

    fn my_reader_info(&self) -> Option<ReaderInfo> {
        let prof = self.my_profile_state.borrow();
        prof.as_ref().map(|p| ReaderInfo {
            user_id: p.peer_id,
            name: p.name.clone(),
            avatar_path: p.avatar_path.clone(),
        })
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
        self.msg_order.borrow_mut().clear();

        let show_avatars = compute_group_avatar_flags(msgs);
        let mut unread_divider: Option<gtk::Widget> = None;
        let mut prev_day_key: Option<(i32, i32, i32)> = None;

        for (msg, show_av) in msgs.iter().zip(show_avatars.iter().copied()) {
            let cur_day = local_day_key(msg.timestamp_secs);
            if let Some(day) = cur_day {
                if prev_day_key != Some(day) {
                    if let Some(label_text) = format_day_label_ru(msg.timestamp_secs) {
                        self.messages_box.append(&build_day_divider(&label_text));
                    }
                    prev_day_key = Some(day);
                }
            }

            if unread_divider.is_none() {
                if let Some(after_id) = unread_after_id {
                    if !msg.outgoing && msg.id > after_id {
                        let divider = build_unread_divider();
                        self.messages_box.append(&divider);
                        unread_divider = Some(divider);
                    }
                }
            }

            let widget = self.build_message_widget(msg, is_group, show_av);
            self.messages_box.append(&widget);
            self.msg_order.borrow_mut().push((
                msg.id,
                msg.outgoing,
                msg.status,
                msg.readers.clone(),
            ));
        }

        self.recompute_last_read_avatars();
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

    fn recompute_last_read_avatars(self: &Rc<Self>) {
        let order = self.msg_order.borrow().clone();
        let mut widgets = self.msg_widgets.borrow_mut();

        for (id, outgoing, _, _) in &order {
            if *outgoing {
                if let Some(entry) = widgets.get_mut(id) {
                    apply_message_status_ui(
                        entry,
                        MessageStatus::Sent,
                        &[],
                        None,
                        &self.texture_cache,
                    );
                }
            }
        }

        let last_out_id = order
            .iter()
            .rev()
            .find(|(_, outgoing, status, _)| {
                *outgoing && !matches!(status, MessageStatus::Sending | MessageStatus::Failed)
            })
            .map(|(id, _, _, _)| *id);

        let mut last_msg_for_reader: HashMap<i64, (i32, ReaderInfo)> = HashMap::new();
        for (id, outgoing, status, readers) in &order {
            if *outgoing && *status == MessageStatus::Read {
                for r in readers {
                    last_msg_for_reader.insert(r.user_id, (*id, r.clone()));
                }
            }
        }

        let mut per_msg_readers: HashMap<i32, Vec<ReaderInfo>> = HashMap::new();
        for (_, (msg_id, r)) in last_msg_for_reader {
            per_msg_readers.entry(msg_id).or_default().push(r);
        }

        if let Some(out_id) = last_out_id {
            if let Some(me_reader) = self.my_reader_info() {
                let list = per_msg_readers.entry(out_id).or_default();
                if !list.iter().any(|r| r.user_id == me_reader.user_id) {
                    list.push(me_reader);
                }
            }
        }

        for (id, outgoing, status, _) in &order {
            if !*outgoing {
                continue;
            }
            if let Some(entry) = widgets.get_mut(id) {
                let effective_status = if per_msg_readers.contains_key(id) {
                    MessageStatus::Read
                } else {
                    *status
                };
                let list = per_msg_readers.remove(id).unwrap_or_default();
                apply_message_status_ui(
                    entry,
                    effective_status,
                    &list,
                    None,
                    &self.texture_cache,
                );
            }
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
        let short: String = text.replace('\n', " ").chars().take(60).collect();
        let preview = format!("{sender}: {short}");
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

    pub fn set_side_profile(self: &Rc<Self>, profile: &ProfileInfo) {
        if !*self.is_wide_mode.borrow() || !*self.right_panel_wanted.borrow() {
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

    pub fn set_search_results(&self, peer_id: i64, query: String, messages: Vec<MessageInfo>) {
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        while let Some(c) = self.search_results_list.first_child() {
            self.search_results_list.remove(&c);
        }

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
                    .subtitle(&m.text.replace('\n', " "))
                    .subtitle_lines(3)
                    .use_markup(false)
                    .build();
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
        self.content_stack.set_visible_child_name("loading");
        let _ = self.cmd_tx.send(TgCommand::LoadMessages {
            peer_id,
            force: false,
            unread_count: 0,
            read_inbox_max_id: 0,
            start_from_unread: self.settings.borrow().start_from_unread,
        });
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
            let (row, avatar, badge, preview_lbl) =
                build_dialog_row_widget(d, &self.texture_cache);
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
        self.rebuild_folder_bars();
        self.apply_folder_filter();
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
        for (_, _, _, readers) in self.msg_order.borrow_mut().iter_mut() {
            for r in readers.iter_mut() {
                if r.user_id == peer_id {
                    r.avatar_path = Some(path.clone());
                    changed = true;
                }
            }
        }
        if changed || my_id == Some(peer_id) {
            self.recompute_last_read_avatars();
        }
    }

    pub fn set_messages(
        self: &Rc<Self>,
        peer_id: i64,
        is_group: bool,
        can_send: bool,
        mut messages: Vec<MessageInfo>,
        has_more: bool,
        unread_after_id: Option<i32>,
    ) {
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        self.input_bar
            .set_visible(can_send && !*self.selection_mode.borrow());
        *self.is_loading_older.borrow_mut() = true;
        self.older_spinner.set_visible(false);
        *self.current_is_group.borrow_mut() = is_group;
        *self.current_unread_after_id.borrow_mut() = unread_after_id;

        let group_fallback_readers = if is_group {
            let mut map: HashMap<i64, ReaderInfo> = HashMap::new();
            for m in &messages {
                if !m.outgoing {
                    if let Some(sid) = m.sender_id {
                        map.entry(sid).or_insert_with(|| ReaderInfo {
                            user_id: sid,
                            name: m.sender.clone(),
                            avatar_path: m.sender_avatar_path.clone(),
                        });
                    }
                }
            }
            if let Some(extra) = self.peer_readers_state.borrow().get(&peer_id) {
                for r in extra {
                    map.entry(r.user_id).or_insert_with(|| r.clone());
                }
            }
            map.into_values().collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        for msg in &mut messages {
            if msg.outgoing && msg.status == MessageStatus::Read && msg.readers.is_empty() {
                if is_group && !group_fallback_readers.is_empty() {
                    msg.readers = group_fallback_readers.clone();
                } else if let Some(d) = self
                    .dialogs_state
                    .borrow()
                    .iter()
                    .find(|d| d.peer_id == peer_id)
                {
                    if d.is_user && !d.is_saved_messages {
                        msg.readers.push(ReaderInfo {
                            user_id: d.peer_id,
                            name: d.title.clone(),
                            avatar_path: d.avatar_path.clone(),
                        });
                    }
                }
            }
            if !msg.readers.is_empty() {
                self.peer_readers_state
                    .borrow_mut()
                    .insert(peer_id, msg.readers.clone());
            }
        }

        *self.current_messages_cache.borrow_mut() = messages.clone();
        *self.oldest_msg_id.borrow_mut() = messages.first().map(|m| m.id);
        *self.has_more_older.borrow_mut() = has_more;

        let unread_divider = self.populate_messages_list(&messages, is_group, unread_after_id);

        if let Some(last_msg) = messages.last() {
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
        if let Some(divider) = unread_divider {
            scroll_to_widget(
                &self.messages_scroll,
                &self.messages_container,
                &divider,
                Rc::clone(&self.is_loading_older),
            );
        } else {
            scroll_to_bottom(&self.messages_scroll, Some(Rc::clone(&self.is_loading_older)));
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
        let preview = message.text.replace('\n', " ");
        self.set_dialog_preview_text(peer_id, &preview);

        if *self.current_is_group.borrow() && !message.outgoing {
            if let Some(sid) = message.sender_id {
                let mut map = self.peer_readers_state.borrow_mut();
                let list = map.entry(peer_id).or_default();
                if !list.iter().any(|r| r.user_id == sid) {
                    list.push(ReaderInfo {
                        user_id: sid,
                        name: message.sender.clone(),
                        avatar_path: message.sender_avatar_path.clone(),
                    });
                }
            }
        }

        let is_open = *self.active_peer_id.borrow() == Some(peer_id);
        if is_open {
            if !self.msg_widgets.borrow().contains_key(&message.id) {
                self.current_messages_cache.borrow_mut().push(message.clone());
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
        let mut effective_readers = readers;
        if effective_readers.is_empty() {
            if let Some(saved) = self.peer_readers_state.borrow().get(&peer_id) {
                effective_readers = saved.clone();
            }
        } else {
            self.peer_readers_state
                .borrow_mut()
                .insert(peer_id, effective_readers.clone());
        }

        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        {
            let mut cache = self.current_messages_cache.borrow_mut();
            for m in cache.iter_mut() {
                if m.outgoing && m.id > 0 && m.id <= max_id {
                    m.status = MessageStatus::Read;
                    if !effective_readers.is_empty() {
                        m.readers = effective_readers.clone();
                    }
                }
            }
        }
        self.recompute_last_read_avatars();
    }

    pub fn on_messages_deleted(self: &Rc<Self>, peer_id: i64, msg_ids: &[i32]) {
        if *self.active_peer_id.borrow() != Some(peer_id) {
            return;
        }
        self.current_messages_cache
            .borrow_mut()
            .retain(|m| !msg_ids.contains(&m.id));
        self.rerender_current_messages();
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
        let me = Rc::clone(self);
        let msg_id = msg.id;
        let msg_sender = msg.sender.clone();
        let msg_text = msg.text.clone();
        let widget_ref: gtk::Widget = target.upcast_ref::<gtk::Widget>().clone();
        right_click.connect_pressed(move |gesture, _, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            me.show_message_context_menu(&widget_ref, x, y, msg_id, &msg_sender, &msg_text);
        });
        target.add_controller(right_click);
    }

    fn build_sender_header_row(&self, msg: &MessageInfo) -> gtk::Box {
        let top_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(10)
            .margin_top(8)
            .margin_start(12)
            .margin_end(12)
            .build();

        let sender_lbl = gtk::Label::builder()
            .label(&msg.sender)
            .halign(gtk::Align::Start)
            .hexpand(true)
            .css_classes(["sender-name-accent"])
            .build();

        let time_lbl = gtk::Label::builder()
            .label(&msg.timestamp)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Center)
            .css_classes(["msg-time-label"])
            .build();

        top_row.append(&sender_lbl);
        top_row.append(&time_lbl);
        top_row
    }

    fn build_message_widget(
        self: &Rc<Self>,
        msg: &MessageInfo,
        is_group: bool,
        show_group_avatar: bool,
    ) -> gtk::Widget {
        let outer = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();

        let check_btn = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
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

        let bubble = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .halign(gtk::Align::Start)
            .css_classes(["card", "message-bubble"])
            .build();

        bubble.append(&self.build_sender_header_row(msg));

        if let Some(preview) = &msg.reply_preview {
            let reply_lbl = gtk::Label::builder()
                .label(preview)
                .halign(gtk::Align::Start)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(38)
                .css_classes(["dim-label", "reply-quote"])
                .margin_start(12)
                .margin_end(12)
                .build();
            bubble.append(&reply_lbl);
        }

        let markup = linkify_markup(&msg.text);
        let text_lbl = gtk::Label::builder()
            .use_markup(true)
            .label(&markup)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(MAX_BUBBLE_CHARS)
            .halign(gtk::Align::Start)
            .xalign(0.0)
            .selectable(true)
            .margin_bottom(8)
            .margin_start(12)
            .margin_end(12)
            .build();

        {
            let win = self.window.clone();
            text_lbl.connect_activate_link(move |_, uri| {
                confirm_and_open_link(&win, uri);
                glib::Propagation::Stop
            });
        }
        bubble.append(&text_lbl);

        self.attach_context_menu_gesture(&bubble, msg);
        self.attach_context_menu_gesture(&text_lbl, msg);

        let bubble_clamp = adw::Clamp::builder()
            .maximum_size(MAX_BUBBLE_WIDTH_PX)
            .tightening_threshold(320)
            .halign(gtk::Align::Start)
            .child(&bubble)
            .build();

        let mut sending_icon_opt = None;
        let mut failed_icon_opt = None;
        let mut readers_btn_opt = None;
        let mut readers_box_opt = None;
        let readers_list_state: Rc<RefCell<Vec<ReaderInfo>>> =
            Rc::new(RefCell::new(msg.readers.clone()));

        let is_saved = self.is_saved_messages_active();

        if msg.outgoing {
            let place_left = self.is_wide_chat_layout();

            let send_icon = gtk::Image::builder()
                .icon_name("alarm-symbolic")
                .pixel_size(16)
                .valign(gtk::Align::Center)
                .css_classes(["dim-label"])
                .tooltip_text("Отправляется...")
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
                .spacing(3)
                .halign(if place_left {
                    gtk::Align::Start
                } else {
                    gtk::Align::End
                })
                .valign(gtk::Align::Center)
                .build();

            let readers_btn = gtk::Button::builder()
                .child(&readers_box)
                .css_classes(["flat", "circular", "readers-strip-btn"])
                .halign(if place_left {
                    gtk::Align::Start
                } else {
                    gtk::Align::End
                })
                .visible(false)
                .build();

            {
                let me = Rc::clone(self);
                let state_ref = Rc::clone(&readers_list_state);
                readers_btn.connect_clicked(move |_| {
                    let list = state_ref.borrow().clone();
                    show_readers_dialog(&me.window, &me.texture_cache, &me.cmd_tx, list);
                });
            }

            let out_col = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(2)
                .halign(if place_left {
                    gtk::Align::Start
                } else {
                    gtk::Align::End
                })
                .build();

            let show_my_avatar = place_left && !is_saved && show_group_avatar;

            if place_left {
                out_col.append(&bubble_clamp);
                out_col.append(&readers_btn);

                outer.append(&check_btn);
                if show_my_avatar {
                    let my_av = adw::Avatar::builder()
                        .size(32)
                        .text(&msg.sender)
                        .show_initials(true)
                        .valign(gtk::Align::End)
                        .build();
                    if let Some(path) = self
                        .my_profile_state
                        .borrow()
                        .as_ref()
                        .and_then(|p| p.avatar_path.as_ref())
                    {
                        if let Some(tex) = load_texture_cached(&self.texture_cache, path) {
                            my_av.set_custom_image(Some(&tex));
                        }
                    }
                    if let Some(my_id) = self.my_profile_state.borrow().as_ref().map(|p| p.peer_id) {
                        self.msg_avatars_map
                            .borrow_mut()
                            .entry(my_id)
                            .or_default()
                            .push(my_av.clone());
                    }
                    outer.append(&my_av);
                }
                outer.append(&out_col);
                outer.append(&send_icon);
                outer.append(&err_icon);
            } else {
                let spacer = gtk::Box::builder().hexpand(true).build();
                outer.append(&spacer);
                outer.append(&send_icon);
                outer.append(&err_icon);
                outer.append(&check_btn);

                out_col.append(&bubble_clamp);
                out_col.append(&readers_btn);
                outer.append(&out_col);
            }

            sending_icon_opt = Some(send_icon);
            failed_icon_opt = Some(err_icon);
            readers_btn_opt = Some(readers_btn);
            readers_box_opt = Some(readers_box);
        } else {
            let show_peer_avatar = (is_group || self.is_wide_chat_layout()) && !is_saved;

            outer.append(&check_btn);

            if show_peer_avatar && show_group_avatar {
                let mut av_path = msg.sender_avatar_path.clone();
                if av_path.is_none() {
                    if let Some(pid) = *self.active_peer_id.borrow() {
                        av_path = self
                            .dialogs_state
                            .borrow()
                            .iter()
                            .find(|d| d.peer_id == pid)
                            .and_then(|d| d.avatar_path.clone());
                    }
                }

                let avatar = adw::Avatar::builder()
                    .size(32)
                    .text(&msg.sender)
                    .show_initials(true)
                    .build();
                if let Some(path) = &av_path {
                    if let Some(tex) = load_texture_cached(&self.texture_cache, path) {
                        avatar.set_custom_image(Some(&tex));
                    }
                }

                let avatar_btn = gtk::Button::builder()
                    .child(&avatar)
                    .css_classes(["flat", "circular"])
                    .valign(gtk::Align::End)
                    .tooltip_text(&msg.sender)
                    .build();

                let target_id = msg.sender_id.or(*self.active_peer_id.borrow());
                if let Some(tid) = target_id {
                    self.msg_avatars_map
                        .borrow_mut()
                        .entry(tid)
                        .or_default()
                        .push(avatar);

                    let cmd_tx = self.cmd_tx.clone();
                    avatar_btn.connect_clicked(move |_| {
                        let _ = cmd_tx.send(TgCommand::LoadProfile {
                            peer_id: Some(tid),
                            in_sidebar: false,
                        });
                    });
                }

                outer.append(&avatar_btn);
            }

            outer.append(&bubble_clamp);
        }

        let row_widget: gtk::Widget = outer.upcast();
        self.msg_widgets.borrow_mut().insert(
            msg.id,
            MsgWidgetEntry {
                row_widget: row_widget.clone(),
                check_btn,
                sending_icon: sending_icon_opt,
                failed_icon: failed_icon_opt,
                readers_btn: readers_btn_opt,
                readers_box: readers_box_opt,
                readers_list: readers_list_state,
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

            let pop = popover.clone();
            btn.connect_clicked(move |_| {
                pop.popdown();
                on_click();
            });
            menu_box.append(&btn);
        };

        {
            let me = Rc::clone(self);
            let current_readers: Vec<ReaderInfo> = me
                .active_peer_id
                .borrow()
                .and_then(|pid| me.peer_readers_state.borrow().get(&pid).cloned())
                .unwrap_or_default();
            add_item(
                "Кто прочитал",
                false,
                Box::new(move || {
                    show_readers_dialog(
                        &me.window,
                        &me.texture_cache,
                        &me.cmd_tx,
                        current_readers.clone(),
                    );
                }),
            );
        }

        if msg_id > 0 {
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
