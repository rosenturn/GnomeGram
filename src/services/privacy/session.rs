//! SQLite needs a writable filesystem. Only encrypted snapshots leave tmpfs.
use super::{atomic, invalid, read, write};
use std::{
    fs, io,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
};

pub struct Database {
    pub path: PathBuf,
    encrypted: PathBuf,
    legacy: PathBuf,
    modified: Option<std::time::SystemTime>,
    exclusive: fs::File,
}

fn runtime() -> io::Result<PathBuf> {
    let mut base = gtk::glib::user_runtime_dir();
    if Path::new("/.flatpak-info").is_file() {
        base = base.join("app/org.example.RustGram");
    }
    let name = std::ffi::CString::new(base.as_os_str().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::uninit();
    // SAFETY: statfs initializes the output on success; the path is a valid C string.
    let tmpfs = unsafe {
        libc::statfs(name.as_ptr(), stat.as_mut_ptr()) == 0
            && stat.assume_init().f_type == libc::TMPFS_MAGIC
    };
    if !tmpfs {
        return Err(io::Error::other(
            "XDG_RUNTIME_DIR должен находиться в tmpfs",
        ));
    }
    let dir = base.join("org.example.RustGram-session");
    if !dir.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
    }
    let meta = dir.symlink_metadata()?;
    super::check_owner(&meta)?;
    if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != base.metadata()?.uid() {
        return Err(invalid());
    }
    super::make_private(&dir)?;
    Ok(dir)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}
fn remove_db(path: &Path) -> io::Result<()> {
    for suffix in ["-wal", "-shm", "-journal", ""] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        remove(Path::new(&file))?;
    }
    Ok(())
}
async fn snapshot(source: &Path, target: &Path) -> io::Result<()> {
    // VACUUM accepts an empty destination. Create it privately before SQLite opens it.
    atomic(target, &[])?;
    let db = libsql::Builder::new_local(source)
        .build()
        .await
        .map_err(|_| invalid())?;
    let conn = db.connect().map_err(|_| invalid())?;
    conn.execute("VACUUM INTO ?1", [target.to_str().ok_or_else(invalid)?])
        .await
        .map_err(|_| invalid())?;
    Ok(())
}
impl Database {
    pub async fn start(legacy: PathBuf) -> io::Result<Self> {
        Self::prepare(legacy, runtime()?).await
    }
    async fn prepare(legacy: PathBuf, dir: PathBuf) -> io::Result<Self> {
        let encrypted = legacy.with_file_name("session.enc");
        let path = dir.join("active.sqlite");
        // A second instance must never remove a running SQLite database.
        let exclusive = fs::File::open(&dir)?;
        exclusive
            .try_lock()
            .map_err(|_| io::Error::other("Сессия уже открыта"))?;
        let mut db = Self {
            exclusive,
            path,
            encrypted,
            legacy,
            modified: None,
        };
        remove_db(&db.path)?;
        remove_db(&db.path.with_file_name("snapshot"))?;
        if db.encrypted.try_exists()? {
            atomic(&db.path, &read(&db.encrypted)?)?;
        } else if db.legacy.try_exists()? {
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let mut file = db.legacy.as_os_str().to_owned();
                file.push(suffix);
                match super::private_file(Path::new(&file)) {
                    Ok(_) => (),
                    Err(e) if !suffix.is_empty() && e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e),
                }
            }
            snapshot(&db.legacy, &db.path).await?;
            db.save().await?;
        } else {
            atomic(&db.path, &[])?;
        }
        if db.legacy.try_exists()? {
            // Never discard a different, subsequently created legacy database.
            if db.modified.is_none() {
                return Err(io::Error::other("Обнаружены две версии базы сессии"));
            }
            remove_db(&db.legacy)?;
        }
        Ok(db)
    }
    pub async fn save(&mut self) -> io::Result<()> {
        let modified = self.path.metadata()?.modified()?;
        if self.modified == Some(modified) {
            return Ok(());
        }
        let tmp = self.path.with_file_name("snapshot");
        remove_db(&tmp)?;
        snapshot(&self.path, &tmp).await?;
        let bytes = super::read_limited(&tmp, 128 * 1024 * 1024)?;
        remove_db(&tmp)?;
        write(&self.encrypted, &bytes)?;
        if read(&self.encrypted)? != bytes {
            return Err(invalid());
        }
        self.modified = Some(modified);
        Ok(())
    }
    pub fn erase(&self) -> io::Result<()> {
        remove(&self.encrypted)?;
        remove_db(&self.path)
    }
}
impl Drop for Database {
    fn drop(&mut self) {
        let _ = remove_db(&self.path);
        let _ = remove_db(&self.path.with_file_name("snapshot"));
        // An inherited descriptor may survive close briefly during a concurrent fork.
        // Release the lock explicitly after the last operation on the working database.
        let _ = self.exclusive.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn save_while_grammers_is_connected_to_sqlite() {
        use grammers_session::{Session, storages::SqliteSession};
        crate::services::privacy::test_key();
        let dir = std::env::temp_dir().join(format!(
            "gnomegram-db-{}-{}",
            std::process::id(),
            gtk::glib::monotonic_time()
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let legacy = dir.join("empty.sqlite");
        let mut db = Database::prepare(legacy.clone(), dir.clone())
            .await
            .unwrap();
        assert_eq!(db.path.metadata().unwrap().mode() & 0o777, 0o600);
        let session = SqliteSession::open(&db.path).await.unwrap();
        let dc = session.home_dc_id().unwrap();
        db.save().await.unwrap();
        drop(session);
        drop(db);
        let restored = Database::prepare(legacy, dir.clone()).await.unwrap();
        let session = SqliteSession::open(&restored.path).await.unwrap();
        assert_eq!(session.home_dc_id().unwrap(), dc);
        drop(session);
        restored.erase().unwrap();
        drop(restored);
        fs::remove_dir(dir).unwrap();
    }

    #[tokio::test]
    async fn migrate_and_reopen() {
        crate::services::privacy::test_key();
        let dir = std::env::temp_dir().join(format!(
            "gnomegram-migrate-{}-{}",
            std::process::id(),
            gtk::glib::monotonic_time()
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let legacy = dir.join("test.sqlite");
        {
            let db = libsql::Builder::new_local(&legacy).build().await.unwrap();
            db.connect()
                .unwrap()
                .execute("CREATE TABLE test_private_data (id INTEGER)", ())
                .await
                .unwrap();
        }
        let first = Database::prepare(legacy.clone(), dir.clone())
            .await
            .unwrap();
        assert!(!legacy.exists());
        assert!(
            Database::prepare(legacy.clone(), dir.clone())
                .await
                .is_err()
        );
        assert!(first.path.exists());
        assert!(!fs::read(&first.encrypted).unwrap().starts_with(b"SQLite"));
        drop(first);
        let second = Database::prepare(legacy, dir.clone()).await.unwrap();
        let db = libsql::Builder::new_local(&second.path)
            .build()
            .await
            .unwrap();
        db.connect()
            .unwrap()
            .execute("INSERT INTO test_private_data VALUES (1)", ())
            .await
            .unwrap();
        second.erase().unwrap();
        drop(second);
        fs::remove_dir(dir).unwrap();
    }
}
