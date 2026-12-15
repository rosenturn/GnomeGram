use std::collections::{HashMap, HashSet};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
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

pub type AvatarFetchItem = (i64, PeerRef, i64, i32, PathBuf);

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

fn redact_proxy(proxy_url: Option<&str>) -> String {
    let Some(url) = proxy_url else {
        return "прямое подключение".to_string();
    };
    if let Some((scheme, rest)) = url.split_once("://") {
        if let Some((_, host)) = rest.rsplit_once('@') {
            return format!("{scheme}://***@{host}");
        }
    }
    url.to_string()
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp_path = path.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    opts.mode(0o600);

    let mut file = opts.open(&tmp_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    #[cfg(unix)]
    let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));

    std::fs::rename(&tmp_path, path)?;
    Ok(())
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
        Peer::Community(_) => None,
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
    eprintln!(
        "[tg] Создание клиента: {}",
        redact_proxy(proxy_url.as_deref())
    );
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
                        peer: peer_ref.into(),
                        photo_id,
                    },
                ),
                offset: 0,
                limit: 512 * 1024,
            };

            if let Ok(Ok(tl::enums::upload::File::File(file))) =
                timeout(Duration::from_secs(10), client.invoke_in_dc(dc_id, &req)).await
            {
                if write_private_atomic(&path, &file.bytes).is_ok() {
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

pub async fn fetch_dialog_filters(client: &Client) -> Vec<ChatFolderInfo> {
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
        include_peer_ids: HashSet::new(),
        exclude_peer_ids: HashSet::new(),
    }];

    let req = tl::functions::messages::GetDialogFilters {};
    let raw_filters = match timeout(Duration::from_secs(10), client.invoke(&req)).await {
        Ok(Ok(tl::enums::messages::DialogFilters::Filters(df))) => df.filters,
        _ => return folders,
    };

    for filter in raw_filters {
        match filter {
            tl::enums::DialogFilter::Filter(f) => {
                let tl::enums::TextWithEntities::Entities(title_obj) = f.title;
                let mut include_peer_ids = HashSet::new();
                for p in f.pinned_peers.iter().chain(f.include_peers.iter()) {
                    if let Some(id) = input_peer_bare_id(p) {
                        include_peer_ids.insert(id);
                    }
                }
                let mut exclude_peer_ids = HashSet::new();
                for p in &f.exclude_peers {
                    if let Some(id) = input_peer_bare_id(p) {
                        exclude_peer_ids.insert(id);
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
                let mut include_peer_ids = HashSet::new();
                for p in f.pinned_peers.iter().chain(f.include_peers.iter()) {
                    if let Some(id) = input_peer_bare_id(p) {
                        include_peer_ids.insert(id);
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
                    exclude_peer_ids: HashSet::new(),
                });
            }
            tl::enums::DialogFilter::Default => {}
        }
    }

    folders
}

#[allow(clippy::too_many_arguments)]
pub async fn fetch_messages_batch(
    client: &Client,
    peer_ref: PeerRef,
    is_group: bool,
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

        let text = if msg.text().is_empty() {
            "[Медиа / вложение]".to_string()
        } else {
            msg.text().to_string()
        };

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

        let sender_peer = if outgoing { None } else { msg.sender() };
        let sender_id = sender_peer.as_ref().and_then(|s| s.id().bare_id());
        let sender = if outgoing {
            "Вы".to_string()
        } else {
            sender_peer
                .as_ref()
                .and_then(|s| s.name().map(str::to_string))
                .unwrap_or_else(|| "Собеседник".to_string())
        };

        if let (Some(s_peer), Some(sid)) = (&sender_peer, sender_id) {
            known_peers.lock().await.insert(sid, (*s_peer).clone());
        }

        let mut sender_avatar_path = None;
        if is_group && !outgoing {
            if let (Some(s_peer), Some(sid)) = (&sender_peer, sender_id) {
                if let Some((photo_id, dc_id)) = peer_photo_info(s_peer) {
                    let path = cache_dir.join(format!("{sid}_{photo_id}.jpg"));
                    if path.exists() {
                        sender_avatar_path = Some(path);
                    } else if queued_senders.insert(sid) {
                        if let Ok(Some(s_ref)) = s_peer.to_ref().await {
                            sender_avatars_to_fetch.push((sid, s_ref, photo_id, dc_id, path));
                        }
                    }
                }
            }
        }

        messages.push(MessageInfo {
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
            let short: String = m.text.replace('\n', " ").chars().take(60).collect();
            (m.id, format!("{}: {}", m.sender, short))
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
        let text = if msg.text().is_empty() {
            "[Медиа / вложение]".to_string()
        } else {
            msg.text().to_string()
        };
        let d = msg.date().as_second();
        let ts = if d > 0 {
            format_unix_hhmm(d)
        } else {
            now_hhmm()
        };
        results.push(MessageInfo {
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
        Some(tl::enums::UserStatus::Recently(_)) => "был(а) недавно".to_string(),
        Some(tl::enums::UserStatus::LastWeek(_)) => "был(а) на этой неделе".to_string(),
        Some(tl::enums::UserStatus::LastMonth(_)) => "был(а) в этом месяце".to_string(),
        Some(tl::enums::UserStatus::Offline(_)) => "не в сети".to_string(),
        _ => "был(а) давно".to_string(),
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
            let pref = PeerRef::from(&input_peer);
            avatars_to_fetch.push((u.id, pref, ph.photo_id, ph.dc_id, path));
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
            if let Ok(Ok(tl::enums::messages::ChatFull::Full(full))) =
                timeout(Duration::from_secs(6), client.invoke(&full_req)).await
            {
                if let tl::enums::ChatFull::ChannelFull(cf) = full.full_chat {
                    bio = Some(cf.about).filter(|s| !s.trim().is_empty());
                    total_count = cf.participants_count;
                    let tl::enums::PeerNotifySettings::Settings(ns) = cf.notify_settings;
                    is_muted = is_muted_until(ns.mute_until);
                }
            }

            let part_req = tl::functions::channels::GetParticipants {
                channel: input_channel,
                filter: tl::enums::ChannelParticipantsFilter::ChannelParticipantsRecent,
                offset: 0,
                limit: 100,
                hash: 0,
            };
            if let Ok(Ok(tl::enums::channels::ChannelParticipants::Participants(p))) =
                timeout(Duration::from_secs(8), client.invoke(&part_req)).await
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
            avatars_to_fetch.push((peer_id, peer_ref, photo_id, dc_id, path));
        }
    }

    let kind;
    let status;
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
) -> (Vec<CommonChatInfo>, Vec<(i64, PeerRef)>, Vec<AvatarFetchItem>) {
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
                avatars_to_fetch.push((peer_id, peer_ref, p.photo_id, p.dc_id, path));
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
