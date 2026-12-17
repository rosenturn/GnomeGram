use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use grammers_client::peer::Peer;
use grammers_client::sender::{ConnectionParams, SenderPool};
use grammers_client::{Client, tl};
use grammers_session::storages::SqliteSession;
use grammers_session::types::PeerRef;
use grammers_session::updates::UpdatesLike;
use tokio::sync::Mutex;
use tokio::sync::mpsc::Receiver;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use super::{
    ChatFolderInfo, CommonChatInfo, GroupMemberInfo, MessageInfo, MessageStatus, ProfileInfo,
    ProfileKind, TgEvent, format_unix_hhmm, now_hhmm,
};

const AVATAR_FETCH_DELAY: Duration = Duration::from_millis(60);

pub type AvatarFetchItem = (i64, tl::enums::InputPeer, i64, i32, PathBuf);

pub fn normalize_proxy(raw: Option<String>) -> Option<String> {
    let s = raw?.trim().to_string();
    if s.is_empty() {
        return None;
    }
    if s.contains("://") {
        Some(s)
    } else {
        Some(format!("socks5://{s}"))
    }
}

pub fn is_muted_until(mute_until: Option<i32>) -> bool {
    let Some(ts) = mute_until else {
        return false;
    };
    if ts <= 0 {
        return false;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    (ts as i64) > now
}

pub fn peer_photo_info(peer: &Peer) -> Option<(i64, i32)> {
    match peer {
        Peer::User(u) => u.photo().map(|p| (p.photo_id, p.dc_id)),
        Peer::Group(g) => g.photo().map(|p| (p.photo_id, p.dc_id)),
        Peer::Channel(c) => c.photo().map(|p| (p.photo_id, p.dc_id)),
        Peer::Community(c) => c.photo().map(|p| (p.photo_id, p.dc_id)),
    }
}

pub fn can_send_to_peer(peer: &Peer) -> bool {
    match peer {
        Peer::Channel(c) => {
            if c.raw.broadcast {
                c.raw.creator
                    || matches!(
                        &c.raw.admin_rights,
                        Some(tl::enums::ChatAdminRights::Rights(r)) if r.post_messages
                    )
            } else {
                true
            }
        }
        _ => true,
    }
}

pub fn build_client(
    session: &Arc<SqliteSession>,
    api_id: i32,
    proxy_url: Option<String>,
) -> (Client, JoinHandle<()>, Option<Receiver<UpdatesLike>>) {
    let params = ConnectionParams {
        proxy_url,
        ..Default::default()
    };
    let SenderPool {
        runner,
        handle,
        updates,
    } = SenderPool::with_configuration(Arc::clone(session), api_id, params);
    let client = Client::new(handle);
    let runner_task = tokio::spawn(runner.run());
    (client, runner_task, Some(updates))
}

pub fn spawn_avatar_downloads(
    client: Client,
    ev_tx: async_channel::Sender<TgEvent>,
    in_flight: Arc<Mutex<HashSet<i64>>>,
    items: Vec<AvatarFetchItem>,
) {
    if items.is_empty() {
        return;
    }
    tokio::spawn(async move {
        for (peer_id, peer_ref, photo_id, dc_id, path) in items {
            if path.exists() {
                let _ = ev_tx.send(TgEvent::AvatarLoaded { peer_id, path }).await;
                continue;
            }
            {
                let mut guard = in_flight.lock().await;
                if !guard.insert(peer_id) {
                    continue;
                }
            }

            let req = tl::functions::upload::GetFile {
                precise: false,
                cdn_supported: false,
                location: tl::enums::InputFileLocation::InputPeerPhotoFileLocation(
                    tl::types::InputPeerPhotoFileLocation {
                        big: false,
                        peer: peer_ref,
                        photo_id,
                    },
                ),
                offset: 0,
                limit: 512 * 1024,
            };

            if let Ok(Ok(tl::enums::upload::File::File(file))) =
                timeout(Duration::from_secs(10), client.invoke_in_dc(dc_id, &req)).await
            {
                if crate::privacy::cache_write(&path, &file.bytes).is_ok() {
                    let _ = ev_tx.send(TgEvent::AvatarLoaded { peer_id, path }).await;
                }
            }

            in_flight.lock().await.remove(&peer_id);
            sleep(AVATAR_FETCH_DELAY).await;
        }
    });
}

fn input_peer_bare_id(p: &tl::enums::InputPeer) -> Option<i64> {
    match p {
        tl::enums::InputPeer::User(u) => Some(u.user_id),
        tl::enums::InputPeer::Chat(c) => Some(c.chat_id),
        tl::enums::InputPeer::Channel(c) => Some(c.channel_id),
        tl::enums::InputPeer::UserFromMessage(u) => Some(u.user_id),
        tl::enums::InputPeer::ChannelFromMessage(c) => Some(c.channel_id),
        _ => None,
    }
}

fn folder_icon_for(groups: bool, contacts: bool, bots: bool, broadcasts: bool) -> String {
    if groups && !contacts && !bots && !broadcasts {
        "system-users-symbolic".to_string()
    } else if contacts && !groups && !bots && !broadcasts {
        "avatar-default-symbolic".to_string()
    } else if bots && !groups && !contacts && !broadcasts {
        "applications-system-symbolic".to_string()
    } else if broadcasts && !groups && !contacts && !bots {
        "audio-speakers-symbolic".to_string()
    } else {
        "folder-symbolic".to_string()
    }
}

pub async fn fetch_dialog_filters(client: &Client) -> Option<Vec<ChatFolderInfo>> {
    let mut folders = vec![ChatFolderInfo {
        id: 0,
        title: "Все чаты".to_string(),
        icon_name: "mail-unread-symbolic".to_string(),
        is_all: true,
        contacts: true,
        non_contacts: true,
        groups: true,
        broadcasts: true,
        bots: true,
        exclude_muted: false,
        exclude_read: false,
        exclude_archived: true,
        include_peer_ids: Vec::new(),
        exclude_peer_ids: Vec::new(),
    }];

    let req = tl::functions::messages::GetDialogFilters {};
    let raw_filters = match timeout(Duration::from_secs(10), client.invoke(&req)).await {
        Ok(Ok(tl::enums::messages::DialogFilters::Filters(df))) => df.filters,
        _ => return None,
    };

    for filter in raw_filters {
        match filter {
            tl::enums::DialogFilter::Filter(f) => {
                let tl::enums::TextWithEntities::Entities(title_obj) = f.title;
                let mut include_peer_ids = Vec::new();
                for p in f.pinned_peers.iter().chain(f.include_peers.iter()) {
                    if let Some(id) = input_peer_bare_id(p) {
                        include_peer_ids.push(id);
                    }
                }
                let mut exclude_peer_ids = Vec::new();
                for p in &f.exclude_peers {
                    if let Some(id) = input_peer_bare_id(p) {
                        exclude_peer_ids.push(id);
                    }
                }

                let icon_name = folder_icon_for(f.groups, f.contacts, f.bots, f.broadcasts);
                folders.push(ChatFolderInfo {
                    id: f.id,
                    title: title_obj.text,
                    icon_name,
                    is_all: false,
                    contacts: f.contacts,
                    non_contacts: f.non_contacts,
                    groups: f.groups,
                    broadcasts: f.broadcasts,
                    bots: f.bots,
                    exclude_muted: f.exclude_muted,
                    exclude_read: f.exclude_read,
                    exclude_archived: f.exclude_archived,
                    include_peer_ids,
                    exclude_peer_ids,
                });
            }
            tl::enums::DialogFilter::Chatlist(f) => {
                let tl::enums::TextWithEntities::Entities(title_obj) = f.title;
                let mut include_peer_ids = Vec::new();
                for p in f.pinned_peers.iter().chain(f.include_peers.iter()) {
                    if let Some(id) = input_peer_bare_id(p) {
                        include_peer_ids.push(id);
                    }
                }
                folders.push(ChatFolderInfo {
                    id: f.id,
                    title: title_obj.text,
                    icon_name: "folder-symbolic".to_string(),
                    is_all: false,
                    contacts: false,
                    non_contacts: false,
                    groups: false,
                    broadcasts: false,
                    bots: false,
                    exclude_muted: false,
                    exclude_read: false,
                    exclude_archived: false,
                    include_peer_ids,
                    exclude_peer_ids: Vec::new(),
                });
            }
            tl::enums::DialogFilter::Default => {}
        }
    }

    for folder in &mut folders {
        folder.include_peer_ids.sort_unstable();
        folder.exclude_peer_ids.sort_unstable();
    }
    Some(folders)
}

// Keep the expected path in the message before the download completes.
// This also lets a later render (or an offline restart) find the same file.
pub(super) fn sender_photo_path(
    sender: &Peer,
    cache_dir: &std::path::Path,
) -> Option<(i64, i32, PathBuf)> {
    let sid = sender.id().bare_id()?;
    let (photo_id, dc_id) = peer_photo_info(sender)?;
    Some((
        photo_id,
        dc_id,
        cache_dir.join(format!("{sid}_{photo_id}.jpg")),
    ))
}

// Telegram sometimes supplies a group sender only in the context of a message.
pub(super) async fn avatar_peer(
    peer: &Peer,
    message: &grammers_client::message::Message,
) -> Option<tl::enums::InputPeer> {
    if let Ok(Some(reference)) = peer.to_ref().await {
        return Some(reference.into());
    }
    if !matches!(peer, Peer::User(_)) || message.sender_id()? != peer.id() {
        return None;
    }
    let chat = message.peer_ref().await.ok()??;
    Some(tl::enums::InputPeer::UserFromMessage(Box::new(
        tl::types::InputPeerUserFromMessage {
            peer: chat.into(),
            msg_id: message.id(),
            user_id: peer.id().bare_id()?,
        },
    )))
}

pub(super) async fn forward_author(
    msg: &grammers_client::message::Message,
    cache: &PathBuf,
    known: &Arc<Mutex<HashMap<i64, Peer>>>,
    downloads: &mut Vec<AvatarFetchItem>,
) -> Option<super::ForwardAuthor> {
    let tl::enums::MessageFwdHeader::Header(header) = msg.forward_header()?;
    // grammers exposes its message peer map only through role-specific getters.
    // Resolve the original author on a copy, preserving the actual sender.
    let mut lookup = msg.clone();
    let tl::enums::Message::Message(raw) = &mut lookup.raw else {
        return None;
    };
    if let Some(origin) = header
        .saved_from_peer
        .as_ref()
        .filter(|p| Some(*p) != header.from_id.as_ref())
    {
        raw.from_id = Some(origin.clone());
        if let Some(source) = lookup.sender() {
            known
                .lock()
                .await
                .entry(super::tl_peer_bare_id(origin))
                .or_insert_with(|| source.clone());
        }
    }
    let tl::enums::Message::Message(raw) = &mut lookup.raw else {
        return None;
    };
    raw.from_id = header.from_id;
    let has_author = raw.from_id.is_some();
    let peer = if has_author { lookup.sender() } else { None };
    let id = peer.and_then(|p| p.id().bare_id());
    let name = peer
        .and_then(Peer::name)
        .map(str::to_owned)
        .or(header.from_name)
        .or(header.post_author)
        .unwrap_or_else(|| "Скрытый автор".into());
    let mut avatar = None;
    if let (Some(peer), Some(id)) = (peer, id) {
        known.lock().await.insert(id, peer.clone());
        if let Some((photo, dc, path)) = sender_photo_path(peer, cache) {
            if !path.exists()
                && !downloads.iter().any(|item| item.0 == id)
                && let Some(reference) = avatar_peer(peer, &lookup).await
            {
                downloads.push((id, reference, photo, dc, path.clone()));
            }
            avatar = Some(path);
        }
    }
    Some(super::ForwardAuthor { id, name, avatar })
}

pub async fn fetch_messages_batch(
    client: &Client,
    peer_ref: PeerRef,
    offset_id: Option<i32>,
    limit: usize,
    read_outbox_max_id: i32,
    cache_dir: &PathBuf,
    known_peers: &Arc<Mutex<HashMap<i64, Peer>>>,
) -> (Vec<MessageInfo>, Vec<AvatarFetchItem>, bool) {
    let mut iter = client.iter_messages(peer_ref).limit(limit);
    if let Some(oid) = offset_id {
        iter = iter.offset_id(oid);
    }

    let mut messages = Vec::new();
    let mut sender_avatars_to_fetch = Vec::new();
    let mut queued_senders = HashSet::new();

    while let Ok(Some(msg)) = iter.next().await {
        let msg_id = msg.id();
        if let Some(oid) = offset_id {
            if msg_id >= oid {
                continue;
            }
        }

        let (text, attachment) = crate::tg::media::body(&msg);

        let timestamp_secs = msg.date().as_second();
        let timestamp = format_unix_hhmm(timestamp_secs);

        let outgoing = msg.outgoing();
        let status = if outgoing {
            if read_outbox_max_id > 0 && msg_id <= read_outbox_max_id {
                MessageStatus::Read
            } else {
                MessageStatus::Sent
            }
        } else {
            MessageStatus::None
        };

        let sender_id = if outgoing {
            None
        } else {
            msg.sender_id().and_then(|id| id.bare_id())
        };
        let sender_peer = if let Some(sid) = sender_id {
            let mut peers = known_peers.lock().await;
            if let Some(peer) = msg.sender() {
                peers.insert(sid, peer.clone());
            }
            peers.get(&sid).cloned()
        } else {
            None
        };
        let sender = if outgoing {
            "Вы".to_owned()
        } else {
            sender_peer
                .as_ref()
                .and_then(Peer::name)
                .unwrap_or("Собеседник")
                .to_owned()
        };

        let mut sender_avatar_path = None;
        if let (Some(peer), Some(sid)) = (&sender_peer, sender_id)
            && let Some((photo_id, dc_id, path)) = sender_photo_path(peer, cache_dir)
        {
            if !path.exists()
                && queued_senders.insert(sid)
                && let Some(reference) = avatar_peer(peer, &msg).await
            {
                sender_avatars_to_fetch.push((sid, reference, photo_id, dc_id, path.clone()));
            }
            sender_avatar_path = Some(path);
        }

        messages.push(MessageInfo {
            source: crate::tg::forward_source(&msg),
            album_id: msg.grouped_id(),
            forwarded: forward_author(&msg, cache_dir, known_peers, &mut sender_avatars_to_fetch)
                .await,
            attachment,
            audio: crate::tg::media::audio(&msg, attachment),
            expires_at: super::expires_at(&msg),
            id: msg_id,
            sender_id,
            sender,
            text,
            timestamp,
            timestamp_secs,
            outgoing,
            status,
            readers: Vec::new(),
            reply_to_id: msg.reply_to_message_id(),
            reply_preview: None,
            sender_avatar_path,
        });
    }

    let has_more = messages.len() >= limit;
    messages.reverse();

    let previews: HashMap<i32, String> = messages
        .iter()
        .map(|m| {
            (
                m.id,
                crate::message_text::reply_preview(&m.sender, m.preview()),
            )
        })
        .collect();

    for m in &mut messages {
        if let Some(rid) = m.reply_to_id {
            m.reply_preview = previews.get(&rid).cloned();
        }
    }

    (messages, sender_avatars_to_fetch, has_more)
}

pub async fn search_chat_messages(
    client: &Client,
    peer_ref: PeerRef,
    query: &str,
) -> Vec<MessageInfo> {
    let mut iter = client.search_messages(peer_ref).query(query).limit(40);
    let mut results = Vec::new();

    while let Ok(Some(msg)) = iter.next().await {
        let outgoing = msg.outgoing();
        let sender = if outgoing {
            "Вы".to_string()
        } else {
            msg.sender()
                .and_then(|s| s.name().map(str::to_string))
                .unwrap_or_else(|| "Собеседник".to_string())
        };
        let (text, attachment) = crate::tg::media::body(&msg);
        let d = msg.date().as_second();
        let ts = if d > 0 {
            format_unix_hhmm(d)
        } else {
            now_hhmm()
        };
        results.push(MessageInfo {
            attachment,
            audio: crate::tg::media::audio(&msg, attachment),
            expires_at: super::expires_at(&msg),
            id: msg.id(),
            sender_id: None,
            sender,
            text,
            timestamp: ts,
            timestamp_secs: d,
            outgoing,
            status: MessageStatus::None,
            readers: Vec::new(),
            reply_to_id: None,
            reply_preview: None,
            sender_avatar_path: None,
            source: None,
            album_id: None,
            forwarded: None,
        });
    }

    results
}

pub async fn delete_messages(
    client: &Client,
    peer_ref: PeerRef,
    msg_ids: &[i32],
) -> Result<(), String> {
    match timeout(
        Duration::from_secs(10),
        client.delete_messages(peer_ref, msg_ids),
    )
    .await
    {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(format!("Не удалось удалить: {e}")),
        Err(_) => Err("Таймаут удаления сообщений".to_string()),
    }
}

pub async fn forward_messages(
    client: &Client,
    from_peer: PeerRef,
    to_peer: PeerRef,
    msg_ids: &[i32],
) -> Result<(), String> {
    match timeout(
        Duration::from_secs(12),
        client.forward_messages(to_peer, msg_ids, from_peer),
    )
    .await
    {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(format!("Не удалось переслать: {e}")),
        Err(_) => Err("Таймаут пересылки сообщений".to_string()),
    }
}

fn format_user_status(status: Option<&tl::enums::UserStatus>) -> String {
    match status {
        Some(tl::enums::UserStatus::Online(_)) => "в сети".to_string(),
        Some(tl::enums::UserStatus::Offline(info)) if info.was_online > 0 => {
            if let Ok(time) = jiff::Timestamp::from_second(i64::from(info.was_online)) {
                let local = time.to_zoned(jiff::tz::TimeZone::system());
                return local.strftime("был %d.%m.%Y в %H:%M").to_string();
            }
            "был недавно".to_string()
        }
        _ => "был недавно".to_string(),
    }
}

fn user_display_name(u: &tl::types::User) -> String {
    let first = u.first_name.as_deref().unwrap_or("");
    let last = u.last_name.as_deref().unwrap_or("");
    let full = format!("{first} {last}").trim().to_string();
    if !full.is_empty() {
        full
    } else if let Some(uname) = &u.username {
        format!("@{uname}")
    } else {
        format!("Пользователь {}", u.id)
    }
}

fn build_member_from_user(
    u: &tl::types::User,
    role: Option<String>,
    cache_dir: &PathBuf,
    avatars_to_fetch: &mut Vec<AvatarFetchItem>,
) -> GroupMemberInfo {
    let mut avatar_path = None;
    if let Some(tl::enums::UserProfilePhoto::Photo(ph)) = &u.photo {
        let path = cache_dir.join(format!("{}_{}.jpg", u.id, ph.photo_id));
        if path.exists() {
            avatar_path = Some(path);
        } else {
            let input_peer = tl::enums::InputPeer::User(tl::types::InputPeerUser {
                user_id: u.id,
                access_hash: u.access_hash.unwrap_or(0),
            });
            avatars_to_fetch.push((u.id, input_peer, ph.photo_id, ph.dc_id, path));
        }
    }

    GroupMemberInfo {
        user_id: u.id,
        name: user_display_name(u),
        role,
        avatar_path,
    }
}

async fn fetch_group_members(
    client: &Client,
    peer: &Peer,
    cache_dir: &PathBuf,
) -> (
    Option<String>,
    Option<i32>,
    bool,
    Vec<GroupMemberInfo>,
    Vec<AvatarFetchItem>,
) {
    let Ok(Some(peer_ref)) = peer.to_ref().await else {
        return (None, None, false, Vec::new(), Vec::new());
    };

    let input_peer: tl::enums::InputPeer = peer_ref.into();
    let mut members_with_priority: Vec<(u8, GroupMemberInfo)> = Vec::new();
    let mut avatars_to_fetch = Vec::new();
    let mut bio = None;
    let mut total_count = None;
    let mut is_muted = false;

    match input_peer {
        tl::enums::InputPeer::Chat(chat) => {
            let req = tl::functions::messages::GetFullChat {
                chat_id: chat.chat_id,
            };
            if let Ok(Ok(tl::enums::messages::ChatFull::Full(full))) =
                timeout(Duration::from_secs(8), client.invoke(&req)).await
            {
                let users_map: HashMap<i64, tl::types::User> = full
                    .users
                    .into_iter()
                    .filter_map(|u| match u {
                        tl::enums::User::User(raw) => Some((raw.id, raw)),
                        tl::enums::User::Empty(_) => None,
                    })
                    .collect();

                if let tl::enums::ChatFull::Full(cf) = full.full_chat {
                    bio = Some(cf.about).filter(|s| !s.trim().is_empty());
                    let tl::enums::PeerNotifySettings::Settings(ns) = cf.notify_settings;
                    is_muted = is_muted_until(ns.mute_until);

                    if let tl::enums::ChatParticipants::Participants(ps) = cf.participants {
                        total_count = Some(ps.participants.len() as i32);
                        for part in ps.participants {
                            let (uid, prio, role) = match part {
                                tl::enums::ChatParticipant::Creator(p) => {
                                    (p.user_id, 0, Some("владелец".to_string()))
                                }
                                tl::enums::ChatParticipant::Admin(p) => {
                                    (p.user_id, 1, Some("админ".to_string()))
                                }
                                tl::enums::ChatParticipant::Participant(p) => (p.user_id, 2, None),
                            };
                            if let Some(u) = users_map.get(&uid) {
                                let info = build_member_from_user(
                                    u,
                                    role,
                                    cache_dir,
                                    &mut avatars_to_fetch,
                                );
                                members_with_priority.push((prio, info));
                            }
                        }
                    }
                }
            }
        }
        tl::enums::InputPeer::Channel(ch) => {
            let input_channel = tl::enums::InputChannel::Channel(tl::types::InputChannel {
                channel_id: ch.channel_id,
                access_hash: ch.access_hash,
            });

            let full_req = tl::functions::channels::GetFullChannel {
                channel: input_channel.clone(),
            };
            let part_req = tl::functions::channels::GetParticipants {
                channel: input_channel,
                filter: tl::enums::ChannelParticipantsFilter::ChannelParticipantsRecent,
                offset: 0,
                limit: 100,
                hash: 0,
            };
            let (full_result, participants_result) = tokio::join!(
                timeout(Duration::from_secs(6), client.invoke(&full_req)),
                timeout(Duration::from_secs(8), client.invoke(&part_req)),
            );
            if let Ok(Ok(tl::enums::messages::ChatFull::Full(full))) = full_result {
                if let tl::enums::ChatFull::ChannelFull(cf) = full.full_chat {
                    bio = Some(cf.about).filter(|s| !s.trim().is_empty());
                    total_count = cf.participants_count;
                    let tl::enums::PeerNotifySettings::Settings(ns) = cf.notify_settings;
                    is_muted = is_muted_until(ns.mute_until);
                }
            }

            if let Ok(Ok(tl::enums::channels::ChannelParticipants::Participants(p))) =
                participants_result
            {
                if total_count.is_none() {
                    total_count = Some(p.count);
                }
                let users_map: HashMap<i64, tl::types::User> = p
                    .users
                    .into_iter()
                    .filter_map(|u| match u {
                        tl::enums::User::User(raw) => Some((raw.id, raw)),
                        tl::enums::User::Empty(_) => None,
                    })
                    .collect();

                for part in p.participants {
                    let (uid, prio, role) = match part {
                        tl::enums::ChannelParticipant::Creator(cp) => {
                            let label = cp
                                .rank
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| "владелец".to_string());
                            (cp.user_id, 0, Some(label))
                        }
                        tl::enums::ChannelParticipant::Admin(cp) => {
                            let label = cp
                                .rank
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| "админ".to_string());
                            (cp.user_id, 1, Some(label))
                        }
                        tl::enums::ChannelParticipant::Participant(cp) => (cp.user_id, 2, None),
                        tl::enums::ChannelParticipant::ParticipantSelf(cp) => (cp.user_id, 2, None),
                        _ => continue,
                    };

                    if let Some(u) = users_map.get(&uid) {
                        let info =
                            build_member_from_user(u, role, cache_dir, &mut avatars_to_fetch);
                        members_with_priority.push((prio, info));
                    }
                }
            }
        }
        _ => {}
    }

    members_with_priority.sort_by_key(|(prio, _)| *prio);
    let members = members_with_priority.into_iter().map(|(_, m)| m).collect();
    (bio, total_count, is_muted, members, avatars_to_fetch)
}

pub async fn build_profile_info(
    client: &Client,
    peer: &Peer,
    is_self: bool,
    fetch_full: bool,
    cache_dir: &PathBuf,
) -> (ProfileInfo, Vec<AvatarFetchItem>) {
    let peer_id = peer.id().bare_id().unwrap_or(0);
    let name = peer.name().unwrap_or("Без имени").to_string();

    let mut avatar_path = None;
    let mut avatars_to_fetch = Vec::new();
    if let Some((photo_id, dc_id)) = peer_photo_info(peer) {
        let path = cache_dir.join(format!("{peer_id}_{photo_id}.jpg"));
        if path.exists() {
            avatar_path = Some(path);
        } else if let Ok(Some(peer_ref)) = peer.to_ref().await {
            avatars_to_fetch.push((peer_id, peer_ref.into(), photo_id, dc_id, path));
        }
    }

    let kind;
    let mut status;
    let mut birthday = None;
    let mut phone = None;
    let mut username = None;
    let mut extra_usernames = Vec::new();
    let mut bio = None;
    let mut common_chats_count = 0;
    let mut members_count = None;
    let mut members = Vec::new();
    let mut is_muted = false;

    match peer {
        Peer::User(u) => {
            kind = ProfileKind::User;
            let raw_user = match &u.raw {
                tl::enums::User::User(raw) => Some(raw),
                tl::enums::User::Empty(_) => None,
            };

            status = if is_self {
                "в сети".to_string()
            } else {
                format_user_status(raw_user.and_then(|r| r.status.as_ref()))
            };
            phone = u.phone().map(|p| {
                if p.starts_with('+') {
                    p.to_string()
                } else {
                    format!("+{p}")
                }
            });
            username = u.username().map(str::to_string);
            extra_usernames = u
                .usernames()
                .into_iter()
                .filter(|n| Some(*n) != username.as_deref())
                .map(str::to_string)
                .collect();

            if fetch_full {
                let input_user = if is_self {
                    Some(tl::enums::InputUser::UserSelf)
                } else {
                    raw_user.map(|r| {
                        tl::enums::InputUser::User(tl::types::InputUser {
                            user_id: r.id,
                            access_hash: r.access_hash.unwrap_or(0),
                        })
                    })
                };

                if let Some(id) = input_user {
                    let req = tl::functions::users::GetFullUser { id };
                    if let Ok(Ok(tl::enums::users::UserFull::Full(full))) =
                        timeout(Duration::from_secs(6), client.invoke(&req)).await
                    {
                        let tl::enums::UserFull::Full(uf) = full.full_user;
                        if !is_self {
                            for user in &full.users {
                                if let tl::enums::User::User(user) = user
                                    && user.id == uf.id
                                {
                                    status = format_user_status(user.status.as_ref());
                                    break;
                                }
                            }
                        }
                        birthday = uf.birthday.map(|tl::enums::Birthday::Birthday(date)| {
                            let mut text = format!("{:02}.{:02}", date.day, date.month);
                            if let Some(year) = date.year {
                                text.push_str(&format!(".{year}"));
                            }
                            text
                        });
                        bio = uf.about.filter(|s| !s.trim().is_empty());
                        common_chats_count = uf.common_chats_count;
                        let tl::enums::PeerNotifySettings::Settings(ns) = uf.notify_settings;
                        is_muted = is_muted_until(ns.mute_until);
                    }
                }
            }
        }
        Peer::Group(_) | Peer::Community(_) => {
            kind = ProfileKind::Group;
            if fetch_full {
                let (grp_bio, count, muted, grp_members, member_avatars) =
                    fetch_group_members(client, peer, cache_dir).await;
                bio = grp_bio;
                members_count = count;
                is_muted = muted;
                members = grp_members;
                avatars_to_fetch.extend(member_avatars);
            }
            status = match members_count {
                Some(n) => format!("Участников: {n}"),
                None => "Группа".to_string(),
            };
        }
        Peer::Channel(c) => {
            kind = ProfileKind::Channel;
            username = c.username().map(str::to_string);
            if fetch_full {
                let (ch_bio, count, muted, ch_members, member_avatars) =
                    fetch_group_members(client, peer, cache_dir).await;
                bio = ch_bio;
                members_count = count;
                is_muted = muted;
                members = ch_members;
                avatars_to_fetch.extend(member_avatars);
            }
            status = match members_count {
                Some(n) => format!("Подписчиков: {n}"),
                None => "Канал".to_string(),
            };
        }
    }

    let profile = ProfileInfo {
        peer_id,
        kind,
        name,
        status,
        birthday,
        phone,
        username,
        extra_usernames,
        bio,
        common_chats_count,
        members_count,
        members,
        is_muted,
        is_self,
        avatar_path,
    };
    (profile, avatars_to_fetch)
}

pub async fn fetch_common_chats(
    client: &Client,
    peer: &Peer,
    cache_dir: &PathBuf,
) -> (
    Vec<CommonChatInfo>,
    Vec<(i64, PeerRef)>,
    Vec<AvatarFetchItem>,
) {
    let input_user = match peer {
        Peer::User(u) => match &u.raw {
            tl::enums::User::User(raw) => tl::enums::InputUser::User(tl::types::InputUser {
                user_id: raw.id,
                access_hash: raw.access_hash.unwrap_or(0),
            }),
            tl::enums::User::Empty(_) => return (Vec::new(), Vec::new(), Vec::new()),
        },
        _ => return (Vec::new(), Vec::new(), Vec::new()),
    };

    let req = tl::functions::messages::GetCommonChats {
        user_id: input_user,
        max_id: 0,
        limit: 100,
    };

    let raw_chats = match timeout(Duration::from_secs(10), client.invoke(&req)).await {
        Ok(Ok(tl::enums::messages::Chats::Chats(c))) => c.chats,
        Ok(Ok(tl::enums::messages::Chats::Slice(c))) => c.chats,
        _ => return (Vec::new(), Vec::new(), Vec::new()),
    };

    let mut result = Vec::new();
    let mut extra_peers = Vec::new();
    let mut avatars_to_fetch = Vec::new();

    for chat in raw_chats {
        let (peer_id, title, photo, input_peer) = match chat {
            tl::enums::Chat::Chat(c) => (
                c.id,
                c.title,
                c.photo,
                tl::enums::InputPeer::Chat(tl::types::InputPeerChat { chat_id: c.id }),
            ),
            tl::enums::Chat::Channel(c) => (
                c.id,
                c.title,
                c.photo,
                tl::enums::InputPeer::Channel(tl::types::InputPeerChannel {
                    channel_id: c.id,
                    access_hash: c.access_hash.unwrap_or(0),
                }),
            ),
            _ => continue,
        };

        let peer_ref = PeerRef::from(&input_peer);
        extra_peers.push((peer_id, peer_ref));

        let mut avatar_path = None;
        if let tl::enums::ChatPhoto::Photo(p) = photo {
            let path = cache_dir.join(format!("{peer_id}_{}.jpg", p.photo_id));
            if path.exists() {
                avatar_path = Some(path);
            } else {
                avatars_to_fetch.push((peer_id, peer_ref.into(), p.photo_id, p.dc_id, path));
            }
        }

        result.push(CommonChatInfo {
            peer_id,
            title,
            avatar_path,
        });
    }

    (result, extra_peers, avatars_to_fetch)
}
