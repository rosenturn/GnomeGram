use crate::privacy;
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;

use adw::prelude::*;
use gtk::glib;
use tokio::sync::mpsc::UnboundedSender;

use crate::tg::TgCommand;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderLayout {
    Left,
    Top,
}

#[derive(Clone)]
pub struct AppSettings {
    proxy_url: Option<String>,
    pub notifications: u32,
    pub idle_minutes: u32,
    pub days: u32,
    pub history: bool,
    proxy_enabled: bool,
    saved_proxy: bool,
    proxy_from_env: Option<String>,
    pub start_from_unread: bool,
    pub folder_layout: FolderLayout,
}

impl AppSettings {
    pub fn config_path() -> PathBuf {
        glib::user_config_dir()
            .join("rustgram")
            .join("settings.conf")
    }

    pub fn load(initial_proxy: Option<String>) -> std::io::Result<Self> {
        let path = Self::config_path();
        let contents = match fs::read_to_string(&path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let mut st = Self::parse(&contents, initial_proxy);
        if let Some(legacy) = &st.proxy_url {
            privacy::store_proxy(legacy)?;
            st.saved_proxy = !legacy.is_empty();
            st.save_to(Self::config_path())?;
        } else {
            st.proxy_url = match privacy::proxy() {
                Ok(value) => value,
                Err(_) if st.saved_proxy => None,
                Err(error) => return Err(error),
            };
            if st.saved_proxy && st.proxy_url.as_deref().is_none_or(str::is_empty) {
                st.proxy_url = Some(String::new());
            }
        }
        st.apply_limits();
        Ok(st)
    }

    fn apply_limits(&self) {
        privacy::HISTORY.store(self.history, Ordering::Relaxed);
        privacy::DAYS.store(self.days, Ordering::Relaxed);
    }

    #[cfg(test)]
    fn load_from(path: PathBuf, initial_proxy: Option<String>) -> Self {
        Self::parse(&fs::read_to_string(path).unwrap_or_default(), initial_proxy)
    }

    pub(super) fn parse(content: &str, initial_proxy: Option<String>) -> Self {
        let mut settings = Self {
            proxy_url: None,
            notifications: 1,
            idle_minutes: 5,
            days: 30,
            history: true,
            proxy_enabled: true,
            saved_proxy: false,
            proxy_from_env: initial_proxy,
            start_from_unread: false,
            folder_layout: FolderLayout::Left,
        };

        {
            for line in content.lines() {
                let Some((k, v)) = line.split_once('=') else {
                    continue;
                };
                match k.trim() {
                    "notifications" => {
                        settings.notifications = v.parse::<u32>().unwrap_or(1).min(2)
                    }
                    "idle_minutes" => {
                        settings.idle_minutes = v.parse::<u32>().unwrap_or(5).clamp(1, 60)
                    }
                    "days" => settings.days = v.parse::<u32>().unwrap_or(30).clamp(1, 365),
                    "history" => settings.history = v.trim() == "true",
                    "saved_proxy" => settings.saved_proxy = v.trim() == "true",
                    "proxy_enabled" => settings.proxy_enabled = v.trim() == "true",
                    "proxy_url" => settings.proxy_url = Some(v.trim().to_owned()),
                    "start_from_unread" => {
                        settings.start_from_unread = v.trim() == "true";
                    }
                    "folder_layout" => {
                        settings.folder_layout = match v.trim() {
                            "top" => FolderLayout::Top,
                            _ => FolderLayout::Left,
                        };
                    }
                    _ => {}
                }
            }
        }

        settings
    }

    pub fn startup_proxy(&self) -> Result<Option<String>, ()> {
        let url = self.effective_proxy();
        if self.saved_proxy && self.proxy_enabled && url.is_none() {
            Err(())
        } else {
            Ok(url)
        }
    }

    pub fn effective_proxy(&self) -> Option<String> {
        self.configured_proxy().filter(|_| self.proxy_enabled)
    }

    fn configured_proxy(&self) -> Option<String> {
        self.proxy_url
            .clone()
            .or_else(|| self.proxy_from_env.clone())
            .filter(|url| !url.is_empty())
    }

    pub fn save(&self) {
        self.apply_limits();
        if self.save_to(Self::config_path()).is_err() {
            eprintln!("Не удалось сохранить настройки");
        }
    }

    fn save_to(&self, path: PathBuf) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            crate::make_private(parent)?;
        }

        let layout_str = match self.folder_layout {
            FolderLayout::Left => "left",
            FolderLayout::Top => "top",
        };
        let mut body = format!(
            "start_from_unread={}\nfolder_layout={}\n",
            self.start_from_unread, layout_str
        );

        body.push_str(&format!("saved_proxy={}\n", self.saved_proxy));
        body.push_str(&format!("proxy_enabled={}\n", self.proxy_enabled));
        body.push_str(&format!(
            "notifications={}\nidle_minutes={}\ndays={}\nhistory={}\n",
            self.notifications, self.idle_minutes, self.days, self.history
        ));
        privacy::atomic(&path, body.as_bytes())
    }
}

pub fn show_settings_dialog(
    parent: &impl IsA<gtk::Widget>,
    cmd_tx: UnboundedSender<TgCommand>,
    settings: Rc<RefCell<AppSettings>>,
    show_chat_settings: bool,
    on_settings_changed: Rc<dyn Fn()>,
) {
    let dialog = adw::Dialog::builder()
        .title("Настройки")
        .content_width(440)
        .content_height(if show_chat_settings { 460 } else { 280 })
        .build();

    let current_proxy = settings.borrow().configured_proxy().unwrap_or_default();

    let proxy_entry = adw::PasswordEntryRow::builder()
        .title("SOCKS5 прокси (host:port или socks5://...)")
        .text(&current_proxy)
        .build();

    let proxy_group = adw::PreferencesGroup::builder()
        .title("Сеть и прокси")
        .description("Выключите прокси для прямого подключения. Адрес и пароль сохраняются в системном хранилище секретов.")
        .build();
    proxy_group.add(&proxy_entry);

    let save_proxy_btn = gtk::Button::builder()
        .label("Применить")
        .css_classes(["suggested-action", "pill"])
        .halign(gtk::Align::End)
        .margin_top(8)
        .build();

    let content_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(16)
        .margin_top(16)
        .margin_bottom(20)
        .margin_start(16)
        .margin_end(16)
        .build();

    content_box.append(&proxy_group);
    let proxy_enabled = adw::SwitchRow::builder()
        .title("Использовать прокси")
        .active(!matches!(settings.borrow().startup_proxy(), Ok(None)))
        .build();
    let toggle = proxy_enabled.clone();
    proxy_entry.connect_changed(move |entry| {
        toggle.set_active(!entry.text().trim().is_empty());
    });
    proxy_group.add(&proxy_enabled);
    content_box.append(&save_proxy_btn);

    if show_chat_settings {
        let chat_group = adw::PreferencesGroup::builder()
            .title("Чаты и папки")
            .build();

        let unread_switch = adw::SwitchRow::builder()
            .title("Открывать на непрочитанных сообщениях")
            .subtitle("Прокручивать к первому непрочитанному сообщению при входе в чат")
            .active(settings.borrow().start_from_unread)
            .build();

        let layout_model =
            gtk::StringList::new(&["Слева от списка чатов", "Сверху над списком чатов"]);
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
        content_box.append(&chat_group);
        add_privacy(&content_box, settings.clone(), cmd_tx.clone(), &dialog);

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

    {
        let settings = Rc::clone(&settings);
        let dialog_clone = dialog.clone();
        let entry_clone = proxy_entry.clone();
        save_proxy_btn.connect_clicked(move |_| {
            let raw = entry_clone.text().trim().to_string();
            if proxy_enabled.is_active() && raw.is_empty() {
                entry_clone.set_title("Укажите прокси или отключите его");
                return;
            }
            let proxy_url = {
                let mut st = settings.borrow_mut();
                if st.configured_proxy().unwrap_or_default() != raw {
                    if privacy::store_proxy(&raw).is_err() {
                        entry_clone.set_title("Ошибка хранилища секретов");
                        return;
                    }
                    st.saved_proxy = !raw.is_empty();
                    st.proxy_url = Some(raw);
                }
                st.proxy_enabled = proxy_enabled.is_active();
                if st.save_to(AppSettings::config_path()).is_err() {
                    entry_clone.set_title("Ошибка сохранения настроек");
                    return;
                }
                st.effective_proxy()
            };
            let _ = cmd_tx.send(TgCommand::SetProxy { proxy_url });
            dialog_clone.close();
        });
    }

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&content_box)
        .build();

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&scroll));

    dialog.set_child(Some(&toolbar));
    dialog.present(Some(parent));
}

fn add_privacy(
    content: &gtk::Box,
    settings: Rc<RefCell<AppSettings>>,
    tx: UnboundedSender<TgCommand>,
    dialog: &adw::Dialog,
) {
    let group = adw::PreferencesGroup::builder()
        .title("Конфиденциальность и безопасность")
        .build();
    content.append(&group);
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
        if privacy::prune(false).is_err() {
            row.set_subtitle("Не удалось удалить весь кеш");
        }
    });
    group.add(&history);
    let days = adw::SpinRow::with_range(1., 365., 1.);
    days.set_title("Удалять файлы кеша без изменений, дней");
    days.set_value(settings.borrow().days as f64);
    let st = settings.clone();
    days.connect_value_notify(move |row| {
        let mut s = st.borrow_mut();
        s.days = row.value() as u32;
        s.save();
        let _ = privacy::prune(false);
    });
    group.add(&days);
    let clear = gtk::Button::with_label("Очистить локальный кеш");
    clear.connect_clicked(|button| {
        button.set_label(if privacy::prune(true).is_ok() {
            "Кеш очищен"
        } else {
            "Ошибка очистки кеша"
        })
    });
    group.add(&clear);

    let lock=adw::PreferencesGroup::builder().title("Блокировка приложения")
        .description("Ctrl+L или блокировка рабочего стола. Пароль защищает ключ данных. Без пароля восстановить их нельзя. Чтобы отключить защиту, укажите только текущий пароль.").build();
    content.append(&lock);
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
    apply.connect_clicked(move |btn| {
        let pass = new.text();
        if pass != repeat.text() || (!pass.is_empty() && pass.chars().count() < 8) {
            btn.set_label("Проверьте длину и повтор пароля");
            return;
        }
        if privacy::change_password(&old.text(), &pass).is_err() {
            btn.set_label("Проверьте пароль и хранилище секретов");
            return;
        }
        for row in [&old, &new, &repeat] {
            row.set_text("");
        }
        old.set_visible(privacy::protected());
        btn.set_label("Пароль изменён");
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
    logout.connect_clicked(move |_|{
        let Some(parent)=parent.upgrade() else{return};
        let confirm = adw::AlertDialog::builder()
            .heading("Завершить сеанс Telegram?")
            .body("Приложение удалит сессию, историю и аватары, затем закроется. Настройки прокси сохранятся.")
            .build();
        confirm.add_responses(&[("cancel","Отмена"),("logout","Выйти")]);
        confirm.set_close_response("cancel");
        confirm.set_response_appearance("logout",adw::ResponseAppearance::Destructive);
        let tx=tx.clone();
        let weak=parent.downgrade();
        confirm.connect_response(Some("logout"),move|_,_|{if let Some(d)=weak.upgrade(){d.close();}let _=tx.send(TgCommand::Logout);});
        confirm.present(Some(&parent));
    });
    content.append(&logout);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_default_and_missing_configured_proxy_blocks_connection() {
        let root = std::env::temp_dir().join(format!(
            "gnomegram-settings-{}-{}",
            std::process::id(),
            glib::monotonic_time()
        ));
        fs::create_dir(&root).unwrap();
        let path = root.join("settings.conf");
        let mut settings = AppSettings::load_from(path.clone(), None);
        assert_eq!(settings.effective_proxy(), None);
        settings.proxy_url = Some("localhost:1080".into());
        settings.saved_proxy = true;
        settings.save_to(path.clone()).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("localhost"));
        let mut reopened = AppSettings::load_from(path.clone(), None);
        assert!(reopened.startup_proxy().is_err());
        reopened.proxy_url = settings.proxy_url.clone();
        assert_eq!(reopened.effective_proxy(), settings.proxy_url);
        reopened.proxy_enabled = false;
        reopened.save_to(path.clone()).unwrap();
        let direct = AppSettings::load_from(path.clone(), Some("localhost:9999".into()));
        assert_eq!(direct.effective_proxy(), None);
        assert_eq!(direct.configured_proxy().as_deref(), Some("localhost:9999"));
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
