use crate::model::ChatId;
use crate::model::message_text::name as display_name;
use grammers_session::types::PeerId;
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

use super::{ChatFolderInfo, MessageInfo, MessageStatus, TgEvent, format_unix_hhmm, now_hhmm};

const AVATAR_FETCH_DELAY: Duration = Duration::from_millis(60);

pub type AvatarFetchItem = (ChatId, tl::enums::InputPeer, i64, i32, PathBuf);

pub fn normalize_proxy(raw: Option<String>) -> Option<String> {
    let s = raw?;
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
        Peer::Channel(c) if c.raw.broadcast => {
            c.raw.creator
                || matches!(
                    &c.raw.admin_rights,
                    Some(tl::enums::ChatAdminRights::Rights(r)) if r.post_messages
                )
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
        // Wait once for short FLOOD_WAIT responses. Longer waits must reach the
        // caller before its request timeout. Never replay ambiguous I/O failures.
        retry_policy: Box::new(grammers_client::sender::AutoSleep {
            threshold: Duration::from_secs(3),
            tries: std::num::NonZeroU32::MIN,
            io_errors_as_flood_of: None,
        }),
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
    in_flight: Arc<Mutex<HashSet<ChatId>>>,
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
                && file.bytes.len() <= 512 * 1024
                && crate::services::privacy::cache_write(&path, &file.bytes).is_ok()
            {
                let _ = ev_tx.send(TgEvent::AvatarLoaded { peer_id, path }).await;
            }

            in_flight.lock().await.remove(&peer_id);
            sleep(AVATAR_FETCH_DELAY).await;
        }
    });
}

fn input_chat_id(p: &tl::enums::InputPeer) -> Option<ChatId> {
    match p {
        tl::enums::InputPeer::User(u) => PeerId::user(u.user_id).and_then(ChatId::from_peer),
        tl::enums::InputPeer::Chat(c) => PeerId::chat(c.chat_id).and_then(ChatId::from_peer),
        tl::enums::InputPeer::Channel(c) => {
            PeerId::channel(c.channel_id).and_then(ChatId::from_peer)
        }
        tl::enums::InputPeer::UserFromMessage(u) => {
            PeerId::user(u.user_id).and_then(ChatId::from_peer)
        }
        tl::enums::InputPeer::ChannelFromMessage(c) => {
            PeerId::channel(c.channel_id).and_then(ChatId::from_peer)
        }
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
                    if let Some(id) = input_chat_id(p) {
                        include_peer_ids.push(id);
                    }
                }
                let mut exclude_peer_ids = Vec::new();
                for p in &f.exclude_peers {
                    if let Some(id) = input_chat_id(p) {
                        exclude_peer_ids.push(id);
                    }
                }

                let icon_name = folder_icon_for(f.groups, f.contacts, f.bots, f.broadcasts);
                folders.push(ChatFolderInfo {
                    id: f.id,
                    title: display_name(&title_obj.text),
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
                    if let Some(id) = input_chat_id(p) {
                        include_peer_ids.push(id);
                    }
                }
                folders.push(ChatFolderInfo {
                    id: f.id,
                    title: display_name(&title_obj.text),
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
    let sid = ChatId::from_peer(sender.id())?;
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
    cache: &std::path::Path,
    known: &Arc<Mutex<HashMap<ChatId, Peer>>>,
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
        if let Some(source) = lookup.sender()
            && let Some(id) = super::tl_peer_id(origin).and_then(ChatId::from_peer)
        {
            known
                .lock()
                .await
                .entry(id)
                .or_insert_with(|| source.clone());
        }
    }
    let tl::enums::Message::Message(raw) = &mut lookup.raw else {
        return None;
    };
    raw.from_id = header.from_id;
    let has_author = raw.from_id.is_some();
    let peer = if has_author { lookup.sender() } else { None };
    let id = peer.and_then(|p| ChatId::from_peer(p.id()));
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
    Some(super::ForwardAuthor {
        id,
        name: display_name(&name),
        avatar,
    })
}

pub async fn fetch_messages_batch(
    client: &Client,
    peer_ref: PeerRef,
    offset_id: Option<i32>,
    limit: usize,
    read_outbox_max_id: i32,
    cache_dir: &std::path::Path,
    known_peers: &Arc<Mutex<HashMap<ChatId, Peer>>>,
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
        if let Some(oid) = offset_id
            && msg_id >= oid
        {
            continue;
        }

        let (text, attachment) = crate::services::tg::media::body(&msg);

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
            msg.sender_id().and_then(ChatId::from_peer)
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
                .map(display_name)
                .unwrap_or_else(|| "Собеседник".into())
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
            source: crate::services::tg::forward_source(&msg),
            album_id: msg.grouped_id(),
            forwarded: forward_author(&msg, cache_dir, known_peers, &mut sender_avatars_to_fetch)
                .await,
            attachment,
            audio: crate::services::tg::media::audio(&msg, attachment),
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
                crate::model::message_text::reply_preview(&m.sender, m.preview()),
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
                .and_then(|s| s.name().map(display_name))
                .unwrap_or_else(|| "Собеседник".to_string())
        };
        let (text, attachment) = crate::services::tg::media::body(&msg);
        let d = msg.date().as_second();
        let ts = if d > 0 {
            format_unix_hhmm(d)
        } else {
            now_hhmm()
        };
        results.push(MessageInfo {
            attachment,
            audio: crate::services::tg::media::audio(&msg, attachment),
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
        Ok(Err(e)) => Err(super::errors::rpc(&e, "Не удалось удалить сообщения")),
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
        Ok(Err(e)) => Err(super::errors::rpc(&e, "Не удалось переслать сообщения")),
        Err(_) => Err("Таймаут пересылки сообщений".to_string()),
    }
}
