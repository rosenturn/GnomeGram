use crate::model::ChatId;
mod auth;
mod avatars;
use avatars::{TextureCache, bind_avatar};
mod chat;
mod chat_helpers;
pub mod lock;
mod media;
mod profile_dialog;
mod settings_dialog;

use std::cell::RefCell;

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use tokio::sync::mpsc::UnboundedSender;

use crate::config::AppSettings;
use crate::services::tg::{TgCommand, TgEvent};
use auth::AuthView;
use chat::ChatView;
use profile_dialog::ProfileDialogHandle;

fn load_app_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        "
        .audio-player {
            padding: 2px 8px 4px;
            border-bottom: 1px solid alpha(@window_fg_color, 0.1);
        }
        .audio-player button.circular {
            min-width: 26px;
            min-height: 26px;
            padding: 0;
        }
        .audio-player .audio-title {
            min-height: 18px;
            padding: 1px 4px;
        }
        .audio-player scale { padding: 4px 8px; }
        .video-loading { padding: 12px 20px; border-radius: 12px; }
        .video-play {
            background-color: alpha(@window_bg_color, 0.85);
            color: @window_fg_color;
            border-radius: 50%;
            padding: 12px;
        }
        .media-viewer { background: @window_bg_color; color: @window_fg_color; }
        button.sender-avatar {
            padding: 0;
            min-width: 0;
            min-height: 0;
            border: none;
        }
        .unread-badge {
            background-color: @accent_bg_color;
            color: @accent_fg_color;
            border-radius: 999px;
            padding: 2px 8px;
            font-size: 0.8em;
            font-weight: bold;
            min-width: 12px;
        }
        .unread-badge.muted {
            background-color: alpha(currentColor, 0.12);
            color: inherit;
        }
        entry.composer {
            border-radius: 18px;
            padding: 4px 12px;
        }
        .folder-badge-mini {
            padding: 1px 5px;
            font-size: 0.72em;
            min-width: 8px;
        }
        .unread-divider-label {
            font-size: 0.85em;
            font-weight: 600;
            color: @accent_color;
        }
        .forward-batch {
            border-left: 2px solid @accent_color;
            padding-left: 8px;
            margin: 3px 0;
        }
        .sender-name-accent {
            color: @accent_color;
            font-weight: 700;
            font-size: 0.94em;
        }
        button.message-actions {
            min-width: 26px;
            min-height: 26px;
            padding: 1px;
        }
        .message-highlight {
            background-color: alpha(@accent_bg_color, 0.18);
            border-radius: 8px;
        }
        .status-failed {
            color: @error_color;
            font-weight: bold;
        }
        .receipt-avatar {
            border-radius: 50%;
            box-shadow: 0 0 0 1px @window_bg_color;
        }
        button.readers-strip-btn {
            padding: 1px 2px;
            border-radius: 10px;
            min-height: 0;
            min-width: 0;
        }
        .reply-bar {
            border-left: 3px solid @accent_color;
            padding: 4px 8px;
            background-color: alpha(@accent_bg_color, 0.08);
            border-radius: 6px;
        }
        .reply-quote {
            border-left: 2px solid @accent_color;
            padding-left: 6px;
        }
        button.profile-action-btn,
        menubutton.profile-action-btn > button {
            padding: 6px 4px;
            min-height: 0;
            min-width: 0;
        }
        menubutton.profile-action-btn > button {
            background: transparent;
            box-shadow: none;
            border: none;
        }
        .folder-tab-left {
            padding: 8px 4px;
            border-radius: 10px;
        }
        .folder-tab-top {
            padding: 6px 10px;
            border-radius: 8px;
        }
        .folder-tab-active {
            background-color: @accent_bg_color;
            color: @accent_fg_color;
            font-weight: 700;
        }
        .folder-tab-active label {
            color: @accent_fg_color;
        }
        .day-divider-pill {
            background-color: alpha(@window_fg_color, 0.10);
            color: @window_fg_color;
            border-radius: 999px;
            padding: 3px 12px;
            font-size: 0.78em;
            font-weight: 600;
        }
        ",
    );
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

fn adaptive_chat_layout(split: &adw::NavigationSplitView) -> adw::BreakpointBin {
    let compact = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        720.0,
        adw::LengthUnit::Sp,
    ));
    compact.add_setter(split, "collapsed", Some(&true.to_value()));
    let chat_layout = adw::BreakpointBin::builder()
        .child(split)
        .width_request(360)
        .height_request(294)
        .build();
    chat_layout.add_breakpoint(compact);
    chat_layout
}

/// Bind the main window to one authenticated or pending MTProto worker.
pub(crate) fn build_ui(
    app: &adw::Application,
    cmd_tx: UnboundedSender<TgCommand>,
    ev_rx: async_channel::Receiver<TgEvent>,
    settings: AppSettings,
) {
    load_app_css();
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Gnomegram")
        .default_width(960)
        .default_height(680)
        .width_request(360)
        .height_request(294)
        .build();

    let toast_overlay = adw::ToastOverlay::new();
    let root_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .build();

    let settings = Rc::new(RefCell::new(settings));
    let texture_cache: TextureCache = Rc::default();
    let open_profile: Rc<RefCell<Option<ProfileDialogHandle>>> = Rc::new(RefCell::new(None));
    type ChangeHandler = Rc<dyn Fn()>;
    let on_settings_changed_slot: Rc<RefCell<Option<ChangeHandler>>> = Rc::new(RefCell::new(None));

    let open_auth_settings: Rc<dyn Fn()> = {
        let window = window.downgrade();
        let cmd_tx = cmd_tx.clone();
        let settings = Rc::clone(&settings);
        Rc::new(move || {
            let Some(window) = window.upgrade() else {
                return;
            };
            settings_dialog::show_settings_dialog(
                &window,
                cmd_tx.clone(),
                Rc::clone(&settings),
                false,
                Rc::new(|| {}),
            );
        })
    };

    let open_main_settings: Rc<dyn Fn()> = {
        let window = window.downgrade();
        let cmd_tx = cmd_tx.clone();
        let settings = Rc::clone(&settings);
        let slot = Rc::clone(&on_settings_changed_slot);
        Rc::new(move || {
            let Some(window) = window.upgrade() else {
                return;
            };
            let cb = slot.borrow().clone().unwrap_or_else(|| Rc::new(|| {}));
            settings_dialog::show_settings_dialog(
                &window,
                cmd_tx.clone(),
                Rc::clone(&settings),
                true,
                cb,
            );
        })
    };

    let cmd_tx_profile = cmd_tx.clone();
    let open_my_profile: Rc<dyn Fn()> = Rc::new(move || {
        let _ = cmd_tx_profile.send(TgCommand::LoadProfile {
            peer_id: None,
            in_sidebar: false,
        });
    });

    let auth_view = AuthView::new(cmd_tx.clone(), Rc::clone(&open_auth_settings));
    let chat_view = ChatView::new(
        window.clone(),
        toast_overlay.clone(),
        cmd_tx.clone(),
        open_main_settings,
        open_my_profile,
        Rc::clone(&texture_cache),
        Rc::clone(&settings),
    );

    let bp_cond = adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        1050.0,
        adw::LengthUnit::Sp,
    );
    let breakpoint = adw::Breakpoint::new(bp_cond);
    {
        breakpoint.connect_apply(glib::clone!(
            #[weak]
            chat_view,
            move |_| chat_view.set_wide_mode(false)
        ));
    }
    {
        breakpoint.connect_unapply(glib::clone!(
            #[weak]
            chat_view,
            move |_| chat_view.set_wide_mode(true)
        ));
    }
    chat_view.set_wide_mode(true);
    window.add_breakpoint(breakpoint);

    let chat_layout = adaptive_chat_layout(&chat_view.widget);

    {
        *on_settings_changed_slot.borrow_mut() = Some(Rc::new(glib::clone!(
            #[weak]
            chat_view,
            move || chat_view.apply_folder_layout()
        )));
    }

    let notifications = Rc::new(RefCell::new(std::collections::HashSet::new()));
    let locked = lock::install(app, &window, settings.clone(), notifications.clone());
    let open_chat_action = gio::SimpleAction::new("open-chat", Some(&i64::static_variant_type()));
    {
        open_chat_action.connect_activate(glib::clone!(
            #[weak]
            window,
            #[weak]
            chat_view,
            #[strong]
            locked,
            move |_, param| {
                if locked.get() {
                    return;
                }
                window.present();
                if let Some(peer_id) = param.and_then(|v| v.get::<i64>()).and_then(ChatId::parse) {
                    chat_view.open_chat_by_id(peer_id, None);
                }
            }
        ));
    }
    app.add_action(&open_chat_action);

    let connection = adw::StatusPage::builder()
        .title("Подключение к Telegram…")
        .icon_name("network-transmit-receive-symbolic")
        .build();
    let network_settings = gtk::Button::with_mnemonic("_Настройки подключения");
    network_settings.set_visible(false);
    network_settings.set_halign(gtk::Align::Center);
    network_settings.connect_clicked(move |_| open_auth_settings());
    connection.set_child(Some(&network_settings));
    let connection_view = adw::ToolbarView::new();
    connection_view.add_top_bar(&adw::HeaderBar::new());
    connection_view.set_content(Some(&connection));
    root_stack.add_named(&connection_view, Some("connecting"));
    root_stack.add_named(&auth_view.widget, Some("auth"));
    root_stack.add_named(&chat_layout, Some("main"));
    root_stack.set_visible_child_name("connecting");

    toast_overlay.set_child(Some(&root_stack));
    let pages = gtk::Stack::builder()
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    pages.add_named(&toast_overlay, Some("chats"));
    let layout = adw::ToolbarView::new();
    layout.set_content(Some(&pages));
    window.set_content(Some(&layout));
    let player = chat_view.player.clone();
    window.connect_hide(move |_| player.stop());
    window.present();

    let my_peer_id: Rc<RefCell<Option<ChatId>>> = Rc::new(RefCell::new(None));
    let app_clone = app.clone();
    let started = crate::model::time::now_unix_secs();

    glib::spawn_future_local(async move {
        let profile_window = Rc::new(RefCell::new(None::<(std::sync::Arc<ChatId>, adw::Dialog)>));
        while let Ok(event) = ev_rx.recv().await {
            match event {
                TgEvent::CachedDialogs(history, mut dialogs) => {
                    for dialog in &mut dialogs {
                        dialog.can_send = false;
                    }
                    chat_view.offline_history.replace(Some(history));
                    chat_view.set_dialogs(dialogs);
                    root_stack.set_visible_child_name("main");
                }
                TgEvent::ConnectionFailed { proxy } => {
                    let reason = if proxy {
                        "Не удалось подключиться через прокси"
                    } else {
                        "Нет соединения с Telegram"
                    };
                    if root_stack.visible_child_name().as_deref() == Some("main") {
                        chat_view.connection_indicator.set_title(reason);
                        chat_view.connection_indicator.set_revealed(true);
                    } else {
                        connection.set_title(reason);
                        network_settings.set_visible(true);
                        root_stack.set_visible_child_name("connecting");
                    }
                }
                TgEvent::LoggedOut => {
                    for id in notifications.borrow_mut().drain() {
                        app_clone.withdraw_notification(&format!("gnomegram-chat-{id}"));
                    }
                    app_clone.quit();
                }
                TgEvent::Edited {
                    peer_id,
                    id,
                    text,
                    attachment,
                } => {
                    app_clone.withdraw_notification(&format!("gnomegram-chat-{peer_id}"));
                    chat_view.revise_messages(Some(peer_id), &[id], Some((&text, attachment)));
                }
                TgEvent::Removed { channel, ids } => {
                    for id in notifications.borrow_mut().drain() {
                        app_clone.withdraw_notification(&format!("gnomegram-chat-{id}"));
                    }
                    chat_view.revise_messages(channel, &ids, None);
                }
                TgEvent::NeedPhone => {
                    media::viewer::close_all(&window);
                    chat_view.clear_session();
                    chat_view.connection_indicator.set_revealed(false);
                    auth_view.set_phone_step();
                    root_stack.set_visible_child_name("auth");
                }
                TgEvent::NeedCode => {
                    auth_view.set_code_step();
                }
                TgEvent::NeedPassword { hint } => {
                    auth_view.set_password_step(&hint);
                }
                TgEvent::Authorized => {
                    chat_view.connection_indicator.set_revealed(false);
                    auth_view.reset_after_login();
                    root_stack.set_visible_child_name("main");
                    let _ = cmd_tx.send(TgCommand::LoadDialogs);
                }
                TgEvent::MyProfileLoaded(profile) => {
                    *my_peer_id.borrow_mut() = Some(profile.peer_id);
                    chat_view.set_my_profile(&profile);
                }
                TgEvent::ProfileLoading {
                    request,
                    name,
                    in_sidebar,
                } => {
                    if in_sidebar {
                        chat_view.start_side_profile(request, &name);
                        continue;
                    }
                    let previous = profile_window.take();
                    if let Some((_, dialog)) = previous {
                        dialog.close();
                    }
                    open_profile.take();
                    let dialog = adw::Dialog::builder()
                        .title("Профиль")
                        .content_width(400)
                        .content_height(560)
                        .child(&profile_dialog::loading_view(&name))
                        .build();
                    let current = Rc::downgrade(&profile_window);
                    let handle = Rc::downgrade(&open_profile);
                    dialog.connect_closed(move |closed| {
                        if let Some(current) = current.upgrade()
                            && current.borrow().as_ref().is_some_and(|(_, d)| d == closed)
                        {
                            current.take();
                            if let Some(handle) = handle.upgrade() {
                                handle.take();
                            }
                        }
                    });
                    profile_window.replace(Some((request, dialog.clone())));
                    dialog.present(Some(&window));
                }
                TgEvent::ProfileLoaded {
                    request,
                    profile,
                    in_sidebar,
                } => {
                    let Some(_active) = request.upgrade() else {
                        continue;
                    };
                    if in_sidebar {
                        chat_view.set_side_profile(&profile);
                    } else {
                        let chat_view_cb = Rc::downgrade(&chat_view);
                        let on_open_chat: Rc<dyn Fn(ChatId, String)> =
                            Rc::new(move |pid, title| {
                                if let Some(view) = chat_view_cb.upgrade() {
                                    view.open_chat_by_id(pid, Some(&title));
                                }
                            });
                        let current = profile_window.borrow();
                        let Some((_, dialog)) = current.as_ref() else {
                            continue;
                        };
                        if profile.is_self {
                            dialog.set_title("Мой профиль");
                        }
                        let handle = profile_dialog::fill_profile_dialog(
                            dialog,
                            &toast_overlay,
                            &profile,
                            &texture_cache,
                            cmd_tx.clone(),
                            on_open_chat,
                        );
                        *open_profile.borrow_mut() = Some(handle);
                    }
                }
                TgEvent::MuteUpdated { peer_id, is_muted } => {
                    chat_view.set_peer_muted(peer_id, is_muted);
                    if let Some(handle) = open_profile.borrow().as_ref()
                        && handle.peer_id == peer_id
                    {
                        handle.set_muted(is_muted);
                    }
                }
                TgEvent::CommonChatsLoaded { peer_id, chats } => {
                    chat_view.set_side_common_chats(peer_id, chats.clone());
                    if let Some(handle) = open_profile.borrow().as_ref()
                        && handle.peer_id == peer_id
                    {
                        handle.set_common_chats(chats);
                    }
                }
                TgEvent::FoldersLoaded(folders) => {
                    chat_view.set_folders(folders);
                }
                TgEvent::DialogsLoaded(dialogs) => {
                    chat_view.offline_history.replace(None);
                    chat_view.set_dialogs(dialogs);
                }
                TgEvent::AvatarLoaded { peer_id, path } => {
                    let weak = Rc::downgrade(&chat_view);
                    let open_profile = Rc::downgrade(&open_profile);
                    let my_id = *my_peer_id.borrow();
                    let image = path.clone();
                    avatars::load(&texture_cache, &path, move |texture| {
                        let Some(chat_view) = weak.upgrade() else {
                            return;
                        };
                        let Some(open_profile) = open_profile.upgrade() else {
                            return;
                        };
                        chat_view.update_avatar(peer_id, &image, texture, my_id);
                        if let Some(handle) = open_profile.borrow().as_ref() {
                            handle.update_avatar(peer_id, texture);
                        }
                    });
                }
                TgEvent::MessagesLoaded(page) => chat_view.set_messages(page),
                TgEvent::OlderMessagesLoaded {
                    peer_id,
                    is_group,
                    messages,
                    has_more,
                } => {
                    chat_view.prepend_older_messages(peer_id, is_group, messages, has_more);
                }
                TgEvent::SearchResults {
                    peer_id,
                    query,
                    messages,
                } => {
                    chat_view.set_search_results(peer_id, query, messages);
                }
                TgEvent::NewMessage {
                    peer_id,
                    chat_title,
                    is_group,
                    message,
                } => {
                    let window_active =
                        window.is_active() && !locked.get() && !app_clone.is_screensaver_active();
                    let recent = message.timestamp_secs >= started;
                    let outgoing = message.outgoing;
                    let temporary = message.expires_at.is_some();
                    let notif_body = if is_group {
                        format!("{}: {}", message.sender, message.preview())
                    } else {
                        message.preview().to_owned()
                    };

                    let is_open =
                        chat_view.on_new_message(peer_id, is_group, message, window_active);

                    if recent
                        && !outgoing
                        && !chat_view.is_peer_muted(peer_id)
                        && (!window_active || !is_open)
                    {
                        let mode = if temporary || locked.get() || app_clone.is_screensaver_active()
                        {
                            2
                        } else {
                            settings.borrow().notifications
                        };
                        let notification = gio::Notification::new(if mode == 2 {
                            "Gnomegram"
                        } else {
                            &chat_title
                        });
                        notification.set_body(Some(if mode == 0 {
                            &notif_body
                        } else {
                            "Новое сообщение"
                        }));
                        notifications.borrow_mut().insert(peer_id);
                        notification.set_default_action_and_target_value(
                            "app.open-chat",
                            Some(&peer_id.encoded().to_variant()),
                        );
                        app_clone.send_notification(
                            Some(&format!("gnomegram-chat-{peer_id}")),
                            &notification,
                        );
                    }
                }
                TgEvent::MessageSent {
                    peer_id,
                    local_id,
                    message,
                } => {
                    chat_view.on_message_sent(peer_id, local_id, message);
                }
                TgEvent::MessageSendFailed {
                    peer_id,
                    local_id,
                    error,
                } => {
                    chat_view.on_message_send_failed(peer_id, local_id, error);
                }
                TgEvent::MessageReaders {
                    peer_id,
                    msg_id,
                    show,
                    readers,
                } => chat_view.on_message_readers(peer_id, msg_id, show, readers),
                TgEvent::OutboxRead {
                    peer_id,
                    max_id,
                    readers,
                } => {
                    chat_view.on_outbox_read(peer_id, max_id, readers);
                }
                TgEvent::MessagesDeleted { peer_id, msg_ids } => {
                    app_clone.withdraw_notification(&format!("gnomegram-chat-{peer_id}"));
                    chat_view.on_messages_deleted(peer_id, &msg_ids);
                }
                TgEvent::Info(msg) => {
                    toast_overlay.add_toast(adw::Toast::new(&msg));
                }
                TgEvent::Error(err) => {
                    if root_stack.visible_child_name().as_deref() == Some("connecting") {
                        connection.set_title("Не удалось подключиться");
                        connection.set_description(Some(&glib::markup_escape_text(&err)));
                    }
                    auth_view.set_sensitive(true);
                    chat_view.on_error();
                    toast_overlay.add_toast(adw::Toast::new(&err));
                }
            }
        }
    });
}
