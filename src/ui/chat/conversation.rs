use super::*;

pub(super) struct Conversation {
    pub(super) content_page: adw::NavigationPage,
    pub(super) chat_title: adw::WindowTitle,
    pub(super) msg_search_btn: gtk::ToggleButton,
    pub(super) msg_search_bar: gtk::SearchBar,
    pub(super) msg_search_entry: gtk::SearchEntry,
    pub(super) search_results_list: gtk::ListBox,
    pub(super) search_status_label: gtk::Label,
    pub(super) side_profile_btn: gtk::ToggleButton,
    pub(super) chat_paned: gtk::Paned,
    pub(super) right_panel_container: gtk::Box,
    pub(super) messages_container: gtk::Box,
    pub(super) messages_box: gtk::Box,
    pub(super) messages_scroll: gtk::ScrolledWindow,
    pub(super) content_stack: gtk::Stack,
    pub(super) latest: gtk::Button,
    pub(super) older_spinner: adw::Spinner,
    pub(super) compact_indicator: gtk::Button,
}

pub(super) fn build(
    cmd_tx: &UnboundedSender<TgCommand>,
    active_peer_id: &Rc<RefCell<Option<ChatId>>>,
    connection_indicator: &adw::Banner,
    on_open_settings: Rc<dyn Fn()>,
    bottom_area: gtk::Box,
) -> Conversation {
    let chat_title = adw::WindowTitle::new("Gnomegram", "");
    let chat_title_btn = gtk::Button::builder()
        .child(&chat_title)
        .css_classes(["flat"])
        .tooltip_text("Открыть профиль")
        .build();
    {
        let cmd_tx = cmd_tx.clone();
        let active_peer_id = Rc::clone(active_peer_id);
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
        .bind_property("title", &compact_indicator, "tooltip-text")
        .sync_create()
        .build();
    compact_indicator.connect_clicked(move |_| on_open_settings());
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
        .margin_top(6)
        .visible(false)
        .build();

    let messages_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(18)
        .margin_end(18)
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
        .margin_start(18)
        .margin_end(18)
        .css_classes(["dim-label"])
        .margin_top(12)
        .margin_bottom(6)
        .build();
    let search_results_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .margin_start(18)
        .margin_end(18)
        .margin_bottom(18)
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

    Conversation {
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
    }
}
