mod tg;
mod ui;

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
    let api_hash = env::var("TG_API_HASH")
        .expect("Задайте переменную окружения TG_API_HASH");
    let proxy_url = env::var("TG_PROXY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let data_dir = glib::user_data_dir().join("rustgram");
    let _ = fs::create_dir_all(&data_dir);
    #[cfg(unix)]
    let _ = fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700));

    let session_path = data_dir.join("rustgram.session");
    #[cfg(unix)]
    if session_path.exists() {
        let _ = fs::set_permissions(&session_path, fs::Permissions::from_mode(0o600));
    }

    let cache_root = glib::user_cache_dir().join("rustgram");
    let avatar_cache_dir = cache_root.join("avatars");
    let _ = fs::create_dir_all(&avatar_cache_dir);
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(&cache_root, fs::Permissions::from_mode(0o700));
        let _ = fs::set_permissions(&avatar_cache_dir, fs::Permissions::from_mode(0o700));
    }

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = async_channel::unbounded();

    let proxy_for_worker = proxy_url.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Не удалось создать Tokio runtime");
        rt.block_on(tg::run_telegram_worker(
            api_id,
            api_hash,
            session_path,
            avatar_cache_dir,
            proxy_for_worker,
            cmd_rx,
            ev_tx,
        ));
    });

    // ID должен совпадать с полем "id" в Flatpak-манифесте (org.gnome.Example.json),
    // иначе портал уведомлений GNOME не пропустит gio::Notification.
    let app = adw::Application::builder()
        .application_id("org.example.RustGram")
        .build();

    let ev_rx_cell = RefCell::new(Some(ev_rx));
    app.connect_activate(move |app| {
        if let Some(rx) = ev_rx_cell.borrow_mut().take() {
            ui::build_ui(app, cmd_tx.clone(), rx, proxy_url.clone());
        }
    });

    app.run()
}
