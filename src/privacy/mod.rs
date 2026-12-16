mod keyring;
pub mod session;

use gtk::glib;
use ring::{
    aead, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    fs, io,
    num::NonZeroU32,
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
    Ok(cipher(key)?
        .open_in_place(
            aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| invalid())?,
            aead::Aad::from(context),
            &mut bytes,
        )
        .map_err(|_| invalid())?
        .to_vec())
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
        NonZeroU32::new(600_000).unwrap(),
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
pub fn protected() -> bool {
    fs::read(wrapped_path()).is_ok_and(|b| b.first() == Some(&1))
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
    let key = unwrap_key(&fs::read(path)?, &system, password)?;
    if *KEY.get_or_init(|| key) != key {
        return Err(invalid());
    }
    Ok(())
}
pub fn change_password(old: &str, new: &str) -> io::Result<()> {
    unlock(old)?;
    atomic(&wrapped_path(), &wrap(key()?, &system_key(false)?, new)?)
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
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    open(key()?, context(path)?, &fs::read(path)?)
}
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic(path, &seal(key()?, context(path)?, bytes)?)
}
pub fn cache_root() -> PathBuf {
    glib::user_cache_dir().join("rustgram")
}
pub fn cache_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let _lock = CACHE_LOCK.lock().unwrap();
    if LOGGED_OUT.load(Ordering::Relaxed)
        || (!HISTORY.load(Ordering::Relaxed) && path.extension().is_none())
    {
        return Ok(());
    }
    fs::create_dir_all(path.parent().ok_or_else(invalid)?)?;
    write(path, bytes)
}
pub fn prune(all: bool) -> io::Result<()> {
    let _lock = CACHE_LOCK.lock().unwrap();
    fn visit(dir: &Path, age: u64) -> io::Result<()> {
        if !dir.try_exists()? {
            return Ok(());
        }
        if !dir.symlink_metadata()?.is_dir() {
            return Err(invalid());
        }
        for file in fs::read_dir(dir)? {
            let file = file?;
            if file.file_type()?.is_dir() {
                visit(&file.path(), age)?;
                if age == 0 {
                    fs::remove_dir(file.path())?;
                }
            } else if age == 0
                || file
                    .metadata()?
                    .modified()?
                    .elapsed()
                    .is_ok_and(|d| d.as_secs() >= age)
            {
                fs::remove_file(file.path())?
            }
        }
        Ok(())
    }
    let age = if all {
        0
    } else {
        u64::from(DAYS.load(Ordering::Relaxed)) * 86400
    };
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
// Migrate once before any encrypted cache entries can be written.
pub fn migrate_cache() -> io::Result<()> {
    migrate_at(&cache_root())
}
fn migrate_at(root: &Path) -> io::Result<()> {
    let marker = root.join("encrypted-v1");
    if marker.try_exists()? {
        return Ok(());
    }
    fn migrate(dir: &Path) -> io::Result<()> {
        if !dir.try_exists()? {
            return Ok(());
        }
        if !dir.symlink_metadata()?.is_dir() {
            return Err(invalid());
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                migrate(&path)?
            } else if kind.is_file() && read(&path).is_err() {
                write(&path, &fs::read(&path)?)?;
            }
        }
        Ok(())
    }
    migrate(&root.join("avatars"))?;
    migrate(&root.join("history-v1"))?;
    atomic(&marker, b"1")
}
pub static LOGGED_OUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_cache_migration_is_idempotent() {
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
        fs::write(&image, b"test data").unwrap();
        migrate_at(&root).unwrap();
        let encrypted = fs::read(&image).unwrap();
        assert_ne!(encrypted, b"test data");
        migrate_at(&root).unwrap();
        assert_eq!(fs::read(&image).unwrap(), encrypted);
        assert_eq!(read(&image).unwrap(), b"test data");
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
