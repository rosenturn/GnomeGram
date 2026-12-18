//! Persistent preferences. Proxy credentials are held separately in libsecret.
mod preferences;
redacted_debug!(AppSettings);
use crate::services::privacy;
use gio::prelude::*;
use gtk::{gio, glib};
use std::{path::PathBuf, sync::atomic::Ordering};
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
    fn config_path() -> PathBuf {
        glib::user_config_dir()
            .join("rustgram")
            .join("settings.conf")
    }

    /// Migrate legacy credentials before returning any network configuration.
    pub(crate) fn load(initial_proxy: Option<String>) -> std::io::Result<Self> {
        let path = Self::config_path();
        privacy::make_private(
            path.parent()
                .ok_or_else(|| std::io::Error::other("Нет каталога настроек"))?,
        )?;
        let store = preferences::open(None)?;
        let st = Self::load_from(
            &path,
            &store,
            initial_proxy,
            privacy::proxy,
            privacy::store_proxy,
        )?;
        st.apply_limits();
        Ok(st)
    }

    fn apply_limits(&self) {
        privacy::HISTORY.store(self.history, Ordering::Relaxed);
        privacy::DAYS.store(self.days, Ordering::Relaxed);
    }

    fn load_from(
        path: &std::path::Path,
        store: &gio::Settings,
        initial_proxy: Option<String>,
        lookup: impl FnOnce() -> std::io::Result<Option<String>>,
        put: impl FnOnce(&str) -> std::io::Result<()>,
    ) -> std::io::Result<Self> {
        let mut st = match privacy::read_limited(path, 64 * 1024) {
            Ok(bytes) => {
                let contents = std::str::from_utf8(&bytes)
                    .map_err(|_| std::io::Error::other("Ошибка формата настроек"))?;
                let mut st = Self::parse(contents, initial_proxy);
                if let Some(legacy) = st.proxy_url.as_deref() {
                    put(legacy)?;
                    st.saved_proxy = !legacy.is_empty();
                }
                // A failed migration must leave the old settings available for retry.
                st.save_to(store)?;
                std::fs::remove_file(path)?;
                st
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Self::from_settings(store, initial_proxy)
            }
            Err(e) => return Err(e),
        };
        if st.proxy_url.is_none() {
            st.proxy_url = match lookup() {
                Ok(value) => value,
                Err(_) if st.saved_proxy => None,
                Err(error) => return Err(error),
            };
        }
        if st.saved_proxy && st.proxy_url.as_deref().is_none_or(str::is_empty) {
            st.proxy_url = Some(String::new());
        }
        Ok(st)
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

    /// Fail closed if the configured proxy cannot be recovered or parsed.
    pub(crate) fn startup_proxy(&self) -> Result<Option<String>, crate::model::ProxyError> {
        let url = self.effective_proxy();
        if self.saved_proxy && self.proxy_enabled && url.is_none() {
            return Err(crate::model::ProxyError::Unavailable);
        }
        if url.as_deref().is_some_and(|v| !valid_proxy(v)) {
            return Err(crate::model::ProxyError::InvalidAddress);
        }
        Ok(url)
    }

    pub(crate) fn effective_proxy(&self) -> Option<String> {
        self.configured_proxy()
            .filter(|_| self.proxy_enabled)
            .map(str::to_owned)
    }

    pub(crate) fn configured_proxy(&self) -> Option<&str> {
        self.proxy_url
            .as_deref()
            .or(self.proxy_from_env.as_deref())
            .filter(|url| !url.is_empty())
    }

    /// Queue writes in UI order. A slow fsync must not overwrite newer preferences.
    pub(crate) fn save(&self) {
        self.apply_limits();
        let snapshot = self.clone();
        let hold = gio::Application::default().map(|app| app.hold());
        glib::spawn_future_local(async move {
            let _hold = hold;
            if snapshot.persist(None).await.is_err() {
                glib::g_warning!("Gnomegram", "Не удалось сохранить настройки");
            }
        });
    }

    pub(crate) async fn with_proxy(mut self, raw: String, enabled: bool) -> std::io::Result<Self> {
        let changed = self.configured_proxy().unwrap_or_default() != raw;
        if changed {
            self.saved_proxy = !raw.is_empty();
            self.proxy_url = Some(raw);
        }
        self.proxy_enabled = enabled;
        self.persist(if changed {
            self.proxy_url.clone()
        } else {
            None
        })
        .await?;
        Ok(self)
    }

    async fn persist(&self, proxy: Option<String>) -> std::io::Result<()> {
        static WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let guard = WRITES.lock().await;
        let snapshot = self.clone();
        gio::spawn_blocking(move || {
            let _guard = guard;
            if let Some(raw) = proxy {
                privacy::store_proxy(&raw)?;
            }
            snapshot.save_to(&preferences::open(None)?)
        })
        .await
        .map_err(|_| std::io::Error::other("Ошибка записи настроек"))?
    }
}

/// Only SOCKS5 authorities are accepted. An invalid proxy must never imply a direct connection.
pub(crate) fn valid_proxy(raw: &str) -> bool {
    if raw.len() > 4096 || raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let authority = raw.strip_prefix("socks5://").unwrap_or(raw);
    if authority.contains(['/', '?', '#', '\\']) {
        return false;
    }
    glib::Uri::parse(&format!("socks5://{authority}"), glib::UriFlags::NONE).is_ok_and(|uri| {
        uri.host().is_some_and(|host| !host.is_empty()) && (1..=65535).contains(&uri.port())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_validation_fails_closed() {
        assert!(valid_proxy("socks5://localhost:1080"));
        assert!(valid_proxy("[::1]:1080"));
        for invalid in [
            "http://localhost:80",
            "localhost",
            "host:0",
            "host:80/path",
            "host:1?key",
            "host:1\n",
        ] {
            assert!(!valid_proxy(invalid));
            assert!(
                AppSettings::parse("", Some(invalid.into()))
                    .startup_proxy()
                    .is_err()
            );
        }
    }

    #[test]
    fn migrate_preferences_once_without_credentials() {
        let backend = gio::memory_settings_backend_new();
        let store = preferences::open(Some(&backend)).unwrap();
        let root = std::env::temp_dir().join(format!(
            "gg-settings-{}-{}",
            std::process::id(),
            glib::monotonic_time()
        ));
        privacy::make_private(&root).unwrap();
        let path = root.join("settings.conf");
        let defaults = AppSettings::from_settings(&store, None);
        assert_eq!(defaults.startup_proxy(), Ok(None));
        assert_eq!(defaults.days, 30);
        privacy::atomic(&path,b"days=44\nidle_minutes=12\nnotifications=2\nfolder_layout=top\nhistory=false\nstart_from_unread=true\nproxy_url=localhost:1080\n").unwrap();
        let failed = AppSettings::load_from(
            &path,
            &store,
            None,
            || Ok(None),
            |_| Err(std::io::Error::other("locked")),
        );
        assert!(failed.is_err() && path.exists());
        let migrated = AppSettings::load_from(
            &path,
            &store,
            None,
            || Ok(None),
            |v| {
                assert_eq!(v, "localhost:1080");
                Ok(())
            },
        )
        .unwrap();
        assert!(!path.exists());
        assert_eq!(
            migrated.effective_proxy().as_deref(),
            Some("localhost:1080")
        );
        let store = preferences::open(Some(&backend)).unwrap();
        assert_eq!(store.settings_schema().unwrap().list_keys().len(), 8);
        for key in store.settings_schema().unwrap().list_keys() {
            assert!(!store.value(&key).print(false).contains("localhost"));
        }
        let mut reopened = AppSettings::load_from(
            &path,
            &store,
            Some("localhost:9999".into()),
            || Ok(None),
            |_| unreachable!(),
        )
        .unwrap();
        assert!(reopened.startup_proxy().is_err());
        assert_eq!(
            (reopened.days, reopened.idle_minutes, reopened.notifications),
            (44, 12, 2)
        );
        assert!(reopened.start_from_unread && !reopened.history);
        assert_eq!(reopened.folder_layout, FolderLayout::Top);
        reopened.proxy_enabled = false;
        reopened.save_to(&store).unwrap();
        assert_eq!(
            AppSettings::from_settings(&store, Some("localhost:9999".into())).startup_proxy(),
            Ok(None)
        );
        std::fs::remove_dir(root).unwrap();
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires tests/private_keyring.py with a disposable Secret Service"]
fn private_secret_service() -> std::io::Result<()> {
    let root = PathBuf::from(std::env::var_os("GNOMEGRAM_TEST_ROOT").expect("isolated test root"));
    assert_eq!(
        std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(),
        format!("unix:path={}/bus", root.display())
    );
    assert_eq!(glib::user_cache_dir(), root.join("cache"));
    assert_eq!(glib::user_config_dir(), root.join("config"));
    assert_eq!(glib::user_data_dir(), root.join("data"));
    assert_eq!(std::env::var("GSETTINGS_BACKEND").unwrap(), "keyfile");
    privacy::make_private(&glib::user_data_dir().join("rustgram"))?;
    assert!(privacy::try_unlock()?);
    let path = AppSettings::config_path();
    privacy::make_private(path.parent().unwrap())?;
    privacy::atomic(&path, b"proxy_url=localhost:1080\nnotifications=2\n")?;
    let first = AppSettings::load(None)?;
    assert!(first.saved_proxy && !path.exists());
    privacy::change_password("", "temporary")?;
    assert!(!privacy::try_unlock()?);
    assert!(privacy::unlock("incorrect").is_err());
    privacy::unlock("temporary")?;
    let reopened = AppSettings::load(None)?;
    assert!(reopened.configured_proxy() == Some("localhost:1080"));
    assert_eq!(reopened.notifications, 2);
    // Test the same retention paths as logout, without connecting an account.
    let cache = privacy::cache_root();
    privacy::make_private(&cache)?;
    for path in [
        "avatars/old.jpg",
        "history-v1/1/2",
        "avatars-v2/current.jpg",
        "history-v2/1/-2",
    ] {
        privacy::cache_write(&cache.join(path), b"test")?;
    }
    privacy::prune(true)?;
    for dir in [
        "avatars",
        "history-v1",
        privacy::AVATAR_DIR,
        privacy::HISTORY_DIR,
    ] {
        assert!(cache.join(dir).read_dir()?.next().is_none());
    }
    privacy::change_password("temporary", "")?;
    assert!(privacy::try_unlock()?);
    Ok(())
}
