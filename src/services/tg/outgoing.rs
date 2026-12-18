use super::*;
impl Worker {
    pub(super) async fn send_message(
        &mut self,
        peer_id: ChatId,
        local_id: i32,
        text: String,
        reply_to_id: Option<i32>,
    ) {
        let Some((peer_ref, _, can_send)) = self.peers.lock().await.get(&peer_id).copied() else {
            let _ = self
                .ev_tx
                .send(TgEvent::MessageSendFailed {
                    peer_id,
                    local_id,
                    error: "Чат недоступен".into(),
                })
                .await;
            return;
        };
        if !can_send {
            let _ = self
                .ev_tx
                .send(TgEvent::MessageSendFailed {
                    peer_id,
                    local_id,
                    error: "В этот чат нельзя отправлять сообщения".into(),
                })
                .await;
            return;
        }

        let reply_preview = cached_reply_preview(&self.messages_cache, peer_id, reply_to_id).await;

        let dl_client = self.client.clone();
        let dl_tx = self.ev_tx.clone();
        let cache = Arc::clone(&self.messages_cache);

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
                    if let Some(cached) = cache.lock().await.get_mut(&peer_id) {
                        cached.append(&message);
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
                            error: errors::rpc(&e, "Ошибка отправки"),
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
    pub(super) async fn delete_messages(&mut self, peer_id: ChatId, msg_ids: Vec<i32>) {
        let Some((peer_ref, _, _)) = self.peers.lock().await.get(&peer_id).copied() else {
            return;
        };
        let dl_client = self.client.clone();
        let dl_tx = self.ev_tx.clone();
        let cache = Arc::clone(&self.messages_cache);

        tokio::spawn(async move {
            match delete_messages(&dl_client, peer_ref, &msg_ids).await {
                Ok(()) => {
                    if let Some(cached) = cache.lock().await.get_mut(&peer_id) {
                        revise(&mut cached.page.messages, &msg_ids, None);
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
    pub(super) async fn forward_messages(
        &mut self,
        from_peer_id: ChatId,
        to_peer_id: ChatId,
        msg_ids: Vec<i32>,
    ) {
        let from_ref = self
            .peers
            .lock()
            .await
            .get(&from_peer_id)
            .map(|(r, _, _)| *r);
        let to_ref = self.peers.lock().await.get(&to_peer_id).map(|(r, _, _)| *r);
        let (Some(from_peer), Some(to_peer)) = (from_ref, to_ref) else {
            let _ = self
                .ev_tx
                .send(TgEvent::Error("Не удалось найти чат для пересылки".into()))
                .await;
            return;
        };

        let dl_client = self.client.clone();
        let dl_tx = self.ev_tx.clone();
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
