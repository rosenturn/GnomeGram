use super::*;

pub(super) struct ChatList {
    pub(super) sidebar_page: adw::NavigationPage,
    pub(super) actions: [gio::SimpleAction; 3],
    pub(super) player: Rc<crate::ui::media::audio::Player>,
    pub(super) my_avatar: adw::Avatar,
    pub(super) connection_indicator: adw::Banner,
    pub(super) chat_search_btn: gtk::ToggleButton,
    pub(super) chat_search_bar: gtk::SearchBar,
    pub(super) chat_search_entry: gtk::SearchEntry,
    pub(super) folders_left_scroll: gtk::ScrolledWindow,
    pub(super) folders_left_box: gtk::Box,
    pub(super) folders_left_sep: gtk::Separator,
    pub(super) folders_top_scroll: gtk::ScrolledWindow,
    pub(super) folders_top_box: gtk::Box,
    pub(super) folders_top_sep: gtk::Separator,
    pub(super) sidebar_list: gtk::ListBox,
}

pub(super) fn build(
    window: &adw::ApplicationWindow,
    on_open_settings: &Rc<dyn Fn()>,
    on_open_my_profile: Rc<dyn Fn()>,
) -> ChatList {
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
                .application_icon("org.example.RustGram")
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
    let connection_indicator = adw::Banner::builder()
        .title("Нет соединения с Telegram")
        .button_label("Настройки")
        .use_markup(false)
        .build();
    let settings_cb = on_open_settings.clone();
    connection_indicator.connect_button_clicked(move |_| settings_cb());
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
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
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
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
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
    let hint = empty_list;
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
    let player = crate::ui::media::audio::Player::new();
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
    sidebar_toolbar.add_top_bar(&connection_indicator);
    sidebar_toolbar.add_top_bar(&chat_search_bar);
    sidebar_toolbar.add_top_bar(&folders_top_scroll);
    sidebar_toolbar.add_top_bar(&folders_top_sep);
    sidebar_toolbar.set_content(Some(&sidebar_body));

    let sidebar_page = adw::NavigationPage::builder()
        .title("Чаты")
        .child(&sidebar_toolbar)
        .build();

    let actions = [preferences, shortcuts, about];
    ChatList {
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
    }
}
