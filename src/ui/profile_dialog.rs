use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use tokio::sync::mpsc::UnboundedSender;

use super::{TextureCache, load_texture_cached};
use crate::tg::{CommonChatInfo, ProfileInfo, ProfileKind, TgCommand};

pub struct ProfileDialogHandle {
    pub peer_id: i64,
    avatar: adw::Avatar,
    mute_state: Rc<RefCell<bool>>,
    mute_icon: Option<gtk::Image>,
    mute_label: Option<gtk::Label>,
    common_list: gtk::ListBox,
    common_stack: gtk::Stack,
    common_avatars: Rc<RefCell<HashMap<i64, adw::Avatar>>>,
    member_avatars: Rc<RefCell<HashMap<i64, adw::Avatar>>>,
    common_chats_state: Rc<RefCell<Vec<CommonChatInfo>>>,
    texture_cache: TextureCache,
}

impl ProfileDialogHandle {
    pub fn set_muted(&self, is_muted: bool) {
        *self.mute_state.borrow_mut() = is_muted;
        if let Some(icon) = &self.mute_icon {
            icon.set_icon_name(Some(if is_muted {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            }));
        }
        if let Some(lbl) = &self.mute_label {
            lbl.set_label(if is_muted {
                "Вкл. звук"
            } else {
                "Звук"
            });
        }
    }

    pub fn set_common_chats(&self, chats: Vec<CommonChatInfo>) {
        while let Some(child) = self.common_list.first_child() {
            self.common_list.remove(&child);
        }
        self.common_avatars.borrow_mut().clear();

        if chats.is_empty() {
            self.common_stack.set_visible_child_name("empty");
        } else {
            for c in &chats {
                let avatar = adw::Avatar::builder()
                    .size(40)
                    .text(&c.title)
                    .show_initials(true)
                    .build();
                if let Some(path) = &c.avatar_path {
                    if let Some(tex) = load_texture_cached(&self.texture_cache, path) {
                        avatar.set_custom_image(Some(&tex));
                    }
                }
                let row = adw::ActionRow::builder()
                    .title(&c.title)
                    .activatable(true)
                    .use_markup(false)
                    .build();
                row.add_prefix(&avatar);

                self.common_avatars.borrow_mut().insert(c.peer_id, avatar);
                self.common_list.append(&row);
            }
            self.common_stack.set_visible_child_name("list");
        }
        *self.common_chats_state.borrow_mut() = chats;
    }

    pub fn update_avatar(&self, peer_id: i64, texture: &gtk::gdk::Texture) {
        if self.peer_id == peer_id {
            self.avatar.set_custom_image(Some(texture));
        }
        if let Some(av) = self.common_avatars.borrow().get(&peer_id) {
            av.set_custom_image(Some(texture));
        }
        if let Some(av) = self.member_avatars.borrow().get(&peer_id) {
            av.set_custom_image(Some(texture));
        }
    }
}

fn add_copy_button(row: &adw::ActionRow, text_to_copy: String, toast_overlay: &adw::ToastOverlay) {
    let copy_btn = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .tooltip_text("Скопировать")
        .build();

    let toast_overlay = toast_overlay.clone();
    copy_btn.connect_clicked(move |btn| {
        btn.clipboard().set_text(&text_to_copy);
        toast_overlay.add_toast(adw::Toast::new("Скопировано в буфер обмена"));
    });
    row.add_suffix(&copy_btn);
}

fn build_quick_action_content(icon: &str, label: &str) -> (gtk::Box, gtk::Image, gtk::Label) {
    let vbox = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();

    let img = gtk::Image::builder()
        .icon_name(icon)
        .pixel_size(16)
        .halign(gtk::Align::Center)
        .build();
    let lbl = gtk::Label::builder()
        .label(label)
        .halign(gtk::Align::Center)
        .justify(gtk::Justification::Center)
        .css_classes(["caption"])
        .build();
    vbox.append(&img);
    vbox.append(&lbl);
    (vbox, img, lbl)
}

fn build_quick_action(icon: &str, label: &str) -> (gtk::Button, gtk::Image, gtk::Label) {
    let (vbox, img, lbl) = build_quick_action_content(icon, label);
    let btn = gtk::Button::builder()
        .child(&vbox)
        .hexpand(true)
        .css_classes(["card", "profile-action-btn"])
        .build();
    (btn, img, lbl)
}

fn add_popover_item<F: Fn(&gtk::Button) + 'static>(
    container: &gtk::Box,
    popover: &gtk::Popover,
    label: &str,
    destructive: bool,
    on_click: F,
) {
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

    let popover = popover.clone();
    btn.connect_clicked(move |b| {
        popover.popdown();
        on_click(b);
    });
    container.append(&btn);
}

fn build_more_menu_button(
    profile: &ProfileInfo,
    toast_overlay: &adw::ToastOverlay,
) -> gtk::MenuButton {
    let popover = gtk::Popover::new();
    let menu_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();

    let share_text = profile
        .username
        .as_ref()
        .map(|u| format!("https://t.me/{u}"))
        .or_else(|| profile.phone.clone())
        .unwrap_or_else(|| format!("ID: {}", profile.peer_id));

    match profile.kind {
        ProfileKind::User => {
            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Добавить контакт",
                false,
                move |_| {
                    toast.add_toast(adw::Toast::new("Добавление контакта пока не реализовано"));
                },
            );

            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Поделиться контактом",
                false,
                move |btn| {
                    btn.clipboard().set_text(&share_text);
                    toast.add_toast(adw::Toast::new("Контакт скопирован в буфер обмена"));
                },
            );

            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Экспорт истории чата",
                false,
                move |_| {
                    toast.add_toast(adw::Toast::new("Экспорт истории пока не реализован"));
                },
            );

            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Добавить в папку",
                false,
                move |_| {
                    toast.add_toast(adw::Toast::new("Управление папками пока не реализовано"));
                },
            );

            menu_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Заблокировать",
                true,
                move |_| {
                    toast.add_toast(adw::Toast::new("Блокировка пока не реализована"));
                },
            );
        }
        ProfileKind::Group | ProfileKind::Channel => {
            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Автоудаление",
                false,
                move |_| {
                    toast.add_toast(adw::Toast::new("Автоудаление пока не реализовано"));
                },
            );

            menu_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Добавить участников",
                false,
                move |_| {
                    toast.add_toast(adw::Toast::new("Добавление участников пока не реализовано"));
                },
            );

            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Управление группой",
                false,
                move |_| {
                    toast.add_toast(adw::Toast::new("Управление группой пока не реализовано"));
                },
            );

            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Экспорт истории чата",
                false,
                move |_| {
                    toast.add_toast(adw::Toast::new("Экспорт истории пока не реализован"));
                },
            );

            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Добавить в папку",
                false,
                move |_| {
                    toast.add_toast(adw::Toast::new("Управление папками пока не реализовано"));
                },
            );

            menu_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Пожаловаться",
                false,
                move |_| {
                    toast.add_toast(adw::Toast::new("Отправка жалобы пока не реализована"));
                },
            );

            let toast = toast_overlay.clone();
            add_popover_item(
                &menu_box,
                &popover,
                "Покинуть группу",
                true,
                move |_| {
                    toast.add_toast(adw::Toast::new("Выход из группы пока не реализован"));
                },
            );
        }
    }

    popover.set_child(Some(&menu_box));

    let (vbox, _, _) = build_quick_action_content("view-more-symbolic", "Ещё");
    gtk::MenuButton::builder()
        .child(&vbox)
        .popover(&popover)
        .has_frame(false)
        .hexpand(true)
        .css_classes(["card", "profile-action-btn"])
        .build()
}

pub fn build_profile_view(
    toast_overlay: &adw::ToastOverlay,
    profile: &ProfileInfo,
    texture_cache: &TextureCache,
    cmd_tx: UnboundedSender<TgCommand>,
    on_open_chat: Rc<dyn Fn(i64, String)>,
    on_close: Option<Rc<dyn Fn()>>,
    is_sidebar: bool,
) -> (adw::NavigationView, ProfileDialogHandle) {
    let nav_view = adw::NavigationView::new();

    let avatar = adw::Avatar::builder()
        .size(if is_sidebar { 72 } else { 88 })
        .text(&profile.name)
        .show_initials(true)
        .halign(gtk::Align::Center)
        .build();

    if let Some(path) = &profile.avatar_path {
        if let Some(texture) = load_texture_cached(texture_cache, path) {
            avatar.set_custom_image(Some(&texture));
        }
    }

    let name_lbl = gtk::Label::builder()
        .label(&profile.name)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["title-3"])
        .wrap(true)
        .justify(gtk::Justification::Center)
        .margin_top(8)
        .build();

    let status_lbl = gtk::Label::builder()
        .label(&profile.status)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .css_classes(["dim-label", "caption"])
        .build();

    let hero_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .halign(gtk::Align::Fill)
        .margin_top(if is_sidebar { 12 } else { 4 })
        .margin_bottom(8)
        .build();
    hero_box.append(&avatar);
    hero_box.append(&name_lbl);
    if !profile.status.is_empty() {
        hero_box.append(&status_lbl);
    }

    let mute_state = Rc::new(RefCell::new(profile.is_muted));
    let mut mute_icon_opt = None;
    let mut mute_label_opt = None;

    if !profile.is_self {
        let actions_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .homogeneous(true)
            .margin_top(12)
            .build();

        if !is_sidebar {
            let (chat_btn, _, _) = build_quick_action("mail-unread-symbolic", "Чат");
            let on_open_chat = Rc::clone(&on_open_chat);
            let close_cb = on_close.clone();
            let target_id = profile.peer_id;
            let target_name = profile.name.clone();
            chat_btn.connect_clicked(move |_| {
                on_open_chat(target_id, target_name.clone());
                if let Some(cb) = &close_cb {
                    cb();
                }
            });
            actions_row.append(&chat_btn);
        }

        let (mute_btn, mute_img, mute_lbl) = build_quick_action(
            if profile.is_muted {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            },
            if profile.is_muted {
                "Вкл. звук"
            } else {
                "Звук"
            },
        );
        let more_btn = build_more_menu_button(profile, toast_overlay);

        mute_icon_opt = Some(mute_img);
        mute_label_opt = Some(mute_lbl);

        {
            let cmd_tx = cmd_tx.clone();
            let mute_state = Rc::clone(&mute_state);
            let peer_id = profile.peer_id;
            mute_btn.connect_clicked(move |_| {
                let next_mute = !*mute_state.borrow();
                let _ = cmd_tx.send(TgCommand::ToggleMute {
                    peer_id,
                    mute: next_mute,
                });
            });
        }

        actions_row.append(&mute_btn);
        actions_row.append(&more_btn);
        hero_box.append(&actions_row);
    }

    let info_group = adw::PreferencesGroup::new();

    if let Some(birthday) = &profile.birthday {
        let row = adw::ActionRow::builder()
            .title(birthday)
            .subtitle("Дата рождения")
            .build();
        info_group.add(&row);
    }

    if let Some(phone) = &profile.phone {
        let phone_row = adw::ActionRow::builder()
            .title(phone)
            .subtitle("Телефон")
            .use_markup(false)
            .build();
        add_copy_button(&phone_row, phone.clone(), toast_overlay);
        info_group.add(&phone_row);
    }

    if let Some(username) = &profile.username {
        let subtitle = if profile.extra_usernames.is_empty() {
            "Имя пользователя".to_string()
        } else {
            let extras: Vec<String> = profile
                .extra_usernames
                .iter()
                .map(|u| format!("@{u}"))
                .collect();
            format!("а также {}", extras.join(", "))
        };
        let handle = format!("@{username}");
        let user_row = adw::ActionRow::builder()
            .title(&handle)
            .subtitle(&subtitle)
            .use_markup(false)
            .build();
        add_copy_button(&user_row, handle, toast_overlay);
        info_group.add(&user_row);
    }

    if let Some(bio) = &profile.bio {
        let bio_row = adw::ActionRow::builder()
            .title(bio)
            .subtitle("Описание")
            .use_markup(false)
            .build();
        info_group.add(&bio_row);
    }

    let id_str = profile.peer_id.to_string();
    let id_row = adw::ActionRow::builder()
        .title(&id_str)
        .subtitle("ID")
        .use_markup(false)
        .build();
    add_copy_button(&id_row, id_str, toast_overlay);
    info_group.add(&id_row);

    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(4)
        .margin_bottom(24)
        .margin_start(16)
        .margin_end(16)
        .build();
    body.append(&hero_box);
    body.append(&info_group);

    let member_avatars: Rc<RefCell<HashMap<i64, adw::Avatar>>> =
        Rc::new(RefCell::new(HashMap::new()));

    if !profile.members.is_empty() {
        let count_label = profile
            .members_count
            .unwrap_or(profile.members.len() as i32);
        let members_group = adw::PreferencesGroup::builder()
            .title(format!("Участники ({count_label})"))
            .build();

        for member in &profile.members {
            let av = adw::Avatar::builder()
                .size(34)
                .text(&member.name)
                .show_initials(true)
                .build();
            if let Some(path) = &member.avatar_path {
                if let Some(tex) = load_texture_cached(texture_cache, path) {
                    av.set_custom_image(Some(&tex));
                }
            }

            let row = adw::ActionRow::builder()
                .title(&member.name)
                .activatable(true)
                .use_markup(false)
                .build();
            row.add_prefix(&av);

            if let Some(role) = &member.role {
                let role_lbl = gtk::Label::builder()
                    .label(role)
                    .css_classes(["dim-label", "caption"])
                    .valign(gtk::Align::Center)
                    .build();
                row.add_suffix(&role_lbl);
            }

            {
                let cmd_tx = cmd_tx.clone();
                let close_cb = if is_sidebar { None } else { on_close.clone() };
                let uid = member.user_id;
                row.connect_activated(move |_| {
                    if let Some(cb) = &close_cb {
                        cb();
                    }
                    let _ = cmd_tx.send(TgCommand::LoadProfile {
                        peer_id: Some(uid),
                        in_sidebar: false,
                    });
                });
            }

            member_avatars.borrow_mut().insert(member.user_id, av);
            members_group.add(&row);
        }

        body.append(&members_group);
    }

    let common_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .margin_top(12)
        .margin_bottom(20)
        .margin_start(16)
        .margin_end(16)
        .build();

    let common_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&common_list)
        .build();

    let common_spinner = adw::Spinner::builder()
        .width_request(32)
        .height_request(32)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();

    let common_empty = adw::StatusPage::builder()
        .title("Нет общих групп")
        .icon_name("system-users-symbolic")
        .build();

    let common_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .vexpand(true)
        .build();
    common_stack.add_named(&common_spinner, Some("loading"));
    common_stack.add_named(&common_scroll, Some("list"));
    common_stack.add_named(&common_empty, Some("empty"));
    common_stack.set_visible_child_name("loading");

    let common_header = adw::HeaderBar::builder()
        .show_end_title_buttons(!is_sidebar)
        .show_start_title_buttons(false)
        .build();
    let common_toolbar = adw::ToolbarView::new();
    common_toolbar.add_top_bar(&common_header);
    common_toolbar.set_content(Some(&common_stack));

    let common_page = adw::NavigationPage::builder()
        .title("Общие группы")
        .child(&common_toolbar)
        .build();

    let common_chats_state: Rc<RefCell<Vec<CommonChatInfo>>> = Rc::new(RefCell::new(Vec::new()));
    let common_avatars: Rc<RefCell<HashMap<i64, adw::Avatar>>> =
        Rc::new(RefCell::new(HashMap::new()));

    {
        let common_chats_state = Rc::clone(&common_chats_state);
        let on_open_chat = Rc::clone(&on_open_chat);
        let close_cb = if is_sidebar { None } else { on_close.clone() };
        common_list.connect_row_activated(move |_, row| {
            let idx = row.index() as usize;
            if let Some(chat) = common_chats_state.borrow().get(idx) {
                on_open_chat(chat.peer_id, chat.title.clone());
                if let Some(cb) = &close_cb {
                    cb();
                }
            }
        });
    }

    if !profile.is_self && profile.common_chats_count > 0 {
        let extra_group = adw::PreferencesGroup::new();
        let common_row = adw::ActionRow::builder()
            .title(format!("Общие группы: {}", profile.common_chats_count))
            .activatable(true)
            .use_markup(false)
            .build();
        common_row.add_prefix(&gtk::Image::from_icon_name("system-users-symbolic"));
        common_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));

        {
            let nav_view = nav_view.clone();
            let common_page = common_page.clone();
            let common_stack = common_stack.clone();
            let peer_id = profile.peer_id;
            common_row.connect_activated(move |_| {
                common_stack.set_visible_child_name("loading");
                nav_view.push(&common_page);
                let _ = cmd_tx.send(TgCommand::LoadCommonChats { peer_id });
            });
        }

        extra_group.add(&common_row);
        body.append(&extra_group);
    }

    let scroll_child: gtk::Widget = if is_sidebar {
        adw::Clamp::builder()
            .maximum_size(340)
            .tightening_threshold(260)
            .child(&body)
            .build()
            .upcast()
    } else {
        body.upcast()
    };

    let profile_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&scroll_child)
        .build();

    let profile_toolbar = adw::ToolbarView::new();
    if !is_sidebar {
        let profile_header = adw::HeaderBar::builder().show_title(false).build();
        profile_toolbar.add_top_bar(&profile_header);
    }
    profile_toolbar.set_content(Some(&profile_scroll));

    let profile_page = adw::NavigationPage::builder()
        .title(if profile.is_self {
            "Мой профиль"
        } else {
            "Информация"
        })
        .child(&profile_toolbar)
        .build();

    nav_view.add(&profile_page);

    let handle = ProfileDialogHandle {
        peer_id: profile.peer_id,
        avatar,
        mute_state,
        mute_icon: mute_icon_opt,
        mute_label: mute_label_opt,
        common_list,
        common_stack,
        common_avatars,
        member_avatars,
        common_chats_state,
        texture_cache: Rc::clone(texture_cache),
    };

    (nav_view, handle)
}

pub fn loading_view(name: &str) -> adw::ToolbarView {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());

    let page = adw::StatusPage::builder()
        .title(gtk::glib::markup_escape_text(name))
        .description("Загрузка профиля…")
        .paintable(&adw::SpinnerPaintable::new(Some(&view)))
        .build();
    view.set_content(Some(&page));
    view
}

pub fn fill_profile_dialog(
    dialog: &adw::Dialog,
    toast_overlay: &adw::ToastOverlay,
    profile: &ProfileInfo,
    texture_cache: &TextureCache,
    cmd_tx: UnboundedSender<TgCommand>,
    on_open_chat: Rc<dyn Fn(i64, String)>,
) -> ProfileDialogHandle {
    let close_cb: Rc<dyn Fn()> = {
        let dialog = dialog.clone();
        Rc::new(move || {
            dialog.close();
        })
    };

    let (nav_view, handle) = build_profile_view(
        toast_overlay,
        profile,
        texture_cache,
        cmd_tx,
        on_open_chat,
        Some(close_cb),
        false,
    );

    dialog.set_child(Some(&nav_view));

    handle
}
