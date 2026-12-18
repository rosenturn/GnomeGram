use super::*;
pub(super) struct CachedChat {
    fetched_at: Instant,
    pub(super) page: MessagePage,
}

impl CachedChat {
    // Both the send acknowledgement and the live stream may deliver this message.
    pub(super) fn append(&mut self, message: &MessageInfo) {
        let messages = &mut self.page.messages;
        if messages.iter().any(|m| m.id == message.id) {
            return;
        }
        messages.push(message.clone());
        if messages.len() > history::LIMIT {
            messages.remove(0);
            self.page.has_more = true;
        }
    }

    fn prepend(&mut self, offset_id: i32, older: &[MessageInfo], has_more: bool) {
        let page = &mut self.page;
        if page.messages.first().is_none_or(|m| m.id != offset_id) {
            return;
        }
        // Only clone the newest messages that still fit. GTK receives the complete page.
        let room = history::LIMIT.saturating_sub(page.messages.len());
        let start = older.len().saturating_sub(room);
        page.messages.splice(
            ..0,
            older[start..].iter().filter(|m| m.id < offset_id).cloned(),
        );
        page.has_more = has_more || start > 0;
    }
}

impl Worker {
    pub(super) async fn search_chat_messages(&mut self, peer_id: ChatId, query: String) {
        if let Some(task) = self.search_task.take() {
            task.abort();
        }

        let Some((peer_ref, _, _)) = self.peers.lock().await.get(&peer_id).copied() else {
            return;
        };

        let dl_client = self.client.clone();
        let dl_tx = self.ev_tx.clone();
        self.search_task = Some(tokio::spawn(async move {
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
    pub(super) async fn load_messages(
        &mut self,
        target: Option<i32>,
        peer_id: ChatId,
        force: bool,
        unread_count: i32,
        read_inbox_max_id: i32,
        start_from_unread: bool,
    ) {
        let mut peer_entry = self.peers.lock().await.get(&peer_id).copied();
        if peer_entry.is_none()
            && let Some(p) = self.known_peers.lock().await.get(&peer_id).cloned()
            && let Ok(Some(pref)) = p.to_ref().await
        {
            let is_grp = matches!(p, Peer::Group(_) | Peer::Community(_));
            let can_send = can_send_to_peer(&p);
            self.peers
                .lock()
                .await
                .insert(peer_id, (pref, is_grp, can_send));
            peer_entry = Some((pref, is_grp, can_send));
        }

        let Some((peer_ref, is_group, can_send)) = peer_entry else {
            let _ = self
                .ev_tx
                .send(TgEvent::Error("Чат не найден".into()))
                .await;
            return;
        };

        if let Some(task) = self.active_load_task.take() {
            task.abort();
        }
        if let Some(task) = self.older_load_task.take() {
            task.abort();
        }

        let unread_after_id = if start_from_unread && unread_count > 0 && read_inbox_max_id > 0 {
            Some(read_inbox_max_id)
        } else {
            None
        };

        if target.is_none() {
            // Never hold the cache mutex while waiting for capacity on the UI channel.
            let cached = {
                let cache = self.messages_cache.lock().await;
                cache
                    .get(&peer_id)
                    .filter(|entry| {
                        unread_after_id.is_none_or(|id| {
                            entry.page.messages.first().is_some_and(|m| m.id <= id)
                        })
                    })
                    .map(|entry| (entry.fetched_at, entry.page.clone()))
            };
            if let Some((fetched_at, mut page)) = cached {
                page.unread_after_id = unread_after_id;
                let _ = self.ev_tx.send(TgEvent::MessagesLoaded(page)).await;
                if !force && fetched_at.elapsed() < CACHE_TTL {
                    return;
                }
            }
        }

        let limit = if unread_after_id.is_some() {
            ((unread_count.max(0) as usize) + 10).clamp(PAGE_SIZE, 100)
        } else {
            PAGE_SIZE
        };

        let (read_outbox_max_id, outbox_readers) = self
            .read_outbox_map
            .lock()
            .await
            .get(&peer_id)
            .cloned()
            .unwrap_or((0, Vec::new()));

        let dl_client = self.client.clone();
        let dl_tx = self.ev_tx.clone();
        let cache = Arc::clone(&self.messages_cache);
        let in_flight = Arc::clone(&self.in_flight_avatars);
        let known = Arc::clone(&self.known_peers);

        let cache_dir = self.avatar_cache_dir.clone();

        self.active_load_task = Some(tokio::spawn(async move {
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

                    if target.is_some_and(|id| !messages.iter().any(|m| m.id == id)) {
                        let _ = dl_tx
                            .send(TgEvent::Error(
                                "Исходное сообщение удалено или недоступно".into(),
                            ))
                            .await;
                        return;
                    }
                    let page = MessagePage {
                        target,
                        peer_id,
                        is_group,
                        can_send,
                        messages,
                        has_more,
                        unread_after_id,
                    };
                    if target.is_none() {
                        let cached = CachedChat {
                            fetched_at: Instant::now(),
                            page: page.clone(),
                        };
                        cache.lock().await.insert(peer_id, cached);
                    }
                    let _ = dl_tx.send(TgEvent::MessagesLoaded(page)).await;

                    spawn_avatar_downloads(dl_client, dl_tx, in_flight, sender_avatars_to_fetch);
                }
                Err(_) => {
                    let _ = dl_tx
                        .send(TgEvent::Error("Таймаут загрузки сообщений".into()))
                        .await;
                }
            }
        }));
    }
    pub(super) async fn load_older_messages(&mut self, peer_id: ChatId, offset_id: i32) {
        let Some((peer_ref, is_group, _)) = self.peers.lock().await.get(&peer_id).copied() else {
            return;
        };

        if let Some(task) = self.older_load_task.take() {
            task.abort();
        }

        let (read_outbox_max_id, outbox_readers) = self
            .read_outbox_map
            .lock()
            .await
            .get(&peer_id)
            .cloned()
            .unwrap_or((0, Vec::new()));

        let dl_client = self.client.clone();
        let dl_tx = self.ev_tx.clone();
        let cache = Arc::clone(&self.messages_cache);
        let in_flight = Arc::clone(&self.in_flight_avatars);
        let known = Arc::clone(&self.known_peers);
        let cache_dir = self.avatar_cache_dir.clone();

        self.older_load_task = Some(tokio::spawn(async move {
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

                    if let Some(cached) = cache.lock().await.get_mut(&peer_id) {
                        cached.prepend(offset_id, &messages, has_more);
                    }

                    let _ = dl_tx
                        .send(TgEvent::OlderMessagesLoaded {
                            peer_id,
                            is_group,
                            messages,
                            has_more,
                        })
                        .await;

                    spawn_avatar_downloads(dl_client, dl_tx, in_flight, sender_avatars_to_fetch);
                }
                Err(_) => {
                    let _ = dl_tx
                        .send(TgEvent::Error("Таймаут подгрузки истории".into()))
                        .await;
                }
            }
        }));
    }
}

#[test]
fn cached_page_keeps_recent_unique_messages() {
    let message = |id| MessageInfo {
        id,
        ..crate::model::incoming(7)
    };
    let mut cache = CachedChat {
        fetched_at: Instant::now(),
        page: MessagePage {
            peer_id: crate::model::id::chat(7),
            messages: vec![message(101)],
            has_more: true,
            target: None,
            unread_after_id: None,
            is_group: false,
            can_send: true,
        },
    };
    let older: Vec<_> = (1..101).map(message).collect();
    cache.prepend(101, &older, false);
    assert!(cache.page.has_more);
    assert_eq!(cache.page.messages[0].id, 2);
    cache.append(&message(102));
    cache.append(&message(102));
    cache.prepend(2, &older[..1], false);
    assert_eq!(cache.page.messages.len(), history::LIMIT);
    assert_eq!(cache.page.messages[0].id, 3);
    assert_eq!(cache.page.messages.last().unwrap().id, 102);
}
