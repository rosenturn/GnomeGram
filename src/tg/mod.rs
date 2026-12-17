pub mod media;
use gtk::glib;
mod helpers;
mod history;
pub use history::History;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use grammers_client::client::{LoginToken, PasswordToken};
use grammers_client::message::InputMessage;
use grammers_client::peer::Peer;
use grammers_client::tl;
use grammers_client::update::Update;
use grammers_client::{Client, SignInError};
use grammers_session::storages::SqliteSession;
use grammers_session::updates::UpdatesLike;
use grammers_session::{
    Session,
    types::{PeerId, PeerRef},
};
use tokio::sync::Mutex;
use tokio::sync::mpsc::{Receiver, UnboundedReceiver};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use helpers::{
    build_client, build_profile_info, can_send_to_peer, delete_messages, fetch_common_chats,
    fetch_dialog_filters, fetch_messages_batch, forward_messages, is_muted_until, normalize_proxy,
    peer_photo_info, search_chat_messages, spawn_avatar_downloads,
};

const CACHE_TTL: Duration = Duration::from_secs(20);
const PAGE_SIZE: usize = 30;
const MAX_DIALOGS: usize = 300;
const MAX_INITIAL_AVATAR_FETCH: usize = 60;

pub fn format_unix_hhmm(ts: i64) -> String {
    let clamped = ts.max(0);
    if let Ok(jts) = jiff::Timestamp::from_second(clamped) {
        let zdt = jts.to_zoned(jiff::tz::TimeZone::system());
        return format!("{:02}:{:02}", zdt.hour(), zdt.minute());
    }
    let secs = clamped as u64;
    let day_secs = secs % 86_400;
    let hours = day_secs / 3600;
    let mins = (day_secs % 3600) / 60;
    format!("{hours:02}:{mins:02}")
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_hhmm() -> String {
    format_unix_hhmm(now_unix_secs())
}

pub fn local_day_key(ts: i64) -> Option<(i32, i32, i32)> {
    if ts <= 0 {
        return None;
    }
    let jts = jiff::Timestamp::from_second(ts).ok()?;
    let zdt = jts.to_zoned(jiff::tz::TimeZone::system());
    Some((zdt.year() as i32, zdt.month() as i32, zdt.day() as i32))
}

#[derive(Debug)]
pub enum TgCommand {
    FetchMedia {
        peer_id: i64,
        id: i32,
        attachment: media::Attachment,
        preview: bool,
        reply: async_channel::Sender<media::Download>,
    },
    Logout,
    SetProxy {
        proxy_url: Option<String>,
    },
    RequestCode {
        phone: String,
    },
    SubmitCode {
        code: String,
    },
    SubmitPassword {
        password: String,
    },
    LoadDialogs,
    LoadReaders {
        peer_id: i64,
        msg_id: i32,
        show: bool,
    },
    LoadMessages {
        target: Option<i32>,
        peer_id: i64,
        force: bool,
        unread_count: i32,
        read_inbox_max_id: i32,
        start_from_unread: bool,
    },
    LoadOlderMessages {
        peer_id: i64,
        offset_id: i32,
    },
    LoadProfile {
        peer_id: Option<i64>,
        in_sidebar: bool,
    },
    LoadCommonChats {
        peer_id: i64,
    },
    ToggleMute {
        peer_id: i64,
        mute: bool,
    },
    MarkAsRead {
        peer_id: i64,
    },
    SearchChatMessages {
        peer_id: i64,
        query: String,
    },
    SendMessage {
        peer_id: i64,
        local_id: i32,
        text: String,
        reply_to_id: Option<i32>,
    },
    DeleteMessages {
        peer_id: i64,
        msg_ids: Vec<i32>,
    },
    ForwardMessages {
        from_peer_id: i64,
        to_peer_id: i64,
        msg_ids: Vec<i32>,
    },
}

#[derive(Debug, Clone, glib::Variant)]
pub struct DialogInfo {
    pub peer_id: i64,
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

#[derive(Debug, Clone, glib::Variant)]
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
    pub include_peer_ids: Vec<i64>,
    pub exclude_peer_ids: Vec<i64>,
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

#[derive(Debug, Clone)]
pub struct CommonChatInfo {
    pub peer_id: i64,
    pub title: String,
    pub avatar_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct GroupMemberInfo {
    pub user_id: i64,
    pub name: String,
    pub role: Option<String>,
    pub avatar_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, glib::Variant)]
pub struct ReaderInfo {
    pub user_id: i64,
    pub name: String,
    pub avatar_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileKind {
    User,
    Group,
    Channel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, glib::Variant)]
pub enum MessageStatus {
    None,
    Sending,
    Sent,
    Read,
    Failed,
}

#[derive(Clone, Debug, glib::Variant)]
pub struct ForwardAuthor {
    pub id: Option<i64>,
    pub name: String,
    pub avatar: Option<PathBuf>,
}

#[derive(Debug, Clone, glib::Variant)]
pub struct MessageInfo {
    pub audio: Option<media::AudioInfo>,
    pub attachment: Option<media::Attachment>,
    pub expires_at: Option<i64>,
    pub id: i32,
    pub sender_id: Option<i64>,
    pub sender: String,
    pub text: String,
    pub timestamp: String,
    pub timestamp_secs: i64,
    pub outgoing: bool,
    pub status: MessageStatus,
    pub readers: Vec<ReaderInfo>,
    pub reply_to_id: Option<i32>,
    pub reply_preview: Option<String>,
    pub source: Option<(i64, i32)>,
    pub album_id: Option<i64>,
    pub forwarded: Option<ForwardAuthor>,
    pub sender_avatar_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct ProfileInfo {
    pub peer_id: i64,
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

#[derive(Debug)]
pub enum TgEvent {
    LoggedOut,
    Edited {
        attachment: Option<media::Attachment>,
        peer_id: i64,
        id: i32,
        text: String,
    },
    Removed {
        channel: Option<i64>,
        ids: Vec<i32>,
    },
    CachedDialogs(History, Vec<DialogInfo>),
    ConnectionFailed {
        proxy: bool,
    },
    NeedPhone,
    NeedCode,
    NeedPassword {
        hint: String,
    },
    Authorized,
    MyProfileLoaded(ProfileInfo),
    ProfileLoading {
        request: Arc<i64>,
        name: String,
        in_sidebar: bool,
    },
    ProfileLoaded {
        request: std::sync::Weak<i64>,
        profile: ProfileInfo,
        in_sidebar: bool,
    },
    MuteUpdated {
        peer_id: i64,
        is_muted: bool,
    },
    CommonChatsLoaded {
        peer_id: i64,
        chats: Vec<CommonChatInfo>,
    },
    FoldersLoaded(Vec<ChatFolderInfo>),
    DialogsLoaded(Vec<DialogInfo>),
    AvatarLoaded {
        peer_id: i64,
        path: PathBuf,
    },
    MessagesLoaded {
        target: Option<i32>,
        peer_id: i64,
        is_group: bool,
        can_send: bool,
        messages: Vec<MessageInfo>,
        has_more: bool,
        unread_after_id: Option<i32>,
    },
    OlderMessagesLoaded {
        peer_id: i64,
        is_group: bool,
        messages: Vec<MessageInfo>,
        has_more: bool,
    },
    SearchResults {
        peer_id: i64,
        query: String,
        messages: Vec<MessageInfo>,
    },
    NewMessage {
        peer_id: i64,
        chat_title: String,
        is_group: bool,
        message: MessageInfo,
    },
    MessageSent {
        peer_id: i64,
        local_id: i32,
        message: MessageInfo,
    },
    MessageSendFailed {
        peer_id: i64,
        local_id: i32,
        error: String,
    },
    MessageReaders {
        peer_id: i64,
        msg_id: i32,
        show: bool,
        readers: Option<Vec<ReaderInfo>>,
    },
    OutboxRead {
        peer_id: i64,
        max_id: i32,
        readers: Vec<ReaderInfo>,
    },
    MessagesDeleted {
        peer_id: i64,
        msg_ids: Vec<i32>,
    },
    Info(String),
    Error(String),
}

type PeerEntry = (PeerRef, bool, bool);
type CachedChat = (Instant, bool, bool, bool, Vec<MessageInfo>);

async fn cached_reply_preview(
    cache: &Mutex<HashMap<i64, CachedChat>>,
    peer_id: i64,
    reply_to_id: Option<i32>,
) -> Option<String> {
    let id = reply_to_id?;
    let chats = cache.lock().await;
    let (_, _, _, _, messages) = chats.get(&peer_id)?;
    let message = messages.iter().find(|m| m.id == id)?;
    Some(crate::message_text::reply_preview(
        &message.sender,
        message.preview(),
    ))
}

fn forward_source(msg: &grammers_client::message::Message) -> Option<(i64, i32)> {
    let tl::enums::MessageFwdHeader::Header(h) = msg.forward_header()?;
    source_from_header(&h)
}

fn source_from_header(h: &tl::types::MessageFwdHeader) -> Option<(i64, i32)> {
    // A saved copy can point to a group even when its author is a user.
    if let (Some(chat), Some(id)) = (h.saved_from_peer.as_ref(), h.saved_from_msg_id)
        && id > 0
    {
        return Some((tl_peer_bare_id(chat), id));
    }
    match (&h.from_id, h.channel_post) {
        (Some(tl::enums::Peer::Channel(channel)), Some(id)) if id > 0 => {
            Some((channel.channel_id, id))
        }
        _ => None,
    }
}

fn tl_peer_bare_id(peer: &tl::enums::Peer) -> i64 {
    match peer {
        tl::enums::Peer::User(u) => u.user_id,
        tl::enums::Peer::Chat(c) => c.chat_id,
        tl::enums::Peer::Channel(c) => c.channel_id,
    }
}

fn resolve_readers_for_peer(
    peer_id: i64,
    known_peers: &HashMap<i64, Peer>,

    cache_dir: &PathBuf,
) -> Vec<ReaderInfo> {
    if let Some(peer) = known_peers.get(&peer_id) {
        if let Peer::User(_) = peer {
            let name = peer.name().unwrap_or("Собеседник").to_string();
            let avatar_path = peer_photo_info(peer).and_then(|(photo_id, _)| {
                let p = cache_dir.join(format!("{peer_id}_{photo_id}.jpg"));
                p.exists().then_some(p)
            });
            return vec![ReaderInfo {
                user_id: peer_id,
                name,
                avatar_path,
            }];
        }
    }
    Vec::new()
}

#[allow(clippy::too_many_arguments)]
fn spawn_updates_loop(
    client: Client,
    updates_rx: Receiver<UpdatesLike>,
    ev_tx: async_channel::Sender<TgEvent>,
    peers: Arc<Mutex<HashMap<i64, PeerEntry>>>,
    known_peers: Arc<Mutex<HashMap<i64, Peer>>>,

    read_outbox_map: Arc<Mutex<HashMap<i64, (i32, Vec<ReaderInfo>)>>>,
    messages_cache: Arc<Mutex<HashMap<i64, CachedChat>>>,
    in_flight_avatars: Arc<Mutex<HashSet<i64>>>,
    avatar_cache_dir: PathBuf,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut stream = match client
            .stream_updates(
                updates_rx,
                grammers_client::sender::UpdatesConfiguration { catch_up: true },
            )
            .await
        {
            Ok(s) => s,
            Err(_) => {
                eprintln!("Не удалось запустить поток обновлений");
                return;
            }
        };

        let mut sync = tokio::time::interval(Duration::from_secs(15));
        loop {
            let update = tokio::select! {
                next=stream.next()=>match next{Ok(event)=>event,Err(_)=>break},
                _=sync.tick()=>{let _=stream.sync_update_state().await; continue}
            };
            match update {
                Update::NewMessage(msg) => {
                    let Some(peer_id) = msg.peer_id().bare_id() else {
                        continue;
                    };

                    let outgoing = msg.outgoing();
                    let sender_peer = if outgoing { None } else { msg.sender() };
                    let sender_id = if outgoing {
                        None
                    } else {
                        msg.sender_id().and_then(|id| id.bare_id())
                    };

                    if let (Some(s_peer), Some(sid)) = (&sender_peer, sender_id) {
                        known_peers.lock().await.insert(sid, (*s_peer).clone());
                    }

                    let is_group = peers
                        .lock()
                        .await
                        .get(&peer_id)
                        .map(|(_, g, _)| *g)
                        .unwrap_or(false);

                    let chat_title = known_peers
                        .lock()
                        .await
                        .get(&peer_id)
                        .and_then(|p| p.name().map(str::to_string))
                        .or_else(|| {
                            sender_peer
                                .as_ref()
                                .and_then(|s| s.name().map(str::to_string))
                        })
                        .unwrap_or_else(|| "Telegram".to_string());

                    let sender = if outgoing {
                        "Вы".to_string()
                    } else {
                        sender_peer
                            .as_ref()
                            .and_then(|s| s.name().map(str::to_string))
                            .unwrap_or_else(|| chat_title.clone())
                    };

                    let (text, attachment) = crate::tg::media::body(&msg);

                    let timestamp_secs = msg.date().as_second();
                    let timestamp = format_unix_hhmm(timestamp_secs);

                    let mut sender_avatar_path = None;
                    if let (Some(peer), Some(sid)) = (sender_peer, sender_id)
                        && let Some((photo_id, dc_id, path)) =
                            helpers::sender_photo_path(peer, &avatar_cache_dir)
                    {
                        if !path.exists()
                            && let Some(reference) = helpers::avatar_peer(peer, &msg).await
                        {
                            spawn_avatar_downloads(
                                client.clone(),
                                ev_tx.clone(),
                                Arc::clone(&in_flight_avatars),
                                vec![(sid, reference, photo_id, dc_id, path.clone())],
                            );
                        }
                        sender_avatar_path = Some(path);
                    }

                    let (status, readers) = if outgoing {
                        let maybe_read = read_outbox_map.lock().await.get(&peer_id).cloned();
                        match maybe_read {
                            Some((outbox_max, r_list))
                                if outbox_max > 0 && msg.id() <= outbox_max =>
                            {
                                (MessageStatus::Read, r_list)
                            }
                            _ => (MessageStatus::Sent, Vec::new()),
                        }
                    } else {
                        (MessageStatus::None, Vec::new())
                    };

                    let reply_to_id = msg.reply_to_message_id();
                    let reply_preview =
                        cached_reply_preview(&messages_cache, peer_id, reply_to_id).await;

                    let mut downloads = Vec::new();
                    let forwarded = helpers::forward_author(
                        &msg,
                        &avatar_cache_dir,
                        &known_peers,
                        &mut downloads,
                    )
                    .await;
                    if !downloads.is_empty() {
                        spawn_avatar_downloads(
                            client.clone(),
                            ev_tx.clone(),
                            Arc::clone(&in_flight_avatars),
                            downloads,
                        );
                    }
                    let message = MessageInfo {
                        attachment,
                        audio: media::audio(&msg, attachment),
                        expires_at: expires_at(&msg),
                        id: msg.id(),
                        sender_id,
                        sender,
                        text,
                        timestamp,
                        timestamp_secs,
                        outgoing,
                        status,
                        readers,
                        reply_to_id,
                        reply_preview,
                        sender_avatar_path,
                        source: crate::tg::forward_source(&msg),
                        album_id: msg.grouped_id(),
                        forwarded,
                    };

                    if let Some((_, _, _, _, cached_msgs)) =
                        messages_cache.lock().await.get_mut(&peer_id)
                    {
                        if !cached_msgs.iter().any(|m| m.id == message.id) {
                            cached_msgs.push(message.clone());
                        }
                    }

                    let _ = ev_tx
                        .send(TgEvent::NewMessage {
                            peer_id,
                            chat_title,
                            is_group,
                            message,
                        })
                        .await;
                }
                Update::MessageEdited(msg) => {
                    let Some(peer_id) = msg.peer_id().bare_id() else {
                        continue;
                    };
                    let id = msg.id();
                    let (text, attachment) = crate::tg::media::body(&msg);
                    if let Some((_, _, _, _, messages)) =
                        messages_cache.lock().await.get_mut(&peer_id)
                    {
                        revise(messages, &[id], Some((&text, attachment)));
                    }
                    let _ = ev_tx
                        .send(TgEvent::Edited {
                            peer_id,
                            id,
                            text,
                            attachment,
                        })
                        .await;
                }
                Update::MessageDeleted(deletion) => {
                    let channel = deletion.channel_id();
                    let ids = deletion.into_messages();
                    let peers = peers.lock().await;
                    for (peer_id, (_, _, _, _, messages)) in messages_cache.lock().await.iter_mut()
                    {
                        if channel.map_or_else(
                            || {
                                peers.get(peer_id).is_some_and(|(p, _, _)| {
                                    p.id.kind() != grammers_session::types::PeerKind::Channel
                                })
                            },
                            |c| c == *peer_id,
                        ) {
                            revise(messages, &ids, None);
                        }
                    }
                    drop(peers);
                    let _ = ev_tx.send(TgEvent::Removed { channel, ids }).await;
                }
                Update::Raw(raw) => {
                    let read_pair = match &raw.raw {
                        tl::enums::Update::ReadHistoryOutbox(u) => {
                            Some((tl_peer_bare_id(&u.peer), u.max_id))
                        }
                        tl::enums::Update::ReadChannelOutbox(u) => Some((u.channel_id, u.max_id)),
                        _ => None,
                    };

                    if let Some((peer_id, max_id)) = read_pair {
                        let readers = {
                            let kp = known_peers.lock().await;

                            resolve_readers_for_peer(peer_id, &kp, &avatar_cache_dir)
                        };
                        read_outbox_map
                            .lock()
                            .await
                            .insert(peer_id, (max_id, readers.clone()));

                        if let Some((_, _, _, _, cached_msgs)) =
                            messages_cache.lock().await.get_mut(&peer_id)
                        {
                            for m in cached_msgs.iter_mut() {
                                if m.outgoing && m.id > 0 && m.id <= max_id {
                                    m.status = MessageStatus::Read;
                                    if !readers.is_empty() {
                                        m.readers = readers.clone();
                                    }
                                }
                            }
                        }
                        let _ = ev_tx
                            .send(TgEvent::OutboxRead {
                                peer_id,
                                max_id,
                                readers,
                            })
                            .await;
                    }
                }
                _ => {}
            }
        }
    })
}

fn expires_at(msg: &grammers_client::message::Message) -> Option<i64> {
    let ttl = match &msg.raw {
        tl::enums::Message::Message(m) => m.ttl_period,
        tl::enums::Message::Service(m) => m.ttl_period,
        _ => None,
    }?;
    Some(msg.date().as_second() + i64::from(ttl))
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
    text: Option<(&str, Option<crate::tg::media::Attachment>)>,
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

pub async fn run_telegram_worker(
    api_id: i32,
    api_hash: String,
    legacy: PathBuf,
    avatars: PathBuf,
    proxy: Result<Option<String>, ()>,
    commands: UnboundedReceiver<TgCommand>,
    events: async_channel::Sender<TgEvent>,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) {
    use crate::privacy;
    let Ok(mut db) = privacy::session::Database::start(legacy).await else {
        let _ = events
            .send(TgEvent::Error(
                "Не удалось открыть защищённую сессию. Проверьте хранилище и XDG_RUNTIME_DIR."
                    .into(),
            ))
            .await;
        return;
    };
    let worker = network_loop(
        api_id,
        api_hash,
        db.path.clone(),
        avatars,
        proxy,
        commands,
        events.clone(),
    );
    tokio::pin!(worker);
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    let mut failed = false;
    let mut prune = tokio::time::interval(Duration::from_secs(3600));
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = &mut worker => break,
            _ = prune.tick() => { let _ = privacy::prune(false); }
            _ = tick.tick() => {
                let error = db.path.is_file() && db.save().await.is_err();
                if error && !failed {
                    let _ = events.send(TgEvent::Error("Ошибка сохранения защищённой сессии".into())).await;
                }
                failed = error;
            }
        }
    }
    if privacy::LOGGED_OUT.load(std::sync::atomic::Ordering::Relaxed) {
        let erased = db.erase();
        let cleared = privacy::prune(true);
        if erased.is_err() || cleared.is_err() {
            let _ = events
                .send(TgEvent::Error(
                    "Сеанс завершён, но не удалось удалить все локальные файлы".into(),
                ))
                .await;
        } else {
            let _ = events.send(TgEvent::LoggedOut).await;
        }
    } else if db.path.is_file() && db.save().await.is_err() {
        eprintln!("Ошибка сохранения защищённой сессии");
    }
}

async fn network_loop(
    api_id: i32,
    api_hash: String,
    session_path: PathBuf,
    avatar_cache_dir: PathBuf,
    initial_proxy: Result<Option<String>, ()>,
    mut cmd_rx: UnboundedReceiver<TgCommand>,
    ev_tx: async_channel::Sender<TgEvent>,
) {
    let session = match SqliteSession::open(&session_path).await {
        Ok(s) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(&session_path, std::fs::Permissions::from_mode(0o600));
            }
            Arc::new(s)
        }
        Err(_) => {
            let _ = ev_tx.send(TgEvent::Error("Ошибка БД сессии".into())).await;
            return;
        }
    };

    let history_root = avatar_cache_dir.with_file_name("history-v1");
    let mut history = session
        .peer(PeerId::self_user())
        .await
        .ok()
        .flatten()
        .and_then(|me| me.id().bare_id())
        .map(|id| History::new(&history_root, id));
    if let Some(cache) = &history {
        if let Some(folders) = cache.folders() {
            let _ = ev_tx.send(TgEvent::FoldersLoaded(folders)).await;
        }
        let dialogs = cache.dialogs().unwrap_or_default();
        let _ = ev_tx
            .send(TgEvent::CachedDialogs(cache.clone(), dialogs))
            .await;
    }

    // Keep disk writes ordered without blocking GTK or the network loop.
    let ui_tx = ev_tx;
    let (ev_tx, events) = async_channel::unbounded();
    tokio::task::spawn_blocking(move || {
        let mut pending_folders = None;
        while let Ok(event) = events.recv_blocking() {
            if history.is_none()
                && let TgEvent::FoldersLoaded(folders) = &event
            {
                pending_folders = Some(TgEvent::FoldersLoaded(folders.clone()));
            }
            if let TgEvent::MyProfileLoaded(profile) = &event {
                history = Some(History::new(&history_root, profile.peer_id));
            }
            if let Some(cache) = &history {
                if let Some(folders) = pending_folders.take()
                    && cache.record(&folders).is_err()
                {
                    eprintln!("Ошибка записи кеша папок");
                }
                if cache.record(&event).is_err() {
                    eprintln!("Ошибка записи кеша");
                }
            }
            if matches!(event, TgEvent::NeedPhone) {
                pending_folders = None;
                history = None;
            }
            if ui_tx.send_blocking(event).is_err() {
                break;
            }
        }
    });

    // A missing keyring item is not permission to connect directly.
    let initial_proxy = match initial_proxy {
        Ok(value) => value,
        Err(()) => {
            let _ = ev_tx.send(TgEvent::ConnectionFailed { proxy: true }).await;
            loop {
                match cmd_rx.recv().await {
                    Some(TgCommand::SetProxy { proxy_url }) => break proxy_url,
                    None => return,
                    _ => continue,
                }
            }
        }
    };
    let using_proxy = initial_proxy.is_some();
    let (mut client, mut runner_task, mut updates_rx) =
        build_client(&session, api_id, normalize_proxy(initial_proxy));

    let peers: Arc<Mutex<HashMap<i64, PeerEntry>>> = Arc::new(Mutex::new(HashMap::new()));
    let known_peers: Arc<Mutex<HashMap<i64, Peer>>> = Arc::new(Mutex::new(HashMap::new()));

    let read_outbox_map: Arc<Mutex<HashMap<i64, (i32, Vec<ReaderInfo>)>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let messages_cache: Arc<Mutex<HashMap<i64, CachedChat>>> = Arc::new(Mutex::new(HashMap::new()));
    let in_flight_avatars: Arc<Mutex<HashSet<i64>>> = Arc::new(Mutex::new(HashSet::new()));
    let mut updates_task: Option<JoinHandle<()>> = None;

    match timeout(Duration::from_secs(8), client.is_authorized()).await {
        Ok(Ok(true)) => {
            if let Some(rx) = updates_rx.take() {
                updates_task = Some(spawn_updates_loop(
                    client.clone(),
                    rx,
                    ev_tx.clone(),
                    Arc::clone(&peers),
                    Arc::clone(&known_peers),
                    Arc::clone(&read_outbox_map),
                    Arc::clone(&messages_cache),
                    Arc::clone(&in_flight_avatars),
                    avatar_cache_dir.clone(),
                ));
            }
            let _ = ev_tx.send(TgEvent::Authorized).await;
        }
        Ok(Ok(false)) => {
            let _ = ev_tx.send(TgEvent::NeedPhone).await;
        }
        Ok(Err(_)) | Err(_) => {
            let _ = ev_tx
                .send(TgEvent::ConnectionFailed { proxy: using_proxy })
                .await;
        }
    }

    let mut login_token: Option<LoginToken> = None;
    let mut password_token: Option<PasswordToken> = None;
    let mut my_peer: Option<Peer> = None;
    let mut my_id: Option<i64> = None;
    let mut active_load_task: Option<JoinHandle<()>> = None;
    let mut older_load_task: Option<JoinHandle<()>> = None;
    let mut search_task: Option<JoinHandle<()>> = None;

    // The UI owns each request until its dialog or sidebar closes.
    let mut profile_requests = [std::sync::Weak::<i64>::new(), std::sync::Weak::new()];
    let slots = Arc::new(tokio::sync::Semaphore::new(3));
    let playback_slots = Arc::new(tokio::sync::Semaphore::new(2));
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            TgCommand::FetchMedia {
                peer_id,
                id,
                attachment,
                preview,
                reply,
            } => {
                let Some((peer, _, _)) = peers.lock().await.get(&peer_id).copied() else {
                    continue;
                };
                let client = client.clone();
                let slots = if preview {
                    slots.clone()
                } else {
                    playback_slots.clone()
                };
                tokio::spawn(async move {
                    let work = async {
                        let _permit = slots.acquire().await.ok()?;
                        let fetch = media::fetch(client, peer, id, attachment, preview, &reply);
                        if !preview && attachment.0 == media::Kind::Video {
                            // Streaming lives until the viewer closes. Each range has its own timeout.
                            fetch.await
                        } else {
                            timeout(Duration::from_secs(90), fetch).await.ok().flatten()
                        }
                    };
                    tokio::select! {
                        _ = reply.closed() => {},
                        data = work => if let Some(data) = data { let _ = reply.send(data).await; }
                    }
                });
            }
            TgCommand::Logout => {
                if matches!(
                    timeout(Duration::from_secs(15), client.sign_out()).await,
                    Ok(Ok(_))
                ) {
                    crate::privacy::LOGGED_OUT.store(true, std::sync::atomic::Ordering::Relaxed);
                    client.disconnect();
                    return;
                }
                let _ = ev_tx
                    .send(TgEvent::Error(
                        "Telegram не подтвердил выход. Проверьте подключение.".into(),
                    ))
                    .await;
            }
            TgCommand::SetProxy { proxy_url } => {
                if let Some(task) = active_load_task.take() {
                    task.abort();
                }
                if let Some(task) = older_load_task.take() {
                    task.abort();
                }
                if let Some(task) = search_task.take() {
                    task.abort();
                }
                if let Some(task) = updates_task.take() {
                    task.abort();
                }
                let normalized = normalize_proxy(proxy_url);
                let using_proxy = normalized.is_some();
                runner_task.abort();
                let (new_client, new_task, new_updates_rx) =
                    build_client(&session, api_id, normalized);
                client = new_client;
                runner_task = new_task;
                updates_rx = new_updates_rx;

                match timeout(Duration::from_secs(10), client.is_authorized()).await {
                    Ok(Ok(true)) => {
                        if let Some(rx) = updates_rx.take() {
                            updates_task = Some(spawn_updates_loop(
                                client.clone(),
                                rx,
                                ev_tx.clone(),
                                Arc::clone(&peers),
                                Arc::clone(&known_peers),
                                Arc::clone(&read_outbox_map),
                                Arc::clone(&messages_cache),
                                Arc::clone(&in_flight_avatars),
                                avatar_cache_dir.clone(),
                            ));
                        }
                        let _ = ev_tx.send(TgEvent::Authorized).await;
                    }
                    Ok(Ok(false)) => {
                        let _ = ev_tx.send(TgEvent::NeedPhone).await;
                    }
                    Ok(Err(_)) | Err(_) => {
                        let _ = ev_tx
                            .send(TgEvent::ConnectionFailed { proxy: using_proxy })
                            .await;
                    }
                }
            }

            TgCommand::RequestCode { phone } => {
                match timeout(
                    Duration::from_secs(15),
                    client.request_login_code(&phone, &api_hash),
                )
                .await
                {
                    Ok(Ok(token)) => {
                        login_token = Some(token);
                        let _ = ev_tx.send(TgEvent::NeedCode).await;
                    }
                    Ok(Err(e)) => {
                        let _ = ev_tx
                            .send(TgEvent::Error(format!("Не удалось запросить код: {e}")))
                            .await;
                    }
                    Err(_) => {
                        let _ = ev_tx
                            .send(TgEvent::Error(
                                "Таймаут соединения. Настройте SOCKS5 через кнопку настроек."
                                    .into(),
                            ))
                            .await;
                    }
                }
            }

            TgCommand::SubmitCode { code } => {
                let Some(token) = login_token.take() else {
                    continue;
                };
                match timeout(Duration::from_secs(15), client.sign_in(&token, &code)).await {
                    Ok(Ok(_)) => {
                        if let Some(rx) = updates_rx.take() {
                            updates_task = Some(spawn_updates_loop(
                                client.clone(),
                                rx,
                                ev_tx.clone(),
                                Arc::clone(&peers),
                                Arc::clone(&known_peers),
                                Arc::clone(&read_outbox_map),
                                Arc::clone(&messages_cache),
                                Arc::clone(&in_flight_avatars),
                                avatar_cache_dir.clone(),
                            ));
                        }
                        let _ = ev_tx.send(TgEvent::Authorized).await;
                    }
                    Ok(Err(SignInError::PasswordRequired(pw_token))) => {
                        let hint = pw_token.hint().unwrap_or("без подсказки").to_string();
                        password_token = Some(pw_token);
                        let _ = ev_tx.send(TgEvent::NeedPassword { hint }).await;
                    }
                    Ok(Err(e)) => {
                        let _ = ev_tx
                            .send(TgEvent::Error(format!("Ошибка входа: {e}")))
                            .await;
                    }
                    Err(_) => {
                        let _ = ev_tx
                            .send(TgEvent::Error("Таймаут проверки кода".into()))
                            .await;
                    }
                }
            }

            TgCommand::SubmitPassword { password } => {
                let Some(pw_token) = password_token.take() else {
                    continue;
                };
                match timeout(
                    Duration::from_secs(15),
                    client.check_password(pw_token, password.trim()),
                )
                .await
                {
                    Ok(Ok(_)) => {
                        if let Some(rx) = updates_rx.take() {
                            updates_task = Some(spawn_updates_loop(
                                client.clone(),
                                rx,
                                ev_tx.clone(),
                                Arc::clone(&peers),
                                Arc::clone(&known_peers),
                                Arc::clone(&read_outbox_map),
                                Arc::clone(&messages_cache),
                                Arc::clone(&in_flight_avatars),
                                avatar_cache_dir.clone(),
                            ));
                        }
                        let _ = ev_tx.send(TgEvent::Authorized).await;
                    }
                    Ok(Err(e)) => {
                        let _ = ev_tx
                            .send(TgEvent::Error(format!("Неверный пароль 2FA: {e}")))
                            .await;
                    }
                    Err(_) => {
                        let _ = ev_tx
                            .send(TgEvent::Error("Таймаут проверки 2FA".into()))
                            .await;
                    }
                }
            }

            TgCommand::LoadDialogs => {
                {
                    let dl_client = client.clone();
                    let dl_tx = ev_tx.clone();
                    tokio::spawn(async move {
                        if let Some(folders) = fetch_dialog_filters(&dl_client).await {
                            let _ = dl_tx.send(TgEvent::FoldersLoaded(folders)).await;
                        }
                    });
                }

                let mut avatars_to_fetch = Vec::new();

                if my_peer.is_none() {
                    if let Ok(me) = client.get_me().await {
                        let me_peer = Peer::User(me);
                        my_id = me_peer.id().bare_id();
                        if let Some(uid) = my_id {
                            known_peers.lock().await.insert(uid, me_peer.clone());
                            let (profile, extra_avatars) = build_profile_info(
                                &client,
                                &me_peer,
                                true,
                                false,
                                &avatar_cache_dir,
                            )
                            .await;
                            avatars_to_fetch.extend(extra_avatars);
                            let _ = ev_tx.send(TgEvent::MyProfileLoaded(profile)).await;
                        }
                        my_peer = Some(me_peer);
                    }
                }

                let mut dialogs_iter = client.iter_dialogs();
                let mut list = Vec::new();

                while let Ok(Some(dialog)) = dialogs_iter.next().await {
                    let peer = dialog.peer();
                    let Some(peer_id) = peer.id().bare_id() else {
                        continue;
                    };
                    let Ok(Some(peer_ref)) = peer.to_ref().await else {
                        continue;
                    };

                    known_peers.lock().await.insert(peer_id, peer.clone());

                    let is_saved_messages = my_id == Some(peer_id);
                    let (is_user, is_contact, is_bot, is_group, is_channel) = match peer {
                        Peer::User(u) => {
                            let (contact, bot) = match &u.raw {
                                tl::enums::User::User(raw) => (raw.contact, raw.bot),
                                tl::enums::User::Empty(_) => (false, false),
                            };
                            (true, contact, bot, false, false)
                        }
                        Peer::Group(_) => (false, false, false, true, false),
                        Peer::Community(_) => (false, false, false, true, true),
                        Peer::Channel(_) => (false, false, false, false, true),
                    };
                    let can_send = can_send_to_peer(peer);

                    let title = if is_saved_messages {
                        "Избранное".to_string()
                    } else {
                        peer.name().unwrap_or("Без названия").to_string()
                    };
                    let last_message = dialog
                        .last_message
                        .as_ref()
                        .filter(|m| expires_at(m).is_none())
                        .map(|m| {
                            if m.text().is_empty()
                                && let Some((kind, _)) = media::classify(m)
                            {
                                kind.label().to_owned()
                            } else {
                                m.text().replace('\n', " ")
                            }
                        })
                        .unwrap_or_default();
                    let last_message_time = dialog
                        .last_message
                        .as_ref()
                        .map(|m| format_unix_hhmm(m.date().as_second()))
                        .unwrap_or_default();

                    let (
                        unread_count,
                        read_inbox_max_id,
                        read_outbox_max_id,
                        is_muted,
                        is_archived,
                    ) = match &dialog.raw {
                        tl::enums::Dialog::Dialog(d) => {
                            let muted = match &d.notify_settings {
                                tl::enums::PeerNotifySettings::Settings(ns) => {
                                    is_muted_until(ns.mute_until)
                                }
                            };
                            (
                                d.unread_count,
                                d.read_inbox_max_id,
                                d.read_outbox_max_id,
                                muted,
                                d.folder_id == Some(1),
                            )
                        }
                        _ => (0, 0, 0, false, false),
                    };

                    let mut avatar_path = None;
                    if !is_saved_messages {
                        if let Some((photo_id, dc_id)) = peer_photo_info(peer) {
                            let path = avatar_cache_dir.join(format!("{peer_id}_{photo_id}.jpg"));
                            if !path.exists() && avatars_to_fetch.len() < MAX_INITIAL_AVATAR_FETCH {
                                avatars_to_fetch.push((
                                    peer_id,
                                    peer_ref.into(),
                                    photo_id,
                                    dc_id,
                                    path.clone(),
                                ));
                            }
                            avatar_path = Some(path);
                        }
                    }

                    let initial_readers = if is_user && !is_saved_messages && read_outbox_max_id > 0
                    {
                        vec![ReaderInfo {
                            user_id: peer_id,
                            name: title.clone(),
                            avatar_path: avatar_path.clone(),
                        }]
                    } else {
                        Vec::new()
                    };
                    read_outbox_map
                        .lock()
                        .await
                        .insert(peer_id, (read_outbox_max_id, initial_readers));

                    peers
                        .lock()
                        .await
                        .insert(peer_id, (peer_ref, is_group, can_send));
                    list.push(DialogInfo {
                        peer_id,
                        title,
                        last_message,
                        last_message_time,
                        unread_count,
                        read_inbox_max_id,
                        read_outbox_max_id,
                        is_saved_messages,
                        is_user,
                        is_contact,
                        is_bot,
                        is_group,
                        is_channel,
                        can_send,
                        is_muted,
                        is_archived,
                        avatar_path,
                    });

                    if list.len() >= MAX_DIALOGS {
                        break;
                    }
                }

                let _ = ev_tx.send(TgEvent::DialogsLoaded(list)).await;
                spawn_avatar_downloads(
                    client.clone(),
                    ev_tx.clone(),
                    Arc::clone(&in_flight_avatars),
                    avatars_to_fetch,
                );
            }

            TgCommand::LoadProfile {
                peer_id,
                in_sidebar,
            } => {
                let target_peer = match peer_id {
                    None => my_peer.clone(),
                    Some(id) => known_peers.lock().await.get(&id).cloned(),
                };

                let Some(peer) = target_peer else {
                    if !in_sidebar {
                        let _ = ev_tx
                            .send(TgEvent::Error("Не удалось загрузить профиль".into()))
                            .await;
                    }
                    continue;
                };

                let id = peer.id().bare_id().unwrap_or(0);
                let slot = &mut profile_requests[usize::from(in_sidebar)];
                if slot.upgrade().as_deref() == Some(&id) {
                    continue;
                }
                let token = Arc::new(id);
                *slot = Arc::downgrade(&token);
                let request = slot.clone();
                let _ = ev_tx
                    .send(TgEvent::ProfileLoading {
                        request: token,
                        name: peer.name().unwrap_or("Без имени").to_string(),
                        in_sidebar,
                    })
                    .await;

                let is_self = peer_id.is_none() || peer.id().bare_id() == my_id;
                let dl_client = client.clone();
                let dl_tx = ev_tx.clone();
                let cache_dir = avatar_cache_dir.clone();
                let in_flight = Arc::clone(&in_flight_avatars);

                tokio::spawn(async move {
                    let (profile, avatars_to_fetch) =
                        build_profile_info(&dl_client, &peer, is_self, true, &cache_dir).await;

                    let _ = dl_tx
                        .send(TgEvent::ProfileLoaded {
                            request,
                            profile,
                            in_sidebar,
                        })
                        .await;
                    spawn_avatar_downloads(dl_client, dl_tx, in_flight, avatars_to_fetch);
                });
            }

            TgCommand::ToggleMute { peer_id, mute } => {
                let mut peer_ref_opt = peers.lock().await.get(&peer_id).map(|(r, _, _)| *r);
                if peer_ref_opt.is_none() {
                    if let Some(p) = known_peers.lock().await.get(&peer_id).cloned() {
                        peer_ref_opt = p.to_ref().await.ok().flatten();
                    }
                }

                let Some(peer_ref) = peer_ref_opt else {
                    let _ = ev_tx
                        .send(TgEvent::Error("Не удалось изменить настройки звука".into()))
                        .await;
                    continue;
                };

                let dl_client = client.clone();
                let dl_tx = ev_tx.clone();
                tokio::spawn(async move {
                    let req = tl::functions::account::UpdateNotifySettings {
                        peer: tl::enums::InputNotifyPeer::Peer(tl::types::InputNotifyPeer {
                            peer: peer_ref.into(),
                        }),
                        settings: tl::enums::InputPeerNotifySettings::Settings(
                            tl::types::InputPeerNotifySettings {
                                show_previews: None,
                                silent: None,
                                mute_until: Some(if mute { i32::MAX } else { 0 }),
                                sound: None,
                                stories_muted: None,
                                stories_hide_sender: None,
                                stories_sound: None,
                            },
                        ),
                    };

                    match timeout(Duration::from_secs(10), dl_client.invoke(&req)).await {
                        Ok(Ok(_)) => {
                            let _ = dl_tx
                                .send(TgEvent::MuteUpdated {
                                    peer_id,
                                    is_muted: mute,
                                })
                                .await;
                            let msg = if mute {
                                "Уведомления отключены"
                            } else {
                                "Уведомления включены"
                            };
                            let _ = dl_tx.send(TgEvent::Info(msg.into())).await;
                        }
                        Ok(Err(e)) => {
                            let _ = dl_tx
                                .send(TgEvent::Error(format!("Ошибка смены уведомлений: {e}")))
                                .await;
                        }
                        Err(_) => {
                            let _ = dl_tx
                                .send(TgEvent::Error("Таймаут изменения уведомлений".into()))
                                .await;
                        }
                    }
                });
            }

            TgCommand::LoadCommonChats { peer_id } => {
                let Some(peer) = known_peers.lock().await.get(&peer_id).cloned() else {
                    let _ = ev_tx
                        .send(TgEvent::CommonChatsLoaded {
                            peer_id,
                            chats: Vec::new(),
                        })
                        .await;
                    continue;
                };

                let dl_client = client.clone();
                let dl_tx = ev_tx.clone();
                let cache_dir = avatar_cache_dir.clone();
                let peers_arc = Arc::clone(&peers);
                let in_flight = Arc::clone(&in_flight_avatars);

                tokio::spawn(async move {
                    let (chats, extra_peers, avatars_to_fetch) =
                        fetch_common_chats(&dl_client, &peer, &cache_dir).await;

                    {
                        let mut guard = peers_arc.lock().await;
                        for (cid, cref) in extra_peers {
                            guard.entry(cid).or_insert((cref, true, true));
                        }
                    }

                    let _ = dl_tx
                        .send(TgEvent::CommonChatsLoaded { peer_id, chats })
                        .await;
                    spawn_avatar_downloads(dl_client, dl_tx, in_flight, avatars_to_fetch);
                });
            }

            TgCommand::MarkAsRead { peer_id } => {
                let peer_entry = peers.lock().await.get(&peer_id).copied();
                if let Some((peer_ref, _, _)) = peer_entry {
                    let dl_client = client.clone();
                    tokio::spawn(async move {
                        let _ = dl_client.mark_as_read(peer_ref).await;
                    });
                }
            }

            TgCommand::SearchChatMessages { peer_id, query } => {
                if let Some(task) = search_task.take() {
                    task.abort();
                }

                let Some((peer_ref, _, _)) = peers.lock().await.get(&peer_id).copied() else {
                    continue;
                };

                let dl_client = client.clone();
                let dl_tx = ev_tx.clone();
                search_task = Some(tokio::spawn(async move {
                    match timeout(
                        Duration::from_secs(12),
                        search_chat_messages(&dl_client, peer_ref, &query),
                    )
                    .await
                    {
                        Ok(messages) => {
                            let _ = dl_tx
                                .send(TgEvent::SearchResults {
                                    peer_id,
                                    query,
                                    messages,
                                })
                                .await;
                        }
                        Err(_) => {
                            let _ = dl_tx
                                .send(TgEvent::Error("Таймаут поиска сообщений".into()))
                                .await;
                        }
                    }
                }));
            }

            TgCommand::LoadReaders {
                peer_id,
                msg_id,
                show,
            } => {
                let peer = peers.lock().await.get(&peer_id).copied();
                let client = client.clone();
                let tx = ev_tx.clone();
                let known = known_peers.clone();
                let dir = avatar_cache_dir.clone();
                tokio::spawn(async move {
                    let readers = async {
                        let (peer, true, _) = peer? else { return None };
                        let req = tl::functions::messages::GetMessageReadParticipants {
                            peer: peer.into(),
                            msg_id,
                        };
                        let dates = timeout(Duration::from_secs(8), client.invoke(&req))
                            .await
                            .ok()?
                            .ok()?;
                        let peers = known.lock().await;
                        let mut list = Vec::new();
                        for tl::enums::ReadParticipantDate::Date(date) in dates {
                            let id = date.user_id;
                            if Some(id) == my_id {
                                continue;
                            }
                            let info = resolve_readers_for_peer(id, &peers, &dir)
                                .into_iter()
                                .next()
                                .unwrap_or_else(|| ReaderInfo {
                                    user_id: id,
                                    name: format!("Пользователь {id}"),
                                    avatar_path: None,
                                });
                            list.push(info);
                        }
                        Some(list)
                    }
                    .await;
                    let _ = tx
                        .send(TgEvent::MessageReaders {
                            peer_id,
                            msg_id,
                            show,
                            readers,
                        })
                        .await;
                });
            }
            TgCommand::LoadMessages {
                target,
                peer_id,
                force,
                unread_count,
                read_inbox_max_id,
                start_from_unread,
            } => {
                let mut peer_entry = peers.lock().await.get(&peer_id).copied();
                if peer_entry.is_none() {
                    if let Some(p) = known_peers.lock().await.get(&peer_id).cloned() {
                        if let Ok(Some(pref)) = p.to_ref().await {
                            let is_grp = matches!(p, Peer::Group(_) | Peer::Community(_));
                            let can_send = can_send_to_peer(&p);
                            peers.lock().await.insert(peer_id, (pref, is_grp, can_send));
                            peer_entry = Some((pref, is_grp, can_send));
                        }
                    }
                }

                let Some((peer_ref, is_group, can_send)) = peer_entry else {
                    let _ = ev_tx.send(TgEvent::Error("Чат не найден".into())).await;
                    continue;
                };

                if let Some(task) = active_load_task.take() {
                    task.abort();
                }
                if let Some(task) = older_load_task.take() {
                    task.abort();
                }

                let unread_after_id =
                    if start_from_unread && unread_count > 0 && read_inbox_max_id > 0 {
                        Some(read_inbox_max_id)
                    } else {
                        None
                    };

                if let Some((fetched_at, cached_is_group, cached_can_send, has_more, cached_msgs)) =
                    messages_cache.lock().await.get(&peer_id).cloned()
                {
                    let cache_covers_unread = unread_after_id
                        .map(|id| cached_msgs.first().map(|m| m.id <= id).unwrap_or(false))
                        .unwrap_or(true);

                    if target.is_none() && cache_covers_unread {
                        let _ = ev_tx
                            .send(TgEvent::MessagesLoaded {
                                target,
                                peer_id,
                                is_group: cached_is_group,
                                can_send: cached_can_send,
                                messages: cached_msgs,
                                has_more,
                                unread_after_id,
                            })
                            .await;

                        if !force && fetched_at.elapsed() < CACHE_TTL {
                            continue;
                        }
                    }
                }

                let limit = if unread_after_id.is_some() {
                    ((unread_count.max(0) as usize) + 10).clamp(PAGE_SIZE, 100)
                } else {
                    PAGE_SIZE
                };

                let (read_outbox_max_id, outbox_readers) = read_outbox_map
                    .lock()
                    .await
                    .get(&peer_id)
                    .cloned()
                    .unwrap_or((0, Vec::new()));

                let dl_client = client.clone();
                let dl_tx = ev_tx.clone();
                let cache = Arc::clone(&messages_cache);
                let in_flight = Arc::clone(&in_flight_avatars);
                let known = Arc::clone(&known_peers);

                let cache_dir = avatar_cache_dir.clone();

                active_load_task = Some(tokio::spawn(async move {
                    match timeout(
                        Duration::from_secs(15),
                        fetch_messages_batch(
                            &dl_client,
                            peer_ref,
                            target.map(|id| id.saturating_add(1)),
                            limit,
                            read_outbox_max_id,
                            &cache_dir,
                            &known,
                        ),
                    )
                    .await
                    {
                        Ok((mut messages, sender_avatars_to_fetch, has_more)) => {
                            if !outbox_readers.is_empty() {
                                for m in &mut messages {
                                    if m.status == MessageStatus::Read && m.readers.is_empty() {
                                        m.readers = outbox_readers.clone();
                                    }
                                }
                            }

                            if let Some(id) = target {
                                if !messages.iter().any(|m| m.id == id) {
                                    let _ = dl_tx
                                        .send(TgEvent::Error(
                                            "Исходное сообщение удалено или недоступно".into(),
                                        ))
                                        .await;
                                    return;
                                }
                            } else {
                                cache.lock().await.insert(
                                    peer_id,
                                    (
                                        Instant::now(),
                                        is_group,
                                        can_send,
                                        has_more,
                                        messages.clone(),
                                    ),
                                );
                            }
                            let _ = dl_tx
                                .send(TgEvent::MessagesLoaded {
                                    target,
                                    peer_id,
                                    is_group,
                                    can_send,
                                    messages,
                                    has_more,
                                    unread_after_id,
                                })
                                .await;

                            spawn_avatar_downloads(
                                dl_client,
                                dl_tx,
                                in_flight,
                                sender_avatars_to_fetch,
                            );
                        }
                        Err(_) => {
                            let _ = dl_tx
                                .send(TgEvent::Error("Таймаут загрузки сообщений".into()))
                                .await;
                        }
                    }
                }));
            }

            TgCommand::LoadOlderMessages { peer_id, offset_id } => {
                let Some((peer_ref, is_group, _)) = peers.lock().await.get(&peer_id).copied()
                else {
                    continue;
                };

                if let Some(task) = older_load_task.take() {
                    task.abort();
                }

                let (read_outbox_max_id, outbox_readers) = read_outbox_map
                    .lock()
                    .await
                    .get(&peer_id)
                    .cloned()
                    .unwrap_or((0, Vec::new()));

                let dl_client = client.clone();
                let dl_tx = ev_tx.clone();
                let cache = Arc::clone(&messages_cache);
                let in_flight = Arc::clone(&in_flight_avatars);
                let known = Arc::clone(&known_peers);
                let cache_dir = avatar_cache_dir.clone();

                older_load_task = Some(tokio::spawn(async move {
                    match timeout(
                        Duration::from_secs(15),
                        fetch_messages_batch(
                            &dl_client,
                            peer_ref,
                            Some(offset_id),
                            PAGE_SIZE,
                            read_outbox_max_id,
                            &cache_dir,
                            &known,
                        ),
                    )
                    .await
                    {
                        Ok((mut messages, sender_avatars_to_fetch, has_more)) => {
                            if !outbox_readers.is_empty() {
                                for m in &mut messages {
                                    if m.status == MessageStatus::Read && m.readers.is_empty() {
                                        m.readers = outbox_readers.clone();
                                    }
                                }
                            }

                            if !messages.is_empty() {
                                if let Some((_, _, _, cached_has_more, cached_msgs)) =
                                    cache.lock().await.get_mut(&peer_id)
                                    && cached_msgs.first().is_some_and(|m| m.id == offset_id)
                                {
                                    let min_id =
                                        cached_msgs.first().map(|m| m.id).unwrap_or(i32::MAX);
                                    let mut older: Vec<MessageInfo> = messages
                                        .iter()
                                        .filter(|m| m.id < min_id)
                                        .cloned()
                                        .collect();
                                    older.append(cached_msgs);
                                    *cached_msgs = older;
                                    *cached_has_more = has_more;
                                }
                            }

                            let _ = dl_tx
                                .send(TgEvent::OlderMessagesLoaded {
                                    peer_id,
                                    is_group,
                                    messages,
                                    has_more,
                                })
                                .await;

                            spawn_avatar_downloads(
                                dl_client,
                                dl_tx,
                                in_flight,
                                sender_avatars_to_fetch,
                            );
                        }
                        Err(_) => {
                            let _ = dl_tx
                                .send(TgEvent::Error("Таймаут подгрузки истории".into()))
                                .await;
                        }
                    }
                }));
            }

            TgCommand::SendMessage {
                peer_id,
                local_id,
                text,
                reply_to_id,
            } => {
                let Some((peer_ref, _, can_send)) = peers.lock().await.get(&peer_id).copied()
                else {
                    let _ = ev_tx
                        .send(TgEvent::MessageSendFailed {
                            peer_id,
                            local_id,
                            error: "Чат недоступен".into(),
                        })
                        .await;
                    continue;
                };
                if !can_send {
                    let _ = ev_tx
                        .send(TgEvent::MessageSendFailed {
                            peer_id,
                            local_id,
                            error: "В этот чат нельзя отправлять сообщения".into(),
                        })
                        .await;
                    continue;
                }

                let reply_preview =
                    cached_reply_preview(&messages_cache, peer_id, reply_to_id).await;

                let dl_client = client.clone();
                let dl_tx = ev_tx.clone();
                let cache = Arc::clone(&messages_cache);

                tokio::spawn(async move {
                    let input_msg = InputMessage::new().text(text.clone()).reply_to(reply_to_id);
                    match timeout(
                        Duration::from_secs(15),
                        dl_client.send_message(peer_ref, input_msg),
                    )
                    .await
                    {
                        Ok(Ok(sent)) => {
                            let ts_secs = sent.date().as_second();
                            let message = MessageInfo {
                                audio: None,
                                attachment: None,
                                expires_at: expires_at(&sent),
                                id: sent.id(),
                                sender_id: None,
                                sender: "Вы".to_string(),
                                text,
                                timestamp: format_unix_hhmm(ts_secs),
                                timestamp_secs: ts_secs,
                                outgoing: true,
                                status: MessageStatus::Sent,
                                readers: Vec::new(),
                                reply_to_id,
                                reply_preview,
                                sender_avatar_path: None,
                                source: None,
                                album_id: None,
                                forwarded: None,
                            };
                            if let Some((_, _, _, _, cached_msgs)) =
                                cache.lock().await.get_mut(&peer_id)
                            {
                                if !cached_msgs.iter().any(|m| m.id == message.id) {
                                    cached_msgs.push(message.clone());
                                }
                            }
                            let _ = dl_tx
                                .send(TgEvent::MessageSent {
                                    peer_id,
                                    local_id,
                                    message,
                                })
                                .await;
                        }
                        Ok(Err(e)) => {
                            let _ = dl_tx
                                .send(TgEvent::MessageSendFailed {
                                    peer_id,
                                    local_id,
                                    error: format!("Ошибка отправки: {e}"),
                                })
                                .await;
                        }
                        Err(_) => {
                            let _ = dl_tx
                                .send(TgEvent::MessageSendFailed {
                                    peer_id,
                                    local_id,
                                    error: "Таймаут отправки сообщения".into(),
                                })
                                .await;
                        }
                    }
                });
            }

            TgCommand::DeleteMessages { peer_id, msg_ids } => {
                let Some((peer_ref, _, _)) = peers.lock().await.get(&peer_id).copied() else {
                    continue;
                };
                let dl_client = client.clone();
                let dl_tx = ev_tx.clone();
                let cache = Arc::clone(&messages_cache);

                tokio::spawn(async move {
                    match delete_messages(&dl_client, peer_ref, &msg_ids).await {
                        Ok(()) => {
                            if let Some((_, _, _, _, cached_msgs)) =
                                cache.lock().await.get_mut(&peer_id)
                            {
                                revise(cached_msgs, &msg_ids, None);
                            }
                            let _ = dl_tx
                                .send(TgEvent::MessagesDeleted { peer_id, msg_ids })
                                .await;
                        }
                        Err(e) => {
                            let _ = dl_tx.send(TgEvent::Error(e)).await;
                        }
                    }
                });
            }

            TgCommand::ForwardMessages {
                from_peer_id,
                to_peer_id,
                msg_ids,
            } => {
                let from_ref = peers.lock().await.get(&from_peer_id).map(|(r, _, _)| *r);
                let to_ref = peers.lock().await.get(&to_peer_id).map(|(r, _, _)| *r);
                let (Some(from_peer), Some(to_peer)) = (from_ref, to_ref) else {
                    let _ = ev_tx
                        .send(TgEvent::Error("Не удалось найти чат для пересылки".into()))
                        .await;
                    continue;
                };

                let dl_client = client.clone();
                let dl_tx = ev_tx.clone();
                tokio::spawn(async move {
                    match forward_messages(&dl_client, from_peer, to_peer, &msg_ids).await {
                        Ok(()) => {
                            let _ = dl_tx
                                .send(TgEvent::Info("Сообщения пересланы".into()))
                                .await;
                        }
                        Err(e) => {
                            let _ = dl_tx.send(TgEvent::Error(e)).await;
                        }
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod forward_tests {
    use super::*;

    #[test]
    fn only_jump_with_matching_chat_and_message_ids() {
        let mut header = tl::types::MessageFwdHeader {
            imported: false,
            saved_out: false,
            date: 0,
            from_name: None,
            from_id: Some(tl::enums::Peer::User(tl::types::PeerUser { user_id: 5 })),
            channel_post: None,
            post_author: None,
            saved_from_peer: None,
            saved_from_msg_id: None,
            saved_from_id: None,
            saved_from_name: None,
            saved_date: None,
            psa_type: None,
        };
        assert_eq!(source_from_header(&header), None);
        header.saved_from_peer = Some(tl::enums::Peer::Chat(tl::types::PeerChat { chat_id: 8 }));
        header.saved_from_msg_id = Some(17);
        assert_eq!(source_from_header(&header), Some((8, 17)));
        header.saved_from_msg_id = None;
        header.channel_post = Some(51);
        assert_eq!(source_from_header(&header), None);
        header.from_id = Some(tl::enums::Peer::Channel(tl::types::PeerChannel {
            channel_id: 11,
        }));
        assert_eq!(source_from_header(&header), Some((11, 51)));
    }
}
