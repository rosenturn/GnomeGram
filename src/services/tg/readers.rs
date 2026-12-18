use super::*;
impl Worker {
    pub(super) async fn mark_as_read(&mut self, peer_id: ChatId) {
        let peer_entry = self.peers.lock().await.get(&peer_id).copied();
        if let Some((peer_ref, _, _)) = peer_entry {
            let dl_client = self.client.clone();
            tokio::spawn(async move {
                let _ = timeout(Duration::from_secs(10), dl_client.mark_as_read(peer_ref)).await;
            });
        }
    }
    pub(super) async fn load_readers(&mut self, peer_id: ChatId, msg_id: i32, show: bool) {
        let my_id = self.my_id;
        let peer = self.peers.lock().await.get(&peer_id).copied();
        let client = self.client.clone();
        let tx = self.ev_tx.clone();
        let known = self.known_peers.clone();
        let dir = self.avatar_cache_dir.clone();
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
                    let Some(user_id) = UserId::new(date.user_id) else {
                        continue;
                    };
                    let id = user_id.chat();
                    if Some(id) == my_id {
                        continue;
                    }
                    let info = resolve_readers_for_peer(id, &peers, &dir)
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| ReaderInfo {
                            user_id,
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
}
