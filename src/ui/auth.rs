use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use tokio::sync::mpsc::UnboundedSender;

use crate::services::tg::TgCommand;

#[derive(Clone, Copy, PartialEq)]
enum AuthStep {
    Phone,
    Code,
    Password,
}

pub struct AuthView {
    pub widget: adw::ToolbarView,
    step: Rc<RefCell<AuthStep>>,
    auth_entry: adw::EntryRow,
    password_entry: adw::PasswordEntryRow,
    auth_group: adw::PreferencesGroup,
    auth_btn: gtk::Button,
}

impl AuthView {
    pub fn new(cmd_tx: UnboundedSender<TgCommand>, on_open_proxy: Rc<dyn Fn()>) -> Self {
        let step = Rc::new(RefCell::new(AuthStep::Phone));

        let settings_btn = gtk::Button::builder()
            .icon_name("emblem-system-symbolic")
            .tooltip_text("Настройки подключения")
            .build();
        settings_btn.update_property(&[gtk::accessible::Property::Label("Настройки подключения")]);
        settings_btn.connect_clicked(move |_| on_open_proxy());

        let header = adw::HeaderBar::new();
        header.pack_end(&settings_btn);

        let auth_entry = adw::EntryRow::builder()
            .title("Номер телефона")
            .input_purpose(gtk::InputPurpose::Phone)
            .build();

        let password_entry = adw::PasswordEntryRow::builder()
            .title("Пароль двухэтапной проверки")
            .visible(false)
            .build();

        let auth_group = adw::PreferencesGroup::builder()
            .title("Вход в Telegram")
            .description("Укажите код страны, например +7")
            .build();
        auth_group.add(&auth_entry);
        auth_group.add(&password_entry);

        let auth_btn = gtk::Button::builder()
            .label("Получить код")
            .css_classes(["suggested-action", "pill"])
            .halign(gtk::Align::Center)
            .build();

        for entry in [&auth_entry, password_entry.upcast_ref::<adw::EntryRow>()] {
            let button = auth_btn.downgrade();
            entry.connect_entry_activated(move |_| {
                if let Some(button) = button.upgrade().filter(|btn| btn.is_sensitive()) {
                    button.emit_clicked();
                }
            });
        }

        let auth_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .spacing(24)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();
        auth_box.append(&auth_group);
        auth_box.append(&auth_btn);

        let auth_clamp = adw::Clamp::builder()
            .maximum_size(420)
            .child(&auth_box)
            .build();

        let widget = adw::ToolbarView::new();
        widget.add_top_bar(&header);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&auth_clamp)
            .build();
        widget.set_content(Some(&scroll));

        {
            let auth_entry = auth_entry.clone();
            let password_entry = password_entry.clone();
            let step = Rc::clone(&step);
            auth_btn.connect_clicked(move |btn| {
                let current_step = *step.borrow();
                let val = match current_step {
                    AuthStep::Password => password_entry.text().to_string(),
                    _ => auth_entry.text().trim().to_string(),
                };
                if val.is_empty() {
                    return;
                }
                btn.set_sensitive(false);
                match current_step {
                    AuthStep::Phone => {
                        let _ = cmd_tx.send(TgCommand::RequestCode { phone: val });
                    }
                    AuthStep::Code => {
                        let _ = cmd_tx.send(TgCommand::SubmitCode { code: val });
                    }
                    AuthStep::Password => {
                        password_entry.set_text("");
                        let _ = cmd_tx.send(TgCommand::SubmitPassword { password: val });
                    }
                }
            });
        }

        Self {
            widget,
            step,
            auth_entry,
            password_entry,
            auth_group,
            auth_btn,
        }
    }

    pub fn set_phone_step(&self) {
        *self.step.borrow_mut() = AuthStep::Phone;
        self.auth_entry.set_visible(true);
        self.password_entry.set_visible(false);
        self.auth_btn.set_label("Получить код");
        self.auth_entry.set_title("Номер телефона");
        self.auth_entry.set_input_purpose(gtk::InputPurpose::Phone);
        self.auth_group
            .set_description(Some("Укажите код страны, например +7"));
        self.auth_btn.set_sensitive(true);
    }

    pub fn set_code_step(&self) {
        *self.step.borrow_mut() = AuthStep::Code;
        self.auth_entry.set_visible(true);
        self.password_entry.set_visible(false);
        self.auth_entry.set_text("");
        self.auth_btn.set_label("Подтвердить код");
        self.auth_entry.set_title("Код из Telegram");
        self.auth_entry.set_input_purpose(gtk::InputPurpose::Digits);
        self.auth_group
            .set_description(Some("Введите полученный код подтверждения"));
        self.auth_btn.set_sensitive(true);
        self.auth_entry.grab_focus();
    }

    pub fn set_password_step(&self, hint: &str) {
        *self.step.borrow_mut() = AuthStep::Password;
        self.auth_entry.set_text("");
        self.auth_entry.set_visible(false);
        self.password_entry.set_visible(true);
        self.password_entry.set_text("");
        self.auth_btn.set_label("Войти");
        let description = if hint.trim().is_empty() {
            "Введите пароль двухэтапной проверки Telegram".to_string()
        } else {
            format!("Подсказка: {}", gtk::glib::markup_escape_text(hint))
        };
        self.auth_group.set_description(Some(&description));
        self.auth_btn.set_sensitive(true);
        self.password_entry.grab_focus();
    }

    pub fn reset_after_login(&self) {
        self.auth_entry.set_text("");
        self.password_entry.set_text("");
        self.auth_btn.set_sensitive(true);
    }

    pub fn set_sensitive(&self, sensitive: bool) {
        self.auth_btn.set_sensitive(sensitive);
    }
}
