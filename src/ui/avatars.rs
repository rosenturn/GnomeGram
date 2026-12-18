//! Deduplicate reads across dialogs, message rows and profile popovers.
use crate::services::privacy;
use adw::prelude::*;
use gtk::{gdk::Texture, gio, glib};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

pub(super) type TextureCache = Rc<RefCell<Cache>>;
type Listener = Box<dyn FnOnce(&Texture)>;

pub(super) struct Cache {
    root: PathBuf,
    ready: HashMap<PathBuf, Texture>,
    pending: HashMap<PathBuf, Vec<Listener>>,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            root: privacy::cache_root().join(privacy::AVATAR_DIR),
            ready: HashMap::new(),
            pending: HashMap::new(),
        }
    }
}

pub(super) fn bind_avatar(cache: &TextureCache, path: &Path, avatar: &adw::Avatar) {
    let weak = avatar.downgrade();
    load(cache, path, move |texture| {
        if let Some(avatar) = weak.upgrade() {
            avatar.set_custom_image(Some(texture));
        }
    });
}

pub(super) fn load(cache: &TextureCache, path: &Path, apply: impl FnOnce(&Texture) + 'static) {
    let cached = cache.borrow().ready.get(path).cloned();
    if let Some(texture) = cached {
        apply(&texture);
        return;
    }
    let path = path.to_owned();
    {
        let mut cache = cache.borrow_mut();
        let listeners = cache.pending.entry(path.clone()).or_default();
        listeners.push(Box::new(apply));
        if listeners.len() > 1 {
            return;
        }
    }
    let root = cache.borrow().root.clone();
    let cache = Rc::downgrade(cache);
    glib::spawn_future_local(async move {
        let file = path.clone();
        let result = gio::spawn_blocking(move || {
            let bytes = privacy::read_avatar(&root, &file).ok()?;
            Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()
        })
        .await;
        let Some(cache) = cache.upgrade() else { return };
        let listeners = cache.borrow_mut().pending.remove(&path).unwrap_or_default();
        let Ok(Some(texture)) = result else { return };
        {
            let mut cache = cache.borrow_mut();
            // Widgets retain their own references. Bound the additional cache.
            if cache.ready.len() >= 512 {
                cache.ready.clear();
            }
            cache.ready.insert(path, texture.clone());
        }
        for listener in listeners {
            listener(&texture);
        }
    });
}

#[cfg(test)]
impl Cache {
    pub(super) fn reset_root(&mut self, root: &Path) {
        self.root = root.to_owned();
        self.ready.clear();
    }
}
