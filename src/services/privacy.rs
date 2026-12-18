mod keyring;
pub mod session;

use gtk::glib;
use ring::{
    aead, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    fs,
    io::{self, Read},
    num::NonZeroU32,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

type Key = [u8; 32];
static KEY: OnceLock<Key> = OnceLock::new();
static CACHE_LOCK: Mutex<()> = Mutex::new(());
pub static DAYS: AtomicU32 = AtomicU32::new(30);
pub static HISTORY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
fn invalid() -> io::Error {
    io::Error::other("Не удалось открыть защищённые данные")
}
fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| invalid())?;
    Ok(bytes)
}
fn cipher(key: &Key) -> io::Result<aead::LessSafeKey> {
    Ok(aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| invalid())?,
    ))
}
fn seal(key: &Key, context: &[u8], data: &[u8]) -> io::Result<Vec<u8>> {
    let nonce = random::<12>()?;
    let mut buf = data.to_vec();
    cipher(key)?
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(context),
            &mut buf,
        )
        .map_err(|_| invalid())?;
    Ok([nonce.as_slice(), &buf].concat())
}
fn open(key: &Key, context: &[u8], data: &[u8]) -> io::Result<Vec<u8>> {
    let (nonce, body) = data.split_at_checked(12).ok_or_else(invalid)?;
    let mut bytes = body.to_vec();
    let len = cipher(key)?
        .open_in_place(
            aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| invalid())?,
            aead::Aad::from(context),
            &mut bytes,
        )
        .map_err(|_| invalid())?
        .len();
    bytes.truncate(len);
    Ok(bytes)
}
fn wrapped_path() -> PathBuf {
    glib::user_data_dir().join("rustgram/key.v1")
}
fn system_key(create: bool) -> io::Result<Key> {
    let id = "storage-key";
    if create && keyring::get(id)?.is_none() {
        keyring::put(id, &glib::base64_encode(&random::<32>()?))?;
    }
    glib::base64_decode(&keyring::get(id)?.ok_or_else(invalid)?)
        .try_into()
        .map_err(|_| invalid())
}
fn derive(system: &Key, password: &str, salt: &[u8]) -> Key {
    if password.is_empty() {
        return *system;
    }
    let mut out = [0; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        const { NonZeroU32::new(600_000).unwrap() },
        &[system.as_slice(), salt].concat(),
        password.as_bytes(),
        &mut out,
    );
    out
}
fn wrap(key: &Key, system: &Key, password: &str) -> io::Result<Vec<u8>> {
    let salt = random::<16>()?;
    let header = [&[u8::from(!password.is_empty())][..], &salt].concat();
    let body = seal(&derive(system, password, &salt), &header, key)?;
    Ok([header, body].concat())
}
fn unwrap_key(bytes: &[u8], system: &Key, password: &str) -> io::Result<Key> {
    let (header, body) = bytes.split_at_checked(17).ok_or_else(invalid)?;
    open(&derive(system, password, &header[1..]), header, body)?
        .try_into()
        .map_err(|_| invalid())
}
static PROTECTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Initialize the lock state off the GTK thread. A missing keyring can be retried.
pub(crate) fn try_unlock() -> io::Result<bool> {
    let password_required = match read_limited(&wrapped_path(), 77) {
        Ok(bytes) if bytes.len() == 77 && bytes[0] <= 1 => bytes[0] == 1,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        _ => return Err(invalid()),
    };
    PROTECTED.store(password_required, Ordering::Release);
    Ok(!password_required && unlock("").is_ok())
}

pub fn protected() -> bool {
    PROTECTED.load(Ordering::Acquire)
}
pub fn unlock(password: &str) -> io::Result<()> {
    let path = wrapped_path();
    let create = !path.try_exists()?;
    if create && path.with_file_name("session.enc").try_exists()? {
        return Err(invalid());
    }
    let system = system_key(create)?;
    if create {
        atomic(&path, &wrap(&random()?, &system, "")?)?;
    }
    let key = unwrap_key(&read_limited(&path, 77)?, &system, password)?;
    if *KEY.get_or_init(|| key) != key {
        return Err(invalid());
    }
    Ok(())
}
pub fn change_password(old: &str, new: &str) -> io::Result<()> {
    unlock(old)?;
    atomic(&wrapped_path(), &wrap(key()?, &system_key(false)?, new)?)?;
    PROTECTED.store(!new.is_empty(), Ordering::Release);
    Ok(())
}
fn key() -> io::Result<&'static Key> {
    KEY.get().ok_or_else(invalid)
}
#[cfg(test)]
pub fn test_key() {
    KEY.get_or_init(|| [42; 32]);
}
pub fn proxy() -> io::Result<Option<String>> {
    let Some(encoded) = keyring::get("proxy")? else {
        return Ok(None);
    };
    let bytes = open(key()?, b"proxy", &glib::base64_decode(&encoded))?;
    Ok(Some(String::from_utf8(bytes).map_err(|_| invalid())?))
}
pub fn store_proxy(value: &str) -> io::Result<()> {
    keyring::put(
        "proxy",
        &glib::base64_encode(&seal(key()?, b"proxy", value.as_bytes())?),
    )?;
    if proxy()?.as_deref() != Some(value) {
        return Err(invalid());
    }
    Ok(())
}
pub fn atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let tmp = path.with_extension(format!("tmp-{}", u64::from_le_bytes(random()?)));
    let mut file = fs::OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        fs::File::open(path.parent().ok_or_else(invalid)?)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
fn context(path: &Path) -> io::Result<&[u8]> {
    let parent = path.parent().and_then(Path::parent).ok_or_else(invalid)?;
    Ok(path
        .strip_prefix(parent)
        .map_err(|_| invalid())?
        .as_os_str()
        .as_encoded_bytes())
}
/// Paths embedded in older history records must not grant access outside avatars.
pub(crate) fn read_avatar(root: &Path, path: &Path) -> io::Result<Vec<u8>> {
    if path.parent() != Some(root)
        || path.extension().is_none_or(|ext| ext != "jpg")
        || !root.symlink_metadata()?.is_dir()
        || path.canonicalize()?.parent() != Some(root.canonicalize()?.as_path())
    {
        return Err(invalid());
    }
    read(path)
}
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    let limit = if path.extension().is_some_and(|ext| ext == "jpg") {
        512 * 1024
    } else {
        128 * 1024 * 1024
    };
    open(key()?, context(path)?, &read_limited(path, limit + 28)?)
}
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic(path, &seal(key()?, context(path)?, bytes)?)
}
pub(crate) const HISTORY_DIR: &str = "history-v2";
pub(crate) const AVATAR_DIR: &str = "avatars-v2";
pub fn cache_root() -> PathBuf {
    glib::user_cache_dir().join("rustgram")
}
pub fn cache_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let _lock = CACHE_LOCK.lock().map_err(|_| invalid())?;
    if LOGGED_OUT.load(Ordering::Relaxed)
        || (!HISTORY.load(Ordering::Relaxed) && path.extension().is_none())
    {
        return Ok(());
    }
    let parent = path.parent().ok_or_else(invalid)?;
    // History is one level deeper than avatars. Check each app-owned component.
    if path.extension().is_none() {
        make_private(parent.parent().ok_or_else(invalid)?)?;
    }
    make_private(parent)?;
    write(path, bytes)
}
pub fn prune(all: bool) -> io::Result<()> {
    let _lock = CACHE_LOCK.lock().map_err(|_| invalid())?;
    fn visit(dir: &Path, age: u64) -> io::Result<()> {
        if !dir.try_exists()? {
            return Ok(());
        }
        if !dir.symlink_metadata()?.is_dir() {
            return Err(invalid());
        }
        make_private(dir)?;
        for file in fs::read_dir(dir)? {
            let file = file?;
            if file.file_type()?.is_dir() {
                visit(&file.path(), age)?;
                if age == 0 {
                    fs::remove_dir(file.path())?;
                }
            } else if file.file_type()?.is_symlink()
                || age == 0
                || file
                    .metadata()?
                    .modified()?
                    .elapsed()
                    .is_ok_and(|d| d.as_secs() >= age)
            {
                fs::remove_file(file.path())?
            } else {
                private_file(&file.path())?;
            }
        }
        Ok(())
    }
    let age = if all {
        0
    } else {
        u64::from(DAYS.load(Ordering::Relaxed)) * 86400
    };
    visit(&cache_root().join(AVATAR_DIR), age)?;
    visit(
        &cache_root().join(HISTORY_DIR),
        if HISTORY.load(Ordering::Relaxed) {
            age
        } else {
            0
        },
    )?;
    // Include old directories when enforcing retention and signing out.
    visit(&cache_root().join("avatars"), age)?;
    visit(
        &cache_root().join("history-v1"),
        if HISTORY.load(Ordering::Relaxed) {
            age
        } else {
            0
        },
    )
}
/// A bare number from v1 cannot reliably identify a user, group or channel.
pub(crate) fn incompatible_cache(root: &Path) -> io::Result<bool> {
    Ok(
        (root.join("history-v1").try_exists()? || root.join("avatars").try_exists()?)
            && !root.join(HISTORY_DIR).try_exists()?
            && !root.join(AVATAR_DIR).try_exists()?,
    )
}
pub static LOGGED_OUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Only adjust permissions on a directory owned by this process's user.
pub(crate) fn make_private(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let handle = fs::File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?;
    check_owner(&handle.metadata()?)?;
    handle.set_permissions(fs::Permissions::from_mode(0o700))
}

fn check_owner(meta: &fs::Metadata) -> io::Result<()> {
    // SAFETY: geteuid has no preconditions.
    if meta.uid() != unsafe { libc::geteuid() } {
        return Err(invalid());
    }
    Ok(())
}

/// Reject links and special files, including FIFOs, before reading private data.
fn private_file(path: &Path) -> io::Result<fs::File> {
    let before = path.symlink_metadata()?;
    check_owner(&before)?;
    if !before.is_file() || before.nlink() != 1 {
        return Err(invalid());
    }
    if before.mode() & 0o7777 != 0o600 {
        // O_PATH pins the inode without granting read access to a permissive session.
        let handle = fs::File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(path)?;
        let pinned = handle.metadata()?;
        if pinned.dev() != before.dev() || pinned.ino() != before.ino() {
            return Err(invalid());
        }
        use std::os::fd::AsRawFd;
        fs::set_permissions(
            format!("/proc/self/fd/{}", handle.as_raw_fd()),
            fs::Permissions::from_mode(0o600),
        )?;
    }
    let file = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    check_owner(&meta)?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.mode() & 0o7777 != 0o600
        || meta.dev() != before.dev()
        || meta.ino() != before.ino()
    {
        return Err(invalid());
    }

    Ok(file)
}

pub(crate) fn read_limited(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = private_file(path)?;
    if file.metadata()?.len() > limit {
        return Err(invalid());
    }
    let mut data = Vec::new();
    file.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(invalid());
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_cache_is_not_loaded_as_typed_history() {
        test_key();
        let root = std::env::temp_dir().join(format!(
            "gg-cache-{}-{}",
            std::process::id(),
            glib::monotonic_time()
        ));
        fs::create_dir(&root).unwrap();
        let avatars = root.join("avatars");
        fs::create_dir(&avatars).unwrap();
        let image = avatars.join("avatar.jpg");
        assert!(incompatible_cache(&root).unwrap());
        make_private(&root.join(HISTORY_DIR)).unwrap();
        assert!(!incompatible_cache(&root).unwrap());
        write(&image, b"test data").unwrap();
        assert_eq!(read_avatar(&avatars, &image).unwrap(), b"test data");
        assert!(read_avatar(&root, &image).is_err());
        assert!(read_avatar(&avatars, &avatars.join("../avatars/avatar.jpg")).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn private_files_reject_links_and_oversize_reads() {
        let root = std::env::temp_dir().join(format!(
            "gg-mode-{}-{}",
            std::process::id(),
            glib::monotonic_time()
        ));
        make_private(&root).unwrap();
        let file = root.join("value");
        atomic(&file, b"test").unwrap();
        assert_eq!(root.metadata().unwrap().mode() & 0o777, 0o700);
        assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o600);
        assert!(read_limited(&file, 3).is_err());
        let link = root.join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(read_limited(&link, 4).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn authenticated_files() {
        let key = random().unwrap();
        let mut bytes = seal(&key, b"first", b"private").unwrap();
        assert_eq!(open(&key, b"first", &bytes).unwrap(), b"private");
        assert!(open(&key, b"other", &bytes).is_err());
        bytes[15] ^= 1;
        assert!(open(&key, b"first", &bytes).is_err());
    }
    #[test]
    fn password_wrap() {
        let key = random().unwrap();
        let system = random().unwrap();
        let data = wrap(&key, &system, "correct password").unwrap();
        assert!(unwrap_key(&data, &system, "").is_err());
        assert_eq!(unwrap_key(&data, &system, "correct password").unwrap(), key);
    }
}
