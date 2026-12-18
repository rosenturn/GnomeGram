use crate::config::{AppSettings, FolderLayout};
use crate::services::privacy;
use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use gtk::{gio, glib};

use tokio::sync::mpsc::UnboundedSender;

use crate::services::tg::TgCommand;

/// Present network settings alone or all preferences after sign-in.
pub(super) fn show_settings_dialog(
    parent: &impl IsA<gtk::Widget>,
    cmd_tx: UnboundedSender<TgCommand>,
    settings: Rc<RefCell<AppSettings>>,
    show_chat_settings: bool,
    on_settings_changed: Rc<dyn Fn()>,
) {
    let dialog = adw::PreferencesDialog::builder()
        .search_enabled(false)
        .title("Настройки")
        .content_width(480)
        .content_height(if show_chat_settings { 620 } else { 340 })
        .build();

    let proxy_entry = adw::PasswordEntryRow::builder()
        .title("Адрес прокси SOCKS5")
        .text(settings.borrow().configured_proxy().unwrap_or_default())
        .build();

    let proxy_group = adw::PreferencesGroup::builder()
        .title("Сеть и прокси")
        .description("Введите адрес в формате host:port или socks5://host:port. Адрес и пароль сохраняются в системном хранилище секретов.")
        .build();
    proxy_group.add(&proxy_entry);

    let save_proxy_btn = gtk::Button::builder()
        .label("_Применить настройки сети")
        .use_underline(true)
        .css_classes(["suggested-action", "pill"])
        .halign(gtk::Align::Center)
        .build();

    let page = adw::PreferencesPage::builder().title("Настройки").build();
    page.add(&proxy_group);
    let proxy_enabled = adw::SwitchRow::builder()
        .title("Использовать прокси")
        .active(!matches!(settings.borrow().startup_proxy(), Ok(None)))
        .build();
    let toggle = proxy_enabled.clone();
    proxy_entry.connect_changed(move |entry| {
        toggle.set_active(!entry.text().trim().is_empty());
    });
    proxy_group.add(&proxy_enabled);
    proxy_group.add(&save_proxy_btn);

    if show_chat_settings {
        let chat_group = adw::PreferencesGroup::builder()
            .title("Чаты и папки")
            .build();

        let unread_switch = adw::SwitchRow::builder()
            .title("Переходить к непрочитанным")
            .subtitle("При открытии чата показывать первое непрочитанное сообщение")
            .active(settings.borrow().start_from_unread)
            .build();

        let layout_model = gtk::StringList::new(&["Слева", "Сверху"]);
        let layout_row = adw::ComboRow::builder()
            .title("Расположение папок")
            .model(&layout_model)
            .selected(match settings.borrow().folder_layout {
                FolderLayout::Left => 0,
                FolderLayout::Top => 1,
            })
            .build();

        chat_group.add(&unread_switch);
        chat_group.add(&layout_row);
        page.add(&chat_group);
        add_privacy(&page, settings.clone(), cmd_tx.clone(), &dialog);

        {
            let settings = Rc::clone(&settings);
            let on_changed = Rc::clone(&on_settings_changed);
            unread_switch.connect_active_notify(move |sw| {
                {
                    let mut st = settings.borrow_mut();
                    st.start_from_unread = sw.is_active();
                    st.save();
                }
                on_changed();
            });
        }

        {
            let settings = Rc::clone(&settings);
            let on_changed = Rc::clone(&on_settings_changed);
            layout_row.connect_selected_notify(move |row| {
                {
                    let mut st = settings.borrow_mut();
                    st.folder_layout = if row.selected() == 1 {
                        FolderLayout::Top
                    } else {
                        FolderLayout::Left
                    };
                    st.save();
                }
                on_changed();
            });
        }
    }

    save_proxy_btn.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            let raw = proxy_entry.text().trim().to_owned();
            let enabled = proxy_enabled.is_active();
            if enabled && !crate::config::valid_proxy(&raw) {
                dialog.add_toast(adw::Toast::new(
                    "Укажите адрес и порт SOCKS5 или отключите прокси",
                ));
                return;
            }
            let snapshot = settings.borrow().clone();
            dialog.set_can_close(false);
            dialog.set_sensitive(false);
            let settings = settings.clone();
            let cmd_tx = cmd_tx.clone();
            glib::spawn_future_local(async move {
                let result = snapshot.with_proxy(raw, enabled).await;
                dialog.set_sensitive(true);
                dialog.set_can_close(true);
                let Ok(updated) = result else {
                    dialog.add_toast(adw::Toast::new(
                        "Не удалось сохранить настройки или открыть хранилище секретов",
                    ));
                    return;
                };
                let proxy_url = updated.effective_proxy();
                settings.replace(updated);
                let _ = cmd_tx.send(TgCommand::SetProxy { proxy_url });
                dialog.close();
            });
        }
    ));
    dialog.add(&page);
    dialog.present(Some(parent));
}

fn add_privacy(
    content: &adw::PreferencesPage,
    settings: Rc<RefCell<AppSettings>>,
    tx: UnboundedSender<TgCommand>,
    dialog: &adw::PreferencesDialog,
) {
    let group = adw::PreferencesGroup::builder()
        .title("Конфиденциальность и безопасность")
        .build();
    content.add(&group);
    let choices = gtk::StringList::new(&["Имя и текст", "Только имя", "Скрыть всё"]);
    let notifications = adw::ComboRow::builder()
        .title("Уведомления")
        .model(&choices)
        .selected(settings.borrow().notifications)
        .build();
    let st = settings.clone();
    notifications.connect_selected_notify(move |row| {
        let mut s = st.borrow_mut();
        s.notifications = row.selected();
        s.save();
    });
    group.add(&notifications);
    let history = adw::SwitchRow::builder()
        .title("Хранить историю на устройстве")
        .subtitle("При отключении локальная история удаляется")
        .active(settings.borrow().history)
        .build();
    let st = settings.clone();
    history.connect_active_notify(move |row| {
        let mut s = st.borrow_mut();
        s.history = row.is_active();
        s.save();
        let row = row.downgrade();
        glib::spawn_future_local(async move {
            if !matches!(
                gio::spawn_blocking(|| privacy::prune(false)).await,
                Ok(Ok(()))
            ) && let Some(row) = row.upgrade()
            {
                row.set_subtitle("Не удалось удалить весь кеш");
            }
        });
    });
    let storage = adw::PreferencesGroup::builder()
        .title("Хранение данных")
        .build();
    content.add(&storage);
    storage.add(&history);
    let days = adw::SpinRow::with_range(1., 365., 1.);
    days.set_title("Срок хранения кеша, дней");
    days.set_value(settings.borrow().days as f64);
    let st = settings.clone();
    days.connect_value_notify(move |row| {
        let mut s = st.borrow_mut();
        s.days = row.value() as u32;
        s.save();
        drop(gio::spawn_blocking(|| privacy::prune(false)));
    });
    storage.add(&days);
    let clear = gtk::Button::with_label("Очистить локальный кеш");
    let overlay = dialog.downgrade();
    clear.connect_clicked(move |button| {
        let Some(overlay) = overlay.upgrade() else {
            return;
        };
        button.set_sensitive(false);
        let button = button.clone();
        glib::spawn_future_local(async move {
            let cleared = matches!(
                gio::spawn_blocking(|| privacy::prune(true)).await,
                Ok(Ok(()))
            );
            button.set_sensitive(true);
            overlay.add_toast(adw::Toast::new(if cleared {
                "Кеш очищен"
            } else {
                "Ошибка очистки кеша"
            }));
        });
    });
    storage.add(&clear);

    let lock = adw::PreferencesGroup::builder()
        .title("Блокировка приложения")
        .description("Ctrl+L или блокировка рабочего стола. Пароль защищает ключ данных. Без пароля восстановить их нельзя. Чтобы отключить защиту, укажите только текущий пароль.").build();
    content.add(&lock);
    let old = adw::PasswordEntryRow::builder()
        .title("Текущий пароль")
        .visible(privacy::protected())
        .build();
    let new = adw::PasswordEntryRow::builder()
        .title("Новый пароль (от 8 символов)")
        .build();
    let repeat = adw::PasswordEntryRow::builder()
        .title("Повторите пароль")
        .build();
    let apply = gtk::Button::with_label("Изменить пароль");
    for row in [&old, &new, &repeat] {
        lock.add(row);
    }
    lock.add(&apply);
    let overlay = dialog.downgrade();
    apply.connect_clicked(move |_| {
        let Some(overlay) = overlay.upgrade() else {
            return;
        };
        let pass = new.text();
        if pass != repeat.text() || (!pass.is_empty() && pass.chars().count() < 8) {
            overlay.add_toast(adw::Toast::new("Проверьте длину и повтор пароля"));
            return;
        }
        let current = old.text().to_string();
        let pass = pass.to_string();
        for row in [&old, &new, &repeat] {
            row.set_text("");
        }
        overlay.set_sensitive(false);
        overlay.set_can_close(false);
        let old = old.clone();
        glib::spawn_future_local(async move {
            let result =
                gio::spawn_blocking(move || privacy::change_password(&current, &pass)).await;
            overlay.set_sensitive(true);
            overlay.set_can_close(true);
            old.set_visible(privacy::protected());
            let message = if matches!(result, Ok(Ok(()))) {
                "Пароль изменён"
            } else {
                "Проверьте пароль и хранилище секретов"
            };
            overlay.add_toast(adw::Toast::new(message));
        });
    });
    let idle = adw::SpinRow::with_range(1., 60., 1.);
    idle.set_title("Блокировка без активности, мин");
    idle.set_value(settings.borrow().idle_minutes as f64);
    idle.connect_value_notify(move |row| {
        let mut s = settings.borrow_mut();
        s.idle_minutes = row.value() as u32;
        s.save();
    });
    lock.add(&idle);
    let logout = gtk::Button::builder()
        .label("Выйти из аккаунта")
        .css_classes(["destructive-action"])
        .build();
    let parent = dialog.downgrade();
    logout.connect_clicked(move |_| {
        let Some(parent) = parent.upgrade() else { return };
        let confirm = adw::AlertDialog::builder()
            .heading("Завершить сеанс Telegram?")
            .body("Приложение удалит сессию, историю и аватары, затем закроется. Настройки прокси сохранятся.")
            .build();
        confirm.add_responses(&[("cancel", "Отмена"), ("logout", "Выйти")]);
        confirm.set_default_response(Some("cancel"));
        confirm.set_close_response("cancel");
        confirm.set_response_appearance("logout", adw::ResponseAppearance::Destructive);
        let tx = tx.clone();
        let weak = parent.downgrade();
        confirm.connect_response(Some("logout"), move |_, _| {
            if let Some(d) = weak.upgrade() { d.close(); }
            let _ = tx.send(TgCommand::Logout);
        });
        confirm.present(Some(&parent));
    });
    let account = adw::PreferencesGroup::new();
    account.add(&logout);
    content.add(&account);
}

#[test]
#[ignore = "Requires a GTK display"]
fn preferences_and_authentication() {
    adw::init().unwrap();
    let window = adw::ApplicationWindow::builder()
        .default_width(480)
        .default_height(640)
        .build();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let auth = super::auth::AuthView::new(tx.clone(), Rc::new(|| {}));
    window.set_content(Some(&auth.widget));
    window.present();
    auth.set_phone_step();
    auth.set_code_step();
    auth.set_password_step("<b> &");
    auth.reset_after_login();
    show_settings_dialog(
        &window,
        tx,
        Rc::new(RefCell::new(AppSettings::parse("", None))),
        true,
        Rc::new(|| {}),
    );
    let dialog = window
        .visible_dialog()
        .and_downcast::<adw::PreferencesDialog>()
        .unwrap();
    assert!(dialog.visible_page().is_some());
    assert!(rx.try_recv().is_err());
    dialog.force_close();
    window.destroy();
}
