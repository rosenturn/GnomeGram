use super::*;
pub(super) async fn cached_reply_preview(
    cache: &Mutex<HashMap<ChatId, CachedChat>>,
    peer_id: ChatId,
    reply_to_id: Option<i32>,
) -> Option<String> {
    let id = reply_to_id?;
    let chats = cache.lock().await;
    let messages = &chats.get(&peer_id)?.page.messages;
    let message = messages.iter().find(|m| m.id == id)?;
    Some(crate::model::message_text::reply_preview(
        &message.sender,
        message.preview(),
    ))
}

pub(super) fn forward_source(msg: &grammers_client::message::Message) -> Option<(ChatId, i32)> {
    let tl::enums::MessageFwdHeader::Header(h) = msg.forward_header()?;
    source_from_header(&h)
}

fn source_from_header(h: &tl::types::MessageFwdHeader) -> Option<(ChatId, i32)> {
    // A saved copy can point to a group even when its author is a user.
    if let (Some(chat), Some(id)) = (h.saved_from_peer.as_ref(), h.saved_from_msg_id)
        && id > 0
    {
        return Some((ChatId::from_peer(tl_peer_id(chat)?)?, id));
    }
    match (&h.from_id, h.channel_post) {
        (Some(tl::enums::Peer::Channel(channel)), Some(id)) if id > 0 => {
            Some((ChatId::from_peer(PeerId::channel(channel.channel_id)?)?, id))
        }
        _ => None,
    }
}

pub(super) fn tl_peer_id(peer: &tl::enums::Peer) -> Option<PeerId> {
    match peer {
        tl::enums::Peer::User(u) => PeerId::user(u.user_id),
        tl::enums::Peer::Chat(c) => PeerId::chat(c.chat_id),
        tl::enums::Peer::Channel(c) => PeerId::channel(c.channel_id),
    }
}

pub(super) fn resolve_readers_for_peer(
    peer_id: ChatId,
    known_peers: &HashMap<ChatId, Peer>,

    cache_dir: &std::path::Path,
) -> Vec<ReaderInfo> {
    if let Some(peer) = known_peers.get(&peer_id)
        && let Peer::User(_) = peer
        && let Some(user_id) = peer_id.user()
    {
        let name = display_name(peer.name().unwrap_or("Собеседник"));
        let avatar_path = peer_photo_info(peer).and_then(|(photo_id, _)| {
            let p = cache_dir.join(format!("{peer_id}_{photo_id}.jpg"));
            p.exists().then_some(p)
        });
        return vec![ReaderInfo {
            user_id,
            name,
            avatar_path,
        }];
    }
    Vec::new()
}

impl Worker {
    pub(super) fn spawn_updates_loop(&self, updates_rx: Receiver<UpdatesLike>) -> JoinHandle<()> {
        let client = self.client.clone();
        let ev_tx = self.ev_tx.clone();
        let peers = self.peers.clone();
        let known_peers = self.known_peers.clone();
        let read_outbox_map = self.read_outbox_map.clone();
        let messages_cache = self.messages_cache.clone();
        let in_flight_avatars = self.in_flight_avatars.clone();
        let avatar_cache_dir = self.avatar_cache_dir.clone();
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
                    gtk::glib::g_debug!("Gnomegram", "Не удалось запустить поток обновлений");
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
                        let Some(peer_id) = ChatId::from_peer(msg.peer_id()) else {
                            continue;
                        };

                        let outgoing = msg.outgoing();
                        let sender_peer = if outgoing { None } else { msg.sender() };
                        let sender_id = if outgoing {
                            None
                        } else {
                            msg.sender_id().and_then(ChatId::from_peer)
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
                            .and_then(|p| p.name().map(display_name))
                            .or_else(|| {
                                sender_peer
                                    .as_ref()
                                    .and_then(|s| s.name().map(display_name))
                            })
                            .unwrap_or_else(|| "Telegram".to_string());

                        let sender = if outgoing {
                            "Вы".to_string()
                        } else {
                            sender_peer
                                .as_ref()
                                .and_then(|s| s.name().map(display_name))
                                .unwrap_or_else(|| chat_title.clone())
                        };

                        let (text, attachment) = crate::services::tg::media::body(&msg);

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
                            source: crate::services::tg::forward_source(&msg),
                            album_id: msg.grouped_id(),
                            forwarded,
                        };

                        if let Some(cached) = messages_cache.lock().await.get_mut(&peer_id) {
                            cached.append(&message);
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
                        let Some(peer_id) = ChatId::from_peer(msg.peer_id()) else {
                            continue;
                        };
                        let id = msg.id();
                        let (text, attachment) = crate::services::tg::media::body(&msg);
                        if let Some(cached) = messages_cache.lock().await.get_mut(&peer_id) {
                            revise(&mut cached.page.messages, &[id], Some((&text, attachment)));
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
                        let channel = match deletion.channel_id() {
                            Some(id) => {
                                let Some(channel) = PeerId::channel(id).and_then(ChatId::from_peer)
                                else {
                                    continue;
                                };
                                Some(channel)
                            }
                            None => None,
                        };
                        let ids = deletion.into_messages();
                        let peers = peers.lock().await;
                        for (peer_id, cached) in messages_cache.lock().await.iter_mut() {
                            if channel.map_or_else(
                                || {
                                    peers.get(peer_id).is_some_and(|(p, _, _)| {
                                        p.id.kind() != grammers_session::types::PeerKind::Channel
                                    })
                                },
                                |c| c == *peer_id,
                            ) {
                                revise(&mut cached.page.messages, &ids, None);
                            }
                        }
                        drop(peers);
                        let _ = ev_tx.send(TgEvent::Removed { channel, ids }).await;
                    }
                    Update::Raw(raw) => {
                        let read_pair = match &raw.raw {
                            tl::enums::Update::ReadHistoryOutbox(u) => tl_peer_id(&u.peer)
                                .and_then(ChatId::from_peer)
                                .map(|id| (id, u.max_id)),
                            tl::enums::Update::ReadChannelOutbox(u) => {
                                PeerId::channel(u.channel_id)
                                    .and_then(ChatId::from_peer)
                                    .map(|id| (id, u.max_id))
                            }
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

                            if let Some(cached) = messages_cache.lock().await.get_mut(&peer_id) {
                                for m in &mut cached.page.messages {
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
}

pub(super) fn expires_at(msg: &grammers_client::message::Message) -> Option<i64> {
    let ttl = match &msg.raw {
        tl::enums::Message::Message(m) => m.ttl_period,
        tl::enums::Message::Service(m) => m.ttl_period,
        _ => None,
    }?;
    Some(msg.date().as_second() + i64::from(ttl))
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
        assert_eq!(
            source_from_header(&header),
            Some((crate::model::id::chat(-8), 17))
        );
        header.saved_from_msg_id = None;
        header.channel_post = Some(51);
        assert_eq!(source_from_header(&header), None);
        header.from_id = Some(tl::enums::Peer::Channel(tl::types::PeerChannel {
            channel_id: 11,
        }));
        assert_eq!(
            source_from_header(&header),
            Some((crate::model::id::chat(-1_000_000_000_011), 51))
        );
        header.from_id = Some(tl::enums::Peer::Channel(tl::types::PeerChannel {
            channel_id: -1,
        }));
        assert_eq!(source_from_header(&header), None);
    }
}
