//! Chat layout and state shared by its component controllers.
use crate::model::ChatId;
#[cfg(test)]
mod avatar_tests;
mod chat_list;
mod composer;
mod context_menu;
mod conversation;
mod input;
mod menu;
mod messages;
mod profile;
mod receipts;
mod rows;
mod sidebar;
mod signals;
mod timeline;
mod widgets;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use tokio::sync::mpsc::UnboundedSender;

use super::chat_helpers::{
    build_day_divider, build_unread_divider, confirm_and_open_link, format_day_label_ru,
    linkify_markup, scroll_to_bottom, scroll_to_widget, show_forward_dialog, show_readers_dialog,
    switch_draft,
};
use super::profile_dialog::{ProfileDialogHandle, build_profile_view};
use super::{TextureCache, bind_avatar};
use crate::config::{AppSettings, FolderLayout};
use crate::model::{
    ChatFolderInfo, CommonChatInfo, DialogInfo, MessageInfo, MessageStatus, ProfileInfo,
    ReaderInfo,
    time::{local_day_key, now_hhmm, now_unix_secs},
};

use crate::services::tg::TgCommand;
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

use widgets::*;
pub struct ChatView {
    pub widget: adw::NavigationSplitView,
    pub player: Rc<crate::ui::media::audio::Player>,
    pub connection_indicator: adw::Banner,
    offline_request: RefCell<Option<gio::Cancellable>>,
    folders_pending: std::cell::Cell<bool>,
    resize_pending: std::cell::Cell<bool>,
    pub offline_history: RefCell<Option<crate::services::tg::History>>,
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
    side_request: RefCell<Option<std::sync::Arc<ChatId>>>,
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
    active_peer_id: Rc<RefCell<Option<ChatId>>>,
    active_folder_id: Rc<RefCell<i32>>,
    folders_state: Rc<RefCell<Vec<ChatFolderInfo>>>,
    oldest_msg_id: Rc<RefCell<Option<i32>>>,
    next_local_id: Rc<RefCell<i32>>,
    is_loading_older: Rc<RefCell<bool>>,
    has_more_older: Rc<RefCell<bool>>,
    drafts: Rc<RefCell<HashMap<ChatId, String>>>,
    dialogs_state: Rc<RefCell<Vec<DialogInfo>>>,
    dialog_rows: Rc<RefCell<HashMap<ChatId, gtk::ListBoxRow>>>,
    dialog_previews: Rc<RefCell<HashMap<ChatId, gtk::Label>>>,
    unread_badges: Rc<RefCell<HashMap<ChatId, (i32, gtk::Label)>>>,
    avatars_map: Rc<RefCell<HashMap<ChatId, adw::Avatar>>>,
    msg_avatars_map: Rc<RefCell<HashMap<ChatId, Vec<adw::Avatar>>>>,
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
        let active_peer_id: Rc<RefCell<Option<ChatId>>> = Rc::new(RefCell::new(None));

        let chat_list::ChatList {
            sidebar_page,
            actions,
            player,
            my_avatar,
            connection_indicator,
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
        } = chat_list::build(&window, &on_open_settings, on_open_my_profile);

        let input::Input {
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
        } = input::build();

        let conversation::Conversation {
            content_page,
            chat_title,
            msg_search_btn,
            msg_search_bar,
            msg_search_entry,
            search_results_list,
            search_status_label,
            side_profile_btn,
            chat_paned,
            right_panel_container,
            messages_container,
            messages_box,
            messages_scroll,
            content_stack,
            latest,
            older_spinner,
            compact_indicator,
        } = conversation::build(
            &cmd_tx,
            &active_peer_id,
            &connection_indicator,
            on_open_settings,
            bottom_area,
        );

        let split_view = adw::NavigationSplitView::builder()
            .sidebar(&sidebar_page)
            .content(&content_page)
            .min_sidebar_width(280.0)
            .max_sidebar_width(420.0)
            .build();

        let indicator = connection_indicator.clone();
        let compact = compact_indicator.clone();
        split_view.connect_collapsed_notify(move |view| {
            compact.set_visible(view.is_collapsed() && indicator.is_revealed());
        });
        compact_indicator.set_visible(false);
        let split = split_view.downgrade();
        connection_indicator.connect_revealed_notify(move |button| {
            compact_indicator.set_visible(
                button.is_revealed() && split.upgrade().is_some_and(|view| view.is_collapsed()),
            );
        });

        let this = Rc::new(Self {
            widget: split_view,
            player,
            connection_indicator,
            offline_request: RefCell::default(),
            folders_pending: std::cell::Cell::new(false),
            resize_pending: std::cell::Cell::new(false),
            offline_history: RefCell::new(None),
            window,
            toast_overlay,
            cmd_tx,
            texture_cache,
            settings,
            my_avatar,
            my_profile_state: Default::default(),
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
            right_panel_wanted: Default::default(),
            is_wide_mode: Default::default(),
            side_request: RefCell::new(None),
            side_profile_handle: Default::default(),
            reply_bar,
            reply_label,
            reply_to: Default::default(),
            selection_bar,
            selection_label,
            selection_mode: Default::default(),
            selected_ids: Default::default(),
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
            active_folder_id: Default::default(),
            folders_state: Default::default(),
            oldest_msg_id: Default::default(),
            next_local_id: Rc::new(RefCell::new(-1)),
            is_loading_older: Default::default(),
            has_more_older: Default::default(),
            drafts: Default::default(),
            dialogs_state: Default::default(),
            dialog_rows: Default::default(),
            dialog_previews: Default::default(),
            unread_badges: Default::default(),
            avatars_map: Default::default(),
            msg_avatars_map: Default::default(),
            msg_widgets: Default::default(),

            current_messages_cache: Default::default(),
            current_is_group: Default::default(),
            current_unread_after_id: Default::default(),
        });

        signals::connect(
            &this,
            signals::Controls {
                actions,
                cancel_reply_btn,
                sel_cancel_btn,
                sel_delete_btn,
                sel_forward_btn,
                send_btn,
            },
        );
        this
    }
}
