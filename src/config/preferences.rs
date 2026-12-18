//! Non-secret preferences. Never pass the proxy URI to a GSettings setter.
use super::{AppSettings, FolderLayout};
use gtk::{gio, gio::prelude::*};
use std::io;

const SCHEMA: &str = "org.example.RustGram";

pub(super) fn open(backend: Option<&gio::SettingsBackend>) -> io::Result<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()
        .and_then(|s| s.lookup(SCHEMA, true))
        .or_else(|| {
            gio::SettingsSchemaSource::from_directory(env!("OUT_DIR"), None, false)
                .ok()?
                .lookup(SCHEMA, false)
        })
        .ok_or_else(|| io::Error::other("Схема GSettings недоступна"))?;
    Ok(gio::Settings::new_full(&schema, backend, None))
}

impl AppSettings {
    pub(super) fn from_settings(store: &gio::Settings, proxy_from_env: Option<String>) -> Self {
        Self {
            proxy_url: None,
            proxy_from_env,
            proxy_enabled: store.boolean("proxy-enabled"),
            saved_proxy: store.boolean("saved-proxy"),
            notifications: store.uint("notifications"),
            days: store.uint("cache-days"),
            history: store.boolean("history"),
            idle_minutes: store.uint("idle-minutes"),
            start_from_unread: store.boolean("start-from-unread"),
            folder_layout: if store.string("folder-layout") == "top" {
                FolderLayout::Top
            } else {
                FolderLayout::Left
            },
        }
    }

    pub(super) fn save_to(&self, store: &gio::Settings) -> io::Result<()> {
        // Delay the group so a rejected key does not commit a partial update.
        store.delay();
        let result = (|| {
            store.set_boolean("proxy-enabled", self.proxy_enabled)?;
            store.set_boolean("saved-proxy", self.saved_proxy)?;
            store.set_uint("notifications", self.notifications)?;
            store.set_uint("idle-minutes", self.idle_minutes)?;
            store.set_uint("cache-days", self.days)?;
            store.set_boolean("history", self.history)?;
            store.set_boolean("start-from-unread", self.start_from_unread)?;
            store.set_string(
                "folder-layout",
                match self.folder_layout {
                    FolderLayout::Left => "left",
                    FolderLayout::Top => "top",
                },
            )?;
            Ok::<_, gtk::glib::BoolError>(())
        })();
        if result.is_err() {
            store.revert();
            return Err(io::Error::other("Не удалось сохранить настройки"));
        }
        store.apply();
        gio::Settings::sync();
        // Some backends report a write failure only by reverting the values.
        let saved = Self::from_settings(store, None);
        if saved.proxy_enabled != self.proxy_enabled
            || saved.saved_proxy != self.saved_proxy
            || saved.notifications != self.notifications
            || saved.idle_minutes != self.idle_minutes
            || saved.days != self.days
            || saved.history != self.history
            || saved.start_from_unread != self.start_from_unread
            || saved.folder_layout != self.folder_layout
        {
            return Err(io::Error::other(
                "Не удалось проверить сохранённые настройки",
            ));
        }
        Ok(())
    }
}
