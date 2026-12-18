use crate::{
    config::AppSettings,
    services::{privacy, tg},
    ui,
};
use std::cell::RefCell;
use std::env;

use adw::prelude::*;
use gtk::{gio, glib};

/// Run the GTK application and join its Telegram worker on shutdown.
pub(crate) fn run() -> glib::ExitCode {
    let Some(api_id) = env::var("TG_API_ID")
        .ok()
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|id| *id > 0)
    else {
        glib::g_warning!("Gnomegram", "Проверьте переменную TG_API_ID");
        return glib::ExitCode::FAILURE;
    };
    let Some(api_hash) = env::var("TG_API_HASH")
        .ok()
        .filter(|s| !s.trim().is_empty())
    else {
        glib::g_warning!("Gnomegram", "Задайте переменную TG_API_HASH");
        return glib::ExitCode::FAILURE;
    };
    let proxy_url = env::var("TG_PROXY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let app = adw::Application::builder()
        .application_id("org.example.RustGram")
        .build();
    app.set_accels_for_action("win.preferences", &["<Control>comma"]);
    app.set_accels_for_action("win.shortcuts", &["<Control>question"]);
    app.set_accels_for_action("win.find", &["<Control>f"]);

    let backend = std::rc::Rc::new(RefCell::new(None));
    let running = backend.clone();
    app.set_accels_for_action("app.lock", &["<Control>l"]);
    let startup = RefCell::new(Some((tg::Credentials { api_id, api_hash }, proxy_url)));
    app.connect_activate(move |app| {
        if let Some(window) = app.windows().into_iter().find(|w| w.is_visible()) {
            window.present();
            return;
        }
        if !app.windows().is_empty() {
            return;
        }
        let running = running.clone();
        // A second activation can arrive while the keyring is still opening.
        let Some((credentials, proxy)) = startup.take() else {
            return;
        };
        let application = app.clone();
        let hold = app.hold();
        glib::spawn_future_local(async move {
            let Ok(Ok((data, cache, unlocked))) = gio::spawn_blocking(|| -> std::io::Result<_> {
                let data = glib::user_data_dir().join("rustgram");
                let cache = privacy::cache_root();
                privacy::make_private(&data)?;
                privacy::make_private(&cache)?;
                let unlocked = privacy::try_unlock()?;
                Ok((data, cache, unlocked))
            })
            .await
            else {
                show_storage_error(&application);
                return;
            };
            let ready = {
                let application = application.clone();
                move || {
                    glib::spawn_future_local(async move {
                        let _hold = hold;
                        start(&application, running, credentials, proxy, data, cache).await;
                    });
                }
            };
            if unlocked {
                ready();
            } else {
                ui::lock::gate(&application, ready);
            }
        });
    });
    let result = app.run();
    if let Some((stop, handle)) = backend.take() {
        let _ = stop.send(());
        let _ = handle.join();
    }
    result
}

type Worker = (
    tokio::sync::oneshot::Sender<()>,
    std::thread::JoinHandle<()>,
);

async fn start(
    application: &adw::Application,
    running: std::rc::Rc<RefCell<Option<Worker>>>,
    credentials: tg::Credentials,
    proxy: Option<String>,
    data: std::path::PathBuf,
    cache: std::path::PathBuf,
) {
    let Ok(Ok((settings, incompatible))) = gio::spawn_blocking(move || -> std::io::Result<_> {
        let settings = AppSettings::load(proxy)?;
        privacy::prune(false)?;
        Ok((
            settings,
            privacy::incompatible_cache(&privacy::cache_root())?,
        ))
    })
    .await
    else {
        show_storage_error(application);
        return;
    };
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = async_channel::bounded(128);
    if incompatible {
        let _ = ev_tx.try_send(tg::TgEvent::Info(
            "Версии кеша несовместимы. Кеш будет пересоздан при загрузке чатов из Telegram.".into(),
        ));
    }
    let close = ev_rx.clone();
    application.connect_shutdown(move |_| {
        close.close();
    });
    let (stop, stop_rx) = tokio::sync::oneshot::channel();
    let proxy = settings.startup_proxy();
    let handle = std::thread::Builder::new()
        .name("telegram".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            else {
                let _ = ev_tx.send_blocking(tg::TgEvent::Error(
                    "Не удалось запустить сетевую службу".into(),
                ));
                return;
            };
            rt.block_on(tg::run_telegram_worker(
                credentials,
                data.join("rustgram.session"),
                cache.join(privacy::AVATAR_DIR),
                proxy,
                cmd_rx,
                ev_tx,
                stop_rx,
            ));
            rt.shutdown_timeout(std::time::Duration::from_secs(2));
        });
    let Ok(handle) = handle else {
        show_storage_error(application);
        return;
    };
    running.replace(Some((stop, handle)));
    ui::build_ui(application, cmd_tx, ev_rx, settings);
}

fn show_storage_error(app: &adw::Application) {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Gnomegram")
        .build();
    let page = adw::StatusPage::builder()
        .title("Не удалось защитить локальные данные")
        .description(
            "Проверьте системное хранилище секретов и права на файлы. Подключение не выполнялось.",
        )
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    window.set_content(Some(&view));
    window.present();
}
