use super::AppSettings;
use crate::model::ChatId;
use crate::services::privacy;
use adw::prelude::*;
use gtk::{gio, glib};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

pub fn gate(app: &adw::Application, ready: impl FnOnce() + 'static) {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Gnomegram")
        .default_width(400)
        .default_height(440)
        .build();
    let layout = adw::ToolbarView::new();
    layout.add_top_bar(&adw::HeaderBar::new());
    let page = adw::StatusPage::builder()
        .title("Gnomegram заблокирован")
        .icon_name("system-lock-screen-symbolic")
        .build();
    let controls = gtk::Box::new(gtk::Orientation::Vertical, 12);
    controls.set_halign(gtk::Align::Center);
    let password = gtk::PasswordEntry::builder()
        .placeholder_text("Локальный пароль")
        .visible(privacy::protected())
        .build();
    let button = gtk::Button::builder()
        .label(if privacy::protected() {
            "Разблокировать"
        } else {
            "Повторить попытку"
        })
        .halign(gtk::Align::Center)
        .css_classes(["suggested-action", "pill"])
        .build();
    if !privacy::protected() {
        page.set_description(Some("Не удалось открыть системное хранилище секретов."));
    }
    controls.append(&password);
    controls.append(&button);
    page.set_child(Some(&controls));
    layout.set_content(Some(&page));
    window.set_content(Some(&layout));
    if password.get_visible() {
        password.grab_focus();
    }
    password.update_property(&[gtk::accessible::Property::Label("Локальный пароль")]);
    let ready = Rc::new(RefCell::new(Some(ready)));
    password.connect_activate(glib::clone!(
        #[weak]
        button,
        move |_| {
            if button.is_sensitive() {
                button.emit_clicked();
            }
        }
    ));
    button.connect_clicked(glib::clone!(
        #[weak]
        window,
        #[weak]
        page,
        #[weak]
        password,
        move |button| {
            button.set_sensitive(false);
            let secret = password.text().to_string();
            password.set_text("");
            password.set_sensitive(false);
            glib::spawn_future_local(glib::clone!(
                #[weak]
                window,
                #[weak]
                button,
                #[weak]
                password,
                #[weak]
                page,
                #[strong]
                ready,
                async move {
                    if matches!(
                        gio::spawn_blocking(move || privacy::unlock(&secret)).await,
                        Ok(Ok(()))
                    ) {
                        if let Some(callback) = ready.take() {
                            callback();
                        }
                        window.destroy();
                    } else {
                        button.set_sensitive(true);
                        password.set_sensitive(true);
                        password.grab_focus();
                        page.set_description(Some(
                            "Проверьте пароль и доступ к хранилищу секретов.",
                        ));
                    }
                }
            ));
        }
    ));
    window.connect_close_request(|w| {
        if let Some(app) = w.application() {
            app.quit();
        }
        glib::Propagation::Proceed
    });
    window.present();
}

pub fn install(
    app: &adw::Application,
    window: &adw::ApplicationWindow,
    settings: Rc<RefCell<AppSettings>>,
    notifications: Rc<RefCell<std::collections::HashSet<ChatId>>>,
) -> Rc<Cell<bool>> {
    let locked = Rc::new(Cell::new(false));
    let last = Rc::new(Cell::new(Instant::now()));
    let events = gtk::EventControllerLegacy::new();
    events.set_propagation_phase(gtk::PropagationPhase::Capture);
    let stamp = last.clone();
    events.connect_event(move |_, _| {
        stamp.set(Instant::now());
        glib::Propagation::Proceed
    });
    window.add_controller(events);
    let action = gio::SimpleAction::new("lock", None);
    let state = locked.clone();
    let weak = window.downgrade();
    let stamp = last.clone();
    let pending = notifications.clone();
    app.connect_shutdown(move |app| {
        for id in pending.borrow_mut().drain() {
            app.withdraw_notification(&format!("gnomegram-chat-{id}"));
        }
    });
    let pending = notifications.clone();
    action.connect_activate(move |_, _| {
        let Some(win) = weak.upgrade() else { return };
        if !privacy::protected() || state.replace(true) {
            return;
        }
        let Some(app) = win.application().and_downcast::<adw::Application>() else {
            state.set(false);
            return;
        };
        for id in pending.borrow_mut().drain() {
            app.withdraw_notification(&format!("gnomegram-chat-{id}"));
        }
        super::media::viewer::close_all(&win);
        win.set_visible(false);
        let flag = state.clone();
        let stamp = stamp.clone();
        gate(&app, move || {
            stamp.set(Instant::now());
            flag.set(false);
            win.present();
        });
    });
    app.add_action(&action);

    let on_screen = action.clone();
    app.connect_screensaver_active_notify(move |app| {
        if app.is_screensaver_active() {
            for id in notifications.borrow_mut().drain() {
                app.withdraw_notification(&format!("gnomegram-chat-{id}"));
            }
            on_screen.activate(None);
        }
    });
    let weak = window.downgrade();
    glib::timeout_add_seconds_local(5, move || {
        if weak.upgrade().is_none() {
            return glib::ControlFlow::Break;
        }
        if last.get().elapsed()
            >= Duration::from_secs(u64::from(settings.borrow().idle_minutes) * 60)
        {
            action.activate(None);
        }
        glib::ControlFlow::Continue
    });
    locked
}
