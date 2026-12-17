mod message_text;
mod privacy;
mod tg;
mod ui;
mod video;

use std::cell::RefCell;
use std::env;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use adw::prelude::*;
use gtk::glib;

fn main() -> glib::ExitCode {
    let api_id: i32 = env::var("TG_API_ID")
        .expect("Задайте переменную окружения TG_API_ID")
        .parse()
        .expect("TG_API_ID должен быть числом");
    let api_hash = env::var("TG_API_HASH").expect("Задайте переменную окружения TG_API_HASH");
    let proxy_url = env::var("TG_PROXY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let app = adw::Application::builder()
        .application_id("org.example.RustGram")
        .build();
    let backend = std::rc::Rc::new(RefCell::new(None));
    let running = backend.clone();
    app.connect_activate(move |app| {
        if let Some(window) = app.windows().into_iter().find(|w| w.is_visible()) {
            window.present();
            return;
        }
        if !app.windows().is_empty() {
            return;
        }
        let running = running.clone();
        let api_hash = api_hash.clone();
        let proxy = proxy_url.clone();
        let application = app.clone();
        let data = glib::user_data_dir().join("rustgram");
        let cache = privacy::cache_root();
        for dir in [&data, &cache] {
            if make_private(dir).is_err() {
                show_storage_error(app);
                return;
            }
        }
        ui::lock::gate(app, move || {
            let Ok(settings) = ui::AppSettings::load(proxy).and_then(|st| {
                privacy::prune(false)?;
                privacy::migrate_cache()?;
                Ok(st)
            }) else {
                show_storage_error(&application);
                return;
            };
            let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
            let (ev_tx, ev_rx) = async_channel::unbounded();
            let (stop, stop_rx) = tokio::sync::oneshot::channel();
            let proxy = settings.startup_proxy();
            let handle = std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .expect("Ошибка Tokio");
                rt.block_on(tg::run_telegram_worker(
                    api_id,
                    api_hash,
                    data.join("rustgram.session"),
                    cache.join("avatars"),
                    proxy,
                    cmd_rx,
                    ev_tx,
                    stop_rx,
                ));
                rt.shutdown_timeout(std::time::Duration::from_secs(2));
            });
            running.replace(Some((stop, handle)));
            ui::build_ui(&application, cmd_tx, ev_rx, settings);
        });
    });
    let result = app.run();
    if let Some((stop, handle)) = backend.take() {
        let _ = stop.send(());
        let _ = handle.join();
    }
    result
}

fn make_private(dir: &std::path::Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    if !dir.symlink_metadata()?.is_dir() {
        return Err(std::io::Error::other("Ожидался каталог"));
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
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
