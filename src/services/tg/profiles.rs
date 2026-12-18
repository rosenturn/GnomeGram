use super::helpers::AvatarFetchItem;
use super::*;
impl Worker {
    pub(super) async fn load_profile(&mut self, peer_id: Option<ChatId>, in_sidebar: bool) {
        let target_peer = match peer_id {
            None => self.my_peer.clone(),
            Some(id) => self.known_peers.lock().await.get(&id).cloned(),
        };

        let Some(peer) = target_peer else {
            if !in_sidebar {
                let _ = self
                    .ev_tx
                    .send(TgEvent::Error("Не удалось загрузить профиль".into()))
                    .await;
            }
            return;
        };

        let Some(id) = ChatId::from_peer(peer.id()) else {
            return;
        };
        let slot = &mut self.profile_requests[usize::from(in_sidebar)];
        if slot.upgrade().as_deref() == Some(&id) {
            return;
        }
        let token = Arc::new(id);
        *slot = Arc::downgrade(&token);
        let request = slot.clone();
        let _ = self
            .ev_tx
            .send(TgEvent::ProfileLoading {
                request: token,
                name: display_name(peer.name().unwrap_or("Без имени")),
                in_sidebar,
            })
            .await;

        let is_self = peer_id.is_none() || ChatId::from_peer(peer.id()) == self.my_id;
        let dl_client = self.client.clone();
        let dl_tx = self.ev_tx.clone();
        let cache_dir = self.avatar_cache_dir.clone();
        let in_flight = Arc::clone(&self.in_flight_avatars);

        tokio::spawn(async move {
            let (profile, avatars_to_fetch) =
                build_profile_info(id, &dl_client, &peer, is_self, true, &cache_dir).await;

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
    pub(super) async fn toggle_mute(&mut self, peer_id: ChatId, mute: bool) {
        let mut peer_ref_opt = self.peers.lock().await.get(&peer_id).map(|(r, _, _)| *r);
        if peer_ref_opt.is_none()
            && let Some(p) = self.known_peers.lock().await.get(&peer_id).cloned()
        {
            peer_ref_opt = p.to_ref().await.ok().flatten();
        }

        let Some(peer_ref) = peer_ref_opt else {
            let _ = self
                .ev_tx
                .send(TgEvent::Error("Не удалось изменить настройки звука".into()))
                .await;
            return;
        };

        let dl_client = self.client.clone();
        let dl_tx = self.ev_tx.clone();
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
                        .send(TgEvent::Error(errors::rpc(&e, "Ошибка смены уведомлений")))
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
    pub(super) async fn load_common_chats(&mut self, peer_id: ChatId) {
        let Some(peer) = self.known_peers.lock().await.get(&peer_id).cloned() else {
            let _ = self
                .ev_tx
                .send(TgEvent::CommonChatsLoaded {
                    peer_id,
                    chats: Vec::new(),
                })
                .await;
            return;
        };

        let dl_client = self.client.clone();
        let dl_tx = self.ev_tx.clone();
        let cache_dir = self.avatar_cache_dir.clone();
        let peers_arc = Arc::clone(&self.peers);
        let in_flight = Arc::clone(&self.in_flight_avatars);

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
    let first = bounded(first, 512);
    let last = bounded(last, 512);
    let full = format!("{first} {last}").trim().to_string();
    if !full.is_empty() {
        full
    } else if let Some(uname) = &u.username {
        format!("@{}", bounded(uname, 256))
    } else {
        format!("Пользователь {}", u.id)
    }
}

fn build_member_from_user(
    user_id: UserId,
    u: &tl::types::User,
    role: Option<String>,
    cache_dir: &std::path::Path,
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
            avatars_to_fetch.push((user_id.chat(), input_peer, ph.photo_id, ph.dc_id, path));
        }
    }

    GroupMemberInfo {
        user_id,
        name: user_display_name(u),
        role: role.map(|value| display_name(&value)),
        avatar_path,
    }
}

async fn fetch_group_members(
    client: &Client,
    peer: &Peer,
    cache_dir: &std::path::Path,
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
                let users_map: HashMap<UserId, tl::types::User> = full
                    .users
                    .into_iter()
                    .filter_map(|u| match u {
                        tl::enums::User::User(raw) => UserId::new(raw.id).map(|id| (id, raw)),
                        tl::enums::User::Empty(_) => None,
                    })
                    .collect();

                if let tl::enums::ChatFull::Full(cf) = full.full_chat {
                    bio = Some(display_name(&cf.about)).filter(|s| !s.trim().is_empty());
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
                            if let Some(uid) = UserId::new(uid)
                                && let Some(u) = users_map.get(&uid)
                            {
                                let info = build_member_from_user(
                                    uid,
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
            if let Ok(Ok(tl::enums::messages::ChatFull::Full(full))) = full_result
                && let tl::enums::ChatFull::ChannelFull(cf) = full.full_chat
            {
                bio = Some(display_name(&cf.about)).filter(|s| !s.trim().is_empty());
                total_count = cf.participants_count;
                let tl::enums::PeerNotifySettings::Settings(ns) = cf.notify_settings;
                is_muted = is_muted_until(ns.mute_until);
            }

            if let Ok(Ok(tl::enums::channels::ChannelParticipants::Participants(p))) =
                participants_result
            {
                if total_count.is_none() {
                    total_count = Some(p.count);
                }
                let users_map: HashMap<UserId, tl::types::User> = p
                    .users
                    .into_iter()
                    .filter_map(|u| match u {
                        tl::enums::User::User(raw) => UserId::new(raw.id).map(|id| (id, raw)),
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

                    if let Some(uid) = UserId::new(uid)
                        && let Some(u) = users_map.get(&uid)
                    {
                        let info =
                            build_member_from_user(uid, u, role, cache_dir, &mut avatars_to_fetch);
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

pub(super) async fn build_profile_info(
    peer_id: ChatId,
    client: &Client,
    peer: &Peer,
    is_self: bool,
    fetch_full: bool,
    cache_dir: &std::path::Path,
) -> (ProfileInfo, Vec<AvatarFetchItem>) {
    let name = display_name(peer.name().unwrap_or("Без имени"));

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
            phone = u
                .phone()
                .filter(|p| {
                    p.len() <= 64
                        && p.trim_start_matches('+')
                            .bytes()
                            .all(|c| c.is_ascii_digit())
                })
                .map(|p| {
                    if p.starts_with('+') {
                        p.to_string()
                    } else {
                        format!("+{p}")
                    }
                });
            username = u.username().map(display_name);
            extra_usernames = u
                .usernames()
                .into_iter()
                .filter(|n| Some(*n) != username.as_deref())
                .take(32)
                .map(display_name)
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
                        bio = uf
                            .about
                            .as_deref()
                            .map(display_name)
                            .filter(|s| !s.trim().is_empty());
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
            username = c.username().map(display_name);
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

async fn fetch_common_chats(
    client: &Client,
    peer: &Peer,
    cache_dir: &std::path::Path,
) -> (
    Vec<CommonChatInfo>,
    Vec<(ChatId, PeerRef)>,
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
        let (title, photo, input_peer) = match chat {
            tl::enums::Chat::Chat(c) if PeerId::chat(c.id).is_some() => (
                c.title,
                c.photo,
                tl::enums::InputPeer::Chat(tl::types::InputPeerChat { chat_id: c.id }),
            ),
            tl::enums::Chat::Channel(c) if PeerId::channel(c.id).is_some() => (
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
        let Some(peer_id) = ChatId::from_peer(peer_ref.id) else {
            continue;
        };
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
            title: display_name(&title),
            avatar_path,
        });
    }

    (result, extra_peers, avatars_to_fetch)
}
