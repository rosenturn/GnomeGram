// GStreamer reads on its streaming thread. Telegram fills a bounded window on
// Tokio, so neither GTK nor the network worker blocks waiting for the other.
redacted_debug!(Buffer);
use gio::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib};
use std::{
    collections::BTreeMap,
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::Duration,
};
use tokio::sync::Notify;

pub const CHUNK: usize = 512 * 1024;
const AHEAD: usize = 8;
const CAPACITY: usize = 32;

#[derive(Default)]
struct State {
    position: usize,
    chunks: BTreeMap<usize, Vec<u8>>,
    closed: bool,
}

pub struct Buffer {
    size: usize,
    state: Mutex<State>,
    ready: Condvar,
    demand: Notify,
}

// Dropping the writer on timeout, cancellation or disconnection wakes any reader.
pub struct Writer(Arc<Buffer>);

impl Drop for Writer {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl Writer {
    pub fn new(size: usize) -> Self {
        Self(Arc::new(Buffer {
            size,
            state: Mutex::default(),
            ready: Condvar::new(),
            demand: Notify::new(),
        }))
    }

    pub fn buffer(&self) -> Arc<Buffer> {
        self.0.clone()
    }

    pub async fn next(&self) -> Option<usize> {
        loop {
            {
                let state = self.0.state.lock().ok()?;
                if state.closed {
                    return None;
                }
                let first = state.position / CHUNK;
                let end = (first + AHEAD).min(self.0.size.div_ceil(CHUNK));
                if let Some(index) = (first..end).find(|i| !state.chunks.contains_key(i)) {
                    return Some(index);
                }
            }
            self.0.demand.notified().await;
        }
    }

    pub fn insert(&self, index: usize, bytes: Vec<u8>) -> Option<()> {
        if bytes.len()
            != self
                .0
                .size
                .checked_sub(index.checked_mul(CHUNK)?)?
                .min(CHUNK)
        {
            return None;
        }
        let mut state = self.0.state.lock().ok()?;
        let current = state.position / CHUNK;
        if state.chunks.len() >= CAPACITY {
            let evict = *state.chunks.keys().max_by_key(|i| i.abs_diff(current))?;
            state.chunks.remove(&evict);
        }
        state.chunks.insert(index, bytes);
        self.0.ready.notify_all();
        Some(())
    }
}

impl Buffer {
    pub fn cancel(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closed = true;
        self.ready.notify_all();
        self.demand.notify_one();
    }

    pub fn input(self: &Arc<Self>) -> VideoInput {
        let input: VideoInput = glib::Object::new();
        input.imp().buffer.get_or_init(|| self.clone());
        input
    }
}

mod imp {
    use super::*;
    #[derive(Default)]
    pub struct Input {
        pub buffer: OnceLock<Arc<Buffer>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Input {
        const NAME: &'static str = "GnomegramVideoInput";
        type Type = super::VideoInput;
        type ParentType = gio::InputStream;
        type Interfaces = (gio::Seekable,);
    }
    impl ObjectImpl for Input {}

    fn stream_error() -> glib::Error {
        glib::Error::new(gio::IOErrorEnum::Failed, "Видеопоток недоступен")
    }
    impl InputStreamImpl for Input {
        fn read(
            &self,
            out: &mut [u8],
            cancel: Option<&gio::Cancellable>,
        ) -> Result<usize, glib::Error> {
            let buffer = self.buffer.get().ok_or_else(stream_error)?;
            let mut state = buffer.state.lock().map_err(|_| stream_error())?;
            let mut filled = 0;
            loop {
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return Err(glib::Error::new(
                        gio::IOErrorEnum::Cancelled,
                        "Чтение отменено",
                    ));
                }
                if state.position >= buffer.size || filled == out.len() {
                    return Ok(filled);
                }
                let index = state.position / CHUNK;
                if let Some(chunk) = state.chunks.get(&index) {
                    let bytes = &chunk[state.position % CHUNK..];
                    let len = bytes.len().min(out.len() - filled);
                    out[filled..filled + len].copy_from_slice(&bytes[..len]);
                    filled += len;
                    state.position += len;
                    if state.position / CHUNK != index {
                        buffer.demand.notify_one();
                    }
                    continue;
                }
                if state.closed {
                    return Err(glib::Error::new(
                        gio::IOErrorEnum::Failed,
                        "Загрузка видео прервана",
                    ));
                }
                buffer.demand.notify_one();
                state = buffer
                    .ready
                    .wait_timeout(state, Duration::from_millis(50))
                    .map_err(|_| stream_error())?
                    .0;
            }
        }
        fn close(&self, _: Option<&gio::Cancellable>) -> Result<(), glib::Error> {
            if let Some(buffer) = self.buffer.get() {
                buffer.cancel();
            }
            Ok(())
        }
    }

    impl SeekableImpl for Input {
        fn tell(&self) -> i64 {
            self.buffer
                .get()
                .and_then(|b| b.state.lock().ok())
                .map_or(-1, |state| state.position as i64)
        }
        fn can_seek(&self) -> bool {
            true
        }
        fn seek(
            &self,
            offset: i64,
            kind: glib::SeekType,
            cancel: Option<&gio::Cancellable>,
        ) -> Result<(), glib::Error> {
            if let Some(cancel) = cancel {
                cancel.set_error_if_cancelled()?;
            }
            let buffer = self.buffer.get().ok_or_else(stream_error)?;
            let mut state = buffer.state.lock().map_err(|_| stream_error())?;
            let base = match kind {
                glib::SeekType::Cur => state.position,
                glib::SeekType::End => buffer.size,
                _ => 0,
            };
            let position = (base as i64)
                .checked_add(offset)
                .filter(|p| (0..=buffer.size as i64).contains(p))
                .ok_or_else(|| {
                    glib::Error::new(gio::IOErrorEnum::InvalidArgument, "Недопустимая позиция")
                })?;
            state.position = position as usize;
            buffer.demand.notify_one();
            Ok(())
        }
        fn can_truncate(&self) -> bool {
            false
        }
        fn truncate(&self, _: i64, _: Option<&gio::Cancellable>) -> Result<(), glib::Error> {
            Err(glib::Error::new(
                gio::IOErrorEnum::NotSupported,
                "Только чтение",
            ))
        }
    }
}

glib::wrapper! {
    pub struct VideoInput(ObjectSubclass<imp::Input>) @extends gio::InputStream, @implements gio::Seekable;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_crosses_chunk_boundary() {
        let writer = Writer::new(CHUNK + 3);
        writer.insert(0, vec![1; CHUNK]).unwrap();
        writer.insert(1, vec![2, 3, 4]).unwrap();
        let input = writer.0.input();
        input
            .seek(-4, glib::SeekType::End, gio::Cancellable::NONE)
            .unwrap();
        assert_eq!(
            input
                .read_bytes(8, gio::Cancellable::NONE)
                .unwrap()
                .as_ref(),
            &[1, 2, 3, 4]
        );
    }

    #[tokio::test]
    async fn bounded_cache_can_revisit_evicted_video() {
        let writer = Writer::new(150 * CHUNK);
        let input = writer.0.input();
        for index in 0..CAPACITY + 1 {
            input
                .seek(
                    (index * CHUNK) as i64,
                    glib::SeekType::Set,
                    gio::Cancellable::NONE,
                )
                .unwrap();
            writer.insert(index, vec![0; CHUNK]).unwrap();
        }
        assert_eq!(writer.0.state.lock().unwrap().chunks.len(), CAPACITY);
        input
            .seek(0, glib::SeekType::Set, gio::Cancellable::NONE)
            .unwrap();
        assert_eq!(writer.next().await, Some(0));
        input.close(gio::Cancellable::NONE).unwrap();
        assert_eq!(writer.next().await, None);
    }

    #[tokio::test]
    async fn seek_prioritizes_missing_ranges() {
        let writer = Writer::new(70 * CHUNK + 3);
        let input = writer.0.input();
        assert_eq!(writer.next().await, Some(0));
        writer.insert(0, vec![1; CHUNK]).unwrap();
        assert_eq!(
            input
                .read_bytes(2, gio::Cancellable::NONE)
                .unwrap()
                .as_ref(),
            &[1, 1]
        );
        input
            .seek(-3, glib::SeekType::End, gio::Cancellable::NONE)
            .unwrap();
        assert_eq!(writer.next().await, Some(70));
        writer.insert(70, vec![4, 5, 6]).unwrap();
        assert_eq!(
            input
                .read_bytes(8, gio::Cancellable::NONE)
                .unwrap()
                .as_ref(),
            &[4, 5, 6]
        );
        input
            .seek(CHUNK as i64, glib::SeekType::Set, gio::Cancellable::NONE)
            .unwrap();
        drop(writer);
        assert!(input.read_bytes(2, gio::Cancellable::NONE).is_err());
    }
}
