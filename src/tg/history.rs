use std::fs;
use std::path::{Path, PathBuf};

use gtk::glib::{
    Variant,
    variant::{FromVariant, ToVariant},
};

use super::{DialogInfo, MessageInfo, TgEvent};

const LIMIT: usize = 100;

// Preserve the v1 wire format. Temporary messages and quoted text stay in memory.
type Saved = (
    i32,
    Option<i64>,
    String,
    String,
    String,
    i64,
    bool,
    super::MessageStatus,
    Vec<super::ReaderInfo>,
    Option<i32>,
    Option<String>,
    Option<PathBuf>,
);
fn disk_message(m: &MessageInfo) -> Saved {
    (
        m.id,
        m.sender_id,
        m.sender.clone(),
        m.text.clone(),
        m.timestamp.clone(),
        m.timestamp_secs,
        m.outgoing,
        m.status,
        Vec::new(),
        m.reply_to_id,
        None,
        m.sender_avatar_path.clone(),
    )
}
fn restore(
    (
        id,
        sender_id,
        sender,
        text,
        timestamp,
        timestamp_secs,
        outgoing,
        status,
        _legacy_readers,
        reply_to_id,
        _,
        sender_avatar_path,
    ): Saved,
) -> MessageInfo {
    MessageInfo {
        id,
        sender_id,
        sender,
        text,
        timestamp,
        timestamp_secs,
        outgoing,
        status,
        readers: Vec::new(),
        reply_to_id,
        reply_preview: None,
        sender_avatar_path,
        source: None,
        album_id: None,
        forwarded: None,
        audio: None,
        attachment: None,
        expires_at: None,
    }
}

#[derive(Clone, Debug)]
pub struct History(PathBuf);

fn read<T: FromVariant>(path: &Path) -> Option<T> {
    let bytes = crate::privacy::read(path).ok()?;
    let value = Variant::from_data::<T, _>(bytes);
    if !value.is_normal_form() {
        return None;
    }
    value.get()
}

impl History {
    pub fn new(root: &Path, user_id: i64) -> Self {
        Self(root.join(user_id.to_string()))
    }

    pub fn folders(&self) -> Option<Vec<super::ChatFolderInfo>> {
        read(&self.0.join("folders"))
    }

    pub fn dialogs(&self) -> Option<Vec<DialogInfo>> {
        read(&self.0.join("dialogs"))
    }

    pub fn messages(&self, peer: i64) -> Vec<MessageInfo> {
        let path = self.0.join(peer.to_string());
        type Record = (Saved, Option<super::ForwardAuthor>);
        type AlbumRecord = (Record, Option<i64>);
        type SourceRecord = (AlbumRecord, Option<(i64, i32)>);
        type MediaRecord = (SourceRecord, Option<super::media::Attachment>);
        if let Some(records) = read::<Vec<(MediaRecord, Option<super::media::AudioInfo>)>>(&path)
            .or_else(|| {
                read::<Vec<MediaRecord>>(&path)
                    .or_else(|| {
                        read::<Vec<SourceRecord>>(&path)
                            .or_else(|| {
                                read::<Vec<AlbumRecord>>(&path)
                                    .or_else(|| {
                                        read::<Vec<Record>>(&path).map(|rows| {
                                            rows.into_iter().map(|row| (row, None)).collect()
                                        })
                                    })
                                    .map(|rows| rows.into_iter().map(|row| (row, None)).collect())
                            })
                            .map(|rows| rows.into_iter().map(|r| (r, None)).collect())
                    })
                    .map(|rows| rows.into_iter().map(|r| (r, None)).collect())
            })
        {
            return records
                .into_iter()
                .map(
                    |(((((saved, author), album_id), source), attachment), audio)| {
                        let mut message = restore(saved);
                        message.forwarded = author;
                        message.album_id = album_id;
                        message.source = source;
                        message.attachment = attachment;
                        message.audio = audio;
                        message
                    },
                )
                .collect();
        }
        read::<Vec<Saved>>(&path)
            .unwrap_or_default()
            .into_iter()
            .map(restore)
            .collect()
    }

    fn save_messages(&self, peer: i64, messages: &[MessageInfo]) -> std::io::Result<()> {
        let saved: Vec<_> = messages
            .iter()
            .filter(|m| m.expires_at.is_none())
            .map(|m| {
                (
                    (
                        (
                            ((disk_message(m), m.forwarded.clone()), m.album_id),
                            m.source,
                        ),
                        m.attachment,
                    ),
                    m.audio.clone(),
                )
            })
            .collect();
        self.save(&peer.to_string(), saved.to_variant())
    }

    fn save(&self, name: &str, value: Variant) -> std::io::Result<()> {
        crate::privacy::cache_write(&self.0.join(name), value.data())
    }

    pub fn clear(&self) {
        if let Err(e) = fs::remove_dir_all(&self.0)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("Ошибка очистки истории");
        }
    }

    fn revise(
        &self,
        peer: Option<i64>,
        ids: &[i32],
        text: Option<(&str, Option<crate::tg::media::Attachment>)>,
    ) -> std::io::Result<()> {
        let mut dialogs = self.dialogs().unwrap_or_default();
        let peers = if let Some(id) = peer {
            vec![id]
        } else {
            dialogs
                .iter()
                .filter(|d| !d.is_channel)
                .map(|d| d.peer_id)
                .collect()
        };
        for id in peers {
            let mut messages = self.messages(id);
            if messages
                .iter()
                .any(|m| ids.contains(&m.id) || m.reply_to_id.is_some_and(|i| ids.contains(&i)))
            {
                super::revise(&mut messages, ids, text);
                self.save_messages(id, &messages)?;
            }
            if let Some(dialog) = dialogs.iter_mut().find(|d| d.peer_id == id) {
                dialog.last_message = messages
                    .last()
                    .map(|m| m.preview().to_owned())
                    .unwrap_or_default();
            }
        }
        if !dialogs.is_empty() {
            self.save("dialogs", dialogs.to_variant())?
        }
        Ok(())
    }

    pub fn record(&self, event: &TgEvent) -> std::io::Result<()> {
        if !crate::privacy::HISTORY.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(());
        }
        let (peer, mut messages) = match event {
            TgEvent::FoldersLoaded(folders) => return self.save("folders", folders.to_variant()),
            TgEvent::Edited {
                peer_id,
                id,
                text,
                attachment,
            } => {
                return self.revise(Some(*peer_id), &[*id], Some((text, *attachment)));
            }
            TgEvent::Removed { channel, ids } => return self.revise(*channel, ids, None),
            TgEvent::NeedPhone => {
                self.clear();
                return Ok(());
            }
            TgEvent::DialogsLoaded(dialogs) if !dialogs.is_empty() => {
                return self.save("dialogs", dialogs.to_variant());
            }
            TgEvent::MessagesLoaded {
                peer_id,
                messages,
                target: None,
                ..
            } => {
                let start = messages.len().saturating_sub(LIMIT);
                return self.save_messages(*peer_id, &messages[start..]);
            }
            TgEvent::MessageSent {
                peer_id, message, ..
            }
            | TgEvent::NewMessage {
                peer_id, message, ..
            } => {
                if message.expires_at.is_some() {
                    return Ok(());
                }
                let mut messages = self.messages(*peer_id);
                messages.retain(|m| m.id != message.id);
                messages.push(message.clone());
                messages.sort_by_key(|m| m.id);
                (*peer_id, messages)
            }
            TgEvent::MessagesDeleted { peer_id, msg_ids } => {
                return self.revise(Some(*peer_id), msg_ids, None);
            }
            _ => return Ok(()),
        };
        messages.drain(..messages.len().saturating_sub(LIMIT));
        self.save_messages(peer, &messages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tg::MessageStatus;

    #[test]
    fn history_survives_restart_and_is_scoped_to_account() {
        crate::privacy::test_key();
        let root = std::env::temp_dir().join(format!(
            "gnomegram-test-{}-{}",
            std::process::id(),
            gtk::glib::monotonic_time()
        ));
        fs::create_dir(&root).unwrap();
        let cache = History::new(&root, 10);
        let dialog = DialogInfo {
            peer_id: 42,
            title: "Тест".into(),
            last_message: "Привет".into(),
            last_message_time: "10:00".into(),
            unread_count: 1,
            read_inbox_max_id: 0,
            read_outbox_max_id: 0,
            is_saved_messages: false,
            is_user: true,
            is_contact: true,
            is_bot: false,
            is_group: false,
            is_channel: false,
            can_send: true,
            is_muted: false,
            is_archived: false,
            avatar_path: Some(root.join("avatar.jpg")),
        };
        cache.record(&TgEvent::DialogsLoaded(vec![dialog])).unwrap();
        let messages = (1..=105)
            .map(|id| MessageInfo {
                audio: (id == 104).then(|| super::super::media::AudioInfo {
                    title: None,
                    duration: 12,
                    waveform: vec![1, 2, 3],
                }),
                attachment: match id {
                    105 => Some((crate::tg::media::Kind::Photo, true)),
                    104 => Some((crate::tg::media::Kind::Voice, false)),
                    _ => None,
                },
                expires_at: None,
                id,
                sender_id: Some(42),
                sender: "Тест".into(),
                text: format!("Строка {id}\n🙂"),
                timestamp: "10:00".into(),
                timestamp_secs: 1,
                outgoing: false,
                status: MessageStatus::None,
                readers: vec![],
                reply_to_id: None,
                reply_preview: None,
                sender_avatar_path: None,
                source: (id == 105).then_some((15, 77)),
                album_id: (id == 105).then_some(123),
                forwarded: (id == 105).then(|| crate::tg::ForwardAuthor {
                    id: Some(9),
                    name: "Автор".into(),
                    avatar: Some(root.join("author.jpg")),
                }),
            })
            .collect();
        cache
            .record(&TgEvent::MessagesLoaded {
                target: None,
                peer_id: 42,
                is_group: false,
                can_send: true,
                messages,
                has_more: true,
                unread_after_id: None,
            })
            .unwrap();
        let reopened = History::new(&root, 10);
        assert_eq!(reopened.dialogs().unwrap()[0].title, "Тест");
        let saved = reopened.messages(42);
        cache
            .record(&TgEvent::MessagesLoaded {
                target: Some(saved[0].id),
                peer_id: 42,
                is_group: false,
                can_send: true,
                messages: vec![saved[0].clone()],
                has_more: true,
                unread_after_id: None,
            })
            .unwrap();
        assert_eq!(reopened.messages(42).len(), LIMIT);
        assert_eq!(saved.len(), LIMIT);
        assert_eq!(
            saved[saved.len() - 2].audio.as_ref().unwrap().waveform,
            vec![1, 2, 3]
        );
        assert_eq!(
            saved.last().unwrap().attachment,
            Some((crate::tg::media::Kind::Photo, true))
        );
        assert_eq!(saved.last().unwrap().source, Some((15, 77)));
        assert_eq!(saved.last().unwrap().album_id, Some(123));
        let author = saved.last().unwrap().forwarded.as_ref().unwrap();
        assert_eq!(author.id, Some(9));
        assert_eq!(author.name, "Автор");
        assert_eq!(author.avatar, Some(root.join("author.jpg")));
        assert_eq!(saved[0].id, 6);
        assert_eq!(saved.last().unwrap().text, "Строка 105\n🙂");
        assert!(History::new(&root, 11).messages(42).is_empty());
        cache
            .record(&TgEvent::Edited {
                peer_id: 42,
                id: 105,
                attachment: None,
                text: "Исправлено".into(),
            })
            .unwrap();
        assert_eq!(reopened.messages(42).last().unwrap().attachment, None);
        assert_eq!(reopened.messages(42).last().unwrap().text, "Исправлено");
        let mut temporary = saved[0].clone();
        temporary.id = 200;
        temporary.expires_at = Some(999);
        cache
            .record(&TgEvent::NewMessage {
                peer_id: 42,
                chat_title: "Тест".into(),
                is_group: false,
                message: temporary,
            })
            .unwrap();
        assert!(!reopened.messages(42).iter().any(|m| m.id == 200));
        assert_eq!(reopened.messages(42).len(), LIMIT);
        reopened
            .record(&TgEvent::MessagesDeleted {
                peer_id: 42,
                msg_ids: vec![105],
            })
            .unwrap();
        assert_eq!(cache.messages(42).len(), LIMIT - 1);
        cache.record(&TgEvent::NeedPhone).unwrap();
        assert!(reopened.messages(42).is_empty());
        fs::remove_dir(root).unwrap();
    }
}
