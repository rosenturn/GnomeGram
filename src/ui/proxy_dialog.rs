use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use tokio::sync::mpsc::UnboundedSender;

use crate::tg::TgCommand;

pub fn show_proxy_dialog(
    parent: &impl IsA<gtk::Widget>,
    cmd_tx: UnboundedSender<TgCommand>,
    current_proxy: Rc<RefCell<Option<String>>>,
) {
    let dialog = adw::Dialog::builder()
        .title("Настройки подключения")
        .content_width(420)
        .build();

    let header = adw::HeaderBar::new();

    let proxy_entry = adw::EntryRow::builder()
        .title("SOCKS5 прокси")
        .text(current_proxy.borrow().as_deref().unwrap_or(""))
        .build();

    let group = adw::PreferencesGroup::builder()
        .title("Прокси-сервер")
        .description("Формат: socks5://127.0.0.1:1080 или socks5://user:pass@host:port")
        .build();
    group.add(&proxy_entry);

    let disable_btn = gtk::Button::builder()
        .label("Отключить")
        .css_classes(["destructive-action", "pill"])
        .build();

    let apply_btn = gtk::Button::builder()
        .label("Подключить")
        .css_classes(["suggested-action", "pill"])
        .build();

    let buttons_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::Center)
        .margin_top(16)
        .build();
    buttons_box.append(&disable_btn);
    buttons_box.append(&apply_btn);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(16)
        .margin_bottom(24)
        .margin_start(20)
        .margin_end(20)
        .build();
    content.append(&group);
    content.append(&buttons_box);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    dialog.set_child(Some(&toolbar));

    {
        let dialog = dialog.clone();
        let cmd_tx = cmd_tx.clone();
        let current_proxy = Rc::clone(&current_proxy);
        let proxy_entry = proxy_entry.clone();
        apply_btn.connect_clicked(move |_| {
            let raw = proxy_entry.text().trim().to_string();
            let proxy_url = if raw.is_empty() { None } else { Some(raw) };
            *current_proxy.borrow_mut() = proxy_url.clone();
            let _ = cmd_tx.send(TgCommand::SetProxy { proxy_url });
            dialog.close();
        });
    }

    {
        let dialog = dialog.clone();
        disable_btn.connect_clicked(move |_| {
            *current_proxy.borrow_mut() = None;
            let _ = cmd_tx.send(TgCommand::SetProxy { proxy_url: None });
            dialog.close();
        });
    }

    dialog.present(Some(parent));
}
