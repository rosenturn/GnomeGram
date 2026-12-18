//! Chat state independent of the UI and storage format.
pub(crate) mod id;
pub(crate) use id::{ChatId, UserId};
pub(crate) mod media;
pub(crate) mod message_text;
pub(crate) mod time;
redacted_debug!(
    ProfileInfo,
    MessageInfo,
    MessagePage,
    ForwardAuthor,
    ReaderInfo,
    GroupMemberInfo,
    CommonChatInfo,
    ChatFolderInfo,
    DialogInfo
);

use std::path::PathBuf;
#[derive(Clone)]
pub struct DialogInfo {
    pub peer_id: ChatId,
    pub title: String,
    pub last_message: String,
    pub last_message_time: String,
    pub unread_count: i32,
    pub read_inbox_max_id: i32,
    pub read_outbox_max_id: i32,
    pub is_saved_messages: bool,
    pub is_user: bool,
    pub is_contact: bool,
    pub is_bot: bool,
    pub is_group: bool,
    pub is_channel: bool,
    pub can_send: bool,
    pub is_muted: bool,
    pub is_archived: bool,
    pub avatar_path: Option<PathBuf>,
}

#[derive(Clone)]
pub struct ChatFolderInfo {
    pub id: i32,
    pub title: String,
    pub icon_name: String,
    pub is_all: bool,
    pub contacts: bool,
    pub non_contacts: bool,
    pub groups: bool,
    pub broadcasts: bool,
    pub bots: bool,
    pub exclude_muted: bool,
    pub exclude_read: bool,
    pub exclude_archived: bool,
    pub include_peer_ids: Vec<ChatId>,
    pub exclude_peer_ids: Vec<ChatId>,
}

impl ChatFolderInfo {
    pub fn matches(&self, d: &DialogInfo) -> bool {
        if self.is_all {
            return !d.is_archived;
        }
        if self.exclude_peer_ids.binary_search(&d.peer_id).is_ok() {
            return false;
        }
        if self.include_peer_ids.binary_search(&d.peer_id).is_ok() {
            return true;
        }
        if self.exclude_muted && d.is_muted {
            return false;
        }
        if self.exclude_read && d.unread_count == 0 {
            return false;
        }
        if self.exclude_archived && d.is_archived {
            return false;
        }

        (d.is_bot && self.bots)
            || (d.is_user && !d.is_bot && d.is_contact && self.contacts)
            || (d.is_user && !d.is_bot && !d.is_contact && self.non_contacts)
            || (d.is_group && self.groups)
            || (d.is_channel && !d.is_group && self.broadcasts)
    }
}

#[derive(Clone)]
pub struct CommonChatInfo {
    pub peer_id: ChatId,
    pub title: String,
    pub avatar_path: Option<PathBuf>,
}

#[derive(Clone)]
pub struct GroupMemberInfo {
    pub user_id: UserId,
    pub name: String,
    pub role: Option<String>,
    pub avatar_path: Option<PathBuf>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ReaderInfo {
    pub user_id: UserId,
    pub name: String,
    pub avatar_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileKind {
    User,
    Group,
    Channel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageStatus {
    None,
    Sending,
    Sent,
    Read,
    Failed,
}

#[derive(Clone)]
pub struct ForwardAuthor {
    pub id: Option<ChatId>,
    pub name: String,
    pub avatar: Option<PathBuf>,
}

#[derive(Clone)]
pub struct MessageInfo {
    pub audio: Option<media::AudioInfo>,
    pub attachment: Option<media::Attachment>,
    pub expires_at: Option<i64>,
    pub id: i32,
    pub sender_id: Option<ChatId>,
    pub sender: String,
    pub text: String,
    pub timestamp: String,
    pub timestamp_secs: i64,
    pub outgoing: bool,
    pub status: MessageStatus,
    pub readers: Vec<ReaderInfo>,
    pub reply_to_id: Option<i32>,
    pub reply_preview: Option<String>,
    pub source: Option<(ChatId, i32)>,
    pub album_id: Option<i64>,
    pub forwarded: Option<ForwardAuthor>,
    pub sender_avatar_path: Option<PathBuf>,
}

#[derive(Clone)]
pub struct ProfileInfo {
    pub peer_id: ChatId,
    pub kind: ProfileKind,
    pub name: String,
    pub status: String,
    pub birthday: Option<String>,
    pub phone: Option<String>,
    pub username: Option<String>,
    pub extra_usernames: Vec<String>,
    pub bio: Option<String>,
    pub common_chats_count: i32,
    pub members_count: Option<i32>,
    pub members: Vec<GroupMemberInfo>,
    pub is_muted: bool,
    pub is_self: bool,
    pub avatar_path: Option<PathBuf>,
}

impl MessageInfo {
    pub fn preview(&self) -> &str {
        if self.text.is_empty()
            && let Some((kind, _)) = self.attachment
        {
            kind.label()
        } else {
            &self.text
        }
    }
}

pub fn revise(
    messages: &mut Vec<MessageInfo>,
    ids: &[i32],
    text: Option<(&str, Option<media::Attachment>)>,
) {
    messages.retain_mut(|m| {
        if m.reply_to_id.is_some_and(|id| ids.contains(&id)) {
            m.reply_preview = None;
        }
        if !ids.contains(&m.id) {
            return true;
        }
        if let Some((text, attachment)) = text {
            m.attachment = attachment;
            m.audio = None;
            m.text = text.to_owned();
            true
        } else {
            false
        }
    });
}

/// A requested proxy must never fall back to a direct connection by accident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProxyError {
    Unavailable,
    InvalidAddress,
}

impl std::fmt::Display for ProxyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "Не удалось прочитать сохранённый прокси",
            Self::InvalidAddress => "Укажите адрес и порт SOCKS5",
        })
    }
}

impl std::error::Error for ProxyError {}

/// One timeline page, shared by the online and offline views.
#[derive(Clone)]
pub(crate) struct MessagePage {
    pub(crate) target: Option<i32>,
    pub(crate) peer_id: ChatId,
    pub(crate) is_group: bool,
    pub(crate) can_send: bool,
    pub(crate) messages: Vec<MessageInfo>,
    pub(crate) has_more: bool,
    pub(crate) unread_after_id: Option<i32>,
}

#[cfg(test)]
pub(crate) fn incoming(sender: i64) -> MessageInfo {
    MessageInfo {
        id: 1,
        sender_id: Some(id::chat(sender)),
        sender: "Анна".into(),
        text: String::new(),
        timestamp: String::new(),
        timestamp_secs: 1_700_000_000,
        outgoing: false,
        status: MessageStatus::None,
        readers: Vec::new(),
        reply_to_id: None,
        reply_preview: None,
        sender_avatar_path: None,
        source: None,
        album_id: None,
        forwarded: None,
        audio: None,
        attachment: None,
        expires_at: None,
    }
}
