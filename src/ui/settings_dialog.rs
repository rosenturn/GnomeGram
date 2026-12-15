use std::cell::RefCell;
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use tokio::sync::mpsc::UnboundedSender;

use crate::tg::TgCommand;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderLayout {
    Left,
    Top,
}

#[derive(Debug, Clone)]
pub struct AppSettings {
    pub proxy_url: Option<String>,
    pub start_from_unread: bool,
    pub folder_layout: FolderLayout,
}

impl AppSettings {
    pub fn config_path() -> PathBuf {
        glib::user_config_dir()
            .join("rustgram")
            .join("settings.conf")
    }

    pub fn load(initial_proxy: Option<String>) -> Self {
        let mut settings = Self {
            proxy_url: initial_proxy,
            start_from_unread: false,
            folder_layout: FolderLayout::Left,
        };

        if let Ok(content) = fs::read_to_string(Self::config_path()) {
            for line in content.lines() {
                let Some((k, v)) = line.split_once('=') else {
                    continue;
                };
                match k.trim() {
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

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
            #[cfg(unix)]
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }

        let layout_str = match self.folder_layout {
            FolderLayout::Left => "left",
            FolderLayout::Top => "top",
        };
        let body = format!(
            "start_from_unread={}\nfolder_layout={}\n",
            self.start_from_unread, layout_str
        );

        let tmp_path = path.with_extension("tmp");
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        opts.mode(0o600);

        if let Ok(mut file) = opts.open(&tmp_path) {
            if file.write_all(body.as_bytes()).is_ok() && file.sync_all().is_ok() {
                drop(file);
                #[cfg(unix)]
                let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
                let _ = fs::rename(&tmp_path, &path);
            }
        }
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

    let current_proxy = settings.borrow().proxy_url.clone().unwrap_or_default();

    let proxy_entry = adw::EntryRow::builder()
        .title("SOCKS5 прокси (host:port или socks5://...)")
        .text(&current_proxy)
        .build();

    let proxy_group = adw::PreferencesGroup::builder()
        .title("Сеть и прокси")
        .description("Оставьте пустым для прямого подключения")
        .build();
    proxy_group.add(&proxy_entry);

    let save_proxy_btn = gtk::Button::builder()
        .label("Применить прокси")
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

        let layout_model = gtk::StringList::new(&["Слева от списка чатов", "Сверху над списком чатов"]);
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
            let proxy_val = if raw.is_empty() { None } else { Some(raw) };
            {
                let mut st = settings.borrow_mut();
                st.proxy_url = proxy_val.clone();
                st.save();
            }
            let _ = cmd_tx.send(TgCommand::SetProxy {
                proxy_url: proxy_val,
            });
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
